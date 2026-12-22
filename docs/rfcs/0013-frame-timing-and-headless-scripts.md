# RFC 0013: Frame timing and headless interaction scripts

- **Status**: Implemented
- **Author(s)**: Weft contributors
- **Created**: 2026-12-22
- **Target Milestone**: M4a

## 1. Problem

M4 adds effects, images and animation, and each has a cost per frame. Nothing in Weft measures a frame today, so the project cannot say what a feature costs, and its own rules forbid performance claims without measurements.

Interaction is also hard to check. `weft snapshot` shows only the first frame. Everything after a click, a key or a scroll needs a Rust test inside `weft-engine`, or a person at an unlocked desktop.

This RFC defines the timing record of a frame, how a host and the CLI read it, and a script format that drives a program without a window.

## 2. Proposed Semantics

### 2.1 Stages

A submitted frame has these stages. Each is wall-clock time on the window thread, and no moment counts twice.

| Stage | Covers |
| --- | --- |
| `prepare` | Reload migration, evaluation, the instance tree and the element tree |
| `layout` | Flexbox computation |
| `measure` | All text measurement and text queries, wherever they happen; subtracted from the stage they interrupt |
| `paint` | Everything from the end of layout to the finished paint list, including hover lookup, the hit map and the focus order |
| `acquire` | Reconfiguring the surface and acquiring its texture; waiting for the display often shows up here |
| `encode` | Turning the paint list into a Vello scene, including shaping the text again |
| `submit` | `render_to_texture`, the blit and the queue submission |
| `present` | Presenting the texture; some drivers wait for the display here |

- **Total.** `total` runs from the start of the redraw to the end of `present`. It can exceed the sum of the stages, because work between them belongs to none.
- **Failed reloads.** When a reload candidate fails, the same redraw prepares the active program again. The start of `prepare` discards the `prepare`, `layout`, `measure` and `paint` times recorded earlier in that redraw, so the failed attempt counts only in `total`.
- **CPU time only.** `submit` ends when the commands are queued. The time the GPU needs is not measured, and documentation must say so wherever it shows a number.
- **Interval.** `interval` is the time between the starts of two submitted frames, and absent for the first. The window redraws on demand, so an interval is not a frame rate.
- **Which frames count.** Only submitted frames (`FrameStatus::Rendered`) produce a record. A skipped, occluded, retried or failed attempt produces none.
- **Off by default.** Without a reader, no clock is read.

The engine never reads a clock. It tells its host when a stage begins, through a method of the existing redraw host trait whose default does nothing. For this, frame preparation takes the host itself instead of a closure that measures text. The renderer reports its four stages (`acquire` to `present`) to an optional observer in the same way. The host times its own text calls, owns the clock and builds the record, so engine tests stay deterministic and a test host can count stages.

### 2.2 Host API

```rust
impl App {
    pub fn on_frame(&mut self, handler: impl FnMut(&FrameTiming) + 'static);
}

impl FrameTiming {
    pub fn sequence(&self) -> u64;                             // 1 for the first submitted frame
    pub fn total(&self) -> Duration;
    pub fn interval(&self) -> Option<Duration>;
    pub fn stage(&self, stage: FrameStage) -> Option<Duration>; // None: not measured
}

impl FrameStats {
    pub fn new(capacity: usize) -> Self;                       // clamped to 1..=65_536
    pub fn record(&mut self, timing: &FrameTiming);
    pub fn frames(&self) -> u64;                               // all recorded frames
    pub fn window(&self) -> usize;                             // frames the numbers below cover
    pub fn percentile(&self, stage: FrameStage, p: u8) -> Option<Duration>;
    pub fn max(&self, stage: FrameStage) -> Option<Duration>;
    pub fn total_percentile(&self, p: u8) -> Option<Duration>;
    pub fn total_max(&self) -> Option<Duration>;
}
```

- **Handler.** It runs on the window thread after the frame is presented and its events and errors are delivered, and not when one of those ends the app. Its own time belongs to no record. It receives no `Context`, so it cannot write props directly; it can use an `AppHandle`. A second `on_frame` call replaces the first handler. A panic in it ends the app like a panic in an event handler.
- **Percentiles.** A percentile is the nearest rank: with `n` values in ascending order, it is number `ceil(p / 100 × n)`, without interpolation. `p` runs from 1 to 100. The result is `None` for any other `p`, and when no covered frame has the stage.
- `FrameTiming` and `FrameStage` are `#[non_exhaustive]`.

### 2.3 `--frame-stats`

`weft run` and `weft dev` accept `--frame-stats`. When the window closes without an error, they print one JSON object to standard output:

```json
{"schema_version":1,"kind":"frame_stats","source":"window","frames":412,"window":412,"unit":"us",
 "stages":{"prepare":{"p50":180,"p95":260,"p99":410,"max":950}, "...":{}},
 "total":{"p50":2100,"p95":2900,"p99":5200,"max":9100}}
```

`frames` counts all submitted frames, and `window` the last frames that the percentiles cover, at most 4,096. Times are whole microseconds, rounded down. `stages` lists only measured stages. When no frame was submitted, `stages` is `{}` and `total` is `null`. In `weft dev`, a committed reload does not reset the numbers.

### 2.4 `weft play`

`weft play <file.wf> <script>` runs a program without a window and performs the steps of a script. It uses the same text engine as `weft snapshot`, so sizes depend on the installed fonts.

```text
# examples/counter/app.wf
key Tab
key Tab
expect focus view[0].3.1
key Enter
key Enter
expect text view[0].1 "Count: 2"
click view[0].3.2
expect text view[0].1 "Count: 0"
```

| Step | Effect |
| --- | --- |
| `viewport W H` | Resize to W × H logical pixels. Without it, the size is the default window size |
| `click PATH`, `press PATH`, `release PATH`, `hover PATH` | Move the pointer to the center of the visible part of the node, then press and release, press, release, or nothing more |
| `key NAME [shift] [ctrl] [alt] [super]` | One key press: `Tab`, `Enter`, `Space`, `Escape`, `Left`, `Right`, `Home`, `End`, `Backspace` or `Delete` |
| `type "TEXT"` | One key press for each character |
| `preedit "TEXT"`, `commit "TEXT"` | An IME composition update with the cursor after the last character, or a commit |
| `wheel PATH LINES` | Scroll by that many lines with the pointer over the node; negative moves the content up |
| `expect text PATH "TEXT"` | The label or the input value equals TEXT |
| `expect focus PATH`, `expect focus none` | The focused node |
| `expect node PATH`, `expect no-node PATH` | Whether the node exists |
| `expect error "TEXT"` | The last step reported a runtime error that contains TEXT |

**Script text**

- UTF-8, one step per line. `#` outside a string starts a comment, and blank lines are ignored.
- Node paths are those of `weft snapshot`. Strings use the `.wf` escapes without templates, and end on the line where they start.
- `W` and `H` follow `weft snapshot --viewport`: finite, above 0, at most 1,000,000. `LINES` is a finite number.

**Input**

- `key Space` carries the text `" "`, as a keyboard does. `type` sends a space as that key and every other character as text without a named key, so `\t` and `\n` are typed characters, which an input drops, and never Tab or Enter. `type` stops at the first runtime error.
- The visible part of a node is its painted rectangle inside the window and inside every enclosing `ScrollView`. A pointer or `wheel` step fails with `play.node` when the node does not exist, when that part is empty, or when its center lies in a rounded corner that a `ScrollView` clips away. An `expect` step reads nodes whether they are visible or not.
- `expect text` fails with `play.expect` on a node without text, such as a `Column`.

**Frames**

- The runner submits a frame before the first step. `click`, `press` and `release` always submit one. `viewport` does when the size changes, and every other input step does when the engine reports a change. `expect` submits none.
- A committed frame can ask for another, for example because an `on_mount` hook wrote state. The runner submits those as well before the next step, so `expect` reads a settled frame. More than 100 frames for one step fail with `play.limit`.

**Errors**

- A runtime error must be answered: the next step has to be an `expect error` whose TEXT occurs in one of the errors of the last input step, and it clears all of them. Otherwise the run fails with `play.runtime` at the line of the step that failed. An `expect error` after a step that reported no runtime error fails with `play.expect`.
- The first failure ends the run with exit status 1.

**Output**

- Success prints `{"schema_version":1,"kind":"play","ok":true,"steps":8,"frames":6}`.
- Failure prints `"ok":false` with `line`, `code` and `message`. The codes are `play.io` (the script cannot be read or is not UTF-8), `play.syntax`, `play.node`, `play.expect`, `play.runtime` and `play.limit`. `line` is `null` when no line applies: `play.io`, a script that is too large, and any failure before the first step, while the program starts or settles its first frame.
- A `.wf` file that cannot be read, has errors or declares no component prints the same diagnostic report as `weft snapshot`, with the code `play.component` in the last case.

**Limits and options**

- 1 MiB per script and 10,000 steps after repetition. `--repeat N` runs all steps N times in the same program; N is an integer of at least 1.
- `--frame-stats` adds the key `frame_stats` to the output of a successful run. It holds the keys `source` (`"headless"`), `frames`, `window`, `unit`, `stages` and `total` of section 2.3, with the stages `prepare`, `layout`, `measure` and `paint`. There, `total` ends with `paint`.
- Root props keep their defaults, and root callbacks are unbound. A script for a component that needs a host uses a small wrapper component with its own `state`. For the Todo, `Task` and `TodoApp` become `pub`, and the wrapper lives in `examples/todo/`.

## 3. Alternatives Considered

- **A clock inside the engine.** Simpler to write, but tests would depend on time, and the engine would read clocks nobody asked for.
- **The `tracing` crate.** It is flexible, but it adds a dependency to crates that have none or few, and percentiles would still be our work.
- **GPU timestamps.** They need an optional adapter feature, and Vello records its passes itself. A later RFC can add a `gpu` stage; `stage()` already returns an `Option`.
- **`present` as part of `submit`.** Some drivers wait for the display in `present`, which would then look like submission cost.
- **Root prop values in scripts.** They would need a syntax for records, lists and options, and could not answer callbacks. A wrapper component does both.
- **JSON scripts.** They need a parser in the CLI, and they are hard to write by hand.
- **Scripts as `.wf` syntax.** Tests are not UI, and this would enlarge the language for tooling.
- **Pixel or image comparison.** It needs a GPU in CI and exact fonts. Text, focus and structure cover most interaction bugs.

## 4. Compatibility & Migration Impact

No `.wf` file changes meaning. The CLI gains one command and two flags, and its output without them is unchanged. The `weft-host` API gains one method and three types. In the Todo example, one record and one component become `pub`. Crate boundaries, the MSRV and the dependency list do not change.

## 5. Acceptance Tests

- **Engine.** The order of stage notices for a first frame, a click, a reload, a failed reload and a failed frame. Without a listener, output and paint list are identical.
- **Host.** Records for submitted frames only, `measure` subtracted from its surrounding stage, a failed reload counted only in `total`, `total` at least the sum of the stages, all with a fake clock. Handler order, replacement and panic. Nearest-rank percentiles for 0, 1, 2, 100 and more than `capacity` records, and for `p` of 0, 1, 100 and 101.
- **CLI.** The JSON keys and types for each command, including a run without a frame. `run` and `dev` without the flag print nothing new.
- **Scripts.** Every step kind, every failure code with its line or `null`, each limit, and a hook that writes state on every frame. The scripts for counter, checklist and Todo run in CI on all three systems, and the Todo script toggles one task twice with Enter without another Tab.
- **Native.** One `--frame-stats` run each for `run` and `dev` on Windows.
- **Baseline.** Recorded numbers for the counter, the checklist and a list of 1,000 tasks, with the processor, the GPU, the backend, the window size, the build profile and the number of frames.
- **Docs.** The architecture document, the threat model (script and frame limits), `AGENTS.md` and the README describe the new command and flags and distinguish CPU time from GPU time. The roadmap moves backdrop blur out of M4. English and Chinese stay in step.

### 5.1 Native runs and first numbers

On 2026-12-22, `run --frame-stats` with the three programs below and `dev --frame-stats` with the counter each reported all eight stages, and one record for each submitted frame, on Windows 11 x64 with an AMD Ryzen 9 5900HX and an NVIDIA GeForce RTX 3080 Laptop GPU on Vulkan. The build was the `release` profile, the display scale 1.25. Each run moved the focus to one control with Tab and activated it many times with Enter. The program with 1,000 tasks is the Todo view in a generated wrapper that is not in the repository.

The numbers are CPU time on the window thread in microseconds, not GPU time. They come from one run each, while other programs used the processor, and three headless runs of the same steps on that day differed by up to two times. They show the order of magnitude and which stage dominates. They are not a benchmark, and no performance claim may rest on them.

| Program | Window | Frames | `measure` p50 | `encode` p50 | `submit` p50 | `total` p50 | `total` p95 | `total` p99 | `total` max |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Counter | 560 × 380 | 306 | 160 | 77 | 963 | 1,502 | 2,466 | 3,066 | 12,018 |
| Checklist | 900 × 700 | 311 | 427 | 208 | 905 | 1,962 | 2,325 | 3,141 | 15,665 |
| 1,000 tasks | 560 × 380 | 158 | 22,240 | 14,550 | 9,130 | 62,550 | 110,853 | 122,881 | 125,609 |

With 1,000 tasks, every frame of these runs measured and shaped the text of all rows again, visible or not. The text cache and the culling added afterwards ([architecture](../architecture.md)) avoid that; these numbers predate them.
