# Weft Language Reference

**English** | [简体中文](language.zh-CN.md)

This document describes the `.wf` language implemented today: M0–M3c and the first and third M4 work packages, including the M3a expression operators of [RFC 0004](rfcs/0004-expression-operators.md), the type syntax, records, lists, callbacks, M3b `option<T>` values and M3c host events of [RFC 0006](rfcs/0006-data-types-and-host-contract.md), the M3a component invocation, reactive props, callbacks, slots, control flow, contexts and lifecycle hooks of [RFC 0007](rfcs/0007-components-and-control-flow.md), the M3b theme tokens and reactive theme members of [RFC 0008](rfcs/0008-theme-tokens.md), the M3b flex sizing and width-aware text measurement of [RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md), the M3c experimental `weft-host` embedding API and host bridge of [RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md), and the M3c focus, keyboard activation, `TextInput` and `ScrollView` features of [RFC 0011](rfcs/0011-focus-keyboard-textinput-scrollview.md). The M4 work packages add the conditional expressions and conditional styles of [RFC 0012](rfcs/0012-conditional-expressions.md) and the static visual effects of [RFC 0014](rfcs/0014-static-visual-effects.md). Planned features are listed in [Not Yet Implemented](#13-not-yet-implemented) and in the [roadmap](../ROADMAP.md). Every `.wf` example in this reference is verified against the compiler by `crates/weft-compiler/tests/language_reference.rs`.

## 1. Status and Scope

The implemented `.wf` language (M0–M3c and the first and third M4 work packages) supports file-level style, theme, record, context and `pub component` declarations, cross-file style, theme, record, context and component imports, component declarations with `prop`, `state`, `derived` and `inject` fields plus `provide` members, reactive `theme = expr` members and `on_mount`/`on_unmount` lifecycle hooks, component invocation with named `prop` arguments, reactive prop passing, callback bindings and default/named/forwarded slots, `if`/`else` (including `if some(x) = expr` pattern branches) and keyed `for` control flow, reactive contexts, and lifecycle hooks (components, slots, control flow, contexts and lifecycle hooks per [RFC 0007](rfcs/0007-components-and-control-flow.md)), a type syntax with list, `option<T>`, `theme`, record and callback (`action`) types, record, list and option values with their operations, action blocks with typed parameter lists, callback invocation statements and callback forwarding (types, records, lists, options, callbacks and host events per [RFC 0006](rfcs/0006-data-types-and-host-contract.md) and [RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md)), arithmetic, comparison, logical and unary expressions (operators per [RFC 0004](rfcs/0004-expression-operators.md)), conditional expressions and conditional `.use(...)` modifiers ([RFC 0012](rfcs/0012-conditional-expressions.md)), static [visual effects](#visual-effects) ([RFC 0014](rfcs/0014-static-visual-effects.md)), string templates, six built-in view elements (`Column`, `Row`, `Text`, `Button`, `TextInput`, `ScrollView`), leading style modifiers with six flex sizing properties (`grow`, `shrink`, `min_width`, `max_width`, `min_height`, `max_height`) and single-pass width-aware text measurement ([RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)), theme token references (`theme.TOKEN`) with active-theme visual defaults ([RFC 0008](rfcs/0008-theme-tokens.md)), and focus, keyboard activation, controlled single-line `TextInput` (with `bind:` sugar and inline IME preedit/commit) and vertical `ScrollView` (with clipping, wheel scrolling and scrolling into view) ([RFC 0011](rfcs/0011-focus-keyboard-textinput-scrollview.md)). The compiler validates the entire reachable module graph and lowers an error-free graph into an executable program.

Every `weft` code block in this document is a complete, import-free `.wf` file checked by `weft_compiler::analyze_source`. Each block is preceded by a marker comment stating either `ok` or the sorted diagnostic codes produced by the compiler.

Planned work deferred beyond M3c—including rich text selection, clipboard, undo/redo, multi-line editing, grapheme-cluster and full bidirectional editing, preedit-span IME candidate positioning, smooth scrolling and scrollbars, focus trees and keybindings, accessibility, and two-way component prop binding—is summarized in section 13 and tracked in the [roadmap](../ROADMAP.md).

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

The reserved words are `component`, `prop`, `state`, `derived`, `view`, `if`, `else`, `for`, `in`, `true`, `false`, `none` and `some`. They cannot be used as names. The type names `int`, `float`, `string`, `bool`, `theme`, `list`, `option` and `action` are not reserved: a field or a style may use one of them as its name.

Declaration boundaries follow contextual rules:

- At file scope, `import`, `style`, `theme`, `record`, `context` and `pub` dispatch to the declaration parsers even when the following tokens are malformed (`pub theme` dispatches to the theme declaration parser just like `pub style`).
- Inside a declaration, `import` followed by a quoted path, `pub component`, `style NAME {`, `record NAME {`, `pub style NAME {`, `pub record NAME {`, `theme NAME { NAME :`, `pub theme NAME { NAME :`, `context NAME :` and `pub context NAME :` start a new declaration. The parser refuses a name at such a boundary, and component, view, element, slot, control-flow, theme and record loops stop there, ending the enclosing construct early with `syntax.expected` (for example, `view { style Row {} }` produces four `syntax.expected` diagnostics). Requiring the first `NAME :` entry for `theme` and `pub theme` keeps valid programs parsing: with a context named `theme`, `inject theme` followed by `on_mount { ... }` stays an injection; a component named `theme` called without arguments before `Row { ... }` stays a call; and with components named `pub` and `theme`, `pub theme Row { Text("ok") }` stays three calls. Inside an unclosed declaration, an empty theme or one whose first entry lacks `:` is therefore not recognized as a new declaration.
- `theme` is contextual rather than reserved: at the start of a component member, `theme` followed by `=` starts a theme member (`theme = expr`); in a style value, `theme` followed by `.` starts a token reference (`theme.NAME`); everywhere else inside a declaration, `theme` is an ordinary name, so fields, contexts, styles and loop names called `theme` stay valid.
- Inside a declaration, in every other position, `import`, `pub`, `style`, `record` and `context` are ordinary names. A field may be named `style`, `theme`, `record`, `context`, `import` or `use`.
- `provide`, `inject`, `on_mount` and `on_unmount` are recognized only at the start of a component member and stay ordinary names everywhere else, so fields, record fields, loop names, callback parameters and styles may be named `context`, `provide`, `inject`, `on_mount` or `on_unmount`.
- `use` is a style property name, not a reserved word.
- `key` is contextual and stays usable as a name: it is recognized as a key-clause introducer only directly after the list expression of a `for` node. Everywhere else — including as a loop name, a field name, or inside the list or key expression — `key` is an ordinary identifier.
- In view node position, `slot` always starts a slot node (`slot`, `slot(name)` or `slot(name) { ... }`). Elsewhere, for example as a field or prop name, `slot` is an ordinary identifier.

### Literals and Punctuation

- **Integers** are runs of ASCII decimal digits that fit in a signed 64-bit integer (`i64`). Larger values produce `syntax.number`. Integer literals have no sign and no digit separators; a negative number is the prefix operator `-` followed by an integer (section 3).
- **Floats** consist of one or more ASCII decimal digits, `.`, and zero or more ASCII decimal digits, so `1.` is a valid float literal. Leading-dot forms such as `.5` and exponent forms such as `1e3` are not floats: a number starts only at an ASCII digit, so `.5` lexes as `.` followed by `5` and `1e3` lexes as `1` followed by the name `e3`, causing `syntax.expected` according to the enclosing grammar. A float literal must convert to a finite `f64`, otherwise the lexer produces `syntax.number`.
- **Strings** are enclosed in double quotes (`"..."`) and may span line breaks. Recognized escapes are `\n`, `\t`, `\"` and `\\`. Any other escaped character stands for itself, so `\q` produces `q`. An unclosed string produces `syntax.string`.
- **Import paths** start at any `"` directly after the name `import`, wherever that name appears. An import path has no escape sequences and must close on the same line, otherwise the lexer produces `syntax.import_path`.
- **Colors** start with `#`, followed by every consecutive character for which `char::is_alphanumeric()` holds or `_`. That run must contain exactly 3, 6 or 8 ASCII hexadecimal digits in any case; otherwise the lexer produces `syntax.color` (`#abcg` and `#abcé` each produce one `syntax.color`). Three digits duplicate each nibble, six digits specify RGB with alpha 255, and eight digits specify RGBA. Channels are straight sRGB. Colors are valid only as style values; a color in an expression is a syntax error.
- **Punctuation** tokens are `{`, `}`, `(`, `)`, `[`, `]`, `.`, `:`, `,`, `=`, `+`, `-`, `*`, `/`, `==`, `!=`, `!`, `<`, `<=`, `>`, `>=`, `&&`, `||` and `|`. The lexer matches two-character operators before one-character ones, so `a<=b` is `a`, `<=`, `b` and `a=!b` is `a`, `=`, `!`, `b`. A lone `&` produces `syntax.character`. `|` delimits action block parameter lists (section 10), and `||` also serves as an empty parameter list before `{`. There are no `>>`, `<<`, `&` or binary `|` operators: `a >> b` lexes as `>` followed by `>`, and the type `list<list<int>>` ends with two `>` tokens.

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
file        = { import | style | record | context | theme | component } ;

import      = "import" import_path "{" name { "," name } [ "," ] "}" ;
style       = [ "pub" ] "style" name "{" { style_entry } "}" ;
style_entry = name ":" ( style_value | style_args ) ;
style_args  = "(" [ style_value { "," style_value } [ "," ] ] ")" ;
style_value = style_atom | gradient ;
style_atom  = [ "-" ] ( integer | float ) | color | boolean | name | token_ref ;
gradient    = name "(" [ style_atom { "," style_atom } [ "," ] ] ")" ;
token_ref   = "theme" "." name ;

theme       = [ "pub" ] "theme" name "{" { theme_entry } "}" ;
theme_entry = name ":" style_value ;

record       = [ "pub" ] "record" name "{" { record_field [ "," ] } "}" ;
record_field = name ":" type [ "=" expression ] ;

context     = [ "pub" ] "context" name ":" type [ "=" expression ] ;

component    = [ "pub" ] "component" name "{" { member } "}" ;
member       = field | view | provide | inject | hook | theme_member ;
field        = ( "prop" | "state" | "derived" ) name [ ":" type ] [ "=" expression ] ;
provide      = "provide" name "=" expression ;
inject       = "inject" name ;
hook         = ( "on_mount" | "on_unmount" ) action ;
theme_member = "theme" "=" expression ;
type        = "action" [ "(" [ type { "," type } [ "," ] ] ")" ]
            | name [ "<" type ">" ] ;
view        = "view" "{" { node } "}" ;
node        = slot_node | if_node | for_node | element ;
element     = name [ "(" [ argument { "," argument } [ "," ] ] ")" ]
              { modifier }
              [ "{" { node } "}" ] ;
modifier    = "." name style_args
            | "." "use" "(" if_style [ "," ] ")" ;
if_style    = "if" expression "{" name "}"
              { "else" "if" expression "{" name "}" }
              [ "else" "{" name "}" ] ;
if_node     = "if" ( "some" "(" name ")" "=" expression | expression ) "{" { node } "}"
              [ "else" ( if_node | "{" { node } "}" ) ] ;
for_node    = "for" name [ "," name ] "in" expression [ "key" expression ] "{" { node } "}" ;
slot_node   = "slot" [ "(" name ")" [ "{" { node } "}" ] ] ;
argument    = [ name ":" ] expression ;

expression  = or_expr ;
or_expr     = and_expr { "||" and_expr } ;
and_expr    = comparison { "&&" comparison } ;
comparison  = additive [ compare_op additive ] ;
compare_op  = "==" | "!=" | "<" | "<=" | ">" | ">=" ;
additive    = term { ( "+" | "-" ) term } ;
term        = unary { ( "*" | "/" ) unary } ;
unary       = { "-" | "!" } postfix ;
postfix     = primary { "." name [ call_args ] } ;
primary     = "none" | "some" "(" expression ")"
            | name [ call_args ] | integer | float | boolean | string
            | list | "(" expression ")" | action | if_expr ;
if_expr     = "if" expression "{" expression "}"
              { "else" "if" expression "{" expression "}" }
              "else" "{" expression "}" ;
call_args   = "(" [ call_arg { "," call_arg } [ "," ] ] ")" ;
call_arg    = [ name ":" ] expression ;
list        = "[" [ expression { "," expression } [ "," ] ] "]" ;
action      = [ "|" [ name { "," name } [ "," ] ] "|" | "||" ]
              "{" { statement [ "," ] } "}" ;
statement   = name "=" expression
            | name call_args ;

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
- **Gradient values.** The grammar allows a `gradient` wherever a style value stands, and the parser accepts any name. The compiler takes `linear` and `radial`, in `bg` and `hover_bg` only: a call in any other place, such as `color`, `border`, `shadow` or a theme entry, produces `style.signature`. A call inside a call produces `syntax.expected`. See [Visual Effects](#visual-effects).
- **Declaration boundaries.** At file scope, `import`, `style`, `theme`, `record`, `context` and `pub` start a declaration. Inside a declaration, `import` before a quoted path, `pub component`, `style NAME {`, `record NAME {`, `pub style NAME {`, `pub record NAME {`, `theme NAME { NAME :`, `pub theme NAME { NAME :`, `context NAME :` and `pub context NAME :` start a new declaration. A `name` in another production never begins such a sequence, so `view { style Row {} }` parses as an unclosed `view` followed by a `style` declaration rather than two elements, and reports `syntax.expected`. `provide`, `inject`, `on_mount` and `on_unmount` are recognized only at the start of a component `member`, `theme =` starts a `theme_member` at the start of a `member`, and `theme .` starts a `token_ref` in a `style_value`; everywhere else they stay ordinary names.
- **Slot nodes.** In `node` position, `slot` always starts a `slot_node` and never an `element`: bare `slot` is the default outlet, `slot(name)` is a named outlet, and `slot(name) { ... }` provides content for `name`. Writing `slot { ... }` produces `syntax.expected`.
- **Control flow.** After `if`, the five tokens `some`, `(`, a `name`, `)` and `=` start an option pattern branch; any other `some(` starts an expression (so `if some(1) == o { ... }` parses as a comparison). `key` is recognized only after the list expression of a `for_node`; elsewhere it is an ordinary `name`. Where an `if` condition, pattern operand, `for` list expression or `for` key expression is expected, a leading `{` begins the body block rather than an action block and reports `syntax.expected` for the missing expression.
- **Conditional expressions in headers.** In those header positions, and in the condition of an `if_expr` or `if_style`, an `if_expr` must be inside parentheses, brackets or an argument list, as in `if (if a { b } else { c }) { ... }`. Without them the parser reports `syntax.expected` once, at the inner `if`. An `if_expr` has no `some(x) =` pattern branch.
- **Lexical rules not shown in the productions.**
  - A `"` directly after the name `import` starts an `import_path`.
  - A `color` consumes the entire run of `char::is_alphanumeric()` characters and `_` after `#`.
  - A `comment` ends only at LF or at the end of the file.
  - A `float` must convert to a finite `f64`.
  - The `>` that closes a type argument can be the first character of a `>=` token, as in `state xs: list<int>= []`. The parser splits that token into `>` and `=`.
- **Scope.** The grammar describes valid syntax only; parser error recovery is not encoded in the productions. Semantic rules on top of the grammar are specified in sections 4 through 10.
- **Precedence.** From tightest to loosest: field access `.name` and method calls `.name(...)`; prefix `-` and `!`; `*` and `/`; `+` and `-`; the comparison operators `==`, `!=`, `<`, `<=`, `>`, `>=`; `&&`; `||`. The arithmetic operators, `&&` and `||` are left-associative. Prefix operators nest from right to left, so `- - a` is `-(-a)`. For example, `-p.x` is `-(p.x)`, `-a * b` is `(-a) * b`, `a + 1 < b * 2` is `(a + 1) < (b * 2)`, and `a || b && c` is `a || (b && c)`.
- **Operators.** Comparison operators do not chain: in `a < b < c` or `a == b == c`, the second comparison operator produces `syntax.expected` ("comparison operators cannot be chained; add parentheses"), the parser consumes the rest of the chain, and the whole chain becomes an error node. A parenthesized form such as `(a == b) == c` is a normal comparison. Prefix `-` and `!` may be repeated. In a `style_value`, a leading `-` before a number is unchanged: style values are literals, not expressions.
- **Separators.** Argument lists, list literals, the parameter list of an `action` type, action block parameter lists and import lists require commas between items and allow one trailing comma. A type argument list `<...>` holds exactly one type and no comma. Inside an `action` block, commas between statements are optional, and so are commas between record fields. Style entries, theme entries and component fields have no separator.
- **Modifiers.** Modifiers appear after the optional argument list and before any child block; a modifier after a child block is a syntax error. Each modifier requires parentheses, so `.bold` without `()` is a syntax error.
- **Nesting limit.** `parse()` allows a maximum nesting depth of 64, covering element, slot-node and control-flow nesting, parenthesized expressions, list literals, argument lists, type arguments, action blocks and the height of an expression, in which every prefix operator, every `.name` or `.name(...)` step, every list literal and every record construction adds one level. An entire `if` / `else if` / `else` chain is parsed iteratively and counts as one nesting level, for a control-flow node as well as for a conditional expression, whose height is one more than that of its tallest condition or value. Exceeding this limit produces `syntax.depth`. `parse_with_max_depth` clamps caller-supplied depths to `1..=256`.

## 4. Files, Imports and Components

### Declarations and Imports

A `.wf` file contains `import`, `style`, `theme`, `record`, `context` and `component` declarations in any order. A style, theme, record, context or component may be referenced before its declaration in the same file. `pub style`, `pub theme`, `pub record`, `pub context` and `pub component` make declarations importable from other files.

`FileResolver` anchors project resolution at the directory of the canonical entry target (the entry path with symbolic links and junctions resolved). The entry file itself may have any file name (for example, `entry.txt` passes `weft check`).

Each `import` declaration names a relative path and a nonempty brace-enclosed list of `pub style`, `pub theme`, `pub record`, `pub context` and `pub component` names from the target module:

- Every import path requires an explicit lowercase `.wf` extension (`import "a.WF"` produces `module.import`).
- Paths resolve relative to the importing file. Both `/` and `\` separate path segments.
- `.` and empty segments are ignored. `..` moves up one directory without escaping above the project root (`./sub/../a.wf` resolves, while `../a.wf` from the entry directory produces `module.import`).
- The canonical target must remain inside the project root, including through symbolic links and junctions.
- Only `pub style`, `pub theme`, `pub record`, `pub context` and `pub component` definitions can be imported. Importing a private definition produces `module.private`, and an absent name produces `module.missing_export`. Imported names are local bindings in the importing module and are not re-exported.
- Across the back edge of a `module.cycle`, an imported component, context or theme stays unresolved without further diagnostics, and an imported component adds no edge to the component cycle check.
- An empty import list (`{}`) is a syntax error.

Path rules, portability restrictions and visibility details are specified in [Module resolution](rfcs/0002-wf-style-and-modules.md#module-resolution).

For a complete two-file project that imports styles across files, see [examples/counter/](../examples/counter/); for a three-file project importing styles, themes, a record, a context and components, see [examples/checklist/](../examples/checklist/); and for a two-file Todo app hosted via the experimental `weft-host` embedding crate, see [examples/todo/](../examples/todo/).

### Entry Component and Namespaces

`weft run`, `weft dev`, `weft snapshot` and `weft play` execute the first component declared in the entry file. A component may invoke other components declared in the same file or imported as `pub component` (section 8); `weft check` validates all reachable modules and `weft ir` prints entry components followed by transitively called components from other files.

`weft check` accepts files without components, such as style-only modules. Running a componentless file with `weft run` prints ``error: no component found in `PATH` `` and exits 1; `weft snapshot` reports `snapshot.component`, and `weft play` reports `play.component`.

In one file, components, contexts, records, styles and themes share a single namespace, imported names included. A name declared or imported twice produces `name.duplicate`, except that two styles keep producing `style.duplicate` (section 9). A record cannot take the name of a built-in type (`int`, `float`, `string`, `bool`, `theme`, `list`, `option` or `action`), and a component cannot take the name of a built-in element (`Column`, `Row`, `Text`, `Button`, `TextInput`, `ScrollView`) or `slot`; each produces `name.duplicate` at its name. Field names belong to a separate namespace in each component, so a field may share the name of its component, a context, a record, a style, a theme or `slot`.

The following example gives a record, a style and a component the same name. The style and the component each produce `name.duplicate`:

<!-- check: name.duplicate name.duplicate -->
```weft
record Card { title: string }
style Card { padding: 8 }
component Card { view { Text("x") } }
```

## 5. Fields and Types

A component declares `prop`, `state`, `derived` and `inject` fields, alongside optional `provide` members, an optional `theme = expr` member (at most one, section 8), `on_mount` and `on_unmount` lifecycle hooks (at most one of each kind, section 8), and a `view` block. `prop` and `state` hold values; `derived` computes a value from other fields; `inject` declares a read-only field populated from a context (section 8). Field names must be unique within a component (`name.duplicate`); hooks and `theme = expr` declare no name, so a field named `on_mount`, `on_unmount` or `theme` can coexist with them.

### Types and Defaults

A type annotation names one of these types:

| Type | Meaning | Default value |
| --- | --- | --- |
| `int` | signed 64-bit integer | `0` |
| `float` | 64-bit IEEE floating-point number | `0.0` |
| `string` | UTF-8 string | `""` |
| `bool` | boolean (`true` or `false`) | `false` |
| `list<T>` | immutable ordered sequence of `T` values (see [Lists](#lists)) | `[]` |
| `option<T>` | no value (`none`) or one value of type `T` (`some(x)`) (see [Options](#options)) | `none` |
| a record name | a value of that record type (see [Records](#records)) | the record built from its field defaults, if every field declares one; otherwise none |
| `theme` | a declared theme value, valid only as the whole type of a field or context (see [Themes](#themes)) | none (no default) |
| `action`, `action(T, ...)` | a callback taking the listed parameters, valid only as the whole type of a `prop` | a callback that does nothing (takes no initializer) |

Type annotations follow these rules:

- **Names.** Any name other than `int`, `float`, `string`, `bool`, `theme`, `list`, `option` and `action` must be a record declared in the file or imported into it. An unknown type name, a `list` or `option` without exactly one `<...>` argument, and a `<...>` argument on any other type produce `type.unknown`.
- **Nesting.** Lists, options and records may contain one another up to 32 levels deep: `int` has depth 0, `list<int>` and `option<int>` have depth 1, `list<option<int>>` has depth 2, and a record is one level deeper than its deepest field. The first annotation, record declaration or expression whose type would be deeper produces `type.depth`. A type inferred from an initializer (including chains such as `state a = some(0)`, `state b = some(a)`) counts too. An expression reported this way has no type afterwards, so nothing else is reported for it.
- **Action types.** An `action` type declares a callback `prop`, such as `prop on_select: action(int)`. Anywhere else it produces `action.context`: as the type of a `state` or `derived` field, as a `context` type, as a record field type, as a list element or option inner type, and as a parameter type of another `action` type. A callback `prop` takes no initializer (`action.context`). Callback `prop`s can be invoked as statements inside action blocks, supplied by a caller with an action block or a forwarded callback `prop` of the identical `action` type (sections 8 and 10), forwarded to `on_click` or `on_submit` when parameterless, or forwarded to `on_change` when `action(string)`. Reading a callback as a value or calling it in expression position produces `action.context`.
- **Inference.** A type annotation may be omitted on a field that has an initializer, in which case the type is inferred. A `prop` or `state` with neither an annotation nor an initializer produces `field.initializer`. A `derived` field requires an initializer, otherwise `field.initializer`. An `inject` field takes its type from the context it names and writes neither a type annotation nor an initializer.
- **Defaults.** An annotated `prop` or `state` without an initializer receives the default value of its type. A `state` whose type has no default, such as `theme` or a record with a required field, needs an initializer (`field.initializer`). A `prop` of such a type passes `weft check` on its declaration, and every component invocation must pass it (`prop.missing`). The CLI commands (`weft run`, `weft dev` and `weft snapshot`) supply no root props, so an entry component with such a prop fails before the first frame with an error that names the prop, such as ``root component `App` requires prop `todo` ``; a Rust host embedding the program through the experimental `weft-host` crate can supply initial root props with `App::set_prop` ([RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md)).
- **Conversion.** The only implicit type conversion is `int` to `float`. It applies wherever a value is checked against an expected type: the initializer of an annotated field, a record field or context default, a `provide` expression, an action assignment, a component `prop` argument, a callback invocation argument, a record construction or `with` argument, a list method argument, the argument of a `some(...)` that has an expected type, the argument of `unwrap_or`, and each element of a list literal whose element type is `float`. Every other mismatch produces `type.mismatch` (for example, `state x: int = 1.5`). A list or option value never converts as a whole (see [Lists](#lists) and [Options](#options)).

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

The following example relies on the default of a record type and of a list type, and annotates a nested list, whose type ends with two `>` tokens (`weft check` succeeds):

<!-- check: ok -->
```weft
record Point { x: float = 0, y: float = 0 }

component Defaults {
    prop origin: Point
    state samples: list<float>
    state grid: list<list<int>> = [[1, 2], []]
    derived count = samples.len()
    derived x = origin.x
    view { Text("{count} {x}") }
}
```

The following example annotates a field with `option<int>`, reads it with a pattern branch and resets it with `none` (`weft check` succeeds):

<!-- check: ok -->
```weft
component Optional {
    state picked: option<int>
    view {
        if some(n) = picked {
            Button("Picked {n}", on_click: { picked = none })
        } else {
            Button("Pick", on_click: { picked = some(1) })
        }
    }
}
```

The following example declares two callback props and a `state` of an `action` type. Only the `state` is rejected, with `action.context`:

<!-- check: action.context -->
```weft
component Callbacks {
    prop on_done: action
    prop on_pick: action(int, string)
    state saved: action(int)
    view { Text("x") }
}
```

### Records

A `record` declaration defines a named type with typed fields. `pub record` also makes it importable (section 4).

- **Fields.** Each field has a name and a type, which may be a scalar, a list, an option or another record. Field names are unique within a record (`name.duplicate`).
- **Field defaults.** A field declared with `= expression` may be omitted when the record is constructed. A field without a default is required (including a field of type `option<T>` without `= none`). A default is a constant expression: it may contain literals, operators, conditional expressions, list literals, option values (`none`, `some(...)`) and record constructions, and read fields and call methods of such values, but it cannot name a component field or any other name (`name.undefined`), except a visible theme. A record field cannot hold a theme, so a theme name in a default is still an error, such as `type.mismatch` for `a: int = dark`.
- **When defaults are evaluated.** The engine evaluates every field default once per program generation when a program starts or reloads, before it creates any component instance, including the defaults of records that are never used. All instances of the generation share the stored defaults, which are charged once to the generation's retained-value budgets; a construction that omits a field uses the stored value. A default that fails, for example with a computed division by zero or by exceeding a retained-value budget, stops `weft run`, `weft dev` and `weft snapshot` before the first frame. In `weft dev`, a reload with a failing default is rejected and the running program stays active.
- **Recursion.** A record cannot contain itself through any chain of field types, list element types and option inner types (for example, `record Node { next: option<Node> = none }`). Each record in such a cycle produces `type.recursive`. A record also depends on every record that one of its field defaults constructs, and a cycle of these dependencies, such as `record R { b: bool = R() == R() }`, produces `type.recursive` at the default. Both checks apply to records that are never used.
- **Construction.** `Todo(id: 1, title: "Milk")` constructs a record from named arguments in any order. A missing required field or an unknown field produces `record.field`, a repeated field produces `argument.duplicate`, and a positional argument produces `element.arity`. Each argument is checked against its field type. In an expression, `Name(...)` must name a record: a callback there produces `action.context`, and any other name produces `name.undefined`.
- **Access and update.** `todo.title` reads a field. An unknown field, or a field of a value that is not a record, produces `record.field`. `todo.with(done: true)` returns a copy with the named fields replaced. It follows the construction rules, except that every field is optional. A record has no other method (`call.unknown`).
- **Equality.** `==` and `!=` compare two records of the same record type field by field (section 6). Records are not ordered.
- **Identity.** Records are nominal: two records with the same fields are different types. During `weft dev`, a `state` keeps its value across a reload only when its type is unchanged. A record type is unchanged when its defining file, name, field names, field order and field types all match. Defaults are not part of the type.

The following example declares a record with defaults, constructs it, reads its fields and updates it with `with` (`weft check` succeeds):

<!-- check: ok -->
```weft
record Todo {
    id: int,
    title: string = "untitled",
    done: bool = false,
}

component Detail {
    state todo = Todo(id: 1, title: "Milk")
    derived title = todo.title
    derived done = todo.done
    view {
        Column(gap: 8) {
            Text("{title}: {done}")
            Button("Done", on_click: { todo = todo.with(done: true) })
        }
    }
}
```

The following example omits the required field `id` and reads a field that `Todo` does not declare, producing two `record.field` diagnostics:

<!-- check: record.field record.field -->
```weft
record Todo { id: int, title: string = "untitled" }

component Missing {
    state todo = Todo(title: "Milk")
    derived color = todo.color
    view { Text("x") }
}
```

The following record contains itself through a list, producing `type.recursive`:

<!-- check: type.recursive -->
```weft
record Tree { value: int, children: list<Tree> }

component Forest {
    view { Text("x") }
}
```

The following default names a component field, which a constant expression cannot do, producing `name.undefined`:

<!-- check: name.undefined -->
```weft
record Config { size: int = base }

component Constant {
    state base: int = 4
    state config: Config
    view { Text("x") }
}
```

The following `state` has a record type with a required field and no initializer, producing `field.initializer`:

<!-- check: field.initializer -->
```weft
record Todo { id: int }

component Required {
    state todo: Todo
    view { Text("x") }
}
```

### Lists

A `list<T>` value is an immutable ordered sequence of `T` values. A list literal is written `[a, b, c]`, with an optional trailing comma.

- **Element type.** Without an expected type, the element type of a list literal is the common type of its elements. A mix of `int` and `float` becomes `float`, and any other mix produces `type.mismatch`. An empty `[]`, also when nested as in `[[]]`, has no element type and produces `type.inference`.
- **Expected types.** Where a `list<T>` is expected, each element of a list literal is checked against `T`. An empty `[]` is therefore valid there, and nested literals and record constructions are checked the same way. An `int` element of a `list<float>` converts after it is evaluated: `[7 / 2]` as a `list<float>` is `[3.0]`. These positions have an expected type:
  - the initializer of an annotated field, a record field or context default, a `provide` expression, and the value of an assignment to a field;
  - a record construction or `with` argument, a component `prop` argument, and a callback invocation argument;
  - a list method argument, such as the `x` of `xs.append(x)`, the argument of a `some(...)` that has an expected type, and the argument of `unwrap_or`;
  - an operand of `==` or `!=` that is a list literal, `none` or `some(...)`, when the other operand does not have one of these three forms: the other operand's type is the expected type, on either side.
- **Equality.** `==` and `!=` compare two lists of the same list type element by element (section 6). When both operands are list literals (or one is `none` or `some(...)`), each is typed without an expected type and the two types must be equal, so `[1] == [1.0]` produces `type.mismatch` in either order. With `xs: list<int>`, `xs == []` and `[] == xs` are both valid. Lists are not ordered.
- **Invariance.** List types are invariant. A `list<int>` value never converts to `list<float>`; only the elements of a literal convert.
- **Methods.** A list has the four methods below. They take positional arguments only (a named argument produces `element.arity`). An unknown method produces `call.unknown`, and a wrong number of arguments produces `call.arity`.

| Method | Result |
| --- | --- |
| `xs.len()` | `int`, the number of elements |
| `xs.append(x)` | a new list with `x` added at the end |
| `xs.remove_at(i)` | a new list without the element at index `i` |
| `xs.set_at(i, x)` | a new list with the element at index `i` replaced |

- **Indexes.** Indexes are zero-based `int`s. An index outside `0..len` is an evaluation error: in an action, the window prints `action error: ...` and the list keeps its value.
- **Limits.** A list holds at most 65,536 elements. One value holds at most 65,536 list elements, record fields and `some` values, counted at every nesting level. Exceeding either limit is an evaluation error (section 12).
- **Not available.** There is no index operator, `map` or `filter` (views iterate lists with `for`; see section 8).

The following example keeps a list of records and edits it with the list methods. `ratios` shows that an `int` element converts after its own evaluation, so its first element is `3.0` (`weft check` succeeds):

<!-- check: ok -->
```weft
record Todo { id: int, title: string = "untitled" }

component Todos {
    state todos: list<Todo> = []
    state ratios: list<float> = [7 / 2, 1.5]
    derived count = todos.len()
    derived empty = todos == []
    view {
        Column(gap: 8) {
            Text("Todos: {count}, empty: {empty}")
            Button("Add", on_click: { todos = todos.append(Todo(id: count)) })
            Button("Rename first", on_click: {
                todos = todos.set_at(0, Todo(id: 0, title: "First"))
            })
            Button("Remove first", on_click: { todos = todos.remove_at(0) })
        }
    }
}
```

The following empty list has no annotation to take its element type from, producing `type.inference`:

<!-- check: type.inference -->
```weft
component Empty {
    state items = []
    view { Text("x") }
}
```

The following example assigns a `list<int>` value to a `list<float>` field and compares two literals of different list types, producing two `type.mismatch` diagnostics:

<!-- check: type.mismatch type.mismatch -->
```weft
component Invariant {
    state whole: list<int> = [1, 2]
    state ratios: list<float> = whole
    derived same = [1] == [1.0]
    view { Text("{same}") }
}
```

The following example calls a method that lists do not have and passes an argument to `len`, producing `call.unknown` and `call.arity`:

<!-- check: call.arity call.unknown -->
```weft
component Calls {
    state items: list<int> = [1, 2]
    derived first = items.first()
    derived size = items.len(1)
    view { Text("{size}") }
}
```

### Options

An `option<T>` value holds either no value (`none`) or one value of type `T` (`some(x)`).

- **Type and restrictions.** A bare `option`, or `option` with more than one type argument, produces `type.unknown`. `T` may be any type except `action` (`action.context`) or `theme` (`theme.context`).
- **Construction and expected types.**
  - `some(x)` takes exactly one positional argument: any other count produces `call.arity`, and a named argument produces `element.arity`.
  - Without an expected type, `some(x)` has type `option<T>`, where `T` is the type of `x`. With an expected type `option<T>`, `x` is checked against `T`, so an `int` converts to `float` and `some([])` takes its element type from `T`.
  - `none` requires an expected option type, like `[]`. Without one it produces `type.inference`.
  - Where a non-option type is expected, `none` and `some(...)` produce `type.mismatch`, and the argument of `some(...)` is checked without cascading type diagnostics.
  - Expected-type positions are those listed for [Lists](#lists), including record field and context defaults, the argument of a `some(...)` with an expected type, and the argument of `unwrap_or`.
  - `==` and `!=` treat `none`, `some(...)` and list literals alike: an operand of one of these forms takes the other operand's type as its expected type on either side unless the other operand also has one of these forms, in which case both are typed without an expected type and their types must match (`some(1) == some(1.0)` and `[1] == some(1)` produce `type.mismatch`; `none == none`, `[] == some(1)` and `some(1) == []` produce `type.inference`).
- **Methods.** Option methods take positional arguments only (a named argument produces `element.arity`). An unknown method produces `call.unknown`, and a wrong argument count produces `call.arity`.

| Method | Result |
| --- | --- |
| `o.is_some()` | `bool`, whether `o` holds a value |
| `o.is_none()` | `bool`, whether `o` is `none` |
| `o.unwrap_or(x)` | the value `o` holds, or `x` when `o` is `none`; `x` is checked with `T` as its expected type |

  `unwrap_or` evaluates `x` only when `o` is `none`, short-circuiting like `||`: with `z = 0`, `some(1).unwrap_or(1 / z)` evaluates to `1`. A `derived` field still depends on every field `x` names.
- **Equality.** `==` and `!=` compare two options of the same option type: `none == none`, and `some(a) == some(b)` when `a == b` under the rules for `T`. Operands of different option types (such as `option<int>` and `option<float>`) produce `type.mismatch`. Options are not ordered.
- **Defaults.** The default of `option<T>` is `none`, so an annotated `prop`, `state` or `context` without an initializer defaults to `none` (allowing an optional `prop` of a record type that has no default). A record field of type `option<T>` is still required unless it declares a default such as `= none`.
- **Type depth and recursion.** `option<T>` adds one level to type depth (`option<int>` has depth 1, `list<option<int>>` depth 2), and inferred chains such as `state a = some(0)`, `state b = some(a)` enforce the 32-level limit (`type.depth`). A record that contains itself through `option<T>` produces `type.recursive`.
- **Display.** Using an option as a label or template placeholder produces `type.mismatch`. Unwrap it with a pattern branch (`if some(x) = expr`, section 8) or with `unwrap_or`.
- **Budgets and hot reload.** `some(x)` counts as one cell toward the single-value size limit (65,536) and, when retained, one cell toward the generation's retained-cell budget (1,048,576), plus any nested allocations in `x`; `none` counts nothing. In `weft dev`, an `option<T>` state migrates when `T` is identical across generations.

The following example uses `option<Task>`, `none`, `some(...)` with an expected list element type, all three option methods, `== none`, and a pattern branch (`weft check` succeeds):

<!-- check: ok -->
```weft
record Task { id: int, title: string }

component OptionDemo {
    state picked: option<Task> = none
    state scores: option<list<int>> = some([])
    derived has_pick = picked.is_some()
    derived empty_pick = picked.is_none()
    derived heading = picked.unwrap_or(Task(id: 0, title: "None")).title
    derived cleared = picked == none
    view {
        Column(gap: 8) {
            Text("{has_pick} {empty_pick} {cleared} {heading}")
            if some(task) = picked {
                Text(task.title)
            } else {
                Text("Nothing selected")
            }
            Button("Select", on_click: { picked = some(Task(id: 1, title: "Draft")) })
            Button("Clear", on_click: { picked = none })
        }
    }
}
```

The following example writes `none` without an expected type (`type.inference`) and interpolates an option into a string template (`type.mismatch`):

<!-- check: type.inference type.mismatch -->
```weft
component BadOption {
    state unknown = none
    state picked: option<int> = some(1)
    view { Text("{picked}") }
}
```

### Themes

`theme` is a built-in type whose values are the `theme` declarations in the reachable module graph (section 9), each identified by its defining file and name.

- **Positions.** `theme` is valid only as the whole type of a `prop`, `state`, `derived` field or a `context`. Anywhere else—as a record field type, `list<theme>`, `option<theme>`, an `action` parameter type, or an inferred type such as `[dark]` or `some(dark)`—it produces `theme.context`.
- **Names and shadowing.** An expression refers to a visible theme (declared in the file or imported) by its bare name only when no loop name, pattern name, callback parameter or field of that name is in scope. Fields shadow themes according to each position's scope rules, so a field declared after a `state` initializer does not shadow a theme in that initializer. A theme value can be passed through a `prop` or `context` into a file that cannot name that theme directly.
- **No default.** `theme` has no default value: a `state` or `context` of type `theme` without an initializer produces `field.initializer`, and a `prop` of type `theme` without an initializer must be passed by every caller (`prop.missing`) and fails startup if declared on the entry component.
- **Operations.** `==` and `!=` compare two theme values by defining file and name. Themes are not ordered (`type.mismatch`). Using a theme value as a label or a `theme` field as a template placeholder produces `type.mismatch`; writing `"{dark}"` where `dark` is only a theme (and not a field, parameter, loop name or pattern name) produces `name.undefined`.
- **Budgets and hot reload.** Theme values are not allocations and count toward no budget. During `weft dev`, a `theme`-typed `state` migrates only when the candidate program still declares a theme with the same defining file and name; otherwise it resets to its initializer.

The following example omits an initializer on a `theme` state (`field.initializer`) and uses `theme` inside an `option` annotation and an inferred list (`theme.context` twice):

<!-- check: field.initializer theme.context theme.context -->
```weft
theme dark { surface: #1e293b }

component BadThemeTypes {
    state missing: theme
    state wrapped: option<theme> = none
    derived list_len = [dark].len()
    view { Text("{list_len}") }
}
```

### Initializer Order and Derived Dependencies

A `prop` or `state` initializer may read only `prop` and `state` fields declared earlier in the same component. Reading a later field, any `derived` field or any `inject` field produces `name.undefined`, unless a visible theme has that name: the initializer then names the theme (see Themes).

In the following example, `total` reads `base` before `base` is declared, producing `name.undefined`:

<!-- check: name.undefined -->
```weft
component Order {
    state total: int = base * 2
    state base: int = 1
    view { Text("{total}") }
}
```

A `derived` field may read any field of its component (including `inject` fields) regardless of declaration order. The compiler sorts derived fields into dependency order.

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

### Comparison, Logical and Unary Operators

Operand and result types are:

| Operator | Operand types | Result |
| --- | --- | --- |
| prefix `-` | `int` or `float` | the operand's type |
| `!` | `bool` | `bool` |
| `==`, `!=` | two numbers (`int` or `float`, in any mix), two `string` values, two `bool` values, two `theme` values, two records of the same record type, two lists of the same list type or two options of the same option type | `bool` |
| `<`, `<=`, `>`, `>=` | two numbers (`int` or `float`, in any mix) | `bool` |
| `&&`, `\|\|` | two `bool` values | `bool` |

Any other combination produces `type.mismatch` on the span of the operator expression. As with the arithmetic operators, an operand whose type is already unknown because of an earlier error produces no further diagnostic. Strings, themes, records, lists and options are not ordered, and `bool` values are not numbers. List literal, `none` and `some(...)` operands of `==` or `!=` follow the rules in [Lists](#lists) and [Options](#options). A result can be used wherever a value of its type is accepted: `Text(count > 3)` displays `true` or `false`, whereas a `bool` in a numeric argument such as `gap` is a `type.mismatch`.

Evaluation follows these rules:

- **Order and short-circuit.** Operands evaluate left to right. `a && b` evaluates `b` only when `a` is `true`, and `a || b` evaluates `b` only when `a` is `false`. An operand that is not evaluated cannot fail: when `zero` holds `0`, `false && 1 / zero == 0` is `false`. A short-circuit skips evaluating the operand, but the fields it names are still brought up to date, and an error that such a field holds does not reach the result. A `derived` field still depends on every field its expression names, so recomputing it when a skipped operand changes is harmless.
- **Comparisons.** Two `int` operands compare exactly as signed 64-bit integers. When either operand is a `float`, an `int` operand converts to the nearest `f64` (ties to even) and the comparison is IEEE 754. Floats are always finite, so every comparison has a defined result, and `0.0 == -0.0` is `true`. Above 2^53 the conversion can round, so `9007199254740993 == 9007199254740992.0` is `true`. Mixed `int`/`float` equality is therefore not transitive above 2^53: `9007199254740993` and `9007199254740992` both equal `9007199254740992.0` but not each other. Strings compare by exact UTF-8 bytes, booleans by value, and themes by defining file and name. Records compare field by field, lists element by element (lists of different lengths are not equal), and options structurally (`none == none`, `some(a) == some(b)` when `a == b`), with these rules for the values inside them.
- **Negation.** Integer negation saturates like the other integer operators, so the negation of `-9223372036854775807 - 1` is `9223372036854775807`. The literal `-9223372036854775808` cannot be written, because `9223372036854775808` is out of range for an integer literal. Float negation flips the sign and cannot fail; the negation of `0.0` is negative zero, which displays as `-0`.

In the element arguments `gap`, `padding`, `width`, `height` and `size`, the compiler also folds prefix `-` (section 8). Comparisons and logical operators produce `bool` and do not take part in numeric folding.

The following example combines comparisons, `&&`, `||`, `!` and prefix `-` (`weft check` succeeds):

<!-- check: ok -->
```weft
component Operators {
    state count: int = 3
    state ratio: float = 1.5
    state name: string = "weft"
    state enabled: bool = true
    derived delta: int = -count + 10
    derived ready: bool = enabled && count >= 3 || name == "debug"
    derived inverted: bool = !enabled
    derived mixed: bool = count < ratio * 4
    view { Text("{delta} {ready} {inverted} {mixed}") }
}
```

The following example orders two strings, producing `type.mismatch`:

<!-- check: type.mismatch -->
```weft
component Unordered {
    state name: string = "weft"
    derived bad: bool = name < "z"
    view { Text("{bad}") }
}
```

The following example chains two comparisons, producing `syntax.expected`; write `0 < n && n < 10` instead:

<!-- check: syntax.expected -->
```weft
component Chained {
    state n: int = 5
    derived inRange: bool = 0 < n < 10
    view { Text("{inRange}") }
}
```

### Conditional Expressions

`if cond { a } else { b }` is an expression that evaluates to one of its values. Any number of `else if cond { ... }` branches may follow the first block, each block holds exactly one expression, and the final `else` is required (`syntax.expected`). It has the precedence of a `primary`: `-if a { 1 } else { 2 }` negates the result, and `if a { xs } else { ys }.len()` calls `len` on the result. To show or hide elements, use the control-flow node in section 8 instead.

- **Conditions.** Each condition must have type `bool` (`type.mismatch` at the condition).
- **Values with an expected type.** Where the position has a type, such as an annotated field, a `prop` or a record field, each value is checked against it as if it stood there alone: an `int` value converts to `float`, and `none` and `[]` take their type from it.
- **Values without an expected type.** The first value that is not `none`, `some(...)` or a list literal gives the type; failing that, the first value that is not `none` or `[]`. The other values must fit that type (`type.mismatch` at the value), except that `int` and `float` values mix and give a `float`. So `if a { none } else { some(1) }` is an `option<int>`, and `if a { none } else { none }` reports `type.inference`.
- **Allowed types.** The result can have any value type, including records, lists, options and themes, but not a callback (`action.context`). The arguments `align` and `weight` still take only a bare name, and `bind:` only a `state` name.
- **Evaluation.** Conditions evaluate in source order until one is `true`. Later conditions and values that are not selected are not evaluated, so they cannot fail. An `int` value converts to `float` after it is evaluated. As with `&&` and `||`, a `derived` field depends on every field that the expression names, including those in values that are not selected.
- **Identity.** A conditional creates no instance and no element occurrence, so an element whose label or arguments change through one keeps its focus, press and scroll offset. A `TextInput` also keeps its edit state, unless the conditional changes its value: the edit text is then refreshed as for any other value change (section 8).

The following example uses conditionals in `derived` fields, a dimension argument, a label and an action (`weft check` succeeds):

<!-- check: ok -->
```weft
component Conditional {
    state count: int = 1
    state wide: bool = false
    derived label: string = if count == 1 { "1 item" } else { "{count} items" }
    derived level: string = if count > 90 { "high" } else if count > 50 { "medium" } else { "low" }
    derived ratio: float = if wide { 7 / 2 } else { 1.5 }

    view {
        Column(gap: if wide { 16 } else { 8 }) {
            Text(label)
            Text("{level} {ratio}")
            Button(if wide { "Narrow" } else { "Wide" }, on_click: { wide = !wide })
            Button("+1", on_click: { count = if count < 99 { count + 1 } else { 0 } })
        }
    }
}
```

The following example leaves out the final `else`, producing `syntax.expected`:

<!-- check: syntax.expected -->
```weft
component NoElse {
    state busy: bool = true
    view { Text(if busy { "Working" }) }
}
```

The following example mixes an `int` and a `string` value, producing `type.mismatch`:

<!-- check: type.mismatch -->
```weft
component MixedValues {
    state known: bool = true
    derived shown = if known { 1 } else { "unknown" }
    view { Text(shown) }
}
```

### Zero Divisors

Division by a literal `0` or `0.0`, optionally negated as in `-0` or `-(0.0)`, in a well-typed numeric expression is diagnosed at check time with `number.division_by_zero`:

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

- **Literal zero.** A literal `0` or `0.0` divisor, optionally negated (such as `-0` or `-(0.0)`), in a well-typed numeric expression produces `number.division_by_zero` at check time, once.
- **Folded zero in a dimension.** In the element arguments `gap`, `padding`, `width`, `height` and `size`, the compiler folds constant subexpressions. A divisor that folds to zero (such as `padding: n / (2 - 2)` or `size: n / (1.0 - 1.0)`) produces `style.value` at check time, even when the numerator reads a field and even when a later modifier overrides the argument (such as `Column(padding: 1 / (2 - 2)).padding(4)`). When the whole argument is a conditional expression, each of its values is folded on its own, whichever one is selected. A conditional inside a larger expression is not folded, and neither are its values.
- **Computed zero elsewhere.** A computed zero divisor passes `weft check` and fails when evaluated. This applies to `prop`, `state` and `derived` initializers, labels, actions, and dimension arguments whose divisor reads a field (such as `padding: 4 / z` when `z` is `0`). A failing `state` initializer such as `1 / (2 - 2)` stops `weft run` with `runtime error: integer division by zero` before a window opens. In `weft snapshot`, `Text(1 / (2 - 2))` and `padding: 4 / z` report `snapshot.frame`, and the `LateDivide` example above reports ``snapshot.frame: derived field `ratio` failed: integer division by zero``.
- **Overridden arguments are not evaluated.** With `Column(padding: 4 / z).padding(4)`, `weft snapshot` succeeds because `weft-engine` evaluates only surviving style bindings (section 9).

This check-time versus evaluation-time split is characterized in `crates/weft-engine/src/baseline_tests.rs` and remains unchanged in M2.5.

### Action Context and Value Display Format

Action blocks, with or without a parameter list, are `primary` expressions in the grammar, but are valid only as the value of `on_click`, a component callback `prop` argument, or an `on_mount` or `on_unmount` lifecycle hook. Using an action block anywhere else, including as a non-callback `prop` argument, produces `action.context`.

When a value is displayed in a label or interpolated into a string template, it formats as follows:

- `int` is written in decimal.
- `float` uses Rust's default `f64` `Display` formatting, which does not use scientific notation: `1.0` formats as `1`, `0.1 + 0.2` as `0.30000000000000004`, `1000000000000000000000.0` as `1000000000000000000000`, and `0.0000001` as `0.0000001`.
- `bool` formats as `true` or `false`.

### Displayable Types

Labels and string templates display `int`, `float`, `string` and `bool` values only. A list, record, option, theme or callback used as a label or as a placeholder produces `type.mismatch`. To display part of such a value, use an expression of a displayable type as the label, such as `Text(todo.title)` or `Text(todos.len())`, unwrap an option with `if some(x) = expr` or `unwrap_or`, or name a `derived` field of a displayable type in a placeholder.

The following example interpolates a list into a string template, producing `type.mismatch`:

<!-- check: type.mismatch -->
```weft
component Shown {
    state items: list<int> = [1, 2]
    view { Text("Items: {items}") }
}
```

## 7. String Templates

Inside a string literal, `{` begins a placeholder that runs to the next `}`. If the text between the braces, with leading and trailing whitespace trimmed, matches an ASCII identifier (`[A-Za-z_][A-Za-z0-9_]*`, including reserved word spellings), it is parsed as a placeholder name. Whitespace inside the braces is allowed, as in `{ count }`. A placeholder interpolates the current value of that field, action block parameter, enclosing loop variable or enclosing option pattern binding, which must have a displayable type (section 6). The template expression has type `string`.

A placeholder name that does not refer to a declared field, parameter, loop variable or option pattern binding produces `name.undefined` (including theme declaration names such as `"{dark}"` when no such local name is in scope). Because reserved words match the identifier pattern, `{true}`, `{view}` and `{for}` also produce `name.undefined`.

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
| `TextInput` | exactly 1 (the value), or none with `bind` | `bind`, `on_change`, `on_submit`, `placeholder` | no |
| `ScrollView` | none | `gap`, `padding`, `align`, `width`, `height` | yes |

Argument checking follows these rules:

- The wrong number of positional arguments produces `element.arity`, including a `TextInput` with neither a positional value nor `bind`, or with more than one positional argument.
- Children on `Text`, `Button` or `TextInput` produce `element.children`.
- A repeated named argument produces `argument.duplicate`.
- On a known element, a named argument that the element does not accept produces `argument.unsupported`, including names unused by any element.
- `argument.unknown` is emitted only on an unknown element, for an argument name that no element uses. The argument names recognized across built-in elements are `align`, `weight`, `gap`, `padding`, `width`, `height`, `size`, `on_click`, `bind`, `on_change`, `on_submit` and `placeholder`.
- Positional and named arguments may appear in any order.
- Labels on `Text` and `Button` take a value of a displayable type: `int`, `float`, `string` or `bool`. Non-string values use the display format in section 6. A list, record, option, theme or callback label produces `type.mismatch`.
- On `TextInput`, both the positional value and `placeholder` must be `string` expressions; any other type produces `type.mismatch`. Both are evaluated in every frame, like labels.
- Numeric arguments (`gap`, `padding`, `width`, `height`, `size`) accept any `int` or `float` expression, including expressions reading fields. Non-numeric values produce `type.mismatch`. Constant-folded values, including prefix `-`, are validated against the style value ranges (section 9) at check time with `style.value`, including folded-zero division (section 6). For example, `width: -4` folds to a negative number and reports `style.value`, while `gap: -(2 - 4)` is valid. When the whole argument is a conditional expression, each value is validated this way and its condition is never folded, so `gap: if true { 4 } else { -4 }` reports `style.value`. Expressions that read fields, and conditionals inside a larger expression, are validated when a frame is built.
- Enum arguments take bare names: `align` accepts `start`, `center`, `end` or `stretch`; `weight` accepts `regular`, `medium` or `bold`. Strings or any other value produce `argument.enum`.
- `on_click` on `Button` and `on_submit` on `TextInput` take an action block with no parameters or a forwarded parameterless callback `prop` (section 10).
- `on_change` on `TextInput` takes an action block with one parameter (receiving the proposed `string`) or a forwarded callback `prop` of type `action(string)`. A block with another parameter count or a forwarded callback of another signature produces `type.mismatch`; any other value produces `action.context`.
- `ScrollView` takes the same named arguments as `Column`, with the same types, checks and defaults.

The following example uses `Column`, `Row`, `Text` and `Button` with layout, reactive dimension, enum and action arguments (`weft check` succeeds):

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

### `TextInput` and `bind:`

`TextInput` is a controlled single-line input: `TextInput(value, on_change: |text| { ... }, on_submit: { ... })` displays `value`, proposes every edit to `on_change` as the whole new text, and runs `on_submit` on Enter.

`TextInput(bind: name)` is compiler sugar for `TextInput(name, on_change: |text| { name = text })`, binding the input to a `string` `state` field of the component that wrote the element (the author component—in slot content, the component that wrote the slot content):

- **Target rules.** The argument to `bind` must be a bare name:
  - an unknown name produces `name.undefined`;
  - a name resolving to anything other than a `state` field—including a `prop`, `derived` or `inject` field, a loop variable, a pattern binding, a callback parameter or a visible theme—produces `bind.target`;
  - any other expression (such as `draft.title` or `"text"`) also produces `bind.target`;
  - a `state` field whose type is not `string` produces `type.mismatch`.
- **Conflicts.** Combining `bind` with a positional value or with `on_change` produces `bind.conflict` at the `bind` argument. `on_submit` and `placeholder` combine freely with `bind`.
- **Lowering.** The compiler lowers `bind: name` to a value expression reading the field (carrying the name's span) and a synthesized action with one parameter `text: string` and one statement assigning that parameter to the field (the action, parameter and statement carry the span of the whole `bind` argument). Lowering refers to both the field and the parameter by their resolved ids rather than by name, so `bind: text` binds a field named `text` without colliding with the synthesized parameter (which is exempt from action parameter name rules) and slot content assigns the author's field. `weft ir` prints the lowered form.

The following example uses a `TextInput` with `bind:`, `placeholder` and `on_submit` inside a `ScrollView` (`weft check` succeeds):

<!-- check: ok -->
```weft
component TodoInput {
    state draft: string = ""
    state items: list<string> = []
    view {
        ScrollView(gap: 8, padding: 12) {
            TextInput(
                bind: draft,
                placeholder: "Add a task...",
                on_submit: {
                    items = items.append(draft)
                    draft = ""
                },
            )
            for item in items {
                Text(item)
            }
        }
    }
}
```

The following example binds a `prop` (`bind.target`) and combines `bind` with a positional value (`bind.conflict`):

<!-- check: bind.conflict bind.target -->
```weft
component BadBind {
    prop title: string = "Read-only"
    state draft: string = ""
    view {
        Column {
            TextInput(bind: title)
            TextInput(draft, bind: draft)
        }
    }
}
```

### Component Invocation

A node whose name is not a built-in element resolves to a component declared in the same file (in any declaration order) or to an imported `pub component`. Any other name produces `element.unknown`.

Arguments on a component invocation are named and set the callee's `prop` fields:

- A positional argument produces `element.arity` at the argument.
- A name that is not a `prop` of the callee, including `state` and `derived` fields, produces `argument.unsupported` at the argument.
- A repeated argument produces `argument.duplicate` at the repeated argument.
- Each value argument is checked with the prop's type as its expected type, so `int` converts to `float` and list literals take the prop's element type. Any other type mismatch produces `type.mismatch` at the argument. A record-typed `prop` of an imported component works even when the caller does not import that record, because the type table is shared across the module graph.
- A `prop` that is not passed, has no initializer and whose type has no default (such as a record with a required field) produces `prop.missing` once per missing prop at the call's name. Callback `prop`s are never missing: an omitted callback does nothing.
- A style modifier on a component invocation produces `style.target` at the modifier.
- A callback `prop` accepts an action block whose parameter count matches the prop's `action` type (section 10), or a forwarded callback `prop` of the caller with the identical `action` type. A different `action` type or any other value produces `type.mismatch` at the argument (or at the block's parameter list on a count mismatch). An action block passed to a non-callback `prop` produces `action.context`.

At runtime, component invocation executes as follows:

- **Instances and reactive props.** Every rendered invocation creates a live component instance with its own `prop`, `state` and `derived` fields in a reactive scope owned by its rendering parent's scope. All instances of one program generation share one reactive runtime and one set of pre-evaluated record defaults. Each passed value argument becomes a reactive memo in the callee's scope that evaluates in the caller's context and is retained by the callee; an allocation already retained by the caller is shared at no extra cost. Omitted value `prop`s take their initializer or type default, and omitted `prop` and `state` initializers run once in declaration order (and may read `prop`s). Reads of `prop` and `derived` fields observe every write made earlier in the same reactive batch before any frame is prepared.
- **Fragments.** A component adds no layout node of its own. Its view roots are spliced in order at the call site between its siblings.

### Slots

A component's view may declare outlets where caller-supplied content renders:

- Bare `slot` is the default outlet, and `slot(name)` is a named outlet.
- Each slot name, the default included, may have at most one outlet in a component's view, including outlets placed inside `if` branches or inside content passed to other components. A second outlet produces `slot.duplicate` at that outlet.
- An outlet inside a `for` body (including a forwarding outlet inside slot content passed by a call in the loop) produces `slot.context` at the outlet; it does not count toward `slot.duplicate`, and callers still see its slot as declared.
- Outlets in the runnable root component are valid and render nothing. An outlet whose content the caller did not provide also renders nothing.
- In a component invocation's child block, nodes other than `slot(name) { ... }` (including `if` and `for` nodes) form the default content, and each `slot(name) { ... }` provides content for `name`. Writing `slot { ... }` is a syntax error (`syntax.expected`).
- **Scope and rendering parent.** Slot content renders in place at the outlet inside the callee's layout. It remains lexically scoped in the caller: identifiers read the caller's fields and enclosing loop variables, and actions run in the caller's instance. Any component instance created by slot content has the outlet's instance as its rendering parent (for forwarded content, the outlet at the end of the forwarding chain).
- A component forwards its own slot content by placing an outlet inside content passed to another component, such as `Panel { slot }` or `Panel { slot(footer) { slot(footer) } }`. Content renders at most once.
- Slot content errors:
  - Default content for a callee without a default outlet produces `element.children` at the call.
  - Content for a name the callee has no outlet for produces `slot.unknown` at the provider's name.
  - Two providers for one name in one call produce `slot.duplicate` at the second provider.
  - A provider anywhere other than directly inside a component invocation's child block (including at the root of `view`, inside a built-in element, nested inside another provider, or inside an `if` or `for` within a child block) produces `slot.context` at the provider.

### Control Flow

Views support conditional branches (`if`/`else if`/`else`) and loops (`for`).

- **Conditions.** `if cond { ... }`, followed by any number of `else if cond { ... }` branches and an optional `else { ... }`. Each boolean condition must have type `bool` (`type.mismatch` at the condition). The first branch whose condition evaluates to `true` (or whose pattern matches) renders; if none matches, the `else` branch renders if present, otherwise nothing renders.
- **Pattern branches.** Any `if` or `else if` branch may write `if some(x) = expr { ... }` (recognized by the five-token sequence `some`, `(`, name, `)`, `=`; any other `some(` starts an expression, so `if some(1) == o { ... }` is a comparison).
  - `expr` must have an `option<T>` type (`type.mismatch`) and has no expected type, so `if some(x) = none` produces `type.inference`.
  - When `expr` evaluates to `some(v)`, the branch is taken with `x` bound to `v` (of type `T`) in the branch's body only (out of scope in later branches). When `expr` is `none`, the branch is skipped and the chain continues.
  - `x` follows the read-only and collision rules of loop names: assigning to `x` produces `action.immutable`, calling `x` produces `call.unknown`, repeating a field, injected name, enclosing loop name or enclosing pattern name produces `name.duplicate` (and likewise for a loop name or callback parameter repeating an enclosing pattern name), and `x` is readable anywhere in the body (including nested control flow, labels, arguments, templates, `prop` arguments, action blocks, slot content and the conditions of a conditional `.use(...)`) but not in field initializers.
  - **Identity and staging.** Like any branch, a pattern branch adds no layout node and no snapshot path step, and the bound value adds nothing to component instance identity or button press identity (unlike a `for` key, while keys of inner `for` loops still count). While the branch stays selected, changing the held value keeps surviving instances and button presses alive and updates `x` and `prop`s reading it; switching between `some` and `none` creates or detaches instances as for any branch. The bound value is staged with frame preparation, committed on submission and retained like a loop binding.
- **Loops.** `for item in list { ... }` or `for item, index in list { ... }`, each optionally followed by `key expr` before `{`. A loop renders its body once per element of the list, in list order.
  - The list expression must have a `list<T>` type (`type.mismatch` at the expression). It has no expected type, so a list literal infers its element type and `[]` produces `type.inference`.
  - `item` receives type `T`, and the optional `index` receives type `int`.
- **Keys.** The optional `key` expression must have type `int` or `string` (`type.mismatch` at the key expression). It may read `item`, component fields and enclosing loop variables; the loop's own `index` is not in scope in `key` (`name.undefined`).
  - Without `key`, an element's zero-based `int` index is its key.
  - Two elements producing the same key in one evaluation fail the frame with ``duplicate key `K` in `for` `` (`int` keys in decimal; `string` keys as a Rust-escaped quoted string of the first 64 Unicode scalar values, followed by `…` when longer).
- **Rendering and evaluation.** Control-flow nodes add no layout node and no snapshot path step; their output is spliced among their siblings in order. Conditions, lists and keys are evaluated from current state each time a frame is prepared.
- **Loop names.**
  - `item` and `index` are read-only in the body: assigning to one produces `action.immutable` at the target (in both `on_click` and callback blocks), and calling one as a statement produces `call.unknown`.
  - A loop name that repeats the other name of the same `for` (such as `for x, x`), a component field or an enclosing loop name produces `name.duplicate` at the repeating name and is not bound again, so uses resolve to the earlier binding (a later type error can still follow when the earlier binding has another type).
  - A callback parameter that repeats an enclosing loop name produces `name.duplicate` at the parameter.
  - Loop names are readable anywhere in their `for` body, including nested control flow, element labels and arguments, string templates, component `prop` arguments, `on_click` and callback blocks, the conditions of a conditional `.use(...)`, and slot content written in the body. Field initializers cannot read loop names.
- **Unknown types.** When a condition, list or key expression already failed to type-check, no further diagnostic is reported for it. When a `for` list has an unknown type, `item` gets an unknown type too so its uses do not cascade.
- **Outlets and providers.** Outlets in `if` branches are valid and share the single-outlet-per-name rule across the whole view (`slot.duplicate`). Outlets inside a `for` body (including forwarding outlets inside slot content passed by a call in the body) produce `slot.context` without triggering `slot.duplicate` and while still declaring their slot to callers. A `slot(name) { ... }` provider inside an `if` or `for` within a call's child block produces `slot.context`.

The following example combines `if`/`else if`/`else`, keyed and unkeyed `for` loops, contextual `key` as a loop name, loop names read in expressions, templates, props and callbacks, and an outlet in an `if` branch (`weft check` succeeds):

<!-- check: ok -->
```weft
record Todo { id: int, title: string = "" }

component RowItem {
    prop label: string
    prop scale: float = 1.0
    prop on_pick: action(int)
    view {
        Button(label, on_click: { on_pick(1) })
    }
}

component Guard {
    prop show: bool = true
    view {
        Column {
            if show { slot } else { Text("Hidden") }
        }
    }
}

component ControlFlow {
    state mode: int = 0
    state todos: list<Todo> = []
    state chosen: int = 0
    view {
        Column {
            if mode == 0 {
                Text("Zero")
            } else if mode == 1 {
                Text("One")
            } else {
                Text("Other")
            }
            Guard(show: mode == 0) {
                for key, idx in todos key key.id {
                    RowItem(
                        label: "{idx}: {mode}",
                        scale: idx,
                        on_pick: |delta| { chosen = key.id + idx + delta }
                    )
                }
            }
        }
    }
}
```

The following example triggers control-flow diagnostics: a non-`bool` condition (`type.mismatch`), reading `index` inside `key` (`name.undefined`), a repeated loop name (`name.duplicate`), assigning to a loop name (`action.immutable`) and an outlet inside a `for` body (`slot.context`):

<!-- check: action.immutable name.duplicate name.undefined slot.context type.mismatch -->
```weft
component BadControlFlow {
    state items: list<int> = [1, 2]
    view {
        Column {
            if 1 { Text("bad cond") }
            for item, idx in items key idx {
                Button("{item}", on_click: { item = 0 })
                slot
            }
            for x, x in items { Text("{x}") }
        }
    }
}
```

### Instance Identity and Hot Reload

Every live instance carries a program-independent identity used both to preserve state across dynamic frames and to match instances across hot reloads in `weft dev`:

- The root instance is identified by the canonical entry path and the root component's name.
- Every other instance is identified by its rendering parent's identity, its call site, and the keys of its enclosing `for` loops (outermost first): the lexical owner component's defining file and name, the called component's defining file and name, the call's zero-based positional ordinal among the owner's calls to that same component in source order (across branches, loop bodies and slot content), and the key values of the `for` nodes that enclose the call in its lexical owner's view (for slot content written inside a loop, the providing call's enclosing keys followed by any loops inside the content).
- **Survival, detaching and reattachment.** An instance survives frame preparation while its identity is still rendered, so component state follows keys (or indexes in an unkeyed loop). When a surviving item's value changes while its key stays the same, its loop bindings and any `prop`s reading them update. When an identity disappears, the instance detaches: it stays alive and keeps handling input from the last submitted frame until a frame without it is submitted, after which its reactive scope is disposed. If its identity is rendered again before that submission, it is reattached with its state. An instance created and removed before ever being submitted is disposed directly.
- **Hot reload.** During `weft dev`, a candidate generation migrates each `state` field whose instance identity, field name, `state` kind and resolved type all match, preserving allocation sharing across instances. A parent's state is migrated before its view is evaluated, so conditions, lists and keys that decide which child instances exist read migrated state.
- **Positional shift with loops.** Because call sites are positional per callee component, inserting a call to `C` before existing calls to `C` in the same owner shifts their ordinals, and a new instance takes over the old state only when the full identity—rendering parent and keys included—still matches:
  - When shifted calls share their rendering parent and enclosing loops, the inserted call takes over the first old instance's state, each later call takes the state of the call before it, and only the last call starts fresh.
  - Otherwise identities stop matching: inserting `C()` before `for k in [1, 2] key k { C() }` gives the inserted call the loop call's old ordinal without keys and the loop's calls a new ordinal with keys, so all three instances start fresh.
  - Calls to other components keep their identities, and an import rebound to a different file changes the site so those instances start fresh.
- A reload candidate that fails in a record default, a context default, any component initializer or its initial frame is dropped while the active generation stays interactive.

### Frames and Input

- **Staged preparation and reload.** Preparing a frame reconciles the instance tree and updates loop bindings provisionally, and also stages focus loss (when the focused occurrence disappears), edit-text refreshes (and any resulting composition cancellation), horizontal text-offset adjustments, scroll-offset clamping and scrolling into view. Only a successful frame submission (`FrameStatus::Rendered`) commits these changes together with the new hit map and scroll views. An unsubmitted or failed frame (for example, a duplicate key) disposes provisional instances and leaves surviving instances, loop bindings, hit map, focus, edit state and scroll offsets unchanged (a pending scroll-into-view request waits for the next submitted frame), while writes made by earlier actions stay committed. Committing a hot reload clears focus, edit state, all scroll offsets and any pending scroll-into-view request; a rejected reload keeps them.
- **Focus and order.** Every rendered `Button` and `TextInput` occurrence of the submitted frame can take focus, including occurrences clipped out of sight by a `ScrollView` or an element with `clip`; at most one occurrence has focus. Focus records its occurrence identity (generation, owning instance handle, lexical element site and enclosing loop keys), so focus follows a keyed item that moves and clears on a submitted frame where the occurrence is gone. Two buttons in the branches of one `if`/`else` node are different occurrences: when activating one by key switches the branch, focus is cleared, and the next Tab starts from the first occurrence. When one control changes only its label or style, write a single element with a conditional expression (section 6) and a conditional `.use(...)` (section 9), as the task toggle of the Todo example does; it keeps focus. Focus order is paint order (the preorder of the rendered element tree, matching the snapshot index). Tab and Shift+Tab move focus to the next or previous occurrence with wrap-around (from nothing focused, Tab focuses the first and Shift+Tab focuses the last; without focusable occurrences, both do nothing). The focused occurrence paints a 2 logical px `StrokeRoundedRect` focus ring in the `accent` color of its active theme, outset by 3 logical px on every side of its border box with radius `element_radius + 3` (or `0` when `element_radius` is `0`), clipped by enclosing scroll views and elements with `clip`. Losing or regaining window focus does not change Weft focus.
- **Keys.** The host forwards key presses with logical key, text, modifier state and repeat flag (key releases and synthetic window-focus presses are ignored). Keys are not suspended during a pending DPI change.
  - **Tab / Shift+Tab:** move focus (acts on repeat).
  - **Enter:** activates a focused `Button` (`on_click`) or submits a focused `TextInput` (`on_submit`); does nothing on repeat or when the action is absent.
  - **Space:** activates a focused `Button` (no repeat), or inserts the key's text in a focused `TextInput` (acts on repeat).
  - **Escape:** clears focus when something is focused (consumed; repeated presses are ignored and still consumed). A first Escape with nothing focused is not consumed; when `exit_on_escape` is enabled (`weft run` and `weft dev` enable it), an unconsumed Escape closes the window.
  - **Left, Right, Home, End:** move the caret in a focused `TextInput` (acts on repeat).
  - **Backspace, Delete:** delete the adjacent Unicode scalar value in a focused `TextInput` (acts on repeat).
  - **Any other key with text:** inserts text into a focused `TextInput` (acts on repeat), unless Super is held or Ctrl is held without Alt (blocking shortcuts such as Ctrl+A/Cmd+A while keeping AltGr, Windows Ctrl+Alt and macOS Option).
  - **IME-processed keys:** a key reported as processed by the IME (`NamedKey::Process`) and every key while an IME preedit is shown (including Escape) are consumed and do nothing.
  - **Other keys** (such as Up, Down, Page Up and Page Down) do nothing. Activation runs the focused occurrence's action as an outer action with the submitted frame's loop bindings, action limits, error reporting and host event delivery.
- **Editing and refresh.** A focused `TextInput` keeps an edit state: edit text, a caret position between Unicode scalar values (`0..=len`, without grapheme-cluster segmentation), an optional IME composition and a horizontal text offset. Its **current value** evaluates its value expression in the author instance with the submitted frame's loop and pattern bindings (if that fails, an action error is reported and the last submitted frame's value is used). A **refresh** compares a value against the edit text: when they differ, the edit text becomes that value, the caret moves to its end, and any open composition is canceled. Focus initializes edit text from the current value (caret at end); edits, presses and composition start refresh from the current value first; submitted frames refresh from the frame's evaluated value. Insert removes Unicode `Cc` control characters first (inserting nothing is no edit); Backspace at 0 and Delete at end are no edit. Each edit computes the proposed UTF-8 length before copying (ignoring proposals over 1 MiB), calls `on_change` once as an outer action with the proposed text, and updates the edit text and caret until the next refresh confirms or overrides it (without `on_change`, edits are ignored while the caret still moves). Mandatory line breaks (U+000A–U+000D, U+0085, U+2028, U+2029) render as spaces on the single displayed line while callbacks and snapshots preserve the source text. Each prepared frame adjusts the horizontal text offset to keep the caret (or the end of the preedit during a cursorless composition) within `[0, max(0, w - 2)]` and clamps it to `[0, max(0, e + 2 - w)]`, where `w` is content width and `e` is visual line width.
- **IME.** The host allows platform IME (`set_ime_allowed`) exactly while a `TextInput` has focus. A preedit event with text refreshes the edit text on start and opens or updates a composition; the preedit renders inline at the caret with a 1 logical px underline at the bottom of the line box in `color` and is not part of the edit text. A validated byte cursor range places the caret at cursor start (invalid or absent cursors draw no caret). An empty preedit clears the preedit while keeping composition open so a following commit inserts; a key press while the preedit is empty ends composition and acts normally. `Commit` refreshes first, inserts its text as an edit and ends composition (commits outside a composition also insert). A focus change, a press on the focused input, a refresh replacing the edit text (including before a commit) or a committed reload cancels an open composition, asks the host to end platform composition (disallowing IME and re-allowing it while an input stays focused), and starts a drain that discards commits until either a non-empty preedit arrives or `Disabled` follows an `Enabled` received during the drain. `Enabled` and `Disabled` end composition. While platform IME is enabled, the host sends the submitted frame's IME cursor area—a 2 px × line-box-height anchor rectangle (content-box left edge for placeholder, end of preedit for cursorless composition, drawn caret otherwise), offset by text/scroll offsets and clipped as plain rectangles to the input's content box, enclosing scroll viewports and enclosing elements with `clip`—on `Enabled` and after any submitted frame whose area or committed scale factor changed.
- **Loop actions.** Element actions (`on_click`, `on_change`, `on_submit`) written in a loop body read the loop values displayed by the submitted frame and current state when they run.
- **Presses and pointer cursor.** While clicks are not suspended for a pending DPI change, a left press hits only targets inside the pointer's hit rect and inside the rounded viewport of every enclosing `ScrollView` and the rounded border box of every enclosing element with `clip`:
  - on a `TextInput`, it focuses the input (or cancels an open composition and refreshes when already focused) and places the caret at the nearest scalar boundary via the host's text query (skipped when empty or over 512 KiB, or when the query returns no answer);
  - on a `Button`, it leaves focus unchanged and records the button occurrence (generation, owning instance handle, lexical button node and enclosing loop keys), running `on_click` on release only if release hits that same occurrence in the frame current at release (so reordering a keyed loop between press and release never runs another item's action, while in an unkeyed loop indexes are keys);
  - on no target, it clears focus.
  The pointer cursor is the text cursor over a `TextInput`, the pointer cursor over a `Button`, and the default cursor elsewhere.
- **Wheel and scrolling into view.** A mouse-wheel event goes to the topmost `ScrollView` containing the pointer (last in paint order, testing its rounded viewport and every enclosing scroll view and `clip`). If that view cannot move in the wheel's direction, the event walks outward to enclosing scroll views; the first view that can move takes the whole delta (clamped to the last submitted frame's range) and any remainder is dropped. A `LineDelta` of `y` scrolls `48 × y` logical pixels and a `PixelDelta` of `y` scrolls `y / scale_factor` logical pixels; positive `y` moves content down (lowers the offset). Horizontal deltas, zero or non-finite `y`, pointer outside the window and pending DPI changes do nothing. After a scroll redraws, hover is recomputed from the pointer position. Moving focus with Tab or Shift+Tab queues a scroll-into-view request for that occurrence (a later Tab replaces it; a handled left press cancels it whatever it hits, and so does an Escape that clears focus, while a press during a pending DPI change, a repeated Escape and an Escape consumed by a shown preedit leave it; the next submitted frame consumes it and applies it only if the occurrence is present and still focused). On that frame, enclosing scroll views adjust from innermost outward by the least amount that brings the occurrence's border box grown vertically by 4 logical pixels (leaving room for the focus ring) inside the viewport (aligning boxes taller than the viewport to the top). Presses never scroll.

### Context

Contexts share reactive values down a rendered component subtree without passing them through intermediate `prop`s.

- **Declaring.** `context name: type` or `context name: type = default` declares a context at file level; `pub context` makes it importable (section 4).
  - The type annotation is required and follows the field annotation rules (`type.unknown`, `type.depth`). An `action` type produces `action.context`.
  - The optional default is a constant expression checked like a record field default, with the context's type as the expected type (`int` converts to `float`, list literals follow their rules, other mismatches produce `type.mismatch`, and any name other than a visible theme produces `name.undefined`; `context fallback: theme = dark` is valid).
  - Without a default, the context's type must have one; otherwise the declaration produces `field.initializer`.
- **Defaults.** The engine evaluates every context's default once per program generation, after record defaults and before any instance is created, including contexts that are never used. A default may construct records that use record defaults. Stored defaults belong to the generation: they are charged to its retained-value budgets when they are evaluated, and an instance that retains a value built from them shares their allocations at no cost. A failing default stops instantiation with ``default of context `NAME` failed: ...``, failing `weft run` and `weft snapshot` before the first frame and keeping the current generation interactive on reload in `weft dev`.
- **Providing.** `provide name = expr` inside a component provides a reactive value for `name` to instances rendered below it.
  - `name` resolves among the contexts declared in or imported into the file, never among fields (naming a field, record, style, component or unknown name produces `name.undefined`).
  - `expr` is checked with the context's type as the expected type and may read any field of the component, including `derived` and `inject` fields.
  - Providing the same context twice in one component produces `name.duplicate` at the second name. A `provide` declares no field name, so a component field may share the context's name and `provide theme = theme` reads that field.
- **Injecting.** `inject name` declares a read-only field named `name` with the context's type.
  - `name` resolves as for `provide`. Repeating a field name (including a second `inject` of the same context) produces `name.duplicate` at the declaration.
  - An injected field can be read in views, `derived` fields, action blocks and `provide` expressions, and views and `derived` fields depend on it like any field. `prop` and `state` initializers cannot read it (`name.undefined`).
  - Assigning to an injected field produces `action.immutable`, and calling it as a statement produces `call.unknown`. Loop names and callback parameters that repeat it produce `name.duplicate`.
  - When a context name does not resolve or its context has an unknown type, an injected field gets an unknown type so its uses do not cascade; for an unresolved `provide` target, the expression is still checked without an expected type.
- **Resolution and self-exclusion.** When an instance is created, each injected field resolves to the nearest rendering ancestor, not counting the instance itself, whose component provides the context; if none does, it resolves to the stored default. Because a component does not see its own `provide`, a component may write both `inject depth` and `provide depth = depth + 1` to increment depth at each nested level. The resolved provider never changes during the instance's lifetime.
- **Slots and forwarding.** Because resolution follows rendering ancestors rather than lexical callers:
  - If a caller whose injected `theme` is `"light"` writes `Panel { Text(theme) Consumer() }`, where `Panel` provides `theme = "dark"` and `Consumer` declares `inject theme`, then `Text(theme)` shows `"light"` (resolved lexically in the caller) while `Consumer` finds `Panel` among its rendering ancestors and gets `"dark"`.
  - For forwarded slot content, if `App` passes `Consumer()` to `A` (which provides `"from-A"`) and `A`'s view is `B { slot }` (where `B` provides `"from-B"` and renders `slot`), then `Consumer`'s rendering parent is `B` and its rendering ancestors are `B`, `A` and `App`, so `Consumer` sees `"from-B"`.
- **Reactivity and hot reload.** Each `provide` is a memo in the providing instance's scope, and an injected field reads that memo directly (sharing its allocation at no extra cost). Updates to the provider's state propagate to injected fields, and reads made later in the same reactive batch (for example `{ change(), seen = theme }` where `change` writes the provider's state) observe the new value immediately. During `weft dev`, injected fields do not migrate; the candidate rebuilds defaults and `provide` memos and resolves injections again while compatible `state` fields migrate normally.
- **Identity.** Contexts are identified by their defining file and name: two files that each declare `theme` declare distinct contexts that do not interfere with each other.

The following example declares two contexts (one with a default and one using its type's default), demonstrates slot-content scoping and self-excluding depth increments, and reads injected fields in a `derived` field (`weft check` succeeds):

<!-- check: ok -->
```weft
context theme: string = "light"
context depth: int

component Panel {
    provide theme = "dark"
    view { Column { slot } }
}

component Level {
    inject depth
    provide depth = depth + 1
    view { Column { Text("Level {depth}") slot } }
}

component Consumer {
    inject theme
    inject depth
    derived summary = "{theme}@{depth}"
    view { Text(summary) }
}

component App {
    inject theme
    view {
        Column {
            Panel {
                Text(theme)
                Consumer()
            }
            Level {
                Level { Consumer() }
            }
        }
    }
}
```

The following example triggers context diagnostics: a record without defaults (`field.initializer`), an `action` context (`action.context`), reading an injected field in a `state` initializer (`name.undefined`), duplicate and mistyped `provide` (`name.duplicate`, `type.mismatch`), providing an unknown context (`name.undefined`) and assigning to an injected field (`action.immutable`):

<!-- check: action.context action.immutable field.initializer name.duplicate name.undefined name.undefined type.mismatch -->
```weft
record Req { id: int }
context req: Req
context cb: action
context theme: string = "light"

component BadContext {
    inject theme
    state copy: string = theme
    provide theme = "dark"
    provide theme = 1
    provide unknown = "x"
    view { Button(theme, on_click: { theme = "blue" }) }
}
```

### Lifecycle

Components may declare `on_mount` and `on_unmount` hooks as members: `on_mount { ... }` and `on_unmount { ... }`.

- **Declaring hooks.** A component may declare at most one `on_mount` hook and at most one `on_unmount` hook; a second hook of the same kind produces `name.duplicate` at its keyword. Hooks are action blocks without parameters (section 10): a parameter list that declares parameters produces `type.mismatch` at the list, while an omitted list, `||` and `| |` all declare zero parameters and pass. Hooks declare no name, so a field such as `prop on_mount: action` and an `on_mount` hook can coexist. A hook may assign `state` fields, read any field (including `derived` and `inject` fields), and invoke callback `prop`s (`action.immutable` and `call.unknown` apply).
- **Membership and timing.** An instance is mounted while it belongs to the instance tree of the last submitted frame of its generation, whether or not it renders any built-in element.
  - `on_mount` runs after the first submitted frame whose tree contains the instance (including the root instance, so the first submitted frame shows the state from before `on_mount`).
  - `on_unmount` runs after the first submitted frame whose tree no longer contains the instance, before its reactive scope is disposed.
  - Abandoned or failed frame preparations run no hook: provisional instances created during an abandoned preparation are disposed without hooks, and instances not reached by that preparation stay mounted (so a detached instance that handles a click on the last submitted frame and is reattached before the next submission runs no hook). Exiting the application runs no hook.
- **Order.** At each frame submission, all `on_unmount` hooks of removed instances run first, in the order of the previous submitted tree. All `on_mount` hooks of newly added instances follow, in the order of the new submitted tree. In both passes, children run before parents and siblings run in rendered order (the root mounts last).
- **Lifetimes.** Every instance removed by one submission stays alive until all `on_unmount` hooks of that submission have finished, so a removed child's `on_unmount` hook may invoke a callback authored by a removed parent or read a context provided by it. After all unmount hooks finish, the removed instances and their reactive scopes are disposed.
- **Batches and errors.** Each hook runs in its own reactive batch with its own per-action callback-invocation limits (section 10), with no frame preparation open. If a statement inside a hook fails, that hook stops at the failing statement while keeping earlier writes, the coordinator prints `action error: ...`, and the remaining hooks of the submission still run.
- **Redraw.** If any hook of a submission executed a state assignment—including a write of an equal value or a write made before a failing statement—the engine requests a new frame without waiting for input. Thus a child whose view is `if shown { Text("ready") }` and whose `on_mount` sets `shown = true` renders `ready` on the next frame automatically. When no hook wrote state, no redraw is requested for hooks.
- **Hot reload.** During `weft dev`, instances whose identity was present in the old generation's last submitted tree run no `on_mount` when the reload candidate commits. Identities added by the edit mount after the candidate commits, and identities removed by the edit are dropped with the old generation without `on_unmount`. When a call is inserted before existing calls to the same component (shifting positional ordinals), hooks follow identity, so only the newly added identity (the last shifted call when rendering parent and enclosing loops match) mounts. Failed or unsubmitted reload candidates run no hook.
- **Snapshots.** `weft snapshot` prepares one frame without committing it and runs no hook.

The following example declares `on_mount` (updating `shown` so `ready` renders on the next frame and invoking a callback prop) and `on_unmount` with an empty `||` parameter list (`weft check` succeeds):

<!-- check: ok -->
```weft
component Panel {
    prop title: string
    prop on_log: action(string)
    state shown: bool = false
    on_mount {
        shown = true
        on_log("mount:{title}")
    }
    on_unmount || {
        on_log("unmount:{title}")
    }
    view {
        if shown {
            Text("ready: {title}")
        }
    }
}

component Lifecycle {
    state visible: bool = true
    state log: list<string> = []
    view {
        Column {
            if visible {
                Panel(title: "Item", on_log: |entry| { log = log.append(entry) })
            }
            Button("Toggle", on_click: { visible = !visible })
        }
    }
}
```

The following example triggers lifecycle diagnostics: parameters on a hook (`type.mismatch`), assigning to a `prop` (`action.immutable`), a second `on_mount` hook (`name.duplicate`), and calling a non-callback field (`call.unknown`):

<!-- check: action.immutable call.unknown name.duplicate type.mismatch -->
```weft
component BadHooks {
    prop title: string = "hi"
    state count: int = 0
    on_mount |x| { title = "next" }
    on_mount { count() }
    view { Text("{title} {count}") }
}
```

### Component Cycles

Each component invocation adds a directed edge from its lexical owner component (the component whose source contains the call, including calls written inside branches, loop bodies and slot content) to the called component. Every component on a cycle, including a self-call, produces `component.cycle` once at its name.

Nested calls to the same component inside slot content, such as `Panel { Panel { Text("x") } }` written in `App`, add two edges from `App` to `Panel` and form no cycle. A cycle across files implies an import cycle, which reports `module.cycle` only.

The following example composes components with expected-type `prop` arguments, a callback block with typed parameters, callback forwarding, default and named slots, and slot forwarding (`weft check` succeeds):

<!-- check: ok -->
```weft
component Panel {
    prop title: string
    prop scale: float = 1.0
    prop on_pick: action(int, string)
    prop on_done: action
    view {
        Column {
            Text(title)
            slot
            slot(footer)
            Button("Pick", on_click: { on_pick(1, title) })
            Button("Done", on_click: on_done)
        }
    }
}

component Wrapper {
    prop on_finish: action
    prop on_ratio: action(float)
    state picked: int = 0
    state msg: string = ""
    view {
        Panel(
            title: "Demo",
            scale: 7 / 2,
            on_pick: |id, label| {
                picked = id
                msg = "{label}: {id}"
                on_ratio(id)
            },
            on_done: on_finish
        ) {
            slot
            slot(footer) {
                slot(footer)
                Text(msg)
            }
        }
    }
}

component App {
    view {
        Wrapper {
            Text("Body")
            slot(footer) { Text("Footer") }
        }
    }
}
```

The following example triggers `element.arity`, `argument.unsupported`, `prop.missing` and `style.target` on component invocations:

<!-- check: argument.unsupported element.arity prop.missing style.target -->
```weft
record Req { id: int }

component Child {
    prop req: Req
    state internal: int = 0
    view { Text("{internal}") }
}

component BadCalls {
    view {
        Column {
            Child(1, internal: 2).padding(4)
        }
    }
}
```

The following example triggers `element.children`, `slot.unknown`, `slot.duplicate` and `slot.context`:

<!-- check: element.children slot.context slot.duplicate slot.unknown -->
```weft
component Plain { view { Text("plain") } }
component Named { view { Column { slot(footer) } } }

component BadSlots {
    view {
        Column {
            Plain { Text("unexpected") }
            Named {
                slot(header) { Text("unknown") }
                slot(footer) { Text("one") }
                slot(footer) { Text("two") }
            }
            slot(outside) { Text("bad context") }
        }
    }
}
```

The following example forms a two-component cycle through slot content (`component.cycle` on each member) and declares a component named `slot` (`name.duplicate`):

<!-- check: component.cycle component.cycle name.duplicate -->
```weft
component Panel { view { Column { slot } } }
component A { view { Panel { B() } } }
component B { view { Panel { A() } } }
component slot { view { Text("x") } }
```

### Theme Members

A component may declare at most one reactive theme member `theme = expr` (a second theme member in one component produces `name.duplicate`).

- `expr` is checked with `theme` as its expected type (`type.mismatch`) and may read any field of the component (props, `state`, `derived` and `inject` fields), like a `provide` expression.
- **Active theme inheritance.** Every component instance has an active theme: the current value of its own `theme` member if it declares one, otherwise its rendering parent's active theme, or the built-in theme for a root instance without a theme member. Every element resolves token references and visual defaults against the active theme of the instance that renders it (for slot content, the instance whose outlet renders it).
- **Window background.** The window clear color is the `window_bg` token of the root instance's active theme.
- **Live switching.** When a `theme` member's value changes, the next prepared frame resolves every token reference and token default (including layout tokens such as `gap`, `button_padding`, `font_size`, and flex bounds referencing numeric tokens) in each element's active theme. Switching themes itself creates and disposes no component instance and preserves all state; nested components with their own `theme` member keep their own theme, while any `if` condition or `for` list reading the theme state still updates normally.

### Layout and Text Wrapping

Every element is a flex item of its parent `Column` or `Row`, and every view root is a flex item of the window's centered root `Column`. Sizing follows CSS Flexbox as Taffy 0.16 implements it, without wrapping flex items onto multiple lines. A `border` is drawn inside the box and takes no layout space.

| Rule | Behavior |
| --- | --- |
| **Base size** | `height` in a `Column` or `width` in a `Row`; otherwise the item's content size along the main axis (`flex-basis: auto`). Never below main-axis padding. |
| **Grow** | Free main-axis space is distributed in proportion to each item's `grow` factor. When factors sum to less than 1, items share only that fraction of the free space (with a non-zero `gap`, Taffy 0.16 subtracts the line's total gap once more from the fractional share; without a gap it matches CSS). |
| **Shrink** | Main-axis overflow is absorbed in proportion to each item's `shrink` times its inner base size (base size minus main-axis padding). |
| **Automatic minimum** | Without `min_width` in a `Row` or `min_height` in a `Column`, an item does not shrink below its min-content size along the main axis, capped by its `width`/`height` and `max_width`/`max_height`. Setting `min_width: 0` (or `min_height: 0`) lets it shrink below min-content. |
| **Bounds** | `min_width`, `max_width`, `min_height` and `max_height` clamp the border-box size on both axes after `width`, `height`, `grow`, `shrink` and `align: stretch`. When a minimum exceeds a maximum, the minimum wins. |
| **Cross axis and free space** | `align` controls cross-axis placement; an unstretched label takes its fit-content width. When no item grows, children remain centered on the main axis. `width: 0` with `grow: 1` gives items equal shares of free space (adjusted for horizontal padding) or lets one item fill remaining row space without widening an auto-width parent. |

- **Rows sized by their content.** A `Row` without `width` whose parent only offers it space (such as a view root or a child of a `Column` whose `align` is not `stretch`) sizes to the sum of its items' base sizes, gaps and padding, but at least its own `min_width`, even when the offer is smaller, so its items do not shrink (a label inside it wraps only if the label sets its own `width` or `max_width`). A `Row` is bounded when it sets `width` or `max_width`, is stretched by a `Column(align: stretch)`, or flexes inside an outer `Row`. When its items do not fit, they can then shrink and their labels can wrap; an item with `shrink: 0` keeps its base size.
- **Label widths and heights.** `Text` and `Button` labels are measured during a single Taffy layout pass (no post-layout wrap pass or second layout):
  - When layout fixes the label's border-box width (via `width`, `align: stretch` or flexing in a `Row`), its content width is that box's content width.
  - Otherwise, its content width is `min(natural, max(min_content, offered))` (or `min_content` / `natural` when an ancestor measures its own min-content or max-content size), further clamped by the label's own `min_width` and `max_width` converted to its content box (so a label's `max_width` also caps its content-derived base size in a `Row`, unless its `min_width` or its horizontal padding is larger).
  - Content height is the text wrapped at that content width (the natural height whenever content width is at or above natural width). A `height` sets preferred height, while the automatic minimum in a `Column` still uses the wrapped content height unless `min_height` is set.
- **Line breaks and painting.** The system text engine uses Parley's default line breaking, which does not split words; a word wider than its box overflows and clips to the rounded content rectangle. Painting receives each label's final unrounded content width (`DrawText::wrap_width`) so pixel rounding of the layout box cannot add, remove or move line breaks. On an axis where the laid-out text fits its box, the clip reaches one logical pixel past the box on both sides, so that rounded font metrics and glyph overhangs are not cut off.
- **`TextInput` layout.** A `TextInput` lays out as a fixed-content leaf whatever its text: `10 × size` logical pixels wide and `ceil(1.25 × size)` logical pixels high, plus padding. Its automatic minimum size follows RFC 0009 (min-content along the parent's main axis, capped by `width`/`height` and `max_width`/`max_height`, never below padding), so in a `Row` it does not shrink below its content width unless `width`, `max_width` or `min_width(0)` allows it. Its single displayed line is vertically centered in the content box, shifted by the horizontal text offset and clipped to the content box (`DrawTextLine`).
- **`ScrollView` layout, viewport and offsets.** A `ScrollView` lays out its children vertically like a `Column`, with two differences: children start at the top (`justify-content: flex-start`) so overflow stays at the bottom, and it is a Taffy scroll container (`overflow: hidden` on both axes), giving it an automatic minimum size of `0` on both axes so it shrinks inside a bounded parent.
  - Because a content-sized parent grows with its content as in CSS, any `Column` between the window and a `ScrollView` needs `min_height(0)` or a bounded height so the scroll view receives a finite height and scrolls instead of expanding.
  - The **viewport** is the scroll view's border box with its corner radius. Borders take no layout space and paint under scrolled content, and padding scrolls with the children.
  - The maximum vertical offset (**range**) is `Layout::scroll_height()` of the rounded Taffy layout (including bottom padding). Painting a frame checks every range: a range that is not finite, or is negative, fails that frame (`weft snapshot` does not paint and reports no range).
  - Each `ScrollView` occurrence retains its vertical offset in `[0, range]` by occurrence identity (clamped every frame; forgotten when the occurrence disappears; new occurrences start at `0`). Painting pushes `PushClip` with the rounded viewport, shifts children up by the offset rounded to whole logical pixels (nested offsets add up), and pops `PopClip`. Hit testing clips against the rounded viewports of all enclosing scroll views and elements with [`clip`](#visual-effects).

The following example uses flex bounds, `grow` and `shrink` inside a bounded `Column` and `Row` so the label fills remaining space and wraps when narrow while the button keeps its size (`weft check` succeeds):

<!-- check: ok -->
```weft
component FlexWrap {
    view {
        Column(gap: 8, align: stretch).max_width(480).padding(16) {
            Row(gap: 8, align: center) {
                Text("A long title that grows to fill the row and wraps when narrow").grow(1).min_width(0)
                Button("Keep").shrink(0).min_height(28).max_height(48)
            }
        }
    }
}
```

### Defaults and Node Paths

Visual defaults come from the element's active theme (the built-in theme when no ancestor component declares a `theme` member). Every declared theme inherits the built-in value for any token it omits:

| Token | Kind | Built-in value | Default for |
| --- | --- | --- | --- |
| `window_bg` | color | `#181818` | window background (from the root instance's active theme) |
| `text` | color | `#ffffff` | label color of `Text` and `Button`; text, caret and preedit underline color of `TextInput` |
| `button_bg` | color | `#505050` | `Button` idle background (see precedence below) |
| `button_hover_bg` | color | `#606060` | `Button` hovered background (see precedence below) |
| `button_pressed_bg` | color | `#404040` | `Button` hovered-and-pressed background (see precedence below) |
| `surface` | color | `#242424` | `TextInput` background |
| `muted` | color | `#a3a3a3` | `TextInput` placeholder color (not styleable in M3c) |
| `accent` | color | `#3b82f6` | focus ring stroke color (2 logical px, 3 px outset) |
| `on_accent` | color | `#ffffff` | none (for styles) |
| `border` | color | `#3a3a3a` | `TextInput` default border color (width `1`) |
| `danger` | color | `#ef4444` | none (for styles) |
| `gap` | number | `10` | `gap` of a `Column`, `Row` or `ScrollView` without `gap` |
| `button_padding` | number | `8` | `padding_x` / `padding_y` of a `Button` or `TextInput` unset on that axis |
| `font_size` | number | `16` | font size of a `Text`, `Button` or `TextInput` without `size` |
| `button_radius` | number | `0` | corner `radius` of a `Button` or `TextInput` without `radius` |

A `Button`'s effective background is chosen in this precedence order:

1. While the pointer is over the button (pressed or not), its `hover_bg` if set;
2. Its `bg` if set;
3. Otherwise from the button's active theme: `button_pressed_bg` while hovered and pressed, `button_hover_bg` while hovered, and `button_bg` otherwise.

The remaining defaults are fixed and are not theme tokens:

- Main axis: `Column` and `Row` center children along the main axis; `ScrollView` starts children at the top (`flex-start`); view roots are stacked vertically and centered in the window.
- `align`: `start`.
- Font weight: `regular` (on `TextInput`, `regular` unless `bold` is set); label text alignment: centered on `Text` and `Button`, start-aligned single line on `TextInput`.
- `TextInput` default border width: `1` logical pixel (with the active theme's `border` color).
- Padding and radius of `Column`, `Row`, `Text` and `ScrollView`: `0` logical pixels.
- Flex factors: `grow` is `0`, `shrink` is `1`, and `min_width`, `max_width`, `min_height` and `max_height` are unset.

Snapshot node paths such as `view[0].3.2` index the rendered built-in element tree (components, `if`, `for` and slots add no path step). The `weft snapshot` index lists the rendered tree and top-level `window` background and theme; `--node` reports each node's active `theme`, resolved style values and defaults; and `--explain` resolves through components, control flow and slots to the winning writer and supplying `token` (if any).

## 9. Styles and Modifiers

### Style Definitions and Properties

`style name { property: value ... }` defines a module-private style. `pub style` makes the style importable from other files. Each entry takes either a single literal value or a parenthesized tuple such as `border: (1, #334155)`.

Leading modifiers `.property(literal, ...)` apply a single property to an element. `.use(name)` on an element and `use: name` inside a style block apply a named style.

Style entries and modifier arguments accept literals, theme token references (`theme.TOKEN`) or style names only, never component expressions. The one exception is the condition of a [conditional `.use(...)`](#conditional-styles). For reactive layout dimensions, use named element arguments such as `padding: pad`. The six flex sizing properties (`grow`, `shrink`, `min_width`, `max_width`, `min_height`, `max_height`) are style and modifier properties only and are not accepted as named element arguments.

| Property | Value | Applies to |
| --- | --- | --- |
| `padding`, `padding_x`, `padding_y`, `width`, `height`, `radius` | number (literal or number token) | all elements |
| `grow`, `shrink` | number factor in `[0, 1,000,000]` (literal or number token) | all elements |
| `min_width`, `max_width`, `min_height`, `max_height` | dimension in `[0, 1,000,000]` (literal or number token) | all elements |
| `bg` | color or [gradient](#visual-effects) | all |
| `border` | `(width, color)` (literals or matching tokens) | all |
| `hover_bg` | color or [gradient](#visual-effects) | `Button` |
| `opacity` | number in `[0, 1]` (literal or number token); default `1` | all |
| `clip` | boolean in a style block; the modifier `.clip()` takes no argument and sets `true`; default `false` | `Column`, `Row` |
| `shadow` | `(x, y, blur, color)` (literals or matching tokens) | all |
| `size` | number (literal or number token) | `Text`, `Button`, `TextInput` |
| `color` | color (literal or color token) | `Text`, `Button`, `TextInput` |
| `bold` | boolean; the modifier `.bold()` takes no argument | `Text`, `Button`, `TextInput` |
| `use` | style name | as for the properties it applies |

### Ranges, Precedence and Diagnostics

Dimensions, padding, radius, border width and `min_*`/`max_*` bounds must be finite and within `[0, 1,000,000]` logical pixels; `grow` and `shrink` must be finite and within `[0, 1,000,000]`. Font size must be finite, greater than `0` after conversion to `f32`, and at most `10,000` logical pixels. `opacity` is within `[0, 1]`, a gradient angle within `[-360, 360]` degrees, the `x` and `y` of a shadow within `[-1,000, 1,000]` and its `blur` within `[0, 200]` logical pixels. An out-of-range value produces `style.value`, including inside unused style definitions.

An element starts from its named arguments. Style entries, modifiers and repeated `use` writes apply in source order, and a later write wins per property. `use` overlays the present properties of the referenced style at its position. `padding` writes both horizontal and vertical padding (`padding_x` and `padding_y`). The compiler validates every argument and style value, even when overridden later; `weft-engine` evaluates only surviving style bindings and resolves surviving token references in the element's active theme when preparing a frame.

Other style errors produce `style.target` (property unsupported on element), `style.unknown_property`, `style.signature` (wrong arity or value kind), `style.unknown_reference`, `style.cycle` (circular `use` inheritance), `style.duplicate` (duplicate definition or imported binding), and `theme.token` (unknown token name).

Full style, theme and flex rules are specified in [RFC 0002](rfcs/0002-wf-style-and-modules.md), [RFC 0008](rfcs/0008-theme-tokens.md) and [RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md).

### Conditional Styles

`.use(if cond { a } else { b })` on a built-in element applies one of several named styles. `else if` branches are allowed and the final `else` is optional: without it, no style applies when every condition is `false`. Each block holds exactly one style name.

- **Where.** Only the `.use(...)` modifier of a built-in element accepts this form. A `use:` entry in a style definition and every other modifier do not.
- **Overlay.** The selected style overlays the properties it sets at the position of the modifier, so later modifiers still win per property. An unselected style has no effect.
- **Checks.** Conditions must be `bool` (`type.mismatch`). Every named style is resolved and checked against the element, whether or not it can be selected (`style.unknown_reference`, `style.target`).
- **Evaluation.** Preparing a frame evaluates the conditions in source order and skips those after the selected one. They can read fields and the loop and pattern bindings in scope. A condition that fails, fails the frame. A named argument such as `padding: pad` is evaluated only when it survives the selected styles.
- **Identity.** Changing the selected style keeps the element's focus, press, edit state and scroll offset.

The following example switches a button's label and style, and applies a second style only while `chosen` is `true` (`weft check` succeeds):

<!-- check: ok -->
```weft
style task { padding: 8 bg: theme.surface }
style finished { use: task color: #64748b }

component Task {
    state done: bool = false
    state chosen: bool = false

    view {
        Button(if done { "[x]" } else { "[ ]" }, on_click: { done = !done })
            .use(if done { finished } else { task })
            .use(if chosen { finished })
            .radius(6)
    }
}
```

### Visual Effects

Gradient backgrounds, `opacity`, `clip` and `shadow` are style properties like the others: their values are literals and theme tokens, and they change with a theme or a [conditional `.use(...)`](#conditional-styles), not with component fields. `bg` is one slot, so a later color replaces a gradient and the reverse; a gradient and a shadow are each written as a whole. The following example uses all four (`weft check` succeeds):

<!-- check: ok -->
```weft
theme night {
    surface: #1e293b
    accent: #38bdf8
}

style card {
    padding: 16
    bg: linear(180, theme.surface, #0f172a)
    radius: 16
    clip: true
    shadow: (0, 8, 24, #00000066)
}

style dimmed { opacity: 0.5 }

component Panel {
    state busy: bool = false
    theme = night

    view {
        Column(gap: 8).use(card).use(if busy { dimmed }) {
            Button(if busy { "Saving" } else { "Save" }, on_click: { busy = !busy })
                .bg(linear(90, theme.accent, #6366f1))
                .hover_bg(radial(#7dd3fc, theme.accent))
                .shadow(0, 2, 6, theme.surface)
        }
    }
}
```

**Gradients** (`bg` and `hover_bg`)

- `linear(angle, color, ...)` is CSS `linear-gradient(<angle>deg, ...)`: the angle is in degrees within `[-360, 360]`, with 0 pointing up, 90 right and 180 down. The line runs through the center of the box and is long enough for the corners to get the first and the last color.
- `radial(color, ...)` is CSS `radial-gradient(...)`: an ellipse around the center of the box, with the proportions of the box, that reaches the last color in the corners.
- A gradient takes 2 to 8 colors, literals or color tokens; any other count, or an unknown name, produces `style.signature`. The colors are evenly spaced and interpolated in sRGB with premultiplied alpha.
- The gradient fills the border box with its rounded corners, under the border. A box without area paints none. Text color and border color stay plain colors.
- A `Button` without `hover_bg` keeps its `bg` while hovered, gradient or not.

**Opacity**

- `opacity` draws the element and everything inside it (shadow, background, border, text, children and focus ring) as one picture and blends that picture once, so overlapping parts do not show through each other. Nested values multiply.
- It changes painting only: layout, hits, hover, focus, keys and scrolling stay the same, also at 0. To disable a control, leave out its action. At 1 the element is painted as without the property; at 0 nothing of it is painted.
- It does not clip: what sticks out of the box, such as a shadow, stays visible.
- At most 3 elements with an opacity above 0 and below 1 can enclose each other, counting the element itself, whether or not they are visible. A fourth fails the frame with ``element `Column` in component `Card`: more than 3 nested elements have an opacity between 0 and 1``, naming that element and its component. A program whose first frame fails does not start; a later failed frame leaves the last picture in the window and reports the error. `weft snapshot` and `weft play` report it too. The reason is a fixed limit of the renderer ([threat model](threat-model.md#6-assumptions-and-known-gaps)).

**Clip** (`Column` and `Row`; a `ScrollView` always clips and does not take it)

- `clip` cuts the painting of the children, with their shadows and focus rings, to the element's border box with its rounded corners. The element's own border is painted under its children, and its own shadow is not cut.
- Hits follow it: a hidden part of a button, an input or a scroll view takes no click, hover or wheel. A hidden control stays in the focus order.
- It changes no layout. In CSS terms it is `overflow: clip`, not `overflow: hidden`: the automatic minimum size stays, so to let children shrink, add `min_width: 0` or `min_height: 0`.
- It does not scroll. Scrolling into view moves enclosing scroll views only.

**Shadow**

- `shadow: (x, y, blur, color)` is CSS `box-shadow: x y blur color`: the shape of the border box with its rounded corners, moved by `x` and `y` and blurred by a Gaussian with a standard deviation of half of `blur`. The renderer approximates the Gaussian.
- It is painted before the element's background and only outside the border box, so a translucent background does not show it. A color with alpha 0 paints nothing, which removes a shadow set by an earlier style. An element without area casts none.
- It takes no space and no clicks, and does not extend a scroll range. An enclosing `ScrollView`, an enclosing `clip` and the window cut it off.

**Painting order.** For one element, from bottom to top: shadow, background, border, own text or children (within the clip, if any), focus ring. `opacity` encloses all of it.

### Theme Declarations and Token References

`theme name { token: value ... }` defines a module-private theme; `pub theme` makes it importable (section 4). Every token omitted by a theme takes its value from the built-in theme (section 8). Every theme in reachable modules is validated whether or not any component selects it.

- **Theme entry values and ranges.** Color tokens take any 3-, 6- or 8-digit hex color literal. Numeric tokens take a number literal within the token's range: `gap`, `button_padding` and `button_radius` take the dimension range `[0, 1,000,000]`; `font_size` takes the font size range `(0, 10,000]` (positive after conversion to `f32`).
- **Theme declaration errors.** An unknown token name produces `theme.token`; a value of the wrong kind (including a bare name or a `theme.TOKEN` reference) produces `style.signature`; an out-of-range or negative number produces `style.value`; setting the same token twice in one theme produces `name.duplicate` at the second entry.
- **Token references.** `theme.TOKEN` is valid in any style entry or modifier argument where a literal of that token's kind is valid (color tokens for `bg`, `hover_bg`, `color`, border color, shadow color and gradient colors; number tokens for `opacity`, the gradient angle, the shadow offsets and blur, `padding`, `padding_x`, `padding_y`, `width`, `height`, `radius`, `size`, border width, `grow`, `shrink`, `min_width`, `max_width`, `min_height` and `max_height`). Token references flatten like literals (`use` overlays them, later writes replace them) and resolve against each element's active theme during frame preparation. Named element arguments are expressions and cannot reference tokens (`Column(gap: theme.gap)` reads a field named `theme`).
- **Graph-wide range checking.** An unknown token in `theme.TOKEN` produces `theme.token`, and a token of the wrong kind produces `style.signature`. For every numeric token reference, the compiler checks the property's range against the token's written `f64` value (before conversion to `f32`) in the built-in theme and in every declared theme of the reachable module graph, regardless of import order. If any theme is out of range, the reference produces one `style.value` naming the first offending theme (`built-in theme` first, then declared themes ordered by their root-relative `/` path as diagnostics display it and by source order; files whose displayed paths are equal, which needs paths that are not valid Unicode, keep the order in which the compiler processes their modules, which can depend on the order of imports). Thus `.size(theme.button_radius)` produces `style.value` even without any theme declaration because `button_radius` is `0` in `built-in theme`.

The following example declares `dark` and `light` themes, references tokens in styles and modifiers, selects a reactive theme with `theme = skin`, and switches between them (`weft check` succeeds):

<!-- check: ok -->
```weft
pub theme dark {
    window_bg: #181818
    surface: #1e293b
    border: #334155
    text: #f8fafc
    accent: #0ea5e9
    on_accent: #f8fafc
    button_radius: 8
}

theme light {
    window_bg: #f1f5f9
    surface: #ffffff
    border: #cbd5e1
    text: #0f172a
    accent: #0369a1
    on_accent: #ffffff
    button_radius: 8
}

style panel {
    padding: 16
    bg: theme.surface
    border: (1, theme.border)
    radius: theme.button_radius
}

component Themed {
    state skin: theme = dark
    theme = skin
    view {
        Column(gap: 10).use(panel) {
            Text("Active theme").color(theme.text)
            if skin == dark {
                Button("Light", on_click: { skin = light }).bg(theme.accent).color(theme.on_accent)
            } else {
                Button("Dark", on_click: { skin = dark }).bg(theme.accent).color(theme.on_accent)
            }
        }
    }
}
```

The following example uses unknown tokens in a theme declaration and modifier (`theme.token` twice) and passes `theme.button_radius` to `.size(...)` (`style.value` against `built-in theme`):

<!-- check: style.value theme.token theme.token -->
```weft
theme bad {
    unknown_color: #112233
}

component BadThemeTokens {
    view {
        Column.bg(theme.missing) {
            Text("Hi").size(theme.button_radius)
        }
    }
}
```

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

Button click handlers (`on_click`), `TextInput` handlers (`on_change`, `on_submit`), component callback `prop` arguments and lifecycle hooks (`on_mount`, `on_unmount`) execute action blocks (`{ statement, ... }` or `|params| { statement, ... }`). `on_click`, `on_change`, `on_submit` and callback `prop` arguments also accept a forwarded callback `prop` (`on_click: on_confirm`, `on_change: on_edit`, `on_submit: on_send`, `on_pick: my_pick`). Commas between statements are optional, and an empty block `{}` is allowed.

### Parameter Lists

An action block may start with a parameter list before `{`: `|a, b|`, `|a,|`, `|a|`, `||` or `| |`. Omitting the list, writing `||` and writing `| |` all declare zero parameters.

- The parameter count must match the expected callback signature (`on_click`, `on_submit`, `on_mount` and `on_unmount` expect zero parameters; `on_change` expects one `string` parameter; a component callback `prop` expects the parameter list of its `action(...)` type); a different count produces `type.mismatch` at the parameter list (or at the block when no parameter list is written), and the parameters are bound with unknown type so their uses do not cascade.
- When the count matches, each parameter receives its expected type (`string` for `on_change`, or the corresponding type from the callback `prop`'s `action(...)` type) and can be read in expressions, passed as callback or method arguments, and interpolated in string templates when its type is displayable.
- Parameters are read-only local names. Assigning to a parameter produces `action.immutable`.
- A parameter that repeats a component field name, an enclosing loop or pattern name, or an earlier parameter produces `name.duplicate` at the parameter.
- Using an action block, with or without parameters, anywhere other than `on_click`, `on_change`, `on_submit`, a component callback `prop` argument or a lifecycle hook produces `action.context`.

### Assignments and Call Statements

Each statement inside an action block is either an assignment (`target = expression`) or a callback invocation (`callee(arg, ...)`):

- **Assignments.** Each assignment target must be a `state` field. Assigning to a `prop` (including a callback `prop`), a `derived` field, an `inject` field, a block parameter, a loop variable or a pattern binding produces `action.immutable`, and assigning to an unknown name produces `name.undefined`. The assigned expression is checked against the field's type, with the `int`-to-`float` conversion and the list and option rules of section 5; other mismatches produce `type.mismatch`.
- **Call statements.** The callee must name a callback `prop` of the component. Arguments are positional only (a named argument produces `element.arity`), with an optional trailing comma. A wrong argument count produces `call.arity` at the callee name. Calling a defined name that is not a callback (a non-callback field including an `inject` field, a parameter, a loop variable, a pattern binding or a record name) produces `call.unknown`, and calling an undefined name produces `name.undefined`. Each argument is checked with its parameter type as the expected type, so `int` converts to `float` and a list literal or option expression takes its expected type from the parameter type; other mismatches produce `type.mismatch`.

### Forwarding

- On `Button`, `on_click: name`—and on `TextInput`, `on_submit: name`—forwards a callback `prop` directly when `name` is a callback `prop` with no parameters (`action` or `action()`). Forwarding a callback `prop` that takes parameters produces `type.mismatch`. Supplying any other non-block value produces `action.context`.
- On `TextInput`, `on_change: name` forwards a callback `prop` directly when `name` is a callback `prop` of type `action(string)`. Forwarding a callback `prop` with another signature produces `type.mismatch`. Supplying any other non-block value produces `action.context`.
- On a component invocation, `prop_name: name` forwards a callback `prop` of the caller directly when its `action` type is identical to the callee prop's type. A callback with a different `action` type, or any other non-block value passed to a callback `prop`, produces `type.mismatch`.

### Execution, Order and Failure

Statements run in source order inside a single reactive batch. Each assignment takes effect before the next statement is evaluated.

Each callback invocation runs three steps in order inside the outer action's reactive batch:

1. Check the per-action limits (which apply independently to each outer click/keyboard activation, `on_change`/`on_submit` action and lifecycle hook): invocation depth must not exceed 64, and total invocations in one outer action or hook must not exceed 65,536 (no-op invocations count too). Exceeding either limit is an evaluation error that stops the action or hook before arguments are evaluated.
2. Evaluate the arguments from left to right in the invoking block's context (including its own parameters).
3. Resolve the callee in the invoking instance and run the bound callback block in its authoring component instance, binding its parameters to the evaluated arguments. Assignments write the author instance's `state` fields and nested invocations resolve in the author instance; forwarded callbacks keep their original author instance. A callback block written in a loop or pattern body reads the current loop and pattern bindings of the component instance created by the call that received it (preserved when forwarded). A Rust host embedding the program through the experimental `weft-host` crate binds root callback `prop`s with `App::on_event` ([RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md)); invoking a bound root callback (including when forwarded to a child or to `on_click`, `on_change` or `on_submit`) queues a host event under the root prop's name, delivered on the UI thread after the outer action or submission hooks finish. An omitted callback prop or an unbound root callback does nothing, though its arguments are still evaluated, so a failing argument (such as division by zero) stops the outer action.

If any statement fails at any depth during evaluation, the whole outer action stops while earlier assignments at every level remain committed. The running window prints `action error: ...` to stderr and stays interactive.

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

The following example invokes callback props (including `int`-to-`float` conversion and an expected list element type), uses an empty `||` parameter list, and forwards a parameterless callback prop to `on_click` (`weft check` succeeds):

<!-- check: ok -->
```weft
component CallbackActions {
    prop on_done: action
    prop on_pick: action(int, float, list<int>)
    state count: int = 0
    view {
        Column(gap: 8) {
            Button("Pick", on_click: || {
                count = count + 1
                on_pick(count, 7 / 2, [])
                on_done()
            })
            Button("Done", on_click: on_done)
        }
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

The following example declares a parameter on `on_click` and assigns to it, producing `type.mismatch` and `action.immutable`:

<!-- check: action.immutable type.mismatch -->
```weft
component BadParams {
    view { Button("Go", on_click: |item| { item = 1 }) }
}
```

The following example passes a named argument, uses the wrong argument count, calls a non-callback field and forwards a parameterized callback to `on_click`, producing `element.arity`, `call.arity`, `call.unknown` and `type.mismatch`:

<!-- check: call.arity call.unknown element.arity type.mismatch -->
```weft
component BadCalls {
    prop on_pick: action(int)
    state count: int = 0
    view {
        Column {
            Button("Bad", on_click: {
                on_pick(id: 1)
                on_pick()
                count()
            })
            Button("Forward", on_click: on_pick)
        }
    }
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

JSON output from `weft check --format json`, `weft snapshot` and `weft play` follows the schema in [Machine-readable debug output](architecture.md#machine-readable-debug-output).

### Recovery and Command Requirements

Error recovery preserves independent diagnostics where possible:

- Each surviving `InvalidChar` token reports `syntax.character`. Recovery of an unterminated multiline import path can discard provisional tokens and their diagnostics (for example, `@` on the continuation line of a broken import path reports only `syntax.import_path`).
- When the expression parser consumes an invalid character or an invalid number literal, it can construct an error node; the compiler suppresses type, constant and enum diagnostics on that node. A chained comparison also becomes an error node. A type annotation with a syntax error becomes an error node too: the compiler reports nothing more for the annotation, and a field annotated this way has no type.
- List lookahead can skip an invalid character: `Text(@)` loses its label and also reports `element.arity`, while `Text("x", @size: 16)` keeps both arguments and reports only `syntax.character`.
- Enclosing expressions or independent errors can still emit diagnostics: `align: @` reports only `syntax.character`, while `align: 1 + @` also reports `argument.enum`.
- Recovery can continue inside the same component so later fields and elements are still validated.

Each command places different requirements on the analyzed graph:

- `weft check` analyzes the entire reachable graph and prints every diagnostic.
- `weft ast` reads only the named file without imports or semantic validation. If the file cannot be read, it reports an entry I/O error; otherwise it prints the recovered syntax tree to stdout. If syntax diagnostics are present, it prints them and exits 1; otherwise it exits 0 even when `weft check` would report semantic errors.
- `weft ir`, `weft run`, `weft dev`, `weft snapshot` and `weft play` require an error-free reachable graph. On any diagnostic, `weft ir` exits 1 with empty stdout; `weft run` and startup `weft dev` print the diagnostics and exit 1 (after startup, an invalid save in `weft dev` keeps the active generation); `weft snapshot` and `weft play` print the diagnostics as JSON and exit 1.
- The `weft-lsp` analysis host returns diagnostics and completions for partial analysis. `analyze_module`, which inspects a selected dependency within a project, returns no executable program.

### Diagnostic Codes

| Code | Meaning |
| --- | --- |
| `syntax.character` | A character that cannot start a token, such as a non-ASCII letter at the start of a token |
| `syntax.color` | A `#` followed by a run of alphanumeric characters and `_` that is not exactly 3, 6 or 8 hexadecimal digits |
| `syntax.depth` | Nesting (including elements, slot nodes and control-flow nodes; an entire `if`/`else if`/`else` chain counts as one level) or expression depth over the parser limit (64) |
| `syntax.expected` | The parser expected a different token, including a declaration that starts inside a component or view, a chained comparison, or `slot { ... }` |
| `syntax.import_path` | An import path that does not close on its line |
| `syntax.number` | An integer outside the signed 64-bit range, or a float that does not convert to a finite value |
| `syntax.string` | An unclosed string |
| `module.import` | An import that cannot be resolved or read: an invalid, non-portable or escaping path, a missing or non-regular file, a file that is not UTF-8, or over the per-file, per-analysis, file-count or path-depth limit |
| `module.limit` | Over the import-clause limit or the depth limit on a shared dependency path, or a single analyzed buffer over 1 MiB |
| `module.cycle` | A circular import, including a self-import (also reported for cross-file component cycles) |
| `module.private` | An imported style, theme, record, context or component that is not `pub` |
| `module.missing_export` | An imported name for which the target file declares no style, theme, record, context or component |
| `module.resolver` | A parsed import declaration in a single buffer analyzed without a file resolver |
| `style.cycle` | Circular `use` inheritance |
| `style.duplicate` | Two styles with the same name in one file, declared or imported |
| `style.signature` | The wrong number or kind of values for a property, modifier or theme token entry |
| `style.target` | A property that the element does not support, or a style modifier applied to a component invocation |
| `style.unknown_property` | An unknown property or modifier |
| `style.unknown_reference` | A `use` of a style that is not visible in the file |
| `style.value` | A style value, theme token value, numeric token reference (out of range in the built-in theme or any reachable theme), or folded numeric argument out of range, or an arithmetic error while folding a numeric argument, such as a zero divisor, even when the numerator reads a field |
| `theme.token` | An unknown theme token name in a theme declaration entry or a `theme.TOKEN` reference |
| `theme.context` | A `theme` type (annotated or inferred, such as `[dark]` or `some(dark)`) anywhere other than the whole type of a `prop`, `state`, `derived` field or a `context` |
| `name.duplicate` | A name used twice among the components, contexts, records, styles and themes of one file, imported names included (two styles produce `style.duplicate`); a record named like a built-in type (`int`, `float`, `string`, `bool`, `theme`, `list`, `option`, `action`); a component named after a built-in element (`Column`, `Row`, `Text`, `Button`, `TextInput`, `ScrollView`) or `slot`; a duplicate field in one component (including `inject`) or record; a duplicate token in one theme; a second `theme = expr` member in one component; two `provide` members for the same context in one component; a second `on_mount` or `on_unmount` lifecycle hook in one component; a loop or pattern variable repeating the other variable of the same `for`, a field (including `inject`) or an enclosing loop or pattern variable; or an action parameter repeating a field (including `inject`), an enclosing loop or pattern variable, or an earlier parameter |
| `name.undefined` | An undefined name in an expression (including reading a loop's own `index` in its `key` clause, a name in a record or context default, or reading an `inject` field in a `prop` or `state` initializer; in each case a visible theme of that name is named instead), template placeholder (including a theme declaration name when no local field, parameter, loop or pattern name matches), `TextInput` `bind:` target, assignment target, call statement, or a `provide` / `inject` naming anything other than a visible context |
| `type.unknown` | A type annotation that names no type: an unknown name, a `list` or `option` without exactly one type argument, or a type argument on any other type |
| `type.depth` | A type that nests lists, options and records more than 32 levels deep, in an annotation, a record declaration or an inferred expression type |
| `type.recursive` | A record that contains itself through its field types (including lists and options), or whose field defaults construct it again (one diagnostic per record in the cycle) |
| `type.inference` | An empty list literal `[]` or `none` in a position without an expected type (including `if some(x) = none`) |
| `type.mismatch` | An operand, initializer, context default, `provide` expression, `theme = expr` member expression, argument, list element, assignment, `if` condition (must be `bool`), conditional condition (must be `bool`) or value, `if some(x) = expr` operand (must be an option), `for` list (must be `list`) or `for` key (must be `int` or `string`) of the wrong type, including a list, record, option, theme or callback used as a label or placeholder, a non-`string` `TextInput` value, `placeholder` or `bind` target `state` field, an action block whose parameter count differs from its expected callback type (including `on_change`, `on_submit` and lifecycle hooks), a forwarded callback prop whose signature does not match, or a non-callback value passed to a callback prop |
| `field.initializer` | A `prop` or `state` with neither type nor initializer, a `state` or `context` without a default expression whose type has no default (such as `theme` or a record with a required field), or a `derived` without an initializer |
| `prop.missing` | A component invocation omitting a `prop` that has neither an initializer nor a type default (once per missing prop) |
| `record.field` | A missing required field or an unknown field in a record construction or `with`, or a `.name` that is not a field of the value |
| `call.unknown` | A method that the type of the value does not have, or a call statement naming a defined non-callback (a non-callback field including an `inject` field, a parameter, a loop or pattern variable, or a record) |
| `call.arity` | `some(...)`, a list or option method, or a callback invocation called with the wrong number of arguments |
| `reactive.cycle` | Derived fields that depend on each other (one diagnostic per field) |
| `component.cycle` | Components that transitively invoke themselves through lexical call edges, branches, loop bodies and slot content included (once per component on the cycle) |
| `number.division_by_zero` | Division by the literal `0` or `0.0`, optionally negated, in a numeric expression |
| `view.missing` | A component without a `view` block |
| `view.empty` | A present, well-formed combined `view` with no root element |
| `element.unknown` | A node name that is neither a built-in element (`Column`, `Row`, `Text`, `Button`, `TextInput`, `ScrollView`) nor a visible component |
| `element.arity` | The wrong number of positional arguments on an element (including `TextInput` with neither a value nor `bind`, or more than one positional argument), a positional argument on a component invocation or in a record construction or `with`, or a named argument in `some(...)`, a list or option method call, or a callback invocation |
| `element.children` | Children on `Text`, `Button` or `TextInput`, or default content on a component invocation whose callee has no default `slot` outlet |
| `slot.unknown` | A `slot(name) { ... }` provider for a name the called component has no outlet for |
| `slot.duplicate` | Two outlets for the same slot name (default included) in one component, or two providers for the same slot name in one call |
| `slot.context` | A `slot(name) { ... }` provider anywhere other than directly inside a component invocation's child block (including inside an `if` or `for` within a child block), or a `slot` / `slot(name)` outlet inside a `for` body |
| `argument.duplicate` | A named argument given twice, on an element, component invocation, or in a record construction or `with` |
| `argument.unsupported` | A named argument that a known element does not accept, or a name that is not a `prop` of the called component (including `state` and `derived` fields) |
| `argument.unknown` | An argument name that no element uses, on an unknown element |
| `argument.enum` | An `align` or `weight` value that is not an allowed name |
| `bind.target` | A `TextInput` `bind:` argument that is not a bare `state` field name (including a `prop`, `derived` or `inject` field, a loop variable, a pattern binding, a callback parameter, a visible theme or a non-name expression) |
| `bind.conflict` | A `TextInput` `bind:` argument combined with a positional value or with `on_change` |
| `action.context` | An action block (with or without parameters) outside `on_click`, `on_change`, `on_submit`, callback `prop` arguments and lifecycle hooks (`on_mount`, `on_unmount`), an `on_click`, `on_change` or `on_submit` value that is neither an action block nor a forwarded callback `prop`, an `action` type that is not the whole type of a `prop` (including on a `context` or inside `option<T>`), an initializer on a callback `prop`, or a callback used as a value or called in expression position |
| `action.immutable` | An assignment to a `prop` (including a callback `prop`), a `derived` field, an `inject` field, an action block parameter, a loop variable or a pattern binding |
| `internal.lowering` | An internal compiler error that should not occur; report it |
| `io.entry` | JSON output only: the entry file cannot be read, is over 1 MiB, or is not UTF-8 |
| `snapshot.component` | The entry file has no component (`snapshot`) |
| `snapshot.node` | A valid `--node` path that names no node (`snapshot`); a malformed path is a usage error |
| `snapshot.frame` | Evaluation, layout or a frame budget failed while building the snapshot frame |
| `play.component` | The entry file has no component (`play`) |
| `play.io` | The script cannot be read or is not UTF-8 |
| `play.syntax` | A script line that is not a step (scripts are UTF-8 without a BOM) |
| `play.node` | A pointer or `wheel` target that does not exist, has no visible part, or whose center a rounded corner of an enclosing `ScrollView` or `clip` cuts away |
| `play.expect` | An `expect` step that does not hold, including `expect error` after a step that reported no runtime error |
| `play.runtime` | A runtime error that the next step does not answer with a matching `expect error`, or a failure to start the program |
| `play.limit` | A script over 1 MiB, more than 10,000 steps after repetition, or more than 100 frames for one step or for the start |

### Messages from `run` and `dev`

- **Fatal errors in `weft run`** print one line `runtime error: ...` and exit 1. They cover window, GPU and text-engine startup failures, field initializers, record field defaults and context defaults that fail before a window opens (for example `runtime error: integer division by zero` or ``runtime error: default of context `theme` failed: integer division by zero``), a root `prop` that has neither an initializer nor a default (``runtime error: root component `App` requires prop `todo` ``), a failing first frame (`initial frame evaluation failed: ...`), and presentation errors at any time (`render error: ...`).
- **Later frames.** After a frame has been submitted, a failed frame preparation (a duplicate key or invalid text query included) prints `frame evaluation error: ...` to stderr while keeping the last submitted frame and its committed hit map interactive. While a DPI change has not yet been committed by a rendered frame, clicks and mouse-wheel events are suspended (keys are not).
- **Actions, hooks and host writes.** A failed click, keyboard activation, `on_change`, `on_submit` action or lifecycle hook prints `action error: ...` while keeping earlier assignments in the block; when a hook fails, the remaining hooks of the submission still run. In `weft-host` without an `on_error` handler, a host write or patch that fails when applied prints `host write failed: <prop>: <reason>`.
- **`weft dev`.** At startup, source errors print file diagnostics and exit 1, while fatal startup or first-frame errors print `error: ...` and exit 1. After startup, a save with source errors prints text diagnostics; an entry I/O failure prints ``error: failed to read `PATH`: ...``; a dependency I/O failure produces a `module.import` diagnostic; and a candidate that fails state migration or its first frame prints `reload failed: ...`. Rejected reloads keep the active generation.
- **Escaping.** `runtime error:` lines and `weft dev`'s `error:` lines escape CR and LF only. The engine's `frame evaluation error:`, `action error:` and `reload failed:` lines are printed unescaped (`host write failed:` escapes CR and LF in the prop name while printing the rest unescaped).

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
| Style values | Dimensions, padding, radius, border width, flex factors (`grow`, `shrink`) and bounds (`min_*`, `max_*`) | finite, `0..=1,000,000` (logical pixels for dimensions/bounds; factor for `grow`/`shrink`) |
| Style values | Font size | finite, `> 0` after conversion to `f32`, `<= 10,000` logical pixels |
| Style values | Gradient colors | 2 to 8 |
| Style values | Gradient angle | finite, `-360..=360` degrees |
| Style values | `opacity` | `0..=1` |
| Style values | Shadow `x` and `y` / `blur` | `-1,000..=1,000` / `0..=200` logical pixels |
| Types | Nesting of lists, options and records inside one another | 32 levels |
| Values | Elements in one list | 65,536 |
| Values | List elements, record fields and `some` values in one value, counted at every nesting level | 65,536 |
| Values | List elements, record fields and `some` values that one program generation retains, in its instances and its stored record and context defaults together | 1,048,576 |
| Strings | Single evaluated plain literal or constructed template | 1 MiB of UTF-8 |
| Strings | Retained strings per component instance, including strings inside lists, records and `some` values | 4 MiB |
| Strings | Retained strings across all instances and stored record and context defaults of one program generation together | 16 MiB |
| Instances | Live component instances per program generation (root, detached and provisional instances included) | 10,000 |
| Instances | Component instance nesting depth (root at depth 1) | 256 |
| Actions | Callback invocation depth | 64 |
| Actions | Callback invocations per outer action or hook | 65,536 |
| Input | `TextInput` edit proposal | 1 MiB of UTF-8 (computed before copying, excluding `Cc` control characters; over-limit edits are ignored) |
| Input | IME preedit text | 64 KiB of UTF-8 (longer preedits count as empty text while keeping composition active) |
| Input | Edit text queried by a pointer press for caret placement | 512 KiB of UTF-8 (press skips the host query when exceeded and keeps the refreshed caret) |
| Frame | Loop iterations per frame preparation, including iterations that render nothing | 100,000 |
| Frame | Rendered built-in elements per frame (also bounds focus, edit state and scroll offsets) | 20,000 |
| Frame | Rendered built-in element nesting depth (root elements at depth 1) | 256 |
| Frame | Elements with an opacity above 0 and below 1 that enclose each other (itself included) | 3 |
| Frame | Label and `TextInput` displayed text per frame | 512 KiB (each `Text` and `Button` label after evaluation and before measurement; each `TextInput` for its normalized value, or its placeholder when the value is empty, when the frame is built, replaced by its composed line when a focused input shows a preedit) |
| Frame | Measured label size and `TextInput` text-query geometry | finite, `0..=1,000,000` logical pixels per axis/metric; preedit spans must satisfy `end >= start` (invalid answers fail the frame) |
| Frame | Distinct positive wrap widths measured per label occurrence per preparation | 16 (plus 2 pre-measures at natural and zero width = at most 18 host calls) |

Retained string, list, record and `some` allocations—including values held by `for` keys, component loop/pattern bindings, the loop/pattern bindings held by the hit map and focus order (for `TextInput` value, `on_change` and `on_submit`), and occurrence identities with their loop keys held by focus, edit state, focus order and every `ScrollView` occurrence (even without focusable descendants)—are charged once, when an instance first retains them or the generation stores them as record or context defaults, shared across later retentions and across maps and staged/submitted frames at no extra cost, and released when no retained value refers to them any more. String bytes count toward that instance's budget and the generation's total; list elements, record fields and `some` cells count only toward the generation's total. `none` and `theme` values are not allocations and count toward no budget. During frame preparation, newly staged retentions are charged alongside the last submitted frame (with shared allocations charged once); an abandoned preparation releases the charges that only its staged state held, and a submission releases charges held only by the replaced frame. Memos are not staged: a surviving memo that computed from a staged binding keeps its value and charge until it recomputes or its instance is disposed. Record and context defaults are stored once per generation and count only toward the generation's totals. Dropping the generation releases its references to them, and each charge is released when the last retained reference to the allocation is dropped. Full budgets (including `weft-host` write-queue and host-event bounds), enforcement locations and threat-model assumptions are listed in [Resource Budgets](threat-model.md#5-resource-budgets).

## 13. Not Yet Implemented

- **Planned (M5 or later)**:
  - **Rich text editing and IME**: text selection (including double/triple-click), clipboard, undo/redo, moving by word or grapheme cluster, complete bidirectional editing, multi-line text input, a blinking caret, focus styles, and native IME candidate window positioning over the preedit span.
  - **Scrolling**: smooth scrolling, scroll chaining per gesture, scrollbars, and horizontal or keyboard scrolling.
  - **Focus, input and composition**: focus tree with scopes or custom order, global/local keybindings, accessibility (`accesskit`), and two-way binding of component props.
- **Visual effects beyond RFC 0014**: positions for gradient colors, more than one shadow, shadow spread, inner shadows and backdrop blur.
- **Not scheduled**: block comments, exponent and leading-dot float literals, a string `+` operator, and an escape for literal `{name}`.
- **Known gaps** (current behavior, not intended features):
  - repeated `view` blocks inside a component are accepted and their root elements are concatenated;
  - `\{` does not prevent template interpolation;
  - a computed zero divisor fails only during evaluation, while a folded zero in a dimension argument is a check-time `style.value` error.
