# RFC 0014: Static visual effects

- **Status**: Implemented
- **Author(s)**: Weft contributors
- **Created**: 2026-12-22
- **Target Milestone**: M4

## 1. Problem

A `.wf` element can have one background color, a border and rounded corners. An application cannot dim a group, clip children to a rounded card, or draw a gradient or a shadow. The M4 showcase needs shadows and gradients, and the animation package needs properties worth animating.

This RFC adds four effects: gradient backgrounds, `opacity`, `clip` and `shadow`. They are static, like all style values today: literals, theme tokens and conditional `.use(...)`. Transitions, values from component state and backdrop blur are not part of it.

One fact of the renderer shapes the design. Vello 0.12 works in GPU buffers of fixed size. When a frame needs more, it draws nothing, without an error: the window turns blank. Section 2.6 sets limits so that these effects do not get there in ordinary use.

## 2. Proposed Semantics

### 2.1 Syntax and values

```weft
pub style card {
    bg: linear(180, theme.surface, #0f172a)
    radius: 16
    clip: true
    shadow: (0, 8, 24, #00000066)
}

component Panel {
    prop busy: bool = false

    view {
        Column().use(card).use(if busy { dimmed }) {
            Button("Save").bg(linear(90, #38bdf8, #6366f1)).hover_bg(#38bdf8)
        }
    }
}

style dimmed { opacity: 0.5 }
```

```ebnf
style_value = ... | gradient ;
gradient    = name "(" [ style_atom { "," style_atom } [ "," ] ] ")" ;
```

- **Gradient values.** `style_atom` is any style value that exists today, so a gradient does not contain another one. After a name, `(` cannot follow in a style value today, so no valid file changes meaning. `linear` and `radial` are ordinary names everywhere else. The parser accepts any name; the compiler knows the two.
- **Properties.**

| Property | Block value | Modifier | Applies to | Default |
| --- | --- | --- | --- | --- |
| `bg` | color or gradient | `.bg(...)` | all elements | as today |
| `hover_bg` | color or gradient | `.hover_bg(...)` | `Button` | as today |
| `opacity` | number in [0, 1] | `.opacity(n)` | all elements | `1` |
| `clip` | boolean | `.clip()`, sets `true` | `Column`, `Row` | `false` |
| `shadow` | `(x, y, blur, color)` | `.shadow(x, y, blur, color)` | all elements | none |

- **Tokens.** Every number and every color above can be a theme token of its kind. A number token is checked against the range of its position in every theme, as for the other properties ([RFC 0008](0008-theme-tokens.md)). There is no new token.
- **Precedence.** The rules of [RFC 0002](0002-wf-style-and-modules.md) and [RFC 0012](0012-conditional-expressions.md) hold. `bg` is one slot: a later color replaces a gradient, and the reverse. `shadow` and a gradient are each written as a whole.
- **Diagnostics.** The existing codes apply:
  - `style.signature`: a wrong number or type of arguments, an unknown gradient name, a gradient with fewer than 2 or more than 8 colors, or a gradient where only a color can stand (`color`, `border`, `shadow`, an entry of a `theme`);
  - `style.value`: a number out of range;
  - `style.target`: `clip` on another element. `ScrollView` always clips, so it does not take `clip` either.

### 2.2 Gradients

- **`linear(angle, c1, c2, ...)`** is CSS `linear-gradient(<angle>deg, c1, c2, ...)`. The angle is in degrees within [-360, 360]: 0 points up, 90 right, 180 down. The line runs through the center of the box, and its length is `|w·sin a| + |h·cos a|`, so that the corners get the first and the last color.
- **`radial(c1, c2, ...)`** is CSS `radial-gradient(c1, c2, ...)`: an ellipse around the center of the box, with the proportions of the box, that reaches the last color in the corners.
- **Colors** are evenly spaced. They are interpolated in sRGB with premultiplied alpha, as CSS does for these colors.
- The gradient fills the border box with its rounded corners, under the border. A box without area paints none. Text color and borders stay plain colors.
- A `Button` without `hover_bg` keeps its `bg` while hovered, gradient or not, as today.

### 2.3 Opacity

- `opacity` draws the element and everything inside it (shadow, background, border, text, children, focus ring) as one picture, and then blends that picture once. Overlapping parts do not show through each other.
- It changes painting only. Layout, hits, hover, focus, keys and scrolling do not change, also at 0. To disable a control, an application still has to leave out its action.
- At 1 the element is painted as today. At 0 nothing of it is painted. In between, the value multiplies with that of an enclosing element.
- It does not clip: what sticks out of the box, such as a shadow, stays visible.
- **Nesting limit.** At most 3 elements with an opacity above 0 and below 1 can enclose each other, counting the element itself, whether or not they are visible. A fourth fails the frame with an error that names the element, like the existing limit of 256 nested elements: a program whose first frame fails does not start, and a later failed frame leaves the last picture in the window and prints the error. Section 2.6 has the reason. The rule is checked while the frame is built, so `weft snapshot` and `weft play` report it too.

### 2.4 Clip

- `clip` cuts the painting of the children, including their shadows and focus rings, to the element's border box with its rounded corners.
- Hits follow it: a hidden part of a button, an input or a scroll view takes no click, hover or wheel. As with `ScrollView`, a hidden control stays in the focus order.
- It changes no layout. In CSS terms it is `overflow: clip`, not `overflow: hidden`: the automatic minimum size stays, and an author who wants children to shrink adds `min_width: 0` or `min_height: 0`.
- It does not scroll. Scrolling into view moves enclosing scroll views only.
- The element's own border is painted under its children, as today, and its own shadow is not cut.

### 2.5 Shadow

- `shadow: (x, y, blur, color)` is CSS `box-shadow: x y blur color`. The shadow has the shape of the border box with its rounded corners, moved by `x` and `y`, and blurred by a Gaussian with a standard deviation of half of `blur`. `x` and `y` are within [-1,000, 1,000] and `blur` within [0, 200] logical pixels. The renderer approximates the Gaussian: the difference is about 1 % of the shadow's opacity on average, and up to 9 % at the ends of flat boxes.
- It is painted before the element's background and only outside the border box, so a translucent background does not show it.
- A color with alpha 0 paints nothing. That removes a shadow set by an earlier style.
- An element without area casts no shadow.
- It takes no space and no clicks, and it does not extend a scroll range. An enclosing `ScrollView`, an enclosing `clip` and the window cut it off.

### 2.6 Painting order and renderer limits

For one element, from bottom to top: shadow, background, border, own text or children (within the clip, if any), focus ring. `opacity` encloses all of it.

Measured on Windows x64 with an NVIDIA GeForce RTX 3080 Laptop GPU on Vulkan, without a window, with Vello 0.12 and the paint commands of this RFC:

| Frame | 1920 × 1080 | 3840 × 2160 |
| --- | --- | --- |
| Opacity layers of window size inside each other | 4 work, 5 give a blank frame | the same |
| 200 opacity layers of 100 × 100 side by side, each 4 deep | works | works |
| Shadows with blur 200 around boxes of 200 × 40 | 1,000 work, 2,000 blank | 100 work, 300 blank |
| Shadows with blur 40 around the same boxes | 5,000 work, 10,000 blank | 1,000 work, 2,000 blank |

- Vello keeps 4 layers per 16-pixel tile in fast memory and has room for 4,096 more tile layers in the whole frame. A window of 1920 × 1080 has 8,160 tiles. Three opacity layers leave the fourth for the edge of a clip.
- A clip costs a layer only in the tiles that its edge crosses.
- The limits on blur and nesting keep ordinary programs well within these bounds, and rows outside a clip are not encoded at all. A program can still exceed them, with hundreds of very large shadows on one screen at 3840 × 2160, or thousands of large ones. So can existing programs without these effects: 24 rounded scroll views inside each other, each almost as large as the window, or 300 backgrounds of window size on top of each other, blank a window of 1920 × 1080, and at 3840 × 2160 already 16 such scroll views or 50 such backgrounds do. Elements with `clip` count like scroll views here. The threat model will say so. Detecting a full buffer needs work in the renderer and is a separate change, due before the canvas package, which can fill the buffers more easily.

### 2.7 Output of the tools

`schema_version` stays 1.

- **`weft snapshot`.** `style` gains `opacity` (a number), `clip` (a boolean for `Column` and `Row`, else `null`) and `shadow` (`{"x":0,"y":8,"blur":24,"color":"#00000066"}`, or `null` when no style sets one; a shadow with alpha 0 is reported as written).
  - Where `bg`, `hover_bg` and the two backgrounds in `paint` report a gradient, the value is an object: `{"kind":"linear","angle":180,"colors":["#1e293bff","#0f172aff"]}`, or `{"kind":"radial","colors":[...]}`. Plain colors stay strings, so the output of existing programs changes only by the three added keys.
  - `hit_rect` is also cut by enclosing elements with `clip`.
- **`--explain`** accepts `opacity`, `clip` and `shadow`. For a linear gradient, `token` is `{"angle":TOKEN,"colors":[TOKEN, ...]}`, for a radial gradient `{"colors":[TOKEN, ...]}`, and for a shadow `{"x":TOKEN,"y":TOKEN,"blur":TOKEN,"color":TOKEN}`. Each `TOKEN` is a name or `null`, and `token` as a whole is `null` when no token is used. `hover_bg` of a `Button` that sets only `bg` reports the token of `bg`, as today, also for a gradient.
- **`weft ir`** prints the new values.
- **`weft play`.** A step that needs a visible node respects `clip` as it respects a scroll view. Opacity does not matter to it, not even 0.

### 2.8 Where the work goes

- `weft-syntax` parses the gradient value. `weft-compiler` checks and lowers it, and holds the ranges.
- `weft-engine` resolves tokens, checks the nesting limit, and emits paint commands. `clip` uses the clip stack that scroll views use, also for the wheel.
- `weft-render` gains four paint commands without a GPU type in them: a gradient fill, a shadow, and the start and the end of an opacity layer, always balanced. The GPU part maps them to Vello.
  - The layer covers only what it contains, within the current clip. A layer whose content is culled is not encoded.
  - The bounds that culling uses include the blur of a shadow.
  - Where the painted background is opaque, the shadow is painted beneath the box as well. Nobody can see it there, and it avoids a light seam along the edge.

## 3. Alternatives Considered

- **Separate properties for gradients** (`bg_linear: (180, ...)`) need no new syntax. But then two properties compete for one background, `hover_bg` needs a second set, and every later kind of background adds more names.
- **CSS strings** (`bg: "linear-gradient(...)"`) hide errors from the compiler and cannot use tokens.
- **Positions for the colors** (`#fff 30%`), more than one shadow, spread and inner shadows are left out. Each can be added later without changing the meaning of a file written now.
- **Opacity as a factor on every color** needs no layer and has no nesting limit. But overlapping parts show through: the background of a card appears behind its text and buttons.
- **Falling back to such a factor beyond the third level** avoids the error, but changes the picture without telling anyone.
- **`clip` as `overflow: hidden`**, with a minimum size of 0, would change the layout of an element for a painting property.
- **Painting the shadow under the box as well** is simpler, but a translucent card gets darker by its own shadow.

## 4. Compatibility & Migration Impact

No existing `.wf` file changes meaning: the three property names and a call in a style value are errors today. Styles, fields and components called `linear`, `radial`, `opacity`, `clip` or `shadow` stay valid. The `weft-host` API and the CLI flags do not change. `StyleValue`, the style types of the compiler and the engine, and `PaintCommand` change, which breaks exhaustive matches inside the workspace. There is no new dependency, and the MSRV stays 1.89.

A reload with a changed effect keeps state, as for any style edit.

## 5. Acceptance Tests

- **Syntax.** Both gradients in a block, in a modifier and in a theme entry, a trailing comma, a missing parenthesis, a gradient inside a gradient, an unknown name, and recovery of the next entry and the next declaration. Styles named `linear` and `radial`.
- **Compiler.** Every signature and range, with literals and tokens, including a number token that is out of range in one of two themes. 1, 2, 8 and 9 colors. Every property on every element. Overriding a gradient by a color and the reverse, through `use:`, a modifier and a conditional style. `ir` output.
- **Engine.** The order of the paint commands for each element with all effects. Opacity 0, 1 and between. Three nested levels pass and a fourth fails with the element's name, in `snapshot` and in `play`; opacity 1 and 0 do not count. Clip: hits, hover, wheel, the caret area and the snapshot's `hit_rect` at a rounded corner, alone and inside a scroll view, and a scroll view inside a clip; no change in layout. Balanced layers and clips.
- **Renderer.** Gradient geometry for angles 0, 45, 90, 180 and -90 and for boxes that are not square. The bounds of a shadow for culling, at the edge and one pixel beyond. A layer with culled content is not encoded. Blur 0 has a smooth edge.
- **CLI.** The JSON of every new value and of `--explain`, and unchanged output for the three examples apart from the added keys.
- **Example.** A small program, `examples/effects`, shows every effect, with a script that runs in the workspace tests.
- **Native.** Pictures of the example at scale 1.25, compared by eye with a browser page that uses the CSS named above, and the existing smoke steps with unchanged pictures. `--frame-stats` for the example with and without its effects, recorded as orders of magnitude; GPU time is not measured.
- **Docs.** The language reference, the architecture document and the threat model in English and Chinese, `AGENTS.md`, the README and the roadmap.
