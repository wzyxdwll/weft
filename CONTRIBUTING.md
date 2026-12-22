# Contributing to Weft

**English** | [简体中文](CONTRIBUTING.zh-CN.md)

Thank you for your interest in contributing to **Weft**! Please also read [AGENTS.md](AGENTS.md) for architecture invariants and crate boundaries.

---

## Development Setup

- **MSRV**: Rust `1.89` (development tracks `stable` via [rust-toolchain.toml](rust-toolchain.toml)).
- **Windows**: Install **Visual Studio Build Tools** with the **Desktop development with C++** workload.
- **Linux**: Install system GUI/GPU development headers (matching `.github/workflows/ci.yml`):
  ```bash
  sudo apt-get update
  sudo apt-get install -y libwayland-dev libxkbcommon-dev libvulkan-dev libfontconfig1-dev pkg-config
  ```
- **macOS**: Xcode Command Line Tools (`xcode-select --install`).

Verify your local setup:

```bash
cargo test --workspace --locked
cargo run --locked -p weft-cli -- run examples/counter/app.wf
```

---

## Code Quality Checks

Run these checks before opening a Pull Request:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p weft-engine --locked
cargo check -p weft-render --no-default-features --locked
cargo run --locked -p weft-cli -- check examples/counter/app.wf
cargo run --locked -p weft-cli -- ir examples/counter/app.wf
```

If you change any `Cargo.toml` or `Cargo.lock`, also run the engine dependency gate (bash; on Windows use Git Bash). The gate fails if either dependency tree contains `winit`, `wgpu`, `vello`, `parley` or `pollster`:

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

- **Lockfile policy**: `Cargo.lock` is tracked in Git for reproducible builds. Only modify `Cargo.lock` when intentionally changing dependencies.
- **Regression tests**: Every bug fix in `weft-syntax`, `weft-compiler`, `weft-runtime`, `weft-engine`, `weft-layout`, or `weft-render` should include a unit test covering the failure case.
- **GPU smoke testing**: Changes to `weft-render` (`gpu` feature) or `winit` event handling should be tested interactively with `weft run examples/counter/app.wf` (note your OS and GPU backend in the PR description). Layout or text-measurement changes should also resize a `weft run examples/checklist/app.wf` window from 900 to 360 logical pixels wide and back: the long task title wraps onto more lines, and the first picture returns. Theme changes should also switch the checklist's theme in `weft run` and `weft dev`. Changes to focus, keys, `TextInput`, IME, `ScrollView` or the embedding API should also smoke-test `cargo run --locked -p weft-host --example todo` (typing, editing keys and IME; Tab, Enter, Space and Escape; wheel scrolling and scrolling into view; theme switching; persistence across a restart) and run it with `-- --watch` for a style edit and an invalid save.
- **Interaction scripts**: `cargo run --locked -p weft-cli -- play examples/counter/app.wf examples/counter/app.play` runs one without a window; `cargo test --workspace` runs every `examples/*/*.play`, so update a script when its example's behavior changes.

---

## Commit Convention & Design Changes

We follow [Conventional Commits](https://www.conventionalcommits.org/):

- `feat(syntax): add #hex color literal parsing`
- `fix(runtime): clear stale subscriptions on effect rerun`
- `docs(architecture): separate implemented and target diagrams`

For changes to `.wf` syntax, style semantics, module resolution, reactive semantics, hot-reload state identity, or public FFI/ABI, open a short RFC under `docs/rfcs/` using [docs/rfcs/0000-template.md](docs/rfcs/0000-template.md) before implementing.

---

## Bilingual Documentation

Contributors do **not** need to translate docs into Chinese. Update the English documentation (`*.md`) and note in your PR if Chinese docs (`*.zh-CN.md`) need syncing; maintainers handle translation synchronization before or right after merge.

---

## Licensing of Contributions

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Weft by you, as defined in the Apache-2.0 license, shall be dual-licensed under **MIT OR Apache-2.0**, without any additional terms or conditions.
