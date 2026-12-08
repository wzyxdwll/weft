# RFC 0009: Flex sizing and width-aware text measurement

- **Status**: Implemented
- **Author(s)**: Weft contributors
- **Created**: 2026-12-08
- **Target Milestone**: M3b

## 1. Problem

Today a label is measured in two ways:

- **Before layout.** Each `Text` and `Button` label is measured once at its natural size: one line, broken only at line breaks in its text. That size is fixed in the layout tree, and the layout's measure callback ignores the space available to the label. So a label never becomes narrower than its natural width, which is also its min-content width. A long label overflows its `Column`, its `Row` and the window instead of wrapping.
- **After layout.** A wrap pass re-measures the labels whose laid-out width is below their natural width. Only a label with a fixed `width` or one stretched by `align: stretch` can get such a width. When a height changes, the pass lays the frame out a second time.
  - The pass compares Taffy's pixel-rounded width with the unrounded measured width. A measurer that returns fractional widths can therefore wrap a label that fits. This is the "Text wrap rounding (latent)" limitation in the architecture document.
  - The renderer then breaks lines again, at the rounded width of the content rectangle, and clips text to that rectangle. So a line break that the measurement did not predict cuts off the last line.

Layout has no way to give an element the space its siblings leave free, to keep an element from shrinking, or to bound its size. The M3b checklist needs a task row whose title fills the row and wraps when it does not fit, next to buttons that keep their size.

This RFC adds:
- flex sizing style properties;
- width-aware text measurement during layout, which replaces the wrap pass;
- a paint rule that makes the renderer break lines where the measurement did.

## 2. Proposed Semantics

### Style properties

Six properties apply to every element:

| Property | Value | Default |
| --- | --- | --- |
| `grow` | number, finite, within `[0, 1,000,000]` | `0` |
| `shrink` | number, finite, within `[0, 1,000,000]` | `1` |
| `min_width`, `max_width`, `min_height`, `max_height` | dimension: finite, within `[0, 1,000,000]` logical pixels | none |

- **Where they are written.** They are written in style entries and modifiers, such as `Text(task.title).grow(1)`, with a number literal or a number token ([RFC 0008](0008-theme-tokens.md)).
- **Errors.**
  - A value out of range, including a negative one, produces `style.value`.
  - Another kind of value or a tuple produces `style.signature`.
- **No arguments.** Elements take no named argument for them. A value is a number literal, or a number token reference that is resolved in the element's active theme each time a frame is prepared, so a theme switch can change it ([RFC 0008](0008-theme-tokens.md)).
- **Flattening.** They follow the flattening rules of [RFC 0002](0002-wf-style-and-modules.md): a later write wins for each property, and `use` overlays the properties that the style sets.

### Flex sizing

- **Flex items.** Every element is a flex item of its parent `Column` or `Row`, and every view root is a flex item of the window's root column.
- **Main axis.** The main axis is vertical in a `Column` and horizontal in a `Row`.
- **CSS semantics.** Sizing follows CSS Flexbox as Taffy implements it, without wrapping into several lines.
- **Borders.** A `border` is drawn inside the box ([RFC 0002](0002-wf-style-and-modules.md)) and takes no layout space. Weft gives Taffy a zero border, so a border changes no size, base size or content width.

| Rule | Behavior |
| --- | --- |
| **Base size** | The item's `height` in a `Column` or `width` in a `Row`. Without one, its content size along the main axis (CSS `flex-basis: auto`). A base size is never below the item's padding along the main axis. |
| **Grow** | When the base sizes leave free space on the main axis, each item with a positive `grow` gets a share of that space in proportion to its `grow`. When the factors add up to less than 1, the items share only that fraction of the free space: a single item with `grow: 0.5` takes half of it. |
| **Shrink** | When the base sizes overflow the main axis, each item gives up space in proportion to its `shrink` times its inner base size, which is its base size without padding. |
| **Automatic minimum** | Without `min_width` in a `Row` or `min_height` in a `Column`, an item does not shrink below its automatic minimum size. That size is its min-content size along the main axis, capped by its `width` or `height` and by its `max_width` or `max_height` on that axis. |
| **Bounds** | `min_*` and `max_*` clamp the border-box size on both axes. They apply after `width`, `height`, `grow`, `shrink` and `align: stretch`. When a minimum exceeds a maximum, the minimum wins. |
| **Cross axis** | `align` keeps its meaning. An item that is not stretched takes its own size on the cross axis. For a label, that is its fit-content width (**Label measurement**). For a `Row`, see **Rows sized by their content**. |
| **Free space** | When no item grows, the items stay centered on the main axis, as today. |

Consequences of these rules:
- `min_width: 0` in a `Row` lets an item shrink below its min-content width.
- `width: 0` with `grow: 1` on several items of a `Row` gives them equal shares of the free space. Their widths are equal when their horizontal paddings are. In a 100-pixel `Row` with `gap: 0`, a `Text` and a default `Button`, each with `width: 0` and `grow: 1`, get 42 and 58 pixels, because the button's base size is its padding of 16.
- When the grow or shrink factors of a line add up to less than 1, Taffy 0.16 subtracts the line's total gap once more from the fractional share, and Weft keeps that result. In a 100-pixel `Row` with `gap: 20`, two items with `width: 0` and `grow: 0.25` get 10 pixels each, where CSS gives 20. Without a gap, the result matches CSS.

### Rows sized by their content

- **Width.** A `Row` without `width` whose parent only offers it space is as wide as its items' base sizes, its gaps and its padding add up to, but at least its own `min_width`, even when the offer is smaller. Taffy sizes a single-line flex container this way.
  - A parent only offers space when it neither stretches the row nor sets its width by flexing: the row is an item of a `Column` whose `align` is not `stretch`. A view root is such an item, because the window's root column centers it.
  - The row's items then do not shrink. A label in it wraps only within a width that the label sets itself, with `width` or `max_width`. For example, a view root `Row { Text("several words ...") }` keeps the text on one line in a narrow window.
  - A label is not affected: without a `Row` around it, it takes its fit-content width.
- **Bounded rows.** A row whose width is set is bounded. When its items do not fit, they can shrink and their labels can wrap: an item with `shrink: 0` keeps its base size, and a label wraps only below its natural width. The width is set by:
  - the row's own `width` or `max_width`;
  - stretching, as an item of a `Column` with `align: stretch`;
  - flexing, as an item of a `Row`. The outer row gives it a width from its base size, its automatic minimum and the free space: in a 60-pixel `Row`, an inner `Row` with `min_width: 0` is narrowed to 60 pixels, and its label wraps.

### Label measurement

A `Text` or `Button` label is measured during layout. For its text, font size and weight, the host reports three measures:
- **Natural size:** the text broken only at line breaks it contains.
- **Min-content width:** the width with every soft wrap opportunity taken.
- **Height at a width:** the height of the text wrapped at a given width.

The label's content width depends on how its width is set:

| Case | Content width |
| --- | --- |
| The layout fixes its border-box width, through `width`, `align: stretch` or flexing in a `Row` | the content width of that box |
| The width is not fixed | its natural width, limited by the content width that its parent offers but not below its min-content width. In terms of these three widths, this is `min(natural, max(min_content, offered))`. |
| An ancestor is measuring its own min-content or natural size | the label's min-content or natural width, respectively |

Rules that follow from this:
- **Height.** The content height is the height of the text wrapped at its content width.
  - A `height` sets the label's preferred height instead, as for any element.
  - In a `Column`, the automatic minimum still uses the content height. A label with `height: 100` whose wrapped text is 60 high therefore shrinks only to 60 in a 40-pixel column, unless `min_height` is set.
  - `min_*` and `max_*` clamp the border box.
- **Natural height.** At a content width at or above the natural width, the height is the natural height, even when both widths are 0.
- **Own bounds.** In the second and third cases, the label's own `min_width` and `max_width`, converted to its content box, also limit the content width, with the minimum winning. A parent that measures the label therefore gets at most its `max_width`, as for a CSS intrinsic size contribution, unless its `min_width` or its horizontal padding is larger.
  - In a `Row`, a label whose base size comes from its content, rather than from its `width`, therefore has a base size of at most its `max_width`, with the same exceptions. CSS limits only the hypothetical size and keeps the larger base size. The difference shows when the row shrinks: such a label gives up less space than it would in CSS. It also shows when the grow factors of a line add up to less than 1 and the row has a gap, as described above: the label grows from its capped base size and can end up narrower than its `max_width`, where CSS would freeze it at its `max_width`.
- **Line breaks.** Lines break where the host's text engine allows a break. The system text engine uses Parley's default line breaking, which does not split a word.
- **Overflow.** Text that does not fit its box, such as a word wider than the box, overflows and is clipped to the content rectangle, as today.
- **One pass.** A frame is laid out once. The wrap pass and the second layout are removed.

### Painting

- **Line breaks.** A label is painted with its final content width before rounding: the unrounded width of its border box after layout, minus its horizontal padding, and never below 0. The renderer breaks and aligns its lines within that width, so rounding the layout to whole pixels cannot add, remove or move a line break.
- **Position and clipping.** These come from the rounded content rectangle, as today.

### Host measurement contract

- **Thread.** The host measures text only on the thread that prepares the frame.
  - Layout trees deeper than 32 levels are laid out on a worker thread. That worker sends each measurement request to the preparing thread and waits for the answer.
  - Hosts therefore need no thread-safe text engine.
- **Queries.** The host's existing measurement call, which takes an optional maximum width, answers all three measures:
  - without a maximum width, it returns the natural size;
  - with a maximum width of 0, it takes every soft wrap opportunity. It returns the min-content width as its width, and the height of the text wrapped at width 0 as its height. The engine uses this one answer twice: for the min-content width, and as the height at a content width of 0 when the natural width is positive;
  - with a positive maximum width `w`, it returns the size of the text wrapped at `w`, and the engine uses its height.
- **Negative widths.** A content width below 0, which padding wider than the box gives, counts as 0. The host is never asked for a negative width.
- **How often.** In one frame preparation, the engine asks the host, for each label occurrence (each rendered `Text` or `Button`), for:
  - its natural size once;
  - the zero-width answer once;
  - its height at most once for each distinct positive width below its natural width at which layout uses the height.
- **Heights not asked for.** Layout does not use a label's content height in these cases, so the engine does not ask for it:
  - the height is already fixed, by the label's own `height` or by its parent;
  - layout asks only for the label's width, as for its automatic minimum in a `Row`.

  The automatic minimum in a `Column` uses the content height. A label with `height` and without `min_height` in a `Column` is therefore measured for height.
- **Limit.** A label occurrence that needs more than 16 distinct positive widths below its natural width in one preparation fails the frame with an error naming the element. One preparation therefore calls the host at most 18 times per label occurrence. Painting lays out each label once more.
- **Validation.** Every measure is validated as today: finite, and within `[0, 1,000,000]` logical pixels per axis. An invalid measure fails the frame.
- **Order.** The engine takes and validates every label's natural size and zero-width answer before layout starts, so an invalid one fails the frame before layout.
- **Failure.** After an invalid measure or a label over the limit, the engine makes no further host call for the rest of the layout. Every later height request at a positive width below a label's natural width gets the label's natural height, even at a width measured before the error. The other requests still use the measures taken before layout: widths, the natural height, and the zero-width height at a content width of 0. The layout worker of a deep tree therefore always finishes. The frame then fails with the first error. The submitted frame and the submitted input stay as they were, and a later preparation can succeed.

### Debug output

- **`weft snapshot --node`.**
  - `style` gains `grow` and `shrink`, with their effective values (`0` and `1` by default).
  - It also gains `min_width`, `max_width`, `min_height` and `max_height`, which are `null` when unset.
  - `--explain` accepts the six property names. `schema_version` stays 1.
- **`weft ir`.** It prints the six properties in style slots. A program that uses none of them prints byte-identical output.

## 3. Alternatives Considered

- **Extending the wrap pass.**
  - Labels in a `Row` could still not shrink, because their min-content width would stay their natural width.
  - Frames would still need a second layout, and the rounding gap would remain.
- **A `basis` property or a `flex` shorthand.** `width` and `height` already act as the base size, and `width: 0` with `grow: 1` gives equal shares. A `basis` can follow.
- **`justify`, `align_self`, wrapping into several lines.** The M3b checklist does not need them.
- **Named arguments.** Reactive `grow` and the other properties would add six arguments to every element. Static styles cover the layouts in view.
- **Breaking lines in the engine from word widths.** The engine would break lines differently from the renderer whenever shaping joins or adjusts glyphs across a break opportunity. Measuring and painting with one text engine at one width keeps them identical.
- **Calling the host from the layout worker thread.** That would require a thread-safe text engine from every host. Relaying the request keeps the current host contract.
- **A larger limit on distinct widths, or none.** Common layouts need three or fewer per label. A fixed limit bounds the host calls of one frame preparation at 18 per label occurrence: the natural size, the zero-width answer and 16 heights. Painting lays out each label once more.
- **Rows that fit their parent.** Making a `Row` sized by its content fit the space its parent offers, as CSS fit-content sizing does, would need a second layout pass or changes to Taffy. Stretching, flexing in a parent `Row`, `width` and `max_width` bound a row today.

## 4. Compatibility & Migration Impact

- **Layout.** Layouts change only where content did not fit.
  - Labels wrap at the width their parent offers instead of overflowing it.
  - Items of a bounded `Row` shrink down to their min-content widths.
  - A layout in which every label fits on one line keeps its geometry.
  - No grammar changes, and programs that use none of the new properties are otherwise unaffected.
- **Engine goldens.**
  - The `counter_560x380_*` goldens stay identical.
  - `counter_320x240_initial.golden` records a card wider than its 320-pixel viewport, because the title cannot wrap today. Under this RFC the card narrows and its title wraps, so that golden is regenerated and its diff reviewed.
- **Tests.** Engine tests that rely on the old measurer contract change:
  - the wrap-pass test `wrapped_labels_follow_their_padded_width_and_reactive_parent`;
  - the deterministic test measurer, which breaks at spaces after this RFC.
- **Workspace-internal APIs.**
  - The engine's text measurement keeps its signature, but a maximum width of 0 now asks for the min-content width and the height at width 0, so every host and test measurer must answer it that way.
  - `weft-layout` measures leaves through a callback and relays measurement requests from its worker thread.
  - `DrawText` in `weft-render` carries the measured width.
- **Output.** The snapshot JSON changes only additively, under schema version 1.
- **Documents.**
  - The style table and defaults in `docs/language.md` and its translation change with the implementation.
  - So do the known limitations in `docs/architecture.md` and its translation, and the label measurement text and limits table in `docs/threat-model.md`.

## 5. Acceptance Tests

- **Compiler.**
  - The six properties in style entries and modifiers on all four elements.
  - `style.value` for a negative value and for a value above 1,000,000.
  - `style.signature` for a color, a name and a tuple.
  - Later writes and `use` overlays.
- **Layout** (`weft-layout`).
  - Grow shares by factor, including factors that add up to less than 1: without a gap, and with the 10-pixel shares of `gap: 20` (**Flex sizing**).
  - Shrink weighted by inner base size, with unequal paddings.
  - The automatic minimum, and `min_width: 0` below it.
  - Bounds on both axes, with the minimum winning over the maximum.
  - Equal shares from `width: 0` and `grow: 1`, and the 42 and 58 pixels of two such items with horizontal paddings 0 and 16 in a 100-pixel row.
  - A view root with `grow: 1` filling the window height.
  - A `Row` without `width` in a `Column` that does not stretch it keeps the sum of its items' base sizes when the column offers less. With `max_width` it is bounded, and its items shrink. An inner `Row` with `min_width: 0` that is the only item of a 60-pixel `Row` gets 60 pixels, and its items shrink.
- **Engine**, with a deterministic measurer that breaks at spaces:
  - **Wrapping by parent.**
    - A long `Text` view root wraps at the viewport width.
    - A long `Text` in a `Column` with a `width` and `align: start` or `align: center` wraps at the column's content width.
    - With `align: stretch` it wraps as before.
  - **A `Row` with a growing `Text` and a `Button`**, stretched by a `Column` whose `width` a click changes.
    - The text takes the free width, and it wraps when the click narrows the column.
    - A two-word `Button` with `shrink: 0` keeps its natural width, while one with the default `shrink` can wrap.
    - A one-word `Button` never narrows below its word.
  - **A `Row` view root without `width`** that holds a long `Text` keeps the text on one line in a narrow viewport. A `Text` with `max_width` in that row wraps within its maximum. The same row with `min_width: 0`, as the only item of a 60-pixel `Row`, wraps its text at 60 pixels.
  - **Box sizes.**
    - A word wider than its box overflows, and the box keeps its assigned width.
    - A label with `height: 100` whose text wraps to 60 keeps 100 in a `Column` with room. In a 40-pixel `Column` it shrinks only to 60, and to 40 with `min_height: 0`.
    - `max_width` on a `Text` wraps it within the maximum.
    - A label whose content width is 0, such as one with `width: 8` and `padding_x: 4`, takes the height of its text at width 0, and the element after it is placed below that height.
    - Adding a `border` to the items of a `Row` changes neither their widths nor their labels' wrap widths.
  - **Measurement count.** A counting measurer shows:
    - one natural measurement per label;
    - one zero-width measurement per label, which also gives the height at a content width of 0 when the natural width is positive;
    - at most one height measurement per distinct positive width;
    - no height measurement at or above the natural width;
    - no height measurement for a label with `height` in a `Row`, or with `height` and `min_height` in a `Column`, and one for a label with `height` and without `min_height` in a `Column` whose text wraps.

    A unit test of the measurement cache shows that the 17th distinct positive width fails the frame.
  - **Thread.** In a layout deeper than 32 levels whose innermost label wraps, every measurement runs on the preparing thread. The measurer records thread ids.
  - **Painting.**
    - A label with a fractional flexed width paints with its unrounded content width. At that width, the deterministic measurer gives the same number of lines as the label's measured height.
    - A short centered label that grows in a wide `Row` paints with the full width it was given.
  - **Invalid measures.** An invalid measure returned during layout fails the frame with the existing error. In a layout deeper than 32 levels, the measurer returns an invalid height while another label still needs a measurement: the frame fails with that first error, the host gets no further call, and the worker finishes. Either way, the submitted frame and input are unchanged, and a later preparation with valid measures succeeds.
- **Render** (`weft-render`, with system fonts).
  - Take a two-word label and the unrounded width at which it breaks into two lines. Two `DrawText` commands with the same rounded rectangle, whose wrap widths lie just below and just above that width, lay out on the paint path to two lines and to one line (Parley's `Layout::len()`). At the same two widths, `TextEngine::measure` reports the height of two lines and of one line, rounded up as it rounds today. A renderer that broke lines at the rectangle's width would give both commands the same line count.
  - `measure` with a maximum width of 0 returns the width of the widest word and the height of one word per line.
  - **Goldens.** The `counter_560x380_*` goldens stay identical. The diff of the regenerated 320x240 golden is limited to the card's width, the title's line count and the positions that follow from them.
- **CLI.**
  - Snapshot `style` fields and `--explain grow`.
  - `weft ir` for the six properties.
  - Byte-identical `weft ir` output for the unchanged sources of `examples/counter` and `examples/checklist`.
- **Native.** `weft run` and `weft dev` with a program whose view root holds a long `Text`, and a `Column` with a `width` that stretches a `Row` with a growing `Text` and a `Button`.
  - Resized from wide to narrow and back, the view root's text rewraps and recovers, and the row's text stays wrapped within the column.
  - Record the OS and GPU backend.
  - The M3b checklist repeats this test after it adopts the new properties.
