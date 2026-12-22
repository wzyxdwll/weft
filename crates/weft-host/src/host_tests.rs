//! WP2 host acceptance tests (RFC 0010 §5 Host).

use std::env;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use weft_engine::{
    FakeTextQuery, HostWrite, ImeEvent, Key as EngineKey, KeyPress, Modifiers as EngineModifiers,
    PointerCursor, RedrawHost, ReloadUpdate, Revision, TextQuery, WheelDelta,
};
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand, TextEngine};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, Ime as WinitIme, MouseScrollDelta};
use winit::keyboard::{Key as WinitKey, ModifiersState, NamedKey, NativeKey};
use winit::window::CursorIcon;

use crate::core::{
    delegate_text_queries_through_core_host, HostCore, ImeStepOutcome, KeyStepOutcome,
    ReloadReceiveOutcome, RenderOutcome, StepOutcome, WakeOutcome,
};
use crate::test_support::UniqueTempDir;
use crate::window::{
    cursor_icon_for, should_close_on_key, translate_ime_event, translate_key_input,
    translate_modifiers, translate_wheel_delta, CursorTracker, ImeWindowCall, ImeWindowController,
};
use crate::{
    App, AppHandle, Error, ErrorFlow, HostError, HostValue, LoadError, PatchOp, PathStep, Program,
    RuntimeError, MAX_QUEUED_CALLS, MAX_QUEUED_ENTRIES, MAX_QUEUED_STRING_BYTES,
};

type MeasureHook = Box<dyn FnMut(&str)>;

struct RecordingHost {
    status: FrameStatus,
    presented: DisplayList,
    on_measure: Option<MeasureHook>,
}

impl RecordingHost {
    fn new() -> Self {
        Self {
            status: FrameStatus::Rendered,
            presented: DisplayList::default(),
            on_measure: None,
        }
    }

    fn with_on_measure(on_measure: impl FnMut(&str) + 'static) -> Self {
        Self {
            status: FrameStatus::Rendered,
            presented: DisplayList::default(),
            on_measure: Some(Box::new(on_measure)),
        }
    }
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
        if let Some(cb) = self.on_measure.as_mut() {
            cb(label);
        }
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

fn load_single_file(src: &str) -> (UniqueTempDir, PathBuf, Program) {
    let dir = UniqueTempDir::new_in(&env::temp_dir());
    let entry = dir.path.join("app.wf");
    fs::write(&entry, src).unwrap();
    let program = Program::load(&entry).unwrap();
    (dir, entry, program)
}

fn frame_texts(list: &DisplayList) -> Vec<String> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, .. } => Some(text.to_string()),
            _ => None,
        })
        .collect()
}

fn render_once(core: &mut HostCore, host: &mut RecordingHost) -> RenderOutcome {
    core.render(1.0, 560, 380, host)
}

fn click_button(core: &mut HostCore, button_index: usize) -> StepOutcome {
    let rect = core.coordinator().hit_button_rects()[button_index];
    core.coordinator_mut().on_cursor_moved(
        f64::from(rect.x + rect.width / 2.0),
        f64::from(rect.y + rect.height / 2.0),
        1.0,
    );
    if core.on_mouse_pressed(1.0, &mut FakeTextQuery) == StepOutcome::Exit {
        return StepOutcome::Exit;
    }
    core.on_mouse_released(1.0)
}

fn make_deep_some(depth: usize) -> HostValue {
    let mut val = HostValue::Int(1);
    for _ in 0..depth {
        val = HostValue::Some(Box::new(val));
    }
    val
}

#[test]
fn app_handle_is_send_sync_clone() {
    fn assert_send_sync_clone<T: Send + Sync + Clone>() {}
    assert_send_sync_clone::<AppHandle>();
}

#[test]
fn error_and_host_error_properties_and_display() {
    assert_eq!(HostError::QueueFull.prop(), None);
    assert_eq!(
        HostError::QueueFull.to_string(),
        "the host write queue is full"
    );
    assert_eq!(HostError::Closed.prop(), None);
    assert_eq!(HostError::Closed.to_string(), "the app has ended");

    let host_err: Error = HostError::UnknownProp {
        prop: "missing".into(),
    }
    .into();
    assert!(host_err.is_fatal());
    assert_eq!(host_err.prop(), Some("missing"));
    assert!(host_err.to_string().contains("missing"));

    let closed_err: Error = HostError::Closed.into();
    assert!(closed_err.is_fatal());
    assert_eq!(closed_err.prop(), None);
    assert_eq!(closed_err.to_string(), "the app has ended");

    let rt_write = Error::Runtime(RuntimeError::HostWrite {
        prop: "tasks".into(),
        reason: "index out of bounds".into(),
    });
    assert!(!rt_write.is_fatal());
    assert_eq!(rt_write.prop(), Some("tasks"));
    assert_eq!(
        rt_write.to_string(),
        "host write failed: tasks: index out of bounds"
    );

    let rt_action = Error::Runtime(RuntimeError::Action("boom".into()));
    assert!(!rt_action.is_fatal());
    assert_eq!(rt_action.prop(), None);
    assert_eq!(rt_action.to_string(), "action error: boom");

    let fatal = Error::Fatal("startup failed".into());
    assert!(fatal.is_fatal());
    assert_eq!(fatal.prop(), None);
    assert_eq!(fatal.to_string(), "startup failed");

    let dir = UniqueTempDir::new_in(&env::temp_dir());
    let missing = dir.path.join("missing.wf");
    let unreadable = Program::load(&missing).err().unwrap();
    assert!(unreadable.is_fatal());
    assert_eq!(unreadable.prop(), None);
    assert!(matches!(
        unreadable,
        Error::Load(LoadError::Unreadable { .. })
    ));
    assert!(unreadable
        .to_string()
        .starts_with(&format!("failed to read `{}`: ", missing.display())));

    let no_comp = dir.path.join("styles.wf");
    fs::write(&no_comp, "style s { bg: #123 }\n").unwrap();
    let no_comp_err = Program::load(&no_comp).err().unwrap();
    assert!(no_comp_err.is_fatal());
    assert!(matches!(
        no_comp_err,
        Error::Load(LoadError::NoComponent { .. })
    ));
    assert_eq!(
        no_comp_err.to_string(),
        format!("no component found in `{}`", no_comp.display())
    );

    let broken = dir.path.join("broken.wf");
    fs::write(
        &broken,
        "component A { view { Column { Text(a) Text(b) } } }\n",
    )
    .unwrap();
    let diag_err = Program::load(&broken).err().unwrap();
    assert!(diag_err.is_fatal());
    let Error::Load(LoadError::Diagnostics(ref diags)) = diag_err else {
        panic!("expected diagnostics load error");
    };
    assert_eq!(diags.diagnostics().len(), 2);
    assert_eq!(diags.sources().len(), 1);
    assert_eq!(diags.typed_entry(), broken.as_path());
    assert!(diags.canonical_entry().is_absolute());
    let displayed = diag_err.to_string();
    assert!(!displayed.ends_with('\n'));
    assert_eq!(displayed.lines().count(), 2);
    let mut written = Vec::new();
    diags.write_text(&mut written).unwrap();
    assert_eq!(
        String::from_utf8(written).unwrap(),
        format!("{displayed}\n")
    );
}

#[test]
fn setup_validation_replacement_and_deep_release() {
    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            prop count: int = 0
            prop opt: option<int>
            prop on_tap: action()
            view { Text("{count}") }
        }"#,
    );
    let mut app = App::new(program);

    // Setting the same prop twice replaces the earlier value cleanly.
    app.set_prop("count", HostValue::Int(1)).unwrap();
    app.set_prop("count", HostValue::Int(42)).unwrap();

    // Invalid types and deeply nested values fail without overflowing the stack.
    assert!(matches!(
        app.set_prop("count", HostValue::Bool(true)),
        Err(HostError::TypeMismatch { .. })
    ));
    assert!(matches!(
        app.set_prop("opt", make_deep_some(200_000)),
        Err(HostError::TypeMismatch { .. })
    ));

    // Callback binding checks: unknown, non-action, valid, duplicate.
    assert!(matches!(
        app.on_event("nope", |_, _| {}),
        Err(HostError::UnknownProp { .. })
    ));
    assert!(matches!(
        app.on_event("count", |_, _| {}),
        Err(HostError::NonActionPropBinding { .. })
    ));
    app.on_event("on_tap", |_, _| {}).unwrap();
    assert!(matches!(
        app.on_event("on_tap", |_, _| {}),
        Err(HostError::DuplicateBinding { .. })
    ));

    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    assert_eq!(frame_texts(&host.presented), vec!["42"]);
    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn run_validates_window_size_and_supports_early_return() {
    let (_dir, entry, _) = load_single_file(
        r#"component App {
            prop items: list<int> = []
            view { Text("ok") }
        }"#,
    );

    // Step 1: invalid sizes fail fatally before event loop creation and close handles.
    for (w, h) in [
        (0.0, 380.0),
        (560.0, 0.0),
        (-10.0, 380.0),
        (f64::NAN, 380.0),
        (560.0, f64::INFINITY),
    ] {
        let mut app = App::new(Program::load(&entry).unwrap());
        let handle = app.handle();
        app.inner_size(w, h);
        let err = app.run().unwrap_err();
        assert!(
            matches!(err, Error::Fatal(ref msg) if msg == &format!("invalid window size: {w}x{h}"))
        );
        assert!(handle.is_closed());
    }

    // Step 6: exit requested before run returns Ok(()) without creating an event loop.
    let app = App::new(Program::load(&entry).unwrap());
    let handle = app.handle();
    handle.exit();
    app.run().unwrap();
    assert!(handle.is_closed());

    // Step 6: failing first drain with ErrorFlow::Stop returns that error without an event loop.
    let mut app = App::new(Program::load(&entry).unwrap());
    let handle = app.handle();
    app.on_error(|_| ErrorFlow::Stop);
    handle
        .patch(
            "items",
            vec![PatchOp::Remove {
                path: vec![],
                index: 5,
            }],
        )
        .unwrap();
    let err = app.run().unwrap_err();
    assert!(matches!(
        err,
        Error::Runtime(RuntimeError::HostWrite { ref prop, .. }) if prop == "items"
    ));
    assert!(handle.is_closed());
}

#[test]
fn subprocess_run_off_main_thread_and_second_event_loop_attempt_fail_cleanly() {
    const CHILD: &str = "WEFT_TEST_HOST_EVENT_LOOP_CHILD";
    if env::var_os(CHILD).is_some() {
        let (_dir, entry, _) = load_single_file(r#"component App { view { Text("ok") } }"#);
        let entry1 = entry.clone();
        let entry2 = entry;
        let result = std::thread::spawn(move || {
            let app1 = App::new(Program::load(&entry1).unwrap());
            let h1 = app1.handle();
            let err1 = app1.run().unwrap_err();
            assert!(h1.is_closed());
            assert!(
                matches!(err1, Error::Fatal(ref msg) if msg.starts_with("failed to create event loop: ")),
                "unexpected first error: {err1}"
            );

            let app2 = App::new(Program::load(&entry2).unwrap());
            let h2 = app2.handle();
            let err2 = app2.run().unwrap_err();
            assert!(h2.is_closed());
            assert!(
                matches!(err2, Error::Fatal(ref msg) if msg.starts_with("failed to create event loop: ")),
                "unexpected second error: {err2}"
            );
        })
        .join();
        result.unwrap();
        return;
    }

    let output = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "host_tests::subprocess_run_off_main_thread_and_second_event_loop_attempt_fail_cleanly",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("panicked at"),
        "guarded event loop failure leaked panic hook: {stderr}"
    );
}

#[test]
fn queue_preserves_per_thread_order_across_two_threads() {
    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            prop items: list<int> = []
            view {
                Column {
                    for n in items key n {
                        Text("{n}")
                    }
                }
            }
        }"#,
    );
    let app = App::new(program);
    let handle = app.handle();
    let (mut core, _) = app.start_core_for_test(None).unwrap();

    let h1 = handle.clone();
    let h2 = handle.clone();
    let t1 = std::thread::spawn(move || {
        for i in 0..200_i64 {
            h1.patch(
                "items",
                vec![PatchOp::Push {
                    path: vec![],
                    value: HostValue::Int(1_000 + i),
                }],
            )
            .unwrap();
        }
    });
    let t2 = std::thread::spawn(move || {
        for i in 0..200_i64 {
            h2.patch(
                "items",
                vec![PatchOp::Push {
                    path: vec![],
                    value: HostValue::Int(2_000 + i),
                }],
            )
            .unwrap();
        }
    });

    t1.join().unwrap();
    t2.join().unwrap();

    assert_eq!(core.on_wake(), WakeOutcome::Continue { needs_redraw: true });

    let mut host = RecordingHost::new();
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    let rendered: Vec<i64> = frame_texts(&host.presented)
        .into_iter()
        .map(|s| s.parse::<i64>().unwrap())
        .collect();
    assert_eq!(rendered.len(), 400);

    let from_t1: Vec<i64> = rendered
        .iter()
        .copied()
        .filter(|&v| (1_000..2_000).contains(&v))
        .collect();
    let from_t2: Vec<i64> = rendered
        .iter()
        .copied()
        .filter(|&v| (2_000..3_000).contains(&v))
        .collect();
    assert_eq!(from_t1, (1_000..1_200).collect::<Vec<_>>());
    assert_eq!(from_t2, (2_000..2_200).collect::<Vec<_>>());

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn queue_full_for_calls_string_bytes_and_entries() {
    let long_prop = "p".repeat(512);
    let src = format!(
        r#"component App {{
            prop n: int = 0
            prop {long_prop}: int = 0
            prop items: list<int> = []
            view {{ Text("{{n}}") }}
        }}"#
    );

    // 1. Calls bound: MAX_QUEUED_CALLS succeeds, next fails with QueueFull.
    {
        let (_dir, _entry, program) = load_single_file(&src);
        let app = App::new(program);
        let handle = app.handle();
        for _ in 0..MAX_QUEUED_CALLS {
            handle.set_prop("n", HostValue::Int(1)).unwrap();
        }
        assert_eq!(
            handle.set_prop("n", HostValue::Int(2)),
            Err(HostError::QueueFull)
        );
        let (calls, _, _) = handle.inspect_queue_stats();
        assert_eq!(calls, MAX_QUEUED_CALLS);
        drop(app);
    }

    // 2. String-bytes bound: repeated scalar writes to a long prop name hit MAX_QUEUED_STRING_BYTES
    //    well before MAX_QUEUED_CALLS (32_768 * 512 == 16 MiB).
    {
        let (_dir, _entry, program) = load_single_file(&src);
        let app = App::new(program);
        let handle = app.handle();
        let expected_calls = MAX_QUEUED_STRING_BYTES / long_prop.len();
        assert!(expected_calls < MAX_QUEUED_CALLS);
        for _ in 0..expected_calls {
            handle.set_prop(&long_prop, HostValue::Int(1)).unwrap();
        }
        assert_eq!(
            handle.set_prop(&long_prop, HostValue::Int(2)),
            Err(HostError::QueueFull)
        );
        let (calls, bytes, _) = handle.inspect_queue_stats();
        assert_eq!(calls, expected_calls);
        assert_eq!(bytes, MAX_QUEUED_STRING_BYTES);
        drop(app);
    }

    // 3. Entries bound: a patch with MAX_QUEUED_ENTRIES + 1 operations fails with QueueFull.
    {
        let (_dir, _entry, program) = load_single_file(&src);
        let app = App::new(program);
        let handle = app.handle();
        let ops = vec![
            PatchOp::Remove {
                path: vec![],
                index: 0,
            };
            MAX_QUEUED_ENTRIES + 1
        ];
        assert_eq!(handle.patch("items", ops), Err(HostError::QueueFull));
        assert_eq!(handle.inspect_queue_stats(), (0, 0, 0));
        // Queue remains usable afterwards.
        handle.set_prop("n", HostValue::Int(7)).unwrap();
        assert_eq!(handle.inspect_queue_stats().0, 1);
        drop(app);
    }
}

#[test]
fn queue_shrinks_oversized_string_and_vec_capacities() {
    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            prop title: string = ""
            prop items: list<int> = []
            view { Text("{title}") }
        }"#,
    );
    let app = App::new(program);
    let handle = app.handle();

    let mut big_str = String::with_capacity(256 * 1024);
    big_str.push_str("hi");
    assert!(big_str.capacity() >= 256 * 1024);
    handle
        .set_prop("title", HostValue::String(big_str))
        .unwrap();

    let mut big_vec = Vec::with_capacity(16 * 1024);
    big_vec.push(HostValue::Int(1));
    assert!(big_vec.capacity() >= 16 * 1024);
    handle.set_prop("items", HostValue::List(big_vec)).unwrap();

    handle.inspect_queued_writes(|writes| {
        assert_eq!(writes.len(), 2);
        match &writes[0] {
            HostWrite::Set {
                value: HostValue::String(s),
                ..
            } => {
                assert_eq!(s, "hi");
                assert!(
                    s.capacity() <= 64,
                    "queued string kept spare capacity: {}",
                    s.capacity()
                );
            }
            other => panic!("unexpected write[0]: {other:?}"),
        }
        match &writes[1] {
            HostWrite::Set {
                value: HostValue::List(items),
                ..
            } => {
                assert_eq!(items.len(), 1);
                assert!(
                    items.capacity() <= 8,
                    "queued list kept spare capacity: {}",
                    items.capacity()
                );
            }
            other => panic!("unexpected write[1]: {other:?}"),
        }
    });

    let (calls, bytes, entries) = handle.inspect_queue_stats();
    assert_eq!(calls, 2);
    assert_eq!(bytes, "title".len() + "hi".len() + "items".len());
    assert_eq!(entries, 1);
    drop(app);
}

#[test]
fn wake_pending_before_proxy_fires_when_waker_installed() {
    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            prop n: int = 0
            view { Text("{n}") }
        }"#,
    );
    let app = App::new(program);
    let handle = app.handle();

    // Queue before waker exists.
    handle.set_prop("n", HostValue::Int(1)).unwrap();

    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    handle.install_waker_for_test(Arc::new(move || {
        wakes_cb.fetch_add(1, Ordering::SeqCst);
    }));
    // Pending wake flushes immediately on install.
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // Additional writes before drain coalesce without another wake.
    handle.set_prop("n", HostValue::Int(2)).unwrap();
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // Drain resets wake_pending; next write wakes again.
    let drained = handle.drain_for_test();
    assert_eq!(drained.len(), 2);
    handle.set_prop("n", HostValue::Int(3)).unwrap();
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    drop(app);
}

#[test]
fn first_drain_applies_pre_run_writes_and_defers_writes_queued_during_measure_text() {
    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            prop label: string = "default"
            view { Text("{label}") }
        }"#,
    );
    let app = App::new(program);
    let handle = app.handle();

    // Queued before run -> applied by first drain -> seen by frame 1.
    handle
        .set_prop("label", HostValue::String("before_first_frame".into()))
        .unwrap();

    let (mut core, _) = app.start_core_for_test(None).unwrap();

    let handle_in_measure = handle.clone();
    let mut queued_during_measure = false;
    let mut host = RecordingHost::with_on_measure(move |_| {
        if !queued_during_measure {
            queued_during_measure = true;
            handle_in_measure
                .set_prop("label", HostValue::String("during_measure".into()))
                .unwrap();
        }
    });

    // Frame 1 sees pre-run write and does NOT see the write queued during measure_text.
    let outcome1 = render_once(&mut core, &mut host);
    assert!(matches!(
        outcome1,
        RenderOutcome::Continue {
            needs_redraw: true,
            ..
        }
    ));
    assert_eq!(frame_texts(&host.presented), vec!["before_first_frame"]);

    // Frame 2 sees the write queued during frame 1's preparation.
    let outcome2 = render_once(&mut core, &mut host);
    assert!(matches!(
        outcome2,
        RenderOutcome::Continue {
            needs_redraw: false,
            ..
        }
    ));
    assert_eq!(frame_texts(&host.presented), vec!["during_measure"]);

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn state_initialized_from_root_prop_sees_initial_value_not_queued_handle_write() {
    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            prop label: string = "default"
            state captured: string = label
            view {
                Column {
                    Text("prop:{label}")
                    Text("state:{captured}")
                }
            }
        }"#,
    );
    let mut app = App::new(program);
    app.set_prop("label", HostValue::String("initial".into()))
        .unwrap();
    let handle = app.handle();
    handle
        .set_prop("label", HostValue::String("queued_before_run".into()))
        .unwrap();

    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    assert_eq!(
        frame_texts(&host.presented),
        vec!["prop:queued_before_run", "state:initial"]
    );
    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn handles_report_closed_after_core_ends_failed_start_and_app_drop() {
    // 1. After core ends normally.
    {
        let (_dir, _entry, program) = load_single_file(
            r#"component App {
                prop n: int = 0
                prop items: list<int> = []
                view { Text("{n}") }
            }"#,
        );
        let app = App::new(program);
        let handle = app.handle();
        assert!(!handle.is_closed());
        let (core, _) = app.start_core_for_test(None).unwrap();
        assert!(!handle.is_closed());
        core.finish(Ok::<(), &str>(())).unwrap();
        assert!(handle.is_closed());
        assert_eq!(
            handle.set_prop("n", HostValue::Int(1)),
            Err(HostError::Closed)
        );
        assert_eq!(handle.patch("items", vec![]), Err(HostError::Closed));
    }

    // 2. After a failed start (missing required root prop and failing initializer).
    {
        let (_dir, _entry, program) = load_single_file(
            r#"record Todo { id: int, title: string = "" }
            component App {
                prop todo: Todo
                prop n: int = 0
                view { Text("{n}") }
            }"#,
        );
        let app = App::new(program);
        let handle = app.handle();
        let err = app.run().unwrap_err();
        assert!(matches!(err, Error::Fatal(ref msg) if msg.contains("requires prop `todo`")));
        assert!(handle.is_closed());
        assert_eq!(
            handle.set_prop("n", HostValue::Int(1)),
            Err(HostError::Closed)
        );
    }
    {
        let (_dir, _entry, program) = load_single_file(
            r#"component App {
                state z = 0
                state bad = 1 / z
                prop n: int = 0
                view { Text("{bad}") }
            }"#,
        );
        let app = App::new(program);
        let handle = app.handle();
        assert!(app.start_core_for_test(None).is_err());
        assert!(handle.is_closed());
        assert_eq!(
            handle.set_prop("n", HostValue::Int(1)),
            Err(HostError::Closed)
        );
    }

    // 3. After App is dropped during set-up (releasing queued writes and deep rejected values).
    {
        let (_dir, _entry, program) = load_single_file(
            r#"component App {
                prop n: int = 0
                prop opt: option<int>
                view { Text("{n}") }
            }"#,
        );
        let app = App::new(program);
        let handle = app.handle();
        handle.set_prop("n", HostValue::Int(99)).unwrap();
        assert!(!handle.is_closed());
        drop(app);
        assert!(handle.is_closed());
        assert_eq!(
            handle.set_prop("n", HostValue::Int(100)),
            Err(HostError::Closed)
        );
        assert_eq!(
            handle.set_prop("opt", make_deep_some(200_000)),
            Err(HostError::Closed)
        );
    }
}

#[test]
fn subprocess_panicking_event_handler_runs_panic_hook_once_and_ends_with_fatal_error() {
    const CHILD: &str = "WEFT_TEST_EVENT_HANDLER_PANIC_CHILD";
    if let Ok(mode) = env::var(CHILD) {
        let hook_count = Arc::new(AtomicUsize::new(0));
        let hook_count_cb = Arc::clone(&hook_count);
        std::panic::set_hook(Box::new(move |_| {
            hook_count_cb.fetch_add(1, Ordering::SeqCst);
        }));
        // Install weft-render's panic-hook wrapper and verify guarded panics stay suppressed
        // while handler panics still invoke the panic hook once.
        let suppressed =
            weft_render::run_with_suppressed_panic_hook("setup", || -> Result<(), &str> {
                panic!("suppressed startup panic");
            });
        assert!(suppressed.is_err());
        assert_eq!(hook_count.load(Ordering::SeqCst), 0);

        let (_dir, _entry, program) = load_single_file(
            r#"component App {
                prop on_tap: action()
                prop on_after: action()
                prop n: int = 0
                view { Button("Go", on_click: { on_tap() on_after() }) }
            }"#,
        );
        let mut app = App::new(program);
        let after_called = Arc::new(AtomicUsize::new(0));
        let after_called_cb = Arc::clone(&after_called);
        let mode_cb = mode.clone();
        app.on_event("on_tap", move |_, cx| {
            let _ = cx.set_prop("n", HostValue::Int(5));
            if mode_cb == "str" {
                panic!("event boom");
            } else {
                std::panic::panic_any(42_usize);
            }
        })
        .unwrap();
        app.on_event("on_after", move |_, _| {
            after_called_cb.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        let handle = app.handle();
        let (mut core, _) = app.start_core_for_test(None).unwrap();
        let mut host = RecordingHost::new();
        assert!(matches!(
            render_once(&mut core, &mut host),
            RenderOutcome::Continue { .. }
        ));

        assert_eq!(click_button(&mut core, 0), StepOutcome::Exit);
        assert_eq!(hook_count.load(Ordering::SeqCst), 1);
        assert_eq!(after_called.load(Ordering::SeqCst), 0);

        let err = core.finish(Ok::<(), &str>(())).unwrap_err();
        let expected = if mode == "str" {
            "event handler for `on_tap` panicked: event boom"
        } else {
            "event handler for `on_tap` panicked: unknown panic payload"
        };
        assert!(
            matches!(err, Error::Fatal(ref msg) if msg == expected),
            "{err}"
        );
        assert!(handle.is_closed());
        return;
    }

    for mode in ["str", "non_str"] {
        let output = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "host_tests::subprocess_panicking_event_handler_runs_panic_hook_once_and_ends_with_fatal_error",
            ])
            .env(CHILD, mode)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mode={mode} stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn subprocess_panicking_error_handler_runs_panic_hook_once_and_ends_with_fatal_error() {
    const CHILD: &str = "WEFT_TEST_ERROR_HANDLER_PANIC_CHILD";
    if let Ok(mode) = env::var(CHILD) {
        let hook_count = Arc::new(AtomicUsize::new(0));
        let hook_count_cb = Arc::clone(&hook_count);
        std::panic::set_hook(Box::new(move |_| {
            hook_count_cb.fetch_add(1, Ordering::SeqCst);
        }));
        let _ = weft_render::run_with_suppressed_panic_hook("setup", || Ok::<(), &str>(()));

        let (_dir, _entry, program) = load_single_file(
            r#"component App {
                state z = 0
                state x = 1
                view { Button("Boom", on_click: { x = 1 / z }) }
            }"#,
        );
        let mut app = App::new(program);
        let mode_cb = mode.clone();
        app.on_error(move |_| {
            if mode_cb == "string" {
                panic!("{}", format!("error boom {}", 7));
            } else {
                std::panic::panic_any(99_u32);
            }
        });
        let handle = app.handle();
        let (mut core, _) = app.start_core_for_test(None).unwrap();
        let mut host = RecordingHost::new();
        assert!(matches!(
            render_once(&mut core, &mut host),
            RenderOutcome::Continue { .. }
        ));

        assert_eq!(click_button(&mut core, 0), StepOutcome::Exit);
        assert_eq!(hook_count.load(Ordering::SeqCst), 1);

        let err = core.finish(Ok::<(), &str>(())).unwrap_err();
        let expected = if mode == "string" {
            "error handler panicked: error boom 7"
        } else {
            "error handler panicked: unknown panic payload"
        };
        assert!(
            matches!(err, Error::Fatal(ref msg) if msg == expected),
            "{err}"
        );
        assert!(handle.is_closed());
        return;
    }

    for mode in ["string", "non_str"] {
        let output = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "host_tests::subprocess_panicking_error_handler_runs_panic_hook_once_and_ends_with_fatal_error",
            ])
            .env(CHILD, mode)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mode={mode} stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn stop_delivers_all_action_events_before_error_handler_and_returns_that_error() {
    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            state z = 0
            state x = 0
            prop n: int = 0
            prop on_first: action(int)
            prop on_second: action(int)
            view {
                Column {
                    Text("{n}")
                    Button("Go", on_click: {
                        on_first(1)
                        on_second(2)
                        x = 1 / z
                    })
                }
            }
        }"#,
    );
    let mut app = App::new(program);
    let log = Arc::new(Mutex::new(Vec::<String>::new()));

    {
        let log = Arc::clone(&log);
        app.on_event("on_first", move |event, cx| {
            let [HostValue::Int(v)] = event.args() else {
                panic!("expected int arg");
            };
            log.lock().unwrap().push(format!("event:on_first:{v}"));
            cx.set_prop("n", HostValue::Int(10)).unwrap();
        })
        .unwrap();
    }
    {
        let log = Arc::clone(&log);
        app.on_event("on_second", move |event, cx| {
            let [HostValue::Int(v)] = event.args() else {
                panic!("expected int arg");
            };
            log.lock().unwrap().push(format!("event:on_second:{v}"));
            cx.set_prop("n", HostValue::Int(20)).unwrap();
        })
        .unwrap();
    }
    {
        let log = Arc::clone(&log);
        app.on_error(move |err| {
            log.lock().unwrap().push(format!("error:{err}"));
            ErrorFlow::Stop
        });
    }

    let handle = app.handle();
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));

    assert_eq!(click_button(&mut core, 0), StepOutcome::Exit);

    let recorded = log.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            "event:on_first:1",
            "event:on_second:2",
            "error:action error: integer division by zero",
        ]
    );

    let err = core.finish(Ok::<(), &str>(())).unwrap_err();
    assert!(matches!(
        err,
        Error::Runtime(RuntimeError::Action(ref msg)) if msg == "integer division by zero"
    ));
    assert!(handle.is_closed());
}

#[test]
fn default_printer_formats_each_non_fatal_error_with_exact_cli_bytes() {
    let dir = UniqueTempDir::new_in(&env::temp_dir());
    let entry = dir.path.join("app.wf");
    fs::write(
        &entry,
        r#"component App {
            state z = 0
            state bad_frame = 0
            prop items: list<int> = []
            view {
                Column {
                    if bad_frame > 0 {
                        Row(width: 1 / z)
                    } else {
                        Text("ok")
                    }
                    Button("ActionErr", on_click: { z = 1 / z })
                    Button("BreakFrame", on_click: { bad_frame = 1 })
                }
            }
        }"#,
    )
    .unwrap();
    let program = Program::load(&entry).unwrap();
    let mut app = App::new(program);
    app.watch_sources();
    let handle = app.handle();

    let captured = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (mut core, _) = app
        .start_core_for_test(Some(Arc::clone(&captured)))
        .unwrap();
    let mut host = RecordingHost::new();

    // Frame 1 succeeds.
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    assert!(captured.lock().unwrap().is_empty());

    // 1. RuntimeError::Action
    assert_eq!(click_button(&mut core, 0), StepOutcome::Continue);
    let action_bytes = std::mem::take(&mut *captured.lock().unwrap());
    assert_eq!(action_bytes, b"action error: integer division by zero\n");

    // 2. RuntimeError::Frame (after first frame)
    assert_eq!(click_button(&mut core, 1), StepOutcome::Continue);
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    let frame_bytes = std::mem::take(&mut *captured.lock().unwrap());
    assert_eq!(
        frame_bytes,
        b"frame evaluation error: integer division by zero\n"
    );

    // 3. RuntimeError::HostWrite
    handle
        .patch(
            "items",
            vec![PatchOp::Remove {
                path: vec![],
                index: 3,
            }],
        )
        .unwrap();
    assert_eq!(
        core.on_wake(),
        WakeOutcome::Continue {
            needs_redraw: false
        }
    );
    let write_bytes = std::mem::take(&mut *captured.lock().unwrap());
    let write_text = String::from_utf8(write_bytes).unwrap();
    assert!(
        write_text.starts_with("host write failed: items: ") && write_text.ends_with('\n'),
        "{write_text}"
    );
    assert_eq!(write_text.lines().count(), 1);

    // 4. RuntimeError::Reload (candidate with failing default)
    let bad_reload_analysis = weft_compiler::analyze_source(
        "record Bad { r: int = 1 / (2 - 2) }\ncomponent App { view { Text(\"hi\") } }\n",
    );
    let bad_rev = Revision::new(
        entry.clone(),
        Arc::new(bad_reload_analysis.program.unwrap()),
    )
    .unwrap();
    core.coordinator_mut()
        .accept_reload(ReloadUpdate::Ready(bad_rev));
    let _ = render_once(&mut core, &mut host);
    let reload_bytes = std::mem::take(&mut *captured.lock().unwrap());
    let reload_text = String::from_utf8(reload_bytes).unwrap();
    assert!(
        reload_text.starts_with("reload failed: "),
        "unexpected reload output: {reload_text}"
    );

    // 5. Error::Watch(LoadError::Diagnostics)
    let broken_path = dir.path.join("broken.wf");
    fs::write(&broken_path, "component A { view { Text(missing) } }\n").unwrap();
    let Error::Load(diag_load_err) = Program::load(&broken_path).err().unwrap() else {
        panic!("expected diagnostics");
    };
    let expected_diag = format!(
        "{}:1:27: error[name.undefined]: undefined identifier `missing`\n",
        broken_path.display()
    );
    assert_eq!(
        core.accept_watch_result(Err(diag_load_err)),
        ReloadReceiveOutcome::Updated
    );
    let watch_diag_bytes = std::mem::take(&mut *captured.lock().unwrap());
    assert_eq!(String::from_utf8(watch_diag_bytes).unwrap(), expected_diag);

    // 6. Error::Watch(LoadError::Unreadable) with CR/LF escaped.
    assert_eq!(
        core.accept_watch_result(Err(LoadError::Unreadable {
            path: PathBuf::from("a\nb.wf"),
            error: io::Error::other("line1\r\nline2"),
        })),
        ReloadReceiveOutcome::Updated
    );
    let watch_unreadable = std::mem::take(&mut *captured.lock().unwrap());
    assert_eq!(
        watch_unreadable,
        b"error: failed to read `a\\nb.wf`: line1\\r\\nline2\n"
    );

    // 7. Error::Watch(LoadError::NoComponent) with CR/LF escaped.
    assert_eq!(
        core.accept_watch_result(Err(LoadError::NoComponent {
            path: PathBuf::from("empty\nfile.wf"),
        })),
        ReloadReceiveOutcome::Updated
    );
    let watch_no_comp = std::mem::take(&mut *captured.lock().unwrap());
    assert_eq!(
        watch_no_comp,
        b"error: no component found in `empty\\nfile.wf`\n"
    );

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn stale_index_click_after_applied_insert_patches_clicked_item_by_id() {
    let (_dir, _entry, program) = load_single_file(
        r#"record Item { id: int, title: string, done: bool = false }
        component App {
            prop items: list<Item> = []
            prop on_toggle: action(int, bool)
            view {
                Column {
                    for item in items key item.id {
                        Row {
                            Button(
                                item.title,
                                on_click: { on_toggle(item.id, !item.done) }
                            )
                            if item.done {
                                Text("done")
                            } else {
                                Text("open")
                            }
                        }
                    }
                }
            }
        }"#,
    );

    #[derive(Clone)]
    struct Item {
        id: i64,
        title: String,
        done: bool,
    }
    fn item_val(item: &Item) -> HostValue {
        HostValue::Record(vec![
            ("id".into(), HostValue::Int(item.id)),
            ("title".into(), HostValue::String(item.title.clone())),
            ("done".into(), HostValue::Bool(item.done)),
        ])
    }

    let initial_items = vec![
        Item {
            id: 1,
            title: "A".into(),
            done: false,
        },
        Item {
            id: 2,
            title: "B".into(),
            done: false,
        },
    ];
    let host_copy = Arc::new(Mutex::new(initial_items.clone()));

    let mut app = App::new(program);
    app.set_prop(
        "items",
        HostValue::List(initial_items.iter().map(item_val).collect()),
    )
    .unwrap();
    {
        let host_copy = Arc::clone(&host_copy);
        app.on_event("on_toggle", move |event, cx| {
            let [HostValue::Int(id), HostValue::Bool(done)] = event.args() else {
                panic!("unexpected args");
            };
            let mut list = host_copy.lock().unwrap();
            let index = list.iter().position(|item| item.id == *id).unwrap();
            let op = PatchOp::Set {
                path: vec![PathStep::Index(index), PathStep::Field("done".into())],
                value: HostValue::Bool(*done),
            };
            cx.patch("items", vec![op]).unwrap();
            list[index].done = *done;
        })
        .unwrap();
    }

    let handle = app.handle();
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();

    // Frame 1 renders [A, B]. Button 0 is A (id=1).
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    assert_eq!(frame_texts(&host.presented), vec!["A", "open", "B", "open"]);

    // Insert C at the front and apply via wake BEFORE another frame renders.
    let item_c = Item {
        id: 3,
        title: "C".into(),
        done: false,
    };
    {
        let mut list = host_copy.lock().unwrap();
        handle
            .patch(
                "items",
                vec![PatchOp::Insert {
                    path: vec![],
                    index: 0,
                    value: item_val(&item_c),
                }],
            )
            .unwrap();
        list.insert(0, item_c);
    }
    assert_eq!(core.on_wake(), WakeOutcome::Continue { needs_redraw: true });

    // Click button 0 of the OLD frame (which was A, id=1).
    // Handler looks up id=1 in host_copy [C, A, B] -> index 1, and toggles A, not C!
    assert_eq!(click_button(&mut core, 0), StepOutcome::Continue);

    // Frame 2 reflects [C:open, A:done, B:open].
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    assert_eq!(
        frame_texts(&host.presented),
        vec!["C", "open", "A", "done", "B", "open"]
    );

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn stale_index_click_after_failed_front_insert_stops_patch_and_keeps_b_unchanged() {
    let (_dir, _entry, program) = load_single_file(
        r#"record Item { id: int, title: string, pad: string = "", done: bool = false }
        component App {
            prop filler1: string = ""
            prop filler2: string = ""
            prop filler3: string = ""
            prop filler4: string = ""
            prop items: list<Item> = []
            prop on_toggle: action(int, bool)
            view {
                Column {
                    for item in items key item.id {
                        Row {
                            Button(
                                item.title,
                                on_click: { on_toggle(item.id, !item.done) }
                            )
                            if item.done {
                                Text("done")
                            } else {
                                Text("open")
                            }
                        }
                    }
                }
            }
        }"#,
    );

    #[derive(Clone)]
    struct Item {
        id: i64,
        title: String,
        pad: String,
        done: bool,
    }
    fn item_val(item: &Item) -> HostValue {
        HostValue::Record(vec![
            ("id".into(), HostValue::Int(item.id)),
            ("title".into(), HostValue::String(item.title.clone())),
            ("pad".into(), HostValue::String(item.pad.clone())),
            ("done".into(), HostValue::Bool(item.done)),
        ])
    }

    let initial_items = vec![
        Item {
            id: 1,
            title: "A".into(),
            pad: String::new(),
            done: false,
        },
        Item {
            id: 2,
            title: "B".into(),
            pad: String::new(),
            done: false,
        },
    ];
    let host_copy = Arc::new(Mutex::new(initial_items.clone()));
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));

    let mut app = App::new(program);
    // Fill ~3.6 MiB of the 4 MiB root instance string budget with 4 distinct <1 MiB strings.
    let chunk = "x".repeat(900 * 1024);
    app.set_prop("filler1", HostValue::String(chunk.clone()))
        .unwrap();
    app.set_prop("filler2", HostValue::String(chunk.clone()))
        .unwrap();
    app.set_prop("filler3", HostValue::String(chunk.clone()))
        .unwrap();
    app.set_prop("filler4", HostValue::String(chunk)).unwrap();
    app.set_prop(
        "items",
        HostValue::List(initial_items.iter().map(item_val).collect()),
    )
    .unwrap();
    {
        let host_copy = Arc::clone(&host_copy);
        app.on_event("on_toggle", move |event, cx| {
            let [HostValue::Int(id), HostValue::Bool(done)] = event.args() else {
                panic!("unexpected args");
            };
            let list = host_copy.lock().unwrap();
            // Host's optimistic copy is [C, A, B], so A (id=1) is at index 1 — which is B in engine!
            let index = list.iter().position(|item| item.id == *id).unwrap();
            assert_eq!(index, 1);
            let op = PatchOp::Set {
                path: vec![PathStep::Index(index), PathStep::Field("done".into())],
                value: HostValue::Bool(*done),
            };
            cx.patch("items", vec![op]).unwrap();
        })
        .unwrap();
    }
    {
        let errors = Arc::clone(&errors);
        app.on_error(move |err| {
            errors.lock().unwrap().push(err.to_string());
            ErrorFlow::Continue
        });
    }

    let handle = app.handle();
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();

    // Frame 1 renders [A, B].
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    assert_eq!(frame_texts(&host.presented), vec!["A", "open", "B", "open"]);

    // Queue an insert at the front with a 900 KiB string: passes call-time checks (<1 MiB),
    // but exceeds the 4 MiB root instance string budget when it applies!
    let item_c = Item {
        id: 3,
        title: "C".into(),
        pad: "y".repeat(900 * 1024),
        done: false,
    };
    {
        let mut list = host_copy.lock().unwrap();
        handle
            .patch(
                "items",
                vec![PatchOp::Insert {
                    path: vec![],
                    index: 0,
                    value: item_val(&item_c),
                }],
            )
            .unwrap();
        list.insert(0, item_c);
    }

    // Drain applies the insert -> fails when applied and stops patches to `items`.
    assert_eq!(
        core.on_wake(),
        WakeOutcome::Continue {
            needs_redraw: false
        }
    );
    assert_eq!(errors.lock().unwrap().len(), 1);
    assert!(errors.lock().unwrap()[0].starts_with("host write failed: items: "));

    // Click A (button 0 of old frame). Handler computes index 1 from host_copy [C, A, B]
    // and queues Set [1].done = true. Because patches to `items` are stopped, the patch fails
    // without applying and B stays unchanged!
    assert_eq!(click_button(&mut core, 0), StepOutcome::Continue);
    assert_eq!(errors.lock().unwrap().len(), 2);
    assert!(errors.lock().unwrap()[1].starts_with("host write failed: items: "));

    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    assert_eq!(frame_texts(&host.presented), vec!["A", "open", "B", "open"]);

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn watcher_reloads_import_edited_between_program_load_and_start_without_another_save() {
    let dir = UniqueTempDir::new_in(&env::temp_dir());
    let entry = dir.path.join("app.wf");
    let styles = dir.path.join("styles.wf");
    fs::write(
        &entry,
        r#"import "./styles.wf" { card }
        component App { view { Column.use(card) { Text("hello") } } }"#,
    )
    .unwrap();
    fs::write(&styles, "pub style card { bg: #112233 }\n").unwrap();

    // Load records the initial baseline of entry + styles.wf.
    let program = Program::load(&entry).unwrap();

    // Edit the imported file BEFORE starting the core and watcher.
    fs::write(&styles, "pub style card { bg: #aabbcc }\n").unwrap();

    let mut app = App::new(program);
    app.watch_sources();
    let (mut core, watch) = app.start_core_for_test(None).unwrap();

    let (wake_tx, wake_rx) = mpsc::channel();
    let watcher = watch
        .unwrap()
        .start(move || wake_tx.send(()).is_ok())
        .unwrap();
    core.set_watcher(watcher);

    let mut host = RecordingHost::new();
    // Frame 1 renders the originally loaded style (#112233).
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    assert!(
        matches!(host.presented.commands()[0], PaintCommand::FillRoundedRect { color, .. } if color == Color::from_rgb8(0x11, 0x22, 0x33)),
        "expected initial #112233 before reload"
    );

    // Without saving again, the watcher detects the edit made between load and start.
    wake_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(core.receive_reload(), ReloadReceiveOutcome::Updated);

    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    assert!(
        matches!(host.presented.commands()[0], PaintCommand::FillRoundedRect { color, .. } if color == Color::from_rgb8(0xaa, 0xbb, 0xcc)),
        "expected reloaded #aabbcc without a second save"
    );

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn watcher_reports_diagnostic_for_import_edited_between_program_load_and_start() {
    let dir = UniqueTempDir::new_in(&env::temp_dir());
    let entry = dir.path.join("app.wf");
    let styles = dir.path.join("styles.wf");
    fs::write(
        &entry,
        r#"import "./styles.wf" { card }
        component App { view { Column.use(card) { Text("hello") } } }"#,
    )
    .unwrap();
    fs::write(&styles, "pub style card { bg: #112233 }\n").unwrap();

    // Load records the valid baseline.
    let program = Program::load(&entry).unwrap();

    // Break the imported file BEFORE starting the core and watcher.
    fs::write(&styles, "pub style card { bg: #zzz }\n").unwrap();

    let seen_watch_diag = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut app = App::new(program);
    app.watch_sources();
    {
        let seen_watch_diag = Arc::clone(&seen_watch_diag);
        app.on_error(move |err| {
            assert!(!err.is_fatal());
            if let Error::Watch(LoadError::Diagnostics(diags)) = err {
                seen_watch_diag.lock().unwrap().push(diags.to_string());
            }
            ErrorFlow::Continue
        });
    }
    let (mut core, watch) = app.start_core_for_test(None).unwrap();

    let (wake_tx, wake_rx) = mpsc::channel();
    let watcher = watch
        .unwrap()
        .start(move || wake_tx.send(()).is_ok())
        .unwrap();
    core.set_watcher(watcher);

    // Without saving again, the watcher reports the broken edit.
    wake_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(core.receive_reload(), ReloadReceiveOutcome::Updated);

    let reports = seen_watch_diag.lock().unwrap();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].contains("styles.wf"), "{}", reports[0]);

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn reload_updates_schema_for_handles_only_after_frame_commits() {
    let dir = UniqueTempDir::new_in(&env::temp_dir());
    let entry = dir.path.join("app.wf");
    fs::write(
        &entry,
        r#"component App {
            prop a: int = 1
            view { Text("{a}") }
        }"#,
    )
    .unwrap();
    let program = Program::load(&entry).unwrap();
    let mut app = App::new(program);
    app.watch_sources();
    let handle = app.handle();
    let (mut core, mut watch) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();

    // Frame 1 commits generation 0 (has prop `a`, not `b`).
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    assert!(matches!(
        handle.set_prop("b", HostValue::Int(2)),
        Err(HostError::UnknownProp { .. })
    ));

    // Edit to add prop `b`, accept reload, but present with NeedsRedraw (uncommitted).
    fs::write(
        &entry,
        r#"component App {
            prop a: int = 1
            prop b: int = 2
            view { Text("{a}:{b}") }
        }"#,
    )
    .unwrap();
    let rev = watch.as_mut().unwrap().poll().unwrap().unwrap();
    core.coordinator_mut()
        .accept_reload(ReloadUpdate::Ready(rev));
    host.status = FrameStatus::NeedsRedraw;
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            needs_redraw: true,
            ..
        }
    ));
    // Still uncommitted, so `b` is still rejected at call time.
    assert!(matches!(
        handle.set_prop("b", HostValue::Int(9)),
        Err(HostError::UnknownProp { .. })
    ));

    // Now present succeeds (Rendered): schema updates immediately so `b` is accepted!
    host.status = FrameStatus::Rendered;
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    handle.set_prop("b", HostValue::Int(9)).unwrap();
    assert_eq!(core.on_wake(), WakeOutcome::Continue { needs_redraw: true });
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue { .. }
    ));
    assert_eq!(frame_texts(&host.presented), vec!["1:9"]);

    core.finish(Ok::<(), &str>(())).unwrap();
}

// ---------------------------------------------------------------------------
// WP3: key translation, filtering, HostCore::on_key_pressed, and closing
// ---------------------------------------------------------------------------

#[test]
fn key_translation_covers_named_keys_other_text_repeat_and_modifiers() {
    let named_cases = [
        (NamedKey::Tab, EngineKey::Tab),
        (NamedKey::Enter, EngineKey::Enter),
        (NamedKey::Space, EngineKey::Space),
        (NamedKey::Escape, EngineKey::Escape),
        (NamedKey::ArrowLeft, EngineKey::ArrowLeft),
        (NamedKey::ArrowRight, EngineKey::ArrowRight),
        (NamedKey::Home, EngineKey::Home),
        (NamedKey::End, EngineKey::End),
        (NamedKey::Backspace, EngineKey::Backspace),
        (NamedKey::Delete, EngineKey::Delete),
        (NamedKey::Process, EngineKey::Process),
    ];
    for (winit_named, expected) in named_cases {
        let translated = translate_key_input(
            ElementState::Pressed,
            false,
            &WinitKey::Named(winit_named),
            None,
            false,
            ModifiersState::empty(),
        )
        .expect("pressed non-synthetic key should translate");
        assert_eq!(
            translated,
            KeyPress {
                key: expected,
                text: None,
                modifiers: EngineModifiers::default(),
                repeat: false,
            }
        );
    }

    // Other keys: unmapped NamedKeys, Character, Dead, Unidentified all map to Key::Other.
    let other_keys = [
        WinitKey::Named(NamedKey::ArrowUp),
        WinitKey::Named(NamedKey::ArrowDown),
        WinitKey::Named(NamedKey::PageUp),
        WinitKey::Named(NamedKey::PageDown),
        WinitKey::Character("a".into()),
        WinitKey::Character(" ".into()),
        WinitKey::Dead(Some('~')),
        WinitKey::Unidentified(NativeKey::Unidentified),
    ];
    for logical in other_keys {
        let translated = translate_key_input(
            ElementState::Pressed,
            false,
            &logical,
            Some("x"),
            true,
            ModifiersState::SHIFT | ModifiersState::ALT,
        )
        .expect("other pressed key should translate");
        assert_eq!(
            translated,
            KeyPress {
                key: EngineKey::Other,
                text: Some("x".into()),
                modifiers: EngineModifiers {
                    shift: true,
                    ctrl: false,
                    alt: true,
                    super_key: false,
                },
                repeat: true,
            }
        );
    }

    // Space keeps its reported text (including non-space dead-key text) and repeat flag.
    let space_with_text = translate_key_input(
        ElementState::Pressed,
        false,
        &WinitKey::Named(NamedKey::Space),
        Some(" "),
        true,
        ModifiersState::CONTROL | ModifiersState::SUPER,
    )
    .expect("space should translate");
    assert_eq!(
        space_with_text,
        KeyPress {
            key: EngineKey::Space,
            text: Some(" ".into()),
            modifiers: EngineModifiers {
                shift: false,
                ctrl: true,
                alt: false,
                super_key: true,
            },
            repeat: true,
        }
    );

    // Every individual modifier flag and all combined.
    assert_eq!(
        translate_modifiers(ModifiersState::empty()),
        EngineModifiers::default()
    );
    assert_eq!(
        translate_modifiers(ModifiersState::SHIFT),
        EngineModifiers {
            shift: true,
            ..Default::default()
        }
    );
    assert_eq!(
        translate_modifiers(ModifiersState::CONTROL),
        EngineModifiers {
            ctrl: true,
            ..Default::default()
        }
    );
    assert_eq!(
        translate_modifiers(ModifiersState::ALT),
        EngineModifiers {
            alt: true,
            ..Default::default()
        }
    );
    assert_eq!(
        translate_modifiers(ModifiersState::SUPER),
        EngineModifiers {
            super_key: true,
            ..Default::default()
        }
    );
    assert_eq!(
        translate_modifiers(
            ModifiersState::SHIFT
                | ModifiersState::CONTROL
                | ModifiersState::ALT
                | ModifiersState::SUPER
        ),
        EngineModifiers {
            shift: true,
            ctrl: true,
            alt: true,
            super_key: true,
        }
    );
}

#[test]
fn key_filter_ignores_releases_and_synthetic_presses() {
    let keys = [
        WinitKey::Named(NamedKey::Escape),
        WinitKey::Named(NamedKey::Tab),
        WinitKey::Named(NamedKey::Enter),
        WinitKey::Named(NamedKey::Space),
        WinitKey::Character("a".into()),
    ];
    for key in &keys {
        // Releases are ignored regardless of is_synthetic.
        assert_eq!(
            translate_key_input(
                ElementState::Released,
                false,
                key,
                Some("a"),
                false,
                ModifiersState::SHIFT,
            ),
            None
        );
        assert_eq!(
            translate_key_input(
                ElementState::Released,
                true,
                key,
                Some("a"),
                false,
                ModifiersState::empty(),
            ),
            None
        );
        // Synthetic presses are ignored.
        assert_eq!(
            translate_key_input(
                ElementState::Pressed,
                true,
                key,
                Some("a"),
                false,
                ModifiersState::empty(),
            ),
            None
        );
    }
}

#[test]
fn host_core_on_key_pressed_orders_events_errors_exit_and_writes_like_click() {
    let src = r#"component App {
        prop status: string = "init"
        prop on_fire: action(string)
        state zero: int = 0
        view {
            Column {
                Text("{status}")
                Button("boom", on_click: {
                    on_fire("payload")
                    zero = 1 / zero
                })
            }
        }
    }"#;

    // Case 1: Event delivers first and queues a write, then buffered RuntimeError::Action is
    // reported, then the queued write drains before returning Continue with needs_redraw = true.
    {
        let (_dir, _entry, program) = load_single_file(src);
        let mut app = App::new(program);
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let log_ev = Arc::clone(&log);
        app.on_event("on_fire", move |ev, cx| {
            let arg = match ev.args() {
                [HostValue::String(s)] => s.as_str(),
                _ => "unexpected",
            };
            log_ev.lock().unwrap().push(format!("event:{arg}"));
            cx.set_prop("status", HostValue::String("from-key-event".into()))
                .unwrap();
        })
        .unwrap();
        let log_err = Arc::clone(&log);
        app.on_error(move |err| {
            assert!(matches!(err, Error::Runtime(RuntimeError::Action(_))));
            log_err.lock().unwrap().push("error:action".into());
            ErrorFlow::Continue
        });

        let (mut core, _) = app.start_core_for_test(None).unwrap();
        let mut host = RecordingHost::new();
        assert!(matches!(
            render_once(&mut core, &mut host),
            RenderOutcome::Continue { .. }
        ));

        let tab = KeyPress {
            key: EngineKey::Tab,
            text: None,
            modifiers: EngineModifiers::default(),
            repeat: false,
        };
        assert_eq!(
            core.on_key_pressed(&tab),
            KeyStepOutcome {
                step: StepOutcome::Continue,
                consumed: true,
                needs_redraw: true,
            }
        );

        let enter = KeyPress {
            key: EngineKey::Enter,
            text: None,
            modifiers: EngineModifiers::default(),
            repeat: false,
        };
        assert_eq!(
            core.on_key_pressed(&enter),
            KeyStepOutcome {
                step: StepOutcome::Continue,
                consumed: true,
                needs_redraw: true,
            }
        );
        assert_eq!(
            *log.lock().unwrap(),
            vec!["event:payload".to_string(), "error:action".to_string()]
        );

        // The write queued by the event handler already drained at step 5.
        assert!(matches!(
            render_once(&mut core, &mut host),
            RenderOutcome::Continue { .. }
        ));
        assert_eq!(frame_texts(&host.presented), vec!["from-key-event", "boom"]);
        core.finish(Ok::<(), &str>(())).unwrap();
    }

    // Case 2: ErrorFlow::Stop stops after delivering the event and returns the action error.
    {
        let (_dir, _entry, program) = load_single_file(src);
        let mut app = App::new(program);
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let log_ev = Arc::clone(&log);
        app.on_event("on_fire", move |_, _| {
            log_ev.lock().unwrap().push("event".into());
        })
        .unwrap();
        let log_err = Arc::clone(&log);
        app.on_error(move |_| {
            log_err.lock().unwrap().push("error-stop".into());
            ErrorFlow::Stop
        });

        let (mut core, _) = app.start_core_for_test(None).unwrap();
        let mut host = RecordingHost::new();
        let _ = render_once(&mut core, &mut host);

        let _ = core.on_key_pressed(&KeyPress {
            key: EngineKey::Tab,
            text: None,
            modifiers: EngineModifiers::default(),
            repeat: false,
        });
        let outcome = core.on_key_pressed(&KeyPress {
            key: EngineKey::Space,
            text: Some(" ".into()),
            modifiers: EngineModifiers::default(),
            repeat: false,
        });
        assert_eq!(
            outcome,
            KeyStepOutcome {
                step: StepOutcome::Exit,
                consumed: true,
                needs_redraw: false,
            }
        );
        assert_eq!(
            *log.lock().unwrap(),
            vec!["event".to_string(), "error-stop".to_string()]
        );
        let err = core.finish(Ok::<(), &str>(())).unwrap_err();
        assert!(matches!(err, Error::Runtime(RuntimeError::Action(_))));
    }

    // Case 3: cx.exit() during event delivery still reports the buffered action error before
    // exiting cleanly with Ok(()).
    {
        let (_dir, _entry, program) = load_single_file(src);
        let mut app = App::new(program);
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let log_ev = Arc::clone(&log);
        app.on_event("on_fire", move |_, cx| {
            log_ev.lock().unwrap().push("event-exit".into());
            cx.exit();
        })
        .unwrap();
        let log_err = Arc::clone(&log);
        app.on_error(move |_| {
            log_err.lock().unwrap().push("error-continue".into());
            ErrorFlow::Continue
        });

        let (mut core, _) = app.start_core_for_test(None).unwrap();
        let mut host = RecordingHost::new();
        let _ = render_once(&mut core, &mut host);

        let _ = core.on_key_pressed(&KeyPress {
            key: EngineKey::Tab,
            text: None,
            modifiers: EngineModifiers::default(),
            repeat: false,
        });
        let outcome = core.on_key_pressed(&KeyPress {
            key: EngineKey::Enter,
            text: None,
            modifiers: EngineModifiers::default(),
            repeat: false,
        });
        assert_eq!(
            outcome,
            KeyStepOutcome {
                step: StepOutcome::Exit,
                consumed: true,
                needs_redraw: false,
            }
        );
        assert_eq!(
            *log.lock().unwrap(),
            vec!["event-exit".to_string(), "error-continue".to_string()]
        );
        core.finish(Ok::<(), &str>(())).unwrap();
    }
}

#[test]
fn closing_decision_closes_only_on_unconsumed_escape_with_exit_on_escape() {
    // Direct truth table for `should_close_on_key`.
    assert!(should_close_on_key(true, EngineKey::Escape, false));
    assert!(!should_close_on_key(true, EngineKey::Escape, true));
    assert!(!should_close_on_key(false, EngineKey::Escape, false));
    assert!(!should_close_on_key(false, EngineKey::Escape, true));
    assert!(!should_close_on_key(true, EngineKey::Other, false));
    assert!(!should_close_on_key(true, EngineKey::Enter, false));
    assert!(!should_close_on_key(true, EngineKey::Tab, true));

    // End-to-end sequence through translation + HostCore::on_key_pressed + should_close_on_key.
    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            view { Button("ok") }
        }"#,
    );
    let app = App::new(program);
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();
    let _ = render_once(&mut core, &mut host);

    let esc_fresh = translate_key_input(
        ElementState::Pressed,
        false,
        &WinitKey::Named(NamedKey::Escape),
        None,
        false,
        ModifiersState::empty(),
    )
    .unwrap();
    let esc_repeat = translate_key_input(
        ElementState::Pressed,
        false,
        &WinitKey::Named(NamedKey::Escape),
        None,
        true,
        ModifiersState::empty(),
    )
    .unwrap();
    let tab = translate_key_input(
        ElementState::Pressed,
        false,
        &WinitKey::Named(NamedKey::Tab),
        None,
        false,
        ModifiersState::empty(),
    )
    .unwrap();

    // 1. Nothing focused + fresh Escape -> unconsumed -> closes iff exit_on_escape is on.
    let out = core.on_key_pressed(&esc_fresh);
    assert_eq!(
        out,
        KeyStepOutcome {
            step: StepOutcome::Continue,
            consumed: false,
            needs_redraw: false,
        }
    );
    assert!(should_close_on_key(true, esc_fresh.key, out.consumed));
    assert!(!should_close_on_key(false, esc_fresh.key, out.consumed));

    // 2. Focus button with Tab -> first Escape clears focus (consumed -> does NOT close).
    let tab_out = core.on_key_pressed(&tab);
    assert_eq!(
        tab_out,
        KeyStepOutcome {
            step: StepOutcome::Continue,
            consumed: true,
            needs_redraw: true,
        }
    );
    let blur_out = core.on_key_pressed(&esc_fresh);
    assert_eq!(
        blur_out,
        KeyStepOutcome {
            step: StepOutcome::Continue,
            consumed: true,
            needs_redraw: true,
        }
    );
    assert!(!should_close_on_key(true, esc_fresh.key, blur_out.consumed));
    assert!(!should_close_on_key(
        false,
        esc_fresh.key,
        blur_out.consumed
    ));

    // 3. Repeated Escape after blur is consumed -> does NOT close.
    let rep_out = core.on_key_pressed(&esc_repeat);
    assert_eq!(
        rep_out,
        KeyStepOutcome {
            step: StepOutcome::Continue,
            consumed: true,
            needs_redraw: false,
        }
    );
    assert!(!should_close_on_key(true, esc_repeat.key, rep_out.consumed));

    // 4. Next fresh Escape with nothing focused -> unconsumed -> closes iff exit_on_escape is on.
    let second_esc_out = core.on_key_pressed(&esc_fresh);
    assert_eq!(
        second_esc_out,
        KeyStepOutcome {
            step: StepOutcome::Continue,
            consumed: false,
            needs_redraw: false,
        }
    );
    assert!(should_close_on_key(
        true,
        esc_fresh.key,
        second_esc_out.consumed
    ));
    assert!(!should_close_on_key(
        false,
        esc_fresh.key,
        second_esc_out.consumed
    ));

    core.finish(Ok::<(), &str>(())).unwrap();
}

// ---------------------------------------------------------------------------
// WP5a host tests: CoreRedrawHost text queries, cursor decision, presses
// ---------------------------------------------------------------------------

#[test]
fn core_redraw_host_delegates_all_four_text_queries() {
    struct SpyRedrawHost {
        width_calls: usize,
        caret_calls: usize,
        boundary_calls: usize,
        spans_calls: usize,
    }

    impl TextQuery for SpyRedrawHost {
        fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
            self.width_calls += 1;
            FakeTextQuery.line_width(text, font_size, weight)
        }

        fn line_caret_x(
            &mut self,
            text: &str,
            font_size: f32,
            weight: FontWeight,
            byte: usize,
        ) -> f32 {
            self.caret_calls += 1;
            FakeTextQuery.line_caret_x(text, font_size, weight, byte)
        }

        fn line_boundary_at(
            &mut self,
            text: &str,
            font_size: f32,
            weight: FontWeight,
            x: f32,
        ) -> Option<usize> {
            self.boundary_calls += 1;
            FakeTextQuery.line_boundary_at(text, font_size, weight, x)
        }

        fn line_spans(
            &mut self,
            text: &str,
            font_size: f32,
            weight: FontWeight,
            range: Range<usize>,
        ) -> Vec<(f32, f32)> {
            self.spans_calls += 1;
            FakeTextQuery.line_spans(text, font_size, weight, range)
        }
    }

    impl RedrawHost for SpyRedrawHost {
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
            _: &DisplayList,
            _: Color,
            _: f64,
        ) -> Result<FrameStatus, String> {
            Ok(FrameStatus::Rendered)
        }
    }

    let mut spy = SpyRedrawHost {
        width_calls: 0,
        caret_calls: 0,
        boundary_calls: 0,
        spans_calls: 0,
    };
    let (w, cx, boundary, spans) = delegate_text_queries_through_core_host(
        &mut spy,
        "A é",
        16.0,
        FontWeight::Regular,
        2,
        15.0,
        1..4,
    );
    assert_eq!(spy.width_calls, 1);
    assert_eq!(spy.caret_calls, 1);
    assert_eq!(spy.boundary_calls, 1);
    assert_eq!(spy.spans_calls, 1);
    assert_eq!(w, 24.0);
    assert_eq!(cx, 16.0);
    assert_eq!(boundary, Some(2));
    assert_eq!(spans, vec![(8.0, 24.0)]);
}

#[test]
fn cursor_decision_maps_targets_deduplicates_updates_and_resets_on_clear() {
    assert_eq!(cursor_icon_for(PointerCursor::Default), CursorIcon::Default);
    assert_eq!(cursor_icon_for(PointerCursor::Pointer), CursorIcon::Pointer);
    assert_eq!(cursor_icon_for(PointerCursor::Text), CursorIcon::Text);

    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            state draft: string = "hi"
            view {
                Column(gap: 20) {
                    TextInput(bind: draft)
                    Button("Go")
                }
            }
        }"#,
    );
    let app = App::new(program);
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();
    let _ = render_once(&mut core, &mut host);

    let rects = core.coordinator().hit_button_rects();
    assert_eq!(rects.len(), 2);
    let input_rect = rects[0];
    let btn_rect = rects[1];

    let mut tracker = CursorTracker::default();
    // Initial empty space: already Default -> no set_cursor call.
    assert_eq!(tracker.update(core.coordinator().pointer_cursor()), None);

    // Move onto TextInput -> Text cursor once, moving again inside input -> no duplicate call.
    core.coordinator_mut().on_cursor_moved(
        f64::from(input_rect.x + 10.0),
        f64::from(input_rect.y + 10.0),
        1.0,
    );
    assert_eq!(
        tracker.update(core.coordinator().pointer_cursor()),
        Some(CursorIcon::Text)
    );
    core.coordinator_mut().on_cursor_moved(
        f64::from(input_rect.x + 20.0),
        f64::from(input_rect.y + 10.0),
        1.0,
    );
    assert_eq!(tracker.update(core.coordinator().pointer_cursor()), None);

    // Move onto Button -> Pointer cursor.
    core.coordinator_mut().on_cursor_moved(
        f64::from(btn_rect.x + btn_rect.width * 0.5),
        f64::from(btn_rect.y + btn_rect.height * 0.5),
        1.0,
    );
    assert_eq!(
        tracker.update(core.coordinator().pointer_cursor()),
        Some(CursorIcon::Pointer)
    );
    assert_eq!(tracker.update(core.coordinator().pointer_cursor()), None);

    // clear_pointer resets to Default once, and repeating clear_pointer does not re-emit.
    let _ = core.coordinator_mut().clear_pointer();
    assert_eq!(
        tracker.update(core.coordinator().pointer_cursor()),
        Some(CursorIcon::Default)
    );
    assert_eq!(tracker.update(core.coordinator().pointer_cursor()), None);

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn host_core_press_with_none_query_focuses_input_and_leaves_caret_at_end() {
    struct NoneQuery {
        calls: usize,
    }
    impl TextQuery for NoneQuery {
        fn line_width(&mut self, _: &str, _: f32, _: FontWeight) -> f32 {
            0.0
        }
        fn line_caret_x(&mut self, _: &str, _: f32, _: FontWeight, _: usize) -> f32 {
            0.0
        }
        fn line_boundary_at(&mut self, _: &str, _: f32, _: FontWeight, _: f32) -> Option<usize> {
            self.calls += 1;
            None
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

    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            state draft: string = "hello"
            view {
                Column {
                    TextInput(bind: draft)
                    Text(draft)
                }
            }
        }"#,
    );
    let app = App::new(program);
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();
    let _ = render_once(&mut core, &mut host);

    let input_rect = core.coordinator().hit_button_rects()[0];
    core.coordinator_mut().on_cursor_moved(
        f64::from(input_rect.x + 10.0),
        f64::from(input_rect.y + input_rect.height * 0.5),
        1.0,
    );
    let mut query = NoneQuery { calls: 0 };
    assert_eq!(
        core.on_mouse_pressed(1.0, &mut query),
        StepOutcome::Continue
    );
    assert_eq!(query.calls, 1);

    // Since `None` left the caret at the end of "hello", typing "!" appends to give "hello!".
    let out = core.on_key_pressed(&KeyPress {
        key: EngineKey::Other,
        text: Some("!".into()),
        modifiers: EngineModifiers::default(),
        repeat: false,
    });
    assert_eq!(
        out,
        KeyStepOutcome {
            step: StepOutcome::Continue,
            consumed: true,
            needs_redraw: true,
        }
    );
    let _ = render_once(&mut core, &mut host);
    assert_eq!(frame_texts(&host.presented), vec!["hello!"]);

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn host_core_press_refresh_failure_reports_to_error_handler_and_exits_on_stop() {
    let src = r#"component App {
        state z: int = 1
        derived val: int = 10 / z
        view {
            Column {
                TextInput("{val}")
                Button("break", on_click: { z = 0 })
            }
        }
    }"#;

    // Case 1: ErrorFlow::Stop exits from on_mouse_pressed and returns the action error.
    {
        let (_dir, _entry, program) = load_single_file(src);
        let mut app = App::new(program);
        let reported = Arc::new(Mutex::new(0usize));
        let reported_cb = Arc::clone(&reported);
        app.on_error(move |err| {
            assert!(matches!(err, Error::Runtime(RuntimeError::Action(_))));
            *reported_cb.lock().unwrap() += 1;
            ErrorFlow::Stop
        });

        let (mut core, _) = app.start_core_for_test(None).unwrap();
        let mut host = RecordingHost::new();
        let _ = render_once(&mut core, &mut host);

        // Click "break" button (hit index 1) without rendering a new frame.
        assert_eq!(click_button(&mut core, 1), StepOutcome::Continue);

        // Press the TextInput (hit index 0): refresh evaluates `10 / 0` -> Action error -> Stop.
        let input_rect = core.coordinator().hit_button_rects()[0];
        core.coordinator_mut().on_cursor_moved(
            f64::from(input_rect.x + 12.0),
            f64::from(input_rect.y + input_rect.height * 0.5),
            1.0,
        );
        assert_eq!(
            core.on_mouse_pressed(1.0, &mut FakeTextQuery),
            StepOutcome::Exit
        );
        assert_eq!(*reported.lock().unwrap(), 1);
        let err = core.finish(Ok::<(), &str>(())).unwrap_err();
        assert!(matches!(err, Error::Runtime(RuntimeError::Action(_))));
    }

    // Case 2: inline on_change invoking a bound callback then failing delivers the event before
    // reporting the error through HostCore::on_key_pressed.
    {
        let ev_src = r#"component App {
            prop on_edit: action(string)
            state draft: string = "a"
            state zero: int = 0
            view {
                TextInput(draft, on_change: |p| {
                    on_edit(p)
                    zero = 1 / zero
                })
            }
        }"#;
        let (_dir, _entry, program) = load_single_file(ev_src);
        let mut app = App::new(program);
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let log_ev = Arc::clone(&log);
        app.on_event("on_edit", move |ev, _| {
            assert_eq!(ev.args(), &[HostValue::String("ab".to_string())]);
            log_ev.lock().unwrap().push("event".into());
        })
        .unwrap();
        let log_err = Arc::clone(&log);
        app.on_error(move |err| {
            assert!(matches!(err, Error::Runtime(RuntimeError::Action(_))));
            log_err.lock().unwrap().push("error-stop".into());
            ErrorFlow::Stop
        });

        let (mut core, _) = app.start_core_for_test(None).unwrap();
        let mut host = RecordingHost::new();
        let _ = render_once(&mut core, &mut host);

        let _ = core.on_key_pressed(&KeyPress {
            key: EngineKey::Tab,
            text: None,
            modifiers: EngineModifiers::default(),
            repeat: false,
        });
        let outcome = core.on_key_pressed(&KeyPress {
            key: EngineKey::Other,
            text: Some("b".into()),
            modifiers: EngineModifiers::default(),
            repeat: false,
        });
        assert_eq!(
            outcome,
            KeyStepOutcome {
                step: StepOutcome::Exit,
                consumed: true,
                needs_redraw: false,
            }
        );
        assert_eq!(
            *log.lock().unwrap(),
            vec!["event".to_string(), "error-stop".to_string()]
        );
        let err = core.finish(Ok::<(), &str>(())).unwrap_err();
        assert!(matches!(err, Error::Runtime(RuntimeError::Action(_))));
    }
}

// ---------------------------------------------------------------------------
// WP5b host tests: real TextEngine IME/bidi/combining & host IME controller
// ---------------------------------------------------------------------------

struct RealTextHost {
    text_engine: TextEngine,
    status: FrameStatus,
    presented: DisplayList,
}

impl RealTextHost {
    fn new() -> Self {
        Self {
            text_engine: TextEngine::new(),
            status: FrameStatus::Rendered,
            presented: DisplayList::default(),
        }
    }
}

impl TextQuery for RealTextHost {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        self.text_engine.line_width(text, font_size, weight)
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        self.text_engine.line_caret_x(text, font_size, weight, byte)
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        self.text_engine
            .line_boundary_at(text, font_size, weight, x)
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        self.text_engine.line_spans(text, font_size, weight, range)
    }
}

impl RedrawHost for RealTextHost {
    fn poll_device_health(&mut self) -> Result<bool, String> {
        Ok(false)
    }

    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size {
        self.text_engine.measure(text, font_size, weight, max_width)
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

fn input_line_and_underlines(list: &DisplayList) -> (Rect, f32, String, Vec<Rect>) {
    let mut line_info = None;
    let mut underlines = Vec::new();
    let mut after_text = false;
    for cmd in list.commands() {
        match cmd {
            PaintCommand::DrawTextLine {
                rect,
                offset_x,
                text,
                ..
            } => {
                line_info = Some((*rect, *offset_x, text.as_ref().to_owned()));
                after_text = true;
            }
            PaintCommand::FillRoundedRect { rect, radius, .. }
                if after_text && *radius == 0.0 && (rect.height - 1.0).abs() < 1e-4 =>
            {
                underlines.push(*rect);
            }
            PaintCommand::StrokeRoundedRect { .. } => {
                after_text = false;
            }
            _ => {}
        }
    }
    let (rect, offset_x, text) = line_info.expect("DrawTextLine command");
    (rect, offset_x, text, underlines)
}

#[test]
fn real_text_engine_mixed_direction_press_and_preedit_underline_follows_visual_spans() {
    // Mixed-direction line: LTR "ab" + RTL "גד".
    // When preedit "cdאב" is inserted between "ab" and "גד", displayed text is "abcdאבגד":
    //   visual order is `a b [c d] ד ג [ב א]`, so the preedit spans two disjoint visual runs!
    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            state draft: string = "abגד"
            view {
                Column {
                    TextInput(bind: draft).width(320).padding(8).size(16)
                    Text(draft)
                }
            }
        }"#,
    );
    let app = App::new(program);
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RealTextHost::new();
    assert!(matches!(
        core.render(1.0, 560, 380, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));

    let (content_rect, _, initial_line, _) = input_line_and_underlines(&host.presented);
    assert_eq!(initial_line, "abגד");

    // 1. Real-engine press in mixed-direction text: press inside the LTR prefix near boundary
    //    between 'a' and 'b' (or between 'b' and the RTL run), verify caret placement via commit!
    let x_after_ab = host.line_width("ab", 16.0, FontWeight::Regular);
    let x_after_a = host.line_width("a", 16.0, FontWeight::Regular);
    assert!(x_after_a > 0.0 && x_after_ab > x_after_a);

    // Press at the visual boundary between 'a' and 'b' -> caret lands at scalar 1 (after 'a').
    core.coordinator_mut().on_cursor_moved(
        f64::from(content_rect.x + x_after_a),
        f64::from(content_rect.y + content_rect.height * 0.5),
        1.0,
    );
    assert_eq!(core.on_mouse_pressed(1.0, &mut host), StepOutcome::Continue);
    // Move right by 1 scalar to land right between "ab" and "גד" (scalar 2).
    let _ = core.on_key_pressed(&KeyPress {
        key: EngineKey::ArrowRight,
        text: None,
        modifiers: EngineModifiers::default(),
        repeat: false,
    });

    // 2. Start mixed-direction preedit "cdאב" at scalar 2 -> displayed line "abcdאבגד".
    let preedit_ev = ImeEvent::Preedit {
        text: "cdאב".to_string(),
        cursor: Some(2..4),
    };
    assert_eq!(
        core.on_ime_event(&preedit_ev),
        ImeStepOutcome {
            step: StepOutcome::Continue,
            needs_redraw: true,
        }
    );
    assert!(matches!(
        core.render(1.0, 560, 380, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));

    let (rect2, offset_x, displayed, underlines) = input_line_and_underlines(&host.presented);
    assert_eq!(displayed, "abcdאבגד");
    let expected_spans = host.line_spans(&displayed, 16.0, FontWeight::Regular, 2..8);
    assert_eq!(
        expected_spans.len(),
        2,
        "mixed-direction preedit must split into two disjoint visual spans"
    );
    assert!(
        expected_spans[0].1 < expected_spans[1].0,
        "visual spans must have a gap for the intervening RTL suffix"
    );
    assert_eq!(underlines.len(), expected_spans.len());
    for (rect, (lo, hi)) in underlines.iter().zip(expected_spans.iter()) {
        assert!((rect.x - (rect2.x + lo - offset_x)).abs() < 1e-3);
        assert!((rect.width - (hi - lo)).abs() < 1e-3);
        assert!((rect.height - 1.0).abs() < 1e-3);
    }

    // 3. Press inside the visual RTL portion of "abגד" cancels preedit and places caret cleanly.
    let total_w = host.line_width("abגד", 16.0, FontWeight::Regular);
    let rtl_mid_x = x_after_ab + (total_w - x_after_ab) * 0.5;
    core.coordinator_mut().on_cursor_moved(
        f64::from(content_rect.x + rtl_mid_x),
        f64::from(content_rect.y + content_rect.height * 0.5),
        1.0,
    );
    assert_eq!(core.on_mouse_pressed(1.0, &mut host), StepOutcome::Continue);
    // Clear the drain triggered by canceling the preedit, then insert "Z" via keyboard.
    let _ = core.on_key_pressed(&KeyPress {
        key: EngineKey::Other,
        text: Some("Z".into()),
        modifiers: EngineModifiers::default(),
        repeat: false,
    });
    assert!(matches!(
        core.render(1.0, 560, 380, &mut host),
        RenderOutcome::Continue { .. }
    ));
    let rendered = frame_texts(&host.presented);
    assert_eq!(rendered.len(), 1);
    assert!(rendered[0].contains('Z'));
    assert!(rendered[0].starts_with("ab"));

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn real_text_engine_combining_mark_preedit_between_base_and_mark_has_underline() {
    // Base letter 'e' + U+0323 (combining dot below); insert U+0301 (combining acute) between them.
    let (_dir, _entry, program) = load_single_file(
        "component App {\n  state draft: string = \"e\u{0323}\"\n  view { TextInput(bind: draft).width(240).padding(8).size(16) }\n}",
    );
    let app = App::new(program);
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RealTextHost::new();
    assert!(matches!(
        core.render(1.0, 560, 380, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));

    // Focus input (caret at end = 2), move left once -> caret = 1 (between 'e' and U+0323).
    let _ = core.on_key_pressed(&KeyPress {
        key: EngineKey::Tab,
        text: None,
        modifiers: EngineModifiers::default(),
        repeat: false,
    });
    let _ = core.on_key_pressed(&KeyPress {
        key: EngineKey::ArrowLeft,
        text: None,
        modifiers: EngineModifiers::default(),
        repeat: false,
    });

    // Preedit is one combining mark U+0301 -> displayed line "e\u{0301}\u{0323}", preedit range 1..3.
    let preedit_ev = ImeEvent::Preedit {
        text: "\u{0301}".to_string(),
        cursor: None,
    };
    assert_eq!(
        core.on_ime_event(&preedit_ev),
        ImeStepOutcome {
            step: StepOutcome::Continue,
            needs_redraw: true,
        }
    );
    assert!(matches!(
        core.render(1.0, 560, 380, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));

    let (rect, offset_x, displayed, underlines) = input_line_and_underlines(&host.presented);
    assert_eq!(displayed, "e\u{0301}\u{0323}");
    let expected_spans = host.line_spans(&displayed, 16.0, FontWeight::Regular, 1..3);
    assert!(
        !expected_spans.is_empty(),
        "combining-mark preedit inside cluster must produce a span"
    );
    assert_eq!(underlines.len(), expected_spans.len());
    assert!(underlines[0].width > 0.0);
    assert!((underlines[0].height - 1.0).abs() < 1e-3);
    assert!((underlines[0].x - (rect.x + expected_spans[0].0 - offset_x)).abs() < 1e-3);
    assert!((underlines[0].width - (expected_spans[0].1 - expected_spans[0].0)).abs() < 1e-3);

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn ime_translation_and_host_core_on_ime_event_order_events_errors_exit_and_writes() {
    // 1. Translation of every winit::event::Ime variant.
    assert_eq!(translate_ime_event(WinitIme::Enabled), ImeEvent::Enabled);
    assert_eq!(translate_ime_event(WinitIme::Disabled), ImeEvent::Disabled);
    assert_eq!(
        translate_ime_event(WinitIme::Preedit("zhong".to_string(), Some((2, 5)))),
        ImeEvent::Preedit {
            text: "zhong".to_string(),
            cursor: Some(2..5),
        }
    );
    assert_eq!(
        translate_ime_event(WinitIme::Preedit(String::new(), None)),
        ImeEvent::Preedit {
            text: String::new(),
            cursor: None,
        }
    );
    assert_eq!(
        translate_ime_event(WinitIme::Commit("中".to_string())),
        ImeEvent::Commit("中".to_string())
    );

    // 2. HostCore::on_ime_event delivers events, then reports errors, then drains writes, and
    //    honors ErrorFlow::Stop.
    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            prop on_edit: action(string)
            prop echoed: string = ""
            state draft: string = "a"
            state zero: int = 0
            view {
                Column {
                    TextInput(draft, on_change: |p| {
                        on_edit(p)
                        zero = 1 / zero
                    })
                    Text(echoed)
                }
            }
        }"#,
    );
    let mut app = App::new(program);
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let log_ev = Arc::clone(&log);
    app.on_event("on_edit", move |ev, cx| {
        assert_eq!(ev.args(), &[HostValue::String("a中".to_string())]);
        log_ev.lock().unwrap().push("event".into());
        cx.set_prop("echoed", HostValue::String("from-ime".into()))
            .unwrap();
    })
    .unwrap();
    let log_err = Arc::clone(&log);
    app.on_error(move |err| {
        assert!(matches!(err, Error::Runtime(RuntimeError::Action(_))));
        log_err.lock().unwrap().push("error".into());
        ErrorFlow::Continue
    });

    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();
    let _ = render_once(&mut core, &mut host);

    let _ = core.on_key_pressed(&KeyPress {
        key: EngineKey::Tab,
        text: None,
        modifiers: EngineModifiers::default(),
        repeat: false,
    });
    let outcome = core.on_ime_event(&ImeEvent::Commit("中".to_string()));
    assert_eq!(
        outcome,
        ImeStepOutcome {
            step: StepOutcome::Continue,
            needs_redraw: true,
        }
    );
    assert_eq!(
        *log.lock().unwrap(),
        vec!["event".to_string(), "error".to_string()]
    );
    let _ = render_once(&mut core, &mut host);
    assert_eq!(frame_texts(&host.presented), vec!["from-ime"]);
    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn host_ime_controller_tracks_allowance_composition_end_and_cursor_area() {
    let (_dir, _entry, program) = load_single_file(
        r#"component App {
            state a: string = "hi"
            state b: string = "ok"
            view {
                Column(gap: 16) {
                    TextInput(bind: a)
                    TextInput(bind: b)
                    Button("Btn")
                }
            }
        }"#,
    );
    let app = App::new(program);
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();
    let mut ime = ImeWindowController::default();

    // Window creation calls set_ime_allowed(false) and remembers it.
    assert_eq!(ime.on_window_created(), ImeWindowCall::SetAllowed(false));

    // Initial unfocused frame submits: no IME calls.
    assert!(matches!(
        core.render(1.0, 560, 380, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    assert!(ime
        .sync_after_submitted_frame(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            core.coordinator().ime_cursor_area(),
            core.coordinator().committed_scale_factor(),
        )
        .is_empty());

    // 1. Focus TextInput A -> SetAllowed(true); redundant event -> no duplicate call.
    let tab = KeyPress {
        key: EngineKey::Tab,
        text: None,
        modifiers: EngineModifiers::default(),
        repeat: false,
    };
    let esc = KeyPress {
        key: EngineKey::Escape,
        text: None,
        modifiers: EngineModifiers::default(),
        repeat: false,
    };
    let _ = core.on_key_pressed(&tab);
    assert_eq!(
        ime.sync_after_event(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
        ),
        vec![ImeWindowCall::SetAllowed(true)]
    );
    assert!(ime
        .sync_after_event(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
        )
        .is_empty());

    // Blur via Escape -> SetAllowed(false).
    let _ = core.on_key_pressed(&esc);
    assert_eq!(
        ime.sync_after_event(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
        ),
        vec![ImeWindowCall::SetAllowed(false)]
    );

    // Focus A again and submit frame BEFORE platform Enabled: area NOT sent while disabled.
    let _ = core.on_key_pressed(&tab);
    assert_eq!(
        ime.sync_after_event(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
        ),
        vec![ImeWindowCall::SetAllowed(true)]
    );
    assert!(matches!(
        core.render(1.0, 560, 380, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    let area1 = core.coordinator().ime_cursor_area().expect("area1");
    assert!(ime
        .sync_after_submitted_frame(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            Some(area1),
            core.coordinator().committed_scale_factor(),
        )
        .is_empty());

    // 2. Platform Enabled -> sends latest submitted cursor area immediately!
    let _ = core.on_ime_event(&ImeEvent::Enabled);
    assert_eq!(
        ime.sync_after_ime_event(
            &ImeEvent::Enabled,
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            core.coordinator().ime_cursor_area(),
            core.coordinator().committed_scale_factor(),
        ),
        vec![ImeWindowCall::SetCursorArea(area1)]
    );

    // Re-rendering with the same area and same scale factor sends nothing.
    assert!(matches!(
        core.render(1.0, 560, 380, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    assert!(ime
        .sync_after_submitted_frame(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            core.coordinator().ime_cursor_area(),
            core.coordinator().committed_scale_factor(),
        )
        .is_empty());

    // 3. Moving caret changes the area -> next submitted frame sends the new area.
    let _ = core.on_key_pressed(&KeyPress {
        key: EngineKey::ArrowLeft,
        text: None,
        modifiers: EngineModifiers::default(),
        repeat: false,
    });
    assert!(matches!(
        core.render(1.0, 560, 380, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    let area2 = core.coordinator().ime_cursor_area().expect("area2");
    assert_ne!(area2, area1);
    assert_eq!(
        ime.sync_after_submitted_frame(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            Some(area2),
            core.coordinator().committed_scale_factor(),
        ),
        vec![ImeWindowCall::SetCursorArea(area2)]
    );

    // 4. Scale factor change 1.0 -> 2.0 with the SAME logical viewport (1120x760 at 2.0 = 560x380):
    //    Abandoned (NeedsRedraw) frame does NOT submit; committed frame sends the same logical area!
    let _ = core.coordinator_mut().on_scale_factor_changed(2.0);
    host.status = FrameStatus::NeedsRedraw;
    assert!(matches!(
        core.render(2.0, 1120, 760, &mut host),
        RenderOutcome::Continue {
            frame_submitted: false,
            ..
        }
    ));
    host.status = FrameStatus::Rendered;
    assert!(matches!(
        core.render(2.0, 1120, 760, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    let area2_at_2x = core.coordinator().ime_cursor_area().expect("area2_at_2x");
    assert_eq!(area2_at_2x, area2);
    assert_eq!(
        ime.sync_after_submitted_frame(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            Some(area2_at_2x),
            core.coordinator().committed_scale_factor(),
        ),
        vec![ImeWindowCall::SetCursorArea(area2_at_2x)]
    );
    // Subsequent frame at 2.0 with same area does not re-send.
    assert!(matches!(
        core.render(2.0, 1120, 760, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    assert!(ime
        .sync_after_submitted_frame(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            core.coordinator().ime_cursor_area(),
            core.coordinator().committed_scale_factor(),
        )
        .is_empty());

    // 5. Never send cursor area between Disabled and the next Enabled, even on area & scale changes.
    let _ = core.on_ime_event(&ImeEvent::Disabled);
    assert!(ime
        .sync_after_ime_event(
            &ImeEvent::Disabled,
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            core.coordinator().ime_cursor_area(),
            core.coordinator().committed_scale_factor(),
        )
        .is_empty());
    let _ = core.on_key_pressed(&KeyPress {
        key: EngineKey::ArrowLeft,
        text: None,
        modifiers: EngineModifiers::default(),
        repeat: false,
    });
    let _ = core.coordinator_mut().on_scale_factor_changed(1.0);
    assert!(matches!(
        core.render(1.0, 560, 380, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    let area3 = core.coordinator().ime_cursor_area().expect("area3");
    assert_ne!(area3, area2);
    assert!(ime
        .sync_after_submitted_frame(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            Some(area3),
            core.coordinator().committed_scale_factor(),
        )
        .is_empty());
    // Next Enabled sends area3 immediately.
    let _ = core.on_ime_event(&ImeEvent::Enabled);
    assert_eq!(
        ime.sync_after_ime_event(
            &ImeEvent::Enabled,
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            core.coordinator().ime_cursor_area(),
            core.coordinator().committed_scale_factor(),
        ),
        vec![ImeWindowCall::SetCursorArea(area3)]
    );

    // 6. Ending a composition WITH focus remaining (press on B while composing in A):
    //    calls SetAllowed(false), then SetAllowed(true).
    let _ = core.on_ime_event(&ImeEvent::Preedit {
        text: "zhong".to_string(),
        cursor: Some(5..5),
    });
    let b_rect = core.coordinator().hit_button_rects()[1];
    core.coordinator_mut().on_cursor_moved(
        f64::from(b_rect.x + b_rect.width * 0.5),
        f64::from(b_rect.y + b_rect.height * 0.5),
        1.0,
    );
    assert_eq!(
        core.on_mouse_pressed(1.0, &mut FakeTextQuery),
        StepOutcome::Continue
    );
    assert_eq!(
        ime.sync_after_event(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
        ),
        vec![
            ImeWindowCall::SetAllowed(false),
            ImeWindowCall::SetAllowed(true),
        ]
    );

    // 7. Ending a composition WITHOUT focus remaining (press on empty space while composing in B):
    //    calls SetAllowed(false) only!
    let _ = core.on_ime_event(&ImeEvent::Preedit {
        text: "ni".to_string(),
        cursor: Some(2..2),
    });
    core.coordinator_mut().on_cursor_moved(0.0, 0.0, 1.0);
    assert_eq!(
        core.on_mouse_pressed(1.0, &mut FakeTextQuery),
        StepOutcome::Continue
    );
    assert_eq!(
        ime.sync_after_event(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
        ),
        vec![ImeWindowCall::SetAllowed(false)]
    );

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn translate_wheel_delta_maps_lines_and_pixels() {
    assert_eq!(
        translate_wheel_delta(MouseScrollDelta::LineDelta(1.5, -2.25)),
        WheelDelta::Lines { x: 1.5, y: -2.25 }
    );
    assert_eq!(
        translate_wheel_delta(MouseScrollDelta::LineDelta(0.0, 0.0)),
        WheelDelta::Lines { x: 0.0, y: 0.0 }
    );
    assert_eq!(
        translate_wheel_delta(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
            -12.5, 34.75
        ))),
        WheelDelta::Pixels { x: -12.5, y: 34.75 }
    );
    assert_eq!(
        translate_wheel_delta(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
            0.0, 0.0
        ))),
        WheelDelta::Pixels { x: 0.0, y: 0.0 }
    );
}

#[test]
fn host_wheel_scroll_updates_ime_cursor_area_on_next_submitted_frame() {
    let src = r#"
    component App {
        state v: string = ""
        view {
            ScrollView(width: 200, height: 100, padding: 0, gap: 0) {
                Button("SpacerA").height(30).shrink(0)
                TextInput(bind: v).shrink(0)
                Button("SpacerB").height(140).shrink(0)
            }
        }
    }
    "#;
    let (_dir, _entry, program) = load_single_file(src);
    let app = App::new(program);
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();
    let mut ime = ImeWindowController::default();
    assert_eq!(ime.on_window_created(), ImeWindowCall::SetAllowed(false));

    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));

    // Focus TextInput via press and enable platform IME.
    let ti_rect = core.coordinator().hit_button_rects()[1];
    core.coordinator_mut().on_cursor_moved(
        f64::from(ti_rect.x + 10.0),
        f64::from(ti_rect.y + 10.0),
        1.0,
    );
    assert_eq!(
        core.on_mouse_pressed(1.0, &mut FakeTextQuery),
        StepOutcome::Continue
    );
    assert_eq!(
        ime.sync_after_event(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
        ),
        vec![ImeWindowCall::SetAllowed(true)]
    );
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    let area_before = core.coordinator().ime_cursor_area().expect("area before");
    let _ = core.on_ime_event(&ImeEvent::Enabled);
    assert_eq!(
        ime.sync_after_ime_event(
            &ImeEvent::Enabled,
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            Some(area_before),
            core.coordinator().committed_scale_factor(),
        ),
        vec![ImeWindowCall::SetCursorArea(area_before)]
    );

    // Wheel scroll moves the input up by 20px; the next submitted frame sends the moved area.
    assert!(core.coordinator_mut().on_mouse_wheel(
        translate_wheel_delta(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
            0.0, -20.0
        ))),
        1.0,
    ));
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    let area_after = core.coordinator().ime_cursor_area().expect("area after");
    assert_eq!(area_after.y, area_before.y - 20.0);
    assert_eq!(
        ime.sync_after_submitted_frame(
            core.coordinator_mut().take_ime_end_request(),
            core.coordinator().ime_wanted(),
            Some(area_after),
            core.coordinator().committed_scale_factor(),
        ),
        vec![ImeWindowCall::SetCursorArea(area_after)]
    );

    core.finish(Ok::<(), &str>(())).unwrap();
}

fn todo_example_entry() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .join("examples")
        .join("todo")
        .join("app.wf")
}

fn frame_text_lines(list: &DisplayList) -> Vec<String> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawTextLine { text, .. } => Some(text.to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn todo_example_default_props_show_loading_state_without_input() {
    let program = Program::load(todo_example_entry()).expect("load examples/todo/app.wf");
    let app = App::new(program);
    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();

    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));

    let texts = frame_texts(&host.presented);
    assert!(
        texts.iter().any(|t| t == "Loading tasks..."),
        "expected loading line in default state"
    );
    assert!(
        !texts.iter().any(|t| t == "Add"),
        "Add button must not render while loading"
    );
    assert!(
        frame_text_lines(&host.presented).is_empty(),
        "TextInput must not render while loading"
    );
    assert_eq!(
        core.coordinator().hit_button_rects().len(),
        1,
        "only the theme button should be present while loading"
    );

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn todo_example_add_toggle_and_wheel_scroll() {
    let program = Program::load(todo_example_entry()).expect("load examples/todo/app.wf");

    let initial_tasks: Vec<HostValue> = (1..=40_i64)
        .map(|id| {
            HostValue::Record(vec![
                ("id".into(), HostValue::Int(id)),
                ("title".into(), HostValue::String(format!("Task {id}"))),
                ("done".into(), HostValue::Bool(false)),
            ])
        })
        .collect();

    let added = Arc::new(Mutex::new(Vec::<String>::new()));
    let toggled = Arc::new(Mutex::new(Vec::<(i64, bool)>::new()));
    let next_id = Arc::new(Mutex::new(41_i64));

    let mut app = App::new(program);
    app.set_prop("loading", HostValue::Bool(false)).unwrap();
    app.set_prop("tasks", HostValue::List(initial_tasks))
        .unwrap();

    {
        let added = Arc::clone(&added);
        let next_id = Arc::clone(&next_id);
        app.on_event("on_add", move |event, cx| {
            let [HostValue::String(title)] = event.args() else {
                panic!("unexpected on_add args");
            };
            added.lock().unwrap().push(title.clone());
            let mut id_guard = next_id.lock().unwrap();
            let id = *id_guard;
            let op = PatchOp::Push {
                path: Vec::new(),
                value: HostValue::Record(vec![
                    ("id".into(), HostValue::Int(id)),
                    ("title".into(), HostValue::String(title.clone())),
                    ("done".into(), HostValue::Bool(false)),
                ]),
            };
            cx.patch("tasks", vec![op]).unwrap();
            *id_guard += 1;
        })
        .unwrap();
    }

    {
        let toggled = Arc::clone(&toggled);
        app.on_event("on_toggle", move |event, cx| {
            let [HostValue::Int(id), HostValue::Bool(done)] = event.args() else {
                panic!("unexpected on_toggle args");
            };
            toggled.lock().unwrap().push((*id, *done));
            let index = (*id - 1) as usize;
            let op = PatchOp::Set {
                path: vec![PathStep::Index(index), PathStep::Field("done".into())],
                value: HostValue::Bool(*done),
            };
            cx.patch("tasks", vec![op]).unwrap();
        })
        .unwrap();
    }

    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));

    // Layout order: [0] theme button, [1] TextInput, [2] Add button, [3..43] 40 task toggles.
    assert_eq!(core.coordinator().hit_button_rects().len(), 43);

    // Focus the TextInput by clicking inside its hit rect.
    let input_rect = core.coordinator().hit_button_rects()[1];
    core.coordinator_mut().on_cursor_moved(
        f64::from(input_rect.x + 10.0),
        f64::from(input_rect.y + input_rect.height / 2.0),
        1.0,
    );
    assert_eq!(
        core.on_mouse_pressed(1.0, &mut FakeTextQuery),
        StepOutcome::Continue
    );
    assert_eq!(core.on_mouse_released(1.0), StepOutcome::Continue);
    assert!(
        core.coordinator().ime_wanted(),
        "clicking index 1 must focus the TextInput"
    );

    // Type a title into the input and press Enter.
    for ch in "Buy milk".chars() {
        let press = KeyPress {
            key: if ch == ' ' {
                EngineKey::Space
            } else {
                EngineKey::Other
            },
            text: Some(ch.to_string().into_boxed_str()),
            modifiers: EngineModifiers::default(),
            repeat: false,
        };
        let out = core.on_key_pressed(&press);
        assert_eq!(out.step, StepOutcome::Continue);
        assert!(out.consumed);
    }
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    assert_eq!(
        frame_text_lines(&host.presented),
        vec!["Buy milk".to_string()]
    );

    let enter = KeyPress {
        key: EngineKey::Enter,
        text: None,
        modifiers: EngineModifiers::default(),
        repeat: false,
    };
    let out = core.on_key_pressed(&enter);
    assert_eq!(out.step, StepOutcome::Continue);
    assert!(out.consumed);
    assert_eq!(*added.lock().unwrap(), vec!["Buy milk".to_string()]);

    // Re-rendering shows the cleared input (placeholder restored) and the newly pushed task.
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    assert_eq!(
        frame_text_lines(&host.presented),
        vec!["Add a task...".to_string()]
    );
    assert_eq!(core.coordinator().hit_button_rects().len(), 44);

    // Clicking task 1's toggle delivers `on_toggle(1, true)` and flips its label to `[x]`.
    assert_eq!(click_button(&mut core, 3), StepOutcome::Continue);
    assert_eq!(*toggled.lock().unwrap(), vec![(1, true)]);
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    assert!(
        frame_texts(&host.presented).iter().any(|t| t == "[x]"),
        "toggled task should display checked button"
    );

    // Wheel scrolling over the list keeps header/input fixed and moves task hit rects up.
    let rects_before = core.coordinator().hit_button_rects();
    let theme_before = rects_before[0];
    let input_before = rects_before[1];
    let add_before = rects_before[2];
    let task1_before = rects_before[3];
    core.coordinator_mut().on_cursor_moved(
        f64::from(task1_before.x + task1_before.width / 2.0),
        f64::from(task1_before.y + task1_before.height / 2.0),
        1.0,
    );
    assert!(core
        .coordinator_mut()
        .on_mouse_wheel(WheelDelta::Lines { x: 0.0, y: -1.0 }, 1.0));
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));

    let rects_after = core.coordinator().hit_button_rects();
    assert_eq!(rects_after[0].y, theme_before.y);
    assert_eq!(rects_after[1].y, input_before.y);
    assert_eq!(rects_after[2].y, add_before.y);
    assert_eq!(rects_after[3].y, task1_before.y - 48.0);

    core.finish(Ok::<(), &str>(())).unwrap();
}

#[test]
fn todo_example_toggles_task_by_enter_twice_without_tab_in_between() {
    let program = Program::load(todo_example_entry()).expect("load examples/todo/app.wf");
    let initial_tasks = vec![
        HostValue::Record(vec![
            ("id".into(), HostValue::Int(1)),
            ("title".into(), HostValue::String("First task".into())),
            ("done".into(), HostValue::Bool(false)),
        ]),
        HostValue::Record(vec![
            ("id".into(), HostValue::Int(2)),
            ("title".into(), HostValue::String("Second task".into())),
            ("done".into(), HostValue::Bool(false)),
        ]),
    ];

    let toggled = Arc::new(Mutex::new(Vec::<(i64, bool)>::new()));
    let mut app = App::new(program);
    app.set_prop("loading", HostValue::Bool(false)).unwrap();
    app.set_prop("tasks", HostValue::List(initial_tasks))
        .unwrap();
    {
        let toggled = Arc::clone(&toggled);
        app.on_event("on_toggle", move |event, cx| {
            let [HostValue::Int(id), HostValue::Bool(done)] = event.args() else {
                panic!("unexpected on_toggle args");
            };
            toggled.lock().unwrap().push((*id, *done));
            let index = (*id - 1) as usize;
            let op = PatchOp::Set {
                path: vec![PathStep::Index(index), PathStep::Field("done".into())],
                value: HostValue::Bool(*done),
            };
            cx.patch("tasks", vec![op]).unwrap();
        })
        .unwrap();
    }

    let (mut core, _) = app.start_core_for_test(None).unwrap();
    let mut host = RecordingHost::new();
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));

    // Focus order: [0] theme button, [1] TextInput, [2] Add button, [3] task 1 toggle, [4] task 2 toggle.
    let tab = KeyPress {
        key: EngineKey::Tab,
        text: None,
        modifiers: EngineModifiers::default(),
        repeat: false,
    };
    for _ in 0..4 {
        let out = core.on_key_pressed(&tab);
        assert_eq!(out.step, StepOutcome::Continue);
        assert!(out.consumed);
    }

    let enter = KeyPress {
        key: EngineKey::Enter,
        text: None,
        modifiers: EngineModifiers::default(),
        repeat: false,
    };

    // First Enter toggles task 1 to done (`[x]`, `btn_done` accent background #0369a1).
    let out1 = core.on_key_pressed(&enter);
    assert_eq!(out1.step, StepOutcome::Continue);
    assert!(out1.consumed);
    assert_eq!(*toggled.lock().unwrap(), vec![(1, true)]);
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    let texts1 = frame_texts(&host.presented);
    assert!(texts1.iter().any(|t| t == "[x]"));
    let task1_rect = core.coordinator().hit_button_rects()[3];
    assert!(host.presented.commands().iter().any(|cmd| matches!(
        cmd,
        PaintCommand::FillRoundedRect { rect, color, .. }
            if *rect == task1_rect && *color == Color::from_rgb8(0x03, 0x69, 0xa1)
    )));

    // Second Enter with NO Tab in between toggles task 1 right back to undone (`[ ]`, #e2e8f0).
    let out2 = core.on_key_pressed(&enter);
    assert_eq!(out2.step, StepOutcome::Continue);
    assert!(out2.consumed);
    assert_eq!(*toggled.lock().unwrap(), vec![(1, true), (1, false)]);
    assert!(matches!(
        render_once(&mut core, &mut host),
        RenderOutcome::Continue {
            frame_submitted: true,
            ..
        }
    ));
    let texts2 = frame_texts(&host.presented);
    assert!(!texts2.iter().any(|t| t == "[x]"));
    assert!(host.presented.commands().iter().any(|cmd| matches!(
        cmd,
        PaintCommand::FillRoundedRect { rect, color, .. }
            if *rect == task1_rect && *color == Color::from_rgb8(0xe2, 0xe8, 0xf0)
    )));

    core.finish(Ok::<(), &str>(())).unwrap();
}
