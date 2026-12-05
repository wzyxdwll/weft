//! Ownership scopes, slot pools and iterative disposal for [`Runtime`].
//!
//! Every signal, memo, effect and scope has exactly one owner scope. Disposing a scope frees the
//! arena slots of everything it owns. A freed slot's generation increases, so handles and
//! dependency records issued for the previous occupant stop validating, and the slot only joins
//! the free list once no queue or stack of the scheduler can refer to it any more.

use super::{
    drop_silencing_panics, ActiveConsumer, EffectFn, EffectSlot, IndexedDeps, MemoInfo, NodeState,
    Runtime, SignalSlot,
};
use std::any::Any;
use std::collections::BTreeSet;

/// Slot index of the root scope in `Runtime::scopes`.
pub(crate) const ROOT_SCOPE: usize = 0;

/// Copyable handle to an ownership scope created by [`Runtime::create_scope`].
///
/// The handle records the slot generation it was issued with. After the scope is disposed,
/// [`Runtime::run_in_scope`], [`Runtime::create_scope`] and [`Runtime::dispose_scope`] panic with
/// `ScopeId refers to a disposed scope` and [`Runtime::is_scope_alive`] returns `false`, even if
/// the slot has been reused by a newer scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScopeId {
    pub(crate) runtime_id: u64,
    pub(crate) index: usize,
    pub(crate) generation: u64,
}

/// One entry of the scope arena.
pub(crate) struct ScopeSlot {
    /// Increases when the slot is freed.
    generation: u64,
    /// `false` while the slot is free or retired.
    alive: bool,
    /// Slot index of the parent scope (`ROOT_SCOPE` for children of the root).
    parent: usize,
    /// Position of this scope in `parent.children`, so detaching is O(1).
    child_pos: usize,
    children: Vec<usize>,
    /// Owned nodes, in creation order. Nodes are only ever removed together with the scope.
    effects: Vec<usize>,
    memos: Vec<usize>,
    signals: Vec<usize>,
    /// Number of `run_in_scope` calls currently inside this scope.
    entered: usize,
    /// Number of effects owned by this scope that are currently running.
    running_effects: usize,
}

impl ScopeSlot {
    pub(crate) fn root() -> Self {
        Self::new(0, ROOT_SCOPE, 0)
    }

    fn new(generation: u64, parent: usize, child_pos: usize) -> Self {
        Self {
            generation,
            alive: true,
            parent,
            child_pos,
            children: Vec::new(),
            effects: Vec::new(),
            memos: Vec::new(),
            signals: Vec::new(),
            entered: 0,
            running_effects: 0,
        }
    }
}

/// Free list of one arena. Slots are reused last-freed, first-used.
#[derive(Default)]
pub(crate) struct SlotPool {
    /// Slots that may be reused now; the next slot is popped from the end.
    free: Vec<usize>,
    /// Slots freed while a batch, a flush or a callback is active, in the order they were freed.
    /// They join `free` once the outermost of these ends.
    deferred: Vec<usize>,
}

impl SlotPool {
    /// Queue a freed slot for reuse. A slot whose generation reached the maximum is retired
    /// instead, so a generation never wraps.
    fn release(&mut self, index: usize, generation: &mut u64) {
        if let Some(next) = generation.checked_add(1) {
            *generation = next;
            self.deferred.push(index);
        }
    }

    fn make_reusable(&mut self) {
        self.free.append(&mut self.deferred);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScopeFrameKind {
    /// Entered through [`Runtime::run_in_scope`].
    Entered,
    /// The owner scope of a running effect.
    Effect,
    /// The owner scope of a computing memo.
    Memo,
}

/// An entry of the scope stack; the innermost one is the current scope.
pub(crate) struct ScopeFrame {
    scope: usize,
    kind: ScopeFrameKind,
}

impl Runtime {
    /// Create a scope. `Some(parent)` makes it a child of `parent`; `None` makes it a child of the
    /// current scope.
    ///
    /// The current scope is the root scope outside any [`Runtime::run_in_scope`] call. While a
    /// memo computes or an effect runs, it is the scope that owns that memo or effect. The new
    /// scope is owned by its parent: disposing the parent disposes it first.
    ///
    /// Panics if the runtime is poisoned, or if `parent` belongs to a different [`Runtime`] or
    /// has been disposed.
    pub fn create_scope(&mut self, parent: Option<ScopeId>) -> ScopeId {
        self.assert_not_poisoned();
        let parent = match parent {
            Some(parent) => self.assert_scope_handle(parent),
            None => self.current_scope(),
        };
        let (index, generation) = self.alloc_scope_slot(parent);
        ScopeId {
            runtime_id: self.id,
            index,
            generation,
        }
    }

    /// Run `f` with `scope` as the current scope: every signal, memo, effect and scope created by
    /// `f` outside a memo or effect callback is owned by `scope`.
    ///
    /// The previous scope is restored when `f` returns or unwinds. A panic from `f` is not
    /// swallowed and does not by itself poison the runtime. While `f` runs, `scope` and its
    /// ancestors cannot be disposed.
    ///
    /// Panics if the runtime is poisoned, or if `scope` belongs to a different [`Runtime`] or has
    /// been disposed. `f` is dropped in those cases without being called.
    pub fn run_in_scope<R>(&mut self, scope: ScopeId, f: impl FnOnce(&mut Runtime) -> R) -> R {
        if self.poisoned {
            drop_silencing_panics(f);
            panic!("Runtime is poisoned after a panic inside a reactive callback");
        }
        if let Some(message) = self.scope_rejection(scope) {
            self.reject_dropping(f, message);
        }
        let mark = self.enter_scope_frame(scope.index, ScopeFrameKind::Entered);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.leave_scope_frames(mark);
        match result {
            Ok(value) => {
                if self.poisoned {
                    drop_silencing_panics(value);
                    panic!("Runtime is poisoned after a panic inside a reactive callback");
                }
                value
            }
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Dispose `scope`, all of its descendant scopes and every signal, memo and effect they own,
    /// and free their arena slots for reuse.
    ///
    /// The order is deterministic and iterative, so a chain of 100,000 nested scopes needs no
    /// native recursion: descendant scopes are disposed before their parents; within one scope
    /// effects are disposed first, then memos, then signals, then the scope itself. Each node
    /// leaves the subscriber sets of the sources it read. User values, memo closures and effect
    /// closures are dropped inside the poison boundary: if one of their destructors panics, the
    /// runtime is poisoned and the first panic resumes, and the resources not yet released are
    /// released when the [`Runtime`] is dropped.
    ///
    /// A memo or effect outside the disposed scope that read a disposed node keeps its cached
    /// value and is not notified. If it is validated later, the disposed source counts as changed
    /// and the dependent recomputes. An effect of the scope that is already queued never runs.
    ///
    /// Slots freed while a batch, a flush or a memo or effect callback is active join the free
    /// list only when the outermost of them ends.
    ///
    /// Panics, before changing any state, if the runtime is poisoned, if `scope` belongs to a
    /// different [`Runtime`] or has been disposed, if any memo is computing, if `scope` or one of
    /// its descendants is current through [`Runtime::run_in_scope`], or if `scope` or one of its
    /// descendants owns an effect that is currently running.
    pub fn dispose_scope(&mut self, scope: ScopeId) {
        self.assert_not_poisoned();
        let top = self.assert_scope_handle(scope);
        assert!(
            !self
                .active_stack
                .iter()
                .any(|consumer| matches!(consumer, ActiveConsumer::Memo(_))),
            "cannot call `dispose_scope` while computing a derived memo"
        );

        // Collect the subtree in pre-order with an explicit work list. Reversed, it lists every
        // scope after all of its descendants.
        let mut order = Vec::new();
        let mut pending = vec![top];
        while let Some(index) = pending.pop() {
            order.push(index);
            pending.extend_from_slice(&self.scopes[index].children);
        }
        for &index in &order {
            let slot = &self.scopes[index];
            assert!(
                slot.entered == 0,
                "cannot dispose a scope that is current through `run_in_scope`"
            );
            assert!(
                slot.running_effects == 0,
                "cannot dispose a scope that owns a running effect"
            );
        }

        self.detach_scope_from_parent(top);
        for &index in order.iter().rev() {
            self.dispose_scope_nodes(index);
            self.free_scope_slot(index);
        }
        self.reclaim_deferred_slots();
    }

    /// Returns `true` if `scope` has not been disposed. Never panics on a stale id and does not
    /// require a healthy runtime; panics only if `scope` belongs to a different [`Runtime`].
    pub fn is_scope_alive(&self, scope: ScopeId) -> bool {
        assert_eq!(
            scope.runtime_id, self.id,
            "ScopeId belongs to a different Runtime instance"
        );
        self.scope_is_live(scope.index, scope.generation)
    }

    /// Slot index of the current scope.
    pub(crate) fn current_scope(&self) -> usize {
        self.scope_stack
            .last()
            .map_or(ROOT_SCOPE, |frame| frame.scope)
    }

    /// Make `scope` the current scope and return the mark to pass to `leave_scope_frames`.
    pub(crate) fn enter_scope_frame(&mut self, scope: usize, kind: ScopeFrameKind) -> usize {
        let mark = self.scope_stack.len();
        match kind {
            ScopeFrameKind::Entered => self.scopes[scope].entered += 1,
            ScopeFrameKind::Effect => self.scopes[scope].running_effects += 1,
            ScopeFrameKind::Memo => {}
        }
        self.scope_stack.push(ScopeFrame { scope, kind });
        mark
    }

    /// Pop scope frames down to `mark`. Idempotent: after a poison reset cleared the stack it does
    /// nothing, so every boundary can call it on both the normal and the unwind path.
    pub(crate) fn leave_scope_frames(&mut self, mark: usize) {
        while self.scope_stack.len() > mark {
            let Some(frame) = self.scope_stack.pop() else {
                break;
            };
            let slot = &mut self.scopes[frame.scope];
            match frame.kind {
                ScopeFrameKind::Entered => slot.entered = slot.entered.saturating_sub(1),
                ScopeFrameKind::Effect => {
                    slot.running_effects = slot.running_effects.saturating_sub(1);
                }
                ScopeFrameKind::Memo => {}
            }
        }
    }

    fn scope_is_live(&self, index: usize, generation: u64) -> bool {
        index != ROOT_SCOPE
            && self
                .scopes
                .get(index)
                .is_some_and(|slot| slot.alive && slot.generation == generation)
    }

    fn scope_rejection(&self, scope: ScopeId) -> Option<&'static str> {
        if scope.runtime_id != self.id {
            Some("ScopeId belongs to a different Runtime instance")
        } else if !self.scope_is_live(scope.index, scope.generation) {
            Some("ScopeId refers to a disposed scope")
        } else {
            None
        }
    }

    /// Panics unless `scope` names a live scope of this runtime; returns its slot index.
    fn assert_scope_handle(&self, scope: ScopeId) -> usize {
        assert_eq!(
            scope.runtime_id, self.id,
            "ScopeId belongs to a different Runtime instance"
        );
        assert!(
            self.scope_is_live(scope.index, scope.generation),
            "ScopeId refers to a disposed scope"
        );
        scope.index
    }

    /// Let deferred slots join the free lists, but only when no batch, flush, or memo or effect
    /// callback is active: only then can no queue, causal graph or stack refer to them.
    pub(crate) fn reclaim_deferred_slots(&mut self) {
        if self.batch_depth != 0 || self.flushing || !self.active_stack.is_empty() {
            return;
        }
        self.signal_pool.make_reusable();
        self.effect_pool.make_reusable();
        self.scope_pool.make_reusable();
    }

    /// Store a new signal or memo in a reused or fresh slot owned by the current scope.
    pub(crate) fn alloc_signal_slot(
        &mut self,
        value: Box<dyn Any>,
        memo: Option<MemoInfo>,
    ) -> (usize, u64) {
        let owner = self.current_scope();
        let is_memo = memo.is_some();
        let make = move |generation: u64| SignalSlot {
            value,
            version: 0,
            generation,
            alive: true,
            owner,
            effect_subscribers: BTreeSet::new(),
            memo_subscribers: BTreeSet::new(),
            memo,
        };
        let (index, generation) = if let Some(index) = self.signal_pool.free.pop() {
            let generation = self.signals[index].generation;
            self.signals[index] = make(generation);
            (index, generation)
        } else {
            self.signals.push(make(0));
            (self.signals.len() - 1, 0)
        };
        let owner_slot = &mut self.scopes[owner];
        if is_memo {
            owner_slot.memos.push(index);
        } else {
            owner_slot.signals.push(index);
        }
        (index, generation)
    }

    /// Store a new effect in a reused or fresh slot owned by the current scope.
    pub(crate) fn alloc_effect_slot(&mut self, func: EffectFn) -> (usize, u64) {
        let owner = self.current_scope();
        let make = move |generation: u64| EffectSlot {
            func: Some(func),
            dependencies: IndexedDeps::default(),
            pending_sources: None,
            pending: false,
            causal_gen: 0,
            state: NodeState::Dirty,
            disposed: false,
            generation,
            alive: true,
            owner,
        };
        let (index, generation) = if let Some(index) = self.effect_pool.free.pop() {
            let generation = self.effects[index].generation;
            self.effects[index] = make(generation);
            (index, generation)
        } else {
            self.effects.push(make(0));
            (self.effects.len() - 1, 0)
        };
        self.scopes[owner].effects.push(index);
        (index, generation)
    }

    fn alloc_scope_slot(&mut self, parent: usize) -> (usize, u64) {
        let child_pos = self.scopes[parent].children.len();
        let (index, generation) = if let Some(index) = self.scope_pool.free.pop() {
            let generation = self.scopes[index].generation;
            self.scopes[index] = ScopeSlot::new(generation, parent, child_pos);
            (index, generation)
        } else {
            self.scopes.push(ScopeSlot::new(0, parent, child_pos));
            (self.scopes.len() - 1, 0)
        };
        self.scopes[parent].children.push(index);
        (index, generation)
    }

    /// Remove `scope` from its parent's child list in O(1).
    fn detach_scope_from_parent(&mut self, scope: usize) {
        let ScopeSlot {
            parent, child_pos, ..
        } = self.scopes[scope];
        let siblings = &mut self.scopes[parent].children;
        siblings.swap_remove(child_pos);
        if let Some(&moved) = siblings.get(child_pos) {
            self.scopes[moved].child_pos = child_pos;
        }
    }

    /// Dispose the nodes owned by `scope`: effects, then memos, then signals.
    fn dispose_scope_nodes(&mut self, scope: usize) {
        let effects = std::mem::take(&mut self.scopes[scope].effects);
        for index in effects {
            self.free_effect_slot(index);
        }
        let memos = std::mem::take(&mut self.scopes[scope].memos);
        for index in memos {
            self.free_memo_slot(index);
        }
        let signals = std::mem::take(&mut self.scopes[scope].signals);
        for index in signals {
            self.free_signal_slot(index);
        }
    }

    /// Free an effect slot. The slot is consistent (dead, new generation, queued for reuse)
    /// before the user closure is dropped, so a panicking destructor leaves a valid arena.
    fn free_effect_slot(&mut self, index: usize) {
        self.clear_effect_dependencies_releasing_storage(index);
        let slot = &mut self.effects[index];
        // A queued entry keeps its `pending` flag until the flush loop or the flush reset pops
        // it; it then sees a disposed effect and skips it.
        slot.pending_sources = None;
        slot.disposed = true;
        slot.state = NodeState::Clean;
        slot.alive = false;
        let func = slot.func.take();
        self.effect_pool.release(index, &mut slot.generation);
        self.drop_guarded(func);
    }

    /// Free a memo slot; see `free_effect_slot`.
    fn free_memo_slot(&mut self, index: usize) {
        self.clear_memo_dependencies(index);
        let slot = &mut self.signals[index];
        let compute = slot.memo.take().and_then(|memo| memo.compute);
        self.release_signal_slot(index, compute);
    }

    /// Free a signal slot; see `free_effect_slot`.
    fn free_signal_slot(&mut self, index: usize) {
        self.release_signal_slot(index, None::<EffectFn>);
    }

    /// Reset a signal or memo slot to an empty, dead state and drop what it owned. Dependents
    /// outside the scope keep their dependency records; those records carry the old generation,
    /// so they never validate against, or edit, the slot's next occupant.
    fn release_signal_slot<C>(&mut self, index: usize, compute: Option<C>) {
        let slot = &mut self.signals[index];
        let value = std::mem::replace(&mut slot.value, Box::new(()));
        slot.effect_subscribers = BTreeSet::new();
        slot.memo_subscribers = BTreeSet::new();
        slot.version = 0;
        slot.alive = false;
        self.signal_pool.release(index, &mut slot.generation);
        self.drop_guarded_pair(compute, value);
    }

    fn free_scope_slot(&mut self, index: usize) {
        let slot = &mut self.scopes[index];
        slot.alive = false;
        slot.children = Vec::new();
        slot.effects = Vec::new();
        slot.memos = Vec::new();
        slot.signals = Vec::new();
        self.scope_pool.release(index, &mut slot.generation);
    }
}

#[cfg(test)]
impl Runtime {
    /// Lengths of the signal/memo, effect and scope arenas (the scope arena includes the root).
    pub(crate) fn test_arena_lens(&self) -> (usize, usize, usize) {
        (self.signals.len(), self.effects.len(), self.scopes.len())
    }

    /// Lengths of the free lists of the signal/memo, effect and scope arenas.
    pub(crate) fn test_free_lens(&self) -> (usize, usize, usize) {
        (
            self.signal_pool.free.len(),
            self.effect_pool.free.len(),
            self.scope_pool.free.len(),
        )
    }

    /// Lengths of the deferred lists of the signal/memo, effect and scope arenas.
    pub(crate) fn test_deferred_lens(&self) -> (usize, usize, usize) {
        (
            self.signal_pool.deferred.len(),
            self.effect_pool.deferred.len(),
            self.scope_pool.deferred.len(),
        )
    }

    /// Number of live child scopes linked under `scope`.
    pub(crate) fn test_scope_child_count(&self, scope: ScopeId) -> usize {
        self.scopes[scope.index].children.len()
    }
}
