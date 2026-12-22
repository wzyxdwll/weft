# RFC 0012: Conditional expressions and conditional styles

- **Status**: Implemented
- **Author(s)**: Weft contributors
- **Created**: 2026-12-22
- **Target Milestone**: M4 (first work package, before the visual pipeline)

## 1. Problem

A `.wf` element cannot change its label or its style with state while staying one element. `if`/`else` exists only as a view node, so the Todo example writes its toggle twice:

```weft
if task.done {
    Button("[x]", on_click: { on_toggle(task.id, !task.done) }).use(btn_done)
} else {
    Button("[ ]", on_click: { on_toggle(task.id, !task.done) }).use(btn_compact)
}
```

This has two costs:

- **Lost focus.** The two buttons are different occurrences ([RFC 0011](0011-focus-keyboard-textinput-scrollview.md)). Activating one with Enter or Space switches the branch, the focused occurrence disappears, and the next Tab starts from the first control. An edit state or an IME composition in a `TextInput` written this way is lost for the same reason.
- **Duplication.** The arguments, the action and any children are repeated in every branch.

A conditional expression alone does not fix this. It can pick the label, but style modifiers accept only literals, theme tokens and style names ([RFC 0002](0002-wf-style-and-modules.md)), so `btn_done` and `btn_compact` would still need two elements. This RFC therefore defines both forms.

## 2. Proposed Semantics

### 2.1 Conditional expressions

```ebnf
primary  = ... | if_expr ;
if_expr  = "if" expression "{" expression "}"
           { "else" "if" expression "{" expression "}" }
           "else" "{" expression "}" ;
```

```weft
Text(if count == 1 { "1 item" } else { "{count} items" })
derived level: string = if n > 90 { "high" } else if n > 50 { "medium" } else { "low" }
theme = if night { dark } else { light }
```

- **Form.** Each block holds exactly one expression. The final `else` is required.
- **Precedence.** A conditional is a `primary`. So `-if a { 1 } else { 2 }` negates the result, `if a { 1 } else { 2 } + 3` adds `3` to the result, and `if a { xs } else { ys }.len()` calls `len` on the result.
- **Conditions.** The first top-level `{` after `if` starts the block, as in an `if` node.
- **Headers.** In the header of an `if` or `for` node, and in the condition of another conditional, a conditional must be inside parentheses, brackets or an argument list: `if (if a { b } else { c }) { ... }`. Without them the parser reports `syntax.expected` once at the inner `if`, then parses the conditional as if it were parenthesized.
- **No pattern branches.** `if some(x) = expr { ... }` stays a view node form. In an expression it reports `syntax.expected` once at the `=`, and the whole conditional becomes an error node. Use `unwrap_or`, or `is_some()` as the condition.
- **Nesting.** A chain is parsed iteratively. The whole chain adds one nesting level while its conditions and values are parsed, and one level to the expression height: its height is one more than that of its tallest condition or value. Exceeding the limit reports `syntax.depth`.
- **Recovery.** A missing final `else`, a missing block, an empty block, extra tokens after a block's expression, or another `else` after the final one report `syntax.expected` once, and the conditional becomes an error node, which suppresses type diagnostics on it. The parser skips extra tokens up to the block's matching `}`, and stops earlier at an unmatched `)` or `]`, as in an unclosed action block.

#### Types

- **Condition.** Each condition must be `bool`; anything else reports `type.mismatch` at the condition.
- **With an expected type.** Where the position has an expected type `T`, each value is checked against `T` as if it stood there alone. An `int` value converts to `float`, and `none` and `[]` take their type from `T`. A value of another type reports `type.mismatch` at that value.
- **Without an expected type.** The type comes from an *anchor*: the first value that is not `none`, `some(...)` or a list literal; failing that, the first value that is not `none` or `[]`. The anchor is checked without an expected type. If every value is `none` or `[]`, there is no anchor and each value is checked without an expected type, as in `none == none`.
  - If the anchor has type `int` or `float`, a `none`, `some(...)` or list literal value is checked with the anchor's type as its expected type, so it reports `type.mismatch` at that value, as in `1 == none`. Every other value is checked without an expected type, and one that is not a number reports `type.mismatch` at that value. The result is `float` when any value is `float`, otherwise `int`.
  - Otherwise every other value is checked with the anchor's type as its expected type.
  - If the anchor's type is unknown because of an error, a `none`, `some(...)` or list literal value reports nothing about its own type, as in `undefined_name == none`.
  - So `if a { none } else { some(1) }` is an `option<int>`, and `if a { 1 } else { 2.5 }` is a `float`. `if a { none } else { none }` reports `type.inference` at each `none`.
  - When every value is a literal of these forms, their order can matter: `if a { [2.5] } else { [1] }` is a `list<float>`, but `if a { [1] } else { [2.5] }` reports `type.mismatch`. An annotated position avoids this.
- **Allowed types.** The result can have any value type, including a record, a list, an option and `theme`. An action block or a callback name in a value reports `action.context`, as it does in any other expression.
- **Errors do not cascade.** If a condition or value has an unknown type because of an earlier error, or reports an error here, the conditional has an unknown type.
- **Literal comparison rule.** A conditional is not one of the `none`, `some(...)` and list literal forms that take the other operand's type in `==` and `!=`. As the other operand it supplies its own type.
- **Positions that take a name.** `align`, `weight` and `bind:` still take only a name, and report `argument.enum` or `bind.target` for a conditional.

#### Evaluation

- **Order.** Conditions evaluate in source order. The first one that is `true` selects its value; otherwise the `else` value is selected. Later conditions and unselected values are not evaluated, so they cannot fail.
- **Conversion.** An `int` value converts to `float` after it is evaluated: `if a { 7 / 2 } else { 1.5 }` is `3.0` when `a` is `true`.
- **Dependencies.** A `derived` field depends on every field that the conditional names, in conditions and in all values. This is the rule for `&&`, `||` and `unwrap_or` ([RFC 0004](0004-expression-operators.md)): those fields are brought up to date first, an error that a field holds matters only if the field is read, and a dependency cycle through an unselected value is still a cycle.
- **Budgets.** The conditional itself allocates nothing. Its result is charged like any other computed value, such as the result of `unwrap_or`.
- **Constant defaults.** A record field or context default may be a conditional. Its conditions and all its values follow the rules for constant expressions ([RFC 0006](0006-data-types-and-host-contract.md)), so a field name in an unselected value reports `name.undefined`, and a default that constructs its own record in an unselected value still reports `type.recursive`.
- **No instances.** A conditional creates no instance, scope or element occurrence. A label that changes through a conditional keeps its element's focus, press, edit state and scroll offset.

#### Dimension arguments

`gap`, `padding`, `width`, `height` and `size` fold constants at check time. When the whole argument is a conditional, each value is folded and range-checked on its own, as is each value of a conditional that is itself such a value. A value that folds out of range reports `style.value` at that value, and a folded division by zero reports it at the division. The condition is never folded, so `Column(gap: if true { 4 } else { -4 })` reports `style.value`. A conditional inside a larger expression, such as `4 + if a { 1 } else { 2 }`, is not constant, and the result is checked when it is evaluated.

### 2.2 Conditional styles

An element's `.use(...)` modifier also accepts a conditional whose blocks hold style names:

```ebnf
modifier = "." name style_args
         | "." "use" "(" if_style [ "," ] ")" ;
if_style = "if" expression "{" name "}"
           { "else" "if" expression "{" name "}" }
           [ "else" "{" name "}" ] ;
```

```weft
Button(if task.done { "[x]" } else { "[ ]" }, on_click: { on_toggle(task.id, !task.done) })
    .use(if task.done { btn_done } else { btn_compact })
Text(task.title).use(task_title).use(if task.done { struck })
```

- **Where.** Only `.use(...)` on a built-in element accepts this form. A `use:` entry in a `style` definition does not, because a style has no component scope. The parser reads `if` as a conditional only in the arguments of a modifier named `use`, so every other modifier keeps its current arguments and diagnostics. A component invocation still accepts no modifier (`style.target`).
- **Optional `else`.** Without a final `else`, no style applies when every condition is `false`.
- **Overlay.** The selected style overlays the properties it sets, at the modifier's position in source order. Later modifiers still win per property. An unselected style has no effect.
- **Checking.** Conditions must be `bool` (`type.mismatch`), and follow the rules for conditions above, including no pattern branches. Every named style is resolved and checked against the element whether or not it can be selected: `style.unknown_reference`, `style.target`, and the token range checks of [RFC 0008](0008-theme-tokens.md).
- **Evaluation.** Preparing a frame evaluates the conditions of each rendered element's conditional modifiers, in source order, in the element's authoring instance with its loop and pattern bindings. Conditions after the selected one are skipped. A condition is evaluated even when later modifiers override everything its styles set. An evaluation error fails the frame like an error in a dimension argument.
- **Named arguments.** A named argument such as `padding: pad` is evaluated only if it survives the selected styles. An argument that an unconditional later modifier always overrides is never evaluated, as today.
- **Reactivity.** The element's reported dependencies include every field named in a condition.
- **Cost.** The compiler keeps the styles in source order rather than one flattened style per combination, so the program grows linearly with the source. An element without a conditional modifier keeps its single flattened style.

### 2.3 Debug output

- `weft ir` prints a conditional as `(if cond { value } else if cond { value } else { value })` with the usual `:type@start..end` suffix. For an element with conditional modifiers, it prints the flattened style before the first conditional modifier, then each conditional modifier with its conditions and the slots of each named style, and the flattened style of the unconditional modifiers between and after them. Output for programs that use neither form is unchanged.
- `weft ast` prints the new nodes through its existing tree printer.
- `weft snapshot` reports the resolved style, as today. A style-source query reports the writer that won in the captured frame, so a property set by a selected style names that style's definition. Schema version 1 is unchanged: no key is added, renamed or removed.

### 2.4 Hot reload

Neither form adds a field, an instance or a state identity, so [RFC 0003](0003-hot-reload-state-identity.md) is unchanged. Replacing an `if` node by a conditional is an ordinary view edit.

### 2.5 The Todo example

The toggle becomes the single `Button` shown above, and the two title `Text` elements become one. The theme switch, also written as two buttons today, becomes one button that assigns `skin = if skin == light { dark } else { light }`. Toggling a task or the theme with Enter or Space then keeps focus on its button. The language reference replaces its note on focus loss with advice to use a conditional when one control only changes its label or style.

## 3. Alternatives Considered

- **Conditional expressions only.** This is smaller, but the Todo toggle would still need two buttons, or lose its `done` style.
- **`cond ? a : b`.** It adds two operator tokens, and `:` already separates named arguments, so `Button(a ? b : c, size: 4)` is harder to read. `if` is already reserved and matches the view syntax.
- **Expressions in every style modifier,** such as `.bg(if done { theme.accent } else { theme.surface })`. This needs a color type, token expressions and per-property evaluation. Animation in M4 will need an answer to per-property values, so it should not be decided here. Conditional `use` covers switching between named styles.
- **`.use(name, when: cond)`.** It handles one optional style, but choosing between two needs two modifiers with opposite conditions.
- **Shared focus identity for the branches of an `if` node.** Focus could move to the element at the same position in the new branch. That guesses which elements correspond, and would send Enter to a different action when they do not.
- **A `Checkbox` element.** M7 plans it, and it fixes only this control.
- **Pattern branches in expressions.** `if some(x) = o { x.title } else { "" }` would be useful, but it adds a binding scope inside expressions, which the program and the evaluator do not have. `unwrap_or` covers the common cases. A later RFC can add it.
- **An optional `else` in expressions.** Weft has no unit or null value for the missing case.

## 4. Compatibility & Migration Impact

`if` is already reserved and is a syntax error in both positions, so every valid file stays valid with the same meaning. Some invalid files report different diagnostics. No diagnostic code is added.

`ExprKind`, `TypedExprKind`, the modifier syntax node and the program's element style change, which breaks exhaustive matches in workspace-internal code. The `weft-host` API, CLI flags, JSON schema version 1 and MSRV are unchanged.

## 5. Acceptance Tests

- **Parser.** Precedence with prefix, binary and postfix operators, checked with the deterministic expression printer. Conditionals in every expression position, and in parentheses in a header. One diagnostic each for: a bare conditional in a header, a missing `else`, an empty block, extra tokens in a block, and a pattern branch. The declaration after each error is kept. A chain of 10,000 branches parses and drops without native recursion, and nesting past the limit reports `syntax.depth`.
- **Types.** Each anchor rule, in both branch orders. Expected types from an annotated field, a `prop`, a record field, a list element, an assignment, a callback argument and `unwrap_or`. `int` to `float` conversion with and without an expected type. Record, list, option and `theme` results. `type.mismatch` spans, `type.inference`, `action.context`, `argument.enum` and `bind.target`, with no cascade.
- **Evaluation.** Unselected values and later conditions that would fail. A `derived` field that switches branches and then follows the new branch's fields. A cycle through an unselected value. Conditionals in actions, `for` lists, `for` keys, templates' `derived` fields, `provide` and `theme =`.
- **Dimension arguments.** Folding per value, including nested conditionals, a division by zero in one value, and a non-constant conditional that is out of range when evaluated.
- **Conditional styles.** Overlay order with modifiers before and after, a missing `else`, a chain, two conditional modifiers on one element, and conditions that read loop and pattern bindings. `hover_bg` and pressed colors of the selected style, theme tokens in it, and a theme switch. A named argument that survives only under one selection, and is not evaluated under the other. Unknown styles and unsupported properties in an unselected style. A condition that fails.
- **Identity.** Activating a button by key when the action changes its label and style keeps focus. A `TextInput` whose style changes keeps its edit text, caret and composition.
- **Output.** `weft ir` for both forms, byte-identical `weft ir` and `weft snapshot` output for the existing examples other than the Todo, and a style-source query that follows the selection.
- **Docs.** The language reference documents both forms with checked examples, in English and Chinese.
- **Native.** Counter, checklist and Todo smoke runs on Windows, including toggling a Todo task and the theme repeatedly with Enter and Space without pressing Tab again.
