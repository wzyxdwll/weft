# Weft 系统架构

[English](architecture.md) | **简体中文**

本文档刻意将**「当前已实现架构」**与**「目标演进架构」**分开说明，确保贡献者对代码现状有准确认知。

---

## 一、当前已实现架构（M0–M3a 原型）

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
  [weft-engine]      LiveComponent：带作用域 Signals 中的组件实例树、传入 prop/派生字段/
        │            provide 的 memo、提供者表、动作与生命周期钩子（`on_mount` / `on_unmount`）
        │            暂存构帧：协调实例树 -> Taffy 布局（weft-layout）-> DisplayList +
        │            命中目标，并在帧提交时原子提交或放弃
        │            FrameCoordinator：已提交输入、DPI、钩子提交/重绘、按实例身份热重载迁移
        │            （无窗口；由宿主注入文本测量）
        ▼
  [weft-cli]         原生宿主：winit 窗口与事件、Parley 文本测量、
                     经由 weft-render（wgpu 30 + vello 0.12）的 GPU 呈现、
                     `weft dev` 文件监听，以及文本与 JSON 输出
```

引擎在各实例的所有权作用域（`create_scope`/`dispose_scope`，见 [RFC 0005](rfcs/0005-reactive-scopes.md)）内仅使用静态依赖的 Signals memo（`create_memo_with_deps`），不创建任何 effect。每次重绘都会重新求值视图、暂存式协调实例树，并重建布局和显示列表。RFC 0001 中将 `weft-cli` 称为 `.wf` 运行时宿主；自 M2.5 起该职责归属 `weft-engine`。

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

样式系统和热重载实现均已通过 Windows、Ubuntu、macOS 和 Rust 1.89 MSRV CI。双文件计数器、三文件清单示例及其编辑出错后的恢复路径另有 Windows x64 原生 GPU 验证。[M2a CI](https://github.com/wzyxdwll/weft/actions/runs/46645702839) · [M2b CI](https://github.com/wzyxdwll/weft/actions/runs/46647043561)

### 组件实例与构帧

`LiveComponent` 承载一个程序世代：单个共享的 `weft-runtime::Runtime`、按世代预先求值的记录与上下文默认值、世代级保留值预算，以及一个存放存活 `Instance` 的 `InstanceTable` arena；每个实例由带世代编号的 `InstanceId` 句柄寻址（槽位下标加单调递增创建编号，销毁后复用空闲槽位）。

- **实例、渲染父实例、词法所有者与身份。** 每个 `Instance` 拥有挂在其 `rendering_parent` 作用域下的响应式 `ScopeId`，同时记录 `rendering_parent`（外层组件实例；对默认、具名及转发插槽内容而言，则是渲染该内容之出口所属的实例）与词法 `owner`（源码包含该调用的实例及对应 `call_node`），并保存其字段信号/memo、外层循环绑定信号、回调绑定（指向作者实例、动作标识及可选循环绑定持有者）以及供子实例读取的 `ProviderTable`。每个实例拥有与程序世代无关的 `InstanceIdentity`：根实例由规范入口路径与根组件名标识；其余每个子实例在 `rendering_parent` 的身份之后追加一条 `InstanceStep`，包含 `CallSite`（词法所有者定义文件与名称、被调组件定义文件与名称、该调用在所有者对同一被调组件的所有调用中按源码顺序从零开始的序号）以及从外到内包裹该调用的 `for` 循环键。
- **暂存构帧。** `prepare_frame_with_migration` 先开启一次 `Preparation`，记录本次构帧新建的暂存实例 `provisional`、被触达的实例集合 `reached`（初始含根实例）、渲染后序 `postorder`（先子后父，兄弟按渲染顺序）以及被修改的存活循环绑定旧值 `saved_bindings`。`FrameBuilder::build` 以迭代方式遍历视图，通过 `ensure_child_instance` 协调子实例，并直接拼接组件片段、`if`/`else`、`for` 循环和插槽而不增加布局节点。新暂存的保留值（循环键、组件循环绑定与命中表捕获的循环绑定）与上一已提交帧同时计费，共享分配只计费一次。构帧在执行有界工作之前检查各项上限：单次构帧 100,000 次循环迭代（`MAX_LOOP_ITERATIONS_PER_FRAME`）、20,000 个渲染内置元素（`MAX_RENDERED_ELEMENTS`）、256 层渲染元素嵌套深度（`MAX_RENDERED_ELEMENT_DEPTH`）、10,000 个存活实例（`MAX_INSTANCES_PER_GENERATION`）、256 层实例嵌套深度（`MAX_INSTANCE_DEPTH`）以及单帧 512 KiB 标签文本（`DEFAULT_MAX_FRAME_TEXT_BYTES`）。布局树深度超过 32 层时，`weft-layout::compute_layout` 在 8 MiB 栈大小的作用域工作线程中执行 Taffy 递归排版。构帧任意阶段失败都会立即调用 `abandon_preparation`。
- **提交与放弃。** `FrameCoordinator::finish_present` 仅在收到 `FrameStatus::Rendered` 时提交：发布候选命中按钮（若为热重载，则先安装替换的 `LiveComponent`），再调用 `commit_preparation`。`commit_preparation` 从上一已提交树 `submitted_postorder` 中筛出未被触达的实例，在所有待移除实例保持存活的前提下按上一后序运行它们的 `on_unmount` 钩子，随后通过 `dispose_instances` 按先子后父销毁被移除实例及其响应式作用域，用新后序替换 `submitted_postorder`，最后按新后序运行新增实例的 `on_mount` 钩子。每个钩子都在各自独立的响应式批处理中运行；钩子错误以 `action error: ...` 输出且不阻断后续钩子；若任一钩子执行了状态赋值（`CommitReport::wrote_state`），`finish_present` 会自动请求重绘，无需等待用户输入。在 `Occluded`、`Skipped`、`NeedsRedraw` 或呈现错误时，`abandon_candidate` 丢弃候选显示列表与命中表并调用 `abandon_preparation`：按创建逆序销毁暂存实例（不运行钩子），按逆序从 `saved_bindings` 恢复已修改的存活循环绑定，并释放暂存保留费用，上一已提交帧继续响应输入。`weft snapshot` 从不提交构帧，因此不运行任何钩子。
- **上下文。** 每条 `provide` 成员编译为提供者实例作用域中的静态依赖 memo。每个实例保存一份面向其渲染子实例的 `ProviderTable`（`Rc<HashMap<ContextId, SignalCell>>`）：当组件未声明任何 `provide` 时，直接克隆渲染父实例的 `Rc` 而不复制映射表；否则克隆父映射表并写入自身的 `provide` memo。每条 `inject` 字段在 `create_instance` 中从 `parent_providers` 解析一次（不包含实例自身提供的上下文），找不到时回退到世代预求值的 `ContextDefaults` 信号，直接别名引用提供者 memo，无需遍历祖先链。
- **按身份热重载。** 在 `migrate_and_prepare` 中，`MigrationContext` 按 `InstanceIdentity`、字段名、`state` 种类和规范类型描述符（`TypeTable::descriptor`）从旧世代提取兼容的 `state` 字段，并经由单个共享 `Rebound` 表将保留分配重新计入候选世代预算，从而保留跨实例的分配共享。父实例的状态会在求值其视图之前完成迁移，使决定子实例集合的条件、列表与键读取迁移后的状态。需要保留状态时，`record_prior_mounted_from` 会记录旧世代上一已提交树的身份集合，确保候选提交时存活身份跳过 `on_mount` 而新增身份正常挂载。提交时，`finish_present` 用候选世代替换 `self.component` 并丢弃旧世代，不对被移除的身份运行 `on_unmount`，符合 [RFC 0007](rfcs/0007-components-and-control-flow.md)。

### 开发期热重载

后台线程比较入口、已解析的导入路径、编译器限额内读取的文件内容及 I/O 结果。发现变更后，它使用与 `check` 相同的解析器重新编译，通过只保留最新结果的队列唤醒窗口线程。只要当前源码仍引用某个缺失文件，创建该文件就能触发重试。

窗口线程通过 `weft-engine` 的 `FrameCoordinator` 按实例身份以兼容状态的当前值构建新的程序世代，并在 GPU 帧提交成功时让新世代、命中区域及新增身份的挂载钩子一起生效。跳过帧提交后会放弃候选并带着最新状态重试。候选版本的第一帧按新布局和 DPI 对物理指针做命中测试。如果排版期间收到了更新的修订，交给渲染器前会丢弃过时的候选帧。如果候选版本失败，终端报告诊断，原有世代继续处理输入。详见 [RFC 0003](rfcs/0003-hot-reload-state-identity.md) 与 [RFC 0007](rfcs/0007-components-and-control-flow.md)。

### 机器可读调试输出

`weft check FILE --format json` 和 `weft snapshot FILE` 在参数有效时向标准输出写入一份 UTF-8 JSON 文档，包含 `schema_version: 1` 和 `ok`。成功退出码为 0，分析、入口 I/O 或构帧失败的退出码为 1。用法和输出流错误写入标准错误。字体排版库也可能在此输出提示，例如某种文字缺少分词数据时。调用方从标准输出解析 JSON，用退出码判断运行结果。

- 诊断报告包含 `files` 和 `diagnostics` 两个数组。每条诊断给出稳定的 `code`、严重性 `severity`、消息 `message`、从零开始的 `file` 索引和半开 UTF-8 字节区间 `span`（含 `start` 和 `end`）。例如导入私有样式的诊断码为 `module.private`。检查成功时两个数组均为空。无法定位源码的错误（如 `io.entry`）返回空区间 `null`。分析中的路径相对项目根目录，使用正斜杠分隔。入口 I/O 错误保留请求的路径。
- 快照使用入口文件的第一个组件及其初始状态，不运行任何生命周期钩子。默认视口为 560 × 380 逻辑像素。省略选择器时，`nodes` 按前序列出已渲染元素树的路径、标签和求值后的文字；路径按从零开始的子节点序号索引该渲染树，组件、`if`/`for` 控制流和插槽不增加路径步长。传入 `--node 'view[0].3.2'` 时，命令先构造帧再在已构造的帧中解析路径，`node` 返回选中元素、所属文件 `file`、所属组件 `component`、源码区间 `span`、求值后的样式、盒矩形和绘制颜色。若路径不存在于已构造的帧中则返回 `snapshot.node`；若无法构造帧，则优先返回 `snapshot.frame`。只有按钮有非空的 `hit_rect`。颜色采用小写 `#rrggbbaa`。自动尺寸和未指定的背景、边框用 `null` 表示。`paint` 给出应用默认值后的常态和悬停填充。
- 对选中节点传入 `--explain PROPERTY` 会从该元素所属模块报告最后生效的写入位置，包括文件 `file`、字节区间 `span` 和类别 `kind`（`argument`、`modifier` 或 `definition`），样式块中的写入还携带定义名。隐式默认值的来源为 `null`。两轴内边距分别用 `padding_x` 和 `padding_y` 查询。其余可查属性为 `width`、`height`、`bg`、`hover_bg`、`radius`、`border`、`size`、`weight`（也可用 `bold`）及 `color`。编译器在同一次有界模块加载中为每个可达模块中的每个内置元素记录该属性的生效写入来源。
- 快照使用 `weft-engine` 的构帧流程（Taffy 布局和换行高度计算）以及宿主的 Parley `TextEngine`。该命令不打开窗口也不申请 GPU 设备，但 `TextEngine` 依赖 `weft-render` 的 `gpu` feature，因此构建 `weft-cli` 仍会编译 GPU 依赖栈。比较多次快照的几何时应使用相同的视口和系统字体。
- 不带 `--format json` 的 `weft check` 输出 `<path>:<line>:<col>: error[<code>]: <message>`，详见[诊断](language.zh-CN.md#十一诊断)。

### 当前已知限制
- **执行路径**。`weft-engine` 执行编译器产出的已校验程序，动态求值带类型表达式与事件动作，尚未进行提前（AOT）编译。
- **绘制层全量重建**：数据层（`weft-runtime`）已具备带作用域的细粒度依赖通知，但每次重绘仍会重建当前实例树的 `TaffyTree` 与 `DisplayList`。
- **命中区提交语义**：交互按钮的命中区、实例成员关系与生命周期钩子在 `FrameStatus::Rendered` 时原子提交，保证与**最后成功提交到交换链的帧**一致；原生 `wgpu::Queue::present` 在设备保持健康时会丢弃呈现阶段返回的 `Outdated`/`Lost` 状态，因此一致性保证限定于“最后提交的帧”，而非合成器最终上屏确认。
- **当前支持元素**：目前仅实现 `Column`、`Row`、`Text`、`Button`。`weft_compiler::BUILTIN_ELEMENTS` 定义这四个元素，`SUPPORTED_ELEMENTS` 列出其名称。
- **尚未提供主题令牌**：未样式化的视觉默认值目前固定在渲染器中；响应式 `theme` 令牌、`option<T>` 值、宿主事件桥接、`TextInput` 与 `ScrollView` 规划于 M3b。
- **无头快照仍需编译 GPU 栈**：`weft snapshot` 通过 `weft-engine` 构帧并借助 `weft-render` 的 `TextEngine` 测量文本，而 `TextEngine` 依赖 `gpu` feature，因此尽管快照不打开窗口也不申请 GPU 设备，构建 CLI 仍会编译 GPU 依赖栈；将文本测量从 `gpu` 拆出尚未排期。
- **文本换行取整（潜在）**：换行遍历将 Taffy 取整到整像素的布局宽度与未取整的测量宽度作比较，返回小数宽度的测量器可能令本可放下的标签发生换行；系统文本引擎会向上取整，真实字体尚未触发该问题，修复延至 M3b 的宽度感知文本测量。
- **模块解析竞态**：`FileResolver` 在按路径名打开目标之前基于路径名检查根目录范围和常规文件属性，详见[假设与已知缺口](threat-model.zh-CN.md#六假设与已知缺口)。

---

## 二、目标演进架构（M3b–M13）

1. **主题、输入、滚动与宿主桥接（M3b）**：组件组合、插槽与上下文注入已在 M3a 实现；响应式 `theme` 令牌、`option<T>` 值、宿主事件投递与异步数据通道、`TextInput`、`ScrollView`、焦点/键盘激活及宽度感知弹性布局规划于 M3b。
2. **双阶段执行模式**：
   - **开发期（`weft dev`）**：计划以增量保留式 UI 树降低每次重绘的布局和绘制开销。
   - **发布期（M11 AOT）**：将 `.wf` 编译为强类型 Rust 代码，消除解释器运行时开销。
3. **增量 IDE 引擎（M10）**：无损容错 CST（`rowan`）+ 按需增量查询（`salsa`）+ `tower-lsp` stdio 协议层。
4. **全端 GPU 与平台层**：基于 `wgpu + vello + parley` 覆盖 Windows / macOS / Linux / Android / iOS / WebGPU，配合 `accesskit` 无障碍与原生 IME/窗口桥接。
