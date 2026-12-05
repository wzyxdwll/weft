# RFC 0005: Reactive scopes, slot reclamation and equality cutoff

- **Status**: Implemented
- **Author(s)**: Weft contributors
- **Created**: 2026-12-03
- **Target Milestone**: M3a

## 1. Problem

Component composition, `if` blocks and keyed lists will create and destroy groups of signals and memos while a program runs. The runtime of [RFC 0001](0001-reactive-scheduling.md) cannot release them:

- Nodes cannot be grouped.
- Signals cannot be disposed.
- A disposed memo or effect keeps its arena slot forever.

So an `if` toggled a million times would grow the arena a million times. In addition, every recomputation of a memo increments its version even when the value is unchanged, so downstream memos and effects recompute after a no-op change. This RFC adds ownership scopes, slot reuse with stale-handle detection, and an opt-in equality cutoff. It does not change the existing scheduling guarantees.

## 2. Proposed Semantics

All additions are in `weft-runtime`, which keeps zero external dependencies. Existing functions keep their signatures and behavior unless this section says otherwise.

### Scopes and ownership

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScopeId { /* runtime id, slot index, generation */ }

impl Runtime {
    pub fn create_scope(&mut self, parent: Option<ScopeId>) -> ScopeId;
    pub fn run_in_scope<R>(&mut self, scope: ScopeId, f: impl FnOnce(&mut Runtime) -> R) -> R;
    pub fn dispose_scope(&mut self, scope: ScopeId);
    pub fn is_scope_alive(&self, scope: ScopeId) -> bool;
}
```

- **Ownership.** Every signal, memo, effect and scope has exactly one owner scope. A node is owned by the scope that is current when it is created.
  - The runtime keeps a stack of active scope frames. `run_in_scope(s, …)` pushes a frame for `s`, and a computing memo or running effect pushes a frame for its owner scope. The current scope is the innermost frame, or the root scope when there is none. So `run_in_scope(child, …)` inside an effect of the parent creates child-owned nodes.
  - The root scope cannot be named or disposed, and its nodes live until the `Runtime` is dropped.
  - `run_in_scope(s, f)` makes `s` current for the duration of `f` and restores the previous scope when `f` returns or unwinds. It is not a poison boundary: an unwind from `f` resumes after the scope is restored, and a panic inside a memo or effect callback poisons the runtime at that callback's boundary as before. If the runtime is poisoned when `f` returns, `run_in_scope` panics as `batch` does.
  - Nodes created by a memo or effect callback therefore never join whichever scope happened to be current when a flush or pull started.
- **Nesting.** `create_scope(Some(p))` creates a child of `p`. `create_scope(None)` creates a child of the current scope.
- **Disposal.** `dispose_scope(s)` disposes `s`, all of its descendant scopes and every node they own. The order is deterministic:
  - descendant scopes before their parents;
  - within one scope: effects, then memos, then signals, then the scope itself.
  - Traversal uses an explicit work list, so a chain of 100,000 nested scopes is disposed without native recursion.
  - Disposal unlinks `s` from its parent, so a parent's bookkeeping is bounded by its live children, and disposing a parent never reaches a slot that a later child of another parent reuses.
  - User values, memo closures and effect closures are dropped inside the existing poison boundary. If one of those destructors panics, the runtime is poisoned and the first panic resumes. Resources not yet released are released when the `Runtime` is dropped.
- **Misuse.** `dispose_scope` panics, after validating and before changing any state, in three cases:
  - any memo is computing, because memo closures must stay pure, as with `set`;
  - the scope or one of its descendants has an active `run_in_scope` frame, including a frame suspended by a nested `run_in_scope` or callback;
  - the scope or one of its descendants owns an effect that is currently running. So an effect cannot dispose its own scope or an ancestor of it, but it can dispose an unrelated scope.

  A disposed or stale `ScopeId` passed to `run_in_scope`, `create_scope` or `dispose_scope` panics the same way. A rejected `run_in_scope` callback is dropped inside the poison boundary before the panic, as a rejected memo closure is today. `is_scope_alive` never panics on a stale id. Like every other API, it panics on an id from another runtime.

### Slot reclamation and stale handles

- **Generations.** Disposing a scope frees the arena slots of the nodes it owns and of the scope itself. Each slot has a generation that increases when the slot is freed, and `SignalId`, `UntypedSignalId`, `EffectId` and `ScopeId` record the generation they were issued with. `SignalId::untyped` copies the generation. A generation never wraps: it advances with checked arithmetic, and a slot whose generation cannot advance is retired and never reused.
- **Reuse.** New nodes reuse freed slots in last-freed, first-used order before the arena grows.
  - Slots freed while a `batch`, a `flush`, or a memo or effect callback is active join the free list only when the outermost of these finishes.
  - So no slot changes occupant while the flush queue, the causal graph or the computing and checking stacks can refer to it.
- **Stale handles.** Every function that accepts a handle checks its runtime and its generation. This includes `get`, `set`, `is_memo_dirty`, `dispose_memo`, `dispose_effect`, the static dependencies of `create_memo_with_deps` and the scope functions.
  - A stale handle panics with the message of its handle family: ``SignalId refers to a disposed signal`` for signals and memos alike, ``EffectId refers to a disposed effect`` and ``ScopeId refers to a disposed scope``. The check happens before any state changes. `set` releases its rejected value the same way it does for a handle error today, and a memo closure rejected for a stale static dependency is dropped inside the poison boundary.
  - A stale `get` inside a memo or effect poisons the runtime through the existing unwind boundary.
- **Dependents of a disposed node.** A memo or effect outside the disposed scope that depended on a freed node keeps its cached value and is not notified. A clean read of such a memo returns its cached value.
  - If such a dependent is validated later for another reason, the freed source counts as changed, so the dependent recomputes.
  - Each dependency record, static ones included, stores the generation of the source it was recorded for. Before a record is used to pull, inspect or unsubscribe, the runtime checks that the slot is still occupied by that generation. So a record never validates against the next occupant of a reused slot, and validating an old edge never runs or pulls that occupant.
  - Removing a dependent from a source's subscriber set never removes a subscription that belongs to the slot's new occupant.
- **Existing explicit disposal.** `dispose_memo` and `dispose_effect` keep their current semantics. A disposed memo stays readable with its cached value, and its slot is reclaimed when its owner scope is disposed. A node owned by the root scope is never reclaimed.
- **Effects.** A freed effect never runs again, including from an entry already in the pending queue. A queued entry never runs the slot's next occupant.

### Equality cutoff

```rust
impl Runtime {
    pub fn create_memo_eq<T, F>(&mut self, compute: F) -> SignalId<T>
    where T: PartialEq + 'static, F: FnMut(&mut Runtime) -> T + 'static;

    pub fn create_memo_with_deps_eq<T, F>(&mut self, static_deps: &[UntypedSignalId], compute: F) -> SignalId<T>
    where T: PartialEq + 'static, F: FnMut(&mut Runtime) -> T + 'static;
}
```

- **Equal values.** When an equality memo recomputes, its new dependency edges are committed as usual. If the new value equals the cached value by `PartialEq`, the runtime keeps the cached value and its version and drops the new value inside the poison boundary.
- **Comparison failures.** The comparison runs before the new value is committed. If `PartialEq::eq` panics, the runtime is poisoned, the new value and the memo closure are dropped with their own panics silenced, and the comparison's panic resumes.
- **Downstream.** A memo or effect in the `Check` state skips its own run only when every one of its dependencies validates. An equal recomputation validates its edge, because no version changed, while any other changed dependency still makes the consumer run. A direct subscriber of a written signal is still marked `Dirty` and recomputes, as in RFC 0001.
- **First evaluation and other memos.** The first evaluation always stores its value. `create_memo` and `create_memo_with_deps` keep their current behavior: every recomputation increments the version.

### Unchanged guarantees

- Glitch-free pulls, dynamic cycle and depth errors, per-path cycle pruning, memo purity, self-disposal and unwind poisoning keep the behavior and tests of RFC 0001.
- When a write propagates, the direct effect subscribers of each visited node are visited in slot order, and the FIFO queue keeps each effect at its first enqueue position. Slot order equals creation order only until a slot is reused, so callers must not rely on the relative order of effects that subscribe to the same source.
- `weft-engine` does not use scopes or equality memos in this RFC. Adopting them for component instances belongs to the composition work in M3a.

## 3. Alternatives Considered

- **Reference counting.** Counting the handles to each node would free slots automatically, but counted handles could no longer be `Copy`, and every read would pay for the count. `AGENTS.md` also forbids exposing `Rc<RefCell<_>>` in the runtime's public API.
- **Engine-side bookkeeping.** `weft-engine` could record every handle it creates per instance and dispose them individually, but signals would still be impossible to dispose and the arena would still grow. Scopes put lifetime in the runtime, where the scheduler can reject unsafe disposal.
- **Panicking on dependents outside the scope.** Refusing to dispose a node that still has dependents outside its scope would reject legitimate patterns, such as a parent memo that last read a child value. A cached value plus recomputation on the next validation is cheaper and keeps failures at the actual stale read.
- **Equality cutoff for every memo.** That would require `PartialEq` for all memo values and change the cost of existing memos. Opt-in keeps current users unchanged.

## 4. Compatibility & Migration Impact

The change is purely additive. No `.wf` syntax, IR, CLI output or engine behavior changes. Handles grow by one generation field. A handle from a disposed scope now panics where no such disposal existed before. MSRV is unchanged.

## 5. Acceptance Tests

- **Scopes.** Ownership through `run_in_scope`, nested scopes and creation inside a callback: an effect run during a flush started in scope A creates its nodes in the effect's own scope. Also disposal order, and a 100,000-deep scope chain disposed iteratively.
- **Reclamation.** Repeated create/dispose cycles that keep the arena length constant. Repeated child create/dispose under a surviving parent that keeps the parent's child list bounded. A child slot reused under parent B that survives the disposal of parent A. Last-freed, first-used reuse. Deferred reuse of slots freed during a batch, a flush or a callback. A queued effect of a disposed scope that never runs. A slot at the maximum generation that is retired.
- **Stale handles.** Each handle-taking function with a stale handle, including after the slot is reused (ABA). A dependent memo outside the scope keeps its cached value, recomputes on validation, and panics and poisons the runtime only if it reads the stale handle. Subscriber cleanup never drops the new occupant's subscription. A dirty memo that reuses the slot is not run when an old edge to that slot is validated, counted through closure invocations: through a memo's static dependency, through a memo's `Check` validation, and through a `Check` effect, which reruns. A stale scope passed to `run_in_scope` drops the callback inside the poison boundary.
- **Misuse.** Disposing a scope while a memo computes, while the scope or a descendant is current, or while the scope or a descendant owns a running effect panics without changing state. An effect can dispose an unrelated scope.
- **Equality cutoff.** An equal recomputation keeps the version and skips a downstream memo and a downstream `Check` effect, counted through closure invocations. Unequal values propagate. Non-equality memos behave as before. Two equality memos changed in one batch, one equal and one unequal, make their shared consumer memo run once with the new value, and so does an effect that reads both directly, the equal one first. Switching a memo between equal-valued sources and then changing the newly selected source propagates. A panicking `Drop` of a discarded equal value, and a panicking comparison whose discarded value also panics on drop.
- **Regression.** All existing runtime and engine tests pass unchanged.
