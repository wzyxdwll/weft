# Weft 演进路线图（生产级全端蓝图）

[English](ROADMAP.md) | **简体中文**

本文档规划 Weft 从实验性桌面 GPU 原型演进为**生产级跨平台 UI 框架**的分阶段路径，同时覆盖桌面生产力工具、数据密集型软件与五端应用（Windows / macOS / Linux / Android / iOS）。

> **性能目标口径说明**：下文出现的延迟、内存与帧率数字均为**验收目标**，而非当前实测值。后续基准测试必须附带硬件配置、操作系统、GPU 后端、具体负载、冷启动定义、RSS/GPU 内存口径及帧时间分位数（p50/p95/p99）。

---

## 核心架构边界（坚持不做）

- **不做 CSS 权重与全局层叠**：样式严格采用确定性的 `style` / `.use(...)` / 前置链式覆盖与 `theme` 令牌。
- **不造图灵完备的通用业务语言**：`.wf` 专注界面声明、样式、响应式绑定与轻量 UI 交互；重业务逻辑由 Rust（及未来 FFI 桥接的 Go / Python）承担。
- **不依赖 WebView / Electron**：全程原生 GPU 自绘。

---

## 第一阶段：语言内核与实时开发闭环（M0 ~ M3）

### M0 — Workspace 骨架与核心原语 ✅
- [x] 7-crate Rust Workspace（`weft-syntax` / `weft-compiler` / `weft-runtime` / `weft-layout` / `weft-render` / `weft-lsp` / `weft-cli`）
- [x] `.wf` 容错词法/解析器 + 语义校验（重名、类型、未定义名称、`derived` 环依赖、仅 `state` 可赋值、枚举/元素白名单）
- [x] Arena 索引 `weft-runtime` Signals、Push-Pull `Memo` 调度、按路径因果环裁剪与展开毒化（已实现，见 [docs/rfcs/0001-reactive-scheduling.md](docs/rfcs/0001-reactive-scheduling.md)）
- [x] `weft ast` / `weft check` / `weft ir` CLI 命令与单元测试

M0–M1 基线 `8924eee` 已通过 Windows、Ubuntu、macOS 和 Rust 1.89 MSRV CI。

### M1 — 首个原生 GPU 窗口跑通 ✅
- [x] `weft-layout` 接入 `taffy 0.16` Flexbox 布局引擎
- [x] `weft-render` 接入 `wgpu 30` + `vello 0.12` + `parley 0.13`（通过 `gpu` feature 隔离纯场景指令，支持 `Lost`/`Outdated`/`Timeout` 恢复）
- [x] `.wf` 内联动作块（`on_click: { count = count + step }`）
- [x] `weft run <file.wf>` 原生 `winit 0.30` 窗口、点击命中、悬停/按压/失焦状态清理与无头帧构建测试

### M2a — `.wf` 样式系统与跨文件模块 ✅

- [x] [RFC 0002](docs/rfcs/0002-wf-style-and-modules.md) 定义颜色、属性签名、覆盖顺序、导出可见性和模块资源上限。
- [x] 支持三种 sRGB 十六进制颜色、前置修饰链、`style` / `pub style`、多次 `use:` 继承和显式命名导入。
- [x] 编译器检测模块和样式环，将每个节点拍平为 `ResolvedStyle`。CLI 和 LSP 共用带文件来源的诊断，LSP 提供当前模块可见的样式名。
- [x] 双文件计数器通过无头布局、绘制指令及 Windows GPU 交互验证。常态、悬停、文字和边框样式由示例源码控制。

CLI 同时提供带版本号的 JSON 诊断和初始帧快照，可按节点查询几何、绘制颜色和样式来源。提交 `8fc4bd5` 已通过 Windows、Ubuntu、macOS 和 Rust 1.89 CI。[M2a CI](https://github.com/wzyxdwll/weft/actions/runs/46645702839)

### M2b — 保状态热重载（`weft dev`）✅

- [x] [RFC 0003](docs/rfcs/0003-hot-reload-state-identity.md) 定义组件身份、状态迁移及旧 effect 清理规则。
- [x] `weft dev <file.wf>` 监听入口、传递导入和缺失的依赖，后台线程在变更后重新检查模块图。
- [x] 帧提交成功时一起替换组件及命中区域，保留兼容状态。出现语法、语义、初始化或构帧错误时，当前显示的组件继续响应输入。
- [x] 自动化测试覆盖字段改名、类型变化、删除、资源释放及跳过帧提交时的点击。双文件计数器已在 Windows GPU 窗口验证改样式、保存无效内容、修复的完整过程。

M2b 实现提交 `b35aeb7` 已通过上述四项 CI。[M2b CI](https://github.com/wzyxdwll/weft/actions/runs/46647043561)

双文件计数器预热后，从保存样式到提交更新帧的目标为 100 ms 以内。在 Windows x64、GTX 1660 SUPER、Vulkan 上测得 80 次保存的 P50 为 19.51 ms，P95 为 40.02 ms。[测量条件与原始样本](docs/rfcs/0003-hot-reload-state-identity.md#warm-save-to-submit-timing)

### M2.5 — 底座重构（仅重构）✅
- [x] **行为基线表征**：确定性帧黄金测试（模拟文本测量）、求值与诊断一致性表、动作失败表征与 CLI JSON 契约测试
- [x] **源码位置**：表达式与模板插值字节区间、不产生衍生错误的词法恢复，以及 `path:line:col` CLI 文本诊断
- [x] **经校验的可执行 IR**：仅当整个模块图无诊断错误时产出可执行程序。LSP 分析宿主仍提供部分分析结果，`ast` 输出单个文件恢复后的语法树。
- [x] **宿主接入可执行 IR**：`weft run`、`weft dev` 与 `weft snapshot` 基于经校验的 IR 执行
- [x] **无窗口 `weft-engine` Crate**：将实例化、求值、构帧、输入提交与热重载状态迁移抽离至无窗口 `weft-engine` crate
- [x] **语言与安全文档**：[语言参考](docs/language.zh-CN.md)、[资源预算与威胁模型](docs/threat-model.zh-CN.md)

坚持不做（Non-goals）：不修改 `.wf` 语法或语义、不改变视觉表现、不改动响应式调度器。

六项均已实现，并在 Windows x64 上通过本地验证矩阵。引擎抽离后，原生 `run` 与 `dev` 冒烟测试已在 Windows x64（AMD Radeon 显卡，Vulkan 后端）上通过。合并结果 `451a41a` 已通过上述四项 CI。[M2.5 CI](https://github.com/wzyxdwll/weft/actions/runs/47053541219)

### M3a — 组件组合、控制流与宿主契约 ✅
- [x] **宿主 API 与类型系统 RFC**：[RFC 0006](docs/rfcs/0006-data-types-and-host-contract.md) 定义宿主契约与类型系统扩展；M3a 实现了 `props`、回调、`list`、`record` 与根组件 prop 默认值，`option<T>` 值已在 M3b 实现，宿主事件已在 M3c 实现
- [x] **实例身份**：跨组件树、控制流、更新与热重载的稳定实例身份（[RFC 0007](docs/rfcs/0007-components-and-control-flow.md)）
- [x] **响应式运行时 RFC**：响应式所有权作用域、带世代校验的槽位回收与按需相等性截断（[RFC 0005](docs/rfcs/0005-reactive-scopes.md)）
- [x] **组件组合与插槽**：子 `component` 调用、响应式 `prop` 传递、回调绑定，以及默认、具名与转发**插槽（`slot`）**（[RFC 0007](docs/rfcs/0007-components-and-control-flow.md)）
- [x] **Context 与生命周期**：跨层级 `context` 注入（`provide`/`inject`）与 `on_mount` / `on_unmount` 生命周期钩子（[RFC 0007](docs/rfcs/0007-components-and-control-flow.md)）
- [x] **控制流与表达式**：`if / else`、带 `key` 的 `for item in list`（[RFC 0007](docs/rfcs/0007-components-and-control-flow.md)），以及比较、逻辑与一元运算符（[RFC 0004](docs/rfcs/0004-expression-operators.md)）

六项均已实现，并在 Windows x64 上通过本地验证矩阵。计数器与清单示例的原生 `run` 与 `dev` 冒烟测试已在 Windows x64（AMD Radeon 显卡，Vulkan 后端）上通过。合并结果 `38da3b0` 已通过上述四项 CI。[M3a CI](https://github.com/wzyxdwll/weft/actions/runs/47485052361)

### M3b — 可选值、弹性布局与主题 ✅
- [x] **可选值**：`option<T>`（`none`、`some(x)`、`is_some`/`is_none`/`unwrap_or` 与模式绑定 `if some(x) = expr`）（[RFC 0006](docs/rfcs/0006-data-types-and-host-contract.md)）
- [x] **弹性布局与文本测量**：Flex `grow`/`shrink` 与 `min_*`/`max_*` 边界配合单遍宽度感知文本测量（[RFC 0009](docs/rfcs/0009-flex-sizing-and-text-measurement.md)）
- [x] **主题令牌**：响应式 `theme` 声明、15 项内置视觉令牌、样式中的令牌引用以及组件 `theme = expr` 成员，支持不重建组件树实时切换主题并将当前视觉默认值迁入主题（[RFC 0008](docs/rfcs/0008-theme-tokens.md)）
- [x] **验收标准**：带亮/暗色主题切换、`option` 选中状态与可换行任务行的清单示例

四项均已实现，并在 Windows x64 上通过本地验证矩阵。计数器与清单示例的原生 `run` 与 `dev` 冒烟测试（包括清单的主题切换和把窗口缩窄到 360 逻辑像素）已在 Windows x64（NVIDIA GeForce RTX 3080 Laptop GPU，Vulkan 后端）上通过。合并结果 `eb11e91` 已通过上述四项 CI。[M3b CI](https://github.com/wzyxdwll/weft/actions/runs/48006178086)

### M3c — 交互、输入、滚动与宿主桥接 ✅
- [x] **宿主事件**：已绑定根组件 `action` prop 的宿主事件投递（[RFC 0006](docs/rfcs/0006-data-types-and-host-contract.md)、[RFC 0010](docs/rfcs/0010-embedding-api-and-host-bridge.md)）
- [x] **焦点与键盘激活**：交互控件的焦点管理、带焦点环的线性 Tab / Shift+Tab 导航、Escape 清除焦点以及 Enter/Space 键盘激活（[RFC 0011](docs/rfcs/0011-focus-keyboard-textinput-scrollview.md)）
- [x] **基础输入与滚动原语**：受控单行 `TextInput` 及 `bind:` 语法糖（键盘输入、光标、Backspace/Delete 及行内 IME preedit/commit；富文本编辑与覆盖预编辑区间的候选框定位留在 M5）与垂直 `ScrollView`（绘制与圆角命中测试裁剪、滚轮滚动及 Tab 滚入视口）（[RFC 0011](docs/rfcs/0011-focus-keyboard-textinput-scrollview.md)）
- [x] **嵌入 API 与宿主异步数据桥接**：实验性公开 `weft-host` 嵌入 API（`Program`、`App`、`AppHandle`、`Context`），提供宿主事件与线程安全写入/补丁队列；异步任务状态与取消通过普通根 `prop` 和事件表达（[RFC 0010](docs/rfcs/0010-embedding-api-and-host-bridge.md)）
- [x] **验收标准**：带亮暗主题切换、可键盘新增条目、滚动长列表、切换完成状态并异步持久化的 Todo 桌面应用（`examples/todo/` 与宿主 `crates/weft-host/examples/todo.rs`）

五项均已实现，并在 Windows x64 上通过本地验证矩阵。原生冒烟测试已在 Windows x64（NVIDIA GeForce RTX 3080 Laptop GPU，Vulkan 后端）上通过：计数器与清单示例的 `run` 与 `dev`，以及 Todo 示例的文本输入、编辑键、微软拼音组字、键盘导航、滚轮滚动、主题切换、重启后的持久化与 `--watch` 重载。合并结果 `ba91e47` 已通过上述四项 CI。[M3c CI](https://github.com/wzyxdwll/weft/actions/runs/50969292009)

---

## 第二阶段：视觉管线、帧剖析、桌面原生集成与数据基建（M4 ~ M6）

### M4 — 完整 2D 视觉管线、媒体、动画与早期帧剖析
- [x] **条件表达式与条件样式**：`if` 表达式与条件 `.use(...)`，使同一个元素可随状态改变标签与样式并保留焦点（[RFC 0012](docs/rfcs/0012-conditional-expressions.md)）
- [x] **视觉特效**：`clip`（对应 CSS `overflow: clip`）、`opacity` 层、线性/径向 `Gradient` 与高斯模糊阴影（`draw_blurred_rounded_rect`）（[RFC 0014](docs/rfcs/0014-static-visual-effects.md)）
- [ ] **媒体与矢量**：PNG / JPEG / WebP 异步解码与 GPU 纹理缓存、SVG 矢量图标
- [ ] **自定义 `Canvas` 逃生舱**：直接向 `DisplayList` / Vello 路径绘图的 2D 接口（用于图表与节点连线）
- [ ] **动画系统**：基于 VSync 的 `.animate(duration, easing)` 过渡与物理弹簧动画
- [x] **早期性能采集与无头测试框架**：内置轻量帧耗时采集（按阶段记录窗口线程上的 CPU 时间，含布局、文本、绘制与队列提交；不测量 GPU 时间）与可扩展的无头交互测试器，使 M4 起所有帧率验收有数据支撑（[RFC 0013](docs/rfcs/0013-frame-timing-and-headless-scripts.md)）
- [ ] **验收标准**：包含图片卡片、阴影/渐变、SVG、动画与实时 `Canvas` 折线图的演示页，并输出实测帧时间分位数

### M5 — 完整事件系统、原生中文 IME 与桌面系统集成
- [ ] **事件传播**：捕获/冒泡、`stop_propagation` 与**指针捕获（Pointer Capture）**
- [ ] **富文本输入与原生 IME**：焦点树（作用域与自定义顺序）、全局/局部快捷键、选区（含双击/三击选词选行）、剪贴板、撤销/重做、多行文本编辑、字素簇（grapheme cluster）光标移动与完整双向文本编辑，以及 **Windows / macOS 原生中文 IME 候选框覆盖预编辑区间定位**
- [ ] **滚轮与拖拽**：触控板平滑滚动、按手势链式滚动、滚动条、键盘滚动、捏合缩放、应用内 Drag & Drop 与 **OS 外部文件拖入**
- [ ] **原生系统能力**：无边框自定义标题栏（CSD 兼容 Windows 贴靠）、多窗口共享状态、系统托盘、原生菜单栏、原生文件对话框与系统通知
- [ ] **验收标准**：带自定义标题栏、快捷键、中文输入法搜索框、文件拖入与多窗口联动的桌面工具原型

### M6 — 数据密集型与生产力布局基建
- [ ] **布局补全**：完整开放 `taffy` 的 **CSS Grid**、`Wrap`、绝对定位与 `Sticky` 吸顶
- [ ] **虚拟滚动**：**`VirtualList`**（渲染开销仅与可见项 + overscan 成正比，支持 10 万+ 行数据）
- [ ] **高性能 `DataGrid`**：行列双向虚拟化、固定表头/冻结列、排序、拖拽调列宽、单元格选区与行内编辑
- [ ] **生产力容器**：可拖拽分屏 **`SplitView`** 与 **`Overlay`** 叠层定位引擎（防溢出翻转、层级栈、点击外部关闭）
- [ ] **验收标准**：`SplitView` 内的 10 万行 × 20 列 `DataGrid` 实测平滑滚动与调列宽

---

## 第三阶段：无障碍组件库、国际化与 DevTools（M7 ~ M9）

### M7 — 官方无障碍组件库（`weft-kit`）
- [ ] **无障碍底座同步内置**：在编写每个组件时同步接入 `accesskit` 角色、标签、焦点与键盘语义（避免 M8 返工）
- [ ] **表单控件**：`Checkbox`、`Radio`、`Switch`、`Slider`、`NumberInput`、`Select / Dropdown`、可搜索 `ComboBox`、`DatePicker` 与表单校验
- [ ] **导航与数据**：`TreeView`、`Tabs`、`Accordion`、`Breadcrumb`、`CommandPalette`（`Ctrl+K`）与多视图路由栈
- [ ] **浮层与反馈**：`Dialog / Modal`、`Drawer`、`Popover`、`Tooltip`、`ContextMenu`、`Toast`、`Progress`、`Badge`、`Skeleton`
- [ ] **验收标准**：完全基于 `weft-kit` 构建类 IDE / 数据库客户端 Showcase 应用，通过键盘与屏幕阅读器基础验证

### M8 — 国际化（i18n）与复杂排版打磨
- [ ] **i18n**：响应式多语言资源包、运行时无刷新切换、复数与本地化数字/日期格式化
- [ ] **复杂文本**：CJK 断行与标点优化、RTL 镜像布局、富文本段落选区复制
- [ ] **无障碍三端打磨**：Windows UIA / macOS NSAccessibility / Linux AT-SPI 全流程校验
- [ ] **验收标准**：Showcase 应用支持中/英/阿语实时切换与完整读屏操作

### M9 — 可视化 DevTools 与截图回归体系（`weft-devtools` & `weft-test`）
- [ ] **运行时 UI Inspector**：快捷键呼出审查面板，查看组件树、盒模型、拍平后的 `style` 链、Signals 依赖图与重绘高亮
- [ ] **可视化 Frame Profiler**：基于 M4 采集能力呈现实时 FPS 与 p95/p99 曲线
- [ ] **Golden 截图回归测试**：固定字体与固定 DPI 下的像素 Diff 基线，覆盖全套 `weft-kit`
- [ ] **验收标准**：`weft-kit` 全组件拥有无头行为测试与 Golden 视觉基线

---

## 第四阶段：工业级 IDE、AOT 原生编译与五端生态（M10 ~ M13）

### M10 — 工业级 IDE 工具链与编辑器插件
- [ ] `weft-syntax` 升级无损容错 CST（`rowan`）
- [ ] `weft-compiler` 接入 `salsa` 增量查询引擎
- [ ] `weft-lsp` 接入 `tower-lsp` stdio 协议：实时诊断、上下文补全（`(` / `.` / `.use(`）、悬停文档、跨文件跳转与重命名重构
- [ ] 发布 `weft fmt` 与 **VS Code / Zed 插件**（语法高亮、内置 `weft-lsp`、侧边预览）
- [ ] **验收标准**：VS Code 多文件 `.wf` 项目通过完整 LSP 协议自动化测试（诊断、补全、跨文件跳转、格式化与重命名）

### M11 — AOT 原生代码生成与跨语言宿主生态
- [ ] **AOT Rust 后端**：将 `.wf` 直接编译为强类型 Rust 代码（消除发布模式下的动态 `Value` 装箱与运行时 AST 解释开销）
- [ ] **跨语言宿主 FFI**：稳定 C-ABI 与异步状态桥，支持 **Go / Python / C++** 驱动 Weft UI
- [ ] **外部 GPU 纹理**：支持外部视频解码器、3D `wgpu` 视口与可选原生视图嵌入
- [ ] **验收标准**：独立 AOT 原生桌面基准程序输出可复现的冷启动、RSS/GPU 内存与帧时间报告，并附带 Go 驱动 Weft UI 官方示例

### M12 — 桌面 GPU/显示后端验证矩阵、打包与生态
- [ ] **桌面 GPU 与显示验证**：补齐 Windows（DX12/Vulkan）、macOS（Metal）、Linux（Wayland/X11）GPU 冒烟测试与多屏动态 DPI 打磨 *（在现有三端编译 CI 之上延伸）*
- [ ] **工程打包**：`weft.toml` 清单、静态资源内嵌与 `.msi`/`.exe`、`.app`/`.dmg`、`AppImage` 一键打包
- [ ] **生态与 Web 预览**：第三方 `.wf` 组件包规范、官方文档站点、公开基准测试方法与 WASM + WebGPU 在线预览后端
- [ ] **验收标准**：桌面三端产出可复现安装包并公开基准测试报告

### M13 — Android / iOS 一等公民移动端支持
- [ ] **移动端 GPU 后端**：打通 Android（`android-activity` + Vulkan/GLES）与 iOS（UIKit + Metal）的 `wgpu + vello` 渲染与 120Hz 显示适配
- [ ] **触控与手势引擎**：多点触控、滑动/长按/双击/捏合缩放、原生风格滚动惯性与边缘回弹（iOS Bounce / Android Edge Glow）、侧滑返回
- [ ] **移动端布局与输入**：`SafeArea` 安全区、软键盘弹起避让、移动端输入法与原生风格选区菜单
- [ ] **移动端原生能力桥接**：基于 JNI（Android）与 Swift/Obj-C FFI（iOS）的统一插件协议（权限、相机/相册、蓝牙、存储、分享、震动、推送与生命周期）
- [ ] **原生视图混排（PlatformView）**：在 Weft 场景中嵌入 Android `View` / iOS `UIView`
- [ ] **构建与真机热重载**：`weft build android / ios`（`.apk`/`.aab`、`.ipa`）与局域网真机 `weft dev`
- [ ] **验收标准**：同一套 `.wf` + Rust 示例工程在 Windows / macOS / Linux / Android / iOS 五端完成构建、启动及触控/IME/生命周期端到端验收

---

## 未排期

- [ ] **毛玻璃模糊**：移出 M4，因为它需要在两次 Vello 渲染之间增加一个额外的 GPU 通道
