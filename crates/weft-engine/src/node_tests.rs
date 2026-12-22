//! The nodes of a submitted frame, kept for tools (RFC 0013 `weft play`).

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use weft_compiler::{analyze_entry, analyze_source, MemoryResolver};
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FontWeight, FrameStatus};

use crate::coordinator::{drive_viewport_redraw, FrameCoordinator, RedrawHost};
use crate::frame::{prepare_frame, PreparedNode, DEFAULT_MAX_FRAME_TEXT_BYTES};
use crate::host::HostSetup;
use crate::input::{FakeTextQuery, Key, KeyPress, Modifiers, TextQuery, WheelDelta};
use crate::live::LiveComponent;

const VIEWPORT: Size = Size {
    width: 560.0,
    height: 380.0,
};

fn fake_size(text: &str, font_size: f32) -> Size {
    Size {
        width: text.chars().count() as f32 * font_size * 0.5,
        height: font_size * 1.25,
    }
}

struct Host(FrameStatus);

impl TextQuery for Host {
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

impl RedrawHost for Host {
    fn poll_device_health(&mut self) -> Result<bool, String> {
        Ok(false)
    }

    fn measure_text(&mut self, text: &str, size: f32, _: FontWeight, _: Option<f32>) -> Size {
        fake_size(text, size)
    }

    fn present_frame(&mut self, _: &DisplayList, _: Color, _: f64) -> Result<FrameStatus, String> {
        Ok(self.0)
    }
}

fn redraw_at(coordinator: &mut FrameCoordinator, viewport: Size, status: FrameStatus) {
    let mut errors = Vec::new();
    drive_viewport_redraw(coordinator, viewport, 1.0, &mut Host(status), &mut errors);
}

fn redraw(coordinator: &mut FrameCoordinator) {
    redraw_at(coordinator, VIEWPORT, FrameStatus::Rendered);
}

fn coordinator(source: &str) -> FrameCoordinator {
    let analysis = analyze_source(source);
    assert!(analysis.diagnostics.is_empty());
    let program = Arc::new(analysis.program.expect("validated program"));
    let component = program.runnable_component().expect("runnable component");
    let mut coordinator =
        FrameCoordinator::new(LiveComponent::new(program, component).expect("instantiate"));
    coordinator.retain_nodes();
    coordinator
}

fn tab(coordinator: &mut FrameCoordinator) {
    let press = KeyPress {
        key: Key::Tab,
        text: None,
        modifiers: Modifiers::default(),
        repeat: false,
    };
    let mut errors = Vec::new();
    coordinator.on_key_pressed(&press, &mut errors);
}

fn click_at(coordinator: &mut FrameCoordinator, x: f32, y: f32) {
    coordinator.on_cursor_moved(f64::from(x), f64::from(y), 1.0);
    coordinator.on_mouse_pressed();
    let mut errors = Vec::new();
    coordinator.on_mouse_released(&mut errors);
}

fn rect(coordinator: &FrameCoordinator, path: &[usize]) -> Option<Rect> {
    coordinator
        .node_at(path)
        .expect("node")
        .visible_rect(VIEWPORT)
}

#[test]
fn committed_nodes_match_the_prepared_frame_of_each_example() {
    const EXAMPLES: [&[(&str, &str)]; 3] = [
        &[
            ("app.wf", include_str!("../../../examples/counter/app.wf")),
            (
                "styles.wf",
                include_str!("../../../examples/counter/styles.wf"),
            ),
        ],
        &[
            ("app.wf", include_str!("../../../examples/checklist/app.wf")),
            (
                "widgets.wf",
                include_str!("../../../examples/checklist/widgets.wf"),
            ),
            (
                "styles.wf",
                include_str!("../../../examples/checklist/styles.wf"),
            ),
        ],
        &[
            ("app.wf", include_str!("../../../examples/todo/app.wf")),
            (
                "styles.wf",
                include_str!("../../../examples/todo/styles.wf"),
            ),
        ],
    ];
    for sources in EXAMPLES {
        let mut resolver = MemoryResolver::default();
        for (name, source) in sources {
            resolver
                .files
                .insert(PathBuf::from(name), (*source).to_owned());
        }
        let analysis = analyze_entry(&resolver, Path::new("app.wf")).expect("analyze example");
        let program = Arc::new(analysis.program.expect("validated example"));
        let component = program.runnable_component().expect("runnable component");
        let live = || {
            LiveComponent::new_with_host(Arc::clone(&program), component, HostSetup::default())
                .expect("instantiate")
        };
        let mut committed = FrameCoordinator::new(live());
        committed.retain_nodes();
        redraw(&mut committed);
        let mut other = live();
        let prepared = prepare_frame(
            &mut other,
            VIEWPORT,
            DEFAULT_MAX_FRAME_TEXT_BYTES,
            |text, size, _, _| fake_size(text, size),
        )
        .expect("prepare");

        let mut stack: Vec<(Vec<usize>, PreparedNode<'_>)> = prepared
            .roots()
            .enumerate()
            .map(|(i, node)| (vec![i], node))
            .collect();
        let mut count = 0;
        while let Some((path, expected)) = stack.pop() {
            count += 1;
            let node = committed.node_at(&path).expect("committed node");
            assert_eq!(node.tag(), expected.tag());
            assert_eq!(node.text(), expected.label_text());
            assert_eq!(node.record.rect, expected.validated_rect().expect("rect"));
            let children = expected.children().count();
            let mut past = path.clone();
            past.push(children);
            assert!(committed.node_at(&past).is_none());
            for (i, child) in expected.children().enumerate() {
                let mut path = path.clone();
                path.push(i);
                stack.push((path, child));
            }
        }
        assert_eq!(count, committed.committed_nodes.len());
        assert!(committed.node_at(&[]).is_none());
        assert!(committed.node_at(&[prepared.roots().len()]).is_none());
    }
}

const SCROLLING: &str = r#"component A {
    view {
        ScrollView(width: 100, height: 50, gap: 0, align: start).radius(25) {
            Button("a").padding(0).width(20).height(20)
            Button("b").padding(0).width(100).height(20)
            Button("c").padding(0).width(100).height(20)
            Button("d").padding(0).width(100).height(20)
        }
        Text("after")
    }
}"#;

#[test]
fn painted_rectangles_scroll_and_are_cut_by_the_viewport() {
    let mut app = coordinator(SCROLLING);
    redraw(&mut app);
    let view = rect(&app, &[0]).expect("scroll view");
    assert_eq!((view.width, view.height), (100.0, 50.0));
    let third = rect(&app, &[0, 2]).expect("partly visible");
    assert_eq!((third.y, third.height), (view.y + 40.0, 10.0));
    assert_eq!(rect(&app, &[0, 3]), None);

    // The center of the small button in the corner lies outside the rounded viewport.
    let corner = rect(&app, &[0, 0]).expect("inside the rectangle");
    let node = app.node_at(&[0, 0]).expect("node");
    assert!(!node.clips_contain(corner.x + 5.0, corner.y + 5.0));
    assert!(node.clips_contain(view.x + 50.0, view.y + 25.0));
    let outside = app.node_at(&[1]).expect("node outside the scroll view");
    assert!(outside.clips_contain(-1.0, -1.0));

    app.on_cursor_moved(f64::from(view.x + 50.0), f64::from(view.y + 25.0), 1.0);
    assert!(app.on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -10.0 }, 1.0));
    redraw(&mut app);
    // Scrolled to the end: 80 px of content in 50 px.
    assert_eq!(rect(&app, &[0, 0]), None);
    let fourth = rect(&app, &[0, 3]).expect("scrolled into view");
    assert_eq!((fourth.y, fourth.height), (view.y + 30.0, 20.0));
}

#[test]
fn a_failed_or_unsubmitted_frame_keeps_the_previous_nodes() {
    let mut app = coordinator(
        r#"component A {
            state w: int = 10
            view { Column(width: w) { Button("break", on_click: { w = w - 100 }) } }
        }"#,
    );
    redraw(&mut app);
    let before = rect(&app, &[0, 0]).expect("button");
    for status in [
        FrameStatus::Skipped,
        FrameStatus::Occluded,
        FrameStatus::NeedsRedraw,
    ] {
        redraw_at(
            &mut app,
            Size {
                width: 200.0,
                height: 100.0,
            },
            status,
        );
        assert_eq!(rect(&app, &[0, 0]), Some(before));
    }
    click_at(&mut app, before.x + 1.0, before.y + 1.0);
    redraw(&mut app);
    assert_eq!(rect(&app, &[0, 0]), Some(before));
}

#[test]
fn focused_path_follows_the_focused_occurrence() {
    let mut app = coordinator(
        r#"component A {
            state items: list<int> = [1, 2]
            view {
                Column {
                    Text("title")
                    for item in items key item {
                        Row { Text("{item}") Button("go") }
                    }
                }
            }
        }"#,
    );
    redraw(&mut app);
    assert_eq!(app.focused_path(), None);
    tab(&mut app);
    redraw(&mut app);
    assert_eq!(app.focused_path(), Some(vec![0, 1, 1]));
    tab(&mut app);
    redraw(&mut app);
    assert_eq!(app.focused_path(), Some(vec![0, 2, 1]));
    click_at(&mut app, 1.0, 1.0);
    assert_eq!(app.focused_path(), None);
}

#[test]
fn nothing_is_kept_unless_asked_for() {
    let analysis = analyze_source(r#"component A { view { Button("x") } }"#);
    let program = Arc::new(analysis.program.expect("validated program"));
    let component = program.runnable_component().expect("runnable component");
    let mut app =
        FrameCoordinator::new(LiveComponent::new(program, component).expect("instantiate"));
    redraw(&mut app);
    tab(&mut app);
    redraw(&mut app);
    assert_eq!(app.committed_nodes.capacity(), 0);
    assert!(app.node_at(&[0]).is_none());
    assert_eq!(app.focused_path(), None);
}

#[test]
fn a_viewport_may_have_fractions() {
    let mut app = coordinator(r#"component A { view { Column(width: 1000, height: 1000) { } } }"#);
    let viewport = Size {
        width: 360.5,
        height: 200.0,
    };
    redraw_at(&mut app, viewport, FrameStatus::Rendered);
    let visible = app
        .node_at(&[0])
        .expect("node")
        .visible_rect(viewport)
        .expect("visible");
    assert_eq!((visible.width, visible.height), (360.5, 200.0));
}
