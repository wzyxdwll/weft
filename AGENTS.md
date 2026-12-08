# AGENTS.md

Shared engineering guidelines for human and AI contributors working in the **Weft** repository.

## Scope and Precedence

- These rules apply to the entire workspace rooted at this repository.
- Subdirectory `AGENTS.md` files (if added later) may narrow or extend rules for that subtree.
- Explicit user task instructions take precedence over general guidelines here unless they violate repository safety or correctness invariants.
- See [CONTRIBUTING.md](CONTRIBUTING.md) for human workflow details; keep both documents consistent rather than duplicating prose.

## Current Capabilities

- **Status**: Experimental M0–M3b prototype with styled desktop GPU examples (a two-file counter and a three-file checklist), scoped fine-grained Signals, components with props, callbacks and slots, `if`/`else` and keyed `for`, records, lists and `option<T>` values, contexts and lifecycle hooks, flex sizing with width-aware text wrapping, and theme tokens with a reactive theme member.
- **Implemented CLI commands**: `weft ast`, `weft check`, `weft ir`, `weft run`, `weft dev` and `weft snapshot` take a `.wf` entry path. `check --format json` emits file-indexed diagnostics. The headless snapshot supports node, viewport and style-source queries. See the [output contract](docs/architecture.md#machine-readable-debug-output).
- **Implemented `.wf` elements**: `Column`, `Row`, `Text`, `Button` (single source of truth: `weft_compiler::BUILTIN_ELEMENTS`).
- **Implemented styling and modules**. Three hex color forms, leading style modifiers, local/public styles, ordered `use:` inheritance and explicit cross-file style imports follow [RFC 0002](docs/rfcs/0002-wf-style-and-modules.md).
- **Implemented language**. Components with reactive `prop`s, callbacks and default/named/forwarded `slot`s, `if`/`else` (including `if some(x) = expr` pattern branches) and keyed `for` control flow, records, lists and `option<T>` values (`none`, `some(x)`, `is_some`, `is_none`, `unwrap_or`), reactive `context` (`provide`/`inject`), `on_mount`/`on_unmount` lifecycle hooks, comparison/logical/unary operators, six flex style properties (`grow`, `shrink`, `min_width`, `max_width`, `min_height`, `max_height`) with width-aware text measurement, and themes (`theme` / `pub theme` declarations, `theme.TOKEN` references, the `theme` type and `theme = expr` component members) follow [docs/language.md](docs/language.md), [RFC 0004](docs/rfcs/0004-expression-operators.md), [RFC 0006](docs/rfcs/0006-data-types-and-host-contract.md), [RFC 0007](docs/rfcs/0007-components-and-control-flow.md), [RFC 0008](docs/rfcs/0008-theme-tokens.md) and [RFC 0009](docs/rfcs/0009-flex-sizing-and-text-measurement.md).
- **Verification**. The M2a implementation (`8fc4bd5`) and M2b implementation (`b35aeb7`) passed Windows, Ubuntu, macOS and Rust 1.89 MSRV CI. CI exercises headless frame construction. Native GPU validation uses Windows x64. [M2a CI](https://github.com/wzyxdwll/weft/actions/runs/46645702839) · [M2b CI](https://github.com/wzyxdwll/weft/actions/runs/46647043561)
- **Hot reload**. The dev host watches the bounded import graph and migrates compatible typed states at frame submission. Source and evaluation errors keep the current generation interactive. See [RFC 0003](docs/rfcs/0003-hot-reload-state-identity.md).
- **Execution**. `run`, `dev` and `snapshot` execute the validated program, which exists only for an error-free module graph. The windowless `weft-engine` crate evaluates it and prepares frames; `weft-cli` hosts the window, fonts, GPU presentation and file watching.
- **Reference docs**. The implemented language is specified in [docs/language.md](docs/language.md); resource budgets and the threat model are in [docs/threat-model.md](docs/threat-model.md).
- **Planned capabilities** include host events, `TextInput`, `ScrollView`, CSS Grid exposure, LSP transport, AOT codegen and mobile backends.

## Crate Boundaries

Allowed dependency directions (must remain acyclic):

- `weft-syntax`: Zero external dependencies; lightweight, error-resilient lexer/parser/AST suitable for both compiler and LSP.
- `weft-compiler`: Depends only on `weft-syntax`. Owns semantic validation, the element registry, bounded module loading, style flattening and IR lowering. Use `analyze_entry()` for the project entry, `analyze_module()` for a selected dependency within that project, and `analyze_source()` for a single buffer.
- `weft-runtime`: Zero external dependencies; owns Arena-indexed Signals, ownership scopes with slot reuse, and reactive scheduling. Must not expose `Rc<RefCell<_>>` in public APIs.
- `weft-layout`: Depends on `taffy`; owns layout geometry and Flexbox/Grid computation.
- `weft-render`: Depends on `weft-layout`. Backend-agnostic `DisplayList`/`Color`/`PaintCommand` must stay usable with `--no-default-features`; GPU/windowing code stays gated behind the `gpu` feature.
- `weft-engine`: Depends on `weft-syntax`, `weft-compiler`, `weft-runtime`, `weft-layout` and `weft-render` without its `gpu` feature. Owns windowless runtime semantics: instantiation, evaluation and string budgets, frame preparation, committed input and reload migration. Must not depend on `winit`, `wgpu`, `vello`, `parley` or `pollster`; the host injects text measurement. Its API is workspace-internal and not stable.
- `weft-lsp`: Depends on `weft-syntax` and `weft-compiler`. Must not be depended on by `weft-cli`.
- `weft-cli`: Thin CLI and native host: window and event loop, GPU presentation, fonts, file watching and the snapshot JSON contract. Uses the reactive runtime only through `weft-engine`. Runtime semantics belong in `weft-engine` and shared language semantics in `weft-compiler`, not in `weft-cli`.

## Build and Validation

Run these before concluding any code change:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p weft-engine --locked
cargo check -p weft-render --no-default-features --locked
cargo run --locked -p weft-cli -- check examples/counter/app.wf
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

Changes touching GPU rendering, `wgpu` surface handling or `winit` events, including `weft-engine` changes that affect rendered output or `winit` input handling, must also be smoke-tested interactively with `cargo run -p weft-cli -- run examples/counter/app.wf` when a desktop display is available (record OS/GPU backend or explicitly note if not run). Changes to hot reload, in the `weft-cli` dev worker or in `weft-engine` reload migration, must also exercise `weft dev` with a valid style edit, an invalid save, an intervening click and a repair. Changes to layout or text measurement must also resize a `weft run` window of `examples/checklist/app.wf` from 900 to 360 logical pixels wide and back, and check that the long task title wraps onto more lines at 360 and that the first picture returns at 900. Changes to theme resolution must also switch the checklist's theme in `weft run` and in `weft dev`.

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
