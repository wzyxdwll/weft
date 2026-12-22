//! WP3 engine tests for focus state, focus order, focus ring, keyboard activation, Escape
//! consumption, presses, staging, and hot reload (RFC 0011).

use std::collections::HashMap;
use std::sync::Arc;

use weft_compiler::{analyze_source, ThemeValues};
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::{FocusKind, DEFAULT_MAX_FRAME_TEXT_BYTES};
use crate::host::{HostSetup, HostValue, RuntimeError, RuntimeErrorBuffer};
use crate::input::{FakeTextQuery, Key, KeyOutcome, KeyPress, Modifiers};
use crate::live::{LiveComponent, LoopKey};
use crate::reload::{ReloadUpdate, Revision};
use crate::value::StringMemoryBudget;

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

fn draw_texts(list: &DisplayList) -> Vec<String> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, .. } => Some(text.as_ref().to_owned()),
            _ => None,
        })
        .collect()
}

fn focus_rings(list: &DisplayList) -> Vec<(Rect, f32, f32, Color)> {
    list.commands()
        .iter()
        .filter_map(|cmd| match *cmd {
            PaintCommand::StrokeRoundedRect {
                rect,
                radius,
                stroke_width,
                color,
            } => Some((rect, radius, stroke_width, color)),
            _ => None,
        })
        .collect()
}

fn move_to_button(coord: &mut FrameCoordinator, index: usize) {
    let rect = coord.hit_buttons[index].rect;
    coord.on_cursor_moved(
        f64::from(rect.x + rect.width * 0.5),
        f64::from(rect.y + rect.height * 0.5),
        1.0,
    );
}

// ---------------------------------------------------------------------------
// Focus order
// ---------------------------------------------------------------------------

#[test]
fn focus_order_is_preorder_across_column_row_if_and_for() {
    let src = r#"
        component App {
            state show_mid: bool = true
            state items: list<string> = ["f1", "f2"]
            state log: string = ""
            view {
                Column {
                    Text("log:{log}")
                    Button("top", on_click: { log = "top" })
                    Row {
                        Button("row-a", on_click: { log = "row-a" })
                        if show_mid {
                            Column {
                                Button("if-inner", on_click: { log = "if-inner" })
                            }
                        } else {
                            Button("if-else", on_click: { log = "if-else" })
                        }
                        Button("row-b", on_click: { log = "row-b" })
                    }
                    Column {
                        for item in items key item {
                            Button("{item}", on_click: { log = item })
                        }
                    }
                    Button("bottom", on_click: { log = "bottom" })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);

    assert_eq!(coord.focus_order.len(), 7);
    assert!(coord
        .focus_order
        .iter()
        .all(|e| e.kind == FocusKind::Button));
    assert_eq!(coord.focus, None);

    let expected = ["top", "row-a", "if-inner", "row-b", "f1", "f2", "bottom"];
    for (idx, expected_label) in expected.iter().enumerate() {
        let (tab_out, tab_err) = press_key(&mut coord, &key_press(Key::Tab));
        assert!(tab_err.is_empty());
        assert_eq!(
            tab_out,
            KeyOutcome {
                consumed: true,
                needs_redraw: true,
            }
        );
        assert_eq!(
            coord.focus.as_ref(),
            Some(&coord.focus_order[idx].occurrence)
        );
        let (enter_out, enter_err) = press_key(&mut coord, &key_press(Key::Enter));
        assert!(enter_err.is_empty());
        assert_eq!(
            enter_out,
            KeyOutcome {
                consumed: true,
                needs_redraw: true,
            }
        );
        let dl = render_ok(&mut coord);
        assert_eq!(draw_texts(&dl)[0], format!("log:{expected_label}"));
    }
}

// ---------------------------------------------------------------------------
// Tab and Shift+Tab
// ---------------------------------------------------------------------------

#[test]
fn tab_and_shift_tab_start_wrap_repeat_and_ignore_non_shift_modifiers() {
    let src = r#"
        component App {
            view {
                Column {
                    Button("A")
                    Button("B")
                    Button("C")
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);

    let occ0 = coord.focus_order[0].occurrence.clone();
    let occ1 = coord.focus_order[1].occurrence.clone();
    let occ2 = coord.focus_order[2].occurrence.clone();

    // Starting from nothing: Shift+Tab focuses last.
    let shift_tab = KeyPress {
        key: Key::Tab,
        text: None,
        modifiers: Modifiers {
            shift: true,
            ..Default::default()
        },
        repeat: false,
    };
    let (out, _) = press_key(&mut coord, &shift_tab);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, Some(occ2.clone()));

    // Tab wraps from last to first.
    let (out, _) = press_key(&mut coord, &key_press(Key::Tab));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, Some(occ0.clone()));

    // Shift+Tab wraps from first to last.
    let (out, _) = press_key(&mut coord, &shift_tab);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, Some(occ2.clone()));

    // Clear focus, then Tab starts from first.
    let (esc_out, _) = press_key(&mut coord, &key_press(Key::Escape));
    assert_eq!(
        esc_out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, None);
    let (out, _) = press_key(&mut coord, &key_press(Key::Tab));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, Some(occ0.clone()));

    // Repeats act on every repeat for Tab and Shift+Tab.
    let tab_repeat = KeyPress {
        key: Key::Tab,
        text: None,
        modifiers: Modifiers::default(),
        repeat: true,
    };
    let (out, _) = press_key(&mut coord, &tab_repeat);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, Some(occ1.clone()));

    let shift_tab_repeat = KeyPress {
        key: Key::Tab,
        text: None,
        modifiers: Modifiers {
            shift: true,
            ..Default::default()
        },
        repeat: true,
    };
    let (out, _) = press_key(&mut coord, &shift_tab_repeat);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, Some(occ0.clone()));

    // Ctrl and Alt held do not alter Tab or Shift+Tab.
    let ctrl_tab = KeyPress {
        key: Key::Tab,
        text: None,
        modifiers: Modifiers {
            ctrl: true,
            ..Default::default()
        },
        repeat: false,
    };
    let (out, _) = press_key(&mut coord, &ctrl_tab);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, Some(occ1.clone()));

    let alt_ctrl_shift_tab = KeyPress {
        key: Key::Tab,
        text: None,
        modifiers: Modifiers {
            shift: true,
            ctrl: true,
            alt: true,
            super_key: false,
        },
        repeat: false,
    };
    let (out, _) = press_key(&mut coord, &alt_ctrl_shift_tab);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, Some(occ0));
}

#[test]
fn tab_in_empty_and_single_button_orders() {
    // Empty focus order: Tab and Shift+Tab do nothing and are consumed.
    let empty_src = r#"
        component App {
            view { Text("no buttons") }
        }
    "#;
    let mut empty = FrameCoordinator::new(live(empty_src));
    render_ok(&mut empty);
    assert!(empty.focus_order.is_empty());

    let (out, _) = press_key(&mut empty, &key_press(Key::Tab));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );
    assert_eq!(empty.focus, None);

    let shift_tab = KeyPress {
        key: Key::Tab,
        text: None,
        modifiers: Modifiers {
            shift: true,
            ..Default::default()
        },
        repeat: false,
    };
    let (out, _) = press_key(&mut empty, &shift_tab);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );
    assert_eq!(empty.focus, None);

    // Single button: first Tab changes focus, repeated Tab keeps focus without redraw.
    let single_src = r#"
        component App {
            view { Button("only") }
        }
    "#;
    let mut single = FrameCoordinator::new(live(single_src));
    render_ok(&mut single);
    let only = single.focus_order[0].occurrence.clone();

    let (out, _) = press_key(&mut single, &key_press(Key::Tab));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(single.focus, Some(only.clone()));

    let (out, _) = press_key(&mut single, &key_press(Key::Tab));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );
    assert_eq!(single.focus, Some(only));
}

// ---------------------------------------------------------------------------
// Presses & DPI suspension
// ---------------------------------------------------------------------------

#[test]
fn presses_keep_focus_on_button_clear_on_empty_and_ignore_when_suspended() {
    let src = r#"
        component App {
            state clicks: int = 0
            view {
                Column {
                    Text("{clicks}")
                    Button("first", on_click: { clicks = clicks + 1 })
                    Button("second", on_click: { clicks = clicks + 10 })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);

    // Focus the first button via Tab.
    let (out, _) = press_key(&mut coord, &key_press(Key::Tab));
    assert!(out.consumed && out.needs_redraw);
    let first = coord.focus_order[0].occurrence.clone();
    assert_eq!(coord.focus, Some(first.clone()));

    // Pressing the second button keeps focus on the first button.
    move_to_button(&mut coord, 1);
    coord.on_mouse_pressed();
    assert_eq!(coord.focus, Some(first.clone()));
    let mut errs = RuntimeErrorBuffer::new();
    assert!(coord.on_mouse_released(&mut errs));
    assert!(errs.is_empty());
    assert_eq!(coord.focus, Some(first.clone()));
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "10");
    assert_eq!(coord.focus, Some(first.clone()));

    // Pressing the focused button itself also keeps focus.
    move_to_button(&mut coord, 0);
    coord.on_mouse_pressed();
    assert_eq!(coord.focus, Some(first.clone()));
    assert!(coord.on_mouse_released(&mut errs));
    assert_eq!(coord.focus, Some(first.clone()));

    // Window focus loss clears pointer state only, keeping Weft focus intact.
    let _ = coord.clear_pointer();
    assert_eq!(coord.focus, Some(first.clone()));

    // DPI change suspends clicks: a press while suspended changes nothing, while keys still work.
    assert!(!coord.is_scale_factor_pending());
    let _ = coord.on_scale_factor_changed(2.0);
    assert!(coord.is_scale_factor_pending());
    coord.on_mouse_pressed_at_scale(2.0, &mut FakeTextQuery, &mut Vec::new());
    assert_eq!(coord.focus, Some(first.clone()));

    // Keys are NOT suspended during a DPI change.
    let second = coord.focus_order[1].occurrence.clone();
    let (tab_out, _) = press_key(&mut coord, &key_press(Key::Tab));
    assert_eq!(
        tab_out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, Some(second.clone()));

    // Render at the new scale so clicks resume.
    let mut sink = RuntimeErrorBuffer::new();
    let _ = coord.render_step_with_scale_and_diag(
        viewport(),
        2.0,
        measure,
        |_| Ok(FrameStatus::Rendered),
        &mut sink,
    );
    assert!(!coord.is_scale_factor_pending());
    assert_eq!(coord.focus, Some(second));

    // Pressing on no target (empty space outside all buttons) clears focus.
    coord.on_cursor_moved(0.0, 0.0, 2.0);
    assert!(!coord.is_hovering_button());
    coord.on_mouse_pressed_at_scale(2.0, &mut FakeTextQuery, &mut Vec::new());
    assert_eq!(coord.focus, None);
    let dl_after_clear = render_ok(&mut coord);
    assert!(focus_rings(&dl_after_clear).is_empty());
}

// ---------------------------------------------------------------------------
// Identity across frames, staging, and hot reload
// ---------------------------------------------------------------------------

#[test]
fn focus_identity_survives_frames_follows_moved_keyed_item_and_clears_on_removal() {
    let src = r#"
        component App {
            state show_branch: bool = true
            state items: list<string> = ["alpha", "beta", "gamma"]
            view {
                Column {
                    if show_branch {
                        Button("branch", on_click: { show_branch = false })
                    }
                    for item in items key item {
                        Button("{item}")
                    }
                    Button("reorder", on_click: { items = ["gamma", "alpha", "beta"] })
                    Button("remove-alpha", on_click: { items = ["gamma", "beta"] })
                }
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);

    // Focus the `if` branch button (index 0) and verify it survives an unchanged frame.
    let (out, _) = press_key(&mut coord, &key_press(Key::Tab));
    assert!(out.consumed && out.needs_redraw);
    let branch_occ = coord.focus_order[0].occurrence.clone();
    assert_eq!(coord.focus, Some(branch_occ.clone()));
    let dl1 = render_ok(&mut coord);
    assert_eq!(coord.focus, Some(branch_occ.clone()));
    assert_eq!(focus_rings(&dl1).len(), 1);

    // Close the `if` branch via Enter; an abandoned frame keeps focus, then Rendered clears it.
    let (enter_out, _) = press_key(&mut coord, &key_press(Key::Enter));
    assert!(enter_out.consumed && enter_out.needs_redraw);

    for status in [
        FrameStatus::NeedsRedraw,
        FrameStatus::Skipped,
        FrameStatus::Occluded,
    ] {
        let (_, _, _) = render_with_status(&mut coord, status);
        assert_eq!(coord.focus, Some(branch_occ.clone()));
    }
    let dl_cleared = render_ok(&mut coord);
    assert_eq!(coord.focus, None);
    assert!(focus_rings(&dl_cleared).is_empty());

    // Focus keyed item "alpha" (now index 0: alpha, beta, gamma, reorder, remove-alpha).
    let (out, _) = press_key(&mut coord, &key_press(Key::Tab));
    assert!(out.consumed && out.needs_redraw);
    let alpha_occ = coord.focus_order[0].occurrence.clone();
    assert_eq!(coord.focus, Some(alpha_occ.clone()));

    // Click "reorder" (button 3) so "alpha" moves from index 0 to index 1.
    move_to_button(&mut coord, 3);
    coord.on_mouse_pressed();
    let mut errs = RuntimeErrorBuffer::new();
    assert!(coord.on_mouse_released(&mut errs));
    assert!(errs.is_empty());

    let dl_moved = render_ok(&mut coord);
    assert_eq!(coord.focus, Some(alpha_occ.clone()));
    assert_eq!(coord.focus_order[1].occurrence, alpha_occ);
    let rings = focus_rings(&dl_moved);
    assert_eq!(rings.len(), 1);
    let expected_alpha_rect = coord.hit_buttons[1].rect;
    assert_eq!(
        rings[0].0,
        Rect {
            x: expected_alpha_rect.x - 3.0,
            y: expected_alpha_rect.y - 3.0,
            width: expected_alpha_rect.width + 6.0,
            height: expected_alpha_rect.height + 6.0,
        }
    );

    // Click "remove-alpha" (button 4): once rendered, focus is cleared.
    move_to_button(&mut coord, 4);
    coord.on_mouse_pressed();
    assert!(coord.on_mouse_released(&mut errs));
    assert!(errs.is_empty());

    let dl_removed = render_ok(&mut coord);
    assert_eq!(coord.focus, None);
    assert!(focus_rings(&dl_removed).is_empty());
}

#[test]
fn failed_and_abandoned_frames_keep_focus_and_commit_replaces_key_allocations() {
    // Tight string memory budget: verify failed/abandoned frames keep focus, and committing
    // frames with computed string keys does not leak previous frames' key charges.
    let src = r#"
        component App {
            state tick: int = 0
            state fail: bool = false
            state zero: int = 0
            state items: list<string> = ["k012345678901234567890123456789012345678"]
            view {
                Column {
                    if fail {
                        Column(gap: 1 / zero) {
                            Text("boom")
                        }
                    }
                    for item in items key "{item}" {
                        Button("{item}:{tick}", on_click: { tick = tick + 1 })
                    }
                    Button("trigger-fail", on_click: { fail = true })
                    Button("clear-fail", on_click: { fail = false })
                }
            }
        }
    "#;
    // Budget large enough for live state + submitted + candidate copies of the 40-byte key,
    // but far below 12 leaked copies (480 bytes).
    let budget = StringMemoryBudget::new(1024, 256);
    let mut coord = FrameCoordinator::with_frame_text_budget(
        live_with_budget(src, budget),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
    );
    render_ok(&mut coord);

    // Focus the keyed button.
    let (out, _) = press_key(&mut coord, &key_press(Key::Tab));
    assert!(out.consumed && out.needs_redraw);
    assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[0].occurrence));

    // Re-render 12 times while keeping focus on the keyed button: each commit adopts the new
    // focus_order entry's key allocation (sharing it with hit_buttons) and drops the prior frame's
    // allocation so the tight 256-byte budget is never exhausted.
    for _ in 0..12 {
        let (enter_out, errs) = press_key(&mut coord, &key_press(Key::Enter));
        assert!(enter_out.consumed && enter_out.needs_redraw);
        assert!(errs.is_empty());
        let dl = render_ok(&mut coord);
        assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[0].occurrence));
        assert_eq!(focus_rings(&dl).len(), 1);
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
    }

    let focused_before = coord.focus.clone().expect("focused occurrence");

    // Trigger a frame evaluation error: candidate fails, focus and focus_order stay intact.
    move_to_button(&mut coord, 1);
    coord.on_mouse_pressed();
    let mut errs = RuntimeErrorBuffer::new();
    assert!(coord.on_mouse_released(&mut errs));
    assert!(errs.is_empty());

    let (_, frame_errs, outcome) = render_with_status(&mut coord, FrameStatus::Rendered);
    assert_eq!(
        outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false,
        }
    );
    assert_eq!(frame_errs.len(), 1);
    assert!(matches!(frame_errs[0], RuntimeError::Frame(_)));
    assert_eq!(coord.focus.as_ref(), Some(&focused_before));

    // Recover from the evaluation error, then verify a present error also abandons the candidate
    // and keeps focus intact.
    move_to_button(&mut coord, 2);
    coord.on_mouse_pressed();
    assert!(coord.on_mouse_released(&mut errs));
    assert!(errs.is_empty());

    let mut present_errs = RuntimeErrorBuffer::new();
    let present_outcome = coord.render_step_with_diag(
        viewport(),
        measure,
        |_| Err("surface lost".to_string()),
        &mut present_errs,
    );
    assert_eq!(present_outcome, RenderStepOutcome::ExitWithError);
    assert!(present_errs.is_empty());
    assert_eq!(coord.focus.as_ref(), Some(&focused_before));
}

#[test]
fn committed_reload_clears_focus_and_paints_no_ring_while_rejected_and_abandoned_keep_it() {
    let v1 = r#"
        component App {
            state n: int = 0
            view {
                Column {
                    Button("v1:{n}", on_click: { n = n + 1 })
                }
            }
        }
    "#;
    let v_bad = r#"
        component App {
            state z: int = 0
            state bad: int = 1 / z
            view {
                Button("bad:{bad}")
            }
        }
    "#;
    let v2 = r#"
        component App {
            state n: int = 0
            view {
                Column {
                    Button("v2:{n}", on_click: { n = n + 1 })
                    Button("second")
                }
            }
        }
    "#;

    let mut coord = FrameCoordinator::from_revision(revision(v1)).expect("initial coordinator");
    render_ok(&mut coord);

    // Focus the button in generation 0.
    let (out, _) = press_key(&mut coord, &key_press(Key::Tab));
    assert!(out.consumed && out.needs_redraw);
    let gen0_occ = coord.focus.clone().expect("gen0 focus");
    let dl_gen0 = render_ok(&mut coord);
    assert_eq!(focus_rings(&dl_gen0).len(), 1);

    // Rejected reload (initializer fails): error reported, fallback renders gen0 with focus kept.
    coord.accept_reload(ReloadUpdate::Ready(revision(v_bad)));
    let (dl_rejected, errs, outcome) = render_with_status(&mut coord, FrameStatus::Rendered);
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0], RuntimeError::Reload(_)));
    assert_eq!(coord.focus, Some(gen0_occ.clone()));
    assert_eq!(focus_rings(&dl_rejected).len(), 1);

    // Valid reload candidate that is abandoned (NeedsRedraw): candidate paints NO ring, and
    // abandoning it leaves gen0 focus intact.
    coord.accept_reload(ReloadUpdate::Ready(revision(v2)));
    let (dl_abandoned_reload, errs, outcome) =
        render_with_status(&mut coord, FrameStatus::NeedsRedraw);
    assert!(errs.is_empty());
    assert_eq!(outcome, RenderStepOutcome::Continue { needs_redraw: true });
    assert!(focus_rings(&dl_abandoned_reload).is_empty());
    assert_eq!(coord.focus, Some(gen0_occ));

    // Now let the reload commit: reload candidate paints no ring and commit clears focus.
    let dl_committed_reload = render_ok(&mut coord);
    assert!(focus_rings(&dl_committed_reload).is_empty());
    assert_eq!(coord.focus, None);
    assert_eq!(coord.focus_order.len(), 2);

    // Next Tab focuses the first button in generation 1.
    let (out, _) = press_key(&mut coord, &key_press(Key::Tab));
    assert!(out.consumed && out.needs_redraw);
    assert_eq!(coord.focus, Some(coord.focus_order[0].occurrence.clone()));
    assert_eq!(coord.focus.as_ref().unwrap().generation, 1);
}

// ---------------------------------------------------------------------------
// Focus ring geometry, clamping, theme accent, command ordering
// ---------------------------------------------------------------------------

#[test]
fn focus_ring_exact_command_for_zero_positive_clamped_radius_themed_accent_and_position() {
    let src = r#"
        theme Custom {
            accent: #ff5500
        }
        style sharp {
            radius: 0
        }
        style rounded {
            radius: 6
            border: (1, #ffffff)
        }
        style pill {
            radius: 50
            height: 20
            padding: 0
        }
        component App {
            view {
                Column {
                    Button("zero").use(sharp)
                    Button("pos").use(rounded)
                    Button("clamped").use(pill)
                    ChildThemed()
                    Button("after")
                }
            }
        }
        component ChildThemed {
            theme = Custom
            view {
                Button("themed").use(rounded)
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));

    // Without focus, no focus ring is painted anywhere.
    let dl_unfocused = render_ok(&mut coord);
    let builtin_accent = Color::from_rgba8(ThemeValues::BUILTIN.accent.0);
    let custom_accent = Color::from_rgba8([0xff, 0x55, 0x00, 0xff]);
    assert!(
        !dl_unfocused.commands().iter().any(|cmd| matches!(
            cmd,
            PaintCommand::StrokeRoundedRect { color, .. }
                if *color == builtin_accent || *color == custom_accent
        )),
        "expected no focus ring when nothing is focused"
    );

    // 1. Focus "zero" (radius 0 -> ring radius 0, built-in accent).
    press_key(&mut coord, &key_press(Key::Tab));
    let dl_zero = render_ok(&mut coord);
    let r0 = coord.hit_buttons[0].rect;
    let expected_ring_0 = PaintCommand::StrokeRoundedRect {
        rect: Rect {
            x: r0.x - 3.0,
            y: r0.y - 3.0,
            width: r0.width + 6.0,
            height: r0.height + 6.0,
        },
        radius: 0.0,
        stroke_width: 2.0,
        color: builtin_accent,
    };
    let draw_zero_idx = dl_zero
        .commands()
        .iter()
        .position(
            |cmd| matches!(cmd, PaintCommand::DrawText { text, .. } if text.as_ref() == "zero"),
        )
        .expect("DrawText for zero");
    assert_eq!(dl_zero.commands()[draw_zero_idx + 1], expected_ring_0);

    // 2. Focus "pos" (radius 6 with border -> ring radius 9, right after its DrawText and before "clamped").
    press_key(&mut coord, &key_press(Key::Tab));
    let dl_pos = render_ok(&mut coord);
    let r1 = coord.hit_buttons[1].rect;
    assert!(r1.width.min(r1.height) * 0.5 > 6.0);
    let expected_ring_1 = PaintCommand::StrokeRoundedRect {
        rect: Rect {
            x: r1.x - 3.0,
            y: r1.y - 3.0,
            width: r1.width + 6.0,
            height: r1.height + 6.0,
        },
        radius: 9.0,
        stroke_width: 2.0,
        color: builtin_accent,
    };
    let draw_pos_idx = dl_pos
        .commands()
        .iter()
        .position(
            |cmd| matches!(cmd, PaintCommand::DrawText { text, .. } if text.as_ref() == "pos"),
        )
        .expect("DrawText for pos");
    assert_eq!(dl_pos.commands()[draw_pos_idx + 1], expected_ring_1);
    let draw_clamped_idx = dl_pos
        .commands()
        .iter()
        .position(
            |cmd| matches!(cmd, PaintCommand::DrawText { text, .. } if text.as_ref() == "clamped"),
        )
        .expect("DrawText for clamped");
    assert!(draw_pos_idx + 1 < draw_clamped_idx);

    // 3. Focus "clamped" (radius 50 on height 20 -> paint_box clamps to 10 -> ring radius 13).
    press_key(&mut coord, &key_press(Key::Tab));
    let dl_clamped = render_ok(&mut coord);
    let r2 = coord.hit_buttons[2].rect;
    let clamped_r = 50.0_f32.min(r2.width.min(r2.height) * 0.5);
    assert!(clamped_r < 50.0);
    assert!((clamped_r - 10.0).abs() < 1e-4);
    let expected_ring_2 = PaintCommand::StrokeRoundedRect {
        rect: Rect {
            x: r2.x - 3.0,
            y: r2.y - 3.0,
            width: r2.width + 6.0,
            height: r2.height + 6.0,
        },
        radius: clamped_r + 3.0,
        stroke_width: 2.0,
        color: builtin_accent,
    };
    let draw_clamped_idx = dl_clamped
        .commands()
        .iter()
        .position(
            |cmd| matches!(cmd, PaintCommand::DrawText { text, .. } if text.as_ref() == "clamped"),
        )
        .expect("DrawText for clamped");
    assert_eq!(dl_clamped.commands()[draw_clamped_idx + 1], expected_ring_2);

    // 4. Focus "themed" inside ChildThemed (active theme accent is #ff5500, radius 6 -> 9).
    press_key(&mut coord, &key_press(Key::Tab));
    let dl_themed = render_ok(&mut coord);
    let r3 = coord.hit_buttons[3].rect;
    let expected_ring_3 = PaintCommand::StrokeRoundedRect {
        rect: Rect {
            x: r3.x - 3.0,
            y: r3.y - 3.0,
            width: r3.width + 6.0,
            height: r3.height + 6.0,
        },
        radius: 9.0,
        stroke_width: 2.0,
        color: custom_accent,
    };
    let draw_themed_idx = dl_themed
        .commands()
        .iter()
        .position(
            |cmd| matches!(cmd, PaintCommand::DrawText { text, .. } if text.as_ref() == "themed"),
        )
        .expect("DrawText for themed");
    assert_eq!(dl_themed.commands()[draw_themed_idx + 1], expected_ring_3);
}

// ---------------------------------------------------------------------------
// Activation: Enter, Space, loops, errors, host events, repeats, no on_click
// ---------------------------------------------------------------------------

#[test]
fn enter_and_space_activate_with_loop_values_host_events_errors_and_ignore_repeats_and_no_action() {
    let src = r#"
        component App {
            prop on_pick: action(int, string)
            state items: list<string> = ["one", "two"]
            state picked: string = ""
            state zero: int = 0
            view {
                Column {
                    Text("picked:{picked}")
                    for item, idx in items key item {
                        Button("{idx}:{item}", on_click: {
                            picked = "{idx}-{item}"
                            on_pick(idx, item)
                        })
                    }
                    Button("no-action")
                    Button("boom", on_click: {
                        picked = "before-boom"
                        zero = 1 / zero
                    })
                    Button("mutate-list", on_click: {
                        items = ["changed-a", "changed-b"]
                    })
                }
            }
        }
    "#;
    let setup = HostSetup {
        values: Vec::new(),
        bindings: vec!["on_pick".to_string()],
    };
    let mut coord = FrameCoordinator::new(live_with_host(src, setup));
    render_ok(&mut coord);

    // With nothing focused, Enter and Space do nothing.
    let (out, errs) = press_key(&mut coord, &key_press(Key::Enter));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );
    assert!(errs.is_empty());
    let (out, errs) = press_key(&mut coord, &key_press(Key::Space));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );
    assert!(errs.is_empty());

    // Focus item 0 ("0:one") and activate with Enter.
    press_key(&mut coord, &key_press(Key::Tab));
    let (out, errs) = press_key(&mut coord, &key_press(Key::Enter));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert!(errs.is_empty());
    let events = coord.take_host_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].name(), "on_pick");
    assert_eq!(
        events[0].args(),
        &[HostValue::Int(0), HostValue::String("one".to_string())]
    );
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "picked:0-one");

    // Mutate `items` via clicking "mutate-list" (button 4) without rendering a new frame yet:
    // activating the still-focused button with Enter uses the displayed loop bindings ("0:one"),
    // not the unrendered list values.
    move_to_button(&mut coord, 4);
    coord.on_mouse_pressed();
    let mut click_errs = RuntimeErrorBuffer::new();
    assert!(coord.on_mouse_released(&mut click_errs));
    assert!(click_errs.is_empty());
    let (out, errs) = press_key(&mut coord, &key_press(Key::Enter));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert!(errs.is_empty());
    let events = coord.take_host_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].name(), "on_pick");
    assert_eq!(
        events[0].args(),
        &[HostValue::Int(0), HostValue::String("one".to_string())]
    );

    // Render so the mutated items commit ("changed-a", "changed-b"); focus cleared since key "one"
    // was removed, then focus "changed-a" (0) and "changed-b" (1).
    render_ok(&mut coord);
    assert_eq!(coord.focus, None);
    press_key(&mut coord, &key_press(Key::Tab));

    // Repeated Enter does nothing.
    let enter_repeat = KeyPress {
        key: Key::Enter,
        text: Some("\r".into()),
        modifiers: Modifiers::default(),
        repeat: true,
    };
    let (out, errs) = press_key(&mut coord, &enter_repeat);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );
    assert!(errs.is_empty());
    assert!(coord.take_host_events().is_empty());

    // Focus item 1 ("1:changed-b") and activate with Space by logical key (even without text and
    // with modifiers held).
    press_key(&mut coord, &key_press(Key::Tab));
    let space_press = KeyPress {
        key: Key::Space,
        text: None,
        modifiers: Modifiers {
            shift: true,
            ctrl: true,
            alt: false,
            super_key: false,
        },
        repeat: false,
    };
    let (out, errs) = press_key(&mut coord, &space_press);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert!(errs.is_empty());
    let events = coord.take_host_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].name(), "on_pick");
    assert_eq!(
        events[0].args(),
        &[
            HostValue::Int(1),
            HostValue::String("changed-b".to_string())
        ]
    );
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "picked:1-changed-b");

    // Repeated Space does nothing.
    let space_repeat = KeyPress {
        key: Key::Space,
        text: Some(" ".into()),
        modifiers: Modifiers::default(),
        repeat: true,
    };
    let (out, errs) = press_key(&mut coord, &space_repeat);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );
    assert!(errs.is_empty());
    assert!(coord.take_host_events().is_empty());

    // Focus "no-action" button: Enter and Space do nothing.
    press_key(&mut coord, &key_press(Key::Tab));
    let (out, errs) = press_key(&mut coord, &key_press(Key::Enter));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );
    assert!(errs.is_empty());
    let (out, errs) = press_key(&mut coord, &key_press(Key::Space));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );
    assert!(errs.is_empty());

    // Focus "boom" button: failing action reports RuntimeError::Action and still requests redraw.
    press_key(&mut coord, &key_press(Key::Tab));
    let (out, errs) = press_key(&mut coord, &key_press(Key::Enter));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0], RuntimeError::Action(_)));
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl)[0], "picked:before-boom");
}

// ---------------------------------------------------------------------------
// Escape and other keys (Process, arrows, Other)
// ---------------------------------------------------------------------------

#[test]
fn escape_consumption_and_repeats() {
    let src = r#"
        component App {
            view {
                Button("ok")
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);

    // Fresh Escape with nothing focused is NOT consumed.
    let (out, _) = press_key(&mut coord, &key_press(Key::Escape));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );

    // Focus the button.
    press_key(&mut coord, &key_press(Key::Tab));
    assert!(coord.focus.is_some());

    // Repeated Escape while focused does nothing and is consumed.
    let esc_repeat = KeyPress {
        key: Key::Escape,
        text: None,
        modifiers: Modifiers::default(),
        repeat: true,
    };
    let (out, _) = press_key(&mut coord, &esc_repeat);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );
    assert!(coord.focus.is_some());

    // Fresh Escape with focus clears it and is consumed.
    let (out, _) = press_key(&mut coord, &key_press(Key::Escape));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    );
    assert_eq!(coord.focus, None);

    // Repeat right after that blur is consumed so holding Escape never closes the window.
    let (out, _) = press_key(&mut coord, &esc_repeat);
    assert_eq!(
        out,
        KeyOutcome {
            consumed: true,
            needs_redraw: false,
        }
    );

    // Next fresh Escape with nothing focused is not consumed.
    let (out, _) = press_key(&mut coord, &key_press(Key::Escape));
    assert_eq!(
        out,
        KeyOutcome {
            consumed: false,
            needs_redraw: false,
        }
    );
}

#[test]
fn process_is_consumed_and_other_and_editing_keys_do_nothing() {
    let src = r#"
        component App {
            state n: int = 0
            view {
                Button("{n}", on_click: { n = n + 1 })
            }
        }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    render_ok(&mut coord);

    let non_acting_keys = [
        Key::ArrowLeft,
        Key::ArrowRight,
        Key::Home,
        Key::End,
        Key::Backspace,
        Key::Delete,
        Key::Other,
    ];

    // Check both unfocused and focused states.
    for focused in [false, true] {
        if focused {
            press_key(&mut coord, &key_press(Key::Tab));
            assert!(coord.focus.is_some());
        }
        let expected_focus = coord.focus.clone();

        // Process is consumed and does nothing (fresh and repeat).
        for repeat in [false, true] {
            let (out, errs) = press_key(
                &mut coord,
                &KeyPress {
                    key: Key::Process,
                    text: None,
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
            assert!(errs.is_empty());
            assert_eq!(coord.focus, expected_focus);
        }

        // Editing keys and Other (even with text like " " or "a") are unconsumed and do nothing.
        for key in non_acting_keys {
            let (out, errs) = press_key(
                &mut coord,
                &KeyPress {
                    key,
                    text: Some(" ".into()),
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
            assert!(errs.is_empty());
            assert_eq!(coord.focus, expected_focus);
        }
    }

    // Confirm the button's action never ran.
    let dl = render_ok(&mut coord);
    assert_eq!(draw_texts(&dl), vec!["0"]);
}
