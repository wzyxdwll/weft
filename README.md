# Weft

**English** | [简体中文](README.zh-CN.md)

> **Status: Experimental Prototype (M0–M1)** — Currently a working desktop GPU counter prototype backed by a `.wf` parser/semantic checker, Arena-indexed Signals runtime, `taffy` Flexbox layout, and `wgpu`/`vello`/`parley` rendering.

**Weft** is an open-source (**MIT OR Apache-2.0**) effort to build a **GPU-first declarative UI framework** and dedicated **`.wf` UI language** in **Rust**, targeting desktop productivity tools, data-intensive software, and cross-platform apps.

---

## What Works Today

Run the live native GPU counter prototype ([examples/counter/app.wf](examples/counter/app.wf)):

```bash
# Run all workspace unit tests
cargo test --workspace --locked

# Launch the native GPU window (tested interactively on Windows x64)
cargo run --locked -p weft-cli -- run examples/counter/app.wf

# Run syntax + semantic diagnostics (types, cycles, undefined names, derived mutation)
cargo run --locked -p weft-cli -- check examples/counter/app.wf

# Inspect parsed AST or lowered reactive dependency IR
cargo run --locked -p weft-cli -- ast examples/counter/app.wf
cargo run --locked -p weft-cli -- ir examples/counter/app.wf
```

Current implemented `.wf` example (`examples/counter/app.wf`):

```weft
component Counter {
    prop title: string = "Weft Native GPU Counter"
    state count: int = 0
    state step: int = 1
    derived doubled: int = count * 2

    view {
        Column(gap: 16, padding: 32, align: center) {
            Text(title, size: 24, weight: bold)
            Text("Count: {count}", size: 36, weight: bold)
            Text("Doubled: {doubled}  |  Step: {step}", size: 15)

            Row(gap: 12) {
                Button("-1", on_click: { count = count - step })
                Button("+1", on_click: { count = count + step })
                Button("Reset", on_click: { count = 0 })
            }
        }
    }
}
```

**Current Limitations**:
- Only `Column`, `Row`, `Text`, and `Button` elements are implemented today.
- `weft run` validates via `weft-compiler` and interprets the AST directly; each redraw rebuilds the `TaffyTree` and `DisplayList`.
- Style blocks (`style`/`.use()`), `#hex` colors, cross-file `import`, `weft dev` hot reload, `TextInput`, `ScrollView`, AOT codegen, and mobile backends are planned in [ROADMAP.md](ROADMAP.md), not yet implemented.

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
- Sub-100ms state-preserving hot reload in development (`weft dev`).
- Release AOT compilation targeting `<50ms` cold start, `<30MB` RSS on baseline apps, and stable 120Hz frame pacing (measured against explicit hardware, GPU backend, workload, and percentile methodologies once AOT and profiling land).

---

## Target `.wf` Syntax Preview *(Planned for M2a)*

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
│   ├── weft-compiler/   # Semantic validation, element registry, dependency IR
│   ├── weft-runtime/    # Arena-based fine-grained reactive Signals runtime
│   ├── weft-layout/     # Flexbox layout wrapper built on `taffy`
│   ├── weft-render/     # `DisplayList` IR + `gpu` feature (`wgpu`/`vello`/`parley`)
│   ├── weft-lsp/        # Language server analysis host (transport planned in M10)
│   └── weft-cli/        # `weft` CLI (`run`, `check`, `ast`, `ir`)
├── examples/
│   └── counter/app.wf   # Working native GPU counter prototype
├── docs/
│   ├── architecture.md / architecture.zh-CN.md
│   └── rfcs/ (0000-template.md, 0001-reactive-scheduling.md)
├── AGENTS.md            # Shared engineering guidelines for AI/human contributors
├── README.md / README.zh-CN.md
├── ROADMAP.md / ROADMAP.zh-CN.md
├── CONTRIBUTING.md / CONTRIBUTING.zh-CN.md
└── SECURITY.md
```

---

## Documentation

- Architecture (Implemented vs Target): [docs/architecture.md](docs/architecture.md)
- Roadmap (M0–M13): [ROADMAP.md](ROADMAP.md)
- Contributing Guide: [CONTRIBUTING.md](CONTRIBUTING.md)
- Security Policy: [SECURITY.md](SECURITY.md)

---

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option.
