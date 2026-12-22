//! WP5a engine tests for `TextInput` focus, keys, editing, refreshes, presses, painting,
//! text offset, staging, hot reload, limits, pointer cursor, and display-list goldens (RFC 0011).

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use weft_compiler::{analyze_source, ThemeValues};
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::baseline_tests::{assert_golden, fake_measure, serialize_frame};
use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::{FocusKind, DEFAULT_MAX_FRAME_TEXT_BYTES};
use crate::host::{HostSetup, HostValue, HostWrite, RuntimeError, RuntimeErrorBuffer};
use crate::input::{FakeTextQuery, Key, KeyOutcome, KeyPress, Modifiers, PointerCursor, TextQuery};
use crate::live::{LiveComponent, LoopKey};
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{StringMemoryBudget, Value, DEFAULT_MAX_INTERPOLATED_STRING_BYTES};

const GOLDEN_TEXT_INPUT_FOCUSED: &str = include_str!("testdata/text_input_focused.golden");
const GOLDEN_BUTTON_FOCUSED: &str = include_str!("testdata/button_focused.golden");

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

fn live_with_budget(src: &str, budget: StringMemoryBudget) -> LiveComponent {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::instantiate(program, comp, budget, HashMap::new()).expect("instantiate program")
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

fn caret_rects(dl: &DisplayList) -> Vec<(Rect, Color)> {
    // A caret is a FillRoundedRect with radius 0.0 and width <= 2.0 placed right after DrawTextLine.
    let cmds = dl.commands();
    let mut out = Vec::new();
    for pair in cmds.windows(2) {
        if let (
            PaintCommand::DrawTextLine { .. },
            PaintCommand::FillRoundedRect {
                rect,
                radius,
                color,
            },
        ) = (&pair[0], &pair[1])
        {
            if *radius == 0.0 && rect.width <= 2.0 {
                out.push((*rect, *color));
            }
        }
    }
    out
}

fn focus_rings(dl: &DisplayList) -> Vec<(Rect, f32, f32, Color)> {
    dl.commands()
        .iter()
        .filter_map(|cmd| match *cmd {
            PaintCommand::StrokeRoundedRect {
                rect,
                radius,
                stroke_width,
                color,
            } if stroke_width == 2.0 => Some((rect, radius, stroke_width, color)),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Shared FakeTextQuery sanity checks
// ---------------------------------------------------------------------------

#[test]
fn fake_text_query_matches_fixed_scalar_advance_and_bold_factor() {
    let mut q = FakeTextQuery;
    // size=16 regular -> 8.0 per scalar; bold -> 8.8 per scalar.
    assert_eq!(q.line_width("", 16.0, FontWeight::Regular), 0.0);
    assert_eq!(q.line_width("ab ", 16.0, FontWeight::Regular), 24.0);
    assert!((q.line_width("ab", 16.0, FontWeight::Bold) - 17.6).abs() < 1e-4);
    assert_eq!(q.line_width("é中👍", 16.0, FontWeight::Regular), 24.0);

    // Byte offset rounds down to char boundary and clamps to end.
    let s = "A é"; // bytes: 'A'(0..1), ' '(1..2), 'é'(2..4)
    assert_eq!(q.line_caret_x(s, 16.0, FontWeight::Regular, 0), 0.0);
    assert_eq!(q.line_caret_x(s, 16.0, FontWeight::Regular, 2), 16.0);
    assert_eq!(q.line_caret_x(s, 16.0, FontWeight::Regular, 3), 16.0);
    assert_eq!(q.line_caret_x(s, 16.0, FontWeight::Regular, 4), 24.0);
    assert_eq!(q.line_caret_x(s, 16.0, FontWeight::Regular, 99), 24.0);

    // Nearest boundary rounds to nearest scalar and returns its byte offset.
    assert_eq!(
        q.line_boundary_at(s, 16.0, FontWeight::Regular, -5.0),
        Some(0)
    );
    assert_eq!(
        q.line_boundary_at(s, 16.0, FontWeight::Regular, 15.0),
        Some(2)
    );
    assert_eq!(
        q.line_boundary_at(s, 16.0, FontWeight::Regular, 21.0),
        Some(4)
    );
    assert_eq!(
        q.line_boundary_at(s, 16.0, FontWeight::Regular, 500.0),
        Some(4)
    );
    assert_eq!(
        q.line_boundary_at(s, 16.0, FontWeight::Regular, f32::NAN),
        None
    );

    // Spans cover every overlapping scalar, even for a slice inside one multi-byte scalar.
    assert_eq!(
        q.line_spans(s, 16.0, FontWeight::Regular, 2..3),
        vec![(16.0, 24.0)]
    );
    assert_eq!(
        q.line_spans(s, 16.0, FontWeight::Regular, 1..4),
        vec![(8.0, 24.0)]
    );
    assert!(q.line_spans(s, 16.0, FontWeight::Regular, 2..2).is_empty());
}

// ---------------------------------------------------------------------------
// Focus: unified preorder, Tab/Shift+Tab, presses, suspension, keyed/if lifecycle
// ---------------------------------------------------------------------------

#[test]
fn focus_order_unifies_inputs_and_buttons_in_preorder_and_tab_traverses_both() {
    let src = r#"
        component App {
            state a: string = "one"
            state b: string = "two"
            state c: string = "three"
            view {
                Column {
                    Button("b0")
                    Row {
                        TextInput(bind: a)
                        Button("b1")
                        TextInput(bind: b)
                    }
                    TextInput(bind: c)
                    Button("b2")
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);

    let expected_kinds = [
        FocusKind::Button,
        FocusKind::TextInput,
        FocusKind::Button,
        FocusKind::TextInput,
        FocusKind::TextInput,
        FocusKind::Button,
    ];
    assert_eq!(coord.focus_order.len(), expected_kinds.len());
    assert_eq!(coord.hit_buttons.len(), expected_kinds.len());
    for (idx, kind) in expected_kinds.iter().enumerate() {
        assert_eq!(coord.focus_order[idx].kind, *kind);
        assert_eq!(coord.hit_buttons[idx].kind, *kind);
    }

    // Tab enters and leaves inputs in preorder; edit_state exists iff a TextInput is focused.
    let expected_texts = [None, Some("one"), None, Some("two"), Some("three"), None];
    for (idx, expected_text) in expected_texts.iter().enumerate() {
        let (out, errs) = send_key(&mut coord, &key_press(Key::Tab));
        assert!(errs.is_empty());
        assert_eq!(
            out,
            KeyOutcome {
                consumed: true,
                needs_redraw: true,
            }
        );
        assert_eq!(
            coord.focus.as_ref(),
            Some(&coord.focus_order[idx].occurrence)
        );
        assert_eq!(
            coord.edit_state.as_ref().map(|e| e.text.as_str()),
            *expected_text
        );
        if let Some(txt) = expected_text {
            assert_eq!(
                coord.edit_state.as_ref().unwrap().caret,
                txt.chars().count()
            );
        }
    }

    // Shift+Tab from last button returns to input `c` ("three").
    let shift_tab = KeyPress {
        key: Key::Tab,
        text: None,
        modifiers: Modifiers {
            shift: true,
            ..Default::default()
        },
        repeat: false,
    };
    let (out, errs) = send_key(&mut coord, &shift_tab);
    assert!(errs.is_empty());
    assert!(out.consumed && out.needs_redraw);
    assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[4].occurrence));
    assert_eq!(coord.edit_state.as_ref().unwrap().text, "three");
}

#[test]
fn presses_focus_input_place_caret_keep_focus_on_button_clear_on_empty_and_respect_suspension() {
    let src = r#"
        component App {
            state draft: string = "abcdef"
            state clicks: int = 0
            view {
                Column {
                    TextInput(bind: draft)
                    Button("Add", on_click: { clicks = clicks + 1 })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);

    let input_rect = coord.hit_buttons[0].rect;
    let input_content = coord.focus_order[0]
        .text_input
        .as_ref()
        .unwrap()
        .content_rect;
    let button_rect = coord.hit_buttons[1].rect;

    // 1. Press on the TextInput at x = content_left + 16 (2 chars at 8px/char -> caret 2).
    let errs = press_at(
        &mut coord,
        input_content.x + 16.0,
        input_rect.y + input_rect.height * 0.5,
        &mut FakeTextQuery,
    );
    assert!(errs.is_empty());
    assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[0].occurrence));
    assert_eq!(coord.edit_state.as_ref().unwrap().text, "abcdef");
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 2);

    // Releasing over the TextInput runs nothing.
    let mut rel_errs = RuntimeErrorBuffer::new();
    assert!(coord.on_mouse_released(&mut rel_errs));
    assert!(rel_errs.is_empty());
    assert_eq!(coord.component.field_value("clicks"), Ok(Value::Int(0)));

    // 2. Press + release on the Button keeps the TextInput's focus and edit state.
    let errs = press_at(
        &mut coord,
        button_rect.x + button_rect.width * 0.5,
        button_rect.y + button_rect.height * 0.5,
        &mut FakeTextQuery,
    );
    assert!(errs.is_empty());
    assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[0].occurrence));
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 2);
    assert!(coord.on_mouse_released(&mut rel_errs));
    assert!(rel_errs.is_empty());
    assert_eq!(coord.component.field_value("clicks"), Ok(Value::Int(1)));
    assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[0].occurrence));
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 2);

    // 3. Window focus loss (clear_pointer) keeps focus and edit state intact.
    let _ = coord.clear_pointer();
    assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[0].occurrence));
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 2);

    // 4. Press while clicks are suspended (DPI change pending) changes nothing.
    let _ = coord.on_scale_factor_changed(2.0);
    assert!(coord.is_scale_factor_pending());
    coord.on_cursor_moved(0.0, 0.0, 2.0);
    let mut susp_errs = RuntimeErrorBuffer::new();
    coord.on_mouse_pressed_at_scale(2.0, &mut FakeTextQuery, &mut susp_errs);
    assert!(susp_errs.is_empty());
    assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[0].occurrence));
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 2);

    // Commit 2x frame to lift suspension.
    let mut sink = RuntimeErrorBuffer::new();
    let _ = coord.render_step_with_scale_and_diag(
        vp(800.0, 600.0),
        2.0,
        fake_measure,
        |_| Ok(FrameStatus::Rendered),
        &mut sink,
    );
    assert!(!coord.is_scale_factor_pending());

    // 5. Press on no target clears focus and edit state.
    coord.on_cursor_moved(0.0, 0.0, 2.0);
    let mut empty_errs = RuntimeErrorBuffer::new();
    coord.on_mouse_pressed_at_scale(2.0, &mut FakeTextQuery, &mut empty_errs);
    assert!(empty_errs.is_empty());
    assert_eq!(coord.focus, None);
    assert_eq!(coord.edit_state, None);
}

#[test]
fn focus_follows_moved_keyed_input_and_clears_on_if_branch_close_or_item_removal() {
    let src = r#"
        component App {
            state show_top: bool = true
            state top_draft: string = "top"
            state items: list<string> = ["a", "b"]
            state edit: string = "keep"
            view {
                Column {
                    if show_top {
                        TextInput(bind: top_draft, on_submit: { show_top = false })
                    }
                    for item in items key item {
                        TextInput(bind: edit)
                    }
                    Button("reorder", on_click: { items = ["b", "a"] })
                    Button("remove-a", on_click: { items = ["b"] })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);

    // Focus the `if`-guarded input and close its branch via Enter -> next frame clears focus & edit state.
    send_key(&mut coord, &key_press(Key::Tab));
    assert_eq!(coord.edit_state.as_ref().unwrap().text, "top");
    send_key(&mut coord, &key_press(Key::Enter));
    render_ok(&mut coord);
    assert_eq!(coord.focus, None);
    assert_eq!(coord.edit_state, None);

    // Focus keyed item "a" (now focus_order[0]) and move caret to index 2.
    send_key(&mut coord, &key_press(Key::Tab));
    send_key(&mut coord, &key_press(Key::ArrowLeft));
    send_key(&mut coord, &key_press(Key::ArrowLeft));
    let occ_a = coord.focus.clone().unwrap();
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 2);

    // Click "reorder" (hit index 2: items[0], items[1], reorder, remove-a).
    let reorder_rect = coord.hit_buttons[2].rect;
    press_at(
        &mut coord,
        reorder_rect.x + reorder_rect.width * 0.5,
        reorder_rect.y + reorder_rect.height * 0.5,
        &mut FakeTextQuery,
    );
    let mut errs = RuntimeErrorBuffer::new();
    assert!(coord.on_mouse_released(&mut errs));
    assert!(errs.is_empty());

    // After reorder frame, focus follows "a" to index 1 and preserves caret at 2.
    let dl_moved = render_ok(&mut coord);
    assert_eq!(coord.focus, Some(occ_a.clone()));
    assert_eq!(coord.focus_order[1].occurrence, occ_a);
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 2);
    assert_eq!(focus_rings(&dl_moved).len(), 1);
    assert_eq!(caret_rects(&dl_moved).len(), 1);

    // Click "remove-a" (hit index 3): next frame clears focus and edit state.
    let remove_rect = coord.hit_buttons[3].rect;
    press_at(
        &mut coord,
        remove_rect.x + remove_rect.width * 0.5,
        remove_rect.y + remove_rect.height * 0.5,
        &mut FakeTextQuery,
    );
    assert!(coord.on_mouse_released(&mut errs));
    assert!(errs.is_empty());

    let dl_removed = render_ok(&mut coord);
    assert_eq!(coord.focus, None);
    assert_eq!(coord.edit_state, None);
    assert!(focus_rings(&dl_removed).is_empty());
    assert!(caret_rects(&dl_removed).is_empty());
}

// ---------------------------------------------------------------------------
// Keys: full TextInput table, modifiers, repeats, Space, Enter, Process, Escape
// ---------------------------------------------------------------------------

#[test]
fn text_input_key_table_modifiers_repeats_space_enter_process_and_escape() {
    let src = r#"
        component App {
            prop on_done: action()
            state draft: string = ""
            state submitted: int = 0
            view {
                Column {
                    TextInput(bind: draft, on_submit: {
                        submitted = submitted + 1
                        on_done()
                    })
                    TextInput(bind: draft)
                }
            }
        }
    "#;
    let setup = HostSetup {
        values: Vec::new(),
        bindings: vec!["on_done".to_string()],
    };
    let mut coord = FrameCoordinator::new(live_with_host(src, setup));
    render_ok(&mut coord);

    // Focus input 0 (has on_submit).
    send_key(&mut coord, &key_press(Key::Tab));

    // Blocked shortcuts: Ctrl+A and Super+A are NOT consumed and insert nothing.
    for modifiers in [
        Modifiers {
            ctrl: true,
            ..Default::default()
        },
        Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        },
        Modifiers {
            super_key: true,
            ..Default::default()
        },
        Modifiers {
            super_key: true,
            alt: true,
            ..Default::default()
        },
    ] {
        let (out, errs) = send_key(
            &mut coord,
            &KeyPress {
                key: Key::Other,
                text: Some("a".into()),
                modifiers,
                repeat: false,
            },
        );
        assert!(errs.is_empty());
        assert_eq!(
            out,
            KeyOutcome {
                consumed: false,
                needs_redraw: false,
            }
        );
    }
    assert_eq!(field_str(&mut coord, "draft"), "");

    // Allowed modifiers: none (AltGr reported with no modifiers), Ctrl+Alt (Windows AltGr),
    // Alt-only (macOS Option), Shift.
    for (ch, modifiers) in [
        ("€", Modifiers::default()),
        (
            "@",
            Modifiers {
                ctrl: true,
                alt: true,
                ..Default::default()
            },
        ),
        (
            "ß",
            Modifiers {
                alt: true,
                ..Default::default()
            },
        ),
        (
            "Z",
            Modifiers {
                shift: true,
                ..Default::default()
            },
        ),
    ] {
        let (out, errs) = send_key(
            &mut coord,
            &KeyPress {
                key: Key::Other,
                text: Some(ch.into()),
                modifiers,
                repeat: false,
            },
        );
        assert!(errs.is_empty());
        assert_eq!(
            out,
            KeyOutcome {
                consumed: true,
                needs_redraw: true,
            }
        );
    }
    assert_eq!(field_str(&mut coord, "draft"), "€@ßZ");

    // Repeated text inserts on every repeat.
    let (out, _) = send_key(
        &mut coord,
        &KeyPress {
            key: Key::Other,
            text: Some("!".into()),
            modifiers: Modifiers::default(),
            repeat: true,
        },
    );
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(field_str(&mut coord, "draft"), "€@ßZ!");

    // Space with non-space text (e.g. after a dead key) inserts that text, and repeats act.
    let (out, _) = send_key(
        &mut coord,
        &KeyPress {
            key: Key::Space,
            text: Some("^".into()),
            modifiers: Modifiers::default(),
            repeat: false,
        },
    );
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    let (out, _) = send_key(
        &mut coord,
        &KeyPress {
            key: Key::Space,
            text: Some(" ".into()),
            modifiers: Modifiers::default(),
            repeat: true,
        },
    );
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(field_str(&mut coord, "draft"), "€@ßZ!^ ");

    // Space with no text or blocked Ctrl+Space does nothing and is not consumed.
    let (out, _) = send_key(&mut coord, &key_press(Key::Space));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );
    let (out, _) = send_key(
        &mut coord,
        &KeyPress {
            key: Key::Space,
            text: Some(" ".into()),
            modifiers: Modifiers {
                ctrl: true,
                ..Default::default()
            },
            repeat: false,
        },
    );
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );

    // Key::Other without text (None or empty) does nothing and is not consumed.
    for text in [None, Some("".into())] {
        let (out, _) = send_key(
            &mut coord,
            &KeyPress {
                key: Key::Other,
                text,
                modifiers: Modifiers::default(),
                repeat: false,
            },
        );
        assert_eq!(
            out,
            KeyOutcome {
                consumed: false,
                needs_redraw: false,
            }
        );
    }

    // Key::Process is consumed and does nothing (fresh and repeat).
    for repeat in [false, true] {
        let (out, _) = send_key(
            &mut coord,
            &KeyPress {
                key: Key::Process,
                text: Some("x".into()),
                modifiers: Modifiers::default(),
                repeat,
            },
        );
        assert_eq!(
            out,
            KeyOutcome {
                consumed: true,
                needs_redraw: false,
            }
        );
    }
    assert_eq!(field_str(&mut coord, "draft"), "€@ßZ!^ ");

    // Enter runs on_submit with host events; Enter control text "\r" is never inserted.
    let (out, errs) = send_key(
        &mut coord,
        &KeyPress {
            key: Key::Enter,
            text: Some("\r".into()),
            modifiers: Modifiers::default(),
            repeat: false,
        },
    );
    assert!(errs.is_empty());
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.component.field_value("submitted"), Ok(Value::Int(1)));
    let events = coord.take_host_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].name(), "on_done");
    assert_eq!(field_str(&mut coord, "draft"), "€@ßZ!^ ");

    // Repeated Enter does nothing and is not consumed.
    let (out, _) = send_key(
        &mut coord,
        &KeyPress {
            key: Key::Enter,
            text: Some("\r".into()),
            modifiers: Modifiers::default(),
            repeat: true,
        },
    );
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );
    assert_eq!(coord.component.field_value("submitted"), Ok(Value::Int(1)));

    // Tab to input 1 (no on_submit): Enter does nothing and is not consumed.
    send_key(&mut coord, &key_press(Key::Tab));
    let (out, _) = send_key(&mut coord, &key_press(Key::Enter));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );

    // Escape blurs the input, clears edit_state, and is consumed; repeat after blur is consumed.
    let (out, _) = send_key(
        &mut coord,
        &KeyPress {
            key: Key::Escape,
            text: Some("\x1b".into()),
            modifiers: Modifiers::default(),
            repeat: false,
        },
    );
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, None);
    assert_eq!(coord.edit_state, None);
    let (out, _) = send_key(
        &mut coord,
        &KeyPress {
            key: Key::Escape,
            text: None,
            modifiers: Modifiers::default(),
            repeat: true,
        },
    );
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );
}

// ---------------------------------------------------------------------------
// Editing: caret/deletion at both ends, multi-byte & ZWJ, Cc removal, no on_change, 1 MiB limit
// ---------------------------------------------------------------------------

#[test]
fn caret_and_deletion_keys_at_both_ends_and_on_multibyte_and_zwj_scalars() {
    let src = r#"
        component App {
            state draft: string = ""
            view { TextInput(bind: draft) }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);
    send_key(&mut coord, &key_press(Key::Tab));

    // Empty input: all movement and deletion keys are consumed with needs_redraw=false.
    for key in [
        Key::ArrowLeft,
        Key::ArrowRight,
        Key::Home,
        Key::End,
        Key::Backspace,
        Key::Delete,
    ] {
        let (out, errs) = send_key(&mut coord, &key_press(key));
        assert!(errs.is_empty());
        assert_eq!(
            out,
            KeyOutcome {
                consumed: true,
                needs_redraw: false,
            }
        );
    }

    // Insert multi-byte scalars: é (2B), 中 (3B), 👍 (4B), and ZWJ sequence 👩\u{200D}🚀 (3 scalars).
    send_key(&mut coord, &text_press("é中👍👩\u{200D}🚀"));
    assert_eq!(field_str(&mut coord, "draft"), "é中👍👩\u{200D}🚀");
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 6);

    // Right and End at end do not move caret.
    assert_eq!(
        send_key(&mut coord, &key_press(Key::ArrowRight)).0,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );
    assert_eq!(
        send_key(&mut coord, &key_press(Key::End)).0,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );
    assert_eq!(
        send_key(&mut coord, &key_press(Key::Delete)).0,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );

    // ArrowLeft moves scalar by scalar inside the ZWJ sequence (including repeat).
    assert_eq!(
        send_key(
            &mut coord,
            &KeyPress {
                key: Key::ArrowLeft,
                text: None,
                modifiers: Modifiers::default(),
                repeat: true,
            }
        )
        .0,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 5); // between ZWJ and 🚀

    // Delete removes 🚀; Backspace removes ZWJ; leaving "é中👍👩" with caret 4.
    assert_eq!(
        send_key(&mut coord, &key_press(Key::Delete)).0,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(field_str(&mut coord, "draft"), "é中👍👩\u{200D}");
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 5);

    assert_eq!(
        send_key(
            &mut coord,
            &KeyPress {
                key: Key::Backspace,
                text: Some("\x08".into()),
                modifiers: Modifiers::default(),
                repeat: true,
            }
        )
        .0,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(field_str(&mut coord, "draft"), "é中👍👩");
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 4);

    // Home jumps to 0; Left, Home, Backspace at 0 do nothing.
    assert_eq!(
        send_key(&mut coord, &key_press(Key::Home)).0,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 0);
    for key in [Key::ArrowLeft, Key::Home, Key::Backspace] {
        assert_eq!(
            send_key(&mut coord, &key_press(key)).0,
            KeyOutcome {
                consumed: true,
                needs_redraw: false,
            }
        );
    }

    // Delete at 0 removes 'é' (2-byte scalar), caret stays 0.
    assert_eq!(
        send_key(
            &mut coord,
            &KeyPress {
                key: Key::Delete,
                text: Some("\x7f".into()),
                modifiers: Modifiers::default(),
                repeat: true,
            }
        )
        .0,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(field_str(&mut coord, "draft"), "中👍👩");
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 0);

    // Right twice -> after '👍' (caret 2), Backspace removes '👍' (4-byte scalar).
    send_key(&mut coord, &key_press(Key::ArrowRight));
    send_key(&mut coord, &key_press(Key::ArrowRight));
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 2);
    send_key(&mut coord, &key_press(Key::Backspace));
    assert_eq!(field_str(&mut coord, "draft"), "中👩");
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 1);

    // End moves to end (caret 2).
    assert_eq!(
        send_key(&mut coord, &key_press(Key::End)).0,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 2);
}

#[test]
fn cc_removal_empty_insertions_missing_on_change_and_one_mib_proposal_limit() {
    // 1. Cc removal, empty insertions, and U+2028 preservation.
    let src = r#"
        component App {
            state draft: string = "ab"
            state calls: int = 0
            view {
                Column {
                    TextInput(draft, on_change: |p| {
                        calls = calls + 1
                        draft = p
                    })
                    TextInput(draft)
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);
    send_key(&mut coord, &key_press(Key::Tab));

    // Only Cc characters -> consumed, no edit, on_change NOT called.
    let (out, errs) = send_key(
        &mut coord,
        &text_press("\u{0000}\n\r\t\u{001F}\u{007F}\u{0085}\u{009F}"),
    );
    assert!(errs.is_empty());
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );
    assert_eq!(coord.component.field_value("calls"), Ok(Value::Int(0)));
    assert_eq!(field_str(&mut coord, "draft"), "ab");

    // Mixed Cc + printable + U+2028 (Zl, not Cc): strips only Cc.
    let (out, errs) = send_key(&mut coord, &text_press("\nX\r\u{2028}Y\x00"));
    assert!(errs.is_empty());
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.component.field_value("calls"), Ok(Value::Int(1)));
    assert_eq!(field_str(&mut coord, "draft"), "abX\u{2028}Y");
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 5);

    // 2. Without on_change (input 1): edits ignored, caret keys still work.
    send_key(&mut coord, &key_press(Key::Tab));
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 5);
    let (out, _) = send_key(&mut coord, &key_press(Key::ArrowLeft));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 4);
    for press in [
        text_press("z"),
        key_press(Key::Backspace),
        key_press(Key::Delete),
    ] {
        let (out, errs) = send_key(&mut coord, &press);
        assert!(errs.is_empty());
        assert_eq!(
            out,
            KeyOutcome {
                consumed: true,
                needs_redraw: false,
            }
        );
    }
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 4);
    assert_eq!(field_str(&mut coord, "draft"), "abX\u{2028}Y");
    assert_eq!(coord.component.field_value("calls"), Ok(Value::Int(1)));

    // 3. 1 MiB proposal limit checked on filtered length before building proposal.
    let src_limit = r#"
        component App {
            prop seed: string = ""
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
    let mut coord_lim = FrameCoordinator::new(live(src_limit));
    render_ok(&mut coord_lim);
    send_key(&mut coord_lim, &key_press(Key::Tab));

    // Insert 1 MiB - 1 bytes -> succeeds.
    let almost_full = "a".repeat(DEFAULT_MAX_INTERPOLATED_STRING_BYTES - 1);
    let (out, errs) = send_key(&mut coord_lim, &text_press(&almost_full));
    assert!(errs.is_empty());
    assert!(out.consumed && out.needs_redraw);
    assert_eq!(coord_lim.component.field_value("calls"), Ok(Value::Int(1)));
    assert_eq!(
        field_str(&mut coord_lim, "draft").len(),
        DEFAULT_MAX_INTERPOLATED_STRING_BYTES - 1
    );

    // Inserting 2 bytes would exceed 1 MiB -> ignored, on_change NOT called.
    let (out, errs) = send_key(&mut coord_lim, &text_press("bc"));
    assert!(errs.is_empty());
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );
    assert_eq!(coord_lim.component.field_value("calls"), Ok(Value::Int(1)));

    // Inserting a >1 MiB raw string that has only 1 non-Cc byte reaches exact 1 MiB -> succeeds!
    let mut mostly_cc = "\n".repeat(DEFAULT_MAX_INTERPOLATED_STRING_BYTES + 16);
    mostly_cc.push('z');
    let (out, errs) = send_key(&mut coord_lim, &text_press(&mostly_cc));
    assert!(errs.is_empty());
    assert!(out.consumed && out.needs_redraw);
    assert_eq!(coord_lim.component.field_value("calls"), Ok(Value::Int(2)));
    assert_eq!(
        field_str(&mut coord_lim, "draft").len(),
        DEFAULT_MAX_INTERPOLATED_STRING_BYTES
    );

    // At exact 1 MiB, inserting even 1 more byte is ignored.
    let (out, errs) = send_key(&mut coord_lim, &text_press("!"));
    assert!(errs.is_empty());
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );
    assert_eq!(coord_lim.component.field_value("calls"), Ok(Value::Int(2)));
}

// ---------------------------------------------------------------------------
// Editing: RFC sequences before a frame, handlers, host writes, slot bind, host events
// ---------------------------------------------------------------------------

#[test]
fn rfc_between_frame_sequences_bind_if_some_submit_add_button_and_tab_round_trip() {
    // 1. Two edits with `bind` before a frame -> "ab".
    let bind_src = r#"
        component App {
            state draft: string = ""
            view {
                Column {
                    TextInput(bind: draft)
                    Button("other")
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(bind_src));
    render_ok(&mut coord);
    send_key(&mut coord, &key_press(Key::Tab));
    send_key(&mut coord, &text_press("a"));
    send_key(&mut coord, &text_press("b"));
    assert_eq!(field_str(&mut coord, "draft"), "ab");

    // 2. `a`, Tab away and back, then `b`, all before a frame -> "ab".
    let mut coord_tab = FrameCoordinator::new(live(bind_src));
    render_ok(&mut coord_tab);
    send_key(&mut coord_tab, &key_press(Key::Tab)); // focus input
    send_key(&mut coord_tab, &text_press("a"));
    send_key(&mut coord_tab, &key_press(Key::Tab)); // focus button
    assert_eq!(coord_tab.edit_state, None);
    send_key(&mut coord_tab, &key_press(Key::Tab)); // wrap back to input
    assert_eq!(coord_tab.edit_state.as_ref().unwrap().text, "a");
    assert_eq!(coord_tab.edit_state.as_ref().unwrap().caret, 1);
    send_key(&mut coord_tab, &text_press("b"));
    assert_eq!(field_str(&mut coord_tab, "draft"), "ab");

    // 3. `if some(v) = draft` with TextInput(v, on_change: |p| { draft = some(p) }):
    //    `a` then `b` before a frame leaves `draft` set to `some("b")`.
    let if_some_src = r#"
        component App {
            state draft: option<string> = some("")
            view {
                Column {
                    if some(v) = draft {
                        TextInput(v, on_change: |p| { draft = some(p) })
                    }
                }
            }
        }
    "#;
    let mut coord_opt = FrameCoordinator::new(live(if_some_src));
    render_ok(&mut coord_opt);
    send_key(&mut coord_opt, &key_press(Key::Tab));
    send_key(&mut coord_opt, &text_press("a"));
    send_key(&mut coord_opt, &text_press("b"));
    match coord_opt.component.field_value("draft").unwrap() {
        Value::Some(cells) => match &cells.items()[0] {
            Value::String(s) => assert_eq!(s.as_str(), "b"),
            other => panic!("expected string inside some, found `{other}`"),
        },
        other => panic!("expected some(\"b\"), found `{other}`"),
    }

    // 4. `draft = "milk"`: Enter whose on_submit adds item and clears draft, then `x` before frame -> "x".
    let todo_src = r#"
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
    let mut coord_submit = FrameCoordinator::new(live(todo_src));
    render_ok(&mut coord_submit);
    send_key(&mut coord_submit, &key_press(Key::Tab));
    send_key(&mut coord_submit, &key_press(Key::Enter));
    send_key(&mut coord_submit, &text_press("x"));
    assert_eq!(field_str(&mut coord_submit, "draft"), "x");
    match coord_submit.component.field_value("items").unwrap() {
        Value::List(cells) => {
            assert_eq!(cells.len(), 1);
            assert!(matches!(&cells.items()[0], Value::String(s) if s.as_str() == "milk"));
        }
        other => panic!("expected list, found `{other}`"),
    }

    // 5. Same through Add button click that keeps focus, then `x` before frame -> "x".
    let mut coord_add = FrameCoordinator::new(live(todo_src));
    render_ok(&mut coord_add);
    send_key(&mut coord_add, &key_press(Key::Tab)); // focus input
    let add_rect = coord_add.hit_buttons[1].rect;
    press_at(
        &mut coord_add,
        add_rect.x + add_rect.width * 0.5,
        add_rect.y + add_rect.height * 0.5,
        &mut FakeTextQuery,
    );
    let mut errs = RuntimeErrorBuffer::new();
    assert!(coord_add.on_mouse_released(&mut errs));
    assert!(errs.is_empty());
    // Input kept focus.
    assert_eq!(
        coord_add.focus.as_ref(),
        Some(&coord_add.focus_order[0].occurrence)
    );
    send_key(&mut coord_add, &text_press("x"));
    assert_eq!(field_str(&mut coord_add, "draft"), "x");
}

#[test]
fn rejecting_transforming_bind_and_host_write_caret_behavior_and_failing_value_refresh() {
    // 1. Rejecting handler moves caret to end at next refresh (frame and next edit).
    let reject_src = r#"
        component App {
            state draft: string = "abcd"
            view { TextInput(draft, on_change: |p| {}) }
        }
    "#;
    let mut coord_rej = FrameCoordinator::new(live(reject_src));
    render_ok(&mut coord_rej);
    send_key(&mut coord_rej, &key_press(Key::Tab));
    send_key(&mut coord_rej, &key_press(Key::ArrowLeft));
    send_key(&mut coord_rej, &key_press(Key::ArrowLeft));
    assert_eq!(coord_rej.edit_state.as_ref().unwrap().caret, 2);
    send_key(&mut coord_rej, &text_press("x"));
    assert_eq!(coord_rej.edit_state.as_ref().unwrap().text, "abxcd");
    assert_eq!(coord_rej.edit_state.as_ref().unwrap().caret, 3);
    render_ok(&mut coord_rej);
    assert_eq!(coord_rej.edit_state.as_ref().unwrap().text, "abcd");
    assert_eq!(coord_rej.edit_state.as_ref().unwrap().caret, 4);

    // 2. Transforming handler moves caret to end at next refresh.
    let transform_src = r#"
        component App {
            state draft: string = "ab"
            view { TextInput(draft, on_change: |p| { draft = "{p}!" }) }
        }
    "#;
    let mut coord_tr = FrameCoordinator::new(live(transform_src));
    render_ok(&mut coord_tr);
    send_key(&mut coord_tr, &key_press(Key::Tab));
    send_key(&mut coord_tr, &key_press(Key::ArrowLeft));
    assert_eq!(coord_tr.edit_state.as_ref().unwrap().caret, 1);
    send_key(&mut coord_tr, &text_press("x"));
    render_ok(&mut coord_tr);
    assert_eq!(coord_tr.edit_state.as_ref().unwrap().text, "axb!");
    assert_eq!(coord_tr.edit_state.as_ref().unwrap().caret, 4);

    // 3. `bind` keeps caret in the middle across frames.
    let bind_src = r#"
        component App {
            state draft: string = "abcd"
            view { TextInput(bind: draft) }
        }
    "#;
    let mut coord_bind = FrameCoordinator::new(live(bind_src));
    render_ok(&mut coord_bind);
    send_key(&mut coord_bind, &key_press(Key::Tab));
    send_key(&mut coord_bind, &key_press(Key::ArrowLeft));
    send_key(&mut coord_bind, &key_press(Key::ArrowLeft));
    send_key(&mut coord_bind, &text_press("X"));
    assert_eq!(coord_bind.edit_state.as_ref().unwrap().caret, 3);
    render_ok(&mut coord_bind);
    assert_eq!(coord_bind.edit_state.as_ref().unwrap().text, "abXcd");
    assert_eq!(coord_bind.edit_state.as_ref().unwrap().caret, 3);

    // 4. Controlled input reading a root prop follows a host write once it applies.
    let prop_src = r#"
        component App {
            prop query: string = "old"
            view { TextInput(query, on_change: |p| {}) }
        }
    "#;
    let mut coord_prop = FrameCoordinator::new(live(prop_src));
    render_ok(&mut coord_prop);
    send_key(&mut coord_prop, &key_press(Key::Tab));
    send_key(&mut coord_prop, &key_press(Key::ArrowLeft));
    assert_eq!(coord_prop.edit_state.as_ref().unwrap().caret, 2);

    let mut write_errs = RuntimeErrorBuffer::new();
    assert!(coord_prop.apply_host_writes(
        vec![HostWrite::Set {
            prop: "query".into(),
            value: HostValue::String("from-host".into()),
        }],
        &mut write_errs,
    ));
    assert!(write_errs.is_empty());
    render_ok(&mut coord_prop);
    assert_eq!(coord_prop.edit_state.as_ref().unwrap().text, "from-host");
    assert_eq!(coord_prop.edit_state.as_ref().unwrap().caret, 9);

    // 5. Value expression failing between frames reports RuntimeError::Action and uses frame value.
    let fail_val_src = r#"
        component App {
            state z: int = 1
            derived v: int = 10 / z
            state seen: string = ""
            view {
                Column {
                    TextInput("{v}", on_change: |p| { seen = p })
                    Button("break", on_click: { z = 0 })
                }
            }
        }
    "#;
    let mut coord_fail = FrameCoordinator::new(live(fail_val_src));
    render_ok(&mut coord_fail);
    // Break `v` via button click without rendering a frame.
    let break_rect = coord_fail.hit_buttons[1].rect;
    press_at(
        &mut coord_fail,
        break_rect.x + break_rect.width * 0.5,
        break_rect.y + break_rect.height * 0.5,
        &mut FakeTextQuery,
    );
    let mut rel_errs = RuntimeErrorBuffer::new();
    assert!(coord_fail.on_mouse_released(&mut rel_errs));
    assert!(rel_errs.is_empty());

    // Tab to the input: current value fails -> Action error reported, falls back to frame value "10".
    let (tab_out, tab_errs) = send_key(&mut coord_fail, &key_press(Key::Tab));
    assert!(tab_out.consumed && tab_out.needs_redraw);
    assert_eq!(tab_errs.len(), 1);
    assert!(matches!(tab_errs[0], RuntimeError::Action(_)));
    assert_eq!(coord_fail.edit_state.as_ref().unwrap().text, "10");

    // Typing '5' refreshes (fails again, falls back to frame value "10"), then proposes "105".
    let (ins_out, ins_errs) = send_key(&mut coord_fail, &text_press("5"));
    assert!(ins_out.consumed && ins_out.needs_redraw);
    assert_eq!(ins_errs.len(), 1);
    assert!(matches!(ins_errs[0], RuntimeError::Action(_)));
    assert_eq!(field_str(&mut coord_fail, "seen"), "105");
}

#[test]
fn bind_in_slot_changes_author_field_and_forwarded_or_failing_on_change_delivers_host_events() {
    // 1. `bind: text` in slot content modifies the author's `state text`, not Wrapper's.
    let slot_src = r#"
        component App {
            state text: string = "author"
            view {
                Wrapper {
                    TextInput(bind: text)
                }
            }
        }
        component Wrapper {
            state text: string = "wrapper"
            view {
                Column {
                    Text(text)
                    slot
                }
            }
        }
    "#;
    let mut coord_slot = FrameCoordinator::new(live(slot_src));
    render_ok(&mut coord_slot);
    send_key(&mut coord_slot, &key_press(Key::Tab));
    send_key(&mut coord_slot, &text_press("!"));
    assert_eq!(field_str(&mut coord_slot, "text"), "author!");
    let dl = render_ok(&mut coord_slot);
    let wrapper_label = dl.commands().iter().find_map(|cmd| match cmd {
        PaintCommand::DrawText { text, .. } => Some(text.as_ref().to_owned()),
        _ => None,
    });
    assert_eq!(wrapper_label.as_deref(), Some("wrapper"));

    // 2. Forwarded `action(string)` through a child delivers exactly one HostEvent under root prop name.
    let fwd_src = r#"
        component App {
            prop on_draft_change: action(string)
            state draft: string = "hi"
            view {
                Field(value: draft, on_edit: on_draft_change)
            }
        }
        component Field {
            prop value: string = ""
            prop on_edit: action(string)
            view {
                TextInput(value, on_change: on_edit)
            }
        }
    "#;
    let setup_fwd = HostSetup {
        values: Vec::new(),
        bindings: vec!["on_draft_change".to_string()],
    };
    let mut coord_fwd = FrameCoordinator::new(live_with_host(fwd_src, setup_fwd));
    render_ok(&mut coord_fwd);
    send_key(&mut coord_fwd, &key_press(Key::Tab));
    let (out, errs) = send_key(&mut coord_fwd, &text_press("!"));
    assert!(out.consumed && out.needs_redraw);
    assert!(errs.is_empty());
    let events = coord_fwd.take_host_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].name(), "on_draft_change");
    assert_eq!(events[0].args(), &[HostValue::String("hi!".to_string())]);

    // 3. Inline `on_change` invoking a bound callback and then failing queues event and reports error.
    let fail_ev_src = r#"
        component App {
            prop on_draft_change: action(string)
            state draft: string = "a"
            state zero: int = 0
            view {
                TextInput(draft, on_change: |p| {
                    on_draft_change(p)
                    zero = 1 / zero
                })
            }
        }
    "#;
    let setup_fail = HostSetup {
        values: Vec::new(),
        bindings: vec!["on_draft_change".to_string()],
    };
    let mut coord_ev = FrameCoordinator::new(live_with_host(fail_ev_src, setup_fail));
    render_ok(&mut coord_ev);
    send_key(&mut coord_ev, &key_press(Key::Tab));
    let (out, errs) = send_key(&mut coord_ev, &text_press("b"));
    assert!(out.consumed && out.needs_redraw);
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0], RuntimeError::Action(_)));
    let events = coord_ev.take_host_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].name(), "on_draft_change");
    assert_eq!(events[0].args(), &[HostValue::String("ab".to_string())]);
}

// ---------------------------------------------------------------------------
// Painting: caret rect, placeholder, U+2028 press, text offset, clipping, goldens
// ---------------------------------------------------------------------------

#[test]
fn painting_caret_rect_placeholder_left_edge_and_u2028_press_mapping() {
    // 1. Caret rect centered vertically in a tall TextInput, with custom text color.
    let tall_src = r#"
        component App {
            state draft: string = "hi"
            view {
                TextInput(bind: draft).height(60).padding(10).color(#11aa22).size(16)
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(tall_src));
    render_ok(&mut coord);
    send_key(&mut coord, &key_press(Key::Tab));
    let dl = render_ok(&mut coord);
    let content = coord.focus_order[0]
        .text_input
        .as_ref()
        .unwrap()
        .content_rect;
    assert_eq!(content.height, 40.0);
    let carets = caret_rects(&dl);
    assert_eq!(carets.len(), 1);
    // "hi" = 2 * 8 = 16px, line_height = ceil(1.25 * 16) = 20, centered in 40 -> y = content.y + 10.
    assert_eq!(
        carets[0].0,
        Rect {
            x: content.x + 16.0,
            y: content.y + 10.0,
            width: 2.0,
            height: 20.0,
        }
    );
    assert_eq!(carets[0].1, Color::from_rgb8(0x11, 0xaa, 0x22));

    // 2. Placeholder shown: caret at content_rect.x in input's `color` (not `muted`), offset_x == 0,
    //    and host text queries are NOT called.
    struct PanicOnQuery;
    impl TextQuery for PanicOnQuery {
        fn line_width(&mut self, _: &str, _: f32, _: FontWeight) -> f32 {
            panic!("line_width must not be called while placeholder is shown");
        }
        fn line_caret_x(&mut self, _: &str, _: f32, _: FontWeight, _: usize) -> f32 {
            panic!("line_caret_x must not be called while placeholder is shown");
        }
        fn line_boundary_at(&mut self, _: &str, _: f32, _: FontWeight, _: f32) -> Option<usize> {
            panic!("line_boundary_at must not be called for empty edit text");
        }
        fn line_spans(
            &mut self,
            _: &str,
            _: f32,
            _: FontWeight,
            _: Range<usize>,
        ) -> Vec<(f32, f32)> {
            Vec::new()
        }
    }

    let ph_src = r#"
        component App {
            state draft: string = ""
            view { TextInput(bind: draft, placeholder: "Type here...").color(#ee2244) }
        }
    "#;
    let mut coord_ph = FrameCoordinator::new(live(ph_src));
    render_ok(&mut coord_ph);
    // Pressing empty input focuses it without querying host.
    let ph_rect = coord_ph.hit_buttons[0].rect;
    let press_errs = press_at(
        &mut coord_ph,
        ph_rect.x + 40.0,
        ph_rect.y + ph_rect.height * 0.5,
        &mut PanicOnQuery,
    );
    assert!(press_errs.is_empty());
    assert_eq!(coord_ph.edit_state.as_ref().unwrap().caret, 0);

    let mut dl_ph = DisplayList::default();
    let mut ph_errs = RuntimeErrorBuffer::new();
    let outcome = coord_ph.render_step_with_queries_and_diag(
        vp(500.0, 200.0),
        1.0,
        fake_measure,
        PanicOnQuery,
        |list| {
            dl_ph = list.clone();
            Ok(FrameStatus::Rendered)
        },
        &mut ph_errs,
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert!(ph_errs.is_empty());
    let ph_content = coord_ph.focus_order[0]
        .text_input
        .as_ref()
        .unwrap()
        .content_rect;
    let lines = text_lines(&dl_ph);
    assert_eq!(lines[0].1, 0.0);
    assert_eq!(lines[0].2, "Type here...");
    assert_eq!(lines[0].3, Color::from_rgba8(ThemeValues::BUILTIN.muted.0));
    let carets_ph = caret_rects(&dl_ph);
    assert_eq!(carets_ph.len(), 1);
    assert_eq!(carets_ph[0].0.x, ph_content.x);
    assert_eq!(carets_ph[0].0.width, 2.0);
    assert_eq!(carets_ph[0].1, Color::from_rgb8(0xee, 0x22, 0x44));

    // 3. Line break U+2028 shown as space, and press after U+2028 maps to scalar 2 ('é').
    let lb_src = "component App {\n  state draft: string = \"A\u{2028}é\"\n  view { TextInput(bind: draft) }\n}";
    let mut coord_lb = FrameCoordinator::new(live(lb_src));
    let dl_lb = render_ok(&mut coord_lb);
    assert_eq!(text_lines(&dl_lb)[0].2, "A é");
    let lb_rect = coord_lb.hit_buttons[0].rect;
    let lb_content = coord_lb.focus_order[0]
        .text_input
        .as_ref()
        .unwrap()
        .content_rect;
    // Click at x = content_left + 16.0 (2 scalars * 8px = boundary after U+2028, before 'é').
    let errs = press_at(
        &mut coord_lb,
        lb_content.x + 16.0,
        lb_rect.y + lb_rect.height * 0.5,
        &mut FakeTextQuery,
    );
    assert!(errs.is_empty());
    assert_eq!(coord_lb.edit_state.as_ref().unwrap().caret, 2);
    // Typing 'X' inserts right between U+2028 and 'é'.
    send_key(&mut coord_lb, &text_press("X"));
    assert_eq!(field_str(&mut coord_lb, "draft"), "A\u{2028}Xé");
    assert_eq!(coord_lb.edit_state.as_ref().unwrap().caret, 3);
}

#[test]
fn text_offset_scrolls_clamps_and_clips_caret_including_narrow_and_zero_width_boxes() {
    // Content width = 40px (width=40, padding=0), size=16 -> 8px per scalar.
    let src = r#"
        component App {
            state draft: string = "0123456789"
            view {
                TextInput(bind: draft).width(40).padding(0).size(16)
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);
    // Focus -> caret at end (10), e = 80, c = 80, w = 40 -> offset = 80 - 38 = 42, max_scroll = 80 + 2 - 40 = 42.
    send_key(&mut coord, &key_press(Key::Tab));
    let dl1 = render_ok(&mut coord);
    let content = coord.focus_order[0]
        .text_input
        .as_ref()
        .unwrap()
        .content_rect;
    assert_eq!(content.width, 40.0);
    assert_eq!(text_lines(&dl1)[0].1, 42.0);
    assert_eq!(caret_rects(&dl1)[0].0.x, content.x + 38.0);
    assert_eq!(caret_rects(&dl1)[0].0.width, 2.0);

    // Move caret left 2 scalars (c = 64): c - offset = 22 is inside [0, 38], so offset stays 42!
    send_key(&mut coord, &key_press(Key::ArrowLeft));
    send_key(&mut coord, &key_press(Key::ArrowLeft));
    let dl2 = render_ok(&mut coord);
    assert_eq!(text_lines(&dl2)[0].1, 42.0);
    assert_eq!(caret_rects(&dl2)[0].0.x, content.x + 22.0);

    // Press at x = content.x + 6.0 with offset 42 -> line x = 48.0 -> scalar 6!
    press_at(
        &mut coord,
        content.x + 6.0,
        content.y + 5.0,
        &mut FakeTextQuery,
    );
    assert_eq!(coord.edit_state.as_ref().unwrap().caret, 6);

    // Home -> caret 0 (c = 0): offset moves minimally to 0.
    send_key(&mut coord, &key_press(Key::Home));
    let dl3 = render_ok(&mut coord);
    assert_eq!(text_lines(&dl3)[0].1, 0.0);
    assert_eq!(caret_rects(&dl3)[0].0.x, content.x);

    // End -> offset 42 again; then delete 6 chars from end -> "0123" (e = 32 <= w = 40) -> clamped to 0!
    send_key(&mut coord, &key_press(Key::End));
    render_ok(&mut coord);
    assert_eq!(coord.edit_state.as_ref().unwrap().text_offset, 42.0);
    for _ in 0..6 {
        send_key(&mut coord, &key_press(Key::Backspace));
    }
    let dl4 = render_ok(&mut coord);
    assert_eq!(text_lines(&dl4)[0].2, "0123");
    assert_eq!(text_lines(&dl4)[0].1, 0.0);
    assert_eq!(caret_rects(&dl4)[0].0.x, content.x + 32.0);

    // Content box narrower than caret (width=1, padding=0, height=10 < line_height=20):
    // offset moves without panicking, caret is clipped horizontally to 1px and vertically to 10px!
    let narrow_src = r#"
        component App {
            state draft: string = "abcdef"
            view {
                TextInput(bind: draft).width(1).height(10).padding(0).size(16)
            }
        }
    "#;
    let mut coord_narrow = FrameCoordinator::new(live(narrow_src));
    render_ok(&mut coord_narrow);
    send_key(&mut coord_narrow, &key_press(Key::Tab));
    let dl_narrow = render_ok(&mut coord_narrow);
    let narrow_content = coord_narrow.focus_order[0]
        .text_input
        .as_ref()
        .unwrap()
        .content_rect;
    assert_eq!((narrow_content.width, narrow_content.height), (1.0, 10.0));
    let carets_narrow = caret_rects(&dl_narrow);
    assert_eq!(carets_narrow.len(), 1);
    assert_eq!(carets_narrow[0].0, narrow_content);

    // Zero-width content box (width=0, padding=0): intersection is empty -> NO caret pushed!
    let zero_src = r#"
        component App {
            state draft: string = "abc"
            view {
                TextInput(bind: draft).width(0).padding(0).size(16)
            }
        }
    "#;
    let mut coord_zero = FrameCoordinator::new(live(zero_src));
    render_ok(&mut coord_zero);
    send_key(&mut coord_zero, &key_press(Key::Tab));
    let dl_zero = render_ok(&mut coord_zero);
    assert!(caret_rects(&dl_zero).is_empty());
}

#[test]
fn focused_text_input_and_focused_button_display_lists_match_goldens() {
    let input_src = r#"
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
        component FocusedInput {
            theme = slate
            state draft: string = "Buy milk"
            view {
                Column {
                    TextInput(bind: draft, placeholder: "Add task")
                }
            }
        }
    "#;
    let mut coord_in = FrameCoordinator::new(live(input_src));
    let (_, errs, _) = render_with(&mut coord_in, vp(320.0, 120.0), FrameStatus::Rendered);
    assert!(errs.is_empty());
    send_key(&mut coord_in, &key_press(Key::Tab));
    let (dl_in, errs, _) = render_with(&mut coord_in, vp(320.0, 120.0), FrameStatus::Rendered);
    assert!(errs.is_empty());
    assert_golden(
        "text_input_focused",
        &serialize_frame(&dl_in, &coord_in.hit_buttons),
        GOLDEN_TEXT_INPUT_FOCUSED,
    );

    let btn_src = r#"
        theme slate {
            button_bg: #334155
            text: #f8fafc
            accent: #38bdf8
            button_radius: 6
            button_padding: 8
            font_size: 16
        }
        component FocusedButton {
            theme = slate
            state clicks: int = 0
            view {
                Column {
                    Button("Save", on_click: { clicks = clicks + 1 })
                }
            }
        }
    "#;
    let mut coord_btn = FrameCoordinator::new(live(btn_src));
    let (_, errs, _) = render_with(&mut coord_btn, vp(320.0, 120.0), FrameStatus::Rendered);
    assert!(errs.is_empty());
    send_key(&mut coord_btn, &key_press(Key::Tab));
    let (dl_btn, errs, _) = render_with(&mut coord_btn, vp(320.0, 120.0), FrameStatus::Rendered);
    assert!(errs.is_empty());
    assert_golden(
        "button_focused",
        &serialize_frame(&dl_btn, &coord_btn.hit_buttons),
        GOLDEN_BUTTON_FOCUSED,
    );
}

// ---------------------------------------------------------------------------
// Staging and reload: abandoned prep, committed reload, rejected reload
// ---------------------------------------------------------------------------

#[test]
fn staging_and_reload_preserve_or_clear_input_focus_and_edit_state() {
    let v1 = r#"
        component App {
            state draft: string = "hello world"
            view { TextInput(bind: draft).width(40).padding(0).size(16) }
        }
    "#;
    let v_bad = r#"
        component App {
            state z: int = 0
            state bad: int = 1 / z
            view { Text("{bad}") }
        }
    "#;
    let v2 = r#"
        component App {
            state draft: string = "hello world"
            view { TextInput(bind: draft).width(40).padding(0).size(16) }
        }
    "#;

    let mut coord = FrameCoordinator::from_revision(revision(v1)).expect("initial coordinator");
    render_ok(&mut coord);

    // Focus input -> caret at 11, text_offset 0 before render.
    send_key(&mut coord, &key_press(Key::Tab));
    let before_occ = coord.focus.clone().unwrap();
    let before_edit = coord.edit_state.clone().unwrap();
    assert_eq!(before_edit.text_offset, 0.0);

    // Abandoned frames (NeedsRedraw, Skipped, Occluded) must NOT commit staged text_offset.
    for status in [
        FrameStatus::NeedsRedraw,
        FrameStatus::Skipped,
        FrameStatus::Occluded,
    ] {
        let (_, errs, _) = render_with(&mut coord, vp(800.0, 600.0), status);
        assert!(errs.is_empty());
        assert_eq!(coord.focus.as_ref(), Some(&before_occ));
        assert_eq!(coord.edit_state.as_ref(), Some(&before_edit));
    }

    // Rendered commits staged text_offset (> 0 for 11 chars in 40px box).
    render_ok(&mut coord);
    let committed_edit = coord.edit_state.clone().unwrap();
    assert!(committed_edit.text_offset > 0.0);

    // Rejected reload keeps focus and edit_state (including caret & text_offset).
    coord.accept_reload(ReloadUpdate::Ready(revision(v_bad)));
    let (dl_rej, errs, _) = render_with(&mut coord, vp(800.0, 600.0), FrameStatus::Rendered);
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0], RuntimeError::Reload(_)));
    assert_eq!(coord.focus.as_ref(), Some(&before_occ));
    assert_eq!(coord.edit_state.as_ref(), Some(&committed_edit));
    assert_eq!(caret_rects(&dl_rej).len(), 1);
    assert_eq!(focus_rings(&dl_rej).len(), 1);

    // Abandoned reload keeps gen0 focus and edit_state; candidate itself paints no caret/ring.
    coord.accept_reload(ReloadUpdate::Ready(revision(v2)));
    let (dl_aband, errs, _) = render_with(&mut coord, vp(800.0, 600.0), FrameStatus::NeedsRedraw);
    assert!(errs.is_empty());
    assert!(caret_rects(&dl_aband).is_empty());
    assert!(focus_rings(&dl_aband).is_empty());
    assert_eq!(coord.focus.as_ref(), Some(&before_occ));
    assert_eq!(coord.edit_state.as_ref(), Some(&committed_edit));

    // Committed reload clears focus and edit_state and paints no caret/ring.
    let dl_reload = render_ok(&mut coord);
    assert!(caret_rects(&dl_reload).is_empty());
    assert!(focus_rings(&dl_reload).is_empty());
    assert_eq!(coord.focus, None);
    assert_eq!(coord.edit_state, None);
}

// ---------------------------------------------------------------------------
// Limits: frame text budget, >512 KiB press, NaN queries, None boundary, retained bindings
// ---------------------------------------------------------------------------

#[test]
fn limits_frame_text_budget_over_budget_press_nan_queries_and_none_boundary() {
    // 1. Frame text budget is charged for the focused line BEFORE any TextQuery call.
    struct SpyQuery {
        width_calls: usize,
        caret_calls: usize,
        boundary_calls: usize,
        width_override: Option<f32>,
        caret_override: Option<f32>,
        boundary_override: Option<Option<usize>>,
    }
    impl SpyQuery {
        fn new() -> Self {
            Self {
                width_calls: 0,
                caret_calls: 0,
                boundary_calls: 0,
                width_override: None,
                caret_override: None,
                boundary_override: None,
            }
        }
    }
    impl TextQuery for SpyQuery {
        fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
            self.width_calls += 1;
            self.width_override
                .unwrap_or_else(|| FakeTextQuery.line_width(text, font_size, weight))
        }
        fn line_caret_x(
            &mut self,
            text: &str,
            font_size: f32,
            weight: FontWeight,
            byte: usize,
        ) -> f32 {
            self.caret_calls += 1;
            self.caret_override
                .unwrap_or_else(|| FakeTextQuery.line_caret_x(text, font_size, weight, byte))
        }
        fn line_boundary_at(
            &mut self,
            text: &str,
            font_size: f32,
            weight: FontWeight,
            x: f32,
        ) -> Option<usize> {
            self.boundary_calls += 1;
            self.boundary_override
                .unwrap_or_else(|| FakeTextQuery.line_boundary_at(text, font_size, weight, x))
        }
        fn line_spans(
            &mut self,
            text: &str,
            font_size: f32,
            weight: FontWeight,
            range: Range<usize>,
        ) -> Vec<(f32, f32)> {
            FakeTextQuery.line_spans(text, font_size, weight, range)
        }
    }

    let budget_src = r#"
        component App {
            state draft: string = "12345"
            view { TextInput(bind: draft) }
        }
    "#;
    let mut coord_b = FrameCoordinator::with_frame_text_budget(live(budget_src), 8);
    render_ok(&mut coord_b);
    send_key(&mut coord_b, &key_press(Key::Tab));
    // Growing to 9 bytes exceeds the 8-byte frame text budget -> frame fails BEFORE querying host.
    send_key(&mut coord_b, &text_press("6789"));
    let mut spy = SpyQuery::new();
    let mut errs = RuntimeErrorBuffer::new();
    let _ = coord_b.render_step_with_queries_and_diag(
        vp(500.0, 200.0),
        1.0,
        fake_measure,
        &mut spy,
        |_| Ok(FrameStatus::Rendered),
        &mut errs,
    );
    let err_list = errs.into_vec();
    assert_eq!(err_list.len(), 1);
    assert!(matches!(err_list[0], RuntimeError::Frame(_)));
    assert_eq!(spy.width_calls, 0);
    assert_eq!(spy.caret_calls, 0);

    // 2. Press after an over-budget edit (>512 KiB) that no frame presented skips host query
    //    and leaves caret where refresh left it; ordinary text works again once small.
    let big_src = r#"
        component App {
            state draft: string = "abc"
            view {
                Column {
                    TextInput(bind: draft, on_submit: { draft = "small" })
                }
            }
        }
    "#;
    let mut coord_big = FrameCoordinator::new(live(big_src));
    render_ok(&mut coord_big);
    send_key(&mut coord_big, &key_press(Key::Tab));
    let huge = "x".repeat(DEFAULT_MAX_FRAME_TEXT_BYTES + 10);
    send_key(&mut coord_big, &text_press(&huge));
    // Move caret back by 2 scalars from end.
    send_key(&mut coord_big, &key_press(Key::ArrowLeft));
    send_key(&mut coord_big, &key_press(Key::ArrowLeft));
    let expected_caret = DEFAULT_MAX_FRAME_TEXT_BYTES + 10 + 3 - 2;
    assert_eq!(coord_big.edit_state.as_ref().unwrap().caret, expected_caret);

    let big_rect = coord_big.hit_buttons[0].rect;
    let mut big_spy = SpyQuery::new();
    let press_errs = press_at(
        &mut coord_big,
        big_rect.x + 12.0,
        big_rect.y + big_rect.height * 0.5,
        &mut big_spy,
    );
    assert!(press_errs.is_empty());
    assert_eq!(big_spy.boundary_calls, 0);
    assert_eq!(coord_big.edit_state.as_ref().unwrap().caret, expected_caret);

    // Submit shrinks draft to "small" -> next press refreshes and queries host normally!
    send_key(&mut coord_big, &key_press(Key::Enter));
    let big_content = coord_big.focus_order[0]
        .text_input
        .as_ref()
        .unwrap()
        .content_rect;
    let press_errs = press_at(
        &mut coord_big,
        big_content.x + 16.0,
        big_rect.y + big_rect.height * 0.5,
        &mut big_spy,
    );
    assert!(press_errs.is_empty());
    assert_eq!(big_spy.boundary_calls, 1);
    assert_eq!(coord_big.edit_state.as_ref().unwrap().text, "small");
    assert_eq!(coord_big.edit_state.as_ref().unwrap().caret, 2);

    // 3. NaN / out-of-range answers to line_width and line_caret_x fail the frame and keep state.
    let mut coord_nan = FrameCoordinator::new(live(budget_src));
    render_ok(&mut coord_nan);
    send_key(&mut coord_nan, &key_press(Key::Tab));
    let saved_focus = coord_nan.focus.clone();
    let saved_edit = coord_nan.edit_state.clone();

    for (w_ov, c_ov) in [
        (Some(f32::NAN), None),
        (Some(-1.0), None),
        (Some(1_000_001.0), None),
        (None, Some(f32::NAN)),
        (None, Some(f32::INFINITY)),
        (None, Some(-0.5)),
    ] {
        let mut bad_q = SpyQuery::new();
        bad_q.width_override = w_ov;
        bad_q.caret_override = c_ov;
        let mut errs = RuntimeErrorBuffer::new();
        let outcome = coord_nan.render_step_with_queries_and_diag(
            vp(500.0, 200.0),
            1.0,
            fake_measure,
            &mut bad_q,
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
        assert_eq!(coord_nan.focus, saved_focus);
        assert_eq!(coord_nan.edit_state, saved_edit);
    }

    // 4. Boundary query answering None leaves caret where press's refresh put it; mid-char /
    //    out-of-range byte offsets round down and clamp cleanly.
    let mut coord_none = FrameCoordinator::new(live(
        r#"component App { state draft: string = "aéb" view { TextInput(bind: draft) } }"#,
    ));
    render_ok(&mut coord_none);
    let r = coord_none.hit_buttons[0].rect;
    let mut none_q = SpyQuery::new();
    none_q.boundary_override = Some(None);
    press_at(
        &mut coord_none,
        r.x + 12.0,
        r.y + r.height * 0.5,
        &mut none_q,
    );
    // Press gave focus -> refresh put caret at end (3), None left it at 3.
    assert_eq!(coord_none.edit_state.as_ref().unwrap().caret, 3);

    // Mid-char byte 2 (inside 2-byte 'é' at bytes 1..3) rounds down to byte 1 -> scalar 1.
    let mut mid_q = SpyQuery::new();
    mid_q.boundary_override = Some(Some(2));
    press_at(
        &mut coord_none,
        r.x + 12.0,
        r.y + r.height * 0.5,
        &mut mid_q,
    );
    assert_eq!(coord_none.edit_state.as_ref().unwrap().caret, 1);

    // Out-of-bounds byte 999 clamps to end -> scalar 3.
    let mut oob_q = SpyQuery::new();
    oob_q.boundary_override = Some(Some(999));
    press_at(
        &mut coord_none,
        r.x + 12.0,
        r.y + r.height * 0.5,
        &mut oob_q,
    );
    assert_eq!(coord_none.edit_state.as_ref().unwrap().caret, 3);
}

#[test]
fn retained_input_bindings_charged_once_kept_through_abandoned_prep_and_released_on_removal() {
    let src = r#"
        component App {
            state show: bool = true
            state tick: int = 0
            state items: list<string> = ["k012345678901234567890123456789012345678"]
            state draft: string = ""
            view {
                Column {
                    if show {
                        for item in items key "{item}" {
                            TextInput(
                                "{item}",
                                on_change: |p| { draft = "{item}:{p}" },
                                on_submit: { tick = tick + 1 }
                            )
                        }
                    }
                    Button("hide", on_click: { show = false })
                }
            }
        }
    "#;
    // Budget holds live state (40B) + submitted key (40B) + candidate key (40B) = 120B,
    // well below 10 leaked copies (400B).
    let budget = StringMemoryBudget::new(1024, 200);
    let mut coord = FrameCoordinator::with_frame_text_budget(
        live_with_budget(src, budget),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
    );
    render_ok(&mut coord);
    send_key(&mut coord, &key_press(Key::Tab));

    let retained_with_input = coord
        .component
        .string_budget
        .generation
        .retained_string_bytes();
    // 40B for state `items[0]` + 40B for computed key `"{item}"` (charged ONCE and shared).
    assert_eq!(retained_with_input, 80);

    // Key allocation is shared across focus, focus_order, and hit_buttons.
    match (
        &coord.focus.as_ref().unwrap().keys[0],
        &coord.focus_order[0].occurrence.keys[0],
        &coord.hit_buttons[0].keys[0],
    ) {
        (LoopKey::String(f), LoopKey::String(fo), LoopKey::String(hb)) => {
            assert!(f.ptr_eq(fo));
            assert!(fo.ptr_eq(hb));
        }
        _ => panic!("expected string loop key"),
    }

    // Abandoned preparation keeps the retained binding alive and does not leak.
    for status in [FrameStatus::NeedsRedraw, FrameStatus::Skipped] {
        let (_, errs, _) = render_with(&mut coord, vp(800.0, 600.0), status);
        assert!(errs.is_empty());
        assert_eq!(
            coord
                .component
                .string_budget
                .generation
                .retained_string_bytes(),
            80
        );
    }

    // Re-render 10 times with state changes: never exhausts the 200-byte budget.
    for _ in 0..10 {
        send_key(&mut coord, &key_press(Key::Enter));
        render_ok(&mut coord);
        assert_eq!(
            coord
                .component
                .string_budget
                .generation
                .retained_string_bytes(),
            80
        );
    }

    // Hide the input -> committed frame drops focus, focus_order, hit_buttons -> 40B key released!
    let hide_rect = coord.hit_buttons[1].rect;
    press_at(
        &mut coord,
        hide_rect.x + hide_rect.width * 0.5,
        hide_rect.y + hide_rect.height * 0.5,
        &mut FakeTextQuery,
    );
    let mut errs = RuntimeErrorBuffer::new();
    assert!(coord.on_mouse_released(&mut errs));
    assert!(errs.is_empty());
    render_ok(&mut coord);
    assert_eq!(coord.focus, None);
    assert_eq!(
        coord
            .component
            .string_budget
            .generation
            .retained_string_bytes(),
        40
    );
}

// ---------------------------------------------------------------------------
// Pointer cursor
// ---------------------------------------------------------------------------

#[test]
fn pointer_cursor_reports_text_over_input_pointer_over_button_and_default_elsewhere() {
    let src = r#"
        component App {
            state draft: string = "hi"
            view {
                Column(gap: 20) {
                    TextInput(bind: draft)
                    Button("Go")
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);
    assert_eq!(coord.pointer_cursor(), PointerCursor::Default);
    assert!(!coord.is_hovering_button());

    let input_rect = coord.hit_buttons[0].rect;
    let btn_rect = coord.hit_buttons[1].rect;

    // Over TextInput -> Text cursor (and NOT hovering button).
    assert!(coord.on_cursor_moved(
        f64::from(input_rect.x + input_rect.width * 0.5),
        f64::from(input_rect.y + input_rect.height * 0.5),
        1.0,
    ));
    assert_eq!(coord.pointer_cursor(), PointerCursor::Text);
    assert!(!coord.is_hovering_button());

    // Over Button -> Pointer cursor.
    assert!(coord.on_cursor_moved(
        f64::from(btn_rect.x + btn_rect.width * 0.5),
        f64::from(btn_rect.y + btn_rect.height * 0.5),
        1.0,
    ));
    assert_eq!(coord.pointer_cursor(), PointerCursor::Pointer);
    assert!(coord.is_hovering_button());

    // Over empty space -> Default cursor.
    assert!(coord.on_cursor_moved(0.0, 0.0, 1.0));
    assert_eq!(coord.pointer_cursor(), PointerCursor::Default);
    assert!(!coord.is_hovering_button());

    // Over TextInput then clear_pointer -> Default cursor.
    coord.on_cursor_moved(
        f64::from(input_rect.x + input_rect.width * 0.5),
        f64::from(input_rect.y + input_rect.height * 0.5),
        1.0,
    );
    assert_eq!(coord.pointer_cursor(), PointerCursor::Text);
    assert!(coord.clear_pointer());
    assert_eq!(coord.pointer_cursor(), PointerCursor::Default);
}
