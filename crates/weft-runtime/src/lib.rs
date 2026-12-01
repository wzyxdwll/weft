use std::any::Any;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::marker::PhantomData;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_RUNTIME_ID: AtomicU64 = AtomicU64::new(1);
/// Maximum number of times any single effect may re-enter itself along a causal cycle
/// (`e -> ... -> e`) within one `flush()`. Acyclic causal paths (those that do not pass
/// through `e`) are never capped, even when coalesced into the same pending effect queue
/// entry as an exhausted cycle path.
const DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT: usize = 32;
/// Maximum nested dynamic memo computation depth before aborting to protect the native stack.
const DEFAULT_MAX_MEMO_DEPTH: usize = 256;

const CAUSAL_EXTERNAL: usize = 0;

/// Immutable causal provenance node shared across a single flush pass.
#[derive(Debug, Clone)]
enum CausalNode {
    /// External write originating outside any running effect.
    External,
    /// Effect `effect_idx` ran with one or more qualified incoming causal sources.
    Step {
        effect_idx: usize,
        parents: Vec<usize>,
    },
}

/// Type-erased handle referencing a signal or memo within a specific [`Runtime`],
/// used to declare unconditionally required static upstream dependencies for [`Runtime::create_memo_with_deps`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UntypedSignalId {
    runtime_id: u64,
    index: usize,
}

/// Copyable handle to a reactive signal or memo stored in [`Runtime`].
/// Invariant in `T` (`PhantomData<fn(T) -> T>`) and guarded by `runtime_id`.
#[derive(Debug)]
pub struct SignalId<T> {
    runtime_id: u64,
    index: usize,
    _marker: PhantomData<fn(T) -> T>,
}

impl<T> SignalId<T> {
    /// Erase the value type while retaining the runtime ownership guard and slot index.
    pub fn untyped(self) -> UntypedSignalId {
        UntypedSignalId {
            runtime_id: self.runtime_id,
            index: self.index,
        }
    }
}

impl<T> Clone for SignalId<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for SignalId<T> {}

/// Copyable handle to a reactive effect registered in [`Runtime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectId {
    runtime_id: u64,
    index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeState {
    Clean,
    Check,
    Dirty,
}

type MemoComputeFn = Box<dyn FnMut(&mut Runtime) -> Box<dyn Any>>;

struct MemoInfo {
    compute: Option<MemoComputeFn>,
    dependencies: Vec<(usize, u64)>,
    /// Unconditionally read upstream signal/memo slots declared via `create_memo_with_deps`.
    static_deps: Vec<usize>,
    state: NodeState,
    disposed: bool,
    in_computing: bool,
    in_checking: bool,
}

struct SignalSlot {
    value: Box<dyn Any>,
    version: u64,
    effect_subscribers: BTreeSet<usize>,
    memo_subscribers: BTreeSet<usize>,
    /// Present when this signal is a first-class derived memo (`create_memo`).
    memo: Option<MemoInfo>,
}

#[derive(Debug, Default, Clone)]
struct OrderedIndexSet {
    items: Vec<usize>,
    seen: HashSet<usize>,
}

impl OrderedIndexSet {
    fn with_capacity(cap: usize) -> Self {
        Self {
            items: Vec::with_capacity(cap),
            seen: HashSet::with_capacity(cap),
        }
    }

    fn insert(&mut self, value: usize) -> bool {
        if self.seen.insert(value) {
            self.items.push(value);
            true
        } else {
            false
        }
    }

    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn as_slice(&self) -> &[usize] {
        &self.items
    }

    fn into_vec(self) -> Vec<usize> {
        self.items
    }
}

#[derive(Debug, Default)]
struct IndexedDeps {
    list: Vec<(usize, u64)>,
    positions: HashMap<usize, usize>,
}

impl IndexedDeps {
    fn record(&mut self, sig_idx: usize, version: u64) {
        if let Some(&pos) = self.positions.get(&sig_idx) {
            self.list[pos].1 = version;
        } else {
            let pos = self.list.len();
            self.list.push((sig_idx, version));
            self.positions.insert(sig_idx, pos);
        }
    }

    fn clear_and_take(&mut self) -> (Vec<(usize, u64)>, usize) {
        let live_len = self.list.len();
        let cap = self.positions.capacity();
        // When historical table capacity vastly exceeds the current live dependency count
        // (e.g. an effect narrowed from thousands of dependencies down to a handful), replace
        // the HashMap in O(1) instead of calling `.clear()` across stale hashbrown control bytes.
        let clear_bucket_work = if cap > 32 && cap > live_len.saturating_mul(4) {
            self.positions = HashMap::new();
            0
        } else if !self.positions.is_empty() {
            self.positions.clear();
            cap
        } else {
            0
        };
        (std::mem::take(&mut self.list), clear_bucket_work)
    }

    fn release_storage(&mut self) -> Vec<(usize, u64)> {
        self.positions = HashMap::new();
        std::mem::take(&mut self.list)
    }

    fn clone_list(&self) -> Vec<(usize, u64)> {
        self.list.clone()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.list.is_empty() && self.positions.is_empty()
    }
}

/// Reset a temporary per-flush HashMap without leaving oversized hashbrown control-byte tables
/// behind after a large fan-out or complex causal flush. Returns the cleared table capacity
/// (0 when already empty or deallocated in O(1)).
fn reset_hashmap_bounded<K, V>(map: &mut HashMap<K, V>) -> usize {
    let cap = map.capacity();
    if cap > 64 {
        *map = HashMap::new();
        0
    } else if !map.is_empty() {
        map.clear();
        cap
    } else {
        0
    }
}

/// Drop `value`, swallowing any panic AND swallowing any panic raised by dropping the caught
/// panic payload itself so secondary cleanup failures can never replace a primary panic, skip
/// runtime poisoning, or trigger a double-panic abort.
fn drop_silencing_panics<T>(value: T) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(move || drop(value))) {
        if let Err(nested) = catch_unwind(AssertUnwindSafe(move || drop(payload))) {
            std::mem::forget(nested);
        }
    }
}

type EffectFn = Box<dyn FnMut(&mut Runtime)>;

struct EffectSlot {
    func: Option<EffectFn>,
    dependencies: IndexedDeps,
    pending_sources: Option<OrderedIndexSet>,
    pending: bool,
    causal_gen: u64,
    state: NodeState,
    disposed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveConsumer {
    Memo(usize),
    Effect(usize),
}

enum CleanTask {
    Visit(usize),
    CheckDeps {
        memo_idx: usize,
        deps: Vec<(usize, u64)>,
        dep_pos: usize,
        force_recompute: bool,
    },
    PrecleanStatic {
        memo_idx: usize,
        static_deps: Vec<usize>,
        dep_pos: usize,
    },
}

/// Arena-based fine-grained reactive runtime using **Push-Pull** reactivity:
///
/// - **Root signals ([`Runtime::create_signal`])**: writable state cells.
/// - **Derived memos ([`Runtime::create_memo`])**: first-class derived computations with a pure
///   compute closure (calling [`Runtime::set`] inside a memo panics). Push marks downstream memos
///   `Dirty`/`Check`; reading via [`Runtime::get`] iteratively pulls known upstream chains in
///   dependency order before evaluating the target, guaranteeing **glitch-free** reads across
///   static, unequal-depth, and conditional/dynamic diamond graphs while explicitly detecting
///   dynamic memo cycles and guarding against unbounded dynamic recursion.
/// - **Effects ([`Runtime::create_effect`])**: leaf side-effect observers executed during `flush()`.
///   The flush queue deduplicates by effect while preserving distinct causal paths in a shared
///   immutable causal DAG: only paths that have already passed through a budget-exhausted effect
///   are pruned, so independent acyclic updates coalesced with a capped cycle are still delivered.
/// - **Unwind safety**: if a user callback unwinds, internal stacks and flags are reset and the
///   runtime enters a poisoned state ([`Runtime::is_poisoned`]) while resuming the original panic.
pub struct Runtime {
    id: u64,
    signals: Vec<SignalSlot>,
    effects: Vec<EffectSlot>,
    active_stack: Vec<ActiveConsumer>,
    active_causal_stack: Vec<usize>,
    active_memo_deps: Vec<IndexedDeps>,
    computing_memos: Vec<usize>,
    checking_memos: Vec<usize>,
    pending_effects: VecDeque<usize>,
    causal_nodes: Vec<CausalNode>,
    /// Monotonic generation stamp for O(1) per-flush causal-graph membership without hash-table
    /// clear overhead after large fan-outs.
    causal_flush_gen: u64,
    /// Per-flush memoization of `causal_contains(node_id, target_effect)` over immutable causal nodes.
    causal_contains_cache: HashMap<(usize, usize), bool>,
    /// Per-flush memoization of `prune_causal_avoiding(node_id, forbidden_effect)` over immutable nodes.
    causal_prune_cache: HashMap<(usize, usize), Option<usize>>,
    batch_depth: usize,
    flushing: bool,
    poisoned: bool,
    max_cyclic_runs: usize,
    max_memo_depth: usize,
    cyclic_runs_in_flush: HashMap<usize, usize>,
    #[cfg(test)]
    last_flush_cyclic_runs: HashMap<usize, usize>,
    #[cfg(test)]
    last_propagation_memo_visits: usize,
    #[cfg(test)]
    last_flush_effect_enqueues: usize,
    #[cfg(test)]
    test_causal_node_visits: usize,
    #[cfg(test)]
    test_causal_mark_inits: usize,
    #[cfg(test)]
    test_source_dedup_checks: usize,
    #[cfg(test)]
    test_dep_record_ops: usize,
    #[cfg(test)]
    test_checking_lookup_ops: usize,
    #[cfg(test)]
    test_dep_clear_bucket_work: usize,
    #[cfg(test)]
    test_flush_clear_bucket_work: usize,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let unwinding = std::thread::panicking();
        let mut first_panic = None;
        let mut finish_drop = |result: std::thread::Result<()>| {
            if let Err(payload) = result {
                if unwinding || first_panic.is_some() {
                    drop_silencing_panics(payload);
                } else {
                    first_panic = Some(payload);
                }
            }
        };

        // Each slot can own two independent user destructors. Run each inside its own
        // boundary before resuming a panic or letting Rust drop the remaining arena metadata.
        for slot in self.signals.drain(..) {
            finish_drop(catch_unwind(AssertUnwindSafe(|| drop(slot.value))));
            if let Some(memo) = slot.memo {
                finish_drop(catch_unwind(AssertUnwindSafe(|| drop(memo.compute))));
            }
        }
        for effect in self.effects.drain(..) {
            finish_drop(catch_unwind(AssertUnwindSafe(|| drop(effect.func))));
        }
        if let Some(payload) = first_panic {
            resume_unwind(payload);
        }
    }
}

impl Runtime {
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT, DEFAULT_MAX_MEMO_DEPTH)
    }

    fn with_limits(max_cyclic_runs: usize, max_memo_depth: usize) -> Self {
        Self {
            id: NEXT_RUNTIME_ID.fetch_add(1, Ordering::Relaxed),
            signals: Vec::new(),
            effects: Vec::new(),
            active_stack: Vec::new(),
            active_causal_stack: Vec::new(),
            active_memo_deps: Vec::new(),
            computing_memos: Vec::new(),
            checking_memos: Vec::new(),
            pending_effects: VecDeque::new(),
            causal_nodes: vec![CausalNode::External],
            causal_flush_gen: 1,
            causal_contains_cache: HashMap::new(),
            causal_prune_cache: HashMap::new(),
            batch_depth: 0,
            flushing: false,
            poisoned: false,
            max_cyclic_runs,
            max_memo_depth,
            cyclic_runs_in_flush: HashMap::new(),
            #[cfg(test)]
            last_flush_cyclic_runs: HashMap::new(),
            #[cfg(test)]
            last_propagation_memo_visits: 0,
            #[cfg(test)]
            last_flush_effect_enqueues: 0,
            #[cfg(test)]
            test_causal_node_visits: 0,
            #[cfg(test)]
            test_causal_mark_inits: 0,
            #[cfg(test)]
            test_source_dedup_checks: 0,
            #[cfg(test)]
            test_dep_record_ops: 0,
            #[cfg(test)]
            test_checking_lookup_ops: 0,
            #[cfg(test)]
            test_dep_clear_bucket_work: 0,
            #[cfg(test)]
            test_flush_clear_bucket_work: 0,
        }
    }

    #[cfg(test)]
    fn reset_perf_counters(&mut self) {
        self.test_causal_node_visits = 0;
        self.test_causal_mark_inits = 0;
        self.test_source_dedup_checks = 0;
        self.test_dep_record_ops = 0;
        self.test_checking_lookup_ops = 0;
        self.test_dep_clear_bucket_work = 0;
        self.test_flush_clear_bucket_work = 0;
    }

    /// Returns `true` if a previous reactive callback panicked and poisoned this runtime.
    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    fn assert_not_poisoned(&self) {
        assert!(
            !self.poisoned,
            "Runtime is poisoned after a panic inside a reactive callback"
        );
    }

    fn advance_causal_flush_gen(&mut self) {
        self.causal_flush_gen = self.causal_flush_gen.wrapping_add(1);
        if self.causal_flush_gen == 0 {
            for eff in &mut self.effects {
                eff.causal_gen = 0;
            }
            self.causal_flush_gen = 1;
        }
    }

    fn reset_flush_scratch(&mut self) {
        let mut work = 0_usize;
        work += reset_hashmap_bounded(&mut self.cyclic_runs_in_flush);
        work += reset_hashmap_bounded(&mut self.causal_contains_cache);
        work += reset_hashmap_bounded(&mut self.causal_prune_cache);
        #[cfg(test)]
        {
            self.test_flush_clear_bucket_work += work;
        }
        let _ = work;

        while let Some(idx) = self.pending_effects.pop_front() {
            if let Some(eff) = self.effects.get_mut(idx) {
                eff.pending = false;
                eff.pending_sources = None;
            }
        }
        if self.pending_effects.capacity() > 64 {
            self.pending_effects = VecDeque::new();
        }

        if self.causal_nodes.capacity() > 64 {
            self.causal_nodes = vec![CausalNode::External];
        } else {
            self.causal_nodes.clear();
            self.causal_nodes.push(CausalNode::External);
        }
        self.advance_causal_flush_gen();
    }

    fn poison_and_reset(&mut self) {
        self.poisoned = true;
        self.batch_depth = 0;
        self.flushing = false;
        self.active_stack.clear();
        self.active_causal_stack.clear();
        self.active_memo_deps.clear();
        for memo_idx in self.computing_memos.drain(..) {
            if let Some(memo) = self.signals.get_mut(memo_idx).and_then(|s| s.memo.as_mut()) {
                memo.in_computing = false;
            }
        }
        for memo_idx in self.checking_memos.drain(..) {
            if let Some(memo) = self.signals.get_mut(memo_idx).and_then(|s| s.memo.as_mut()) {
                memo.in_checking = false;
            }
        }
        self.reset_flush_scratch();
    }

    /// Drop user-owned values or closures inside a poison boundary so a panicking `Drop`
    /// never leaves internal stacks/queues or signal/memo state half-committed.
    fn drop_guarded<T>(&mut self, value: T) {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(move || drop(value))) {
            self.poison_and_reset();
            resume_unwind(payload);
        }
    }

    /// Create a new writable reactive signal with an initial value.
    pub fn create_signal<T: 'static>(&mut self, initial: T) -> SignalId<T> {
        if self.poisoned {
            drop_silencing_panics(initial);
            panic!("Runtime is poisoned after a panic inside a reactive callback");
        }
        let index = self.signals.len();
        self.signals.push(SignalSlot {
            value: Box::new(initial),
            version: 0,
            effect_subscribers: BTreeSet::new(),
            memo_subscribers: BTreeSet::new(),
            memo: None,
        });
        SignalId {
            runtime_id: self.id,
            index,
            _marker: PhantomData,
        }
    }

    /// Create a first-class derived memo whose value is lazily pulled up-to-date on read.
    /// Memos are read via [`Runtime::get`] using the returned [`SignalId`].
    ///
    /// Memo computations must be pure with respect to reactive state and must not call
    /// [`Runtime::set`].
    pub fn create_memo<T, F>(&mut self, compute: F) -> SignalId<T>
    where
        T: 'static,
        F: FnMut(&mut Runtime) -> T + 'static,
    {
        self.create_memo_with_deps(&[], compute)
    }

    /// Create a derived memo with explicitly declared unconditionally read static upstream
    /// dependencies (`static_deps`). Both initial evaluation and subsequent dirty pulls
    /// iteratively clean all static upstream memos on an explicit heap work stack in dependency
    /// order before running `compute`, regardless of operand evaluation order inside the closure.
    pub fn create_memo_with_deps<T, F>(
        &mut self,
        static_deps: &[UntypedSignalId],
        mut compute: F,
    ) -> SignalId<T>
    where
        T: 'static,
        F: FnMut(&mut Runtime) -> T + 'static,
    {
        if self.poisoned {
            drop_silencing_panics(compute);
            panic!("Runtime is poisoned after a panic inside a reactive callback");
        }
        let mut static_indices = OrderedIndexSet::with_capacity(static_deps.len());
        for dep in static_deps {
            if dep.runtime_id != self.id {
                if let Err(drop_payload) = catch_unwind(AssertUnwindSafe(move || drop(compute))) {
                    self.poison_and_reset();
                    drop_silencing_panics(drop_payload);
                }
                panic!("UntypedSignalId belongs to a different Runtime instance");
            }
            #[cfg(test)]
            {
                self.test_dep_record_ops += 1;
            }
            static_indices.insert(dep.index);
        }
        let index = self.signals.len();
        self.signals.push(SignalSlot {
            value: Box::new(()),
            version: 0,
            effect_subscribers: BTreeSet::new(),
            memo_subscribers: BTreeSet::new(),
            memo: Some(MemoInfo {
                compute: Some(Box::new(move |rt| Box::new(compute(rt)))),
                dependencies: Vec::new(),
                static_deps: static_indices.into_vec(),
                state: NodeState::Dirty,
                disposed: false,
                in_computing: false,
                in_checking: false,
            }),
        });
        // Route initial computation through `ensure_memo_clean` so declared dirty `static_deps`
        // are iteratively precleaned on the heap work stack before entering `compute`, while
        // preserving eager initial evaluation semantics.
        self.ensure_memo_clean(index);
        SignalId {
            runtime_id: self.id,
            index,
            _marker: PhantomData,
        }
    }

    /// Returns `true` if `id` refers to a live (non-disposed) derived memo whose cached value
    /// currently needs validation or recomputation (`Dirty` or `Check`).
    pub fn is_memo_dirty<T: 'static>(&self, id: SignalId<T>) -> bool {
        self.assert_not_poisoned();
        assert_eq!(
            id.runtime_id, self.id,
            "SignalId belongs to a different Runtime instance"
        );
        self.signals[id.index]
            .memo
            .as_ref()
            .is_some_and(|m| !m.disposed && m.state != NodeState::Clean)
    }

    /// Read a signal or memo's current value, pulling any dirty/check upstream memos first,
    /// and subscribing the currently running (non-disposed) memo or effect.
    pub fn get<T: 'static>(&mut self, id: SignalId<T>) -> &T {
        self.assert_not_poisoned();
        assert_eq!(
            id.runtime_id, self.id,
            "SignalId belongs to a different Runtime instance"
        );

        if self.signals[id.index].memo.is_some() {
            self.ensure_memo_clean(id.index);
            self.assert_not_poisoned();
        }

        if let Some(&consumer) = self.active_stack.last() {
            let sig_version = self.signals[id.index].version;
            match consumer {
                ActiveConsumer::Memo(memo_idx) => {
                    let is_disposed = self.signals[memo_idx]
                        .memo
                        .as_ref()
                        .is_none_or(|m| m.disposed);
                    if !is_disposed {
                        if let Some(deps) = self.active_memo_deps.last_mut() {
                            #[cfg(test)]
                            {
                                self.test_dep_record_ops += 1;
                            }
                            deps.record(id.index, sig_version);
                        }
                    }
                }
                ActiveConsumer::Effect(effect_idx) => {
                    if !self.effects[effect_idx].disposed {
                        self.signals[id.index].effect_subscribers.insert(effect_idx);
                        #[cfg(test)]
                        {
                            self.test_dep_record_ops += 1;
                        }
                        self.effects[effect_idx]
                            .dependencies
                            .record(id.index, sig_version);
                    }
                }
            }
        }

        self.signals[id.index]
            .value
            .downcast_ref::<T>()
            .expect("signal type mismatch")
    }

    /// Update a writable signal's value and notify downstream memos and effects.
    ///
    /// Panics if the runtime is poisoned, if `id` belongs to a different [`Runtime`],
    /// refers to a derived memo, or is called while computing a derived memo.
    pub fn set<T: 'static>(&mut self, id: SignalId<T>, value: T) {
        let rejection: Option<&'static str> = if self.poisoned {
            Some("Runtime is poisoned after a panic inside a reactive callback")
        } else if id.runtime_id != self.id {
            Some("SignalId belongs to a different Runtime instance")
        } else if self.signals[id.index].memo.is_some() {
            Some("cannot call `set` on a derived memo signal")
        } else if self
            .active_stack
            .iter()
            .any(|c| matches!(c, ActiveConsumer::Memo(_)))
        {
            Some("cannot call `set` while computing a derived memo")
        } else {
            None
        };
        if let Some(msg) = rejection {
            // Dispose the unaccepted `value` BEFORE panicking with the handle/API validation error
            // so a panicking `T::drop` cannot abort during unwind or mask the original handle error.
            if let Err(drop_payload) = catch_unwind(AssertUnwindSafe(move || drop(value))) {
                self.poison_and_reset();
                drop_silencing_panics(drop_payload);
            }
            panic!("{msg}");
        }

        let trigger_source = self
            .active_causal_stack
            .last()
            .copied()
            .unwrap_or(CAUSAL_EXTERNAL);

        let old_value = std::mem::replace(&mut self.signals[id.index].value, Box::new(value));
        self.signals[id.index].version = self.signals[id.index].version.wrapping_add(1);
        self.drop_guarded(old_value);

        self.propagate_signal_dirty(id.index, trigger_source);

        if self.batch_depth == 0 && !self.flushing {
            self.flush();
        }
    }

    /// Coalesce multiple signal updates into a single reactive flush pass.
    pub fn batch<R>(&mut self, f: impl FnOnce(&mut Runtime) -> R) -> R {
        if self.poisoned {
            drop_silencing_panics(f);
            panic!("Runtime is poisoned after a panic inside a reactive callback");
        }
        self.batch_depth += 1;
        let result = catch_unwind(AssertUnwindSafe(|| f(self)));
        self.batch_depth = self.batch_depth.saturating_sub(1);
        match result {
            Ok(val) => {
                if self.poisoned {
                    self.poison_and_reset();
                    drop_silencing_panics(val);
                    panic!("Runtime is poisoned after a panic inside a reactive callback");
                }
                if self.batch_depth == 0 && !self.flushing {
                    if let Err(payload) = catch_unwind(AssertUnwindSafe(|| self.flush())) {
                        self.poison_and_reset();
                        drop_silencing_panics(val);
                        resume_unwind(payload);
                    }
                }
                val
            }
            Err(payload) => {
                self.poison_and_reset();
                resume_unwind(payload);
            }
        }
    }

    /// Register a leaf side-effect observer and run it immediately once to capture its dependencies.
    /// Any `set()` triggered during the initial run is flushed cleanly after the callback exits.
    pub fn create_effect<F>(&mut self, f: F) -> EffectId
    where
        F: FnMut(&mut Runtime) + 'static,
    {
        if self.poisoned {
            drop_silencing_panics(f);
            panic!("Runtime is poisoned after a panic inside a reactive callback");
        }
        let index = self.effects.len();
        self.effects.push(EffectSlot {
            func: Some(Box::new(f)),
            dependencies: IndexedDeps::default(),
            pending_sources: None,
            pending: false,
            causal_gen: 0,
            state: NodeState::Dirty,
            disposed: false,
        });
        let parent_source = self
            .active_causal_stack
            .last()
            .copied()
            .unwrap_or(CAUSAL_EXTERNAL);
        let mut init_sources = OrderedIndexSet::with_capacity(1);
        init_sources.insert(parent_source);
        self.batch(|rt| rt.run_effect(index, init_sources));
        EffectId {
            runtime_id: self.id,
            index,
        }
    }

    /// Detach an effect from all upstream signals so it will no longer run.
    pub fn dispose_effect(&mut self, id: EffectId) {
        self.assert_not_poisoned();
        assert_eq!(
            id.runtime_id, self.id,
            "EffectId belongs to a different Runtime instance"
        );
        self.clear_effect_dependencies_releasing_storage(id.index);
        self.effects[id.index].pending_sources = None;
        self.effects[id.index].disposed = true;
        self.effects[id.index].state = NodeState::Clean;
        let old_func = self.effects[id.index].func.take();
        self.drop_guarded(old_func);
    }

    /// Detach a derived memo from all upstream signals so it will no longer recompute.
    pub fn dispose_memo<T: 'static>(&mut self, id: SignalId<T>) {
        self.assert_not_poisoned();
        assert_eq!(
            id.runtime_id, self.id,
            "SignalId belongs to a different Runtime instance"
        );
        self.clear_memo_dependencies(id.index);
        let old_compute = if let Some(memo) = self.signals[id.index].memo.as_mut() {
            memo.disposed = true;
            memo.state = NodeState::Clean;
            memo.compute.take()
        } else {
            None
        };
        self.drop_guarded(old_compute);
    }

    fn is_effect_cycle_capped(&self, effect_idx: usize) -> bool {
        self.cyclic_runs_in_flush
            .get(&effect_idx)
            .copied()
            .unwrap_or(0)
            >= self.max_cyclic_runs
    }

    fn push_causal_step(&mut self, effect_idx: usize, mut parents: Vec<usize>) -> usize {
        if parents.is_empty() {
            parents.push(CAUSAL_EXTERNAL);
        }
        let id = self.causal_nodes.len();
        self.causal_nodes.push(CausalNode::Step {
            effect_idx,
            parents,
        });
        self.effects[effect_idx].causal_gen = self.causal_flush_gen;
        id
    }

    fn is_effect_in_causal_graph(&self, effect_idx: usize) -> bool {
        self.effects[effect_idx].causal_gen == self.causal_flush_gen
    }

    /// Returns `true` if any causal path ending at `node_id` passes through `target_effect`.
    /// Fast-paths `CAUSAL_EXTERNAL` and effects absent from the current flush's causal graph in
    /// `O(1)` via generation stamps, and memoizes every `(node_id, target_effect)` result across
    /// the entire flush over immutable causal nodes so repeated queries reuse shared prefixes.
    fn causal_contains(&mut self, node_id: usize, target_effect: usize) -> bool {
        if node_id == CAUSAL_EXTERNAL || !self.is_effect_in_causal_graph(target_effect) {
            return false;
        }
        if let Some(&cached) = self.causal_contains_cache.get(&(node_id, target_effect)) {
            return cached;
        }
        let mut stack = vec![(node_id, false)];
        while let Some((cur, expanded)) = stack.pop() {
            if self
                .causal_contains_cache
                .contains_key(&(cur, target_effect))
            {
                continue;
            }
            if !expanded {
                #[cfg(test)]
                {
                    self.test_causal_node_visits += 1;
                }
            }
            match &self.causal_nodes[cur] {
                CausalNode::External => {
                    self.causal_contains_cache
                        .insert((cur, target_effect), false);
                }
                CausalNode::Step {
                    effect_idx,
                    parents,
                } => {
                    if *effect_idx == target_effect {
                        self.causal_contains_cache
                            .insert((cur, target_effect), true);
                        continue;
                    }
                    if !expanded {
                        stack.push((cur, true));
                        for &p in parents {
                            if !self.causal_contains_cache.contains_key(&(p, target_effect)) {
                                stack.push((p, false));
                            }
                        }
                    } else {
                        let hit = parents.iter().any(|&p| {
                            self.causal_contains_cache.get(&(p, target_effect)) == Some(&true)
                        });
                        self.causal_contains_cache.insert((cur, target_effect), hit);
                    }
                }
            }
        }
        self.causal_contains_cache
            .get(&(node_id, target_effect))
            .copied()
            .unwrap_or(false)
    }

    /// Prunes every causal path ending at `node_id` that passes through `forbidden_effect`.
    /// Returns `None` if no path avoiding `forbidden_effect` exists; otherwise returns a causal
    /// node preserving only the remaining acyclic paths. Results are memoized per flush across
    /// immutable `(node_id, forbidden_effect)` pairs.
    fn prune_causal_avoiding(&mut self, node_id: usize, forbidden_effect: usize) -> Option<usize> {
        if node_id == CAUSAL_EXTERNAL || !self.is_effect_in_causal_graph(forbidden_effect) {
            return Some(node_id);
        }
        if let Some(&cached) = self.causal_prune_cache.get(&(node_id, forbidden_effect)) {
            return cached;
        }
        let mut stack = vec![(node_id, false)];

        while let Some((cur, expanded)) = stack.pop() {
            if self
                .causal_prune_cache
                .contains_key(&(cur, forbidden_effect))
            {
                continue;
            }
            if !expanded {
                #[cfg(test)]
                {
                    self.test_causal_node_visits += 1;
                }
            }
            match self.causal_nodes[cur].clone() {
                CausalNode::External => {
                    self.causal_prune_cache
                        .insert((cur, forbidden_effect), Some(CAUSAL_EXTERNAL));
                }
                CausalNode::Step {
                    effect_idx,
                    parents,
                } => {
                    if effect_idx == forbidden_effect {
                        self.causal_prune_cache
                            .insert((cur, forbidden_effect), None);
                        continue;
                    }
                    if !expanded {
                        stack.push((cur, true));
                        for &p in &parents {
                            if !self.causal_prune_cache.contains_key(&(p, forbidden_effect)) {
                                stack.push((p, false));
                            }
                        }
                    } else {
                        let mut kept = OrderedIndexSet::with_capacity(parents.len());
                        for &p in &parents {
                            if let Some(pruned_p) = *self
                                .causal_prune_cache
                                .get(&(p, forbidden_effect))
                                .expect("parent computed first")
                            {
                                #[cfg(test)]
                                {
                                    self.test_source_dedup_checks += 1;
                                }
                                kept.insert(pruned_p);
                            }
                        }
                        let result = if kept.is_empty() {
                            None
                        } else if kept.as_slice() == parents.as_slice() {
                            Some(cur)
                        } else {
                            Some(self.push_causal_step(effect_idx, kept.into_vec()))
                        };
                        self.causal_prune_cache
                            .insert((cur, forbidden_effect), result);
                    }
                }
            }
        }
        *self
            .causal_prune_cache
            .get(&(node_id, forbidden_effect))
            .expect("root node pruned")
    }

    fn enqueue_effect(&mut self, effect_idx: usize, new_state: NodeState, trigger_source: usize) {
        if self.effects[effect_idx].disposed {
            return;
        }
        let qualified_source = if self.is_effect_cycle_capped(effect_idx) {
            let Some(pruned) = self.prune_causal_avoiding(trigger_source, effect_idx) else {
                return;
            };
            pruned
        } else {
            trigger_source
        };

        let cur_state = self.effects[effect_idx].state;
        let should_enqueue = match (cur_state, new_state) {
            (_, NodeState::Dirty) => {
                self.effects[effect_idx].state = NodeState::Dirty;
                true
            }
            (NodeState::Clean, NodeState::Check) => {
                self.effects[effect_idx].state = NodeState::Check;
                true
            }
            (NodeState::Check | NodeState::Dirty, NodeState::Check) | (_, NodeState::Clean) => {
                false
            }
        };

        let already_pending = self.effects[effect_idx].pending;
        if should_enqueue || already_pending {
            #[cfg(test)]
            {
                self.test_source_dedup_checks += 1;
            }
            self.effects[effect_idx]
                .pending_sources
                .get_or_insert_with(OrderedIndexSet::default)
                .insert(qualified_source);
            if !already_pending {
                self.effects[effect_idx].pending = true;
                self.pending_effects.push_back(effect_idx);
                #[cfg(test)]
                {
                    self.last_flush_effect_enqueues += 1;
                }
            }
        }
    }

    fn propagate_signal_dirty(&mut self, sig_idx: usize, trigger_source: usize) {
        #[cfg(test)]
        {
            self.last_propagation_memo_visits = 0;
        }

        let memo_subs: Vec<usize> = self.signals[sig_idx]
            .memo_subscribers
            .iter()
            .copied()
            .collect();
        let effect_subs: Vec<usize> = self.signals[sig_idx]
            .effect_subscribers
            .iter()
            .copied()
            .collect();

        let mut visited = HashSet::with_capacity(memo_subs.len());
        let mut sig_stack = Vec::with_capacity(memo_subs.len());

        // 1. Mark ALL direct memo subscribers as Dirty first and seed ONE shared visited set +
        //    work stack so shared downstream subgraphs are traversed once in O(V + E).
        for memo_idx in memo_subs {
            if let Some(memo) = self.signals[memo_idx].memo.as_mut() {
                if !memo.disposed {
                    memo.state = NodeState::Dirty;
                    if visited.insert(memo_idx) {
                        sig_stack.push(memo_idx);
                    }
                }
            }
        }

        // 2. Propagate Check downstream across all reachable memos using the shared visited set.
        while let Some(cur_sig) = sig_stack.pop() {
            #[cfg(test)]
            {
                self.last_propagation_memo_visits += 1;
            }
            let downstream_memos: Vec<usize> = self.signals[cur_sig]
                .memo_subscribers
                .iter()
                .copied()
                .collect();
            for memo_idx in downstream_memos {
                if !visited.insert(memo_idx) {
                    continue;
                }
                if let Some(memo) = self.signals[memo_idx].memo.as_mut() {
                    if !memo.disposed {
                        if memo.state == NodeState::Clean {
                            memo.state = NodeState::Check;
                        }
                        sig_stack.push(memo_idx);
                    }
                }
            }

            let downstream_effects: Vec<usize> = self.signals[cur_sig]
                .effect_subscribers
                .iter()
                .copied()
                .collect();
            for effect_idx in downstream_effects {
                self.enqueue_effect(effect_idx, NodeState::Check, trigger_source);
            }
        }

        // 3. Enqueue all direct effect subscribers as Dirty.
        for effect_idx in effect_subs {
            self.enqueue_effect(effect_idx, NodeState::Dirty, trigger_source);
        }
    }

    fn is_computing_memo(&self, memo_idx: usize) -> bool {
        self.signals[memo_idx]
            .memo
            .as_ref()
            .is_some_and(|m| m.in_computing)
    }

    fn is_checking_memo(&mut self, memo_idx: usize) -> bool {
        #[cfg(test)]
        {
            self.test_checking_lookup_ops += 1;
        }
        self.signals[memo_idx]
            .memo
            .as_ref()
            .is_some_and(|m| m.in_checking)
    }

    fn push_checking_memo(&mut self, memo_idx: usize) {
        if let Some(memo) = self.signals[memo_idx].memo.as_mut() {
            if !memo.in_checking {
                memo.in_checking = true;
                self.checking_memos.push(memo_idx);
            }
        }
    }

    fn pop_checking_memo(&mut self, memo_idx: usize) {
        let was_checking = self.signals[memo_idx]
            .memo
            .as_mut()
            .is_some_and(|m| std::mem::replace(&mut m.in_checking, false));
        if !was_checking {
            return;
        }
        if self.checking_memos.last() == Some(&memo_idx) {
            self.checking_memos.pop();
        } else if let Some(pos) = self.checking_memos.iter().rposition(|&x| x == memo_idx) {
            self.checking_memos.remove(pos);
        }
    }

    fn ensure_memo_clean(&mut self, root_memo: usize) {
        if self.is_computing_memo(root_memo) {
            self.poison_and_reset();
            panic!("cyclic dependency detected while computing memo");
        }
        // If an explicit `get(root_memo)` arrives while `root_memo` is mid-check (e.g. a
        // computing dependency read `root_memo`), we must not return its unverified stale
        // cache: recompute `root_memo` along its current branch (which will detect any real
        // cycle via `computing_memos`, or succeed cleanly if the current branch avoids it).
        if self.is_checking_memo(root_memo) {
            self.recompute_memo(root_memo);
            return;
        }
        let Some(root_state) = self.signals[root_memo]
            .memo
            .as_ref()
            .filter(|m| !m.disposed)
            .map(|m| m.state)
        else {
            return;
        };
        if root_state == NodeState::Clean {
            return;
        }

        let mut stack = vec![CleanTask::Visit(root_memo)];
        while let Some(task) = stack.pop() {
            match task {
                CleanTask::Visit(memo_idx) => {
                    let state = match self.signals[memo_idx].memo.as_ref() {
                        Some(m) if !m.disposed => m.state,
                        _ => continue,
                    };
                    match state {
                        NodeState::Clean => {}
                        NodeState::Dirty | NodeState::Check => {
                            if self.is_checking_memo(memo_idx) {
                                continue;
                            }
                            let (deps, static_deps) = self.signals[memo_idx]
                                .memo
                                .as_ref()
                                .map(|m| (m.dependencies.clone(), m.static_deps.clone()))
                                .unwrap_or_default();
                            let force_recompute = state == NodeState::Dirty;
                            if force_recompute && !static_deps.is_empty() {
                                self.push_checking_memo(memo_idx);
                                stack.push(CleanTask::PrecleanStatic {
                                    memo_idx,
                                    static_deps,
                                    dep_pos: 0,
                                });
                            } else if deps.is_empty() && force_recompute {
                                self.recompute_memo(memo_idx);
                            } else {
                                self.push_checking_memo(memo_idx);
                                stack.push(CleanTask::CheckDeps {
                                    memo_idx,
                                    deps,
                                    dep_pos: 0,
                                    force_recompute,
                                });
                            }
                        }
                    }
                }
                CleanTask::PrecleanStatic {
                    memo_idx,
                    static_deps,
                    dep_pos,
                } => {
                    let still_needs_work = self.signals[memo_idx]
                        .memo
                        .as_ref()
                        .is_some_and(|m| !m.disposed && m.state != NodeState::Clean);
                    if !still_needs_work {
                        self.pop_checking_memo(memo_idx);
                        continue;
                    }
                    if dep_pos >= static_deps.len() {
                        self.pop_checking_memo(memo_idx);
                        self.recompute_memo(memo_idx);
                        continue;
                    }
                    let sig_idx = static_deps[dep_pos];
                    if self.signals[sig_idx].memo.is_some() {
                        if self.is_computing_memo(sig_idx) || self.is_checking_memo(sig_idx) {
                            self.pop_checking_memo(memo_idx);
                            self.recompute_memo(memo_idx);
                            continue;
                        }
                        let dep_needs_clean = self.signals[sig_idx]
                            .memo
                            .as_ref()
                            .is_some_and(|m| !m.disposed && m.state != NodeState::Clean);
                        if dep_needs_clean {
                            stack.push(CleanTask::PrecleanStatic {
                                memo_idx,
                                static_deps,
                                dep_pos: dep_pos + 1,
                            });
                            stack.push(CleanTask::Visit(sig_idx));
                            continue;
                        }
                    }
                    stack.push(CleanTask::PrecleanStatic {
                        memo_idx,
                        static_deps,
                        dep_pos: dep_pos + 1,
                    });
                }
                CleanTask::CheckDeps {
                    memo_idx,
                    deps,
                    dep_pos,
                    force_recompute,
                } => {
                    // `memo_idx` may have been freshly recomputed (or disposed) via an explicit
                    // nested `get(memo_idx)` while one of its dependencies was computing.
                    let still_needs_work = self.signals[memo_idx]
                        .memo
                        .as_ref()
                        .is_some_and(|m| !m.disposed && m.state != NodeState::Clean);
                    if !still_needs_work {
                        self.pop_checking_memo(memo_idx);
                        continue;
                    }

                    if dep_pos >= deps.len() {
                        self.pop_checking_memo(memo_idx);
                        if force_recompute {
                            self.recompute_memo(memo_idx);
                        } else if let Some(memo) = self.signals[memo_idx].memo.as_mut() {
                            if !memo.disposed && memo.state == NodeState::Check {
                                memo.state = NodeState::Clean;
                            }
                        }
                        continue;
                    }

                    let (sig_idx, recorded_ver) = deps[dep_pos];
                    if self.signals[sig_idx].memo.is_some() {
                        if self.is_computing_memo(sig_idx) || self.is_checking_memo(sig_idx) {
                            // Upstream memo is mid-computation or mid-check; cannot validate
                            // against its old version, so recompute along the current branch.
                            self.pop_checking_memo(memo_idx);
                            self.recompute_memo(memo_idx);
                            continue;
                        }
                        let dep_needs_clean = self.signals[sig_idx]
                            .memo
                            .as_ref()
                            .is_some_and(|m| !m.disposed && m.state != NodeState::Clean);
                        if dep_needs_clean {
                            stack.push(CleanTask::CheckDeps {
                                memo_idx,
                                deps,
                                dep_pos,
                                force_recompute,
                            });
                            stack.push(CleanTask::Visit(sig_idx));
                            continue;
                        }
                    }

                    if self.signals[sig_idx].version != recorded_ver {
                        // If this memo declared static upstream deps, iteratively preclean any
                        // remaining dirty static upstreams before computing; otherwise stop
                        // immediately so discarded dynamic branches are never forced.
                        let static_deps = self.signals[memo_idx]
                            .memo
                            .as_ref()
                            .map(|m| m.static_deps.clone())
                            .unwrap_or_default();
                        if !static_deps.is_empty() {
                            stack.push(CleanTask::PrecleanStatic {
                                memo_idx,
                                static_deps,
                                dep_pos: 0,
                            });
                        } else {
                            self.pop_checking_memo(memo_idx);
                            self.recompute_memo(memo_idx);
                        }
                    } else {
                        stack.push(CleanTask::CheckDeps {
                            memo_idx,
                            deps,
                            dep_pos: dep_pos + 1,
                            force_recompute,
                        });
                    }
                }
            }
        }
    }

    fn recompute_memo(&mut self, memo_idx: usize) {
        if self.is_computing_memo(memo_idx) {
            self.poison_and_reset();
            panic!("cyclic dependency detected while computing memo");
        }
        if self.computing_memos.len() >= self.max_memo_depth {
            self.poison_and_reset();
            panic!(
                "memo evaluation depth limit ({}) exceeded",
                self.max_memo_depth
            );
        }

        let compute = match self.signals[memo_idx].memo.as_mut() {
            Some(memo) if !memo.disposed => memo.compute.take(),
            _ => return,
        };
        let Some(mut compute) = compute else {
            return;
        };

        self.computing_memos.push(memo_idx);
        if let Some(memo) = self.signals[memo_idx].memo.as_mut() {
            memo.in_computing = true;
        }
        self.active_stack.push(ActiveConsumer::Memo(memo_idx));
        self.active_memo_deps.push(IndexedDeps::default());

        let result = catch_unwind(AssertUnwindSafe(|| compute(self)));

        let new_deps = self
            .active_memo_deps
            .pop()
            .map(|mut d| d.release_storage())
            .unwrap_or_default();
        self.active_stack.pop();
        self.computing_memos.pop();
        if let Some(memo) = self.signals[memo_idx].memo.as_mut() {
            memo.in_computing = false;
        }

        match result {
            Ok(next_value) => {
                if self.poisoned {
                    self.poison_and_reset();
                    drop_silencing_panics(next_value);
                    drop_silencing_panics(compute);
                    panic!("Runtime is poisoned after a panic inside a reactive callback");
                }
                self.clear_memo_dependencies(memo_idx);
                let disposed = self.signals[memo_idx]
                    .memo
                    .as_ref()
                    .is_none_or(|m| m.disposed);
                if disposed {
                    if let Err(first_panic) =
                        catch_unwind(AssertUnwindSafe(move || drop(next_value)))
                    {
                        self.poison_and_reset();
                        drop_silencing_panics(compute);
                        resume_unwind(first_panic);
                    }
                    if let Err(compute_panic) =
                        catch_unwind(AssertUnwindSafe(move || drop(compute)))
                    {
                        self.poison_and_reset();
                        resume_unwind(compute_panic);
                    }
                    return;
                }
                for &(sig_idx, _) in &new_deps {
                    self.signals[sig_idx].memo_subscribers.insert(memo_idx);
                }
                let old_value = std::mem::replace(&mut self.signals[memo_idx].value, next_value);
                self.signals[memo_idx].version = self.signals[memo_idx].version.wrapping_add(1);
                if let Some(memo) = self.signals[memo_idx].memo.as_mut() {
                    memo.dependencies = new_deps;
                    memo.state = NodeState::Clean;
                    memo.compute = Some(compute);
                }
                self.drop_guarded(old_value);
            }
            Err(payload) => {
                self.poison_and_reset();
                drop_silencing_panics(compute);
                resume_unwind(payload);
            }
        }
    }

    fn flush(&mut self) {
        self.flushing = true;
        if !self.cyclic_runs_in_flush.is_empty() {
            let work = reset_hashmap_bounded(&mut self.cyclic_runs_in_flush);
            #[cfg(test)]
            {
                self.test_flush_clear_bucket_work += work;
            }
            let _ = work;
        }

        let result = catch_unwind(AssertUnwindSafe(|| {
            self.flush_loop();
        }));

        #[cfg(test)]
        if result.is_ok() {
            self.last_flush_cyclic_runs = self.cyclic_runs_in_flush.clone();
        }
        self.reset_flush_scratch();
        self.flushing = false;

        if let Err(payload) = result {
            self.poison_and_reset();
            resume_unwind(payload);
        }
    }

    fn flush_loop(&mut self) {
        while let Some(effect_idx) = self.pending_effects.pop_front() {
            self.effects[effect_idx].pending = false;
            let incoming_sources = self.effects[effect_idx]
                .pending_sources
                .take()
                .map(OrderedIndexSet::into_vec)
                .unwrap_or_else(|| vec![CAUSAL_EXTERNAL]);
            if self.effects[effect_idx].disposed
                || self.effects[effect_idx].state == NodeState::Clean
            {
                self.effects[effect_idx].state = NodeState::Clean;
                continue;
            }

            let is_capped = self.is_effect_cycle_capped(effect_idx);
            let mut qualified_sources = OrderedIndexSet::with_capacity(incoming_sources.len());
            let mut has_cyclic_source = false;
            for src in incoming_sources {
                if is_capped {
                    if let Some(pruned) = self.prune_causal_avoiding(src, effect_idx) {
                        #[cfg(test)]
                        {
                            self.test_source_dedup_checks += 1;
                        }
                        qualified_sources.insert(pruned);
                    }
                } else {
                    if !has_cyclic_source && self.causal_contains(src, effect_idx) {
                        has_cyclic_source = true;
                    }
                    #[cfg(test)]
                    {
                        self.test_source_dedup_checks += 1;
                    }
                    qualified_sources.insert(src);
                }
            }

            if qualified_sources.is_empty() {
                self.effects[effect_idx].state = NodeState::Clean;
                continue;
            }

            if self.effects[effect_idx].state == NodeState::Check {
                let deps = self.effects[effect_idx].dependencies.clone_list();
                let mut dep_changed = false;
                for (sig_idx, recorded_ver) in deps {
                    if self.signals[sig_idx].memo.is_some() {
                        self.ensure_memo_clean(sig_idx);
                    }
                    if self.signals[sig_idx].version != recorded_ver {
                        dep_changed = true;
                        break;
                    }
                }
                if !dep_changed && self.effects[effect_idx].state == NodeState::Check {
                    self.effects[effect_idx].state = NodeState::Clean;
                    continue;
                }
            }

            if has_cyclic_source {
                *self.cyclic_runs_in_flush.entry(effect_idx).or_insert(0) += 1;
            }
            self.run_effect(effect_idx, qualified_sources);
        }
    }

    fn clear_memo_dependencies(&mut self, memo_idx: usize) {
        let old_deps = self.signals[memo_idx]
            .memo
            .as_mut()
            .map(|m| std::mem::take(&mut m.dependencies))
            .unwrap_or_default();
        for (sig_idx, _) in old_deps {
            self.signals[sig_idx].memo_subscribers.remove(&memo_idx);
        }
    }

    fn clear_effect_dependencies(&mut self, effect_idx: usize) {
        let (old_deps, clear_work) = self.effects[effect_idx].dependencies.clear_and_take();
        #[cfg(test)]
        {
            self.test_dep_clear_bucket_work += clear_work;
        }
        let _ = clear_work;
        for (sig_idx, _) in old_deps {
            self.signals[sig_idx].effect_subscribers.remove(&effect_idx);
        }
    }

    fn clear_effect_dependencies_releasing_storage(&mut self, effect_idx: usize) {
        let old_deps = self.effects[effect_idx].dependencies.release_storage();
        for (sig_idx, _) in old_deps {
            self.signals[sig_idx].effect_subscribers.remove(&effect_idx);
        }
    }

    fn run_effect(&mut self, effect_idx: usize, mut incoming_sources: OrderedIndexSet) {
        if self.effects[effect_idx].disposed {
            return;
        }
        let Some(mut effect) = self.effects[effect_idx].func.take() else {
            return;
        };
        self.clear_effect_dependencies(effect_idx);
        self.effects[effect_idx].state = NodeState::Clean;

        if let Some(&enclosing) = self.active_causal_stack.last() {
            #[cfg(test)]
            {
                self.test_source_dedup_checks += 1;
            }
            incoming_sources.insert(enclosing);
        }
        let step_causal_id = self.push_causal_step(effect_idx, incoming_sources.into_vec());

        self.active_stack.push(ActiveConsumer::Effect(effect_idx));
        self.active_causal_stack.push(step_causal_id);

        let result = catch_unwind(AssertUnwindSafe(|| effect(self)));

        self.active_causal_stack.pop();
        self.active_stack.pop();

        match result {
            Ok(()) => {
                if self.poisoned {
                    self.poison_and_reset();
                    drop_silencing_panics(effect);
                    panic!("Runtime is poisoned after a panic inside a reactive callback");
                }
                if self.effects[effect_idx].disposed {
                    self.clear_effect_dependencies_releasing_storage(effect_idx);
                    self.drop_guarded(effect);
                } else {
                    self.effects[effect_idx].func = Some(effect);
                }
            }
            Err(payload) => {
                self.poison_and_reset();
                drop_silencing_panics(effect);
                resume_unwind(payload);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{OnceCell, RefCell};
    use std::rc::Rc;

    #[test]
    fn tracks_dependencies_and_notifies_only_subscribers() {
        let mut rt = Runtime::new();
        let count = rt.create_signal(1_i64);
        let unrelated = rt.create_signal(100_i64);

        let observed = Rc::new(RefCell::new(Vec::new()));
        let observed_clone = Rc::clone(&observed);

        rt.create_effect(move |rt| {
            let v = *rt.get(count);
            observed_clone.borrow_mut().push(v * 2);
        });

        assert_eq!(*observed.borrow(), vec![2]);
        rt.set(unrelated, 200);
        assert_eq!(*observed.borrow(), vec![2]);
        rt.set(count, 5);
        assert_eq!(*observed.borrow(), vec![2, 10]);
    }

    #[test]
    fn memo_handles_unequal_and_dynamic_conditional_diamonds_glitch_free() {
        let mut rt = Runtime::new();
        let a = rt.create_signal(0_i64);
        let b = rt.create_memo(move |rt| *rt.get(a));
        let c = rt.create_memo(move |rt| {
            let bv = *rt.get(b);
            if bv != 0 {
                bv
            } else {
                0
            }
        });

        let observed = Rc::new(RefCell::new(Vec::new()));
        let observed_clone = Rc::clone(&observed);
        rt.create_effect(move |rt| {
            let av = *rt.get(a);
            let cv = if av != 0 { *rt.get(c) } else { 0 };
            observed_clone.borrow_mut().push((av, cv));
        });

        assert_eq!(*observed.borrow(), vec![(0, 0)]);
        rt.set(a, 1);
        assert_eq!(*observed.borrow(), vec![(0, 0), (1, 1)]);
    }

    #[test]
    fn dynamic_dependency_flip_matches_in_both_read_orders() {
        for read_b_first in [false, true] {
            let mut rt = Runtime::new();
            let s = rt.create_signal(false);
            let g = rt.create_memo(move |rt| *rt.get(s));

            let a_cell: Rc<OnceCell<SignalId<i64>>> = Rc::new(OnceCell::new());
            let a_for_b = Rc::clone(&a_cell);
            let b = rt.create_memo(move |rt| {
                if *rt.get(s) {
                    let a_id = *a_for_b.get().expect("a initialized before s becomes true");
                    *rt.get(a_id)
                } else {
                    0
                }
            });
            let a = rt.create_memo(move |rt| if *rt.get(g) { 1 } else { *rt.get(b) });
            a_cell.set(a).unwrap();

            assert_eq!((*rt.get(a), *rt.get(b)), (0, 0));
            rt.set(s, true);
            if read_b_first {
                assert_eq!((*rt.get(b), *rt.get(a)), (1, 1));
            } else {
                assert_eq!((*rt.get(a), *rt.get(b)), (1, 1));
            }
        }
    }

    #[test]
    fn detects_dynamic_self_cycle_and_two_node_cycle_with_stale_cache() {
        // 1. Self-cycle after initial valid cached value
        let mut rt = Runtime::new();
        let flag = rt.create_signal(false);
        let self_cell: Rc<OnceCell<SignalId<i64>>> = Rc::new(OnceCell::new());
        let self_ref = Rc::clone(&self_cell);
        let m = rt.create_memo(move |rt| {
            if *rt.get(flag) {
                let id = *self_ref.get().unwrap();
                *rt.get(id) + 1
            } else {
                0
            }
        });
        self_cell.set(m).unwrap();
        assert_eq!(*rt.get(m), 0);
        rt.set(flag, true);
        let err = catch_unwind(AssertUnwindSafe(|| {
            let _ = *rt.get(m);
        }));
        assert!(err.is_err(), "expected panic on dynamic memo self-cycle");
        assert!(rt.is_poisoned());

        // 2. Two-node dynamic cycle after valid cached values
        let mut rt2 = Runtime::new();
        let flip = rt2.create_signal(false);
        let m1_cell: Rc<OnceCell<SignalId<i64>>> = Rc::new(OnceCell::new());
        let m1_ref = Rc::clone(&m1_cell);
        let m2 = rt2.create_memo(move |rt| {
            if *rt.get(flip) {
                *rt.get(*m1_ref.get().unwrap()) + 1
            } else {
                10
            }
        });
        let m1 = rt2.create_memo(move |rt| if *rt.get(flip) { *rt.get(m2) + 1 } else { 5 });
        m1_cell.set(m1).unwrap();
        assert_eq!((*rt2.get(m1), *rt2.get(m2)), (5, 10));
        rt2.set(flip, true);
        let err2 = catch_unwind(AssertUnwindSafe(|| {
            let _ = *rt2.get(m1);
        }));
        assert!(
            err2.is_err(),
            "expected panic on two-node dynamic memo cycle"
        );
        assert!(rt2.is_poisoned());
    }

    #[test]
    fn static_long_memo_chain_pulls_iteratively_and_dynamic_depth_is_bounded() {
        // Long static chain (600 memos > max_memo_depth=32) succeeds iteratively.
        let mut rt = Runtime::with_limits(DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT, 32);
        let root = rt.create_signal(1_i64);
        let mut cur = root;
        for _ in 0..600 {
            let prev = cur;
            cur = rt.create_memo(move |rt| *rt.get(prev) + 1);
        }
        assert_eq!(*rt.get(cur), 601);
        rt.set(root, 10);
        assert_eq!(*rt.get(cur), 610);

        // True dynamic nested pulls exceeding max_memo_depth panic cleanly before stack overflow.
        let mut rt2 = Runtime::with_limits(DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT, 8);
        let enable = rt2.create_signal(false);
        let mut prev_opt: Option<SignalId<i64>> = None;
        for _ in 0..12 {
            let prev = prev_opt;
            let m = rt2.create_memo(move |rt| {
                if *rt.get(enable) {
                    if let Some(p) = prev {
                        *rt.get(p) + 1
                    } else {
                        1
                    }
                } else {
                    0
                }
            });
            prev_opt = Some(m);
        }
        let top = prev_opt.unwrap();
        assert_eq!(*rt2.get(top), 0);
        rt2.set(enable, true);
        let err = catch_unwind(AssertUnwindSafe(|| {
            let _ = *rt2.get(top);
        }));
        assert!(err.is_err(), "expected memo depth limit error");
        assert!(rt2.is_poisoned());
    }

    #[test]
    fn batch_with_many_writes_and_memo_reads_never_drops_updates() {
        let mut rt = Runtime::new();
        let a = rt.create_signal(0_i64);
        let b = rt.create_memo(move |rt| *rt.get(a));

        rt.batch(|rt| {
            for i in 1..=50_i64 {
                rt.set(a, i);
                assert_eq!(*rt.get(b), i);
            }
        });

        assert_eq!(*rt.get(a), 50);
        assert_eq!(*rt.get(b), 50);
    }

    #[test]
    fn notifies_more_than_1024_independent_subscribers() {
        let mut rt = Runtime::new();
        let root = rt.create_signal(0_i64);
        let total = Rc::new(RefCell::new(0_usize));

        for _ in 0..1200 {
            let total_clone = Rc::clone(&total);
            rt.create_effect(move |rt| {
                if *rt.get(root) == 1 {
                    *total_clone.borrow_mut() += 1;
                }
            });
        }

        assert_eq!(*total.borrow(), 0);
        rt.set(root, 1);
        assert_eq!(*total.borrow(), 1200);
    }

    #[test]
    fn cleans_up_stale_dynamic_subscriptions_and_supports_dispose() {
        let mut rt = Runtime::new();
        let flag = rt.create_signal(true);
        let left = rt.create_signal(1_i64);
        let right = rt.create_signal(10_i64);

        let runs = Rc::new(RefCell::new(0_usize));
        let runs_clone = Rc::clone(&runs);
        let effect = rt.create_effect(move |rt| {
            let _ = if *rt.get(flag) {
                *rt.get(left)
            } else {
                *rt.get(right)
            };
            *runs_clone.borrow_mut() += 1;
        });
        assert_eq!(*runs.borrow(), 1);

        rt.set(flag, false);
        assert_eq!(*runs.borrow(), 2);

        rt.set(left, 2);
        assert_eq!(*runs.borrow(), 2);

        rt.dispose_effect(effect);
        rt.set(right, 20);
        assert_eq!(*runs.borrow(), 2);
    }

    #[test]
    fn self_disposed_effect_reading_signal_leaves_no_subscriptions() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(false);
        let other = rt.create_signal(1_i64);
        let id_cell: Rc<OnceCell<EffectId>> = Rc::new(OnceCell::new());
        let id_ref = Rc::clone(&id_cell);

        let eff = rt.create_effect(move |rt| {
            if *rt.get(trigger) {
                let id = *id_ref.get().unwrap();
                rt.dispose_effect(id);
                let _ = *rt.get(other);
            }
        });
        id_cell.set(eff).unwrap();

        rt.set(trigger, true);

        assert!(rt.effects[eff.index].disposed);
        assert!(rt.effects[eff.index].dependencies.is_empty());
        assert!(!rt.signals[trigger.index]
            .effect_subscribers
            .contains(&eff.index));
        assert!(!rt.signals[other.index]
            .effect_subscribers
            .contains(&eff.index));
    }

    #[test]
    fn unwind_in_batch_effect_or_memo_poisons_and_resets_runtime() {
        // 1. Nested batch unwind
        let mut rt1 = Runtime::new();
        let s1 = rt1.create_signal(0_i64);
        let err = catch_unwind(AssertUnwindSafe(|| {
            rt1.batch(|rt| {
                rt.batch(|_rt| {
                    panic!("nested batch boom");
                });
            });
        }));
        assert!(err.is_err());
        assert!(rt1.is_poisoned());
        assert_eq!(rt1.batch_depth, 0);
        assert!(!rt1.flushing);
        assert!(catch_unwind(AssertUnwindSafe(|| rt1.set(s1, 1))).is_err());

        // 2. Initial effect unwind
        let mut rt2 = Runtime::new();
        let s2 = rt2.create_signal(0_i64);
        let err = catch_unwind(AssertUnwindSafe(|| {
            rt2.create_effect(|_| panic!("initial effect boom"));
        }));
        assert!(err.is_err());
        assert!(rt2.is_poisoned());
        assert!(rt2.active_stack.is_empty());
        assert!(catch_unwind(AssertUnwindSafe(|| rt2.set(s2, 1))).is_err());

        // 3. Flush effect unwind
        let mut rt3 = Runtime::new();
        let s3 = rt3.create_signal(0_i64);
        rt3.create_effect(move |rt| {
            if *rt.get(s3) > 0 {
                panic!("flush effect boom");
            }
        });
        let err = catch_unwind(AssertUnwindSafe(|| rt3.set(s3, 1)));
        assert!(err.is_err());
        assert!(rt3.is_poisoned());
        assert!(!rt3.flushing);
        assert!(rt3.active_stack.is_empty());
        assert!(catch_unwind(AssertUnwindSafe(|| rt3.set(s3, 2))).is_err());

        // 4. Memo recomputation unwind
        let mut rt4 = Runtime::new();
        let s4 = rt4.create_signal(0_i64);
        let m4 = rt4.create_memo(move |rt| {
            let v = *rt.get(s4);
            if v > 0 {
                panic!("memo boom");
            }
            v
        });
        rt4.set(s4, 1);
        let err = catch_unwind(AssertUnwindSafe(|| {
            let _ = *rt4.get(m4);
        }));
        assert!(err.is_err());
        assert!(rt4.is_poisoned());
        assert!(rt4.computing_memos.is_empty());
        assert!(rt4.active_stack.is_empty());
        assert!(catch_unwind(AssertUnwindSafe(|| rt4.set(s4, 2))).is_err());
    }

    #[test]
    fn terminates_safely_on_cyclic_effect_updates() {
        let mut rt = Runtime::new();
        let x = rt.create_signal(0_i64);
        let y = rt.create_signal(0_i64);

        rt.create_effect(move |rt| {
            let xv = *rt.get(x);
            rt.set(y, xv + 1);
        });
        rt.create_effect(move |rt| {
            let yv = *rt.get(y);
            rt.set(x, yv + 1);
        });

        rt.set(x, 1);
    }

    #[test]
    fn initial_effect_self_update_converges_immediately() {
        let mut rt = Runtime::new();
        let x = rt.create_signal(0_i64);

        rt.create_effect(move |rt| {
            let cur = *rt.get(x);
            if cur < 3 {
                rt.set(x, cur + 1);
            }
        });

        assert_eq!(*rt.get(x), 3);
        assert_eq!(*rt.get(x), 3);
    }

    #[test]
    fn observer_during_flush_respects_per_effect_cap() {
        let mut rt = Runtime::new();
        let start = rt.create_signal(false);
        let x = rt.create_signal(0_i64);

        let last_seen = Rc::new(RefCell::new(0_i64));
        let last_seen_clone = Rc::clone(&last_seen);
        rt.create_effect(move |rt| {
            *last_seen_clone.borrow_mut() = *rt.get(x);
        });

        rt.create_effect(move |rt| {
            if *rt.get(start) {
                let cur = *rt.get(x);
                if cur < 40 {
                    rt.set(x, cur + 1);
                }
            }
        });

        rt.set(start, true);
        let expected = (1 + DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT) as i64;
        assert_eq!(*rt.get(x), expected);
        assert_eq!(*last_seen.borrow(), expected);
    }

    #[test]
    fn coalesced_independent_update_reaches_cycle_exhausted_effect() {
        // Test both cap=1 (exact FIFO order A, I0, W, I1, A, I2, W), reverse enqueue order,
        // memo-mediated wakeups, and production cap=32.
        for (cap, reverse_order, via_memo) in [
            (1, false, false),
            (1, true, false),
            (1, false, true),
            (DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT, false, false),
        ] {
            let mut rt = Runtime::with_limits(cap, DEFAULT_MAX_MEMO_DEPTH);
            let x = rt.create_signal(0_i64);
            let m = rt.create_signal(0_i64);
            let q = rt.create_signal(0_i64);
            let q_view = if via_memo {
                rt.create_memo(move |rt| *rt.get(q))
            } else {
                q
            };
            let x_view = if via_memo {
                rt.create_memo(move |rt| *rt.get(x))
            } else {
                x
            };

            let chain_len = cap * 2 + 1;
            let chain: Vec<SignalId<bool>> =
                (0..=chain_len).map(|_| rt.create_signal(false)).collect();

            let a_observed = Rc::new(RefCell::new(0_i64));
            let a_obs_clone = Rc::clone(&a_observed);
            rt.create_effect(move |rt| {
                let xv = *rt.get(x_view);
                *a_obs_clone.borrow_mut() = xv;
                if xv > 0 {
                    rt.set(m, xv);
                }
            });

            rt.create_effect(move |rt| {
                let mv = *rt.get(m);
                let qv = *rt.get(q_view);
                if qv == 100 {
                    rt.set(x, 100);
                } else if mv > 0 {
                    rt.set(x, mv + 1);
                }
            });

            for i in 0..chain_len {
                let prev = chain[i];
                let next = chain[i + 1];
                let is_last = i + 1 == chain_len;
                rt.create_effect(move |rt| {
                    if *rt.get(prev) {
                        if is_last {
                            rt.set(q, 100);
                        } else {
                            rt.set(next, true);
                        }
                    }
                });
            }

            rt.batch(|rt| {
                if reverse_order {
                    rt.set(chain[0], true);
                    rt.set(x, 1);
                } else {
                    rt.set(x, 1);
                    rt.set(chain[0], true);
                }
            });

            assert_eq!(
                *a_observed.borrow(),
                100,
                "failed for cap={cap}, reverse={reverse_order}, via_memo={via_memo}"
            );
            assert_eq!(*rt.get(x), 100);
        }
    }

    #[test]
    fn single_effect_can_write_many_distinct_signals_without_dropping_updates() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(false);
        let targets: Vec<SignalId<i64>> = (0..40).map(|_| rt.create_signal(0_i64)).collect();
        let targets_clone = targets.clone();

        rt.create_effect(move |rt| {
            if *rt.get(trigger) {
                for (idx, &sig) in targets_clone.iter().enumerate() {
                    rt.set(sig, (idx + 1) as i64);
                }
            }
        });

        rt.set(trigger, true);
        for (idx, &sig) in targets.iter().enumerate() {
            assert_eq!(*rt.get(sig), (idx + 1) as i64);
        }
    }

    #[test]
    fn long_acyclic_chain_through_intermediate_writer_delivers_final_value() {
        let mut rt = Runtime::new();
        let x = rt.create_signal(0_i64);
        let y = rt.create_signal(0_i64);
        let stages: Vec<SignalId<bool>> = (0..=33).map(|_| rt.create_signal(false)).collect();

        let last_seen = Rc::new(RefCell::new(0_i64));
        let last_seen_clone = Rc::clone(&last_seen);
        rt.create_effect(move |rt| {
            *last_seen_clone.borrow_mut() = *rt.get(y);
        });

        rt.create_effect(move |rt| {
            let v = *rt.get(x);
            rt.set(y, v);
        });

        for i in 1..=33_usize {
            let prev = stages[i - 1];
            let next = stages[i];
            rt.create_effect(move |rt| {
                if *rt.get(prev) {
                    rt.set(x, i as i64);
                    rt.set(next, true);
                }
            });
        }

        rt.set(stages[0], true);
        assert_eq!(*rt.get(x), 33);
        assert_eq!(*rt.get(y), 33);
        assert_eq!(*last_seen.borrow(), 33);
    }

    #[test]
    #[should_panic(expected = "while computing a derived memo")]
    fn rejects_set_inside_memo_computation() {
        let mut rt = Runtime::new();
        let s = rt.create_signal(0_i64);
        let _memo = rt.create_memo(move |rt| {
            let v = *rt.get(s);
            rt.set(s, v + 1);
            v
        });
    }

    #[test]
    fn terminates_safely_on_cycle_through_memo_and_cascaded_cycles() {
        let mut rt = Runtime::new();
        let s = rt.create_signal(0_i64);
        let m = rt.create_memo(move |rt| *rt.get(s) + 1);
        rt.create_effect(move |rt| {
            let mv = *rt.get(m);
            rt.set(s, mv);
        });
        assert!(*rt.get(s) >= DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT as i64);
    }

    #[test]
    fn eight_stage_cascaded_two_cycles_obey_rfc_execution_bound() {
        let stages = 8;
        let mut rt = Runtime::new();
        let cap = rt.max_cyclic_runs;
        assert_eq!(cap, 32);
        let head = rt.create_signal(0_i64);
        let mut prev_out = head;
        let total_runs = Rc::new(RefCell::new(0_usize));
        for _ in 0..stages {
            let a = rt.create_signal(0_i64);
            let b = rt.create_signal(0_i64);
            let src = prev_out;
            let runs_a = Rc::clone(&total_runs);
            rt.create_effect(move |rt| {
                *runs_a.borrow_mut() += 1;
                let v = (*rt.get(src)).saturating_add(*rt.get(b));
                rt.set(a, v.saturating_add(1));
            });
            let runs_b = Rc::clone(&total_runs);
            rt.create_effect(move |rt| {
                *runs_b.borrow_mut() += 1;
                let v = *rt.get(a);
                rt.set(b, v.saturating_add(1));
            });
            prev_out = b;
        }
        let tail = prev_out;
        let tail_before = *rt.get(tail);
        *total_runs.borrow_mut() = 0;

        rt.set(head, 1);

        assert!(
            *rt.get(tail) > tail_before,
            "head update must propagate through all 8 cascaded stages to tail"
        );
        assert_eq!(rt.last_flush_cyclic_runs.len(), 2 * stages);
        assert!(rt.last_flush_cyclic_runs.values().all(|&runs| runs <= cap));
        let total_runs = *total_runs.borrow();
        assert!(
            total_runs <= 4 * stages * cap,
            "{total_runs} effect executions exceeded the RFC bound of {}",
            4 * stages * cap
        );
    }

    #[test]
    fn detects_dynamic_cycle_regardless_of_check_first_or_dirty_first_read_order() {
        for read_a_first in [true, false] {
            let mut rt = Runtime::new();
            let s = rt.create_signal(false);
            let a_cell: Rc<OnceCell<SignalId<i64>>> = Rc::new(OnceCell::new());
            let a_ref = Rc::clone(&a_cell);
            let b = rt.create_memo(move |rt| {
                if *rt.get(s) {
                    *rt.get(*a_ref.get().unwrap()) + 1
                } else {
                    0
                }
            });
            let a = rt.create_memo(move |rt| *rt.get(b) + 1);
            a_cell.set(a).unwrap();

            assert_eq!((*rt.get(b), *rt.get(a)), (0, 1));
            rt.set(s, true);

            let res = catch_unwind(AssertUnwindSafe(|| {
                if read_a_first {
                    let _ = *rt.get(a);
                } else {
                    let _ = *rt.get(b);
                }
            }));
            assert!(
                res.is_err(),
                "expected cycle panic for read_a_first={read_a_first}"
            );
            assert!(rt.is_poisoned());
            assert!(rt.checking_memos.is_empty());
            assert!(rt.computing_memos.is_empty());
        }
    }

    #[test]
    fn simultaneously_dirty_static_memo_chains_pull_iteratively_without_forcing_dead_branches() {
        // 1. Both operand orders (`d_{i-1} + s` and `s + d_{i-1}`) on 3-stage (cap=2)
        //    and 600-stage shared-root chains (cap=4) pull iteratively and yield 6 / 1200.
        for root_first in [false, true] {
            let mut rt = Runtime::with_limits(DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT, 2);
            let s = rt.create_signal(1_i64);
            let d0 = rt.create_memo_with_deps(&[s.untyped()], move |rt| *rt.get(s));
            let d1 = rt.create_memo_with_deps(&[s.untyped(), d0.untyped()], move |rt| {
                let (first, second) = if root_first { (s, d0) } else { (d0, s) };
                let a = *rt.get(first);
                let b = *rt.get(second);
                a + b
            });
            let d2 = rt.create_memo_with_deps(&[s.untyped(), d1.untyped()], move |rt| {
                let (first, second) = if root_first { (s, d1) } else { (d1, s) };
                let a = *rt.get(first);
                let b = *rt.get(second);
                a + b
            });
            assert_eq!(*rt.get(d2), 3);
            rt.set(s, 2);
            assert_eq!(*rt.get(d2), 6, "3-stage failed for root_first={root_first}");

            let mut rt2 = Runtime::with_limits(DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT, 4);
            let root = rt2.create_signal(1_i64);
            let mut prev = rt2.create_memo_with_deps(&[root.untyped()], move |rt| *rt.get(root));
            for _ in 1..600 {
                let p = prev;
                prev = rt2.create_memo_with_deps(&[root.untyped(), p.untyped()], move |rt| {
                    let (first, second) = if root_first { (root, p) } else { (p, root) };
                    let a = *rt.get(first);
                    let b = *rt.get(second);
                    a + b
                });
            }
            assert_eq!(*rt2.get(prev), 600);
            rt2.set(root, 2);
            assert_eq!(
                *rt2.get(prev),
                1200,
                "600-stage failed for root_first={root_first}"
            );
        }

        // 3. Batch update of multiple roots followed by direct tail read
        let mut rt3 = Runtime::with_limits(DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT, 2);
        let r1 = rt3.create_signal(1_i64);
        let r2 = rt3.create_signal(10_i64);
        let m0 = rt3.create_memo(move |rt| *rt.get(r1));
        let m1 = rt3.create_memo(move |rt| *rt.get(m0) + *rt.get(r2));
        let m2 = rt3.create_memo(move |rt| *rt.get(m1) + *rt.get(r1));
        assert_eq!(*rt3.get(m2), 12);
        rt3.batch(|rt| {
            rt.set(r1, 3);
            rt.set(r2, 20);
        });
        assert_eq!(*rt3.get(m2), 26);

        // 4. Discarded dynamic branch after changed guard signal is NEVER forced
        let mut rt4 = Runtime::new();
        let guard = rt4.create_signal(false);
        let dead_ran = Rc::new(RefCell::new(0usize));
        let dead_ran_clone = Rc::clone(&dead_ran);
        let dead = rt4.create_memo(move |rt| {
            if *rt.get(guard) {
                *dead_ran_clone.borrow_mut() += 1;
                panic!("discarded dynamic branch must not be forced");
            }
            42
        });
        let selector = rt4.create_memo(move |rt| if *rt.get(guard) { 1 } else { *rt.get(dead) });
        assert_eq!(*rt4.get(selector), 42);
        rt4.set(guard, true);
        assert_eq!(*rt4.get(selector), 1);
        assert_eq!(*dead_ran.borrow(), 0);
    }

    #[test]
    fn outer_catch_unwind_cannot_commit_memo_or_flush_batch_after_poison() {
        // 1. Outer memo catches inner memo panic and returns fallback -> must NOT commit
        let mut rt = Runtime::new();
        let flag = rt.create_signal(false);
        let inner = rt.create_memo(move |rt| {
            if *rt.get(flag) {
                panic!("inner memo boom");
            }
            1_i64
        });
        let outer =
            rt.create_memo(
                move |rt| match catch_unwind(AssertUnwindSafe(|| *rt.get(inner))) {
                    Ok(v) => v + 10,
                    Err(_) => 999,
                },
            );
        assert_eq!(*rt.get(outer), 11);
        let outer_ver_before = rt.signals[outer.index].version;
        rt.set(flag, true);
        let res = catch_unwind(AssertUnwindSafe(|| {
            let _ = *rt.get(outer);
        }));
        assert!(res.is_err(), "outer memo must fail when runtime poisoned");
        assert!(rt.is_poisoned());
        assert_eq!(rt.signals[outer.index].version, outer_ver_before);
        assert!(rt.active_stack.is_empty());
        assert!(rt.computing_memos.is_empty());

        // 2. Outer batch catches inner panic -> must NOT flush downstream effects
        let mut rt2 = Runtime::new();
        let s = rt2.create_signal(0_i64);
        let observed = Rc::new(RefCell::new(0_i64));
        let obs_clone = Rc::clone(&observed);
        rt2.create_effect(move |rt| {
            *obs_clone.borrow_mut() = *rt.get(s);
        });
        let bad = rt2.create_memo(move |rt| {
            let v = *rt.get(s);
            if v > 0 {
                panic!("inner boom");
            }
            v
        });
        let res2 = catch_unwind(AssertUnwindSafe(|| {
            rt2.batch(|rt| {
                rt.set(s, 5);
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    let _ = *rt.get(bad);
                }));
            });
        }));
        assert!(res2.is_err(), "outer batch must fail when runtime poisoned");
        assert!(rt2.is_poisoned());
        assert_eq!(
            *observed.borrow(),
            0,
            "poisoned batch must not flush effects"
        );
        assert_eq!(rt2.batch_depth, 0);
        assert!(!rt2.flushing);
    }

    #[test]
    fn self_disposed_memo_reading_signal_leaves_no_subscriptions_and_keeps_cache() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(false);
        let other = rt.create_signal(7_i64);
        let id_cell: Rc<OnceCell<SignalId<i64>>> = Rc::new(OnceCell::new());
        let id_ref = Rc::clone(&id_cell);

        let memo = rt.create_memo(move |rt| {
            if *rt.get(trigger) {
                let id = *id_ref.get().unwrap();
                rt.dispose_memo(id);
                let _ = *rt.get(other);
                99
            } else {
                10
            }
        });
        id_cell.set(memo).unwrap();

        assert_eq!(*rt.get(memo), 10);
        let ver_before = rt.signals[memo.index].version;

        rt.set(trigger, true);
        assert_eq!(*rt.get(memo), 10);
        assert_eq!(rt.signals[memo.index].version, ver_before);
        let info = rt.signals[memo.index].memo.as_ref().unwrap();
        assert!(info.disposed);
        assert!(info.dependencies.is_empty());
        assert!(!rt.signals[trigger.index]
            .memo_subscribers
            .contains(&memo.index));
        assert!(!rt.signals[other.index]
            .memo_subscribers
            .contains(&memo.index));
    }

    #[test]
    fn propagation_visits_shared_root_chain_in_linear_time() {
        let mut rt = Runtime::new();
        let s = rt.create_signal(1_i64);
        let mut prev = rt.create_memo_with_deps(&[s.untyped()], move |rt| *rt.get(s));
        for _ in 1..600 {
            let p = prev;
            prev = rt.create_memo_with_deps(&[s.untyped(), p.untyped()], move |rt| {
                *rt.get(s) + *rt.get(p)
            });
        }
        let observed = Rc::new(RefCell::new(0_i64));
        let obs_clone = Rc::clone(&observed);
        let runs = Rc::new(RefCell::new(0_usize));
        let runs_clone = Rc::clone(&runs);
        let tail = prev;
        rt.create_effect(move |rt| {
            *obs_clone.borrow_mut() = *rt.get(tail);
            *runs_clone.borrow_mut() += 1;
        });
        assert_eq!(*observed.borrow(), 600);
        assert_eq!(*runs.borrow(), 1);

        // Single write to `s` has 600 direct memo subscribers forming a shared chain.
        // O(V+E) propagation visits each reachable memo exactly once (600, not 180,300).
        rt.set(s, 2);
        assert_eq!(rt.last_propagation_memo_visits, 600);
        assert_eq!(*observed.borrow(), 1200);
        assert_eq!(*runs.borrow(), 2);
    }

    #[test]
    fn high_fanout_effect_notification_enqueues_and_flushes_in_fifo_order() {
        const N: usize = 4_000;
        let mut rt = Runtime::new();
        let s = rt.create_signal(0_i64);
        let order = Rc::new(RefCell::new(Vec::with_capacity(N)));

        for i in 0..N {
            let order_clone = Rc::clone(&order);
            rt.create_effect(move |rt| {
                let v = *rt.get(s);
                if v > 0 {
                    order_clone.borrow_mut().push((i, v));
                }
            });
        }
        assert!(order.borrow().is_empty());

        rt.last_flush_effect_enqueues = 0;
        // Write inside a batch twice to also exercise O(1) pending_effect_set deduplication.
        rt.batch(|rt| {
            rt.set(s, 1);
            rt.set(s, 2);
        });

        assert_eq!(rt.last_flush_effect_enqueues, N);
        let observed = order.borrow();
        assert_eq!(observed.len(), N);
        for (idx, &(eff_i, val)) in observed.iter().enumerate() {
            assert_eq!((eff_i, val), (idx, 2));
        }
    }

    #[test]
    fn flush_causal_and_source_dedup_scale_linearly_on_fanout_chain_and_convergence() {
        // 1. Independent fan-out: N vs 2N external triggers -> 0 causal node visits, 0 mark inits,
        //    strictly linear source dedup checks (2x when N doubles).
        let run_fanout = |n: usize| -> (usize, usize, usize, usize) {
            let mut rt = Runtime::new();
            let s = rt.create_signal(0_i64);
            let runs = Rc::new(RefCell::new(0_usize));
            for _ in 0..n {
                let r = Rc::clone(&runs);
                rt.create_effect(move |rt| {
                    let _ = *rt.get(s);
                    *r.borrow_mut() += 1;
                });
            }
            *runs.borrow_mut() = 0;
            rt.reset_perf_counters();
            rt.set(s, 1);
            let total_runs = *runs.borrow();
            (
                total_runs,
                rt.test_causal_node_visits,
                rt.test_causal_mark_inits,
                rt.test_source_dedup_checks,
            )
        };
        let (r1, v1, m1, d1) = run_fanout(100);
        let (r2, v2, m2, d2) = run_fanout(200);
        assert_eq!((r1, r2), (100, 200));
        assert_eq!(
            (v1, v2),
            (0, 0),
            "external fan-out must never scan causal DAG"
        );
        assert_eq!(
            (m1, m2),
            (0, 0),
            "external fan-out must never init mark arrays"
        );
        assert_eq!(
            d2,
            d1 * 2,
            "source dedup checks must scale linearly: {d1} vs {d2}"
        );

        // 2. Acyclic long chain: e_0 -> e_1 -> ... -> e_{N-1}, N vs 2N -> 0 causal visits & inits!
        let run_chain = |n: usize| -> (i64, usize, usize, usize) {
            let mut rt = Runtime::new();
            let sigs: Vec<_> = (0..=n).map(|_| rt.create_signal(0_i64)).collect();
            for i in 0..n {
                let src = sigs[i];
                let dst = sigs[i + 1];
                rt.create_effect(move |rt| {
                    let v = *rt.get(src);
                    if v > 0 {
                        rt.set(dst, v + 1);
                    }
                });
            }
            rt.reset_perf_counters();
            rt.set(sigs[0], 1);
            (
                *rt.get(sigs[n]),
                rt.test_causal_node_visits,
                rt.test_causal_mark_inits,
                rt.test_source_dedup_checks,
            )
        };
        let (f1, cv1, cm1, cd1) = run_chain(80);
        let (f2, cv2, cm2, cd2) = run_chain(160);
        assert_eq!((f1, f2), (81, 161));
        assert_eq!(
            (cv1, cv2),
            (0, 0),
            "acyclic chain must fast-path causal_contains"
        );
        assert_eq!(
            (cm1, cm2),
            (0, 0),
            "acyclic chain must not init full-graph marks"
        );
        assert_eq!(
            cd2,
            cd1 * 2,
            "chain dedup checks must scale linearly: {cd1} vs {cd2}"
        );

        // 3. Multi-writer convergence: N writers all update one shared signal consumed by sink.
        let run_converge = |n: usize| -> (i64, usize, usize, usize) {
            let mut rt = Runtime::new();
            let root = rt.create_signal(0_i64);
            let shared = rt.create_signal(0_i64);
            for i in 0..n {
                rt.create_effect(move |rt| {
                    let v = *rt.get(root);
                    if v > 0 {
                        rt.set(shared, v + i as i64);
                    }
                });
            }
            let sink_val = Rc::new(RefCell::new(0_i64));
            let sv = Rc::clone(&sink_val);
            let sink_runs = Rc::new(RefCell::new(0_usize));
            let sr = Rc::clone(&sink_runs);
            rt.create_effect(move |rt| {
                *sv.borrow_mut() = *rt.get(shared);
                *sr.borrow_mut() += 1;
            });
            *sink_runs.borrow_mut() = 0;
            rt.reset_perf_counters();
            rt.set(root, 1);
            assert_eq!(*sink_runs.borrow(), 1);
            let final_sink = *sink_val.borrow();
            (
                final_sink,
                rt.test_causal_node_visits,
                rt.test_causal_mark_inits,
                rt.test_source_dedup_checks,
            )
        };
        let (sv1, mv1, mm1, md1) = run_converge(80);
        let (sv2, mv2, mm2, md2) = run_converge(160);
        assert_eq!((sv1, sv2), (80, 160));
        assert_eq!((mv1, mv2), (0, 0));
        assert_eq!((mm1, mm2), (0, 0));
        assert_eq!(
            md2,
            md1 * 2,
            "multi-writer source dedup must scale linearly: {md1} vs {md2}"
        );
    }

    #[test]
    fn wide_deps_repeated_reads_and_deep_static_chain_avoid_quadratic_scans() {
        // 1. Wide unique dependencies: N vs 2N
        let run_wide = |n: usize, repeats: usize| -> (i64, usize) {
            let mut rt = Runtime::new();
            let sigs: Vec<_> = (0..n).map(|i| rt.create_signal(i as i64)).collect();
            let untyped: Vec<_> = sigs.iter().map(|s| s.untyped()).collect();
            let sigs_clone = sigs.clone();
            rt.reset_perf_counters();
            let memo = rt.create_memo_with_deps(&untyped, move |rt| {
                let mut total = 0_i64;
                for _ in 0..repeats {
                    for &s in &sigs_clone {
                        total += *rt.get(s);
                    }
                }
                total
            });
            let val = *rt.get(memo);
            (val, rt.test_dep_record_ops)
        };
        let (w1, ops1) = run_wide(150, 1);
        let (w2, ops2) = run_wide(300, 1);
        assert_eq!(w1, (0..150_i64).sum());
        assert_eq!(w2, (0..300_i64).sum());
        assert_eq!(
            ops2,
            ops1 * 2,
            "wide unique dep ops must scale linearly: {ops1} vs {ops2}"
        );

        // 2. Wide repeated reads (each signal read 3x): N vs 2N
        let (rw1, rops1) = run_wide(100, 3);
        let (rw2, rops2) = run_wide(200, 3);
        assert_eq!(rw1, (0..100_i64).sum::<i64>() * 3);
        assert_eq!(rw2, (0..200_i64).sum::<i64>() * 3);
        assert_eq!(
            rops2,
            rops1 * 2,
            "repeated read dep ops must scale linearly: {rops1} vs {rops2}"
        );

        // 3. Deep static chain pull: N vs 2N checking_memo_set lookups scale linearly
        let run_deep = |n: usize| -> (i64, usize) {
            let mut rt = Runtime::new();
            let s = rt.create_signal(1_i64);
            let mut prev = rt.create_memo_with_deps(&[s.untyped()], move |rt| *rt.get(s));
            for _ in 1..n {
                let p = prev;
                prev = rt.create_memo_with_deps(&[p.untyped()], move |rt| *rt.get(p) + 1);
            }
            rt.set(s, 5);
            rt.reset_perf_counters();
            let val = *rt.get(prev);
            (val, rt.test_checking_lookup_ops)
        };
        let (dv1, cl1) = run_deep(200);
        let (dv2, cl2) = run_deep(400);
        assert_eq!(dv1, 5 + 199);
        assert_eq!(dv2, 5 + 399);
        assert!(
            cl2 <= cl1 * 2 + 4,
            "deep chain checking lookups must scale linearly: {cl1} vs {cl2}"
        );
    }

    #[test]
    fn panicking_drop_on_set_get_and_dispose_poisons_runtime_cleanly() {
        struct BombOnValue {
            val: i64,
            armed: Rc<RefCell<bool>>,
            tag: &'static str,
        }
        impl Drop for BombOnValue {
            fn drop(&mut self) {
                let mut armed = self.armed.borrow_mut();
                if *armed && self.val == 1 {
                    *armed = false;
                    panic!("{}", self.tag);
                }
            }
        }

        // 1. Direct external `set` (no batch/flush wrapper): old value's Drop panics ->
        //    original payload caught, runtime poisoned, stacks/queues empty, downstream does NOT run.
        let mut rt = Runtime::new();
        let armed1 = Rc::new(RefCell::new(true));
        let sig = rt.create_signal(BombOnValue {
            val: 1,
            armed: Rc::clone(&armed1),
            tag: "drop boom on set",
        });
        let eff_runs = Rc::new(RefCell::new(0_usize));
        let er = Rc::clone(&eff_runs);
        rt.create_effect(move |rt| {
            let _ = rt.get(sig).val;
            *er.borrow_mut() += 1;
        });
        assert_eq!(*eff_runs.borrow(), 1);

        let set_panic = catch_unwind(AssertUnwindSafe(|| {
            rt.set(
                sig,
                BombOnValue {
                    val: 2,
                    armed: Rc::clone(&armed1),
                    tag: "drop boom on set",
                },
            );
        }));
        let payload = set_panic.expect_err("panicking drop on set must unwind");
        assert_eq!(
            payload.downcast_ref::<String>().map(String::as_str),
            Some("drop boom on set")
        );
        assert!(rt.is_poisoned());
        assert!(rt.active_stack.is_empty());
        assert!(rt.pending_effects.is_empty());
        assert!(rt
            .effects
            .iter()
            .all(|e| !e.pending && e.pending_sources.is_none()));
        assert_eq!(
            *eff_runs.borrow(),
            1,
            "downstream effect must not run after drop panic"
        );
        assert!(catch_unwind(AssertUnwindSafe(|| {
            let _ = rt.get(sig);
        }))
        .is_err());

        // 2. Direct external `get(memo)` (no batch/flush wrapper): old cached memo value panics on Drop.
        let mut rt2 = Runtime::new();
        let armed2 = Rc::new(RefCell::new(true));
        let trigger = rt2.create_signal(1_i64);
        let armed2_clone = Rc::clone(&armed2);
        let memo = rt2.create_memo(move |rt| BombOnValue {
            val: *rt.get(trigger),
            armed: Rc::clone(&armed2_clone),
            tag: "drop boom on memo",
        });
        assert_eq!(rt2.get(memo).val, 1);
        rt2.set(trigger, 2);

        let get_panic = catch_unwind(AssertUnwindSafe(|| {
            let _ = rt2.get(memo);
        }));
        let payload2 = get_panic.expect_err("panicking drop on memo recompute must unwind");
        assert_eq!(
            payload2.downcast_ref::<String>().map(String::as_str),
            Some("drop boom on memo")
        );
        assert!(rt2.is_poisoned());
        assert!(rt2.active_stack.is_empty());
        assert!(rt2.computing_memos.is_empty());
        assert!(rt2.checking_memos.is_empty());
        assert!(rt2.signals.iter().all(|s| s
            .memo
            .as_ref()
            .is_none_or(|m| !m.in_computing && !m.in_checking)));
        assert!(rt2.pending_effects.is_empty());
        assert!(catch_unwind(AssertUnwindSafe(|| {
            let _ = rt2.get(memo);
        }))
        .is_err());

        // 3. Panicking closure Drop during `dispose_effect` and `dispose_memo` also poisons cleanly.
        let mut rt3 = Runtime::new();
        let armed3 = Rc::new(RefCell::new(true));
        let bomb_cap = BombOnValue {
            val: 1,
            armed: Rc::clone(&armed3),
            tag: "drop boom on dispose_effect",
        };
        let eff_id = rt3.create_effect(move |_rt| {
            let _ = &bomb_cap;
        });
        let disp_panic = catch_unwind(AssertUnwindSafe(|| {
            rt3.dispose_effect(eff_id);
        }));
        let payload3 = disp_panic.expect_err("panicking drop on dispose_effect must unwind");
        assert_eq!(
            payload3.downcast_ref::<String>().map(String::as_str),
            Some("drop boom on dispose_effect")
        );
        assert!(rt3.is_poisoned());
        assert!(catch_unwind(AssertUnwindSafe(|| {
            let _ = rt3.create_signal(0_i64);
        }))
        .is_err());

        let mut rt4 = Runtime::new();
        let armed4 = Rc::new(RefCell::new(true));
        let bomb_memo_cap = BombOnValue {
            val: 1,
            armed: Rc::clone(&armed4),
            tag: "drop boom on dispose_memo",
        };
        let memo_id = rt4.create_memo(move |_rt| {
            let _ = &bomb_memo_cap;
            42_i64
        });
        let disp_memo_panic = catch_unwind(AssertUnwindSafe(|| {
            rt4.dispose_memo(memo_id);
        }));
        let payload4 = disp_memo_panic.expect_err("panicking drop on dispose_memo must unwind");
        assert_eq!(
            payload4.downcast_ref::<String>().map(String::as_str),
            Some("drop boom on dispose_memo")
        );
        assert!(rt4.is_poisoned());
        assert!(catch_unwind(AssertUnwindSafe(|| {
            let _ = rt4.get(memo_id);
        }))
        .is_err());
    }

    #[test]
    #[should_panic(expected = "different Runtime instance")]
    fn rejects_cross_runtime_signal_handle() {
        let mut rt1 = Runtime::new();
        let mut rt2 = Runtime::new();
        let sig = rt1.create_signal(42_i64);
        let _ = rt2.get(sig);
    }

    #[test]
    fn repeated_acyclic_sink_reuses_causal_prefixes() {
        // Acyclic writer chain e_0 -> e_1 -> ... -> e_{N-1}, where EVERY stage writes both the
        // next chain trigger AND a shared signal read by observer `E`. `E` also writes an
        // independent terminal signal `sink_out` (so `E` IS in the causal graph on its very first
        // run, forcing `causal_contains` queries on all subsequent notifications of `E`!).
        let run_case = |n: usize| -> (Vec<i64>, i64, usize) {
            let mut rt = Runtime::new();
            let stages: Vec<_> = (0..=n).map(|_| rt.create_signal(0_i64)).collect();
            let shared = rt.create_signal(0_i64);
            let sink_out = rt.create_signal(0_i64);
            let observed = Rc::new(RefCell::new(Vec::new()));
            let obs_clone = Rc::clone(&observed);

            // Observer E runs repeatedly as each stage updates `shared` and writes independent
            // terminal `sink_out` (no cycle back to any stage!).
            rt.create_effect(move |rt| {
                let v = *rt.get(shared);
                if v > 0 {
                    obs_clone.borrow_mut().push(v);
                    rt.set(sink_out, v * 10);
                }
            });

            for i in 0..n {
                let cur = stages[i];
                let next = stages[i + 1];
                rt.create_effect(move |rt| {
                    let v = *rt.get(cur);
                    if v > 0 {
                        rt.set(shared, (i + 1) as i64);
                        rt.set(next, v + 1);
                    }
                });
            }

            rt.reset_perf_counters();
            rt.set(stages[0], 1);
            let seq = observed.borrow().clone();
            (seq, *rt.get(sink_out), rt.test_causal_node_visits)
        };

        let (seq1, out1, visits1) = run_case(40);
        let (seq2, out2, visits2) = run_case(80);

        assert_eq!(seq1, (1..=40_i64).collect::<Vec<_>>());
        assert_eq!(seq2, (1..=80_i64).collect::<Vec<_>>());
        assert_eq!(out1, 400);
        assert_eq!(out2, 800);
        assert!(
            visits1 > 0 && visits2 <= visits1 * 2 + 8,
            "causal prefix memoization must scale linearly from N=40 ({visits1}) to 2N=80 ({visits2})"
        );

        // Also verify cycle cap + independent coalesced source delivery remain exact under prefix
        // memoization (`causal_contains_cache` + `causal_prune_cache`).
        let mut rt_cap = Runtime::with_limits(2, DEFAULT_MAX_MEMO_DEPTH);
        let loop_sig = rt_cap.create_signal(0_i64);
        let indep_sig = rt_cap.create_signal(0_i64);
        let delivered = Rc::new(RefCell::new(Vec::new()));
        let del_clone = Rc::clone(&delivered);
        let cyc_runs = Rc::new(RefCell::new(0_usize));
        let cr = Rc::clone(&cyc_runs);
        rt_cap.create_effect(move |rt| {
            let lv = *rt.get(loop_sig);
            let iv = *rt.get(indep_sig);
            *cr.borrow_mut() += 1;
            del_clone.borrow_mut().push((lv, iv));
            if lv > 0 && lv < 10 {
                rt.set(loop_sig, lv + 1);
            }
        });
        let chain_len = 5;
        let ch: Vec<_> = (0..=chain_len)
            .map(|_| rt_cap.create_signal(false))
            .collect();
        for i in 0..chain_len {
            let p = ch[i];
            let nxt = ch[i + 1];
            let last = i + 1 == chain_len;
            rt_cap.create_effect(move |rt| {
                if *rt.get(p) {
                    if last {
                        rt.set(indep_sig, 99);
                    } else {
                        rt.set(nxt, true);
                    }
                }
            });
        }
        *cyc_runs.borrow_mut() = 0;
        delivered.borrow_mut().clear();
        rt_cap.batch(|rt| {
            rt.set(loop_sig, 1);
            rt.set(ch[0], true);
        });
        let cyc_eff_runs = *cyc_runs.borrow();
        // Initial external run (lv=1) + 2 capped cyclic runs (lv=2, 3) + 1 independent acyclic delivery (iv=99).
        assert_eq!(
            rt_cap.last_flush_cyclic_runs.values().copied().max(),
            Some(2)
        );
        assert_eq!(cyc_eff_runs, 4);
        assert_eq!(delivered.borrow().last().copied(), Some((4, 99)));
    }

    #[test]
    fn narrow_effect_after_wide_phase_clears_only_live_dependencies() {
        let run_case = |wide_n: usize| -> (usize, usize) {
            let mut rt = Runtime::new();
            let wide_flag = rt.create_signal(true);
            let wide_sigs: Vec<_> = (0..wide_n).map(|i| rt.create_signal(i as i64)).collect();
            let narrow_a = rt.create_signal(1_i64);
            let narrow_b = rt.create_signal(2_i64);
            let wide_clone = wide_sigs.clone();
            let sum = Rc::new(RefCell::new(0_i64));
            let sum_clone = Rc::clone(&sum);

            let eff = rt.create_effect(move |rt| {
                if *rt.get(wide_flag) {
                    let mut acc = 0_i64;
                    for &s in &wide_clone {
                        acc += *rt.get(s);
                    }
                    *sum_clone.borrow_mut() = acc;
                } else {
                    *sum_clone.borrow_mut() = *rt.get(narrow_a) + *rt.get(narrow_b);
                }
            });
            assert!(rt.effects[eff.index].dependencies.positions.capacity() >= wide_n);

            // Switch from wide phase (wide_n deps) to narrow phase (3 deps: wide_flag, narrow_a, narrow_b).
            rt.set(wide_flag, false);
            assert_eq!(*sum.borrow(), 3);

            // Run 50 narrow updates and measure total bucket-clear work + final residual capacity.
            rt.reset_perf_counters();
            for step in 1..=50_i64 {
                rt.set(narrow_a, step);
                assert_eq!(*sum.borrow(), step + 2);
            }
            (
                rt.effects[eff.index].dependencies.positions.capacity(),
                rt.test_dep_clear_bucket_work,
            )
        };

        let (cap_small, work_small) = run_case(256);
        let (cap_large, work_large) = run_case(2048);
        assert!(
            cap_small <= 16 && cap_large <= 16,
            "narrowed effect table capacity must shrink to live dep scale: {cap_small} vs {cap_large}"
        );
        assert_eq!(
            work_large, work_small,
            "clear bucket work during narrow updates must not depend on historical wide phase: {work_small} vs {work_large}"
        );
        assert!(work_large <= 50 * 16, "unexpected clear work: {work_large}");
    }

    #[test]
    fn small_flush_after_large_fanout_avoids_historical_table_clear() {
        let run_case = |fanout_n: usize| -> (usize, usize) {
            let mut rt = Runtime::new();
            let big_trigger = rt.create_signal(0_i64);
            let small_trigger = rt.create_signal(0_i64);
            let big_hits = Rc::new(RefCell::new(0_usize));
            for _ in 0..fanout_n {
                let bh = Rc::clone(&big_hits);
                rt.create_effect(move |rt| {
                    if *rt.get(big_trigger) > 0 {
                        *bh.borrow_mut() += 1;
                    }
                });
            }
            let small_val = Rc::new(RefCell::new(0_i64));
            let sv = Rc::clone(&small_val);
            rt.create_effect(move |rt| {
                *sv.borrow_mut() = *rt.get(small_trigger);
            });

            // Trigger one massive fan-out flush first.
            rt.set(big_trigger, 1);
            assert_eq!(*big_hits.borrow(), fanout_n);

            // Now run 50 tiny 1-effect flushes and verify flush cleanup work + residual capacities.
            rt.reset_perf_counters();
            for step in 1..=50_i64 {
                rt.set(small_trigger, step);
                assert_eq!(*small_val.borrow(), step);
            }
            let residual_cap = rt.cyclic_runs_in_flush.capacity()
                + rt.causal_contains_cache.capacity()
                + rt.causal_prune_cache.capacity()
                + rt.pending_effects.capacity();
            (residual_cap, rt.test_flush_clear_bucket_work)
        };

        let (cap1, work1) = run_case(256);
        let (cap2, work2) = run_case(2048);
        assert!(
            cap1 <= 64 && cap2 <= 64,
            "residual per-flush capacities must not retain large fanout tables: {cap1} vs {cap2}"
        );
        assert_eq!(
            work1, work2,
            "small flush cleanup work must be independent of earlier large fanout: {work1} vs {work2}"
        );
        assert_eq!(
            work2, 0,
            "small acyclic flushes should perform 0 hash table clears"
        );
    }

    #[test]
    fn new_static_memo_precleans_dirty_upstream_before_first_callback() {
        // Dynamic recursion depth limit = 1!
        let mut rt = Runtime::with_limits(DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT, 1);
        let root = rt.create_signal(1_i64);
        let mut prev = rt.create_memo_with_deps(&[root.untyped()], move |rt| *rt.get(root) + 1);
        for _ in 1..16 {
            let p = prev;
            prev = rt.create_memo_with_deps(&[p.untyped()], move |rt| *rt.get(p) + 1);
        }
        assert_eq!(*rt.get(prev), 17);

        // Dirty the upstream chain WITHOUT pulling it yet, then register a brand-new static child
        // memo declaring `prev` in `static_deps`. Its eager initialization MUST preclean `prev`
        // iteratively on the heap stack BEFORE running the child callback so depth stays <= 1!
        rt.set(root, 10);
        let child = rt.create_memo_with_deps(&[prev.untyped()], move |rt| *rt.get(prev) + 100);
        assert_eq!(*rt.get(child), 126);
        assert!(!rt.is_poisoned());

        // True dynamic nested pull exceeding max_memo_depth=1 still panics cleanly and poisons.
        let mut rt2 = Runtime::with_limits(DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT, 1);
        let flag = rt2.create_signal(false);
        let upstream = rt2.create_memo(move |rt| if *rt.get(flag) { 7_i64 } else { 0_i64 });
        // Intentionally undeclared dynamic dependency (no static_deps) -> pulls inside callback!
        let dynamic_child = rt2.create_memo(move |rt| {
            if *rt.get(flag) {
                *rt.get(upstream) + 1
            } else {
                0
            }
        });
        assert_eq!(*rt2.get(dynamic_child), 0);
        rt2.set(flag, true);
        let err = catch_unwind(AssertUnwindSafe(|| {
            let _ = *rt2.get(dynamic_child);
        }));
        assert!(err.is_err(), "true dynamic depth > 1 must still fail");
        assert!(rt2.is_poisoned());
    }

    #[test]
    fn self_disposed_memo_preserves_first_panic_when_secondary_payload_drop_panics() {
        if std::env::var_os("WEFT_RT_SELF_DISPOSE_DIRECT_CHILD").is_some() {
            struct PanickingPayload(&'static str);
            impl Drop for PanickingPayload {
                fn drop(&mut self) {
                    panic!("secondary payload drop boom: {}", self.0);
                }
            }
            #[derive(Debug)]
            struct ValueDropBomb(bool);
            impl Drop for ValueDropBomb {
                fn drop(&mut self) {
                    if self.0 {
                        panic!("primary next_value drop panic");
                    }
                }
            }
            struct ComputeDropBomb(bool);
            impl Drop for ComputeDropBomb {
                fn drop(&mut self) {
                    if self.0 {
                        std::panic::panic_any(PanickingPayload("compute closure"));
                    }
                }
            }

            let mut rt = Runtime::new();
            let trigger = rt.create_signal(false);
            let memo_cell: Rc<OnceCell<SignalId<ValueDropBomb>>> = Rc::new(OnceCell::new());
            let memo_ref = Rc::clone(&memo_cell);
            let cap_bomb = ComputeDropBomb(true);

            let memo = rt.create_memo(move |rt| {
                let _ = &cap_bomb;
                if *rt.get(trigger) {
                    let id = *memo_ref.get().unwrap();
                    rt.dispose_memo(id);
                    ValueDropBomb(true)
                } else {
                    ValueDropBomb(false)
                }
            });
            memo_cell.set(memo).unwrap();

            let downstream_runs = Rc::new(RefCell::new(0_usize));
            let dr = Rc::clone(&downstream_runs);
            let after_sig = rt.create_signal(0_i64);
            rt.create_effect(move |rt| {
                if *rt.get(after_sig) > 0 {
                    *dr.borrow_mut() += 1;
                }
            });

            rt.set(trigger, true);
            let caught = catch_unwind(AssertUnwindSafe(|| {
                let _ = rt.get(memo);
            }))
            .expect_err("self-disposed memo value drop panic must unwind");
            assert_eq!(
                caught.downcast_ref::<&str>().copied(),
                Some("primary next_value drop panic"),
                "must preserve original first panic payload even when secondary payload Drop panics"
            );
            assert!(rt.is_poisoned());
            assert!(rt.active_stack.is_empty());
            assert!(rt.computing_memos.is_empty());
            assert!(rt.checking_memos.is_empty());
            assert!(rt.pending_effects.is_empty());
            assert_eq!(*downstream_runs.borrow(), 0);
            std::process::exit(0);
        }

        let exe = std::env::current_exe().expect("test binary path");
        let output = std::process::Command::new(&exe)
            .arg("--exact")
            .arg("tests::self_disposed_memo_preserves_first_panic_when_secondary_payload_drop_panics")
            .env("WEFT_RT_SELF_DISPOSE_DIRECT_CHILD", "1")
            .output()
            .expect("spawn self-disposed memo subprocess");
        assert!(
            output.status.success(),
            "subprocess must catch primary panic cleanly without aborting: status={:?} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn rejected_memo_set_preserves_handle_error_while_owned_runtime_unwinds() {
        const CHILD: &str = "WEFT_RT_OWNED_UNWIND_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::rejected_memo_set_preserves_handle_error_while_owned_runtime_unwinds",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            return;
        }

        use std::cell::Cell;
        struct Resource {
            drops: Rc<Cell<usize>>,
            panic: Option<&'static str>,
        }
        impl Drop for Resource {
            fn drop(&mut self) {
                self.drops.set(self.drops.get() + 1);
                if let Some(message) = self.panic {
                    panic!("{message}");
                }
            }
        }

        // Also exercise ordinary destruction. The first destructor panic is propagated
        // only after every remaining cache and callback has been released.
        for reject_write in [true, false] {
            let drops: [Rc<Cell<usize>>; 6] = Default::default();
            let resource = |index: usize, panic| Resource {
                drops: Rc::clone(&drops[index]),
                panic,
            };
            let observed = Rc::new(Cell::new(0));
            let result = catch_unwind(AssertUnwindSafe(|| {
                let mut rt = Runtime::new();
                rt.create_signal(resource(0, Some("first signal drop")));
                rt.create_signal(resource(1, None));
                let trigger = rt.create_signal(false);
                let memo_capture = resource(2, None);
                let cached_value = Rc::clone(&drops[3]);
                let memo = rt.create_memo(move |_| {
                    let _ = &memo_capture;
                    Resource {
                        drops: Rc::clone(&cached_value),
                        panic: Some("cached memo drop"),
                    }
                });
                let effect_capture = resource(4, Some("effect closure drop"));
                let runs = Rc::clone(&observed);
                let effect = rt.create_effect(move |rt| {
                    let _ = &effect_capture;
                    if *rt.get(trigger) {
                        runs.set(runs.get() + 1);
                    }
                });
                if reject_write {
                    rt.batch(|rt| {
                        rt.set(trigger, true);
                        assert!(rt.pending_effects.contains(&effect.index));
                        rt.set(memo, resource(5, Some("rejected input drop")));
                    });
                }
            }));
            let payload = result.expect_err("runtime owner must receive the primary panic");
            let message = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied());
            assert_eq!(
                message,
                Some(if reject_write {
                    "cannot call `set` on a derived memo signal"
                } else {
                    "first signal drop"
                })
            );
            assert_eq!(observed.get(), 0);
            assert_eq!(
                drops.map(|count| count.get()),
                [1, 1, 1, 1, 1, usize::from(reject_write)]
            );
        }
    }

    #[test]
    fn rejected_set_with_panicking_input_drop_preserves_handle_error() {
        if std::env::var_os("WEFT_RT_REJECTED_SET_CHILD").is_some() {
            struct PanickingInput(&'static str);
            impl Drop for PanickingInput {
                fn drop(&mut self) {
                    panic!("input value drop boom: {}", self.0);
                }
            }

            // 1. Cross-runtime `set` with panicking input Drop preserves cross-runtime handle error,
            //    poisons runtime cleanly, keeps stacks/queues empty, and runs downstream 0 times.
            let mut rt1 = Runtime::new();
            let mut rt2 = Runtime::new();
            let foreign_sig = rt1.create_signal(PanickingInput("ok"));
            let _ = catch_unwind(AssertUnwindSafe(|| {
                // Keep foreign_sig alive in rt1; we don't drop rt1 until process exit.
            }));
            let local_sig = rt2.create_signal(0_i64);
            let downstream_runs = Rc::new(RefCell::new(0_usize));
            let dr = Rc::clone(&downstream_runs);
            rt2.create_effect(move |rt| {
                if *rt.get(local_sig) > 0 {
                    *dr.borrow_mut() += 1;
                }
            });

            let err_cross = catch_unwind(AssertUnwindSafe(|| {
                rt2.set(foreign_sig, PanickingInput("cross"));
            }))
            .expect_err("cross-runtime set must panic with handle error");
            let msg_cross = err_cross
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| err_cross.downcast_ref::<&str>().copied());
            assert_eq!(
                msg_cross,
                Some("SignalId belongs to a different Runtime instance")
            );
            assert!(rt2.is_poisoned());
            assert!(rt2.active_stack.is_empty());
            assert!(rt2.computing_memos.is_empty());
            assert!(rt2.checking_memos.is_empty());
            assert!(rt2.pending_effects.is_empty());
            assert_eq!(*downstream_runs.borrow(), 0);

            // 2. Non-writable memo `set` with panicking input Drop preserves memo error cleanly.
            let mut rt3 = Runtime::new();
            let base = rt3.create_signal(1_i64);
            let memo = rt3.create_memo(move |rt| {
                let _ = *rt.get(base);
                PanickingInput("memo_init")
            });
            let downstream_runs3 = Rc::new(RefCell::new(0_usize));
            let dr3 = Rc::clone(&downstream_runs3);
            rt3.create_effect(move |rt| {
                if *rt.get(base) > 1 {
                    *dr3.borrow_mut() += 1;
                }
            });

            let err_memo = catch_unwind(AssertUnwindSafe(|| {
                rt3.set(memo, PanickingInput("memo_reject"));
            }))
            .expect_err("set on derived memo must panic with handle error");
            let msg_memo = err_memo
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| err_memo.downcast_ref::<&str>().copied());
            assert_eq!(msg_memo, Some("cannot call `set` on a derived memo signal"));
            assert!(rt3.is_poisoned());
            assert!(rt3.active_stack.is_empty());
            assert!(rt3.computing_memos.is_empty());
            assert!(rt3.checking_memos.is_empty());
            assert!(rt3.pending_effects.is_empty());
            assert_eq!(*downstream_runs3.borrow(), 0);

            // Avoid dropping the unarmed initial PanickingInput values stored inside rt1/rt3 by
            // forgetting them before exit (only the rejected inputs were meant to panic on drop).
            std::mem::forget(rt1);
            std::mem::forget(rt3);
            std::process::exit(0);
        }

        let exe = std::env::current_exe().expect("test binary path");
        let output = std::process::Command::new(&exe)
            .arg("--exact")
            .arg("tests::rejected_set_with_panicking_input_drop_preserves_handle_error")
            .env("WEFT_RT_REJECTED_SET_CHILD", "1")
            .output()
            .expect("spawn rejected set subprocess");
        assert!(
            output.status.success(),
            "subprocess must catch handle error cleanly without double-panic abort: status={:?} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
