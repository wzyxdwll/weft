# Weft Language Reference

**English** | [简体中文](language.zh-CN.md)

This document describes the `.wf` language implemented today: M2.5, plus the M3a expression operators of [RFC 0004](rfcs/0004-expression-operators.md), the M3a type syntax, records, lists and callbacks of [RFC 0006](rfcs/0006-data-types-and-host-contract.md), and the M3a component invocation, reactive props, callbacks, slots, control flow, contexts and lifecycle hooks of [RFC 0007](rfcs/0007-components-and-control-flow.md). Planned features are listed in [Not Yet Implemented](#13-not-yet-implemented) and in the [roadmap](../ROADMAP.md). Every `.wf` example in this reference is verified against the compiler by `crates/weft-compiler/tests/language_reference.rs`.

## 1. Status and Scope

The implemented `.wf` language supports file-level style, record, context and `pub component` declarations, cross-file style, record, context and component imports, component declarations with `prop`, `state`, `derived` and `inject` fields plus `provide` members and `on_mount`/`on_unmount` lifecycle hooks, component invocation with named `prop` arguments, reactive prop passing, callback bindings and default/named/forwarded slots, `if`/`else` and keyed `for` control flow, reactive contexts, and lifecycle hooks (components, slots, control flow, contexts and lifecycle hooks per [RFC 0007](rfcs/0007-components-and-control-flow.md)), a type syntax with list, record and callback (`action`) types, record and list values with their operations, action blocks with typed parameter lists, callback invocation statements and callback forwarding (types, records, lists and callbacks per [RFC 0006](rfcs/0006-data-types-and-host-contract.md)), arithmetic, comparison, logical and unary expressions (operators per [RFC 0004](rfcs/0004-expression-operators.md)), string templates, four built-in view elements (`Column`, `Row`, `Text`, `Button`), and leading style modifiers. The compiler validates the entire reachable module graph and lowers an error-free graph into an executable program.

Every `weft` code block in this document is a complete, import-free `.wf` file checked by `weft_compiler::analyze_source`. Each block is preceded by a marker comment stating either `ok` or the sorted diagnostic codes produced by the compiler.

Planned work, including `option<T>` values, input controls and theme tokens, is summarized in section 13 and tracked in the [roadmap](../ROADMAP.md).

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

The reserved words are `component`, `prop`, `state`, `derived`, `view`, `if`, `else`, `for`, `in`, `true` and `false`. They cannot be used as names. The type names `int`, `float`, `string`, `bool`, `list`, `option` and `action` are not reserved: a field or a style may use one of them as its name.

Declaration boundaries follow contextual rules:

- At file scope, `import`, `style`, `record`, `context` and `pub` dispatch to the declaration parsers even when the following tokens are malformed.
- Inside a declaration, `import` followed by a quoted path, `pub component`, `style NAME {`, `record NAME {`, `pub style NAME {`, `pub record NAME {`, `context NAME :` and `pub context NAME :` start a new declaration. The parser refuses a name at such a boundary, and component, view, element, slot, control-flow and record loops stop there, ending the enclosing construct early with `syntax.expected` (for example, `view { style Row {} }` produces four `syntax.expected` diagnostics).
- Inside a declaration, in every other position, `import`, `pub`, `style`, `record` and `context` are ordinary names. A field may be named `style`, `record`, `context`, `import` or `use`.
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
file        = { import | style | record | context | component } ;

import      = "import" import_path "{" name { "," name } [ "," ] "}" ;
style       = [ "pub" ] "style" name "{" { style_entry } "}" ;
style_entry = name ":" ( style_value | style_args ) ;
style_args  = "(" [ style_value { "," style_value } [ "," ] ] ")" ;
style_value = [ "-" ] ( integer | float ) | color | boolean | name ;

record       = [ "pub" ] "record" name "{" { record_field [ "," ] } "}" ;
record_field = name ":" type [ "=" expression ] ;

context     = [ "pub" ] "context" name ":" type [ "=" expression ] ;

component   = [ "pub" ] "component" name "{" { member } "}" ;
member      = field | view | provide | inject | hook ;
field       = ( "prop" | "state" | "derived" ) name [ ":" type ] [ "=" expression ] ;
provide     = "provide" name "=" expression ;
inject      = "inject" name ;
hook        = ( "on_mount" | "on_unmount" ) action ;
type        = "action" [ "(" [ type { "," type } [ "," ] ] ")" ]
            | name [ "<" type ">" ] ;
view        = "view" "{" { node } "}" ;
node        = slot_node | if_node | for_node | element ;
element     = name [ "(" [ argument { "," argument } [ "," ] ] ")" ]
              { "." name style_args }
              [ "{" { node } "}" ] ;
if_node     = "if" expression "{" { node } "}"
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
primary     = name [ call_args ] | integer | float | boolean | string
            | list | "(" expression ")" | action ;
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
- **Declaration boundaries.** At file scope, `import`, `style`, `record`, `context` and `pub` start a declaration. Inside a declaration, `import` before a quoted path, `pub component`, `style NAME {`, `record NAME {`, `pub style NAME {`, `pub record NAME {`, `context NAME :` and `pub context NAME :` start a new declaration. A `name` in another production never begins such a sequence, so `view { style Row {} }` parses as an unclosed `view` followed by a `style` declaration rather than two elements, and reports `syntax.expected`. `provide`, `inject`, `on_mount` and `on_unmount` are recognized only at the start of a component `member` and stay ordinary names everywhere else.
- **Slot nodes.** In `node` position, `slot` always starts a `slot_node` and never an `element`: bare `slot` is the default outlet, `slot(name)` is a named outlet, and `slot(name) { ... }` provides content for `name`. Writing `slot { ... }` produces `syntax.expected`.
- **Control flow.** `key` is recognized only after the list expression of a `for_node`; elsewhere it is an ordinary `name`. Where an `if` condition, a `for` list expression or a `for` key expression is expected, a leading `{` begins the body block rather than an action block and reports `syntax.expected` for the missing expression.
- **Lexical rules not shown in the productions.**
  - A `"` directly after the name `import` starts an `import_path`.
  - A `color` consumes the entire run of `char::is_alphanumeric()` characters and `_` after `#`.
  - A `comment` ends only at LF or at the end of the file.
  - A `float` must convert to a finite `f64`.
  - The `>` that closes a type argument can be the first character of a `>=` token, as in `state xs: list<int>= []`. The parser splits that token into `>` and `=`.
- **Scope.** The grammar describes valid syntax only; parser error recovery is not encoded in the productions. Semantic rules on top of the grammar are specified in sections 4 through 10.
- **Precedence.** From tightest to loosest: field access `.name` and method calls `.name(...)`; prefix `-` and `!`; `*` and `/`; `+` and `-`; the comparison operators `==`, `!=`, `<`, `<=`, `>`, `>=`; `&&`; `||`. The arithmetic operators, `&&` and `||` are left-associative. Prefix operators nest from right to left, so `- - a` is `-(-a)`. For example, `-p.x` is `-(p.x)`, `-a * b` is `(-a) * b`, `a + 1 < b * 2` is `(a + 1) < (b * 2)`, and `a || b && c` is `a || (b && c)`.
- **Operators.** Comparison operators do not chain: in `a < b < c` or `a == b == c`, the second comparison operator produces `syntax.expected` ("comparison operators cannot be chained; add parentheses"), the parser consumes the rest of the chain, and the whole chain becomes an error node. A parenthesized form such as `(a == b) == c` is a normal comparison. Prefix `-` and `!` may be repeated. In a `style_value`, a leading `-` before a number is unchanged: style values are literals, not expressions.
- **Separators.** Argument lists, list literals, the parameter list of an `action` type, action block parameter lists and import lists require commas between items and allow one trailing comma. A type argument list `<...>` holds exactly one type and no comma. Inside an `action` block, commas between statements are optional, and so are commas between record fields. Style entries and component fields have no separator.
- **Modifiers.** Modifiers appear after the optional argument list and before any child block; a modifier after a child block is a syntax error. Each modifier requires parentheses, so `.bold` without `()` is a syntax error.
- **Nesting limit.** `parse()` allows a maximum nesting depth of 64, covering element, slot-node and control-flow nesting, parenthesized expressions, list literals, argument lists, type arguments, action blocks and the height of an expression, in which every prefix operator, every `.name` or `.name(...)` step, every list literal and every record construction adds one level. An entire `if` / `else if` / `else` chain is parsed iteratively and counts as one nesting level. Exceeding this limit produces `syntax.depth`. `parse_with_max_depth` clamps caller-supplied depths to `1..=256`.

## 4. Files, Imports and Components

### Declarations and Imports

A `.wf` file contains `import`, `style`, `record`, `context` and `component` declarations in any order. A style, record, context or component may be referenced before its declaration in the same file. `pub context` and `pub component` make contexts and components importable from other files.

`FileResolver` anchors project resolution at the directory of the canonical entry target (the entry path with symbolic links and junctions resolved). The entry file itself may have any file name (for example, `entry.txt` passes `weft check`).

Each `import` declaration names a relative path and a nonempty brace-enclosed list of `pub style`, `pub record`, `pub context` and `pub component` names from the target module:

- Every import path requires an explicit lowercase `.wf` extension (`import "a.WF"` produces `module.import`).
- Paths resolve relative to the importing file. Both `/` and `\` separate path segments.
- `.` and empty segments are ignored. `..` moves up one directory without escaping above the project root (`./sub/../a.wf` resolves, while `../a.wf` from the entry directory produces `module.import`).
- The canonical target must remain inside the project root, including through symbolic links and junctions.
- Only `pub style`, `pub record`, `pub context` and `pub component` definitions can be imported. Importing a private definition produces `module.private`, and an absent name produces `module.missing_export`. Imported names are local bindings in the importing module and are not re-exported.
- Across the back edge of a `module.cycle`, an imported component or context stays unresolved without further diagnostics, and an imported component adds no edge to the component cycle check.
- An empty import list (`{}`) is a syntax error.

Path rules, portability restrictions and visibility details are specified in [Module resolution](rfcs/0002-wf-style-and-modules.md#module-resolution).

For a complete two-file project that imports styles across files, see [examples/counter/](../examples/counter/), and for a three-file project importing styles, a record, a context and components, see [examples/checklist/](../examples/checklist/).

### Entry Component and Namespaces

`weft run`, `weft dev` and `weft snapshot` execute the first component declared in the entry file. A component may invoke other components declared in the same file or imported as `pub component` (section 8); `weft check` validates all reachable modules and `weft ir` prints entry components followed by transitively called components from other files.

`weft check` accepts files without components, such as style-only modules. Running a componentless file with `weft run` prints ``error: no component found in `PATH` `` and exits 1; `weft snapshot` reports `snapshot.component`.

In one file, components, contexts, records and styles share a single namespace, imported names included. A name declared or imported twice produces `name.duplicate`, except that two styles keep producing `style.duplicate` (section 9). A record cannot take the name of a built-in type (`int`, `float`, `string`, `bool`, `list`, `option` or `action`), and a component cannot take the name of a built-in element (`Column`, `Row`, `Text`, `Button`) or `slot`; each produces `name.duplicate` at its name. Field names belong to a separate namespace in each component, so a field may share the name of its component, a context, a record, a style or `slot`.

The following example gives a record, a style and a component the same name. The style and the component each produce `name.duplicate`:

<!-- check: name.duplicate name.duplicate -->
```weft
record Card { title: string }
style Card { padding: 8 }
component Card { view { Text("x") } }
```

## 5. Fields and Types

A component declares `prop`, `state`, `derived` and `inject` fields, alongside optional `provide` members, `on_mount` and `on_unmount` lifecycle hooks (at most one of each kind, section 8), and a `view` block. `prop` and `state` hold values; `derived` computes a value from other fields; `inject` declares a read-only field populated from a context (section 8). Field names must be unique within a component (`name.duplicate`); hooks declare no name, so a field named `on_mount` or `on_unmount` can coexist with a hook of the same spelling.

### Types and Defaults

A type annotation names one of these types:

| Type | Meaning | Default value |
| --- | --- | --- |
| `int` | signed 64-bit integer | `0` |
| `float` | 64-bit IEEE floating-point number | `0.0` |
| `string` | UTF-8 string | `""` |
| `bool` | boolean (`true` or `false`) | `false` |
| `list<T>` | immutable ordered sequence of `T` values (see [Lists](#lists)) | `[]` |
| a record name | a value of that record type (see [Records](#records)) | the record built from its field defaults, if every field declares one; otherwise none |
| `action`, `action(T, ...)` | a callback taking the listed parameters, valid only as the whole type of a `prop` | a callback that does nothing (takes no initializer) |

Type annotations follow these rules:

- **Names.** Any name other than `int`, `float`, `string`, `bool`, `list` and `action` must be a record declared in the file or imported into it. An unknown type name, a `list` without exactly one `<...>` argument and an argument on any other type produce `type.unknown`. `option<T>` is planned for M3b and produces `type.unknown` today.
- **Nesting.** Lists and records may contain one another up to 32 levels deep: `int` has depth 0, `list<int>` depth 1, and a record is one level deeper than its deepest field. The first annotation, record declaration or expression whose type would be deeper produces `type.depth`. A type inferred from an initializer counts too. An expression reported this way has no type afterwards, so nothing else is reported for it.
- **Action types.** An `action` type declares a callback `prop`, such as `prop on_select: action(int)`. Anywhere else it produces `action.context`: as the type of a `state` or `derived` field, as a `context` type, as a record field type, as a list element type, and as a parameter type of another `action` type. A callback `prop` takes no initializer (`action.context`). Callback `prop`s can be invoked as statements inside action blocks, supplied by a caller with an action block or a forwarded callback `prop` of the identical `action` type (sections 8 and 10), or forwarded to `on_click` when parameterless. Reading a callback as a value or calling it in expression position produces `action.context`.
- **Inference.** A type annotation may be omitted on a field that has an initializer, in which case the type is inferred. A `prop` or `state` with neither an annotation nor an initializer produces `field.initializer`. A `derived` field requires an initializer, otherwise `field.initializer`. An `inject` field takes its type from the context it names and writes neither a type annotation nor an initializer.
- **Defaults.** An annotated `prop` or `state` without an initializer receives the default value of its type. A `state` whose type has no default, such as a record with a required field, needs an initializer (`field.initializer`). A `prop` of such a type passes `weft check` on its declaration, and every component invocation must pass it (`prop.missing`). Nothing supplies the props of the entry component, so `weft run`, `weft dev` and `weft snapshot` fail before the first frame with an error that names the prop, such as ``root component `App` requires prop `todo` ``.
- **Conversion.** The only implicit type conversion is `int` to `float`. It applies wherever a value is checked against an expected type: the initializer of an annotated field, a context default, a `provide` expression, an action assignment, a component `prop` argument, a callback invocation argument, a record construction or `with` argument, a list method argument, and each element of a list literal whose element type is `float`. Every other mismatch produces `type.mismatch` (for example, `state x: int = 1.5`). A list value never converts as a whole (see [Lists](#lists)).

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

The following example annotates a field with `option<int>`, producing `type.unknown`:

<!-- check: type.unknown -->
```weft
component Optional {
    state picked: option<int>
    view { Text("x") }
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

- **Fields.** Each field has a name and a type, which may be a scalar, a list or another record. Field names are unique within a record (`name.duplicate`).
- **Field defaults.** A field declared with `= expression` may be omitted when the record is constructed. A field without a default is required. A default is a constant expression: it may contain literals, operators, list literals and record constructions, and read fields and call methods of such values, but it cannot name a component field or any other name (`name.undefined`).
- **When defaults are evaluated.** The engine evaluates every field default once per program generation when a program starts or reloads, before it creates any component instance, including the defaults of records that are never used. All instances of the generation share the stored defaults, which are charged once to the generation's retained-value budgets; a construction that omits a field uses the stored value. A default that fails, for example with a computed division by zero or by exceeding a retained-value budget, stops `weft run`, `weft dev` and `weft snapshot` before the first frame. In `weft dev`, a reload with a failing default is rejected and the running program stays active.
- **Recursion.** A record cannot contain itself through any chain of field types and list element types. Each record in such a cycle produces `type.recursive`. A record also depends on every record that one of its field defaults constructs, and a cycle of these dependencies, such as `record R { b: bool = R() == R() }`, produces `type.recursive` at the default. Both checks apply to records that are never used.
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
  - the initializer of an annotated field, a context default, a `provide` expression, and the value of an assignment to a field;
  - a record construction or `with` argument, a component `prop` argument, and a callback invocation argument;
  - a list method argument, such as the `x` of `xs.append(x)`;
  - a list literal operand of `==` or `!=` whose other operand is not a list literal: the other operand's type is the expected type, on either side.
- **Equality.** `==` and `!=` compare two lists of the same list type element by element (section 6). When both operands are list literals, each is typed without an expected type and the two types must be equal, so `[1] == [1.0]` produces `type.mismatch` in either order. With `xs: list<int>`, `xs == []` and `[] == xs` are both valid. Lists are not ordered.
- **Invariance.** List types are invariant. A `list<int>` value never converts to `list<float>`; only the elements of a literal convert.
- **Methods.** A list has the four methods below. They take positional arguments only (a named argument produces `element.arity`). An unknown method produces `call.unknown`, and a wrong number of arguments produces `call.arity`.

| Method | Result |
| --- | --- |
| `xs.len()` | `int`, the number of elements |
| `xs.append(x)` | a new list with `x` added at the end |
| `xs.remove_at(i)` | a new list without the element at index `i` |
| `xs.set_at(i, x)` | a new list with the element at index `i` replaced |

- **Indexes.** Indexes are zero-based `int`s. An index outside `0..len` is an evaluation error: in an action, the window prints `action error: ...` and the list keeps its value.
- **Limits.** A list holds at most 65,536 elements. One value holds at most 65,536 list elements and record fields, counted at every nesting level. Exceeding either limit is an evaluation error (section 12).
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

### Initializer Order and Derived Dependencies

A `prop` or `state` initializer may read only `prop` and `state` fields declared earlier in the same component. Reading a later field, any `derived` field or any `inject` field produces `name.undefined`.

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
| `==`, `!=` | two numbers (`int` or `float`, in any mix), two `string` values, two `bool` values, two records of the same record type or two lists of the same list type | `bool` |
| `<`, `<=`, `>`, `>=` | two numbers (`int` or `float`, in any mix) | `bool` |
| `&&`, `\|\|` | two `bool` values | `bool` |

Any other combination produces `type.mismatch` on the span of the operator expression. As with the arithmetic operators, an operand whose type is already unknown because of an earlier error produces no further diagnostic. Strings, records and lists are not ordered, and `bool` values are not numbers. A list literal operand of `==` or `!=` follows the rules in [Lists](#lists). A result can be used wherever a value of its type is accepted: `Text(count > 3)` displays `true` or `false`, whereas a `bool` in a numeric argument such as `gap` is a `type.mismatch`.

Evaluation follows these rules:

- **Order and short-circuit.** Operands evaluate left to right. `a && b` evaluates `b` only when `a` is `true`, and `a || b` evaluates `b` only when `a` is `false`. An operand that is not evaluated cannot fail: when `zero` holds `0`, `false && 1 / zero == 0` is `false`. A short-circuit skips evaluating the operand, but the fields it names are still brought up to date, and an error that such a field holds does not reach the result. A `derived` field still depends on every field its expression names, so recomputing it when a skipped operand changes is harmless.
- **Comparisons.** Two `int` operands compare exactly as signed 64-bit integers. When either operand is a `float`, an `int` operand converts to the nearest `f64` (ties to even) and the comparison is IEEE 754. Floats are always finite, so every comparison has a defined result, and `0.0 == -0.0` is `true`. Above 2^53 the conversion can round, so `9007199254740993 == 9007199254740992.0` is `true`. Mixed `int`/`float` equality is therefore not transitive above 2^53: `9007199254740993` and `9007199254740992` both equal `9007199254740992.0` but not each other. Strings compare by exact UTF-8 bytes and booleans by value. Records compare field by field and lists element by element, with these rules for the scalars inside them; lists of different lengths are not equal.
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
- **Folded zero in a dimension.** In the element arguments `gap`, `padding`, `width`, `height` and `size`, the compiler folds constant subexpressions. A divisor that folds to zero (such as `padding: n / (2 - 2)` or `size: n / (1.0 - 1.0)`) produces `style.value` at check time, even when the numerator reads a field and even when a later modifier overrides the argument (such as `Column(padding: 1 / (2 - 2)).padding(4)`).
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

Labels and string templates display `int`, `float`, `string` and `bool` values only. A list, a record or a callback used as a label or as a placeholder produces `type.mismatch`. To display part of such a value, use an expression of a displayable type as the label, such as `Text(todo.title)` or `Text(todos.len())`, or name a `derived` field of a displayable type in a placeholder.

The following example interpolates a list into a string template, producing `type.mismatch`:

<!-- check: type.mismatch -->
```weft
component Shown {
    state items: list<int> = [1, 2]
    view { Text("Items: {items}") }
}
```

## 7. String Templates

Inside a string literal, `{` begins a placeholder that runs to the next `}`. If the text between the braces, with leading and trailing whitespace trimmed, matches an ASCII identifier (`[A-Za-z_][A-Za-z0-9_]*`, including reserved word spellings), it is parsed as a placeholder name. Whitespace inside the braces is allowed, as in `{ count }`. A placeholder interpolates the current value of that field, action block parameter or enclosing loop variable, which must have a displayable type (section 6). The template expression has type `string`.

A placeholder name that does not refer to a declared field, parameter or loop variable produces `name.undefined`. Because reserved words match the identifier pattern, `{true}`, `{view}` and `{for}` also produce `name.undefined`.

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
- Labels on `Text` and `Button` take a value of a displayable type: `int`, `float`, `string` or `bool`. Non-string values use the display format in section 6. A list, record or callback label produces `type.mismatch`.
- Numeric arguments (`gap`, `padding`, `width`, `height`, `size`) accept any `int` or `float` expression, including expressions reading fields. Non-numeric values produce `type.mismatch`. Constant-folded values, including prefix `-`, are validated against the style value ranges (section 9) at check time with `style.value`, including folded-zero division (section 6). For example, `width: -4` folds to a negative number and reports `style.value`, while `gap: -(2 - 4)` is valid. Expressions that read fields are validated when a frame is built.
- Enum arguments take bare names: `align` accepts `start`, `center`, `end` or `stretch`; `weight` accepts `regular`, `medium` or `bold`. Strings or any other value produce `argument.enum`.
- `on_click` takes an action block with no parameters or a forwarded parameterless callback `prop` (section 10).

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

- **Conditions.** `if cond { ... }`, followed by any number of `else if cond { ... }` branches and an optional `else { ... }`. Each condition must have type `bool` (`type.mismatch` at the condition). The first branch whose condition evaluates to `true` renders; if none matches, the `else` branch renders if present, otherwise nothing renders.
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
  - Loop names are readable anywhere in their `for` body, including nested control flow, element labels and arguments, string templates, component `prop` arguments, `on_click` and callback blocks, and slot content written in the body. Field initializers and style modifiers cannot read loop names.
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

- **Staged preparation.** Preparing a frame reconciles the instance tree and updates loop bindings provisionally; only a successful frame submission commits the new instances, loop bindings and hit map together. An unsubmitted or failed frame (for example, a duplicate key) disposes provisional instances and leaves surviving instances, their loop bindings and the hit map unchanged, while writes made by earlier actions stay committed.
- **Loop actions.** A button's `on_click` action written in a loop body reads the loop values displayed by the submitted frame and current state when it runs.
- **Presses.** A press records the button occurrence it hit (generation, owning instance handle, lexical button node and enclosing loop keys) and runs its action on release only if release hits that same occurrence in the frame current at release. In a keyed loop, reordering the list between press and release therefore never runs another item's action (and removing and recreating an instance with the same identity before release yields a new handle, so release runs no action); in an unkeyed loop, indexes are keys, so release runs the action of the item now at the pressed index.

### Context

Contexts share reactive values down a rendered component subtree without passing them through intermediate `prop`s.

- **Declaring.** `context name: type` or `context name: type = default` declares a context at file level; `pub context` makes it importable (section 4).
  - The type annotation is required and follows the field annotation rules (`type.unknown`, `type.depth`). An `action` type produces `action.context`.
  - The optional default is a constant expression checked like a record field default, with the context's type as the expected type (`int` converts to `float`, list literals follow their rules, other mismatches produce `type.mismatch`, and any name produces `name.undefined`).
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

### Defaults and Node Paths

Unset visual properties use these defaults:

- `gap`: 10 logical pixels.
- Main axis: children are centered along the main axis.
- `align`: `start`.
- Font size: 16 logical pixels; font weight: `regular`.
- Padding: 8 logical pixels on `Button`, 0 logical pixels elsewhere.
- Unstyled colors use neutral renderer defaults; `weft snapshot --node PATH` reports effective values. Visual defaults will be governed by the theme tokens RFC planned for M3b.

Snapshot node paths such as `view[0].3.2` index the rendered built-in element tree (components, `if`, `for` and slots add no path step). The `weft snapshot` index lists the rendered tree, and `--node` and `--explain` resolve through components, control flow and slots to each element's owning file, component, source span and module-local style bindings.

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

Button click handlers, component callback `prop` arguments and lifecycle hooks (`on_mount`, `on_unmount`) execute action blocks (`{ statement, ... }` or `|params| { statement, ... }`). Button `on_click` and callback `prop` arguments also accept a forwarded callback `prop` (`on_click: on_confirm`, `on_pick: my_pick`). Commas between statements are optional, and an empty block `{}` is allowed.

### Parameter Lists

An action block may start with a parameter list before `{`: `|a, b|`, `|a,|`, `|a|`, `||` or `| |`. Omitting the list, writing `||` and writing `| |` all declare zero parameters.

- The parameter count must match the expected callback signature (`on_click`, `on_mount` and `on_unmount` expect zero parameters; a component callback `prop` expects the parameter list of its `action(...)` type); a different count produces `type.mismatch` at the parameter list (or at the block when no parameter list is written), and the parameters are bound with unknown type so their uses do not cascade.
- When the count matches, each parameter receives the corresponding type from the callback `prop`'s `action(...)` type and can be read in expressions, passed as callback or method arguments, and interpolated in string templates when its type is displayable.
- Parameters are read-only local names. Assigning to a parameter produces `action.immutable`.
- A parameter that repeats a component field name, an enclosing loop name or an earlier parameter produces `name.duplicate` at the parameter.
- Using an action block, with or without parameters, anywhere other than `on_click`, a component callback `prop` argument or a lifecycle hook produces `action.context`.

### Assignments and Call Statements

Each statement inside an action block is either an assignment (`target = expression`) or a callback invocation (`callee(arg, ...)`):

- **Assignments.** Each assignment target must be a `state` field. Assigning to a `prop` (including a callback `prop`), a `derived` field, an `inject` field, a block parameter or a loop variable produces `action.immutable`, and assigning to an unknown name produces `name.undefined`. The assigned expression is checked against the field's type, with the `int`-to-`float` conversion and the list literal rules of section 5; other mismatches produce `type.mismatch`.
- **Call statements.** The callee must name a callback `prop` of the component. Arguments are positional only (a named argument produces `element.arity`), with an optional trailing comma. A wrong argument count produces `call.arity` at the callee name. Calling a defined name that is not a callback (a non-callback field including an `inject` field, a parameter, a loop variable or a record name) produces `call.unknown`, and calling an undefined name produces `name.undefined`. Each argument is checked with its parameter type as the expected type, so `int` converts to `float` and a list literal takes its element type from the parameter type; other mismatches produce `type.mismatch`.

### Forwarding

- On `Button`, `on_click: name` forwards a callback `prop` directly when `name` is a callback `prop` with no parameters (`action` or `action()`). Forwarding a callback `prop` that takes parameters produces `type.mismatch`. Supplying any other non-block value to `on_click` produces `action.context`.
- On a component invocation, `prop_name: name` forwards a callback `prop` of the caller directly when its `action` type is identical to the callee prop's type. A callback with a different `action` type, or any other non-block value passed to a callback `prop`, produces `type.mismatch`.

### Execution, Order and Failure

Statements run in source order inside a single reactive batch. Each assignment takes effect before the next statement is evaluated.

Each callback invocation runs three steps in order inside the outer action's reactive batch:

1. Check the per-action limits (which apply independently to each outer click action and to each lifecycle hook): invocation depth must not exceed 64, and total invocations in one outer action or hook must not exceed 65,536 (no-op invocations count too). Exceeding either limit is an evaluation error that stops the action or hook before arguments are evaluated.
2. Evaluate the arguments from left to right in the invoking block's context (including its own parameters).
3. Resolve the callee in the invoking instance and run the bound callback block in its authoring component instance, binding its parameters to the evaluated arguments. Assignments write the author instance's `state` fields and nested invocations resolve in the author instance; forwarded callbacks keep their original author instance. A callback block written in a loop body reads the current loop bindings of the component instance created by the call that received it (preserved when forwarded). An omitted callback prop or an unbound root callback does nothing (host event binding for root callbacks is planned for M3b), though its arguments are still evaluated, so a failing argument (such as division by zero) stops the outer action.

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

JSON output from `weft check --format json` and `weft snapshot` follows the schema in [Machine-readable debug output](architecture.md#machine-readable-debug-output).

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
- `weft ir`, `weft run`, `weft dev` and `weft snapshot` require an error-free reachable graph. On any diagnostic, `weft ir` exits 1 with empty stdout; `weft run` and startup `weft dev` print the diagnostics and exit 1 (after startup, an invalid save in `weft dev` keeps the active generation); `weft snapshot` prints the diagnostics as JSON and exits 1.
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
| `module.private` | An imported style, record, context or component that is not `pub` |
| `module.missing_export` | An imported name for which the target file declares no style, record, context or component |
| `module.resolver` | A parsed import declaration in a single buffer analyzed without a file resolver |
| `style.cycle` | Circular `use` inheritance |
| `style.duplicate` | Two styles with the same name in one file, declared or imported |
| `style.signature` | The wrong number or kind of values for a property or modifier |
| `style.target` | A property that the element does not support, or a style modifier applied to a component invocation |
| `style.unknown_property` | An unknown property or modifier |
| `style.unknown_reference` | A `use` of a style that is not visible in the file |
| `style.value` | A style value or folded numeric argument out of range, or an arithmetic error while folding a numeric argument, such as a zero divisor, even when the numerator reads a field |
| `name.duplicate` | A name used twice among the components, contexts, records and styles of one file, imported names included (two styles produce `style.duplicate`); a record named like a built-in type; a component named after a built-in element (`Column`, `Row`, `Text`, `Button`) or `slot`; a duplicate field in one component (including `inject`) or record; two `provide` members for the same context in one component; a second `on_mount` or `on_unmount` lifecycle hook in one component; a loop variable repeating the other variable of the same `for`, a field (including `inject`) or an enclosing loop variable; or an action parameter repeating a field (including `inject`), an enclosing loop variable or an earlier parameter |
| `name.undefined` | An undefined name in an expression (including reading a loop's own `index` in its `key` clause, a name in a record or context default, or reading an `inject` field in a `prop` or `state` initializer), template placeholder, assignment target, call statement, or a `provide` / `inject` naming anything other than a visible context |
| `type.unknown` | A type annotation that names no type: an unknown name, `option`, a `list` without exactly one type argument, or a type argument on any other type |
| `type.depth` | A type that nests lists and records more than 32 levels deep, in an annotation, a record declaration or an inferred expression type |
| `type.recursive` | A record that contains itself through its field types, or whose field defaults construct it again (one diagnostic per record in the cycle) |
| `type.inference` | An empty list literal `[]` in a position without an expected type |
| `type.mismatch` | An operand, initializer, context default, `provide` expression, argument, list element, assignment, `if` condition (must be `bool`), `for` list (must be `list`) or `for` key (must be `int` or `string`) of the wrong type, including a list, record or callback used as a label or placeholder, an action block whose parameter count differs from its expected callback type (including a lifecycle hook that declares parameters), a forwarded callback prop whose signature does not match, or a non-callback value passed to a callback prop |
| `field.initializer` | A `prop` or `state` with neither type nor initializer, a `state` or `context` without a default expression whose type has no default, or a `derived` without an initializer |
| `prop.missing` | A component invocation omitting a `prop` that has neither an initializer nor a type default (once per missing prop) |
| `record.field` | A missing required field or an unknown field in a record construction or `with`, or a `.name` that is not a field of the value |
| `call.unknown` | A method that the type of the value does not have, or a call statement naming a defined non-callback (a non-callback field including an `inject` field, a parameter, a loop variable or a record) |
| `call.arity` | A list method or callback invocation called with the wrong number of arguments |
| `reactive.cycle` | Derived fields that depend on each other (one diagnostic per field) |
| `component.cycle` | Components that transitively invoke themselves through lexical call edges, branches, loop bodies and slot content included (once per component on the cycle) |
| `number.division_by_zero` | Division by the literal `0` or `0.0`, optionally negated, in a numeric expression |
| `view.missing` | A component without a `view` block |
| `view.empty` | A present, well-formed combined `view` with no root element |
| `element.unknown` | A node name that is neither a built-in element (`Column`, `Row`, `Text`, `Button`) nor a visible component |
| `element.arity` | The wrong number of positional arguments on an element, a positional argument on a component invocation or in a record construction or `with`, or a named argument in a list method call or callback invocation |
| `element.children` | Children on `Text` or `Button`, or default content on a component invocation whose callee has no default `slot` outlet |
| `slot.unknown` | A `slot(name) { ... }` provider for a name the called component has no outlet for |
| `slot.duplicate` | Two outlets for the same slot name (default included) in one component, or two providers for the same slot name in one call |
| `slot.context` | A `slot(name) { ... }` provider anywhere other than directly inside a component invocation's child block (including inside an `if` or `for` within a child block), or a `slot` / `slot(name)` outlet inside a `for` body |
| `argument.duplicate` | A named argument given twice, on an element, component invocation, or in a record construction or `with` |
| `argument.unsupported` | A named argument that a known element does not accept, or a name that is not a `prop` of the called component (including `state` and `derived` fields) |
| `argument.unknown` | An argument name that no element uses, on an unknown element |
| `argument.enum` | An `align` or `weight` value that is not an allowed name |
| `action.context` | An action block (with or without parameters) outside `on_click`, callback `prop` arguments and lifecycle hooks (`on_mount`, `on_unmount`), an `on_click` value that is neither an action block nor a forwarded callback `prop`, an `action` type that is not the whole type of a `prop` (including on a `context`), an initializer on a callback `prop`, or a callback used as a value or called in expression position |
| `action.immutable` | An assignment to a `prop` (including a callback `prop`), a `derived` field, an `inject` field, an action block parameter or a loop variable |
| `internal.lowering` | An internal compiler error that should not occur; report it |
| `io.entry` | JSON output only: the entry file cannot be read, is over 1 MiB, or is not UTF-8 |
| `snapshot.component` | The entry file has no component (`snapshot`) |
| `snapshot.node` | A valid `--node` path that names no node (`snapshot`); a malformed path is a usage error |
| `snapshot.frame` | Evaluation, layout or a frame budget failed while building the snapshot frame |

### Messages from `run` and `dev`

- **Fatal errors in `weft run`** print one line `runtime error: ...` and exit 1. They cover window, GPU and text-engine startup failures, field initializers, record field defaults and context defaults that fail before a window opens (for example `runtime error: integer division by zero` or ``runtime error: default of context `theme` failed: integer division by zero``), a root `prop` that has neither an initializer nor a default (``runtime error: root component `App` requires prop `todo` ``), a failing first frame (`initial frame evaluation failed: ...`), and presentation errors at any time (`render error: ...`).
- **Later frames.** After a frame has been submitted, a failed frame preparation (a duplicate key included) prints `frame evaluation error: ...` to stderr while keeping the last submitted frame and its committed hit map interactive. While a DPI change has not yet been committed by a rendered frame, clicks are suspended.
- **Actions and hooks.** A failed click action or lifecycle hook prints `action error: ...` while keeping earlier assignments in the block; when a hook fails, the remaining hooks of the submission still run.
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
| Types | Nesting of lists and records inside one another | 32 levels |
| Values | Elements in one list | 65,536 |
| Values | List elements and record fields in one value, counted at every nesting level | 65,536 |
| Values | List elements and record fields that one program generation retains, in its instances and its stored record and context defaults together | 1,048,576 |
| Strings | Single evaluated plain literal or constructed template | 1 MiB of UTF-8 |
| Strings | Retained strings per component instance, including strings inside lists and records | 4 MiB |
| Strings | Retained strings across all instances and stored record and context defaults of one program generation together | 16 MiB |
| Instances | Live component instances per program generation (root, detached and provisional instances included) | 10,000 |
| Instances | Component instance nesting depth (root at depth 1) | 256 |
| Actions | Callback invocation depth | 64 |
| Actions | Callback invocations per outer action or hook | 65,536 |
| Frame | Loop iterations per frame preparation, including iterations that render nothing | 100,000 |
| Frame | Rendered built-in elements per frame | 20,000 |
| Frame | Rendered built-in element nesting depth (root elements at depth 1) | 256 |
| Frame | Label text per frame | 512 KiB |

Retained string, list and record allocations—including values held by `for` keys, component loop bindings and the loop bindings held by the hit map—are charged once, when an instance first retains them or the generation stores them as record or context defaults, shared across later retentions at no extra cost, and released when no retained value refers to them any more. String bytes count toward that instance's budget and the generation's total; list elements and record fields count only toward the generation's total. During frame preparation, newly staged retentions are charged alongside the last submitted frame (with shared allocations charged once); an abandoned preparation releases the charges that only its staged state held, and a submission releases charges held only by the replaced frame. Memos are not staged: a surviving memo that computed from a staged binding keeps its value and charge until it recomputes or its instance is disposed. Record and context defaults are stored once per generation and count only toward the generation's totals. Dropping the generation releases its references to them, and each charge is released when the last retained reference to the allocation is dropped. Full budgets, enforcement locations and threat-model assumptions are listed in [Resource Budgets](threat-model.md#5-resource-budgets).

## 13. Not Yet Implemented

- **Planned in M3b**: `option<T>` values, host events, `TextInput`, `ScrollView`, focus and keyboard activation, theme tokens, and flex grow/shrink with width-aware text measurement.
- **Not scheduled**: block comments, exponent and leading-dot float literals, a string `+` operator, and an escape for literal `{name}`.
- **Known gaps** (current behavior, not intended features):
  - repeated `view` blocks inside a component are accepted and their root elements are concatenated;
  - `\{` does not prevent template interpolation;
  - a computed zero divisor fails only during evaluation, while a folded zero in a dimension argument is a check-time `style.value` error.
