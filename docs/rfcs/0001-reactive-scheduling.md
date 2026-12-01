# RFC 0001: Push-Pull Reactive Scheduling, Per-Path Cycle Pruning, and Unwind Safety

- **Status**: Implemented (M0–M1 Baseline)
- **Author(s)**: Weft Maintainers
- **Created**: 2026-12-01
- **Target Milestone**: M1 (`weft-runtime`)

## 1. Motivation

`weft-runtime` provides Weft's zero-dependency, arena-indexed fine-grained reactive graph (`Signal`, `Memo`, `Effect`). Both the `.wf` runtime (`weft-cli`) and direct Rust embedders rely on strict, observable guarantees across:

1. Glitch-free derived evaluation across static, unequal-depth, and dynamic/conditional diamond graphs.
2. Guaranteed termination on cyclic effect graphs **without** dropping independent acyclic updates or truncating arbitrarily long acyclic chains.
3. Explicit failure (never silent stale-cache reads) on dynamic memo cycles and unbounded dynamic nesting.
4. Clean edge cleanup on self-disposal and deterministic state recovery/poisoning if a user callback unwinds.

## 2. Design Overview

### 2.1 Primitives and Purity

- **`Signal` (`create_signal`)**: Arena-stored writable state cell identified by an invariant `SignalId<T>` (`PhantomData<fn(T) -> T>`) stamped with its owning `Runtime` ID.
- **`Memo` (`create_memo`)**: First-class lazy Push-Pull derived computation. Memo closures must be pure with respect to reactive state: calling `Runtime::set` while any `ActiveConsumer::Memo` is on `active_stack` panics immediately (`"cannot call `set` while computing a derived memo"`).
- **`Effect` (`create_effect`)**: Leaf side-effect observer executed during `flush()`. Initial execution runs inside a `batch`, so initial self-updates converge immediately.

### 2.2 Iterative Push-Pull Memo Evaluation & Dynamic Cycle Detection

- **Push phase**: `set()` marks all direct memo subscribers `Dirty` first and then traverses downstream once with a shared `HashSet` + work stack in $O(V + E)$, enqueuing effects into an `O(1)`-deduplicated `VecDeque` (`pending_effects` backed by per-slot `EffectSlot.pending` and `EffectSlot.pending_sources`, avoiding historical hash-table capacity drag on later small flushes).
- **Pull phase (`ensure_memo_clean`)**:
  - Uses an explicit heap work stack (`CleanTask::Visit` / `CleanTask::PrecleanStatic` / `CleanTask::CheckDeps`) with `O(1)` per-slot membership flags (`MemoInfo.in_checking`, `MemoInfo.in_computing`) and `O(1)` indexed dependency recording (`IndexedDeps`) preserving exact first-read order while replacing oversized position maps when a consumer's dependency set narrows sharply.
  - Memos with unconditionally required static upstream dependencies declared via `create_memo_with_deps(&[UntypedSignalId], ...)` (used by `.wf` `derived` fields via `compiled.derived_deps`) enter `ensure_memo_clean` both on initial eager evaluation and on later reads, iteratively precleaning all dirty static upstream memos on the heap work stack before evaluating regardless of operand order (`d_{i-1} + s` or `s + d_{i-1}`).
  - Dynamic memos created with `create_memo` scan recorded dependencies strictly in previous evaluation order and short-circuit at the first dependency whose version changed—never forcing a discarded dynamic branch after a changed guard signal.
  - `computing_memos` (currently executing closure) and `checking_memos` (currently verifying recorded dependencies) are tracked separately:
    - An explicit `get(m)` while `m ∈ computing_memos` immediately poisons the runtime and panics (`"cyclic dependency detected while computing memo"`).
    - An explicit `get(m)` while `m ∈ checking_memos` does **not** return `m`'s unverified cached value; it recomputes `m` along its current branch so real cycles trigger the `computing_memos` panic in **both** read orders while valid dynamic dependency flips still succeed in both read orders.
    - True dynamic nesting depth (`computing_memos.len() >= max_memo_depth`, default `256`) poisons and panics before exhausting the native OS stack.
  - A memo commits its new value, version increment, `Clean` state, and new upstream dependency edges **only after** its compute closure returns cleanly and the runtime is not poisoned.

### 2.3 Per-Path Causal Cycle Pruning in `flush()`

- `pending_effects` deduplicates queued effects in FIFO order (via per-slot `EffectSlot.pending` + `EffectSlot.pending_sources`) while storing each effect's distinct triggering sources in a shared immutable causal DAG (`causal_nodes: Vec<CausalNode>`, cleared and bounded at the end of each `flush()`).
- Generation-stamped `EffectSlot.causal_gen` provides an $O(1)$ fast-path when an effect has not yet participated in the current flush's causal DAG, and per-flush memoization caches (`causal_contains_cache` and `causal_prune_cache`) reuse ancestry and pruning results per `(CausalNode, Effect)` pair across immutable DAG nodes.
- Each effect tracks `cyclic_runs_in_flush[e]` (capped at `DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT = 32` per flush):
  - **Under budget (`cyclic_runs < cap`)**: All incoming sources are retained. If any source has a path through `e`, that execution increments `cyclic_runs_in_flush[e]` **at most once** regardless of how many sources coalesced.
  - **At budget (`cyclic_runs >= cap`)**: Every incoming causal path passing through `e` is pruned (`prune_causal_avoiding`); any remaining acyclic path (e.g., an independent update coalesced into a shared upstream writer `W` alongside `e`'s exhausted feedback path) still qualifies, executes `e` once, and propagates only the pruned acyclic provenance downstream.
- Complexity and termination guarantees (by graph class and measured quantity):
  - **Single-effect fan-out and acyclic chains**: Single effects writing arbitrarily many distinct signals and arbitrarily long acyclic chains through intermediate writer effects never drop updates.
  - **Repeated acyclic sink triggers (measured in causal DAG node visits)**: Because `causal_contains_cache` and `causal_prune_cache` evaluate each `(CausalNode, Effect)` pair at most once per flush, repeated acyclic triggers of an observer already in the flush's causal DAG scale linearly in newly created causal nodes ($N$ vs. $2N$ node visits) rather than quadratically in chain length.
  - **Independent coalesced updates**: Independent acyclic updates coalesced with a cycle-exhausted effect still reach that effect.
  - **Pure cycles and FIFO-coalesced cascaded 2-cycles (measured in effect executions)**: Every individual effect executes at most `cap` times on causal paths containing itself per flush. On an 8-stage cascaded 2-cycle graph where FIFO queue deduplication coalesces waves (`eight_stage_cascaded_two_cycles_obey_rfc_execution_bound`), total effect executions remain strictly bounded (verified $\le 4 \cdot \text{stages} \cdot \text{cap}$ for that 8-stage topology); this does not assert a universal polynomial execution bound for arbitrary adversarial non-coalescing DAG-plus-cycle graphs.

### 2.4 Self-Disposal & Unwind Poisoning

- **Self-disposal**: `Runtime::get` checks whether the active effect or memo is disposed before recording a dependency edge; `run_effect` and `recompute_memo` also clear/skip committing edges for disposed consumers. A self-disposed memo retains its previous cached value and version without committing new values or subscriptions.
- **Unwind safety**: `batch`, `flush`, `run_effect`, `recompute_memo`, and user value/closure drops (`set`, `recompute_memo`, `dispose_effect`, `dispose_memo`) wrap user callbacks and `Drop` execution with `catch_unwind` / `resume_unwind`. Any panic captures the first panic payload, resets all transient stacks, per-slot flags, and queues, marks `Runtime::is_poisoned() == true`, disposes remaining resources via panic-silencing drops (catching even panics from dropping secondary panic payloads so the primary payload is never replaced and poisoning is never skipped), and resumes the original panic payload. Rejected API inputs (such as `set` with cross-runtime or non-writable handles) validate before panicking and dispose rejected values inside `catch_unwind` so the original API error unwinds cleanly without double-panic aborts. If an outer callback catches an inner panic via `catch_unwind`, the outer callback boundary re-checks `self.poisoned` and panics without committing values, incrementing versions, or flushing effects.
- **Runtime destruction** releases each signal value, memo computation and effect callback in its own unwind boundary. During an existing unwind the host receives the original panic. On ordinary destruction the runtime finishes releasing its resources before resuming the first destructor panic.

## 3. Verification Matrix (Unit Tests in `crates/weft-runtime/src/lib.rs`)

| Invariant / Boundary | Regression Test |
| --- | --- |
| Coalesced independent update reaches cycle-exhausted effect (`cap=1` FIFO, reverse order, memo-mediated, `cap=32`) | `coalesced_independent_update_reaches_cycle_exhausted_effect` |
| Long acyclic chain through intermediate writer & 40-signal fan-out | `long_acyclic_chain_through_intermediate_writer_delivers_final_value`, `single_effect_can_write_many_distinct_signals_without_dropping_updates` |
| Linear $O(V+E)$ shared-root propagation & 4,000-effect FIFO fan-out | `propagation_visits_shared_root_chain_in_linear_time`, `high_fanout_effect_notification_enqueues_and_flushes_in_fifo_order` |
| Linear causal fast-paths, prefix memoization & $O(1)$ source deduplication ($N$ vs $2N$ visits/steps) | `flush_causal_and_source_dedup_scale_linearly_on_fanout_chain_and_convergence`, `repeated_acyclic_sink_reuses_causal_prefixes` |
| Wide unique/repeated dependency recording, narrow-phase & small-flush cleanup without historical table drag, and deep static pull ($N$ vs $2N$) | `wide_deps_repeated_reads_and_deep_static_chain_avoid_quadratic_scans`, `narrow_effect_after_wide_phase_clears_only_live_dependencies`, `small_flush_after_large_fanout_avoids_historical_table_clear` |
| 8-stage cascaded 2-cycles execution count bounded ($\le 4 \cdot \text{stages} \cdot \text{cap}$) | `eight_stage_cascaded_two_cycles_obey_rfc_execution_bound` |
| Cycle through a memo | `terminates_safely_on_cycle_through_memo_and_cascaded_cycles` |
| Dynamic memo cycles (self, 2-node, stale cache, both read orders) | `detects_dynamic_self_cycle_and_two_node_cycle_with_stale_cache`, `detects_dynamic_cycle_regardless_of_check_first_or_dirty_first_read_order` |
| Legitimate dynamic diamond in both read orders | `dynamic_dependency_flip_matches_in_both_read_orders` |
| Simultaneously `Dirty` static chains iterative (including newly created static memos) + dead branch unforced | `simultaneously_dirty_static_memo_chains_pull_iteratively_without_forcing_dead_branches`, `static_long_memo_chain_pulls_iteratively_and_dynamic_depth_is_bounded`, `new_static_memo_precleans_dirty_upstream_before_first_callback` |
| Memo purity (`set` inside memo forbidden) | `rejects_set_inside_memo_computation` |
| Effect & memo self-disposal edge cleanup and cache preservation | `self_disposed_effect_reading_signal_leaves_no_subscriptions`, `self_disposed_memo_reading_signal_leaves_no_subscriptions_and_keeps_cache` |
| Unwind poisoning across batch/effect/memo, outer `catch_unwind`, panicking `Drop`, secondary payload drop panic, and rejected `set` input drop | `unwind_in_batch_effect_or_memo_poisons_and_resets_runtime`, `outer_catch_unwind_cannot_commit_memo_or_flush_batch_after_poison`, `panicking_drop_on_set_get_and_dispose_poisons_runtime_cleanly`, `self_disposed_memo_preserves_first_panic_when_secondary_payload_drop_panics`, `rejected_set_with_panicking_input_drop_preserves_handle_error` |
| Owned runtime drops signal values, memo caches and callbacks while preserving a handle error or the first destructor panic | `rejected_memo_set_preserves_handle_error_while_owned_runtime_unwinds` |
