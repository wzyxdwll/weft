use std::any::Any;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::marker::PhantomData;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};

mod scope;

pub use scope::ScopeId;
use scope::{ScopeFrameKind, ScopeSlot, SlotPool};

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
///
/// The handle records the slot generation it was issued with, so it stops validating once the
/// signal or memo it names has been disposed through [`Runtime::dispose_scope`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UntypedSignalId {
    runtime_id: u64,
    index: usize,
    generation: u64,
}

/// Copyable handle to a reactive signal or memo stored in [`Runtime`].
/// Invariant in `T` (`PhantomData<fn(T) -> T>`) and guarded by `runtime_id`.
///
/// The handle records the slot generation it was issued with. Once the owning scope is disposed
/// with [`Runtime::dispose_scope`], every function that accepts the handle panics with
/// `SignalId refers to a disposed signal`, even if the slot has been reused by a newer node.
#[derive(Debug)]
pub struct SignalId<T> {
    runtime_id: u64,
    index: usize,
    generation: u64,
    _marker: PhantomData<fn(T) -> T>,
}

impl<T> SignalId<T> {
    /// Erase the value type while retaining the runtime ownership guard, slot index and
    /// slot generation.
    pub fn untyped(self) -> UntypedSignalId {
        UntypedSignalId {
            runtime_id: self.runtime_id,
            index: self.index,
            generation: self.generation,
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
///
/// The handle records the slot generation it was issued with. Once the owning scope is disposed
/// with [`Runtime::dispose_scope`], every function that accepts the handle panics with
/// `EffectId refers to a disposed effect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectId {
    runtime_id: u64,
    index: usize,
    generation: u64,
}

/// A recorded read of a signal or memo slot.
///
/// The generation names the occupant that was read. A record whose generation no longer matches
/// the slot (because the source was freed, and possibly reused) never validates and never edits
/// the subscriber sets of the slot's next occupant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DepRecord {
    index: usize,
    generation: u64,
    version: u64,
}

/// A declared static upstream dependency: slot index and the generation it was declared with.
type StaticDep = (usize, u64);

/// Type-erased `PartialEq` over two cached memo values of the same `T`.
type MemoEqFn = fn(&dyn Any, &dyn Any) -> bool;

fn memo_values_equal<T: PartialEq + 'static>(a: &dyn Any, b: &dyn Any) -> bool {
    match (a.downcast_ref::<T>(), b.downcast_ref::<T>()) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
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
    dependencies: Vec<DepRecord>,
    /// Unconditionally read upstream signal/memo slots declared via `create_memo_with_deps`.
    static_deps: Vec<StaticDep>,
    /// Present for equality memos: keeps the cached value and version on an equal recomputation.
    eq: Option<MemoEqFn>,
    /// `false` until the first evaluation stored a value; the first value is never compared.
    has_value: bool,
    state: NodeState,
    disposed: bool,
    in_computing: bool,
    in_checking: bool,
}

struct SignalSlot {
    value: Box<dyn Any>,
    version: u64,
    /// Increases when the slot is freed; handles and dependency records carry the generation of
    /// the occupant they were issued for.
    generation: u64,
    /// `false` while the slot is free or retired.
    alive: bool,
    /// Index of the owning scope in `Runtime::scopes`.
    owner: usize,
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
    list: Vec<DepRecord>,
    positions: HashMap<usize, usize>,
}

impl IndexedDeps {
    fn record(&mut self, sig_idx: usize, generation: u64, version: u64) {
        let record = DepRecord {
            index: sig_idx,
            generation,
            version,
        };
        if let Some(&pos) = self.positions.get(&sig_idx) {
            self.list[pos] = record;
        } else {
            let pos = self.list.len();
            self.list.push(record);
            self.positions.insert(sig_idx, pos);
        }
    }

    fn clear_and_take(&mut self) -> (Vec<DepRecord>, usize) {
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

    fn release_storage(&mut self) -> Vec<DepRecord> {
        self.positions = HashMap::new();
        std::mem::take(&mut self.list)
    }

    fn clone_list(&self) -> Vec<DepRecord> {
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
    /// Increases when the slot is freed; see `SignalSlot::generation`.
    generation: u64,
    /// `false` while the slot is free or retired.
    alive: bool,
    /// Index of the owning scope in `Runtime::scopes`.
    owner: usize,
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
        deps: Vec<DepRecord>,
        dep_pos: usize,
        force_recompute: bool,
    },
    PrecleanStatic {
        memo_idx: usize,
        static_deps: Vec<StaticDep>,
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
/// - **Scopes ([`Runtime::create_scope`])**: ownership groups for signals, memos, effects and
///   nested scopes. [`Runtime::dispose_scope`] frees all of them iteratively and their arena
///   slots are reused; handles carry a slot generation, so a handle to a disposed node panics
///   instead of aliasing the slot's next occupant.
/// - **Equality memos ([`Runtime::create_memo_eq`])**: opt-in cutoff that keeps the cached value
///   and version when a recomputation is equal.
/// - **Unwind safety**: if a user callback unwinds, internal stacks and flags are reset and the
///   runtime enters a poisoned state ([`Runtime::is_poisoned`]) while resuming the original panic.
pub struct Runtime {
    id: u64,
    signals: Vec<SignalSlot>,
    effects: Vec<EffectSlot>,
    /// Scope arena. Slot `ROOT_SCOPE` is the root scope; it is never freed and cannot be named.
    scopes: Vec<ScopeSlot>,
    /// Scopes entered by `run_in_scope` and by running memos and effects, innermost last.
    scope_stack: Vec<scope::ScopeFrame>,
    signal_pool: SlotPool,
    effect_pool: SlotPool,
    scope_pool: SlotPool,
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
            scopes: vec![ScopeSlot::root()],
            scope_stack: Vec::new(),
            signal_pool: SlotPool::default(),
            effect_pool: SlotPool::default(),
            scope_pool: SlotPool::default(),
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
        // The runtime is unusable after a poison, so no node can refer to a deferred slot
        // any more: let it join the free lists and forget any entered scope frames.
        self.leave_scope_frames(0);
        self.reclaim_deferred_slots();
    }

    /// Drop user-owned values or closures inside a poison boundary so a panicking `Drop`
    /// never leaves internal stacks/queues or signal/memo state half-committed.
    fn drop_guarded<T>(&mut self, value: T) {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(move || drop(value))) {
            self.poison_and_reset();
            resume_unwind(payload);
        }
    }

    /// Drop two user-owned values inside one poison boundary. Both are always dropped; if either
    /// destructor panics the runtime is poisoned and the first panic resumes, so a secondary
    /// destructor panic can neither be lost to a double panic nor replace the first one.
    fn drop_guarded_pair<A, B>(&mut self, first: A, second: B) {
        let first = catch_unwind(AssertUnwindSafe(move || drop(first)));
        let second = catch_unwind(AssertUnwindSafe(move || drop(second)));
        match (first, second) {
            (Ok(()), Ok(())) => {}
            (Err(payload), Ok(())) | (Ok(()), Err(payload)) => {
                self.poison_and_reset();
                resume_unwind(payload);
            }
            (Err(payload), Err(secondary)) => {
                self.poison_and_reset();
                drop_silencing_panics(secondary);
                resume_unwind(payload);
            }
        }
    }

    /// Drop a rejected input inside a poison boundary and then panic with the API error `msg`,
    /// so a panicking destructor can neither abort nor mask the handle error.
    fn reject_dropping<T>(&mut self, value: T, msg: &'static str) -> ! {
        if let Err(drop_payload) = catch_unwind(AssertUnwindSafe(move || drop(value))) {
            self.poison_and_reset();
            drop_silencing_panics(drop_payload);
        }
        std::panic::panic_any(msg);
    }

    /// Panics unless `id` names a live signal or memo of this runtime.
    fn assert_signal_handle(&self, runtime_id: u64, index: usize, generation: u64) {
        assert_eq!(
            runtime_id, self.id,
            "SignalId belongs to a different Runtime instance"
        );
        assert!(
            self.signal_is_live(index, generation),
            "SignalId refers to a disposed signal"
        );
    }

    /// Panics unless `id` names a live effect of this runtime.
    fn assert_effect_handle(&self, id: EffectId) {
        assert_eq!(
            id.runtime_id, self.id,
            "EffectId belongs to a different Runtime instance"
        );
        assert!(
            self.effect_is_live(id.index, id.generation),
            "EffectId refers to a disposed effect"
        );
    }

    /// `true` if signal slot `index` is still occupied by the node of `generation`.
    fn signal_is_live(&self, index: usize, generation: u64) -> bool {
        self.signals
            .get(index)
            .is_some_and(|slot| slot.alive && slot.generation == generation)
    }

    /// `true` if effect slot `index` is still occupied by the node of `generation`.
    fn effect_is_live(&self, index: usize, generation: u64) -> bool {
        self.effects
            .get(index)
            .is_some_and(|slot| slot.alive && slot.generation == generation)
    }

    /// Create a new writable reactive signal with an initial value.
    ///
    /// The signal is owned by the current scope (see [`Runtime::run_in_scope`]).
    pub fn create_signal<T: 'static>(&mut self, initial: T) -> SignalId<T> {
        if self.poisoned {
            drop_silencing_panics(initial);
            panic!("Runtime is poisoned after a panic inside a reactive callback");
        }
        let (index, generation) = self.alloc_signal_slot(Box::new(initial), None);
        SignalId {
            runtime_id: self.id,
            index,
            generation,
            _marker: PhantomData,
        }
    }

    /// Create a first-class derived memo whose value is lazily pulled up-to-date on read.
    /// Memos are read via [`Runtime::get`] using the returned [`SignalId`].
    ///
    /// Memo computations must be pure with respect to reactive state and must not call
    /// [`Runtime::set`]. Every recomputation increments the memo's version; use
    /// [`Runtime::create_memo_eq`] to skip downstream work when the value did not change.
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
    ///
    /// Panics with `SignalId refers to a disposed signal` if a static dependency was disposed.
    pub fn create_memo_with_deps<T, F>(
        &mut self,
        static_deps: &[UntypedSignalId],
        compute: F,
    ) -> SignalId<T>
    where
        T: 'static,
        F: FnMut(&mut Runtime) -> T + 'static,
    {
        self.create_memo_inner(static_deps, compute, None)
    }

    /// Create a derived memo that keeps its cached value and version when a recomputation
    /// produces a value equal (by `PartialEq`) to the cached one.
    ///
    /// The first evaluation always stores its value. On an equal recomputation the new dependency
    /// edges are committed as usual, the new value is dropped, and no dependency version changes,
    /// so downstream memos and effects that were only marked for checking validate without running.
    /// A direct subscriber of a written signal is still marked dirty and recomputes.
    pub fn create_memo_eq<T, F>(&mut self, compute: F) -> SignalId<T>
    where
        T: PartialEq + 'static,
        F: FnMut(&mut Runtime) -> T + 'static,
    {
        self.create_memo_inner(&[], compute, Some(memo_values_equal::<T>))
    }

    /// Like [`Runtime::create_memo_with_deps`] with the equality cutoff of
    /// [`Runtime::create_memo_eq`].
    pub fn create_memo_with_deps_eq<T, F>(
        &mut self,
        static_deps: &[UntypedSignalId],
        compute: F,
    ) -> SignalId<T>
    where
        T: PartialEq + 'static,
        F: FnMut(&mut Runtime) -> T + 'static,
    {
        self.create_memo_inner(static_deps, compute, Some(memo_values_equal::<T>))
    }

    fn create_memo_inner<T, F>(
        &mut self,
        static_deps: &[UntypedSignalId],
        mut compute: F,
        eq: Option<MemoEqFn>,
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
        let mut static_records: Vec<StaticDep> = Vec::with_capacity(static_deps.len());
        for dep in static_deps {
            if dep.runtime_id != self.id {
                self.reject_dropping(
                    compute,
                    "UntypedSignalId belongs to a different Runtime instance",
                );
            }
            if !self.signal_is_live(dep.index, dep.generation) {
                self.reject_dropping(compute, "SignalId refers to a disposed signal");
            }
            #[cfg(test)]
            {
                self.test_dep_record_ops += 1;
            }
            if static_indices.insert(dep.index) {
                static_records.push((dep.index, dep.generation));
            }
        }
        let info = MemoInfo {
            compute: Some(Box::new(move |rt| Box::new(compute(rt)))),
            dependencies: Vec::new(),
            static_deps: static_records,
            eq,
            has_value: false,
            state: NodeState::Dirty,
            disposed: false,
            in_computing: false,
            in_checking: false,
        };
        let (index, generation) = self.alloc_signal_slot(Box::new(()), Some(info));
        // Route initial computation through `ensure_memo_clean` so declared dirty `static_deps`
        // are iteratively precleaned on the heap work stack before entering `compute`, while
        // preserving eager initial evaluation semantics.
        self.ensure_memo_clean(index);
        SignalId {
            runtime_id: self.id,
            index,
            generation,
            _marker: PhantomData,
        }
    }

    /// Returns `true` if `id` refers to a live (non-disposed) derived memo whose cached value
    /// currently needs validation or recomputation (`Dirty` or `Check`).
    ///
    /// Panics if `id` belongs to a different [`Runtime`] or refers to a disposed signal.
    pub fn is_memo_dirty<T: 'static>(&self, id: SignalId<T>) -> bool {
        self.assert_not_poisoned();
        self.assert_signal_handle(id.runtime_id, id.index, id.generation);
        self.signals[id.index]
            .memo
            .as_ref()
            .is_some_and(|m| !m.disposed && m.state != NodeState::Clean)
    }

    /// Read a signal or memo's current value, pulling any dirty/check upstream memos first,
    /// and subscribing the currently running (non-disposed) memo or effect.
    ///
    /// Panics if `id` belongs to a different [`Runtime`] or refers to a disposed signal. Inside a
    /// memo or effect that panic poisons the runtime like any other callback unwind.
    pub fn get<T: 'static>(&mut self, id: SignalId<T>) -> &T {
        self.assert_not_poisoned();
        self.assert_signal_handle(id.runtime_id, id.index, id.generation);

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
                            deps.record(id.index, id.generation, sig_version);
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
                        self.effects[effect_idx].dependencies.record(
                            id.index,
                            id.generation,
                            sig_version,
                        );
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
    /// Panics if the runtime is poisoned, if `id` belongs to a different [`Runtime`], refers to
    /// a disposed signal, refers to a derived memo, or is called while computing a derived memo.
    pub fn set<T: 'static>(&mut self, id: SignalId<T>, value: T) {
        let rejection: Option<&'static str> = if self.poisoned {
            Some("Runtime is poisoned after a panic inside a reactive callback")
        } else if id.runtime_id != self.id {
            Some("SignalId belongs to a different Runtime instance")
        } else if !self.signal_is_live(id.index, id.generation) {
            Some("SignalId refers to a disposed signal")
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
        let (index, generation) = self.alloc_effect_slot(Box::new(f));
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
            generation,
        }
    }

    /// Detach an effect from all upstream signals so it will no longer run.
    ///
    /// The effect's slot is reclaimed when its owner scope is disposed; an effect owned by the
    /// root scope is never reclaimed. Panics if `id` belongs to a different [`Runtime`] or its
    /// owner scope has already been disposed.
    pub fn dispose_effect(&mut self, id: EffectId) {
        self.assert_not_poisoned();
        self.assert_effect_handle(id);
        self.clear_effect_dependencies_releasing_storage(id.index);
        self.effects[id.index].pending_sources = None;
        self.effects[id.index].disposed = true;
        self.effects[id.index].state = NodeState::Clean;
        let old_func = self.effects[id.index].func.take();
        self.drop_guarded(old_func);
    }

    /// Detach a derived memo from all upstream signals so it will no longer recompute.
    ///
    /// A disposed memo stays readable with its cached value. Its slot is reclaimed when its owner
    /// scope is disposed; a memo owned by the root scope is never reclaimed. Panics if `id`
    /// belongs to a different [`Runtime`] or its owner scope has already been disposed.
    pub fn dispose_memo<T: 'static>(&mut self, id: SignalId<T>) {
        self.assert_not_poisoned();
        self.assert_signal_handle(id.runtime_id, id.index, id.generation);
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
                    let (sig_idx, sig_generation) = static_deps[dep_pos];
                    if self.signal_is_live(sig_idx, sig_generation)
                        && self.signals[sig_idx].memo.is_some()
                    {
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

                    let DepRecord {
                        index: sig_idx,
                        generation: sig_generation,
                        version: recorded_ver,
                    } = deps[dep_pos];
                    // A source freed since it was read (possibly with its slot reused) can never
                    // validate: it counts as changed, so the dependent recomputes.
                    let dep_live = self.signal_is_live(sig_idx, sig_generation);
                    if dep_live && self.signals[sig_idx].memo.is_some() {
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

                    if !dep_live || self.signals[sig_idx].version != recorded_ver {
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
        // Nodes created by the closure belong to the memo's owner scope, whichever scope was
        // current when the pull started.
        let owner = self.signals[memo_idx].owner;
        let scope_mark = self.enter_scope_frame(owner, ScopeFrameKind::Memo);

        let result = catch_unwind(AssertUnwindSafe(|| compute(self)));

        let new_deps = self
            .active_memo_deps
            .pop()
            .map(|mut d| d.release_storage())
            .unwrap_or_default();
        self.active_stack.pop();
        self.computing_memos.pop();
        self.leave_scope_frames(scope_mark);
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
                for dep in &new_deps {
                    if self.signal_is_live(dep.index, dep.generation) {
                        self.signals[dep.index].memo_subscribers.insert(memo_idx);
                    }
                }
                // Equality memos keep the cached value and version when the new value is equal,
                // so dependents that only needed validation see no changed version. The first
                // evaluation always stores its value.
                let cutoff = self.signals[memo_idx]
                    .memo
                    .as_ref()
                    .filter(|memo| memo.has_value)
                    .and_then(|memo| memo.eq);
                if let Some(eq) = cutoff {
                    let compared = catch_unwind(AssertUnwindSafe(|| {
                        eq(&*self.signals[memo_idx].value, &*next_value)
                    }));
                    match compared {
                        Ok(true) => {
                            if let Some(memo) = self.signals[memo_idx].memo.as_mut() {
                                memo.dependencies = new_deps;
                                memo.state = NodeState::Clean;
                                memo.compute = Some(compute);
                            }
                            self.drop_guarded(next_value);
                            return;
                        }
                        Ok(false) => {}
                        Err(payload) => {
                            self.poison_and_reset();
                            drop_silencing_panics(next_value);
                            drop_silencing_panics(compute);
                            resume_unwind(payload);
                        }
                    }
                }
                let old_value = std::mem::replace(&mut self.signals[memo_idx].value, next_value);
                self.signals[memo_idx].version = self.signals[memo_idx].version.wrapping_add(1);
                if let Some(memo) = self.signals[memo_idx].memo.as_mut() {
                    memo.dependencies = new_deps;
                    memo.state = NodeState::Clean;
                    memo.compute = Some(compute);
                    memo.has_value = true;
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
        // The flush queue and causal graph are empty again: slots freed during the flush may now
        // be reused.
        self.reclaim_deferred_slots();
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
                for dep in deps {
                    // A source freed since it was read counts as changed.
                    if !self.signal_is_live(dep.index, dep.generation) {
                        dep_changed = true;
                        break;
                    }
                    if self.signals[dep.index].memo.is_some() {
                        self.ensure_memo_clean(dep.index);
                    }
                    if self.signals[dep.index].version != dep.version {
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
        for dep in old_deps {
            // Never touch the subscriber sets of a slot's next occupant.
            if self.signal_is_live(dep.index, dep.generation) {
                self.signals[dep.index].memo_subscribers.remove(&memo_idx);
            }
        }
    }

    fn clear_effect_dependencies(&mut self, effect_idx: usize) {
        let (old_deps, clear_work) = self.effects[effect_idx].dependencies.clear_and_take();
        #[cfg(test)]
        {
            self.test_dep_clear_bucket_work += clear_work;
        }
        let _ = clear_work;
        self.unsubscribe_effect(effect_idx, old_deps);
    }

    /// Remove `effect_idx` from the subscriber sets of the sources it read, skipping every source
    /// that was freed since (its slot may belong to a new occupant).
    fn unsubscribe_effect(&mut self, effect_idx: usize, old_deps: Vec<DepRecord>) {
        for dep in old_deps {
            if self.signal_is_live(dep.index, dep.generation) {
                self.signals[dep.index]
                    .effect_subscribers
                    .remove(&effect_idx);
            }
        }
    }

    fn clear_effect_dependencies_releasing_storage(&mut self, effect_idx: usize) {
        let old_deps = self.effects[effect_idx].dependencies.release_storage();
        self.unsubscribe_effect(effect_idx, old_deps);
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
        // Nodes created by the effect belong to the effect's owner scope, whichever scope was
        // current when the flush started.
        let owner = self.effects[effect_idx].owner;
        let scope_mark = self.enter_scope_frame(owner, ScopeFrameKind::Effect);

        let result = catch_unwind(AssertUnwindSafe(|| effect(self)));

        self.active_causal_stack.pop();
        self.active_stack.pop();
        self.leave_scope_frames(scope_mark);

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
    use std::cell::{Cell, OnceCell, RefCell};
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

    // ---------------------------------------------------------------------------------------
    // RFC 0005: scopes, slot reclamation, stale handles and equality cutoff
    // ---------------------------------------------------------------------------------------

    /// Run `f`, require it to panic, and return the panic message.
    fn panic_message<R>(f: impl FnOnce() -> R) -> String {
        let payload = match catch_unwind(AssertUnwindSafe(f)) {
            Ok(_) => panic!("expected the closure to panic"),
            Err(payload) => payload,
        };
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
            .expect("panic payload is a string")
    }

    const STALE_SIGNAL: &str = "SignalId refers to a disposed signal";
    const STALE_EFFECT: &str = "EffectId refers to a disposed effect";
    const STALE_SCOPE: &str = "ScopeId refers to a disposed scope";

    /// Pushes its name to a shared log when dropped.
    struct Logged {
        name: &'static str,
        log: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Drop for Logged {
        fn drop(&mut self) {
            self.log.borrow_mut().push(self.name);
        }
    }

    /// Counts its drops and optionally panics when dropped outside an unwind.
    struct Counted {
        drops: Rc<Cell<u32>>,
        panic: Option<&'static str>,
    }

    impl Drop for Counted {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
            if let Some(message) = self.panic {
                if !std::thread::panicking() {
                    panic!("{message}");
                }
            }
        }
    }

    #[test]
    fn nodes_created_in_a_scope_belong_to_it_and_are_freed_with_it() {
        let mut rt = Runtime::new();
        let root_signal = rt.create_signal(1_i64);
        let scope = rt.create_scope(None);
        let (signal, memo, effect) = rt.run_in_scope(scope, |rt| {
            let signal = rt.create_signal(2_i64);
            let memo = rt.create_memo(move |rt| *rt.get(signal) + 1);
            let effect = rt.create_effect(move |rt| {
                let _ = *rt.get(signal);
            });
            (signal, memo, effect)
        });
        assert!(rt.is_scope_alive(scope));
        assert_eq!(*rt.get(memo), 3);

        rt.dispose_scope(scope);

        assert!(!rt.is_scope_alive(scope));
        assert_eq!(*rt.get(root_signal), 1);
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(signal);
            }),
            STALE_SIGNAL
        );
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(memo);
            }),
            STALE_SIGNAL
        );
        assert_eq!(panic_message(|| rt.dispose_effect(effect)), STALE_EFFECT);
    }

    #[test]
    fn create_scope_without_parent_nests_under_the_current_scope() {
        let mut rt = Runtime::new();
        let outer = rt.create_scope(None);
        let inner = rt.run_in_scope(outer, |rt| rt.create_scope(None));
        let sibling = rt.create_scope(None);
        let explicit = rt.run_in_scope(sibling, |rt| rt.create_scope(Some(outer)));

        rt.dispose_scope(outer);

        assert!(!rt.is_scope_alive(inner));
        assert!(!rt.is_scope_alive(explicit));
        assert!(rt.is_scope_alive(sibling));
        rt.dispose_scope(sibling);
        assert!(!rt.is_scope_alive(sibling));
    }

    #[test]
    fn run_in_scope_restores_the_previous_scope_on_return_and_on_unwind() {
        let mut rt = Runtime::new();
        let a = rt.create_scope(None);
        let b = rt.create_scope(None);
        let (in_a, in_b, after_inner) = rt.run_in_scope(a, |rt| {
            let in_a = rt.create_signal(1_i64);
            let in_b = rt.run_in_scope(b, |rt| rt.create_signal(2_i64));
            let after_inner = rt.create_signal(3_i64);
            (in_a, in_b, after_inner)
        });
        let message = panic_message(|| {
            rt.run_in_scope(a, |_| {
                panic!("callback failure");
            });
        });
        assert_eq!(message, "callback failure");
        assert!(!rt.is_poisoned());
        assert_eq!(rt.current_scope(), scope::ROOT_SCOPE);
        let in_root = rt.create_signal(4_i64);

        rt.dispose_scope(a);
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(in_a);
            }),
            STALE_SIGNAL
        );
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(after_inner);
            }),
            STALE_SIGNAL
        );
        assert_eq!(*rt.get(in_b), 2);
        assert_eq!(*rt.get(in_root), 4);
        rt.dispose_scope(b);
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(in_b);
            }),
            STALE_SIGNAL
        );
        assert_eq!(*rt.get(in_root), 4);
    }

    #[test]
    fn effect_created_nodes_join_the_effect_owner_not_the_scope_that_started_the_flush() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let flush_scope = rt.create_scope(None);
        let owner_scope = rt.create_scope(None);
        let created: Rc<RefCell<Vec<SignalId<i64>>>> = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&created);
        rt.run_in_scope(owner_scope, |rt| {
            rt.create_effect(move |rt| {
                let value = *rt.get(trigger);
                if value > 0 {
                    let child = rt.create_scope(None);
                    sink.borrow_mut().push(rt.create_signal(value));
                    sink.borrow_mut()
                        .push(rt.run_in_scope(child, |rt| rt.create_signal(-value)));
                }
            });
        });

        rt.run_in_scope(flush_scope, |rt| rt.set(trigger, 7));
        let (plain, nested) = (created.borrow()[0], created.borrow()[1]);

        rt.dispose_scope(flush_scope);
        assert_eq!(*rt.get(plain), 7);
        assert_eq!(*rt.get(nested), -7);
        rt.dispose_scope(owner_scope);
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(plain);
            }),
            STALE_SIGNAL
        );
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(nested);
            }),
            STALE_SIGNAL
        );
    }

    #[test]
    fn memo_created_nodes_join_the_memo_owner_not_the_scope_that_pulled_it() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let pull_scope = rt.create_scope(None);
        let owner_scope = rt.create_scope(None);
        let created: Rc<RefCell<Vec<SignalId<i64>>>> = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&created);
        let memo = rt.run_in_scope(owner_scope, |rt| {
            rt.create_memo(move |rt| {
                let value = *rt.get(trigger);
                sink.borrow_mut().push(rt.create_signal(value));
                value
            })
        });
        rt.set(trigger, 5);

        assert_eq!(rt.run_in_scope(pull_scope, |rt| *rt.get(memo)), 5);
        assert_eq!(created.borrow().len(), 2);
        rt.dispose_scope(pull_scope);
        let latest = created.borrow()[1];
        assert_eq!(*rt.get(latest), 5);
        rt.dispose_scope(owner_scope);
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(latest);
            }),
            STALE_SIGNAL
        );
    }

    #[test]
    fn disposal_runs_descendants_first_then_effects_memos_signals_then_the_scope() {
        let log: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let parent = rt.create_scope(None);
        let child = rt.create_scope(Some(parent));
        for (scope, names) in [
            (parent, ["p.effect", "p.memo", "p.signal"]),
            (child, ["c.effect", "c.memo", "c.signal"]),
        ] {
            // Create in the reverse of the disposal order to prove the order is by kind.
            rt.run_in_scope(scope, |rt| {
                let signal_log = Logged {
                    name: names[2],
                    log: Rc::clone(&log),
                };
                rt.create_signal(signal_log);
                let memo_log = Logged {
                    name: names[1],
                    log: Rc::clone(&log),
                };
                rt.create_memo(move |rt| {
                    let _ = &memo_log;
                    *rt.get(trigger)
                });
                let effect_log = Logged {
                    name: names[0],
                    log: Rc::clone(&log),
                };
                rt.create_effect(move |rt| {
                    let _ = &effect_log;
                    let _ = *rt.get(trigger);
                });
            });
        }
        assert!(log.borrow().is_empty());

        rt.dispose_scope(parent);

        assert_eq!(
            *log.borrow(),
            ["c.effect", "c.memo", "c.signal", "p.effect", "p.memo", "p.signal"]
        );
        assert!(!rt.is_scope_alive(parent) && !rt.is_scope_alive(child));
    }

    #[test]
    fn disposing_a_scope_chain_of_100000_scopes_needs_no_recursion() {
        const DEPTH: usize = 100_000;
        let mut rt = Runtime::new();
        let first = rt.create_scope(None);
        let mut last = first;
        for _ in 1..DEPTH {
            last = rt.create_scope(Some(last));
        }
        rt.run_in_scope(last, |rt| {
            let signal = rt.create_signal(1_i64);
            rt.create_memo(move |rt| *rt.get(signal));
        });
        assert_eq!(rt.test_arena_lens().2, DEPTH + 1);

        rt.dispose_scope(first);

        assert!(!rt.is_scope_alive(first) && !rt.is_scope_alive(last));
        assert_eq!(rt.test_free_lens().2, DEPTH);
        // Dropping the runtime releases the free arena without recursion as well.
        let again = rt.create_scope(None);
        let mut tail = again;
        for _ in 1..DEPTH {
            tail = rt.create_scope(Some(tail));
        }
        assert_eq!(rt.test_arena_lens().2, DEPTH + 1);
        drop(rt);
    }

    #[test]
    fn disposing_one_child_scope_keeps_its_siblings_and_parent_intact() {
        let mut rt = Runtime::new();
        let parent = rt.create_scope(None);
        let children: Vec<ScopeId> = (0..5).map(|_| rt.create_scope(Some(parent))).collect();

        rt.dispose_scope(children[1]);
        rt.dispose_scope(children[4]);
        assert!(rt.is_scope_alive(parent));
        for (i, child) in children.iter().enumerate() {
            assert_eq!(rt.is_scope_alive(*child), i != 1 && i != 4);
        }
        let late = rt.create_scope(Some(parent));
        rt.dispose_scope(parent);
        assert!(children.iter().all(|c| !rt.is_scope_alive(*c)));
        assert!(!rt.is_scope_alive(late));
    }

    #[test]
    fn create_dispose_cycles_keep_arena_and_free_list_lengths_constant() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let mut after_first = None;
        for i in 0..1_000_i64 {
            let scope = rt.create_scope(None);
            rt.run_in_scope(scope, |rt| {
                let signal = rt.create_signal(i);
                let memo = rt.create_memo(move |rt| *rt.get(signal) + 1);
                rt.create_effect(move |rt| {
                    let _ = *rt.get(memo);
                    let _ = *rt.get(trigger);
                });
            });
            rt.set(trigger, i + 1);
            rt.dispose_scope(scope);
            let lens = (
                rt.test_arena_lens(),
                rt.test_free_lens(),
                rt.test_deferred_lens(),
            );
            match after_first {
                None => after_first = Some(lens),
                Some(expected) => assert_eq!(lens, expected, "cycle {i}"),
            }
        }
        assert_eq!(after_first.unwrap().0, (3, 1, 2));
        assert_eq!(after_first.unwrap().1, (2, 1, 1));
        assert_eq!(after_first.unwrap().2, (0, 0, 0));
    }

    #[test]
    fn freed_slots_are_reused_last_freed_first_used() {
        let mut rt = Runtime::new();
        let scope = rt.create_scope(None);
        let freed: Vec<usize> = rt.run_in_scope(scope, |rt| {
            (0..3).map(|i| rt.create_signal(i as i64).index).collect()
        });
        let effects: Vec<usize> = rt.run_in_scope(scope, |rt| {
            (0..2).map(|_| rt.create_effect(|_| {}).index).collect()
        });
        let scope_index = scope.index;
        rt.dispose_scope(scope);

        let reused: Vec<usize> = (0..3).map(|i| rt.create_signal(i as i64).index).collect();
        assert_eq!(reused, [freed[2], freed[1], freed[0]]);
        let reused_effects: Vec<usize> = (0..2).map(|_| rt.create_effect(|_| {}).index).collect();
        assert_eq!(reused_effects, [effects[1], effects[0]]);
        let next_scope = rt.create_scope(None);
        assert_eq!(next_scope.index, scope_index);
        assert_ne!(next_scope.generation, scope.generation);
        // The free lists are drained before the arenas grow.
        let before = rt.test_arena_lens();
        rt.create_signal(0_i64);
        assert_eq!(rt.test_arena_lens().0, before.0 + 1);
    }

    #[test]
    fn slots_freed_in_a_batch_or_a_flush_are_reused_only_after_it_ends() {
        let mut rt = Runtime::new();
        let scope = rt.create_scope(None);
        let freed = rt.run_in_scope(scope, |rt| rt.create_signal(1_i64).index);
        rt.batch(|rt| {
            rt.dispose_scope(scope);
            assert_eq!(rt.test_deferred_lens().0, 1);
            assert_eq!(rt.test_free_lens().0, 0);
            let during = rt.create_signal(2_i64);
            assert_ne!(
                during.index, freed,
                "slot must not be reused inside the batch"
            );
        });
        assert_eq!(rt.test_deferred_lens(), (0, 0, 0));
        assert_eq!(rt.create_signal(3_i64).index, freed);

        // The same inside a flush started by `set`.
        let trigger = rt.create_signal(0_i64);
        let scope = rt.create_scope(None);
        let freed = rt.run_in_scope(scope, |rt| rt.create_signal(1_i64).index);
        let observed = Rc::new(Cell::new(usize::MAX));
        let seen = Rc::clone(&observed);
        rt.create_effect(move |rt| {
            if *rt.get(trigger) == 1 {
                rt.dispose_scope(scope);
                assert_eq!(rt.test_free_lens().0, 0);
                seen.set(rt.create_signal(9_i64).index);
            }
        });
        rt.set(trigger, 1);
        assert_ne!(observed.get(), usize::MAX);
        assert_ne!(
            observed.get(),
            freed,
            "slot must not be reused inside the flush"
        );
        assert_eq!(rt.test_deferred_lens(), (0, 0, 0));
        assert_eq!(rt.create_signal(4_i64).index, freed);
    }

    #[test]
    fn queued_effect_of_a_disposed_scope_never_runs_and_its_slot_waits_for_the_batch_end() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let scope = rt.create_scope(None);
        let doomed_runs = Rc::new(Cell::new(0_u32));
        let counter = Rc::clone(&doomed_runs);
        let doomed = rt.run_in_scope(scope, |rt| {
            rt.create_effect(move |rt| {
                let _ = *rt.get(trigger);
                counter.set(counter.get() + 1);
            })
        });
        assert_eq!(doomed_runs.get(), 1);

        let fresh_runs = Rc::new(Cell::new(0_u32));
        let fresh_counter = Rc::clone(&fresh_runs);
        let fresh_index = rt.batch(|rt| {
            rt.set(trigger, 1);
            assert!(rt.pending_effects.contains(&doomed.index));
            rt.dispose_scope(scope);
            assert_eq!(rt.test_deferred_lens().1, 1);
            let fresh = rt.create_effect(move |_| fresh_counter.set(fresh_counter.get() + 1));
            fresh.index
        });
        assert_ne!(fresh_index, doomed.index);
        assert_eq!(
            doomed_runs.get(),
            1,
            "a queued effect of a disposed scope must not run"
        );
        assert_eq!(fresh_runs.get(), 1);
        assert_eq!(rt.test_deferred_lens(), (0, 0, 0));

        // The slot is reused afterwards and only the new occupant reacts to later writes.
        let third_runs = Rc::new(Cell::new(0_u32));
        let third_counter = Rc::clone(&third_runs);
        let third = rt.create_effect(move |rt| {
            let _ = *rt.get(trigger);
            third_counter.set(third_counter.get() + 1);
        });
        assert_eq!(third.index, doomed.index);
        rt.set(trigger, 2);
        assert_eq!(doomed_runs.get(), 1);
        assert_eq!(third_runs.get(), 2);
    }

    #[test]
    fn stale_signal_and_memo_handles_panic_in_every_handle_taking_function() {
        let mut rt = Runtime::new();
        let scope = rt.create_scope(None);
        let (signal, memo) = rt.run_in_scope(scope, |rt| {
            let signal = rt.create_signal(1_i64);
            let memo = rt.create_memo(move |rt| *rt.get(signal));
            (signal, memo)
        });
        rt.dispose_scope(scope);
        let reused = rt.create_signal(5_i64);
        let reused_memo_slot = rt.create_signal(6_i64);
        assert_eq!(
            reused.index, signal.index,
            "the last freed slot is reused first"
        );
        assert_eq!(reused_memo_slot.index, memo.index);

        for _ in 0..2 {
            assert_eq!(
                panic_message(|| {
                    let _ = rt.get(signal);
                }),
                STALE_SIGNAL
            );
            assert_eq!(
                panic_message(|| {
                    let _ = rt.get(memo);
                }),
                STALE_SIGNAL
            );
            assert_eq!(panic_message(|| rt.set(signal, 2)), STALE_SIGNAL);
            assert_eq!(panic_message(|| rt.is_memo_dirty(memo)), STALE_SIGNAL);
            assert_eq!(panic_message(|| rt.dispose_memo(memo)), STALE_SIGNAL);
            assert_eq!(panic_message(|| rt.dispose_memo(signal)), STALE_SIGNAL);
            assert_eq!(
                panic_message(|| rt.create_memo_with_deps(&[signal.untyped()], |_| 0_i64)),
                STALE_SIGNAL
            );
            assert_eq!(
                panic_message(|| rt.create_memo_with_deps_eq(&[memo.untyped()], |_| 0_i64)),
                STALE_SIGNAL
            );
            assert!(!rt.is_poisoned(), "API errors never poison the runtime");
            // The slot's new occupant is untouched.
            assert_eq!(*rt.get(reused), 5);
            assert_eq!(*rt.get(reused_memo_slot), 6);
        }
        assert_eq!(rt.test_arena_lens().0, 2);
    }

    #[test]
    fn stale_handle_set_releases_the_rejected_value() {
        let mut rt = Runtime::new();
        let scope = rt.create_scope(None);
        let signal = rt.run_in_scope(scope, |rt| {
            rt.create_signal(Counted {
                drops: Rc::new(Cell::new(0)),
                panic: None,
            })
        });
        rt.dispose_scope(scope);
        let drops = Rc::new(Cell::new(0));
        let rejected = Counted {
            drops: Rc::clone(&drops),
            panic: None,
        };
        assert_eq!(panic_message(|| rt.set(signal, rejected)), STALE_SIGNAL);
        assert_eq!(drops.get(), 1);
        assert!(!rt.is_poisoned());

        // A panicking destructor of the rejected value poisons but does not mask the API error.
        let drops = Rc::new(Cell::new(0));
        let rejected = Counted {
            drops: Rc::clone(&drops),
            panic: Some("rejected value drop"),
        };
        assert_eq!(panic_message(|| rt.set(signal, rejected)), STALE_SIGNAL);
        assert_eq!(drops.get(), 1);
        assert!(rt.is_poisoned());
    }

    #[test]
    fn stale_static_dependency_rejects_the_memo_and_drops_its_closure() {
        let mut rt = Runtime::new();
        let scope = rt.create_scope(None);
        let signal = rt.run_in_scope(scope, |rt| rt.create_signal(1_i64));
        rt.dispose_scope(scope);
        let drops = Rc::new(Cell::new(0));
        let capture = Counted {
            drops: Rc::clone(&drops),
            panic: None,
        };
        let before = rt.test_arena_lens();

        let message = panic_message(|| {
            rt.create_memo_with_deps(&[signal.untyped()], move |_| {
                let _ = &capture;
                0_i64
            })
        });

        assert_eq!(message, STALE_SIGNAL);
        assert_eq!(drops.get(), 1);
        assert_eq!(rt.test_arena_lens(), before);
        assert!(!rt.is_poisoned());
    }

    #[test]
    fn stale_effect_and_scope_handles_panic_in_every_handle_taking_function() {
        let mut rt = Runtime::new();
        let scope = rt.create_scope(None);
        let effect = rt.run_in_scope(scope, |rt| rt.create_effect(|_| {}));
        rt.dispose_scope(scope);
        let reused = rt.create_effect(|_| {});
        assert_eq!(reused.index, effect.index);

        assert_eq!(panic_message(|| rt.dispose_effect(effect)), STALE_EFFECT);
        rt.dispose_effect(reused);

        let drops = Rc::new(Cell::new(0));
        let capture = Counted {
            drops: Rc::clone(&drops),
            panic: None,
        };
        let ran = Rc::new(Cell::new(false));
        let ran_flag = Rc::clone(&ran);
        let message = panic_message(|| {
            rt.run_in_scope(scope, move |_| {
                let _ = &capture;
                ran_flag.set(true);
            })
        });
        assert_eq!(message, STALE_SCOPE);
        assert!(!ran.get(), "the callback must not run for a stale scope");
        assert_eq!(drops.get(), 1, "the rejected callback is dropped");
        assert_eq!(panic_message(|| rt.create_scope(Some(scope))), STALE_SCOPE);
        assert_eq!(panic_message(|| rt.dispose_scope(scope)), STALE_SCOPE);

        // The slot of the disposed scope is reused; the old id still reports dead.
        let next = rt.create_scope(None);
        assert_eq!(next.index, scope.index);
        assert!(!rt.is_scope_alive(scope));
        assert!(rt.is_scope_alive(next));
        assert_eq!(panic_message(|| rt.dispose_scope(scope)), STALE_SCOPE);
        assert!(rt.is_scope_alive(next));
        assert!(!rt.is_poisoned());
    }

    #[test]
    fn scope_functions_reject_ids_from_another_runtime() {
        let mut rt1 = Runtime::new();
        let mut rt2 = Runtime::new();
        let scope = rt1.create_scope(None);
        let effect = rt1.create_effect(|_| {});
        assert!(panic_message(|| rt2.is_scope_alive(scope)).contains("different Runtime"));
        assert!(panic_message(|| rt2.dispose_scope(scope)).contains("different Runtime"));
        assert!(panic_message(|| rt2.create_scope(Some(scope))).contains("different Runtime"));
        assert!(panic_message(|| rt2.run_in_scope(scope, |_| ())).contains("different Runtime"));
        assert!(panic_message(|| rt2.dispose_effect(effect)).contains("different Runtime"));
        assert!(!rt2.is_poisoned());
        assert!(rt1.is_scope_alive(scope));
    }

    #[test]
    fn reused_slot_never_validates_old_records_or_loses_new_subscribers() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let scope = rt.create_scope(None);
        let old = rt.run_in_scope(scope, |rt| rt.create_signal(10_i64));
        // `parity` recomputes equal when `trigger` changes by an even amount.
        let parity = rt.create_memo_eq(move |rt| *rt.get(trigger) % 2);
        let reads_old = Rc::new(Cell::new(true));
        let runs = Rc::new(Cell::new(0_u32));
        let (flag, counter) = (Rc::clone(&reads_old), Rc::clone(&runs));
        let dependent = rt.create_memo(move |rt| {
            counter.set(counter.get() + 1);
            let base = *rt.get(parity);
            if flag.get() {
                base + *rt.get(old)
            } else {
                base
            }
        });
        assert_eq!(*rt.get(dependent), 10);
        assert_eq!(runs.get(), 1);

        rt.dispose_scope(scope);
        let new = rt.create_signal(10_i64);
        assert_eq!(new.index, old.index, "the slot is reused");
        assert_ne!(new.generation, old.generation);
        assert_eq!(
            rt.signals[new.index].version, 0,
            "the new occupant reports the version the old record saw"
        );
        let new_seen = Rc::new(Cell::new(0_i64));
        let seen = Rc::clone(&new_seen);
        rt.create_effect(move |rt| seen.set(*rt.get(new)));
        let new_memo = rt.create_memo(move |rt| *rt.get(new) * 2);
        assert_eq!(*rt.get(new_memo), 20);

        // 1. The old handle is stale even though its slot is occupied again.
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(old);
            }),
            STALE_SIGNAL
        );
        assert_eq!(panic_message(|| rt.set(old, 1)), STALE_SIGNAL);
        // 2. The dependent keeps its cache and is not notified by the disposal.
        assert!(!rt.is_memo_dirty(dependent));
        assert_eq!(*rt.get(dependent), 10);
        assert_eq!(runs.get(), 1);
        // 3. When it is validated, the old source counts as changed although `parity` is equal
        //    and the new occupant has the recorded version.
        reads_old.set(false);
        rt.set(trigger, 2);
        assert_eq!(*rt.get(parity), 0);
        assert!(rt.is_memo_dirty(dependent));
        assert_eq!(*rt.get(dependent), 0);
        assert_eq!(
            runs.get(),
            2,
            "the dependent recomputed instead of validating"
        );
        // 4. The cleanup of the old dependent record left the new occupant's subscribers alone.
        assert!(rt.signals[new.index]
            .memo_subscribers
            .contains(&new_memo.index));
        assert_eq!(rt.signals[new.index].effect_subscribers.len(), 1);
        rt.dispose_memo(dependent);
        assert!(rt.signals[new.index]
            .memo_subscribers
            .contains(&new_memo.index));
        rt.set(new, 11);
        assert_eq!(new_seen.get(), 11);
        assert_eq!(*rt.get(new_memo), 22);
    }

    #[test]
    fn effect_outside_the_scope_runs_instead_of_validating_against_a_freed_source() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let scope = rt.create_scope(None);
        let old = rt.run_in_scope(scope, |rt| rt.create_signal(1_i64));
        let parity = rt.create_memo_eq(move |rt| *rt.get(trigger) % 2);
        let reads_old = Rc::new(Cell::new(true));
        let runs = Rc::new(Cell::new(0_u32));
        let (flag, counter) = (Rc::clone(&reads_old), Rc::clone(&runs));
        rt.create_effect(move |rt| {
            counter.set(counter.get() + 1);
            let _ = *rt.get(parity);
            if flag.get() {
                let _ = *rt.get(old);
            }
        });
        assert_eq!(runs.get(), 1);

        rt.dispose_scope(scope);
        let _new = rt.create_signal(1_i64);
        assert_eq!(runs.get(), 1, "the disposal does not notify the effect");
        reads_old.set(false);
        rt.set(trigger, 2);
        assert_eq!(runs.get(), 2, "the freed source counts as changed");
        rt.set(trigger, 4);
        assert_eq!(
            runs.get(),
            2,
            "the refreshed effect validates normally again"
        );
    }

    #[test]
    fn dependent_that_reads_a_stale_handle_panics_and_poisons_only_when_it_recomputes() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let scope = rt.create_scope(None);
        let old = rt.run_in_scope(scope, |rt| rt.create_signal(1_i64));
        let dependent = rt.create_memo(move |rt| *rt.get(trigger) + *rt.get(old));
        assert_eq!(*rt.get(dependent), 1);

        rt.dispose_scope(scope);
        assert_eq!(*rt.get(dependent), 1, "cached value stays readable");
        assert!(!rt.is_poisoned());
        rt.set(trigger, 1);
        let message = panic_message(|| {
            let _ = rt.get(dependent);
        });
        assert_eq!(message, STALE_SIGNAL);
        assert!(rt.is_poisoned());
    }

    #[test]
    fn stale_get_inside_an_effect_poisons_the_runtime() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let scope = rt.create_scope(None);
        let old = rt.run_in_scope(scope, |rt| rt.create_signal(1_i64));
        rt.create_effect(move |rt| {
            if *rt.get(trigger) > 0 {
                let _ = *rt.get(old);
            }
        });
        rt.dispose_scope(scope);

        assert_eq!(panic_message(|| rt.set(trigger, 1)), STALE_SIGNAL);
        assert!(rt.is_poisoned());
    }

    #[test]
    fn dispose_scope_refuses_unsafe_states_without_changing_anything() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let target = rt.create_scope(None);
        let child = rt.create_scope(Some(target));
        let signal = rt.run_in_scope(target, |rt| rt.create_signal(3_i64));
        let snapshot = |rt: &Runtime| {
            (
                rt.test_arena_lens(),
                rt.test_free_lens(),
                rt.test_deferred_lens(),
                rt.is_scope_alive(target),
                rt.is_scope_alive(child),
            )
        };
        let before = snapshot(&rt);

        // The scope is current.
        let message = rt.run_in_scope(target, |rt| panic_message(|| rt.dispose_scope(target)));
        assert!(
            message.contains("current through `run_in_scope`"),
            "{message}"
        );
        // A descendant is current.
        let message = rt.run_in_scope(child, |rt| panic_message(|| rt.dispose_scope(target)));
        assert!(
            message.contains("current through `run_in_scope`"),
            "{message}"
        );
        // An unrelated scope entered from inside the target does not make the target
        // disposable: the target is still on the scope stack.
        let message = rt.run_in_scope(target, |rt| {
            let other = rt.create_scope(Some(target));
            rt.run_in_scope(other, |rt| panic_message(|| rt.dispose_scope(target)))
        });
        assert!(
            message.contains("current through `run_in_scope`"),
            "{message}"
        );
        let (now, then) = (snapshot(&rt).0, before.0);
        assert_eq!((now.0, now.1), (then.0, then.1));

        // A memo is computing.
        let memo = rt.create_memo(move |rt| {
            let message = panic_message(|| rt.dispose_scope(target));
            assert!(message.contains("computing a derived memo"), "{message}");
            *rt.get(trigger)
        });
        assert_eq!(*rt.get(memo), 0);
        assert!(!rt.is_poisoned());

        // An effect owned by the scope, or by one of its descendants, is running.
        let seen: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        for owner in [target, child] {
            let sink = Rc::clone(&seen);
            rt.run_in_scope(owner, |rt| {
                rt.create_effect(move |rt| {
                    if *rt.get(trigger) > 0 {
                        sink.borrow_mut()
                            .push(panic_message(|| rt.dispose_scope(target)));
                    }
                });
            });
        }
        rt.set(trigger, 1);
        let seen = seen.borrow();
        assert_eq!(seen.len(), 2);
        assert!(seen
            .iter()
            .all(|message| message.contains("owns a running effect")));

        assert!(!rt.is_poisoned());
        assert!(rt.is_scope_alive(target) && rt.is_scope_alive(child));
        assert_eq!(*rt.get(signal), 3);
        assert!(rt.scope_stack.is_empty());
        // Nothing was freed by any refusal.
        assert_eq!(rt.test_free_lens(), before.1);
        assert_eq!(rt.test_deferred_lens(), before.2);
        rt.dispose_scope(target);
        assert!(!rt.is_scope_alive(target) && !rt.is_scope_alive(child));
    }

    #[test]
    fn effect_may_dispose_an_unrelated_scope_while_it_runs() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let victim = rt.create_scope(None);
        let victim_signal = rt.run_in_scope(victim, |rt| rt.create_signal(1_i64));
        rt.create_effect(move |rt| {
            if *rt.get(trigger) == 1 {
                rt.dispose_scope(victim);
            }
        });
        rt.set(trigger, 1);
        assert!(!rt.is_scope_alive(victim));
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(victim_signal);
            }),
            STALE_SIGNAL
        );
        assert!(!rt.is_poisoned());
    }

    #[test]
    fn explicit_disposal_keeps_the_slot_until_the_owner_scope_is_disposed() {
        let mut rt = Runtime::new();
        let source = rt.create_signal(1_i64);
        let root_memo = rt.create_memo(move |rt| *rt.get(source) + 1);
        let root_effect = rt.create_effect(move |rt| {
            let _ = *rt.get(source);
        });
        let scope = rt.create_scope(None);
        let (memo, effect) = rt.run_in_scope(scope, |rt| {
            (
                rt.create_memo(move |rt| *rt.get(source) * 10),
                rt.create_effect(move |rt| {
                    let _ = *rt.get(source);
                }),
            )
        });
        let lens = rt.test_arena_lens();

        rt.dispose_memo(memo);
        rt.dispose_effect(effect);
        rt.dispose_memo(root_memo);
        rt.dispose_effect(root_effect);
        // A disposed memo stays readable with its cached value.
        rt.set(source, 5);
        assert_eq!(*rt.get(memo), 10);
        assert_eq!(*rt.get(root_memo), 2);
        assert_eq!(rt.test_arena_lens(), lens);
        assert_eq!(rt.test_free_lens(), (0, 0, 0));

        rt.dispose_scope(scope);
        assert_eq!(rt.test_free_lens(), (1, 1, 1));
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(memo);
            }),
            STALE_SIGNAL
        );
        assert_eq!(panic_message(|| rt.dispose_effect(effect)), STALE_EFFECT);
        // The root scope's nodes are never reclaimed.
        assert_eq!(*rt.get(root_memo), 2);
        rt.dispose_effect(root_effect);
    }

    #[test]
    fn slot_at_the_maximum_generation_is_retired_and_never_reused() {
        let mut rt = Runtime::new();
        let scope = rt.create_scope(None);
        let mut signal = rt.run_in_scope(scope, |rt| rt.create_signal(1_i64));
        rt.signals[signal.index].generation = u64::MAX;
        signal.generation = u64::MAX;
        let retired_index = signal.index;

        rt.dispose_scope(scope);

        assert_eq!(
            panic_message(|| {
                let _ = rt.get(signal);
            }),
            STALE_SIGNAL
        );
        assert_eq!(rt.test_free_lens().0, 0);
        let next = rt.create_signal(2_i64);
        assert_ne!(next.index, retired_index);
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(signal);
            }),
            STALE_SIGNAL
        );
        assert_eq!(*rt.get(next), 2);
    }

    #[test]
    fn panicking_drop_in_dispose_scope_poisons_resumes_the_first_panic_and_keeps_the_rest() {
        let mut rt = Runtime::new();
        let scope = rt.create_scope(None);
        let first = Rc::new(Cell::new(0));
        let second = Rc::new(Cell::new(0));
        let third = Rc::new(Cell::new(0));
        rt.run_in_scope(scope, |rt| {
            for (drops, panic) in [
                (&first, Some("first drop")),
                (&second, Some("second drop")),
                (&third, None),
            ] {
                rt.create_signal(Counted {
                    drops: Rc::clone(drops),
                    panic,
                });
            }
        });

        assert_eq!(panic_message(|| rt.dispose_scope(scope)), "first drop");

        assert!(rt.is_poisoned());
        assert_eq!((first.get(), second.get(), third.get()), (1, 0, 0));
        assert!(rt.active_stack.is_empty() && rt.scope_stack.is_empty());
        assert!(panic_message(|| rt.create_scope(None)).contains("poisoned"));
        assert!(panic_message(|| rt.dispose_scope(scope)).contains("poisoned"));
        // Unreleased resources are released when the runtime is dropped, and the drop panic of
        // the remaining resource resumes there.
        let message = panic_message(|| drop(rt));
        assert_eq!(message, "second drop");
        assert_eq!((first.get(), second.get(), third.get()), (1, 1, 1));
    }

    #[test]
    fn panicking_closure_and_value_drops_of_one_memo_are_both_released_first_panic_wins() {
        let mut rt = Runtime::new();
        let scope = rt.create_scope(None);
        let closure_drops = Rc::new(Cell::new(0));
        let value_drops = Rc::new(Cell::new(0));
        let (capture, value_counter) = (
            Counted {
                drops: Rc::clone(&closure_drops),
                panic: Some("closure drop"),
            },
            Rc::clone(&value_drops),
        );
        rt.run_in_scope(scope, |rt| {
            rt.create_memo(move |_| {
                let _ = &capture;
                Counted {
                    drops: Rc::clone(&value_counter),
                    panic: Some("value drop"),
                }
            });
        });

        assert_eq!(panic_message(|| rt.dispose_scope(scope)), "closure drop");

        assert!(rt.is_poisoned());
        assert_eq!((closure_drops.get(), value_drops.get()), (1, 1));
        // Nothing is left for the runtime drop to release or to panic about.
        drop(rt);
        assert_eq!((closure_drops.get(), value_drops.get()), (1, 1));
    }

    #[test]
    fn equal_recomputation_keeps_the_version_and_skips_downstream_memo_and_effect() {
        let mut rt = Runtime::new();
        let source = rt.create_signal(1_i64);
        let eq_runs = Rc::new(Cell::new(0_u32));
        let down_runs = Rc::new(Cell::new(0_u32));
        let effect_runs = Rc::new(Cell::new(0_u32));
        let counter = Rc::clone(&eq_runs);
        let bucket = rt.create_memo_eq(move |rt| {
            counter.set(counter.get() + 1);
            *rt.get(source) / 10
        });
        let counter = Rc::clone(&down_runs);
        let downstream = rt.create_memo(move |rt| {
            counter.set(counter.get() + 1);
            *rt.get(bucket) + 100
        });
        let counter = Rc::clone(&effect_runs);
        let observed = Rc::new(Cell::new(0_i64));
        let seen = Rc::clone(&observed);
        rt.create_effect(move |rt| {
            counter.set(counter.get() + 1);
            seen.set(*rt.get(downstream));
        });
        assert_eq!(
            (eq_runs.get(), down_runs.get(), effect_runs.get()),
            (1, 1, 1)
        );
        let version = rt.signals[bucket.index].version;

        // Equal: the equality memo recomputes, nothing downstream runs.
        rt.set(source, 2);
        assert_eq!(
            (eq_runs.get(), down_runs.get(), effect_runs.get()),
            (2, 1, 1)
        );
        assert_eq!(rt.signals[bucket.index].version, version);
        assert!(!rt.is_memo_dirty(downstream));
        assert_eq!(*rt.get(downstream), 100);
        assert_eq!(
            (eq_runs.get(), down_runs.get(), effect_runs.get()),
            (2, 1, 1)
        );

        // Unequal: the change propagates.
        rt.set(source, 25);
        assert_eq!(
            (eq_runs.get(), down_runs.get(), effect_runs.get()),
            (3, 2, 2)
        );
        assert_eq!(rt.signals[bucket.index].version, version + 1);
        assert_eq!(observed.get(), 102);
    }

    #[test]
    fn plain_memos_still_increment_the_version_on_equal_recomputation() {
        let mut rt = Runtime::new();
        let source = rt.create_signal(1_i64);
        let down_runs = Rc::new(Cell::new(0_u32));
        let bucket = rt.create_memo(move |rt| *rt.get(source) / 10);
        let counter = Rc::clone(&down_runs);
        let downstream = rt.create_memo(move |rt| {
            counter.set(counter.get() + 1);
            *rt.get(bucket)
        });
        assert_eq!(*rt.get(downstream), 0);
        let version = rt.signals[bucket.index].version;

        rt.set(source, 2);
        assert_eq!(*rt.get(downstream), 0);

        assert_eq!(rt.signals[bucket.index].version, version + 1);
        assert_eq!(down_runs.get(), 2);
    }

    #[test]
    fn equality_memo_with_static_deps_applies_the_same_cutoff() {
        let mut rt = Runtime::new();
        let source = rt.create_signal(1_i64);
        let bucket =
            rt.create_memo_with_deps_eq(&[source.untyped()], move |rt| *rt.get(source) / 10);
        let down_runs = Rc::new(Cell::new(0_u32));
        let counter = Rc::clone(&down_runs);
        let downstream = rt.create_memo_with_deps(&[bucket.untyped()], move |rt| {
            counter.set(counter.get() + 1);
            *rt.get(bucket)
        });
        assert_eq!(*rt.get(downstream), 0);
        let version = rt.signals[bucket.index].version;

        rt.set(source, 5);
        assert_eq!(*rt.get(downstream), 0);
        assert_eq!(rt.signals[bucket.index].version, version);
        assert_eq!(down_runs.get(), 1);

        rt.set(source, 30);
        assert_eq!(*rt.get(downstream), 3);
        assert_eq!(down_runs.get(), 2);
    }

    #[test]
    fn equality_memo_first_evaluation_always_stores_its_value() {
        #[derive(Debug)]
        struct AlwaysEqual(u32);
        impl PartialEq for AlwaysEqual {
            fn eq(&self, _: &Self) -> bool {
                true
            }
        }
        let mut rt = Runtime::new();
        let unit = rt.create_memo_eq(|_| ());
        assert_eq!(rt.signals[unit.index].version, 1);
        let source = rt.create_signal(7_u32);
        let memo = rt.create_memo_eq(move |rt| AlwaysEqual(*rt.get(source)));
        assert_eq!(rt.get(memo).0, 7);
        assert_eq!(rt.signals[memo.index].version, 1);
        // Later recomputations are all "equal": the first stored value is kept.
        rt.set(source, 8);
        assert_eq!(rt.get(memo).0, 7);
        assert_eq!(rt.signals[memo.index].version, 1);
    }

    #[test]
    fn equal_recomputation_commits_the_new_dependency_edges() {
        let mut rt = Runtime::new();
        let flip = rt.create_signal(false);
        let a = rt.create_signal(5_i64);
        let b = rt.create_signal(5_i64);
        let memo = rt.create_memo_eq(move |rt| {
            if *rt.get(flip) {
                *rt.get(b)
            } else {
                *rt.get(a)
            }
        });
        assert_eq!(*rt.get(memo), 5);
        assert!(rt.signals[a.index].memo_subscribers.contains(&memo.index));

        rt.set(flip, true);
        assert_eq!(*rt.get(memo), 5);

        assert!(!rt.signals[a.index].memo_subscribers.contains(&memo.index));
        assert!(rt.signals[b.index].memo_subscribers.contains(&memo.index));
        assert_eq!(rt.signals[memo.index].version, 1);
        rt.set(b, 6);
        assert_eq!(*rt.get(memo), 6);
        assert_eq!(rt.signals[memo.index].version, 2);
        rt.set(a, 100);
        assert!(!rt.is_memo_dirty(memo));
    }

    #[test]
    fn panicking_drop_of_a_discarded_equal_value_poisons_and_resumes_its_panic() {
        struct Tracked {
            id: i64,
            panic: bool,
            drops: Rc<Cell<u32>>,
        }
        impl PartialEq for Tracked {
            fn eq(&self, other: &Self) -> bool {
                self.id == other.id
            }
        }
        impl Drop for Tracked {
            fn drop(&mut self) {
                self.drops.set(self.drops.get() + 1);
                if self.panic && !std::thread::panicking() {
                    panic!("discarded value drop");
                }
            }
        }
        let mut rt = Runtime::new();
        let source = rt.create_signal(0_i64);
        let drops = Rc::new(Cell::new(0));
        let counter = Rc::clone(&drops);
        let memo = rt.create_memo_eq(move |rt| {
            let value = *rt.get(source);
            Tracked {
                id: value / 10,
                // Only the recomputed value panics when it is discarded as equal.
                panic: value > 0,
                drops: Rc::clone(&counter),
            }
        });
        assert_eq!(rt.get(memo).id, 0);

        rt.set(source, 1);
        let message = panic_message(|| {
            let _ = rt.get(memo);
        });

        assert_eq!(message, "discarded value drop");
        assert!(rt.is_poisoned());
        assert_eq!(
            drops.get(),
            1,
            "the equal replacement was dropped, the cache was kept"
        );
        assert!(rt.computing_memos.is_empty() && rt.checking_memos.is_empty());
        drop(rt);
        assert_eq!(drops.get(), 2);
    }

    #[test]
    fn panicking_equality_comparison_poisons_and_resumes_its_panic() {
        struct Fragile(i64);
        impl PartialEq for Fragile {
            fn eq(&self, _: &Self) -> bool {
                panic!("comparison failed");
            }
        }
        let mut rt = Runtime::new();
        let source = rt.create_signal(0_i64);
        let memo = rt.create_memo_eq(move |rt| Fragile(*rt.get(source)));
        assert_eq!(rt.get(memo).0, 0);

        rt.set(source, 1);
        assert_eq!(
            panic_message(|| {
                let _ = rt.get(memo);
            }),
            "comparison failed"
        );
        assert!(rt.is_poisoned());
        assert!(rt.active_stack.is_empty() && rt.computing_memos.is_empty());
    }

    #[test]
    fn dirty_memo_in_a_reused_slot_is_not_run_when_a_static_dependency_edge_is_validated() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let scope = rt.create_scope(None);
        let old = rt.run_in_scope(scope, |rt| rt.create_memo(move |rt| *rt.get(trigger)));
        let dependent_runs = Rc::new(Cell::new(0_u32));
        let counter = Rc::clone(&dependent_runs);
        // The dependent never reads the stale handle; only the declared edge refers to it.
        let dependent = rt.create_memo_with_deps(&[old.untyped()], move |rt| {
            counter.set(counter.get() + 1);
            *rt.get(trigger) + 1000
        });
        rt.dispose_scope(scope);
        let replacement_runs = Rc::new(Cell::new(0_u32));
        let counter = Rc::clone(&replacement_runs);
        let replacement = rt.create_memo(move |rt| {
            counter.set(counter.get() + 1);
            *rt.get(trigger) + 1
        });
        assert_eq!(
            replacement.index, old.index,
            "the memo reuses the freed slot"
        );
        assert_eq!((dependent_runs.get(), replacement_runs.get()), (1, 1));

        rt.set(trigger, 5);
        assert!(rt.is_memo_dirty(dependent) && rt.is_memo_dirty(replacement));
        assert_eq!(*rt.get(dependent), 1005);

        assert_eq!(dependent_runs.get(), 2);
        assert_eq!(
            replacement_runs.get(),
            1,
            "validating the old edge must not pull the occupant"
        );
        assert!(rt.is_memo_dirty(replacement));
        assert_eq!(*rt.get(replacement), 6);
        assert_eq!(replacement_runs.get(), 2);
    }

    #[test]
    fn dirty_memo_in_a_reused_slot_is_not_run_when_a_check_validation_meets_the_old_edge() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        let parity = rt.create_memo_eq(move |rt| *rt.get(trigger) % 2);
        let scope = rt.create_scope(None);
        let old = rt.run_in_scope(scope, |rt| rt.create_memo(move |rt| *rt.get(trigger)));
        let reads_old = Rc::new(Cell::new(true));
        let dependent_runs = Rc::new(Cell::new(0_u32));
        let (flag, counter) = (Rc::clone(&reads_old), Rc::clone(&dependent_runs));
        // The stale edge is recorded first, so validation meets it before any other edge.
        let dependent = rt.create_memo(move |rt| {
            counter.set(counter.get() + 1);
            let base = if flag.get() { *rt.get(old) } else { 0 };
            base + *rt.get(parity)
        });
        rt.dispose_scope(scope);
        let replacement_runs = Rc::new(Cell::new(0_u32));
        let counter = Rc::clone(&replacement_runs);
        let replacement = rt.create_memo(move |rt| {
            counter.set(counter.get() + 1);
            *rt.get(trigger) + 1
        });
        assert_eq!(replacement.index, old.index);
        reads_old.set(false);

        rt.set(trigger, 2);
        assert!(rt.is_memo_dirty(replacement));
        assert_eq!(*rt.get(dependent), 0);

        assert_eq!(
            dependent_runs.get(),
            2,
            "the stale edge forced the dependent to recompute"
        );
        assert_eq!(
            replacement_runs.get(),
            1,
            "validating the old edge must not pull the occupant"
        );
        assert_eq!(*rt.get(replacement), 3);
        assert_eq!(replacement_runs.get(), 2);
    }

    #[test]
    fn repeated_child_scope_cycles_keep_the_parent_child_list_bounded() {
        let mut rt = Runtime::new();
        let parent = rt.create_scope(None);
        let keeper = rt.create_scope(Some(parent));
        for _ in 0..1_000 {
            let child = rt.create_scope(Some(parent));
            rt.run_in_scope(child, |rt| {
                rt.create_signal(1_i64);
            });
            assert_eq!(rt.test_scope_child_count(parent), 2);
            rt.dispose_scope(child);
            assert_eq!(rt.test_scope_child_count(parent), 1);
        }
        assert_eq!(
            rt.test_arena_lens().2,
            4,
            "root, parent, keeper and one reused child slot"
        );
        assert!(rt.is_scope_alive(keeper));
    }

    #[test]
    fn reused_child_scope_slot_under_another_parent_survives_disposal_of_the_first_parent() {
        let mut rt = Runtime::new();
        let parent_a = rt.create_scope(None);
        let parent_b = rt.create_scope(None);
        let first_child = rt.create_scope(Some(parent_a));
        rt.dispose_scope(first_child);
        assert_eq!(rt.test_scope_child_count(parent_a), 0);

        let child_b = rt.create_scope(Some(parent_b));
        assert_eq!(
            child_b.index, first_child.index,
            "the freed child slot is reused"
        );
        let signal = rt.run_in_scope(child_b, |rt| rt.create_signal(7_i64));
        let memo = rt.run_in_scope(child_b, |rt| rt.create_memo(move |rt| *rt.get(signal) + 1));

        rt.dispose_scope(parent_a);

        assert!(rt.is_scope_alive(parent_b) && rt.is_scope_alive(child_b));
        assert_eq!(*rt.get(memo), 8);
        rt.set(signal, 9);
        assert_eq!(*rt.get(memo), 10);
        rt.dispose_scope(parent_b);
        assert!(!rt.is_scope_alive(child_b));
        assert_eq!(panic_message(|| rt.dispose_scope(child_b)), STALE_SCOPE);
    }

    #[test]
    fn two_equality_memos_changed_in_one_batch_run_their_shared_consumers_once() {
        for equal_first in [true, false] {
            let mut rt = Runtime::new();
            let (a, b) = (rt.create_signal(1_i64), rt.create_signal(1_i64));
            let bucket_a = rt.create_memo_eq(move |rt| *rt.get(a) / 10);
            let bucket_b = rt.create_memo_eq(move |rt| *rt.get(b) / 10);
            let consumer_runs = Rc::new(Cell::new(0_u32));
            let counter = Rc::clone(&consumer_runs);
            let consumer = rt.create_memo(move |rt| {
                counter.set(counter.get() + 1);
                *rt.get(bucket_a) + *rt.get(bucket_b)
            });
            let effect_runs = Rc::new(Cell::new(0_u32));
            let observed = Rc::new(Cell::new(-1_i64));
            let (counter, seen) = (Rc::clone(&effect_runs), Rc::clone(&observed));
            rt.create_effect(move |rt| {
                counter.set(counter.get() + 1);
                seen.set(*rt.get(consumer));
            });
            assert_eq!(
                (consumer_runs.get(), effect_runs.get(), observed.get()),
                (1, 1, 0)
            );

            rt.batch(|rt| {
                if equal_first {
                    rt.set(a, 2);
                    rt.set(b, 25);
                } else {
                    rt.set(b, 25);
                    rt.set(a, 2);
                }
            });

            assert_eq!(consumer_runs.get(), 2, "equal_first={equal_first}");
            assert_eq!(effect_runs.get(), 2, "equal_first={equal_first}");
            assert_eq!(observed.get(), 2);
        }
    }

    #[test]
    fn panicking_comparison_with_a_panicking_discarded_value_resumes_the_comparison_panic() {
        struct Fragile {
            id: i64,
            drops: Rc<Cell<u32>>,
        }
        impl PartialEq for Fragile {
            fn eq(&self, _: &Self) -> bool {
                panic!("comparison failed");
            }
        }
        impl Drop for Fragile {
            fn drop(&mut self) {
                self.drops.set(self.drops.get() + 1);
                // Only the replacement value (id > 0) panics when it is discarded.
                if self.id > 0 && !std::thread::panicking() {
                    panic!("discarded value drop");
                }
            }
        }
        let mut rt = Runtime::new();
        let source = rt.create_signal(0_i64);
        let drops = Rc::new(Cell::new(0));
        let counter = Rc::clone(&drops);
        let memo = rt.create_memo_eq(move |rt| Fragile {
            id: *rt.get(source),
            drops: Rc::clone(&counter),
        });
        assert_eq!(rt.get(memo).id, 0);

        rt.set(source, 1);
        let message = panic_message(|| {
            let _ = rt.get(memo);
        });

        assert_eq!(message, "comparison failed");
        assert!(rt.is_poisoned());
        assert_eq!(
            drops.get(),
            1,
            "the discarded value was dropped with its panic silenced"
        );
        assert!(rt.active_stack.is_empty() && rt.computing_memos.is_empty());
        drop(rt);
        assert_eq!(
            drops.get(),
            2,
            "the cached value is released with the runtime"
        );
    }

    #[test]
    fn stale_scope_in_run_in_scope_drops_the_callback_and_poisons_only_if_its_drop_panics() {
        let mut rt = Runtime::new();
        let scope = rt.create_scope(None);
        rt.dispose_scope(scope);

        // A callback whose destructor panics: the stale-scope error surfaces and the drop
        // panic is absorbed into a poisoned runtime.
        let drops = Rc::new(Cell::new(0));
        let capture = Counted {
            drops: Rc::clone(&drops),
            panic: Some("callback drop"),
        };
        let ran = Rc::new(Cell::new(false));
        let flag = Rc::clone(&ran);
        let message = panic_message(|| {
            rt.run_in_scope(scope, move |_| {
                let _ = &capture;
                flag.set(true);
            })
        });
        assert_eq!(message, STALE_SCOPE);
        assert_eq!(drops.get(), 1);
        assert!(!ran.get());
        assert!(rt.is_poisoned());

        // The same call with a callback that drops quietly does not poison.
        let mut healthy = Runtime::new();
        let scope = healthy.create_scope(None);
        healthy.dispose_scope(scope);
        let drops = Rc::new(Cell::new(0));
        let capture = Counted {
            drops: Rc::clone(&drops),
            panic: None,
        };
        let message = panic_message(|| {
            healthy.run_in_scope(scope, move |_| {
                let _ = &capture;
            })
        });
        assert_eq!(message, STALE_SCOPE);
        assert_eq!(drops.get(), 1);
        assert!(!healthy.is_poisoned());
    }

    #[test]
    fn check_effect_reruns_without_pulling_a_dirty_memo_that_reuses_a_freed_source_slot() {
        let mut rt = Runtime::new();
        let trigger = rt.create_signal(0_i64);
        // The effect reaches `trigger` only through this memo, so a write leaves it in `Check`.
        let doubled = rt.create_memo(move |rt| *rt.get(trigger) * 2);
        let source = rt.create_signal(1_i64);
        let scope = rt.create_scope(None);
        let old = rt.run_in_scope(scope, |rt| rt.create_signal(7_i64));
        let reads_old = Rc::new(Cell::new(true));
        let effect_runs = Rc::new(Cell::new(0_u32));
        let observed = Rc::new(Cell::new(-1_i64));
        let (flag, counter, seen) = (
            Rc::clone(&reads_old),
            Rc::clone(&effect_runs),
            Rc::clone(&observed),
        );
        // The stale edge is recorded first, so validation meets it before the edge to `doubled`.
        rt.create_effect(move |rt| {
            counter.set(counter.get() + 1);
            let base = if flag.get() { *rt.get(old) } else { 0 };
            seen.set(base + *rt.get(doubled));
        });
        assert_eq!((effect_runs.get(), observed.get()), (1, 7));

        rt.dispose_scope(scope);
        let replacement_runs = Rc::new(Cell::new(0_u32));
        let counter = Rc::clone(&replacement_runs);
        let replacement = rt.create_memo(move |rt| {
            counter.set(counter.get() + 1);
            *rt.get(source) * 10
        });
        assert_eq!(
            replacement.index, old.index,
            "the memo reuses the freed slot"
        );
        rt.set(source, 2);
        assert!(rt.is_memo_dirty(replacement));
        reads_old.set(false);

        rt.set(trigger, 1);
        assert_eq!(effect_runs.get(), 2, "the stale edge counts as changed");
        assert_eq!(observed.get(), 2);
        assert_eq!(
            replacement_runs.get(),
            1,
            "validating the old edge must not pull the occupant"
        );
        assert_eq!(*rt.get(replacement), 20);
        assert_eq!(replacement_runs.get(), 2);
    }

    #[test]
    fn check_effect_reading_an_equal_and_an_unequal_equality_memo_runs_once_with_the_new_value() {
        let mut rt = Runtime::new();
        let (a, b) = (rt.create_signal(1_i64), rt.create_signal(1_i64));
        let bucket_a = rt.create_memo_eq(move |rt| *rt.get(a) / 10);
        let bucket_b = rt.create_memo_eq(move |rt| *rt.get(b) / 10);
        let effect_runs = Rc::new(Cell::new(0_u32));
        let observed = Rc::new(Cell::new(-1_i64));
        let (counter, seen) = (Rc::clone(&effect_runs), Rc::clone(&observed));
        // The effect reads both memos directly, the one that recomputes equal first.
        rt.create_effect(move |rt| {
            counter.set(counter.get() + 1);
            let first = *rt.get(bucket_a);
            seen.set(first + *rt.get(bucket_b));
        });
        assert_eq!((effect_runs.get(), observed.get()), (1, 0));

        rt.batch(|rt| {
            rt.set(a, 2);
            rt.set(b, 25);
        });

        assert_eq!(effect_runs.get(), 2, "the effect runs exactly once more");
        assert_eq!(observed.get(), 2, "it sees the unequal memo's new value");
    }
}
