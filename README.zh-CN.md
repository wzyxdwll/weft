# Weft

[English](README.md) | **简体中文**

> **实验性原型 · M0–M3c**　桌面 GPU 示例包含双文件计数器、三文件清单应用，以及基于实验性 `weft-host` 嵌入 crate 托管的持久化双文件 Todo 应用。M3a 新增带 `prop`、回调与插槽的组件组合、`if`/`else` 与带键 `for` 控制流、记录与列表、上下文、生命周期钩子及表达式运算符；M3b 新增 `option<T>` 可选值、支持宽度感知文本换行的弹性尺寸，以及带响应式主题成员的主题令牌；M3c 新增焦点与键盘激活、支持 IME preedit/commit 的单行 `TextInput`、支持裁剪与滚轮滚动的 `ScrollView`，以及带宿主事件和异步宿主数据桥的实验性 `weft-host` 嵌入 crate。M4 的首个工作包新增条件表达式与条件 `.use(...)` 样式，第二个工作包新增帧耗时记录与无头交互脚本，第三个工作包新增静态视觉效果：渐变背景、`opacity`、`clip` 与 `shadow`。编译器校验模块图、解析样式继承与模块导入并产出可执行程序，无窗口引擎用带作用域的 Signals 和 Taffy 求值构帧，Vello 负责绘制原生窗口。

**Weft** 是一个采用 **MIT OR Apache-2.0** 彻底开源的项目，使用 **Rust** 构建 **GPU 优先的声明式 UI 框架** 与专属 **`.wf` UI 语言**，长期面向桌面生产力工具、数据密集型软件与多端跨平台应用。

---

## 当前可运行能力

直接运行当前的原生 GPU 示例（[examples/counter/app.wf](examples/counter/app.wf)、[examples/checklist/app.wf](examples/checklist/app.wf)，以及 Rust 托管的 Todo 示例 [examples/todo/app.wf](examples/todo/app.wf) + [crates/weft-host/examples/todo.rs](crates/weft-host/examples/todo.rs)）：

```bash
# 运行全工作区单元测试
cargo test --workspace --locked

# 启动原生 GPU 窗口（计数器与清单示例已在 Windows x64 实测交互运行）
cargo run --locked -p weft-cli -- run examples/counter/app.wf
cargo run --locked -p weft-cli -- run examples/checklist/app.wf

# 视觉效果示例：渐变、阴影、裁剪与不透明度
cargo run --locked -p weft-cli -- run examples/effects/app.wf

# 在运行窗口中监听入口和导入的模块
cargo run --locked -p weft-cli -- dev examples/counter/app.wf
cargo run --locked -p weft-cli -- dev examples/checklist/app.wf

# 通过实验性 `weft-host` 嵌入 crate 运行持久化 Todo 示例
cargo run --locked -p weft-host --example todo
# 开启 `.wf` 热重载监听，并可选指定自定义任务文件路径
cargo run --locked -p weft-host --example todo -- --watch
cargo run --locked -p weft-host --example todo -- --watch path/to/tasks.txt

# 运行语法 + 语义诊断（类型检查、环依赖、未定义名称、禁止修改 derived）
cargo run --locked -p weft-cli -- check examples/counter/app.wf
cargo run --locked -p weft-cli -- check examples/checklist/app.wf
cargo run --locked -p weft-cli -- check examples/todo/app.wf
cargo run --locked -p weft-cli -- check examples/effects/app.wf

# 查看无头初始帧快照、入口 AST 或已校验的可执行 IR
cargo run --locked -p weft-cli -- snapshot examples/counter/app.wf
cargo run --locked -p weft-cli -- snapshot examples/checklist/app.wf
cargo run --locked -p weft-cli -- snapshot examples/todo/app.wf
cargo run --locked -p weft-cli -- ast examples/counter/app.wf
cargo run --locked -p weft-cli -- ir examples/counter/app.wf

# 用交互脚本在无窗口下驱动程序
cargo run --locked -p weft-cli -- play examples/counter/app.wf examples/counter/app.play
cargo run --locked -p weft-cli -- play examples/effects/app.wf examples/effects/app.play
# 窗口关闭时打印帧耗时（窗口线程上的 CPU 时间）
cargo run --locked -p weft-cli -- run examples/counter/app.wf --frame-stats
```

计数器的视图和点击动作位于 [app.wf](examples/counter/app.wf)，配色、边框和内边距位于 [styles.wf](examples/counter/styles.wf)。清单示例由 [app.wf](examples/checklist/app.wf)、[widgets.wf](examples/checklist/widgets.wf) 和 [styles.wf](examples/checklist/styles.wf) 组成：可尝试勾选、删除和新增任务，点击 `Hide Done` / `Show All` 观察已挂载与已卸载行计数变化，以及点击 `Scope: Work` 切换注入到每一行的上下文标签。还可以点击 `Light Theme` / `Dark Theme` 在不卸载任务行的前提下切换主题，点击任务标题通过 `option` 显示当前选中任务，以及收窄窗口观察长任务标题在行内自动换行。

Todo 示例将 [examples/todo/app.wf](examples/todo/app.wf)、[examples/todo/styles.wf](examples/todo/styles.wf) 与基于实验性 `weft-host` 嵌入 crate（`Program`、`App`、`AppHandle`、`Context`，见 [RFC 0010](docs/rfcs/0010-embedding-api-and-host-bridge.md)）编写的原生 Rust 宿主（[crates/weft-host/examples/todo.rs](crates/weft-host/examples/todo.rs)）配合运行。启动时终端会打印纯文本任务文件路径（默认为 `<temp_dir>/weft-todo.txt`，也可在 `--` 后传入自定义路径），并在后台线程中异步加载与保存任务。可尝试在输入框中键入新任务（含方向键、Home/End、Backspace/Delete 与 IME preedit/commit），按 Enter 或点击 `Add` 添加条目，用 Tab / Shift+Tab 切换焦点并用 Enter 或 Space 激活聚焦按钮，按 Escape 清除焦点（再次按 Escape 关闭窗口），用鼠标滚轮滚动长列表或用 Tab 将视口外条目滚入视口，切换完成状态与 `Light Theme` / `Dark Theme` 主题，然后重启应用验证持久化；传入 `-- --watch` 可在运行时热重载 `.wf` 修改。[demo.wf](examples/todo/demo.wf) 代替 Rust 宿主，使 `weft play` 能针对同一视图运行 [demo.play](examples/todo/demo.play)。`check`、`ir`、`snapshot`、`play` 和 `run` 会校验入口及其依赖。`ast` 展示指定文件的语法树。

视觉效果示例由 [examples/effects/app.wf](examples/effects/app.wf) 与 [styles.wf](examples/effects/styles.wf) 组成，每种[视觉效果](docs/language.zh-CN.md#视觉效果)下方标注其取值：线性与径向渐变、渐变按钮、阴影、圆角处的裁剪、半透明分组以及条件不透明度，并提供深浅两套主题。

**当前范围**

- 支持 `Column`、`Row`、`Text`、`Button`、`TextInput`、`ScrollView` 六个内置元素。每次重绘读取解析后的样式和响应式值，重建 Taffy 布局树和显示列表。
- 样式属性包含渐变背景、`opacity`（半透明元素最多 3 层嵌套）、`Column` 与 `Row` 上的 `clip` 以及 `shadow`（[RFC 0014](docs/rfcs/0014-static-visual-effects.md)）。渲染器对阴影模糊做近似；超出其 GPU 缓冲区的帧为空白且不报错（[威胁模型](docs/threat-model.zh-CN.md#六假设与已知缺口)）。
- M2a 与 M2b 的实现均已通过 Windows、Ubuntu、macOS 及 Rust 1.89 MSRV CI。计数器与清单示例的原生 GPU 均在 Windows x64 本地验证。[M2a CI](https://github.com/wzyxdwll/weft/actions/runs/46645702839) · [M2b CI](https://github.com/wzyxdwll/weft/actions/runs/46647043561)
- 在 `weft dev` 中点击 +1，再修改 `styles.wf` 的卡片背景，窗口会带着当前计数重绘。保存无效样式时，终端会报告文件位置，按钮仍可操作。M2.5 在不改变语言与视觉表现的前提下，将执行迁至经校验的可执行程序和无窗口 `weft-engine` crate；M3a 新增了组件组合、插槽、控制流、记录、列表、回调、上下文与生命周期钩子，M3b 新增了 `option<T>` 可选值、带宽度感知文本换行的弹性尺寸和主题令牌，M3c 新增了焦点与键盘激活、支持 IME preedit/commit 的 `TextInput`、支持裁剪与滚轮滚动的 `ScrollView`，以及带宿主事件和异步宿主数据桥的实验性 `weft-host` 嵌入 crate。详见[路线图](ROADMAP.zh-CN.md)。

## 无头调试

```bash
cargo run --locked -p weft-cli -- check examples/counter/app.wf --format json
cargo run --locked -p weft-cli -- snapshot examples/counter/app.wf
cargo run --locked -p weft-cli -- snapshot examples/counter/app.wf --node 'view[0].3.2' --explain hover_bg
```

第一条命令输出一份 JSON 报告，每条诊断指向所属文件及其 UTF-8 字节区间。第二条列出初始帧中的节点路径、标签和求值后的文字。第三条查询 Reset 按钮。它的常态填充为 `#991b1bff`，悬停填充 `#475569ff` 来自 `styles.wf` 中的 `btn`。快照给出按钮的布局框、内容框和命中框，单位为逻辑像素。传入 `--viewport 480x320` 可检查其他尺寸。详见[机器可读调试输出](docs/architecture.zh-CN.md#机器可读调试输出)。快照不打开窗口也不申请 GPU 设备，它使用与窗口相同的 Parley 文本引擎测量文字，而 `weft-render` 仅在启用 `gpu` feature 时构建该引擎，因此构建 `weft-cli` 仍会编译 GPU 依赖栈。

`weft play <file.wf> <script>` 在无窗口下运行程序并执行脚本中的步骤：指针、按键、IME 与滚轮输入，以及检查文字、焦点、节点和运行时错误的 `expect` 行。与 `weft snapshot` 不同，它会提交帧，因此生命周期钩子会运行。它使用同一个文本引擎，因此尺寸取决于已安装的字体。每个示例的入口旁都有一份脚本（[计数器](examples/counter/app.play)、[清单](examples/checklist/app.play)、[Todo](examples/todo/demo.play)、[视觉效果](examples/effects/app.play)），`cargo test --workspace` 会运行它们。详见 [RFC 0013](docs/rfcs/0013-frame-timing-and-headless-scripts.md)。

`weft run --frame-stats` 与 `weft dev --frame-stats` 在窗口无错误关闭时打印一个按帧阶段给出分位数的 JSON 对象，`weft play --frame-stats` 则把其各阶段的统计加入输出。这些都是窗口线程上的 CPU 时间：提交阶段在命令入队时结束，不测量 GPU 时间。窗口按需重绘，因此两帧之间的间隔并不是帧率。

---

## 初衷、目的与愿景

### 初衷（Why Weft）
跨平台 UI 开发长期难以同时兼顾：**原生级资源效率**（冷启动、内存与稳定帧率）、**彻底宽松的开源协议**，以及**简洁无样板的声明式写法**（避免 CSS 权重层叠与手写 Rust UI 时的 `Rc<RefCell<_>>` 借用负担）。

如今 Rust 社区已沉淀出 `wgpu`、`vello`、`taffy`、`parley`、`accesskit` 等高质量模块化图形与排版底座，Weft 希望将这些原生积木与一门极简、专精 UI 的 `.wf` 语言结合起来。

### 目的（Our Purpose）
1. **专属 `.wf` UI 语言**：一等公民 `prop`/`state`/`derived` 响应式、前置链式样式修饰符（挂在 `{` 前）、确定性样式复用与统一 `.wf` 模块化——对人类与 AI 助手同样清晰无歧义。
2. **Rust + GPU 优先底座**：基于 `wgpu` + `vello` 原生 2D 矢量渲染与 `weft-runtime` Signals，不依赖浏览器或 JVM 运行时。
3. **面向三大高要求场景演进**：按清晰分层逐步支撑桌面生产力工具、数据密集型软件（虚拟化表格与图表）及多端应用（Windows / macOS / Linux，以及后续 Android / iOS）。

### 长期目标 *（待验证目标，非当前实测数据）*
- 在已预热的桌面计数器上，`weft dev` 从保存样式到提交更新帧的目标为 `<100ms`。
- 发布期 AOT 编译后目标达到基准应用冷启动 `<50ms`、常驻内存 `<30MB` 与稳定 120Hz 帧率（将在 AOT 与性能剖析器落地后，按明确硬件、GPU 后端、负载与分位数口径实测公布）。

---

## 计数器的样式与模块

命名参数提供基础值。样式块内的 `use:`、元素上的 `.use(...)` 和单个修饰符都在书写位置生效。每个属性最后一次写入的值决定结果。`.use(if cond { a } else { b })` 按状态选择命名样式（[RFC 0012](docs/rfcs/0012-conditional-expressions.md)）。示例中的 Reset 继承普通按钮的字号、圆角和悬停色，再单独覆盖背景色。完整属性表、参数范围和路径规则见 [RFC 0002](docs/rfcs/0002-wf-style-and-modules.md)。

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
    width: 88
    size: 15
    color: #f8fafc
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
            Text("Doubled: {doubled}  |  Step: {step}").size(15).color(#94a3b8)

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

## Workspace 结构

```text
weft/
├── crates/
│   ├── weft-syntax/     # `.wf` 词法分析器、容错解析器、AST
│   ├── weft-compiler/   # 语义校验、模块加载、样式与依赖 IR
│   ├── weft-runtime/    # Arena 索引细粒度响应式 Signals 运行时
│   ├── weft-layout/     # 基于 `taffy` 的 Flexbox 布局封装
│   ├── weft-render/     # `DisplayList` IR + `gpu` feature（`wgpu`/`vello`/`parley`）
│   ├── weft-lsp/        # 语言服务器分析宿主（stdio 协议层规划于 M10）
│   ├── weft-engine/     # 无窗口引擎：实例化、求值、构帧、输入提交与热重载
│   ├── weft-host/       # 实验性嵌入 API、原生窗口/GPU 宿主与开发期监听器（`examples/todo.rs`）
│   └── weft-cli/        # 基于 `weft-host` 的轻量命令行工具（`run` / `dev` / `check` / `ast` / `ir` / `snapshot` / `play`）
├── examples/
│   ├── counter/         # 原生 GPU 计数器（app.wf、styles.wf 和 app.play）
│   ├── checklist/       # 多文件清单示例（app.wf、widgets.wf、styles.wf 和 app.play）
│   ├── effects/         # 渐变、阴影、裁剪与不透明度（app.wf、styles.wf 和 app.play）
│   └── todo/            # 持久化 Todo 应用（app.wf、styles.wf、demo.wf 和 demo.play；Rust 宿主位于 crates/weft-host/examples/todo.rs）
├── docs/
│   ├── architecture.md / architecture.zh-CN.md
│   ├── language.md / language.zh-CN.md
│   ├── threat-model.md / threat-model.zh-CN.md
│   ├── benchmarks/      # 热重载实测耗时样本
│   └── rfcs/            # README.md、0000-template.md、RFC 0001–0013
├── AGENTS.md            # 人机共享工程规范
├── README.md / README.zh-CN.md
├── ROADMAP.md / ROADMAP.zh-CN.md
├── CONTRIBUTING.md / CONTRIBUTING.zh-CN.md
└── SECURITY.md
```

---

## 相关文档

- 架构说明（已实现 vs 目标）：[docs/architecture.zh-CN.md](docs/architecture.zh-CN.md)
- 语言参考：[docs/language.zh-CN.md](docs/language.zh-CN.md)
- 资源预算与威胁模型：[docs/threat-model.zh-CN.md](docs/threat-model.zh-CN.md)
- RFC 索引：[docs/rfcs/README.md](docs/rfcs/README.md)
- 演进路线（M0 ~ M13）：[ROADMAP.zh-CN.md](ROADMAP.zh-CN.md)
- 贡献指南：[CONTRIBUTING.zh-CN.md](CONTRIBUTING.zh-CN.md)
- 安全策略：[SECURITY.md](SECURITY.md)

---

## 开源协议

本项目采用以下任一协议双许可（你可自由选择其一）：

- Apache License, Version 2.0（[LICENSE-APACHE](LICENSE-APACHE)）
- MIT License（[LICENSE-MIT](LICENSE-MIT)）
