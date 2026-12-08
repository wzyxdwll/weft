# Weft Architecture

**English** | [简体中文](architecture.zh-CN.md)

This document intentionally separates **what is implemented today** from the **target architecture** so contributors have an accurate map of the codebase.

---

## 1. Implemented Architecture Today (M0–M3b Prototype)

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
  [weft-engine]      LiveComponent: component instance tree in scoped Signals, memos for
        │            passed props, derived fields, provides and theme members, provider
        │            tables, actions, lifecycle hooks (`on_mount` / `on_unmount`)
        │            Staged frame preparation: reconcile instances -> theme resolution ->
        │            single-pass Taffy layout (weft-layout) with host text measurement ->
        │            DisplayList + window background + hit targets, committed or abandoned
        │            at frame submission
        │            FrameCoordinator: committed input, DPI, hook commit/redraw, reload
        │            migration by instance identity (windowless; host injects text measure)
        ▼
  [weft-cli]         Native host: winit window and events, Parley text measurement,
                     GPU presentation through weft-render (wgpu 30 + vello 0.12),
                     file watching for `weft dev`, text and JSON output
```

The engine uses static-dependency Signals memos (`create_memo_with_deps`) inside per-instance ownership scopes (`create_scope`/`dispose_scope`, [RFC 0005](rfcs/0005-reactive-scopes.md)) and creates no effects. Each redraw re-evaluates the view, reconciles the instance tree provisionally, and rebuilds the layout and the display list. RFC 0001 names `weft-cli` as the `.wf` runtime host; since M2.5 `weft-engine` owns that role.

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

The compiler resolves definitions in dependency order using an explicit stack and a fixed-size overlay per style. Analysis keeps one `ResolvedStyle` per element in preorder. In the executable program, each node's `NodeStyle` stores literal values, theme token references and surviving typed bindings by `BindingId`. During frame preparation, `weft-engine` resolves token references against the element's active theme and evaluates surviving bindings. Taffy receives horizontal and vertical padding, box dimensions, and flex sizing properties (`grow`, `shrink`, `min_width`, `max_width`, `min_height`, `max_height`). The display list receives straight sRGBA fills, inner borders and shaped text colors. Hover and press select a button's alternate fill using the committed hit geometry and theme defaults. See [RFC 0002](rfcs/0002-wf-style-and-modules.md), [RFC 0008](rfcs/0008-theme-tokens.md) and [RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md).

### Layout and text

Labels (`Text` and `Button`) are measured with width awareness during a single Taffy layout pass ([RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)):

- **Pre-measurement.** While `FrameBuilder::build` walks the view before layout starts, each rendered label occurrence is measured twice through the host callback: once at its natural width (`max_width: None`) and once at zero width (`max_width: Some(0.0)`, returning the min-content width and the height wrapped at width 0). Both answers are validated by `validate_measured_size` (`[0, 1,000,000]` logical pixels per axis) immediately, so an invalid pre-measurement fails the frame before layout runs.
- **Height callback during layout.** `weft-layout::compute_layout` passes each label's pre-measured `TextLeaf` to Taffy's `compute_leaf_layout` and calls back into `LabelHeightCache::measure_height` only when layout needs the label's content height at a positive content width strictly below its natural width (it does not call the callback when only horizontal size is requested, when height is already fixed, when the width is at or above the natural width, or at content width 0).
- **Per-label cache and 16-width limit.** `LabelHeightCache` caches measured heights per label occurrence by `width.to_bits()` up to `MAX_MEASURE_WIDTHS_PER_LABEL` (16) distinct positive widths, bounding total host calls per label occurrence per preparation at 18 (two pre-measures plus up to 16 positive-width queries).
- **Stop after first error.** If a host measurement during layout is invalid or a label exceeds 16 distinct positive widths, `LabelHeightCache` records the first error and makes no further host calls for that preparation, answering every later height request at a positive width below a label's natural width with the label's cached natural height so layout finishes cleanly before `LabelHeightCache::finish` fails the frame.
- **Deep-layout worker relay.** When the layout tree exceeds `DEEP_LAYOUT_DEPTH_THRESHOLD` (32 levels), `weft-layout::compute_layout_with_available` runs Taffy on an 8 MiB scoped worker thread (`weft-deep-layout`) and relays each height callback over `std::sync::mpsc` channels to the preparing thread so the host text engine is always called on the preparing thread.
- **Unrounded wrap width.** `weft-layout` records each text leaf's final unrounded content-box width (unrounded border-box width minus horizontal padding, clamped at 0), and `weft-engine` emits it as `PaintCommand::DrawText::wrap_width`. Vello/Parley breaks and aligns lines at `wrap_width` while positioning and clipping to the rounded `content_rect`, eliminating the old post-layout wrap pass and second layout.

### Themes

Themes provide reactive visual tokens without rebuilding component instances ([RFC 0008](rfcs/0008-theme-tokens.md)):

- **Program data.** Declared themes (`theme` / `pub theme`) are validated and lowered into `ExecutableProgram::themes`, each with a complete `ThemeValues` table (any omitted token inherits `ThemeValues::BUILTIN`). The compiler checks every numeric token reference against the built-in theme and every declared theme across the reachable module graph on the written `f64` values so no theme switch can produce an out-of-range value at runtime.
- **Active theme inheritance.** Each `LiveComponent` generation maps declared `ThemeIdentity` (defining file and name) to `ThemeValues`. A component with a `theme = expr` member creates a static-dependency memo in its own scope; an instance's `theme_source` is its own theme memo or else its `rendering_parent`'s `theme_source` (fixed at creation; slot content inherits from the outlet's instance; a root without a theme member uses the built-in theme).
- **Resolution during preparation.** `FrameBuilder` resolves each rendering instance's active theme once per frame (cached by `InstanceId`), resolves every token reference in `NodeStyle` via `resolve_node_style`, and supplies unset defaults (`gap`, `button_padding`, `font_size`, `text`, `button_radius`, and button idle/hover/pressed backgrounds) from that active theme.
- **Window background.** `PreparedFrame` carries the root instance's resolved `window_bg` color and active theme identity; `FrameCoordinator` passes that background color to `RedrawHost::present_frame` so `weft-cli` clears the window with the active root theme's `window_bg`.
- **Hot-reload migration.** During `MigrationContext::extract_instance_state`, a `state` field of type `theme` migrates across a reload only when the candidate program declares a theme with the same defining file and name; otherwise the state resets to its initializer.

The style and hot-reload implementations passed Windows, Ubuntu, macOS and Rust 1.89 MSRV CI. The two-file counter, the three-file checklist and their live edit/recovery paths also have native GPU coverage on Windows x64. [M2a CI](https://github.com/wzyxdwll/weft/actions/runs/46645702839) · [M2b CI](https://github.com/wzyxdwll/weft/actions/runs/46647043561)

### Component instances and frames

`LiveComponent` hosts one program generation: one shared `weft-runtime::Runtime`, generation-wide pre-evaluated record and context defaults, generation-wide retained-value budgets, and an `InstanceTable` arena of live component `Instance`s addressed by generational `InstanceId` handles (slot index plus monotonic creation counter, reusing freed slots after disposal).

- **Instances, parents, owners and identity.** Each `Instance` owns a reactive `ScopeId` under its `rendering_parent`'s scope and tracks both its `rendering_parent` (the enclosing component instance, or for default, named and forwarded slot content, the instance whose outlet renders the content) and its lexical `owner` (the instance whose source contains the invocation and `call_node`). It stores its field signals/memos, enclosing loop-binding signals, callback bindings (each pointing to an author instance, action and optional loop-binding holder) and child `ProviderTable`. Every instance has a program-independent `InstanceIdentity`: the root is identified by the canonical entry path and root component name; every child extends its `rendering_parent`'s identity with its `CallSite` (owner defining file and name, callee defining file and name, and zero-based source-order ordinal among the owner's calls to that callee) plus its enclosing `for` loop keys outermost first.
- **Staged preparation.** `prepare_frame_with_migration` opens a `Preparation` recording newly created `provisional` instances, the `reached` set (starting with the root), the rendered `postorder` (children before parents, siblings in rendered order) and `saved_bindings` (previous values of surviving loop-binding signals updated during the pass). `FrameBuilder::build` walks the view iteratively, reconciling instances through `ensure_child_instance` and splicing component fragments, `if`/`else`, `for` loops and slots without adding layout nodes. Newly staged retained values (loop keys, component loop bindings and hit-map loop captures) are charged alongside the last submitted frame, with shared allocations charged once. Preparation checks the loop-iteration (100,000), rendered-element (20,000), rendered-element-depth (256), live-instance (10,000), instance-depth (256) and per-frame label-text (512 KiB) limits before doing the bounded work. For layout trees deeper than 32 nodes, `weft-layout::compute_layout` runs Taffy's recursive pass on an 8 MiB scoped worker thread. Any preparation error calls `abandon_preparation` immediately.
- **Commit and abandon at submission.** `FrameCoordinator::finish_present` commits only on `FrameStatus::Rendered`: it publishes the candidate's hit buttons (and installs any reload replacement `LiveComponent` first) and calls `commit_preparation`. `commit_preparation` collects unreached instances from the previous `submitted_postorder`, runs their `on_unmount` hooks in that previous postorder while all removed instances remain alive, disposes removed instances and their scopes children-first via `dispose_instances`, installs the new `submitted_postorder`, and runs `on_mount` hooks of newly added instances in the new postorder. Each hook runs in its own reactive batch; hook errors are logged as `action error: ...` without stopping remaining hooks, and if any hook executed a state assignment (`CommitReport::wrote_state`), `finish_present` requests a redraw without waiting for input. On `Occluded`, `Skipped`, `NeedsRedraw` or a presentation error, `abandon_candidate` drops the candidate display list and hit targets and calls `abandon_preparation`: provisional instances are disposed in reverse creation order without hooks, modified surviving loop bindings are restored from `saved_bindings`, and staged retained charges are released while the previous submitted frame keeps handling input. `weft snapshot` never commits a preparation and runs no hooks.
- **Contexts.** Each `provide` member compiles to a static-dependency memo in the providing instance's scope. Each instance holds a `ProviderTable` (`Rc<HashMap<ContextId, SignalCell>>`) for its rendered children: when a component has no `provide` members, it clones the `Rc` of its rendering parent's table without copying; otherwise it clones the map and inserts its own `provide` memos. Each `inject` field resolves once during `create_instance` against `parent_providers` (excluding the instance's own provides) or falls back to the generation's pre-evaluated `ContextDefaults` signal, aliasing the provider's memo directly without walking ancestors.
- **Hot reload by identity.** During `migrate_and_prepare`, `MigrationContext` migrates compatible `state` fields from the active generation by matching `InstanceIdentity`, field name, `state` kind and canonical type descriptor (`TypeTable::descriptor`)—and, for `theme`-typed state, verifying that the candidate declares a theme with the same defining file and name—rebinding retained values into the candidate's budget through one `Rebound` table so allocation sharing across instances is preserved. Each parent's state migrates before its view is evaluated, so conditions, lists and keys deciding child identities read migrated state. When state preservation applies, `record_prior_mounted_from` records the old generation's `submitted_postorder` identities so surviving identities skip `on_mount` when the candidate commits while newly added identities mount. On commit, `finish_present` replaces `self.component` and drops the old generation without running `on_unmount` on removed identities, matching [RFC 0007](rfcs/0007-components-and-control-flow.md).

### Development reloads

The dev worker compares the entry and observed import paths, bounded file contents and I/O outcomes. It compiles changed input with the same resolver as `check`. A one-result mailbox wakes the window thread and coalesces saves. Missing files remain observable while the current source references them.

The window thread uses `weft-engine`'s `FrameCoordinator`, which builds a fresh generation from the current values of compatible states matched by instance identity and commits the new generation, its hit map and any mount hooks for newly added identities together after GPU submission. A skipped frame abandons the candidate and retries with the latest live state. The first candidate frame hit-tests the physical pointer against its new layout and DPI. A newer revision received during layout supersedes the candidate at the handoff to the renderer. A failed candidate reports diagnostics and the existing generation still handles clicks. See [RFC 0003](rfcs/0003-hot-reload-state-identity.md) and [RFC 0007](rfcs/0007-components-and-control-flow.md).

### Machine-readable debug output

`weft check FILE --format json` and `weft snapshot FILE` write one UTF-8 JSON document to stdout for a valid invocation. Both include `schema_version: 1` and `ok`. Success exits with 0. Analysis, entry I/O and snapshot failures exit with 1. Command usage and output-stream errors go to stderr. The system text stack may also log there, for example when word-segmentation data for a script is unavailable. Consumers read the JSON from stdout and use the exit code for status.

- A diagnostic report has `files` and `diagnostics` arrays. Each diagnostic contains a stable `code`, `severity`, `message`, a zero-based `file` index and a half-open UTF-8 byte `span` with `start` and `end`. For example, importing a private style yields `module.private`. Successful checks return two empty arrays. Errors without a source range, such as `io.entry`, have a null span. Analysis reports root-relative paths with slash separators. Entry I/O errors identify the requested path.
- A snapshot uses the first entry component and its initial state and runs no lifecycle hooks. The default viewport is 560 × 380 logical pixels. Directly after `viewport`, every successful snapshot includes `"window": {"background": COLOR, "theme": THEME}`, where `THEME` is `null` for the built-in theme or `{"file": PATH, "name": NAME}`. By default, `nodes` lists paths, tags and evaluated labels of the rendered element tree in preorder. Paths index that rendered tree with zero-based child indices; components, `if`/`for` control flow and slots add no step. With `--node 'view[0].3.2'`, the command prepares the frame first and resolves the path in the prepared frame: `node` gives the element, its owning `file`, `component`, source `span`, evaluated `text`, active `theme` (directly after `text`), box rectangles, resolved style and paint colors. A path absent from the prepared frame reports `snapshot.node`; when no frame can be prepared, the command reports `snapshot.frame` first. Only buttons have a non-null `hit_rect`. Colors use lowercase `#rrggbbaa`. Auto dimensions and absent background or border properties are null; `style` reports resolved token values, effective `radius` (including `button_radius` on unstyled buttons), effective `grow` and `shrink` (`0` and `1` when unset), and `min_width`, `max_width`, `min_height` and `max_height` (`null` when unset). The `paint` object includes effective normal and hover fills after active-theme defaults.
- `--explain PROPERTY` reports the winning writer from the element's own module, with its `file`, `span` and `kind` (`argument`, `modifier` or `definition`), plus the style name for a definition, and a `"token"` field naming the theme token supplying the value (whether from a token reference or an active-theme default; `{"width": ..., "color": ...}` for `border` when either part references a token; for `hover_bg` on a `Button` without a `hover_bg` writer, the token of `bg` if token-valued, `null` if `bg` is literal, or `"button_hover_bg"` if unset; `null` for literals or properties without a default token). An implicit value has a null source. Query `padding_x` and `padding_y` individually. The other slots are `width`, `height`, `bg`, `hover_bg`, `radius`, `border`, `size`, `weight` (also `bold`), `color`, `grow`, `shrink`, `min_width`, `max_width`, `min_height` and `max_height`. The compiler records the winning writer for every built-in element across reachable modules during the same bounded module load.
- Snapshots use `weft-engine`'s frame preparation (single-pass Taffy layout with width-aware text measurement and theme resolution) and the host's Parley `TextEngine`. The command opens no window and acquires no GPU device, but `TextEngine` requires `weft-render`'s `gpu` feature, so building `weft-cli` still compiles the GPU stack. Use the same viewport and system fonts to compare geometry across runs.
- `weft ir` prints the validated `ExecutableProgram` in deterministic text form, including `option<T>` types, option expressions (`none`, `some(...)`, `option_is_some(...)`, `option_is_none(...)`, `option_unwrap_or(...)`), pattern branches (`branch some(lN name: T @...) = ...`), flex style slots (`grow`, `shrink`, `min_width`, `max_width`, `min_height`, `max_height`), and theme forms (`theme tN [pub] NAME file=... @...` with `token NAME = VALUE @...` lines, the `theme` field/context type, theme values `tN:theme@...`, component `theme = EXPR @...` lines, and token style slots such as `bg=theme.surface`).
- `weft check` without `--format json` prints `<path>:<line>:<col>: error[<code>]: <message>`; see [Diagnostics](language.md#11-diagnostics).

### Known Current Limitations
- **Execution model**. `weft-engine` executes the validated program produced by the compiler, evaluating typed expressions and event actions dynamically rather than compiling ahead of time.
- **Full-frame rebuild on redraw**: While `weft-runtime` tracks signal updates at fine granularity across scoped instances, each redraw still rebuilds the `TaffyTree` and `DisplayList` for the active instance tree.
- **Hit-test commit scope**: Interactive button hit targets, instance membership and lifecycle hooks commit atomically on `FrameStatus::Rendered` (the **last successfully submitted frame**); native `wgpu::Queue::present` discards present-time swapchain `Outdated`/`Lost` outcomes while the GPU device remains healthy, so hit-target alignment matches the last submitted frame rather than compositor scanout confirmation.
- **Supported elements**: Only `Column`, `Row`, `Text`, and `Button` are implemented today. `weft_compiler::BUILTIN_ELEMENTS` defines the four elements; `SUPPORTED_ELEMENTS` lists their names.
- **Headless snapshots build the GPU stack**: `weft snapshot` prepares frames in `weft-engine` and measures text with `weft-render`'s `TextEngine`, which requires the `gpu` feature, so building the CLI compiles the GPU stack even though snapshots open no window and acquire no GPU device; splitting text measurement out of `gpu` is not scheduled.
- **Content-sized rows**: A `Row` without `width` whose parent only offers it space (such as a view root or a child of a non-stretching `Column`) keeps the sum of its items' base sizes, gaps and padding (at least its own `min_width`), so its items do not shrink unless the row is bounded by `width`/`max_width`, `align: stretch`, or flexing inside an outer `Row` ([RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)).
- **Fractional grow/shrink with gaps**: When a line's `grow` or `shrink` factors add up to less than 1, Taffy 0.16 subtracts the line's total gap once more from the fractional share, so non-zero gaps differ from CSS for fractional factor sums ([RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)).
- **Label `max_width` base size**: A label's `max_width` also limits its intrinsic size contribution, so in a `Row` a base size that comes from its content is capped at `max_width` (unless its `min_width` or horizontal padding is larger) rather than keeping the larger unconstrained base size as in CSS ([RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)).
- **Fixed theme tokens and component-level theming**: Themes have a fixed 15-token vocabulary (no custom tokens or theme inheritance yet) and attach to components via `theme = expr` rather than to individual elements ([RFC 0008](rfcs/0008-theme-tokens.md)).
- **Module resolver race**: `FileResolver` checks root containment and regular-file metadata on pathnames before opening the target by pathname; see [Assumptions and Known Gaps](threat-model.md#6-assumptions-and-known-gaps).

---

## 2. Target Architecture (Roadmap M3c–M13)

1. **Input, scrolling, focus and host bridge (M3c)**: Component composition, slots and context injection are implemented in M3a, and `option<T>` values, flex sizing with width-aware text measurement and reactive `theme` tokens are implemented in M3b; focus and keyboard activation, `TextInput`, `ScrollView`, the public embedding API with host event delivery, and asynchronous host data channels are planned for M3c.
2. **Compiler-Driven Execution**:
   - **Development (`weft dev`)**: An incremental retained UI tree would reduce the layout and paint work per redraw.
   - **Release (M11 AOT)**: Compile `.wf` directly into strongly typed Rust code to eliminate interpreter overhead.
3. **Incremental IDE Engine (M10)**: Lossless CST (`rowan`) + on-demand incremental queries (`salsa`) + `tower-lsp` stdio transport.
4. **Cross-Platform GPU & Platform Layer**: `wgpu + vello + parley` across Windows, macOS, Linux, Android, iOS, and WebGPU, paired with `accesskit` accessibility and native IME/windowing bridges.
