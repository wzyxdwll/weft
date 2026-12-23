//! `weft play`: run a program without a window and perform the steps of a script (RFC 0013,
//! section 2.4).

use std::convert::Infallible;
use std::io::{self, Write};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use weft_compiler::program::ComponentId;
use weft_compiler::ExecutableProgram;
use weft_engine::{
    drive_viewport_redraw, FrameCoordinator, FrameStage as EngineStage, ImeEvent, Key, KeyPress,
    LiveComponent, Modifiers, RedrawHost, RenderStepOutcome, RuntimeErrorBuffer, TextQuery,
    WheelDelta,
};
use weft_host::{FrameRecorder, FrameStage, FrameStats, DEFAULT_INNER_SIZE};
use weft_layout::Size;
use weft_render::{
    run_with_suppressed_panic_hook, Color, DisplayList, FontWeight, FrameStatus, TextEngine,
};

use crate::json::{self, Quoted, SCHEMA_VERSION};
use crate::script::{cut, Failure, Line, Node, Pointer, Step};

/// Frames that one step, or the start, may submit.
const MAX_FRAMES_PER_STEP: u32 = 100;

/// A run that performed every step.
pub(super) struct Report {
    pub steps: u64,
    pub frames: u64,
    pub stats: Option<FrameStats>,
}

/// Run `script` `repeat` times in one instance of the program. `stats` collects the frame
/// records; without it no clock is read.
pub(super) fn run(
    program: Arc<ExecutableProgram>,
    component: ComponentId,
    script: &[Line],
    repeat: u64,
    stats: Option<FrameStats>,
) -> Result<Report, Failure> {
    run_with_suppressed_panic_hook("unable to play the script", || {
        Ok::<_, Infallible>(play(program, component, script, repeat, stats))
    })
    .unwrap_or_else(|panic| Err(Failure::new(None, "play.runtime", cut(&panic))))
}

pub(super) fn write_report(
    out: &mut impl Write,
    result: &Result<Report, Failure>,
) -> io::Result<()> {
    write!(
        out,
        r#"{{"schema_version":{SCHEMA_VERSION},"kind":"play","ok":{},"#,
        result.is_ok()
    )?;
    match result {
        Ok(report) => {
            write!(
                out,
                r#""steps":{},"frames":{}"#,
                report.steps, report.frames
            )?;
            if let Some(stats) = &report.stats {
                out.write_all(br#","frame_stats":{"#)?;
                json::frame_stats_fields(out, "headless", stats)?;
                out.write_all(b"}")?;
            }
        }
        Err(failure) => {
            let line = failure
                .line
                .map_or_else(|| "null".to_owned(), |line| line.to_string());
            write!(
                out,
                r#""line":{line},"code":{},"message":{}"#,
                Quoted(failure.code),
                Quoted(&failure.message)
            )?;
        }
    }
    out.write_all(b"}\n")
}

/// The text engine of `weft snapshot`, as the engine asks for text queries.
struct Fonts(TextEngine);

impl TextQuery for Fonts {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        self.0.line_width(text, font_size, weight)
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        self.0.line_caret_x(text, font_size, weight, byte)
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        self.0.line_boundary_at(text, font_size, weight, x)
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        self.0.line_spans(text, font_size, weight, range)
    }
}

/// The redraw host without a window: it presents nothing.
struct Headless {
    fonts: Fonts,
    /// The recorder and the statistics of `--frame-stats`.
    timing: Option<(FrameRecorder, FrameStats)>,
    frames: u64,
}

impl Headless {
    /// Run a text call, counted as `measure`.
    fn measured<T>(&mut self, call: impl FnOnce(&mut Fonts) -> T) -> T {
        if let Some((recorder, _)) = &mut self.timing {
            recorder.measure_begin();
        }
        let result = call(&mut self.fonts);
        if let Some((recorder, _)) = &mut self.timing {
            recorder.measure_end();
        }
        result
    }
}

impl TextQuery for Headless {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        self.measured(|fonts| fonts.line_width(text, font_size, weight))
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        self.measured(|fonts| fonts.line_caret_x(text, font_size, weight, byte))
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        self.measured(|fonts| fonts.line_boundary_at(text, font_size, weight, x))
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        self.measured(|fonts| fonts.line_spans(text, font_size, weight, range))
    }
}

impl RedrawHost for Headless {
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
        self.measured(|fonts| fonts.0.measure(text, font_size, weight, max_width))
    }

    fn present_frame(&mut self, _: &DisplayList, _: Color, _: f64) -> Result<FrameStatus, String> {
        self.frames += 1;
        if let Some((recorder, stats)) = &mut self.timing {
            if let Some(timing) = recorder.finish(true) {
                stats.record(&timing);
            }
        }
        Ok(FrameStatus::Rendered)
    }

    fn stage_started(&mut self, stage: EngineStage) {
        if let Some((recorder, _)) = &mut self.timing {
            recorder.stage(match stage {
                EngineStage::Prepare => FrameStage::Prepare,
                EngineStage::Layout => FrameStage::Layout,
                EngineStage::Paint => FrameStage::Paint,
            });
        }
    }
}

struct Player {
    coordinator: FrameCoordinator,
    host: Headless,
    viewport: Size,
    /// The runtime errors since the last step took them.
    errors: RuntimeErrorBuffer,
}

impl Player {
    fn take_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.errors)
            .into_vec()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn ime(&mut self, event: &ImeEvent) -> bool {
        self.coordinator.on_ime_event(event, &mut self.errors)
    }

    /// Answer a request to end a canceled composition like a platform that has done so, which
    /// ends the engine's drain (RFC 0011, "Draining"). Returns whether that changed anything.
    fn end_composition(&mut self) -> bool {
        if !self.coordinator.take_ime_end_request() {
            return false;
        }
        let enabled = self.ime(&ImeEvent::Enabled);
        let disabled = self.ime(&ImeEvent::Disabled);
        enabled || disabled
    }

    /// Submit a frame, and more while the last one asks for another. `line` is that of the step.
    fn settle(&mut self, line: Option<usize>) -> Result<(), Failure> {
        for _ in 0..MAX_FRAMES_PER_STEP {
            if let Some((recorder, _)) = &mut self.host.timing {
                recorder.begin();
            }
            let (outcome, _) = drive_viewport_redraw(
                &mut self.coordinator,
                self.viewport,
                1.0,
                &mut self.host,
                &mut self.errors,
            );
            self.host.fonts.0.end_frame();
            let needs_redraw = match outcome {
                RenderStepOutcome::Continue { needs_redraw } => needs_redraw,
                RenderStepOutcome::ExitWithError => {
                    let message = self.coordinator.recorded_error().unwrap_or("frame failed");
                    return Err(Failure::new(line, "play.runtime", cut(message)));
                }
            };
            let ended = self.end_composition();
            if !needs_redraw && !ended {
                return Ok(());
            }
        }
        Err(Failure::new(
            line,
            "play.limit",
            format!("more than {MAX_FRAMES_PER_STEP} frames for one step"),
        ))
    }

    /// Move the pointer to the center of the visible part of `node`. Returns whether that
    /// changed anything.
    fn move_to(&mut self, node: &Node, line: usize) -> Result<bool, Failure> {
        let failure = |message| Failure::new(Some(line), "play.node", message);
        let found = self
            .coordinator
            .node_at(&node.indices)
            .ok_or_else(|| failure(format!("no node at {}", node.label)))?;
        let visible = found
            .visible_rect(self.viewport)
            .ok_or_else(|| failure(format!("no part of {} is visible", node.label)))?;
        let x = visible.x + visible.width / 2.0;
        let y = visible.y + visible.height / 2.0;
        if !found.clips_contain(x, y) {
            return Err(failure(format!(
                "the center of {} lies in a rounded corner that an enclosing element clips away",
                node.label
            )));
        }
        Ok(self
            .coordinator
            .on_cursor_moved(f64::from(x), f64::from(y), 1.0))
    }

    fn key(&mut self, key: Key, text: Option<&str>, modifiers: Modifiers) -> bool {
        let press = KeyPress {
            key,
            text: text.map(Box::from),
            modifiers,
            repeat: false,
        };
        let changed = self
            .coordinator
            .on_key_pressed(&press, &mut self.errors)
            .needs_redraw;
        changed | self.end_composition()
    }

    fn pointer(&mut self, kind: Pointer, node: &Node, line: usize) -> Result<bool, Failure> {
        let mut changed = self.move_to(node, line)?;
        if matches!(kind, Pointer::Click | Pointer::Press) {
            self.coordinator
                .on_mouse_pressed_at_scale(1.0, &mut self.host.fonts, &mut self.errors);
            changed |= self.end_composition();
        }
        if matches!(kind, Pointer::Click | Pointer::Release) {
            self.coordinator
                .on_mouse_released_at_scale(1.0, &mut self.errors);
            changed |= self.end_composition();
        }
        // A press or a release always submits a frame.
        Ok(changed || kind != Pointer::Hover)
    }

    /// Perform a step, `expect error` excepted, with the frames that follow from it.
    fn perform(&mut self, step: &Step, line: usize) -> Result<(), Failure> {
        let expect = |message| Failure::new(Some(line), "play.expect", message);
        let submit = match step {
            Step::Viewport(size) => {
                let changed = *size != self.viewport;
                self.viewport = *size;
                changed
            }
            Step::Pointer(kind, node) => self.pointer(*kind, node, line)?,
            Step::Wheel(node, lines) => {
                let moved = self.move_to(node, line)? | self.end_composition();
                let delta = WheelDelta::Lines { x: 0.0, y: *lines };
                let scrolled = self.coordinator.on_mouse_wheel(delta, 1.0);
                moved | scrolled | self.end_composition()
            }
            Step::Key(key, modifiers) => {
                let text = (*key == Key::Space).then_some(" ");
                self.key(*key, text, *modifiers)
            }
            Step::Type(text) => {
                let mut changed = false;
                let mut buffer = [0; 4];
                for c in text.chars() {
                    let key = if c == ' ' { Key::Space } else { Key::Other };
                    let text = c.encode_utf8(&mut buffer);
                    changed |= self.key(key, Some(text), Modifiers::default());
                    if !self.errors.is_empty() {
                        break;
                    }
                }
                changed
            }
            Step::Preedit(text) => {
                let cursor = (!text.is_empty()).then_some(text.len()..text.len());
                let event = ImeEvent::Preedit {
                    text: text.clone(),
                    cursor,
                };
                self.ime(&event) | self.end_composition()
            }
            Step::Commit(text) => {
                self.ime(&ImeEvent::Commit(text.clone())) | self.end_composition()
            }
            Step::ExpectText(node, wanted) => {
                let found = self
                    .coordinator
                    .node_at(&node.indices)
                    .ok_or_else(|| expect(format!("no node at {}", node.label)))?;
                let text = found.text().ok_or_else(|| {
                    expect(format!("{} is a {} without text", node.label, found.tag()))
                })?;
                if text != wanted {
                    return Err(expect(format!(
                        "expected text \"{}\" at {}, found \"{}\"",
                        cut(wanted),
                        node.label,
                        cut(text)
                    )));
                }
                false
            }
            Step::ExpectFocus(wanted) => {
                let focused = self.coordinator.focused_path();
                if focused.as_ref() != wanted.as_ref().map(|node| &node.indices) {
                    let wanted = wanted.as_ref().map_or("none", |node| &node.label);
                    let found = focused.map_or_else(|| "none".to_owned(), |path| path_label(&path));
                    return Err(expect(format!(
                        "expected focus {wanted}, found {}",
                        cut(&found)
                    )));
                }
                false
            }
            Step::ExpectNode { node, exists } => {
                let found = self.coordinator.node_at(&node.indices);
                match (found, exists) {
                    (None, true) => return Err(expect(format!("no node at {}", node.label))),
                    (Some(found), false) => {
                        return Err(expect(format!(
                            "expected no node at {}, found a {}",
                            node.label,
                            found.tag()
                        )))
                    }
                    _ => false,
                }
            }
            Step::ExpectError(_) => false,
        };
        if submit {
            self.settle(Some(line))?;
        }
        Ok(())
    }
}

fn path_label(path: &[usize]) -> String {
    let mut label = String::new();
    for (depth, index) in path.iter().enumerate() {
        if depth == 0 {
            label = format!("view[{index}]");
        } else {
            label.push_str(&format!(".{index}"));
        }
    }
    label
}

/// The failure of a step whose runtime errors nothing answered.
fn unanswered((line, errors): (usize, Vec<String>)) -> Failure {
    let first = errors.first().map_or("", String::as_str);
    Failure::new(Some(line), "play.runtime", cut(first))
}

fn play(
    program: Arc<ExecutableProgram>,
    component: ComponentId,
    script: &[Line],
    repeat: u64,
    stats: Option<FrameStats>,
) -> Result<Report, Failure> {
    let live = LiveComponent::new(program, component)
        .map_err(|err| Failure::new(None, "play.runtime", cut(&err)))?;
    let mut coordinator = FrameCoordinator::new(live);
    coordinator.retain_nodes();
    let timing = stats.map(|stats| {
        let origin = Instant::now();
        (FrameRecorder::new(move || origin.elapsed()), stats)
    });
    let mut player = Player {
        coordinator,
        host: Headless {
            fonts: Fonts(TextEngine::new()),
            timing,
            frames: 0,
        },
        viewport: Size {
            width: DEFAULT_INNER_SIZE.0 as f32,
            height: DEFAULT_INNER_SIZE.1 as f32,
        },
        errors: RuntimeErrorBuffer::new(),
    };
    player.settle(None)?;
    if let Some(error) = player.take_errors().first() {
        return Err(Failure::new(None, "play.runtime", cut(error)));
    }

    let mut steps = 0;
    // A script without a step has nothing to repeat.
    let repeat = if script.is_empty() { 0 } else { repeat };
    for _ in 0..repeat {
        let mut pending: Option<(usize, Vec<String>)> = None;
        for Line { number, step } in script {
            if let Step::ExpectError(wanted) = step {
                match pending.take() {
                    Some((_, errors))
                        if errors.iter().any(|error| error.contains(wanted.as_str())) => {}
                    Some(failed) => return Err(unanswered(failed)),
                    None => {
                        return Err(Failure::new(
                            Some(*number),
                            "play.expect",
                            format!("expected an error \"{}\", found none", cut(wanted)),
                        ))
                    }
                }
            } else {
                if let Some(failed) = pending.take() {
                    return Err(unanswered(failed));
                }
                player.perform(step, *number)?;
                let errors = player.take_errors();
                if !errors.is_empty() {
                    pending = Some((*number, errors));
                }
            }
            steps += 1;
        }
        if let Some(failed) = pending {
            return Err(unanswered(failed));
        }
    }
    Ok(Report {
        steps,
        frames: player.host.frames,
        stats: player.host.timing.map(|(_, stats)| stats),
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use weft_compiler::{analyze_entry, analyze_source, FileResolver};

    use super::*;
    use crate::script::parse;

    fn run_source(source: &str, script: &str, repeat: u64) -> Result<(u64, u64), Failure> {
        let analysis = analyze_source(source);
        assert!(
            analysis.diagnostics.is_empty(),
            "diagnostics in the test program"
        );
        let program = Arc::new(analysis.program.expect("validated program"));
        let component = program.runnable_component().expect("runnable component");
        let script = parse(script).expect("parse script");
        run(program, component, &script, repeat, None).map(|report| (report.steps, report.frames))
    }

    fn passes(source: &str, script: &str) -> (u64, u64) {
        run_source(source, script, 1).expect(script)
    }

    fn fails(source: &str, script: &str) -> (Option<usize>, &'static str, String) {
        let failure = run_source(source, script, 1).expect_err(script);
        (failure.line, failure.code, failure.message)
    }

    #[test]
    fn a_fourth_translucent_element_fails_the_run() {
        let source = "component App { view { Column.opacity(0.5) { Column.opacity(0.5) {\
            Column.opacity(0.5) { Text(\"x\").opacity(0.5) } } } } }";
        let (_, code, message) = fails(source, "key Tab");
        assert_eq!(code, "play.runtime");
        assert_eq!(
            message,
            "initial frame evaluation failed: element `Text` in component `App`: \
             more than 3 nested elements have an opacity between 0 and 1"
        );
    }

    #[test]
    fn the_counter_script_of_the_rfc_runs() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf");
        let resolver = FileResolver::new(&path).unwrap();
        let analysis = analyze_entry(&resolver, resolver.entry()).unwrap();
        let program = Arc::new(analysis.program.expect("validated program"));
        let component = program.runnable_component().expect("runnable component");
        let script = parse(concat!(
            "# examples/counter/app.wf\n",
            "key Tab\n",
            "key Tab\n",
            "expect focus view[0].3.1\n",
            "key Enter\n",
            "key Enter\n",
            "expect text view[0].1 \"Count: 2\"\n",
            "click view[0].3.2\n",
            "expect text view[0].1 \"Count: 0\"\n",
        ))
        .unwrap();
        let report = run(program, component, &script, 1, None)
            .map_err(|failure| failure.message)
            .expect("counter script");
        assert_eq!((report.steps, report.frames), (8, 6));
        assert!(report.stats.is_none());
    }

    const FORM: &str = r#"component App {
        state a: string = ""
        state b: string = ""
        state n: int = 0
        view {
            Column(align: start) {
                Button("add {n}", on_click: { n = n + 1 })
                TextInput(bind: a).width(200)
                TextInput(bind: b).width(200)
                if n > 1 { Text("many") }
            }
        }
    }"#;

    #[test]
    fn pointer_key_and_text_steps_have_their_effect() {
        let script = r#"
            hover view[0].0
            hover view[0].0
            press view[0].0
            expect text view[0].0 "add 0"
            release view[0].0
            expect text view[0].0 "add 1"
            expect no-node view[0].3
            key Tab shift
            expect focus view[0].2
            key Escape
            expect focus none
            click view[0].1
            expect focus view[0].1
            type "a b\n\tc"
            expect text view[0].1 "a bc"
            key Backspace
            key Home
            key Delete
            expect text view[0].1 " b"
            key End
            key Left
            key Right
            preedit "xy"
            expect text view[0].1 " b"
            commit "好"
            expect text view[0].1 " b好"
            key Tab
            key Tab
            expect focus view[0].0
            key Space
            expect text view[0].0 "add 2"
            expect node view[0].3
            key Tab shift
            expect focus view[0].2
        "#;
        passes(FORM, script);
    }

    #[test]
    fn frames_are_submitted_as_the_steps_require() {
        let frames = |script| passes(FORM, script).1;
        assert_eq!(frames(""), 1);
        assert_eq!(frames("expect node view[0]"), 1);
        assert_eq!(frames("hover view[0].0\nhover view[0].0"), 2);
        // A press and a release submit even without a change.
        assert_eq!(frames("release view[0].0"), 2);
        assert_eq!(frames("viewport 560 380"), 1);
        assert_eq!(frames("viewport 300.5 200\nviewport 300.5 200"), 2);
        assert_eq!(frames("key Escape\nkey Left\ncommit \"x\""), 1);
    }

    #[test]
    fn a_preedit_canceled_by_a_click_leaves_the_next_commit_working() {
        passes(
            FORM,
            r#"
                click view[0].1
                preedit "ni"
                click view[0].2
                commit "好"
                expect text view[0].2 "好"
                expect text view[0].1 ""
                preedit "a"
                preedit ""
                commit "b"
                expect text view[0].2 "好b"
            "#,
        );
    }

    const SCROLLING: &str = r#"component App {
        state log: string = ""
        view {
            ScrollView(width: 100, height: 50, gap: 0, align: start).radius(25) {
                Button("a", on_click: { log = "{log}a" }).padding(0).width(6).height(20)
                Button("b", on_click: { log = "{log}b" }).padding(0).width(100).height(20)
                Button("c", on_click: { log = "{log}c" }).padding(0).width(100).height(20)
                Button("d", on_click: { log = "{log}d" }).padding(0).width(100).height(20)
            }
            Text("log {log}")
        }
    }"#;

    #[test]
    fn pointer_steps_reach_only_the_visible_part() {
        // `b` is wholly and `c` partly visible.
        passes(
            SCROLLING,
            "click view[0].1\nclick view[0].2\nexpect text view[1] \"log bc\"",
        );
        passes(
            SCROLLING,
            "wheel view[0].1 -10\nclick view[0].3\nexpect text view[1] \"log d\"\n\
             wheel view[0].3 10\nclick view[0].1\nexpect text view[1] \"log db\"",
        );
        for (script, message) in [
            ("click view[0].9", "no node at view[0].9"),
            ("hover view[0].3", "no part of view[0].3 is visible"),
            (
                "press view[0].0",
                "the center of view[0].0 lies in a rounded corner that an enclosing element clips away",
            ),
            ("wheel view[0].3 -1", "no part of view[0].3 is visible"),
            (
                "viewport 10 10\nrelease view[0]",
                "no part of view[0] is visible",
            ),
        ] {
            let line = script.lines().count();
            assert_eq!(
                fails(SCROLLING, script),
                (Some(line), "play.node", message.to_owned()),
                "{script}"
            );
        }
    }

    #[test]
    fn expectations_name_what_they_found() {
        for (script, message) in [
            (
                "expect text view[0].0 \"add 1\"",
                "expected text \"add 1\" at view[0].0, found \"add 0\"",
            ),
            (
                "expect text view[0] \"x\"",
                "view[0] is a Column without text",
            ),
            ("expect text view[9] \"x\"", "no node at view[9]"),
            (
                "expect focus view[0].0",
                "expected focus view[0].0, found none",
            ),
            (
                "key Tab\nexpect focus none",
                "expected focus none, found view[0].0",
            ),
            ("expect node view[9]", "no node at view[9]"),
            (
                "expect no-node view[0].0",
                "expected no node at view[0].0, found a Button",
            ),
            ("expect error \"x\"", "expected an error \"x\", found none"),
        ] {
            let line = script.lines().count();
            assert_eq!(
                fails(FORM, script),
                (Some(line), "play.expect", message.to_owned()),
                "{script}"
            );
        }
        let long = "é".repeat(300);
        let (_, _, message) = fails(FORM, &format!("expect text view[0].0 \"{long}\""));
        assert_eq!(
            message,
            format!(
                "expected text \"{}…\" at view[0].0, found \"add 0\"",
                "é".repeat(200)
            )
        );
    }

    /// A click on the button fails; `ok` still works afterwards.
    const FAILING: &str = r#"component App {
        state zero: int = 0
        state n: int = 0
        view {
            Button("fail", on_click: { n = 1 / zero })
            Button("ok {n}", on_click: { n = n + 1 })
        }
    }"#;

    #[test]
    fn a_runtime_error_must_be_answered_by_the_next_step() {
        passes(
            FAILING,
            "click view[0]\nexpect error \"division by zero\"\nclick view[1]\n\
             expect text view[1] \"ok 1\"",
        );
        let unanswered = |script, line| {
            let (at, code, message) = fails(FAILING, script);
            assert_eq!((at, code), (Some(line), "play.runtime"), "{script}");
            assert!(message.contains("division by zero"), "{message}");
        };
        // Wrong text, another step, another expectation, and the end of the script.
        unanswered("click view[0]\nexpect error \"overflow\"", 1);
        unanswered("\nclick view[0]\nclick view[1]", 2);
        unanswered(
            "click view[0]\nexpect node view[0]\nexpect error \"division\"",
            1,
        );
        unanswered("click view[1]\nclick view[0]", 2);
        // The next repetition does not answer for the last step.
        let failure = run_source(FAILING, "expect node view[0]\nclick view[0]", 2)
            .expect_err("unanswered at the wrap");
        assert_eq!((failure.line, failure.code), (Some(2), "play.runtime"));
        // One answer clears all of them; a second finds none.
        let (line, code, _) = fails(
            FAILING,
            "click view[0]\nexpect error \"division\"\nexpect error \"division\"",
        );
        assert_eq!((line, code), (Some(3), "play.expect"));
    }

    #[test]
    fn typing_stops_at_the_first_runtime_error() {
        let source = r#"component App {
            state zero: int = 0
            state n: int = 0
            state text: string = ""
            view {
                TextInput(text, on_change: |next| { text = next n = n + 1 / zero }).width(200)
            }
        }"#;
        passes(
            source,
            "click view[0]\ntype \"abc\"\nexpect error \"zero\"\nexpect text view[0] \"a\"",
        );
    }

    #[test]
    fn an_error_before_the_first_step_has_no_line() {
        for source in [
            r#"component App { state zero: int = 0 state bad: int = 1 / zero view { Text("x") } }"#,
            r#"component App { prop w: int = 0 - 1 view { Column(width: w) { } } }"#,
            r#"component App {
                state zero: int = 0
                on_mount { zero = 1 / zero }
                view { Text("x") }
            }"#,
        ] {
            let (line, code, _) = fails(source, "expect node view[0]");
            assert_eq!((line, code), (None, "play.runtime"), "{source}");
        }
    }

    /// While `on`, each frame mounts a child whose hook writes state, up to `n == limit`.
    fn remounting(on: bool, limit: u32) -> String {
        format!(
            r#"component App {{
                state on: bool = {on}
                state n: int = 0
                view {{
                    Column {{
                        Button("go", on_click: {{ on = true }})
                        if on {{
                            for k in [n] key k {{
                                Child(up: {{ n = if n < {limit} {{ n + 1 }} else {{ n }} }})
                            }}
                        }}
                    }}
                }}
            }}
            component Child {{
                prop up: action()
                on_mount {{ up() }}
                view {{ Text("child") }}
            }}"#
        )
    }

    #[test]
    fn a_step_and_the_start_submit_at_most_100_frames() {
        for on in [true, false] {
            let line = (!on).then_some(1);
            let script = if on { "" } else { "click view[0].0" };
            let endless = remounting(on, 1_000_000);
            assert_eq!(
                fails(&endless, script),
                (
                    line,
                    "play.limit",
                    "more than 100 frames for one step".to_owned()
                )
            );
        }
        // The largest number of writes that settles within the limit, and one more.
        let start = |limit| run_source(&remounting(true, limit), "", 1).map(|(_, frames)| frames);
        assert_eq!(start(98), Ok(100));
        assert_eq!(start(99).map_err(|failure| failure.code), Err("play.limit"));
    }

    #[test]
    fn repeat_runs_every_step_again_in_the_same_program() {
        assert_eq!(
            run_source(FORM, "click view[0].0\nexpect node view[0].0", 3),
            Ok((6, 4))
        );
        assert_eq!(run_source(FORM, "", u64::MAX), Ok((0, 1)));
    }
}
