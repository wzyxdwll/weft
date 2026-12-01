# Weft 系统架构

[English](architecture.md) | **简体中文**

本文档刻意将**「当前已实现架构」**与**「目标演进架构」**分开说明，确保贡献者对代码现状有准确认知。

---

## 一、当前已实现架构（M0–M2a 原型）

### 真实运行时数据流（现状）

```text
  .wf 入口及其导入的模块
        │
        ▼
  [weft-syntax]      词法分析 + 容错递归下降解析 -> AST + 语法诊断
        │
        ▼
  [weft-compiler]    analyze_entry() 加载模块图，检查语义，产出样式与依赖 IR
        │            （由 `weft-cli` 与 `weft-lsp` 共同调用）
        ▼
  [weft-cli::app]    LiveComponent 读取已解析样式，通过 Signals 求值响应式绑定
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

### 样式编译与数据归属

文件系统解析器以入口文件规范化后的目录为根。编辑器可以通过同一加载器提供内存文档。加载器按资源上限读取，每个可达模块解析一次，并检测导入环。编辑器查看依赖文件时保留项目入口，补全中包含当前文件定义的样式和显式导入的公开样式。诊断共享所属文件标识，并保留该文件中的字节区间。

编译器用显式栈按依赖顺序解析样式，每次继承合并一组固定大小的属性。每个元素按前序遍历顺序获得一份 `ResolvedStyle`。旧式数值绑定以命名参数下标表示，CLI 在构帧时求值仍生效的绑定。Taffy 接收双轴内边距和盒尺寸，显示列表接收 sRGBA 填充、内描边及文本颜色。按钮基于已提交的命中区域切换悬停填充。详见 [RFC 0002](rfcs/0002-wf-style-and-modules.md)。

构帧时先测量标签的自然尺寸，再取 Taffy 分配的盒宽，扣除水平内边距得到内容宽度。如果宽度变窄、换行改变了自动高度，构帧器会再计算一次布局，然后发布显示列表和命中区域。Vello 将文字裁剪在内容矩形内，固定高度的标签同样遵循此规则。

M0–M1 基线已通过 Windows、Ubuntu、macOS 和 Rust 1.89 MSRV CI。M2a 的原生 GPU 交互在 Windows x64 本地验证。

### 机器可读调试输出

`weft check FILE --format json` 和 `weft snapshot FILE` 在参数有效时向标准输出写入一份 UTF-8 JSON 文档，包含 `schema_version: 1` 和 `ok`。成功退出码为 0，分析、入口 I/O 或构帧失败的退出码为 1。用法和输出流错误写入标准错误。字体排版库也可能在此输出提示，例如某种文字缺少分词数据时。调用方从标准输出解析 JSON，用退出码判断运行结果。

- 诊断报告包含 `files` 和 `diagnostics` 两个数组。每条诊断给出稳定的 `code`、严重性 `severity`、消息 `message`、从零开始的 `file` 索引和半开 UTF-8 字节区间 `span`（含 `start` 和 `end`）。例如导入私有样式的诊断码为 `module.private`。检查成功时两个数组均为空。无法定位源码的错误（如 `io.entry`）返回空区间 `null`。分析中的路径相对项目根目录，使用正斜杠分隔。入口 I/O 错误保留请求的路径。
- 快照使用入口文件的第一个组件及其初始状态。默认视口为 560 × 380 逻辑像素。省略选择器时，`nodes` 按视图前序列出路径、标签和求值后的文字。传入 `--node 'view[0].3.2'` 时，`node` 返回选中元素、源码区间、求值后的样式、盒矩形和绘制颜色。路径使用当前源码中的子节点序号，从零开始。按钮有非空的 `hit_rect`。颜色采用小写 `#rrggbbaa`。自动尺寸和未指定的背景、边框用 `null` 表示。`paint` 给出应用默认值后的常态和悬停填充。
- 对选中节点传入 `--explain PROPERTY` 可查到最后生效的写入位置，包括文件、字节区间和类别（`argument`、`modifier` 或 `definition`）。样式块中的写入还携带定义名。隐式默认值的来源为 `null`。两轴内边距分别用 `padding_x` 和 `padding_y` 查询。其余可查属性为 `width`、`height`、`bg`、`hover_bg`、`radius`、`border`、`size`、`weight`（也可用 `bold`）及 `color`。查询复用同一次有资源上限的编译，为每个可见样式记录该属性的一处写入来源。
- 快照复用原生 Parley 字体测量、Taffy 布局和换行高度计算，可在无窗口、无 GPU 设备的环境执行。比较多次快照的几何时应使用相同的视口和系统字体。

### 当前已知限制
- **执行路径**。编译器 IR 包含拍平后的样式和响应式依赖。运行器解释 AST 中的表达式和事件动作。
- **绘制层全量重建**：数据层（`weft-runtime`）已具备细粒度依赖通知，但每次重绘仍会重建当前组件的 `TaffyTree` 与 `DisplayList`。
- **命中区提交语义**：交互按钮的命中区在 `FrameStatus::Rendered` 时原子提交，保证与**最后成功提交到交换链的帧**一致；原生 `wgpu::Queue::present` 在设备保持健康时会丢弃呈现阶段返回的 `Outdated`/`Lost` 状态，因此 M1 的一致性保证限定于“最后提交的帧”，而非合成器最终上屏确认。
- **当前支持元素**：目前仅实现 `Column`、`Row`、`Text`、`Button`（统一定义在 `weft_compiler::SUPPORTED_ELEMENTS`）。

---

## 二、目标演进架构（M2b–M13）

1. **组件组合与主题**将在现有模块系统上加入响应式主题令牌、插槽和上下文注入。
2. **双阶段执行模式**：
   - **开发期（`weft dev`）**：保留式 UI 树 + 保状态热重载（目标 `<100ms`）。
   - **发布期（M11 AOT）**：将 `.wf` 编译为强类型 Rust 代码，消除解释器运行时开销。
3. **增量 IDE 引擎（M10）**：无损容错 CST（`rowan`）+ 按需增量查询（`salsa`）+ `tower-lsp` stdio 协议层。
4. **全端 GPU 与平台层**：基于 `wgpu + vello + parley` 覆盖 Windows / macOS / Linux / Android / iOS / WebGPU，配合 `accesskit` 无障碍与原生 IME/窗口桥接。
