# Weft Architecture

**English** | [简体中文](architecture.zh-CN.md)

This document intentionally separates **what is implemented today** from the **target architecture** so contributors have an accurate map of the codebase.

---

## 1. Implemented Architecture Today (M0–M1 Prototype)

### Runtime Data Flow (Current)

```text
  .wf Source File
        │
        ▼
  [weft-syntax]      Lexer + error-resilient parser -> AST + syntax diagnostics
        │
        ▼
  [weft-compiler]    analyze_source(): name/type/cycle/action validation + dep IR
        │            (shared by both `weft-cli` and `weft-lsp`)
        ▼
  [weft-cli::app]    LiveComponent interprets AST against `weft-runtime` Signals
        │            (breadth-first deduplicated flush, dynamic subscription cleanup)
        ▼
  [weft-layout]      Full Flexbox pass via `taffy 0.16` per redraw
        │
        ▼
  [weft-render]      DisplayList -> `wgpu 30` + `vello 0.12` + `parley 0.13`
                     (gated behind the `gpu` feature; `DisplayList` compiles headless)
```

### Crate Dependency Graph (Current)

```text
      ┌───────────────────────────────────┐
      ▼                                   │
weft-syntax ◄── weft-compiler ◄────── weft-lsp
      ▲               ▲
      │               │
      └─────────── weft-cli ──► weft-runtime
                      ├──► weft-layout (taffy)
                      │         ▲
                      └──► weft-render (gpu feature: vello, parley, winit, pollster)
```

### Known Current Limitations
- **Execution model**: `weft run` validates via `weft-compiler` and then interprets the parsed AST directly; the compiler IR currently records dependency metadata rather than executable bytecode/Rust code.
- **Full-frame rebuild on redraw**: While `weft-runtime` tracks signal updates at fine granularity, each redraw still rebuilds the `TaffyTree` and `DisplayList` for the active component.
- **Text measurement**: Text is currently measured unconstrained (`max_width: None`) before layout and wrapped to the final box rect during paint; tightly constrained containers can experience height mismatch until Taffy measure callbacks are wired in.
- **Hit-test commit scope**: Interactive button hit targets commit atomically on `FrameStatus::Rendered` (the **last successfully submitted frame**); native `wgpu::Queue::present` discards present-time swapchain `Outdated`/`Lost` outcomes while the GPU device remains healthy, so M1 guarantees hit-target alignment with the last submitted frame rather than compositor scanout confirmation.
- **Supported elements**: Only `Column`, `Row`, `Text`, and `Button` are implemented today (`weft_compiler::SUPPORTED_ELEMENTS`).

---

## 2. Target Architecture (Roadmap M2–M13)

1. **Unified `.wf` Modules**: Cross-file `import`, `style`/`.use()` deterministic flattening, `theme` tokens, `slot` composition, and `context` injection.
2. **Compiler-Driven Execution**:
   - **Development (`weft dev`)**: Incremental retained UI tree + state-preserving hot reload (`<100ms` target).
   - **Release (M11 AOT)**: Compile `.wf` directly into strongly typed Rust code to eliminate interpreter overhead.
3. **Incremental IDE Engine (M10)**: Lossless CST (`rowan`) + on-demand incremental queries (`salsa`) + `tower-lsp` stdio transport.
4. **Cross-Platform GPU & Platform Layer**: `wgpu + vello + parley` across Windows, macOS, Linux, Android, iOS, and WebGPU, paired with `accesskit` accessibility and native IME/windowing bridges.
