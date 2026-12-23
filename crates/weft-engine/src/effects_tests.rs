//! Engine tests for the static visual effects: painting order, `opacity` and its nesting limit,
//! `shadow`, gradients, and `clip` in painting and input (RFC 0014).

use std::sync::Arc;

use weft_compiler::analyze_source;
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FrameStatus, GradientKind, PaintCommand};

use crate::baseline_tests::fake_measure;
use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::{prepare_frame, ResolvedFill, DEFAULT_MAX_FRAME_TEXT_BYTES};
use crate::host::RuntimeErrorBuffer;
use crate::input::{FakeTextQuery, ImeEvent, Key, KeyPress, Modifiers, PointerCursor, WheelDelta};
use crate::live::LiveComponent;
use crate::reload::{ReloadUpdate, Revision};

const VIEWPORT: Size = Size {
    width: 400.0,
    height: 300.0,
};

fn program(src: &str) -> Arc<weft_compiler::ExecutableProgram> {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    Arc::new(analysis.program.expect("validated program"))
}

fn live(src: &str) -> LiveComponent {
    let program = program(src);
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::new(program, comp).expect("instantiate program")
}

fn coordinator(src: &str) -> FrameCoordinator {
    let mut coord = FrameCoordinator::new(live(src));
    coord.retain_nodes();
    coord
}

fn app(view: &str) -> String {
    format!("component App {{ view {{ {view} }} }}")
}

/// Every clip and opacity group ends, each inside the ones started before it.
fn assert_balanced(list: &DisplayList) {
    let mut open = Vec::new();
    for command in list.commands() {
        match command {
            PaintCommand::PushClip { .. } => open.push("clip"),
            PaintCommand::PushOpacity { .. } => open.push("opacity"),
            PaintCommand::PopClip => assert_eq!(open.pop(), Some("clip")),
            PaintCommand::PopOpacity => assert_eq!(open.pop(), Some("opacity")),
            _ => {}
        }
    }
    assert!(open.is_empty(), "unclosed: {}", open.join(", "));
}

fn kinds(list: &DisplayList) -> Vec<&'static str> {
    list.commands()
        .iter()
        .map(|command| match command {
            PaintCommand::FillRoundedRect { .. } => "fill",
            PaintCommand::StrokeRoundedRect { .. } => "stroke",
            PaintCommand::FillRoundedBorder { .. } => "stroke",
            PaintCommand::DrawText { .. } => "text",
            PaintCommand::DrawTextLine { .. } => "line",
            PaintCommand::FillGradient { .. } => "gradient",
            PaintCommand::DrawShadow { .. } => "shadow",
            PaintCommand::PushOpacity { .. } => "opacity",
            PaintCommand::PopOpacity => "/opacity",
            PaintCommand::PushClip { .. } => "clip",
            PaintCommand::PopClip => "/clip",
        })
        .collect()
}

fn render(coord: &mut FrameCoordinator) -> DisplayList {
    let mut submitted = DisplayList::default();
    let mut errors = RuntimeErrorBuffer::new();
    let outcome = coord.render_step_with_diag(
        VIEWPORT,
        fake_measure,
        |list| {
            submitted = list.clone();
            Ok(FrameStatus::Rendered)
        },
        &mut errors,
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert_eq!(errors.into_vec().len(), 0);
    assert_balanced(&submitted);
    submitted
}

fn key(coord: &mut FrameCoordinator, key: Key) {
    let mut errors = RuntimeErrorBuffer::new();
    coord.on_key_pressed(
        &KeyPress {
            key,
            text: None,
            modifiers: Modifiers::default(),
            repeat: false,
        },
        &mut errors,
    );
    assert_eq!(errors.into_vec().len(), 0);
}

fn click(coord: &mut FrameCoordinator, x: f32, y: f32) {
    coord.on_cursor_moved(f64::from(x), f64::from(y), 1.0);
    let mut errors = RuntimeErrorBuffer::new();
    coord.on_mouse_pressed_at_scale(1.0, &mut FakeTextQuery, &mut errors);
    coord.on_mouse_released_at_scale(1.0, &mut errors);
    assert_eq!(errors.into_vec().len(), 0);
}

fn pointer_at(coord: &mut FrameCoordinator, x: f32, y: f32) -> PointerCursor {
    coord.on_cursor_moved(f64::from(x), f64::from(y), 1.0);
    coord.pointer_cursor()
}

fn rect_of(coord: &FrameCoordinator, path: &[usize]) -> Rect {
    coord
        .node_at(path)
        .expect("node")
        .visible_rect(VIEWPORT)
        .expect("visible")
}

fn hit_rects(coord: &FrameCoordinator) -> Vec<Rect> {
    coord.hit_buttons.iter().map(|b| b.rect).collect()
}

fn frame_rect(src: &str, path: &[usize]) -> Rect {
    let mut live = live(src);
    let frame = prepare_frame(
        &mut live,
        VIEWPORT,
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    frame.node_at(path).expect("node").validated_rect().unwrap()
}

const EFFECTS: &str = ".bg(linear(90, #000, #fff)).border(2, #fff).radius(8)\
     .shadow(0, 4, 8, #000000).opacity(0.5)";

#[test]
fn every_kind_paints_its_effects_in_order() {
    let around = |inner: &[&'static str]| {
        let mut all = vec!["opacity", "shadow", "gradient", "stroke"];
        all.extend_from_slice(inner);
        all.push("/opacity");
        all
    };
    for (element, expected, focused) in [
        (
            format!("Column(padding: 0){EFFECTS}.clip() {{ Text(\"a\") }}"),
            around(&["clip", "text", "/clip"]),
            None,
        ),
        (
            format!("Row(padding: 0){EFFECTS}.clip() {{ Text(\"a\") }}"),
            around(&["clip", "text", "/clip"]),
            None,
        ),
        (
            format!("ScrollView(padding: 0){EFFECTS} {{ Text(\"a\") }}"),
            around(&["clip", "text", "/clip"]),
            None,
        ),
        (
            format!("Column(padding: 0, width: 20, height: 20){EFFECTS}.clip() {{}}"),
            around(&["clip", "/clip"]),
            None,
        ),
        (format!("Text(\"a\"){EFFECTS}"), around(&["text"]), None),
        (
            format!("Button(\"a\"){EFFECTS}"),
            around(&["text"]),
            Some(around(&["text", "stroke"])),
        ),
        (
            format!("TextInput(\"a\"){EFFECTS}"),
            around(&["line"]),
            Some(around(&["line", "fill", "stroke"])),
        ),
    ] {
        let mut coord = coordinator(&app(&element));
        assert_eq!(kinds(&render(&mut coord)), expected, "{element}");
        if let Some(focused) = focused {
            key(&mut coord, Key::Tab);
            assert_eq!(kinds(&render(&mut coord)), focused, "{element}");
        }
    }
}

#[test]
fn a_clip_ends_before_the_opacity_of_its_element_and_siblings_stay_outside() {
    let src = app("Column(padding: 0) {\
           Row(padding: 0).clip().opacity(0.5) { Row(padding: 0).clip().opacity(0.5) {} }\
           Text(\"after\")\
         }");
    let mut coord = coordinator(&src);
    assert_eq!(
        kinds(&render(&mut coord)),
        ["opacity", "clip", "opacity", "clip", "/clip", "/opacity", "/clip", "/opacity", "text"]
    );
}

#[test]
fn opacity_zero_removes_the_painting_and_nothing_else() {
    for element in [
        "Column(padding: 0).bg(#000).clip(){o} { Text(\"in\") }",
        "Row(padding: 0).bg(#000){o} { Button(\"in\") Column.opacity(0.5).clip() { Text(\"deep\") } }",
        "ScrollView(padding: 0, height: 20){o} { Button(\"in\") Text(\"b\") Text(\"c\") }",
        "Column(padding: 0, width: 20, height: 20){o} {}",
        "Text(\"in\").bg(#000){o}",
        "Button(\"in\").shadow(0, 1, 2, #000){o}",
        "TextInput(\"in\"){o}",
        "Column(padding: 0){o} { Column(padding: 0).clip().opacity(0.5) { Text(\"x\") } }",
    ] {
        let view = |opacity: &str| {
            app(&format!(
                "Column(padding: 0) {{ Text(\"before\") {} Button(\"after\") }}",
                element.replace("{o}", opacity)
            ))
        };
        let mut plain = coordinator(&view(""));
        let mut one = coordinator(&view(".opacity(1)"));
        let mut zero = coordinator(&view(".opacity(0)"));
        let mut half = coordinator(&view(".opacity(0.5)"));
        let plain_list = render(&mut plain);
        let one_list = render(&mut one);
        let zero_list = render(&mut zero);
        let half_list = render(&mut half);
        assert_eq!(plain_list.commands(), one_list.commands(), "{element}");
        assert_eq!(
            kinds(&half_list)
                .iter()
                .filter(|kind| kind.ends_with("opacity"))
                .count(),
            kinds(&one_list)
                .iter()
                .filter(|kind| kind.ends_with("opacity"))
                .count()
                + 2,
            "{element}"
        );

        // What is left is `before` and `after`, as they are painted around the element.
        let all = one_list.commands();
        let rest = zero_list.commands();
        assert_eq!(rest[0], all[0], "{element}");
        assert_eq!(&rest[1..], &all[all.len() - (rest.len() - 1)..], "{element}");
        assert_eq!(kinds(&zero_list), ["text", "fill", "text"], "{element}");

        for coord in [&mut zero, &mut half] {
            assert_eq!(hit_rects(coord), hit_rects(&one));
            assert_eq!(coord.focus_order.len(), one.focus_order.len());
            assert_eq!(coord.scroll_views.len(), one.scroll_views.len());
            assert_eq!(scroll_offsets(coord), scroll_offsets(&one));
            for path in [&[0][..], &[0, 1], &[0, 2]] {
                assert_eq!(
                    coord.node_at(path).and_then(|n| n.visible_rect(VIEWPORT)),
                    one.node_at(path).and_then(|n| n.visible_rect(VIEWPORT)),
                    "{element}"
                );
            }
        }
    }
}

fn nested(opacities: &[&str], inner: &str) -> String {
    opacities.iter().rev().fold(inner.to_owned(), |inner, o| {
        format!("Column(padding: 0).opacity({o}) {{ {inner} }}")
    })
}

fn prepare_error(src: &str) -> Option<String> {
    let mut live = live(src);
    prepare_frame(
        &mut live,
        VIEWPORT,
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .err()
}

const LIMIT: &str = "more than 3 nested elements have an opacity between 0 and 1";

#[test]
fn a_fourth_translucent_element_on_one_path_fails_the_frame() {
    let three = nested(&["0.5", "1", "0.5", "0", "0.5", "1"], "Text(\"x\")");
    assert_eq!(prepare_error(&app(&three)), None);
    let across =
        "component App { view { Column.opacity(0.5) { Card() { Text(\"x\").opacity(0.5) } } } }\
        component Card { view { Column.opacity(0.5) { slot } } }";
    assert_eq!(prepare_error(across), None);

    for (src, element, component) in [
        (
            app(&nested(&["0.5", "0.5", "0.5"], "Text(\"x\").opacity(0.5)")),
            "Text",
            "App",
        ),
        (
            app(&nested(
                &["0.5", "0.5", "0.5"],
                "Button(\"x\").opacity(0.5)",
            )),
            "Button",
            "App",
        ),
        (
            app(&nested(
                &["0.5", "0.5", "0.5"],
                "TextInput(\"x\").opacity(0.5)",
            )),
            "TextInput",
            "App",
        ),
        (
            app(&nested(&["0", "0.5", "0.5", "0.5", "0.5"], "")),
            "Column",
            "App",
        ),
        (
            app(&format!(
                "ScrollView(height: 10) {{ Text(\"a\") {} }}",
                nested(&["0.5", "0.5", "0.5", "0.5"], "")
            )),
            "Column",
            "App",
        ),
        (
            "component App { view { Column.opacity(0.5) { Column.opacity(0.5) {\
             Card() { Row.opacity(0.5) {} } } } } }\
             component Card { view { Row.opacity(0.5) { slot } } }"
                .to_owned(),
            "Row",
            "App",
        ),
        (
            "component App { view { Column.opacity(0.5) { Column.opacity(0.5) {\
             Column.opacity(0.5) { Card() } } } } }\
             component Card { view { Column.opacity(0.5) {} } }"
                .to_owned(),
            "Column",
            "Card",
        ),
    ] {
        let expected = format!("element `{element}` in component `{component}`: {LIMIT}");
        assert_eq!(prepare_error(&src), Some(expected), "{src}");
    }
}

#[test]
fn a_frame_over_the_limit_keeps_the_last_one_and_can_be_switched_back() {
    let src = "style half { opacity: 0.5 } style whole { opacity: 1 }\
        component App { state on: bool = false view {\
          Column.opacity(0.5) { Column.opacity(0.5) { Column.opacity(0.5) {\
            Button(\"t\", on_click: { on = !on }).use(if on { half } else { whole })\
          } } } } }";
    let mut coord = coordinator(src);
    let first = render(&mut coord);
    let button = rect_of(&coord, &[0, 0, 0, 0]);
    click(&mut coord, button.x + 1.0, button.y + 1.0);
    let mut errors = RuntimeErrorBuffer::new();
    let mut submitted = false;
    coord.render_step_with_diag(
        VIEWPORT,
        fake_measure,
        |_| {
            submitted = true;
            Ok(FrameStatus::Rendered)
        },
        &mut errors,
    );
    assert!(!submitted);
    assert_eq!(errors.into_vec().len(), 1);
    click(&mut coord, button.x + 1.0, button.y + 1.0);
    coord.on_cursor_moved(0.0, 0.0, 1.0);
    assert_eq!(render(&mut coord).commands(), first.commands());
}

fn under_boxes(list: &DisplayList) -> Vec<bool> {
    list.commands()
        .iter()
        .filter_map(|command| match command {
            PaintCommand::DrawShadow { under_box, .. } => Some(*under_box),
            _ => None,
        })
        .collect()
}

#[test]
fn a_shadow_lies_under_the_box_only_when_the_painted_fill_is_opaque() {
    for (element, expected) in [
        ("Column.bg(#000){s} {}", vec![true]),
        ("Column.bg(#00000080){s} {}", vec![false]),
        ("Column.bg(linear(0, #000, #fff)){s} {}", vec![true]),
        ("Column.bg(radial(#000, #ffffff80)){s} {}", vec![false]),
        ("Column{s} {}", vec![false]),
        ("Text(\"a\"){s}", vec![false]),
        ("Button(\"a\"){s}", vec![true]),
        ("TextInput(\"a\"){s}", vec![true]),
    ] {
        let src = app(&element.replace("{s}", ".shadow(1, 2, 3, #000000)"));
        let mut coord = coordinator(&src);
        assert_eq!(under_boxes(&render(&mut coord)), expected, "{element}");
    }
    let invisible = app("Button(\"a\").shadow(1, 2, 3, #00000000)");
    assert_eq!(
        under_boxes(&render(&mut coordinator(&invisible))),
        Vec::<bool>::new()
    );

    let hover = app("Button(\"a\").bg(#000).hover_bg(#ffffff80).shadow(1, 2, 3, #000)");
    let mut coord = coordinator(&hover);
    assert_eq!(under_boxes(&render(&mut coord)), [true]);
    let button = rect_of(&coord, &[0]);
    coord.on_cursor_moved(f64::from(button.x + 1.0), f64::from(button.y + 1.0), 1.0);
    assert_eq!(under_boxes(&render(&mut coord)), [false]);
}

#[test]
fn a_clip_limits_painting_and_pointer_input_but_not_layout_or_focus() {
    let view = |clip: &str| {
        format!(
            "style off {{ clip: false }} component App {{ state hits: int = 0 view {{\
             Row(width: 60, height: 60, padding: 0){clip}.radius(30) {{\
             Button(\"wide\", on_click: {{ hits = hits + 1 }}).width(120).height(60).shrink(0)\
             }} }} }}"
        )
    };
    let mut coord = coordinator(&view(".clip()"));
    let list = render(&mut coord);
    assert_eq!(kinds(&list), ["clip", "fill", "text", "/clip"]);
    let row = frame_rect(&view(".clip()"), &[0]);
    let button = frame_rect(&view(".clip()"), &[0, 0]);
    assert!(button.x < row.x);
    assert_eq!(button, frame_rect(&view(""), &[0, 0]));
    assert_eq!(row, frame_rect(&view(""), &[0]));

    let middle = row.y + 30.0;
    assert_eq!(
        pointer_at(&mut coord, row.x + 30.0, middle),
        PointerCursor::Pointer
    );
    assert_eq!(
        pointer_at(&mut coord, row.x - 2.0, middle),
        PointerCursor::Default
    );
    assert_eq!(
        pointer_at(&mut coord, row.x + 2.0, row.y + 2.0),
        PointerCursor::Default
    );
    let mut unclipped = coordinator(&view(".clip().use(off)"));
    assert_eq!(kinds(&render(&mut unclipped)), ["fill", "text"]);
    assert_eq!(
        pointer_at(&mut unclipped, row.x - 2.0, middle),
        PointerCursor::Pointer
    );

    let hidden = "component App { view { Row(width: 10, height: 10, padding: 0).clip() {\
        Button(\"a\").shrink(0) Button(\"b\").shrink(0) } } }";
    let mut coord = coordinator(hidden);
    render(&mut coord);
    key(&mut coord, Key::Tab);
    key(&mut coord, Key::Tab);
    assert_eq!(coord.focused_path(), Some(vec![0, 1]));
}

#[test]
fn a_clip_limits_the_ime_cursor_area_and_the_hit_of_a_text_input() {
    let src = app("Column(width: 120, height: 14, padding: 0).clip() {\
         TextInput(\"\").width(100).height(60).shrink(0) }");
    let mut coord = coordinator(&src);
    render(&mut coord);
    let column = frame_rect(&src, &[0]);
    let input = frame_rect(&src, &[0, 0]);
    assert!(input.y < column.y);
    assert_eq!(
        pointer_at(&mut coord, input.x + 5.0, column.y - 2.0),
        PointerCursor::Default
    );
    click(&mut coord, input.x + 5.0, column.y + 7.0);
    let mut errors = RuntimeErrorBuffer::new();
    coord.on_ime_event(&ImeEvent::Enabled, &mut errors);
    render(&mut coord);
    let area = coord.ime_cursor_area().expect("cursor area");
    assert!(area.y >= column.y && area.y + area.height <= column.y + column.height);
}

fn scroll_offsets(coord: &FrameCoordinator) -> Vec<f32> {
    coord.scroll_views.iter().map(|view| view.offset).collect()
}

fn wheel(coord: &mut FrameCoordinator, x: f32, y: f32) {
    coord.on_cursor_moved(f64::from(x), f64::from(y), 1.0);
    coord.on_mouse_wheel(WheelDelta::Pixels { x: 0.0, y: -5.0 }, 1.0);
    render(coord);
}

const TALL: &str = "Button(\"a\").height(60).shrink(0) Button(\"b\").height(60).shrink(0)";

#[test]
fn the_wheel_reaches_a_scroll_view_only_where_the_clips_around_it_show_it() {
    let src = app(&format!(
        "Column(width: 120, height: 40, padding: 0).clip() {{\
         ScrollView(height: 80, padding: 0, gap: 0).shrink(0) {{ {TALL} }} }}"
    ));
    let mut coord = coordinator(&src);
    render(&mut coord);
    let column = frame_rect(&src, &[0]);
    let x = column.x + 5.0;
    wheel(&mut coord, x, column.y - 5.0);
    assert_eq!(scroll_offsets(&coord), [0.0]);
    wheel(&mut coord, x, column.y + 5.0);
    assert_eq!(scroll_offsets(&coord), [5.0]);
}

#[test]
fn clips_and_scroll_views_nest_in_either_order() {
    let src = app(&format!(
        "ScrollView(width: 120, height: 100, padding: 0, gap: 0) {{\
         Column(padding: 0, height: 40).clip().shrink(0) {{\
         ScrollView(height: 80, padding: 0, gap: 0).shrink(0) {{ {TALL} }} }}\
         Text(\"tail\").height(200).shrink(0) }}"
    ));
    let mut coord = coordinator(&src);
    render(&mut coord);
    let outer = frame_rect(&src, &[0]);
    let x = outer.x + 5.0;
    // Below the plain clip the wheel reaches the outer scroll view only.
    wheel(&mut coord, x, outer.y + 60.0);
    assert_eq!(scroll_offsets(&coord), [5.0, 0.0]);
    // The clip has moved up with the outer offset.
    wheel(&mut coord, x, outer.y + 37.0);
    assert_eq!(scroll_offsets(&coord), [10.0, 0.0]);
    wheel(&mut coord, x, outer.y + 27.0);
    assert_eq!(scroll_offsets(&coord), [10.0, 5.0]);
    assert_eq!(
        pointer_at(&mut coord, x, outer.y + 27.0),
        PointerCursor::Pointer
    );
    assert_eq!(
        pointer_at(&mut coord, x, outer.y + 33.0),
        PointerCursor::Default
    );
}

fn gradient_and_shadow(list: &DisplayList) -> (Vec<Color>, Color) {
    let mut colors = Vec::new();
    let mut shadow = Color::from_rgb8(0, 0, 0);
    for command in list.commands() {
        match command {
            PaintCommand::FillGradient { gradient, .. } => {
                assert_eq!(gradient.kind, GradientKind::Linear { angle: 90.0 });
                colors = gradient.colors.to_vec();
            }
            PaintCommand::DrawShadow { color, .. } => shadow = *color,
            _ => {}
        }
    }
    (colors, shadow)
}

#[test]
fn a_theme_switch_changes_the_token_colors_of_gradients_and_shadows() {
    let src = "theme light { accent: #111111 } theme dark { accent: #eeeeee }\
        component App { state cur: theme = light theme = cur view {\
          Button(\"t\", on_click: { cur = dark })\
          .bg(linear(90, theme.accent, #000000)).shadow(1, 1, 1, theme.accent)\
        } }";
    let mut coord = coordinator(src);
    let black = Color::from_rgb8(0, 0, 0);
    let light = Color::from_rgb8(0x11, 0x11, 0x11);
    let dark = Color::from_rgb8(0xee, 0xee, 0xee);
    assert_eq!(
        gradient_and_shadow(&render(&mut coord)),
        (vec![light, black], light)
    );
    let button = rect_of(&coord, &[0]);
    click(&mut coord, button.x + 1.0, button.y + 1.0);
    assert_eq!(
        gradient_and_shadow(&render(&mut coord)),
        (vec![dark, black], dark)
    );
}

#[test]
fn a_reload_of_an_edited_effect_keeps_state() {
    let source = |color: &str| {
        format!(
            "component App {{ state n: int = 0 view {{ Button(\"{{n}}\", on_click: {{ n = n + 1 }})\
             .bg(linear(90, {color}, #000000)).opacity(0.5) }} }}"
        )
    };
    let revision =
        |color: &str| Revision::new("entry.wf".into(), program(&source(color))).expect("revision");
    let mut coord = FrameCoordinator::from_revision(revision("#111111")).expect("coordinator");
    coord.retain_nodes();
    render(&mut coord);
    let button = rect_of(&coord, &[0]);
    click(&mut coord, button.x + 1.0, button.y + 1.0);
    let before = render(&mut coord);
    coord.accept_reload(ReloadUpdate::Ready(revision("#222222")));
    let after = render(&mut coord);
    assert_eq!(kinds(&after), ["opacity", "gradient", "text", "/opacity"]);
    assert_eq!(after.commands()[2], before.commands()[2]);
    assert_eq!(
        gradient_and_shadow(&after).0[0],
        Color::from_rgb8(0x22, 0x22, 0x22)
    );
}

#[test]
fn a_prepared_node_reports_the_resolved_fill() {
    let mut live = live(&app("Column.bg(radial(#000000, #ffffff80)) {}"));
    let frame = prepare_frame(
        &mut live,
        VIEWPORT,
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let node = frame.node_at(&[0]).expect("node");
    let Some(ResolvedFill::Gradient(gradient)) = node.background() else {
        panic!("expected a gradient");
    };
    assert_eq!(gradient.kind(), GradientKind::Radial);
    assert_eq!(gradient.colors().len(), 2);
}
