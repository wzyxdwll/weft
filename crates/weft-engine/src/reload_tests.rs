use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::baseline_tests;
use crate::coordinator::{drive_window_redraw, FrameCoordinator, RedrawHost, RenderStepOutcome};
use crate::frame::build_frame;
use crate::input::{FakeTextQuery, TextQuery};
use crate::live::LiveComponent;
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{SharedStr, Value};

fn frame(coordinator: &mut FrameCoordinator, status: FrameStatus) -> DisplayList {
    let mut submitted = DisplayList::default();
    let viewport = Size {
        width: 560.0,
        height: 380.0,
    };
    let outcome = coordinator.render_step(
        viewport,
        |label, size, _, _| Size {
            width: label.len() as f32 * size * 0.5,
            height: size * 1.25,
        },
        |list| {
            submitted = list.clone();
            Ok(status)
        },
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    submitted
}

fn click(coordinator: &mut FrameCoordinator, button: usize) {
    let rect = coordinator.hit_buttons[button].rect;
    coordinator.on_cursor_moved(
        f64::from(rect.x + rect.width / 2.0),
        f64::from(rect.y + rect.height / 2.0),
        1.0,
    );
    coordinator.on_mouse_pressed();
    let mut errors = Vec::new();
    assert!(coordinator.on_mouse_released(&mut errors));
    assert!(errors.is_empty());
}

fn revision(src: &str) -> Revision {
    let analysis = weft_compiler::analyze_source(src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let program = analysis.program.expect("validated program");
    Revision::new("entry.wf".into(), Arc::new(program)).expect("runnable component")
}

fn value(host: &mut FrameCoordinator, field: &str) -> Value {
    host.component.field_value(field).unwrap()
}

#[test]
fn first_reloaded_frame_paints_hover_using_the_new_button_geometry() {
    let src = r#"component A { view { Row(width: 400) {
        Button("Go").width(90).height(40).radius(4).bg(#112233).hover_bg(#abcdef)
    } } }"#;
    let fill = |list: &DisplayList, rect: Rect| {
        list.commands()
            .iter()
            .find_map(|cmd| match cmd {
                PaintCommand::FillRoundedRect { rect: r, color, .. } if *r == rect => Some(*color),
                _ => None,
            })
            .expect("button fill")
    };
    let mut host = FrameCoordinator::from_revision(revision(src)).unwrap();
    frame(&mut host, FrameStatus::Rendered);
    let rect = host.hit_buttons[0].rect;
    let cursor = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
    host.on_cursor_moved(f64::from(cursor.0), f64::from(cursor.1), 1.0);
    assert_eq!(
        fill(&frame(&mut host, FrameStatus::Rendered), rect),
        Color::from_rgb8(0xab, 0xcd, 0xef)
    );

    let edited = src.replace("#abcdef", "#778899");
    host.accept_reload(ReloadUpdate::Ready(revision(&edited)));
    let first = frame(&mut host, FrameStatus::Rendered);
    assert_eq!(fill(&first, rect), Color::from_rgb8(0x77, 0x88, 0x99));

    let moved = edited.replace("Button(", r#"Text("space").width(160) Button("#);
    host.accept_reload(ReloadUpdate::Ready(revision(&moved)));
    let first = frame(&mut host, FrameStatus::Rendered);
    let new_rect = host.hit_buttons[0].rect;
    assert!(!new_rect.contains(cursor.0, cursor.1));
    assert_eq!(fill(&first, new_rect), Color::from_rgb8(0x11, 0x22, 0x33));
    assert_eq!(host.pointer.hovered_button, None);
}

#[test]
fn first_reload_at_new_dpi_uses_physical_cursor_and_cancels_the_old_press() {
    let src = r#"component C { state n = 0 view {
        Button("A", on_click: { n = n + 1 }).width(560).height(380).radius(4).bg(#123).hover_bg(#abc)
    } }"#;
    let mut host = FrameCoordinator::from_revision(revision(src)).unwrap();
    frame(&mut host, FrameStatus::Rendered);
    host.on_cursor_moved(540.0, 360.0, 1.0);
    host.on_mouse_pressed();
    assert_eq!(host.pointer.pressed_button, host.button_occurrence(0));
    let new = src
        .replace("560", "120")
        .replace("380", "120")
        .replace("n + 1", "n + 10");
    host.accept_reload(ReloadUpdate::Ready(revision(&new)));
    let redraw = |host: &mut FrameCoordinator, status| {
        let mut submitted = DisplayList::new();
        host.render_step_with_scale_and_diag(
            Size {
                width: 560.0,
                height: 380.0,
            },
            2.0,
            |_, _, _, _| Size {
                width: 12.0,
                height: 16.0,
            },
            |list| {
                submitted = list.clone();
                Ok(status)
            },
            &mut Vec::new(),
        );
        submitted
    };
    redraw(&mut host, FrameStatus::NeedsRedraw);
    host.on_mouse_pressed_at_scale(2.0, &mut FakeTextQuery, &mut Vec::new());
    host.on_mouse_released_at_scale(2.0, &mut Vec::new());
    assert_eq!(value(&mut host, "n"), Value::Int(0));
    let first = redraw(&mut host, FrameStatus::Rendered);
    let rect = host.hit_buttons[0].rect;
    assert!(rect.contains(270.0, 180.0));
    assert!(!rect.contains(540.0, 360.0));
    assert!(first.commands().iter().any(
        |cmd| matches!(cmd, PaintCommand::FillRoundedRect { rect: r, color, .. }
        if *r == rect && *color == Color::from_rgb8(0xaa, 0xbb, 0xcc))
    ));
    assert_eq!(host.pointer.hovered_button, host.button_occurrence(0));
    host.on_mouse_released_at_scale(2.0, &mut Vec::new());
    assert_eq!(value(&mut host, "n"), Value::Int(0));
    host.on_mouse_pressed_at_scale(2.0, &mut FakeTextQuery, &mut Vec::new());
    host.on_mouse_released_at_scale(2.0, &mut Vec::new());
    assert_eq!(value(&mut host, "n"), Value::Int(10));
}

#[test]
fn revision_published_during_layout_supersedes_candidate_before_submission() {
    struct SaveDuringLayout {
        save: Option<ReloadUpdate>,
        mailbox: Option<ReloadUpdate>,
        submissions: usize,
    }
    impl TextQuery for SaveDuringLayout {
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
            text: &str,
            font_size: f32,
            weight: FontWeight,
            range: Range<usize>,
        ) -> Vec<(f32, f32)> {
            FakeTextQuery.line_spans(text, font_size, weight, range)
        }
    }
    impl RedrawHost for SaveDuringLayout {
        fn poll_device_health(&mut self) -> Result<bool, String> {
            Ok(false)
        }
        fn measure_text(&mut self, _: &str, _: f32, _: FontWeight, _: Option<f32>) -> Size {
            if let Some(update) = self.save.take() {
                self.mailbox = Some(update);
            }
            Size {
                width: 20.0,
                height: 16.0,
            }
        }
        fn take_reload(&mut self) -> Option<ReloadUpdate> {
            self.mailbox.take()
        }
        fn present_frame(
            &mut self,
            _: &DisplayList,
            _: Color,
            _: f64,
        ) -> Result<FrameStatus, String> {
            self.submissions += 1;
            Ok(FrameStatus::Rendered)
        }
    }
    let src = r#"component A { state n = 0 view { Button("old", on_click: { n = n + 1 }) } }"#;
    let obsolete = r#"component B { view { Text("obsolete") } }"#;
    let mut coordinator = FrameCoordinator::from_revision(revision(src)).unwrap();
    frame(&mut coordinator, FrameStatus::Rendered);
    click(&mut coordinator, 0);
    let committed = Arc::clone(&coordinator.component.program);
    let owner = Rc::new(());
    let callback = Rc::downgrade(&owner);
    coordinator.component.runtime.create_effect(move |_| {
        let _keep = &owner;
    });
    let mut host = SaveDuringLayout {
        save: None,
        mailbox: None,
        submissions: 0,
    };
    let mut errors = Vec::new();
    let latest = revision(&src.replace("n + 1", "n + 10"));
    for update in [ReloadUpdate::Invalidated, ReloadUpdate::Ready(latest)] {
        coordinator.accept_reload(ReloadUpdate::Ready(revision(obsolete)));
        host.save = Some(update);
        let (outcome, _) =
            drive_window_redraw(&mut coordinator, 1.0, 560, 380, &mut host, &mut errors);
        assert_eq!(outcome, RenderStepOutcome::Continue { needs_redraw: true });
        assert_eq!(host.submissions, 0);
        assert!(Arc::ptr_eq(&coordinator.component.program, &committed));
        assert!(callback.upgrade().is_some());
        click(&mut coordinator, 0);
    }
    drive_window_redraw(&mut coordinator, 1.0, 560, 380, &mut host, &mut Vec::new());
    assert_eq!(host.submissions, 1);
    assert!(callback.upgrade().is_none());
    assert_eq!(value(&mut coordinator, "n"), Value::Int(3));
    click(&mut coordinator, 0);
    assert_eq!(value(&mut coordinator, "n"), Value::Int(13));
}

fn install(host: &mut FrameCoordinator, next: Revision) {
    host.accept_reload(ReloadUpdate::Ready(next));
    frame(host, FrameStatus::Rendered);
    assert!(host.pending.is_none());
}

#[test]
fn migration_uses_resolved_slot_identity_and_rebuilds_initializers_and_effects() {
    let before = r#"component A {
        prop p = 1 state n = 1 state other = 3 state old_name = 99 state gone = 80
        state change_type = 22 state change_kind = 24 prop was_prop = 100 derived d = n * 2
        view { Button("old", on_click: { n = n + 4 }) }
    }"#;
    let after = r#"component A {
        state other = 30 prop p = 6 state n: int = 30 state capture = n
        state new_name = 7 state change_type: float = 1.5 prop change_kind = 9
        state was_prop = 8 derived d = n * p
        view { Button("new", on_click: { n = n + 1 }) }
    }"#;
    let mut host = FrameCoordinator::from_revision(revision(before)).unwrap();
    frame(&mut host, FrameStatus::Rendered);
    click(&mut host, 0);
    let old_id = host.component.signal_by_name("n").unwrap();
    let owned = Rc::new(());
    let obsolete = Rc::downgrade(&owned);
    let calls = Rc::new(std::cell::Cell::new(0));
    let calls_in_effect = Rc::clone(&calls);
    host.component.runtime.create_effect(move |rt| {
        let _keep = &owned;
        let _ = rt.get(old_id);
        calls_in_effect.set(calls_in_effect.get() + 1);
    });
    install(&mut host, revision(after));
    for (field, expected) in [
        ("n", 5),
        ("other", 3),
        ("p", 6),
        ("capture", 5),
        ("new_name", 7),
        ("change_kind", 9),
        ("was_prop", 8),
        ("d", 30),
    ] {
        assert_eq!(value(&mut host, field), Value::Int(expected), "{field}");
    }
    assert_eq!(value(&mut host, "change_type"), Value::Float(1.5));
    assert!(host.component.signal_by_name("gone").is_none());
    assert!(host.component.signal_by_name("old_name").is_none());
    assert!(obsolete.upgrade().is_none());
    assert_ne!(
        old_id.untyped(),
        host.component.signal_by_name("n").unwrap().untyped()
    );
    click(&mut host, 0);
    assert_eq!(value(&mut host, "n"), Value::Int(6));
    assert_eq!(value(&mut host, "d"), Value::Int(36));
    assert_eq!(calls.get(), 1);
    install(
        &mut host,
        revision(&after.replace("state other", "state gone = 2 state other")),
    );
    assert_eq!(value(&mut host, "gone"), Value::Int(2));
    let renamed = after.replace("component A", "component B");
    install(&mut host, revision(&renamed));
    assert_eq!(value(&mut host, "n"), Value::Int(30));
    click(&mut host, 0);
    let mut moved = revision(&renamed);
    moved.entry = "different.wf".into();
    install(&mut host, moved);
    assert_eq!(value(&mut host, "n"), Value::Int(30));
}

#[test]
fn aliased_state_strings_are_charged_once_to_the_new_generation() {
    let src = r#"component A { state a = "abcd" state b = a view { Text(b) } }"#;
    let mut host = FrameCoordinator::from_revision(revision(src)).unwrap();
    frame(&mut host, FrameStatus::Rendered);
    let old_budget = Arc::clone(&host.component.string_budget.retained_bytes);
    host.component.string_budget.max_total_bytes = 4;
    install(&mut host, revision(&src.replace("abcd", "edited")));
    let Value::String(a) = value(&mut host, "a") else {
        panic!("string")
    };
    let Value::String(b) = value(&mut host, "b") else {
        panic!("string")
    };
    assert_eq!(a.as_str(), "abcd");
    assert!(a.ptr_eq(&b));
    assert!(Arc::ptr_eq(
        a.tracker.as_ref().unwrap(),
        b.tracker.as_ref().unwrap()
    ));
    assert_eq!(host.component.string_budget.retained(), 4);
    assert_eq!(old_budget.load(Ordering::Acquire), 0);
}

#[test]
fn unsubmitted_reload_rebases_late_clicks_and_discards_a_cross_generation_press() {
    let source = r#"component A { state n = 0 view { Button("press", on_click: { n = n + 1 }) } }"#;
    let mut host = FrameCoordinator::from_revision(revision(source)).unwrap();
    frame(&mut host, FrameStatus::Rendered);
    let next = source.replace("n + 1", "n + 10");
    host.accept_reload(ReloadUpdate::Ready(revision(&next)));
    for status in [
        FrameStatus::NeedsRedraw,
        FrameStatus::Skipped,
        FrameStatus::Occluded,
    ] {
        frame(&mut host, status);
        click(&mut host, 0);
        assert!(host.pending.is_some());
    }
    assert_eq!(value(&mut host, "n"), Value::Int(3));
    host.on_mouse_pressed();
    frame(&mut host, FrameStatus::Rendered);
    host.on_mouse_released(&mut Vec::new());
    assert_eq!(value(&mut host, "n"), Value::Int(3));
    click(&mut host, 0);
    assert_eq!(value(&mut host, "n"), Value::Int(13));

    host.accept_reload(ReloadUpdate::Ready(revision(source)));
    frame(&mut host, FrameStatus::Skipped);
    host.accept_reload(ReloadUpdate::Invalidated);
    frame(&mut host, FrameStatus::Rendered);
    click(&mut host, 0);
    assert_eq!(value(&mut host, "n"), Value::Int(23));
}

#[test]
fn runtime_and_geometry_reload_failures_keep_current_component_and_actions() {
    let src = r#"component A { state n = 0 view { Button("live", on_click: { n = n + 1 }) } }"#;
    let mut host = FrameCoordinator::from_revision(revision(src)).unwrap();
    frame(&mut host, FrameStatus::Rendered);
    for invalid in [
        src.replace("view {", "prop zero = 0 state bad = 1 / zero view {"),
        src.replace("view {", "prop zero = 0 derived bad = 1 / zero view {"),
        r#"component A { state n = 0 prop width = 0 - 1 view { Column(width: width) { Button("new") } } }"#.into(),
    ] {
        let active = Arc::clone(&host.component.program);
        host.accept_reload(ReloadUpdate::Ready(revision(&invalid)));
        let mut errors = Vec::new();
        let status = host.render_step_with_diag(Size { width: 400.0, height: 200.0 },
            |_,_,_,_| Size { width: 20.0, height: 15.0 }, |_| Ok(FrameStatus::Rendered), &mut errors);
        assert!(matches!(status,RenderStepOutcome::Continue { .. }));
        assert!(String::from_utf8(errors).unwrap().contains("reload failed"));
        assert!(Arc::ptr_eq(&active, &host.component.program));
        assert!(host.pending.is_none());
        click(&mut host, 0);
    }
    assert_eq!(value(&mut host, "n"), Value::Int(3));
}

#[test]
fn old_display_list_pins_migrated_string_buffer_until_dropped() {
    let src = r#"component ReloadPinned {
        state s: string = "123456"
        view {
            Column {
                Text(s)
                Button("Swap", on_click: { s = "abcdef" })
            }
        }
    }"#;
    let first = revision(src);
    let mut old_live = LiveComponent::new_with_string_limits(
        Arc::clone(&first.program),
        first.component_id,
        16,
        6,
    )
    .expect("6-byte state fits 6-byte retained limit");
    assert_eq!(old_live.string_budget.retained(), 6);

    // 1. Build a frame from the old generation and retain its DisplayList.
    let (old_list, _) = build_frame(
        &mut old_live,
        Size {
            width: 560.0,
            height: 380.0,
        },
        None,
        None,
        baseline_tests::fake_measure,
    )
    .expect("initial frame");

    // 2. Migrate to a new generation with `preserve = true` and drop the old LiveComponent.
    let next = revision(&src.replace("Swap", "Swap2"));
    let mut new_live = old_live.migrate(&next, true).expect("migrate");
    drop(old_live);

    // Migration must reuse the Arc<str> allocation without copying bytes.
    {
        let old_draw_text = old_list
            .commands()
            .iter()
            .find_map(|cmd| match cmd {
                PaintCommand::DrawText { text, .. } if text.as_ref() == "123456" => Some(text),
                _ => None,
            })
            .expect("old display list must hold DrawText for s");
        let Value::String(preserved_s) = new_live.field_value("s").unwrap() else {
            panic!("expected preserved string");
        };
        assert!(
            Arc::ptr_eq(&preserved_s.text, old_draw_text),
            "migrated string must share the old display list Arc<str> allocation"
        );
    }

    // 3. While old_list holds the Arc<str>, same-size replacement cannot reclaim s's 6 bytes.
    let swap_action = new_live.component().actions()[0].id();
    let err = new_live
        .run_action(swap_action)
        .expect_err("replacement must fail while old display list holds the preserved buffer");
    assert!(err.contains("cumulative"), "{err}");
    assert_eq!(
        new_live.field_value("s"),
        Ok(Value::String(SharedStr::from("123456")))
    );
    assert_eq!(new_live.string_budget.retained(), 6);

    // 4. Dropping old_list makes s's allocation exclusive again; the same replacement succeeds.
    drop(old_list);
    new_live
        .run_action(swap_action)
        .expect("replacement must succeed after dropping old display list");
    assert_eq!(
        new_live.field_value("s"),
        Ok(Value::String(SharedStr::from("abcdef")))
    );
    assert_eq!(new_live.string_budget.retained(), 6);
}
