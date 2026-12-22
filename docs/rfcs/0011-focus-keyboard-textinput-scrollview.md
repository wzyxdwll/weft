# RFC 0011: Focus, keyboard input, TextInput and ScrollView

- **Status**: Implemented
- **Author(s)**: Weft contributors
- **Created**: 2026-12-08
- **Target Milestone**: M3c

## 1. Problem

A running program reacts only to the pointer:

- **Keys.** The host handles a single key: Escape, which closes the window. It drops modifier changes, IME events and the mouse wheel, and never allows IME.
- **Targets.** Buttons are the only hit targets, and nothing can hold keyboard focus.
- **Text entry.** No element accepts text. Element arguments cannot write state: only an assignment inside an action writes a `state` field, and only in the component instance that wrote the action.
- **Overflow.** Layout has no overflow handling and the display list has no clip. Content taller than the window is cut off at its edge and cannot be reached.

The M3c definition of done is the roadmap's Todo app, which types new items, scrolls long lists and toggles completion, in a light and a dark theme. It needs:
- focus with keyboard activation;
- a single-line text input with IME;
- a vertical scroll container.

Two constraints shape the design:

- **The engine dependency gate.** `weft-engine` cannot depend on `winit` or `parley`. Focus, editing and scrolling semantics live in the engine, so the host must translate window events and answer text-geometry queries.
- **No timers.** The event loop sleeps until an event arrives (`ControlFlow::Wait`), so nothing animates. The caret does not blink, and scrolling is not smoothed.

## 2. Proposed Semantics

### Overview

- **Two elements.** `TextInput` edits one line of text. `ScrollView` stacks its children like a `Column` and scrolls them vertically.
- **A controlled input.** `TextInput(value, on_change: |text| { ... }, on_submit: { ... })` does three things:
  - it shows `value`;
  - it proposes every edit to `on_change` as the whole new text;
  - it runs `on_submit` on Enter.

  `TextInput(bind: draft)` is sugar for `TextInput(draft, on_change: |text| { draft = text })`, for a `string` `state` field of the enclosing component.
- **Focus.**
  - Buttons and text inputs take focus.
  - A press on a text input focuses it, and a press on no target clears focus. A press on a button leaves focus alone.
  - Tab and Shift+Tab move focus in paint order.
  - Enter and Space activate a focused button.
  - Escape clears focus. With nothing focused, it closes the window when the app has `exit_on_escape` on ([RFC 0010](0010-embedding-api-and-host-bridge.md)).
- **Editing.** The caret moves by Unicode scalar values. IME preedit text is shown inline and underlined, and a commit inserts its text.
- **Scrolling.** The wheel scrolls the topmost scroll view under the pointer or, when that one cannot move that way, the nearest enclosing scroll view that can. Painting and hit testing are clipped to every enclosing scroll view.
- **Reload.** Committing a reload clears focus, the edit state and every scroll offset.

**Not in M3c** (M5 or later):
- editing: selection, the clipboard, undo, moving by word or grapheme, multi-line text;
- visuals: a blinking caret, scrollbars, smooth scrolling, focus styles;
- scrolling horizontally or with the keyboard;
- a focus tree with scopes or a custom order;
- accessibility;
- two-way binding of component props.

### Elements and arguments

| Element | Positional | Named arguments | Children |
| --- | --- | --- | --- |
| `TextInput` | exactly 1 (the value), or none with `bind` | `bind`, `on_change`, `on_submit`, `placeholder` | no |
| `ScrollView` | none | `gap`, `padding`, `align`, `width`, `height` | yes |

- **The value** is a `string` expression. Another type produces `type.mismatch`. The value and the placeholder are evaluated in every frame, as labels are.
- **Arity.** A `TextInput` with neither a value nor `bind`, or with more than one positional argument, produces `element.arity`.
- **`on_change`** takes either of two values. Any other value produces `action.context`.
  - An action block with one parameter. The parameter receives the proposed text as a `string`.
  - A forwarded callback `prop` of type `action(string)`.

  A block with another parameter count, or a forwarded callback of another type, produces `type.mismatch`.
- **`on_submit`** takes what `on_click` takes: an action block without parameters, or a forwarded callback `prop` without parameters.
- **`placeholder`** is a `string` expression.
- **`ScrollView`** takes the arguments of a `Column`, with the same types, checks and defaults.
- **Children** on a `TextInput` produce `element.children`.
- **Names.**
  - `TextInput` and `ScrollView` join the built-in element names that a component cannot take (`name.duplicate`).
  - `bind`, `on_change`, `on_submit` and `placeholder` join the argument names that `argument.unknown` recognizes. On any other built-in element, they produce `argument.unsupported`.
- **Styles.**
  - A `TextInput` accepts the properties that apply to all elements, plus `size`, `color` and `bold`. `hover_bg` stays `Button`-only (`style.target`).
  - A `ScrollView` accepts the properties of a `Column`.
- **Action blocks** are allowed in `on_change` and `on_submit` as well. Elsewhere, they still produce `action.context`.

### `bind:`

`TextInput(bind: name)` binds the input to a `string` `state` field of the component that writes the element. That is the author, as for callbacks: in slot content, the component that wrote the slot content. The compiler lowers it to `TextInput(name, on_change: |text| { name = text })`.

- **The target** must be a bare name.
  - An unknown name produces `name.undefined`.
  - A name that resolves to anything other than a `state` field produces `bind.target`. That includes a `prop`, `derived` or `inject` field, a loop variable and a pattern binding.
  - Any other expression produces `bind.target` too, such as `draft.title` or `"text"`.
  - A `state` field whose type is not `string` produces `type.mismatch`.
- **Conflicts.** `bind` together with a positional value, or together with `on_change`, produces `bind.conflict` at the `bind` argument. `on_submit` and `placeholder` combine with `bind`.
- **Lowering.**
  - The value reads the field, with the span of the name.
  - The synthesized action has one parameter, `text: string`, and one statement, which assigns the parameter to the field.
  - The action, its parameter and its statement carry the span of the whole `bind` argument.
  - The lowered form refers to the field and the parameter by their resolved ids, not by name. So it binds a field named `text` correctly, and in slot content it assigns the author's field. The parameter is exempt from the name rules for action parameters.
- **`weft ir`** prints the lowered form. When no field, loop variable or pattern variable named `text` is in scope, it equals the IR of the hand-written form apart from spans. Otherwise the hand-written form is rejected (`name.duplicate`), and the lowered form equals the IR of a hand-written form with another parameter name, such as `|proposed| { draft = proposed }`, apart from spans and the parameter's printed name. The lowered parameter keeps the name `text`, and ids keep it apart from the field.

### Focus

- **Focusable occurrences.** Every `Button` and `TextInput` occurrence of the submitted frame can take focus, including an occurrence that a scroll view clips out of sight. At most one occurrence has focus.
- **Identity.** Focus records its occurrence as a press does ([RFC 0007](0007-components-and-control-flow.md)): the generation, the owning instance, the lexical element site and the keys of the enclosing loops.
  - A submitted frame that no longer contains the focused occurrence clears focus.
  - So focus follows a keyed item that moves, and is lost when its item is removed or its `if` branch closes.
- **Order.** The focus order is the paint order of the submitted frame: the preorder of the rendered element tree, which is the order of the snapshot index.
- **Tab** focuses the next occurrence in order, and **Shift+Tab** the previous one. Both wrap around. With nothing focused, Tab focuses the first occurrence and Shift+Tab the last. In a frame without focusable occurrences, both do nothing.
- **Presses.** A left-button press, while clicks are not suspended for a DPI change, changes focus by what it hits:
  - **a `TextInput`:** focuses it and places the caret (**Editing**);
  - **a `Button`:** leaves focus where it is, so an input keeps focus while its Add button is clicked;
  - **no target:** clears focus.
- **Escape** clears focus (**Keys**).
- **The focus ring.** The focused occurrence paints a ring right after its own paint commands. It is a `StrokeRoundedRect`:
  - 2 logical pixels wide, in the `accent` color of the occurrence's active theme;
  - on the border box grown by 3 logical pixels on every side;
  - with the element's corner radius plus 3, or 0 when that radius is 0.

  Like the element's other commands, the ring is clipped by enclosing scroll views.

### Keys

The host passes every key press to the engine, with its logical key, its text, the modifier state and its repeat flag. It ignores releases, and the synthetic presses that winit reports when the window gains focus.

| Key | Nothing focused | `Button` focused | `TextInput` focused |
| --- | --- | --- | --- |
| Tab, Shift+Tab | focus the first or the last | focus the next or the previous | focus the next or the previous |
| Enter | nothing | run `on_click` | run `on_submit` |
| Space | nothing | run `on_click` | insert the key's text |
| Escape | not consumed | clear focus | clear focus |
| Left, Right, Home, End | nothing | nothing | move the caret |
| Backspace, Delete | nothing | nothing | delete |
| Any other key with text | nothing | nothing | insert the text |

- **Space** in an input inserts the key's text, as any key with text does. That text is usually a space, but a dead key pressed before it can change it. On a focused button, the logical Space key activates it.
- **Repeats.**
  - Repeated presses of Enter, of Space on a focused button, and of Escape do nothing. A repeated Escape is still consumed, so holding Escape never closes the window after a blur. A first press of Escape with nothing focused is not consumed.
  - Tab, the caret keys, the deletion keys and keys with text, including Space in an input, act on every repeat.
- **Modifiers.**
  - Shift reverses Tab. Other modifiers do not change the named keys.
  - Text is inserted unless Super is held, or Ctrl is held without Alt. This blocks shortcuts such as Ctrl+A and Cmd+A. It keeps AltGr, which winit reports without Ctrl or Alt, and Windows' Ctrl+Alt form of AltGr. It also keeps Option on macOS.
- **Keys taken by the IME.**
  - A key that the platform reports as processed by the IME is consumed and does nothing. On Windows, winit reports it as `NamedKey::Process`, without text.
  - While the focused input shows a preedit (**IME**), every key press is consumed and does nothing, Escape included, as browsers ignore key events during composition. The IME's own events edit the text.
- **Escape and closing.**
  - The engine reports whether it consumed a key. The host closes the window on an Escape that the engine did not consume, when `exit_on_escape` is on.
  - `weft run` and `weft dev` turn it on. So a first Escape clears focus, and a second one closes the window.
- **Missing actions.** Enter and Space do nothing on a button without `on_click`, and Enter does nothing on an input without `on_submit`.
- **DPI changes.** Keys are not suspended while clicks are, because they do not depend on the hit map.
- **Activation** runs the action of the focused occurrence as a click on it would:
  - as an outer action, with the loop bindings that the submitted frame displays;
  - with the same limits and error reporting;
  - with the same host event delivery ([RFC 0010](0010-embedding-api-and-host-bridge.md)).
- **Other keys** do nothing, including Up, Down, Page Up and Page Down.

### Editing

The focused `TextInput` has an edit state:
- the **edit text**, which the caret and edits refer to;
- the **caret**;
- the **composition** (**IME**);
- a horizontal **text offset** (**TextInput layout and painting**).

**The caret** is a position between the Unicode scalar values of the edit text, from 0 to its length.
- **Keys.** Left and Right move the caret by one scalar. Home and End move it to the ends. None of them moves past an end.
- **Presses.** A press on an input first focuses it, or cancels its composition and refreshes it when it already has focus. It then places the caret at the boundary of the edit text nearest to the press. The engine finds it on the edit text laid out as a displayed line (**TextInput layout and painting**), at the current text offset, through the host's text queries (**Engine and host**). When the edit text is empty, the caret is 0 and the host is not asked.
- **Grapheme clusters** are not considered. Left can stop inside a cluster, such as an emoji sequence, and the drawn caret then stays at the cluster's edge.

**The current value** of an input occurrence is its value expression evaluated now, in the author instance, with the loop and pattern bindings that the submitted frame displays. When the evaluation fails, the error is reported as an action error, and the value that the last submitted frame evaluated for the occurrence is used instead.

**A refresh** compares a value with the edit text. When they differ, the edit text becomes that value, the caret moves to its end, and an open composition is canceled (**IME**).
- **Focus** sets the edit text to the current value, with the caret at its end.
- **Edits, presses and the start of a composition** refresh with the current value first.
- **A submitted frame** refreshes with the value that its preparation evaluated, and displays the result.

**Edits** are insertions and deletions.
- **Insert** puts text at the caret and moves the caret past it.
  - Control characters (Unicode category `Cc`, which includes LF and CR) are removed from the text first.
  - An insertion of nothing is no edit.
- **Backspace** removes the scalar before the caret, and **Delete** the scalar after it. At the start or the end of the text respectively, it is no edit.

**Proposals.** Each edit builds the proposed text from the edit text and calls `on_change` once with it.
- The call is an outer action in the author instance, with the bindings that the submitted frame displays, and with the limits, error reporting and host event delivery of a click ([RFC 0010](0010-embedding-api-and-host-bridge.md)). A forwarded callback receives the proposed text as its argument.
- After the call, the edit text is the proposal, with the caret after the insertion or at the deletion. The next refresh shows whether the program kept it.
- Without `on_change`, the input ignores edits. The caret still moves.
- An edit is ignored when its proposed text would exceed 1 MiB of UTF-8, the single-string limit. The engine computes that length before it copies any text (**Limits**).

So:
- two edits that arrive before the next frame both apply when the current value already shows the first one kept. A value that reads `state`, as `bind` does, shows it. A value that depends on a loop or pattern binding, directly or through a `prop`, does not: the binding keeps its submitted value until the next frame, so the refresh before the second edit drops the first. Such an input keeps its text in local `state` with `bind`, and reports it through a callback;
- an edit or a composition after an action that changed the value applies to the new value, such as typing right after an `on_submit` or an Add button's `on_click` cleared the draft;
- focus that returns before a frame reads the current value, so no kept keystroke is lost;
- a handler that changes or rejects a proposal moves the caret to the end at the next refresh;
- so does a host write to a root prop that the value reads, once the write applies;
- a value that only an asynchronous host round trip updates lags behind the edits, and keystrokes typed before the host answers are lost. Programs keep the text in local `state`, as `bind` does, and pass it to the host on submit.

**`on_submit`** runs on Enter, without parameters. It reads the state that earlier `on_change` calls wrote.

### IME

- **Allowing IME.** The host allows IME (winit `set_ime_allowed`) exactly while a `TextInput` has focus.
- **Composition.** A preedit event with text starts a composition in the focused input, or updates the open one. With no input focused, preedit and commit events are ignored.
  - **Start.** Before a composition starts, the engine refreshes the edit text with the current value (**Editing**). So a composition that starts right after an `on_submit` or an Add button cleared the draft builds on the cleared draft.
  - **The preedit** is the event's text, with an optional cursor: a byte range within it. A cursor range that is reversed, lies outside the preedit, or does not fall on char boundaries counts as no cursor. The preedit is displayed at the caret and underlined. It is not part of the edit text.
  - **Keys.** While a preedit is shown, key presses are consumed and do nothing (**Keys**).
  - **An empty preedit** clears the preedit, and the composition stays open, so a commit that follows inserts into the same input. A key press while the preedit is empty ends the composition, and then acts as it does outside one. winit's macOS and X11 backends can end a composition this way, with an empty preedit and no commit.
  - **Disabled and Enabled** end the composition and clear the preedit.
- **Commit.** A commit inserts its text into the focused input as an edit (**Editing**), and ends the composition. A commit outside a composition inserts too, as dead keys and IME punctuation can commit without a preedit.
- **Cancellation.** These cancel an open composition:
  - a focus change;
  - a press on the focused input;
  - a refresh that replaces the edit text (**Editing**), including the refresh before a commit;
  - a committed reload.

  Canceling drops the preedit and ends the composition. The host then asks the platform to end its composition: it disallows IME and, while an input still has focus, allows it again.
- **Draining.** A cancellation also starts a drain. The platform can still deliver the canceled composition's commit, and winit's Wayland backend reports the Disabled and Enabled events of the toggle before such a commit. During a drain, the engine discards every commit, including one whose own refresh canceled the composition. The drain ends:
  - when a preedit event with text reaches the focused input, which starts a new composition there;
  - when a Disabled event follows an Enabled event that arrived during the drain, as at the end of a Windows composition.

  So text that was shown as a preedit in one input is inserted only where it was shown: never into another input, and never at another caret position. A commit that was never shown as a preedit inserts at the caret of the focused input, as a direct commit does, wherever the platform began its composition. During a drain, such a commit is discarded, so IME punctuation typed right after a cancellation can be lost.
- **The caret during composition** is drawn at the start of the preedit's cursor range. Without a cursor, it is not drawn.
- **The IME cursor area.** The anchor of the focused input is:
  - the left edge of the content box, while the placeholder is shown;
  - the place after the preedit, during a composition without a cursor;
  - the drawn caret otherwise.

  The IME cursor area of a submitted frame is the anchor's rectangle, 2 logical pixels wide and as high as the line box, in logical window coordinates. It is placed after the text offset and the offsets of enclosing scroll views, and intersected with the input's content box and with the viewports of enclosing scroll views as plain rectangles. When the intersection is empty, the frame has no area.

  The host tracks the platform's Enabled and Disabled events apart from Weft's focus. While the platform IME is enabled, it sends the latest submitted area, when there is one (winit `set_ime_cursor_area`):
  - on the Enabled event;
  - after a submitted frame whose area differs from the last one sent;
  - after a submitted frame that commits a new scale factor, even when the logical area is the same, because winit converts it to physical pixels when it is sent.

  It sends nothing between Disabled and the next Enabled, as winit asks. Placing the candidate window over the preedit span waits for M5.

### TextInput layout and painting

- **Size.** A `TextInput` lays out as a leaf with a fixed content size, whatever its text: `10 × size` logical pixels wide and `ceil(1.25 × size)` high.
  - `width`, `height`, padding and the flex properties apply as to any element.
  - Its min-content size is that content size plus its padding. Its automatic minimum size follows [RFC 0009](0009-flex-sizing-and-text-measurement.md): the min-content size along the parent's main axis, capped by `width` or `height` and by `max_width` or `max_height` on that axis, and never below its padding. So, as a CSS `input`, it does not shrink below its content width in a `Row` unless its `width`, its `max_width` or `min_width(0)` allows it.
- **Defaults.** A property that is not set comes from a token of the active theme:

  | Property | Default |
  | --- | --- |
  | `bg` | `surface` |
  | `border` | width 1, color `border` |
  | `radius` | `button_radius` |
  | `padding_x`, `padding_y` | `button_padding` |
  | `size` | `font_size` |
  | `color` | `text` |

  The weight is `regular` unless `bold` is set. The placeholder is drawn in `muted`, and its color cannot be styled in M3c.
- **The line box** is as wide as the content box and `ceil(1.25 × size)` high, centered vertically in the content box.
- **The displayed line** is what the input draws and measures:
  - for an input without focus, its value;
  - for the focused input, the edit text with the preedit inserted at the caret;
  - the placeholder instead, when that text is empty.

  Each mandatory line break (U+000A to U+000D, U+0085, U+2028 and U+2029) becomes a space, so the line lays out as one line with the same scalars as its source. Callbacks and the snapshot keep the source text.
- **Positions.** The engine keeps positions as scalar indexes. It converts them to byte offsets of the displayed line for the host's queries, and converts the answers back. The offsets differ: in `A`, U+2028, `é`, the `é` starts at byte 4 of the source and at byte 2 of the line. This applies to the caret, the preedit and its cursor, and the boundaries that presses return.
- **Painting.** After its background and border, the input paints in this order:
  1. **The text,** with `DrawTextLine`: the displayed line in `color`, or in `muted` when it is the placeholder, on one line, starting at the content box's left edge minus the text offset, centered vertically in the content box, and clipped to it.
  2. **The preedit underline,** with a preedit: for each visual span of the preedit on the line, a fill 1 logical pixel high at the bottom of the line box, in `color`.
  3. **The caret,** when the input has focus and the caret is drawn: a fill 2 logical pixels wide and as high as the line box, in `color`, whose left edge is at the caret's x position.
  4. **The focus ring,** when it has focus.

  The engine intersects the underline and the caret with the content box.
- **x positions** are the host's answers for the displayed line, measured from the line's left edge, minus the text offset. While the placeholder is shown, the caret is at the left edge of the content box, whatever the placeholder's direction.
- **The text offset** keeps the caret in sight. It is 0 for an input without focus, and while the placeholder is shown. Otherwise, each prepared frame adjusts it in two steps, where `w` is the content width and `e` the visual width of the displayed line, including trailing spaces:
  1. it moves the offset by the least amount that puts the caret's left edge within `[0, max(0, w − 2)]`;
  2. it clamps the offset to `[0, max(0, e + 2 − w)]`.

  While the caret is not drawn during composition, step 1 uses the position after the preedit instead.
- **Bidirectional text.** The shaper orders right-to-left runs visually, but positions stay logical. Left and Right move by scalar in logical order, the caret is drawn at the downstream place of its position, and a press yields the nearest logical boundary. At a boundary between runs of different directions, the caret can therefore be drawn at the other run's edge. Complete bidirectional editing waits for M5.
- **Hit target.** A `TextInput`'s hit rect is its border box, as for a button, clipped by enclosing scroll views (**ScrollView**).
- **The pointer cursor.** While the pointer is over a `TextInput`'s hit target, the host shows the text cursor (winit `CursorIcon::Text`). Over a button it shows the pointer cursor, as today, and elsewhere the default cursor.

### ScrollView

- **Layout.** A `ScrollView` lays out its children as a `Column` does, with two differences.
  - Its children start at the top (`justify-content: flex-start`) instead of being centered. So content taller than the view overflows only at the bottom.
  - It is a Taffy scroll container, with `overflow: hidden` on both axes in Taffy 0.16. Its automatic minimum size is therefore 0 on both axes, so in a bounded parent it shrinks below its content.

  As in CSS, a parent sized by its content grows with that content. So a column between the window and the scroll view needs `min_height(0)` or a bounded height.
- **The viewport** is the scroll view's border box, with its corner radius. Borders take no layout space ([RFC 0009](0009-flex-sizing-and-text-measurement.md)), so layout, the scroll range, the clip and scrolling into view all use this one box. The border is painted under the content, as for any element, and padding scrolls with the children, so scrolled content can cover the border.
- **Range.** The maximum offset is `Layout::scroll_height()` of the scroll view's rounded Taffy layout: how far the content, including the bottom padding, reaches below the viewport. Painting checks every range: a range that is not finite, or is negative, fails the frame being painted. `weft snapshot` does not paint, and reports no range.
- **Offset.** Each occurrence has a vertical scroll offset in logical pixels, from 0 to its maximum.
  - Every prepared frame clamps the offset to that frame's maximum.
  - The offset belongs to the occurrence, identified as for focus. An occurrence that a submitted frame no longer contains forgets its offset, and a new occurrence starts at 0.
- **Painting.** A scroll view paints in this order:
  1. its background and border;
  2. `PushClip` with its viewport;
  3. its children, moved up by its offset rounded to a whole logical pixel;
  4. `PopClip`.

  The offsets of nested scroll views add up.
- **Hit testing.**
  - A hit rect inside scroll views moves with their content.
  - A press or hover hits an occurrence only when the pointer is inside its hit rect and inside the rounded viewport of every enclosing scroll view. So a control in a corner that the rounding cuts off cannot be hit.
  - The snapshot's `hit_rect` is the hit rect intersected with those viewports as plain rectangles. An empty intersection leaves no hit rect.
  - A scroll view is not a hit target itself.
- **The wheel.** A wheel event goes to the topmost scroll view that contains the pointer, by the test that hit testing uses: the last such view in paint order. When its offset cannot move in the wheel's direction, the event passes to the nearest enclosing scroll view, and so on outward. When none can move, nothing scrolls. The first view that can move takes the whole event: it moves as far as its range allows, and the rest of the delta is dropped.
  - **Units.** A `LineDelta` of `y` lines scrolls `48 × y` logical pixels. A `PixelDelta` of `y` physical pixels scrolls `y / scale factor` logical pixels.
  - **Direction.** A positive `y` moves the content down and lowers the offset. Horizontal deltas are ignored, and a zero or non-finite `y` does nothing.
  - **Clamping.** The new offset is clamped to the range of the last submitted frame.
  - **Redraw.** The host redraws, and the next submitted frame recomputes hover from the last pointer position, as after any other change.
  - **Suspension.** While clicks are suspended for a DPI change, or while the pointer is outside the window, the wheel does nothing.
- **Scrolling into view.** When Tab or Shift+Tab moves focus, the next submitted frame scrolls each scroll view that contains the newly focused occurrence.
  - The request names that occurrence, and a later Tab replaces it.
  - A left press that is handled cancels it, whatever the press hits, and so does an Escape that clears focus. A press while clicks are suspended, a repeated Escape and an Escape that a shown preedit consumes leave it.
  - The next submitted frame consumes it, and applies it only if the named occurrence is present and still has focus.
  - It goes from the innermost scroll view outward.
  - Each moves by the least amount that brings the vertical extent of the occurrence's border box, grown by 4 logical pixels for the focus ring, within the vertical extent of its viewport, within its range. A box taller than the viewport is aligned with its top. The horizontal extent and the rounded corners do not matter here, and painting and hits still follow the clip.
  - A press never scrolls.

### Frames, staging and reload

- **Staging.** A frame's preparation computes these changes, and its submission commits them:
  - clearing focus from an occurrence that is gone;
  - refreshing the edit text with the frame's value, and the cancellation of a composition that this causes;
  - adjusting the text offset;
  - clamping the scroll offsets and scrolling into view.

  An abandoned preparation leaves focus, the edit state and the offsets unchanged. A pending request to scroll into view waits for the next submitted frame.
- **Input between frames.** Keys, IME events and the wheel act on the last submitted frame, the current edit state and, for edits and presses on an input, its current value (**Editing**). Each change asks the host for a redraw.
- **Reload.** Committing a reload clears focus, the edit state, every scroll offset and a pending request to scroll into view, as it cancels a press ([RFC 0003](0003-hot-reload-state-identity.md)). A rejected reload changes none of them.
- **Window focus.** Losing or regaining window focus does not change Weft's focus. The caret and the ring are still drawn.

### Engine and host

The engine owns the semantics. The host translates window events and answers text queries.

- **The engine**
  - keeps focus, the edit state and the scroll offsets;
  - decides what keys, IME events, presses and the wheel do;
  - builds the paint commands, the clipped hit map, a map of scroll viewports, and the focus order: every focusable occurrence, including one clipped out of sight, with its value expression, its actions and the bindings they read;
  - evaluates the focused input's current value (**Editing**);
  - reports whether IME should be allowed, when the platform composition must be ended, the IME cursor area and the pointer cursor.

  Its input types carry no winit types.
- **Text queries.** `RedrawHost` gains four queries on a displayed line, laid out as `DrawTextLine` draws it: one line, with no width limit and start alignment.
  - the line's visual width, including trailing spaces;
  - the x position of the caret at a byte offset, at its downstream place;
  - the char boundary nearest to an x position, as a byte offset, or no answer when the host cannot lay out the line;
  - the visual spans of a nonempty byte range, as x intervals: the extents of every cluster that contains a byte of the range. So a range inside one cluster, such as a combining mark composed between a letter and another mark, still has a span.

  The engine uses the first, the second and the fourth while it prepares a frame, and the third when a press places the caret, so the press entry point takes the host as well. It rounds an offset that is not a char boundary down to one, and clamps it to the line. The GPU host and the snapshot answer with Parley's geometry on the same layout that `DrawTextLine` draws. Engine tests use a fake with a fixed advance per scalar. Tests with the real text engine need no window.
- **The host** is the winit shell of `weft-host` ([RFC 0010](0010-embedding-api-and-host-bridge.md)). It
  - tracks `ModifiersChanged`;
  - passes key presses with their logical key, text, modifiers and repeat flag;
  - passes IME events, and wheel events with the window's scale factor;
  - passes presses as it does today;
  - after every handled event and every submitted frame, calls `set_ime_allowed` when the wanted state changes, and `set_cursor` when the pointer cursor changes;
  - ends the platform composition when the engine asks, by disallowing IME and allowing it again;
  - sends the IME cursor area as **IME** describes;
  - closes the window on an unconsumed Escape when `exit_on_escape` is on.
- **Rendering.** `weft-render` gains three backend-agnostic paint commands:
  - `PushClip { rect, radius }`;
  - `PopClip`;
  - `DrawTextLine { rect, offset_x, text, font_size, weight, color }`.

  The engine always balances clips. The GPU renderer draws a clip with vello's `push_clip_layer` and `pop_layer`.

### Snapshot and IR

- **Snapshot.** Schema 1 stays: no key is added, renamed or removed.
  - `TextInput` and `ScrollView` appear as tags. A `TextInput`'s `text` is its value.
  - A `TextInput` reports `size`, `weight` and `color` as a button does. Its `paint.hover_background` is null. `--explain` names the tokens of its defaults.
  - A `ScrollView` reports its style as a `Column` does.
  - `hit_rect` is non-null for a `TextInput`, as for a button. Inside scroll views, it is the hit rect intersected with their viewports as plain rectangles (**ScrollView**), and null only when that intersection is empty. A rect that only a rounded corner hides stays non-null, although presses there miss.
  - In a snapshot, all offsets are 0 and nothing has focus.
  - The output for a document without the new elements does not change.
- **`weft ir`.**
  - A `TextInput` prints as `node nN PATH TextInput @a..b value=EXPR [placeholder=EXPR] [on_change=aN] [on_submit=aN] style={...} [bindings=[...]]`.
  - A `ScrollView` prints as a `Column` does.
  - The existing goldens do not change.

### Limits

- **Frame text.** The 512 KiB of label text per frame also covers each `TextInput` occurrence.
  - When the frame is built, an input is charged for the line its value gives: the value, or the placeholder when the value is empty.
  - When the focused input shows a preedit, painting replaces that charge with the length of the composed line.
  - The engine computes each length from the parts, after normalization, before it builds the line or makes any text query.
  - The focus order keeps a copy of each input's value for refreshes. The copy is at most three times the charged length, because normalization displays each line break, of up to 3 bytes, as one space.
- **Proposals** stay within the 1 MiB single-string limit (**Editing**). The engine computes a proposal's length from the borrowed edit text and the borrowed inserted text, without its control characters, before it copies either.
- **Preedit.** A preedit event whose text exceeds 64 KiB of UTF-8 counts as one with empty text: it clears the preedit, and the composition stays active.
- **Presses.** When the edit text exceeds 512 KiB of UTF-8, a press does not query the host. When the boundary query has no answer, the caret does not move either. In both cases it stays where the press's refresh left it, which is the end of the text when the press gave focus.
- **Geometry.** The answers to the queries of frame preparation are validated as label measures are ([RFC 0009](0009-flex-sizing-and-text-measurement.md)): widths and x positions must be finite and within `[0, 1,000,000]` logical pixels, and no span may end before it starts. An invalid answer fails the frame being prepared. A press's boundary query returns a byte offset, which the engine rounds and clamps, or no answer.
- **Retained identities.** Focus, the edit state, the focus order and the scroll offsets retain occurrence identities, with their loop keys, and the focus order retains the bindings that an input's value, `on_change` and `on_submit` read.
  - These are retained allocations, charged as the hit map's are ([RFC 0007](0007-components-and-control-flow.md)): once, shared across these maps and across the submitted and the staged frame, and released when nothing refers to them.
  - This holds for every scroll view, including one without focusable descendants.
- **State size.** Focus, the edit state and the scroll offsets are bounded by the rendered elements of one frame, at most 20,000.
- **The threat model.** IME and key text come from the local platform. These limits bound what the engine builds, keeps and displays from them: a proposal, the preedit it keeps, a press's query and each displayed line. The platform's own event buffers, and the work of translating and filtering them, fall outside them.

## 3. Alternatives Considered

- **Two-way binding as the primitive.** `bind` as the only form, or any element argument writing a field.
  - It would end the rule that only the author's actions assign `state`. Validation, transformation and host writes would need a second path.
  - Modern frameworks mostly offer two-way binding as sugar over a value and a change event: Vue's `v-model` and `defineModel`, Svelte 5's `$bindable`, and Angular's `model()`. `bind` keeps that shape.
- **Two-way binding of component props,** like `defineModel` or `$bindable`, passing a bindable `prop` through components. It needs writable prop references and their reload identity. A later RFC.
- **An uncontrolled input.** The engine would keep the text and report it through `on_submit: |text|`. The program could not clear, prefill or validate the text, and a reload would lose it.
- **Reconciling the edit text only when a frame is submitted.** An edit that arrives after an `on_submit` or an Add button cleared the draft, but before the next frame, would build on the old text and bring it back. A refresh from the current value before each edit costs one expression evaluation, and the engine already evaluates action expressions between frames.
- **Keeping unconfirmed proposals until the next frame.** Comparing the current value with the value last seen, instead of with the edit text, would keep queued edits to a value read through a loop binding. But a handler's rejection would then take effect only at the next frame, so the result of fast typing would depend on frame timing. Comparing with the edit text keeps every value read from `state` exact.
- **Ending a composition when focus moves before its preedit is shown.** winit reports Enabled at the start of each composition only on Windows. On Wayland it reports Enabled whenever IME is allowed, so the rule would drain after every focus change between inputs there. A commit that was never shown counts as a direct commit instead.
- **Committing an interrupted composition** into the input it belonged to, as browsers do on blur. winit 0.30 cannot ask the platform to complete a composition. Its result would arrive later, after other input, at a moved caret or in another input. Discarding it is predictable.
- **Caret affinity at direction boundaries.** Keeping the affinity of a press or a movement would draw the caret where the user clicked in mixed-direction text. It belongs with selection in M5.
- **Parley's `PlainEditor` as the edit state.** It has caret movement, IME composition and geometry. But the engine cannot depend on Parley, and an editor held by the host would split the text between the host and the program.
- **Measuring prefixes for the caret.** The existing `measure_text` seam could place the caret by measuring prefixes. It rounds widths up, and shapes each prefix apart from the line, so the caret would drift. The new queries reuse the drawn layout.
- **Presses that focus buttons,** as browsers on Windows do. A click on Add would take focus from the input, and the user would have to click back to type the next item.
- **Grapheme clusters.** Correct caret movement over emoji and combining marks needs segmentation data in the engine. It waits for M5, with selection.
- **A blinking caret and smooth scrolling.** Both need timers in the event loop.
- **New theme tokens** for focus, the caret, selection or inputs. The existing semantic tokens `accent`, `surface`, `border` and `muted` cover M3c. A richer vocabulary can come with focus styles.
- **Scroll chaining per gesture, scrollbars and keyboard scrolling.** Choosing the target per wheel event is enough for M3c. The rest belongs with M5.
- **A new snapshot schema** with focus and offsets. A headless snapshot has no input, so they would always be empty.

## 4. Compatibility & Migration Impact

- **Names.** A component named `TextInput` or `ScrollView` now produces `name.duplicate`. The repository has none.
- **Escape.** With nothing focused, it behaves as before. With focus, the first Escape clears focus. [RFC 0010](0010-embedding-api-and-host-bridge.md)'s `exit_on_escape` closes the window only on an Escape that the engine did not consume.
- **Existing programs.** A program without the new elements renders the same display lists, IR and snapshots. A focused button adds its ring only after Tab.
- **Crate APIs.**
  - `RedrawHost` gains four required text queries, and `PaintCommand` gains three variants. `weft-engine` and `weft-render` are workspace-internal.
  - There are no new dependencies, and the MSRV does not change.
- **Docs.**
  - `docs/language.md`: the elements, `bind`, the actions, focus and keys, layout, the defaults table, the diagnostics, the limits, and the not-yet-implemented list.
  - `docs/architecture.md`: the snapshot's `hit_rect`, and the engine and host split.
  - `docs/threat-model.md`: the frame text budget, the proposal, preedit and press limits, the validation of text queries, and the retained identities.
  - `ROADMAP.md`: linear Tab traversal moves from M5 to M3c.
  - `AGENTS.md`: the elements, and the smoke rules.

  The zh-CN counterparts need the same changes.

## 5. Acceptance Tests

- **Compiler.**
  - **Diagnostics,** each at its span:
    - `element.arity`: no value and no `bind`; two positional arguments;
    - `type.mismatch`: a non-`string` value or placeholder; an `on_change` block with 0 or 2 parameters; a forwarded `action()` to `on_change`; a `bind` target that is not `string`;
    - `action.context`: a non-block value other than a callback for `on_change`;
    - `bind.target`: a `prop`, a `derived` field, an `inject` field, a loop variable, a pattern binding, and `a.b`;
    - `bind.conflict`: `bind` with a positional value; `bind` with `on_change`;
    - `name.undefined`: an unknown `bind` name;
    - `argument.unsupported`: `bind` or `on_change` on a `Button`, `placeholder` on a `Text`;
    - `element.children`: children on a `TextInput`;
    - `style.target`: `hover_bg` on a `TextInput`, `size` on a `ScrollView`;
    - `name.duplicate`: components named `TextInput` and `ScrollView`;
    - `argument.unknown`: on an unknown element, an argument name that no element uses, but not `bind`, which is now recognized.
  - **IR.** A new golden covers both elements, `bind` and a forwarded `on_change`. `bind` and its hand-written form print the same apart from spans when `text` is free. With a field named `text`, and with `bind: draft` next to an unrelated `state text`, the lowered form equals a hand-written `|proposed|` form apart from spans and the parameter's printed name. The existing goldens stay byte-identical.
  - **The language reference.** The new examples in `docs/language.md` pass `weft check`.
- **Engine,** with a text fake that advances a fixed width per scalar.
  - **Focus.**
    - The order is the preorder, including clipped occurrences. Tab and Shift+Tab wrap, start from nothing, and do nothing without focusable occurrences.
    - Presses: a `TextInput` focuses and places the caret; a `Button` keeps focus; no target clears it; a press while clicks are suspended changes nothing.
    - Focus is cleared when its `if` branch closes and when its keyed item is removed, and kept when its keyed item moves.
    - The ring's commands, with radius 0 and with a positive radius.
  - **Keys.**
    - Every row of the key table, with repeats and modifiers.
    - Space with text other than a space, such as after a dead key, inserts that text; Space on a focused button activates it.
    - Escape: a first press with nothing focused is not consumed; a press with focus clears it and is consumed; a repeat after the blur is consumed.
    - `NamedKey::Process`, and every key during a composition, Escape included, are consumed and do nothing.
    - Activation runs the action with the displayed loop bindings, reports errors and delivers host events as a click does.
  - **Editing.**
    - Every caret and deletion key at both ends.
    - Multi-byte text: `é`, `中`, `👍` and a ZWJ sequence.
    - `Cc` removal and empty insertions; no `on_change`; the 1 MiB limit, checked before the proposal is built.
    - Two edits before a frame both apply with `bind`. With `if some(v) = draft` around `TextInput(v, on_change: |p| { draft = some(p) })` and `draft` set to `some("")`, typing `a` and `b` before a frame leaves `draft` set to `some("b")`.
    - With `draft` set to `"milk"`: an Enter whose `on_submit` adds the item and clears `draft`, followed by `x` with no frame in between, leaves `draft` set to `"x"`. So does a click on an Add button that keeps focus, followed by `x`. Both paths followed by a preedit `zhong`, an empty preedit and a commit of `中`, with no frame in between, leave `draft` set to `"中"`.
    - Typing `a`, Tab away and back, and typing `b`, all before a frame, gives `"ab"`.
    - A rejecting handler and a transforming one move the caret to the end. A controlled input that reads a root prop follows a host write once it applies. `bind` keeps the caret.
    - A value expression that fails between frames reports an action error, and the value of the last submitted frame is used.
    - `bind: text` in slot content: typing changes the author's field.
    - A keyboard edit and an IME commit through a child's forwarded `action(string)` each deliver exactly one host event, under the root prop's name, with the whole proposed text. An inline `on_change` that invokes a bound callback and then fails delivers the event before the error is reported.
  - **IME.**
    - The preedit's display, underline and caret, with a cursor, without one, and with an invalid cursor range.
    - Commit, an empty preedit followed by a commit, Disabled and Enabled.
    - A preedit `a`, an empty preedit, then an ordinary key: the key acts. The same ending with Tab: focus moves, and no drain starts.
    - A commit without an earlier preedit inserts.
    - Cancellation: a composition in A, a press on B, then an empty preedit and a commit. Nothing reaches A or B. The same for a press that moves the caret in A, a frame that replaces A's text, a commit whose refresh replaces A's text, and a committed reload.
    - Draining: after a cancellation, a commit that arrives after a Disabled and an Enabled event is discarded. A new composition with a preedit then works. A direct commit works again after an Enabled and a Disabled event.
    - An Enabled event in A, a press on B before any preedit, then an empty preedit and a commit: the commit inserts into B, as a direct commit.
    - Events with no input focused are ignored.
    - The wanted IME state and the requests to end a composition.
    - The cursor area's rectangle: a long preedit whose cursor is at its end while the insertion point is scrolled out of the input; a focused empty input with a long right-to-left placeholder, where the area is at the content box's left edge; an input partly scrolled out of a scroll view, and one scrolled out entirely, which has no area.
  - **Painting.**
    - `DrawTextLine` geometry, the placeholder, and line breaks shown as spaces in the value, the preedit and the placeholder.
    - After U+2028, a press and an IME cursor map to the right scalar.
    - The text offset keeps the caret in sight, clamps by the visual width, and handles a content box narrower than the caret.
    - Size: in a `Row`, an input with zero padding and a `width` below its content width takes that width.
    - The caret and the underline are clipped to the content box.
    - Display-list goldens for an idle input, a focused input, a composing input and a focused button.
  - **ScrollView.**
    - Layout: content starts at the top; the view shrinks in a bounded parent; a content-sized parent grows.
    - The maximum offset equals `scroll_height()`, including the bottom padding.
    - With a nonzero border and zero padding, the first and the last child can be fully revealed, at an exact fit and with overflow.
    - The wheel: lines, pixels, the sign and clamping; the topmost containing view first, then only its enclosing views; two overlapping sibling views with the front one at its limit and the rear one movable, where the rear offset stays fixed, with and without an enclosing view that can scroll; a pointer outside every viewport; suspension during a DPI change.
    - The offset is clamped again when the content shrinks, and forgotten when its occurrence goes.
    - Clips are balanced and nested, and positions are moved and rounded.
    - Hit testing: a press on the clipped part of a button misses it. A button entirely inside a rounded corner of a viewport cannot be hit, and its snapshot `hit_rect` is non-null. A button scrolled entirely out of the viewport has a null `hit_rect`.
    - Hover is recomputed after a scroll.
    - Scrolling into view: a box above, a box below, a box taller than the viewport, nested views, and room for the ring. A full-width button in a rounded viewport reaches its vertical position, while its painting and its hits still follow the rounded clip.
  - **Staging and reload.** An abandoned preparation keeps the state. A committed reload clears focus, the edit state and the offsets, and a rejected reload keeps them.
  - **Limits.**
    - The frame text budget is charged for `TextInput` text.
    - A preedit over 64 KiB clears the preedit and keeps the composition, so a later commit still inserts.
    - A press after an over-budget edit that no frame presented leaves the caret, and ordinary text works again afterwards.
    - A NaN answer to each frame query fails the frame. A boundary query without an answer leaves the caret where the press's refresh put it.
    - A commit whose text is over 1 MiB only because of control characters inserts the rest.
    - A keyed `ScrollView` without focusable descendants, keyed by a computed string, is charged for its key under a small budget, keeps the charge through an abandoned preparation, and releases it when removed.
- **Rendering.**
  - `PushClip`, `PopClip` and `DrawTextLine` encode on the GPU path, tested as `DrawText` is. `weft-render` builds with `--no-default-features`.
  - With the real text engine and no window:
    - the four text queries on ASCII, CJK and trailing spaces;
    - a long right-to-left line, where Home and End both bring the caret into view;
    - a press and a preedit in mixed-direction text, where the underline follows the visual spans;
    - a preedit of one combining mark inserted between a letter and another combining mark, which still has an underline.
- **Host.** These are unit tests where winit's types allow, and the native smoke otherwise:
  - the key translation: named keys, text, modifiers, repeats and synthetic presses;
  - IME toggling, and ending a composition;
  - the cursor area: sent on Enabled, after a changed area, and after a scale change with the same logical area, and never between Disabled and Enabled;
  - the pointer cursor;
  - closing only on an unconsumed Escape.
- **Snapshot and CLI.**
  - The outputs for the counter and the checklist are byte-identical to the baseline.
  - A new fixture with both elements shows their tags, a `TextInput`'s value as `text`, a clipped `hit_rect`, and a null one.
- **Native,** on Windows x64.
  - **The Todo example's Rust host,** once as is and once with `App::watch_sources()`, with `exit_on_escape` on:
    - typing ASCII, and CJK through an IME such as Microsoft Pinyin, with the preedit underlined and the candidate window near the caret;
    - Backspace, Delete, the arrows, Home and End, and a long item scrolling the text;
    - Enter in the input adds an item, and typing right after it starts a new title;
    - Tab and Shift+Tab with the ring; Enter and Space on a focused button; toggling an item;
    - Escape clears focus, and then closes the window;
    - the wheel scrolls a long list; a button scrolled out of sight cannot be clicked; Tab scrolls a focused item into view;
    - the light and the dark theme;
    - after a restart, the added and toggled items are back, persisted;
    - with watching, a style edit clears focus and offsets, and an invalid save keeps them.
  - **`weft run` and `weft dev`** of a self-contained `.wf` fixture with both elements: typing, IME, Tab, the wheel and Escape.

---

See [README.md](README.md) for the RFC index.
