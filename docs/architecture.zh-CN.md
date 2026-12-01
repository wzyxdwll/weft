# Weft 系统架构

[English](architecture.md) | **简体中文**

本文档刻意将**「当前已实现架构」**与**「目标演进架构」**分开说明，确保贡献者对代码现状有准确认知。

---

## 一、当前已实现架构（M0–M1 原型）

### 真实运行时数据流（现状）

```text
  .wf 源码文件
        │
        ▼
  [weft-syntax]      词法分析 + 容错递归下降解析 -> AST + 语法诊断
        │
        ▼
  [weft-compiler]    analyze_source()：名称/类型/环依赖/动作校验 + 依赖图 IR
        │            （由 `weft-cli` 与 `weft-lsp` 共同调用）
        ▼
  [weft-cli::app]    LiveComponent 解释执行 AST，状态存储于 `weft-runtime` Signals
        │            （广度优先去重调度 + 动态订阅清理）
        ▼
  [weft-layout]      每次重绘通过 `taffy 0.16` 执行全量 Flexbox 布局
        │
        ▼
  [weft-render]      DisplayList -> `wgpu 30` + `vello 0.12` + `parley 0.13`
                     （GPU 依赖通过 `gpu` feature 隔离，纯 DisplayList 可无头编译）
```

### 当前 Crate 依赖关系图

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

### 当前已知限制
- **执行路径**：`weft run` 先调用 `weft-compiler` 做语义检查，随后直接解释执行 AST；当前 IR 仅包含响应式依赖元数据，尚未下沉为可执行字节码或 AOT Rust 代码。
- **绘制层全量重建**：数据层（`weft-runtime`）已具备细粒度依赖通知，但每次重绘仍会重建当前组件的 `TaffyTree` 与 `DisplayList`。
- **文本测量约束**：当前文本按无限宽测量自然尺寸，绘制时按最终矩形宽度换行；在极端窄容器下可能出现高度偏差（待接入 Taffy measure 回调解决）。
- **命中区提交语义**：交互按钮的命中区在 `FrameStatus::Rendered` 时原子提交，保证与**最后成功提交到交换链的帧**一致；原生 `wgpu::Queue::present` 在设备保持健康时会丢弃呈现阶段返回的 `Outdated`/`Lost` 状态，因此 M1 的一致性保证限定于“最后提交的帧”，而非合成器最终上屏确认。
- **当前支持元素**：目前仅实现 `Column`、`Row`、`Text`、`Button`（统一定义在 `weft_compiler::SUPPORTED_ELEMENTS`）。

---

## 二、目标演进架构（M2–M13）

1. **统一 `.wf` 模块体系**：跨文件 `import`、`style`/`.use()` 编译期确定性拍平、`theme` 令牌、`slot` 插槽与 `context` 注入。
2. **双阶段执行模式**：
   - **开发期（`weft dev`）**：保留式 UI 树 + 保状态热重载（目标 `<100ms`）。
   - **发布期（M11 AOT）**：将 `.wf` 编译为强类型 Rust 代码，消除解释器运行时开销。
3. **增量 IDE 引擎（M10）**：无损容错 CST（`rowan`）+ 按需增量查询（`salsa`）+ `tower-lsp` stdio 协议层。
4. **全端 GPU 与平台层**：基于 `wgpu + vello + parley` 覆盖 Windows / macOS / Linux / Android / iOS / WebGPU，配合 `accesskit` 无障碍与原生 IME/窗口桥接。
