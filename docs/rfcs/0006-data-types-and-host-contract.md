# RFC 0006: Records, lists, callbacks and the host contract

- **Status**: Implemented for M3a (records, lists, callbacks, root-prop defaults); option values and host events are planned for M3b
- **Author(s)**: Weft contributors
- **Created**: 2026-12-03
- **Target Milestone**: M3a (records, lists, callbacks); M3b (option values, host bridge)

## 1. Problem

`.wf` values are `int`, `float`, `string` and `bool`. Keyed `for` needs lists, list items need named fields, and composed components need a way to report events to their caller. A Rust host will also have to pass data in and receive events, so the mapping between `.wf` and Rust values must be fixed before M3b builds the asynchronous bridge. This RFC defines the type syntax, records, lists, callback types and the host contract. [RFC 0007](0007-components-and-control-flow.md) uses them for components and control flow.

## 2. Proposed Semantics

### Type syntax

```ebnf
type  = "action" [ "(" [ type { "," type } [ "," ] ] ")" ]
      | name [ "<" type ">" ] ;
field = ( "prop" | "state" | "derived" ) name [ ":" type ] [ "=" expression ] ;
```

The `field` production of the language reference changes only its annotation, from a name to a `type`.

| Type | Meaning | Default value |
| --- | --- | --- |
| `int`, `float`, `string`, `bool` | unchanged | `0`, `0.0`, `""`, `false` |
| `list<T>` | immutable ordered sequence of `T` | `[]` |
| a record name | a value of a declared record type | the record built from its field defaults, if every field declares one; otherwise none |
| `action`, `action(T, ...)` | a callback taking the listed parameters | a callback that does nothing |
| `option<T>` | planned for M3b; reports `type.unknown` in M3a | `none` |

- **Names.** The type names `int`, `float`, `string`, `bool`, `list`, `option` and `action` are not reserved words. A record cannot use one of these names (`name.duplicate`). Any other unknown type name, and a missing or extra `<...>` argument, produce `type.unknown`.
- **Action types.** An `action` type is valid only as the whole type of a `prop`. Anywhere else it produces `action.context`: as the type of a `state`, `derived` or context, as a record field type, as a list element type, and as a parameter type of another `action` type.
- **Tokens.** `list<list<int>>` ends with two `>` tokens, because [RFC 0004](0004-expression-operators.md) has no `>>` token. When the `>` that closes a type argument is the first character of a `>=` token, as in `state xs: list<int>= []`, the parser splits that token into `>` and `=`.
- **Nesting.** Each type argument counts toward the parser's nesting limit like a parenthesis. The parser checks the limit before it descends, so `list<list<...>>` beyond the limit reports `syntax.depth` without native recursion past the clamped limit.
- **Defaults.** The default value applies to an annotated `prop` or `state` without an initializer, and to a `prop` that a caller does not pass (RFC 0007). A `state` whose type has no default and that has no initializer produces `field.initializer`. Omitted record fields follow the record rules below, not this table.

### Expressions

```ebnf
unary     = { "-" | "!" } postfix ;
postfix   = primary { "." name [ call_args ] } ;
primary   = literal | name [ call_args ] | list | "(" expression ")" | action ;
literal   = integer | float | boolean | string ;
call_args = "(" [ call_arg { "," call_arg } [ "," ] ] ")" ;
call_arg  = [ name ":" ] expression ;
list      = "[" [ expression { "," expression } [ "," ] ] "]" ;
```

- **Precedence.** Field access and method calls bind tighter than prefix operators: `-p.x` is `-(p.x)`. Each `.name` or `.name(...)` step adds one level to the expression height, so long postfix chains report `syntax.depth` like long operator chains.
- **Nesting.** List literals and argument lists count toward the parser's nesting limit like parentheses, checked before the parser descends.
- **Calls in expressions.** In expression position, `Name(...)` must name a record. A callback there produces `action.context`, because invoking a callback is a statement. Any other name produces `name.undefined`.
- **Argument forms.** Record constructions and `with` take named arguments only. List methods take positional arguments only. The other form produces `element.arity`.

### Records

```ebnf
record       = [ "pub" ] "record" name "{" { record_field [ "," ] } "}" ;
record_field = name ":" type [ "=" expression ] ;
```

- **Declaration.**
  - A record is a file-level declaration. `record` and `pub record` follow the same declaration-boundary rules as `style`.
  - Field names are unique within a record (`name.duplicate`).
  - Field types may be scalars, lists or other records.
- **Field defaults.**
  - A field with `= expression` may be omitted at construction. A field without one is required.
  - A default is a constant expression. It may contain literals, operators, list literals, record constructions, field reads and method calls, but it cannot name a field, a loop name, a context or a parameter (`name.undefined`). A method call that fails, such as `[1].remove_at(5)`, is a failing default.
  - The engine evaluates every field default once per program generation, before it creates any instance, including the defaults of records that are never used. Each default is evaluated after the defaults of the records it constructs, so no default is evaluated inside another. A construction that omits a field uses the stored value.
  - An evaluation error in a default, such as a computed division by zero, the list length limit or a retained-value budget, fails the generation like an error in a root `state` initializer: `run`, `dev` and `snapshot` fail before the first frame, and a reload fails and keeps the current generation.
  - Stored defaults belong to the generation and are charged to its retained-value budgets when they are evaluated (RFC 0007 **Limits**). An instance that retains a value built from them shares their allocations at no cost.
- **Recursion.**
  - A record type that contains itself through any chain of field types and list element types produces `type.recursive`, once for each record in the cycle. Values are therefore finite trees whose depth is bounded by the declared types.
  - A record `R` also depends on every record `S` that a field default of `R` constructs, even when that construction passes every field. A cycle of these dependencies, such as `record R { b: bool = R() == R() }`, produces `type.recursive` once for each record in the cycle, at the default that constructs the next record.
  - Both checks apply to records that are never used.
- **Namespace.** In one file, components, records, styles and contexts share a single namespace, imported names included. A name declared or imported twice produces `name.duplicate`, except that two styles keep producing `style.duplicate`.
- **Import.** `pub record` makes a record importable in the same import list as styles (`import "./model.wf" { Todo }`). The rules for privacy, missing exports, duplicate bindings and non-re-export are those of [RFC 0002](0002-wf-style-and-modules.md).
- **Construction.**
  - `Todo(id: 1, title: "Milk")` constructs a record with named arguments, in any order. Fields with defaults may be omitted.
  - A missing required field, or an unknown field, produces `record.field`. A repeated field produces `argument.duplicate`.
  - Each argument is checked with its field type as the expected type (see Lists).
- **Access and update.**
  - `todo.title` reads a field, and an unknown field produces `record.field`.
  - `todo.with(done: true)` returns a copy with the named fields replaced. It follows the construction rules, except that every field is optional.
- **Equality.** `==` and `!=` compare two records of the same record type field by field, and two lists of the same list type element by element, with the scalar rules of RFC 0004. Operands of different record or list types, including `list<int>` and `list<float>`, produce `type.mismatch`. Records and lists are not ordered.

### Lists

- **Element type.** Without an expected type, the element type of a list literal is the common type of its elements. A mix of `int` and `float` becomes `float`, and any other mix produces `type.mismatch`. An empty `[]`, also when nested as in `[[]]`, produces `type.inference`.
- **Expected types.** In a position whose expected type is `list<T>`, each element of a list literal is checked with `T` as its expected type, so nested literals and record constructions are checked the same way. An `int` element in a `list<float>` converts after it is evaluated: `[7 / 2]` as a `list<float>` is `[3.0]`. These positions have an expected type:
  - the initializer of an annotated field, and the value of an assignment to a field;
  - a record construction or `with` argument, a `prop` argument and a callback argument;
  - a list method argument, such as the `x` of `xs.append(x)`;
  - a `provide` expression (RFC 0007);
  - a list literal operand of `==` or `!=` whose other operand is not a list literal: the other operand's type is the expected type, on either side.

  When both operands of `==` or `!=` are list literals, each is typed without an expected type and the two types must be equal, so `[1] == [1.0]` produces `type.mismatch` in either order. With `xs: list<int>`, `xs == []` and `[] == xs` are both valid.
- **Invariance.** List types are invariant. A `list<int>` value is never converted to `list<float>`; only the elements of a literal convert.
- **Methods.**

| Method | Result |
| --- | --- |
| `xs.len()` | `int`, the number of elements |
| `xs.append(x)` | a new list with `x` added at the end |
| `xs.remove_at(i)` | a new list without the element at index `i` |
| `xs.set_at(i, x)` | a new list with the element at index `i` replaced |

- **Indexes.** Indexes are zero-based `int`s. An index outside `0..len` is an evaluation error.
- **Calls.** An unknown method produces `call.unknown`. A wrong number of arguments produces `call.arity`.
- **Iteration.** Lists are iterated with `for` (RFC 0007). There is no index operator, `map` or `filter` in M3a.

### Display

Labels and string templates accept `int`, `float`, `string` and `bool` values only. A list, record or action used as a label or placeholder produces `type.mismatch`. This narrows the M2.5 rule "labels may have any type", which only ever had scalar types.

### Callbacks

```ebnf
action    = [ "|" [ name { "," name } [ "," ] ] "|" | "||" ] "{" { statement [ "," ] } "}" ;
statement = name "=" expression
          | name call_args ;
```

- **Declaring.** A component declares a callback as a `prop` of an `action` type, such as `prop on_select: action(int)`. A callback prop has no initializer: any initializer there, an action block included, produces `action.context`. A callback prop that the caller does not pass does nothing when it is invoked.
- **Passing.** A caller passes an action block as the argument of a callback prop (RFC 0007). The block's parameter count must match the declared type, and `on_click`, `on_mount` and `on_unmount` take blocks without parameters; a mismatch produces `type.mismatch`.
  - The parameters are written between `|...|`. `||` and an omitted parameter list both mean no parameters. The parameter types come from the prop's type.
  - Parameters are read-only local names. Assigning to one produces `action.immutable`.
  - A parameter must not repeat a field name or another parameter (`name.duplicate`).
- **Forwarding.** A callback prop can be passed on unchanged as the argument of a callback prop of the identical type, or as `on_click` when it has no parameters: `Button("OK", on_click: on_confirm)`. A forwarded callback keeps the context of the component that wrote its block.
- **Invoking.**
  - A statement `on_select(item.id)` inside an action block invokes a callback with positional arguments; a named argument produces `element.arity`. Each argument is checked with the parameter type as its expected type, and `int` converts to `float`.
  - A wrong argument count produces `call.arity`. Invoking a name that is defined but is not a callback produces `call.unknown`, and an undefined name produces `name.undefined`.
- **Restrictions.** Action values cannot be stored or computed with. Besides the type rules above, an action block anywhere other than an `on_click` argument, a callback-prop argument or an `on_mount` or `on_unmount` hook (RFC 0007), and a callback used as an operand, produce `action.context`.
- **Execution.**
  - An invoked callback runs its statements in the context where its block was written, assigning that component instance's `state` fields. The invocation is part of the same reactive batch as the calling action.
  - An invocation first checks the two limits below, then evaluates its arguments from left to right in the invoking block's context, and then runs the callee's block. An omitted or unbound callback still evaluates its arguments, so an argument that fails stops the outer action there too.
  - Statements run in order, as in M2.5. The first failing statement stops the whole outer action, and earlier assignments stay committed.
  - A component writes callback blocks only for the components it renders, so every invoked block belongs to an ancestor of the invoking instance, and the invocation depth is bounded by the instance tree. A depth over 64 is an evaluation error nonetheless.
  - A block can invoke a callback more than once, so nested invocations can multiply. One outer action or hook therefore invokes at most 65,536 callbacks in total, nested invocations included. An invocation beyond that is an evaluation error, checked before it starts, and stops the outer action like any failing statement.

### Host contract

These rules fix the boundary for the M3b host bridge.

- **Root props.** A Rust host supplies the root component's props.
  - `weft run`, `weft dev` and `weft snapshot` supply none, so every root prop takes its initializer or its type's default.
  - A root prop with neither, such as a prop of a record type without defaults, makes these commands fail before the first frame. The error names the prop: ``root component `App` requires prop `todo` ``.
- **Value mapping.** `int` maps to `i64`, `float` to finite `f64`, `string` to UTF-8 text charged to the string budgets, and `bool` to `bool`. Lists map to sequences, and records to name-indexed field maps checked against the declared record type.
- **Events.** A root `action` prop is a host event.
  - The host binds root callback props when it creates the root instance. An unbound root callback does nothing when invoked, like an omitted callback prop, and queues no event.
  - Each successful invocation of a bound root callback queues an event with the prop's name and its argument values. The host receives the queue in invocation order once, after the outer action's batch completes.
  - Invocations that precede a failing statement are delivered too, like the assignments before it.
- **Threading.** Host writes and event handling happen on the UI thread between frames. The asynchronous channels, task states and cancellation of the M3b host bridge build on this contract.
- **M3a scope.** M3a implements root-prop defaults and the error above. It does not implement a public embedding API or host events, so every root callback is unbound.

### Option values (planned, M3b)

`option<T>`, with `none`, `some(x)` and a pattern-binding `if` form, is reserved for M3b with the host bridge. M3a reports `type.unknown` for `option`.

### Limits

| Limit | Value | When exceeded |
| --- | --- | --- |
| List length | 65,536 elements | evaluation error |
| Size of one value: list elements and record fields at every nesting level | 65,536 | evaluation error; a list literal is checked element by element, a record construction, record default or `.with` after its fields are evaluated |
| Type nesting: lists and records inside one another | 32 levels | `type.depth`, at the first annotation, record declaration or expression whose type would exceed it |
| Callback invocation depth | 64 | evaluation error |
| Callback invocations per outer action or hook | 65,536 | evaluation error, checked before the invocation |
| Strings, lists and records retained by instances and stored defaults | the retained-value budgets of RFC 0007 | evaluation error |

The type nesting limit applies to every resolved type, including types inferred from initializers: a chain such as `state a = [0]`, `state b = [a]` reports `type.depth` at the first expression whose type would exceed 32 levels. That expression's type is unknown afterwards, so no further diagnostics cascade from it.

Equality, migration and dropping of a value never recurse deeper than the type nesting limit.

## 3. Alternatives Considered

- **Struct literals with braces.** `Todo { id: 1 }` mirrors Rust, but the brace would be ambiguous after `if` and `for` heads, as it is in Rust. Constructor syntax also matches element calls.
- **Higher-order list functions.** `map` and `filter` need lambdas that return values and local type inference. Index-based `append`, `remove_at` and `set_at` with `for` indexes cover editing lists in M3a. Lambdas can follow later.
- **First-class action values.** Storing callbacks in state or lists would let them escape their instance and outlive it. Restricting them to `prop` types keeps every callback tied to a live ancestor.
- **Callback defaults.** A callback prop with a default block would run a block written by the instance itself, which breaks the ancestor rule. A no-op default covers optional callbacks.
- **Structural records.** Anonymous record types avoid declarations, but make diagnostics and hot-reload identity harder to read. Records are nominal, like components.
- **Covariant lists.** Converting `list<int>` values to `list<float>` would copy whole lists implicitly. Converting only literal elements keeps every conversion visible in the source.

## 4. Compatibility & Migration Impact

Valid M2.5 files keep their meaning, with these exceptions:
- a file that declares a style and a component with the same name, or imports a style with the name of a local component, now produces `name.duplicate`;
- `[`, `]` and `|` used to be `syntax.character` and are now tokens.

The IR, `weft ir` output, the engine's value type and hot-reload identity gain record and list types. A `state` migrates only when its old and new types are identical. A record type is identical when its defining file, name, field names, field order and field types all match. JSON schema version 1 is unchanged. MSRV is unchanged.

## 5. Acceptance Tests

Each test belongs to the first work package of the M3a plan that can exercise it.

- **WP3, parser.** Every new production, including trailing commas and errors in each: type arguments with the `>=` split, records, list literals, postfix chains with the depth limit, and `|...|` and `||` parameter lists. Type arguments, list literals and argument lists nested beyond the limit report `syntax.depth` without native recursion past the clamped limit.
- **WP3, compiler.**
  - Each diagnostic introduced or extended here, accepted and rejected: `record.field`, `type.recursive` for types and for defaults, `type.inference` including `[[]]`, `type.depth` for annotations, record declarations and inferred field types, `call.unknown`, `call.arity`, `action.context` in every listed position except contexts, and `option` as `type.unknown`.
  - Expected types in annotated initializers, assignments, record construction and `with` arguments, list method arguments, callback arguments, and `==` and `!=` operands in both operand orders. These include `[7 / 2]` as `[3.0]`, `[1] == [1.0]` as `type.mismatch`, `xs == []`, and list invariance in assignment and equality.
  - Constant defaults, a required record field, record import and privacy, and the narrowed label rule.
- **WP3, engine.**
  - Construction, access and `with`; structural equality; every list method, including the index errors, the length limit and the value size limit.
  - Defaults evaluated once per generation. A chain of 40 records, each with a default that compares two constructions of the previous record, starts without evaluating any default twice. A failing default, even in an unused record, fails `snapshot` before the first frame.
  - Strings in lists and records charged to the budgets of one instance.
  - Callback statements type-checked, lowered and dispatched, including a no-op default and an unbound root callback.
- **WP3, CLI.** `weft ir` for each new form. A root prop of a record type without defaults fails `run`, `dev` and `snapshot` with the named error.
- **WP3, hot reload.** A list or record state survives an unrelated edit and resets when its record type changes. A reload whose new default fails keeps the current generation.
- **WP4.** A callback that assigns the caller's state within one batch, a forwarded callback, a failure inside a callback, and `prop` arguments as expected-type positions. A chain of components whose callbacks each invoke the parent's callback twice stops at the invocation budget, and the writes made before it stay committed.
- **WP5.** Callbacks that capture loop bindings.
- **WP6.** `action.context` for a context of an `action` type, `provide` as an expected-type position, and hooks as action positions: a valid hook, and a hook with parameters as `type.mismatch`.
- **M3b.** Host events and option values. Two bound root callbacks of the same type, invoked in one action before a failing statement, deliver both events in order, each with its prop name.
