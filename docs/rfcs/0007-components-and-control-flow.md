# RFC 0007: Components, slots, control flow, context and lifecycle

- **Status**: Implemented
- **Author(s)**: Weft contributors
- **Created**: 2026-12-03
- **Target Milestone**: M3a

## 1. Problem

A `.wf` program runs exactly one component, and its view is a fixed tree of four built-in elements. Real applications need:

- components that use other components and pass them data;
- caller-supplied content;
- conditional and repeated content;
- values shared down a subtree;
- hooks when content appears and disappears.

Once instances can be created and destroyed while the program runs, the engine also needs a precise notion of instance identity:

- within one program, which instance survives a frame;
- across hot reloads, which state migrates. [RFC 0003](0003-hot-reload-state-identity.md) identifies a `state` field by the canonical entry path, the component name, the field name, its kind and its resolved type, which cannot tell two instances of one component apart.

This RFC defines the syntax and semantics. It builds on [RFC 0004](0004-expression-operators.md) for conditions, [RFC 0005](0005-reactive-scopes.md) for instance lifetimes and [RFC 0006](0006-data-types-and-host-contract.md) for lists, records and callbacks.

## 2. Proposed Semantics

### Grammar

```ebnf
file      = { import | style | record | context | component } ;
context   = [ "pub" ] "context" name ":" type [ "=" expression ] ;
component = [ "pub" ] "component" name "{" { member } "}" ;
member    = field | view | provide | inject | hook ;
provide   = "provide" name "=" expression ;
inject    = "inject" name ;
hook      = ( "on_mount" | "on_unmount" ) action ;
view      = "view" "{" { node } "}" ;
node      = slot_node | if_node | for_node | element ;
element   = name [ "(" [ argument { "," argument } [ "," ] ] ")" ]
            { "." name style_args }
            [ "{" { node } "}" ] ;
if_node   = "if" expression "{" { node } "}"
            [ "else" ( if_node | "{" { node } "}" ) ] ;
for_node  = "for" name [ "," name ] "in" expression [ "key" expression ] "{" { node } "}" ;
slot_node = "slot" [ "(" name ")" [ "{" { node } "}" ] ] ;
```

- **Reserved words.** `if`, `else`, `for` and `in` become reserved words. `key`, `provide`, `inject`, `on_mount` and `on_unmount` are recognized only where these productions expect them, so they remain usable as field names.
- **`slot`.** In node position, the identifier `slot` always starts a `slot_node` and never an element: bare `slot` is an outlet, and `slot(name) { ... }` provides content. Like a built-in element name, `slot` cannot name a component (`name.duplicate`). Elsewhere, for example as a field name, `slot` is an ordinary identifier.
- **File-level declarations.** `context` and `pub context` follow the declaration-boundary rules of `style`.
- **Nesting.** Control-flow nodes and slot nodes count toward the parser's nesting limit like elements.

### Component invocation

- **Name resolution.** A node `Name(...)` whose name is not a built-in element resolves to a component declared in the same file, or to a `pub component` imported in the same way as a style. Anything else produces `element.unknown`, as today. A component is identified by its defining file and its name.
  - A component named after a built-in element or `slot` produces `name.duplicate`.
  - Components share one namespace per file with records, styles and contexts, imported names included (RFC 0006).
- **Arguments** are named and set the callee's `prop` fields.

| Error | Diagnostic |
| --- | --- |
| a positional argument | `element.arity` |
| a name that is not a `prop` of the callee | `argument.unsupported` |
| a repeated argument | `argument.duplicate` |
| a type mismatch | `type.mismatch`; the prop type is the expected type, so `int` converts to `float` |
| a prop that is not passed and has neither an initializer nor a type default, such as a record without defaults | `prop.missing` |
| a modifier on an invocation | `style.target` |

- **Callback props.** A callback prop takes an action block or a forwarded callback (RFC 0006). An action block passed to a callback prop runs in the caller's context.
- **One runtime.** All instances of one generation share one `Runtime`, each in its own scope (RFC 0005).
- **Reactive props.** A passed argument becomes a memo in the callee's scope that evaluates the argument in the caller's context, including the caller's loop bindings.
  - Reads of props, derived fields and injected fields observe every write made earlier in the same batch, before any frame is prepared. So in a callee with `prop n: int` and `prop bump: action`, the action `{ bump(), seen = n }` stores the value that `bump` just produced.
  - A prop that is not passed takes its initializer or its type's default, as in M2.5.
  - When an instance is created, its `state` initializers and the initializers of its omitted props run once, in declaration order. They may read props, as today.
- **Fragments.** A component's view roots are inserted at the call site in order. A component never adds a layout node of its own.
- **Cycles.** An invocation edge goes from the component whose source contains a call to the called component. This includes calls written in slot content that the component passes to another component.
  - So `Panel { Panel { Text("x") } }` written in `App` gives two edges from `App` to `Panel`, and no cycle.
  - A component that can reach itself through these edges, in any branch, loop or slot content, produces `component.cycle`, once for each component in the cycle, at its declaration. Recursive components are not supported in M3a.
  - A cycle across files also implies an import cycle, which keeps producing `module.cycle`. A component imported across the back edge of that import cycle stays unresolved and produces no further diagnostic, and a call to it adds no call edge, so `component.cycle` reports only the cycles that resolved calls form. Records and contexts imported across a back edge also stay unresolved and silent, and a public style there resolves to an empty placeholder.
- **Root component.** The runnable component is still the first component declared in the entry file. Its props follow the host contract of RFC 0006.

### Slots

- **Outlets.** In a component's view, `slot` marks where the caller's default content renders, and `slot(name)` where its content for `name` renders.
  - Each slot name, the default included, may have at most one outlet in a component's view (`slot.duplicate`).
  - An outlet inside a `for` body produces `slot.context`.
  - An outlet whose content the caller did not provide renders nothing.
- **Content.** In an invocation's child block:
  - nodes other than `slot(name) { ... }` form the default content;
  - `slot(name) { ... }` provides the content for `name`.
- **Content errors.**

| Error | Diagnostic |
| --- | --- |
| default content for a callee without a default outlet | `element.children` |
| content for a name the callee has no outlet for | `slot.unknown` |
| two providers for one name | `slot.duplicate` |
| a provider anywhere other than directly inside an invocation's child block | `slot.context` |
| `slot { ... }` | `syntax.expected` |

- **Scope.** Slot content is lexically scoped: its names resolve in the caller, and its actions assign the caller's state. It renders at the outlet, inside the callee's layout. An instance that the content creates has the outlet's instance as its rendering parent.
  - For example, a caller whose injected `theme` is `"light"` writes `Panel { Text(theme) Consumer() }`, where `Panel` provides `theme = "dark"` and `Consumer` declares `inject theme`.
  - The `Text` shows the caller's `"light"`. The `Consumer` instance finds `Panel` among its rendering ancestors and gets `"dark"`.
  - Forwarded content renders at the outlet that renders the forwarding outlet. If `App` passes `Consumer()` to `A`, and `A`'s view is `B { slot }`, then `A`'s outlet is content that `B`'s outlet renders. So `Consumer`'s rendering parent is `B`, and its rendering ancestors are `B`, `A` and `App`.
- **Forwarding.** A component forwards content by placing an outlet inside the content it gives another component. For example, `Panel { slot }` forwards the default content, and `Panel { slot(footer) { slot(footer) } }` forwards `footer`. Content renders at most once.

### Control flow

- **Conditions.** `if cond { ... } else if cond { ... } else { ... }` renders the nodes of the first branch whose condition is `true`. A condition must be `bool` (`type.mismatch`).
- **Loops.** `for item, index in list key expr { ... }` renders its body once per element of a list value, in list order.
  - `item` is the element and the optional `index` is its zero-based `int` position.
  - Both are read-only names in the body. Assigning to one produces `action.immutable`.
  - A loop name that repeats the other loop name of the same `for`, a field, an injected name, a callback parameter or an enclosing loop name produces `name.duplicate`.
  - The list expression must have a `list` type (`type.mismatch`).
- **Keys.**
  - The `key` expression may read the item, fields and enclosing loop names, and must be `int` or `string` (`type.mismatch`). The keys of one `for` node therefore share one type, and the mixed `int`/`float` equality of RFC 0004 never applies to them.
  - Without `key`, an element's index is its key.
  - Two elements with the same key in one evaluation make the frame fail with ``duplicate key `K` in `for` ``.
- **Rendering.** Control-flow nodes add no layout node. Their output is spliced among their siblings in order.
- **Evaluation.** Conditions, lists and keys are evaluated each time a frame is prepared, from current state.

### Instance identity

- **Instances.** Every rendered invocation of a component is an instance with its own `prop`, `state` and `derived` fields. The root instance is identified by the canonical entry path and the root component's name.
- **Sites.** Each other instance is identified by its rendering parent's identity, its site and its keys.
  - The *site* is the call's lexical owner component and the called component, each identified by defining file and name, plus an ordinal. The ordinal is the position of the call among the owner's calls to that component, in source order, across branches, loop bodies and slot content.
  - The *keys* are the key values of the `for` nodes that enclose the call within its lexical owner's view, outermost first.
  - For slot content, the rendering parent is the instance whose outlet renders the content, as defined under Slots; for forwarded content, that is the outlet at the end of the chain.
- **Within a program.**
  - An instance survives frame preparation while its identity is still rendered: its branch stays selected, its key stays present and its parent survives.
  - A surviving instance keeps its state. When an element's key is unchanged but its value changed, the loop names update, and so do the props that read them.
  - A new identity creates an instance; its props are bound and its fields initialize in the M2.5 order.
  - An identity that disappears detaches its instance.
- **Detached instances.**
  - A detached instance stays alive and keeps handling input from the last submitted frame until a frame without it is submitted. Then it unmounts and its reactive scope is disposed.
  - If its identity is rendered again before that submission, it is reattached with its state.
  - An instance created and removed without ever being submitted is disposed without hooks.
- **Hot reload.**
  - A `state` field migrates when the instance identity, field name, `state` kind and resolved type all match. Type identity follows RFC 0006. Everything else follows RFC 0003: fresh handles, a single commit at frame submission and rollback on error.
  - The candidate starts from the latest live state. It migrates a parent's state before it evaluates the parent's view, so the conditions, lists and keys that decide which child identities exist read migrated state.
  - Identities are positional among the calls to one component, so inserting a call to `C` before existing calls to `C` in the same owner shifts their ordinals. A new instance takes over the state of the old instance with the same identity, rendering parent and keys included:
    - When the shifted calls share their rendering parent and their enclosing loops, the inserted call takes over the state of the first old call, each later call the state of the call before it, and only the last call starts fresh.
    - Otherwise identities can stop matching. Inserting `C()` before `for k in [1, 2] key k { C() }` gives the inserted call the loop call's old ordinal without keys, and the loop's calls a new ordinal, so all three start fresh.
    - Hooks follow identities: only the identities that start fresh mount.
  - Calls to other components keep their identities.
  - A called name that resolves to a different file after the edit, such as an import rebound from `a.wf` to `b.wf`, changes the site, so those instances start fresh.

### Frame preparation and input

- **Staged preparation.** Preparing a frame reconciles the instance tree provisionally: identities that appear get provisional instances, surviving instances get their new loop bindings, and identities that disappear are marked for detaching.
- **Commit.** Only a successful submission publishes the result. The instance membership, the loop bindings, the targets of actions and the hit map change together.
- **Abandoned preparation.** A preparation can fail, for example with a duplicate key, or its frame can go unsubmitted. Then its provisional instances are disposed without hooks, surviving instances keep the bindings of the last submitted frame, and the last submitted frame keeps handling input. Writes made by earlier actions stay committed.
- **Actions.** A button's action keeps its lexical owner and the loop bindings displayed by the submitted frame, and reads current state when it runs.
- **Presses.** A press records the button occurrence it hit: the generation, the owning instance, the button's lexical site and the keys of its enclosing loops. The release runs the action only if it hits the same occurrence in the frame that is current at release. In a loop whose keys identify its items, a list reordered between press and release therefore never runs another item's action. A loop without `key` uses indexes as keys, so there the release runs the action of the item now at the pressed index.

### Context

- **Declaring.** `context name: type = default` declares a context at file level. `pub context` exports it through imports like a style.
  - The default is a constant expression under the rules for record field defaults in RFC 0006. Like those defaults, it is evaluated once per program generation, before any instance is created, and charged to the generation (**Limits**); an injection that finds no provider reads the stored value.
  - The default may be omitted only when the type has a default (`field.initializer`).
  - A context of an `action` type produces `action.context`.
- **Providing.** `provide name = expr` in a component provides a value to the instances rendered below it.
  - The expression is reactive and is checked with the context type as the expected type.
  - Providing the same context twice in one component produces `name.duplicate`.
- **Injecting.** `inject name` declares a read-only field with the context's name and type. Assigning to it produces `action.immutable`, and the field name must be unique (`name.duplicate`).
  - Its value comes from the nearest ancestor instance in the rendering tree that provides the context, not counting the instance itself. If there is none, it is the default.
  - It updates when that provider's value changes.
- **Resolution.** Contexts are identified by their declaration, so two files that each declare `theme` declare different contexts. An undefined context produces `name.undefined`.

### Lifecycle

- **Declaring hooks.** `on_mount { ... }` and `on_unmount { ... }` declare at most one hook of each kind per component (`name.duplicate`). They are action blocks without parameters, and a parameter list produces `type.mismatch` (RFC 0006). They assign the instance's `state` fields and may invoke its callbacks.
- **Membership.** An instance is mounted while it belongs to the instance tree of the last submitted frame, whether or not it renders any element.
  - `on_mount` runs after the first submitted frame whose tree contains the instance.
  - `on_unmount` runs after the first submitted frame whose tree no longer contains it, before its scope is disposed.
- **Order.** After one submission, unmount hooks run first, in the order of the previous submitted tree. Mount hooks follow, in the order of the new tree. In both, children run before parents and siblings run in rendered order.
- **Lifetimes.** Instances removed by one submission stay alive until every unmount hook of that submission has run, so an unmount hook may invoke a callback of a removed parent. Then their scopes are disposed.
- **Batches and errors.** Each hook is its own reactive batch. A failing hook prints `action error: ...` and the remaining hooks still run.
- **Redraw.** If any hook wrote state, including writes made before a failing statement, the engine prepares a new frame without waiting for input. So a child whose view is `if shown { Text("ready") }` and whose `on_mount` sets `shown = true` appears without further input.
- **Hot reload.** Instances whose identity survives a reload run no hook. Identities added by the edit mount after the candidate commits. Identities removed by the edit are dropped without `on_unmount`.
- **Snapshots.** `weft snapshot` prepares one frame and runs no hook.

### Debug output

- **`weft snapshot` paths.** Paths such as `view[0].3.2` index the rendered element tree. Components, `if`, `for` and slots add no path step.
- **Source identity.** Every prepared element carries its source identity: the file and component of its lexical owner, and its node in that component's view.
  - `weft snapshot --node PATH` resolves `PATH` once, in the prepared frame. It reports the element's file and span, and the winning writer of each style property, from that source identity.
  - A path that the prepared frame does not contain produces `snapshot.node`. If no frame can be prepared, the command fails with `snapshot.frame` before it resolves the path.
- **`node` fields.** The `node` object gains `"file"` and `"component"`: the root-relative path of the file that contains the element's source span, and the lexical owner component. Both fields are additive, and `schema_version` stays 1.
- **`weft ir`.** The output prints the new node kinds, records, contexts, hooks and the components imported from other files. A program that uses none of them, such as `examples/counter`, prints byte-identical output.

### Limits

| Limit | Value | When exceeded |
| --- | --- | --- |
| Live component instances, detached and provisional ones included | 10,000 per program | frame error |
| Instance nesting depth | 256 | frame error |
| Loop iterations per frame preparation, including iterations that render nothing | 100,000 | frame error |
| Rendered elements | 20,000 per frame | frame error |
| Rendered element nesting depth | 256 | frame error |
| Retained strings, all instances and stored defaults of a generation together | 16 MiB, alongside the 4 MiB per-instance budget | evaluation error |
| Retained list elements and record fields, all instances and stored defaults of a generation together | 1,048,576 | evaluation error |

Each limit is checked before the work it bounds.

- **Retained values.** The engine charges retained strings, lists and records by allocation. This includes values held by `for` keys and by the loop bindings of submitted actions.
  - An allocation is charged once, when an instance first retains it or its generation stores it as a default (**Stored defaults** below). String bytes are charged to that instance's budget and to the generation's total; list elements and record fields have only the generation's total.
  - Any later retention of the same allocation, by the same instance or by another one, shares it at no cost. So a string that a parent retains and passes to many children through a `prop` is charged once, to the parent. A string that the `prop` expression computes is first retained by the child's prop and charged to the child.
  - The charge is released when no retained value refers to the allocation any more, even if the instance it was charged to has been disposed. A prepared frame's label text is not a retention.
  - Equal content allocated separately is charged separately.
  - A failed assignment charges nothing and keeps the previous charges.
  - A frame preparation charges what its staged result retains, such as new loop bindings, in addition to what the last submitted frame retains, and an allocation that both retain is charged once. A preparation that would exceed a budget fails like any frame error. A failed or unsubmitted preparation releases the charges that only its staged state held, and a submission releases the charges that only the replaced frame held. Memos are not staged: a surviving memo that computed its value from a staged loop binding keeps that value, and its charge, until it next recomputes or its instance is disposed, as after any other input change.
  - On reload, migrated values are charged to the candidate with their sharing preserved. A candidate that fails releases its charges.
- **Stored defaults.** Record field defaults and context defaults belong to their generation.
  - When the engine evaluates one, it charges the stored value to the generation's totals: its list elements and record fields to the retained-cell budget and its string bytes to the generation's string budget. No instance's per-instance string budget is charged. This includes the type default that a context without a default expression stores.
  - A default that would exceed a budget fails like any failing default, with ``default of field `f` of record `R` failed: `` or ``default of context `c` failed: ``: `run`, `dev` and `snapshot` fail before the first frame, and a reload fails and keeps the current generation.
  - An instance that retains a value built from stored defaults shares their allocations at no cost. The rest of the value is charged as under **Retained values**: new string bytes to the instance that first retains them, and newly retained list elements and record fields to the generation's total. A reload candidate charges its own stored defaults, and a migrated value that still shares the old generation's defaults is charged to the candidate like any other migrated value.
  - Dropping the generation releases its own references to its stored defaults. Each charge is released when the last retained reference to the allocation is dropped, as for any retained allocation: a prepared frame that outlives the generation keeps the charge of a stored default that it holds as a `for` key until the frame is dropped.

## 3. Alternatives Considered

- **Named outlets as `slot name`.** Without the parentheses, a default outlet followed by an element such as `Text("x")` would parse as an outlet named `Text`. `slot(name)` is unambiguous with one token of lookahead.
- **Positional call-site identity.** Identifying a call by its element path or preorder index would shift state whenever unrelated elements were inserted above it. Counting only the calls to the same component limits shifts to edits involving that component. Explicit identity keys on invocations can be added later.
- **Resetting ambiguous sites on reload.** Resetting every call to a component whose number of calls changed would avoid shifted state, but adding one call would then reset all its siblings. M3a transfers state by position and documents the shift.
- **Running hooks during frame preparation.** Hooks that change state while the tree is being reconciled would make a frame read inconsistent state. Running them after submission matches what the user saw.
- **Reviving instances by component name on reload.** Matching only the component name, as in RFC 0003, cannot tell list items apart. Keys make migration per item.
- **Recursive components.** Recursive views need recursive data, which RFC 0006 rules out for M3a. Supporting both together is future work.

## 4. Compatibility & Migration Impact

Valid M2.5 programs keep their meaning, with these exceptions:

- `if`, `else`, `for` and `in` can no longer be used as names.
- A component named after a built-in element or `slot` produces `name.duplicate`.
- A static view with more than 20,000 elements, which fits the M2.5 source budgets, now fails at frame preparation.
- Snapshot node objects gain two fields. `snapshot --node` resolves paths in the prepared frame, which selects the same element for M2.5 programs. When no frame can be prepared, an absent path now reports `snapshot.frame` instead of `snapshot.node`.

The runnable component, M2.5 hot-reload behavior for single-component programs and CLI flags are unchanged. The engine replaces its single live component with an instance tree and adopts RFC 0005 scopes. MSRV is unchanged.

## 5. Acceptance Tests

Each test belongs to the first work package of the M3a plan that can exercise it.

- **WP4, parser and compiler.**
  - Every production and diagnostic of components and slots: `prop.missing`, including a record prop without defaults; `slot.unknown`, `slot.duplicate`, and `slot.context` for a provider outside an invocation's child block; `slot` as a node head and as a component name; and the reused codes in each table above.
  - `component.cycle` with lexical edges, where a nested `Panel { Panel { ... } }` is not a cycle, and a cycle across files, which reports `module.cycle` and no `component.cycle`.
- **WP4, engine.**
  - Prop reactivity through two levels.
  - `{ bump(), seen = n }` before any frame is prepared, also through a forwarded callback.
  - Default, named and forwarded slot content that reads caller state.
  - Fragments with multiple roots.
  - The instance count and instance depth limits, and retained values shared across instances.
- **WP4, hot reload.**
  - Inserting a call before two calls to the same component: all three state values follow the positional rule.
  - Calls to a different component are unaffected, and an import rebound to another file starts fresh.
  - Rollback on a failing candidate.
- **WP4, CLI.**
  - Snapshot paths through components.
  - The `node` fields, span and winning style writers for an element of an imported component with forwarded content, where the static view path names a different node.
  - `snapshot.node` for a path that a prepared frame does not contain, and `snapshot.frame` for the same path when preparation fails. This changes the first expectation of `snapshot_resolves_missing_selector_before_instantiation_failure`.
  - The `ir` golden for the counter, unchanged.
- **WP5, control flow.**
  - `if`/`else if`/`else` switching.
  - A keyed list that is reordered, inserted into and removed from: state follows keys, and item updates reach surviving instances.
  - An index-keyed list, duplicate keys failing the frame, and the loop-name diagnostics, including `for x, x`.
  - An outlet inside a `for` body (`slot.context`).
  - Callbacks that capture loop bindings.
  - The loop-iteration, element and depth limits, including loops that render nothing.
- **WP5, frames and input.**
  - A duplicate key late in a preparation, and a prepared frame that is not submitted. Each is followed by a click on the old frame and a successful retry.
  - A keyed list reordered between press and release, an unkeyed list whose release runs the action at the pressed index, and a skipped reorder followed by a click.
  - A preparation whose staged loop bindings exceed the retained-value budget fails, and the buttons of the last submitted frame keep working.
- **WP5, hot reload.** Per-instance migration in a keyed list, a parent's migrated state deciding which children exist, and a call inserted before a loop that calls the same component, after which all three instances start fresh.
- **WP6, context.** The nearest provider, the default evaluated once, reactivity, self-exclusion, the slot-content example above, and forwarded content whose `Consumer` sees the value provided by `B`, not by `A`.
- **WP6, lifecycle.**
  - Mount and unmount ordering, an unmount hook that invokes a removed parent's callback, an instance removed before its first submission, and a hook with parameters (`type.mismatch`).
  - A detached instance that handles a click on the last submitted frame and is reattached before submission.
  - The initially invisible child that appears after its mount hook, and a hook that fails after writing state.
  - Hooks on hot reload: added identities mount, surviving identities do not, and an inserted call mounts only the last shifted call.
- **Native, end of M3a.** `run` and `dev` smoke tests of a multi-component example with a keyed list, a slot and a hook, including a style edit and an invalid save while list items hold state.
