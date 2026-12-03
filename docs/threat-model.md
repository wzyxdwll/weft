# Resource Budgets and Threat Model

**English** | [简体中文](threat-model.zh-CN.md)

This document describes the resource budgets and protections implemented today (M2.5). It is not a security guarantee. Suspected security issues are reported through [SECURITY.md](../SECURITY.md).

## 1. Scope

This document covers the CLI commands `weft check`, `weft ast`, `weft ir`, `weft snapshot`, `weft run` and `weft dev`, the compiler analysis path used by the `weft-lsp` analysis host, and the windowless `weft-engine` crate.

Features that are not yet implemented are out of scope: the LSP transport (planned for M10), media and vector asset decoders (planned for M4), cross-language FFI (planned for M11), AOT native code generation (planned for M11) and network access (not scheduled).

The resource budgets target three scenarios from the M2.5 plan:

- opening a downloaded `.wf` example locally;
- running `weft snapshot` in a CI job on an untrusted pull request;
- running a `weft dev` session that reloads edited sources.

## 2. Inputs and Trust

| Input | Source | Trust |
| --- | --- | --- |
| Entry path argument | CLI invocation or editor host | Trusted to choose the project root directory |
| `.wf` files reachable from the entry | Local filesystem or caller-supplied `SourceResolver` | Untrusted content; bounded by syntax, module, style, string and frame budgets |
| In-memory editor buffers | Caller of `analyze_source` or `MemoryResolver` (including `weft-lsp`) | Untrusted content; no filesystem access in `analyze_source` or `MemoryResolver`, while project analysis inherits the caller's resolver assumptions |
| CLI options (`--viewport`, `--node`, `--explain`, `--format`) | CLI invocation | Untrusted argument syntax; validated before execution and rejected with exit status 1 on usage errors |
| Platform stack (system fonts, Parley and ICU4X data, GPU driver, window system) | Host operating system and environment | Trusted |

## 3. What .wf Code Can Do

Implemented `.wf` programs can:

- declare components, styles and style imports;
- evaluate `int` and `float` arithmetic;
- construct string templates from component fields;
- assign component `state` fields inside `on_click` action blocks.

Implemented `.wf` programs have no access to the network, OS processes, clocks, environment variables or FFI. Their only filesystem access is through `import` declarations, which name files with a lowercase `.wf` extension whose canonical path stays under the project root.

## 4. Protections Implemented Today

- **Bounded parsing and loading.** The parser bounds nesting and expression depth (`syntax.depth`), and the module loader bounds bytes per accepted file, total bytes read per analysis, distinct module identities, files along any dependency path, import clauses processed and bytes per import path. Exceeding a bound produces a diagnostic or entry I/O error rather than unbounded reads.
- **Root containment and portable import paths.** `FileResolver` anchors module loading at the directory of the canonical entry target, requires a lowercase `.wf` extension for imports, and checks that each canonicalized target stays inside that root. Import paths must be relative and portable: no drive, UNC or absolute forms, no control characters, no Windows-reserved punctuation, no device names and no ordinary segment ending in a dot or space; `.` and empty segments are ignored, and `..` cannot step above the root. This check inspects pathnames before the final open and is subject to the pathname caveat in section 6.
- **UTF-8 and regular-file checks.** Both the entry and imported files must be regular UTF-8 files. Non-UTF-8 content and partial reads still count against the per-analysis byte budget.
- **Validated executable boundary.** `weft-compiler` constructs an `ExecutableProgram` only when the entire reachable module graph has zero diagnostics. `weft ir`, `weft run`, `weft dev` and `weft snapshot` refuse graphs with diagnostics.
- **Deterministic arithmetic with explicit errors.** Integer operations saturate at `i64` bounds and truncate division toward zero. Integer or float division by zero and non-finite float results return explicit errors instead of wrapping silently or propagating `NaN` or infinity.
- **String budgets, frame budgets and value ranges.** Style dimensions, padding, radius, border width and font size are range-checked. `weft-engine` caps single evaluated string literals and templates at 1 MiB, retained strings per component instance at 4 MiB, cumulative label bytes per frame at 512 KiB before measurement, and measured label dimensions at `[0, 1,000,000]` logical pixels per axis.
- **Reported errors for expected failures.** Expected evaluation failures and guarded startup failures return diagnostics, stderr error lines or a non-zero exit status. Internal invariants can still panic as described in section 6.
- **Failed reloads keep the active generation.** In `weft dev`, a save with syntax, semantic, I/O, state-migration or first-frame errors reports the failure and keeps the currently displayed component and its committed hit map interactive.
- **Output escaping and its limits.** JSON output escapes `"`, `\` and U+0000–U+001F as `\"`, `\\`, `\n`, `\r`, `\t` or `\u00XX` (`weft-cli/src/json.rs:13-37`). Text diagnostics are newline-terminated records whose messages and displayed paths are unescaped and can contain control characters from source; `Path::display()` can be lossy for non-Unicode paths (`weft-cli/src/main.rs:299-325`), while import diagnostics quote the import path with escapes (`weft-compiler/src/modules.rs:331`). `runtime error:` lines and `weft dev`'s `error:` lines escape CR and LF only (`weft-cli/src/main.rs:34-44`); the engine's `frame evaluation error:`, `action error:` and `reload failed:` lines are printed unescaped (`weft-engine/src/lib.rs:35-41`).

## 5. Resource Budgets

| Area | Budget | Value | Enforced in | When exceeded |
| --- | --- | --- | --- | --- |
| Parser | Nesting and expression depth | 64 for `parse()`; `parse_with_max_depth` clamps to `1..=256` | `weft-syntax/src/parser.rs:8, :11` | `syntax.depth`; the over-deep part is skipped |
| Modules | Bytes per accepted file | 1 MiB | `weft-compiler/src/modules.rs:15, :112-129`; single buffer: `weft-compiler/src/lib.rs:156-160` | Entry: an entry I/O error (`io.entry` in JSON). Dependency: `module.import`. Single buffer (`analyze_source`): `module.limit` |
| Modules | Bytes read per analysis | 8 MiB. Invalid UTF-8 and partial reads count. A read can take one byte beyond the remaining allowance to detect overflow | `modules.rs:16, :112-129` | `module.import` on the import that crosses it |
| Modules | Module identities per analysis | 128, counting the entry and imports whose open failed after identification | `modules.rs:17, :282-325` | `module.import` |
| Modules | Files on one dependency path, entry included | 64 | `modules.rs:18, :315-318`; shared paths: `:405-416` | `module.import`, or `module.limit` on a shared path |
| Modules | Import clauses processed per analysis | 4,096 | `modules.rs:19, :289-296` | `module.limit` |
| Modules | Bytes per import path | 1,024 | `modules.rs:20, :159-161` | `module.import` |
| Style values | Dimension, padding, radius, border width | finite, `0..=1,000,000` logical pixels | `weft-compiler/src/style.rs:11, :278-300` | Constant: `style.value`. Reactive: frame error |
| Style values | Font size | finite, `> 0` after conversion to `f32`, `<= 10,000` | `style.rs:12, :278-300` | Constant: `style.value`. Reactive: frame error |
| Strings | One evaluated plain literal or constructed template | 1 MiB of UTF-8 | `weft-engine/src/value.rs:10`; `live.rs:601, :649, :695` | evaluation error |
| Strings | Retained by one component instance | 4 MiB. Each nonempty string allocation committed to `prop`, `state` or memo storage is charged. Field aliases share a charge; equal text allocated independently is charged again | `value.rs:14, :244-262` | evaluation error |
| Frame | Label text per frame | 512 KiB. Each `Text` or `Button` occurrence is charged once, after evaluation and before measurement | `weft-engine/src/frame.rs:19, :132-150, :562` | frame error |
| Frame | Measured label size | finite, `0..=1,000,000` logical pixels per axis | `frame.rs:46-60` | frame error |
| Arithmetic | `int` | saturating `i64`; division by zero returns an error | `weft-compiler/src/numeric.rs:24-46` | evaluation error |
| Arithmetic | `float` | results must be finite; division by zero returns an error | `numeric.rs:24-46` | evaluation error |
| Reactive runtime | Active dynamic memo computations | 256 | `weft-runtime/src/lib.rs:14, :1321-1331` | the runtime is poisoned, then panics |
| Reactive runtime | Cyclic re-entries per effect per flush | 32 | `weft-runtime/src/lib.rs:8-12, :1454-1460` | that cycle is cut; independent acyclic deliveries continue |
| CLI | `snapshot --viewport` | each axis `> 0` after conversion to `f32`, `<= 1,000,000` | `weft-cli/src/args.rs:61-71` | usage error, exit 1 |
| CLI | `snapshot --node` | at most 256 indices, root included | `args.rs:25-44` | usage error, exit 1 |
| Dev watcher | Wait between polls | `max(40, ceil(bytes / 16384), ceil(paths / 4))` ms, where `bytes` is the sum of recorded sample lengths across successful opens and `paths` counts recorded aliases and reads | `weft-cli/src/dev.rs:133-142` | not a limit; polling and analysis add their own time |

Notes on these budgets:

- **Target scenarios.** The string and frame budgets target opening a downloaded example, running `weft snapshot` in CI on an untrusted pull request, and reloading changed sources in `weft dev`.
- **Unreachable reactive-runtime limits.** `.wf` programs cannot reach the two `weft-runtime` limits (256 active dynamic memos and 32 cyclic effect re-entries) today: derived fields have static dependencies and `weft-engine` creates no effects (`weft-engine/src/live.rs:235`). They act as defense in depth for Rust code calling `weft-runtime` directly.
- **String budget probe.** A chain of derived string templates that doubles 1,000 bytes eleven times fails `weft snapshot` with `interpolated string exceeded maximum byte budget (1048576 bytes)`.
- **Frame budget probe.** One `state` string of 1,000 bytes displayed by 600 `Text` elements fails `weft snapshot` with ``element `Text` exceeded per-frame text presentation budget (524288 bytes)``, whereas 500 elements succeed. The string is stored once, but each occurrence is charged before measurement (also tested by `frame_text_budget_counts_shared_text_and_button_uses_before_measure` in `crates/weft-engine/src/tests.rs:1164`).

## 6. Assumptions and Known Gaps

### Resolver Pathname Race

`FileResolver` roots a project load at the directory of the canonical entry target (`weft-compiler/src/modules.rs:57-66`). `identify` canonicalizes a path and requires the result to stay under that root (`modules.rs:84-89`), and the module loader requires a lowercase `.wf` extension for imports (`modules.rs:158-163, :300-308`). `open` identifies the path again, checks that the target is a regular file within the size limit, and then opens it by pathname (`modules.rs:91-102`). Both the containment check and the regular-file check inspect pathnames before the final open.

Their validity depends on trusted control of the entry, its ancestor directories and the relevant directory entries while files are read. If another party changes a pathname between a check and the open, the loader can read a file outside the root within the byte limits, and readable content can appear in command output or diagnostics (for example in an undefined-identifier or unexpected-character message). Swapping a path to a FIFO or device can block the host in `open` or `read`.

In `weft dev`, each poll resolves the typed entry path again and can select a different root. If the entry identity matches, the watcher compares recorded aliases and reads until the first mismatch and then reanalyzes the current graph (`weft-cli/src/dev.rs:144-154, :267-279`). The trust assumption therefore spans the entire `weft dev` session.

`analyze_source` (used by `weft-lsp` for a single buffer) and `MemoryResolver` do no filesystem access. Project analysis inherits the trust assumptions of the resolver supplied by its caller (`weft-lsp/src/lib.rs:33-45`).

- **Assumption.** No untrusted party can modify the entry, its ancestor directories or the project directory while `check`, `ast`, `ir`, `snapshot`, `run`, `dev` or a file-based LSP analysis reads them.
- **Fix (not scheduled).** Open files with root-anchored, race-resistant calls that handle special files safely, and validate the opened file object before reading it.

### Platform Trust

System fonts, text shaping (Parley and its ICU4X data), the GPU driver and the window system are trusted components. When word-segmentation data for a script is unavailable, the text stack logs to stderr (for example, Chinese labels log `ICU4X data error: No segmentation model for complex script`).

The frame text budget bounds the label bytes reaching shaping in one frame by charging each label occurrence once. When an auto-height label's positive content width is below its intrinsic width, the wrap pass measures that label a second time (`weft-engine/src/frame.rs:458-470`). There is no shaping time limit.

### Panics on Internal Invariants

Expected evaluation failures and guarded startup failures are reported as diagnostics, stderr messages or a non-zero exit status. Internal invariants can still panic, for example a Taffy layout failure (`expect("taffy layout computation failed")` in `weft-layout/src/lib.rs:138`). When a reactive callback unwinds, `weft-runtime` resets its transient state, marks itself poisoned and resumes the panic (`weft-runtime/src/lib.rs:260-261`).

### No Time or Global Memory Budget

There is no wall-clock timeout and no global memory budget. Element count is bounded only indirectly by source size limits (1 MiB per file, 8 MiB per analysis) and parser nesting depth. Layout and text shaping work grow with element count.

### No Fuzzing and No Sandbox

The lexer, parser and module loader have deterministic tests covering limits and error recovery, but the workspace has no fuzz or property tests (no `fuzz`, `proptest` or `quickcheck` crates). Weft runs with the invoking user's privileges without an OS sandbox.

### Snapshot Build Includes the GPU Stack

`weft snapshot` prepares frames with `weft-engine` and measures text with `weft-render`'s `TextEngine`, which requires `weft-render`'s `gpu` feature. Running `weft snapshot` opens no window and acquires no GPU device, but building `weft-cli` compiles the GPU dependency stack (`vello`, `wgpu`, `winit`, `pollster`). Separating the text engine from `gpu` requires a `weft-render` feature split, which is not scheduled.

## 7. Reporting

Report suspected security vulnerabilities privately following the process in [SECURITY.md](../SECURITY.md).
