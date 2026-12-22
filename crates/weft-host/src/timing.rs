//! Frame timing records and statistics (RFC 0013).
//!
//! Every time here is CPU time on the window thread, not GPU time.

use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

/// Most records that [`FrameStats`] keeps.
const MAX_CAPACITY: usize = 65_536;
const STAGES: usize = 8;

/// One stage of a submitted frame: wall-clock time on the window thread, and no moment counts
/// twice (RFC 0013 Stages).
///
/// This is CPU time, not GPU time: [`Submit`](Self::Submit) ends when the commands are queued,
/// and the time the GPU needs for them is not measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FrameStage {
    /// Reload migration, evaluation, the instance tree and the element tree.
    Prepare,
    /// Flexbox computation.
    Layout,
    /// All text measurement and text queries of the frame, wherever they happen; subtracted from
    /// the stage they interrupt.
    Measure,
    /// Everything from the end of layout to the finished paint list, including hover lookup, the
    /// hit map and the focus order.
    Paint,
    /// Reconfiguring the surface and acquiring its texture; waiting for the display often shows
    /// up here.
    Acquire,
    /// Turning the paint list into a Vello scene, including shaping the text again.
    Encode,
    /// Rendering to a texture, the blit and the queue submission. It ends when the commands are
    /// queued.
    Submit,
    /// Presenting the texture; some drivers wait for the display here.
    Present,
}

/// The timing record of one submitted frame (RFC 0013).
///
/// All times are CPU time on the window thread, not GPU time.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct FrameTiming {
    sequence: u64,
    total: Duration,
    interval: Option<Duration>,
    stages: [Option<Duration>; STAGES],
}

impl FrameTiming {
    /// Number of this frame among the submitted ones: 1 for the first.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Time from the start of the redraw to the end of presentation. It can exceed the sum of
    /// the stages, because work between them belongs to none.
    pub fn total(&self) -> Duration {
        self.total
    }

    /// Time between the starts of this and the previous submitted frame, or `None` for the
    /// first. The window redraws on demand, so an interval is not a frame rate.
    pub fn interval(&self) -> Option<Duration> {
        self.interval
    }

    /// Time spent in `stage`, or `None` when this source cannot measure it.
    pub fn stage(&self, stage: FrameStage) -> Option<Duration> {
        self.stages[stage as usize]
    }
}

/// Statistics over the most recent frame records (RFC 0013).
///
/// All times are CPU time on the window thread, not GPU time.
///
/// A percentile is the nearest rank: with `n` values in ascending order, it is number
/// `ceil(p * n / 100)`, without interpolation.
#[derive(Debug, Clone)]
pub struct FrameStats {
    capacity: usize,
    frames: u64,
    records: VecDeque<FrameTiming>,
}

impl FrameStats {
    /// Keep the last `capacity` records, clamped to `1..=65_536`.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.clamp(1, MAX_CAPACITY),
            frames: 0,
            records: VecDeque::new(),
        }
    }

    /// Add one record, dropping the oldest one when full.
    pub fn record(&mut self, timing: &FrameTiming) {
        if self.records.len() == self.capacity {
            self.records.pop_front();
        }
        self.records.push_back(*timing);
        self.frames = self.frames.saturating_add(1);
    }

    /// Number of all records ever added.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Number of records that the percentiles and maxima cover.
    pub fn window(&self) -> usize {
        self.records.len()
    }

    /// The `p`th percentile of `stage` over the covered frames that have it. `None` for `p`
    /// outside `1..=100`, and when no covered frame has the stage.
    pub fn percentile(&self, stage: FrameStage, p: u8) -> Option<Duration> {
        nearest_rank(self.records.iter().filter_map(|r| r.stage(stage)), p)
    }

    /// The longest `stage` of the covered frames, or `None` when none has it.
    pub fn max(&self, stage: FrameStage) -> Option<Duration> {
        self.records.iter().filter_map(|r| r.stage(stage)).max()
    }

    /// The `p`th percentile of the total times. `None` for `p` outside `1..=100`, and without a
    /// record.
    pub fn total_percentile(&self, p: u8) -> Option<Duration> {
        nearest_rank(self.records.iter().map(FrameTiming::total), p)
    }

    /// The longest total time of the covered frames, or `None` without a record.
    pub fn total_max(&self) -> Option<Duration> {
        self.records.iter().map(FrameTiming::total).max()
    }
}

fn nearest_rank(values: impl Iterator<Item = Duration>, p: u8) -> Option<Duration> {
    if !(1..=100).contains(&p) {
        return None;
    }
    let mut values: Vec<Duration> = values.collect();
    let rank = (usize::from(p) * values.len()).div_ceil(100);
    let index = rank.checked_sub(1)?;
    Some(*values.select_nth_unstable(index).1)
}

/// Builds [`FrameTiming`] records from stage notices. It owns the only clock that timing reads.
///
/// Used by the window host and by the headless runner of `weft-cli`; not a stable API.
#[doc(hidden)]
pub struct FrameRecorder {
    clock: Box<dyn FnMut() -> Duration>,
    start: Duration,
    /// The running stage and when it began.
    current: Option<(FrameStage, Duration)>,
    /// The stage that a text call interrupted.
    interrupted: Option<FrameStage>,
    stages: [Option<Duration>; STAGES],
    last_submitted: Option<Duration>,
    sequence: u64,
}

impl fmt::Debug for FrameRecorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameRecorder")
            .field("sequence", &self.sequence)
            .finish_non_exhaustive()
    }
}

impl FrameRecorder {
    /// A recorder that reads `clock`, the time since any fixed origin.
    pub fn new(clock: impl FnMut() -> Duration + 'static) -> Self {
        Self {
            clock: Box::new(clock),
            start: Duration::ZERO,
            current: None,
            interrupted: None,
            stages: [None; STAGES],
            last_submitted: None,
            sequence: 0,
        }
    }

    /// A redraw starts.
    pub fn begin(&mut self) {
        self.current = None;
        self.interrupted = None;
        self.stages = [None; STAGES];
        self.start = (self.clock)();
    }

    /// End the running stage and start `stage` at the same moment.
    pub fn stage(&mut self, stage: FrameStage) {
        let now = (self.clock)();
        self.close(now);
        if stage == FrameStage::Prepare {
            // A second `Prepare` follows a failed reload candidate, which counts only in `total`.
            for dropped in [FrameStage::Prepare, FrameStage::Layout, FrameStage::Paint] {
                self.stages[dropped as usize] = None;
            }
            self.stages[FrameStage::Measure as usize] = Some(Duration::ZERO);
        }
        self.current = Some((stage, now));
    }

    /// A text call begins: it interrupts the running stage.
    pub fn measure_begin(&mut self) {
        let now = (self.clock)();
        self.interrupted = self.current.map(|(stage, _)| stage);
        self.close(now);
        self.current = Some((FrameStage::Measure, now));
    }

    /// The text call ended: the interrupted stage continues.
    pub fn measure_end(&mut self) {
        let now = (self.clock)();
        self.close(now);
        self.current = self.interrupted.take().map(|stage| (stage, now));
    }

    /// End the running stage without starting another.
    pub fn pause(&mut self) {
        let now = (self.clock)();
        self.close(now);
    }

    /// The redraw ended. Returns the record of a `submitted` frame; otherwise nothing, and
    /// neither the sequence nor the base of the next interval changes.
    pub fn finish(&mut self, submitted: bool) -> Option<FrameTiming> {
        let now = (self.clock)();
        self.close(now);
        if !submitted {
            return None;
        }
        self.sequence = self.sequence.saturating_add(1);
        let interval = self
            .last_submitted
            .replace(self.start)
            .map(|last| self.start.saturating_sub(last));
        Some(FrameTiming {
            sequence: self.sequence,
            total: now.saturating_sub(self.start),
            interval,
            stages: self.stages,
        })
    }

    fn close(&mut self, now: Duration) {
        if let Some((stage, began)) = self.current.take() {
            let spent = self.stages[stage as usize].get_or_insert(Duration::ZERO);
            *spent += now.saturating_sub(began);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    const ALL: [FrameStage; STAGES] = [
        FrameStage::Prepare,
        FrameStage::Layout,
        FrameStage::Measure,
        FrameStage::Paint,
        FrameStage::Acquire,
        FrameStage::Encode,
        FrameStage::Submit,
        FrameStage::Present,
    ];

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// A recorder with a clock that the test sets.
    fn recorder() -> (FrameRecorder, Rc<Cell<u64>>) {
        let now = Rc::new(Cell::new(0));
        let clock = Rc::clone(&now);
        (FrameRecorder::new(move || ms(clock.get())), now)
    }

    fn advance(now: &Cell<u64>, by: u64) {
        now.set(now.get() + by);
    }

    fn stages(timing: &FrameTiming) -> [Option<Duration>; STAGES] {
        ALL.map(|stage| timing.stage(stage))
    }

    fn sum(timing: &FrameTiming) -> Duration {
        ALL.iter().filter_map(|stage| timing.stage(*stage)).sum()
    }

    #[test]
    fn eight_stages_follow_each_other_and_the_gaps_count_only_in_total() {
        let (mut r, now) = recorder();
        advance(&now, 100);
        r.begin();
        advance(&now, 1);
        for (i, stage) in ALL.into_iter().enumerate() {
            if stage == FrameStage::Measure {
                continue;
            }
            r.stage(stage);
            advance(&now, i as u64 + 1);
        }
        r.pause();
        advance(&now, 5);
        let timing = r.finish(true).expect("submitted");
        assert_eq!(
            stages(&timing),
            [1, 2, 0, 4, 5, 6, 7, 8].map(|n| Some(ms(n)))
        );
        assert_eq!(timing.sequence(), 1);
        assert_eq!(timing.interval(), None);
        assert_eq!(timing.total(), ms(1 + 33 + 5));
        assert!(timing.total() >= sum(&timing));
    }

    #[test]
    fn text_calls_are_taken_out_of_the_stage_they_interrupt() {
        let (mut r, now) = recorder();
        r.begin();
        let text = |r: &mut FrameRecorder, spent| {
            r.measure_begin();
            advance(&now, spent);
            r.measure_end();
        };
        // The very first thing in a stage.
        r.stage(FrameStage::Prepare);
        text(&mut r, 1);
        advance(&now, 10);
        r.stage(FrameStage::Layout);
        advance(&now, 20);
        text(&mut r, 2);
        advance(&now, 30);
        r.stage(FrameStage::Paint);
        advance(&now, 40);
        // Two in a row.
        text(&mut r, 3);
        text(&mut r, 4);
        advance(&now, 50);
        let timing = r.finish(true).expect("submitted");
        assert_eq!(timing.stage(FrameStage::Prepare), Some(ms(10)));
        assert_eq!(timing.stage(FrameStage::Layout), Some(ms(50)));
        assert_eq!(timing.stage(FrameStage::Paint), Some(ms(90)));
        assert_eq!(timing.stage(FrameStage::Measure), Some(ms(10)));
        assert_eq!(timing.stage(FrameStage::Acquire), None);
        assert_eq!(timing.total(), ms(160));
        assert_eq!(sum(&timing), timing.total());
    }

    #[test]
    fn a_failed_reload_attempt_counts_only_in_total() {
        let (mut r, now) = recorder();
        r.begin();
        for stage in [FrameStage::Prepare, FrameStage::Layout, FrameStage::Paint] {
            r.stage(stage);
            advance(&now, 100);
            r.measure_begin();
            advance(&now, 7);
            r.measure_end();
        }
        r.stage(FrameStage::Prepare);
        advance(&now, 1);
        r.stage(FrameStage::Layout);
        advance(&now, 2);
        let timing = r.finish(true).expect("submitted");
        assert_eq!(timing.stage(FrameStage::Prepare), Some(ms(1)));
        assert_eq!(timing.stage(FrameStage::Layout), Some(ms(2)));
        assert_eq!(timing.stage(FrameStage::Measure), Some(ms(0)));
        assert_eq!(timing.stage(FrameStage::Paint), None);
        assert_eq!(timing.total(), ms(321 + 3));
        assert!(timing.total() >= sum(&timing));
    }

    #[test]
    fn an_unsubmitted_redraw_changes_neither_sequence_nor_interval() {
        let (mut r, now) = recorder();
        let mut redraw = |at: u64, submitted: bool| {
            now.set(at);
            r.begin();
            r.stage(FrameStage::Prepare);
            advance(&now, 3);
            r.finish(submitted)
        };
        let first = redraw(10, true).expect("submitted");
        assert!(redraw(20, false).is_none());
        let second = redraw(50, true).expect("submitted");
        assert_eq!((first.sequence(), second.sequence()), (1, 2));
        assert_eq!(first.interval(), None);
        assert_eq!(second.interval(), Some(ms(40)));
        assert_eq!(second.stage(FrameStage::Prepare), Some(ms(3)));
        assert!(second.total() >= sum(&second));
    }

    /// Records with a total of `n` ms, and a layout of `n` ms when `n` is even.
    fn stats(capacity: usize, count: u64) -> FrameStats {
        let (mut r, now) = recorder();
        let mut stats = FrameStats::new(capacity);
        // Descending, so that the order of arrival is not the sorted order.
        for n in (1..=count).rev() {
            r.begin();
            if n % 2 == 0 {
                r.stage(FrameStage::Layout);
            }
            advance(&now, n);
            stats.record(&r.finish(true).expect("submitted"));
        }
        stats
    }

    #[test]
    fn percentiles_are_nearest_rank() {
        let empty = stats(10, 0);
        assert_eq!((empty.frames(), empty.window()), (0, 0));
        assert_eq!(empty.total_percentile(50), None);
        assert_eq!(empty.total_max(), None);
        assert_eq!(empty.percentile(FrameStage::Layout, 50), None);
        assert_eq!(empty.max(FrameStage::Layout), None);

        let one = stats(10, 1);
        for p in [1, 50, 100] {
            assert_eq!(one.total_percentile(p), Some(ms(1)), "p={p}");
        }

        let two = stats(10, 2);
        assert_eq!(two.total_percentile(1), Some(ms(1)));
        assert_eq!(two.total_percentile(50), Some(ms(1)));
        assert_eq!(two.total_percentile(51), Some(ms(2)));
        assert_eq!(two.total_percentile(100), Some(ms(2)));

        let hundred = stats(100, 100);
        for p in [1, 50, 95, 99, 100] {
            assert_eq!(hundred.total_percentile(p), Some(ms(p.into())), "p={p}");
        }
        for p in [0, 101, u8::MAX] {
            assert_eq!(hundred.total_percentile(p), None, "p={p}");
            assert_eq!(hundred.percentile(FrameStage::Layout, p), None, "p={p}");
        }
        assert_eq!(hundred.total_max(), Some(ms(100)));
    }

    #[test]
    fn a_stage_that_only_some_frames_have_is_ranked_over_those() {
        let stats = stats(10, 5);
        // Only the frames of 2 ms and 4 ms have a layout.
        assert_eq!(stats.percentile(FrameStage::Layout, 50), Some(ms(2)));
        assert_eq!(stats.percentile(FrameStage::Layout, 51), Some(ms(4)));
        assert_eq!(stats.max(FrameStage::Layout), Some(ms(4)));
        assert_eq!(stats.percentile(FrameStage::Present, 50), None);
        assert_eq!(stats.max(FrameStage::Present), None);
    }

    #[test]
    fn only_the_last_capacity_records_are_covered() {
        // Records arrive as 5, 4, 3, 2, 1: the oldest (5) is dropped.
        let over = stats(4, 5);
        assert_eq!((over.frames(), over.window()), (5, 4));
        assert_eq!(over.total_max(), Some(ms(4)));
        assert_eq!(over.total_percentile(1), Some(ms(1)));

        let zero = stats(0, 3);
        assert_eq!((zero.frames(), zero.window()), (3, 1));
        assert_eq!(zero.total_max(), Some(ms(1)));

        let huge = stats(usize::MAX, MAX_CAPACITY as u64 + 1);
        assert_eq!(huge.frames(), MAX_CAPACITY as u64 + 1);
        assert_eq!(huge.window(), MAX_CAPACITY);
    }
}
