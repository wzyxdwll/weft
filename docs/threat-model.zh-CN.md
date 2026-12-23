# 资源预算与威胁模型

[English](threat-model.md) | **简体中文**

本文档描述当前已实现的资源预算与防护机制（M0–M3c 以及 M4 的前三个工作包），不构成安全保证。疑似安全问题请通过 [SECURITY.md](../SECURITY.md) 报告。

## 一、范围

本文档涵盖 `weft check`、`weft ast`、`weft ir`、`weft snapshot`、`weft play`、`weft run` 和 `weft dev` 命令行工具、`weft-lsp` 分析宿主调用的编译器分析路径、无窗口的 `weft-engine` crate，以及实验性的 `weft-host` 嵌入 crate。

尚未实现的功能不在本文档范围内：LSP 传输层（规划于 M10）、媒体与矢量资源解码器（规划于 M4）、跨语言 FFI（规划于 M11）、AOT 原生代码生成（规划于 M11）以及网络访问（尚未排期）。

资源预算面向四个使用场景：

- 在本地打开下载的 `.wf` 示例；
- 在 CI 任务中对不受信任的拉取请求运行 `weft snapshot` 或 `weft play`；
- 在 `weft dev` 会话中热重载已修改的源码；
- 通过 `weft-host` 将 `.wf` 界面嵌入 Rust 宿主应用。

## 二、输入与信任

| 输入 | 来源 | 信任级别 |
| --- | --- | --- |
| 入口路径参数 | 命令行调用方、嵌入宿主或编辑器宿主 | 受信任，用于选定项目根目录 |
| 从入口可达的 `.wf` 文件 | 本地文件系统或调用方提供的 `SourceResolver` | 不可信内容，受语法、模块、类型、样式、值、字符串、实例、动作、事件与帧预算约束 |
| 内存编辑器缓冲区 | `analyze_source` 或 `MemoryResolver` 调用方（包括 `weft-lsp`） | 不可信内容；`analyze_source` 与 `MemoryResolver` 不访问文件系统，项目分析继承调用方解析器的信任假设 |
| 命令行选项（`--viewport`、`--node`、`--explain`、`--format`、`--repeat`、`--frame-stats`） | 命令行调用方 | 不可信参数语法，执行前校验，用法错误以退出码 1 拒绝 |
| `weft play` 脚本 | 命令行指定的本地文件 | 不可信内容；受脚本大小、步骤数与单步帧数预算约束，且只能通过引擎的输入方法驱动程序 |
| 嵌入 Rust 宿主（`weft-host` 初始 `prop`、写入、补丁、事件/错误处理器） | Rust 宿主应用 | 受信任的 Rust 代码；其传入的值与补丁仍按程序声明的类型与上限校验，且会捕获展开的处理器 panic（`panic = "abort"` 时除外） |
| 键盘文本与 IME 预编辑/提交 | 本地平台窗口系统 / IME（`winit`） | 本地平台输入（受信任的窗口系统）。引擎约束的是它据此构造、保留与显示的内容（编辑提议、保留的预编辑、按压查询与帧文本上限），不包括平台自身的事件缓冲区，也不包括转换与过滤这些事件的开销 |
| 鼠标滚轮输入 | 本地平台窗口系统（`winit`） | 本地平台输入（受信任的窗口系统）。水平增量以及为零或非有限的垂直增量会被忽略，滚动被钳制在最近一次已提交帧的范围内 |
| 平台组件（系统字体、Parley 与 ICU4X 数据、GPU 驱动、窗口系统） | 宿主操作系统与运行环境 | 受信任 |

## 三、.wf 代码能做什么

当前实现的 `.wf` 程序可以：

- 声明样式、主题、记录、上下文与组件，并跨文件导入公开（`pub`）样式、主题、记录、上下文与组件；
- 使用静态样式属性、主题令牌引用（`theme.TOKEN`）以及六项弹性布局属性（`grow`、`shrink`、`min_width`、`max_width`、`min_height`、`max_height`）设置元素样式，并通过 `theme = expr` 选择组件的响应式主题，并用条件 `.use(...)` 在命名样式间选择；
- 执行 `int` 和 `float` 算术运算以及比较、逻辑和一元表达式，以及条件表达式（结果可为除回调外的任何类型）；
- 构造、读取和复制更新记录（`.with(...)`）、不可变列表（`len`、`append`、`remove_at`、`set_at`）以及 `option<T>` 可选值（`none`、`some(x)`、`is_some`、`is_none`、`unwrap_or`）；
- 基于可显示的组件字段、回调参数、循环变量与可选值模式绑定构造字符串模板；
- 渲染 `Column`、`Row`、`Text`、`Button`、受控单行 `TextInput`（含 `bind:` 语法糖、`placeholder`、`on_change` 与 `on_submit`）和垂直 `ScrollView`，并响应焦点、键盘激活、文本/IME 编辑与鼠标滚轮滚动；
- 使用响应式 `prop`、带类型回调以及默认/具名/转发 `slot` 调用组件，渲染条件（`if`/`else`，含 `if some(x) = expr` 模式分支）与带键循环（`for`）视图，并通过 `context`（`provide`/`inject`）沿渲染子树向下共享响应式值；
- 在 `on_click`、`on_change`、`on_submit` 动作块、回调块以及 `on_mount`/`on_unmount` 生命周期钩子中为组件 `state` 字段赋值并调用回调（生命周期钩子在实例挂载或卸载时于帧提交后运行，无需用户输入）；调用经由 `weft-host` 由嵌入宿主绑定的根回调 `prop` 会入队一条在 UI 线程投递的宿主事件，未绑定的回调仍不执行操作。

当前实现的 `.wf` 程序无法访问网络、操作系统进程、时钟、环境变量或 FFI（任何外部 I/O 均由受信任的 Rust 嵌入宿主显式执行）。它唯一的文件系统访问途径是 `import` 声明，且只能指定带有小写 `.wf` 扩展名、规范路径位于项目根目录下的文件。

## 四、当前已实现的防护

- **有界解析、类型检查与模块加载。** 解析器限制嵌套与表达式深度（`syntax.depth`）；类型检查器将列表、可选值与记录相互嵌套限制在 32 层（`type.depth`），并拒绝递归记录类型（包括经由 `option<T>` 的递归）与默认值构造环（`type.recursive`）；模块加载器限制单个可接受文件字节数、单次分析读取总字节数、不同模块标识数、单条依赖路径文件数、处理的导入子句数以及单个导入路径字节数。超出上限会产出诊断或入口 I/O 错误，避免无界读取或递归。
- **根目录限制与可移植导入路径。** `FileResolver` 将模块加载锚定在入口文件规范化目标所在的目录，要求导入路径具备小写 `.wf` 扩展名，并检查每个规范化后的目标路径仍处于该根目录内。导入路径必须为相对且可移植的路径：禁止盘符、UNC 与绝对路径，禁止控制字符、Windows 保留标点、设备名，以及以点号或空格结尾的普通路径段；`.` 与空路径段会被忽略，`..` 不能越出根目录。这些检查在最终打开文件之前基于路径名执行，受第六节所述路径名竞态前提约束。
- **UTF-8 与常规文件检查。** 入口文件和导入依赖都必须是常规 UTF-8 文件。无效 UTF-8 内容和部分读取同样计入单次分析的总字节预算。
- **经校验的可执行程序边界。** `weft-compiler` 仅在整个可达模块图零诊断时才构造 `ExecutableProgram`。`weft ir`、`weft run`、`weft dev`、`weft snapshot`、`weft play` 和 `Program::load` 会拒绝存在诊断的模块图。
- **带显式错误的确定性算术。** 整数运算与一元取负在 `i64` 边界饱和，除法向零截断。整数或浮点数除以零以及非有限浮点结果均返回显式错误，不会静默回绕或传播 `NaN` 与无穷大。
- **值、字符串、实例、动作、输入与帧预算。** 样式尺寸、内边距、圆角、边框宽度、弹性系数与尺寸边界（`grow`、`shrink`、`min_*`、`max_*`）、字号、`opacity`、渐变角度、阴影偏移与模糊以及主题令牌声明与引用均有范围检查。`weft-engine` 将单个列表限制在 65,536 个元素，单个值在所有嵌套层级上的列表元素、记录字段与 `some` 值总数限制在 65,536，单个世代的各实例与存储的记录和上下文默认值合计保留的列表元素、记录字段与 `some` 值总数限制在 1,048,576，单个求值后的字符串字面量或模板限制在 1 MiB，保留字符串限制在单个组件实例 4 MiB 与单个世代所有实例及存储的默认值合计 16 MiB，存活组件实例限制在 10,000 个且嵌套深度限制在 256 层，回调调用深度限制在 64 层且单次外层动作或钩子中的调用次数限制在 65,536 次，`TextInput` 编辑提议限制在 1 MiB（复制前排除 `Cc` 控制字符检查），IME 预编辑文本限制在 64 KiB，指针按压光标定位查询限制在 512 KiB 编辑文本，单次构帧的循环迭代限制在 100,000 次，单帧渲染内置元素限制在 20,000 个（同时约束焦点、编辑状态与滚动偏移状态规模）且嵌套深度限制在 256 层，不透明度介于 0 与 1 之间的元素嵌套限制在 3 层，在 `weft run`、`weft dev`、`weft snapshot`、`weft play` 与 `weft-host` 中单帧标签与 `TextInput` 显示文本限制在 512 KiB（标签在求值之后、测量之前计费，输入框在构造或查询其显示行之前计费），测量得到的标签尺寸与 `TextInput` 文本查询几何在每条轴/每项指标上限制在 `[0, 1,000,000]` 逻辑像素（预编辑区间须满足 `end >= start`，滚动范围须有限且非负），且单次构帧中每个标签出现执行两次预测量（自然尺寸与零宽）并在布局期最多缓存 16 个不同正换行宽度（宿主调用总次数封顶在 18 次）。每次宿主测量与文本查询结果均经校验，首个非法标签测量或超限标签会在本次构帧中立即停止后续宿主调用。
- **宿主边界校验与有界队列。** 在 `weft-host` 与 `weft-engine` 中，每个 `HostValue` 与 `PatchOp` 均按目标根 `prop` 声明的类型与上限（`MAX_LIST_LEN` = 65,536、`MAX_VALUE_SIZE` = 65,536、单字符串 1 MiB、每个传入值的字符串总量 4 MiB（不含共享的存储默认值；一个值指一次整体写入，或一个补丁操作携带的值）、浮点数必须有限）校验，绝不深入超过声明类型层级。被拒绝的值以非递归迭代方式释放（`release_host_value` / `release_host_write`），确保任意深层嵌套的输入不会耗尽调用栈；被接受的值嵌套深度不超过其声明类型，最多 32 层（`MAX_TYPE_DEPTH`）。`run` 之前设置的初始值在创建根实例时计费，若在此失败，`run` 以致命错误结束。`weft-host` 中的待处理写入队列限制在 65,536 次调用、16 MiB 字符串字节（计入 `prop` 名、值内字符串、记录字段名与路径字段名，经 `shrink_to_fit` 后按长度计）与 1,048,576 个条目（超限返回 `HostError::QueueFull`）；该上限针对共享队列中等待的写入，排空时会先将其取出再应用。`weft-engine` 中待投递的 `HostEvent` 队列限制在 65,536 条事件、16 MiB 复制字符串字节（回调名、字符串实参与记录字段名）与 1,048,576 个单元，在分配或复制前检查。某根 `prop` 的写入在应用阶段失败后，后续指向该 `prop` 的补丁均直接失败而不应用（跨重载亦保持），直至有一次整体写入成功应用为止。
- **暂存构帧与放弃。** 构帧以暂存方式协调组件实例与循环/模式绑定，并暂存焦点丢失、编辑文本刷新、组合取消、文本偏移、滚动偏移与滚入视口。构帧失败时由 `prepare_frame` 放弃本次准备；帧已准备但未提交时（`Occluded`、`Skipped`、`NeedsRedraw` 或呈现错误），由 `FrameCoordinator` 放弃。`LiveComponent::abandon_preparation` 会销毁暂存实例并恢复被修改的存活循环/模式绑定，从而释放仅由被放弃的准备持有的费用，且不运行任何钩子。依据暂存绑定完成计算的存活 memo 会保留其值与费用，直到重新计算或所属实例被销毁。不经 `FrameCoordinator` 处理的成功准备（例如 `weft snapshot` 退出前所做的那次）会一直保持打开，直到下一次构帧将其放弃或世代被丢弃。
- **预期失败以错误形式报告。** 预期的求值失败和受保护的启动失败通过诊断、标准错误输出、`weft_host::Error` 或非零退出码报告。`weft-host` 事件处理器与错误处理器中发生栈展开的 panic 会被捕获并关闭窗口、返回致命 `Error`（在 `panic = "abort"` 下按 Rust 规范直接中止进程）。内部不变量仍可能触发 panic，详见第六节。
- **失败的热重载保留当前生效版本。** 在 `weft dev` 与 `App::watch_sources()` 中，若保存的文件出现语法、语义、I/O、记录或上下文默认值、宿主 `prop`/绑定延续或状态迁移错误，或候选版本的首帧在准备或绘制时出错，宿主会报告失败并保持当前显示的程序世代、已提交的命中区域及焦点/编辑/滚动状态继续响应交互。在 `App::watch_sources()` 下，使用默认错误处理器或 `ErrorFlow::Continue` 时该世代保持可交互；`ErrorFlow::Stop` 会以所报告的错误结束 `run`。提交热重载会清除焦点、编辑状态、滚动偏移与待执行的滚入视口请求。与其他帧一样，该帧的呈现错误会结束应用。
- **输出转义及其边界。** JSON 输出会将 `"`、`\` 与 U+0000–U+001F 转义为 `\"`、`\\`、`\n`、`\r`、`\t` 或 `\u00XX`（`weft-cli/src/json.rs`，`Quoted::fmt`）。文本诊断是换行符结尾的记录，消息与显示路径不做转义，可能包含源码中的原始控制字符；`Path::display()` 对非 Unicode 路径可能有损（`weft-host/src/diagnostics.rs`，`display_diagnostic_path` 与 `format_text_diagnostic`），而导入诊断会对导入路径加引号并转义（`weft-compiler/src/modules.rs`，`analyze_reachable`）。`runtime error:` 行与 `weft dev` 的 `error:` 行仅转义 CR 和 LF（`weft-cli/src/main.rs` 与 `weft-host/src/lib.rs`，`sanitize_single_line`）；引擎输出的 `frame evaluation error:`、`action error:` 与 `reload failed:` 行不做转义（`weft-engine/src/lib.rs`，`write_diag_safe`），而 `host write failed:` 会对 `prop` 名中的 CR/LF 做转义（`weft-engine/src/host.rs`，`RuntimeError::fmt`）。

## 五、资源预算

| 领域 | 预算项 | 数值 | 实施位置 | 超限时行为 |
| --- | --- | --- | --- | --- |
| 解析器 | 嵌套与表达式深度 | `parse()` 为 64；`parse_with_max_depth` 钳制在 `1..=256` | `weft-syntax/src/parser.rs`（`DEFAULT_MAX_NESTING_DEPTH`、`HARD_MAX_NESTING_DEPTH`、`parse`、`parse_with_max_depth`） | `syntax.depth`；跳过超深部分 |
| 模块 | 单个可接受文件字节数 | 1 MiB | `weft-compiler/src/modules.rs`（`FILE_BYTES`、`FileResolver::open`、`read_source`）；单缓冲：`weft-compiler/src/lib.rs`（`analyze_source`） | 入口：入口 I/O 错误（JSON 中为 `io.entry`）；依赖：`module.import`；单缓冲（`analyze_source`）：`module.limit` |
| 模块 | 单次分析读取总字节数 | 8 MiB；无效 UTF-8 与部分读取均计入；单次读取可多读 1 字节用于检测溢出 | `weft-compiler/src/modules.rs`（`GRAPH_BYTES`、`analyze_reachable`、`read_source`） | 在越界的导入处报 `module.import` |
| 模块 | 单次分析模块标识数 | 128，包含入口及识别后打开失败的导入 | `weft-compiler/src/modules.rs`（`MAX_FILES`、`analyze_reachable`） | `module.import` |
| 模块 | 单条依赖路径上的文件数（含入口） | 64 | `weft-compiler/src/modules.rs`（`MAX_DEPTH`、`analyze_reachable`、`compile_graph`） | `module.import`，或在共享路径上报 `module.limit` |
| 模块 | 单次分析处理的导入子句数 | 4,096 | `weft-compiler/src/modules.rs`（`MAX_IMPORTS`、`analyze_reachable`） | `module.limit` |
| 模块 | 单个导入路径字节数 | 1,024 | `weft-compiler/src/modules.rs`（`PATH_BYTES`、`import_path`） | `module.import` |
| 样式值 | 尺寸、内边距、圆角、边框宽度、弹性系数（`grow`、`shrink`）与尺寸边界（`min_*`、`max_*`） | 有限数，`0..=1,000,000`（尺寸/边界为逻辑像素；`grow`/`shrink` 为系数） | `weft-compiler/src/style.rs`（`MAX_LAYOUT_DIM`、`PixelRange::check`）、`weft-compiler/src/theme.rs`（`lower_themes`、`check_token_ranges`）、`weft-compiler/src/numeric.rs`（`Number::fold_conditional_values`）；运行时参数：`weft-engine/src/frame.rs`（`checked_f32_value`） | 静态字面量、主题令牌、令牌引用或编译器可折叠的常量（包括条件表达式参数的每个值）：`style.value`；其他表达式（包括编译器不折叠的常量）：引擎求值时构帧错误，而引擎只求值未被样式条目、修饰符或选中的条件样式覆盖的参数 |
| 样式值 | 字号 | 有限数，转为 `f32` 后 `> 0`，`<= 10,000` 逻辑像素 | `weft-compiler/src/style.rs`（`MAX_FONT_SIZE`、`PixelRange::check`）、`weft-compiler/src/theme.rs`（`lower_themes`、`check_token_ranges`）、`weft-compiler/src/numeric.rs`（`Number::fold_conditional_values`）；运行时参数：`weft-engine/src/frame.rs`（`checked_f32_value`） | 静态字面量、主题令牌、令牌引用或编译器可折叠的常量（包括条件表达式参数的每个值）：`style.value`；其他表达式（包括编译器不折叠的常量，如 `[1].len() - 1`）：引擎求值时构帧错误，而引擎只求值未被样式条目、修饰符或选中的条件样式覆盖的参数 |
| 样式值 | 渐变颜色数 | 2 到 8 | `weft-compiler/src/style.rs`（`MAX_GRADIENT_COLORS`、`ArgumentContext::gradient`） | `style.signature` |
| 样式值 | 渐变角度；`opacity`；阴影 `x` 与 `y`；阴影 `blur` | 有限数，`-360..=360` 度；`0..=1`；`-1,000..=1,000` 与 `0..=200` 逻辑像素 | `weft-compiler/src/style.rs`（`PixelRange::check`）、`weft-compiler/src/theme.rs`（`check_token_ranges`） | 字面量越界，或令牌引用在内置主题或任意可达主题中越界时报 `style.value` |
| 类型 | 列表、可选值与记录相互嵌套的层数 | 32 层 | `weft-compiler/src/types.rs`（`MAX_TYPE_DEPTH`、`TypeTable::depth`）、`weft-compiler/src/records.rs`（`resolve_annotation`、`lower_records`）、`weft-compiler/src/data.rs`（`infer_list`、`check_some`） | 在首个超限的类型标注、记录声明或推导表达式处报 `type.depth` |
| 值 | 单个列表的元素个数 | 65,536 | `weft-engine/src/value.rs`（`MAX_LIST_LEN`、`check_list_len`）、`weft-engine/src/live.rs`（`eval_expr`） | 求值错误，在构造列表前检查 |
| 值 | 单个值在所有嵌套层级上的列表元素、记录字段与 `some` 值总数 | 65,536 | `weft-engine/src/value.rs`（`MAX_VALUE_SIZE`、`check_value_size`）、`weft-engine/src/live.rs`（`eval_expr`、`default_value`） | 求值错误；列表字面量逐个元素检查，记录构造、记录默认值、`.with` 与 `some(...)` 在其字段或参数求值后检查 |
| 值 | 单个程序世代的各实例与存储的记录和上下文默认值合计保留的列表元素、记录字段与 `some` 值总数 | 1,048,576 | `weft-engine/src/value.rs`（`DEFAULT_MAX_RETAINED_CELLS`、`GenerationBudget::check_cells`、`StringMemoryBudget::commit_retained_value`、`StringMemoryBudget::rebind`）；存储的默认值：`weft-engine/src/live.rs`（`RecordDefaults::evaluate`、`ContextDefaults::evaluate`） | 求值错误（构帧暂存期间触发则为构帧错误；迁移期间触发则为热重载失败；存储的默认值超出预算则程序启动或热重载失败） |
| 字符串 | 单个求值后的字面量或构造模板 | 1 MiB UTF-8 字节 | `weft-engine/src/value.rs`（`DEFAULT_MAX_INTERPOLATED_STRING_BYTES`、`StringMemoryBudget::check_single_len`）、`weft-engine/src/live.rs`（`eval_expr`、`append_within_single_budget`、`interpolate_template`） | 求值错误 |
| 字符串 | 单个组件实例保留的字符串总量，包括列表、记录和 `some` 值中的字符串 | 4 MiB | `weft-engine/src/value.rs`（`DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES`、`StringMemoryBudget::check_retained_len`、`StringMemoryBudget::commit_retained_value`、`StringMemoryBudget::rebind`） | 求值错误（构帧暂存期间触发则为构帧错误；迁移期间触发则为热重载失败） |
| 字符串 | 单个程序世代所有实例与存储的记录和上下文默认值合计保留的字符串总量 | 16 MiB | `weft-engine/src/value.rs`（`DEFAULT_MAX_GENERATION_RETAINED_STRING_BYTES`、`GenerationBudget::check_string_bytes`、`StringMemoryBudget::commit_retained_value`、`StringMemoryBudget::rebind`）；存储的默认值：`weft-engine/src/live.rs`（`RecordDefaults::evaluate`、`ContextDefaults::evaluate`） | 求值错误（构帧暂存期间触发则为构帧错误；迁移期间触发则为热重载失败；存储的默认值超出预算则程序启动或热重载失败） |
| 实例 | 单个程序世代存活的组件实例数（含根实例、已分离实例与暂存实例） | 10,000 | `weft-engine/src/live.rs`（`MAX_INSTANCES_PER_GENERATION`、`LiveComponent::ensure_child_instance`） | 构帧错误，在创建实例前检查 |
| 实例 | 组件实例嵌套深度（根实例深度为 1） | 256 | `weft-engine/src/live.rs`（`MAX_INSTANCE_DEPTH`、`LiveComponent::ensure_child_instance`） | 构帧错误，在创建实例前检查 |
| 动作 | 回调调用深度 | 64 | `weft-engine/src/live.rs`（`MAX_CALLBACK_DEPTH`、`ActionBudget::enter_invocation`） | 求值错误，在参数求值前检查；中止外层动作或钩子并保留此前已生效的赋值 |
| 动作 | 单次外层动作或钩子中的回调调用次数 | 65,536 | `weft-engine/src/live.rs`（`MAX_CALLBACK_INVOCATIONS`、`ActionBudget::enter_invocation`） | 求值错误，在参数求值前检查；中止外层动作或钩子并保留此前已生效的赋值 |
| 宿主值 | 每个传入值的调用时上限（`set_prop` 的值，或每个 `patch` 操作的值） | 列表长度 65,536；单值大小 65,536 单元；单字符串 1 MiB；每个值的传入字符串总量 4 MiB（共享存储默认值填充的省略字段不计入）；浮点数必须有限；被拒绝的值以非递归方式释放 | `weft-engine/src/host.rs`（`check_host_write`、`release_host_value`、`release_host_write`）、`weft-engine/src/value.rs`（`MAX_LIST_LEN`、`MAX_VALUE_SIZE`、`DEFAULT_MAX_INTERPOLATED_STRING_BYTES`、`DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES`） | `HostError`，不入队。已入队的写入在应用时再次校验（非致命 `RuntimeError::HostWrite`，停止该 `prop` 的后续补丁直至整体写入成功应用）；根实例预算拒绝的初始值会令 `run` 以致命错误结束 |
| 宿主写入队列 | `weft-host` 共享队列中等待的调用数、字符串字节与条目数（排空时先取出再应用） | 65,536 次调用；16 MiB 字符串字节（计入 `prop` 名、值内字符串、记录字段名与路径字段名，经 `shrink_to_fit` 后按长度计）；1,048,576 个条目（列表元素、记录字段、`some` 值、补丁操作与路径步） | `weft-host/src/queue.rs`（`MAX_QUEUED_CALLS`、`MAX_QUEUED_STRING_BYTES`、`MAX_QUEUED_ENTRIES`、`SharedState::enqueue_write`、`shrink_and_measure_write`） | `HostError::QueueFull`，不入队 |
| 宿主事件 | 待投递的 `HostEvent` 队列 | 65,536 条事件；16 MiB 复制字符串字节（回调名、字符串实参与记录字段名）；1,048,576 个单元（实参及嵌套列表元素、记录字段与 `some` 值） | `weft-engine/src/host.rs`（`MAX_HOST_EVENTS`、`MAX_HOST_EVENT_STRING_BYTES`、`MAX_HOST_EVENT_CELLS`、`HostEventQueue::push_event`） | 求值错误，在分配或复制前检查；中止调用方动作或钩子，保留此前已入队的事件 |
| 输入 | `TextInput` 编辑提议 | 1 MiB UTF-8 字节（分配前基于借用的编辑文本和剔除 `Cc` 控制字符后的插入文本计算） | `weft-engine/src/coordinator.rs`（`DEFAULT_MAX_INTERPOLATED_STRING_BYTES`、`apply_text_insert_after_refresh`、`apply_text_delete`） | 忽略本次编辑 |
| 输入 | IME 预编辑文本 | 64 KiB UTF-8 字节 | `weft-engine/src/input.rs`（`MAX_IME_PREEDIT_BYTES`）、`weft-engine/src/coordinator.rs`（`FrameCoordinator::on_ime_event`） | 视作空预编辑文本（清空预编辑并保持组合开启） |
| 输入 | 指针按压定位光标时查询的编辑文本 | 512 KiB UTF-8 字节 | `weft-engine/src/coordinator.rs`（`DEFAULT_MAX_FRAME_TEXT_BYTES`、`place_caret_from_press`） | 跳过 `line_boundary_at` 宿主查询，保持刷新后的光标位置 |
| 帧 | 单次构帧的循环迭代次数（包括不渲染任何内容的迭代） | 100,000 | `weft-engine/src/frame.rs`（`MAX_LOOP_ITERATIONS_PER_FRAME`、`FrameBuilder::build`） | 构帧错误；`for` 列表求值后，先按整个列表长度计费，再计算首个键或进入首个循环体 |
| 帧 | 单帧渲染的内置元素数（同时约束焦点、编辑状态与滚动偏移条目规模，以及 `weft play` 为最近提交帧保留的节点列表） | 20,000 | `weft-engine/src/frame.rs`（`MAX_RENDERED_ELEMENTS`、`FrameBuilder::build`） | 构帧错误，在构建元素前检查 |
| 帧 | 单帧渲染的内置元素嵌套深度（根元素深度为 1） | 256 | `weft-engine/src/frame.rs`（`MAX_RENDERED_ELEMENT_DEPTH`、`FrameBuilder::build`） | 构帧错误，在构建元素前检查 |
| 帧 | 相互嵌套的、不透明度大于 0 且小于 1 的元素数（含自身，无论是否可见） | 3 | `weft-engine/src/frame.rs`（`MAX_NESTED_TRANSLUCENT_ELEMENTS`、`FrameBuilder::build`） | 构帧错误，指明元素及其组件（``more than 3 nested elements have an opacity between 0 and 1``），在布局之前检查 |
| 帧 | 单帧标签与 `TextInput` 显示文本总量 | `weft run`、`weft dev`、`weft snapshot`、`weft play` 与 `weft-host` 中为 512 KiB；`prepare_frame` 使用调用方传入的上限。每个 `Text` 与 `Button` 标签在求值之后、测量之前计费一次。`TextInput` 在构帧时按规范化后的值计费，值为空时按占位文字计费；绘制显示预编辑的聚焦输入框时，在构造或查询该行之前改按组合后的行计费。焦点顺序中每个输入值的副本最多为其计费长度的三倍（最长 3 字节的换行符显示为一个空格） | `weft-engine/src/frame.rs`（`DEFAULT_MAX_FRAME_TEXT_BYTES`、`charge_frame_text_bytes`、`replace_frame_text_bytes`、`FrameBuilder::build`） | 构帧错误 |
| 帧 | 测量得到的标签尺寸、`TextInput` 文本查询几何与滚动范围 | 有限数，每轴/每项指标 `0..=1,000,000` 逻辑像素；预编辑区间须满足 `end >= start`；滚动范围须有限且 `>= 0`，在绘制帧时检查（`weft snapshot` 不绘制，也不报告滚动范围） | `weft-engine/src/frame.rs`（`MAX_LAYOUT_DIM`、`validate_measured_size`、`validate_text_metric`、`validate_text_span`、`validate_scroll_range`、`FrameBuilder::build`、`LabelHeightCache::measure_height`、`LabelHeightCache::finish`） | 构帧错误（标签预测量阶段在布局前立即失败；布局期间停止后续宿主调用直至布局结束再报首个错误；非法的 `TextInput` 查询或非有限、负的滚动范围令正在绘制的帧失败） |
| 帧 | 单次构帧中每个标签出现测量的不同正换行宽度数 | 16（加自然宽与零宽 2 次预测量，单次构帧每个标签出现最多 18 次宿主调用） | `weft-engine/src/frame.rs`（`MAX_MEASURE_WIDTHS_PER_LABEL`、`LabelHeightCache::measure_height`、`LabelHeightCache::finish`） | 构帧错误；在本次构帧中停止后续宿主调用：此后在小于标签自然宽度的正宽度上的高度请求返回其缓存的自然高度，直到布局结束，再以首个错误令构帧失败 |
| 帧 | 文本引擎在两次重绘之间保留的塑形文本 | 40,000 段文本且文本总量 1 MiB，或单独一段更长的文本；每段文本 32 个已测量尺寸。每次重绘后只保留该次用到的文本，若该次未用到任何文本则全部保留 | `weft-render/src/text_cache.rs`（`MAX_TEXTS`、`MAX_TEXT_BYTES`、`MAX_SIZES`） | 不报错：先丢弃自上次重绘以来未用到的文本，仍不足时全部丢弃；被丢弃的文本在需要时重新塑形 |
| 算术 | `int` | 饱和 `i64`；除以零返回错误 | `weft-compiler/src/numeric.rs`（`Number::binary`、`Number::negate`） | 求值错误（字面量零除数：`number.division_by_zero`；尺寸参数折叠零：`style.value`） |
| 算术 | `float` | 结果必须为有限数；除以零返回错误 | `weft-compiler/src/numeric.rs`（`Number::binary`、`Number::negate`） | 求值错误（字面量零除数：`number.division_by_zero`；尺寸参数折叠出零除数或非有限结果：`style.value`） |
| 响应式运行时 | 活跃动态 memo 计算深度 | 256 | `weft-runtime/src/lib.rs`（`DEFAULT_MAX_MEMO_DEPTH`、`Runtime::recompute_memo`） | 毒化运行时并触发 panic |
| 响应式运行时 | 单次 flush 中每个 effect 的循环重入次数 | 32 | `weft-runtime/src/lib.rs`（`DEFAULT_MAX_CYCLIC_RUNS_PER_EFFECT`、`Runtime::is_effect_cycle_capped`） | 截断该循环路径；独立的无环更新继续送达 |
| CLI | `snapshot --viewport` | 每轴转为 `f32` 后 `> 0`，`<= 1,000,000` | `weft-cli/src/args.rs`（`viewport`、`MAX_LAYOUT_DIM`） | 用法错误，退出码 1 |
| CLI | `snapshot --node` | 最多 256 个下标（含根下标） | `weft-cli/src/args.rs`（`NodeSelector::parse`、`weft_syntax::HARD_MAX_NESTING_DEPTH`） | 用法错误，退出码 1 |
| 脚本 | `weft play` 脚本大小 | 1 MiB | `weft-cli/src/script.rs`（`MAX_SCRIPT_BYTES`、`load`） | `play.limit`，行号为 null；不执行任何步骤 |
| 脚本 | 单次运行的步骤数（按 `--repeat` 重复之后计数） | 10,000 | `weft-cli/src/script.rs`（`MAX_STEPS`、`load`） | `play.limit`，行号为 null；不执行任何步骤 |
| 脚本 | 单个步骤或启动阶段提交的帧数 | 100 | `weft-cli/src/play.rs`（`MAX_FRAMES_PER_STEP`、`Player::settle`） | `play.limit`，行号为该步骤所在行（启动阶段为 null） |
| 耗时记录 | `--frame-stats` 保留的记录数 | 4,096 | `weft-cli/src/main.rs`（`FRAME_STATS_CAPACITY`） | 丢弃最旧记录；`frames` 继续累计 |
| 耗时记录 | `weft_host::FrameStats` 保留的记录数 | 宿主指定的容量，钳制到 `1..=65,536` | `weft-host/src/timing.rs`（`MAX_CAPACITY`、`FrameStats::new`） | 丢弃最旧记录；`frames` 继续累计 |
| 开发监听器 | 轮询间隔等待时间 | `max(40, ceil(bytes / 16384), ceil(paths / 4))` ms，其中 `bytes` 为成功打开文件的采样长度总和，`paths` 为已记录别名与读取条目总数 | `weft-host/src/dev.rs`（`Inputs::poll_interval`） | 并非硬上限；轮询与分析本身另有耗时 |

预算说明：

- **目标场景。** 值、字符串、实例、动作、宿主桥接、输入和帧预算面向本地打开下载示例、在 CI 中对不可信拉取请求运行 `weft snapshot` 或 `weft play`、在 `weft dev` 会话中重载修改后的源码，以及通过 `weft-host` 嵌入 `.wf` 界面这四类场景。
- **保留值计费规则。** 保留的字符串、列表、记录与 `some` 分配——包括宿主写入的根 `prop`、`for` 键、组件循环/模式绑定、命中表与焦点顺序（为 `TextInput` 的值、`on_change` 和 `on_submit`）持有的循环/模式绑定，以及焦点、编辑状态、焦点顺序和每个 `ScrollView` 出现（含不含可聚焦后代的滚动视图）持有的带循环键出现标识——在某个实例首次保留、或世代将其存储为记录或上下文默认值时计费一次，后续在各映射表与暂存/已提交帧之间共享且不重复计费，并在不再被任何保留值引用时释放。字符串字节同时计入该实例预算和世代总量；列表元素、记录字段与 `some` 单元只计入世代总量。存储的默认值只计入世代总量。丢弃世代会释放它对这些默认值的引用，每笔费用在该分配的最后一个保留引用被丢弃时释放。宿主向根 `prop` 的写入将其新分配的字符串与单元计入根实例（4 MiB）与世代（16 MiB / 1,048,576 单元），而填充省略字段的存储默认值以及 `PatchOp` 保留的未改动子树继续零额外成本共享。父组件已保留并通过 `prop` 传下的字符串仍计在父组件上，而由 `prop` 表达式新计算出的字符串计在子组件上。独立分配的相同文本或结构会重复计费。费用释放后，已准备帧的标签或输入文本仍可能持有该字符串缓冲区，这部分文本受帧文本预算约束。构帧期间，新暂存的保留值与上一已提交帧同时计费（共享分配只计费一次）；被放弃的构帧会释放仅由其暂存状态持有的费用，提交时则释放仅由被替换帧持有的费用。memo 不参与暂存：依据暂存绑定完成计算的存活 memo 会保留其值与费用，直到重新计算或所属实例被销毁。
- **可选值与主题值计费。** `none`（`Value::None`）不产生分配，单个值大小为 0，不计入任何预算。`some(x)`（`Value::Some(Compound)`）将其内部值包裹在一个单单元 `Compound` 中（`weft-engine/src/value.rs`）：单个值大小增加 1（`1 + x.size()`，在 `weft-engine/src/live.rs` 的 `eval_expr` 求值 `x` 后由 `check_value_size` 检查）；在保留时（`StringMemoryBudget::commit_retained_value` 与 `rebind`），向世代保留单元预算计入 1 个单元，再加上 `x` 内部尚未保留的嵌套单元与字符串。主题值（`Value::Theme(ThemeIdentity)`）不是保留预算分配，单个值大小为 0，不计入任何预算。
- **替换列表、记录或 `some` 不享有独占抵扣。** 替换被独占持有的普通 `string` 槽位时，会将其旧字节数抵扣到新字符串上（`StringMemoryBudget::commit_retained_value`）。但替换已保留值的列表、记录或 `some` 值不享有独占抵扣：在旧值仍计费期间，新值新分配的单元必须容纳在世代剩余的单元预算内，因此接近预算时合法的更新也可能失败。已被保留的嵌套分配会共享，不会重复计费。
- **当前不可达的响应式运行时上限。** `.wf` 程序当前无法触及 `weft-runtime` 的两项上限（256 层动态 memo 与 32 次 effect 循环重入）：`weft-engine` 仅创建静态依赖 memo（在 `weft-engine/src/live.rs` 的 `LiveComponent::create_instance` 中为传入 `prop`、`derived` 字段、`provide` 值和 `theme` 成员调用 `create_memo_with_deps`），不创建任何 effect。这两项上限为直接调用 `weft-runtime` 的 Rust 代码提供纵深防御。
- **字符串预算实测。** 若派生字符串模板链将 1,000 字节连续翻倍十一次，`weft snapshot` 会失败并报告 `interpolated string exceeded maximum byte budget (1048576 bytes)`。
- **帧预算实测。** 将单个 1,000 字节的 `state` 字符串显示在 600 个 `Text` 元素中时，`weft snapshot` 会失败并报告 ``element `Text` exceeded per-frame text presentation budget (524288 bytes)``，而 500 个元素可以成功。该字符串仅存储一次，但每次元素出现都会在文本测量前计费（引擎测试 `frame_text_budget_counts_shared_text_and_button_uses_before_measure` 亦覆盖此规则，位于 `crates/weft-engine/src/tests.rs`）。

## 六、假设与已知缺口

### 解析器路径名竞态

`FileResolver` 将项目加载锚定在入口文件规范化目标所在的目录（`weft-compiler/src/modules.rs`，`FileResolver::new`）。`identify` 对路径做规范化并要求结果留在该根目录之下（`FileResolver::identify`），模块加载器同时要求导入路径带有小写 `.wf` 扩展名（`import_path`、`analyze_reachable`）。`open` 会再次识别路径，检查目标是大小在限额内的常规文件，然后**按路径名**打开该文件（`FileResolver::open`）。根目录限制和常规文件检查都是在最终打开之前针对路径名完成的。

这两项检查的有效性依赖于在读取文件期间对入口文件、其祖先目录及相关目录项拥有受信任的控制权。如果有其他方在检查与打开之间替换路径名，加载器可能在字节预算范围内读取根目录之外的文件，可读内容进而可能出现在命令输出或诊断中（例如未定义标识符或非法字符消息）。将目标替换为 FIFO 或设备节点则可能使宿主阻塞在 `open` 或 `read` 调用中。

在 `weft dev` 与 `App::watch_sources()` 中，每次轮询都会重新解析用户输入的入口路径，并可能选定不同的根目录。如果入口标识未变，监听器会依次比对记录的别名与文件内容直到发现首个差异，随后重新分析当前模块图（`weft-host/src/dev.rs`，`Inputs::unchanged` 与 `ProjectWatch::poll`）。因此，上述信任假设贯穿整个监听会话。

`analyze_source`（`weft-lsp` 用于单缓冲分析）和 `MemoryResolver` 不执行任何文件系统访问。项目级分析继承调用方所提供解析器的信任假设（`weft-lsp/src/lib.rs`，`AnalysisHost::analyze_entry` 与 `AnalysisHost::analyze_module`）。

- **假设。** 在 `check`、`ast`、`ir`、`snapshot`、`play`、`run`、`dev`、`Program::load` 或基于文件的 LSP 分析读取文件期间，不存在不可信方修改入口文件、其祖先目录或项目目录。
- **修复方案（尚未排期）。** 改用锚定根目录、抗竞态且能妥善处理特殊文件的系统调用打开文件，并在读取前校验已打开的文件对象。

### 平台信任

系统字体、文本塑形（Parley 及其 ICU4X 数据）、GPU 驱动、窗口系统与本地 IME/键盘输入均为受信任的平台组件。当某种文字缺少分词数据时，文本栈会向标准错误输出日志（例如中文标签会输出 `ICU4X data error: No segmentation model for complex script`）。IME 与按键文本来自本地平台。编辑提议（1 MiB）、保留的预编辑（64 KiB）、按压查询（512 KiB）与帧文本（512 KiB）上限约束引擎据此构造、保留与显示的内容；平台自身的事件缓冲区，以及转换这些事件、过滤控制字符的开销，不在这些上限之内。鼠标滚轮增量同样来自本地平台：水平增量以及为零或非有限的垂直增量会被忽略，滚动被钳制在最近一次已提交帧的范围内。

帧文本预算通过按出现次数在测量或单行查询前计费一次来限制单帧的标签与 `TextInput` 显示字节数；文本、字号与字重都相同的标签和输入框共用一份塑形结果，只要重绘仍在使用就会保留；下述宿主调用仅在没有保留该文本时才进行塑形，否则最多重新断行。塑形结果占用的内存远大于文本本身：在 Windows x64 上的一次无窗口测量中，2,000 段 250 字节的文本使峰值工作集增加约 51 MB，9,000 段 12 字节的文本增加约 37 MB。对于标签，宿主的文本测量器在布局前对每个出现执行两次预测量（自然尺寸与零宽，位于 `weft-engine/src/frame.rs` 的 `FrameBuilder::build`），随后在布局期间每当 Taffy 需要某个严格小于自然宽度的不同正宽度下的换行高度时再次运行（`LabelHeightCache::measure_height`，最多 `MAX_MEASURE_WIDTHS_PER_LABEL` = 16 个不同宽度，即单次构帧中每个标签出现最多 18 次宿主调用，绘制时每个标签最多再排版一次）。对于 `TextInput`，构帧会对聚焦输入框的规范化显示行查询 `line_width`、`line_caret_x` 与 `line_spans`（经 `validate_text_metric` / `validate_text_span` 校验落在 `[0, 1,000,000]` 逻辑像素内），指针按压在编辑文本不超过 512 KiB 时查询 `line_boundary_at`（结果钳制并向下取整到字符边界）。对于深度超过 `DEEP_LAYOUT_DEPTH_THRESHOLD`（32）的布局树，`weft-layout/src/lib.rs`（`compute_layout_with_available`）在 `weft-deep-layout` 工作线程上运行 Taffy，并通过 `std::sync::mpsc` 通道将每次高度回调中继回构帧线程执行；因此若宿主测量器阻塞，也会同时阻塞构帧准备并令工作线程等待响应。塑形本身没有时间上限。

### 内部不变量触发 Panic

预期的求值失败和受保护的启动失败会作为诊断、标准错误行、`weft_host::Error` 或非零退出码报告，`weft-host` 也会捕获事件处理器与错误处理器中发生栈展开的 panic，关闭窗口并返回致命 `Error`（以 `panic = "abort"` 构建时除外）。当布局树深度超过 `DEEP_LAYOUT_DEPTH_THRESHOLD`（32）时，`weft-layout/src/lib.rs`（`compute_layout_with_available`）会在 8 MiB 栈大小的作用域工作线程中运行 Taffy，若线程启动失败则返回构帧错误；但内部不变量仍可能触发 panic，例如 Taffy 内部布局计算失败（`weft-layout/src/lib.rs` 中 `compute_layout_direct` 的 `expect("taffy layout computation failed")`）。当响应式回调发生栈展开时，`weft-runtime` 会重置瞬态状态、将自身标记为毒化并继续传播该 panic（`weft-runtime/src/lib.rs`，`Runtime::poison_and_reset`）。

### 无时间或全局内存预算

当前没有挂钟超时限制，也没有全局内存预算：

- **渲染元素数量。** 单帧元素数量现已由渲染元素上限（`MAX_RENDERED_ELEMENTS`，20,000 个元素、最大深度 256 层）直接约束，不再仅受源码字节上限间接约束。布局与文本塑形开销仍随元素数量增长直至达到该上限。条件 `.use(...)` 的条件求值随元素数量和源码中的条件数量增长，与 `if` 节点的分支相同。
- **瞬态分配。** 表达式求值中产生的瞬态列表、记录与 `some` 值以及仅用于重复检测的 `for` 循环键不计入保留值预算。列表长度（65,536）、单个值大小（65,536）、单次构帧循环迭代（100,000）与单个字符串（1 MiB）上限约束的是每个构造完成的值；临时存储的峰值可能更大，且有一类瞬态值的存活时间超过其所在表达式：
  - 构造记录时，会先为每个声明的字段分配槽位，并在检查单个值大小之前保存已求值的字段。因此其临时存储随记录声明的字段数增长，而字段数只受单文件 1 MiB 上限约束，可能超过 65,536；
  - 模式分支绑定的值会留在该分支内每个被调用组件的调用环境中，直到构帧结束，即使没有任何地方保留它。
- **存储的默认值。** 记录字段默认值与上下文默认值在求值时计入世代的保留值预算（见第五节）。这些预算约束默认值保留的字符串字节、列表元素与记录字段。默认值槽位与上下文信号的数量只受源码上限约束，不含可计费内容的默认值（如空列表或数字）同样占用一个槽位。对默认值求值没有时间预算：与任何表达式一样，默认值每调用一次列表方法，都可能复制一个不超过单个值大小上限的值，而每次程序启动和热重载都会重新对所有默认值求值。
- **过长的 `type` 步骤。** `weft play` 的步骤预算按脚本行计数，不按字符计数。`type` 步骤为每个字符发送一次按键，而每次按键都会复制编辑中的文本，因此单个步骤的工作量随其长度的平方增长，直至脚本大小上限，`--repeat` 会成倍放大它。
- **钩子驱动的重绘循环。** 写入状态的 `on_mount` 或 `on_unmount` 钩子会在无用户输入的情况下请求绘制新帧（`FrameCoordinator::finish_present`），因此持续挂载/卸载组件并写入状态的钩子可以让窗口不断重绘。每一帧自身仍受单帧预算约束，但没有时间预算。`weft snapshot` 不运行任何钩子。`weft play` 会运行钩子：每个步骤以及启动阶段限 100 帧（`play.limit`），整个脚本没有时间预算。

### GPU 缓冲区写满时画出空白帧

Vello 0.12 使用固定大小的 GPU 缓冲区。当一帧所需超出时，它什么也不画且不报告错误：窗口变为空白。Weft 目前还不检测这种情况。阴影模糊与不透明度嵌套的上限（[RFC 0014](rfcs/0014-static-visual-effects.md) 第 2.6 节）使普通程序远离缓冲区上限，裁剪范围之外的行也不会编码，但这些并非保证。以下结果来自搭载 NVIDIA GeForce RTX 3080 Laptop GPU 的 Windows x64（Vulkan，无窗口）：

| 帧内容 | 1920 × 1080 | 3840 × 2160 |
| --- | --- | --- |
| 窗口大小的不透明度层相互嵌套 | 4 层正常，5 层为空白帧 | 相同 |
| 200 个 100 × 100 的不透明度层并排，各嵌套 4 层 | 正常 | 正常 |
| 围绕 200 × 40 盒、模糊 200 的阴影 | 1,000 个正常，2,000 个空白 | 100 个正常，300 个空白 |
| 围绕同样的盒、模糊 40 的阴影 | 5,000 个正常，10,000 个空白 | 1,000 个正常，2,000 个空白 |

Vello 在快速内存中为每个 16 像素瓦片保留 4 层，整帧另有 4,096 个瓦片层的余量；3 层不透明度把第 4 层留给裁剪边缘。没有这些效果的程序同样可能得到空白帧：24 个相互嵌套、每个都几乎与窗口同大的圆角滚动视图，或 300 个相互叠放的窗口大小背景，会使 1920 × 1080 的窗口变为空白；在 3840 × 2160 下，16 个这样的滚动视图或 50 个这样的背景即可。带 `clip` 的元素在这里与滚动视图相同。检测缓冲区写满需要在渲染器中做工作，计划在 `Canvas` 之前作为单独的改动完成，因为 `Canvas` 更容易写满缓冲区。

### 无模糊测试与沙箱隔离

词法分析器、解析器和模块加载器具备覆盖上限与错误恢复的确定性测试，但工作区中尚未引入模糊测试或属性测试（未引入 `fuzz`、`proptest` 或 `quickcheck`）。Weft 以调用用户的系统权限运行，未实施操作系统级沙箱隔离。

### 快照与脚本命令包含 GPU 依赖栈

`weft snapshot` 与 `weft play` 使用 `weft-engine` 构建帧，并借助 `weft-render` 的 `TextEngine` 测量文本，而 `TextEngine` 位于 `weft-render` 的 `gpu` feature 之下。执行这两个命令不会打开窗口也不会申请 GPU 设备，但构建 `weft-cli` 仍需编译整套 GPU 依赖栈（`vello`、`wgpu`、`winit`、`pollster`）。将文本引擎从 `gpu` feature 中拆分出去需要调整 `weft-render` 的特性划分，该拆分尚未排期。

## 七、问题报告

如发现疑似安全漏洞，请按照 [SECURITY.md](../SECURITY.md) 中的流程私下报告。
