# Weft 系统架构

[English](architecture.md) | **简体中文**

本文档刻意将**「当前已实现架构」**与**「目标演进架构」**分开说明，确保贡献者对代码现状有准确认知。

---

## 一、当前已实现架构（M0–M2.5 原型）

### 真实运行时数据流（现状）

```text
  .wf 入口及其导入的模块
        │
        ▼
  [weft-syntax]      词法分析 + 容错解析 -> AST + 语法诊断
        │
        ▼
  [weft-compiler]    analyze_entry()：有界模块图、语义校验、样式拍平
        │            -> ExecutableProgram（仅在模块图无错误时产出）
        │            （LSP 宿主仍可获取诊断与部分分析结果）
        ▼
  [weft-engine]      LiveComponent：以 Signals memo 缓存派生字段，求值绑定与动作
        │            构帧：Taffy 布局（weft-layout）-> DisplayList + 命中目标
        │            FrameCoordinator：已提交输入、DPI、热重载状态迁移
        │            （无窗口；由宿主注入文本测量）
        ▼
  [weft-cli]         原生宿主：winit 窗口与事件、Parley 文本测量、
                     经由 weft-render（wgpu 30 + vello 0.12）的 GPU 呈现、
                     `weft dev` 文件监听，以及文本与 JSON 输出
```

引擎仅使用 Signals memo，不创建 effects。每次重绘都会重新求值视图并重建布局和显示列表。RFC 0001 中将 `weft-cli` 称为 `.wf` 运行时宿主；自 M2.5 起该职责归属 `weft-engine`。

### 当前 Crate 依赖关系图

```text
weft-syntax     （无依赖）
weft-runtime    （无依赖）
weft-layout     -> taffy
weft-compiler   -> weft-syntax
weft-render     -> weft-layout；gpu feature（默认）：vello (wgpu), parley, winit, pollster
weft-lsp        -> weft-syntax, weft-compiler
weft-engine     -> weft-syntax, weft-compiler, weft-runtime, weft-layout, weft-render（不启用默认特性）
weft-cli        -> weft-syntax, weft-compiler, weft-engine, weft-layout, weft-render (gpu), winit
```

CI 的依赖门禁确保 `winit`、`wgpu`、`vello`、`parley` 和 `pollster` 不会进入 `weft-engine`。

### 样式编译与数据归属

文件系统解析器以入口文件规范化后的目录为根。编辑器可以通过同一加载器提供内存文档。加载器按资源上限读取，每个可达模块解析一次，并检测导入环。编辑器查看依赖文件时保留项目入口，补全中包含当前文件定义的样式和显式导入的公开样式。诊断共享所属文件标识，并保留该文件中的字节区间。

编译器用显式栈按依赖顺序解析样式，每次继承合并一组固定大小的属性。分析阶段按前序遍历顺序为每个元素保留一份 `ResolvedStyle`。在可执行程序中，每个节点的 `NodeStyle` 通过 `BindingId` 引用仍生效的带类型绑定，`weft-engine` 在构帧时求值这些绑定。Taffy 接收双轴内边距和盒尺寸，显示列表接收 sRGBA 填充、内描边及文本颜色。按钮基于已提交的命中区域切换悬停填充。详见 [RFC 0002](rfcs/0002-wf-style-and-modules.md)。

引擎的构帧器使用宿主注入的文本测量器先测量标签的自然尺寸，再取 Taffy 分配的盒宽，扣除水平内边距得到内容宽度。如果宽度变窄、换行改变了自动高度，构帧器会再计算一次布局，然后发布显示列表和命中区域。Vello 将文字裁剪在内容矩形内，固定高度的标签同样遵循此规则。

样式系统和热重载实现均已通过 Windows、Ubuntu、macOS 和 Rust 1.89 MSRV CI。双文件计数器及编辑出错后的恢复路径另有 Windows x64 原生 GPU 验证。[M2a CI](https://github.com/wzyxdwll/weft/actions/runs/46645702839) · [M2b CI](https://github.com/wzyxdwll/weft/actions/runs/46647043561)

### 开发期热重载

后台线程比较入口、已解析的导入路径、编译器限额内读取的文件内容及 I/O 结果。发现变更后，它使用与 `check` 相同的解析器重新编译，通过只保留最新结果的队列唤醒窗口线程。只要当前源码仍引用某个缺失文件，创建该文件就能触发重试。

窗口线程通过 `weft-engine` 的 `FrameCoordinator` 以兼容状态的当前值构建新的响应式图，并在 GPU 帧提交成功时让组件和命中区域一起生效。跳过帧提交后，下一次尝试会纳入这段时间的点击。候选版本的第一帧按新布局和 DPI 对物理指针做命中测试。如果排版期间收到了更新的修订，交给渲染器前会丢弃过时的候选帧。如果候选版本失败，终端报告诊断，原有组件继续处理输入。详见 [RFC 0003](rfcs/0003-hot-reload-state-identity.md)。

### 机器可读调试输出

`weft check FILE --format json` 和 `weft snapshot FILE` 在参数有效时向标准输出写入一份 UTF-8 JSON 文档，包含 `schema_version: 1` 和 `ok`。成功退出码为 0，分析、入口 I/O 或构帧失败的退出码为 1。用法和输出流错误写入标准错误。字体排版库也可能在此输出提示，例如某种文字缺少分词数据时。调用方从标准输出解析 JSON，用退出码判断运行结果。

- 诊断报告包含 `files` 和 `diagnostics` 两个数组。每条诊断给出稳定的 `code`、严重性 `severity`、消息 `message`、从零开始的 `file` 索引和半开 UTF-8 字节区间 `span`（含 `start` 和 `end`）。例如导入私有样式的诊断码为 `module.private`。检查成功时两个数组均为空。无法定位源码的错误（如 `io.entry`）返回空区间 `null`。分析中的路径相对项目根目录，使用正斜杠分隔。入口 I/O 错误保留请求的路径。
- 快照使用入口文件的第一个组件及其初始状态。默认视口为 560 × 380 逻辑像素。省略选择器时，`nodes` 按视图前序列出路径、标签和求值后的文字。传入 `--node 'view[0].3.2'` 时，`node` 返回选中元素、源码区间、求值后的样式、盒矩形和绘制颜色。路径使用当前源码中的子节点序号，从零开始。按钮有非空的 `hit_rect`。颜色采用小写 `#rrggbbaa`。自动尺寸和未指定的背景、边框用 `null` 表示。`paint` 给出应用默认值后的常态和悬停填充。
- 对选中节点传入 `--explain PROPERTY` 可查到最后生效的写入位置，包括文件、字节区间和类别（`argument`、`modifier` 或 `definition`）。样式块中的写入还携带定义名。隐式默认值的来源为 `null`。两轴内边距分别用 `padding_x` 和 `padding_y` 查询。其余可查属性为 `width`、`height`、`bg`、`hover_bg`、`radius`、`border`、`size`、`weight`（也可用 `bold`）及 `color`。查询复用同一次有资源上限的编译，为每个可见样式记录该属性的一处写入来源。
- 快照使用 `weft-engine` 的构帧流程（Taffy 布局和换行高度计算）以及宿主的 Parley `TextEngine`。该命令不打开窗口也不申请 GPU 设备，但 `TextEngine` 依赖 `weft-render` 的 `gpu` feature，因此构建 `weft-cli` 仍会编译 GPU 依赖栈。比较多次快照的几何时应使用相同的视口和系统字体。
- 不带 `--format json` 的 `weft check` 输出 `<path>:<line>:<col>: error[<code>]: <message>`，详见[诊断](language.zh-CN.md#十一诊断)。

### 当前已知限制
- **执行路径**。`weft-engine` 执行编译器产出的已校验程序，动态求值带类型表达式与事件动作，尚未进行提前（AOT）编译。
- **绘制层全量重建**：数据层（`weft-runtime`）已具备细粒度依赖通知，但每次重绘仍会重建当前组件的 `TaffyTree` 与 `DisplayList`。
- **命中区提交语义**：交互按钮的命中区在 `FrameStatus::Rendered` 时原子提交，保证与**最后成功提交到交换链的帧**一致；原生 `wgpu::Queue::present` 在设备保持健康时会丢弃呈现阶段返回的 `Outdated`/`Lost` 状态，因此 M1 的一致性保证限定于“最后提交的帧”，而非合成器最终上屏确认。
- **当前支持元素**：目前仅实现 `Column`、`Row`、`Text`、`Button`。`weft_compiler::BUILTIN_ELEMENTS` 定义这四个元素，`SUPPORTED_ELEMENTS` 列出其名称。
- **无头快照仍需编译 GPU 栈**：`weft snapshot` 通过 `weft-engine` 构帧并借助 `weft-render` 的 `TextEngine` 测量文本，而 `TextEngine` 依赖 `gpu` feature，因此尽管快照不打开窗口也不申请 GPU 设备，构建 CLI 仍会编译 GPU 依赖栈；将文本测量从 `gpu` 拆出尚未排期。
- **文本换行取整（潜在）**：换行遍历将 Taffy 取整到整像素的布局宽度与未取整的测量宽度作比较，返回小数宽度的测量器可能令本可放下的标签发生换行；系统文本引擎会向上取整，真实字体尚未触发该问题，由于 M2.5 冻结视觉输出，修复推迟至 M2.5 之后。
- **模块解析竞态**：`FileResolver` 在按路径名打开目标之前基于路径名检查根目录范围和常规文件属性，详见[假设与已知缺口](threat-model.zh-CN.md#六假设与已知缺口)。

---

## 二、目标演进架构（M3–M13）

1. **组件组合与主题**将在现有模块系统上加入响应式主题令牌、插槽和上下文注入。
2. **双阶段执行模式**：
   - **开发期（`weft dev`）**：计划以增量保留式 UI 树降低每次重绘的布局和绘制开销。
   - **发布期（M11 AOT）**：将 `.wf` 编译为强类型 Rust 代码，消除解释器运行时开销。
3. **增量 IDE 引擎（M10）**：无损容错 CST（`rowan`）+ 按需增量查询（`salsa`）+ `tower-lsp` stdio 协议层。
4. **全端 GPU 与平台层**：基于 `wgpu + vello + parley` 覆盖 Windows / macOS / Linux / Android / iOS / WebGPU，配合 `accesskit` 无障碍与原生 IME/窗口桥接。
