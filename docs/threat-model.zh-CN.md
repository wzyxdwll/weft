# 资源预算与威胁模型

[English](threat-model.md) | **简体中文**

本文档描述当前已实现的资源预算与防护机制（M2.5），不构成安全保证。疑似安全问题请通过 [SECURITY.md](../SECURITY.md) 报告。

## 一、范围

本文档涵盖 `weft check`、`weft ast`、`weft ir`、`weft snapshot`、`weft run` 和 `weft dev` 命令行工具、`weft-lsp` 分析宿主调用的编译器分析路径，以及无窗口的 `weft-engine` crate。

尚未实现的功能不在本文档范围内：LSP 传输层（规划于 M10）、媒体与矢量资源解码器（规划于 M4）、跨语言 FFI（规划于 M11）、AOT 原生代码生成（规划于 M11）以及网络访问（尚未排期）。

资源预算面向 M2.5 计划中的三个使用场景：

- 在本地打开下载的 `.wf` 示例；
- 在 CI 任务中对不受信任的拉取请求运行 `weft snapshot`；
- 在 `weft dev` 会话中热重载已修改的源码。

## 二、输入与信任

| 输入 | 来源 | 信任级别 |
| --- | --- | --- |
| 入口路径参数 | 命令行调用方或编辑器宿主 | 受信任，用于选定项目根目录 |
| 从入口可达的 `.wf` 文件 | 本地文件系统或调用方提供的 `SourceResolver` | 不可信内容，受语法、模块、样式、字符串与帧预算约束 |
| 内存编辑器缓冲区 | `analyze_source` 或 `MemoryResolver` 调用方（包括 `weft-lsp`） | 不可信内容；`analyze_source` 与 `MemoryResolver` 不访问文件系统，项目分析继承调用方解析器的信任假设 |
| 命令行选项（`--viewport`、`--node`、`--explain`、`--format`） | 命令行调用方 | 不可信参数语法，执行前校验，用法错误以退出码 1 拒绝 |
| 平台组件（系统字体、Parley 与 ICU4X 数据、GPU 驱动、窗口系统） | 宿主操作系统与运行环境 | 受信任 |

## 三、.wf 代码能做什么

当前实现的 `.wf` 程序可以：

- 声明组件、样式与样式导入；
- 执行 `int` 和 `float` 算术运算；
- 基于组件字段构造字符串模板；
- 在 `on_click` 动作块中为组件 `state` 字段赋值。

当前实现的 `.wf` 程序无法访问网络、操作系统进程、时钟、环境变量或 FFI。它唯一的文件系统访问途径是 `import` 声明，且只能指定带有小写 `.wf` 扩展名、规范路径位于项目根目录下的文件。

## 四、当前已实现的防护

- **有界解析与模块加载。** 解析器限制嵌套与表达式深度（`syntax.depth`）；模块加载器限制单个可接受文件字节数、单次分析读取总字节数、不同模块标识数、单条依赖路径文件数、处理的导入子句数以及单个导入路径字节数。超出上限会产出诊断或入口 I/O 错误，避免无界读取。
- **根目录限制与可移植导入路径。** `FileResolver` 将模块加载锚定在入口文件规范化目标所在的目录，要求导入路径具备小写 `.wf` 扩展名，并检查每个规范化后的目标路径仍处于该根目录内。导入路径必须为相对且可移植的路径：禁止盘符、UNC 与绝对路径，禁止控制字符、Windows 保留标点、设备名，以及以点号或空格结尾的普通路径段；`.` 与空路径段会被忽略，`..` 不能越出根目录。这些检查在最终打开文件之前基于路径名执行，受第六节所述路径名竞态前提约束。
- **UTF-8 与常规文件检查。** 入口文件和导入依赖都必须是常规 UTF-8 文件。无效 UTF-8 内容和部分读取同样计入单次分析的总字节预算。
- **经校验的可执行程序边界。** `weft-compiler` 仅在整个可达模块图零诊断时才构造 `ExecutableProgram`。`weft ir`、`weft run`、`weft dev` 和 `weft snapshot` 会拒绝存在诊断的模块图。
- **带显式错误的确定性算术。** 整数运算在 `i64` 边界饱和，除法向零截断。整数或浮点数除以零以及非有限浮点结果均返回显式错误，不会静默回绕或传播 `NaN` 与无穷大。
- **字符串预算、帧预算与取值范围。** 样式尺寸、内边距、圆角、边框宽度与字号均有范围检查。`weft-engine` 将单个求值后的字符串字面量或模板限制在 1 MiB，单个组件实例保留的字符串总量限制在 4 MiB，单帧标签文本在文本测量前限制在 512 KiB，测量得到的标签尺寸在每条轴上限制在 `[0, 1,000,000]` 逻辑像素。
- **预期失败以错误形式报告。** 预期的求值失败和受保护的启动失败通过诊断、标准错误输出或非零退出码报告。内部不变量仍可能触发 panic，详见第六节。
- **失败的热重载保留当前生效版本。** 在 `weft dev` 中，若保存的文件出现语法、语义、I/O、状态迁移或首帧错误，宿主会报告失败并保持当前显示的组件及其已提交的命中区域继续响应交互。
- **输出转义及其边界。** JSON 输出会将 `"`、`\` 与 U+0000–U+001F 转义为 `\"`、`\\`、`\n`、`\r`、`\t` 或 `\u00XX`（`weft-cli/src/json.rs:13-37`）。文本诊断是换行符结尾的记录，消息与显示路径不做转义，可能包含源码中的原始控制字符；`Path::display()` 对非 Unicode 路径可能有损（`weft-cli/src/main.rs:299-325`），而导入诊断会对导入路径加引号并转义（`weft-compiler/src/modules.rs:331`）。`runtime error:` 行与 `weft dev` 的 `error:` 行仅转义 CR 和 LF（`weft-cli/src/main.rs:34-44`）；引擎输出的 `frame evaluation error:`、`action error:` 与 `reload failed:` 行不做转义（`weft-engine/src/lib.rs:35-41`）。

## 五、资源预算

| 领域 | 预算项 | 数值 | 实施位置 | 超限时行为 |
| --- | --- | --- | --- | --- |
| 解析器 | 嵌套与表达式深度 | `parse()` 为 64；`parse_with_max_depth` 钳制在 `1..=256` | `weft-syntax/src/parser.rs:8, :11` | `syntax.depth`；跳过超深部分 |
| 模块 | 单个可接受文件字节数 | 1 MiB | `weft-compiler/src/modules.rs:15, :112-129`；单缓冲：`weft-compiler/src/lib.rs:156-160` | 入口：入口 I/O 错误（JSON 中为 `io.entry`）；依赖：`module.import`；单缓冲（`analyze_source`）：`module.limit` |
| 模块 | 单次分析读取总字节数 | 8 MiB；无效 UTF-8 与部分读取均计入；单次读取可多读 1 字节用于检测溢出 | `modules.rs:16, :112-129` | 在越界的导入处报 `module.import` |
| 模块 | 单次分析模块标识数 | 128，包含入口及识别后打开失败的导入 | `modules.rs:17, :282-325` | `module.import` |
| 模块 | 单条依赖路径上的文件数（含入口） | 64 | `modules.rs:18, :315-318`；共享路径：`:405-416` | `module.import`，或在共享路径上报 `module.limit` |
| 模块 | 单次分析处理的导入子句数 | 4,096 | `modules.rs:19, :289-296` | `module.limit` |
| 模块 | 单个导入路径字节数 | 1,024 | `modules.rs:20, :159-161` | `module.import` |
| 样式值 | 尺寸、内边距、圆角、边框宽度 | 有限数，`0..=1,000,000` 逻辑像素 | `weft-compiler/src/style.rs:11, :278-300` | 常量：`style.value`；响应式：构帧错误 |
| 样式值 | 字号 | 有限数，转为 `f32` 后 `> 0`，`<= 10,000` | `style.rs:12, :278-300` | 常量：`style.value`；响应式：构帧错误 |
| 字符串 | 单个求值后的字面量或构造模板 | 1 MiB UTF-8 字节 | `weft-engine/src/value.rs:10`；`live.rs:601, :649, :695` | 求值错误 |
| 字符串 | 单个组件实例保留的字符串总量 | 4 MiB；每次写入 `prop`、`state` 或 memo 存储的非空字符串分配都会计费；字段别名共享计费，独立分配的相同文本重复计费 | `value.rs:14, :244-262` | 求值错误 |
| 帧 | 单帧标签文本总量 | 512 KiB；每个 `Text` 或 `Button` 出现一次就在求值后、测量前计费一次 | `weft-engine/src/frame.rs:19, :132-150, :562` | 构帧错误 |
| 帧 | 测量得到的标签尺寸 | 有限数，每轴 `0..=1,000,000` 逻辑像素 | `frame.rs:46-60` | 构帧错误 |
| 算术 | `int` | 饱和 `i64`；除以零返回错误 | `weft-compiler/src/numeric.rs:24-46` | 求值错误 |
| 算术 | `float` | 结果必须为有限数；除以零返回错误 | `numeric.rs:24-46` | 求值错误 |
| 响应式运行时 | 活跃动态 memo 计算深度 | 256 | `weft-runtime/src/lib.rs:14, :1321-1331` | 毒化运行时并触发 panic |
| 响应式运行时 | 单次 flush 中每个 effect 的循环重入次数 | 32 | `weft-runtime/src/lib.rs:8-12, :1454-1460` | 截断该循环路径；独立的无环更新继续送达 |
| CLI | `snapshot --viewport` | 每轴转为 `f32` 后 `> 0`，`<= 1,000,000` | `weft-cli/src/args.rs:61-71` | 用法错误，退出码 1 |
| CLI | `snapshot --node` | 最多 256 个下标（含根下标） | `args.rs:25-44` | 用法错误，退出码 1 |
| 开发监听器 | 轮询间隔等待时间 | `max(40, ceil(bytes / 16384), ceil(paths / 4))` ms，其中 `bytes` 为成功打开文件的采样长度总和，`paths` 为已记录别名与读取条目总数 | `weft-cli/src/dev.rs:133-142` | 并非硬上限；轮询与分析本身另有耗时 |

预算说明：

- **目标场景。** 字符串和帧预算面向本地打开下载示例、在 CI 中对不可信拉取请求运行 `weft snapshot`，以及在 `weft dev` 会话中重载修改后的源码这三类场景。
- **当前不可达的响应式运行时上限。** `.wf` 程序当前无法触及 `weft-runtime` 的两项上限（256 层动态 memo 与 32 次 effect 循环重入），因为派生字段仅具静态依赖且 `weft-engine` 不创建任何 effect（`weft-engine/src/live.rs:235`）。这两项上限为直接调用 `weft-runtime` 的 Rust 代码提供纵深防御。
- **字符串预算实测。** 若派生字符串模板链将 1,000 字节连续翻倍十一次，`weft snapshot` 会失败并报告 `interpolated string exceeded maximum byte budget (1048576 bytes)`。
- **帧预算实测。** 将单个 1,000 字节的 `state` 字符串显示在 600 个 `Text` 元素中时，`weft snapshot` 会失败并报告 ``element `Text` exceeded per-frame text presentation budget (524288 bytes)``，而 500 个元素可以成功。该字符串仅存储一次，但每次元素出现都会在文本测量前计费（引擎测试 `frame_text_budget_counts_shared_text_and_button_uses_before_measure` 亦覆盖此规则，位于 `crates/weft-engine/src/tests.rs:1164`）。

## 六、假设与已知缺口

### 解析器路径名竞态

`FileResolver` 将项目加载锚定在入口文件规范化目标所在的目录（`weft-compiler/src/modules.rs:57-66`）。`identify` 对路径做规范化并要求结果留在该根目录之下（`modules.rs:84-89`），模块加载器同时要求导入路径带有小写 `.wf` 扩展名（`modules.rs:158-163, :300-308`）。`open` 会再次识别路径，检查目标是大小在限额内的常规文件，然后**按路径名**打开该文件（`modules.rs:91-102`）。根目录限制和常规文件检查都是在最终打开之前针对路径名完成的。

这两项检查的有效性依赖于在读取文件期间对入口文件、其祖先目录及相关目录项拥有受信任的控制权。如果有其他方在检查与打开之间替换路径名，加载器可能在字节预算范围内读取根目录之外的文件，可读内容进而可能出现在命令输出或诊断中（例如未定义标识符或非法字符消息）。将目标替换为 FIFO 或设备节点则可能使宿主阻塞在 `open` 或 `read` 调用中。

在 `weft dev` 中，每次轮询都会重新解析用户输入的入口路径，并可能选定不同的根目录。如果入口标识未变，监听器会依次比对记录的别名与文件内容直到发现首个差异，随后重新分析当前模块图（`weft-cli/src/dev.rs:144-154, :267-279`）。因此，上述信任假设贯穿整个 `weft dev` 会话。

`analyze_source`（`weft-lsp` 用于单缓冲分析）和 `MemoryResolver` 不执行任何文件系统访问。项目级分析继承调用方所提供解析器的信任假设（`weft-lsp/src/lib.rs:33-45`）。

- **假设。** 在 `check`、`ast`、`ir`、`snapshot`、`run`、`dev` 或基于文件的 LSP 分析读取文件期间，不存在不可信方修改入口文件、其祖先目录或项目目录。
- **修复方案（尚未排期）。** 改用锚定根目录、抗竞态且能妥善处理特殊文件的系统调用打开文件，并在读取前校验已打开的文件对象。

### 平台信任

系统字体、文本塑形（Parley 及其 ICU4X 数据）、GPU 驱动和窗口系统均为受信任组件。当某种文字缺少分词数据时，文本栈会向标准错误输出日志（例如中文标签会输出 `ICU4X data error: No segmentation model for complex script`）。

帧文本预算通过按出现次数计费一次来限制单帧进入塑形的标签字节数。当自动高度标签的正内容宽度小于其固有宽度时，换行遍历会对该标签进行第二次测量（`weft-engine/src/frame.rs:458-470`）。塑形本身没有时间上限。

### 内部不变量触发 Panic

预期的求值失败和受保护的启动失败会作为诊断、标准错误行或非零退出码报告。内部不变量仍可能触发 panic，例如 Taffy 布局计算失败（`weft-layout/src/lib.rs:138` 中的 `expect("taffy layout computation failed")`）。当响应式回调发生栈展开时，`weft-runtime` 会重置瞬态状态、将自身标记为毒化并继续传播该 panic（`weft-runtime/src/lib.rs:260-261`）。

### 无时间或全局内存预算

当前没有挂钟超时限制，也没有全局内存预算。元素数量仅受源码字节上限（单文件 1 MiB、单次分析 8 MiB）和解析器嵌套深度间接约束。布局与文本塑形开销随元素数量增长。

### 无模糊测试与沙箱隔离

词法分析器、解析器和模块加载器具备覆盖上限与错误恢复的确定性测试，但工作区中尚未引入模糊测试或属性测试（未引入 `fuzz`、`proptest` 或 `quickcheck`）。Weft 以调用用户的系统权限运行，未实施操作系统级沙箱隔离。

### 快照构建包含 GPU 依赖栈

`weft snapshot` 使用 `weft-engine` 构建帧，并借助 `weft-render` 的 `TextEngine` 测量文本，而 `TextEngine` 位于 `weft-render` 的 `gpu` feature 之下。执行 `weft snapshot` 不会打开窗口也不会申请 GPU 设备，但构建 `weft-cli` 仍需编译整套 GPU 依赖栈（`vello`、`wgpu`、`winit`、`pollster`）。将文本引擎从 `gpu` feature 中拆分出去需要调整 `weft-render` 的特性划分，该拆分尚未排期。

## 七、问题报告

如发现疑似安全漏洞，请按照 [SECURITY.md](../SECURITY.md) 中的流程私下报告。
