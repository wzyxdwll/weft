# Weft

[English](README.md) | **简体中文**

> **当前状态：实验性原型（M0–M1）** —— 已实现可运行的桌面原生 GPU 计数器原型，包含 `.wf` 词法/语法/语义检查器、Arena Signals 细粒度响应式运行时、`taffy` Flexbox 布局与 `wgpu`/`vello`/`parley` GPU 矢量渲染。

**Weft** 是一个采用 **MIT OR Apache-2.0** 彻底开源的项目，使用 **Rust** 构建 **GPU 优先的声明式 UI 框架** 与专属 **`.wf` UI 语言**，长期面向桌面生产力工具、数据密集型软件与多端跨平台应用。

---

## 当前可运行能力

直接运行当前的原生 GPU 计数器示例（[examples/counter/app.wf](examples/counter/app.wf)）：

```bash
# 运行全工作区单元测试
cargo test --workspace --locked

# 启动原生 GPU 窗口（已在 Windows x64 实测交互运行）
cargo run --locked -p weft-cli -- run examples/counter/app.wf

# 运行语法 + 语义诊断（类型检查、环依赖、未定义名称、禁止修改 derived）
cargo run --locked -p weft-cli -- check examples/counter/app.wf

# 查看 AST 或响应式依赖图 IR
cargo run --locked -p weft-cli -- ast examples/counter/app.wf
cargo run --locked -p weft-cli -- ir examples/counter/app.wf
```

当前可运行的示例（`examples/counter/app.wf`）：

```weft
component Counter {
    prop title: string = "Weft Native GPU Counter"
    state count: int = 0
    state step: int = 1
    derived doubled: int = count * 2

    view {
        Column(gap: 16, padding: 32, align: center) {
            Text(title, size: 24, weight: bold)
            Text("Count: {count}", size: 36, weight: bold)
            Text("Doubled: {doubled}  |  Step: {step}", size: 15)

            Row(gap: 12) {
                Button("-1", on_click: { count = count - step })
                Button("+1", on_click: { count = count + step })
                Button("Reset", on_click: { count = 0 })
            }
        }
    }
}
```

**当前已知限制**：
- 目前仅支持 `Column`、`Row`、`Text`、`Button` 四个元素。
- `weft run` 通过 `weft-compiler` 校验后直接解释执行 AST；每次重绘都会重建 `TaffyTree` 与 `DisplayList`。
- `style`/`.use()` 样式块、`#hex` 颜色、跨文件 `import`、`weft dev` 热重载、`TextInput`、`ScrollView`、AOT 编译与移动端后端均属于 [ROADMAP.zh-CN.md](ROADMAP.zh-CN.md) 的规划项，尚未实现。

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
- 开发期 `<100ms` 保状态热重载（`weft dev`）。
- 发布期 AOT 编译后目标达到基准应用冷启动 `<50ms`、常驻内存 `<30MB` 与稳定 120Hz 帧率（将在 AOT 与性能剖析器落地后，按明确硬件、GPU 后端、负载与分位数口径实测公布）。

---

## 目标 `.wf` 语法预览 *（规划于 M2a）*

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
│   ├── weft-compiler/   # 语义校验、统一元素能力表、依赖图 IR
│   ├── weft-runtime/    # Arena 索引细粒度响应式 Signals 运行时
│   ├── weft-layout/     # 基于 `taffy` 的 Flexbox 布局封装
│   ├── weft-render/     # `DisplayList` IR + `gpu` feature（`wgpu`/`vello`/`parley`）
│   ├── weft-lsp/        # 语言服务器分析宿主（stdio 协议层规划于 M10）
│   └── weft-cli/        # `weft` 命令行工具（`run` / `check` / `ast` / `ir`）
├── examples/
│   └── counter/app.wf   # 当前可运行的原生 GPU 计数器原型
├── docs/
│   ├── architecture.md / architecture.zh-CN.md
│   └── rfcs/ (0000-template.md, 0001-reactive-scheduling.md)
├── AGENTS.md            # 人机共享工程规范
├── README.md / README.zh-CN.md
├── ROADMAP.md / ROADMAP.zh-CN.md
├── CONTRIBUTING.md / CONTRIBUTING.zh-CN.md
└── SECURITY.md
```

---

## 相关文档

- 架构说明（已实现 vs 目标）：[docs/architecture.zh-CN.md](docs/architecture.zh-CN.md)
- 演进路线（M0 ~ M13）：[ROADMAP.zh-CN.md](ROADMAP.zh-CN.md)
- 贡献指南：[CONTRIBUTING.zh-CN.md](CONTRIBUTING.zh-CN.md)
- 安全策略：[SECURITY.md](SECURITY.md)

---

## 开源协议

本项目采用以下任一协议双许可（你可自由选择其一）：

- Apache License, Version 2.0（[LICENSE-APACHE](LICENSE-APACHE)）
- MIT License（[LICENSE-MIT](LICENSE-MIT)）
