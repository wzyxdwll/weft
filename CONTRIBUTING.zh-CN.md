# 参与 Weft 贡献

[English](CONTRIBUTING.md) | **简体中文**

欢迎参与 **Weft** 的共建！开发前请一并阅读 [AGENTS.md](AGENTS.md) 了解各 crate 边界与语言不变量。

---

## 本地开发环境

- **最低支持 Rust 版本（MSRV）**：`1.89`（日常开发通过 [rust-toolchain.toml](rust-toolchain.toml) 跟踪 `stable`）。
- **Windows**：安装 **Visual Studio Build Tools**（勾选 **使用 C++ 的桌面开发**）。
- **Linux**：安装 GUI/GPU 开发头文件（与 `.github/workflows/ci.yml` 保持一致）：
  ```bash
  sudo apt-get update
  sudo apt-get install -y libwayland-dev libxkbcommon-dev libvulkan-dev libfontconfig1-dev pkg-config
  ```
- **macOS**：安装 Xcode Command Line Tools（`xcode-select --install`）。

验证本地环境：

```bash
cargo test --workspace --locked
cargo run --locked -p weft-cli -- run examples/counter/app.wf
```

---

## 提交前代码检查

提 Pull Request 前请确保以下命令全部通过：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p weft-engine --locked
cargo check -p weft-render --no-default-features --locked
cargo run --locked -p weft-cli -- check examples/counter/app.wf
cargo run --locked -p weft-cli -- ir examples/counter/app.wf
```

如果修改了任何 `Cargo.toml` 或 `Cargo.lock`，还需运行引擎依赖门禁（需 bash；Windows 上请用 Git Bash）。只要任一依赖树包含 `winit`、`wgpu`、`vello`、`parley` 或 `pollster`，检查就会失败：

```bash
(
  set -o pipefail
  normal=$(cargo tree -p weft-engine -e normal --locked --quiet --color never --prefix none) || exit $?
  all_targets=$(cargo tree -p weft-engine -e normal,build,dev --target all --locked --quiet --color never --prefix none) || exit $?
  printf '%s\n' "$normal" "$all_targets" |
    awk '$1 ~ /^(winit|wgpu|vello|parley|pollster)$/ && !seen[$1,$2]++ {
      print "forbidden weft-engine dependency: " $0
      bad = 1
    }
    END { exit bad + 0 }'
)
```

- **锁文件策略**：根 `Cargo.lock` 纳入 Git 跟踪以保证可复现构建，仅在有意变更依赖时更新。
- **回归测试**：修复 `weft-syntax`、`weft-compiler`、`weft-runtime`、`weft-engine`、`weft-layout` 或 `weft-render` 的缺陷时，请补充对应的单元测试。
- **GPU 冒烟测试**：涉及 `weft-render`（`gpu` feature）或 `winit` 事件循环的改动，请在桌面环境实测 `weft run examples/counter/app.wf` 并在 PR 中注明系统与 GPU 后端。布局或文本测量的改动，还应把 `weft run examples/checklist/app.wf` 的窗口宽度从 900 逻辑像素调到 360 再调回：较长的任务标题应换成更多行，调回后画面应与最初一致。主题相关的改动，还应在 `weft run` 和 `weft dev` 中切换清单示例的主题。涉及焦点、键盘、`TextInput`、IME、`ScrollView` 或嵌入 API 的改动，还应实测 `cargo run --locked -p weft-host --example todo`（键入文本、编辑键与 IME；Tab、Enter、Space 与 Escape；滚轮滚动与 Tab 滚入视口；主题切换；重启后的持久化），并带 `-- --watch` 验证一次样式编辑和一次无效保存。
- **交互脚本**：`cargo run --locked -p weft-cli -- play examples/counter/app.wf examples/counter/app.play` 在无窗口下运行一份脚本；`cargo test --workspace` 会运行全部 `examples/*/*.play`，因此示例行为改变时要同步更新其脚本。

---

## 提交规范与设计提案（RFC）

使用 [Conventional Commits](https://www.conventionalcommits.org/) 风格：

- `feat(syntax): add #hex color literal parsing`
- `fix(runtime): clear stale subscriptions on effect rerun`
- `docs(architecture): separate implemented and target diagrams`

涉及 `.wf` 语法、样式语义、模块解析、响应式调度、热重载状态身份或公共 FFI/ABI 的变更，请先按 [docs/rfcs/0000-template.md](docs/rfcs/0000-template.md) 在 `docs/rfcs/` 提交简短设计说明。

---

## 双语文档协作

外部贡献者**无需**强行同时维护中英文文档：PR 中更新英文主文档（`*.md`）并注明受影响的文档即可，由维护者在合入前后统一同步 `*.zh-CN.md`。

---

## 贡献协议声明

除非你明确另行说明，否则你主动提交纳入 Weft 的任何贡献（依 Apache-2.0 定义）都将默认以 **`MIT OR Apache-2.0`** 双协议许可发布，不附加其他额外条款。
