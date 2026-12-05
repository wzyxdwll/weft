# Resource Budgets and Threat Model

**English** | [简体中文](threat-model.zh-CN.md)

This document describes the resource budgets and protections implemented today (M3a). It is not a security guarantee. Suspected security issues are reported through [SECURITY.md](../SECURITY.md).

## 1. Scope

This document covers the CLI commands `weft check`, `weft ast`, `weft ir`, `weft snapshot`, `weft run` and `weft dev`, the compiler analysis path used by the `weft-lsp` analysis host, and the windowless `weft-engine` crate.

Features that are not yet implemented are out of scope: the LSP transport (planned for M10), media and vector asset decoders (planned for M4), cross-language FFI (planned for M11), AOT native code generation (planned for M11) and network access (not scheduled).

The resource budgets target three scenarios:

- opening a downloaded `.wf` example locally;
- running `weft snapshot` in a CI job on an untrusted pull request;
- running a `weft dev` session that reloads edited sources.

## 2. Inputs and Trust

| Input | Source | Trust |
| --- | --- | --- |
| Entry path argument | CLI invocation or editor host | Trusted to choose the project root directory |
| `.wf` files reachable from the entry | Local filesystem or caller-supplied `SourceResolver` | Untrusted content; bounded by syntax, module, type, style, value, string, instance, action and frame budgets |
| In-memory editor buffers | Caller of `analyze_source` or `MemoryResolver` (including `weft-lsp`) | Untrusted content; no filesystem access in `analyze_source` or `MemoryResolver`, while project analysis inherits the caller's resolver assumptions |
| CLI options (`--viewport`, `--node`, `--explain`, `--format`) | CLI invocation | Untrusted argument syntax; validated before execution and rejected with exit status 1 on usage errors |
| Platform stack (system fonts, Parley and ICU4X data, GPU driver, window system) | Host operating system and environment | Trusted |

## 3. What .wf Code Can Do

Implemented `.wf` programs can:

- declare styles, records, contexts and components, and import `pub` styles, records, contexts and components across files;
- evaluate `int` and `float` arithmetic, comparison, logical and unary expressions;
- construct, read and copy-update records (`.with(...)`) and immutable lists (`len`, `append`, `remove_at`, `set_at`);
- construct string templates from displayable component fields, callback parameters and loop variables;
- invoke components with reactive `prop`s, typed callbacks and default, named or forwarded `slot`s, render conditional (`if`/`else`) and keyed repeated (`for`) views, and share reactive values down rendered subtrees through `context` (`provide`/`inject`);
- assign component `state` fields and invoke callbacks inside `on_click` action blocks, callback blocks, and `on_mount`/`on_unmount` lifecycle hooks (which run after frame submission without user input when instances mount or unmount).

Implemented `.wf` programs have no access to the network, OS processes, clocks, environment variables or FFI. Their only filesystem access is through `import` declarations, which name files with a lowercase `.wf` extension whose canonical path stays under the project root.

## 4. Protections Implemented Today

- **Bounded parsing, typing and loading.** The parser bounds nesting and expression depth (`syntax.depth`), the type checker bounds list/record type nesting to 32 levels (`type.depth`) and rejects recursive record types and default cycles (`type.recursive`), and the module loader bounds bytes per accepted file, total bytes read per analysis, distinct module identities, files along any dependency path, import clauses processed and bytes per import path. Exceeding a bound produces a diagnostic or entry I/O error rather than unbounded reads or recursion.
- **Root containment and portable import paths.** `FileResolver` anchors module loading at the directory of the canonical entry target, requires a lowercase `.wf` extension for imports, and checks that each canonicalized target stays inside that root. Import paths must be relative and portable: no drive, UNC or absolute forms, no control characters, no Windows-reserved punctuation, no device names and no ordinary segment ending in a dot or space; `.` and empty segments are ignored, and `..` cannot step above the root. This check inspects pathnames before the final open and is subject to the pathname caveat in section 6.
- **UTF-8 and regular-file checks.** Both the entry and imported files must be regular UTF-8 files. Non-UTF-8 content and partial reads still count against the per-analysis byte budget.
- **Validated executable boundary.** `weft-compiler` constructs an `ExecutableProgram` only when the entire reachable module graph has zero diagnostics. `weft ir`, `weft run`, `weft dev` and `weft snapshot` refuse graphs with diagnostics.
- **Deterministic arithmetic with explicit errors.** Integer operations and unary negation saturate at `i64` bounds and truncate division toward zero. Integer or float division by zero and non-finite float results return explicit errors instead of wrapping silently or propagating `NaN` or infinity.
- **Value, string, instance, action and frame budgets.** Style dimensions, padding, radius, border width and font size are range-checked. `weft-engine` caps list length at 65,536 elements, single-value size at 65,536 list elements and record fields across all nesting levels, the list elements and record fields that a generation retains, in its instances and its stored record and context defaults together, at 1,048,576, single evaluated string literals and templates at 1 MiB, retained strings at 4 MiB per component instance and 16 MiB across a generation's instances and stored defaults together, live component instances at 10,000 and nesting depth at 256, callback invocation depth at 64 and invocations per outer action or hook at 65,536, loop iterations per frame preparation at 100,000, rendered built-in elements at 20,000 and nesting depth at 256, cumulative label bytes per frame at 512 KiB before measurement in `weft run`, `weft dev` and `weft snapshot`, and measured label dimensions at `[0, 1,000,000]` logical pixels per axis.
- **Staged preparation and abandon.** Frame preparation reconciles component instances and loop bindings provisionally. `prepare_frame` abandons a preparation that fails, and the native host's `FrameCoordinator` abandons a prepared frame that is not submitted (`Occluded`, `Skipped`, `NeedsRedraw`, or a presentation error). `LiveComponent::abandon_preparation` disposes provisional instances and restores modified surviving loop bindings, which releases the charges that only the abandoned preparation held, and it runs no hook. A surviving memo that computed from a staged binding keeps its value and charge until it recomputes or its instance is disposed. A successful preparation that `FrameCoordinator` does not handle, such as the one `weft snapshot` makes before it exits, stays open until the next preparation abandons it or the generation is dropped.
- **Reported errors for expected failures.** Expected evaluation failures and guarded startup failures return diagnostics, stderr error lines or a non-zero exit status. Internal invariants can still panic as described in section 6.
- **Failed reloads keep the active generation.** In `weft dev`, a save with syntax, semantic, I/O, record/context default or state-migration errors, or with an error preparing or painting the candidate's first frame, reports the failure and keeps the currently displayed generation and its committed hit map interactive. A presentation error on that frame ends `weft dev`, as on any other frame.
- **Output escaping and its limits.** JSON output escapes `"`, `\` and U+0000–U+001F as `\"`, `\\`, `\n`, `\r`, `\t` or `\u00XX` (`weft-cli/src/json.rs`, `Quoted::fmt`). Text diagnostics are newline-terminated records whose messages and displayed paths are unescaped and can contain control characters from source; `Path::display()` can be lossy for non-Unicode paths (`weft-cli/src/main.rs`, `display_diagnostic_path` and `format_text_diagnostic`), while import diagnostics quote the import path with escapes (`weft-compiler/src/modules.rs`, `analyze_reachable`). `runtime error:` lines and `weft dev`'s `error:` lines escape CR and LF only (`weft-cli/src/main.rs`, `sanitize_single_line`); the engine's `frame evaluation error:`, `action error:` and `reload failed:` lines are printed unescaped (`weft-engine/src/lib.rs`, `write_diag_safe`).

## 5. Resource Budgets

| Area | Budget | Value | Enforced in | When exceeded |
| --- | --- | --- | --- | --- |
| Parser | Nesting and expression depth | 64 (`parse()`); `parse_with_max_depth` clamps to `1..=256` | `weft-syntax/src/parser.rs` (`DEFAULT_MAX_NESTING_DEPTH`, `HARD_MAX_NESTING_DEPTH`, `parse`, `parse_with_max_depth`) | `syntax.depth`; the over-deep part is skipped |
| Modules | Bytes per accepted file | 1 MiB | `weft-compiler/src/modules.rs` (`FILE_BYTES`, `FileResolver::open`, `read_source`); single buffer: `weft-compiler/src/lib.rs` (`analyze_source`) | Entry: entry I/O error (`io.entry` in JSON). Dependency: `module.import`. Single buffer (`analyze_source`): `module.limit` |
| Modules | Bytes read per analysis | 8 MiB. Invalid UTF-8 and partial reads count. A read can take one byte beyond the remaining allowance to detect overflow | `weft-compiler/src/modules.rs` (`GRAPH_BYTES`, `analyze_reachable`, `read_source`) | `module.import` on the import that crosses it |
| Modules | Module identities per analysis | 128, counting the entry and imports whose open failed after identification | `weft-compiler/src/modules.rs` (`MAX_FILES`, `analyze_reachable`) | `module.import` |
| Modules | Files on one dependency path (entry included) | 64 | `weft-compiler/src/modules.rs` (`MAX_DEPTH`, `analyze_reachable`, `compile_graph`) | `module.import`, or `module.limit` on a shared path |
| Modules | Import clauses processed per analysis | 4,096 | `weft-compiler/src/modules.rs` (`MAX_IMPORTS`, `analyze_reachable`) | `module.limit` |
| Modules | Bytes per import path | 1,024 | `weft-compiler/src/modules.rs` (`PATH_BYTES`, `import_path`) | `module.import` |
| Style values | Dimensions, padding, radius, border width | finite, `0..=1,000,000` logical pixels | `weft-compiler/src/style.rs` (`MAX_LAYOUT_DIM`, `PixelRange::check`); runtime args: `weft-engine/src/frame.rs` (`checked_f32_value`) | Constant the compiler folds: `style.value`. Any other expression, including a constant the compiler does not fold: frame error |
| Style values | Font size | finite, `> 0` after conversion to `f32`, `<= 10,000` logical pixels | `weft-compiler/src/style.rs` (`MAX_FONT_SIZE`, `PixelRange::check`); runtime args: `weft-engine/src/frame.rs` (`checked_f32_value`) | Constant the compiler folds: `style.value`. Any other expression, including a constant the compiler does not fold such as `[1].len() - 1`: frame error |
| Types | Nesting of lists and records inside one another | 32 levels | `weft-compiler/src/types.rs` (`MAX_TYPE_DEPTH`, `TypeTable::depth`), `weft-compiler/src/records.rs` (`resolve_annotation`, `lower_records`), `weft-compiler/src/data.rs` (`infer_list`) | `type.depth` at the first annotation, record declaration or inferred expression exceeding the limit |
| Values | Elements in one list | 65,536 | `weft-engine/src/value.rs` (`MAX_LIST_LEN`, `check_list_len`), `weft-engine/src/live.rs` (`eval_expr`) | evaluation error, checked before the list is built |
| Values | List elements and record fields in one value, counted at every nesting level | 65,536 | `weft-engine/src/value.rs` (`MAX_VALUE_SIZE`, `check_value_size`), `weft-engine/src/live.rs` (`eval_expr`, `default_value`) | evaluation error. A list literal is checked element by element; a record construction, a record default or `.with` is checked after its fields are evaluated |
| Values | List elements and record fields that one program generation retains, in its instances and its stored record and context defaults together | 1,048,576 | `weft-engine/src/value.rs` (`DEFAULT_MAX_RETAINED_CELLS`, `GenerationBudget::check_cells`, `StringMemoryBudget::commit_retained_value`, `StringMemoryBudget::rebind`); stored defaults: `weft-engine/src/live.rs` (`RecordDefaults::evaluate`, `ContextDefaults::evaluate`) | evaluation error (frame error when staged during preparation; reload failure during migration; a stored default that does not fit fails the program start or the reload) |
| Strings | Single evaluated plain literal or constructed template | 1 MiB of UTF-8 | `weft-engine/src/value.rs` (`DEFAULT_MAX_INTERPOLATED_STRING_BYTES`, `StringMemoryBudget::check_single_len`), `weft-engine/src/live.rs` (`eval_expr`, `append_within_single_budget`, `interpolate_template`) | evaluation error |
| Strings | Retained strings per component instance, including strings inside lists and records | 4 MiB | `weft-engine/src/value.rs` (`DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES`, `StringMemoryBudget::check_retained_len`, `StringMemoryBudget::commit_retained_value`, `StringMemoryBudget::rebind`) | evaluation error (frame error when staged during preparation; reload failure during migration) |
| Strings | Retained strings across all instances and stored record and context defaults of one program generation together | 16 MiB | `weft-engine/src/value.rs` (`DEFAULT_MAX_GENERATION_RETAINED_STRING_BYTES`, `GenerationBudget::check_string_bytes`, `StringMemoryBudget::commit_retained_value`, `StringMemoryBudget::rebind`); stored defaults: `weft-engine/src/live.rs` (`RecordDefaults::evaluate`, `ContextDefaults::evaluate`) | evaluation error (frame error when staged during preparation; reload failure during migration; a stored default that does not fit fails the program start or the reload) |
| Instances | Live component instances per program generation (root, detached and provisional instances included) | 10,000 | `weft-engine/src/live.rs` (`MAX_INSTANCES_PER_GENERATION`, `LiveComponent::ensure_child_instance`) | frame error, checked before creating the instance |
| Instances | Component instance nesting depth (root at depth 1) | 256 | `weft-engine/src/live.rs` (`MAX_INSTANCE_DEPTH`, `LiveComponent::ensure_child_instance`) | frame error, checked before creating the instance |
| Actions | Callback invocation depth | 64 | `weft-engine/src/live.rs` (`MAX_CALLBACK_DEPTH`, `ActionBudget::enter_invocation`) | evaluation error, checked before arguments are evaluated; stops the outer action or hook while keeping earlier assignments |
| Actions | Callback invocations per outer action or hook | 65,536 | `weft-engine/src/live.rs` (`MAX_CALLBACK_INVOCATIONS`, `ActionBudget::enter_invocation`) | evaluation error, checked before arguments are evaluated; stops the outer action or hook while keeping earlier assignments |
| Frame | Loop iterations per frame preparation, including iterations that render nothing | 100,000 | `weft-engine/src/frame.rs` (`MAX_LOOP_ITERATIONS_PER_FRAME`, `FrameBuilder::build`) | frame error. When a `for` list is evaluated, its whole length is charged before its first key or body |
| Frame | Rendered built-in elements per frame | 20,000 | `weft-engine/src/frame.rs` (`MAX_RENDERED_ELEMENTS`, `FrameBuilder::build`) | frame error, checked before building the element |
| Frame | Rendered built-in element nesting depth (root elements at depth 1) | 256 | `weft-engine/src/frame.rs` (`MAX_RENDERED_ELEMENT_DEPTH`, `FrameBuilder::build`) | frame error, checked before building the element |
| Frame | Label text per frame | 512 KiB in `weft run`, `weft dev` and `weft snapshot`; `prepare_frame` takes the limit from its caller. Each `Text` or `Button` occurrence is charged once, after evaluation and before measurement | `weft-engine/src/frame.rs` (`DEFAULT_MAX_FRAME_TEXT_BYTES`, `charge_frame_text_bytes`, `FrameBuilder::build`) | frame error |
| Frame | Measured label size | finite, `0..=1,000,000` logical pixels per axis | `weft-engine/src/frame.rs` (`MAX_LAYOUT_DIM`, `validate_measured_size`) | frame error |
| Arithmetic | `int` | saturating `i64`; division by zero returns an error | `weft-compiler/src/numeric.rs` (`Number::binary`, `Number::negate`) | evaluation error (literal zero divisor: `number.division_by_zero`; folded zero in dimension: `style.value`) |
| Arithmetic | `float` | results must be finite; division by zero returns an error | `weft-compiler/src/numeric.rs` (`Number::binary`, `Number::negate`) | evaluation error (literal zero divisor: `number.division_by_zero`; folded zero or non-finite result in dimension: `style.value`) |
| Reactive runtime | Active dynamic memo computations | 256 | `weft-runtime/src/lib.rs` (`DEFAULT_MAX_MEMO_DEPTH`, `Runtime::recompute_memo`) | the runtime is poisoned, then panics |
| Reactive runtime | Cyclic re-entries per effect per flush | 32 | `weft-runtime/src/lib.rs` (`DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT`, `Runtime::is_effect_cycle_capped`) | that cycle is cut; independent acyclic deliveries continue |
| CLI | `snapshot --viewport` | each axis `> 0` after conversion to `f32`, `<= 1,000,000` | `weft-cli/src/args.rs` (`viewport`, `MAX_LAYOUT_DIM`) | usage error, exit 1 |
| CLI | `snapshot --node` | at most 256 indices, root included | `weft-cli/src/args.rs` (`NodeSelector::parse`, `weft_syntax::HARD_MAX_NESTING_DEPTH`) | usage error, exit 1 |
| Dev watcher | Wait between polls | `max(40, ceil(bytes / 16384), ceil(paths / 4))` ms, where `bytes` is the sum of recorded sample lengths across successful opens and `paths` counts recorded aliases and reads | `weft-cli/src/dev.rs` (`Inputs::poll_interval`) | not a limit; polling and analysis add their own time |

Notes on these budgets:

- **Target scenarios.** The value, string, instance, action and frame budgets target opening a downloaded example, running `weft snapshot` in CI on an untrusted pull request, and reloading changed sources in `weft dev`.
- **Retained-charge accounting.** Retained string, list and record allocations—including values held by `for` keys, component loop bindings and the loop bindings held by the hit map—are charged once, when an instance first retains them or the generation stores them as record or context defaults, shared across later retentions at no extra cost, and released when no retained value refers to them any more. String bytes count toward that instance's budget and the generation's total; list elements and record fields count only toward the generation's total. Stored defaults count only toward the generation's totals. Dropping the generation releases its references to them, and each charge is released when the last retained reference to the allocation is dropped. A string that a parent retains and passes through a `prop` stays charged to the parent, while a string that the `prop` expression computes is charged to the child. Equal content allocated independently is charged again. A prepared frame's label text can still hold a string buffer after its charge is released; the frame text budget bounds that text. During frame preparation, newly staged retentions are charged alongside the last submitted frame (with shared allocations charged once); an abandoned preparation releases the charges that only its staged state held, and a submission releases charges held only by the replaced frame. Memos are not staged: a surviving memo that computed from a staged binding keeps its value and charge until it recomputes or its instance is disposed.
- **No exclusive credit for list or record replacements.** Replacing an exclusively held plain `string` slot credits its old bytes against the new string (`StringMemoryBudget::commit_retained_value`). A list or record that replaces a retained value gets no exclusive credit for it: the cells that the new value allocates must fit in the generation's remaining cell budget while the old value is still charged, so a valid update can fail near the budget. Nested allocations that are already retained are shared, not charged again.
- **Unreachable reactive-runtime limits.** `.wf` programs cannot reach the two `weft-runtime` limits (256 active dynamic memos and 32 cyclic effect re-entries) today: `weft-engine` creates only static-dependency memos (`create_memo_with_deps` for passed props, `derived` fields and `provide` values in `weft-engine/src/live.rs`, `LiveComponent::create_instance`) and creates no effects. They act as defense in depth for Rust code calling `weft-runtime` directly.
- **String budget probe.** A chain of derived string templates that doubles 1,000 bytes eleven times fails `weft snapshot` with `interpolated string exceeded maximum byte budget (1048576 bytes)`.
- **Frame budget probe.** One `state` string of 1,000 bytes displayed by 600 `Text` elements fails `weft snapshot` with ``element `Text` exceeded per-frame text presentation budget (524288 bytes)``, whereas 500 elements succeed. The string is stored once, but each occurrence is charged before measurement (also tested by `frame_text_budget_counts_shared_text_and_button_uses_before_measure` in `crates/weft-engine/src/tests.rs`).

## 6. Assumptions and Known Gaps

### Resolver Pathname Race

`FileResolver` roots a project load at the directory of the canonical entry target (`weft-compiler/src/modules.rs`, `FileResolver::new`). `identify` canonicalizes a path and requires the result to stay under that root (`FileResolver::identify`), and the module loader requires a lowercase `.wf` extension for imports (`import_path`, `analyze_reachable`). `open` identifies the path again, checks that the target is a regular file within the size limit, and then opens it by pathname (`FileResolver::open`). Both the containment check and the regular-file check inspect pathnames before the final open.

Their validity depends on trusted control of the entry, its ancestor directories and the relevant directory entries while files are read. If another party changes a pathname between a check and the open, the loader can read a file outside the root within the byte limits, and readable content can appear in command output or diagnostics (for example in an undefined-identifier or unexpected-character message). Swapping a path to a FIFO or device can block the host in `open` or `read`.

In `weft dev`, each poll resolves the typed entry path again and can select a different root. If the entry identity matches, the watcher compares recorded aliases and reads until the first mismatch and then reanalyzes the current graph (`weft-cli/src/dev.rs`, `Inputs::unchanged` and `ProjectWatch::poll`). The trust assumption therefore spans the entire `weft dev` session.

`analyze_source` (used by `weft-lsp` for a single buffer) and `MemoryResolver` do no filesystem access. Project analysis inherits the trust assumptions of the resolver supplied by its caller (`weft-lsp/src/lib.rs`, `AnalysisHost::analyze_entry` and `AnalysisHost::analyze_module`).

- **Assumption.** No untrusted party can modify the entry, its ancestor directories or the project directory while `check`, `ast`, `ir`, `snapshot`, `run`, `dev` or a file-based LSP analysis reads them.
- **Fix (not scheduled).** Open files with root-anchored, race-resistant calls that handle special files safely, and validate the opened file object before reading it.

### Platform Trust

System fonts, text shaping (Parley and its ICU4X data), the GPU driver and the window system are trusted components. When word-segmentation data for a script is unavailable, the text stack logs to stderr (for example, Chinese labels log `ICU4X data error: No segmentation model for complex script`).

The frame text budget bounds the label bytes reaching shaping in one frame by charging each label occurrence once. When an auto-height label's positive content width is below its intrinsic width, the wrap pass measures that label a second time (`weft-engine/src/frame.rs`, `update_wrapped_heights`). There is no shaping time limit.

### Panics on Internal Invariants

Expected evaluation failures and guarded startup failures are reported as diagnostics, stderr messages or a non-zero exit status. For layout trees deeper than `DEEP_LAYOUT_DEPTH_THRESHOLD` (32), `weft-layout/src/lib.rs` (`compute_layout_with_available`) runs Taffy on an 8 MiB scoped worker thread and returns a frame error if thread startup fails; internal invariants can still panic, for example an unexpected Taffy layout failure (`expect("taffy layout computation failed")` in `weft-layout/src/lib.rs`, `compute_layout_direct`). When a reactive callback unwinds, `weft-runtime` resets its transient state, marks itself poisoned and resumes the panic (`weft-runtime/src/lib.rs`, `Runtime::poison_and_reset`).

### No Time or Global Memory Budget

There is no wall-clock timeout and no global memory budget:

- **Rendered elements.** Element count per frame is now directly bounded by the rendered-element limit (`MAX_RENDERED_ELEMENTS`, 20,000 elements at depth at most 256), rather than only indirectly by source size limits. Layout and text shaping work still grow with element count up to that limit.
- **Transient allocations.** Transient lists evaluated during an expression and `for`-loop keys held only for duplicate detection are not charged to the retained budgets; they are bounded only by the list-length (65,536), value-size (65,536), loop-iteration (100,000) and single-string (1 MiB) limits.
- **Stored defaults.** Record field defaults and context defaults are charged to the generation's retained budgets when they are evaluated (section 5). These budgets bound the string bytes, list elements and record fields that defaults retain. The number of default slots and context signals is bounded only by the source limits, and a default that holds nothing chargeable, such as an empty list or a number, still takes one. Evaluating defaults has no time budget: like any expression, a default can copy a value up to the value-size limit with each list method it calls, and every default is evaluated again at each program start and reload.
- **Hook-driven redraw loops.** An `on_mount` or `on_unmount` hook that writes state requests another frame without user input (`FrameCoordinator::finish_present`), so hooks that keep mounting or unmounting components and writing state can keep a window redrawing continuously. Each individual frame stays bounded by the per-frame limits, but there is no time budget. `weft snapshot` runs no hooks.

### No Fuzzing and No Sandbox

The lexer, parser and module loader have deterministic tests covering limits and error recovery, but the workspace has no fuzz or property tests (no `fuzz`, `proptest` or `quickcheck` crates). Weft runs with the invoking user's privileges without an OS sandbox.

### Snapshot Build Includes the GPU Stack

`weft snapshot` prepares frames with `weft-engine` and measures text with `weft-render`'s `TextEngine`, which requires `weft-render`'s `gpu` feature. Running `weft snapshot` opens no window and acquires no GPU device, but building `weft-cli` compiles the GPU dependency stack (`vello`, `wgpu`, `winit`, `pollster`). Separating the text engine from `gpu` requires a `weft-render` feature split, which is not scheduled.

## 7. Reporting

Report suspected security vulnerabilities privately following the process in [SECURITY.md](../SECURITY.md).
