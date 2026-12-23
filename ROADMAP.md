# Weft Roadmap (Production Blueprint)

**English** | [简体中文](ROADMAP.zh-CN.md)

This roadmap charts Weft's incremental evolution from an experimental desktop GPU prototype into a **production-grade cross-platform UI framework** serving desktop productivity tools, data-intensive software, and five-platform apps (Windows, macOS, Linux, Android, iOS).

> **Note on performance targets**: Any latency, memory, or frame-rate goals below are **verification targets**, not current measurements. Every benchmark must specify hardware, OS, GPU backend, workload, cold-start definition, RSS vs. GPU memory scope, and frame-time percentiles (p50/p95/p99).

---

## Architectural Boundaries (Non-Goals)

- **No CSS Specificity or Global Cascade**: Styling uses strictly deterministic `style`, `.use(...)`, leading-chain overrides, and `theme` tokens.
- **No General-Purpose Business Language**: `.wf` focuses strictly on UI structure, styling, reactive bindings, and lightweight UI interactions. Heavy business logic lives in Rust (and future FFI hosts like Go or Python).
- **No WebView / Electron Runtime**: Native GPU rendering end-to-end.

---

## Phase 1: Language Core & Live Dev Loop (M0–M3)

### M0 — Workspace Skeleton & Core Primitives ✅
- [x] 7-crate Rust workspace (`weft-syntax`, `weft-compiler`, `weft-runtime`, `weft-layout`, `weft-render`, `weft-lsp`, `weft-cli`)
- [x] Error-resilient `.wf` lexer/parser + semantic checks (duplicate names, types, undefined identifiers, `derived` cycles, `state`-only assignment, enum/element validation)
- [x] Arena-indexed `weft-runtime` Signals, Push-Pull `Memo` scheduling, per-path causal cycle pruning, and unwind poisoning (implemented in [docs/rfcs/0001-reactive-scheduling.md](docs/rfcs/0001-reactive-scheduling.md))
- [x] `weft ast` / `weft check` / `weft ir` CLI commands and unit tests

Baseline `8924eee` passed Windows, Ubuntu, macOS and Rust 1.89 MSRV CI for M0–M1.

### M1 — First Native GPU Window ✅
- [x] `taffy 0.16` Flexbox layout in `weft-layout`
- [x] `wgpu 30` + `vello 0.12` GPU 2D rendering and `parley 0.13` system font shaping in `weft-render` (gated behind `gpu` feature, with `Lost`/`Outdated`/`Timeout` recovery)
- [x] Inline `.wf` action blocks (`on_click: { count = count + step }`)
- [x] `weft run <file.wf>` native `winit 0.30` window with hit-testing, hover/press/blur handling, and headless frame-builder tests

### M2a — `.wf` Style System & Cross-File Modules ✅

- [x] [RFC 0002](docs/rfcs/0002-wf-style-and-modules.md) specifies colors, property signatures, precedence, visibility and module limits.
- [x] Three sRGB hex formats, leading modifier chains, `style` / `pub style`, repeated `use:` inheritance and explicit named imports.
- [x] The compiler checks module and style cycles and lowers each node to a `ResolvedStyle`. CLI and LSP share file-qualified diagnostics. The LSP host offers visible module styles.
- [x] The two-file counter passes headless layout and paint-command tests and interactive Windows GPU validation. The example sources control normal, hover, text and border styling.

The CLI also exposes versioned JSON diagnostics and initial-frame snapshots with per-node geometry, paint colors and style sources. Windows, Ubuntu, macOS and Rust 1.89 CI passed on `8fc4bd5`. [M2a CI](https://github.com/wzyxdwll/weft/actions/runs/46645702839)

### M2b — State-Preserving Hot Reload (`weft dev`) ✅

- [x] [RFC 0003](docs/rfcs/0003-hot-reload-state-identity.md) defines component identity, state migration and old effect cleanup.
- [x] `weft dev <file.wf>` watches the entry, transitive imports and missing dependencies. A background worker rechecks the graph on change.
- [x] A successful frame submission installs the candidate component and hit map together. Compatible states keep their values. Syntax, semantic, initialization and frame errors keep the displayed component interactive.
- [x] Automated tests cover field renames, type changes, deletion, cleanup and clicks during skipped submissions. The two-file counter passed the edit, invalid-save and repair sequence in a Windows GPU window.

The same four CI jobs passed on the M2b implementation at `b35aeb7`. [M2b CI](https://github.com/wzyxdwll/weft/actions/runs/46647043561)

The warm two-file counter target is under 100 ms from saving a style to submitting the updated frame. On Windows x64 with a GTX 1660 SUPER using Vulkan, 80 saves gave P50 19.51 ms and P95 40.02 ms. [Measurement conditions and samples](docs/rfcs/0003-hot-reload-state-identity.md#warm-save-to-submit-timing)

### M2.5 — Foundation (refactor only) ✅
- [x] **Characterization Baseline**: Deterministic frame goldens (fake text measurer), evaluation/diagnostic parity table, action failure characterization, and CLI JSON contract
- [x] **Source Locations**: Expression and template spans, lexical error recovery without derivative errors, and `path:line:col` CLI text diagnostics
- [x] **Validated Executable IR**: Only an error-free module graph yields a runnable program. The LSP host keeps partial analysis, and `ast` prints the recovered syntax tree of one file.
- [x] **Host on Validated IR**: `weft run`, `weft dev`, and `weft snapshot` execute the validated IR
- [x] **Windowless `weft-engine` Crate**: Extract instantiation, evaluation, frame preparation, committed input, and reload migration into a windowless `weft-engine` crate
- [x] **Language & Security Docs**: [Language reference](docs/language.md), [resource budgets and threat model](docs/threat-model.md)

Non-goals: no `.wf` grammar or semantic changes, no visual changes, no scheduler changes.

All six items are implemented and pass the local validation matrix on Windows x64. After the engine extraction, the native `run` and `dev` smoke tests passed on Windows x64 with AMD Radeon graphics on Vulkan. The same four CI jobs passed on the merged result at `451a41a`. [M2.5 CI](https://github.com/wzyxdwll/weft/actions/runs/47053541219)

### M3a — Composition, Control Flow & Host Contract ✅
- [x] **Host API & Type-System RFC**: [RFC 0006](docs/rfcs/0006-data-types-and-host-contract.md) specifies the host contract and type-system extensions; M3a implemented `props`, callbacks, `list`, `record`, and root-prop defaults, while `option<T>` values were implemented in M3b and host events in M3c
- [x] **Instance Identity**: Stable per-instance identity across component trees, control flow, updates, and hot reloads ([RFC 0007](docs/rfcs/0007-components-and-control-flow.md))
- [x] **Reactive Runtime RFC**: Reactive ownership scopes, generational slot reclamation, and opt-in equality cutoff ([RFC 0005](docs/rfcs/0005-reactive-scopes.md))
- [x] **Component Composition & Slots**: Child `component` invocation, reactive `prop` passing, callback bindings, and default/named/forwarded **`slot`** content ([RFC 0007](docs/rfcs/0007-components-and-control-flow.md))
- [x] **Context & Lifecycle**: Cross-tree `context` injection (`provide`/`inject`) and `on_mount` / `on_unmount` lifecycle hooks ([RFC 0007](docs/rfcs/0007-components-and-control-flow.md))
- [x] **Control Flow & Expressions**: `if / else`, keyed `for item in list` ([RFC 0007](docs/rfcs/0007-components-and-control-flow.md)), and comparison, logical, and unary operators ([RFC 0004](docs/rfcs/0004-expression-operators.md))

All six items are implemented and pass the local validation matrix on Windows x64. The native `run` and `dev` smoke tests of the counter and the checklist passed on Windows x64 with AMD Radeon graphics on Vulkan. The same four CI jobs passed on the merged result at `38da3b0`. [M3a CI](https://github.com/wzyxdwll/weft/actions/runs/47485052361)

### M3b — Options, Flex Layout & Themes ✅
- [x] **Option Values**: `option<T>` (`none`, `some(x)`, `is_some`/`is_none`/`unwrap_or`, and pattern-binding `if some(x) = expr`) ([RFC 0006](docs/rfcs/0006-data-types-and-host-contract.md))
- [x] **Flex Layout & Text Measurement**: Flex `grow`/`shrink` and `min_*`/`max_*` bounds with single-pass width-aware text measurement ([RFC 0009](docs/rfcs/0009-flex-sizing-and-text-measurement.md))
- [x] **Theme Tokens**: Reactive `theme` declarations, 15 built-in visual tokens, token references in styles, and component `theme = expr` members for live theme switching without rebuilding the component tree, moving current visual defaults into the theme ([RFC 0008](docs/rfcs/0008-theme-tokens.md))
- [x] **Definition of Done**: The checklist example with a light/dark theme switch, an `option` selection, and wrapping task rows

All four items are implemented and pass the local validation matrix on Windows x64. The native `run` and `dev` smoke tests of the counter and the checklist, including the checklist's theme switch and a window narrowed to 360 logical pixels, passed on Windows x64 with an NVIDIA GeForce RTX 3080 Laptop GPU on Vulkan. The same four CI jobs passed on the merged result at `eb11e91`. [M3b CI](https://github.com/wzyxdwll/weft/actions/runs/48006178086)

### M3c — Interaction, Input, Scroll & Host Bridge ✅
- [x] **Host Events**: Host event delivery for bound root `action` props ([RFC 0006](docs/rfcs/0006-data-types-and-host-contract.md), [RFC 0010](docs/rfcs/0010-embedding-api-and-host-bridge.md))
- [x] **Focus & Keyboard Activation**: Focus handling, linear Tab / Shift+Tab traversal with a focus ring, Escape blur, and Enter/Space keyboard activation for interactive controls ([RFC 0011](docs/rfcs/0011-focus-keyboard-textinput-scrollview.md))
- [x] **Essential Input & Scroll Primitives**: Controlled single-line `TextInput` with `bind:` sugar (keyboard entry, caret, Backspace/Delete, and inline IME preedit/commit; full rich editing and preedit-span candidate positioning stay in M5) and vertical `ScrollView` (paint and rounded hit-test clipping, wheel scrolling, and scrolling into view on Tab) ([RFC 0011](docs/rfcs/0011-focus-keyboard-textinput-scrollview.md))
- [x] **Embedding API & Host Async Data Bridge**: Experimental public `weft-host` embedding API (`Program`, `App`, `AppHandle`, `Context`) with host events and a thread-safe write/patch queue; async task states and cancellation are expressed through ordinary root props and events ([RFC 0010](docs/rfcs/0010-embedding-api-and-host-bridge.md))
- [x] **Definition of Done**: A light/dark-themed Todo desktop app (`examples/todo/` hosted by `crates/weft-host/examples/todo.rs`) that types new items, scrolls long lists, toggles completion, and persists asynchronously

All five items are implemented and pass the local validation matrix on Windows x64. The native smoke tests passed on Windows x64 with an NVIDIA GeForce RTX 3080 Laptop GPU on Vulkan: `run` and `dev` of the counter and the checklist, and the Todo example's typing, editing keys, Microsoft Pinyin composition, keyboard navigation, wheel scrolling, theme switch, persistence across a restart and `--watch` reloads. The same four CI jobs passed on the merged result at `ba91e47`. [M3c CI](https://github.com/wzyxdwll/weft/actions/runs/50969292009)

---

## Phase 2: Visual Pipeline, Profiling, Desktop Integration & Data Infrastructure (M4–M6)

### M4 — 2D Visual Pipeline, Media, Animation & Early Frame Telemetry
- [x] **Conditional Expressions & Styles**: `if` expressions and conditional `.use(...)`, so one element can change its label and style with state and keep focus ([RFC 0012](docs/rfcs/0012-conditional-expressions.md))
- [x] **Visual Effects**: `clip` (as CSS `overflow: clip`), `opacity` layers, linear/radial `Gradient`, and Gaussian box shadows (`draw_blurred_rounded_rect`) ([RFC 0014](docs/rfcs/0014-static-visual-effects.md))
- [ ] **Media & Vector Assets**: Async PNG / JPEG / WebP decoding with GPU texture caching and SVG vector icons
- [ ] **Custom `Canvas` Escape Hatch**: Direct 2D vector drawing API into `DisplayList` / Vello paths for charts and node graphs
- [ ] **Animation**: VSync-driven `.animate(duration, easing)` transitions and spring physics
- [x] **Early Telemetry & Headless Harness**: Lightweight frame-timing instrumentation (CPU time on the window thread per stage, including layout, text, paint and queue submission; GPU time is not measured) and an expandable headless interaction test runner so frame-rate claims can actually be measured from M4 onward ([RFC 0013](docs/rfcs/0013-frame-timing-and-headless-scripts.md))
- [ ] **Definition of Done**: Showcase with images, shadows/gradients, SVG icons, transitions, and a real-time `Canvas` line chart with recorded frame-time percentiles

### M5 — Complete Event System, Native CJK IME & Desktop Integration
- [ ] **Event Propagation**: Capture & bubble phases, `stop_propagation`, and **Pointer Capture**
- [ ] **Rich Text Input & Native IME**: Focus tree (scopes and custom order), global/local keybindings, selection (including double/triple-click), clipboard, undo/redo, multi-line editing, grapheme-cluster movement and complete bidirectional editing, and **Windows/macOS native CJK IME candidate window positioning over the preedit span**
- [ ] **Scroll & Drag-and-Drop**: Smooth trackpad scrolling, scroll chaining per gesture, scrollbars, keyboard scrolling, pinch-zoom, in-app Drag & Drop, and **OS File Drop**
- [ ] **Native OS Integration**: Custom borderless titlebars (CSD with Windows Snap Layouts), multi-window state sharing, system tray, native menu bar, native file dialogs, and OS notifications
- [ ] **Definition of Done**: Desktop utility prototype with custom titlebar, shortcuts, CJK IME search input, file drop, and multi-window sync

### M6 — Data-Intensive & Productivity Layout Infrastructure
- [ ] **Layout Expansion**: Expose `taffy`'s **CSS Grid**, `Wrap`, absolute positioning and `Sticky` headers
- [ ] **Virtualization**: **`VirtualList`** (work proportional to visible viewport items + overscan, supporting 100k+ rows)
- [ ] **High-Performance `DataGrid`**: 2D row/column virtualization, sticky headers, pinned columns, sorting, resizable column widths, cell selection, and inline editing
- [ ] **Productivity Containers**: Resizable **`SplitView`** / docking panes and **`Overlay`** positioning engine (viewport collision flipping, z-index stack, click-outside dismissal)
- [ ] **Definition of Done**: 100,000-row × 20-column `DataGrid` inside a `SplitView` with measured smooth scrolling and resizing

---

## Phase 3: Accessible Component Kit, i18n & DevTools (M7–M9)

### M7 — Official Accessible Component Library (`weft-kit`)
- [ ] **Foundational Accessibility Built In**: Integrate `accesskit` roles, labels, focus states, and keyboard semantics **during** component construction (avoiding M8 rework)
- [ ] **Form Controls**: `Checkbox`, `Radio`, `Switch`, `Slider`, `NumberInput`, `Select / Dropdown`, searchable `ComboBox`, `DatePicker`, and form validation
- [ ] **Navigation & Data**: `TreeView`, `Tabs`, `Accordion`, `Breadcrumb`, `CommandPalette` (`Ctrl+K`), and view routing stack
- [ ] **Overlays & Feedback**: `Dialog / Modal`, `Drawer`, `Popover`, `Tooltip`, `ContextMenu`, `Toast`, `Progress`, `Badge`, and `Skeleton`
- [ ] **Definition of Done**: IDE / database-client Showcase app built exclusively with `weft-kit` with verified keyboard + screen-reader semantics

### M8 — Internationalization (i18n) & Complex Text Polish
- [ ] **i18n**: Reactive localization bundles with live language switching, pluralization, and localized number/date formatting
- [ ] **Complex Scripts**: CJK line breaking and punctuation polish, RTL layout mirroring, and rich paragraph selection/copy
- [ ] **Accessibility Polish**: Full Windows UIA, macOS NSAccessibility, and Linux AT-SPI verification across Showcase flows
- [ ] **Definition of Done**: Live EN / ZH / AR language switching and screen-reader walkthrough on Showcase

### M9 — Visual DevTools & Golden Regression Suite (`weft-devtools` & `weft-test`)
- [ ] **Live UI Inspector**: Hotkey overlay inspecting component tree, box-model metrics, flattened `style` chains, Signal dependency graphs, and repaint flash highlighting
- [ ] **Visual Frame Profiler**: Live FPS / p95 / p99 timeline view built on M4's telemetry hooks
- [ ] **Golden Visual Regression Tests**: Pinned-font, pinned-DPI pixel-diff regression tests across `weft-kit` components
- [ ] **Definition of Done**: Full `weft-kit` suite covered by headless behavior tests and Golden visual baselines

---

## Phase 4: Industrial IDE Tooling, AOT Codegen & Five-Platform Ecosystem (M10–M13)

### M10 — Industrial-Grade IDE & Editor Extensions
- [ ] Upgrade `weft-syntax` to lossless error-resilient CST (`rowan`) preserving comments, whitespace, and partial trees
- [ ] Wire `salsa` incremental queries into `weft-compiler` for fast single-file re-analysis
- [ ] Connect `weft-lsp` over stdio via `tower-lsp`: real-time diagnostics, context-aware completion (`(` semantic args, `.` modifiers, `.use(` styles), hover docs, cross-file Go-to-Definition, and rename refactoring
- [ ] Ship `weft fmt` and **VS Code / Zed extensions** (syntax highlighting, bundled `weft-lsp`, side-by-side preview)
- [ ] **Definition of Done**: Multi-file `.wf` workspaces in VS Code support diagnostics, context completions, cross-file Go-to-Definition, formatting, and rename with automated LSP protocol tests

### M11 — AOT Native Codegen & Multi-Language Host Ecosystem
- [ ] **AOT Rust Backend**: Compile `.wf` directly into strongly typed Rust code (eliminating dynamic `Value` boxing and runtime AST interpretation overhead in release builds)
- [ ] **Cross-Language Host FFI**: Stable C-ABI & async state bridge enabling **Go, Python, and C++** backends to drive Weft UIs
- [ ] **External GPU Textures**: Interop hooks for external video decoders, 3D `wgpu` viewports, and optional embedded native views
- [ ] **Definition of Done**: Standalone AOT desktop benchmark executable with reproducible cold-start, RSS/GPU memory, and frame-time reports, plus a working Go-hosted Weft example

### M12 — Desktop GPU/Display Matrix, Packaging & Ecosystem
- [ ] **Desktop GPU & Display Verification**: Automated and documented Windows (DX12/Vulkan), macOS (Metal), and Linux (Wayland/X11) GPU smoke verification plus multi-monitor dynamic DPI polish *(extending existing 3-OS compilation CI)*
- [ ] **Packaging & Manifest**: `weft.toml` manifest, embedded static assets, and packaging scripts for `.msi`/`.exe`, `.app`/`.dmg`, and `AppImage`
- [ ] **Ecosystem & Web Playground**: Third-party `.wf` package conventions, documentation site, reproducible benchmarks, and a WASM + WebGPU browser preview backend
- [ ] **Definition of Done**: Reproducible desktop installers across all three desktop OSes with published benchmark methodology

### M13 — First-Class Android & iOS Mobile Support
- [ ] **Mobile GPU Backends**: Native `wgpu + vello` rendering on Android (`android-activity` + Vulkan/GLES) and iOS (UIKit + Metal) with 120Hz display support
- [ ] **Touch & Gesture Engine**: Multi-touch, pan/long-press/double-tap/pinch-zoom, platform-authentic scroll physics (iOS overscroll bounce / Android edge glow), and edge-swipe navigation
- [ ] **Mobile Layout & Input**: `SafeArea` insets, soft-keyboard animation avoidance, mobile IME integration, and native-style text selection menus
- [ ] **Native Platform Bridges**: Unified JNI (Android) and Swift/Obj-C FFI (iOS) plugin protocol for permissions, camera/photos, Bluetooth, local storage, share sheet, haptics, push notifications, and lifecycle hooks
- [ ] **Native Platform Views**: Inline embedding of Android `View` / iOS `UIView` inside Weft scenes
- [ ] **Mobile Build & Device Hot Reload**: `weft build android / ios` (`.apk`/`.aab` and `.ipa`) plus LAN `weft dev` hot reload
- [ ] **Definition of Done**: A single `.wf` + Rust sample app builds, launches, and passes end-to-end touch/IME/lifecycle checks across Windows, macOS, Linux, Android, and iOS

---

## Unscheduled

- [ ] **Backdrop Blur**: moved out of M4 because it needs an extra GPU pass between two Vello renders
