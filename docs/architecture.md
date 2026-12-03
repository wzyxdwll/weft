# Weft Architecture

**English** | [简体中文](architecture.zh-CN.md)

This document intentionally separates **what is implemented today** from the **target architecture** so contributors have an accurate map of the codebase.

---

## 1. Implemented Architecture Today (M0–M2.5 Prototype)

### Runtime Data Flow (Current)

```text
  .wf entry + imported modules
        │
        ▼
  [weft-syntax]      Lexer + error-resilient parser -> AST + syntax diagnostics
        │
        ▼
  [weft-compiler]    analyze_entry(): bounded module graph, validation, style flattening
        │            -> ExecutableProgram, only for an error-free graph
        │            (the LSP host still gets diagnostics and partial analysis)
        ▼
  [weft-engine]      LiveComponent: Signals memos for derived fields, bindings, actions
        │            Frame preparation: Taffy layout (weft-layout) -> DisplayList + hit targets
        │            FrameCoordinator: committed input, DPI, reload migration
        │            (windowless; the host injects text measurement)
        ▼
  [weft-cli]         Native host: winit window and events, Parley text measurement,
                     GPU presentation through weft-render (wgpu 30 + vello 0.12),
                     file watching for `weft dev`, text and JSON output
```

The engine uses Signals memos only and creates no effects. Each redraw re-evaluates the view and rebuilds the layout and the display list. RFC 0001 names `weft-cli` as the `.wf` runtime host; since M2.5 `weft-engine` owns that role.

### Crate Dependency Graph (Current)

```text
weft-syntax     (no dependencies)
weft-runtime    (no dependencies)
weft-layout     -> taffy
weft-compiler   -> weft-syntax
weft-render     -> weft-layout; gpu feature (default): vello (wgpu), parley, winit, pollster
weft-lsp        -> weft-syntax, weft-compiler
weft-engine     -> weft-syntax, weft-compiler, weft-runtime, weft-layout, weft-render (no default features)
weft-cli        -> weft-syntax, weft-compiler, weft-engine, weft-layout, weft-render (gpu), winit
```

CI's dependency gate keeps `winit`, `wgpu`, `vello`, `parley` and `pollster` out of `weft-engine`.

### Style compilation and ownership

The filesystem resolver anchors a project at the canonical entry directory. The same bounded loader accepts in-memory editor documents. It parses each reachable file once and checks import cycles. An editor can select a dependency while keeping the project entry as the resolution root. Style completions include that file's local definitions and explicitly imported public styles. Diagnostics share their owning file identity and carry a byte span in that file.

The compiler resolves definitions in dependency order using an explicit stack and a fixed-size overlay per style. Analysis keeps one `ResolvedStyle` per element in preorder. In the executable program, each node's `NodeStyle` refers to its surviving typed bindings by `BindingId`. `weft-engine` evaluates those bindings when it prepares a frame. Taffy receives horizontal and vertical padding and box dimensions. The display list receives straight sRGBA fills, inner borders and shaped text colors. Hover selects the button's alternate fill using the committed hit geometry. See [RFC 0002](rfcs/0002-wf-style-and-modules.md).

The engine's frame builder measures labels at their natural size using the text measurer that the host injects, then uses the width Taffy assigns to the padded content box. If a narrower box changes an auto-height label's measured height, the builder runs layout once more before publishing the display list and hit targets. Vello clips each text run to its content rectangle, including labels with a fixed height.

The style and hot-reload implementations passed Windows, Ubuntu, macOS and Rust 1.89 MSRV CI. The two-file counter and its live edit/recovery path also have native GPU coverage on Windows x64. [M2a CI](https://github.com/wzyxdwll/weft/actions/runs/46645702839) · [M2b CI](https://github.com/wzyxdwll/weft/actions/runs/46647043561)

### Development reloads

The dev worker compares the entry and observed import paths, bounded file contents and I/O outcomes. It compiles changed input with the same resolver as `check`. A one-result mailbox wakes the window thread and coalesces saves. Missing files remain observable while the current source references them.

The window thread uses `weft-engine`'s `FrameCoordinator`, which builds a fresh reactive graph from the current values of compatible states and commits the component and its hit map together after GPU submission. A skipped frame retries with the latest live state. The first candidate frame hit-tests the physical pointer against its new layout and DPI. A newer revision received during layout supersedes the candidate at the handoff to the renderer. A failed candidate reports diagnostics and the existing graph still handles clicks. See [RFC 0003](rfcs/0003-hot-reload-state-identity.md).

### Machine-readable debug output

`weft check FILE --format json` and `weft snapshot FILE` write one UTF-8 JSON document to stdout for a valid invocation. Both include `schema_version: 1` and `ok`. Success exits with 0. Analysis, entry I/O and snapshot failures exit with 1. Command usage and output-stream errors go to stderr. The system text stack may also log there, for example when word-segmentation data for a script is unavailable. Consumers read the JSON from stdout and use the exit code for status.

- A diagnostic report has `files` and `diagnostics` arrays. Each diagnostic contains a stable `code`, `severity`, `message`, a zero-based `file` index and a half-open UTF-8 byte `span` with `start` and `end`. For example, importing a private style yields `module.private`. Successful checks return two empty arrays. Errors without a source range, such as `io.entry`, have a null span. Analysis reports root-relative paths with slash separators. Entry I/O errors identify the requested path.
- A snapshot uses the first entry component and its initial state. The default viewport is 560 × 380 logical pixels. By default, `nodes` lists paths, tags and evaluated labels in view preorder. With `--node 'view[0].3.2'`, `node` gives the element, source span, resolved style, box rectangles and paint colors. Paths use zero-based child indices in this version of the source. Only buttons have a non-null `hit_rect`. Colors use lowercase `#rrggbbaa`. Auto dimensions and absent background or border properties are null. The `paint` object includes effective normal and hover fills after defaults.
- `--explain PROPERTY` adds the winning writer's file, span and kind (`argument`, `modifier` or `definition`), plus the style name for a definition. An implicit value has a null source. Query `padding_x` and `padding_y` individually. The other slots are `width`, `height`, `bg`, `hover_bg`, `radius`, `border`, `size`, `weight` (also `bold`) and `color`. The compiler tracks one writer per visible style for the requested property during the same bounded module load.
- Snapshots use `weft-engine`'s frame preparation (Taffy layout and wrap pass) and the host's Parley `TextEngine`. The command opens no window and acquires no GPU device, but `TextEngine` requires `weft-render`'s `gpu` feature, so building `weft-cli` still compiles the GPU stack. Use the same viewport and system fonts to compare geometry across runs.
- `weft check` without `--format json` prints `<path>:<line>:<col>: error[<code>]: <message>`; see [Diagnostics](language.md#11-diagnostics).

### Known Current Limitations
- **Execution model**. `weft-engine` executes the validated program produced by the compiler, evaluating typed expressions and event actions dynamically rather than compiling ahead of time.
- **Full-frame rebuild on redraw**: While `weft-runtime` tracks signal updates at fine granularity, each redraw still rebuilds the `TaffyTree` and `DisplayList` for the active component.
- **Hit-test commit scope**: Interactive button hit targets commit atomically on `FrameStatus::Rendered` (the **last successfully submitted frame**); native `wgpu::Queue::present` discards present-time swapchain `Outdated`/`Lost` outcomes while the GPU device remains healthy, so M1 guarantees hit-target alignment with the last submitted frame rather than compositor scanout confirmation.
- **Supported elements**: Only `Column`, `Row`, `Text`, and `Button` are implemented today. `weft_compiler::BUILTIN_ELEMENTS` defines the four elements; `SUPPORTED_ELEMENTS` lists their names.
- **Headless snapshots build the GPU stack**: `weft snapshot` prepares frames in `weft-engine` and measures text with `weft-render`'s `TextEngine`, which requires the `gpu` feature, so building the CLI compiles the GPU stack even though snapshots open no window and acquire no GPU device; splitting text measurement out of `gpu` is not scheduled.
- **Text wrap rounding (latent)**: The wrap pass compares Taffy's pixel-rounded laid-out width against the unrounded measured width, so a measurer returning fractional widths can wrap a label that fits; the system text engine rounds widths up, so real fonts have not shown it, and the fix waits until after M2.5 while visual output stays frozen.
- **Module resolver race**: `FileResolver` checks root containment and regular-file metadata on pathnames before opening the target by pathname; see [Assumptions and Known Gaps](threat-model.md#6-assumptions-and-known-gaps).

---

## 2. Target Architecture (Roadmap M3–M13)

1. **Component composition and themes** add reactive theme tokens, slots and context injection to the module system.
2. **Compiler-Driven Execution**:
   - **Development (`weft dev`)**: An incremental retained UI tree would reduce the layout and paint work per redraw.
   - **Release (M11 AOT)**: Compile `.wf` directly into strongly typed Rust code to eliminate interpreter overhead.
3. **Incremental IDE Engine (M10)**: Lossless CST (`rowan`) + on-demand incremental queries (`salsa`) + `tower-lsp` stdio transport.
4. **Cross-Platform GPU & Platform Layer**: `wgpu + vello + parley` across Windows, macOS, Linux, Android, iOS, and WebGPU, paired with `accesskit` accessibility and native IME/windowing bridges.
