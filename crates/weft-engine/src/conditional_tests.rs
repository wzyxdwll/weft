//! RFC 0012 WP1 engine tests for conditional expressions: short-circuit evaluation, int-to-float
//! coercion, dynamic `derived` branch switching, loop variables in actions, `for` lists/keys,
//! `provide`/`theme =`, constant defaults, dynamic dimension failure, long chains, and focus
//! preservation across label changes.

use std::sync::Arc;

use weft_compiler::{analyze_source, StyleBranchSelection};
use weft_layout::Size;
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::{prepare_frame, PreparedFrame, DEFAULT_MAX_FRAME_TEXT_BYTES};
use crate::host::{HostValue, HostWrite, RuntimeError, RuntimeErrorBuffer};
use crate::input::{ImeEvent, Key, KeyOutcome, KeyPress, Modifiers};
use crate::live::LiveComponent;

fn measure(label: &str, size: f32, _: FontWeight, _: Option<f32>) -> Size {
    Size {
        width: (label.len().max(1)) as f32 * size * 0.5,
        height: size * 1.25,
    }
}

fn viewport() -> Size {
    Size {
        width: 800.0,
        height: 600.0,
    }
}

fn live(src: &str) -> LiveComponent {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::new(program, comp).expect("instantiate program")
}

fn render_with_status(
    coord: &mut FrameCoordinator,
    status: FrameStatus,
) -> (DisplayList, Vec<RuntimeError>, RenderStepOutcome) {
    let mut submitted = DisplayList::default();
    let mut errors = RuntimeErrorBuffer::new();
    let outcome = coord.render_step_with_diag(
        viewport(),
        measure,
        |list| {
            submitted = list.clone();
            Ok(status)
        },
        &mut errors,
    );
    (submitted, errors.into_vec(), outcome)
}

fn render_ok(coord: &mut FrameCoordinator) -> DisplayList {
    let (dl, errors, outcome) = render_with_status(coord, FrameStatus::Rendered);
    assert!(
        matches!(outcome, RenderStepOutcome::Continue { .. }),
        "unexpected render outcome"
    );
    assert!(errors.is_empty(), "unexpected frame errors");
    dl
}

fn draw_texts(list: &DisplayList) -> Vec<String> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, .. } => Some(text.as_ref().to_owned()),
            _ => None,
        })
        .collect()
}

fn click_ok(coord: &mut FrameCoordinator, button: usize) {
    let rect = coord.hit_buttons[button].rect;
    coord.on_cursor_moved(
        f64::from(rect.x + rect.width * 0.5),
        f64::from(rect.y + rect.height * 0.5),
        1.0,
    );
    coord.on_mouse_pressed();
    let mut errors = RuntimeErrorBuffer::new();
    assert!(coord.on_mouse_released(&mut errors));
    assert!(errors.into_vec().is_empty());
}

fn key_press(key: Key) -> KeyPress {
    KeyPress {
        key,
        text: None,
        modifiers: Modifiers::default(),
        repeat: false,
    }
}

fn press_key(coord: &mut FrameCoordinator, press: &KeyPress) -> (KeyOutcome, Vec<RuntimeError>) {
    let mut errors = RuntimeErrorBuffer::new();
    let outcome = coord.on_key_pressed(press, &mut errors);
    (outcome, errors.into_vec())
}

#[test]
fn short_circuit_evaluation_skips_unselected_values_and_later_conditions_and_coerces_after_eval() {
    let src = r#"
        component App {
            state mode: int = 0
            state zero: int = 0
            state use_int: bool = true
            derived safe_chain: int =
                if mode == 0 { 10 }
                else if (1 / zero) == 1 { 20 }
                else { 1 / zero }
            derived safe_else: int =
                if mode == 9 { 1 / zero }
                else if mode == 0 { 30 }
                else { 1 / zero }
            derived ratio: float = if use_int { 7 / 2 } else { 1.5 }
            view {
                Column {
                    Text("{safe_chain}|{safe_else}|{ratio}")
                    Button("flip_ratio", on_click: { use_int = !use_int })
                    Button("select_bad_cond", on_click: { mode = 1 })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut coord);
    // `7 / 2` evaluates as integer `3`, then converts to `3.0` (displayed as `3` in Rust float fmt
    // or verify via `ratio == 3.0` as well).
    assert_eq!(draw_texts(&dl)[0], "10|30|3");

    // Flip `use_int` to false -> `1.5`.
    click_ok(&mut coord, 0);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "10|30|1.5");

    // Explicitly verify `if a { 7 / 2 } else { 1.5 }` equals `3.0` and not `3.5`.
    let check_src = r#"
        component App {
            state a: bool = true
            derived r: float = if a { 7 / 2 } else { 1.5 }
            derived is_three: bool = r == 3.0
            derived is_three_half: bool = r == 3.5
            view { Text("{is_three}|{is_three_half}") }
        }
    "#;
    let mut check_coord = FrameCoordinator::new(live(check_src));
    let dl = render_ok(&mut check_coord);
    assert_eq!(draw_texts(&dl), ["true|false"]);

    // Selecting `mode = 1` reaches the second condition `(1 / zero) == 1`, which fails the frame.
    click_ok(&mut coord, 1);
    let (_dl, errors, _outcome) = render_with_status(&mut coord, FrameStatus::Rendered);
    assert_eq!(errors.len(), 1);
}

#[test]
fn derived_switches_branch_follows_new_branch_fields_and_ignores_unselected_field_errors() {
    let src = r#"
        component App {
            state pick: bool = true
            state left: int = 1
            state right: int = 100
            state divisor: int = 1
            derived maybe_bad: int = left / divisor
            derived chosen: int = if pick { maybe_bad } else { right }
            view {
                Column {
                    Text("{chosen}")
                    Button("inc_left", on_click: { left = left + 1 })
                    Button("inc_right", on_click: { right = right + 10 })
                    Button("switch_and_break_left", on_click: {
                        pick = false
                        divisor = 0
                    })
                    Button("switch_back_ok", on_click: {
                        divisor = 1
                        pick = true
                    })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "1");

    // While `pick == true`, updates to `left` flow through `chosen`.
    click_ok(&mut coord, 0);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "2");

    // Switch to `right` AND break `maybe_bad` (`divisor = 0`): unselected branch error does not fail.
    click_ok(&mut coord, 2);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "100");

    // Now `chosen` follows `right`'s updates cleanly.
    click_ok(&mut coord, 1);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "110");

    // Switch back after restoring `divisor = 1`: follows `left` again.
    click_ok(&mut coord, 3);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "2");
}

#[test]
fn conditionals_work_in_actions_with_loop_vars_for_lists_keys_provide_theme_and_defaults() {
    let src = r#"
        record Item {
            id: int,
            name: string = if true { "unnamed" } else { "other" },
        }
        theme light {
            window_bg: #ffffff
            text: #111111
        }
        theme dark {
            window_bg: #111111
            text: #eeeeee
        }
        context badge: string = if false { "old" } else { "ctx-default" }
        context skin: theme = if true { dark } else { light }

        component App {
            state use_alt: bool = false
            state night: bool = true
            state picked: string = "none"
            state xs: list<Item> = [Item(id: 1), Item(id: 2, name: "beta")]
            state ys: list<Item> = [Item(id: 10, name: "gamma")]
            derived summary = if use_alt { "alt:{picked}" } else { "main:{picked}" }
            provide badge = if use_alt { "provided-alt" } else { "provided-main" }
            provide skin = if night { dark } else { light }
            theme = if night { dark } else { light }
            view {
                Column {
                    Text("{summary}")
                    Child()
                    for item, idx in (if use_alt { ys } else { xs }) key (if use_alt { item.id + 100 } else { item.id }) {
                        Button(
                            if idx == 0 { item.name } else { "rest:{idx}" },
                            on_click: {
                                picked = if idx == 0 { item.name } else { "idx:{idx}" }
                            },
                        )
                    }
                    Button("toggle_list", on_click: { use_alt = !use_alt })
                    Button("toggle_theme", on_click: { night = !night })
                }
            }
        }

        component Child {
            inject badge
            inject skin
            theme = skin
            view {
                Text("{badge}").color(theme.text)
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut coord);
    assert_eq!(
        draw_texts(&dl),
        [
            "main:none",
            "provided-main",
            "unnamed",
            "rest:1",
            "toggle_list",
            "toggle_theme",
        ]
    );
    // Child text color comes from `dark` theme (`#eeeeee`).
    let child_color = dl
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, color, .. } if text.as_ref() == "provided-main" => {
                Some(*color)
            }
            _ => None,
        })
        .next()
        .expect("child DrawText");
    assert_eq!(child_color, Color::from_rgba8([0xee, 0xee, 0xee, 0xff]));

    // Click second loop item (`idx == 1`).
    click_ok(&mut coord, 1);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "main:idx:1");

    // Click first loop item (`idx == 0`, `item.name == "unnamed"` from record conditional default).
    click_ok(&mut coord, 0);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "main:unnamed");

    // Toggle list and theme.
    click_ok(&mut coord, 2);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "alt:unnamed");
    assert_eq!(draw_texts(&dl)[1], "provided-alt");
    assert_eq!(draw_texts(&dl)[2], "gamma");

    // Click the `toggle_theme` button (now button index 2 since `ys` has 1 item).
    click_ok(&mut coord, 2);
    let dl = render_ok(&mut coord);
    let light_color = dl
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, color, .. } if text.as_ref() == "provided-alt" => {
                Some(*color)
            }
            _ => None,
        })
        .next()
        .expect("child DrawText");
    assert_eq!(light_color, Color::from_rgba8([0x11, 0x11, 0x11, 0xff]));

    // Also confirm context default conditional (including `theme` context default) works without a provider.
    let ctx_default_src = r#"
        theme light { text: #123456 }
        theme dark { text: #abcdef }
        context badge: string = if true { "from-default" } else { "unused" }
        context skin: theme = if true { dark } else { light }
        component App {
            inject badge
            inject skin
            theme = skin
            view { Text("{badge}").color(theme.text) }
        }
    "#;
    let mut def_coord = FrameCoordinator::new(live(ctx_default_src));
    let dl = render_ok(&mut def_coord);
    assert_eq!(draw_texts(&dl), ["from-default"]);
    let color = dl
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { color, .. } => Some(*color),
            _ => None,
        })
        .next()
        .expect("DrawText");
    assert_eq!(color, Color::from_rgba8([0xab, 0xcd, 0xef, 0xff]));
}

#[test]
fn dynamic_conditional_dimension_argument_fails_frame_when_negative_and_succeeds_otherwise() {
    let src = r#"
        component App {
            state use_n: bool = true
            state n: int = -1
            view {
                Column(gap: if use_n { n } else { 4 }) {
                    Text("a")
                    Text("b")
                    Button("safe", on_click: { use_n = false })
                }
            }
        }
    "#;
    // Starts with `use_n == true` and `n == -1`: check passes, initial frame fails fatally.
    let mut coord = FrameCoordinator::new(live(src));
    let (_dl, _errors, outcome) = render_with_status(&mut coord, FrameStatus::Rendered);
    assert!(matches!(outcome, RenderStepOutcome::ExitWithError));

    // Starting with `use_n == false` succeeds, then flipping `use_n` to `true` reports a frame error.
    let flip_src = r#"
        component App {
            state use_n: bool = false
            state n: int = -1
            view {
                Column(gap: if use_n { n } else { 4 }) {
                    Text("a")
                    Button("break", on_click: { use_n = true })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(flip_src));
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl), ["a", "break"]);

    click_ok(&mut coord, 0);
    let (_dl, errors, outcome) = render_with_status(&mut coord, FrameStatus::Rendered);
    assert!(matches!(
        outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    ));
    assert_eq!(errors.len(), 1);
    assert!(matches!(errors[0], RuntimeError::Frame(_)));
}

#[test]
fn button_with_conditional_label_keeps_focus_when_enter_changes_its_label() {
    let src = r#"
        component App {
            state done: bool = false
            view {
                Column {
                    Button("before")
                    Button(
                        if done { "[x]" } else { "[ ]" },
                        on_click: { done = !done },
                    )
                    Button("after")
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl), ["before", "[ ]", "after"]);
    let toggle_occ = coord.focus_order[1].occurrence.clone();

    // Tab twice to focus the conditional-label toggle button.
    let (out, err) = press_key(&mut coord, &key_press(Key::Tab));
    assert!(err.is_empty());
    assert!(out.consumed);
    let (out, err) = press_key(&mut coord, &key_press(Key::Tab));
    assert!(err.is_empty());
    assert!(out.consumed);
    assert_eq!(coord.focus.as_ref(), Some(&toggle_occ));

    // Press Enter: toggles `done` to `true`, label changes to `"[x]"`, focus stays on the same button.
    let (enter1, err1) = press_key(&mut coord, &key_press(Key::Enter));
    assert!(err1.is_empty());
    assert_eq!(
        enter1,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl), ["before", "[x]", "after"]);
    assert_eq!(coord.focus.as_ref(), Some(&toggle_occ));

    // Without pressing Tab again, press Enter a second time: toggles right back to `"[ ]"`.
    let (enter2, err2) = press_key(&mut coord, &key_press(Key::Enter));
    assert!(err2.is_empty());
    assert!(enter2.consumed);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl), ["before", "[ ]", "after"]);
    assert_eq!(coord.focus.as_ref(), Some(&toggle_occ));
}

#[test]
fn long_conditional_chain_evaluates_and_drops_on_a_normal_test_thread() {
    let mut src = String::from("component App {\n  state n: int = 0\n  derived out: int = ");
    for i in 0..10_000 {
        if i == 0 {
            src.push_str("if n == 0 { 100000 }");
        } else {
            src.push_str(&format!(" else if n == {i} {{ {} }}", 100_000 + i));
        }
    }
    src.push_str(
        " else { -1 }\n  view {\n    Column {\n      Text(\"{out}\")\n      Button(\"mid\", on_click: { n = 5000 })\n      Button(\"last\", on_click: { n = 9999 })\n      Button(\"else\", on_click: { n = 10000 })\n    }\n  }\n}\n",
    );

    let mut coord = FrameCoordinator::new(live(&src));
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "100000");

    click_ok(&mut coord, 0);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "105000");

    click_ok(&mut coord, 1);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "109999");

    click_ok(&mut coord, 2);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "-1");
}

fn inspect_frame<T>(comp: &mut LiveComponent, f: impl FnOnce(&PreparedFrame) -> T) -> T {
    let frame = prepare_frame(comp, viewport(), DEFAULT_MAX_FRAME_TEXT_BYTES, measure)
        .expect("prepare frame");
    let out = f(&frame);
    comp.abandon_preparation();
    out
}

#[test]
fn conditional_style_overlay_order_missing_else_two_layers_and_loop_pattern_bindings() {
    let src = r#"
        record Item { id: int, title: string, active: bool = false }
        style layer1_a { bg: #112233 padding_x: 20 }
        style layer1_b { bg: #445566 }
        style layer2_hi { color: #ff0000 }
        style tag_active { bg: #00aa00 color: #ffffff }
        style tag_idle { bg: #222222 color: #aaaaaa }
        component App {
            state c1: bool = true
            state c2: bool = false
            state items: list<Item> = [
                Item(id: 1, title: "one", active: true),
                Item(id: 2, title: "two", active: false),
            ]
            state picked: option<Item> = some(Item(id: 9, title: "sel", active: true))
            view {
                Column {
                    Text("layered")
                        .padding_x(6)
                        .padding_y(4)
                        .color(#101010)
                        .use(if c1 { layer1_a } else { layer1_b })
                        .radius(8)
                        .use(if c2 { layer2_hi })
                        .padding_y(12)
                    for item in items key item.id {
                        Text(item.title).use(if item.active { tag_active } else { tag_idle })
                    }
                    if some(sel) = picked {
                        Text(sel.title).use(if sel.active { tag_active } else { tag_idle })
                    }
                    Button("flip_c1", on_click: { c1 = !c1 })
                    Button("flip_c2", on_click: { c2 = !c2 })
                }
            }
        }
    "#;

    let mut comp = live(src);
    let check_frame = |comp: &mut LiveComponent| {
        inspect_frame(comp, |frame| {
            let layered = frame.node_at(&[0, 0]).expect("layered text");
            let item0 = frame.node_at(&[0, 1]).expect("item 0");
            let item1 = frame.node_at(&[0, 2]).expect("item 1");
            let pat = frame.node_at(&[0, 3]).expect("pattern text");
            (
                (
                    layered.padding(),
                    layered.style().bg(),
                    layered.radius(),
                    layered.label_color(),
                ),
                (item0.style().bg(), item0.label_color()),
                (item1.style().bg(), item1.label_color()),
                (pat.style().bg(), pat.label_color()),
            )
        })
    };

    // Initial: c1=true, c2=false (missing else -> no layer2 overlay).
    let (layered, item0, item1, pat) = check_frame(&mut comp);
    assert_eq!(layered.0, (20.0, 12.0));
    assert_eq!(
        layered.1,
        Some(weft_syntax::Rgba8([0x11, 0x22, 0x33, 0xff]).into())
    );
    assert_eq!(layered.2, 8.0);
    assert_eq!(
        layered.3,
        Some(weft_syntax::Rgba8([0x10, 0x10, 0x10, 0xff]))
    );
    assert_eq!(
        item0.0,
        Some(weft_syntax::Rgba8([0x00, 0xaa, 0x00, 0xff]).into())
    );
    assert_eq!(
        item1.0,
        Some(weft_syntax::Rgba8([0x22, 0x22, 0x22, 0xff]).into())
    );
    assert_eq!(
        pat.0,
        Some(weft_syntax::Rgba8([0x00, 0xaa, 0x00, 0xff]).into())
    );

    // Flip c1 -> false (layer1_b sets only bg, so padding_x falls back to base 6.0).
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok(&mut coord);
    click_ok(&mut coord, 0);
    let _ = render_ok(&mut coord);
    let (layered, _, _, _) = check_frame(&mut coord.component);
    assert_eq!(layered.0, (6.0, 12.0));
    assert_eq!(
        layered.1,
        Some(weft_syntax::Rgba8([0x44, 0x55, 0x66, 0xff]).into())
    );
    assert_eq!(layered.2, 8.0);
    assert_eq!(
        layered.3,
        Some(weft_syntax::Rgba8([0x10, 0x10, 0x10, 0xff]))
    );

    // Flip c2 -> true (layer2_hi overlays color=#ff0000).
    click_ok(&mut coord, 1);
    let _ = render_ok(&mut coord);
    let (layered, _, _, _) = check_frame(&mut coord.component);
    assert_eq!(layered.0, (6.0, 12.0));
    assert_eq!(
        layered.1,
        Some(weft_syntax::Rgba8([0x44, 0x55, 0x66, 0xff]).into())
    );
    assert_eq!(
        layered.3,
        Some(weft_syntax::Rgba8([0xff, 0x00, 0x00, 0xff]))
    );
}

#[test]
fn conditional_style_named_argument_evaluated_only_when_surviving() {
    // 1. Only `padded` sets padding; with z = 0, succeeds while a = true and fails when a = false.
    let src = r#"
        style padded { padding: 10 }
        style plain { bg: #222222 }
        component App {
            state a: bool = true
            state z: int = 0
            view {
                Column(padding: 4 / z).use(if a { padded } else { plain }) {
                    Button("flip", on_click: { a = !a })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl), ["flip"]);

    click_ok(&mut coord, 0);
    let (_dl, errors, outcome) = render_with_status(&mut coord, FrameStatus::Rendered);
    assert!(matches!(
        outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    ));
    assert_eq!(errors.len(), 1);
    assert!(matches!(errors[0], RuntimeError::Frame(_)));

    // 2. Unconditional `.padding(2)` after the conditional: `4 / z` is never evaluated.
    let overridden_src = r#"
        style padded { padding: 10 }
        style plain { bg: #222222 }
        component App {
            state a: bool = true
            state z: int = 0
            view {
                Column(padding: 4 / z).use(if a { padded } else { plain }).padding(2) {
                    Button("flip", on_click: { a = !a })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(overridden_src));
    let _ = render_ok(&mut coord);
    click_ok(&mut coord, 0);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl), ["flip"]);
    let pad = inspect_frame(&mut coord.component, |frame| {
        frame.node_at(&[0]).unwrap().padding()
    });
    assert_eq!(pad, (2.0, 2.0));
}

#[test]
fn conditional_style_flips_colors_hover_layout_theme_tokens_and_handles_condition_errors() {
    // 1. Click flips colors, hover_bg, layout width, and theme switch resolves selected tokens.
    let src = r#"
        theme light {
            window_bg: #ffffff
            accent: #0055aa
            on_accent: #ffffff
            surface: #eeeeee
            text: #111111
        }
        theme dark {
            window_bg: #111111
            accent: #38bdf8
            on_accent: #000000
            surface: #333333
            text: #f8fafc
        }
        style s_on {
            bg: theme.accent
            hover_bg: #ffaa00
            color: theme.on_accent
            width: 140
        }
        style s_off {
            bg: theme.surface
            hover_bg: #00aaff
            color: theme.text
            width: 60
        }
        component App {
            state on: bool = false
            state night: bool = false
            theme = if night { dark } else { light }
            view {
                Column {
                    Button(if on { "ON" } else { "OFF" }, on_click: { on = !on })
                        .use(if on { s_on } else { s_off })
                    Button("theme", on_click: { night = !night })
                }
            }
        }
    "#;

    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok(&mut coord);
    let inspect = |comp: &mut LiveComponent| {
        inspect_frame(comp, |frame| {
            let btn = frame.node_at(&[0, 0]).expect("button");
            (
                btn.background(),
                btn.hover_background(),
                btn.label_color(),
                btn.validated_rect().unwrap().width,
            )
        })
    };

    // Initial: on=false, light theme -> s_off.
    let (bg, hover, fg, w) = inspect(&mut coord.component);
    assert_eq!(
        bg,
        Some(weft_syntax::Rgba8([0xee, 0xee, 0xee, 0xff]).into())
    );
    assert_eq!(
        hover,
        Some(weft_syntax::Rgba8([0x00, 0xaa, 0xff, 0xff]).into())
    );
    assert_eq!(fg, Some(weft_syntax::Rgba8([0x11, 0x11, 0x11, 0xff])));
    assert_eq!(w, 60.0);

    // Click toggle: on=true, light theme -> s_on.
    click_ok(&mut coord, 0);
    let _ = render_ok(&mut coord);
    let (bg, hover, fg, w) = inspect(&mut coord.component);
    assert_eq!(
        bg,
        Some(weft_syntax::Rgba8([0x00, 0x55, 0xaa, 0xff]).into())
    );
    assert_eq!(
        hover,
        Some(weft_syntax::Rgba8([0xff, 0xaa, 0x00, 0xff]).into())
    );
    assert_eq!(fg, Some(weft_syntax::Rgba8([0xff, 0xff, 0xff, 0xff])));
    assert_eq!(w, 140.0);

    // Switch to dark theme: tokens in s_on re-resolve against dark theme.
    click_ok(&mut coord, 1);
    let _ = render_ok(&mut coord);
    let (bg, hover, fg, w) = inspect(&mut coord.component);
    assert_eq!(
        bg,
        Some(weft_syntax::Rgba8([0x38, 0xbd, 0xf8, 0xff]).into())
    );
    assert_eq!(
        hover,
        Some(weft_syntax::Rgba8([0xff, 0xaa, 0x00, 0xff]).into())
    );
    assert_eq!(fg, Some(weft_syntax::Rgba8([0x00, 0x00, 0x00, 0xff])));
    assert_eq!(w, 140.0);

    // 2. Condition after selected branch is skipped; reaching a dividing-by-zero condition fails
    //    the frame and names the element and `use`.
    let err_src = r#"
        style s1 { bg: #111111 }
        style s2 { bg: #222222 }
        component App {
            state ok: bool = true
            state z: int = 0
            view {
                Column {
                    Button("go", on_click: { ok = false })
                        .use(if ok { s1 } else if (1 / z) == 1 { s2 })
                        .bg(#333333)
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(err_src));
    let _ = render_ok(&mut coord);
    // Flip `ok` to false -> reaches `(1 / z) == 1` even though `.bg(#333333)` overrides `s1`/`s2`.
    click_ok(&mut coord, 0);
    let (_dl, errors, _outcome) = render_with_status(&mut coord, FrameStatus::Rendered);
    assert_eq!(errors.len(), 1);
    match &errors[0] {
        RuntimeError::Frame(msg) => {
            assert!(
                msg.contains("Button") && msg.contains("use"),
                "expected error naming element and `use`, got: {msg}"
            );
        }
        other => panic!("expected Frame error, got {other}"),
    }
}

#[test]
fn conditional_style_preserves_button_focus_press_and_text_input_composition() {
    // 1. Enter on a button whose action flips BOTH its label and style keeps focus, twice in a row.
    let btn_src = r#"
        style s_done { bg: #11aa33 color: #ffffff }
        style s_todo { bg: #333333 color: #eeeeee }
        component App {
            state done: bool = false
            view {
                Column {
                    Button("before")
                    Button(
                        if done { "[x]" } else { "[ ]" },
                        on_click: { done = !done },
                    ).use(if done { s_done } else { s_todo })
                    Button("after")
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(btn_src));
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl), ["before", "[ ]", "after"]);
    let toggle_occ = coord.focus_order[1].occurrence.clone();

    let _ = press_key(&mut coord, &key_press(Key::Tab));
    let _ = press_key(&mut coord, &key_press(Key::Tab));
    assert_eq!(coord.focus.as_ref(), Some(&toggle_occ));

    // First Enter: flips to `[x]` and s_done, keeps focus.
    let (out1, err1) = press_key(&mut coord, &key_press(Key::Enter));
    assert!(err1.is_empty() && out1.consumed);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl), ["before", "[x]", "after"]);
    assert_eq!(coord.focus.as_ref(), Some(&toggle_occ));
    let bg1 = inspect_frame(&mut coord.component, |frame| {
        frame.node_at(&[0, 1]).unwrap().background()
    });
    assert_eq!(
        bg1,
        Some(weft_syntax::Rgba8([0x11, 0xaa, 0x33, 0xff]).into())
    );

    // Second Enter (no Tab): flips back to `[ ]` and s_todo, still keeps focus.
    let (out2, err2) = press_key(&mut coord, &key_press(Key::Enter));
    assert!(err2.is_empty() && out2.consumed);
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl), ["before", "[ ]", "after"]);
    assert_eq!(coord.focus.as_ref(), Some(&toggle_occ));
    let bg2 = inspect_frame(&mut coord.component, |frame| {
        frame.node_at(&[0, 1]).unwrap().background()
    });
    assert_eq!(
        bg2,
        Some(weft_syntax::Rgba8([0x33, 0x33, 0x33, 0xff]).into())
    );

    // 2. TextInput whose style flips keeps focus, edit text, caret, and an open IME composition.
    let input_src = r#"
        style s_a { bg: #222244 }
        style s_b { bg: #442222 }
        component App {
            prop highlight: bool = false
            state draft: string = ""
            view {
                Column {
                    TextInput(bind: draft).use(if highlight { s_b } else { s_a })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(input_src));
    let _ = render_ok(&mut coord);
    let input_occ = coord.focus_order[0].occurrence.clone();
    let (tab_out, tab_err) = press_key(&mut coord, &key_press(Key::Tab));
    assert!(tab_err.is_empty() && tab_out.consumed);
    assert_eq!(coord.focus.as_ref(), Some(&input_occ));

    // Type "ab" and move caret left once (caret at 1, between 'a' and 'b').
    for ch in ["a", "b"] {
        let press = KeyPress {
            key: Key::Other,
            text: Some(ch.into()),
            modifiers: Modifiers::default(),
            repeat: false,
        };
        let (out, err) = press_key(&mut coord, &press);
        assert!(err.is_empty() && out.consumed);
    }
    let (left_out, left_err) = press_key(&mut coord, &key_press(Key::ArrowLeft));
    assert!(left_err.is_empty() && left_out.consumed);

    // Open an IME composition with preedit "ni".
    let mut ime_errors = RuntimeErrorBuffer::new();
    assert!(coord.on_ime_event(
        &ImeEvent::Preedit {
            text: "ni".to_owned(),
            cursor: Some(0..2),
        },
        &mut ime_errors,
    ));
    assert!(ime_errors.into_vec().is_empty());
    let _ = render_ok(&mut coord);

    // Flip the TextInput's conditional style via host prop and re-render.
    let mut host_errors = RuntimeErrorBuffer::new();
    assert!(coord.apply_host_writes(
        vec![HostWrite::Set {
            prop: "highlight".to_owned(),
            value: HostValue::Bool(true),
        }],
        &mut host_errors,
    ));
    assert!(host_errors.into_vec().is_empty());
    let dl = render_ok(&mut coord);

    // Verify focus, edit text, caret, and open composition survived AND new bg rendered.
    assert_eq!(coord.focus.as_ref(), Some(&input_occ));
    let edit = coord.edit_state.as_ref().expect("edit_state preserved");
    assert_eq!(edit.text, "ab");
    assert_eq!(edit.caret, 1);
    let preedit = edit
        .composition
        .as_ref()
        .and_then(|c| c.preedit.as_ref())
        .expect("open preedit composition preserved");
    assert_eq!(preedit.text, "ni");
    assert_eq!(preedit.cursor, Some(0..2));
    assert!(dl.commands().iter().any(|cmd| matches!(
        cmd,
        PaintCommand::FillRoundedRect { color, .. }
            if *color == Color::from_rgba8([0x44, 0x22, 0x22, 0xff])
    )));

    // 3. A button press started before a style flip still activates on release.
    let press_src = r#"
        style s_a { bg: #224422 }
        style s_b { bg: #662222 }
        component App {
            prop flipped: bool = false
            state clicks: int = 0
            view {
                Column {
                    Text("{clicks}")
                    Button("Go", on_click: { clicks = clicks + 1 })
                        .use(if flipped { s_b } else { s_a })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(press_src));
    let _ = render_ok(&mut coord);
    let rect = coord.hit_buttons[0].rect;
    coord.on_cursor_moved(
        f64::from(rect.x + rect.width * 0.5),
        f64::from(rect.y + rect.height * 0.5),
        1.0,
    );
    coord.on_mouse_pressed();

    // Flip style and re-render while mouse button is still held down.
    let mut host_errors = RuntimeErrorBuffer::new();
    assert!(coord.apply_host_writes(
        vec![HostWrite::Set {
            prop: "flipped".to_owned(),
            value: HostValue::Bool(true),
        }],
        &mut host_errors,
    ));
    assert!(host_errors.into_vec().is_empty());
    let _ = render_ok(&mut coord);

    // Releasing the press still activates `on_click`.
    let mut release_errors = RuntimeErrorBuffer::new();
    assert!(coord.on_mouse_released(&mut release_errors));
    assert!(release_errors.into_vec().is_empty());
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "1");
}

fn set_prop(coord: &mut FrameCoordinator, prop: &str, value: HostValue) {
    let mut errors = RuntimeErrorBuffer::new();
    assert!(coord.apply_host_writes(
        vec![HostWrite::Set {
            prop: prop.to_owned(),
            value,
        }],
        &mut errors,
    ));
    assert!(errors.into_vec().is_empty());
}

#[test]
fn conditional_record_result_member_follows_the_selected_branch() {
    let src = r#"
        record Item { id: int, label: string = "a" }
        component App {
            prop pick: bool = true
            derived chosen = if pick {
                Item(id: 1, label: "first")
            } else {
                Item(id: 2, label: "second")
            }
            view {
                Column {
                    Text(chosen.label)
                    Text(if pick { Item(id: 3) } else { Item(id: 4, label: "direct") }.label)
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    assert_eq!(draw_texts(&render_ok(&mut coord)), ["first", "a"]);
    set_prop(&mut coord, "pick", HostValue::Bool(false));
    assert_eq!(draw_texts(&render_ok(&mut coord)), ["second", "direct"]);
}

#[test]
fn conditional_style_chain_selects_each_branch_else_and_nothing() {
    let src = r#"
        style s_hi { color: #ff0000 }
        style s_mid { color: #00aa00 }
        style s_lo { color: #0000ff }
        component App {
            prop n: int = 100
            view {
                Column {
                    Text("else")
                        .color(#101010)
                        .use(if n > 90 { s_hi } else if n > 50 { s_mid } else { s_lo })
                    Text("open")
                        .color(#101010)
                        .use(if n > 90 { s_hi } else if n > 50 { s_mid })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok(&mut coord);
    let inspect = |comp: &mut LiveComponent| {
        inspect_frame(comp, |frame| {
            [[0, 0], [0, 1]].map(|path| {
                let node = frame.node_at(&path).expect("text");
                (node.label_color(), node.style_selections().to_vec())
            })
        })
    };
    let rgb = |r, g, b| Some(weft_syntax::Rgba8([r, g, b, 0xff]));
    let hi = (rgb(0xff, 0, 0), vec![StyleBranchSelection::Branch(0)]);
    let mid = (rgb(0, 0xaa, 0), vec![StyleBranchSelection::Branch(1)]);
    let lo = (rgb(0, 0, 0xff), vec![StyleBranchSelection::Else]);
    let none = (rgb(0x10, 0x10, 0x10), vec![StyleBranchSelection::None]);

    assert_eq!(inspect(&mut coord.component), [hi.clone(), hi]);
    set_prop(&mut coord, "n", HostValue::Int(75));
    let _ = render_ok(&mut coord);
    assert_eq!(inspect(&mut coord.component), [mid.clone(), mid]);
    set_prop(&mut coord, "n", HostValue::Int(10));
    let _ = render_ok(&mut coord);
    assert_eq!(inspect(&mut coord.component), [lo, none]);
}

#[test]
fn conditional_style_pressed_fill_follows_the_selected_style() {
    let src = r#"
        theme custom {
            button_bg: #222222
            button_hover_bg: #333333
            button_pressed_bg: #444444
            accent: #0055aa
        }
        style s_plain { padding_x: 8 }
        style s_both { bg: theme.accent hover_bg: #ffaa00 }
        style s_bg { bg: #11aa33 }
        component App {
            prop mode: int = 0
            theme = custom
            view {
                Button("Go", on_click: {})
                    .use(if mode == 1 { s_both } else if mode == 2 { s_bg } else { s_plain })
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok(&mut coord);
    let fill = |coord: &mut FrameCoordinator| {
        let list = render_ok(coord);
        let button = coord.hit_buttons[0].rect;
        let fills: Vec<Color> = list
            .commands()
            .iter()
            .filter_map(|cmd| match cmd {
                PaintCommand::FillRoundedRect { rect, color, .. } if *rect == button => {
                    Some(*color)
                }
                _ => None,
            })
            .collect();
        assert_eq!(fills.len(), 1, "one background fill per button");
        fills[0]
    };
    let rgb = |r, g, b| Color::from_rgba8([r, g, b, 0xff]);

    let rect = coord.hit_buttons[0].rect;
    coord.on_cursor_moved(
        f64::from(rect.x + rect.width * 0.5),
        f64::from(rect.y + rect.height * 0.5),
        1.0,
    );
    assert!(fill(&mut coord) == rgb(0x33, 0x33, 0x33), "hovered only");
    coord.on_mouse_pressed();

    // Neither `bg` nor `hover_bg`: the theme's pressed color.
    assert!(fill(&mut coord) == rgb(0x44, 0x44, 0x44), "plain pressed");
    // Both set: `hover_bg` applies while the pointer is over the button, pressed or not.
    set_prop(&mut coord, "mode", HostValue::Int(1));
    assert!(fill(&mut coord) == rgb(0xff, 0xaa, 0x00), "both pressed");
    // Only `bg`: it takes precedence over the theme's pressed color.
    set_prop(&mut coord, "mode", HostValue::Int(2));
    assert!(fill(&mut coord) == rgb(0x11, 0xaa, 0x33), "bg pressed");
    set_prop(&mut coord, "mode", HostValue::Int(0));
    assert!(
        fill(&mut coord) == rgb(0x44, 0x44, 0x44),
        "plain pressed again"
    );
}
