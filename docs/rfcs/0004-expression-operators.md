# RFC 0004: Comparison, logical and unary operators

- **Status**: Implemented
- **Author(s)**: Weft contributors
- **Created**: 2026-12-03
- **Target Milestone**: M3a

## 1. Problem

Expressions support only `+`, `-`, `*` and `/` on numbers. Conditions for the planned `if` blocks, keyed lists and boolean state need comparisons and boolean logic, and a negative number cannot be written in an expression: `state x: int = -1` is a syntax error. Today the characters `!`, `<`, `>`, `&` and `|` produce `syntax.character`, so adding these operators changes the diagnostics of some invalid files. This RFC fixes the syntax, typing and evaluation of the new operators before control flow depends on them.

## 2. Proposed Semantics

### Tokens

The lexer adds nine operator tokens: `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||` and `!`. Two-character operators are matched before one-character ones, so `a<=b` is `a`, `<=`, `b` and `a=!b` is `a`, `=`, `!`, `b`. A lone `&` or `|` remains a `syntax.character` error. There is no `>>`, `<<`, `&` or `|` operator: `a >> b` lexes as `>` `>`. No new reserved words are added, and a negative number is still a `-` token followed by a number token.

### Grammar

The `expression` production of the language reference is replaced by:

```ebnf
expression  = or_expr ;
or_expr     = and_expr { "||" and_expr } ;
and_expr    = comparison { "&&" comparison } ;
comparison  = additive [ compare_op additive ] ;
compare_op  = "==" | "!=" | "<" | "<=" | ">" | ">=" ;
additive    = term { ( "+" | "-" ) term } ;
term        = unary { ( "*" | "/" ) unary } ;
unary       = { "-" | "!" } primary ;
```

`primary`, `action` and every other production are unchanged.

| Precedence | Operators | Associativity |
| --- | --- | --- |
| 1 (tightest) | prefix `-`, `!` | prefix, nested right to left |
| 2 | `*`, `/` | left |
| 3 | `+`, `-` | left |
| 4 | `==`, `!=`, `<`, `<=`, `>`, `>=` | none |
| 5 | `&&` | left |
| 6 (loosest) | `\|\|` | left |

So `-a * b` is `(-a) * b`, `a + 1 < b * 2` is `(a + 1) < (b * 2)`, and `a || b && c` is `a || (b && c)`.

Comparisons do not chain. In `a < b < c` or `a == b == c`, the parser reports `syntax.expected` ("comparison operators cannot be chained; add parentheses") at the second comparison operator. It still consumes the rest of the chain, and the whole chain becomes an error node, which suppresses type diagnostics on it. A parenthesized form such as `(a == b) == c` is a normal comparison.

Each prefix operator adds one level to the expression height, which counts against the parser's nesting limit (64 by default) like a binary operator. A prefix chain over the limit reports `syntax.depth`. Parsing and dropping prefix chains must not recurse on the native stack beyond the clamped limit. `-` and `!` can start the operand that error recovery reads after an invalid character, as a number or name can today, so `Text("x" @ -1)` reports only `syntax.character`. Recovery consumes a run of invalid characters, `=`, `-` and `!` in one iterative step before it reads that operand, so alternating invalid characters and prefix operators such as `@ - @ ! @ -` cannot nest recovery on the native stack.

When an operator is missing its right operand, the new operators recover exactly as `+` does today.

### Types

| Operator | Operand types | Result |
| --- | --- | --- |
| prefix `-` | `int` or `float` | the operand's type |
| `!` | `bool` | `bool` |
| `==`, `!=` | two numbers (`int` or `float`, in any mix), two `string`s or two `bool`s | `bool` |
| `<`, `<=`, `>`, `>=` | two numbers (`int` or `float`, in any mix) | `bool` |
| `&&`, `\|\|` | two `bool`s | `bool` |

Any other combination produces `type.mismatch` on the span of the operator expression. As with the arithmetic operators, an operand whose type is already unknown because of an earlier error produces no further diagnostic. Strings are not ordered and `bool` values are not numbers. No new diagnostic codes are added.

The result can be used wherever a value of its type is accepted. `Text(count > 3)` displays `true` or `false`. A `bool` in a numeric argument such as `gap` is a `type.mismatch` as before.

### Evaluation

- **Order.** Operands evaluate left to right.
- **Short-circuit.** `a && b` evaluates `b` only when `a` is `true`. `a || b` evaluates `b` only when `a` is `false`. An operand that is not evaluated cannot fail: with `z = 0`, `false && 1 / z == 0` is `false`.
- **Comparisons.** Two `int` operands compare exactly as signed 64-bit integers, so `9007199254740992 < 9007199254740993` is `true`. When either operand is a `float`, an `int` operand converts to the nearest `f64`, ties to even, as in Rust's `as f64`. The comparison is then IEEE 754. Weft floats are always finite, so every comparison has a defined result, and `0.0 == -0.0` is `true`. Above 2^53 the conversion can round, so `9007199254740993 == 9007199254740992.0` is `true`. Mixed equality is therefore not transitive: `9007199254740993` and `9007199254740992` both equal `9007199254740992.0` but not each other. Rules that need an equivalence, such as `for` keys in [RFC 0007](0007-components-and-control-flow.md), must not compare `int` and `float` values. Strings compare by exact UTF-8 bytes and booleans by value.
- **Negation.** Integer negation saturates like the other integer operators, so the negation of `-9223372036854775807 - 1` is `9223372036854775807`. Float negation flips the sign and cannot fail. The negation of `0.0` is negative zero, which displays as `-0`, the existing float display format.
- **Reactivity.** A `derived` field still depends on every field its expression names. Before it recomputes, the runtime brings all of those fields up to date on its iterative pull path ([RFC 0001](0001-reactive-scheduling.md)), including a field that is named only in an operand that a short-circuit then skips. A read that only validates the field, because no field read by its last evaluation changed, recomputes nothing and updates none of them. A short-circuit skips the evaluation of the operand, not the update of the fields it names:
  - An error held by such a field does not reach the result.
  - The field's own recomputation still runs and is charged to the string budgets like any other.
  - A chain of guarded fields such as `derived d2 = gate && d1` is pulled iteratively at any length when `gate` becomes `true`.

### Check-time folding

The numeric folding that validates dimension arguments (`gap`, `padding`, `width`, `height`, `size`) at check time also folds prefix `-`. So `Column(width: -4)` reports `style.value`, and `Column(gap: -(2 - 4))` is valid. The literal-zero rule for `number.division_by_zero` also covers a negated literal zero, such as `n / -0` and `n / -(0.0)`. The expression checker and the folding use one shared predicate for a literal zero divisor: `0` or `0.0` under any number of prefix `-` and parentheses. The checker reports it, and the folding skips it, so `Column(width: n / -(0.0)).width(8)` reports exactly one diagnostic. Computed zero divisors such as `4 / (3 - 3)` keep their existing diagnostics. Comparisons and logical operators produce `bool` and do not take part in numeric folding.

### Debug output

`weft ir` prints a prefix expression as `(-operand)` or `(!operand)`. It prints a comparison or logical expression in the existing binary form `(lhs op rhs)` with the source operator symbol. Each printed expression keeps its existing `:type@start..end` suffix. `weft ast` prints the new syntax nodes through its existing tree printer.

## 3. Alternatives Considered

- **Chained comparisons as in Python.** `a < b < c` meaning `a < b && b < c` is concise, but it reads as an error to Rust and JavaScript users and complicates short-circuit evaluation. Rejecting chains keeps every comparison binary.
- **Negative number literals.** Folding `-` into a number token would let `-9223372036854775808` be written. However, `a-1` would then lex as `a` followed by `-1`, as a literal rather than as subtraction. A prefix operator with check-time folding gives the same results for dimension arguments.
- **No mixed `int`/`float` comparison.** Weft already promotes `int` to `float` in arithmetic and initializers, and comparisons follow that rule. The rounding above 2^53 is documented rather than diagnosed.
- **String ordering.** Byte-wise ordering is easy to define, but no planned M3a feature needs it, and locale-aware collation would be expected eventually. Strings support only equality for now.
- **Lazy dependencies for skipped operands.** Only fields read unconditionally could be pulled before a `derived` field computes, with the others read on demand. Skipped fields would then stay stale, but an activated chain of guarded fields would be pulled through nested callbacks and could reach the runtime's dynamic depth limit. M3a keeps every named field on the iterative pull path. A later RFC can revisit this together with conditional rendering costs.

## 4. Compatibility & Migration Impact

Every file that was valid stays valid with the same meaning, because every new form used to be invalid, though not always as a lexical error:
- `!`, `<`, `>`, `&` and `|` were invalid characters (`syntax.character`);
- `==` lexed as two `=` tokens and failed to parse;
- a prefix `-`, as in `state x: int = -1`, lexed as `-` followed by a number and failed to parse with `syntax.expected`.

Some invalid files therefore report different diagnostics. For example, `derived d: bool = n >= 3` used to report `syntax.character` for `>` and is now valid. The tests that used these forms as invalid input change on purpose:
- the recovery characterization cases in `crates/weft-syntax/tests/spans_and_recovery.rs`, `crates/weft-compiler/tests/spans_and_recovery.rs` and `crates/weft-compiler/tests/validated_ir.rs`, and the `weft ast` error test in `crates/weft-cli/src/main.rs`, switch to another invalid character such as `@`;
- the engine parity cases for `-1` and `n > 3` in `crates/weft-engine/src/baseline_tests.rs` now expect the rendered labels `-1` and `true`.

Cases that use other invalid characters, such as `@` and `~`, keep their expected diagnostics.

`ExprKind` and `TypedExprKind` gain variants, which breaks exhaustive matches in workspace-internal code. JSON schema version 1, CLI flags and MSRV are unchanged.

## 5. Acceptance Tests

- Lexer: each new token, the longest-match pairs (`=`/`==`, `!`/`!=`, `<`/`<=`, `>`/`>=`), `a>>b` as two `>` tokens, and lone `&` and `|` as `syntax.character`.
- Parser: the precedence and associativity table, checked through a deterministic expression printer written for the tests rather than `Debug` output. Also: chained comparisons, a prefix chain beyond the depth limit, a long `&&` chain beyond the height limit, and `Text("x" @ -1)` recovery. A long alternating run of invalid characters and prefix operators parses without native recursion, and a run with parentheses stays within the clamped nesting limit; both report bounded diagnostics and keep the following declaration.
- Compiler: every row of the types table, accepted and rejected, plus `type.mismatch` spans. Also: `width: -4` as `style.value`, `gap: -(2 - 4)` as valid, `n / -0` and `Column(width: n / -(0.0)).width(8)` with exactly one diagnostic each, and no cascade after an operand error.
- Engine: integer, float and mixed comparisons, including `9007199254740992 < 9007199254740993`, the 2^53 rounding case and `0.0 == -0.0`. String and boolean equality. Short-circuit skipping an operand that would fail, in both `&&` and `||`. Saturating negation and float negation. A `derived` field such as `flag && x > 3` that updates when `x` changes after `flag` becomes `true`. After instantiation, a guarded field whose skipped operand names a field that now holds an error keeps its value, and fails once the guard opens. A chain of more than 256 guarded `derived` fields that becomes active when its guard flips. With `out = (tick < 0) && bad`, counted through recomputations of `bad`: after `bad`'s input changes, a read of `out` alone leaves `bad` stale; after `tick` changes, a read of `out` alone still gives `false` and recomputes `bad` once.
- CLI: `weft ir` output for each new expression form.
- The updated recovery characterization cases.
- The language reference documents the operators, with checked examples.
