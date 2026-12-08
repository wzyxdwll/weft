# RFC 0002: Static styles and file modules

- **Status**: Implemented
- **Author(s)**: Weft contributors
- **Created**: 2026-12-01
- **Target Milestone**: M2a

## 1. Problem

In M1, the window runner selected the counter's palette, padding and radii. Reusing a button design required editing Rust. Authors need to inspect the resulting properties with `weft ir`. The compiler and the editor need the same answer even when definitions live in different files.

## 2. Proposed Semantics

### Syntax and values

```weft
import "./palette.wf" { base, emphasis }
pub style primary { use: base use: emphasis border: (1, #2468ac80) }
style compact { padding_y: 4 }
component Example {
    view { Column.padding(12) { Button("Save").use(primary).use(compact).bold() } }
}
```

Imports, styles and components are file-level declarations. Names use the existing ASCII identifier grammar. A hex token consumes `#` and the maximal following run of Unicode alphanumeric characters (Rust `char::is_alphanumeric`) and ASCII underscores. It requires exactly 3, 6 or 8 ASCII hexadecimal digits, case-insensitive. Invalid characters or lengths (including an empty run or four digits) produce a diagnostic covering the token. Three digits duplicate each nibble. Six digits supply RGB with alpha 255. Eight supply RGBA in that order. Channels are straight, unpremultiplied sRGB bytes with linear opacity. The paint adapter divides each channel by 255. Hex literals are style values. Component field types and arithmetic stay as in M1.

Style blocks contain ordered `property: value` entries. Whitespace including newlines separates tokens. A parenthesized comma-separated argument list supplies a tuple. Argument and import lists allow a trailing comma. The property signature determines the required arity. Modifiers follow the element name or its optional argument list, before a child block or at the end of a leaf. Each dot requires an identifier and parentheses, including the zero-argument `.bold()`. A closing child brace ends the element. The parser handles chains and tuples iteratively; `parse()` uses a default nesting limit of 64 and retains the existing hard nesting limit of 256.

| Property | Block value | Modifier arguments | Applies to |
| --- | --- | --- | --- |
| `padding`, `padding_x`, `padding_y`, `width`, `height`, `radius` | number | one number | all four elements |
| `bg` | hex | one hex | all |
| `border` | `(width, hex)` | width, hex | all |
| `hover_bg` | hex | one hex | Button |
| `size`, `color` | number, hex respectively | one corresponding literal | Text and Button |
| `bold` | boolean | zero, sets bold | Text and Button |
| `use` | style name | one style name | subject to the applied properties |

Static numeric values are decimal literals in logical pixels. Dimensions, padding, radius and border width are finite in [0, 1,000,000]. Font size is finite in (0, 10,000] and must remain positive after conversion to f32. Zero border width suppresses the stroke. Unknown keys, wrong arity, type, range, unsupported element/property combinations and unknown references are errors, including in unused definitions. Style values do not evaluate component expressions. Text and button labels use the padded content box. Borders are painted inside the box as a decoration. Hover uses the existing button hit target, including while pressed within it.

### Flattening

1. Collect local declarations and explicit imports in one module style namespace. Forward references work. Component and field names have separate namespaces.
2. Resolve each definition once. Start with every property absent. Walk entries left to right. At each `use:`, overlay the referenced definition's **present** properties. Multiple uses, repeated uses and repeated properties are legal. A repeated use reapplies its values at that position. A dependency graph may share a base without expanding its source or deduplicating applications. Any edge closing a cycle is an error at the reference. Inheritance uses an explicit traversal stack.
3. An element starts with its supported M1 named arguments. Existing duplicate named arguments remain errors. The visual base arguments are container `padding`, `width`, `height` and text `size`, `weight`. Container `gap` and `align` and button `on_click` retain their M1 roles. Constant legacy numeric expressions fold with the same saturating integer and checked floating-point operations as the runner. Weights lower to a typed enum. Reactive numeric expressions retain a checked binding to their argument. Validate the base even if a later modifier overrides it. Apply the modifier chain left to right with the same overlay operation. `padding` writes both axes, `padding_x` and `padding_y` each write one. `bold: false` selects regular. A later explicit write wins per field. For example, `Column(padding: p).padding_x(2)` still reads `p` for its vertical padding.
4. The IR stores one fixed set of typed slots per element. Absent properties take the engine's defaults; where a theme token covers a default, it comes from the element's active theme ([RFC 0008](0008-theme-tokens.md)). Nodes share no implicit style with their children. File declaration order gives no definition extra priority. The runtime never searches style names.

### Module resolution

An import contains a quoted literal path and a nonempty comma-separated list of names. Paths use literal characters between double quotes. Both slash directions are separators on every platform and repeated internal separators collapse. Resolve relative to the importing module's physical directory, using the canonical entry file's directory as the project root. Normalize dot segments and allow parent segments only within that root. Require an explicit lowercase `.wf` extension. Absolute, drive-qualified and UNC paths are errors. Reject control characters, Windows-reserved punctuation and device basenames, and ordinary segments ending in a dot or space. Filesystem resolution checks the canonical target stays within the root, including symbolic links and junctions. Both the entry and dependencies must be regular UTF-8 files. Entry I/O failure goes to the caller. A missing, inaccessible or invalid dependency yields a diagnostic on its import. Errors inside a readable dependency carry its own file identity and byte span.

Only locally declared `pub style` names can be imported. Private styles can be used by public styles in their defining file. Imported names are local bindings. Re-export requires a new public style definition. Multiple imports of disjoint names from one file share its parsed module. Duplicate imported names (even from the same file), duplicate definitions and local/import collisions are errors. Check all reachable files, including unselected definitions and components. Only entry components are runnable. Use iterative graph traversal for import cycles, including self-import. Every diagnostic blocks execution.

An import path must close on the same line. A raw CR or LF in an unfinished path produces a syntax diagnostic. During editing, the parser preserves the next recognizable top-level declaration. The module loader rejects other control characters in a path and escapes them in diagnostic text.

Bound each module to 1 MiB of UTF-8 input, the complete graph to 8 MiB, 128 distinct files, 4,096 import clauses and 64 files on any dependency path including the entry. Bound import paths to 1,024 bytes. The loader caps each read at the remaining allowance plus one byte for overflow detection. It charges invalid UTF-8 and partial I/O to the byte budget and caches failed reads by canonical identity. Limit violations produce diagnostics. The compiler accepts a source resolver so editors and tests can supply in-memory documents. Each source owns its spans and shares its file identity across diagnostics. Completions offer local and explicitly imported style names once per module.

## 3. Alternatives Considered

A global style registry would make a file's meaning depend on unrelated files. CSS specificity would require extra precedence rules for otherwise equivalent applications. Textually expanding inherited styles would multiply work on diamonds. Explicit names and cached fixed-size overlays give each application one predictable cost.

## 4. Compatibility & Migration Impact

Existing M1 element arguments, reactive fields, event handling and CLI entry points remain available. The example moves its visual design to a sibling file. Single-source analysis diagnoses unresolved imports and applies the per-file byte limit. Larger inputs can be split across dependencies within the graph budget. File-aware commands and the LSP host share the compiler resolver. AST and IR gain style and import data. Rust 1.89, the seven crate boundaries and the GPU feature boundary are retained.

## 5. Acceptance Tests

| Layer | Required evidence |
| --- | --- |
| Syntax | Three color lengths, alpha endpoints, mixed case, invalid digit/length, malformed lists and chains, recovery of later declarations, depth cap |
| Compiler | Forward, multiple, repeated and diamond inheritance, both orders of padding overrides, legacy bindings, known zero divisors with reactive numerators and overridden arguments, all property signatures/ranges, unused bad definitions, deep and cyclic graphs |
| Resolver | Memory and disk sources, private/missing names, duplicate bindings, normalized aliases, nested siblings, cycle, missing file, root escape, size/count/depth limits including shared paths |
| LSP | Same file-qualified diagnostics as compiler, local/import visibility in the entry and in a selected dependency reached through the entry, shared owner identities and linear diagnostic/completion text for long names |
| Frame | Symmetric axis geometry, RGBA fill and inner stroke, wrapped label and hit-target heights at fixed and reactive container widths, fixed-height glyph clipping, hover and action on the split counter, neutral unstyled controls |
| Workspace | Format, strict Clippy, workspace tests, headless renderer, 1.89 check, all four counter commands and interactive GPU smoke when a desktop is available |

### Local verification

The M2a workspace and debug CLI passed 166 tests on Windows x64. These include the 121 M0–M1 tests, the style and module tests, and ten tests added for machine-readable diagnostics and snapshots. The renderer passed 21 tests with default features disabled. Rust 1.89 checked all workspace targets against the tracked lockfile.

The native counter rendered on an NVIDIA GeForce GTX 1660 SUPER using Vulkan. The window showed the rounded card and border, distinct button fills and the styled count. Clicking +1, Reset and −1 produced count/doubled pairs of (1, 2), (0, 0) and (−1, −2). The hovered buttons displayed their alternate colors.

The following commands were used for local verification. The documentation builds used `RUSTDOCFLAGS=-D warnings`. The native run used `WEFT_LOG_GPU_INFO=1` to identify the adapter and backend.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo +1.89.0 check --workspace --all-targets --locked
cargo check -p weft-render --no-default-features --locked
cargo test -p weft-render --no-default-features --locked
cargo doc --workspace --no-deps --locked
cargo doc -p weft-render --no-default-features --no-deps --locked
cargo run --locked -p weft-cli -- ast examples/counter/app.wf
cargo run --locked -p weft-cli -- check examples/counter/app.wf
cargo run --locked -p weft-cli -- ir examples/counter/app.wf
cargo run --locked -p weft-cli -- check examples/counter/app.wf --format json
cargo run --locked -p weft-cli -- snapshot examples/counter/app.wf
cargo run --locked -p weft-cli -- snapshot examples/counter/app.wf --node 'view[0].3.2' --explain hover_bg
cargo run --locked -p weft-cli -- run examples/counter/app.wf
git diff --check
```

An independent check parsed the CLI output with Python's `json.loads`. It looked up Reset in the node index, verified the winning background, hover and text-color spans against the two source files, and checked a diagnostic span in a file containing multibyte UTF-8. A constrained button's content height grew from 20 to 54 logical pixels as its parent narrowed from 240 to 64 on this host. Its hit box ended before or at the following label in both frames.
