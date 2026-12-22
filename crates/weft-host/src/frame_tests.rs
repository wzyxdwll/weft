//! Frame timing in the windowless host core (RFC 0013), with a clock that the fake host
//! advances. No window, renderer or real clock.

use std::cell::{Cell, RefCell};
use std::env;
use std::fs;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use weft_engine::{
    FakeTextQuery, FrameStage as EngineStage, Key, KeyPress, Modifiers, RedrawHost, ReloadUpdate,
    Revision, TextQuery,
};
use weft_layout::Size;
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::core::{HostCore, RenderOutcome, SharedRecorder};
use crate::test_support::UniqueTempDir;
use crate::{App, Error, ErrorFlow, FrameStage, FrameTiming, HostValue, Program};

/// Milliseconds that the fake host takes for each kind of call.
const ENGINE_STAGE: u64 = 1000;
const TEXT_CALL: u64 = 1;
const BEFORE_RENDERER: u64 = 7;
const RENDER_STAGE: u64 = 100;
const TAKE_RELOAD: u64 = 13;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

struct FakeHost {
    now: Rc<Cell<u64>>,
    status: Result<FrameStatus, String>,
    /// Stands in for the renderer's observer, which shares the recorder with the core.
    recorder: Option<SharedRecorder>,
    measure_calls: u64,
    query_calls: u64,
    presented: DisplayList,
}

impl FakeHost {
    fn new() -> Self {
        Self {
            now: Rc::default(),
            status: Ok(FrameStatus::Rendered),
            recorder: None,
            measure_calls: 0,
            query_calls: 0,
            presented: DisplayList::default(),
        }
    }

    fn advance(&self, by: u64) {
        self.now.set(self.now.get() + by);
    }

    fn query(&mut self) {
        self.query_calls += 1;
        self.advance(TEXT_CALL);
    }

    fn texts(&self) -> Vec<String> {
        self.presented
            .commands()
            .iter()
            .filter_map(|command| match command {
                PaintCommand::DrawText { text, .. } => Some(text.to_string()),
                _ => None,
            })
            .collect()
    }
}

impl TextQuery for FakeHost {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        self.query();
        FakeTextQuery.line_width(text, font_size, weight)
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        self.query();
        FakeTextQuery.line_caret_x(text, font_size, weight, byte)
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        self.query();
        FakeTextQuery.line_boundary_at(text, font_size, weight, x)
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        self.query();
        FakeTextQuery.line_spans(text, font_size, weight, range)
    }
}

impl RedrawHost for FakeHost {
    fn poll_device_health(&mut self) -> Result<bool, String> {
        Ok(false)
    }

    fn measure_text(&mut self, text: &str, font_size: f32, _: FontWeight, _: Option<f32>) -> Size {
        self.measure_calls += 1;
        self.advance(TEXT_CALL);
        Size {
            width: text.len() as f32 * font_size * 0.5,
            height: font_size * 1.25,
        }
    }

    fn present_frame(
        &mut self,
        display_list: &DisplayList,
        _: Color,
        _: f64,
    ) -> Result<FrameStatus, String> {
        self.presented = display_list.clone();
        self.advance(BEFORE_RENDERER);
        if let Some(recorder) = self.recorder.clone() {
            for stage in [
                FrameStage::Acquire,
                FrameStage::Encode,
                FrameStage::Submit,
                FrameStage::Present,
            ] {
                recorder.borrow_mut().stage(stage);
                self.advance(RENDER_STAGE);
            }
        }
        self.status.clone()
    }

    fn take_reload(&mut self) -> Option<ReloadUpdate> {
        self.advance(TAKE_RELOAD);
        None
    }

    fn stage_started(&mut self, _: EngineStage) {
        self.advance(ENGINE_STAGE);
    }
}

type Log = Rc<RefCell<Vec<FrameTiming>>>;

fn program(source: &str) -> (UniqueTempDir, Program) {
    let dir = UniqueTempDir::new_in(&env::temp_dir());
    let entry = dir.path.join("app.wf");
    fs::write(&entry, source).unwrap();
    let program = Program::load(&entry).unwrap();
    (dir, program)
}

const COUNTER: &str = r#"component App {
    prop n: int = 0
    view { Text("n {n}") }
}"#;

fn logging(app: &mut App) -> Log {
    let log = Log::default();
    let sink = Rc::clone(&log);
    app.on_frame(move |timing| sink.borrow_mut().push(*timing));
    log
}

/// Start the core with the fake host's clock and recorder.
fn start(app: App) -> (HostCore, FakeHost) {
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = FakeHost::new();
    let now = Rc::clone(&host.now);
    core.set_frame_clock(move || ms(now.get()));
    host.recorder = core.frame_recorder();
    (core, host)
}

fn render(core: &mut HostCore, host: &mut FakeHost) -> RenderOutcome {
    core.render(1.0, 560, 380, host)
}

fn revision(source: &str) -> Revision {
    let analysis = weft_compiler::analyze_source(source);
    assert!(analysis.diagnostics.is_empty());
    let program = Arc::new(analysis.program.expect("validated program"));
    Revision::new("entry.wf".into(), program).expect("runnable component")
}

fn assert_exit_error(core: HostCore, expected: &str) {
    let Err(Error::Fatal(message)) = core.finish(Ok::<(), &str>(())) else {
        panic!("expected a fatal error");
    };
    assert_eq!(message, expected);
}

#[test]
fn a_submitted_frame_is_recorded_with_each_time_in_its_stage() {
    let (_dir, program) = program(
        r#"component App {
            state draft: string = "abc"
            view { Column { Text("label") TextInput(bind: draft) } }
        }"#,
    );
    let mut app = App::new(program);
    let log = logging(&mut app);
    let (mut core, mut host) = start(app);
    render(&mut core, &mut host);
    // Focus the input, so that painting queries text.
    let tab = KeyPress {
        key: Key::Tab,
        text: None,
        modifiers: Modifiers::default(),
        repeat: false,
    };
    core.on_key_pressed(&tab);
    host.measure_calls = 0;
    host.query_calls = 0;
    render(&mut core, &mut host);

    let log = log.borrow();
    assert_eq!(log.len(), 2);
    let timing = log[1];
    let text_calls = host.measure_calls + host.query_calls;
    assert!(host.measure_calls > 0 && host.query_calls > 0);
    for stage in [FrameStage::Prepare, FrameStage::Layout, FrameStage::Paint] {
        assert_eq!(timing.stage(stage), Some(ms(ENGINE_STAGE)));
    }
    assert_eq!(
        timing.stage(FrameStage::Measure),
        Some(ms(text_calls * TEXT_CALL))
    );
    for stage in [
        FrameStage::Acquire,
        FrameStage::Encode,
        FrameStage::Submit,
        FrameStage::Present,
    ] {
        assert_eq!(timing.stage(stage), Some(ms(RENDER_STAGE)));
    }
    assert_eq!(
        timing.total(),
        ms(3 * ENGINE_STAGE + text_calls + BEFORE_RENDERER + 4 * RENDER_STAGE)
    );
    assert_eq!((log[0].sequence(), timing.sequence()), (1, 2));
    assert_eq!(log[0].interval(), None);
    assert_eq!(timing.interval(), Some(log[0].total()));
}

#[test]
fn unsubmitted_frames_leave_no_record() {
    let (_dir, program) = program(COUNTER);
    let mut app = App::new(program);
    let log = logging(&mut app);
    let (mut core, mut host) = start(app);
    render(&mut core, &mut host);
    for status in [
        FrameStatus::Skipped,
        FrameStatus::Occluded,
        FrameStatus::NeedsRedraw,
    ] {
        host.status = Ok(status);
        render(&mut core, &mut host);
    }
    // A redraw that returns before evaluation.
    core.render(1.0, 0, 0, &mut host);
    assert_eq!(log.borrow().len(), 1);
    host.status = Ok(FrameStatus::Rendered);
    render(&mut core, &mut host);
    assert_eq!(log.borrow().len(), 2);
    assert_eq!(log.borrow()[1].sequence(), 2);

    host.status = Err("surface lost".to_owned());
    assert_eq!(render(&mut core, &mut host), RenderOutcome::Exit);
    assert_eq!(log.borrow().len(), 2);
}

#[test]
fn a_failed_reload_counts_only_in_total() {
    let (_dir, program) = program(COUNTER);
    let mut app = App::new(program);
    let log = logging(&mut app);
    app.on_error(|_| ErrorFlow::Continue);
    let (mut core, mut host) = start(app);
    render(&mut core, &mut host);
    core.coordinator_mut()
        .accept_reload(ReloadUpdate::Ready(revision(
            "component App { prop zero: int = 0 state bad: int = 1 / zero view { Text(\"x\") } }",
        )));
    host.measure_calls = 0;
    render(&mut core, &mut host);

    let timing = log.borrow()[1];
    for stage in [FrameStage::Prepare, FrameStage::Layout, FrameStage::Paint] {
        assert_eq!(timing.stage(stage), Some(ms(ENGINE_STAGE)));
    }
    assert_eq!(
        timing.stage(FrameStage::Measure),
        Some(ms(host.measure_calls))
    );
    // The failed attempt's `Prepare` is the fourth engine stage of the redraw.
    assert_eq!(
        timing.total(),
        ms(4 * ENGINE_STAGE + host.measure_calls + BEFORE_RENDERER + 4 * RENDER_STAGE)
    );
}

#[test]
fn the_check_for_a_newer_reload_after_painting_belongs_to_no_stage() {
    let (_dir, program) = program(COUNTER);
    let mut app = App::new(program);
    let log = logging(&mut app);
    let (mut core, mut host) = start(app);
    render(&mut core, &mut host);
    core.coordinator_mut()
        .accept_reload(ReloadUpdate::Ready(revision(COUNTER)));
    host.measure_calls = 0;
    render(&mut core, &mut host);

    let timing = log.borrow()[1];
    assert_eq!(timing.stage(FrameStage::Paint), Some(ms(ENGINE_STAGE)));
    assert_eq!(
        timing.total(),
        ms(3 * ENGINE_STAGE
            + host.measure_calls
            + TAKE_RELOAD
            + BEFORE_RENDERER
            + 4 * RENDER_STAGE)
    );
}

/// The first frame runs `on_mount`, which emits an event and fails.
const EVENT_AND_ERROR: &str = r#"component App {
    prop ready: action()
    prop zero: int = 0
    state n: int = 0
    on_mount {
        ready()
        n = 1 / zero
    }
    view { Text("{n}") }
}"#;

/// What each handler does when it runs.
#[derive(Clone, Copy, Default)]
struct Handlers {
    event_exits: bool,
    event_panics: bool,
    error_stops: bool,
}

fn run_handlers(handlers: Handlers) -> (Vec<&'static str>, RenderOutcome) {
    let (_dir, program) = program(EVENT_AND_ERROR);
    let mut app = App::new(program);
    let order = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&order);
    app.on_event("ready", move |_, cx| {
        log.borrow_mut().push("event");
        if handlers.event_exits {
            cx.exit();
        }
        assert!(!handlers.event_panics, "event");
    })
    .unwrap();
    let log = Rc::clone(&order);
    app.on_error(move |_| {
        log.borrow_mut().push("error");
        if handlers.error_stops {
            ErrorFlow::Stop
        } else {
            ErrorFlow::Continue
        }
    });
    let log = Rc::clone(&order);
    app.on_frame(move |_| log.borrow_mut().push("frame"));
    let (mut core, mut host) = start(app);
    let outcome = render(&mut core, &mut host);
    let order = order.borrow().clone();
    (order, outcome)
}

#[test]
fn the_frame_handler_runs_after_events_and_errors_unless_one_ends_the_app() {
    let (order, _) = run_handlers(Handlers::default());
    assert_eq!(order, ["event", "error", "frame"]);

    let (order, outcome) = run_handlers(Handlers {
        error_stops: true,
        ..Handlers::default()
    });
    assert_eq!(order, ["event", "error"]);
    assert_eq!(outcome, RenderOutcome::Exit);

    let (order, outcome) = run_handlers(Handlers {
        event_panics: true,
        ..Handlers::default()
    });
    assert_eq!(order, ["event"]);
    assert_eq!(outcome, RenderOutcome::Exit);

    let (order, outcome) = run_handlers(Handlers {
        event_exits: true,
        ..Handlers::default()
    });
    assert_eq!(order, ["event", "error"]);
    assert_eq!(outcome, RenderOutcome::Exit);
}

#[test]
fn a_second_handler_replaces_the_first() {
    let (_dir, program) = program(COUNTER);
    let mut app = App::new(program);
    let first = logging(&mut app);
    let second = logging(&mut app);
    let (mut core, mut host) = start(app);
    render(&mut core, &mut host);
    assert!(first.borrow().is_empty());
    assert_eq!(second.borrow().len(), 1);
}

#[test]
fn a_panicking_frame_handler_ends_the_app() {
    let (_dir, program) = program(COUNTER);
    let mut app = App::new(program);
    app.on_frame(|_| panic!("boom"));
    let (mut core, mut host) = start(app);
    assert_eq!(render(&mut core, &mut host), RenderOutcome::Exit);
    assert_exit_error(core, "frame handler panicked: boom");
}

#[test]
fn an_exit_requested_by_the_frame_handler_ends_the_app() {
    let (_dir, program) = program(COUNTER);
    let mut app = App::new(program);
    let handle = app.handle();
    app.on_frame(move |_| handle.exit());
    let (mut core, mut host) = start(app);
    assert_eq!(render(&mut core, &mut host), RenderOutcome::Exit);
}

#[test]
fn a_write_queued_by_the_frame_handler_is_applied_in_the_same_step() {
    let (_dir, program) = program(COUNTER);
    let mut app = App::new(program);
    let handle = app.handle();
    let queued = Arc::new(Mutex::new(false));
    app.on_frame(move |_| {
        let mut queued = queued.lock().unwrap();
        if !*queued {
            handle.set_prop("n", HostValue::Int(5)).unwrap();
            *queued = true;
        }
    });
    let (mut core, mut host) = start(app);
    assert!(matches!(
        render(&mut core, &mut host),
        RenderOutcome::Continue {
            needs_redraw: true,
            ..
        }
    ));
    render(&mut core, &mut host);
    assert_eq!(host.texts(), ["n 5"]);
}

#[test]
fn without_a_handler_there_is_no_recorder() {
    let (_dir, program) = program(COUNTER);
    let (mut core, _) = App::new(program).start_core_for_test(None).unwrap();
    assert!(core.frame_recorder().is_none());
    let mut host = FakeHost::new();
    render(&mut core, &mut host);
    assert!(core.frame_recorder().is_none());
}
