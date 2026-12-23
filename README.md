# Weft

**English** | [简体中文](README.zh-CN.md)

> **Experimental prototype · M0–M3c**. Desktop GPU examples include a two-file counter, a three-file checklist and a persistent two-file Todo app hosted via the experimental `weft-host` embedding crate. M3a adds components with props, callbacks and slots, `if`/`else` and keyed `for`, records and lists, contexts, lifecycle hooks, and expression operators; M3b adds `option<T>` values, flex sizing with width-aware text wrapping, and theme tokens with a reactive theme member; M3c adds focus and keyboard activation, single-line `TextInput` with IME preedit and commit, `ScrollView` with clipping and wheel scrolling, and the experimental `weft-host` embedding crate with host events and an asynchronous host data bridge. The first M4 work package adds conditional expressions and conditional `.use(...)` styles, the second adds frame timing and headless interaction scripts, and the third adds static visual effects: gradient backgrounds, `opacity`, `clip` and `shadow`. The compiler validates the module graph, resolves style inheritance and imports, and produces an executable program; a windowless engine evaluates it with scoped Signals and Taffy, and Vello paints the native window.

**Weft** is an open-source (**MIT OR Apache-2.0**) effort to build a **GPU-first declarative UI framework** and dedicated **`.wf` UI language** in **Rust**, targeting desktop productivity tools, data-intensive software, and cross-platform apps.

---

## What Works Today

Run the native GPU examples ([examples/counter/app.wf](examples/counter/app.wf), [examples/checklist/app.wf](examples/checklist/app.wf), and the Rust-hosted Todo example [examples/todo/app.wf](examples/todo/app.wf) + [crates/weft-host/examples/todo.rs](crates/weft-host/examples/todo.rs)):

```bash
# Run all workspace unit tests
cargo test --workspace --locked

# Launch the native GPU window (counter and checklist tested interactively on Windows x64)
cargo run --locked -p weft-cli -- run examples/counter/app.wf
cargo run --locked -p weft-cli -- run examples/checklist/app.wf

# The effects example: gradients, shadows, clip and opacity
cargo run --locked -p weft-cli -- run examples/effects/app.wf

# Watch the entry and its imported modules in the running window
cargo run --locked -p weft-cli -- dev examples/counter/app.wf
cargo run --locked -p weft-cli -- dev examples/checklist/app.wf

# Run the persistent Todo example via the experimental `weft-host` embedding crate
cargo run --locked -p weft-host --example todo
# With live reload on `.wf` edits and an optional custom tasks file path
cargo run --locked -p weft-host --example todo -- --watch
cargo run --locked -p weft-host --example todo -- --watch path/to/tasks.txt

# Run syntax + semantic diagnostics (types, cycles, undefined names, derived mutation)
cargo run --locked -p weft-cli -- check examples/counter/app.wf
cargo run --locked -p weft-cli -- check examples/checklist/app.wf
cargo run --locked -p weft-cli -- check examples/todo/app.wf
cargo run --locked -p weft-cli -- check examples/effects/app.wf

# Inspect headless initial-frame snapshots, the entry AST, or the validated executable IR
cargo run --locked -p weft-cli -- snapshot examples/counter/app.wf
cargo run --locked -p weft-cli -- snapshot examples/checklist/app.wf
cargo run --locked -p weft-cli -- snapshot examples/todo/app.wf
cargo run --locked -p weft-cli -- ast examples/counter/app.wf
cargo run --locked -p weft-cli -- ir examples/counter/app.wf

# Drive a program without a window with an interaction script
cargo run --locked -p weft-cli -- play examples/counter/app.wf examples/counter/app.play
cargo run --locked -p weft-cli -- play examples/effects/app.wf examples/effects/app.play
# Print frame timing (CPU time on the window thread) when the window closes
cargo run --locked -p weft-cli -- run examples/counter/app.wf --frame-stats
```

The counter's view and click actions live in [app.wf](examples/counter/app.wf), with colors, borders and spacing in [styles.wf](examples/counter/styles.wf). The checklist spans [app.wf](examples/checklist/app.wf), [widgets.wf](examples/checklist/widgets.wf) and [styles.wf](examples/checklist/styles.wf): try toggling, removing and adding tasks, clicking `Hide Done` / `Show All` to watch the mounted and unmounted row counters update, and clicking `Scope: Work` to switch the context badge injected into every row. Click `Light Theme` / `Dark Theme` to switch themes without unmounting rows, click a task title to show the selected task through an `option`, and narrow the window to watch long task titles wrap cleanly inside their rows.

The Todo example pairs [examples/todo/app.wf](examples/todo/app.wf) and [examples/todo/styles.wf](examples/todo/styles.wf) with a native Rust host ([crates/weft-host/examples/todo.rs](crates/weft-host/examples/todo.rs)) built on the experimental `weft-host` embedding crate (`Program`, `App`, `AppHandle`, `Context`; see [RFC 0010](docs/rfcs/0010-embedding-api-and-host-bridge.md)). On startup it prints the plain-text tasks file path (defaulting to `<temp_dir>/weft-todo.txt`, or pass a custom path after `--`) and loads and saves tasks asynchronously on background threads. Try typing new tasks (including arrow keys, Home/End, Backspace/Delete and IME preedit/commit), pressing Enter or clicking `Add`, moving focus with Tab / Shift+Tab and activating buttons with Enter or Space, pressing Escape to clear focus (and a second time to close the window), scrolling a long list with the mouse wheel or Tabbing an off-screen item into view, toggling completion, switching between `Light Theme` / `Dark Theme`, and restarting to verify persistence; pass `-- --watch` to hot-reload `.wf` edits while running. [demo.wf](examples/todo/demo.wf) stands in for the Rust host, so that `weft play` can run [demo.play](examples/todo/demo.play) against the same view. `check`, `ir`, `snapshot`, `play` and `run` validate the entry and its dependencies. `ast` shows the syntax tree of the named file.

The effects example, [examples/effects/app.wf](examples/effects/app.wf) with [styles.wf](examples/effects/styles.wf), shows each [visual effect](docs/language.md#visual-effects) with its value below it: linear and radial gradients, a gradient button, shadows, a clip at a rounded corner, a translucent group and a conditional opacity, in a dark and a light theme.

**Current scope**

- The six elements are `Column`, `Row`, `Text`, `Button`, `TextInput` and `ScrollView`. Each redraw reads resolved styles and reactive values and rebuilds the layout tree and display list.
- Style properties include gradient backgrounds, `opacity` (at most 3 translucent elements inside each other), `clip` on `Column` and `Row`, and `shadow` ([RFC 0014](docs/rfcs/0014-static-visual-effects.md)). The renderer approximates the shadow blur, and a frame that overflows its GPU buffers is blank without an error ([threat model](docs/threat-model.md#6-assumptions-and-known-gaps)).
- The M2a and M2b implementations passed Windows, Ubuntu, macOS and Rust 1.89 MSRV CI. Native GPU validation of the counter and checklist examples runs locally on Windows x64. [M2a CI](https://github.com/wzyxdwll/weft/actions/runs/46645702839) · [M2b CI](https://github.com/wzyxdwll/weft/actions/runs/46647043561)
- In `weft dev`, click +1 and change the card background in `styles.wf`. The window repaints with the current count. An invalid save prints a file diagnostic and the buttons keep working. M2.5 moved execution onto the validated program and a windowless `weft-engine` crate, without changing the language or the visuals. M3a added component composition, slots, control flow, records, lists, callbacks, contexts and lifecycle hooks; M3b added `option<T>` values, flex sizing with width-aware text wrapping, and theme tokens; M3c adds focus and keyboard activation, `TextInput` with IME preedit and commit, `ScrollView` with clipping and wheel scrolling, and the experimental `weft-host` embedding crate with host events and an asynchronous host data bridge. See the [roadmap](ROADMAP.md).

## Headless debugging

```bash
cargo run --locked -p weft-cli -- check examples/counter/app.wf --format json
cargo run --locked -p weft-cli -- snapshot examples/counter/app.wf
cargo run --locked -p weft-cli -- snapshot examples/counter/app.wf --node 'view[0].3.2' --explain hover_bg
```

The first command produces one JSON report. Each diagnostic identifies its file and UTF-8 byte range. The second lists the paths, tags and evaluated labels of the initial frame. The third inspects the Reset button. Its normal fill is `#991b1bff` and its hover fill is `#475569ff`, inherited from `btn` in `styles.wf`. The snapshot includes its layout, content and hit rectangles in logical pixels. Pass `--viewport 480x320` to inspect a different size. See the [machine output contract](docs/architecture.md#machine-readable-debug-output). Snapshots open no window and acquire no GPU device. They measure text with the same Parley text engine as the window, which `weft-render` builds only with its `gpu` feature, so building `weft-cli` still compiles the GPU stack.

`weft play <file.wf> <script>` runs a program without a window and performs the steps of a script: pointer, key, IME and wheel input, and `expect` lines that check text, focus, nodes and runtime errors. Unlike `weft snapshot`, it commits its frames, so lifecycle hooks run. It uses the same text engine, so sizes depend on the installed fonts. Each example has a script next to its entry ([counter](examples/counter/app.play), [checklist](examples/checklist/app.play), [Todo](examples/todo/demo.play), [effects](examples/effects/app.play)), and `cargo test --workspace` runs them. See [RFC 0013](docs/rfcs/0013-frame-timing-and-headless-scripts.md).

`weft run --frame-stats` and `weft dev --frame-stats` print one JSON object with percentiles per frame stage when the window closes without an error, and `weft play --frame-stats` adds the statistics of its stages to its output. These are CPU times on the window thread: submission ends when the commands are queued, and GPU time is not measured. The window redraws on demand, so the interval between two frames is not a frame rate.

---

## Motivation, Purpose & Vision

### Why Weft
Building native cross-platform UIs often forces an uncomfortable trade-off between **native resource efficiency** (startup latency, memory footprint, predictable frame pacing), **permissive open-source licensing**, and **concise declarative UI ergonomics** without complex CSS cascades or heavy Rust borrow-checker ceremony (`Rc<RefCell<_>>` / handle cloning).

Now that Rust has modular graphics and text primitives (`wgpu`, `vello`, `taffy`, `parley`, `accesskit`), Weft explores pairing those building blocks with a small, dedicated `.wf` UI language.

### Purpose
1. **A Purpose-Built `.wf` Language**: First-class `prop`/`state`/`derived` reactivity, leading-chain visual modifiers (attached before `{`), deterministic style reuse, and unified `.wf` modules—designed to be unambiguous for both humans and AI assistants.
2. **Rust + GPU-First Foundation**: Direct native GPU 2D rendering via `wgpu` + `vello` with fine-grained Signals (`weft-runtime`), avoiding browser or JVM runtimes.
3. **Broad Long-Term Scope**: Architected to grow toward desktop productivity tools, data-intensive UIs (virtualized tables/charts), and multi-platform delivery (Windows, macOS, Linux, and later Android/iOS).

### Long-Term Targets *(Aspirational — To Be Benchmarked)*
- Sub-100ms warm latency from saving a counter style to submitting the updated desktop frame in `weft dev`.
- Release AOT compilation targeting `<50ms` cold start, `<30MB` RSS on baseline apps, and stable 120Hz frame pacing (measured against explicit hardware, GPU backend, workload, and percentile methodologies once AOT and profiling land).

---

## Counter styles and modules

Named arguments supply the starting values. Each `use:`, `.use(...)` and modifier applies at its written position. The last write to each property wins. `.use(if cond { a } else { b })` picks a named style from state ([RFC 0012](docs/rfcs/0012-conditional-expressions.md)). Reset inherits the standard button's font size, radius and hover color, then overrides its background. See [RFC 0002](docs/rfcs/0002-wf-style-and-modules.md) for property signatures, bounds and import rules.

```weft
// styles.wf
pub style card {
    padding: 32
    bg: #1e293b
    radius: 16
    border: (1, #334155)
}

pub style btn {
    radius: 10
    padding: 12
    width: 88
    size: 15
    color: #f8fafc
    bg: #334155
    hover_bg: #475569
}

pub style btn_primary {
    use: btn
    bg: #0ea5e9
    hover_bg: #38bdf8
}
```

```weft
// app.wf
import "./styles.wf" { card, btn, btn_primary }

component Counter {
    prop title: string = "Weft Native GPU Counter"
    state count: int = 0
    state step: int = 1
    derived doubled: int = count * 2

    view {
        Column(gap: 16, align: center).use(card) {
            Text(title).size(24).bold().color(#f8fafc)
            Text("Count: {count}").size(36).bold().color(#38bdf8)
            Text("Doubled: {doubled}  |  Step: {step}").size(15).color(#94a3b8)

            Row(gap: 12) {
                Button("-1", on_click: { count = count - step }).use(btn)
                Button("+1", on_click: { count = count + step }).use(btn_primary)
                Button("Reset", on_click: { count = 0 }).use(btn).bg(#991b1b)
            }
        }
    }
}
```

---

## Workspace Layout

```text
weft/
├── crates/
│   ├── weft-syntax/     # `.wf` lexer, error-resilient parser, AST
│   ├── weft-compiler/   # Semantic validation, module loading, style and dependency IR
│   ├── weft-runtime/    # Arena-based fine-grained reactive Signals runtime
│   ├── weft-layout/     # Flexbox layout wrapper built on `taffy`
│   ├── weft-render/     # `DisplayList` IR + `gpu` feature (`wgpu`/`vello`/`parley`)
│   ├── weft-lsp/        # Language server analysis host (transport planned in M10)
│   ├── weft-engine/     # Windowless engine: instantiation, evaluation, frames, input, reload
│   ├── weft-host/       # Experimental embedding API, native window/GPU host, dev watcher (`examples/todo.rs`)
│   └── weft-cli/        # Thin `weft` CLI over `weft-host` (`run`, `dev`, `check`, `ast`, `ir`, `snapshot`, `play`)
├── examples/
│   ├── counter/         # Native GPU counter (app.wf, styles.wf and app.play)
│   ├── checklist/       # Multi-file checklist (app.wf, widgets.wf, styles.wf and app.play)
│   ├── effects/         # Gradients, shadows, clip and opacity (app.wf, styles.wf and app.play)
│   └── todo/            # Persistent Todo app (app.wf, styles.wf, demo.wf and demo.play; Rust host in crates/weft-host/examples/todo.rs)
├── docs/
│   ├── architecture.md / architecture.zh-CN.md
│   ├── language.md / language.zh-CN.md
│   ├── threat-model.md / threat-model.zh-CN.md
│   ├── benchmarks/      # Recorded hot-reload timing samples
│   └── rfcs/            # README.md, 0000-template.md, RFCs 0001–0013
├── AGENTS.md            # Shared engineering guidelines for AI/human contributors
├── README.md / README.zh-CN.md
├── ROADMAP.md / ROADMAP.zh-CN.md
├── CONTRIBUTING.md / CONTRIBUTING.zh-CN.md
└── SECURITY.md
```

---

## Documentation

- Architecture (Implemented vs Target): [docs/architecture.md](docs/architecture.md)
- Language Reference: [docs/language.md](docs/language.md)
- Resource Budgets & Threat Model: [docs/threat-model.md](docs/threat-model.md)
- RFC Index: [docs/rfcs/README.md](docs/rfcs/README.md)
- Roadmap (M0–M13): [ROADMAP.md](ROADMAP.md)
- Contributing Guide: [CONTRIBUTING.md](CONTRIBUTING.md)
- Security Policy: [SECURITY.md](SECURITY.md)

---

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option.
