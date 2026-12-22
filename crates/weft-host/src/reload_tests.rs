use std::fs;
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use weft_engine::{
    drive_window_redraw, FakeTextQuery, FrameCoordinator, RedrawHost, ReloadUpdate,
    RenderStepOutcome, Revision, TextQuery,
};
use weft_layout::Size;
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::dev::{into_reload_update, ProjectWatch, WatchResult};
use crate::test_support::UniqueTempDir;
use crate::LoadError;

const COUNTER: &str = include_str!("../../../examples/counter/app.wf");
const STYLES: &str = include_str!("../../../examples/counter/styles.wf");

struct RecordingHost {
    status: FrameStatus,
    presented: DisplayList,
}

impl TextQuery for RecordingHost {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        FakeTextQuery.line_width(text, font_size, weight)
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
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

impl RedrawHost for RecordingHost {
    fn poll_device_health(&mut self) -> Result<bool, String> {
        Ok(false)
    }

    fn measure_text(&mut self, label: &str, size: f32, _: FontWeight, _: Option<f32>) -> Size {
        Size {
            width: label.len() as f32 * size * 0.5,
            height: size * 1.25,
        }
    }

    fn present_frame(
        &mut self,
        display_list: &DisplayList,
        _: Color,
        _: f64,
    ) -> Result<FrameStatus, String> {
        self.presented = display_list.clone();
        Ok(self.status)
    }
}

fn frame(coordinator: &mut FrameCoordinator, status: FrameStatus) -> DisplayList {
    let mut host = RecordingHost {
        status,
        presented: DisplayList::default(),
    };
    let mut diag = Vec::new();
    let (outcome, _) = drive_window_redraw(coordinator, 1.0, 560, 380, &mut host, &mut diag);
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert!(diag.is_empty(), "{}", String::from_utf8_lossy(&diag));
    host.presented
}

fn click(coordinator: &mut FrameCoordinator, button: usize) {
    let rect = coordinator.hit_button_rects()[button];
    coordinator.on_cursor_moved(
        f64::from(rect.x + rect.width / 2.0),
        f64::from(rect.y + rect.height / 2.0),
        1.0,
    );
    let mut errors = Vec::new();
    coordinator.on_mouse_pressed_at_scale(1.0, &mut FakeTextQuery, &mut errors);
    assert!(coordinator.on_mouse_released_at_scale(1.0, &mut errors));
    assert!(errors.is_empty());
}

fn assert_count(frame: &DisplayList, value: i64) {
    for expected in [
        format!("Count: {value}"),
        format!("Doubled: {}  |  Step: 1", value * 2),
    ] {
        assert!(
            frame.commands().iter().any(|command| matches!(
                command,
                PaintCommand::DrawText { text, .. } if **text == expected
            )),
            "{expected}"
        );
    }
}

#[test]
fn replays_counter_across_import_edit_invalid_save_and_repair() {
    let dir = UniqueTempDir::new_in(&std::env::temp_dir());
    let entry = dir.path.join("app.wf");
    let styles = dir.path.join("styles.wf");
    fs::write(&entry, COUNTER).unwrap();
    fs::write(&styles, STYLES).unwrap();
    let (mut watch, initial) = ProjectWatch::load(&entry);
    let mut host = FrameCoordinator::from_revision(initial.unwrap()).unwrap();
    assert_count(&frame(&mut host, FrameStatus::Rendered), 0);
    click(&mut host, 1);
    let edited = STYLES.replace("#1e293b", "#aabbcc");
    fs::write(&styles, &edited).unwrap();
    let mut errors = Vec::new();
    host.accept_reload(into_reload_update(watch.poll().unwrap(), &mut errors));
    let changed = frame(&mut host, FrameStatus::Rendered);
    assert_count(&changed, 1);
    assert!(
        matches!(changed.commands()[0], PaintCommand::FillRoundedRect { color, .. } if color == Color::from_rgb8(170,187,204))
    );
    assert!(errors.is_empty());

    fs::write(&styles, edited.replace("#aabbcc", "#zzz")).unwrap();
    host.accept_reload(into_reload_update(watch.poll().unwrap(), &mut errors));
    assert!(String::from_utf8(errors).unwrap().contains("styles.wf"));
    assert!(watch.poll().is_none());
    click(&mut host, 1);
    assert_count(&frame(&mut host, FrameStatus::Rendered), 2);
    fs::write(&styles, STYLES).unwrap();
    host.accept_reload(into_reload_update(watch.poll().unwrap(), &mut Vec::new()));
    assert_count(&frame(&mut host, FrameStatus::Rendered), 2);
    click(&mut host, 1);
    assert_count(&frame(&mut host, FrameStatus::Rendered), 3);
}

#[test]
fn dev_error_delivered_during_layout_reports_once_and_keeps_committed_component() {
    struct SaveErrorDuringLayout {
        pending_result: Option<WatchResult>,
        reload_diagnostics: Vec<u8>,
        submissions: usize,
        last_presented: DisplayList,
    }

    impl TextQuery for SaveErrorDuringLayout {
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

    impl RedrawHost for SaveErrorDuringLayout {
        fn take_reload(&mut self) -> Option<ReloadUpdate> {
            self.pending_result
                .take()
                .map(|result| into_reload_update(result, &mut self.reload_diagnostics))
        }

        fn poll_device_health(&mut self) -> Result<bool, String> {
            Ok(false)
        }

        fn measure_text(&mut self, label: &str, size: f32, _: FontWeight, _: Option<f32>) -> Size {
            Size {
                width: label.len() as f32 * size * 0.5,
                height: size * 1.25,
            }
        }

        fn present_frame(
            &mut self,
            display_list: &DisplayList,
            _: Color,
            _: f64,
        ) -> Result<FrameStatus, String> {
            self.submissions += 1;
            self.last_presented = display_list.clone();
            Ok(FrameStatus::Rendered)
        }
    }

    let revision_from = |src: &str| {
        let analysis = weft_compiler::analyze_source(src);
        assert!(analysis.diagnostics.is_empty());
        Revision::new("entry.wf".into(), Arc::new(analysis.program.unwrap())).unwrap()
    };

    let initial = revision_from(r#"component Committed { view { Text("committed-view") } }"#);
    let obsolete = revision_from(r#"component Obsolete { view { Text("obsolete-view") } }"#);

    let mut coordinator = FrameCoordinator::from_revision(initial).unwrap();
    frame(&mut coordinator, FrameStatus::Rendered);
    assert_eq!(coordinator.component_name(), "Committed");

    coordinator.accept_reload(ReloadUpdate::Ready(obsolete));
    assert!(coordinator.has_pending_reload());

    let mut host = SaveErrorDuringLayout {
        pending_result: Some(Err(LoadError::Unreadable {
            path: PathBuf::from("entry.wf"),
            error: io::Error::other("invalid latest save"),
        })),
        reload_diagnostics: Vec::new(),
        submissions: 0,
        last_presented: DisplayList::default(),
    };
    let mut diagnostics = Vec::new();
    let (outcome, _) =
        drive_window_redraw(&mut coordinator, 1.0, 560, 380, &mut host, &mut diagnostics);

    assert!(diagnostics.is_empty());
    assert_eq!(
        host.reload_diagnostics,
        b"error: failed to read `entry.wf`: invalid latest save\n"
    );
    assert_eq!(host.submissions, 0);
    assert_eq!(outcome, RenderStepOutcome::Continue { needs_redraw: true });
    assert_eq!(coordinator.component_name(), "Committed");
    assert!(!coordinator.has_pending_reload());

    let (next_outcome, _) =
        drive_window_redraw(&mut coordinator, 1.0, 560, 380, &mut host, &mut diagnostics);
    assert!(diagnostics.is_empty());
    assert_eq!(
        host.reload_diagnostics,
        b"error: failed to read `entry.wf`: invalid latest save\n"
    );
    assert_eq!(host.submissions, 1);
    assert_eq!(
        next_outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert_eq!(coordinator.component_name(), "Committed");
    assert!(host.last_presented.commands().iter().any(|cmd| {
        matches!(cmd, PaintCommand::DrawText { text, .. } if text.as_ref() == "committed-view")
    }));
}
