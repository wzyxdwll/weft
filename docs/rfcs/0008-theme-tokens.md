# RFC 0008: Theme tokens

- **Status**: Implemented
- **Author(s)**: Weft contributors
- **Created**: 2026-12-08
- **Target Milestone**: M3b

## 1. Problem

An element that sets no value for a visual property takes a constant from code:

- weft-engine's frame preparation sets white label text, button backgrounds of `#505050` (idle), `#606060` (hovered) and `#404040` (hovered while pressed), a button padding of 8, a container gap of 10, a font size of 16 and a radius of 0;
- weft-cli clears the window with `#181818`.

[RFC 0002](0002-wf-style-and-modules.md) and the language reference call these "neutral renderer defaults", but weft-render defines none of them. An application can change them only by styling every element. Styles are static, so a light/dark switch needs two copies of each style and `if` branches around the whole view, and switching branches recreates the component tree and loses its state.

This RFC adds themes: named sets of token values, token references in styles, and a reactive theme member that selects the active theme for a component's rendered subtree. The current defaults become the tokens of a built-in theme.

## 2. Proposed Semantics

### Syntax

```ebnf
file         = { import | style | record | context | theme | component } ;
theme        = [ "pub" ] "theme" name "{" { theme_entry } "}" ;
theme_entry  = name ":" style_value ;
member       = field | view | provide | inject | hook | theme_member ;
theme_member = "theme" "=" expression ;
style_value  = [ "-" ] ( integer | float ) | color | boolean | name | token_ref ;
token_ref    = "theme" "." name ;
```

- **Contextual word.** `theme` is not a reserved word.
  - At file scope, `theme` and `pub theme` dispatch to the theme declaration parser even when the following tokens are malformed, as `style` and `pub style` do.
  - Inside a declaration, `theme NAME {` and `pub theme NAME {`, each followed by `NAME :`, start a new declaration, with the same refusal of a name at the boundary as `style NAME {`.
    - Requiring the first entry keeps valid programs parsing. With a context named `theme`, `inject theme` followed by a hook such as `on_mount { ... }` stays an injection. A component named `theme`, called without arguments before `Row { ... }`, stays a call. With components named `pub` and `theme`, `pub theme Row { Text("ok") }` stays three calls.
    - Inside an unclosed declaration, a theme or public theme that has no entries, or whose first entry lacks its `:`, is therefore not recognized as a new declaration.
  - At the start of a component member, `theme` followed by `=` starts a theme member.
  - In a style value, `theme` followed by `.` starts a token reference.
  - Everywhere else `theme` is an ordinary name, so fields, contexts, styles and loop names called `theme` stay valid.
- **Entries.** Theme entries have no separator, like style entries.

### Tokens

M3b has a fixed set of tokens. The built-in theme gives each one the value that the code uses today.

| Token | Kind | Built-in value | Default for |
| --- | --- | --- | --- |
| `window_bg` | color | `#181818` | the window background |
| `text` | color | `#ffffff` | the label color of `Text` and `Button` |
| `button_bg` | color | `#505050` | a `Button` background; see **Defaults** |
| `button_hover_bg` | color | `#606060` | a `Button` background; see **Defaults** |
| `button_pressed_bg` | color | `#404040` | a `Button` background; see **Defaults** |
| `surface` | color | `#242424` | nothing; for styles |
| `muted` | color | `#a3a3a3` | nothing; for styles |
| `accent` | color | `#3b82f6` | nothing; for styles |
| `on_accent` | color | `#ffffff` | nothing; for styles |
| `border` | color | `#3a3a3a` | nothing; for styles |
| `danger` | color | `#ef4444` | nothing; for styles |
| `gap` | number | `10` | the gap of a `Column` or `Row` without `gap` |
| `button_padding` | number | `8` | both paddings of a `Button` that sets no padding on that axis |
| `font_size` | number | `16` | the font size of a `Text` or `Button` without `size` |
| `button_radius` | number | `0` | the radius of a `Button` without `radius` |

- **Ranges.** `gap`, `button_padding` and `button_radius` are dimensions: finite and within `[0, 1,000,000]`. `font_size` is a font size: finite, greater than `0` after conversion to `f32`, and at most `10,000`. These are the ranges of RFC 0002.
- **Colors.** A color token takes any color literal: 3, 6 or 8 hexadecimal digits.

### Theme declarations

- **Values.** A theme sets token values. Every token it omits keeps the built-in value.
- **Errors.**

| Error | Diagnostic |
| --- | --- |
| a name that is not a token | `theme.token` |
| a value of the wrong kind, including a name or a token reference | `style.signature` |
| a number out of the token's range, including a negative number | `style.value` |
| a token set twice in one theme | `name.duplicate`, at the second entry |

- **Namespace.** Themes share the file namespace with components, records, styles and contexts, imported names included, so a name declared or imported twice produces `name.duplicate`.
- **Import.** `pub theme` makes a theme importable in the same import list as styles (`import "./themes.wf" { light, dark }`). Privacy, missing exports, duplicate bindings and non-re-export follow RFC 0002.
- **Unused themes.** Every theme in the reachable modules is checked, whether or not any component selects it.

### Token references

- **Positions.** `theme.NAME` is a style value in a style entry or a modifier argument. It is valid wherever a literal of the token's kind is valid:
  - a color token for `bg`, `hover_bg`, `color` and the color of `border`;
  - a number token for `padding`, `padding_x`, `padding_y`, `width`, `height`, `radius`, `size`, the width of `border`, and the numeric properties of [RFC 0009](0009-flex-sizing-and-text-measurement.md).
- **Errors.** An unknown token produces `theme.token`, and a token of the wrong kind produces `style.signature`.
- **Ranges.** The compiler checks the property's range against the token's value in the built-in theme and in every theme of the reachable modules, whatever the order of imports. It checks the value as written, before conversion to `f32`: `gap: 10000.0001` is a valid dimension, but `.size(theme.gap)` is then out of the font size range.
  - A reference that is out of range in one or more themes produces one `style.value` at the reference. It names the first such theme. The built-in theme comes first and is named `built-in theme`. Declared themes follow, ordered by the root-relative path of their file as diagnostics display it, with `/` separators, and then by source order. Two files whose displayed paths are equal, which needs paths that are not valid Unicode, keep the order in which the compiler processes their modules, which can depend on the order of imports.
  - A program without theme declarations can therefore get this error: `.size(theme.button_radius)` is out of the font size range in the built-in theme, whose `button_radius` is `0`.
  - Therefore no theme can make a referenced value invalid at run time.
- **Flattening.** A token reference is a value like a literal: `use` overlays it, and a later write of the property replaces it (RFC 0002).
- **Resolution.** When a frame is prepared, a token reference takes the token's value in the element's active theme.
- **Element arguments.** Named arguments are expressions and cannot reference tokens. `Column(gap: theme.gap)` reads a field `theme`. A container that omits `gap` takes the theme's `gap`.

### Theme values

- **The `theme` type.** `theme` is a built-in type name like `int` or `option`. It is not reserved, and a record cannot take it (`name.duplicate`).
- **Values.** The values of type `theme` are the themes declared in the reachable modules, each identified by its defining file and name.
- **Names.** An expression names a theme that is visible in its file, declared there or imported, with its bare name.
  - A bare name resolves to a theme only when no loop name, pattern name, parameter or field of that name is in scope. Fields therefore shadow themes.
  - Scope follows the existing rules of each position. A field that an initializer cannot read, such as one declared after it, does not shadow a theme there.
  - In record field defaults and context defaults, where no other name is in scope, a bare name can name only a theme. `context fallback: theme = dark` is valid. A record field cannot hold a theme, so a theme name in a record field default is still an error, such as `type.mismatch` for `a: int = dark`.
  - A bare name that names neither still produces `name.undefined`.
  - A theme value can reach a file that cannot name it. For example, `Panel(skin: dark)` passes the caller's private theme `dark` to an imported `Panel`, which can compare it and select it in a theme member.
- **Positions.** `theme` is valid only as the whole type of a `prop`, `state` or `derived` field or of a context. Anywhere else it produces `theme.context`, such as in a record field, a list element, an option argument or a parameter of an `action` type.
  - This applies to inferred types as well as annotations.
  - A list literal or a `some(...)` whose element type would be `theme`, such as `[dark]` or `some(dark)`, produces `theme.context` at that expression.
- **No default.**
  - A `state` or context of type `theme` needs an initializer (`field.initializer`).
  - A `prop` of type `theme` without an initializer must be passed (`prop.missing`). As the root component's prop, it fails `run`, `dev` and `snapshot` before the first frame, as in RFC 0006.
- **Operations.** `==` and `!=` compare two theme values; they are equal when they name the same declaration, identified by defining file and name. Themes are not ordered. A theme used as a label produces `type.mismatch`, and so does a `theme` field used as a template placeholder. A placeholder names only fields, parameters, loop names and pattern names, so `"{dark}"`, with a theme `dark` and no such name, produces `name.undefined`.
- **Budgets.** Theme values are not allocations and count toward no budget.

### Theme members

- **Declaring.** `theme = expr` declares a component's theme. A second theme member in one component produces `name.duplicate`.
- **Expression.** `expr` is checked with `theme` as its expected type (`type.mismatch`). It may read the component's props, `state`, `derived` and injected fields, like a `provide` expression, and it is reactive.
- **Active theme.** Every instance has an active theme:
  - the current value of its own theme member, if it has one;
  - otherwise its rendering parent's active theme;
  - for a root instance without a theme member, the built-in theme.
- **Elements.** An element takes the active theme of the instance that renders it: the instance whose view contains it, or, for slot content, the instance whose outlet renders it (RFC 0007).
- **Window.** The window background is the `window_bg` token of the root instance's active theme.
- **Switching.** When a theme member's value changes, the next prepared frame resolves each token reference and token default in the active theme of its element in that frame. Elements whose active theme comes from the changed member take the new values. Elements below a nested theme member with a value of its own keep that member's theme.
  - This includes layout values such as `gap`, padding, the font size and the properties of RFC 0009, so sizes, line breaks and hit areas can change.
  - The switch itself creates and disposes no instance and changes no state. Every instance whose identity is still rendered survives, including instances below nested theme members.
  - A condition or a `for` list that reads a theme value is evaluated like any other, so a branch that it selects can create and dispose instances (RFC 0007).

### Defaults

A property that an element does not set takes the default listed for it in the token table, from the element's active theme. A `Button` background falls back in this order:

| Button state | Background |
| --- | --- |
| not hovered | `bg`, else `button_bg` |
| hovered, not pressed | `hover_bg`, else `bg`, else `button_hover_bg` |
| hovered while pressed | `hover_bg`, else `bg`, else `button_pressed_bg` |

The other defaults keep their current values and are not tokens:
- children are centered on the main axis;
- `align` is `start`;
- the font weight is `regular`;
- the padding of elements other than `Button` is 0;
- the radius of non-buttons is 0;
- label text is centered;
- view roots are stacked vertically and centered in the window.

### Hot reload

- **Program data.** Theme declarations, token values and theme members belong to the program, so a reload applies them in the candidate's first frame.
- **Theme-typed state.** A `state` of type `theme` migrates when its value names a theme that the candidate still declares, identified by defining file and name. Otherwise it takes its initializer, as after a type change.

### Debug output

- **`weft ir`.** It prints theme declarations with their entries, token references in style slots, theme members and `theme` types. A program that uses none of them prints byte-identical output.
- **`weft snapshot`.** These fields are added, and `schema_version` stays 1:
  - a top-level `"window"` object with the resolved `"background"` and the root instance's active `"theme"`;
  - a `"theme"` field on `node`, giving the element's active theme.

  A theme is written as `{"file": ..., "name": ...}`, or as `null` for the built-in theme.
- **Values.** The `style` and `paint` values of a node report token references resolved in the node's active theme. Default values come from the theme too, such as the label `color`, the `size`, the padding and the effective `radius`.
- **`--explain`.** The explanation gains `"token"`. Its `property` and `source` keep their meaning: they describe the writers of the queried property.
  - **One value.** For a property that holds one value, `"token"` is:
    - the referenced token's name, when the winning writer is a token reference;
    - the default token's name, when the property has no writer and its default is a token;
    - `null` otherwise.
  - **`border`.** It is `null` when the winning writer references no token. Otherwise it is an object `{"width": ..., "color": ...}` that gives each part's token name, or `null` for a literal part.
  - **`hover_bg` on a `Button`** without a `hover_bg` writer. It names the token that supplies the hovered background under **Defaults**:
    - the token of the winning `bg` writer;
    - `null` when that writer is a literal;
    - `"button_hover_bg"` when nothing sets `bg`.

### Diagnostics

Two codes are added:
- `theme.token`, for an unknown token in a theme entry or a token reference;
- `theme.context`, for a `theme` type, annotated or inferred, outside the whole type of a field or context.

## 3. Alternatives Considered

- **Custom tokens.** Themes could declare their own tokens, such as brand colors. Then an element that no theme member covers would reference a token that the built-in theme lacks. Either every program would need a root theme member, or a reference could fail at run time. A fixed vocabulary resolves every reference in every theme. Custom tokens can follow, with a declared default value for each.
- **Inheritance between themes.** Omitted tokens already fall back to the built-in theme. `use:` in themes can be added later.
- **Selecting a theme on an element**, as in `Column(theme: dark)`. That leaves the window background to whichever element comes first, and makes the theme of slot content depend on the element tree rather than the instance tree. A member follows the rendering tree, as contexts do.
- **Selecting a theme with a `string` or a `bool`.** A string can name a theme that does not exist, and a boolean covers only two themes. A `theme` type checks the names when the file is checked.
- **A built-in context.** A context named `theme` would claim a name that existing programs use for their own contexts.
- **Tokens in expressions.** Colors are not expression values. Numeric tokens in expressions would make element arguments depend on the theme in a second way, and omitting the argument already takes the theme's default.
- **Theme values in records and lists.** Restricting them to whole field types keeps hot-reload migration to one check per field. Nested theme values can follow.

## 4. Compatibility & Migration Impact

- **Rendering.** A program without themes renders as it did before this RFC, because the built-in theme holds the current default values. Themes change no engine golden; the layout changes of [RFC 0009](0009-flex-sizing-and-text-measurement.md) are separate.
- **Names.** `theme` becomes a built-in type name, so a record named `theme` produces `name.duplicate`; no file in the repository declares one. Fields, contexts, styles and loop names called `theme` stay valid, and a field shadows a theme with the same name. Programs that inject a context named `theme` keep parsing (**Syntax**).
- **Host.** The window background moves from weft-cli into the prepared frame. The engine's frame API gains it; that API is workspace-internal.
- **Output.** `weft ir` and the snapshot JSON change only additively.
- **Documents.** RFC 0002's "neutral renderer defaults" and the defaults in the language reference become theme tokens. `docs/language.md`, its translation and `docs/architecture.md` change with the implementation.

## 5. Acceptance Tests

- **Parser.**
  - Theme declarations with `pub`, declaration boundaries inside components and views, and recovery after a malformed entry.
  - With a context named `theme`, `inject theme` followed by `on_mount { ... }` parses as before, and so does a component named `theme` called without arguments before `Row { ... }`. With components named `pub` and `theme`, `view { pub theme Row { Text("ok") } }` parses as three calls.
  - Theme members.
  - Token references in style entries, in modifiers and inside `border` tuples.
  - `theme` as a field, context, style and loop name.
- **Compiler.**
  - Each diagnostic in this RFC:
    - `theme.token` in a theme entry and in a reference;
    - `style.signature` for the wrong kind, including a name and a token reference as a theme value;
    - `style.value` in a theme entry, and at a reference that is out of range in one theme only, including a theme in a sibling module in both import orders and a value that is in range only after conversion to `f32`;
    - `style.value` naming `built-in theme` for `.size(theme.button_radius)` in a program without theme declarations, and naming the first theme by path when a reference is out of range in several declared themes, in both import orders;
    - `name.duplicate` for a repeated token, a second theme member and a theme named like another declaration;
    - `theme.context` in each listed position, and for the inferred types of `[dark].len()` and `some(dark).is_some()`;
    - `type.mismatch` for a non-theme member expression and for a theme label;
    - `field.initializer` and `prop.missing` for `theme` fields;
    - `module.private` and `module.missing_export` for themes.
  - A field that shadows a theme, `==` between themes from two files, and a private theme passed to a `prop` of an imported component.
- **Engine.**
  - With no theme member, every existing golden frame is unchanged.
  - A click that switches a theme member between two themes changes the token-derived colors, gap, padding, font size and button radius in the next frame, and keeps every instance and its state. In the same test, a child component with its own theme member keeps its token values while an inheriting sibling changes, and both keep their state.
  - A switch that changes a token used by `max_width` changes line breaks and hit areas in the next frame.
  - A branch that tests the same theme-valued `state` as a theme member switches in the same frame: its old instances are disposed, and the instances outside it survive.
  - Nested theme members and slot content: an element takes the active theme of the instance that renders it.
  - Button backgrounds in all three states, with and without `bg` and `hover_bg`.
  - The window background follows the root's active theme.
  - Hot reload: an edited token value appears in the next frame, a `theme` state survives an unrelated edit, and a state that holds a removed theme takes its initializer.
- **CLI.**
  - `weft ir` for each new form, with byte-identical output for the unchanged sources of `examples/counter` and `examples/checklist`.
  - Snapshot `window`, `node.theme` and the explanation's `token`, including a default token, a `border` with two token references, and a `hover_bg` supplied by a token-valued `bg`.
- **Native.** `weft run` and `weft dev` smoke tests with a theme switch, recording the OS and GPU backend.
