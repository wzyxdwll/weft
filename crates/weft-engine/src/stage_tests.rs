//! Stage notices of a redraw (RFC 0013 Stages): their order, their place among the host's text
//! calls, and that listening changes nothing. No test reads a clock.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use weft_compiler::{analyze_entry, analyze_source, MemoryResolver};
use weft_layout::Size;
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::coordinator::{drive_window_redraw, FrameCoordinator, RedrawHost, RenderStepOutcome};
use crate::frame::FrameStage::{self, Layout, Paint, Prepare};
use crate::host::{HostSetup, HostValue, RuntimeErrorSink};
use crate::input::{FakeTextQuery, Key, KeyPress, Modifiers, TextQuery};
use crate::live::LiveComponent;
use crate::reload::{ReloadUpdate, Revision};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    Stage(FrameStage),
    /// A `measure_text` call and whether it had a width to wrap at.
    Measure {
        constrained: bool,
    },
    Query,
    Present,
}

fn fake_size(text: &str, font_size: f32, max_width: Option<f32>) -> Size {
    let natural = text.chars().count() as f32 * font_size * 0.5;
    let width = max_width.map_or(natural, |max| natural.min(max));
    Size {
        width,
        height: font_size * 1.25,
    }
}

/// A host that records notices, text calls and submissions in one list.
#[derive(Default)]
struct Recorder {
    log: Vec<Entry>,
    list: DisplayList,
    unhealthy: Option<Result<bool, String>>,
    /// A label whose wrapped measurement is invalid, which fails the frame in layout.
    unmeasurable: Option<&'static str>,
}

impl Recorder {
    fn stages(&self) -> Vec<FrameStage> {
        self.log
            .iter()
            .filter_map(|entry| match entry {
                Entry::Stage(stage) => Some(*stage),
                _ => None,
            })
            .collect()
    }
}

impl TextQuery for Recorder {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        self.log.push(Entry::Query);
        FakeTextQuery.line_width(text, font_size, weight)
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        self.log.push(Entry::Query);
        FakeTextQuery.line_caret_x(text, font_size, weight, byte)
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        self.log.push(Entry::Query);
        FakeTextQuery.line_boundary_at(text, font_size, weight, x)
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        self.log.push(Entry::Query);
        FakeTextQuery.line_spans(text, font_size, weight, range)
    }
}

impl RedrawHost for Recorder {
    fn poll_device_health(&mut self) -> Result<bool, String> {
        self.unhealthy.clone().unwrap_or(Ok(false))
    }

    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        _weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size {
        self.log.push(Entry::Measure {
            constrained: max_width.is_some_and(|width| width > 0.0),
        });
        let mut size = fake_size(text, font_size, max_width);
        if self.unmeasurable == Some(text) && max_width.is_some_and(|width| width > 0.0) {
            size.height = f32::NAN;
        }
        size
    }

    fn present_frame(
        &mut self,
        display_list: &DisplayList,
        _background: Color,
        _scale_factor: f64,
    ) -> Result<FrameStatus, String> {
        self.log.push(Entry::Present);
        self.list = display_list.clone();
        Ok(FrameStatus::Rendered)
    }

    fn stage_started(&mut self, stage: FrameStage) {
        self.log.push(Entry::Stage(stage));
    }
}

/// A host that leaves `stage_started` at its default.
#[derive(Default)]
struct Silent {
    list: DisplayList,
}

impl TextQuery for Silent {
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

impl RedrawHost for Silent {
    fn poll_device_health(&mut self) -> Result<bool, String> {
        Ok(false)
    }

    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        _weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size {
        fake_size(text, font_size, max_width)
    }

    fn present_frame(
        &mut self,
        display_list: &DisplayList,
        _background: Color,
        _scale_factor: f64,
    ) -> Result<FrameStatus, String> {
        self.list = display_list.clone();
        Ok(FrameStatus::Rendered)
    }
}

fn redraw(
    coordinator: &mut FrameCoordinator,
    host: &mut impl RedrawHost,
    errors: &mut impl RuntimeErrorSink,
) -> RenderStepOutcome {
    drive_window_redraw(coordinator, 1.0, 560, 480, host, errors).0
}

/// Redraw with a fresh recorder and no expected errors.
fn record(coordinator: &mut FrameCoordinator) -> Recorder {
    let mut host = Recorder::default();
    let mut errors = Vec::new();
    let outcome = redraw(coordinator, &mut host, &mut errors);
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert!(errors.is_empty());
    host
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

fn press_tab(coordinator: &mut FrameCoordinator) {
    let tab = KeyPress {
        key: Key::Tab,
        text: None,
        modifiers: Modifiers::default(),
        repeat: false,
    };
    let mut errors = Vec::new();
    assert!(coordinator.on_key_pressed(&tab, &mut errors).consumed);
    assert!(errors.is_empty());
}

fn revision(src: &str) -> Revision {
    let analysis = analyze_source(src);
    assert!(analysis.diagnostics.is_empty());
    let program = Arc::new(analysis.program.expect("validated program"));
    Revision::new("entry.wf".into(), program).expect("runnable component")
}

const COUNTING: &str = r#"component App {
    state n: int = 1
    derived quotient: int = 10 / n
    view {
        Column {
            Text("value {quotient}")
            Button("zero", on_click: { n = 0 })
        }
    }
}"#;

#[test]
fn first_frame_and_frame_after_a_click_report_each_stage_once() {
    let mut coordinator = FrameCoordinator::from_revision(revision(
        r#"component A { state n: int = 0 view { Button("{n}", on_click: { n = n + 1 }) } }"#,
    ))
    .expect("instantiate");
    assert_eq!(
        record(&mut coordinator).stages(),
        [Prepare, Layout, Paint],
        "first frame"
    );
    click(&mut coordinator, 0);
    assert_eq!(
        record(&mut coordinator).stages(),
        [Prepare, Layout, Paint],
        "after a click"
    );
}

#[test]
fn committed_reload_prepares_once() {
    let mut coordinator = FrameCoordinator::from_revision(revision(COUNTING)).expect("instantiate");
    record(&mut coordinator);
    let next = COUNTING.replace("value", "result");
    coordinator.accept_reload(ReloadUpdate::Ready(revision(&next)));
    let generation = coordinator.generation;
    assert_eq!(record(&mut coordinator).stages(), [Prepare, Layout, Paint]);
    assert_eq!(coordinator.generation, generation + 1);
}

#[test]
fn failed_reload_prepares_the_active_program_again_in_the_same_redraw() {
    // The first candidate fails in evaluation, the second in layout.
    let cases: [(&str, &[FrameStage]); 2] = [
        (
            r#"component App { prop zero: int = 0 state bad: int = 1 / zero view { Text("x") } }"#,
            &[Prepare, Prepare, Layout, Paint],
        ),
        (
            r#"component App { view { Column(width: 40) { Text("unmeasurable label") } } }"#,
            &[Prepare, Layout, Prepare, Layout, Paint],
        ),
    ];
    for (candidate, expected) in cases {
        let mut coordinator =
            FrameCoordinator::from_revision(revision(COUNTING)).expect("instantiate");
        record(&mut coordinator);
        coordinator.accept_reload(ReloadUpdate::Ready(revision(candidate)));
        let mut host = Recorder {
            unmeasurable: Some("unmeasurable label"),
            ..Recorder::default()
        };
        let mut errors = Vec::new();
        redraw(&mut coordinator, &mut host, &mut errors);
        assert!(!errors.is_empty(), "the reload must fail");
        assert!(coordinator.pending.is_none());
        assert_eq!(host.stages(), expected);
        assert_eq!(host.log.last(), Some(&Entry::Present));
    }
}

#[test]
fn failed_evaluation_reports_only_the_stage_that_began() {
    let mut coordinator = FrameCoordinator::from_revision(revision(COUNTING)).expect("instantiate");
    record(&mut coordinator);
    click(&mut coordinator, 0);
    let mut host = Recorder::default();
    let mut errors = Vec::new();
    let outcome = redraw(&mut coordinator, &mut host, &mut errors);
    assert_eq!(
        outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert!(!errors.is_empty());
    assert_eq!(host.stages(), [Prepare]);
    assert!(!host.log.contains(&Entry::Present));

    // The same for a first frame, which ends the app.
    let mut coordinator = FrameCoordinator::from_revision(revision(
        r#"component App { prop width: int = 0 - 1 view { Column(width: width) { } } }"#,
    ))
    .expect("instantiate");
    let mut host = Recorder::default();
    let mut errors = Vec::new();
    let outcome = redraw(&mut coordinator, &mut host, &mut errors);
    assert_eq!(outcome, RenderStepOutcome::ExitWithError);
    assert_eq!(host.stages(), [Prepare]);
}

#[test]
fn redraw_that_returns_before_evaluation_reports_nothing() {
    for (width, height) in [(0, 480), (560, 0), (0, 0)] {
        let mut coordinator =
            FrameCoordinator::from_revision(revision(COUNTING)).expect("instantiate");
        let mut host = Recorder::default();
        drive_window_redraw(
            &mut coordinator,
            1.0,
            width,
            height,
            &mut host,
            &mut Vec::new(),
        );
        assert_eq!(host.log, []);
    }
    for health in [Ok(true), Err("device lost".to_owned())] {
        let mut coordinator =
            FrameCoordinator::from_revision(revision(COUNTING)).expect("instantiate");
        let mut host = Recorder {
            unhealthy: Some(health),
            ..Recorder::default()
        };
        redraw(&mut coordinator, &mut host, &mut Vec::new());
        assert_eq!(host.log, []);
    }
}

#[test]
fn text_calls_fall_into_the_stage_that_makes_them() {
    let mut coordinator = FrameCoordinator::from_revision(revision(
        r#"component A {
            state draft: string = "hello"
            view {
                Column(width: 120) {
                    Text("a label that is long enough to wrap")
                    TextInput(bind: draft)
                }
            }
        }"#,
    ))
    .expect("instantiate");
    record(&mut coordinator);
    press_tab(&mut coordinator);
    let host = record(&mut coordinator);

    assert_eq!(host.stages(), [Prepare, Layout, Paint]);
    let position = |wanted: Entry| {
        host.log
            .iter()
            .position(|entry| *entry == wanted)
            .expect("logged entry")
    };
    let layout = position(Entry::Stage(Layout));
    let paint = position(Entry::Stage(Paint));
    let labels = |range: Range<usize>, wanted: bool| {
        host.log[range]
            .iter()
            .any(|entry| matches!(entry, Entry::Measure { constrained } if *constrained == wanted))
    };
    // Natural sizes are taken while the element tree is built; wrapping is measured in layout.
    assert!(labels(0..layout, false));
    assert!(!labels(0..layout, true));
    assert!(labels(layout..paint, true));
    assert!(!labels(paint..host.log.len(), true));
    assert!(!host.log[..paint].contains(&Entry::Query));
    assert!(host.log[paint..].contains(&Entry::Query));
}

type Sources = &'static [(&'static str, &'static str)];

const COUNTER: Sources = &[
    ("app.wf", include_str!("../../../examples/counter/app.wf")),
    (
        "styles.wf",
        include_str!("../../../examples/counter/styles.wf"),
    ),
];
const CHECKLIST: Sources = &[
    ("app.wf", include_str!("../../../examples/checklist/app.wf")),
    (
        "widgets.wf",
        include_str!("../../../examples/checklist/widgets.wf"),
    ),
    (
        "styles.wf",
        include_str!("../../../examples/checklist/styles.wf"),
    ),
];
const TODO: Sources = &[
    ("app.wf", include_str!("../../../examples/todo/app.wf")),
    (
        "styles.wf",
        include_str!("../../../examples/todo/styles.wf"),
    ),
];

fn example(sources: Sources, setup: HostSetup) -> FrameCoordinator {
    let mut resolver = MemoryResolver::default();
    for (name, source) in sources {
        resolver
            .files
            .insert(PathBuf::from(name), (*source).to_owned());
    }
    let analysis = analyze_entry(&resolver, Path::new("app.wf")).expect("analyze example");
    assert!(analysis.diagnostics.is_empty());
    let program = Arc::new(analysis.program.expect("validated example"));
    let component = program.runnable_component().expect("runnable component");
    let live = LiveComponent::new_with_host(program, component, setup).expect("instantiate");
    FrameCoordinator::new(live)
}

fn todo_setup() -> HostSetup {
    let task = |id: i64, done: bool| {
        HostValue::Record(vec![
            ("id".to_owned(), HostValue::Int(id)),
            ("title".to_owned(), HostValue::String(format!("task {id}"))),
            ("done".to_owned(), HostValue::Bool(done)),
        ])
    };
    HostSetup {
        values: vec![
            ("loading".to_owned(), HostValue::Bool(false)),
            (
                "tasks".to_owned(),
                HostValue::List(vec![task(1, false), task(2, true)]),
            ),
        ],
        bindings: Vec::new(),
    }
}

fn assert_same_submission(
    silent: &FrameCoordinator,
    silent_list: &[PaintCommand],
    recorded: &FrameCoordinator,
    recorded_list: &[PaintCommand],
) {
    assert!(!silent_list.is_empty());
    assert!(silent_list == recorded_list, "paint lists differ");

    assert_eq!(silent.hit_buttons.len(), recorded.hit_buttons.len());
    for (a, b) in silent.hit_buttons.iter().zip(&recorded.hit_buttons) {
        assert!(a.kind == b.kind && a.rect == b.rect, "hit map differs");
        assert!(a.node == b.node && a.keys == b.keys && a.action == b.action);
    }

    assert_eq!(silent.focus_order.len(), recorded.focus_order.len());
    for (a, b) in silent.focus_order.iter().zip(&recorded.focus_order) {
        assert!(a.kind == b.kind && a.rect == b.rect, "focus order differs");
        assert!(a.occurrence.node == b.occurrence.node);
        assert!(a.occurrence.keys == b.occurrence.keys);
        assert!(a.action == b.action);
    }
}

#[test]
fn a_host_without_the_method_gets_the_same_frame() {
    let examples: [(Sources, fn() -> HostSetup); 3] = [
        (COUNTER, HostSetup::default),
        (CHECKLIST, HostSetup::default),
        (TODO, todo_setup),
    ];
    for (sources, setup) in examples {
        let mut silent_app = example(sources, setup());
        let mut recorded_app = example(sources, setup());
        // The first frame, then one with keyboard focus on the first control.
        for focus in [false, true] {
            if focus {
                press_tab(&mut silent_app);
                press_tab(&mut recorded_app);
            }
            let mut silent = Silent::default();
            let mut errors = Vec::new();
            redraw(&mut silent_app, &mut silent, &mut errors);
            assert!(errors.is_empty());
            let recorded = record(&mut recorded_app);
            assert_eq!(recorded.stages(), [Prepare, Layout, Paint]);
            assert_same_submission(
                &silent_app,
                silent.list.commands(),
                &recorded_app,
                recorded.list.commands(),
            );
        }
    }
}
