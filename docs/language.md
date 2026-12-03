# Weft Language Reference

**English** | [简体中文](language.zh-CN.md)

This document describes the `.wf` language implemented today (M2.5). Planned features are listed in [Not Yet Implemented](#13-not-yet-implemented) and in the [roadmap](../ROADMAP.md). Every `.wf` example in this reference is verified against the compiler by `crates/weft-compiler/tests/language_reference.rs`.

## 1. Status and Scope

The implemented `.wf` language supports file-level style declarations, cross-file style imports, component declarations with `prop`, `state` and `derived` fields, arithmetic expressions, string templates, four built-in view elements (`Column`, `Row`, `Text`, `Button`), leading style modifiers and inline `on_click` action blocks. The compiler validates the entire reachable module graph and lowers an error-free graph into an executable program evaluated by `weft-engine`.

Every `weft` code block in this document is a complete, import-free `.wf` file checked by `weft_compiler::analyze_source`. Each block is preceded by a marker comment stating either `ok` or the sorted diagnostic codes produced by the compiler.

Planned work, including component composition, control flow, input controls and theme tokens, is summarized in section 13 and tracked in the [roadmap](../ROADMAP.md).

The following example is a valid counter component combining fields, derived state, layout elements, modifiers and click actions (`weft check` reports no diagnostics):

<!-- check: ok -->
```weft
component Counter {
    prop title: string = "Clicks"
    state count: int = 0
    state step: int = 1
    derived doubled: int = count * 2

    view {
        Column(gap: 12, align: center) {
            Text(title).size(20).bold()
            Text("Count: {count}, doubled: {doubled}")
            Row(gap: 8) {
                Button("-1", on_click: { count = count - step })
                Button("+1", on_click: { count = count + step })
                Button("Reset", on_click: { count = 0 })
            }
        }
    }
}
```

## 2. Lexical Structure

### Encoding, Whitespace and Comments

Source files are UTF-8. Any Unicode whitespace character (`char::is_whitespace`) separates tokens.

Line comments begin with `//` and run to the next LF (`\n`) or the end of the file. A lone CR (`\r`) does not terminate a comment. Block comments (`/* ... */`) are not implemented; `/*` is a syntax error.

### Identifiers, Reserved Words and Declaration Boundaries

Names are ASCII only and match `[A-Za-z_][A-Za-z0-9_]*`. A non-ASCII letter at the start of a token produces `syntax.character`; directly after `#`, it is consumed as part of the color token instead.

The reserved words are `component`, `prop`, `state`, `derived`, `view`, `true` and `false`.

Declaration boundaries follow contextual rules:

- At file scope, `import`, `style` and `pub` dispatch to the declaration parsers even when the following tokens are malformed.
- Inside a declaration, `import` followed by a quoted path, and `style NAME {` or `pub style NAME {`, start a new declaration. The parser refuses a name at such a boundary, and component, view and element loops stop there, ending the enclosing construct early with `syntax.expected` (for example, `view { style Row {} }` produces four `syntax.expected` diagnostics).
- Inside a declaration, in every other position, `import`, `pub` and `style` are ordinary names. A field may be named `style`, `import` or `use`.
- `use` is a style property name, not a reserved word.

### Literals and Punctuation

- **Integers** are runs of ASCII decimal digits that fit in a signed 64-bit integer (`i64`). Larger values produce `syntax.number`. Integer literals have no sign and no digit separators.
- **Floats** consist of one or more ASCII decimal digits, `.`, and zero or more ASCII decimal digits, so `1.` is a valid float literal. Leading-dot forms such as `.5` and exponent forms such as `1e3` are not floats: a number starts only at an ASCII digit, so `.5` lexes as `.` followed by `5` and `1e3` lexes as `1` followed by the name `e3`, causing `syntax.expected` according to the enclosing grammar. A float literal must convert to a finite `f64`, otherwise the lexer produces `syntax.number`.
- **Strings** are enclosed in double quotes (`"..."`) and may span line breaks. Recognized escapes are `\n`, `\t`, `\"` and `\\`. Any other escaped character stands for itself, so `\q` produces `q`. An unclosed string produces `syntax.string`.
- **Import paths** start at any `"` directly after the name `import`, wherever that name appears. An import path has no escape sequences and must close on the same line, otherwise the lexer produces `syntax.import_path`.
- **Colors** start with `#`, followed by every consecutive character for which `char::is_alphanumeric()` holds or `_`. That run must contain exactly 3, 6 or 8 ASCII hexadecimal digits in any case; otherwise the lexer produces `syntax.color` (`#abcg` and `#abcé` each produce one `syntax.color`). Three digits duplicate each nibble, six digits specify RGB with alpha 255, and eight digits specify RGBA. Channels are straight sRGB. Colors are valid only as style values; a color in an expression is a syntax error.
- **Punctuation** tokens are `{`, `}`, `(`, `)`, `.`, `:`, `,`, `=`, `+`, `-`, `*` and `/`.

The following example uses valid integer, float, boolean, string and color literals together with a line comment (`weft check` succeeds):

<!-- check: ok -->
```weft
// A comment runs to the end of the line.
component Literals {
    state whole: int = 42
    state ratio: float = 0.5
    state shown: bool = true
    state label: string = "Tab:\tQuote:\" Backslash:\\"
    view { Text(label).color(#38bdf8) }
}
```

## 3. Grammar

```ebnf
(* Syntactic grammar over lexer tokens. Whitespace and comments may appear
   before, between and after tokens. *)
file        = { import | style | component } ;

import      = "import" import_path "{" name { "," name } [ "," ] "}" ;
style       = [ "pub" ] "style" name "{" { style_entry } "}" ;
style_entry = name ":" ( style_value | style_args ) ;
style_args  = "(" [ style_value { "," style_value } [ "," ] ] ")" ;
style_value = [ "-" ] ( integer | float ) | color | boolean | name ;

component   = "component" name "{" { field | view } "}" ;
field       = ( "prop" | "state" | "derived" ) name [ ":" name ] [ "=" expression ] ;
view        = "view" "{" { element } "}" ;
element     = name [ "(" [ argument { "," argument } [ "," ] ] ")" ]
              { "." name style_args }
              [ "{" { element } "}" ] ;
argument    = [ name ":" ] expression ;

expression  = term { ( "+" | "-" ) term } ;
term        = primary { ( "*" | "/" ) primary } ;
primary     = name | integer | float | boolean | string
            | "(" expression ")" | action ;
action      = "{" { name "=" expression [ "," ] } "}" ;

(* Lexical grammar. The notes after this block add rules that it does not show. *)
name        = ( letter | "_" ) { letter | digit | "_" } ;  (* not a reserved word *)
integer     = digit { digit } ;  (* fits in a signed 64-bit integer *)
float       = digit { digit } "." { digit } ;  (* converts to a finite 64-bit float *)
boolean     = "true" | "false" ;
string      = '"' { character - ( '"' | "\" ) | "\" character } '"' ;
import_path = '"' { character - ( '"' | CR | LF ) } '"' ;
color       = "#" ( 3 * hex | 6 * hex | 8 * hex ) ;
comment     = "//" { character - LF } ;
letter      = "A" | ... | "Z" | "a" | ... | "z" ;
digit       = "0" | ... | "9" ;
hex         = digit | "A" | ... | "F" | "a" | ... | "f" ;
```

The following rules sit outside the EBNF notation:

- **Tokens.** The syntactic productions operate over lexer tokens (section 2). Whitespace and comments may appear at the start and end of a file and between any two tokens.
- **Declaration boundaries.** At file scope, `import`, `style` and `pub` start a declaration. Inside a declaration, `import` before a quoted path, and `style NAME {` or `pub style NAME {`, start a new declaration. A `name` in another production never begins such a sequence, so `view { style Row {} }` parses as an unclosed `view` followed by a `style` declaration rather than two elements, and reports `syntax.expected`.
- **Lexical rules not shown in the productions.**
  - A `"` directly after the name `import` starts an `import_path`.
  - A `color` consumes the entire run of `char::is_alphanumeric()` characters and `_` after `#`.
  - A `comment` ends only at LF or at the end of the file.
  - A `float` must convert to a finite `f64`.
- **Scope.** The grammar describes valid syntax only; parser error recovery is not encoded in the productions. Semantic rules on top of the grammar are specified in sections 4 through 10.
- **Precedence.** `*` and `/` bind tighter than `+` and `-`. All four binary operators are left-associative.
- **Operators.** There are no unary operators in expressions. A leading `-` is permitted only before a number in a `style_value`.
- **Separators.** Argument lists and import lists require commas between items and allow one trailing comma. Inside an `action` block, commas between assignments are optional. Style entries and component fields have no separator.
- **Modifiers.** Modifiers appear after the optional argument list and before any child block; a modifier after a child block is a syntax error. Each modifier requires parentheses, so `.bold` without `()` is a syntax error.
- **Nesting limit.** `parse()` allows a maximum nesting depth of 64, covering element nesting, parenthesized expressions, action blocks and the height of an operator chain. Exceeding this limit produces `syntax.depth`. `parse_with_max_depth` clamps caller-supplied depths to `1..=256`.

## 4. Files, Imports and Components

### Declarations and Imports

A `.wf` file contains `import`, `style` and `component` declarations in any order. A style may be referenced before its declaration in the same file.

`FileResolver` anchors project resolution at the directory of the canonical entry target (the entry path with symbolic links and junctions resolved). The entry file itself may have any file name (for example, `entry.txt` passes `weft check`).

Each `import` declaration names a relative path and a nonempty brace-enclosed list of `pub style` names from the target module:

- Every import path requires an explicit lowercase `.wf` extension (`import "a.WF"` produces `module.import`).
- Paths resolve relative to the importing file. Both `/` and `\` separate path segments.
- `.` and empty segments are ignored. `..` moves up one directory without escaping above the project root (`./sub/../a.wf` resolves, while `../a.wf` from the entry directory produces `module.import`).
- The canonical target must remain inside the project root, including through symbolic links and junctions.
- Only `pub style` definitions can be imported. Imported names are local bindings in the importing module and are not re-exported.
- An empty import list (`{}`) is a syntax error.

Path rules, portability restrictions and visibility details are specified in [Module resolution](rfcs/0002-wf-style-and-modules.md#module-resolution).

For a complete two-file project that imports styles across files, see [examples/counter/](../examples/counter/).

### Entry Component and Namespaces

`weft run`, `weft dev` and `weft snapshot` execute the first component declared in the entry file. Any additional components in the entry or imported files are semantically validated by the compiler, but are not rendered. Component composition is planned for M3a.

`weft check` accepts files without components, such as style-only modules. Running a componentless file with `weft run` prints ``error: no component found in `PATH` `` and exits 1; `weft snapshot` reports `snapshot.component`.

Component names must be unique within a file; duplicate component names produce `name.duplicate`. Component names and field names belong to separate namespaces, so a field may share its component's name.

## 5. Fields and Types

A component declares `prop`, `state` and `derived` fields. `prop` and `state` hold values; `derived` computes a value from other fields. Field names must be unique within a component (`name.duplicate`).

The supported types are:

- `int`: signed 64-bit integer;
- `float`: 64-bit IEEE floating-point number;
- `string`: UTF-8 string;
- `bool`: boolean (`true` or `false`).

Any other type annotation produces `type.unknown`.

A type annotation may be omitted on a field that has an initializer, in which case the type is inferred. A `prop` or `state` with neither an annotation nor an initializer produces `field.initializer`. A `derived` field requires an initializer, otherwise `field.initializer`.

An annotated `prop` or `state` without an initializer receives a default value: `0` for `int`, `0.0` for `float`, `""` for `string` and `false` for `bool`. Because `prop` passing is planned for M3a, a `prop` currently acts as a constant.

The only implicit type conversion is `int` to `float`, applied to initializers, derived expressions and action assignments. Every other mismatch produces `type.mismatch` (for example, `state x: int = 1.5`).

The following example demonstrates default values, type inference and `int`-to-`float` conversion (`weft check` succeeds):

<!-- check: ok -->
```weft
component Fields {
    prop title: string
    state count = 0
    state scale: float = 2
    derived scaled = count * scale
    view { Text("{title} {scaled}") }
}
```

### Initializer Order and Derived Dependencies

A `prop` or `state` initializer may read only `prop` and `state` fields declared earlier in the same component. Reading a later field or any `derived` field produces `name.undefined`.

In the following example, `total` reads `base` before `base` is declared, producing `name.undefined`:

<!-- check: name.undefined -->
```weft
component Order {
    state total: int = base * 2
    state base: int = 1
    view { Text("{total}") }
}
```

A `derived` field may read any field of its component regardless of declaration order. The compiler sorts derived fields into dependency order.

In the following example, `label` and `total` reference fields declared after them (`weft check` succeeds):

<!-- check: ok -->
```weft
component Forward {
    derived label: string = "Total: {total}"
    derived total: int = count * 2
    state count: int = 1
    view { Text(label) }
}
```

A dependency cycle among derived fields, including a self-reference, produces `reactive.cycle` once for each field in the cycle. In the following example, `a` and `b` form a two-field cycle, producing two `reactive.cycle` diagnostics:

<!-- check: reactive.cycle reactive.cycle -->
```weft
component Cycle {
    derived a: int = b + 1
    derived b: int = a + 1
    view { Text("{a}") }
}
```

At runtime, derived fields are memoized from their static dependencies in `weft-engine`. Long static derived chains are pulled iteratively without recursion (for example, a chain of 600 derived fields evaluates).

## 6. Expressions

### Arithmetic and Display Formatting

The binary operators `+`, `-`, `*` and `/` accept `int` or `float` operands only. If either operand has type `float`, the result is `float`; otherwise the result is `int`. A `string` or `bool` operand produces `type.mismatch` (string concatenation with `+` is not scheduled).

Integer arithmetic saturates at the `i64` bounds, and integer division truncates toward zero (`7 / 2` is `3`, `0 - 7 / 2` is `-3`, and `9223372036854775807 + 1` is `9223372036854775807`). Integer division by zero returns an evaluation error.

Float division by `0.0` returns an evaluation error. A non-finite float result produces an evaluation error (`floating-point arithmetic overflow`).

Implicit `int`-to-`float` conversion happens after integer operations complete, so `state c: float = 7 / 2` produces `3`, whereas `7.0 / 2` produces `3.5`.

The following example illustrates integer truncation, saturation and conversion timing (`weft check` succeeds):

<!-- check: ok -->
```weft
component Numbers {
    state a: int = 7 / 2
    state b: int = 0 - 7 / 2
    state c: float = 7 / 2
    state d: float = 7.0 / 2
    state big: int = 9223372036854775807 + 1
    view { Text("{a} {b} {c} {d} {big}") }
}
```

The following example applies `+` to strings, producing `type.mismatch`:

<!-- check: type.mismatch -->
```weft
component Concat {
    state first: string = "a"
    derived both: string = first + "b"
    view { Text(both) }
}
```

### Zero Divisors

Division by a literal `0` or `0.0` in a well-typed numeric expression is diagnosed at check time with `number.division_by_zero`:

<!-- check: number.division_by_zero -->
```weft
component Divide {
    state n: int = 10
    derived half: int = n / 0
    view { Text("{half}") }
}
```

When the divisor is a field or non-literal expression outside a dimension argument, the file passes `weft check` and fails during evaluation:

<!-- check: ok -->
```weft
component LateDivide {
    state n: int = 10
    state zero: int = 0
    derived ratio: int = n / zero
    view { Text("{ratio}") }
}
```

Zero-divisor handling follows four rules depending on where the division appears:

- **Literal zero.** A literal `0` or `0.0` divisor in a well-typed numeric expression produces `number.division_by_zero` at check time.
- **Folded zero in a dimension.** In the element arguments `gap`, `padding`, `width`, `height` and `size`, the compiler folds constant subexpressions. A divisor that folds to zero (such as `padding: n / (2 - 2)` or `size: n / (1.0 - 1.0)`) produces `style.value` at check time, even when the numerator reads a field and even when a later modifier overrides the argument (such as `Column(padding: 1 / (2 - 2)).padding(4)`).
- **Computed zero elsewhere.** A computed zero divisor passes `weft check` and fails when evaluated. This applies to `prop`, `state` and `derived` initializers, labels, actions, and dimension arguments whose divisor reads a field (such as `padding: 4 / z` when `z` is `0`). A failing `state` initializer such as `1 / (2 - 2)` stops `weft run` with `runtime error: integer division by zero` before a window opens. In `weft snapshot`, `Text(1 / (2 - 2))` and `padding: 4 / z` report `snapshot.frame`, and the `LateDivide` example above reports ``snapshot.frame: derived field `ratio` failed: integer division by zero``.
- **Overridden arguments are not evaluated.** With `Column(padding: 4 / z).padding(4)`, `weft snapshot` succeeds because `weft-engine` evaluates only surviving style bindings (section 9).

This check-time versus evaluation-time split is characterized in `crates/weft-engine/src/baseline_tests.rs` and remains unchanged in M2.5.

### Action Context and Value Display Format

Action blocks are `primary` expressions in the grammar, but are valid only as the value of `on_click`. Using an action block anywhere else produces `action.context`.

When a value is displayed in a label or interpolated into a string template, it formats as follows:

- `int` is written in decimal.
- `float` uses Rust's default `f64` `Display` formatting, which does not use scientific notation: `1.0` formats as `1`, `0.1 + 0.2` as `0.30000000000000004`, `1000000000000000000000.0` as `1000000000000000000000`, and `0.0000001` as `0.0000001`.
- `bool` formats as `true` or `false`.

## 7. String Templates

Inside a string literal, `{` begins a placeholder that runs to the next `}`. If the text between the braces, with leading and trailing whitespace trimmed, matches an ASCII identifier (`[A-Za-z_][A-Za-z0-9_]*`, including reserved word spellings), it is parsed as a placeholder name. Whitespace inside the braces is allowed, as in `{ count }`. A placeholder interpolates the current value of that field; any field type is accepted, and the template expression has type `string`.

A placeholder name that does not refer to a declared field produces `name.undefined`. Because reserved words match the identifier pattern, `{true}` and `{view}` also produce `name.undefined`.

Any other brace content remains literal text, including `{}`, `{1}` and `{count + 1}`. An unclosed `{` leaves the rest of the string literal.

A backslash does not suppress interpolation: `"\{count}"` still interpolates the value of `count`. There is currently no escape mechanism to write a literal `{name}` when `name` is a declared field (not scheduled).

The following example shows valid placeholders, internal whitespace and literal brace sequences (`weft check` succeeds):

<!-- check: ok -->
```weft
component Templates {
    state count: int = 3
    view {
        Column {
            Text("Count: {count}")
            Text("Spaces are allowed: { count }")
            Text("Kept as text: {} {1} {count + 1}")
        }
    }
}
```

The following example references an undeclared field in a placeholder, producing `name.undefined`:

<!-- check: name.undefined -->
```weft
component Missing {
    view { Text("Hello, {name}") }
}
```

## 8. Views and Elements

### The `view` Block

A component requires a `view` block; omitting it produces `view.missing`. A present, well-formed combined `view` with no root elements produces `view.empty`. A `view` may hold multiple root elements, which are stacked vertically and centered in the window.

The following component omits its `view` block, producing `view.missing`:

<!-- check: view.missing -->
```weft
component NoView {
    state count: int = 0
}
```

The following component declares two root elements in its `view` block (`weft check` succeeds):

<!-- check: ok -->
```weft
component TwoRoots {
    view {
        Text("First")
        Text("Second")
    }
}
```

### Built-In Elements and Arguments

`weft_compiler::BUILTIN_ELEMENTS` defines the built-in element registry, and `weft_compiler::SUPPORTED_ELEMENTS` lists its names. An unknown element tag produces `element.unknown`.

| Element | Positional | Named arguments | Children |
| --- | --- | --- | --- |
| `Column` | none | `gap`, `padding`, `align`, `width`, `height` | yes |
| `Row` | none | `gap`, `padding`, `align`, `width`, `height` | yes |
| `Text` | exactly 1 (the label) | `size`, `weight` | no |
| `Button` | exactly 1 (the label) | `on_click` | no |

Argument checking follows these rules:

- The wrong number of positional arguments produces `element.arity`.
- Children on `Text` or `Button` produce `element.children`.
- A repeated named argument produces `argument.duplicate`.
- On a known element, a named argument that the element does not accept produces `argument.unsupported`, including names unused by any element.
- `argument.unknown` is emitted only on an unknown element, for an argument name that no element uses. The argument names recognized across built-in elements are `align`, `weight`, `gap`, `padding`, `width`, `height`, `size` and `on_click`.
- Positional and named arguments may appear in any order.
- Labels on `Text` and `Button` may have any type; non-string values use the display format in section 6.
- Numeric arguments (`gap`, `padding`, `width`, `height`, `size`) accept any `int` or `float` expression, including expressions reading fields. Non-numeric values produce `type.mismatch`. Constant-folded values are validated against the style value ranges (section 9) at check time with `style.value`, including folded-zero division (section 6). Expressions that read fields are validated when a frame is built.
- Enum arguments take bare names: `align` accepts `start`, `center`, `end` or `stretch`; `weight` accepts `regular`, `medium` or `bold`. Strings or any other value produce `argument.enum`.
- `on_click` takes an action block (section 10).

The following example uses all four elements with layout, reactive dimension, enum and action arguments (`weft check` succeeds):

<!-- check: ok -->
```weft
component Layout {
    state width: int = 160
    view {
        Column(gap: 8, padding: 16, align: stretch, width: width * 2) {
            Row(gap: 4, align: center) {
                Text("Name", size: 14, weight: medium)
                Text("Value", weight: bold)
            }
            Button("Wider", on_click: { width = width + 20 })
        }
    }
}
```

The following example passes `gap` to `Text`, producing `argument.unsupported`:

<!-- check: argument.unsupported -->
```weft
component WrongArgument {
    view { Text("Hi", gap: 4) }
}
```

The following example passes a quoted string instead of a bare name to `align`, producing `argument.enum`:

<!-- check: argument.enum -->
```weft
component WrongEnum {
    view { Column(align: "center") { Text("Hi") } }
}
```

The following example adds a child block to `Button`, producing `element.children`:

<!-- check: element.children -->
```weft
component LeafChildren {
    view { Button("Hi") { Text("inner") } }
}
```

### Defaults and Node Paths

Unset visual properties use these defaults:

- `gap`: 10 logical pixels.
- Main axis: children are centered along the main axis.
- `align`: `start`.
- Font size: 16 logical pixels; font weight: `regular`.
- Padding: 8 logical pixels on `Button`, 0 logical pixels elsewhere.
- Unstyled colors use neutral renderer defaults; `weft snapshot --node PATH` reports effective values. Visual defaults will be governed by the theme tokens RFC planned for M3b.

Snapshot node paths such as `view[0].3.2` identify a zero-based root index followed by zero-based child indices in source order.

## 9. Styles and Modifiers

### Style Definitions and Properties

`style name { property: value ... }` defines a module-private style. `pub style` makes the style importable from other files. Each entry takes either a single literal value or a parenthesized tuple such as `border: (1, #334155)`.

Leading modifiers `.property(literal, ...)` apply a single property to an element. `.use(name)` on an element and `use: name` inside a style block apply a named style.

Style entries and modifier arguments accept literals or style names only, never component expressions. For reactive layout dimensions, use named element arguments such as `padding: pad`.

| Property | Value | Applies to |
| --- | --- | --- |
| `padding`, `padding_x`, `padding_y`, `width`, `height`, `radius` | number | all elements |
| `bg` | color | all |
| `border` | `(width, color)` | all |
| `hover_bg` | color | `Button` |
| `size` | number | `Text`, `Button` |
| `color` | color | `Text`, `Button` |
| `bold` | boolean; the modifier `.bold()` takes no argument | `Text`, `Button` |
| `use` | style name | as for the properties it applies |

### Ranges, Precedence and Diagnostics

Dimensions, padding, radius and border width must be finite and within `[0, 1,000,000]` logical pixels. Font size must be finite, greater than `0` after conversion to `f32`, and at most `10,000` logical pixels. An out-of-range value produces `style.value`, including inside unused style definitions.

An element starts from its named arguments. Style entries, modifiers and repeated `use` writes apply in source order, and a later write wins per property. `use` overlays the present properties of the referenced style at its position. `padding` writes both horizontal and vertical padding (`padding_x` and `padding_y`). The compiler validates every argument and style value, even when overridden later; `weft-engine` evaluates only surviving style bindings when preparing a frame.

Other style errors produce `style.target` (property unsupported on element), `style.unknown_property`, `style.signature` (wrong arity or value kind), `style.unknown_reference`, `style.cycle` (circular `use` inheritance) and `style.duplicate` (duplicate definition or imported binding).

Full style rules, flattening steps and color channel semantics are specified in [RFC 0002](rfcs/0002-wf-style-and-modules.md).

The following example defines local and public styles, inherits with `use:`, and chains modifiers on elements (`weft check` succeeds):

<!-- check: ok -->
```weft
style card {
    padding: 24
    bg: #1e293b
    radius: 12
    border: (1, #334155)
}

pub style accent {
    use: card
    bg: #0ea5e9
}

component Styled {
    view {
        Column.use(card) {
            Text("Title").size(20).bold().color(#f8fafc)
            Button("Go").use(accent).padding_x(16).hover_bg(#38bdf8)
        }
    }
}
```

The following example applies `hover_bg` to `Text`, producing `style.target`:

<!-- check: style.target -->
```weft
component HoverText {
    view { Text("Hi").hover_bg(#ffffff) }
}
```

The following example uses a negative padding value, producing `style.value`:

<!-- check: style.value -->
```weft
style negative { padding: -4 }

component Range {
    view { Column.use(negative) { Text("Hi") } }
}
```

The following example passes a component field to `.padding(...)`, producing `style.signature`:

<!-- check: style.signature -->
```weft
component ModifierArgument {
    state pad: int = 4
    view { Column.padding(pad) { Text("Hi") } }
}
```

## 10. Actions

Button click handlers use inline action blocks: `on_click: { target = expression, ... }`. Commas between assignments are optional, and an empty block `{}` is allowed.

Each assignment target must be a `state` field. Assigning to a `prop` or `derived` field produces `action.immutable`, and assigning to an unknown name produces `name.undefined`. The assigned expression follows the `int`-to-`float` conversion rule of section 5; other mismatches produce `type.mismatch`. Supplying an `on_click` value that is not an action block produces `action.context`.

Statements run in source order inside a single reactive batch. Each assignment takes effect before the next statement is evaluated. If a statement fails during evaluation (for example on a division by zero), earlier assignments remain committed and later statements do not run. The running window prints `action error: ...` to stderr and stays interactive.

The following example updates two state fields sequentially, with `total` reading the updated `count` (`weft check` succeeds):

<!-- check: ok -->
```weft
component Actions {
    state count: int = 0
    state total: float = 0
    view {
        Button("Add", on_click: { count = count + 1, total = total + count })
    }
}
```

The following example attempts to assign to a `derived` field, producing `action.immutable`:

<!-- check: action.immutable -->
```weft
component Immutable {
    state count: int = 0
    derived doubled: int = count * 2
    view { Button("Set", on_click: { doubled = 4 }) }
}
```

The following example passes an arithmetic expression instead of an action block to `on_click`, producing `action.context`:

<!-- check: action.context -->
```weft
component NotAnAction {
    state count: int = 0
    view { Button("Add", on_click: count + 1) }
}
```

## 11. Diagnostics

### Text and JSON Output

`weft check` prints one newline-terminated record per diagnostic in the form `<path>:<line>:<col>: error[<code>]: <message>`. It exits 1 if any diagnostic is emitted; otherwise it prints an `ok:` line and exits 0.

Line and column numbers are 1-based, and the column counts Unicode scalar values. Both `\r\n` and a lone `\r` count as one line break. `<path>` is the entry path as typed; for a dependency, it is that argument's parent directory joined with the root-relative module path using native separators. Diagnostic messages and displayed path text are unescaped, so messages can contain raw control characters from the source (such as an ESC byte in a `syntax.character` message). Paths are formatted with `Path::display()`, which can be lossy for non-Unicode paths. Import diagnostics quote the import path with escapes (`cannot import "..."`).

Saving the `Order` example from section 5 as `order.wf` produces:

```text
order.wf:2:24: error[name.undefined]: undefined identifier `base`
```

If the entry file cannot be read, exceeds 1 MiB or is not valid UTF-8, text commands print ``error: failed to read `PATH`: ...`` and exit 1. JSON output reports `io.entry` instead.

JSON output from `weft check --format json` and `weft snapshot` follows the schema in [Machine-readable debug output](architecture.md#machine-readable-debug-output).

### Recovery and Command Requirements

Error recovery preserves independent diagnostics where possible:

- Each surviving `InvalidChar` token reports `syntax.character`. Recovery of an unterminated multiline import path can discard provisional tokens and their diagnostics (for example, `@` on the continuation line of a broken import path reports only `syntax.import_path`).
- When the expression parser consumes an invalid character or an invalid number literal, it can construct an error node; the compiler suppresses type, constant and enum diagnostics on that node.
- List lookahead can skip an invalid character: `Text(@)` loses its label and also reports `element.arity`, while `Text("x", @size: 16)` keeps both arguments and reports only `syntax.character`.
- Enclosing expressions or independent errors can still emit diagnostics: `align: @` reports only `syntax.character`, while `align: 1 + @` also reports `argument.enum`.
- Recovery can continue inside the same component so later fields and elements are still validated.

Each command places different requirements on the analyzed graph:

- `weft check` analyzes the entire reachable graph and prints every diagnostic.
- `weft ast` reads only the named file without imports or semantic validation. If the file cannot be read, it reports an entry I/O error; otherwise it prints the recovered syntax tree to stdout. If syntax diagnostics are present, it prints them and exits 1; otherwise it exits 0 even when `weft check` would report semantic errors.
- `weft ir`, `weft run`, `weft dev` and `weft snapshot` require an error-free reachable graph. On any diagnostic, `weft ir` exits 1 with empty stdout; `weft run` and startup `weft dev` print the diagnostics and exit 1 (after startup, an invalid save in `weft dev` keeps the active generation); `weft snapshot` prints the diagnostics as JSON and exits 1.
- The `weft-lsp` analysis host returns diagnostics and completions for partial analysis. `analyze_module`, which inspects a selected dependency within a project, returns no executable program.

### Diagnostic Codes

| Code | Meaning |
| --- | --- |
| `syntax.character` | A character that cannot start a token, such as a non-ASCII letter at the start of a token |
| `syntax.color` | A `#` followed by a run of alphanumeric characters and `_` that is not exactly 3, 6 or 8 hexadecimal digits |
| `syntax.depth` | Nesting or expression depth over the parser limit (64) |
| `syntax.expected` | The parser expected a different token, including a declaration that starts inside a component or view |
| `syntax.import_path` | An import path that does not close on its line |
| `syntax.number` | An integer outside the signed 64-bit range, or a float that does not convert to a finite value |
| `syntax.string` | An unclosed string |
| `module.import` | An import that cannot be resolved or read: an invalid, non-portable or escaping path, a missing or non-regular file, a file that is not UTF-8, or over the per-file, per-analysis, file-count or path-depth limit |
| `module.limit` | Over the import-clause limit or the depth limit on a shared dependency path, or a single analyzed buffer over 1 MiB |
| `module.cycle` | A circular import, including a self-import |
| `module.private` | An imported style that is not `pub` |
| `module.missing_export` | An imported name for which the target file declares no style |
| `module.resolver` | A parsed import declaration in a single buffer analyzed without a file resolver |
| `style.cycle` | Circular `use` inheritance |
| `style.duplicate` | A duplicate style definition or imported name |
| `style.signature` | The wrong number or kind of values for a property or modifier |
| `style.target` | A property that the element does not support |
| `style.unknown_property` | An unknown property or modifier |
| `style.unknown_reference` | A `use` of a style that is not visible in the file |
| `style.value` | A style value or folded numeric argument out of range, or an arithmetic error while folding a numeric argument, such as a zero divisor, even when the numerator reads a field |
| `name.duplicate` | A duplicate component in one file, or a duplicate field in one component |
| `name.undefined` | An undefined name in an expression, template placeholder or assignment target |
| `type.unknown` | A field type other than `int`, `float`, `string` or `bool` |
| `type.mismatch` | An operand, initializer, argument or assignment of the wrong type |
| `field.initializer` | A `prop` or `state` with neither type nor initializer, or a `derived` without an initializer |
| `reactive.cycle` | Derived fields that depend on each other (one diagnostic per field) |
| `number.division_by_zero` | Division by the literal `0` or `0.0` in a numeric expression |
| `view.missing` | A component without a `view` block |
| `view.empty` | A present, well-formed combined `view` with no root element |
| `element.unknown` | An element other than `Column`, `Row`, `Text` or `Button` |
| `element.arity` | The wrong number of positional arguments |
| `element.children` | Children on `Text` or `Button` |
| `argument.duplicate` | A named argument given twice |
| `argument.unsupported` | A named argument that a known element does not accept |
| `argument.unknown` | An argument name that no element uses, on an unknown element |
| `argument.enum` | An `align` or `weight` value that is not an allowed name |
| `action.context` | An action block outside `on_click`, or an `on_click` value that is not an action block |
| `action.immutable` | An assignment to a `prop` or `derived` field |
| `internal.lowering` | An internal compiler error that should not occur; report it |
| `io.entry` | JSON output only: the entry file cannot be read, is over 1 MiB, or is not UTF-8 |
| `snapshot.component` | The entry file has no component (`snapshot`) |
| `snapshot.node` | A valid `--node` path that names no node (`snapshot`); a malformed path is a usage error |
| `snapshot.frame` | Evaluation, layout or a frame budget failed while building the snapshot frame |

### Messages from `run` and `dev`

- **Fatal errors in `weft run`** print one line `runtime error: ...` and exit 1. They cover window, GPU and text-engine startup failures, field initializers that fail before a window opens (for example `runtime error: integer division by zero`), a failing first frame (`initial frame evaluation failed: ...`), and presentation errors at any time (`render error: ...`).
- **Later frames.** After a frame has been submitted, a frame-preparation failure prints `frame evaluation error: ...` to stderr while keeping the last submitted frame and its committed hit map active. While a DPI change has not yet been committed by a rendered frame, clicks are suspended.
- **Actions.** A failed action prints `action error: ...` while keeping earlier assignments in the block.
- **`weft dev`.** At startup, source errors print file diagnostics and exit 1, while fatal startup or first-frame errors print `error: ...` and exit 1. After startup, a save with source errors prints text diagnostics; an entry I/O failure prints ``error: failed to read `PATH`: ...``; a dependency I/O failure produces a `module.import` diagnostic; and a candidate that fails state migration or its first frame prints `reload failed: ...`. Rejected reloads keep the active generation.
- **Escaping.** `runtime error:` lines and `weft dev`'s `error:` lines escape CR and LF only. The engine's `frame evaluation error:`, `action error:` and `reload failed:` lines are printed unescaped.

## 12. Limits

| Area | Limit | Value |
| --- | --- | --- |
| Parser | Nesting and expression depth | 64 (`parse()`); `parse_with_max_depth` clamps to `1..=256` |
| Modules | Bytes per accepted file | 1 MiB |
| Modules | Bytes read per analysis | 8 MiB |
| Modules | Module identities per analysis | 128 |
| Modules | Files on one dependency path (entry included) | 64 |
| Modules | Import clauses processed per analysis | 4,096 |
| Modules | Bytes per import path | 1,024 |
| Style values | Dimensions, padding, radius, border width | finite, `0..=1,000,000` logical pixels |
| Style values | Font size | finite, `> 0` after conversion to `f32`, `<= 10,000` logical pixels |
| Strings | Single evaluated plain literal or constructed template | 1 MiB of UTF-8 |
| Strings | Retained strings per component instance | 4 MiB |
| Frame | Label text per frame | 512 KiB |

Full budgets, enforcement locations and threat-model assumptions are listed in [Resource Budgets](threat-model.md#5-resource-budgets).

## 13. Not Yet Implemented

- **Planned in M3a**: comparison, logical and unary operators; `if`/`else`; keyed `for`; component composition with `prop` passing and slots; `context` and lifecycle hooks; `list`, `record`, `option` and callback types.
- **Planned in M3b**: `TextInput`, `ScrollView`, focus and keyboard activation, theme tokens, and flex grow/shrink with width-aware text measurement.
- **Not scheduled**: block comments, exponent and leading-dot float literals, a string `+` operator, and an escape for literal `{name}`.
- **Known gaps** (current behavior, not intended features):
  - repeated `view` blocks inside a component are accepted and their root elements are concatenated;
  - `\{` does not prevent template interpolation;
  - a computed zero divisor fails only during evaluation, while a folded zero in a dimension argument is a check-time `style.value` error.
