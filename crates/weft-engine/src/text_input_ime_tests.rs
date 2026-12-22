//! WP5b engine tests for `TextInput` IME: composition, preedit display/underline/caret,
//! cancellation, draining, no-focus handling, between-frame sequences, host events, engine
//! reports, cursor area, painting, limits, and composing display-list golden (RFC 0011).

use std::ops::Range;
use std::sync::Arc;

use weft_compiler::{analyze_source, ThemeValues};
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::baseline_tests::{assert_golden, fake_measure, serialize_frame};
use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::host::{HostSetup, HostValue, HostWrite, RuntimeError, RuntimeErrorBuffer};
use crate::input::{
    FakeTextQuery, ImeEvent, Key, KeyOutcome, KeyPress, Modifiers, TextQuery, MAX_IME_PREEDIT_BYTES,
};
use crate::live::LiveComponent;
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{Value, DEFAULT_MAX_INTERPOLATED_STRING_BYTES};

const GOLDEN_TEXT_INPUT_COMPOSING: &str = include_str!("testdata/text_input_composing.golden");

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

fn live_with_host(src: &str, setup: HostSetup) -> LiveComponent {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::new_with_host(program, comp, setup).expect("instantiate program")
}

fn revision(src: &str) -> Revision {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    Revision::new("entry.wf".into(), program).expect("runnable component")
}

fn vp(width: f32, height: f32) -> Size {
    Size { width, height }
}

fn render_with(
    coord: &mut FrameCoordinator,
    viewport: Size,
    status: FrameStatus,
) -> (DisplayList, Vec<RuntimeError>, RenderStepOutcome) {
    let mut submitted = DisplayList::default();
    let mut errors = RuntimeErrorBuffer::new();
    let outcome = coord.render_step_with_diag(
        viewport,
        fake_measure,
        |list| {
            submitted = list.clone();
            Ok(status)
        },
        &mut errors,
    );
    (submitted, errors.into_vec(), outcome)
}

fn render_ok(coord: &mut FrameCoordinator) -> DisplayList {
    let (dl, errors, outcome) = render_with(coord, vp(800.0, 600.0), FrameStatus::Rendered);
    assert!(
        matches!(outcome, RenderStepOutcome::Continue { .. }),
        "unexpected render outcome"
    );
    assert!(errors.is_empty(), "unexpected frame errors");
    dl
}

fn key_press(key: Key) -> KeyPress {
    KeyPress {
        key,
        text: None,
        modifiers: Modifiers::default(),
        repeat: false,
    }
}

fn text_press(text: &str) -> KeyPress {
    KeyPress {
        key: Key::Other,
        text: Some(text.into()),
        modifiers: Modifiers::default(),
        repeat: false,
    }
}

fn send_key(coord: &mut FrameCoordinator, press: &KeyPress) -> (KeyOutcome, Vec<RuntimeError>) {
    let mut errors = RuntimeErrorBuffer::new();
    let outcome = coord.on_key_pressed(press, &mut errors);
    (outcome, errors.into_vec())
}

fn send_ime(coord: &mut FrameCoordinator, event: &ImeEvent) -> (bool, Vec<RuntimeError>) {
    let mut errors = RuntimeErrorBuffer::new();
    let needs_redraw = coord.on_ime_event(event, &mut errors);
    (needs_redraw, errors.into_vec())
}

fn preedit(text: &str, cursor: Option<Range<usize>>) -> ImeEvent {
    ImeEvent::Preedit {
        text: text.to_owned(),
        cursor,
    }
}

fn commit(text: &str) -> ImeEvent {
    ImeEvent::Commit(text.to_owned())
}

fn press_at(
    coord: &mut FrameCoordinator,
    x: f32,
    y: f32,
    query: &mut dyn TextQuery,
) -> Vec<RuntimeError> {
    coord.on_cursor_moved(f64::from(x), f64::from(y), 1.0);
    let mut errors = RuntimeErrorBuffer::new();
    coord.on_mouse_pressed_at_scale(1.0, query, &mut errors);
    errors.into_vec()
}

fn field_str(coord: &mut FrameCoordinator, name: &str) -> String {
    match coord.component.field_value(name).expect("field value") {
        Value::String(s) => s.as_str().to_owned(),
        other => panic!("expected string for `{name}`, found `{other}`"),
    }
}

fn text_lines(dl: &DisplayList) -> Vec<(Rect, f32, String, Color)> {
    dl.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawTextLine {
                rect,
                offset_x,
                text,
                color,
                ..
            } => Some((*rect, *offset_x, text.as_ref().to_owned(), *color)),
            _ => None,
        })
        .collect()
}

type ColoredRects = Vec<(Rect, Color)>;

/// Extract underline rects (height == 1.0, radius == 0.0) and caret rects (width <= 2.0,
/// height > 1.0, radius == 0.0) emitted between a `DrawTextLine` and the next box/ring.
fn input_decorations(dl: &DisplayList) -> (ColoredRects, ColoredRects) {
    let mut underlines = Vec::new();
    let mut carets = Vec::new();
    let mut after_text = false;
    for cmd in dl.commands() {
        match *cmd {
            PaintCommand::DrawTextLine { .. } => {
                after_text = true;
            }
            PaintCommand::FillRoundedRect {
                rect,
                radius,
                color,
            } if after_text && radius == 0.0 => {
                if (rect.height - 1.0).abs() < 1e-4 {
                    underlines.push((rect, color));
                } else if rect.width <= 2.0 {
                    carets.push((rect, color));
                }
            }
            PaintCommand::StrokeRoundedRect { .. } | PaintCommand::FillRoundedRect { .. } => {
                after_text = false;
            }
            _ => {}
        }
    }
    (underlines, carets)
}

fn focus_rings(dl: &DisplayList) -> Vec<Rect> {
    dl.commands()
        .iter()
        .filter_map(|cmd| match *cmd {
            PaintCommand::StrokeRoundedRect {
                rect,
                stroke_width: 2.0,
                ..
            } => Some(rect),
            _ => None,
        })
        .collect()
}

fn assert_rect_close(actual: Rect, expected: Rect) {
    assert!(
        (actual.x - expected.x).abs() < 1e-3
            && (actual.y - expected.y).abs() < 1e-3
            && (actual.width - expected.width).abs() < 1e-3
            && (actual.height - expected.height).abs() < 1e-3,
        "rect mismatch: actual=({},{},{},{}), expected=({},{},{},{})",
        actual.x,
        actual.y,
        actual.width,
        actual.height,
        expected.x,
        expected.y,
        expected.width,
        expected.height,
    );
}

// ---------------------------------------------------------------------------
// Composition: preedit display, underline, caret (valid / none / invalid cursor)
// ---------------------------------------------------------------------------

#[test]
fn preedit_display_underline_and_caret_with_valid_none_and_invalid_cursor_ranges() {
    let src = r#"
        component App {
            state draft: string = "ab"
            view { TextInput(bind: draft, placeholder: "hint") }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);
    send_key(&mut coord, &key_press(Key::Tab));
    // Place caret between 'a' and 'b' (scalar 1).
    send_key(&mut coord, &key_press(Key::ArrowLeft));
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 1);

    let content = coord.focus_order[0]
        .text_input
        .as_ref()
        .unwrap()
        .content_rect;
    let expected_color = Color::from_rgba8(ThemeValues::BUILTIN.text.0);

    // 1. Preedit with valid non-empty cursor range: caret at range.start, underline covers preedit.
    let (redraw, errs) = send_ime(&mut coord, &preedit("中xy", Some(3..5)));
    assert!(redraw);
    assert!(errs.is_empty());
    // Preedit does not modify `draft` or `edit_state.text`.
    assert_eq!(field_str(&mut coord, "draft"), "ab");
    assert_eq!(coord.edit_state.as_ref().unwrap().text, "ab");

    let dl = render_ok(&mut coord);
    let lines = text_lines(&dl);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].2, "a中xyb");
    assert_eq!(lines[0].3, expected_color);

    let (underlines, carets) = input_decorations(&dl);
    assert_eq!(underlines.len(), 1);
    // "a" is 8px, "中xy" is 3 scalars * 8px = 24px -> [content.x + 8, content.x + 32].
    assert_rect_close(
        underlines[0].0,
        Rect {
            x: content.x + 8.0,
            y: content.y + 19.0,
            width: 24.0,
            height: 1.0,
        },
    );
    assert_eq!(underlines[0].1, expected_color);
    assert_eq!(carets.len(), 1);
    // cursor.start = byte 3 in "中xy" -> scalar 1 -> "a中" = 16px.
    assert_rect_close(
        carets[0].0,
        Rect {
            x: content.x + 16.0,
            y: content.y,
            width: 2.0,
            height: 20.0,
        },
    );
    assert_eq!(carets[0].1, expected_color);
    assert_eq!(focus_rings(&dl).len(), 1);

    // Verify paint order: DrawTextLine -> underline -> caret -> focus ring.
    let draw_idx = dl
        .commands()
        .iter()
        .position(|c| matches!(c, PaintCommand::DrawTextLine { .. }))
        .unwrap();
    let underline_idx = dl
        .commands()
        .iter()
        .position(|c| {
            matches!(
                c,
                PaintCommand::FillRoundedRect { rect, radius, .. }
                    if *radius == 0.0 && (rect.height - 1.0).abs() < 1e-4
            )
        })
        .unwrap();
    let caret_idx = dl
        .commands()
        .iter()
        .position(|c| {
            matches!(
                c,
                PaintCommand::FillRoundedRect { rect, radius, .. }
                    if *radius == 0.0 && rect.width <= 2.0 && rect.height > 1.0
            )
        })
        .unwrap();
    let ring_idx = dl
        .commands()
        .iter()
        .position(|c| {
            matches!(
                c,
                PaintCommand::StrokeRoundedRect { stroke_width, .. } if *stroke_width == 2.0
            )
        })
        .unwrap();
    assert!(draw_idx < underline_idx && underline_idx < caret_idx && caret_idx < ring_idx);

    // 2. Preedit with cursor = None: no caret drawn, underline + focus ring drawn, cursor area after preedit.
    let (redraw, errs) = send_ime(&mut coord, &preedit("中xy", None));
    assert!(redraw);
    assert!(errs.is_empty());
    let dl_none = render_ok(&mut coord);
    let (underlines_none, carets_none) = input_decorations(&dl_none);
    assert_eq!(underlines_none.len(), 1);
    assert!(carets_none.is_empty());
    assert_eq!(focus_rings(&dl_none).len(), 1);
    // Anchor is after preedit ("a中xy" = 4 scalars = 32px).
    assert_rect_close(
        coord.ime_cursor_area().expect("cursor area without caret"),
        Rect {
            x: content.x + 32.0,
            y: content.y,
            width: 2.0,
            height: 20.0,
        },
    );

    // 3. Invalid cursor ranges all count as no cursor (reversed, out-of-bounds, mid-UTF8 char).
    for bad_cursor in [
        Some(Range { start: 4, end: 3 }), // reversed
        Some(0..99),                      // end outside text
        Some(99..99),                     // both outside text
        Some(1..3),                       // start inside 3-byte '中'
        Some(0..2),                       // end inside 3-byte '中'
        Some(1..2),                       // both inside '中'
    ] {
        let _ = send_ime(&mut coord, &preedit("中xy", Some(0..0)));
        let (redraw, errs) = send_ime(&mut coord, &preedit("中xy", bad_cursor));
        assert!(redraw);
        assert!(errs.is_empty());
        assert_eq!(
            coord
                .edit_state
                .as_ref()
                .unwrap()
                .shown_preedit()
                .unwrap()
                .cursor,
            None
        );
        let dl_bad = render_ok(&mut coord);
        let (u, c) = input_decorations(&dl_bad);
        assert_eq!(u.len(), 1);
        assert!(c.is_empty());
        assert_eq!(focus_rings(&dl_bad).len(), 1);
    }

    // 4. On an empty input with placeholder, a shown preedit replaces the placeholder and uses `color`.
    let empty_src = r#"
        component App {
            state draft: string = ""
            view { TextInput(bind: draft, placeholder: "Type here") }
        }
    "#;
    let mut coord_empty = FrameCoordinator::new(live(empty_src));
    render_ok(&mut coord_empty);
    send_key(&mut coord_empty, &key_press(Key::Tab));
    send_ime(&mut coord_empty, &preedit("ni", Some(2..2)));
    let dl_ph = render_ok(&mut coord_empty);
    let ph_lines = text_lines(&dl_ph);
    assert_eq!(ph_lines[0].2, "ni");
    assert_eq!(ph_lines[0].3, expected_color);
}

// ---------------------------------------------------------------------------
// Composition lifecycle: commit, empty preedit, Disabled, Enabled, keys
// ---------------------------------------------------------------------------

#[test]
fn composition_commit_empty_preedit_disabled_enabled_direct_commit_and_keys() {
    let src = r#"
        component App {
            state a: string = "hi"
            state b: string = ""
            view {
                Column {
                    TextInput(bind: a)
                    TextInput(bind: b)
                    TextInput(a)
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);
    send_key(&mut coord, &key_press(Key::Tab)); // focus input A

    // 1. Preedit -> direct commit inserts and ends composition.
    send_ime(&mut coord, &preedit("zh", Some(2..2)));
    assert!(coord.edit_state.as_ref().unwrap().has_open_composition());
    let (redraw, errs) = send_ime(&mut coord, &commit("中"));
    assert!(redraw);
    assert!(errs.is_empty());
    assert_eq!(field_str(&mut coord, "a"), "hi中");
    assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());

    // 2. Empty preedit clears shown preedit, keeps composition open, then commit inserts.
    send_ime(&mut coord, &preedit("wen", Some(3..3)));
    let (redraw_empty, errs) = send_ime(&mut coord, &preedit("", None));
    assert!(redraw_empty);
    assert!(errs.is_empty());
    assert!(coord.edit_state.as_ref().unwrap().has_open_composition());
    assert!(!coord.edit_state.as_ref().unwrap().has_shown_preedit());
    let dl_cleared = render_ok(&mut coord);
    assert_eq!(text_lines(&dl_cleared)[0].2, "hi中");
    assert!(input_decorations(&dl_cleared).0.is_empty());

    let (redraw_commit, errs) = send_ime(&mut coord, &commit("文"));
    assert!(redraw_commit);
    assert!(errs.is_empty());
    assert_eq!(field_str(&mut coord, "a"), "hi中文");
    assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());

    // 3. Disabled ends composition and clears preedit without starting a drain or end request.
    send_ime(&mut coord, &preedit("abc", Some(3..3)));
    let (redraw_dis, errs) = send_ime(&mut coord, &ImeEvent::Disabled);
    assert!(redraw_dis);
    assert!(errs.is_empty());
    assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
    assert!(!coord.ime_drain.active);
    assert!(!coord.take_ime_end_request());

    // 4. Enabled ends composition and clears preedit without starting a drain or end request.
    send_ime(&mut coord, &preedit("def", Some(3..3)));
    let (redraw_en, errs) = send_ime(&mut coord, &ImeEvent::Enabled);
    assert!(redraw_en);
    assert!(errs.is_empty());
    assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
    assert!(!coord.ime_drain.active);
    assert!(!coord.take_ime_end_request());

    // 5. Commit without an earlier preedit inserts as a direct commit.
    let (redraw_direct, errs) = send_ime(&mut coord, &commit("!"));
    assert!(redraw_direct);
    assert!(errs.is_empty());
    assert_eq!(field_str(&mut coord, "a"), "hi中文!");

    // 6. Commit with empty/Cc-only text still ends the composition and clears shown preedit.
    send_ime(&mut coord, &preedit("tmp", Some(3..3)));
    let (redraw_cc, errs) = send_ime(&mut coord, &commit("\n\r\t"));
    assert!(redraw_cc);
    assert!(errs.is_empty());
    assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
    assert_eq!(field_str(&mut coord, "a"), "hi中文!");

    // 7. Preedit `a`, empty preedit, then ordinary key -> key acts and ends composition (no drain).
    send_ime(&mut coord, &preedit("a", Some(1..1)));
    send_ime(&mut coord, &preedit("", None));
    let (key_out, errs) = send_key(&mut coord, &text_press("X"));
    assert!(errs.is_empty());
    assert_eq!(
        key_out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(field_str(&mut coord, "a"), "hi中文!X");
    assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
    assert!(!coord.ime_drain.active);
    assert!(!coord.take_ime_end_request());

    // 8. Preedit `a`, empty preedit, then Tab -> focus moves to B and NO drain starts.
    send_ime(&mut coord, &preedit("a", Some(1..1)));
    send_ime(&mut coord, &preedit("", None));
    let (tab_out, errs) = send_key(&mut coord, &key_press(Key::Tab));
    assert!(errs.is_empty());
    assert_eq!(
        tab_out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[1].occurrence));
    assert!(!coord.ime_drain.active);
    assert!(!coord.take_ime_end_request());
    // Direct commit into B works because no drain started.
    let (redraw_b, errs) = send_ime(&mut coord, &commit("ok"));
    assert!(redraw_b);
    assert!(errs.is_empty());
    assert_eq!(field_str(&mut coord, "b"), "ok");

    // 9. Commit on input without `on_change` still ends the composition and clears preedit.
    send_key(&mut coord, &key_press(Key::Tab)); // focus input 2 (read-only, no on_change)
    send_ime(&mut coord, &preedit("ro", Some(2..2)));
    let (redraw_ro, errs) = send_ime(&mut coord, &commit("ignored"));
    assert!(redraw_ro);
    assert!(errs.is_empty());
    assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
    assert_eq!(field_str(&mut coord, "a"), "hi中文!X");
}

#[test]
fn every_key_press_during_shown_preedit_is_consumed_and_does_nothing() {
    let src = r#"
        component App {
            state draft: string = "hi"
            state submits: int = 0
            view {
                Column {
                    TextInput(bind: draft, on_submit: { submits = submits + 1 })
                    Button("other")
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);
    send_key(&mut coord, &key_press(Key::Tab));
    send_ime(&mut coord, &preedit("zhong", Some(2..2)));
    let focus_before = coord.focus.clone();
    let edit_before = coord.edit_state.clone();

    let keys = [
        key_press(Key::Escape),
        KeyPress {
            key: Key::Escape,
            text: None,
            modifiers: Modifiers::default(),
            repeat: true,
        },
        key_press(Key::Tab),
        KeyPress {
            key: Key::Tab,
            text: None,
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
            repeat: false,
        },
        key_press(Key::Enter),
        KeyPress {
            key: Key::Space,
            text: Some(" ".into()),
            modifiers: Modifiers::default(),
            repeat: false,
        },
        key_press(Key::ArrowLeft),
        key_press(Key::ArrowRight),
        key_press(Key::Home),
        key_press(Key::End),
        key_press(Key::Backspace),
        key_press(Key::Delete),
        key_press(Key::Process),
        text_press("z"),
        KeyPress {
            key: Key::Other,
            text: Some("a".into()),
            modifiers: Modifiers {
                ctrl: true,
                ..Default::default()
            },
            repeat: false,
        },
    ];
    for press in &keys {
        let (out, errs) = send_key(&mut coord, press);
        assert!(errs.is_empty());
        assert_eq!(
            out,
            KeyOutcome {
                consumed: true,
                needs_redraw: false,
            }
        );
    }
    assert_eq!(coord.focus, focus_before);
    assert_eq!(coord.edit_state, edit_before);
    assert_eq!(field_str(&mut coord, "draft"), "hi");
    assert_eq!(coord.component.field_value("submits"), Ok(Value::Int(0)));
    assert!(!coord.ime_drain.active);
    assert!(!coord.take_ime_end_request());
}

// ---------------------------------------------------------------------------
// Cancellation: press on B, caret press in A, frame replacing A, commit refresh,
// committed reload, and abandoned staged cancellation
// ---------------------------------------------------------------------------

#[test]
fn cancellation_across_press_b_caret_press_a_frame_refresh_commit_refresh_reload_and_abandoned() {
    let two_inputs_src = r#"
        component App {
            state a: string = "abcd"
            state b: string = "xy"
            state show_a: bool = true
            view {
                Column(gap: 12) {
                    if show_a {
                        TextInput(bind: a)
                    }
                    TextInput(bind: b)
                    Button("replace", on_click: { a = "REPLACED" })
                    Button("hide_a", on_click: { show_a = false })
                }
            }
        }
    "#;

    // 1. Composition in A, press on B, then empty preedit and commit -> nothing reaches A or B.
    {
        let mut coord = FrameCoordinator::new(live(two_inputs_src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab)); // focus A
        send_ime(&mut coord, &preedit("zhong", Some(5..5)));
        let b_rect = coord.hit_buttons[1].rect;
        let errs = press_at(
            &mut coord,
            b_rect.x + b_rect.width * 0.5,
            b_rect.y + b_rect.height * 0.5,
            &mut FakeTextQuery,
        );
        assert!(errs.is_empty());
        assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[1].occurrence));
        assert!(coord.ime_drain.active);
        assert!(coord.take_ime_end_request());
        assert!(!coord.take_ime_end_request());

        let (r1, e1) = send_ime(&mut coord, &preedit("", None));
        let (r2, e2) = send_ime(&mut coord, &commit("中"));
        assert!(!r1 && e1.is_empty());
        assert!(!r2 && e2.is_empty());
        assert_eq!(field_str(&mut coord, "a"), "abcd");
        assert_eq!(field_str(&mut coord, "b"), "xy");
    }

    // 2. Composition in A, press that moves caret in A, then empty preedit and commit -> discarded.
    {
        let mut coord = FrameCoordinator::new(live(two_inputs_src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab)); // focus A (caret 4)
        send_ime(&mut coord, &preedit("zhong", Some(5..5)));
        let a_rect = coord.hit_buttons[0].rect;
        let a_content = coord.focus_order[0]
            .text_input
            .as_ref()
            .unwrap()
            .content_rect;
        let errs = press_at(
            &mut coord,
            a_content.x + 8.0, // scalar 1
            a_rect.y + a_rect.height * 0.5,
            &mut FakeTextQuery,
        );
        assert!(errs.is_empty());
        assert_eq!(coord.edit_state.as_ref().unwrap().caret, 1);
        assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
        assert!(coord.ime_drain.active);
        assert!(coord.take_ime_end_request());

        send_ime(&mut coord, &preedit("", None));
        send_ime(&mut coord, &commit("中"));
        assert_eq!(field_str(&mut coord, "a"), "abcd");
    }

    // 3. Frame that replaces A's text (including staged cancellation on abandoned frame).
    {
        let mut coord = FrameCoordinator::new(live(two_inputs_src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab)); // focus A
        send_ime(&mut coord, &preedit("zhong", Some(5..5)));
        render_ok(&mut coord);

        // Click "replace" button (keeps focus on A and changes `a` to "REPLACED").
        let rep_rect = coord.hit_buttons[2].rect;
        press_at(
            &mut coord,
            rep_rect.x + rep_rect.width * 0.5,
            rep_rect.y + rep_rect.height * 0.5,
            &mut FakeTextQuery,
        );
        let mut rel_errs = RuntimeErrorBuffer::new();
        assert!(coord.on_mouse_released(&mut rel_errs));
        assert!(rel_errs.is_empty());

        // Abandoned preparation (NeedsRedraw / Skipped / Occluded) changes NOTHING!
        let saved_edit = coord.edit_state.clone();
        for status in [
            FrameStatus::NeedsRedraw,
            FrameStatus::Skipped,
            FrameStatus::Occluded,
        ] {
            let (_, errs, _) = render_with(&mut coord, vp(800.0, 600.0), status);
            assert!(errs.is_empty());
            assert_eq!(coord.edit_state, saved_edit);
            assert!(!coord.ime_drain.active);
            assert!(!coord.take_ime_end_request());
        }

        // Committed frame replaces A's text, cancels composition, starts drain and end request.
        let dl = render_ok(&mut coord);
        assert_eq!(text_lines(&dl)[0].2, "REPLACED");
        assert!(input_decorations(&dl).0.is_empty());
        assert_eq!(coord.edit_state.as_ref().unwrap().text, "REPLACED");
        assert_eq!(coord.edit_state.as_ref().unwrap().caret, 8);
        assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
        assert!(coord.ime_drain.active);
        assert!(coord.take_ime_end_request());

        send_ime(&mut coord, &preedit("", None));
        send_ime(&mut coord, &commit("中"));
        assert_eq!(field_str(&mut coord, "a"), "REPLACED");
    }

    // 4. Submitted frame where A disappears (if branch closes): staged on abandoned, cancels on Rendered.
    {
        let mut coord = FrameCoordinator::new(live(two_inputs_src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab)); // focus A
        send_ime(&mut coord, &preedit("zhong", Some(5..5)));
        let hide_rect = coord.hit_buttons[3].rect;
        press_at(
            &mut coord,
            hide_rect.x + hide_rect.width * 0.5,
            hide_rect.y + hide_rect.height * 0.5,
            &mut FakeTextQuery,
        );
        let mut rel_errs = RuntimeErrorBuffer::new();
        assert!(coord.on_mouse_released(&mut rel_errs));

        let (_, errs, _) = render_with(&mut coord, vp(800.0, 600.0), FrameStatus::NeedsRedraw);
        assert!(errs.is_empty());
        assert!(coord.focus.is_some());
        assert!(coord.edit_state.as_ref().unwrap().has_open_composition());
        assert!(!coord.ime_drain.active);
        assert!(!coord.take_ime_end_request());

        render_ok(&mut coord);
        assert_eq!(coord.focus, None);
        assert_eq!(coord.edit_state, None);
        assert!(coord.ime_drain.active);
        assert!(coord.take_ime_end_request());
    }

    // 5. Commit whose refresh replaces A's text cancels composition and discards THIS commit.
    {
        let mut coord = FrameCoordinator::new(live(two_inputs_src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab)); // focus A
        send_ime(&mut coord, &preedit("zhong", Some(5..5)));

        // Click "replace" button with NO frame in between.
        let rep_rect = coord.hit_buttons[2].rect;
        press_at(
            &mut coord,
            rep_rect.x + rep_rect.width * 0.5,
            rep_rect.y + rep_rect.height * 0.5,
            &mut FakeTextQuery,
        );
        let mut rel_errs = RuntimeErrorBuffer::new();
        assert!(coord.on_mouse_released(&mut rel_errs));
        assert!(rel_errs.is_empty());

        // Commit arrives -> refresh sees "REPLACED" != "abcd" -> cancels composition -> discards commit!
        let (redraw, errs) = send_ime(&mut coord, &commit("中"));
        assert!(redraw);
        assert!(errs.is_empty());
        assert_eq!(field_str(&mut coord, "a"), "REPLACED");
        assert_eq!(coord.edit_state.as_ref().unwrap().text, "REPLACED");
        assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
        assert!(coord.ime_drain.active);
        assert!(coord.take_ime_end_request());

        // Subsequent commit is also drained.
        send_ime(&mut coord, &commit("文"));
        assert_eq!(field_str(&mut coord, "a"), "REPLACED");
    }

    // 6. Committed reload cancels composition (abandoned reload does not) and drain survives reload.
    {
        let v1 = r#"
            component App {
                state draft: string = "v1"
                view { TextInput(bind: draft) }
            }
        "#;
        let v2 = r#"
            component App {
                state draft: string = "v1"
                view { Column { TextInput(bind: draft) } }
            }
        "#;
        let mut coord = FrameCoordinator::from_revision(revision(v1)).expect("initial");
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab));
        send_ime(&mut coord, &preedit("zhong", Some(5..5)));

        // Abandoned reload keeps composition, no drain, no end request.
        coord.accept_reload(ReloadUpdate::Ready(revision(v2)));
        let (_, errs, _) = render_with(&mut coord, vp(800.0, 600.0), FrameStatus::NeedsRedraw);
        assert!(errs.is_empty());
        assert!(coord.edit_state.as_ref().unwrap().has_open_composition());
        assert!(!coord.ime_drain.active);
        assert!(!coord.take_ime_end_request());

        // Committed reload cancels composition -> focus/edit cleared, drain active, end request set.
        render_ok(&mut coord);
        assert_eq!(coord.focus, None);
        assert_eq!(coord.edit_state, None);
        assert!(coord.ime_drain.active);
        assert!(coord.take_ime_end_request());

        // Focus input in new generation -> late empty preedit + commit still discarded by drain!
        send_key(&mut coord, &key_press(Key::Tab));
        send_ime(&mut coord, &preedit("", None));
        send_ime(&mut coord, &commit("中"));
        assert_eq!(field_str(&mut coord, "draft"), "v1");

        // Another committed reload WITHOUT an open composition still preserves the active drain!
        coord.accept_reload(ReloadUpdate::Ready(revision(v1)));
        render_ok(&mut coord);
        assert!(coord.ime_drain.active);
        assert!(!coord.take_ime_end_request());
        send_key(&mut coord, &key_press(Key::Tab));
        send_ime(&mut coord, &commit("late"));
        assert_eq!(field_str(&mut coord, "draft"), "v1");
    }

    // 7. A host write replacing a controlled input's value cancels its open composition on frame.
    {
        let prop_src = r#"
            component App {
                prop query: string = "old"
                view { TextInput(query, on_change: |p| {}) }
            }
        "#;
        let mut coord = FrameCoordinator::new(live(prop_src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab));
        send_ime(&mut coord, &preedit("zh", Some(2..2)));
        let mut write_errs = RuntimeErrorBuffer::new();
        assert!(coord.apply_host_writes(
            vec![HostWrite::Set {
                prop: "query".into(),
                value: HostValue::String("host-updated".into()),
            }],
            &mut write_errs,
        ));
        assert!(write_errs.is_empty());
        render_ok(&mut coord);
        assert_eq!(coord.edit_state.as_ref().unwrap().text, "host-updated");
        assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
        assert!(coord.ime_drain.active);
        assert!(coord.take_ime_end_request());
    }
}

// ---------------------------------------------------------------------------
// Draining & Enabled-before-preedit direct commit
// ---------------------------------------------------------------------------

#[test]
fn draining_rules_and_enabled_before_preedit_direct_commit() {
    let src = r#"
        component App {
            state a: string = "A"
            state b: string = "B"
            view {
                Column(gap: 12) {
                    TextInput(bind: a)
                    TextInput(bind: b)
                }
            }
        }
    "#;

    // 1. After cancellation: Disabled -> Enabled -> Commit is discarded; new preedit then works.
    {
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab)); // focus A
        send_ime(&mut coord, &preedit("zh", Some(2..2)));

        // Cancel by pressing on B.
        let b_rect = coord.hit_buttons[1].rect;
        press_at(
            &mut coord,
            b_rect.x + b_rect.width * 0.5,
            b_rect.y + b_rect.height * 0.5,
            &mut FakeTextQuery,
        );
        assert!(coord.ime_drain.active);
        assert!(!coord.ime_drain.saw_enabled);

        // Wayland-style Disabled then Enabled during drain: commit is STILL discarded.
        send_ime(&mut coord, &ImeEvent::Disabled);
        assert!(coord.ime_drain.active);
        assert!(!coord.ime_drain.saw_enabled);

        send_ime(&mut coord, &ImeEvent::Enabled);
        assert!(coord.ime_drain.active);
        assert!(coord.ime_drain.saw_enabled);

        let (redraw, errs) = send_ime(&mut coord, &commit("stale"));
        assert!(!redraw && errs.is_empty());
        assert_eq!(field_str(&mut coord, "b"), "B");

        // A new composition with a preedit ends the drain and works!
        let (redraw_p, errs_p) = send_ime(&mut coord, &preedit("ni", Some(2..2)));
        assert!(redraw_p && errs_p.is_empty());
        assert!(!coord.ime_drain.active);
        let (redraw_c, errs_c) = send_ime(&mut coord, &commit("你"));
        assert!(redraw_c && errs_c.is_empty());
        assert_eq!(field_str(&mut coord, "b"), "B你");
    }

    // 2. Direct commit works again after Enabled followed by Disabled during drain.
    {
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab)); // focus A
        send_ime(&mut coord, &preedit("zh", Some(2..2)));
        let b_rect = coord.hit_buttons[1].rect;
        press_at(
            &mut coord,
            b_rect.x + b_rect.width * 0.5,
            b_rect.y + b_rect.height * 0.5,
            &mut FakeTextQuery,
        );
        assert!(coord.ime_drain.active);

        // Disabled BEFORE Enabled does not end the drain.
        send_ime(&mut coord, &ImeEvent::Disabled);
        assert!(coord.ime_drain.active);
        send_ime(&mut coord, &commit("dropped1"));
        assert_eq!(field_str(&mut coord, "b"), "B");

        // Enabled records saw_enabled, then Disabled ends the drain.
        send_ime(&mut coord, &ImeEvent::Enabled);
        assert!(coord.ime_drain.active && coord.ime_drain.saw_enabled);
        send_ime(&mut coord, &ImeEvent::Disabled);
        assert!(!coord.ime_drain.active);

        // Direct commit (no preedit) now inserts!
        let (redraw, errs) = send_ime(&mut coord, &commit("。"));
        assert!(redraw && errs.is_empty());
        assert_eq!(field_str(&mut coord, "b"), "B。");
    }

    // 3. Enabled in A, press on B BEFORE any preedit, then empty preedit + commit -> inserts in B!
    {
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab)); // focus A
        send_ime(&mut coord, &ImeEvent::Enabled);
        let b_rect = coord.hit_buttons[1].rect;
        press_at(
            &mut coord,
            b_rect.x + b_rect.width * 0.5,
            b_rect.y + b_rect.height * 0.5,
            &mut FakeTextQuery,
        );
        assert!(!coord.ime_drain.active);
        assert!(!coord.take_ime_end_request());

        let (r_empty, e_empty) = send_ime(&mut coord, &preedit("", None));
        assert!(!r_empty && e_empty.is_empty());
        let (r_commit, e_commit) = send_ime(&mut coord, &commit("直接"));
        assert!(r_commit && e_commit.is_empty());
        assert_eq!(field_str(&mut coord, "a"), "A");
        assert_eq!(field_str(&mut coord, "b"), "B直接");
    }
}

// ---------------------------------------------------------------------------
// No focus & empty preedit without open composition
// ---------------------------------------------------------------------------

#[test]
fn ime_events_ignored_when_no_input_focused_and_empty_preedit_noop() {
    let src = r#"
        component App {
            state draft: string = "init"
            view {
                Column {
                    Button("Btn")
                    TextInput(bind: draft)
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);

    // Nothing focused: preedit and commit ignored.
    assert!(!coord.ime_wanted());
    assert!(!send_ime(&mut coord, &preedit("zh", Some(2..2))).0);
    assert!(!send_ime(&mut coord, &commit("中")).0);
    assert_eq!(field_str(&mut coord, "draft"), "init");

    // Button focused: preedit and commit ignored.
    send_key(&mut coord, &key_press(Key::Tab));
    assert!(!coord.ime_wanted());
    assert!(!send_ime(&mut coord, &preedit("zh", Some(2..2))).0);
    assert!(!send_ime(&mut coord, &commit("中")).0);
    assert_eq!(field_str(&mut coord, "draft"), "init");

    // Focus TextInput: empty preedit without an open composition neither opens nor ends a drain.
    send_key(&mut coord, &key_press(Key::Tab));
    assert!(coord.ime_wanted());
    // Start a drain by opening and canceling via press on self.
    send_ime(&mut coord, &preedit("x", Some(1..1)));
    let input_rect = coord.hit_buttons[1].rect;
    press_at(
        &mut coord,
        input_rect.x + 8.0,
        input_rect.y + input_rect.height * 0.5,
        &mut FakeTextQuery,
    );
    assert!(coord.ime_drain.active);
    let (redraw, errs) = send_ime(&mut coord, &preedit("", None));
    assert!(!redraw && errs.is_empty());
    assert!(coord.ime_drain.active);
    assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
}

// ---------------------------------------------------------------------------
// The sequences: Enter clearing draft & Add button click, then preedit -> empty -> commit
// ---------------------------------------------------------------------------

#[test]
fn ime_sequences_after_enter_submit_and_add_button_click_without_frame() {
    let src = r#"
        component App {
            state draft: string = "milk"
            state items: list<string> = []
            view {
                Column {
                    TextInput(bind: draft, on_submit: {
                        items = items.append(draft)
                        draft = ""
                    })
                    Button("Add", on_click: {
                        items = items.append(draft)
                        draft = ""
                    })
                }
            }
        }
    "#;

    // Path 1: Enter clears `draft`, followed immediately by preedit "zhong", empty preedit, commit "中".
    {
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab)); // focus input
        let (out, errs) = send_key(&mut coord, &key_press(Key::Enter));
        assert!(out.consumed && errs.is_empty());
        assert_eq!(field_str(&mut coord, "draft"), "");

        let (r1, e1) = send_ime(&mut coord, &preedit("zhong", Some(5..5)));
        let (r2, e2) = send_ime(&mut coord, &preedit("", None));
        let (r3, e3) = send_ime(&mut coord, &commit("中"));
        assert!(r1 && e1.is_empty());
        assert!(r2 && e2.is_empty());
        assert!(r3 && e3.is_empty());
        assert_eq!(field_str(&mut coord, "draft"), "中");
        assert!(!coord.ime_drain.active);
        assert!(!coord.take_ime_end_request());
    }

    // Path 2: Add button click clears `draft` while keeping focus, then preedit "zhong", empty, commit "中".
    {
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab)); // focus input
        let add_rect = coord.hit_buttons[1].rect;
        press_at(
            &mut coord,
            add_rect.x + add_rect.width * 0.5,
            add_rect.y + add_rect.height * 0.5,
            &mut FakeTextQuery,
        );
        let mut rel_errs = RuntimeErrorBuffer::new();
        assert!(coord.on_mouse_released(&mut rel_errs));
        assert!(rel_errs.is_empty());
        assert_eq!(field_str(&mut coord, "draft"), "");

        let (r1, e1) = send_ime(&mut coord, &preedit("zhong", Some(5..5)));
        let (r2, e2) = send_ime(&mut coord, &preedit("", None));
        let (r3, e3) = send_ime(&mut coord, &commit("中"));
        assert!(r1 && e1.is_empty());
        assert!(r2 && e2.is_empty());
        assert!(r3 && e3.is_empty());
        assert_eq!(field_str(&mut coord, "draft"), "中");
        assert!(!coord.ime_drain.active);
        assert!(!coord.take_ime_end_request());
    }
}

// ---------------------------------------------------------------------------
// Host events: IME commit through child's forwarded action(string)
// ---------------------------------------------------------------------------

#[test]
fn ime_commit_through_forwarded_action_delivers_single_host_event_with_whole_proposal() {
    let src = r#"
        component App {
            prop on_draft: action(string)
            state draft: string = "hi"
            view {
                Child(value: draft, on_edit: on_draft)
            }
        }
        component Child {
            prop value: string = ""
            prop on_edit: action(string)
            view {
                TextInput(value, on_change: on_edit)
            }
        }
    "#;
    let setup = HostSetup {
        values: Vec::new(),
        bindings: vec!["on_draft".to_string()],
    };
    let mut coord = FrameCoordinator::new(live_with_host(src, setup));
    render_ok(&mut coord);
    send_key(&mut coord, &key_press(Key::Tab));

    // Preedit delivers no host events.
    send_ime(&mut coord, &preedit("zhong", Some(5..5)));
    assert!(coord.take_host_events().is_empty());

    // Commit delivers exactly one host event under the root prop's name with the whole proposal.
    let (redraw, errs) = send_ime(&mut coord, &commit("中"));
    assert!(redraw && errs.is_empty());
    let events = coord.take_host_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].name(), "on_draft");
    assert_eq!(events[0].args(), &[HostValue::String("hi中".to_string())]);

    // Inline on_change invoking a bound callback then failing queues the event and reports Action error.
    let fail_src = r#"
        component App {
            prop on_draft: action(string)
            state draft: string = "a"
            state zero: int = 0
            view {
                TextInput(draft, on_change: |p| {
                    on_draft(p)
                    zero = 1 / zero
                })
            }
        }
    "#;
    let setup_fail = HostSetup {
        values: Vec::new(),
        bindings: vec!["on_draft".to_string()],
    };
    let mut coord_fail = FrameCoordinator::new(live_with_host(fail_src, setup_fail));
    render_ok(&mut coord_fail);
    send_key(&mut coord_fail, &key_press(Key::Tab));
    let (redraw_f, errs_f) = send_ime(&mut coord_fail, &commit("中"));
    assert!(redraw_f);
    assert_eq!(errs_f.len(), 1);
    assert!(matches!(errs_f[0], RuntimeError::Action(_)));
    let events_f = coord_fail.take_host_events();
    assert_eq!(events_f.len(), 1);
    assert_eq!(events_f[0].name(), "on_draft");
    assert_eq!(events_f[0].args(), &[HostValue::String("a中".to_string())]);
}

// ---------------------------------------------------------------------------
// Reports: wanted IME state & end requests with clearing
// ---------------------------------------------------------------------------

#[test]
fn reports_ime_wanted_and_end_request_clearing() {
    let src = r#"
        component App {
            state draft: string = "a"
            view {
                Column {
                    Button("b")
                    TextInput(bind: draft)
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);

    assert!(!coord.ime_wanted());
    assert!(!coord.take_ime_end_request());

    // Focus Button -> IME not wanted.
    send_key(&mut coord, &key_press(Key::Tab));
    assert!(!coord.ime_wanted());

    // Focus TextInput -> IME wanted.
    send_key(&mut coord, &key_press(Key::Tab));
    assert!(coord.ime_wanted());
    assert!(!coord.take_ime_end_request());

    // Open composition and cancel via press on empty space -> IME not wanted, end request once.
    send_ime(&mut coord, &preedit("x", Some(1..1)));
    press_at(&mut coord, 0.0, 0.0, &mut FakeTextQuery);
    assert!(!coord.ime_wanted());
    assert!(coord.take_ime_end_request());
    assert!(!coord.take_ime_end_request());
}

// ---------------------------------------------------------------------------
// Cursor area: long preedit scrolled, RTL placeholder, after U+2028, clipped away
// ---------------------------------------------------------------------------

#[test]
fn cursor_area_for_long_preedit_rtl_placeholder_u2028_and_clipped_box() {
    // 1. Long preedit whose cursor is at its end, while insertion point is scrolled out of input.
    {
        let src = r#"
            component App {
                state draft: string = "ab"
                view { TextInput(bind: draft).width(80).padding(0).size(16) }
            }
        "#;
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        assert_eq!(coord.ime_cursor_area(), None);
        send_key(&mut coord, &key_press(Key::Tab));
        // 20-char preedit = 160px; total line "ab" + 20 = 176px in 80px box -> insertion point at
        // 16px is scrolled well past the left edge (offset = 176 + 2 - 80 = 98px).
        let long_preedit = "01234567890123456789";
        send_ime(&mut coord, &preedit(long_preedit, Some(20..20)));
        render_ok(&mut coord);
        let content = coord.focus_order[0]
            .text_input
            .as_ref()
            .unwrap()
            .content_rect;
        // Insertion point x = content.x + 16 - 98 = content.x - 82 (scrolled out of sight!).
        assert!(coord.edit_state.as_ref().unwrap().text_offset > 16.0);
        // Cursor area is at right edge of content box: x = content.x + 78, w = 2, h = 20.
        assert_rect_close(
            coord.ime_cursor_area().expect("cursor area"),
            Rect {
                x: content.x + 78.0,
                y: content.y,
                width: 2.0,
                height: 20.0,
            },
        );

        // Same long preedit without a cursor: anchor is after preedit, still at right edge!
        send_ime(&mut coord, &preedit(long_preedit, None));
        render_ok(&mut coord);
        assert_rect_close(
            coord.ime_cursor_area().expect("cursor area without cursor"),
            Rect {
                x: content.x + 78.0,
                y: content.y,
                width: 2.0,
                height: 20.0,
            },
        );
    }

    // 2. Focused empty input with a long right-to-left placeholder -> area at content left edge.
    {
        let rtl_ph = "مرحبا بك في عالم ويفت العربي الطويل جدا";
        let src = format!(
            "component App {{\n  state draft: string = \"\"\n  view {{ TextInput(bind: draft, placeholder: \"{rtl_ph}\").width(80).padding(4).size(16) }}\n}}"
        );
        let mut coord = FrameCoordinator::new(live(&src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab));
        render_ok(&mut coord);
        let content = coord.focus_order[0]
            .text_input
            .as_ref()
            .unwrap()
            .content_rect;
        assert_rect_close(
            coord.ime_cursor_area().expect("placeholder cursor area"),
            Rect {
                x: content.x,
                y: content.y,
                width: 2.0,
                height: 20.0,
            },
        );
    }

    // 3. After U+2028, cursor area maps to the right scalar (both in edit text and in preedit).
    {
        // "A\u{2028}é": in source, 'é' starts at byte 4, in normalized line "A é" at byte 2 (scalar 2 -> 16px).
        let src = "component App {\n  state draft: string = \"A\u{2028}é\"\n  view { TextInput(bind: draft).size(16) }\n}";
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab));
        // Move left once -> caret at scalar 2 (between U+2028 and 'é').
        send_key(&mut coord, &key_press(Key::ArrowLeft));
        render_ok(&mut coord);
        let content = coord.focus_order[0]
            .text_input
            .as_ref()
            .unwrap()
            .content_rect;
        assert_rect_close(
            coord.ime_cursor_area().expect("area after U+2028"),
            Rect {
                x: content.x + 16.0,
                y: content.y,
                width: 2.0,
                height: 20.0,
            },
        );

        // Preedit "x\u{2028}é" with cursor at byte 4..6 ('é' = scalar 2 of preedit, scalar 4 of
        // displayed "A x éé" -> 4 * 8px = 32px, NOT byte 4 + 2 = 6!).
        send_ime(&mut coord, &preedit("x\u{2028}é", Some(4..6)));
        let dl = render_ok(&mut coord);
        assert_eq!(text_lines(&dl)[0].2, "A x éé");
        assert_rect_close(
            coord.ime_cursor_area().expect("preedit area after U+2028"),
            Rect {
                x: content.x + 32.0,
                y: content.y,
                width: 2.0,
                height: 20.0,
            },
        );
    }

    // 4. Area clipped away entirely by content box -> None.
    {
        let src = r#"
            component App {
                state draft: string = "abc"
                view { TextInput(bind: draft).width(0).padding(0).size(16) }
            }
        "#;
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab));
        render_ok(&mut coord);
        assert_eq!(coord.ime_cursor_area(), None);
    }
}

// ---------------------------------------------------------------------------
// Painting: preedit line breaks, clipped underline, composing display-list golden
// ---------------------------------------------------------------------------

#[test]
fn preedit_normalizes_line_breaks_clips_underline_and_matches_composing_golden() {
    // 1. All 7 mandatory line breaks become spaces in the preedit.
    {
        let src = r#"
            component App {
                state draft: string = "a"
                view { TextInput(bind: draft) }
            }
        "#;
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab));
        send_ime(
            &mut coord,
            &preedit(
                "1\u{000A}2\u{000B}3\u{000C}4\u{000D}5\u{0085}6\u{2028}7\u{2029}8",
                Some(0..0),
            ),
        );
        let dl = render_ok(&mut coord);
        assert_eq!(text_lines(&dl)[0].2, "a1 2 3 4 5 6 7 8");
    }

    // 2. Underline is clipped to the content box when preedit overflows.
    {
        let src = r#"
            component App {
                state draft: string = ""
                view { TextInput(bind: draft).width(40).padding(0).size(16) }
            }
        "#;
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab));
        // 10-char preedit = 80px in 40px content box, cursor at end -> offset = 42px.
        // Raw underline: x = content.x - 42, width = 80 -> right edge = content.x + 38.
        // Clipped to [content.x, content.x + 40] -> [content.x, content.x + 38], width 38.
        send_ime(&mut coord, &preedit("0123456789", Some(10..10)));
        let dl = render_ok(&mut coord);
        let content = coord.focus_order[0]
            .text_input
            .as_ref()
            .unwrap()
            .content_rect;
        let (underlines, carets) = input_decorations(&dl);
        assert_eq!(underlines.len(), 1);
        assert_rect_close(
            underlines[0].0,
            Rect {
                x: content.x,
                y: content.y + 19.0,
                width: 38.0,
                height: 1.0,
            },
        );
        assert_eq!(carets.len(), 1);
        assert_rect_close(
            carets[0].0,
            Rect {
                x: content.x + 38.0,
                y: content.y,
                width: 2.0,
                height: 20.0,
            },
        );
    }

    // 3. Display-list golden for a composing input.
    {
        let src = r#"
            theme slate {
                surface: #1e293b
                border: #475569
                text: #f8fafc
                muted: #94a3b8
                accent: #38bdf8
                button_radius: 6
                button_padding: 8
                font_size: 16
            }
            component ComposingInput {
                theme = slate
                state draft: string = "Buy "
                view {
                    Column {
                        TextInput(bind: draft, placeholder: "Add task")
                    }
                }
            }
        "#;
        let mut coord = FrameCoordinator::new(live(src));
        let (_, errs, _) = render_with(&mut coord, vp(320.0, 120.0), FrameStatus::Rendered);
        assert!(errs.is_empty());
        send_key(&mut coord, &key_press(Key::Tab));
        send_ime(&mut coord, &preedit("zhong", Some(2..5)));
        let (dl, errs, _) = render_with(&mut coord, vp(320.0, 120.0), FrameStatus::Rendered);
        assert!(errs.is_empty());
        assert_golden(
            "text_input_composing",
            &serialize_frame(&dl, &coord.hit_buttons),
            GOLDEN_TEXT_INPUT_COMPOSING,
        );
    }
}

// ---------------------------------------------------------------------------
// Limits: 64 KiB preedit, 1 MiB commit after Cc removal, invalid line_spans,
//         and frame text budget replacement
// ---------------------------------------------------------------------------

#[test]
fn limits_preedit_64kib_commit_1mib_invalid_spans_and_budget_replacement() {
    // 1. Preedit over 64 KiB clears the preedit and keeps the composition open so commit inserts.
    {
        let src = r#"
            component App {
                state draft: string = "ok"
                view { TextInput(bind: draft) }
            }
        "#;
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab));

        // Exact 64 KiB is accepted.
        let exact = "a".repeat(MAX_IME_PREEDIT_BYTES);
        let (r_exact, errs) = send_ime(&mut coord, &preedit(&exact, Some(0..0)));
        assert!(r_exact && errs.is_empty());
        assert!(coord.edit_state.as_ref().unwrap().has_shown_preedit());

        // 64 KiB + 1 counts as empty text: clears preedit, keeps composition open.
        let over = "b".repeat(MAX_IME_PREEDIT_BYTES + 1);
        let (r_over, errs) = send_ime(&mut coord, &preedit(&over, Some(0..0)));
        assert!(r_over && errs.is_empty());
        assert!(coord.edit_state.as_ref().unwrap().has_open_composition());
        assert!(!coord.edit_state.as_ref().unwrap().has_shown_preedit());

        // Later commit still inserts into the input!
        let (r_commit, errs) = send_ime(&mut coord, &commit("!"));
        assert!(r_commit && errs.is_empty());
        assert_eq!(field_str(&mut coord, "draft"), "ok!");
        assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());

        // Over 64 KiB without an open composition does nothing and does not open one.
        let (r_noop, errs) = send_ime(&mut coord, &preedit(&over, Some(0..0)));
        assert!(!r_noop && errs.is_empty());
        assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
    }

    // 2. Commit over 1 MiB only because of control characters inserts the rest;
    //    commit whose filtered proposal would exceed 1 MiB is ignored while still ending composition.
    {
        let src = r#"
            component App {
                state draft: string = ""
                state calls: int = 0
                view {
                    TextInput(draft, on_change: |p| {
                        calls = calls + 1
                        draft = p
                    })
                }
            }
        "#;
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab));

        // Fill to 1 MiB - 2 bytes.
        let base = "a".repeat(DEFAULT_MAX_INTERPOLATED_STRING_BYTES - 2);
        send_ime(&mut coord, &commit(&base));
        assert_eq!(coord.component.field_value("calls"), Ok(Value::Int(1)));

        // Commit > 1 MiB raw text with only 2 non-Cc bytes -> fits exact 1 MiB and inserts "XY"!
        let mut mostly_cc = "\n".repeat(DEFAULT_MAX_INTERPOLATED_STRING_BYTES + 32);
        mostly_cc.push_str("XY");
        let (redraw, errs) = send_ime(&mut coord, &commit(&mostly_cc));
        assert!(redraw && errs.is_empty());
        assert_eq!(coord.component.field_value("calls"), Ok(Value::Int(2)));
        let final_val = field_str(&mut coord, "draft");
        assert_eq!(final_val.len(), DEFAULT_MAX_INTERPOLATED_STRING_BYTES);
        assert!(final_val.ends_with("XY"));

        // At 1 MiB, a preedit + 1-byte commit exceeds 1 MiB -> no on_change call, ends composition.
        send_ime(&mut coord, &preedit("p", Some(1..1)));
        let (redraw_over, errs) = send_ime(&mut coord, &commit("z"));
        assert!(redraw_over && errs.is_empty());
        assert_eq!(coord.component.field_value("calls"), Ok(Value::Int(2)));
        assert!(!coord.edit_state.as_ref().unwrap().has_open_composition());
    }

    // 3. Invalid line_spans answers (NaN, out-of-range, reversed) fail the frame and keep state.
    {
        struct BadSpansQuery {
            spans: Vec<(f32, f32)>,
        }
        impl TextQuery for BadSpansQuery {
            fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
                FakeTextQuery.line_width(text, font_size, weight)
            }
            fn line_caret_x(
                &mut self,
                text: &str,
                font_size: f32,
                weight: FontWeight,
                byte: usize,
            ) -> f32 {
                FakeTextQuery.line_caret_x(text, font_size, weight, byte)
            }
            fn line_boundary_at(
                &mut self,
                text: &str,
                font_size: f32,
                weight: FontWeight,
                x: f32,
            ) -> Option<usize> {
                FakeTextQuery.line_boundary_at(text, font_size, weight, x)
            }
            fn line_spans(
                &mut self,
                _: &str,
                _: f32,
                _: FontWeight,
                _: Range<usize>,
            ) -> Vec<(f32, f32)> {
                self.spans.clone()
            }
        }

        let src = r#"
            component App {
                state draft: string = "a"
                view { TextInput(bind: draft) }
            }
        "#;
        let mut coord = FrameCoordinator::new(live(src));
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab));
        send_ime(&mut coord, &preedit("zh", Some(2..2)));
        let saved_focus = coord.focus.clone();
        let saved_edit = coord.edit_state.clone();

        for bad in [
            vec![(f32::NAN, 10.0)],
            vec![(0.0, f32::NAN)],
            vec![(-1.0, 10.0)],
            vec![(0.0, 1_000_001.0)],
            vec![(0.0, f32::INFINITY)],
            vec![(20.0, 10.0)], // ends before it starts
        ] {
            let mut errs = RuntimeErrorBuffer::new();
            let outcome = coord.render_step_with_queries_and_diag(
                vp(500.0, 200.0),
                1.0,
                fake_measure,
                BadSpansQuery { spans: bad },
                |_| Ok(FrameStatus::Rendered),
                &mut errs,
            );
            assert_eq!(
                outcome,
                RenderStepOutcome::Continue {
                    needs_redraw: false,
                }
            );
            let list = errs.into_vec();
            assert_eq!(list.len(), 1);
            assert!(matches!(list[0], RuntimeError::Frame(_)));
            assert_eq!(coord.focus, saved_focus);
            assert_eq!(coord.edit_state, saved_edit);
        }
    }

    // 4. Budget charge includes the preedit (checked BEFORE any TextQuery) and replaces placeholder.
    {
        struct CountingQuery {
            calls: usize,
        }
        impl TextQuery for CountingQuery {
            fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
                self.calls += 1;
                FakeTextQuery.line_width(text, font_size, weight)
            }
            fn line_caret_x(
                &mut self,
                text: &str,
                font_size: f32,
                weight: FontWeight,
                byte: usize,
            ) -> f32 {
                self.calls += 1;
                FakeTextQuery.line_caret_x(text, font_size, weight, byte)
            }
            fn line_boundary_at(
                &mut self,
                text: &str,
                font_size: f32,
                weight: FontWeight,
                x: f32,
            ) -> Option<usize> {
                self.calls += 1;
                FakeTextQuery.line_boundary_at(text, font_size, weight, x)
            }
            fn line_spans(
                &mut self,
                text: &str,
                font_size: f32,
                weight: FontWeight,
                range: Range<usize>,
            ) -> Vec<(f32, f32)> {
                self.calls += 1;
                FakeTextQuery.line_spans(text, font_size, weight, range)
            }
        }

        // Placeholder is 20 bytes, sibling Text is 5 bytes, budget is 25 bytes.
        // Idle frame uses 5 + 20 = 25 bytes (fits).
        // With empty value and 20-byte preedit, replacing the 20-byte placeholder keeps total at
        // 5 + 20 = 25 bytes (fits! Adding would be 45 > 25 and fail!).
        // With 21-byte preedit, total is 5 + 21 = 26 > 25 -> fails BEFORE any TextQuery call!
        let src = r#"
            component App {
                state draft: string = ""
                view {
                    Column {
                        Text("12345")
                        TextInput(bind: draft, placeholder: "12345678901234567890")
                    }
                }
            }
        "#;
        let mut coord = FrameCoordinator::with_frame_text_budget(live(src), 25);
        render_ok(&mut coord);
        send_key(&mut coord, &key_press(Key::Tab));

        // 20-byte preedit replaces 20-byte placeholder -> succeeds.
        send_ime(&mut coord, &preedit("abcdefghijklmnopqrst", Some(20..20)));
        let mut ok_q = CountingQuery { calls: 0 };
        let mut ok_errs = RuntimeErrorBuffer::new();
        let _ = coord.render_step_with_queries_and_diag(
            vp(500.0, 200.0),
            1.0,
            fake_measure,
            &mut ok_q,
            |_| Ok(FrameStatus::Rendered),
            &mut ok_errs,
        );
        assert!(ok_errs.into_vec().is_empty());
        assert!(ok_q.calls > 0);

        // 21-byte preedit exceeds 25-byte budget (5 + 21 = 26) -> fails with 0 query calls!
        send_ime(&mut coord, &preedit("abcdefghijklmnopqrstu", Some(21..21)));
        let mut over_q = CountingQuery { calls: 0 };
        let mut over_errs = RuntimeErrorBuffer::new();
        let _ = coord.render_step_with_queries_and_diag(
            vp(500.0, 200.0),
            1.0,
            fake_measure,
            &mut over_q,
            |_| Ok(FrameStatus::Rendered),
            &mut over_errs,
        );
        let list = over_errs.into_vec();
        assert_eq!(list.len(), 1);
        assert!(matches!(list[0], RuntimeError::Frame(_)));
        assert_eq!(over_q.calls, 0);

        // Normalized length: 20 U+2028 chars = 60 raw bytes but 20 normalized bytes -> fits (5 + 20 = 25)!
        let twenty_ls = "\u{2028}".repeat(20);
        send_ime(&mut coord, &preedit(&twenty_ls, Some(0..0)));
        let mut norm_errs = RuntimeErrorBuffer::new();
        let _ = coord.render_step_with_queries_and_diag(
            vp(500.0, 200.0),
            1.0,
            fake_measure,
            FakeTextQuery,
            |_| Ok(FrameStatus::Rendered),
            &mut norm_errs,
        );
        assert!(norm_errs.into_vec().is_empty());

        // Non-empty edit text (5 bytes) + preedit (15 bytes) + sibling (5 bytes) = 25 (fits);
        // 16-byte preedit = 26 (fails with 0 query calls).
        send_ime(&mut coord, &commit("hello"));
        send_ime(&mut coord, &preedit("123456789012345", Some(15..15)));
        let mut fit_errs = RuntimeErrorBuffer::new();
        let _ = coord.render_step_with_queries_and_diag(
            vp(500.0, 200.0),
            1.0,
            fake_measure,
            FakeTextQuery,
            |_| Ok(FrameStatus::Rendered),
            &mut fit_errs,
        );
        assert!(fit_errs.into_vec().is_empty());

        send_ime(&mut coord, &preedit("1234567890123456", Some(16..16)));
        let mut fail_q = CountingQuery { calls: 0 };
        let mut fail_errs = RuntimeErrorBuffer::new();
        let _ = coord.render_step_with_queries_and_diag(
            vp(500.0, 200.0),
            1.0,
            fake_measure,
            &mut fail_q,
            |_| Ok(FrameStatus::Rendered),
            &mut fail_errs,
        );
        assert_eq!(fail_errs.into_vec().len(), 1);
        assert_eq!(fail_q.calls, 0);
    }
}
