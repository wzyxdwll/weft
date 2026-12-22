//! Engine tests for `ScrollView` (WP6a static + WP6b interactive): layout and range, offsets
//! and clamping, balanced and nested clips, moved painting/hits/focus rects, wheel targeting and
//! chaining, hover recomputation, scrolling into view on Tab, staging and reload, retained key
//! budgets, and clipped IME cursor areas (RFC 0011).

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use weft_compiler::{analyze_source, ThemeValues};
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FrameStatus, PaintCommand};

use crate::baseline_tests::fake_measure;
use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::{build_frame, prepare_frame, ScrollOffsetMap, DEFAULT_MAX_FRAME_TEXT_BYTES};
use crate::host::{HostValue, HostWrite, RuntimeError, RuntimeErrorBuffer};
use crate::input::{FakeTextQuery, Key, KeyPress, Modifiers, PointerCursor, WheelDelta};
use crate::live::LiveComponent;
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{StringMemoryBudget, Value};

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

fn render_ok_at(coord: &mut FrameCoordinator, viewport: Size) -> DisplayList {
    let mut submitted = DisplayList::default();
    let mut errors = RuntimeErrorBuffer::new();
    let outcome = coord.render_step_with_diag(
        viewport,
        fake_measure,
        |list| {
            submitted = list.clone();
            Ok(FrameStatus::Rendered)
        },
        &mut errors,
    );
    assert!(
        matches!(outcome, RenderStepOutcome::Continue { .. }),
        "unexpected render outcome"
    );
    let errs: Vec<RuntimeError> = errors.into_vec();
    assert!(errs.is_empty(), "unexpected frame errors: {}", errs.len());
    submitted
}

fn render_with_status_at(
    coord: &mut FrameCoordinator,
    viewport: Size,
    scale_factor: f64,
    status: FrameStatus,
) -> (DisplayList, Vec<RuntimeError>, RenderStepOutcome) {
    let mut submitted = DisplayList::default();
    let mut errors = RuntimeErrorBuffer::new();
    let outcome = coord.render_step_with_scale_and_diag(
        viewport,
        scale_factor,
        fake_measure,
        |list| {
            submitted = list.clone();
            Ok(status)
        },
        &mut errors,
    );
    (submitted, errors.into_vec(), outcome)
}

fn send_shift_tab(coord: &mut FrameCoordinator) {
    let mut errors = RuntimeErrorBuffer::new();
    let out = coord.on_key_pressed(
        &KeyPress {
            key: Key::Tab,
            text: None,
            modifiers: Modifiers {
                shift: true,
                ..Modifiers::default()
            },
            repeat: false,
        },
        &mut errors,
    );
    assert!(out.consumed);
    assert!(errors.into_vec().is_empty());
}

fn send_escape(coord: &mut FrameCoordinator) {
    let mut errors = RuntimeErrorBuffer::new();
    let out = coord.on_key_pressed(&key_press(Key::Escape), &mut errors);
    assert!(out.consumed);
    assert!(errors.into_vec().is_empty());
}

fn draw_text_rect_for(dl: &DisplayList, needle: &str) -> Rect {
    dl.commands()
        .iter()
        .find_map(|cmd| match cmd {
            PaintCommand::DrawText { rect, text, .. } if text.as_ref() == needle => Some(*rect),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing DrawText for `{needle}`"))
}

fn key_press(key: Key) -> KeyPress {
    KeyPress {
        key,
        text: None,
        modifiers: Modifiers::default(),
        repeat: false,
    }
}

fn send_tab(coord: &mut FrameCoordinator) {
    let mut errors = RuntimeErrorBuffer::new();
    let out = coord.on_key_pressed(&key_press(Key::Tab), &mut errors);
    assert!(out.consumed);
    assert!(errors.into_vec().is_empty());
}

fn field_int(coord: &mut FrameCoordinator, name: &str) -> i64 {
    match coord.component.field_value(name).expect("field value") {
        Value::Int(v) => v,
        other => panic!("expected int for `{name}`, found `{other}`"),
    }
}

fn click_at(coord: &mut FrameCoordinator, x: f32, y: f32) {
    coord.on_cursor_moved(f64::from(x), f64::from(y), 1.0);
    let mut errors = RuntimeErrorBuffer::new();
    coord.on_mouse_pressed_at_scale(1.0, &mut FakeTextQuery, &mut errors);
    assert!(errors.into_vec().is_empty());
    let mut release_errors = RuntimeErrorBuffer::new();
    assert!(coord.on_mouse_released_at_scale(1.0, &mut release_errors));
    assert!(release_errors.into_vec().is_empty());
}

#[test]
fn scroll_view_layout_starts_at_top_shrinks_in_bounded_parent_and_grows_in_content_parent() {
    // 1. Content starts at the top (unlike Column which centers vertically).
    let top_src = r#"
    component App {
        view {
            ScrollView(width: 200, height: 160, padding: 10, gap: 0) {
                Button("Top").height(30).width(80)
            }
        }
    }
    "#;
    let mut top_live = live(top_src);
    let top_frame = prepare_frame(
        &mut top_live,
        vp(400.0, 400.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let sv = top_frame.node_at(&[0]).expect("ScrollView");
    let child = top_frame.node_at(&[0, 0]).expect("Button");
    let sv_rect = sv.validated_rect().expect("sv rect");
    let child_rect = child.validated_rect().expect("child rect");
    assert_eq!(sv.tag(), "ScrollView");
    assert_eq!(child_rect.y, sv_rect.y + 10.0);
    assert_eq!(sv.scroll_height(), 0.0);

    // 2. Shrinks in a bounded parent (automatic min-height is 0).
    let bounded_src = r#"
    component App {
        view {
            Column(width: 200, height: 100, gap: 0) {
                ScrollView(gap: 0).grow(1) {
                    Button("A").height(80).shrink(0)
                    Button("B").height(80).shrink(0)
                    Button("C").height(80).shrink(0)
                }
            }
        }
    }
    "#;
    let mut bounded_live = live(bounded_src);
    let bounded_frame = prepare_frame(
        &mut bounded_live,
        vp(400.0, 400.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let sv_bounded = bounded_frame.node_at(&[0, 0]).expect("ScrollView");
    assert_eq!(sv_bounded.validated_rect().unwrap().height, 100.0);
    assert_eq!(sv_bounded.scroll_height(), 140.0);

    // 3. Content-sized parent grows around ScrollView unless given min_height(0).
    let grow_src = r#"
    component App {
        view {
            Column(gap: 0) {
                ScrollView(gap: 0) {
                    Button("A").height(100).shrink(0)
                    Button("B").height(100).shrink(0)
                }
            }
        }
    }
    "#;
    let mut grow_live = live(grow_src);
    let grow_frame = prepare_frame(
        &mut grow_live,
        vp(200.0, 120.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let col = grow_frame.node_at(&[0]).expect("Column");
    let sv_grow = grow_frame.node_at(&[0, 0]).expect("ScrollView");
    assert_eq!(col.validated_rect().unwrap().height, 200.0);
    assert_eq!(sv_grow.validated_rect().unwrap().height, 200.0);
    assert_eq!(sv_grow.scroll_height(), 0.0);
}

#[test]
fn scroll_view_range_includes_bottom_padding_and_nonzero_border_with_zero_padding_is_exact() {
    // Bottom padding contributes to scroll_height.
    let pad_src = r#"
    component App {
        view {
            ScrollView(width: 120, height: 100, padding: 12, gap: 0) {
                Button("A").height(60).shrink(0)
                Button("B").height(50).shrink(0)
            }
        }
    }
    "#;
    let mut pad_live = live(pad_src);
    let pad_frame = prepare_frame(
        &mut pad_live,
        vp(400.0, 400.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let pad_sv = pad_frame.node_at(&[0]).expect("ScrollView");
    // 12 (top) + 60 + 50 + 12 (bottom) - 100 = 34.
    assert_eq!(pad_sv.scroll_height(), 34.0);

    // Nonzero border + zero padding, exact fit: range is 0 and first/last children align with viewport.
    let exact_src = r#"
    component App {
        view {
            ScrollView(width: 120, height: 100, padding: 0, gap: 0).border(4, #ffffff) {
                Button("First").height(50).shrink(0)
                Button("Last").height(50).shrink(0)
            }
        }
    }
    "#;
    let mut exact_live = live(exact_src);
    let exact_frame = prepare_frame(
        &mut exact_live,
        vp(400.0, 400.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let exact_sv = exact_frame.node_at(&[0]).expect("ScrollView");
    let exact_sv_rect = exact_sv.validated_rect().unwrap();
    let exact_first = exact_frame
        .node_at(&[0, 0])
        .unwrap()
        .validated_rect()
        .unwrap();
    let exact_last = exact_frame
        .node_at(&[0, 1])
        .unwrap()
        .validated_rect()
        .unwrap();
    assert_eq!(exact_sv.scroll_height(), 0.0);
    assert_eq!(exact_first.y, exact_sv_rect.y);
    assert_eq!(
        exact_last.y + exact_last.height - exact_sv.scroll_height(),
        exact_sv_rect.y + exact_sv_rect.height
    );

    // Nonzero border + zero padding, overflow: range reveals last child flush with viewport bottom.
    let overflow_src = r#"
    component App {
        view {
            ScrollView(width: 120, height: 100, padding: 0, gap: 0).border(4, #ffffff) {
                Button("First").height(50).shrink(0)
                Button("Mid").height(50).shrink(0)
                Button("Last").height(50).shrink(0)
            }
        }
    }
    "#;
    let mut over_live = live(overflow_src);
    let over_frame = prepare_frame(
        &mut over_live,
        vp(400.0, 400.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let over_sv = over_frame.node_at(&[0]).expect("ScrollView");
    let over_sv_rect = over_sv.validated_rect().unwrap();
    let over_first = over_frame
        .node_at(&[0, 0])
        .unwrap()
        .validated_rect()
        .unwrap();
    let over_last = over_frame
        .node_at(&[0, 2])
        .unwrap()
        .validated_rect()
        .unwrap();
    assert_eq!(over_sv.scroll_height(), 50.0);
    assert_eq!(over_first.y, over_sv_rect.y);
    assert_eq!(
        over_last.y + over_last.height - over_sv.scroll_height(),
        over_sv_rect.y + over_sv_rect.height
    );
}

#[test]
fn scroll_view_clips_are_balanced_nested_and_wrap_bg_border_children_and_focus_ring() {
    let src = r#"
    component App {
        view {
            ScrollView(width: 240, height: 120, padding: 0, gap: 0).bg(#112233).border(2, #445566).radius(12) {
                Button("OuterTop").height(30).shrink(0)
                ScrollView(width: 180, height: 90, padding: 0, gap: 0).bg(#223344).radius(99).shrink(0) {
                    Button("InnerBtn").height(30).shrink(0)
                    TextInput("InnerIn").height(30).shrink(0)
                }
                Button("BelowViewport").height(50).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _dl0 = render_ok_at(&mut coord, vp(400.0, 400.0));

    // Clipped occurrences stay in the focus order: OuterTop, InnerBtn, InnerIn, BelowViewport.
    assert_eq!(coord.focus_order.len(), 4);

    // Tab twice to focus InnerBtn (inside nested ScrollView) and verify its focus ring is inside both clips.
    send_tab(&mut coord);
    send_tab(&mut coord);
    let dl = render_ok_at(&mut coord, vp(400.0, 400.0));

    // Verify clip balance, nesting depth, paint order, clamped inner radius (min(180,90)/2 = 45),
    // and that the accent focus ring is painted at clip depth 2 (inside both clips).
    let accent = Color::from_rgba8(ThemeValues::BUILTIN.accent.0);
    let mut depth = 0usize;
    let mut max_depth = 0usize;
    let mut push_radii = Vec::new();
    let mut ring_depth = None;
    let mut outer_bg_seen_before_first_push = false;
    let mut outer_border_seen_before_first_push = false;

    for cmd in dl.commands() {
        match cmd {
            PaintCommand::FillRoundedRect { color, .. }
                if push_radii.is_empty() && *color == Color::from_rgb8(0x11, 0x22, 0x33) =>
            {
                outer_bg_seen_before_first_push = true;
            }
            PaintCommand::StrokeRoundedRect { color, .. }
                if push_radii.is_empty() && *color == Color::from_rgb8(0x44, 0x55, 0x66) =>
            {
                outer_border_seen_before_first_push = true;
            }
            PaintCommand::StrokeRoundedRect {
                stroke_width,
                color,
                ..
            } if *stroke_width == 2.0 && *color == accent => {
                ring_depth = Some(depth);
            }
            PaintCommand::PushClip { radius, .. } => {
                push_radii.push(*radius);
                depth += 1;
                max_depth = max_depth.max(depth);
            }
            PaintCommand::PopClip => {
                assert!(depth > 0, "PopClip without matching PushClip");
                depth -= 1;
            }
            _ => {}
        }
    }
    assert_eq!(depth, 0, "unbalanced PushClip/PopClip");
    assert_eq!(max_depth, 2, "expected nested clip depth 2");
    assert_eq!(push_radii, vec![12.0, 45.0]);
    assert!(outer_bg_seen_before_first_push);
    assert!(outer_border_seen_before_first_push);
    assert_eq!(ring_depth, Some(2));

    // Tab twice more to focus BelowViewport (completely clipped out of sight): still focusable,
    // and its focus ring is emitted at clip depth 1 (inside outer ScrollView clip).
    send_tab(&mut coord);
    send_tab(&mut coord);
    let dl_clipped = render_ok_at(&mut coord, vp(400.0, 400.0));
    let mut d = 0usize;
    let mut clipped_ring_depth = None;
    for cmd in dl_clipped.commands() {
        match cmd {
            PaintCommand::PushClip { .. } => d += 1,
            PaintCommand::PopClip => d -= 1,
            PaintCommand::StrokeRoundedRect {
                stroke_width,
                color,
                ..
            } if *stroke_width == 2.0 && *color == accent => {
                clipped_ring_depth = Some(d);
            }
            _ => {}
        }
    }
    assert_eq!(d, 0);
    assert_eq!(clipped_ring_depth, Some(1));
}

#[test]
fn press_on_clipped_part_of_button_or_input_misses_while_visible_part_hits() {
    let src = r#"
    component App {
        state hits: int = 0
        view {
            ScrollView(width: 200, height: 100, padding: 0, gap: 0) {
                Button("Top").height(60).width(160).shrink(0)
                Button("PartlyClipped", on_click: { hits = hits + 1 }).height(80).width(160).shrink(0)
                Button("Below", on_click: { hits = hits + 100 }).height(40).width(160).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));

    let partly = coord.hit_buttons[1].rect;
    let below = coord.hit_buttons[2].rect;
    // Viewport starts at partly.y - 60 and ends at partly.y + 40 (height 100).
    let viewport_bottom = partly.y + 40.0;

    // Clipped bottom half of `PartlyClipped` (y = viewport_bottom + 10) misses hover and click.
    coord.on_cursor_moved(
        f64::from(partly.x + 10.0),
        f64::from(viewport_bottom + 10.0),
        1.0,
    );
    assert_eq!(coord.pointer_cursor(), PointerCursor::Default);
    click_at(&mut coord, partly.x + 10.0, viewport_bottom + 10.0);
    assert_eq!(field_int(&mut coord, "hits"), 0);

    // Button wholly below the viewport misses hover and click.
    coord.on_cursor_moved(f64::from(below.x + 10.0), f64::from(below.y + 10.0), 1.0);
    assert_eq!(coord.pointer_cursor(), PointerCursor::Default);
    click_at(&mut coord, below.x + 10.0, below.y + 10.0);
    assert_eq!(field_int(&mut coord, "hits"), 0);

    // Visible top half of `PartlyClipped` (y = viewport_bottom - 10) hovers and clicks.
    coord.on_cursor_moved(
        f64::from(partly.x + 10.0),
        f64::from(viewport_bottom - 10.0),
        1.0,
    );
    assert_eq!(coord.pointer_cursor(), PointerCursor::Pointer);
    click_at(&mut coord, partly.x + 10.0, viewport_bottom - 10.0);
    assert_eq!(field_int(&mut coord, "hits"), 1);

    // Same check on PreparedFrame: partly clipped hit_rect is intersected, below is None, ScrollView is None.
    let mut snap_live = live(src);
    let prepared = prepare_frame(
        &mut snap_live,
        vp(400.0, 400.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    let sv_node = prepared.node_at(&[0]).unwrap();
    let partly_node = prepared.node_at(&[0, 1]).unwrap();
    let below_node = prepared.node_at(&[0, 2]).unwrap();
    assert_eq!(sv_node.hit_rect().unwrap(), None);
    assert_eq!(
        partly_node.hit_rect().unwrap(),
        Some(Rect {
            x: partly.x,
            y: partly.y,
            width: partly.width,
            height: 40.0,
        })
    );
    assert_eq!(below_node.hit_rect().unwrap(), None);

    // Partly clipped TextInput: pressing clipped part does not focus (and clears focus),
    // pressing visible part focuses it, and pressing empty ScrollView background clears focus.
    let input_src = r#"
    component App {
        state draft: string = "hi"
        view {
            ScrollView(width: 240, height: 70, padding: 0, gap: 0) {
                Button("Top").height(50).width(100).shrink(0)
                TextInput(bind: draft).shrink(0)
            }
        }
    }
    "#;
    let mut input_coord = FrameCoordinator::new(live(input_src));
    let _ = render_ok_at(&mut input_coord, vp(400.0, 400.0));
    let top_rect = input_coord.hit_buttons[0].rect;
    let in_rect = input_coord.hit_buttons[1].rect;
    let in_vp_bottom = top_rect.y + 70.0;

    // Clipped bottom of input misses and does not focus.
    input_coord.on_cursor_moved(
        f64::from(in_rect.x + 10.0),
        f64::from(in_vp_bottom + 5.0),
        1.0,
    );
    assert_eq!(input_coord.pointer_cursor(), PointerCursor::Default);
    click_at(&mut input_coord, in_rect.x + 10.0, in_vp_bottom + 5.0);
    assert_eq!(input_coord.focus, None);

    // Visible top of input shows text cursor and focuses on press.
    input_coord.on_cursor_moved(
        f64::from(in_rect.x + 10.0),
        f64::from(in_vp_bottom - 5.0),
        1.0,
    );
    assert_eq!(input_coord.pointer_cursor(), PointerCursor::Text);
    click_at(&mut input_coord, in_rect.x + 10.0, in_vp_bottom - 5.0);
    assert_eq!(
        input_coord.focus.as_ref(),
        Some(&input_coord.focus_order[1].occurrence)
    );

    // Pressing empty space inside the ScrollView (right of Top button) clears focus.
    click_at(&mut input_coord, top_rect.x + 150.0, top_rect.y + 10.0);
    assert_eq!(input_coord.focus, None);
}

#[test]
fn button_entirely_inside_rounded_corner_cannot_be_hit_but_keeps_non_null_snapshot_hit_rect() {
    // 100x100 ScrollView with radius 40; a 10x10 button at top-left (0, 0) lies wholly outside
    // the quarter-circle centered at (40, 40) of radius 40 (distance from (10,10) is sqrt(1800) > 40).
    let src = r#"
    component App {
        state clicked: int = 0
        view {
            ScrollView(width: 100, height: 100, padding: 0, gap: 0).radius(40) {
                Button("C", on_click: { clicked = clicked + 1 }).width(10).height(10).padding_x(0).padding_y(0).shrink(0)
                Button("M", on_click: { clicked = clicked + 10 }).width(100).height(30).padding_x(0).padding_y(0).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok_at(&mut coord, vp(200.0, 200.0));

    let corner_rect = coord.hit_buttons[0].rect;
    assert_eq!((corner_rect.width, corner_rect.height), (10.0, 10.0));

    // Also test target_occurrence_at directly on a PreparedFrame.
    let mut snap_live = live(src);
    let prepared = prepare_frame(
        &mut snap_live,
        vp(200.0, 200.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");

    // Sample across the entire 10x10 button: every point must miss both hit_buttons and target_occurrence_at.
    for dx in [0.0_f32, 2.5, 5.0, 7.5, 9.5, 9.99] {
        for dy in [0.0_f32, 2.5, 5.0, 7.5, 9.5, 9.99] {
            let x = corner_rect.x + dx;
            let y = corner_rect.y + dy;
            coord.on_cursor_moved(f64::from(x), f64::from(y), 1.0);
            assert_eq!(
                coord.pointer_cursor(),
                PointerCursor::Default,
                "rounded corner should miss at ({dx}, {dy})"
            );
            assert!(
                prepared.target_occurrence_at(x, y, 0).is_none(),
                "target_occurrence_at should miss rounded corner at ({dx}, {dy})"
            );
        }
    }
    click_at(&mut coord, corner_rect.x + 5.0, corner_rect.y + 5.0);
    assert_eq!(field_int(&mut coord, "clicked"), 0);

    // Snapshot hit_rect is plain-rectangle intersection, so it remains non-null!
    let corner_node = prepared.node_at(&[0, 0]).unwrap();
    assert_eq!(corner_node.hit_rect().unwrap(), Some(corner_rect));

    // Middle button is inside the rounded viewport at its center and hits cleanly.
    let mid_rect = coord.hit_buttons[1].rect;
    let mid_x = mid_rect.x + 50.0;
    let mid_y = mid_rect.y + 15.0;
    assert!(prepared.target_occurrence_at(mid_x, mid_y, 0).is_some());
    click_at(&mut coord, mid_x, mid_y);
    assert_eq!(field_int(&mut coord, "clicked"), 10);
}

#[test]
fn rounded_hit_test_clamps_oversized_radius_and_applies_through_reload_target_occurrence_at() {
    // 100x60 ScrollView with radius 100 -> clamped to 30 (half of height 60).
    // Corner center at (x0 + 30, y0 + 30) with r = 30.
    // Point (x0 + 10, y0 + 10): dx = 20, dy = 20 -> 20^2 + 20^2 = 800 <= 900 -> INSIDE!
    // Point (x0 + 5, y0 + 5): dx = 25, dy = 25 -> 25^2 + 25^2 = 1250 > 900 -> OUTSIDE!
    let src = r#"
    component App {
        state n: int = 0
        view {
            ScrollView(width: 100, height: 60, padding: 0, gap: 0).radius(100) {
                Button("Fill", on_click: { n = n + 1 }).width(100).height(60).padding_x(0).padding_y(0).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok_at(&mut coord, vp(200.0, 200.0));
    let btn = coord.hit_buttons[0].rect;

    // Outside clamped r=30 arc: misses.
    coord.on_cursor_moved(f64::from(btn.x + 5.0), f64::from(btn.y + 5.0), 1.0);
    assert_eq!(coord.pointer_cursor(), PointerCursor::Default);

    // Reload while pointer is in cut-off corner -> target_occurrence_at must keep hover cleared.
    coord.accept_reload(ReloadUpdate::Ready(revision(src)));
    let _ = render_ok_at(&mut coord, vp(200.0, 200.0));
    assert_eq!(coord.pointer_cursor(), PointerCursor::Default);

    // Inside clamped r=30 arc: hits, and survives reload via target_occurrence_at.
    coord.on_cursor_moved(f64::from(btn.x + 10.0), f64::from(btn.y + 10.0), 1.0);
    assert_eq!(coord.pointer_cursor(), PointerCursor::Pointer);
    coord.accept_reload(ReloadUpdate::Ready(revision(src)));
    let _ = render_ok_at(&mut coord, vp(200.0, 200.0));
    assert_eq!(coord.pointer_cursor(), PointerCursor::Pointer);
}

#[test]
fn nested_scroll_view_hit_test_requires_inside_every_enclosing_viewport() {
    let src = r#"
    component App {
        state hits: int = 0
        view {
            ScrollView(width: 120, height: 80, padding: 0, gap: 0) {
                ScrollView(width: 120, height: 140, padding: 0, gap: 0).shrink(0) {
                    Button("Tall", on_click: { hits = hits + 1 }).width(120).height(140).padding_x(0).padding_y(0).shrink(0)
                }
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok_at(&mut coord, vp(300.0, 300.0));
    let btn = coord.hit_buttons[0].rect;

    // y = btn.y + 100 is inside the inner ScrollView (height 140) but outside the outer ScrollView (height 80).
    click_at(&mut coord, btn.x + 20.0, btn.y + 100.0);
    assert_eq!(field_int(&mut coord, "hits"), 0);

    // y = btn.y + 40 is inside both -> clicks.
    click_at(&mut coord, btn.x + 20.0, btn.y + 40.0);
    assert_eq!(field_int(&mut coord, "hits"), 1);
}

#[test]
fn ime_cursor_area_is_clipped_to_enclosing_scroll_view_viewports() {
    // ScrollView is 200x70 at y0.
    // Child 0: Button height 50 -> occupies [y0, y0 + 50).
    // Child 1: TextInput height 36 (default size 16 -> line_height 20, padding_y 8 -> content_rect y in [y0+58, y0+78)).
    //   The caret (line box) spans y in [y0 + 58, y0 + 78), which is PARTLY outside viewport [y0, y0 + 70)!
    //   Expected clipped IME cursor area: y = y0 + 58, height = 12 (ends at y0 + 70).
    // Child 2: TextInput below the viewport -> occupies [y0 + 86, y0 + 122) -> wholly outside -> None!
    let src = r#"
    component App {
        state a: string = ""
        state b: string = ""
        view {
            ScrollView(width: 200, height: 70, padding: 0, gap: 0) {
                Button("Spacer").height(50).shrink(0)
                TextInput(bind: a).shrink(0)
                TextInput(bind: b).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    let spacer_rect = coord.hit_buttons[0].rect;
    let input1_rect = coord.hit_buttons[1].rect;
    let viewport_bottom = spacer_rect.y + 70.0;

    // Focus child 1 (partly clipped TextInput) by pressing its visible top: a press never scrolls,
    // so offset stays 0 and the caret is clipped at viewport_bottom.
    click_at(&mut coord, input1_rect.x + 10.0, input1_rect.y + 5.0);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    let area = coord
        .ime_cursor_area()
        .expect("partly visible input keeps clipped cursor area");
    assert_eq!(area.x, input1_rect.x + 8.0);
    assert_eq!(area.width, 2.0);
    assert_eq!(area.y, input1_rect.y + 8.0);
    assert_eq!(area.y + area.height, viewport_bottom);
    assert_eq!(area.height, 12.0);

    // Focus child 2 via Tab (scrolls it into view), then wheel back to offset 0 so child 2 is
    // wholly below the viewport -> cursor area is None.
    send_tab(&mut coord);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    coord.on_cursor_moved(
        f64::from(spacer_rect.x + 10.0),
        f64::from(spacer_rect.y + 10.0),
        1.0,
    );
    assert!(coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: 10.0 }, 1.0));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.ime_cursor_area(), None);

    // Nested ScrollViews intersect IME cursor area with all enclosing viewports (as plain rects,
    // ignoring corner radius). Press inside the rounded outer viewport to focus without scrolling.
    let nested_src = r#"
    component App {
        state v: string = ""
        view {
            ScrollView(width: 240, height: 60, padding: 0, gap: 0).radius(30) {
                ScrollView(width: 240, height: 100, padding: 0, gap: 0).shrink(0) {
                    Button("Spacer").height(40).shrink(0)
                    TextInput(bind: v).shrink(0)
                }
            }
        }
    }
    "#;
    let mut nested = FrameCoordinator::new(live(nested_src));
    let _ = render_ok_at(&mut nested, vp(400.0, 400.0));
    let outer_top = nested.hit_buttons[0].rect.y;
    let nested_input = nested.hit_buttons[1].rect;
    click_at(&mut nested, nested_input.x + 40.0, outer_top + 45.0);
    let _ = render_ok_at(&mut nested, vp(400.0, 400.0));
    let nested_area = nested
        .ime_cursor_area()
        .expect("nested partly visible input keeps plain-rect clipped cursor area");
    // Input content y = outer_top + 40 + 8 = outer_top + 48; outer viewport ends at outer_top + 60.
    assert_eq!(nested_area.x, nested_input.x + 8.0);
    assert_eq!(nested_area.y, outer_top + 48.0);
    assert_eq!(nested_area.width, 2.0);
    assert_eq!(nested_area.height, 12.0);
}

#[test]
fn keyed_scroll_view_propagates_loop_keys_to_descendant_occurrences() {
    let src = r#"
    component App {
        state items: list<string> = ["alpha", "beta"]
        view {
            Column(gap: 0) {
                Button("Swap", on_click: { items = ["beta", "alpha"] })
                for item in items key item {
                    ScrollView(width: 120, height: 40, padding: 0, gap: 0) {
                        Button("{item}").height(30).shrink(0)
                    }
                }
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok_at(&mut coord, vp(300.0, 300.0));

    // Focus order: Swap (0), alpha (1), beta (2). Focus `alpha`.
    send_tab(&mut coord);
    send_tab(&mut coord);
    let _ = render_ok_at(&mut coord, vp(300.0, 300.0));
    let alpha_occ = coord.focus_order[1].occurrence.clone();
    assert_eq!(coord.focus.as_ref(), Some(&alpha_occ));

    // Click Swap (button press keeps focus). `alpha` moves to index 2 and stays focused.
    let swap_rect = coord.hit_buttons[0].rect;
    click_at(&mut coord, swap_rect.x + 5.0, swap_rect.y + 5.0);
    let _ = render_ok_at(&mut coord, vp(300.0, 300.0));
    assert_eq!(coord.focus_order[2].occurrence, alpha_occ);
    assert_eq!(coord.focus.as_ref(), Some(&alpha_occ));
    // ScrollView and its descendant Button share the same retained key allocation.
    match (
        &coord.scroll_views[1].occurrence.keys[0],
        &coord.focus_order[2].occurrence.keys[0],
    ) {
        (crate::live::LoopKey::String(sv_k), crate::live::LoopKey::String(btn_k)) => {
            assert!(sv_k.ptr_eq(btn_k));
        }
        _ => panic!("expected shared string loop key"),
    }

    // build_frame also succeeds with empty ScrollView without panic.
    let mut empty_live = live("component E { view { ScrollView {} } }");
    let (dl, hits) =
        build_frame(&mut empty_live, vp(200.0, 200.0), None, None, fake_measure).expect("frame");
    assert!(hits.is_empty());
    assert_eq!(dl.commands().len(), 2);
}

// --- WP6b interactive ScrollView tests ---

#[test]
fn wheel_stops_at_max_offset_including_bottom_padding_and_nonzero_border_reveals_ends() {
    // 1. Maximum offset equals scroll_height() including bottom padding:
    //    12 (top) + 60 + 50 + 12 (bottom) - 100 = 34.
    let pad_src = r#"
    component App {
        view {
            ScrollView(width: 120, height: 100, padding: 12, gap: 0) {
                Button("A").height(60).shrink(0)
                Button("B").height(50).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(pad_src));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views.len(), 1);
    assert_eq!(coord.scroll_views[0].range, 34.0);
    let sv_rect = coord.scroll_views[0].viewport.rect;
    let b_initial_y = coord.hit_buttons[1].rect.y;

    coord.on_cursor_moved(
        f64::from(sv_rect.x + 20.0),
        f64::from(sv_rect.y + 20.0),
        1.0,
    );
    assert!(coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -5.0 }, 1.0));
    assert_eq!(coord.scroll_views[0].offset, 34.0);
    // Already at max -> further downward scroll does nothing.
    assert!(!coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 1.0));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 34.0);
    assert_eq!(coord.hit_buttons[1].rect.y, b_initial_y - 34.0);
    // Bottom of B sits 12px above viewport bottom (bottom padding revealed).
    assert_eq!(
        coord.hit_buttons[1].rect.y + coord.hit_buttons[1].rect.height + 12.0,
        sv_rect.y + sv_rect.height
    );

    // 2. Nonzero border + zero padding, exact fit: range 0, both children fully revealed and clickable.
    let exact_src = r#"
    component App {
        state hits: int = 0
        view {
            ScrollView(width: 120, height: 100, padding: 0, gap: 0).border(4, #ffffff) {
                Button("First", on_click: { hits = hits + 1 }).width(120).height(50).shrink(0)
                Button("Last", on_click: { hits = hits + 10 }).width(120).height(50).shrink(0)
            }
        }
    }
    "#;
    let mut exact = FrameCoordinator::new(live(exact_src));
    let _ = render_ok_at(&mut exact, vp(400.0, 400.0));
    let exact_vp = exact.scroll_views[0].viewport.rect;
    assert_eq!(exact.scroll_views[0].range, 0.0);
    assert_eq!(exact.hit_buttons[0].rect.y, exact_vp.y);
    assert_eq!(
        exact.hit_buttons[1].rect.y + exact.hit_buttons[1].rect.height,
        exact_vp.y + exact_vp.height
    );
    exact.on_cursor_moved(
        f64::from(exact_vp.x + 20.0),
        f64::from(exact_vp.y + 20.0),
        1.0,
    );
    assert!(!exact.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 1.0));
    click_at(&mut exact, exact_vp.x + 20.0, exact_vp.y + 1.0);
    click_at(&mut exact, exact_vp.x + 20.0, exact_vp.y + 99.0);
    assert_eq!(field_int(&mut exact, "hits"), 11);

    // 3. Nonzero border + zero padding, overflow: wheel reveals last flush with bottom, then back to first.
    let overflow_src = r#"
    component App {
        state hits: int = 0
        view {
            ScrollView(width: 120, height: 100, padding: 0, gap: 0).border(4, #ffffff) {
                Button("First", on_click: { hits = hits + 1 }).width(120).height(50).shrink(0)
                Button("Mid").width(120).height(50).shrink(0)
                Button("Last", on_click: { hits = hits + 10 }).width(120).height(50).shrink(0)
            }
        }
    }
    "#;
    let mut over = FrameCoordinator::new(live(overflow_src));
    let _ = render_ok_at(&mut over, vp(400.0, 400.0));
    let over_vp = over.scroll_views[0].viewport.rect;
    assert_eq!(over.scroll_views[0].range, 50.0);
    assert_eq!(over.hit_buttons[0].rect.y, over_vp.y);

    // Scroll to bottom: Last is flush with viewport bottom and clickable at its bottom edge.
    over.on_cursor_moved(
        f64::from(over_vp.x + 20.0),
        f64::from(over_vp.y + 50.0),
        1.0,
    );
    assert!(over.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -5.0 }, 1.0));
    let _ = render_ok_at(&mut over, vp(400.0, 400.0));
    assert_eq!(over.scroll_views[0].offset, 50.0);
    assert_eq!(
        over.hit_buttons[2].rect.y + over.hit_buttons[2].rect.height,
        over_vp.y + over_vp.height
    );
    click_at(&mut over, over_vp.x + 20.0, over_vp.y + 99.0);
    assert_eq!(field_int(&mut over, "hits"), 10);

    // Scroll back to top: First is flush with viewport top and clickable at its top edge.
    over.on_cursor_moved(
        f64::from(over_vp.x + 20.0),
        f64::from(over_vp.y + 50.0),
        1.0,
    );
    assert!(over.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: 5.0 }, 1.0));
    let _ = render_ok_at(&mut over, vp(400.0, 400.0));
    assert_eq!(over.scroll_views[0].offset, 0.0);
    assert_eq!(over.hit_buttons[0].rect.y, over_vp.y);
    click_at(&mut over, over_vp.x + 20.0, over_vp.y + 1.0);
    assert_eq!(field_int(&mut over, "hits"), 11);
}

#[test]
fn offset_reclamps_when_content_shrinks_and_is_forgotten_when_occurrence_disappears() {
    let src = r#"
    component App {
        state show: bool = true
        state count: int = 5
        view {
            Column(gap: 0) {
                Button("Shrink", on_click: { count = 3 })
                Button("Hide", on_click: { show = false })
                Button("Show", on_click: { show = true })
                if show {
                    ScrollView(width: 160, height: 100, padding: 0, gap: 0) {
                        Button("Item1").height(50).shrink(0)
                        Button("Item2").height(50).shrink(0)
                        Button("Item3").height(50).shrink(0)
                        if count > 3 {
                            Button("Item4").height(50).shrink(0)
                            Button("Item5").height(50).shrink(0)
                        }
                    }
                }
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].range, 150.0);
    let sv_vp = coord.scroll_views[0].viewport.rect;

    // Scroll down to 120.
    coord.on_cursor_moved(f64::from(sv_vp.x + 10.0), f64::from(sv_vp.y + 10.0), 1.0);
    assert!(coord.on_mouse_wheel(WheelDelta::Pixels { x: 0.0, y: -120.0 }, 1.0));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 120.0);

    // Shrink content from 250px to 150px (range becomes 50px): offset re-clamps to 50.
    let shrink_btn = coord.hit_buttons[0].rect;
    click_at(&mut coord, shrink_btn.x + 5.0, shrink_btn.y + 5.0);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].range, 50.0);
    assert_eq!(coord.scroll_views[0].offset, 50.0);

    // Hide the ScrollView with `if`: offset is forgotten on commit.
    let hide_btn = coord.hit_buttons[1].rect;
    click_at(&mut coord, hide_btn.x + 5.0, hide_btn.y + 5.0);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert!(coord.scroll_views.is_empty());
    assert!(coord.scroll_offsets.is_empty());

    // Show it again: starts fresh at offset 0.
    let show_btn = coord.hit_buttons[2].rect;
    click_at(&mut coord, show_btn.x + 5.0, show_btn.y + 5.0);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views.len(), 1);
    assert_eq!(coord.scroll_views[0].offset, 0.0);
}

#[test]
fn fractional_pixel_delta_moves_painting_hit_rects_and_focus_rects_by_rounded_amount() {
    let src = r#"
    component App {
        view {
            ScrollView(width: 200, height: 100, padding: 0, gap: 0) {
                Button("One").width(120).height(60).shrink(0)
                Button("Two").width(120).height(60).shrink(0)
                Button("Three").width(120).height(60).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let dl0 = render_ok_at(&mut coord, vp(400.0, 400.0));
    let sv_vp = coord.scroll_views[0].viewport.rect;
    let hit0_y = coord.hit_buttons[0].rect.y;
    let focus0_y = coord.focus_order[0].rect.y;
    let text0_y = draw_text_rect_for(&dl0, "One").y;

    // Fractional pixel delta: -10.4 -> stored offset is 10.4, rounded paint shift is 10.0.
    coord.on_cursor_moved(f64::from(sv_vp.x + 10.0), f64::from(sv_vp.y + 10.0), 1.0);
    assert!(coord.on_mouse_wheel(WheelDelta::Pixels { x: 0.0, y: -10.4 }, 1.0));
    let dl1 = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert!((coord.scroll_views[0].offset - 10.4).abs() < 1e-4);
    assert_eq!(coord.hit_buttons[0].rect.y, hit0_y - 10.0);
    assert_eq!(coord.focus_order[0].rect.y, focus0_y - 10.0);
    assert_eq!(draw_text_rect_for(&dl1, "One").y, text0_y - 10.0);

    // Additional -0.2 -> stored offset is 10.6, rounded paint shift is 11.0.
    assert!(coord.on_mouse_wheel(WheelDelta::Pixels { x: 0.0, y: -0.2 }, 1.0));
    let dl2 = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert!((coord.scroll_views[0].offset - 10.6).abs() < 1e-4);
    assert_eq!(coord.hit_buttons[0].rect.y, hit0_y - 11.0);
    assert_eq!(coord.focus_order[0].rect.y, focus0_y - 11.0);
    assert_eq!(draw_text_rect_for(&dl2, "One").y, text0_y - 11.0);

    // Snapshot/PreparedFrame stays at layout position (offset 0).
    let prepared = prepare_frame(
        &mut coord.component,
        vp(400.0, 400.0),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare");
    assert_eq!(
        prepared
            .node_at(&[0, 0])
            .unwrap()
            .validated_rect()
            .unwrap()
            .y,
        hit0_y
    );
    coord.component.abandon_preparation();
}

#[test]
fn non_finite_scroll_range_fails_frame_preparation() {
    let src = r#"
    component App {
        view {
            ScrollView(width: 200, height: 100, padding: 0, gap: 0) {
                Button("A").height(150).shrink(0)
            }
        }
    }
    "#;
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
        let mut comp = live(src);
        let mut prepared = prepare_frame(
            &mut comp,
            vp(400.0, 400.0),
            DEFAULT_MAX_FRAME_TEXT_BYTES,
            fake_measure,
        )
        .expect("prepare");
        prepared.set_root_scroll_height_for_test(0, bad);
        let empty = ScrollOffsetMap::new();
        let err = prepared
            .paint(0, None, None, None, None, &empty, None, &mut FakeTextQuery)
            .err()
            .expect("non-finite or negative scroll_height must fail paint");
        assert!(err.contains("scroll range"));
        comp.abandon_preparation();
    }
}

#[test]
fn wheel_units_direction_clamping_ignored_axes_pointer_bounds_and_dpi_suspension() {
    let src = r#"
    component App {
        view {
            ScrollView(width: 200, height: 100, padding: 0, gap: 0) {
                Button("A").width(120).height(100).shrink(0)
                Button("B").width(120).height(100).shrink(0)
                Button("C").width(120).height(100).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    // Initial frame at scale factor 2.0 (logical viewport 400x400).
    let (_, errs, _) =
        render_with_status_at(&mut coord, vp(400.0, 400.0), 2.0, FrameStatus::Rendered);
    assert!(errs.is_empty());
    let sv_vp = coord.scroll_views[0].viewport.rect;
    assert_eq!(coord.scroll_views[0].range, 200.0);

    // No pointer position yet -> wheel does nothing.
    assert!(!coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 2.0));
    assert_eq!(coord.scroll_views[0].offset, 0.0);

    // Pointer outside viewport -> wheel does nothing.
    coord.on_cursor_moved(0.0, 0.0, 2.0);
    assert!(!coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 2.0));
    assert_eq!(coord.scroll_views[0].offset, 0.0);

    // Move pointer inside viewport (physical coords at 2x scale).
    let px = f64::from(sv_vp.x + 20.0) * 2.0;
    let py = f64::from(sv_vp.y + 20.0) * 2.0;
    coord.on_cursor_moved(px, py, 2.0);

    // x-only, zero y, and non-finite y all do nothing.
    for noop in [
        WheelDelta::Lines { x: 5.0, y: 0.0 },
        WheelDelta::Lines {
            x: 0.0,
            y: f32::NAN,
        },
        WheelDelta::Lines {
            x: 0.0,
            y: f32::INFINITY,
        },
        WheelDelta::Lines {
            x: 0.0,
            y: f32::NEG_INFINITY,
        },
        WheelDelta::Pixels { x: 50.0, y: 0.0 },
        WheelDelta::Pixels {
            x: 0.0,
            y: f64::NAN,
        },
        WheelDelta::Pixels {
            x: 0.0,
            y: f64::INFINITY,
        },
        WheelDelta::Pixels {
            x: 0.0,
            y: f64::NEG_INFINITY,
        },
    ] {
        assert!(!coord.on_mouse_wheel(noop, 2.0));
        assert_eq!(coord.scroll_views[0].offset, 0.0);
    }

    // Lines: -1.0 -> +48 logical px (x is ignored even if nonzero or NaN).
    assert!(coord.on_mouse_wheel(
        WheelDelta::Lines {
            x: f32::NAN,
            y: -1.0
        },
        2.0
    ));
    assert_eq!(coord.scroll_views[0].offset, 48.0);

    // Pixels at scale 2.0: -40 physical px -> +20 logical px -> 68.0.
    assert!(coord.on_mouse_wheel(WheelDelta::Pixels { x: 99.0, y: -40.0 }, 2.0));
    assert_eq!(coord.scroll_views[0].offset, 68.0);

    // Positive y lowers offset: +0.5 lines -> -24 logical px -> 44.0.
    assert!(coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: 0.5 }, 2.0));
    assert_eq!(coord.scroll_views[0].offset, 44.0);

    // Clamping at 0 and at range.
    assert!(coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: 10.0 }, 2.0));
    assert_eq!(coord.scroll_views[0].offset, 0.0);
    assert!(!coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: 1.0 }, 2.0));
    assert!(coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -10.0 }, 2.0));
    assert_eq!(coord.scroll_views[0].offset, 200.0);
    assert!(!coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 2.0));

    // Pointer leaves window -> wheel does nothing.
    coord.clear_pointer();
    assert!(!coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: 1.0 }, 2.0));
    assert_eq!(coord.scroll_views[0].offset, 200.0);

    // Move pointer back in, then suspend for DPI change (2.0 -> 1.0): wheel does nothing.
    coord.on_cursor_moved(px, py, 2.0);
    let _ = coord.on_scale_factor_changed(1.0);
    assert!(coord.is_scale_factor_pending());
    assert!(!coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: 1.0 }, 1.0));
    assert_eq!(coord.scroll_views[0].offset, 200.0);

    // Commit frame at scale 1.0 -> wheel works again using scale 1.0.
    let (_, errs, _) =
        render_with_status_at(&mut coord, vp(400.0, 400.0), 1.0, FrameStatus::Rendered);
    assert!(errs.is_empty());
    assert!(!coord.is_scale_factor_pending());
    coord.on_cursor_moved(f64::from(sv_vp.x + 20.0), f64::from(sv_vp.y + 20.0), 1.0);
    assert!(coord.on_mouse_wheel(WheelDelta::Pixels { x: 0.0, y: 30.0 }, 1.0));
    assert_eq!(coord.scroll_views[0].offset, 170.0);
}

#[test]
fn wheel_targets_topmost_view_drops_excess_delta_and_chains_only_to_enclosing_views() {
    // Nested: Outer (range 120) contains Inner (range 60).
    let nested_src = r#"
    component App {
        view {
            ScrollView(width: 220, height: 100, padding: 0, gap: 0) {
                ScrollView(width: 200, height: 80, padding: 0, gap: 0).shrink(0) {
                    Button("I1").height(70).shrink(0)
                    Button("I2").height(70).shrink(0)
                }
                Button("O1").height(140).shrink(0)
            }
        }
    }
    "#;
    let mut nested = FrameCoordinator::new(live(nested_src));
    let _ = render_ok_at(&mut nested, vp(400.0, 400.0));
    assert_eq!(nested.scroll_views.len(), 2);
    assert_eq!(nested.scroll_views[0].range, 120.0); // Outer
    assert_eq!(nested.scroll_views[1].range, 60.0); // Inner
    assert_eq!(nested.scroll_views[1].parent, Some(0));

    let inner_vp = nested.scroll_views[1].viewport.rect;
    nested.on_cursor_moved(
        f64::from(inner_vp.x + 10.0),
        f64::from(inner_vp.y + 10.0),
        1.0,
    );

    // 1. Inner moves from 0 -> 48; Outer stays at 0.
    assert!(nested.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 1.0));
    assert_eq!(nested.scroll_views[1].offset, 48.0);
    assert_eq!(nested.scroll_views[0].offset, 0.0);

    // 2. Inner has only 12px left (48 -> 60): Inner takes the WHOLE 48px event and drops 36px!
    //    Outer MUST stay at 0.
    assert!(nested.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 1.0));
    assert_eq!(nested.scroll_views[1].offset, 60.0);
    assert_eq!(nested.scroll_views[0].offset, 0.0);

    // 3. Now Inner is at its limit (60) and cannot move further down: event passes to Outer (0 -> 48).
    assert!(nested.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 1.0));
    assert_eq!(nested.scroll_views[1].offset, 60.0);
    assert_eq!(nested.scroll_views[0].offset, 48.0);

    // 4. Scrolling up starts at Inner again (60 -> 12), leaving Outer at 48.
    assert!(nested.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: 1.0 }, 1.0));
    assert_eq!(nested.scroll_views[1].offset, 12.0);
    assert_eq!(nested.scroll_views[0].offset, 48.0);

    // 5. Rounded viewport corners and enclosing viewport clipping on wheel targeting:
    //    Outer (200x100, range 100) encloses Inner (100x100, radius 40, range 100).
    //    Pointer at Inner's cut-off top-left corner (x+2, y+2) is outside Inner's rounded viewport
    //    but inside Outer's viewport -> scrolls Outer, NOT Inner!
    let rounded_nested_src = r#"
    component App {
        view {
            ScrollView(width: 200, height: 100, padding: 0, gap: 0) {
                ScrollView(width: 100, height: 100, padding: 0, gap: 0).radius(40).shrink(0) {
                    Button("IA").height(100).shrink(0)
                    Button("IB").height(100).shrink(0)
                }
                Button("OB").height(100).shrink(0)
            }
        }
    }
    "#;
    let mut rn = FrameCoordinator::new(live(rounded_nested_src));
    let _ = render_ok_at(&mut rn, vp(400.0, 400.0));
    let rn_inner_vp = rn.scroll_views[1].viewport.rect;
    rn.on_cursor_moved(
        f64::from(rn_inner_vp.x + 2.0),
        f64::from(rn_inner_vp.y + 2.0),
        1.0,
    );
    assert!(rn.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 1.0));
    assert_eq!(rn.scroll_views[1].offset, 0.0);
    assert_eq!(rn.scroll_views[0].offset, 48.0);
}

#[test]
fn wheel_on_overlapping_siblings_never_falls_through_to_rear_sibling() {
    // Two overlapping sibling ScrollViews (rear overflows an unconstrained 40px Column into
    // the front sibling's y range):
    // Case A: no enclosing scroll view -> front at limit, rear movable -> rear stays 0, returns false.
    let no_outer_src = r#"
    component App {
        view {
            Column(width: 200, height: 100, gap: 0) {
                Column(width: 200, height: 40, gap: 0).shrink(0) {
                    ScrollView(width: 200, height: 100, padding: 0, gap: 0).shrink(0) {
                        Button("Rear1").height(80).shrink(0)
                        Button("Rear2").height(80).shrink(0)
                    }
                }
                ScrollView(width: 200, height: 60, padding: 0, gap: 0).shrink(0) {
                    Button("Front1").height(50).shrink(0)
                    Button("Front2").height(50).shrink(0)
                }
            }
        }
    }
    "#;
    let mut no_outer = FrameCoordinator::new(live(no_outer_src));
    let _ = render_ok_at(&mut no_outer, vp(400.0, 400.0));
    assert_eq!(no_outer.scroll_views.len(), 2);
    let rear_vp = no_outer.scroll_views[0].viewport.rect;
    let front_vp = no_outer.scroll_views[1].viewport.rect;
    assert_eq!(no_outer.scroll_views[0].parent, None);
    assert_eq!(no_outer.scroll_views[1].parent, None);
    // Verify genuine overlap between rear and front viewports.
    let overlap_y = front_vp.y + 10.0;
    let overlap_x = front_vp.x + 20.0;
    assert!(rear_vp.contains(overlap_x, overlap_y));
    assert!(front_vp.contains(overlap_x, overlap_y));

    no_outer.on_cursor_moved(f64::from(overlap_x), f64::from(overlap_y), 1.0);
    // Scroll front to its max (40).
    assert!(no_outer.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -2.0 }, 1.0));
    assert_eq!(no_outer.scroll_views[1].offset, 40.0);
    assert_eq!(no_outer.scroll_views[0].offset, 0.0);

    // Front is now at its limit while rear is movable (0 < 60): wheel MUST do nothing, rear stays 0.
    assert!(!no_outer.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 1.0));
    assert_eq!(no_outer.scroll_views[1].offset, 40.0);
    assert_eq!(no_outer.scroll_views[0].offset, 0.0);

    // Case B: with an enclosing scroll view that CAN scroll -> skips rear sibling and scrolls outer!
    let with_outer_src = r#"
    component App {
        view {
            ScrollView(width: 200, height: 100, padding: 0, gap: 0) {
                Column(width: 200, height: 40, gap: 0).shrink(0) {
                    ScrollView(width: 200, height: 100, padding: 0, gap: 0).shrink(0) {
                        Button("Rear1").height(80).shrink(0)
                        Button("Rear2").height(80).shrink(0)
                    }
                }
                ScrollView(width: 200, height: 60, padding: 0, gap: 0).shrink(0) {
                    Button("Front1").height(50).shrink(0)
                    Button("Front2").height(50).shrink(0)
                }
                Button("Tail").height(100).shrink(0)
            }
        }
    }
    "#;
    let mut with_outer = FrameCoordinator::new(live(with_outer_src));
    let _ = render_ok_at(&mut with_outer, vp(400.0, 400.0));
    assert_eq!(with_outer.scroll_views.len(), 3);
    assert_eq!(with_outer.scroll_views[0].parent, None); // Outer
    assert_eq!(with_outer.scroll_views[1].parent, Some(0)); // Rear sibling
    assert_eq!(with_outer.scroll_views[2].parent, Some(0)); // Front sibling

    let outer_vp = with_outer.scroll_views[0].viewport.rect;
    let rear2_vp = with_outer.scroll_views[1].viewport.rect;
    let front2_vp = with_outer.scroll_views[2].viewport.rect;
    let ox = front2_vp.x + 20.0;
    let oy = front2_vp.y + 10.0;
    assert!(outer_vp.contains(ox, oy));
    assert!(rear2_vp.contains(ox, oy));
    assert!(front2_vp.contains(ox, oy));

    with_outer.on_cursor_moved(f64::from(ox), f64::from(oy), 1.0);
    // Scroll front to its max (40).
    assert!(with_outer.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -2.0 }, 1.0));
    assert_eq!(with_outer.scroll_views[2].offset, 40.0);
    assert_eq!(with_outer.scroll_views[1].offset, 0.0);
    assert_eq!(with_outer.scroll_views[0].offset, 0.0);

    // Front is at limit -> chains to Outer (0 -> 48), while Rear sibling stays fixed at 0!
    assert!(with_outer.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 1.0));
    assert_eq!(with_outer.scroll_views[2].offset, 40.0);
    assert_eq!(with_outer.scroll_views[1].offset, 0.0);
    assert_eq!(with_outer.scroll_views[0].offset, 48.0);
}

#[test]
fn scroll_recomputes_hover_on_next_frame_blocks_offscreen_hits_and_hits_moved_targets() {
    let src = r#"
    component App {
        state clicked: int = 0
        state draft: string = "abcdef"
        view {
            ScrollView(width: 200, height: 100, padding: 0, gap: 0) {
                Button("B1", on_click: { clicked = clicked + 1 }).width(160).height(50).shrink(0)
                Button("B2", on_click: { clicked = clicked + 10 }).width(160).height(50).shrink(0)
                Button("B3", on_click: { clicked = clicked + 100 }).width(160).height(50).shrink(0)
                TextInput(bind: draft).width(160).height(50).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    let sv_vp = coord.scroll_views[0].viewport.rect;
    let b1_occ = coord.focus_order[0].occurrence.clone();
    let b3_occ = coord.focus_order[2].occurrence.clone();
    let ti_occ = coord.focus_order[3].occurrence.clone();

    // Hover B1 at (sv_vp.x + 20, sv_vp.y + 25).
    coord.on_cursor_moved(f64::from(sv_vp.x + 20.0), f64::from(sv_vp.y + 25.0), 1.0);
    assert_eq!(coord.pointer.hovered_button.as_ref(), Some(&b1_occ));
    assert_eq!(coord.pointer_cursor(), PointerCursor::Pointer);

    // Wheel down by 100px: B1 scrolls completely above viewport, B3 moves into [0, 50), TextInput into [50, 100).
    assert!(coord.on_mouse_wheel(WheelDelta::Pixels { x: 0.0, y: -100.0 }, 1.0));
    // Hit map and hover stay unchanged until the next frame commits!
    assert_eq!(coord.pointer.hovered_button.as_ref(), Some(&b1_occ));

    // Next submitted frame commits moved hit rects and recomputes hover from last pointer position -> B3!
    let (_, errs, outcome) =
        render_with_status_at(&mut coord, vp(400.0, 400.0), 1.0, FrameStatus::Rendered);
    assert!(errs.is_empty());
    assert_eq!(outcome, RenderStepOutcome::Continue { needs_redraw: true });
    assert_eq!(coord.pointer.hovered_button.as_ref(), Some(&b3_occ));

    // Clicking at (sv_vp.x + 20, sv_vp.y + 25) hits moved B3 (NOT B1)!
    click_at(&mut coord, sv_vp.x + 20.0, sv_vp.y + 25.0);
    assert_eq!(field_int(&mut coord, "clicked"), 100);

    // B1 is scrolled wholly above the viewport (y = sv_vp.y - 100..sv_vp.y - 50): cannot be hit!
    let b1_moved = coord.hit_buttons[0].rect;
    assert_eq!(b1_moved.y, sv_vp.y - 100.0);
    coord.on_cursor_moved(
        f64::from(b1_moved.x + 10.0),
        f64::from(b1_moved.y + 20.0),
        1.0,
    );
    assert_eq!(coord.pointer_cursor(), PointerCursor::Default);
    click_at(&mut coord, b1_moved.x + 10.0, b1_moved.y + 20.0);
    assert_eq!(field_int(&mut coord, "clicked"), 100);

    // Pressing moved TextInput at (sv_vp.x + 8 + 24, sv_vp.y + 75) focuses it and places caret!
    // Default font size 16 -> char width 8px in FakeTextQuery -> x=24 -> caret at scalar 3 ("abc|def").
    coord.on_cursor_moved(f64::from(sv_vp.x + 32.0), f64::from(sv_vp.y + 75.0), 1.0);
    assert_eq!(coord.pointer_cursor(), PointerCursor::Text);
    let mut errs = RuntimeErrorBuffer::new();
    coord.on_mouse_pressed_at_scale(1.0, &mut FakeTextQuery, &mut errs);
    assert!(errs.into_vec().is_empty());
    assert_eq!(coord.focus.as_ref(), Some(&ti_occ));
    assert_eq!(coord.edit_state.as_ref().map(|e| e.caret), Some(3));
}

#[test]
fn tab_scrolls_into_view_below_above_taller_than_viewport_and_leaves_room_for_ring() {
    // Viewport height 100. Children (all padding 0, gap 0):
    // 0: B0  y=0..30   (grown -4..34)
    // 1: B1  y=30..70  (grown 26..74)
    // 2: B2  y=70..100 (grown 66..104 -> bottom ring overflows by 4px!)
    // 3: B3  y=100..130 (grown 96..134 -> below viewport!)
    // 4: Tall y=130..270 (height 140, grown 126..274 -> taller than viewport 100!)
    // 5: B5  y=270..300 (grown 266..304)
    // Total content 300 -> range 200.
    let src = r#"
    component App {
        view {
            ScrollView(width: 200, height: 100, padding: 0, gap: 0) {
                Button("B0").height(30).shrink(0)
                Button("B1").height(40).shrink(0)
                Button("B2").height(30).shrink(0)
                Button("B3").height(30).shrink(0)
                Button("Tall").height(140).shrink(0)
                Button("B5").height(30).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    let sv_vp = coord.scroll_views[0].viewport.rect;
    assert_eq!(coord.scroll_views[0].range, 200.0);

    // Tab 1 -> B0 (-4..34): clamped to 0.
    send_tab(&mut coord);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 0.0);

    // Tab 2 -> B1 (26..74): already inside [0, 100] -> stays 0.
    send_tab(&mut coord);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 0.0);

    // Tab 3 -> B2 (border box 70..100, grown 66..104): scrolls by 4px for the bottom focus ring!
    send_tab(&mut coord);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 4.0);
    assert_eq!(coord.focus_order[2].rect.y + 30.0, sv_vp.y + 96.0);

    // Tab 4 -> B3 (below viewport, grown 96..134): scrolls to 134 - 100 = 34.
    send_tab(&mut coord);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 34.0);

    // Tab 5 -> Tall (grown 126..274, height 148 > viewport 100): aligns grown top with viewport top -> 126!
    send_tab(&mut coord);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 126.0);
    assert_eq!(coord.focus_order[4].rect.y, sv_vp.y + 4.0);

    // Tab 6 -> B5 (grown 266..304): wants 204, clamped to range 200!
    send_tab(&mut coord);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 200.0);

    // Shift+Tab back up to B3 (box above, grown 96..134): scrolls up to 96 (4px room above B3 for ring)!
    send_shift_tab(&mut coord); // Tall
    send_shift_tab(&mut coord); // B3 (replaces Tall request before frame!)
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 96.0);
    assert_eq!(coord.focus_order[3].rect.y, sv_vp.y + 4.0);

    // Shift+Tab to B0 (box above, grown -4..34): clamped to 0.
    send_shift_tab(&mut coord); // B2
    send_shift_tab(&mut coord); // B1
    send_shift_tab(&mut coord); // B0
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 0.0);
}

#[test]
fn tab_scrolls_nested_views_innermost_outward_and_ignores_rounded_corners_for_reveal() {
    // 1. Nested ScrollViews:
    //    Outer: height 100, contains Spacer (height 120) + Inner (height 80, y=120..200).
    //    Inner contains I0 (height 100, y=120..220), I1 (height 40, y=220..260), I2 (height 60, y=260..320).
    //    Ranges: Outer = 100, Inner = 120.
    //    Focusing I1 (grown 216..264):
    //      Inner (vp 120..200): box_top=96, box_bot=144 -> offset = 144 - 80 = 64.
    //      Outer (vp 0..100, inner_shift=64): box_top = 216 - 64 = 152, box_bot = 264 - 64 = 200 -> offset = 100.
    //    Result on screen: I1 border box at y = outer_vp.y + 220 - (100 + 64) = outer_vp.y + 56, bottom at +96!
    let nested_src = r#"
    component App {
        view {
            ScrollView(width: 220, height: 100, padding: 0, gap: 0) {
                Button("Spacer").height(120).shrink(0)
                ScrollView(width: 200, height: 80, padding: 0, gap: 0).shrink(0) {
                    Button("I0").height(100).shrink(0)
                    Button("I1").height(40).shrink(0)
                    Button("I2").height(60).shrink(0)
                }
            }
        }
    }
    "#;
    let mut nested = FrameCoordinator::new(live(nested_src));
    let _ = render_ok_at(&mut nested, vp(400.0, 400.0));
    let outer_vp = nested.scroll_views[0].viewport.rect;

    // Focus I1: Spacer (0) -> I0 (1) -> I1 (2).
    send_tab(&mut nested);
    send_tab(&mut nested);
    send_tab(&mut nested);
    let _ = render_ok_at(&mut nested, vp(400.0, 400.0));
    assert_eq!(nested.scroll_views[1].offset, 64.0);
    assert_eq!(nested.scroll_views[0].offset, 100.0);
    assert_eq!(nested.focus_order[2].rect.y, outer_vp.y + 56.0);
    assert_eq!(nested.focus_order[2].rect.y + 40.0, outer_vp.y + 96.0);

    // 2. Full-width button in a rounded viewport reaches its vertical position, while painting and
    //    hits still follow the rounded clip.
    let rounded_src = r#"
    component App {
        state hits: int = 0
        view {
            ScrollView(width: 100, height: 100, padding: 0, gap: 0).radius(40) {
                Button("Top").width(100).height(100).padding_x(0).padding_y(0).shrink(0)
                Button("Full", on_click: { hits = hits + 1 }).width(100).height(40).padding_x(0).padding_y(0).shrink(0)
                Button("Bottom").width(100).height(60).padding_x(0).padding_y(0).shrink(0)
            }
        }
    }
    "#;
    let mut rounded = FrameCoordinator::new(live(rounded_src));
    let _ = render_ok_at(&mut rounded, vp(300.0, 300.0));
    let r_vp = rounded.scroll_views[0].viewport.rect;

    // Tab to Full (y=100..140, grown 96..144) -> scrolls to 44 (so Full sits at r_vp.y + 56..r_vp.y + 96).
    send_tab(&mut rounded);
    send_tab(&mut rounded);
    let dl = render_ok_at(&mut rounded, vp(300.0, 300.0));
    assert_eq!(rounded.scroll_views[0].offset, 44.0);
    let full_rect = rounded.focus_order[1].rect;
    assert_eq!(full_rect.y, r_vp.y + 56.0);
    assert_eq!(full_rect.width, 100.0);

    // Display list still emits PushClip with radius 40 around the scrolled content.
    assert!(dl.commands().iter().any(|cmd| matches!(
        cmd,
        PaintCommand::PushClip { rect, radius } if *rect == r_vp && *radius == 40.0
    )));

    // Corner of Full at (r_vp.x + 2, r_vp.y + 94) is inside full_rect but outside radius-40 bottom-left arc -> misses!
    // Center of bottom-left arc is (r_vp.x + 40, r_vp.y + 60); dx=38, dy=34 -> 38^2 + 34^2 = 2600 > 1600.
    click_at(&mut rounded, r_vp.x + 2.0, r_vp.y + 94.0);
    assert_eq!(field_int(&mut rounded, "hits"), 0);

    // Center of Full at (r_vp.x + 50, r_vp.y + 76) is inside the rounded viewport -> hits!
    click_at(&mut rounded, r_vp.x + 50.0, r_vp.y + 76.0);
    assert_eq!(field_int(&mut rounded, "hits"), 1);
}

#[test]
fn scroll_into_view_survives_abandoned_frame_cancels_on_press_or_escape_and_press_never_scrolls() {
    let src = r#"
    component App {
        state a: string = ""
        state b: string = ""
        view {
            ScrollView(width: 200, height: 70, padding: 0, gap: 0) {
                Button("Top").height(50).width(160).shrink(0)
                TextInput(bind: a).shrink(0)
                TextInput(bind: b).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    let sv_vp = coord.scroll_views[0].viewport.rect;
    let ti_a_rect = coord.hit_buttons[1].rect;

    // 1. A press on a partly-clipped TextInput focuses it and NEVER scrolls.
    click_at(&mut coord, ti_a_rect.x + 10.0, ti_a_rect.y + 5.0);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.focus.as_ref(), Some(&coord.focus_order[1].occurrence));
    assert_eq!(coord.scroll_views[0].offset, 0.0);

    // 2. Tab to child 2 (below viewport), then abandon preparation (NeedsRedraw):
    //    offset stays 0 during abandoned frame, and the request survives to the next Rendered frame!
    send_tab(&mut coord);
    let (_, errs, _) =
        render_with_status_at(&mut coord, vp(400.0, 400.0), 1.0, FrameStatus::NeedsRedraw);
    assert!(errs.is_empty());
    assert_eq!(coord.scroll_views[0].offset, 0.0);
    assert!(coord.pending_scroll_into_view.is_some());

    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 52.0);
    assert_eq!(coord.pending_scroll_into_view, None);

    // 3. Scroll back to 0, then Tab to child 2, then press on empty space before the frame:
    //    press cancels the pending scroll!
    coord.on_cursor_moved(f64::from(sv_vp.x + 10.0), f64::from(sv_vp.y + 10.0), 1.0);
    assert!(coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: 10.0 }, 1.0));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 0.0);

    // Clear focus first, then Tab x 3 to reach child 2 (offscreen).
    send_escape(&mut coord);
    send_tab(&mut coord);
    send_tab(&mut coord);
    send_tab(&mut coord);
    assert!(coord.pending_scroll_into_view.is_some());
    // Press on empty space before the frame renders.
    click_at(&mut coord, 5.0, 5.0);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 0.0);

    // 4. Tab to child 2, then press on visible Top button before frame -> press cancels the scroll!
    send_tab(&mut coord);
    send_tab(&mut coord);
    send_tab(&mut coord);
    assert!(coord.pending_scroll_into_view.is_some());
    click_at(&mut coord, sv_vp.x + 10.0, sv_vp.y + 10.0);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 0.0);

    // 5. Tab to child 2, then Escape before frame -> cancels the scroll!
    send_escape(&mut coord);
    send_tab(&mut coord);
    send_tab(&mut coord);
    send_tab(&mut coord);
    send_escape(&mut coord);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 0.0);
}

#[test]
fn staging_and_reload_keep_offsets_on_abandon_or_reject_and_clear_on_commit() {
    let v1 = r#"
    component App {
        state shrink_it: bool = false
        view {
            Column(gap: 0) {
                Button("Shrink", on_click: { shrink_it = true })
                ScrollView(width: 200, height: 100, padding: 0, gap: 0) {
                    Button("First").height(80).shrink(0)
                    Button("Second").height(80).shrink(0)
                    if !shrink_it {
                        Button("Third").height(80).shrink(0)
                    }
                }
            }
        }
    }
    "#;
    let v_bad = r#"
    component App {
        state z: int = 0
        state bad: int = 1 / z
        view {
            Text("{bad}")
        }
    }
    "#;
    let v2 = r#"
    component App {
        view {
            Column(gap: 0) {
                Button("ReloadedTop")
                ScrollView(width: 200, height: 100, padding: 0, gap: 0) {
                    Button("First").height(80).shrink(0)
                    Button("Second").height(80).shrink(0)
                    Button("Third").height(80).shrink(0)
                }
            }
        }
    }
    "#;

    let mut coord = FrameCoordinator::from_revision(revision(v1)).expect("coord");
    let dl0 = render_ok_at(&mut coord, vp(400.0, 400.0));
    let sv_vp = coord.scroll_views[0].viewport.rect;
    let first_y_at_0 = draw_text_rect_for(&dl0, "First").y;

    // Scroll to 120 and commit.
    coord.on_cursor_moved(f64::from(sv_vp.x + 10.0), f64::from(sv_vp.y + 10.0), 1.0);
    assert!(coord.on_mouse_wheel(WheelDelta::Pixels { x: 0.0, y: -120.0 }, 1.0));
    let dl_scrolled = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.scroll_views[0].offset, 120.0);
    assert_eq!(
        draw_text_rect_for(&dl_scrolled, "First").y,
        first_y_at_0 - 120.0
    );

    // Trigger shrink (new range would clamp 120 -> 60), but ABANDON the frame (Occluded):
    // committed offset MUST remain 120!
    let shrink_btn = coord.hit_buttons[0].rect;
    click_at(&mut coord, shrink_btn.x + 5.0, shrink_btn.y + 5.0);
    let (_, errs, _) =
        render_with_status_at(&mut coord, vp(400.0, 400.0), 1.0, FrameStatus::Occluded);
    assert!(errs.is_empty());
    assert_eq!(coord.scroll_views[0].offset, 120.0);

    // Rejected reload keeps offsets intact (note: falls back to normal frame which clamps 120 -> 60
    // if rendered; so abandon the fallback frame to check rejected reload didn't clear offsets).
    coord.accept_reload(ReloadUpdate::Ready(revision(v_bad)));
    let (_, errs, _) =
        render_with_status_at(&mut coord, vp(400.0, 400.0), 1.0, FrameStatus::Skipped);
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0], RuntimeError::Reload(_)));
    assert_eq!(coord.scroll_views[0].offset, 120.0);

    // Valid reload ABANDONED (NeedsRedraw): candidate painted at offset 0, committed offset stays 120!
    coord.accept_reload(ReloadUpdate::Ready(revision(v2)));
    let (dl_abandoned_reload, errs, _) =
        render_with_status_at(&mut coord, vp(400.0, 400.0), 1.0, FrameStatus::NeedsRedraw);
    assert!(errs.is_empty());
    assert_eq!(
        draw_text_rect_for(&dl_abandoned_reload, "First").y,
        first_y_at_0
    );
    assert_eq!(coord.scroll_views[0].offset, 120.0);

    // Valid reload COMMITTED (Rendered): painted at offset 0 and committed offsets cleared to 0!
    let (dl_reloaded, errs, _) =
        render_with_status_at(&mut coord, vp(400.0, 400.0), 1.0, FrameStatus::Rendered);
    assert!(errs.is_empty());
    assert_eq!(draw_text_rect_for(&dl_reloaded, "First").y, first_y_at_0);
    assert_eq!(coord.scroll_views.len(), 1);
    assert_eq!(coord.scroll_views[0].offset, 0.0);
    assert_eq!(coord.pending_scroll_into_view, None);
    // Wheel works immediately on the reloaded generation.
    let new_vp = coord.scroll_views[0].viewport.rect;
    coord.on_cursor_moved(f64::from(new_vp.x + 10.0), f64::from(new_vp.y + 10.0), 1.0);
    assert!(coord.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 1.0));
    assert_eq!(coord.scroll_views[0].offset, 48.0);
}

#[test]
fn keyed_scroll_view_without_focusable_descendants_charges_keeps_and_releases_computed_key() {
    let src = r#"
    component App {
        prop show: bool = true
        state items: list<string> = ["k012345678901234567890123456789012345678"]
        view {
            Column {
                if show {
                    for item in items key "sv-{item}" {
                        ScrollView(width: 120, height: 60, padding: 0, gap: 0) {
                            Text("plain text only")
                        }
                    }
                }
            }
        }
    }
    "#;
    // Key "sv-" + 40 bytes = 43 bytes. Initial state retains the 40-byte list item.
    // Tight budget (160 bytes) allows live state (40) + committed key (43) + candidate key (43) = 126,
    // and would fail if frames leaked keys.
    let budget = StringMemoryBudget::new(1024, 160);
    let retained_counter = Arc::clone(&budget.retained_bytes);
    let comp = live_with_budget(src, budget);
    let baseline_bytes = retained_counter.load(Ordering::Relaxed);
    assert_eq!(baseline_bytes, 40);

    let mut coord = FrameCoordinator::with_frame_text_budget(comp, DEFAULT_MAX_FRAME_TEXT_BYTES);
    assert!(coord.focus_order.is_empty());

    // First committed frame retains the 43-byte computed key for the ScrollView (no focusable descendants).
    let _ = render_ok_at(&mut coord, vp(300.0, 300.0));
    assert!(coord.focus_order.is_empty());
    assert_eq!(coord.scroll_views.len(), 1);
    let charged_bytes = retained_counter.load(Ordering::Relaxed);
    assert_eq!(charged_bytes, baseline_bytes + 43);

    // Abandoned preparation temporarily allocates a candidate key and releases it on abandon,
    // keeping the committed charge intact.
    let (_, errs, _) =
        render_with_status_at(&mut coord, vp(300.0, 300.0), 1.0, FrameStatus::NeedsRedraw);
    assert!(errs.is_empty());
    assert_eq!(retained_counter.load(Ordering::Relaxed), charged_bytes);

    // Repeated committed frames replace old key allocations cleanly without leaking.
    for _ in 0..8 {
        let _ = render_ok_at(&mut coord, vp(300.0, 300.0));
        assert_eq!(retained_counter.load(Ordering::Relaxed), charged_bytes);
    }

    // Remove the ScrollView via `if`: the committed key charge is fully released!
    let mut write_errs = RuntimeErrorBuffer::new();
    assert!(coord.apply_host_writes(
        vec![HostWrite::Set {
            prop: "show".to_string(),
            value: HostValue::Bool(false),
        }],
        &mut write_errs,
    ));
    assert!(write_errs.into_vec().is_empty());
    let _ = render_ok_at(&mut coord, vp(300.0, 300.0));
    assert!(coord.scroll_views.is_empty());
    assert!(coord.scroll_offsets.is_empty());
    assert_eq!(retained_counter.load(Ordering::Relaxed), baseline_bytes);

    // Verify a budget too small to retain the 43-byte ScrollView key fails the frame!
    let tiny_budget = StringMemoryBudget::new(1024, 60); // 40 for state, only 20 left < 43
    let mut tiny_coord = FrameCoordinator::with_frame_text_budget(
        live_with_budget(src, tiny_budget),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
    );
    let (_, _, outcome) = render_with_status_at(
        &mut tiny_coord,
        vp(300.0, 300.0),
        1.0,
        FrameStatus::Rendered,
    );
    assert_eq!(outcome, RenderStepOutcome::ExitWithError);
}

#[test]
fn ime_cursor_area_tracks_scroll_offsets_partly_and_wholly_scrolled_out() {
    // ScrollView height 80, padding 0, gap 0:
    // 0: SpacerA height 40 (y=0..40)
    // 1: TextInput height 36 (y=40..76, padding_y=8 -> line box y=48..68, height 20)
    // 2: SpacerB height 120 (y=76..196)
    // Total content 196 -> range 116.
    let src = r#"
    component App {
        state v: string = ""
        view {
            ScrollView(width: 200, height: 80, padding: 0, gap: 0) {
                Button("SpacerA").height(40).shrink(0)
                TextInput(bind: v).shrink(0)
                Button("SpacerB").height(120).shrink(0)
            }
        }
    }
    "#;
    let mut coord = FrameCoordinator::new(live(src));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    let sv_vp = coord.scroll_views[0].viewport.rect;
    let ti_rect = coord.hit_buttons[1].rect;

    // Focus TextInput via press (no scroll): fully visible line box [sv_vp.y + 48, sv_vp.y + 68).
    click_at(&mut coord, ti_rect.x + 10.0, ti_rect.y + 10.0);
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    let area0 = coord.ime_cursor_area().expect("fully visible area");
    assert_eq!(area0.y, sv_vp.y + 48.0);
    assert_eq!(area0.height, 20.0);

    // Scroll down by 55px -> line box moves to [sv_vp.y - 7, sv_vp.y + 13), clipped by viewport top
    // to [sv_vp.y, sv_vp.y + 13) -> height 13.
    coord.on_cursor_moved(f64::from(sv_vp.x + 10.0), f64::from(sv_vp.y + 10.0), 1.0);
    assert!(coord.on_mouse_wheel(WheelDelta::Pixels { x: 0.0, y: -55.0 }, 1.0));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    let area_partly = coord
        .ime_cursor_area()
        .expect("partly scrolled-out input keeps clipped cursor area");
    assert_eq!(area_partly.x, ti_rect.x + 8.0);
    assert_eq!(area_partly.y, sv_vp.y);
    assert_eq!(area_partly.width, 2.0);
    assert_eq!(area_partly.height, 13.0);

    // Scroll down further to 80px -> line box moves to [sv_vp.y - 32, sv_vp.y - 12), wholly above
    // viewport -> cursor area is None!
    assert!(coord.on_mouse_wheel(WheelDelta::Pixels { x: 0.0, y: -25.0 }, 1.0));
    let _ = render_ok_at(&mut coord, vp(400.0, 400.0));
    assert_eq!(coord.ime_cursor_area(), None);
}
