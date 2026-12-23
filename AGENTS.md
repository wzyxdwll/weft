# AGENTS.md

Shared engineering guidelines for human and AI contributors working in the **Weft** repository.

## Scope and Precedence

- These rules apply to the entire workspace rooted at this repository.
- Subdirectory `AGENTS.md` files (if added later) may narrow or extend rules for that subtree.
- Explicit user task instructions take precedence over general guidelines here unless they violate repository safety or correctness invariants.
- See [CONTRIBUTING.md](CONTRIBUTING.md) for human workflow details; keep both documents consistent rather than duplicating prose.

## Current Capabilities

- **Status**: Experimental M0–M3c prototype with styled desktop GPU examples (a two-file counter, a three-file checklist, a two-file effects example and a two-file Todo app hosted via `weft-host`), scoped fine-grained Signals, components with props, callbacks and slots, `if`/`else` and keyed `for`, records, lists and `option<T>` values, contexts and lifecycle hooks, flex sizing with width-aware text wrapping, theme tokens with a reactive theme member, focus and keyboard activation, `TextInput` with IME preedit and commit, `ScrollView` with clipping and wheel scrolling, static visual effects, and the experimental `weft-host` embedding API with host events and asynchronous writes.
- **Implemented CLI commands**: `weft ast`, `weft check`, `weft ir`, `weft run`, `weft dev`, `weft snapshot` and `weft play` take a `.wf` entry path (`play` also takes a script path). `check --format json` emits file-indexed diagnostics. The headless snapshot supports node, viewport and style-source queries, and `weft play` drives a program without a window with an interaction script ([RFC 0013](docs/rfcs/0013-frame-timing-and-headless-scripts.md)). See the [output contract](docs/architecture.md#machine-readable-debug-output).
- **Implemented `.wf` elements**: `Column`, `Row`, `Text`, `Button`, `TextInput`, `ScrollView` (single source of truth: `weft_compiler::BUILTIN_ELEMENTS`).
- **Implemented styling and modules**. Three hex color forms, leading style modifiers, local/public styles, ordered `use:` inheritance and explicit cross-file style imports follow [RFC 0002](docs/rfcs/0002-wf-style-and-modules.md). Gradient backgrounds, `opacity`, `clip` and `shadow` follow [RFC 0014](docs/rfcs/0014-static-visual-effects.md).
- **Implemented language**. Components with reactive `prop`s, callbacks and default/named/forwarded `slot`s, `if`/`else` (including `if some(x) = expr` pattern branches) and keyed `for` control flow, records, lists and `option<T>` values (`none`, `some(x)`, `is_some`, `is_none`, `unwrap_or`), reactive `context` (`provide`/`inject`), `on_mount`/`on_unmount` lifecycle hooks, comparison/logical/unary operators, conditional expressions and conditional `.use(...)` styles, six flex style properties (`grow`, `shrink`, `min_width`, `max_width`, `min_height`, `max_height`) with width-aware text measurement, themes (`theme` / `pub theme` declarations, `theme.TOKEN` references, the `theme` type and `theme = expr` component members), focus and keyboard activation, `TextInput` (`bind:`, `on_change`, `on_submit`, `placeholder`, IME preedit and commit) and `ScrollView` (clipping, wheel scrolling and scrolling into view) follow [docs/language.md](docs/language.md), [RFC 0004](docs/rfcs/0004-expression-operators.md), [RFC 0006](docs/rfcs/0006-data-types-and-host-contract.md), [RFC 0007](docs/rfcs/0007-components-and-control-flow.md), [RFC 0008](docs/rfcs/0008-theme-tokens.md), [RFC 0009](docs/rfcs/0009-flex-sizing-and-text-measurement.md), [RFC 0011](docs/rfcs/0011-focus-keyboard-textinput-scrollview.md) and [RFC 0012](docs/rfcs/0012-conditional-expressions.md).
- **Verification**. The M2a implementation (`8fc4bd5`) and M2b implementation (`b35aeb7`) passed Windows, Ubuntu, macOS and Rust 1.89 MSRV CI. CI exercises headless frame construction. Native GPU validation uses Windows x64. [M2a CI](https://github.com/wzyxdwll/weft/actions/runs/46645702839) · [M2b CI](https://github.com/wzyxdwll/weft/actions/runs/46647043561)
- **Hot reload**. The dev host watches the bounded import graph and migrates compatible typed states at frame submission. Source and evaluation errors keep the current generation interactive. See [RFC 0003](docs/rfcs/0003-hot-reload-state-identity.md).
- **Frame timing**. `run`, `dev` and `play` accept `--frame-stats`, and `weft-host` offers `App::on_frame`. Times are CPU time on the window thread; GPU time is not measured (experimental).
- **Execution**. `run`, `dev`, `snapshot` and `play` execute the validated program, which exists only for an error-free module graph. The windowless `weft-engine` crate evaluates it and prepares frames; the experimental `weft-host` crate hosts the window, fonts, GPU presentation and file watching, and `weft-cli` runs `run` and `dev` through it.
- **Embedding (experimental)**. The `weft-host` crate runs a program in a native window for a Rust host: initial root props, writes and index-addressed patches from any thread, bound root callbacks delivered as events, and a fatal result plus a handler for non-fatal errors ([RFC 0010](docs/rfcs/0010-embedding-api-and-host-bridge.md)). Its API may change between milestones.
- **Reference docs**. The implemented language is specified in [docs/language.md](docs/language.md); resource budgets and the threat model are in [docs/threat-model.md](docs/threat-model.md).
- **Planned capabilities** include CSS Grid exposure, LSP transport, AOT codegen and mobile backends.

## Crate Boundaries

Allowed dependency directions (must remain acyclic):

- `weft-syntax`: Zero external dependencies; lightweight, error-resilient lexer/parser/AST suitable for both compiler and LSP.
- `weft-compiler`: Depends only on `weft-syntax`. Owns semantic validation, the element registry, bounded module loading, style flattening and IR lowering. Use `analyze_entry()` for the project entry, `analyze_module()` for a selected dependency within that project, and `analyze_source()` for a single buffer.
- `weft-runtime`: Zero external dependencies; owns Arena-indexed Signals, ownership scopes with slot reuse, and reactive scheduling. Must not expose `Rc<RefCell<_>>` in public APIs.
- `weft-layout`: Depends on `taffy`; owns layout geometry and Flexbox/Grid computation.
- `weft-render`: Depends on `weft-layout`. Backend-agnostic `DisplayList`/`Color`/`PaintCommand` must stay usable with `--no-default-features`; GPU/windowing code stays gated behind the `gpu` feature. It reads no clock and reports its frame stages to an optional observer.
- `weft-engine`: Depends on `weft-syntax`, `weft-compiler`, `weft-runtime`, `weft-layout` and `weft-render` without its `gpu` feature. Owns windowless runtime semantics: instantiation, evaluation and string budgets, frame preparation, committed input and reload migration. Must not depend on `winit`, `wgpu`, `vello`, `parley` or `pollster`; the host injects text measurement. It reads no clock and tells its host when a frame stage begins. Its API is workspace-internal and not stable.
- `weft-lsp`: Depends on `weft-syntax` and `weft-compiler`. Must not be depended on by `weft-host` or `weft-cli`.
- `weft-host`: Depends on `weft-syntax`, `weft-compiler`, `weft-engine`, `weft-layout`, `weft-render` with its `gpu` feature, and `winit`. Owns the experimental public embedding API (`Program`, `App`, `AppHandle`, `Context`): the window and event loop, GPU presentation, fonts, the dev file watcher, the host write queue, event delivery, error reporting, the frame recorder and statistics, and the text form of diagnostics. Re-exports the engine's host value, patch, event and error types, and uses the reactive runtime only through `weft-engine`. Runtime semantics belong in `weft-engine`, not in `weft-host`.
- `weft-cli`: Thin CLI over `weft-host`: argument parsing, the `check`, `ast` and `ir` output, the snapshot JSON contract, and the `weft play` script parser and runner. `run` and `dev` go through `weft-host`'s `Program` and `App`, and `weft-cli` holds no window, event-loop or file-watching code. Runtime semantics belong in `weft-engine`, shared language semantics in `weft-compiler` and host behavior in `weft-host`, not in `weft-cli`.

## Build and Validation

Run these before concluding any code change:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p weft-engine --locked
cargo check -p weft-render --no-default-features --locked
cargo run --locked -p weft-cli -- check examples/counter/app.wf
cargo run --locked -p weft-cli -- check examples/todo/app.wf
cargo run --locked -p weft-cli -- ir examples/counter/app.wf
```

Run `cargo test -p weft-engine --locked` to test the engine in isolation. A workspace build unifies the CLI and engine requests for `weft-render`, which can hide an engine dependency on a GPU-only API. Changes to any `Cargo.toml` or `Cargo.lock` must also pass the engine dependency gate, which CI runs on every build (bash; on Windows use Git Bash):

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

The example scripts (`examples/*/*.play`) run in `cargo test --workspace`; a change to an example's behavior must update its script. Scripts replace no native smoke test for the GPU, the system IME or the dev watcher.

Run `cargo test -p weft-host --locked` for changes to the embedding API. Its tests drive the windowless host core; a test calls `App::run` only when the call fails before an event loop exists, and no test opens a window.

Changes touching GPU rendering, `wgpu` surface handling or `winit` events, including `weft-engine` changes that affect rendered output or `winit` input handling, must also be smoke-tested interactively with `cargo run -p weft-cli -- run examples/counter/app.wf` when a desktop display is available (record OS/GPU backend or explicitly note if not run). Changes to hot reload, in the `weft-host` dev watcher or in `weft-engine` reload migration, must also exercise `weft dev` with a valid style edit, an invalid save, an intervening click and a repair. Changes to layout or text measurement must also resize a `weft run` window of `examples/checklist/app.wf` from 900 to 360 logical pixels wide and back, and check that the long task title wraps onto more lines at 360 and that the first picture returns at 900. Changes to theme resolution must also switch the checklist's theme in `weft run` and in `weft dev`. Changes to gradients, opacity, clips or shadows must also run `examples/effects/app.wf`: the hover on the gradient button, both switches, and a click inside and outside the rounded clip. Changes to focus, keys, `TextInput`, IME, `ScrollView` or the embedding API must also smoke-test the Todo example (`cargo run --locked -p weft-host --example todo`): typing, the editing keys and IME (preedit underline, candidate window near the caret, commit); Tab/Shift+Tab with the focus ring, Enter, Space and Escape (first clears focus, second closes the window); the mouse wheel (clipped items cannot be clicked) and scrolling into view on Tab; the theme switch; persistence across a restart; and with `-- --watch`, a valid style edit (clears focus and offsets) and an invalid save (keeps the active generation, focus and offsets).

## Language and Runtime Invariants

- **Style resolution**. Verify every reachable module, preserve file-local diagnostic spans, and apply imports and styles within the entry root and resource limits. Keep static style values in the compiler IR and evaluate surviving reactive arguments in `weft-engine`.

- **No silent semantic acceptance**: `weft check` must diagnose undefined identifiers, unknown types, type mismatches, unknown elements/arguments, invalid enum literals, `derived` dependency cycles, and assignments to non-`state` fields (`prop`/`derived`).
- **Deterministic numeric evaluation**: Integer literal overflow emits a syntax diagnostic; runtime integer ops use consistent semantics across debug and release; division by zero returns an explicit error instead of silently producing `0`.
- **Reactive runtime safety**: `SignalId`/`EffectId`/`ScopeId` must validate the owning `Runtime` identity and the slot generation, so a handle to a node freed by `dispose_scope` panics instead of reaching the slot's next occupant; every recorded dependency edge carries its source's generation and is checked before it is pulled, validated or unsubscribed; freed slots are reused only after the outermost batch, flush or callback ends; `dispose_scope` is iterative and refuses to run while a memo computes or while the scope or a descendant is current or owns a running effect ([RFC 0005](docs/rfcs/0005-reactive-scopes.md)); equality memos (`create_memo_eq`) keep their cached value and version when a recomputation is equal; re-running or self-disposing an effect/memo must leave no stale subscriptions; derived values must use pure `create_memo` (Push-Pull glitch-free on static, unequal-depth, and dynamic diamond graphs, iterative static-chain pulling, explicit dynamic cycle/depth errors); `create_effect` is for leaf side effects with per-path causal cycle pruning so independent acyclic updates coalesced with a capped cycle are still delivered; callback unwinds reset transient state and poison the runtime.
- **UI error handling**: Window/GPU startup errors propagate cleanly to CLI exit status instead of panicking with `expect`.

## Change and RFC Policy

- Bug fixes, internal refactors, tests, and documentation edits do **not** require an RFC.
- Changes affecting `.wf` grammar, module resolution, style semantics, reactive scheduling, hot-reload state identity, or public FFI/ABI **require** a short design note under `docs/rfcs/` using [docs/rfcs/0000-template.md](docs/rfcs/0000-template.md).

## Documentation and Compatibility

- Always distinguish **implemented today**, **experimental**, and **planned** features in docs.
- Performance targets must state measurement scope/conditions and never be presented as measured benchmarks until verified.
- `Cargo.lock` is tracked in Git; update it intentionally and verify `--locked` builds.
- Maintain declared workspace MSRV (`rust-version = "1.89"` in root `Cargo.toml`) unless intentionally bumped with CI update.
- When changing English docs (`*.md`), note translation impact for `*.zh-CN.md` (maintainers keep bilingual docs synchronized).

## Tool State and Reporting

- Never commit personal AI tool directories, local caches, or credentials (keep personal ignores in `.git/info/exclude`).
- Preserve existing unrelated user modifications in the working tree.
- Always report the exact commands actually executed and their real outcomes; never claim unexecuted checks passed.
