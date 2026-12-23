//! WP4 engine tests for static `TextInput`: layout, theme defaults and style overrides,
//! painting, line-break normalization, frame text budget, non-target behavior, and golden.

use std::sync::Arc;

use weft_compiler::{analyze_source, ThemeValues};
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::baseline_tests::{assert_golden, fake_measure, serialize_frame};
use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::{
    build_frame, build_frame_with_text_budget, prepare_frame, DEFAULT_MAX_FRAME_TEXT_BYTES,
};
use crate::host::RuntimeErrorBuffer;
use crate::input::{Key, KeyPress, Modifiers};
use crate::live::LiveComponent;

const GOLDEN_TEXT_INPUT_IDLE: &str = include_str!("testdata/text_input_idle.golden");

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

fn vp(width: f32, height: f32) -> Size {
    Size { width, height }
}

fn input_fill_rect(dl: &DisplayList) -> Rect {
    dl.commands()
        .iter()
        .find_map(|cmd| match cmd {
            PaintCommand::FillRoundedRect { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("input FillRoundedRect")
}

fn input_text_line(dl: &DisplayList) -> (Rect, f32, String, f32, FontWeight, Color) {
    dl.commands()
        .iter()
        .find_map(|cmd| match cmd {
            PaintCommand::DrawTextLine {
                rect,
                offset_x,
                text,
                font_size,
                weight,
                color,
            } => Some((
                *rect,
                *offset_x,
                text.as_ref().to_owned(),
                *font_size,
                *weight,
                *color,
            )),
            _ => None,
        })
        .expect("input DrawTextLine")
}

// ---------------------------------------------------------------------------
// Layout: content size, width/height, automatic minimum, grow
// ---------------------------------------------------------------------------

#[test]
fn text_input_layout_content_size_plus_default_padding_and_explicit_dimensions() {
    // Default size=16 -> content 160x20, default padding=8 -> border box 176x36.
    let mut comp_default = live(r#"component App { view { TextInput("abc") } }"#);
    let frame = prepare_frame(
        &mut comp_default,
        vp(500.0, 300.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let node = frame.node_at(&[0]).expect("input node");
    let rect = node.validated_rect().expect("rect");
    let content = node.content_rect().expect("content");
    assert_eq!((rect.width, rect.height), (176.0, 36.0));
    assert_eq!((content.width, content.height), (160.0, 20.0));

    // Fractional 1.25 * size rounds up with ceil(): size=15 -> 150 x ceil(18.75)=19, +16 => 166x35.
    let mut comp_odd = live(r#"component App { view { TextInput("abc").size(15) } }"#);
    let frame_odd = prepare_frame(
        &mut comp_odd,
        vp(500.0, 300.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let rect_odd = frame_odd.node_at(&[0]).unwrap().validated_rect().unwrap();
    let content_odd = frame_odd.node_at(&[0]).unwrap().content_rect().unwrap();
    assert_eq!((rect_odd.width, rect_odd.height), (166.0, 35.0));
    assert_eq!((content_odd.width, content_odd.height), (150.0, 19.0));

    // Explicit width and height override intrinsic dimensions.
    let mut comp_sized =
        live(r#"component App { view { TextInput("abc").width(240).height(44) } }"#);
    let frame_sized = prepare_frame(
        &mut comp_sized,
        vp(500.0, 300.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let rect_sized = frame_sized.node_at(&[0]).unwrap().validated_rect().unwrap();
    assert_eq!((rect_sized.width, rect_sized.height), (240.0, 44.0));
}

#[test]
fn text_input_automatic_minimum_and_grow_in_row() {
    // 1. In a narrow Row (width 100), default TextInput does not shrink below content + padding (176).
    let mut no_shrink = live(
        r#"component App {
            view {
                Row.width(100) {
                    TextInput("abc")
                }
            }
        }"#,
    );
    let (dl, _) = build_frame(&mut no_shrink, vp(500.0, 300.0), None, None, fake_measure).unwrap();
    assert_eq!(input_fill_rect(&dl).width, 176.0);

    // 2. Explicit width below content width wins, including with zero padding.
    let mut width_zero_pad = live(
        r#"component App {
            view {
                Row.width(400) {
                    TextInput("abc").width(80).padding(0)
                }
            }
        }"#,
    );
    let (dl, _) = build_frame(
        &mut width_zero_pad,
        vp(500.0, 300.0),
        None,
        None,
        fake_measure,
    )
    .unwrap();
    assert_eq!(input_fill_rect(&dl).width, 80.0);

    // Explicit width below content width also wins in a narrow Row, and never below padding.
    let mut width_narrow_row = live(
        r#"component App {
            view {
                Row.width(60) {
                    TextInput("abc").width(80).padding(0)
                }
            }
        }"#,
    );
    let (dl, _) = build_frame(
        &mut width_narrow_row,
        vp(500.0, 300.0),
        None,
        None,
        fake_measure,
    )
    .unwrap();
    assert_eq!(input_fill_rect(&dl).width, 80.0);

    let mut width_below_padding = live(
        r#"component App {
            view {
                Row.width(400) {
                    TextInput("abc").width(10)
                }
            }
        }"#,
    );
    let (dl, _) = build_frame(
        &mut width_below_padding,
        vp(500.0, 300.0),
        None,
        None,
        fake_measure,
    )
    .unwrap();
    assert_eq!(input_fill_rect(&dl).width, 16.0);

    // 3. max_width caps the automatic minimum and rendered width.
    let mut max_w = live(
        r#"component App {
            view {
                Row.width(100) {
                    TextInput("abc").max_width(120)
                }
            }
        }"#,
    );
    let (dl, _) = build_frame(&mut max_w, vp(500.0, 300.0), None, None, fake_measure).unwrap();
    assert_eq!(input_fill_rect(&dl).width, 120.0);

    // 4. min_width(0) lets the input shrink to fit the narrow Row.
    let mut min_w_zero = live(
        r#"component App {
            view {
                Row.width(100) {
                    TextInput("abc").min_width(0)
                }
            }
        }"#,
    );
    let (dl, _) = build_frame(&mut min_w_zero, vp(500.0, 300.0), None, None, fake_measure).unwrap();
    assert_eq!(input_fill_rect(&dl).width, 100.0);

    // 5. grow(1) expands to fill remaining space in a wider Row.
    let mut grow = live(
        r#"component App {
            view {
                Row.width(340) {
                    TextInput("abc").grow(1)
                }
            }
        }"#,
    );
    let (dl, _) = build_frame(&mut grow, vp(500.0, 300.0), None, None, fake_measure).unwrap();
    assert_eq!(input_fill_rect(&dl).width, 340.0);
}

// ---------------------------------------------------------------------------
// Defaults from custom theme & style overrides
// ---------------------------------------------------------------------------

#[test]
fn text_input_defaults_come_from_active_theme_and_style_overrides_each_one() {
    let custom_theme = r#"
        theme warm {
            surface: #112233
            border: #445566
            button_radius: 10
            button_padding: 12
            font_size: 20
            text: #ddeeff
            muted: #778899
        }
        component App {
            theme = warm
            view {
                Column {
                    TextInput("themed")
                    TextInput("", placeholder: "hint")
                    TextInput("styled")
                        .padding(4)
                        .bg(#aa1122)
                        .border(2, #22bb33)
                        .radius(3)
                        .size(14)
                        .color(#3344cc)
                        .bold()
                    TextInput("borderless").border(0, #000000)
                }
            }
        }
    "#;
    let mut comp = live(custom_theme);
    let frame = prepare_frame(
        &mut comp,
        vp(600.0, 400.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let col = frame.node_at(&[0]).expect("Column");

    // 0: unstyled TextInput inherits every default from `warm`.
    let n0 = col.children().next().expect("n0");
    assert_eq!(n0.padding(), (12.0, 12.0));
    assert_eq!(n0.radius(), 10.0);
    assert_eq!(n0.font_size(), Some(20.0));
    assert_eq!(n0.font_weight(), Some(FontWeight::Regular));
    assert_eq!(n0.label_color().unwrap().0, [0xdd, 0xee, 0xff, 0xff]);
    assert_eq!(
        n0.background(),
        Some(weft_syntax::Rgba8([0x11, 0x22, 0x33, 0xff]).into())
    );
    assert_eq!(n0.hover_background(), None);
    let r0 = n0.validated_rect().unwrap();
    // 10 * 20 + 2 * 12 = 224; ceil(1.25 * 20) + 2 * 12 = 25 + 24 = 49
    assert_eq!((r0.width, r0.height), (224.0, 49.0));

    // 2: fully overridden TextInput overrides every single default.
    let n2 = col.children().nth(2).expect("n2");
    assert_eq!(n2.padding(), (4.0, 4.0));
    assert_eq!(n2.radius(), 3.0);
    assert_eq!(n2.font_size(), Some(14.0));
    assert_eq!(n2.font_weight(), Some(FontWeight::Bold));
    assert_eq!(n2.label_color().unwrap().0, [0x33, 0x44, 0xcc, 0xff]);
    assert_eq!(
        n2.background(),
        Some(weft_syntax::Rgba8([0xaa, 0x11, 0x22, 0xff]).into())
    );
    let r2 = n2.validated_rect().unwrap();
    // 10 * 14 + 2 * 4 = 148; ceil(1.25 * 14) + 2 * 4 = 18 + 8 = 26
    assert_eq!((r2.width, r2.height), (148.0, 26.0));

    let (dl, hits) = build_frame(&mut comp, vp(600.0, 400.0), None, None, fake_measure).unwrap();
    assert_eq!(hits.len(), 4);

    // Exact paint commands for all 4 inputs:
    // n0 (radius 10 >= 0.5): FillRoundedRect, StrokeRoundedRect(1, border), DrawTextLine("themed", text)
    // n1 (radius 10 >= 0.5): FillRoundedRect, StrokeRoundedRect(1, border), DrawTextLine("hint", muted)
    // n2 (radius 3 >= 1.0): FillRoundedRect(#aa1122), StrokeRoundedRect(2, #22bb33), DrawTextLine("styled", #3344cc, bold, 14)
    // n3 (border width 0): FillRoundedRect, DrawTextLine("borderless") — NO border command!
    assert_eq!(dl.commands().len(), 11);

    assert!(matches!(
        &dl.commands()[0],
        PaintCommand::FillRoundedRect { radius: 10.0, color, .. }
            if *color == Color::from_rgb8(0x11, 0x22, 0x33)
    ));
    assert!(matches!(
        &dl.commands()[1],
        PaintCommand::StrokeRoundedRect { stroke_width: 1.0, radius: 9.5, color, .. }
            if *color == Color::from_rgb8(0x44, 0x55, 0x66)
    ));
    assert!(matches!(
        &dl.commands()[2],
        PaintCommand::DrawTextLine { offset_x: 0.0, text, font_size: 20.0, weight: FontWeight::Regular, color, .. }
            if text.as_ref() == "themed" && *color == Color::from_rgb8(0xdd, 0xee, 0xff)
    ));

    // Placeholder painted in `muted`.
    assert!(matches!(
        &dl.commands()[5],
        PaintCommand::DrawTextLine { offset_x: 0.0, text, font_size: 20.0, weight: FontWeight::Regular, color, .. }
            if text.as_ref() == "hint" && *color == Color::from_rgb8(0x77, 0x88, 0x99)
    ));

    // Styled overrides painted accurately.
    assert!(matches!(
        &dl.commands()[6],
        PaintCommand::FillRoundedRect { radius: 3.0, color, .. }
            if *color == Color::from_rgb8(0xaa, 0x11, 0x22)
    ));
    assert!(matches!(
        &dl.commands()[7],
        PaintCommand::StrokeRoundedRect { stroke_width: 2.0, radius: 2.0, color, .. }
            if *color == Color::from_rgb8(0x22, 0xbb, 0x33)
    ));
    assert!(matches!(
        &dl.commands()[8],
        PaintCommand::DrawTextLine { offset_x: 0.0, text, font_size: 14.0, weight: FontWeight::Bold, color, .. }
            if text.as_ref() == "styled" && *color == Color::from_rgb8(0x33, 0x44, 0xcc)
    ));

    // Border override with width 0 suppresses the default border.
    assert!(matches!(
        &dl.commands()[9],
        PaintCommand::FillRoundedRect { .. }
    ));
    assert!(matches!(
        &dl.commands()[10],
        PaintCommand::DrawTextLine { text, .. } if text.as_ref() == "borderless"
    ));
}

// ---------------------------------------------------------------------------
// Painting: empty line without placeholder, line-break normalization
// ---------------------------------------------------------------------------

#[test]
fn text_input_paints_empty_line_without_placeholder_and_normalizes_all_line_breaks() {
    // Empty value with no placeholder still emits DrawTextLine("", theme.text).
    let mut empty_comp = live(r#"component App { view { TextInput("") } }"#);
    let (dl, _) = build_frame(&mut empty_comp, vp(400.0, 200.0), None, None, fake_measure).unwrap();
    assert_eq!(dl.commands().len(), 3);
    let (_, offset_x, line, size, weight, color) = input_text_line(&dl);
    assert_eq!(offset_x, 0.0);
    assert_eq!(line, "");
    assert_eq!(size, ThemeValues::BUILTIN.font_size);
    assert_eq!(weight, FontWeight::Regular);
    assert_eq!(color, Color::from_rgba8(ThemeValues::BUILTIN.text.0));

    // When the value has no line break, DrawTextLine shares the evaluated Arc<str> without copying.
    let mut shared_comp = live(
        r#"component App {
            state s: string = "no line breaks here"
            view { TextInput(s) }
        }"#,
    );
    let crate::value::Value::String(state_str) = shared_comp.field_value("s").expect("eval s")
    else {
        panic!("expected string state");
    };
    let (dl_shared, _) =
        build_frame(&mut shared_comp, vp(400.0, 200.0), None, None, fake_measure).unwrap();
    let drawn_arc = dl_shared
        .commands()
        .iter()
        .find_map(|cmd| match cmd {
            PaintCommand::DrawTextLine { text, .. } => Some(Arc::clone(text)),
            _ => None,
        })
        .expect("DrawTextLine");
    assert!(
        Arc::ptr_eq(&state_str.text, &drawn_arc),
        "displayed line without line breaks must share the evaluated Arc<str>"
    );

    // All 7 mandatory line-break scalars become spaces in displayed value and placeholder,
    // while `PreparedNode::label_text()` keeps the exact original source.
    let raw_breaks = "a\u{000A}b\u{000B}c\u{000C}d\u{000D}e\u{0085}f\u{2028}g\u{2029}h";
    let expected_norm = "a b c d e f g h";
    let src = format!(
        "component App {{\n  state v: string = \"{raw_breaks}\"\n  state p: string = \"{raw_breaks}\"\n  view {{\n    Column {{\n      TextInput(v)\n      TextInput(\"\", placeholder: p)\n    }}\n  }}\n}}"
    );
    let mut comp = live(&src);
    let frame = prepare_frame(
        &mut comp,
        vp(400.0, 200.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let col = frame.node_at(&[0]).unwrap();
    assert_eq!(
        col.children().next().unwrap().label_text(),
        Some(raw_breaks)
    );
    assert_eq!(col.children().nth(1).unwrap().label_text(), Some(""));

    let (dl, _) = build_frame(&mut comp, vp(400.0, 200.0), None, None, fake_measure).unwrap();
    let lines: Vec<(String, Color)> = dl
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawTextLine { text, color, .. } => {
                Some((text.as_ref().to_owned(), *color))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        lines,
        vec![
            (
                expected_norm.to_owned(),
                Color::from_rgba8(ThemeValues::BUILTIN.text.0),
            ),
            (
                expected_norm.to_owned(),
                Color::from_rgba8(ThemeValues::BUILTIN.muted.0),
            ),
        ]
    );
}

#[test]
fn text_input_evaluation_error_in_value_or_placeholder_fails_frame() {
    let mut bad_val = live(
        r#"component App {
            state z: int = 1
            derived boom: int = 1 / z
            view {
                Column {
                    TextInput("{boom}")
                    Button("break", on_click: { z = 0 })
                }
            }
        }"#,
    );
    let (_, hits) = build_frame(&mut bad_val, vp(400.0, 200.0), None, None, fake_measure).unwrap();
    bad_val
        .run_action_in_with_loops(hits[1].owner, hits[1].action.unwrap(), &hits[1].loop_values)
        .unwrap();
    assert!(build_frame(&mut bad_val, vp(400.0, 200.0), None, None, fake_measure).is_err());

    // Placeholder is evaluated even when value is non-empty, so an error in placeholder fails.
    let mut bad_ph = live(
        r#"component App {
            state z: int = 1
            derived boom: int = 1 / z
            view {
                Column {
                    TextInput("non-empty", placeholder: "{boom}")
                    Button("break", on_click: { z = 0 })
                }
            }
        }"#,
    );
    let (_, hits) = build_frame(&mut bad_ph, vp(400.0, 200.0), None, None, fake_measure).unwrap();
    bad_ph
        .run_action_in_with_loops(hits[1].owner, hits[1].action.unwrap(), &hits[1].loop_values)
        .unwrap();
    assert!(build_frame(&mut bad_ph, vp(400.0, 200.0), None, None, fake_measure).is_err());
}

// ---------------------------------------------------------------------------
// Frame text budget
// ---------------------------------------------------------------------------

#[test]
fn text_input_frame_text_budget_charges_normalized_displayed_line_only() {
    // 10 U+2028 scalars = 30 raw UTF-8 bytes, but normalized length is 10 bytes (10 ASCII spaces).
    let ten_ls = "\u{2028}".repeat(10);
    let src_ls = format!("component App {{ view {{ TextInput(\"{ten_ls}\") }} }}");
    let mut comp_ls = live(&src_ls);
    assert!(build_frame_with_text_budget(
        &mut comp_ls,
        vp(400.0, 200.0),
        None,
        None,
        10,
        fake_measure
    )
    .is_ok());
    let err =
        build_frame_with_text_budget(&mut comp_ls, vp(400.0, 200.0), None, None, 9, fake_measure)
            .expect_err("9-byte budget must reject 10-byte normalized line");
    assert!(err.contains("TextInput"), "unexpected error: {err}");

    // Placeholder (20 bytes) is charged ONLY while shown:
    // - with 5-byte value, budget of 5 succeeds;
    // - with empty value, budget of 19 fails and budget of 20 succeeds.
    let src_ph = r#"
        component App {
            state val: string = "hello"
            view {
                Column {
                    TextInput(val, placeholder: "12345678901234567890")
                    Button("clear", on_click: { val = "" })
                }
            }
        }
    "#;
    let mut comp_ph = live(src_ph);
    // Button label "clear" is 5 bytes + value "hello" is 5 bytes = 10 bytes total.
    assert!(build_frame_with_text_budget(
        &mut comp_ph,
        vp(400.0, 200.0),
        None,
        None,
        10,
        fake_measure
    )
    .is_ok());
    assert!(build_frame_with_text_budget(
        &mut comp_ph,
        vp(400.0, 200.0),
        None,
        None,
        9,
        fake_measure
    )
    .is_err());

    // Now clear `val` by clicking the button, so the 20-byte placeholder is shown (total 25 bytes).
    let (_, hits) = build_frame(&mut comp_ph, vp(400.0, 200.0), None, None, fake_measure).unwrap();
    let btn = &hits[1];
    comp_ph
        .run_action_in_with_loops(btn.owner, btn.action.unwrap(), &btn.loop_values)
        .expect("clear value");
    assert!(build_frame_with_text_budget(
        &mut comp_ph,
        vp(400.0, 200.0),
        None,
        None,
        25,
        fake_measure
    )
    .is_ok());
    assert!(build_frame_with_text_budget(
        &mut comp_ph,
        vp(400.0, 200.0),
        None,
        None,
        24,
        fake_measure
    )
    .is_err());
}

// ---------------------------------------------------------------------------
// TextInput joins hit map and focus order ahead of later buttons (WP5a)
// ---------------------------------------------------------------------------

#[test]
fn text_input_joins_hit_map_and_focus_order_before_button() {
    let src = r#"
        component App {
            state draft: string = "hello"
            view {
                Column {
                    TextInput(bind: draft)
                    Button("Go")
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let mut errors = RuntimeErrorBuffer::new();
    let outcome = coord.render_step_with_diag(
        vp(400.0, 200.0),
        fake_measure,
        |_| Ok(FrameStatus::Rendered),
        &mut errors,
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert!(errors.into_vec().is_empty());

    // Both the TextInput and the Button join hit_buttons and focus_order in paint order.
    assert_eq!(coord.hit_buttons.len(), 2);
    assert_eq!(coord.focus_order.len(), 2);

    let mut key_errors = RuntimeErrorBuffer::new();
    let tab = coord.on_key_pressed(
        &KeyPress {
            key: Key::Tab,
            text: None,
            modifiers: Modifiers::default(),
            repeat: false,
        },
        &mut key_errors,
    );
    assert!(tab.consumed);
    assert!(key_errors.into_vec().is_empty());
    assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[0].occurrence));
}

// ---------------------------------------------------------------------------
// Display-list golden for an idle TextInput
// ---------------------------------------------------------------------------

#[test]
fn text_input_idle_display_list_matches_golden() {
    let src = r#"
        theme slate {
            surface: #1e293b
            border: #475569
            text: #f8fafc
            muted: #94a3b8
            button_radius: 6
            button_padding: 8
            font_size: 16
        }
        component IdleInput {
            theme = slate
            state draft: string = "Buy milk"
            view {
                Column {
                    TextInput(bind: draft, placeholder: "Add task")
                }
            }
        }
    "#;
    let mut comp = live(src);
    let (dl, hits) = build_frame(&mut comp, vp(320.0, 120.0), None, None, fake_measure).unwrap();
    assert_eq!(hits.len(), 1);
    assert_golden(
        "text_input_idle",
        &serialize_frame(&dl, &hits),
        GOLDEN_TEXT_INPUT_IDLE,
    );
}
