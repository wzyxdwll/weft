# Weft 系统架构

[English](architecture.md) | **简体中文**

本文档刻意将**「当前已实现架构」**与**「目标演进架构」**分开说明，确保贡献者对代码现状有准确认知。

---

## 一、当前已实现架构（M0–M3c 原型）

### 真实运行时数据流（现状）

```text
  .wf 入口及其导入的模块
        │
        ▼
  [weft-syntax]      词法分析 + 容错解析 -> AST + 语法诊断
        │
        ▼
  [weft-compiler]    analyze_entry()：有界模块图、语义校验、样式拍平、
        │            `TextInput` `bind:` 降级 -> ExecutableProgram（仅在模块图无错误时产出）
        │            （LSP 宿主仍可获取诊断与部分分析结果）
        ▼
  [weft-engine]      LiveComponent：带作用域 Signals 中的组件实例树、传入 prop/派生字段/
        │            provide/theme 成员的 memo、提供者表、动作与生命周期钩子（`on_mount` / `on_unmount`）、
        │            根 prop 写入/补丁与已绑定根回调事件队列
        │            暂存构帧：协调实例树 -> 主题解析 -> 带宿主文本测量与四项单行文本查询的
        │            单遍 Taffy 布局（weft-layout）-> DisplayList（`PushClip`/`PopClip`/
        │            `DrawTextLine`）+ 窗口背景色 + 裁剪命中目标、焦点顺序与滚动视图，
        │            并在帧提交时原子提交或放弃
        │            FrameCoordinator：焦点、键盘、`TextInput` 编辑与 IME、`ScrollView`
        │            滚轮/滚入偏移、DPI、钩子提交/重绘、按实例身份热重载迁移
        │            （无窗口；由宿主注入文本测量与查询）
        ▼
  [weft-host]        实验性嵌入 crate（`Program`、`App`、`AppHandle`、`Context`）：
        │            winit 窗口与事件循环、按键/IME/滚轮翻译、Parley 文本测量与单行查询、
        │            经由 weft-render（wgpu 30 + vello 0.12）的 GPU 呈现、有界线程安全
        │            写入/补丁队列、事件与错误投递、帧耗时记录、开发期文件监听及文本诊断格式化
        ▼
  [weft-cli]         基于 `weft-host` 的轻量命令行工具：参数解析、经由 `weft-host` 运行
                     `run`/`dev`、`check`/`ast`/`ir` 输出、无头 `snapshot` JSON 契约
                     与 `play` 脚本运行器（两者均使用 `weft-engine` + Parley
                     `TextEngine`，不打开窗口）
```

引擎在各实例的所有权作用域（`create_scope`/`dispose_scope`，见 [RFC 0005](rfcs/0005-reactive-scopes.md)）内仅使用静态依赖的 Signals memo（`create_memo_with_deps`），不创建任何 effect。每次重绘都会重新求值视图、暂存式协调实例树，并重建布局和显示列表。RFC 0001 中将 `weft-cli` 称为 `.wf` 运行时宿主；自 M2.5 起无窗口运行时语义归属 `weft-engine`，自 M3c 起窗口、GPU 宿主、开发期监听与实验性嵌入 API 归属 `weft-host`（[RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md)）。

### 当前 Crate 依赖关系图

```text
weft-syntax     （无依赖）
weft-runtime    （无依赖）
weft-layout     -> taffy
weft-compiler   -> weft-syntax
weft-render     -> weft-layout；gpu feature（默认）：vello (wgpu), parley, winit, pollster
weft-lsp        -> weft-syntax, weft-compiler
weft-engine     -> weft-syntax, weft-compiler, weft-runtime, weft-layout, weft-render（不启用默认特性）
weft-host       -> weft-syntax, weft-compiler, weft-engine, weft-layout, weft-render (gpu), winit
weft-cli        -> weft-syntax, weft-compiler, weft-engine, weft-layout, weft-render (gpu), weft-host
```

CI 的依赖门禁确保 `winit`、`wgpu`、`vello`、`parley` 和 `pollster` 不会进入 `weft-engine`。`weft-host` 与 `weft-cli` 均不依赖 `weft-lsp`。

### 样式编译与数据归属

文件系统解析器以入口文件规范化后的目录为根。编辑器可以通过同一加载器提供内存文档。加载器按资源上限读取，每个可达模块解析一次，并检测导入环。编辑器查看依赖文件时保留项目入口，补全中包含当前文件定义的样式和显式导入的公开样式。诊断共享所属文件标识，并保留该文件中的字节区间。

编译器用显式栈按依赖顺序解析样式，每次继承合并一组固定大小的属性。分析阶段按前序遍历顺序为每个元素保留一份 `ResolvedStyle`。在可执行程序中，每个节点的 `NodeStyle` 保存字面量、主题令牌引用以及通过 `BindingId` 引用的生效带类型绑定。对于带有条件 `.use(...)` 的元素，两者只包含第一个条件修饰符之前的样式；程序另为每个条件修饰符保存一个 `StyleLayer`（各条件、各分支样式以及其后的无条件修饰符），由 `weft-engine` 在构帧时按源码顺序叠加。`weft-engine` 在构帧时按元素的当前活跃主题解析令牌引用并求值生效绑定。Taffy 接收双轴内边距、盒尺寸以及弹性尺寸属性（`grow`、`shrink`、`min_width`、`max_width`、`min_height`、`max_height`），显示列表接收 sRGBA 填充与渐变、阴影、内描边、文本颜色，以及裁剪与不透明度分组的开始和结束（[RFC 0014](rfcs/0014-static-visual-effects.md)）。单个元素的顺序为阴影、背景、边框、文字或子元素、焦点环，`opacity` 包住全部；不透明度为 0 的元素在绘制后会从列表中再次移除。按钮基于已提交的命中区域与主题默认值切换悬停与按压填充。详见 [RFC 0002](rfcs/0002-wf-style-and-modules.md)、[RFC 0008](rfcs/0008-theme-tokens.md) 与 [RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)。

### 布局与文本

标签（`Text` 与 `Button`）在单遍 Taffy 布局中执行宽度感知测量（[RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)）：

- **预测量。** 在布局开始前，`FrameBuilder::build` 遍历视图时会对每个渲染的标签出现调用两次宿主测量回调：一次测量自然尺寸（`max_width: None`），一次测量零宽尺寸（`max_width: Some(0.0)`，返回最小内容宽度及在 0 宽下换行的高度）。两次结果都会立即经 `validate_measured_size` 校验（每轴 `[0, 1,000,000]` 逻辑像素），非法预测量会在布局运行前令构帧失败。
- **布局期高度回调。** `weft-layout::compute_layout` 将每个标签预测量得到的 `TextLeaf` 传给 Taffy 的 `compute_leaf_layout`，仅当布局需要该标签在严格小于自然宽度的正内容宽度下的高度时，才回调 `LabelHeightCache::measure_height`（仅查询水平尺寸、高度已固定、宽度不小于自然宽度或内容宽度为 0 时均不回调）。
- **每标签缓存与 16 宽度上限。** `LabelHeightCache` 按 `width.to_bits()` 为每个标签出现缓存已测量的高度，上限为 `MAX_MEASURE_WIDTHS_PER_LABEL`（16）个不同正宽度，使单次构帧中每个标签出现的宿主调用总次数封顶在 18 次（两次预测量加最多 16 次正宽度查询）。
- **首次错误即停止调用。** 若布局期某次宿主测量非法或某个标签超出 16 个不同正宽度上限，`LabelHeightCache` 记录首个错误并在本次构帧剩余布局中不再调用宿主，此后在小于标签自然宽度的正宽度上的高度请求直接返回该标签缓存的自然高度，待布局正常结束后由 `LabelHeightCache::finish` 返回该错误。
- **深树布局工作线程中继。** 当布局树深度超过 `DEEP_LAYOUT_DEPTH_THRESHOLD`（32 层）时，`weft-layout::compute_layout_with_available` 在 8 MiB 栈大小的作用域工作线程（`weft-deep-layout`）中运行 Taffy，并通过 `std::sync::mpsc` 通道把每次高度回调中继回构帧线程执行，确保宿主文本引擎始终在构帧线程被调用。
- **未取整换行宽度。** `weft-layout` 为每个文本叶子记录最终未取整的内容盒宽度（未取整边框盒宽扣除水平内边距，不低于 0），`weft-engine` 将其写入 `PaintCommand::DrawText::wrap_width`。Vello/Parley 按 `wrap_width` 断行和对齐，同时按取整后的 `content_rect` 定位与裁剪，移除了旧的布局后换行遍历与第二次布局。排版后的文本在某一轴上放得下 `content_rect` 时，其裁剪区域在该轴两侧各大一个逻辑像素，使取整后的字体度量和字形悬出部分不被切掉。
- **文本缓存。** `weft-render` 的 `TextEngine` 按文本、字号与字重保留每段整形结果，供下一次重绘使用。测量、文本查询与绘制共用该缓存；宽度或对齐方式不同时，只对整形结果重新断行。宿主在每次重绘后调用 `TextEngine::end_frame`，丢弃该次重绘没有用到的文本；两次重绘之间另有硬上限（[威胁模型](threat-model.zh-CN.md)）。
- **`TextInput`、`ScrollView` 与四项文本查询。** `TextInput` 按固定内容尺寸（宽 `10 × size`、高 `ceil(1.25 × size)`）布局为叶子节点，`ScrollView` 启用 `LayoutStyle::scroll_container`（双轴 `overflow: hidden`、`justify-content: flex-start`）并在 `LayoutNodeResult` 中暴露取整后的 `Layout::scroll_height()`。由于 `weft-engine` 不能依赖 Parley，`RedrawHost: TextQuery` 在与 `DrawTextLine` 相同的单行无宽限起始对齐排版上提供四项查询（[RFC 0011](rfcs/0011-focus-keyboard-textinput-scrollview.md)）：
  - `line_width`：含尾随空格的视觉宽度；
  - `line_caret_x`：指定字节偏移处光标的下游 x 坐标；
  - `line_boundary_at`：最接近指定 x 坐标的 UTF-8 字符边界（`Option<usize>`，用于指针按压定位光标）；
  - `line_spans`：覆盖非空字节区间的视觉字素簇 x 区间列表（用于 IME 预编辑下划线）。

  构帧期间的查询结果（`line_width`、`line_caret_x`、`line_spans`）均校验落在 `[0, 1,000,000]` 逻辑像素内（且区间满足 `end >= start`）；非法结果令当次构帧失败。
- **显示列表绘制指令。** `weft-render` 的后端无关 `PaintCommand` 枚举包含 `FillRoundedRect`、`StrokeRoundedRect`（同时用于焦点环）、`FillRoundedBorder`、`DrawText`、`DrawTextLine`（按 `offset_x` 平移、垂直居中并裁剪到 `rect` 的单行文本）、`PushClip { rect, radius }`（圆角矩形裁剪层）、`PopClip`、`FillGradient`（圆角矩形上的线性或径向渐变）、`DrawShadow`（盒的阴影；背景不透明时也绘制在盒下方）、`PushOpacity { opacity }` 以及 `PopOpacity`。裁剪与不透明度分组始终成对且正确嵌套。编码前，`encode_display_list` 先遍历一次列表为不透明度分组制定计划：层只覆盖其内容在周围裁剪内实际可见的部分，按整设备像素取整；没有可见内容的分组不编码。剔除所用的阴影边界包含模糊范围，即超出偏移后盒 `1.5 × blur`。在 GPU 路径上，`PushClip` 通过 Vello 的 `push_clip_layer` 编码（始终与 `PopClip` / `pop_layer` 成对平衡；裁剪区域为空时推入退化矩形以保持层级平衡）。

### 主题

主题在不重建组件实例的前提下提供响应式视觉令牌（[RFC 0008](rfcs/0008-theme-tokens.md)）：

- **程序数据。** 声明的主题（`theme` / `pub theme`）经校验后降级到 `ExecutableProgram::themes`，每个主题持有一份完整的 `ThemeValues` 表（未书写的令牌继承 `ThemeValues::BUILTIN`）。编译器在整张可达模块图上按源码书写的 `f64` 值检查每处数值令牌引用在内置主题和全部已声明主题中是否都在属性范围内，避免运行时切换主题触发越界值。
- **活跃主题继承。** 每个 `LiveComponent` 世代维护从 `ThemeIdentity`（定义文件与名称）到 `ThemeValues` 的映射。声明了 `theme = expr` 成员的组件会在自身作用域内创建一个静态依赖 memo；实例的 `theme_source` 指向自身的主题 memo，否则继承其 `rendering_parent` 的 `theme_source`（在创建时固定；插槽内容继承渲染出口所属实例的主题；未声明主题成员的根实例使用内置主题）。
- **构帧期解析。** `FrameBuilder` 在单帧内按 `InstanceId` 缓存每个渲染实例的活跃主题，通过 `resolve_node_style` 解析 `NodeStyle` 中的所有令牌引用，并从该活跃主题供给未显式设置的默认值（`gap`、`button_padding`、`font_size`、`text`、`button_radius`、按钮常态/悬停/按压背景色、`TextInput` 的 `surface`/`border`/`muted` 占位符以及 `accent` 焦点环）。
- **窗口背景色。** `PreparedFrame` 携带根实例解析得到的 `window_bg` 颜色与活跃主题标识，`FrameCoordinator` 将该背景色传给 `RedrawHost::present_frame`，由 `weft-host` 用根活跃主题的 `window_bg` 清屏。
- **热重载迁移。** 在 `MigrationContext::extract_instance_state` 中，`theme` 类型的 `state` 字段仅当候选程序仍声明了同一定义文件与名称的主题时才保留迁移，否则重置为初始化表达式。若宿主写入过 `theme` 类型的根 `prop` 而候选程序不再声明该主题，则拒绝该重载候选（[RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md)）。

样式系统和热重载实现均已通过 Windows、Ubuntu、macOS 和 Rust 1.89 MSRV CI。双文件计数器、三文件清单示例及其编辑出错后的恢复路径另有 Windows x64 原生 GPU 验证。[M2a CI](https://github.com/wzyxdwll/weft/actions/runs/46645702839) · [M2b CI](https://github.com/wzyxdwll/weft/actions/runs/46647043561)

### 组件实例与构帧

`LiveComponent` 承载一个程序世代：单个共享的 `weft-runtime::Runtime`、按世代预先求值的记录与上下文默认值、世代级保留值预算，以及一个存放存活 `Instance` 的 `InstanceTable` arena；每个实例由带世代编号的 `InstanceId` 句柄寻址（槽位下标加单调递增创建编号，销毁后复用空闲槽位）。

- **实例、渲染父实例、词法所有者与身份。** 每个 `Instance` 拥有挂在其 `rendering_parent` 作用域下的响应式 `ScopeId`，同时记录 `rendering_parent`（外层组件实例；对默认、具名及转发插槽内容而言，则是渲染该内容之出口所属的实例）与词法 `owner`（源码包含该调用的实例及对应 `call_node`），并保存其字段信号/memo、外层循环绑定信号、回调绑定（指向作者实例、动作标识及可选循环绑定持有者）以及供子实例读取的 `ProviderTable`。每个实例拥有与程序世代无关的 `InstanceIdentity`：根实例由规范入口路径与根组件名标识；其余每个子实例在 `rendering_parent` 的身份之后追加一条 `InstanceStep`，包含 `CallSite`（词法所有者定义文件与名称、被调组件定义文件与名称、该调用在所有者对同一被调组件的所有调用中按源码顺序从零开始的序号）以及从外到内包裹该调用的 `for` 循环键。
- **暂存构帧。** `prepare_frame_with_migration` 先开启一次 `Preparation`，记录本次构帧新建的暂存实例 `provisional`、被触达的实例集合 `reached`（初始含根实例）、渲染后序 `postorder`（先子后父，兄弟按渲染顺序）以及被修改的存活循环绑定旧值 `saved_bindings`。`FrameBuilder::build` 以迭代方式遍历视图，通过 `ensure_child_instance` 协调子实例，并直接拼接组件片段、`if`/`else`、`for` 循环和插槽而不增加布局节点。新暂存的保留值（循环键、组件循环绑定、命中表与焦点顺序捕获的循环绑定，以及每个 `ScrollView` 出现的循环键）与上一已提交帧同时计费，共享分配只计费一次。构帧在执行有界工作之前检查各项上限：单次构帧 100,000 次循环迭代（`MAX_LOOP_ITERATIONS_PER_FRAME`）、20,000 个渲染内置元素（`MAX_RENDERED_ELEMENTS`）、256 层渲染元素嵌套深度（`MAX_RENDERED_ELEMENT_DEPTH`）、10,000 个存活实例（`MAX_INSTANCES_PER_GENERATION`）、256 层实例嵌套深度（`MAX_INSTANCE_DEPTH`）以及单帧 512 KiB 文本（`DEFAULT_MAX_FRAME_TEXT_BYTES`，涵盖 `Text`、`Button` 与规范化后的 `TextInput` 显示行）。绘制阶段同时暂存焦点丢失、编辑文本刷新与组合取消、水平文本偏移调整、钳制后的滚动偏移、滚入视口调整以及裁剪后的 IME 光标区域。布局树深度超过 32 层时，`weft-layout::compute_layout` 在 8 MiB 栈大小的作用域工作线程中执行 Taffy 递归排版。构帧任意阶段失败都会立即调用 `abandon_preparation`。
- **提交与放弃。** `FrameCoordinator::finish_present` 仅在收到 `FrameStatus::Rendered` 时提交：发布候选的裁剪命中目标、焦点顺序、滚动视图与偏移、暂存的焦点/编辑/组合/IME 光标区域状态（若为热重载，则先安装替换的 `LiveComponent`，并清除焦点、编辑状态、滚动偏移与待执行的滚入视口请求），再调用 `commit_preparation`。`commit_preparation` 从上一已提交树 `submitted_postorder` 中筛出未被触达的实例，在所有待移除实例保持存活的前提下按上一后序运行它们的 `on_unmount` 钩子，随后通过 `dispose_instances` 按先子后父销毁被移除实例及其响应式作用域，用新后序替换 `submitted_postorder`，最后按新后序运行新增实例的 `on_mount` 钩子。每个钩子都在各自独立的响应式批处理中运行；钩子错误会被报告且不阻断后续钩子，钩子调用已绑定的根回调会将宿主事件入队并在当次提交的全部钩子完成后投递；若任一钩子执行了状态赋值（`CommitReport::wrote_state`），`finish_present` 会自动请求重绘，无需等待用户输入。在 `Occluded`、`Skipped`、`NeedsRedraw` 或呈现错误时，`abandon_candidate` 丢弃候选显示列表与暂存交互状态并调用 `abandon_preparation`：按创建逆序销毁暂存实例（不运行钩子），按逆序从 `saved_bindings` 恢复已修改的存活循环绑定，并释放暂存保留费用，上一已提交帧继续响应输入。`weft snapshot` 从不提交构帧，因此不运行任何钩子。
- **输入路径：键盘、IME、滚轮与宿主桥接。** `weft-engine` 独立拥有全部交互语义，不引入 `winit` 或 `parley` 类型（[RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md)、[RFC 0011](rfcs/0011-focus-keyboard-textinput-scrollview.md)）：
  - `FrameCoordinator` 维护焦点（绘制顺序中的出现标识）、`TextInput` 编辑状态（编辑文本、标量光标、IME 组合、水平文本偏移）、IME 取消排空状态、已提交的 `ScrollView` 视口/范围/偏移，以及待执行的滚入视口请求；它处理翻译后的 `KeyPress`、`ImeEvent`、指针与 `WheelDelta` 事件，经由 `TextQuery` 查询宿主，并向宿主报告期望的 IME 启用状态、结束组合请求、IME 光标区域及 `PointerCursor`。
  - `weft-host`（`Program`、`App`、`AppHandle`、`Context`）管理 winit 窗口与事件循环，翻译 `ModifiersChanged`、`KeyboardInput`、`Ime`、指针与 `MouseWheel` 事件并通过无窗口的 `HostCore` 分发，在状态变化时调用 `set_ime_allowed`、`set_ime_cursor_area` 与 `set_cursor`，仅在开启 `exit_on_escape` 且引擎未消费 Escape 时关闭窗口，并通过 Parley 的 `TextEngine` 回答 `TextQuery`。
  - `weft-host` 同时拥有有界线程安全写入/补丁队列（`AppHandle::set_prop`/`patch`、`Context::set_prop`/`patch`），通过 winit 事件循环代理唤醒事件循环，并在帧间于单个响应式批处理内按入队顺序应用待处理写入。已绑定的根回调在 `weft-engine` 中将 `HostEvent` 入队，`HostCore` 在每次外层动作或帧提交钩子阶段结束后于 UI 线程先投递事件，再将非致命错误交给 `App::on_error`（返回 `ErrorFlow::Continue` / `Stop`，或使用默认标准错误输出）。
- **上下文。** 每条 `provide` 成员编译为提供者实例作用域中的静态依赖 memo。每个实例保存一份面向其渲染子实例的 `ProviderTable`（`Rc<HashMap<ContextId, SignalCell>>`）：当组件未声明任何 `provide` 时，直接克隆渲染父实例的 `Rc` 而不复制映射表；否则克隆父映射表并写入自身的 `provide` memo。每条 `inject` 字段在 `create_instance` 中从 `parent_providers` 解析一次（不包含实例自身提供的上下文），找不到时回退到世代预求值的 `ContextDefaults` 信号，直接别名引用提供者 memo，无需遍历祖先链。
- **按身份热重载。** 在 `migrate_and_prepare` 中，`MigrationContext` 按 `InstanceIdentity`、字段名、`state` 种类和规范类型描述符（`TypeTable::descriptor`）从旧世代提取兼容的 `state` 字段（对 `theme` 类型状态还会检查候选程序是否仍声明同一定义文件与名称的主题），并经由单个共享 `Rebound` 表将保留分配重新计入候选世代预算，从而保留跨实例的分配共享。宿主写入过的根 `prop` 和已绑定的根回调在类型完全一致时一并延续（即使根组件改名）；类型或绑定不兼容时会拒绝该候选（[RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md)）。父实例的状态会在求值其视图之前完成迁移，使决定子实例集合的条件、列表与键读取迁移后的状态。需要保留状态时，`record_prior_mounted_from` 会记录旧世代上一已提交树的身份集合，确保候选提交时存活身份跳过 `on_mount` 而新增身份正常挂载。提交时，`finish_present` 用候选世代替换 `self.component`，清除焦点、编辑状态、滚动偏移与待执行的滚入视口请求，并丢弃旧世代而不对被移除的身份运行 `on_unmount`，符合 [RFC 0007](rfcs/0007-components-and-control-flow.md) 与 [RFC 0011](rfcs/0011-focus-keyboard-textinput-scrollview.md)。

### 开发期热重载

开发期监听器位于 `weft-host`（`App::watch_sources()`，供 `weft dev` 及嵌入宿主使用），以 `Program::load` 记录的读取文件集合为起点。后台线程比较入口、已解析的导入路径、编译器限额内读取的文件内容及 I/O 结果；发现变更后，它使用与 `check` 相同的解析器重新编译，通过只保留最新结果的队列唤醒窗口线程。只要当前源码仍引用某个缺失文件，创建该文件就能触发重试。

窗口线程通过 `weft-engine` 的 `FrameCoordinator` 按实例身份以兼容状态的当前值（加上延续的宿主根 `prop` 与回调绑定）构建新的程序世代，并在 GPU 帧提交成功时让新世代、命中区域、重置后的焦点/编辑/滚动状态及新增身份的挂载钩子一起生效。跳过帧提交后会放弃候选并带着最新状态重试。候选版本的第一帧按新布局和 DPI 对物理指针做命中测试。如果排版期间收到了更新的修订，交给渲染器前会丢弃过时的候选帧。如果候选版本失败，终端报告诊断，原有世代继续处理输入。详见 [RFC 0003](rfcs/0003-hot-reload-state-identity.md)、[RFC 0007](rfcs/0007-components-and-control-flow.md)、[RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md) 与 [RFC 0011](rfcs/0011-focus-keyboard-textinput-scrollview.md)。

### 帧耗时记录

一个已提交帧分为八个阶段（[RFC 0013](rfcs/0013-frame-timing-and-headless-scripts.md)）：

| 阶段 | 上报方 | 覆盖范围 |
| --- | --- | --- |
| `prepare` | `weft-engine` | 重载迁移、求值、实例树与元素树 |
| `layout` | `weft-engine` | Flexbox 计算 |
| `measure` | 宿主 | 全部文本测量与文本查询，从其打断的阶段中扣除 |
| `paint` | `weft-engine` | 从布局结束到绘制列表完成的全部工作，包括悬停查找、命中表与焦点顺序 |
| `acquire` | `weft-render` | 重新配置表面并获取其纹理 |
| `encode` | `weft-render` | 把绘制列表转为 Vello 场景，包括按绘制宽度断行，以及对不在文本缓存中的文本进行整形。位于当前裁剪区域之外的指令（例如滚出 `ScrollView` 的行）以及没有可见内容的不透明度分组不会编码，但仍保留在绘制列表中 |
| `submit` | `weft-render` | 渲染到纹理、blit 与队列提交 |
| `present` | `weft-render` | 呈现纹理 |

- **谁读时钟。** 引擎与渲染器只告知宿主某个阶段开始（`RedrawHost::stage_started`，以及渲染器的可选观察者）。记录耗时所读的唯一时钟归宿主所有：窗口下是 `weft-host`，无窗口时是 `weft play` 的运行器。没有读取方（即没有 `App::on_frame` 或 `--frame-stats`）时，耗时记录不读任何时钟。
- **记录。** 每个已提交帧产生一条记录；跳过、被遮挡、重试或失败的尝试不产生记录。重载候选失败时，同一次重绘会重新构帧当前程序，失败的尝试只计入 `total`。`total` 从重绘开始到呈现结束，因此可能大于各阶段之和。`interval` 是两个已提交帧开始时刻之间的时间，首帧没有；窗口按需重绘，因此它不是帧率。
- **仅为 CPU 时间。** 所有时间都是窗口线程上的 CPU 时间。`submit` 在命令入队时结束，不测量 GPU 时间。
- **读取方。** `weft-host` 提供 `App::on_frame`、`FrameTiming` 与 `FrameStats`（按最近序位计算分位数），与该 crate 其余部分一样属于实验性接口。尚未实现：`gpu` 阶段。

### 机器可读调试输出

`weft check FILE --format json` 和 `weft snapshot FILE` 在参数有效时向标准输出写入一份 UTF-8 JSON 文档，包含 `schema_version: 1` 和 `ok`（M3c 保持模式版本 1 不变：未新增、重命名或移除任何键；[RFC 0014](rfcs/0014-static-visual-effects.md) 在同一版本下只新增快照键以及渐变的对象形式）。成功退出码为 0，分析、入口 I/O 或构帧失败的退出码为 1。用法和输出流错误写入标准错误。字体排版库也可能在此输出提示，例如某种文字缺少分词数据时。调用方从标准输出解析 JSON，用退出码判断运行结果。

- 诊断报告包含 `files` 和 `diagnostics` 两个数组。每条诊断给出稳定的 `code`、严重性 `severity`、消息 `message`、从零开始的 `file` 索引和半开 UTF-8 字节区间 `span`（含 `start` 和 `end`）。例如导入私有样式的诊断码为 `module.private`。检查成功时两个数组均为空。无法定位源码的错误（如 `io.entry`）返回空区间 `null`。分析中的路径相对项目根目录，使用正斜杠分隔。入口 I/O 错误保留请求的路径。
- 快照使用入口文件的第一个组件及其初始状态，不运行任何生命周期钩子；所有滚动偏移均为 `0` 且无任何焦点。默认视口为 560 × 380 逻辑像素。紧随 `viewport` 之后，每份成功快照都包含 `"window": {"background": COLOR, "theme": THEME}`，其中内置主题表示为 `null`，已声明主题表示为 `{"file": PATH, "name": NAME}`。省略选择器时，`nodes` 按前序列出已渲染元素树的路径、标签（`Column`、`Row`、`Text`、`Button`、`TextInput`、`ScrollView`）和求值后的文字/值（`TextInput` 的 `text` 为其求值后的值，包含 `ScrollView` 在内的容器元素为 `null`）；路径按从零开始的子节点序号索引该渲染树，组件、`if`/`for` 控制流和插槽不增加路径步长。传入 `--node 'view[0].3.2'` 时，命令先构造帧再在已构造的帧中解析路径，`node` 返回选中元素、所属文件 `file`、所属组件 `component`、源码区间 `span`、求值后的文字 `text`、活跃主题 `theme`（紧随 `text` 之后）、盒矩形、解析后的样式和绘制颜色。若路径不存在于已构造的帧中则返回 `snapshot.node`；若无法构造帧，则优先返回 `snapshot.frame`。`Button` 与 `TextInput` 均有 `hit_rect`（除非被外层滚动视图或带 `clip` 的元素裁剪为空；其余元素为 `null`）；位于一个或多个 `ScrollView` 或带 `clip` 的元素内时，`hit_rect` 为命中矩形与这些视口和边框盒按普通矩形求交的结果，交集为空时为 `null`（仅被圆角裁掉的矩形在快照中仍为非空，但指针点击不会命中）。颜色采用小写 `#rrggbbaa`。自动尺寸和未指定的背景、边框用 `null` 表示；`style` 报告在节点活跃主题下解析后的令牌值、生效圆角 `radius`（含未样式化按钮与输入框的 `button_radius` 默认值）、生效 `grow` 与 `shrink`（未设时为 `0` 和 `1`）、`size`/`weight`/`color`（适用于 `Text`、`Button` 与 `TextInput`），以及 `min_width`、`max_width`、`min_height` 和 `max_height`（未设时为 `null`）；`ScrollView` 的样式报告方式与 `Column` 相同。`style` 以 `opacity`（数值，未设时为 `1`）、`clip`（`Column` 与 `Row` 为布尔值，其余为 `null`）和 `shadow`（`{"x":0,"y":8,"blur":24,"color":"#00000066"}`，没有样式设置时为 `null`；alpha 为 0 的阴影按原样报告）结尾。当 `style.bg`、`style.hover_bg`、`paint.background` 或 `paint.hover_background` 是渐变时，其值为对象而非颜色字符串：`{"kind":"linear","angle":180,"colors":["#1e293bff","#0f172aff"]}` 或 `{"kind":"radial","colors":[...]}`。`paint` 给出应用活跃主题默认值后的常态和悬停填充（`TextInput` 的 `paint.hover_background` 为 `null`）。
- 对选中节点传入 `--explain PROPERTY` 会从该元素所属模块报告最后生效的写入位置，包括文件 `file`、字节区间 `span` 和类别 `kind`（`argument`、`modifier` 或 `definition`），样式块中的写入还携带定义名，并附带 `"token"` 字段指明供给该值的主题令牌（无论来自显式令牌引用还是活跃主题默认值，包含 `TextInput` 的默认令牌，例如 `bg` 的 `"surface"`、`border` 的 `{"width":null,"color":"border"}`、`radius` 的 `"button_radius"` 以及内边距的 `"button_padding"`；当显式 `border` 任一部分引用令牌时为 `{"width": ..., "color": ...}`；对于未写入 `hover_bg` 的 `Button`，若 `bg` 为令牌引用则给出该令牌名、若 `bg` 为字面量则为 `null`、若两者均未设置则为 `"button_hover_bg"`；字面量或无默认令牌的属性为 `null`）。对于带有条件 `.use(...)` 的元素，报告的是所捕获帧中实际生效的写入位置，因此由选中样式设置的属性会指明该样式的定义。隐式默认值的来源为 `null`。线性渐变的 `token` 为 `{"angle":TOKEN,"colors":[TOKEN, ...]}`，径向渐变为 `{"colors":[TOKEN, ...]}`，阴影为 `{"x":TOKEN,"y":TOKEN,"blur":TOKEN,"color":TOKEN}`，其中每个 `TOKEN` 是名称或 `null`；完全未使用令牌时整个 `token` 为 `null`。两轴内边距分别用 `padding_x` 和 `padding_y` 查询。其余可查属性为 `width`、`height`、`bg`、`hover_bg`、`radius`、`border`、`size`、`weight`（也可用 `bold`）、`color`、`grow`、`shrink`、`min_width`、`max_width`、`min_height`、`max_height`、`opacity`、`clip` 及 `shadow`。编译器在同一次有界模块加载中为每个可达模块中的每个内置元素记录该属性的写入来源；对于条件 `.use(...)`，它记录各候选写入来源，快照按该帧的选择从中确定一个。
- 快照使用 `weft-engine` 的构帧流程（带宽度感知文本测量与主题解析的单遍 Taffy 布局）以及宿主的 Parley `TextEngine`。该命令不打开窗口也不申请 GPU 设备，但 `TextEngine` 依赖 `weft-render` 的 `gpu` feature，因此构建 `weft-cli` 仍会编译 GPU 依赖栈。比较多次快照的几何时应使用相同的视口和系统字体。
- `weft ir` 以确定性文本格式打印已校验的 `ExecutableProgram`，包含 `option<T>` 类型、可选值表达式（`none`、`some(...)`、`option_is_some(...)`、`option_is_none(...)`、`option_unwrap_or(...)`）、条件表达式（`(if COND { VALUE } else if COND { VALUE } else { VALUE }):T@...`）、模式分支（`branch some(lN name: T @...) = ...`）、弹性样式槽位（`grow`、`shrink`、`min_width`、`max_width`、`min_height`、`max_height`）、主题形式（`theme tN [pub] NAME file=... @...` 及每条 `token NAME = VALUE @...`、`theme` 字段/上下文类型、主题值 `tN:theme@...`、组件 `theme = EXPR @...` 行以及如 `bg=theme.surface` 的样式值）、条件 `.use(...)` 修饰符（在元素的 `style={...}` 之后打印 ` use=(if COND {SLOTS} else if COND {SLOTS} [else {SLOTS}])`，其后若还有无条件修饰符则再打印一段 ` style={...}`）、`TextInput` 节点（`node nN PATH TextInput @a..b value=EXPR [placeholder=EXPR] [on_change=aN] [on_submit=aN] style={...} [bindings=[...]]`，`bind:` 以已降级形式打印）`ScrollView` 节点（打印格式与 `Column` 相同），以及样式槽位中的视觉效果（`bg=linear(180, #1e293bff, theme.accent)`、`hover_bg=radial(...)`、`opacity=0.5`、`clip=true`、`shadow=(0, 8, 24, #00000066)`）。
- 不带 `--format json` 的 `weft check` 输出 `<path>:<line>:<col>: error[<code>]: <message>`，详见[诊断](language.zh-CN.md#十一诊断)。
- `weft run --frame-stats` 与 `weft dev --frame-stats` 在窗口无错误关闭时打印占一行的一个对象：`schema_version: 1`、`"kind": "frame_stats"`、`"source": "window"`、`frames`（全部已提交帧数）、`window`（分位数所覆盖的最近帧数，最多 4,096）、`"unit": "us"`、`stages` 与 `total`。`stages` 把每个测得的阶段名映射到 `{"p50", "p95", "p99", "max"}`，单位为整数微秒，向下取整；`total` 有同样的四个键。没有任何已提交帧时，`stages` 为 `{}` 且 `total` 为 `null`。`weft dev` 中已提交的重载不会清零这些数值。所有时间都是窗口线程上的 CPU 时间，不测量 GPU 时间。
- `weft play FILE SCRIPT` 写出占一行的一个对象，成功时退出码为 0，失败时为 1。成功输出为 `{"schema_version":1,"kind":"play","ok":true,"steps":N,"frames":N}`，其中 `steps` 是已执行的步骤数（含 `--repeat N` 的重复），`frames` 是已提交帧数。对计数器及其脚本，输出为 `{"schema_version":1,"kind":"play","ok":true,"steps":10,"frames":7}`。带 `--frame-stats` 时，成功的运行增加键 `frame_stats`，该对象含 `source`（`"headless"`）、`frames`、`window`、`unit`、`stages`（仅 `prepare`、`layout`、`measure` 与 `paint`）和 `total`，其 `total` 到 `paint` 结束。
- 失败的运行给出 `"ok":false` 以及 `line`、`code` 和 `message`。`line` 是从 1 起的脚本行号；没有对应行时为 `null`：`play.io`、脚本过大或步骤过多，以及第一个步骤之前的失败。错误码为 `play.io`（脚本无法读取或不是 UTF-8）、`play.syntax`（某行不是一个步骤；脚本是不带 BOM 的 UTF-8）、`play.node`（指针或滚轮目标不存在、没有可见部分，或其中心被外层 `ScrollView` 或 `clip` 的圆角裁掉；节点的可见部分是其矩形在窗口以及所有外层 `ScrollView` 与 `clip` 内的部分，与不透明度无关）、`play.expect`（`expect` 不成立，包括在未报告运行时错误的步骤之后使用 `expect error`）、`play.runtime`（下一步没有用匹配的 `expect error` 应答的运行时错误，行号为出错步骤所在行；文字不匹配的 `expect error` 即属此类）和 `play.limit`（脚本超过 1 MiB、重复后超过 10,000 个步骤，或单个步骤超过 100 帧）。无法读取或含有错误的 `.wf` 文件打印 `weft snapshot` 的诊断报告；不含组件的文件打印带错误码 `play.component` 的报告。

### 当前已知限制
- **执行路径**。`weft-engine` 执行编译器产出的已校验程序，动态求值带类型表达式与事件动作，尚未进行提前（AOT）编译。
- **绘制层全量重建**：数据层（`weft-runtime`）已具备带作用域的细粒度依赖通知，但每次重绘仍会重建当前实例树的 `TaffyTree` 与 `DisplayList`。
- **命中区提交语义**：交互控件（`Button` 与 `TextInput`）的命中区、焦点/编辑/滚动状态、实例成员关系与生命周期钩子在 `FrameStatus::Rendered` 时原子提交，保证与**最后成功提交到交换链的帧**一致；原生 `wgpu::Queue::present` 在设备保持健康时会丢弃呈现阶段返回的 `Outdated`/`Lost` 状态，因此一致性保证限定于“最后提交的帧”，而非合成器最终上屏确认。
- **当前支持元素**：目前共实现六个内置元素——`Column`、`Row`、`Text`、`Button`、`TextInput` 和 `ScrollView`。`weft_compiler::BUILTIN_ELEMENTS` 定义这六个元素，`SUPPORTED_ELEMENTS` 列出其名称。
- **无头快照与脚本仍需编译 GPU 栈**：`weft snapshot` 与 `weft play` 通过 `weft-engine` 构帧并借助 `weft-render` 的 `TextEngine` 测量文本，而 `TextEngine` 依赖 `gpu` feature，因此尽管它们不打开窗口也不申请 GPU 设备，构建 CLI 仍会编译 GPU 依赖栈；将文本测量从 `gpu` 拆出尚未排期。
- **按内容决定宽度的 `Row`**：当未设置 `width` 的 `Row` 仅从父级获得可用空间提示（例如作为视图根节点或非拉伸 `Column` 的子项）时，它保持各子项基础尺寸、间距与内边距之和（不小于自身的 `min_width`），除非通过自身 `width`/`max_width`、父级 `align: stretch` 或在外层 `Row` 中参与弹性分配获得有界宽度，否则其子项不会收缩（[RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)）。
- **小于 1 的弹性系数与间距**：当一行内的 `grow` 或 `shrink` 系数之和小于 1 时，Taffy 0.16 会从按比例分配的空间中再扣除一次整行总间距，因此在存在非零 `gap` 时结果与 CSS 不同（[RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)）。
- **标签 `max_width` 影响基础尺寸**：标签自身的 `max_width` 同时约束其固有尺寸贡献，因此在 `Row` 中由内容决定的基础尺寸不超过 `max_width`（除非其 `min_width` 或水平内边距更大），与 CSS 仅限制假设尺寸的行为不同（[RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)）。
- **固定主题令牌集与组件级主题**：主题采用固定的 15 项令牌词表（尚不支持自定义令牌或主题继承），且仅能通过组件的 `theme = expr` 成员附加到组件子树，不能附加到单个元素（[RFC 0008](rfcs/0008-theme-tokens.md)）。
- **模块解析竞态**：`FileResolver` 在按路径名打开目标之前基于路径名检查根目录范围和常规文件属性，详见[假设与已知缺口](threat-model.zh-CN.md#六假设与已知缺口)。

---

## 二、目标演进架构（M4–M13）

1. **视觉管线、富文本编辑与桌面原生集成（M4–M5）**：M3a–M3c 已实现组件组合、插槽、上下文、生命周期钩子、`option<T>`、带宽度感知文本测量的弹性布局、响应式主题、焦点与线性 Tab 导航、支持行内 IME preedit/commit 的受控单行 `TextInput`、垂直 `ScrollView`，以及带宿主事件和异步写入的实验性 `weft-host` 嵌入 API。M4 规划视觉特效、媒体/SVG 资源、`Canvas`、动画与早期帧耗时采集；M5 规划事件传播、焦点树与快捷键、富文本编辑（选区、剪贴板、撤销/重做、多行编辑、字素簇与完整双向文本编辑）、覆盖预编辑区间的原生 IME 候选框定位、平滑滚动/滚动条以及原生操作系统集成。
2. **双阶段执行模式**：
   - **开发期（`weft dev`）**：计划以增量保留式 UI 树降低每次重绘的布局和绘制开销。
   - **发布期（M11 AOT）**：将 `.wf` 编译为强类型 Rust 代码，消除解释器运行时开销。
3. **增量 IDE 引擎（M10）**：无损容错 CST（`rowan`）+ 按需增量查询（`salsa`）+ `tower-lsp` stdio 协议层。
4. **全端 GPU 与平台层**：基于 `wgpu + vello + parley` 覆盖 Windows / macOS / Linux / Android / iOS / WebGPU，配合 `accesskit` 无障碍与原生 IME/窗口桥接。
