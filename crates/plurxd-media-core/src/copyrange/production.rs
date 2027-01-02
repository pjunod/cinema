//! A single already-authorized physical producer and its append-only range.
//! The Source actor retains grant/assignment/lease authority; this owner only
//! joins the child and outputs and commits the verified physical observations.
use super::{
    meter::{await_reporting_stall, ProductionMark, ProductionMeter, ProductionStall},
    CopyClockCensus, CopyMuxEvent, CopyRangeFiles, CopyRangePublisher, ObservedCopyMux,
    RunningCopyGeneration,
};
use crate::copy_analysis::CopyRangeCheckpoint;
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio_util::sync::CancellationToken;

/// Bound the bytes we wait for by what both hops can move. Sample at
/// the first committed fragment, before any intentional bank hold. Counting
/// held time as production time would progressively shrink a healthy bank.
#[derive(Clone, Copy)]
pub(super) struct CopySupply {
    title_bps: u64,
    link_kbps: Option<u32>,
    started: Instant,
}

impl CopySupply {
    pub(super) fn new(title_bps: u64, link_kbps: Option<u32>) -> Self {
        Self {
            title_bps,
            link_kbps,
            started: Instant::now(),
        }
    }

    pub(super) fn first_window_ms(self, bytes: u64, seconds: f64) -> u64 {
        self.window_ms(bytes, seconds * 1000.0, self.started.elapsed(), 12_000)
    }

    fn window_ms(
        self,
        bytes: u64,
        media_ms: f64,
        elapsed: std::time::Duration,
        budget_ms: u64,
    ) -> u64 {
        let title = if self.title_bps > 0 {
            self.title_bps as f64 / 8000.0
        } else {
            bytes as f64 / media_ms.max(1.0)
        }
        .max(1.0); // bytes per millisecond
        let production = bytes as f64 / (elapsed.as_secs_f64() * 1000.0).max(1.0);
        let link = self
            .link_kbps
            .filter(|v| *v > 0)
            .map_or(production, |v| f64::from(v) / 8.0);
        // Leave headroom inside the 35 s Source preparation deadline for
        // census, admission and rounding up to a complete fragment. A fast
        // remux must not bank an unbounded number of bytes on a fast LAN.
        let byte_budget = production.min(link).min(8_000.0) * budget_ms as f64;
        (byte_budget / title).floor().max(1.0) as u64
    }
}

#[derive(Default)]
struct DeliveryAnchor(i64);

impl DeliveryAnchor {
    fn served(&mut self, end_ms: i64) {
        self.0 = self.0.max(end_ms);
    }

    fn hold(&self, end: f64, estimated: i64, held: bool, low: u64, high: u64) -> (u64, bool) {
        let lead = (end - estimated.max(self.0) as f64).floor().max(0.0) as u64;
        (lead, if held { lead > low } else { lead >= high })
    }
}

struct ReadBank {
    delivery: DeliveryAnchor,
    observer: crate::source_custody::SourceObserver,
    anchor_ms: i64,
    snapshot: Option<crate::playback_control::PlaybackDemandSnapshot>,
    observed_at: Instant,
    low_ms: u64,
    high_ms: u64,
    held: bool,
}
/// Classify premature EOF caused by the seek bootstrap ceiling. Before a
/// read is refused at that ceiling, an unverified landing says nothing about
/// why the producer ended.
pub(super) fn landing_failure(
    seek_bootstrap: &crate::source_input::SourceSeekBootstrap,
    error: String,
) -> String {
    landing_failure_code(seek_bootstrap.refused_read(), error)
}
fn landing_failure_code(bootstrap_refused_read: bool, error: String) -> String {
    if bootstrap_refused_read
        && matches!(
            error.as_str(),
            "copy_child_failed"
                | "copy_av_truncated"
                | "copy_output_incomplete"
                | "copy_pair_incomplete"
                | "copy_init_missing"
                | "copy_inspection_incomplete"
        )
    {
        "copy_sync_unverified".to_owned()
    } else {
        error
    }
}

#[cfg(test)]
mod landing_failure_tests {
    use super::landing_failure_code;

    /// Avatar 6751 (2026-11-23): a restart's range ran out of the mux's
    /// input hold on 70 MB 4K fragments and was reported to the viewer as
    /// an unverified landing. A specific copy refusal keeps its cause even
    /// when an input read also hit the ceiling.
    #[test]
    fn an_input_limit_is_never_reported_as_an_unverified_landing() {
        assert_eq!(
            landing_failure_code(true, "copy_range_input_limit".into()),
            "copy_range_input_limit"
        );
        assert_eq!(
            landing_failure_code(true, "copy_observation_skew".into()),
            "copy_observation_skew"
        );
        assert_eq!(
            landing_failure_code(true, "hevc_configuration_unsupported".into()),
            "hevc_configuration_unsupported"
        );
    }

    #[test]
    fn a_failed_hevc_inspection_keeps_its_cause_before_landing() {
        for refused_read in [false, true] {
            assert_eq!(
                landing_failure_code(refused_read, "copy_hevc_inspection_failed".into()),
                "copy_hevc_inspection_failed"
            );
        }
    }

    #[test]
    fn a_short_copy_needs_a_refused_bootstrap_read_to_report_unverified_landing() {
        for code in ["copy_child_failed", "copy_av_truncated"] {
            assert_eq!(landing_failure_code(false, code.into()), code);
            assert_eq!(
                landing_failure_code(true, code.into()),
                "copy_sync_unverified"
            );
        }
    }
}

/// What a range has produced, on the film's timeline: its origin (the film
/// time a player puts at its own time zero, [`super::CopyClockCensus::range_origin_ms`])
/// and the media committed after it. A seeked range's origin is its landing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ProducedRange {
    pub(crate) origin_ms: i64,
    /// Committed segments' durations, summed, in milliseconds.
    pub(crate) produced_ms: f64,
    pub(crate) segments: usize,
    pub(crate) complete: bool,
}
impl ProducedRange {
    /// `None` until the range has an origin.
    pub(crate) fn of(files: &CopyRangeFiles) -> Option<Self> {
        Some(Self {
            origin_ms: files.media_origin_ms()?,
            produced_ms: files
                .segments()
                .iter()
                .map(|segment| segment.seconds * 1000.0)
                .sum(),
            segments: files.segments().len(),
            complete: files.complete(),
        })
    }
    /// The film time up to which media is produced. The read bank's lead,
    /// the stall judgement's produced end, the segment log and Start's
    /// eligibility all read this one figure.
    pub(crate) fn end_ms(&self) -> f64 {
        self.origin_ms as f64 + self.produced_ms
    }
    /// The produced range a viewer's position may be inside, as whole
    /// milliseconds clamped at zero, for Status and control: `None` when
    /// either bound is outside the wire's safe integers.
    pub(crate) fn bounds_ms(&self) -> Option<(i64, i64)> {
        const MAX_SAFE: i64 = 9_007_199_254_740_991;
        if !(-MAX_SAFE..=MAX_SAFE).contains(&self.origin_ms)
            || !self.produced_ms.is_finite()
            || self.produced_ms < 0.0
        {
            return None;
        }
        let produced = self.produced_ms.floor();
        if produced > MAX_SAFE as f64 {
            return None;
        }
        let end = self
            .origin_ms
            .checked_add(produced as i64)
            .filter(|end| *end <= MAX_SAFE)?;
        Some((self.origin_ms.max(0), end.max(0)))
    }
}

/// Whether a range can answer a Start that asked to begin at a film time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartWindow {
    /// The request is inside the range, with the window ahead of it
    /// produced, or the range is complete past it.
    Eligible,
    /// Not yet: more production may make it eligible.
    NotYet,
    /// The range ended before the requested time.
    PastEnd,
    /// A negative request or an empty window.
    Invalid,
}

/// The Start rule: eligible once a committed segment exists, the produced
/// end is past `requested_ms`, and `forward_ms` of media is produced beyond
/// it, or the range is complete (a short tail needs no invented media).
/// Pure: the same answer for the same facts, wherever they come from.
pub(crate) fn start_window(
    range: Option<ProducedRange>,
    requested_ms: i64,
    forward_ms: u64,
) -> StartWindow {
    if requested_ms < 0 || forward_ms == 0 {
        return StartWindow::Invalid;
    }
    let Some(range) = range else {
        return StartWindow::NotYet;
    };
    let end = range.end_ms();
    if !end.is_finite() {
        return StartWindow::NotYet;
    }
    let request = requested_ms as f64;
    if range.segments != 0
        && end > request
        && (end - request >= forward_ms as f64 || range.complete)
    {
        return StartWindow::Eligible;
    }
    if range.complete {
        StartWindow::PastEnd
    } else {
        StartWindow::NotYet
    }
}

#[cfg(test)]
mod start_window_tests {
    use super::{start_window, ProducedRange, StartWindow};
    fn range(origin_ms: i64, produced_ms: f64, complete: bool) -> Option<ProducedRange> {
        Some(ProducedRange {
            origin_ms,
            produced_ms,
            segments: usize::from(produced_ms > 0.0),
            complete,
        })
    }
    /// A resume at one hour lands up to 16 s before it; Start needs the
    /// native window (48 s) past the resume, so 48 to 64 s of media
    /// measured from the landing, never the hour itself.
    #[test]
    fn a_deep_resume_needs_its_window_from_the_landing() {
        let (landing, resume, window) = (3_584_000, 3_600_000, 48_000);
        assert_eq!(
            start_window(range(landing, 63_999.0, false), resume, window),
            StartWindow::NotYet
        );
        assert_eq!(
            start_window(range(landing, 64_000.0, false), resume, window),
            StartWindow::Eligible
        );
        // Measured from the head instead, the same media is never enough.
        assert_eq!(
            start_window(range(0, 64_000.0, false), resume, window),
            StartWindow::NotYet
        );
    }
    #[test]
    fn a_complete_range_answers_its_tail_and_refuses_past_its_end() {
        assert_eq!(
            start_window(range(1_917, 2_083.0, true), 2_500, 48_000),
            StartWindow::Eligible
        );
        assert_eq!(
            start_window(range(1_917, 2_083.0, true), 4_000, 48_000),
            StartWindow::PastEnd
        );
        assert_eq!(
            start_window(range(1_917, 0.0, true), 1_917, 48_000),
            StartWindow::PastEnd
        );
    }
    #[test]
    fn no_origin_no_segment_or_a_bad_request_is_never_eligible() {
        assert_eq!(start_window(None, 0, 16_000), StartWindow::NotYet);
        assert_eq!(
            start_window(range(0, 0.0, false), 0, 16_000),
            StartWindow::NotYet
        );
        assert_eq!(
            start_window(range(0, f64::NAN, false), 0, 16_000),
            StartWindow::NotYet
        );
        assert_eq!(
            start_window(range(0, 20_000.0, false), -1, 16_000),
            StartWindow::Invalid
        );
        assert_eq!(
            start_window(range(0, 20_000.0, false), 0, 0),
            StartWindow::Invalid
        );
        // A B-frame head's negative origin still starts at zero.
        assert_eq!(
            start_window(range(-83, 16_083.0, false), 0, 16_000),
            StartWindow::Eligible
        );
    }
}

/// Whether a pipe event is the producer's progress: media its child
/// delivered on the AV or canonical pipe. The clock pipe follows the media,
/// stderr (the diagnostic pipe) carries warnings a stuck child can loop on,
/// and an end is no new output.
fn advances(event: &super::pipes::CopyPipeEvent) -> bool {
    use super::pipes::{CopyPipeEvent, CopyPipeKind};
    matches!(
        event,
        CopyPipeEvent::Data(CopyPipeKind::Av | CopyPipeKind::Canonical, bytes) if !bytes.is_empty()
    )
}

/// A producer a resource wait can watch: what it has committed, and whether
/// it advanced since.
pub(crate) trait CommitProgress {
    type Mark: Copy + std::fmt::Debug + Send;
    fn mark(&self) -> impl std::future::Future<Output = Self::Mark> + Send;
    fn stalled_since(&self, mark: Self::Mark) -> impl std::future::Future<Output = bool> + Send;
}

/// How a wait for a resource the producer has not committed yet ended at
/// its deadline.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DeadlineEnd {
    /// Production advanced during the wait: a slow producer, and the next
    /// request may find the resource.
    Slow,
    /// Nothing was committed in the whole wait window, and the producer did
    /// not hold by design: it is stuck.
    Stalled,
}

/// One resource wait over a producer. The wait window is this waiter's
/// life: what the producer has committed when it begins is what the
/// deadline is judged against. It adds no timer beyond the caller's own
/// deadline.
pub(crate) struct CommitWaiter<'a, P: CommitProgress> {
    progress: &'a P,
    waited: P::Mark,
    deadline: tokio::time::Instant,
}
impl<'a, P: CommitProgress> CommitWaiter<'a, P> {
    pub(crate) async fn begin(progress: &'a P, deadline: tokio::time::Instant) -> Self {
        Self {
            progress,
            waited: progress.mark().await,
            deadline,
        }
    }
    /// Wait for the producer's next change, enabled by the caller before it
    /// last probed, or for the deadline.
    pub(crate) async fn changed(
        &self,
        changed: std::pin::Pin<&mut tokio::sync::futures::Notified<'_>>,
    ) -> Result<(), DeadlineEnd> {
        if tokio::time::timeout_at(self.deadline, changed)
            .await
            .is_ok()
        {
            return Ok(());
        }
        Err(if self.progress.stalled_since(self.waited).await {
            DeadlineEnd::Stalled
        } else {
            DeadlineEnd::Slow
        })
    }
}

impl CommitProgress for CopyRangeProduction {
    type Mark = ProductionMark;
    async fn mark(&self) -> ProductionMark {
        CopyRangeProduction::mark(self)
    }
    async fn stalled_since(&self, mark: ProductionMark) -> bool {
        CopyRangeProduction::stalled_since(self, mark)
    }
}

pub(crate) struct CopyRangeProduction {
    pub(crate) files: AsyncMutex<CopyRangeFiles>,
    pub(crate) changed: Notify,
    publisher: CopyRangePublisher,
    stop: CancellationToken,
    outcome: Mutex<Option<Result<(), String>>>,
    bank: AsyncMutex<ReadBank>,
    /// `bank.held`, readable without the bank's lock, and whether a wait
    /// that saw no commit met a stuck producer.
    stall: ProductionStall,
    seek_bootstrap: crate::source_input::SourceSeekBootstrap,
    wanted_ms: i64,
    supply: CopySupply,
    // Start and production use the same sample. The bank can never
    // stop a producer short of the window Start is waiting for.
    window_ms: std::sync::OnceLock<u64>,
    /// The playback output's decode clock at the playlist's start (its first
    /// fragment's earliest decode time, as ticks and timescale), set with the
    /// origin. A player places captions against this clock.
    output_zero: std::sync::OnceLock<(u64, u32)>,
    /// The most this copy was charged. The charge itself belongs to the mux
    /// alone, so it returns to the pool the moment the mux is dropped, when
    /// `run` ends however it ends; the production only reads its peak.
    memory_peak: Arc<std::sync::atomic::AtomicU64>,
    /// The charge, without keeping it alive: a test can see it is gone.
    #[cfg(any(test, feature = "test-support"))]
    memory: std::sync::Weak<crate::admission::CopyMemoryPermit>,
}
impl CopyRangeProduction {
    /// The copy's memory charge now (`None` once released) and its peak,
    /// for a test of the drive loop's fit, settle and release.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn memory_for_test(&self) -> (Option<u64>, u64) {
        (
            self.memory.upgrade().map(|memory| memory.bytes()),
            self.memory_peak.load(std::sync::atomic::Ordering::SeqCst),
        )
    }
    /// Must be retained by the actual serving actor until wait_stopped joins
    /// every physical operation. HTTP waiter cancellation does not own it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start(
        files: CopyRangeFiles,
        running: RunningCopyGeneration,
        mux: ObservedCopyMux,
        census: Arc<CopyClockCensus>,
        canonical_title_start: u64,
        observer: crate::source_custody::SourceObserver,
        initial_anchor_ms: i64,
        title_bps: u64,
        link_kbps: Option<u32>,
        watermarks: (u64, u64),
        seek_bootstrap: crate::source_input::SourceSeekBootstrap,
    ) -> Arc<Self> {
        let publisher = files.publisher();
        let memory_peak = mux.memory().peak_handle();
        #[cfg(any(test, feature = "test-support"))]
        let memory = Arc::downgrade(&mux.memory());
        let production = Arc::new(Self {
            memory_peak,
            #[cfg(any(test, feature = "test-support"))]
            memory,
            files: AsyncMutex::new(files),
            changed: Notify::new(),
            publisher,
            stop: CancellationToken::new(),
            outcome: Mutex::new(None),
            seek_bootstrap,
            wanted_ms: initial_anchor_ms,
            supply: CopySupply::new(title_bps, link_kbps),
            window_ms: Default::default(),
            output_zero: std::sync::OnceLock::new(),
            bank: AsyncMutex::new(ReadBank {
                observer,
                anchor_ms: initial_anchor_ms,
                delivery: DeliveryAnchor::default(),
                snapshot: None,
                observed_at: Instant::now(),
                low_ms: watermarks.0,
                high_ms: watermarks.1,
                held: false,
            }),
            stall: ProductionStall::default(),
        });
        let task = Arc::clone(&production);
        tokio::spawn(async move {
            task.run(running, mux, census, canonical_title_start).await;
        });
        production
    }
    /// A served immutable fragment is demand even without control.
    /// Never project each fetch into the replicated store.
    pub(crate) async fn served(&self, end_ms: i64) -> Result<(), String> {
        self.bank.lock().await.delivery.served(end_ms);
        self.refresh_read_bank_inner(false).await
    }

    pub(crate) async fn observe_demand(
        &self,
        demand: crate::playback_control::PlaybackDemandSnapshot,
        watermarks: (u64, u64),
    ) -> Result<(), String> {
        {
            let mut bank = self.bank.lock().await;
            // The viewer's own demand is fresher than any re-anchor a waiting
            // request asked for.
            self.stall.cancel_reanchor();
            bank.anchor_ms = demand.buffer_anchor_ms();
            bank.snapshot = Some(demand);
            bank.observed_at = Instant::now();
            bank.low_ms = watermarks.0;
            bank.high_ms = watermarks.1;
        }
        self.refresh_read_bank().await
    }
    /// Existing Source IO arbitration closes the same gate checked by every
    /// actual positioned read. Holding retains custody/admission; it never
    /// equates a stale lease or paused observer with physical settlement.
    pub(crate) async fn refresh_read_bank(&self) -> Result<(), String> {
        self.refresh_read_bank_inner(true).await
    }
    async fn refresh_read_bank_inner(&self, publish_observation: bool) -> Result<(), String> {
        let mut bank = self.bank.lock().await;
        if let Some(end) = self.stall.take_reanchor() {
            bank.anchor_ms = end;
            bank.snapshot = None;
            bank.observed_at = Instant::now();
        }
        if bank.low_ms == 0 || bank.high_ms <= bank.low_ms {
            return Err("copy_source_watermarks_invalid".into());
        }
        let age = bank.observed_at.elapsed();
        let position = bank
            .snapshot
            .as_ref()
            .map(|demand| crate::playback_control::rolling_estimated_position_ms(demand, age))
            .unwrap_or(bank.anchor_ms)
            .max(0);
        let fresh = bank.snapshot.as_ref().is_some_and(|demand| {
            age <= std::time::Duration::from_secs(5)
                && demand.render_state == crate::playback_control::RenderState::Rendering
        });
        let files = self.files.lock().await;
        let window = self.window_ms.get().copied().unwrap_or(bank.low_ms);
        let low = bank.low_ms.min(window.saturating_mul(2));
        let high = bank.high_ms.min(window.saturating_mul(4)).max(low + 1);
        let (lead, hold) = ProducedRange::of(&files).map_or((None, false), |range| {
            let (lead, hold) = bank
                .delivery
                .hold(range.end_ms(), position, bank.held, low, high);
            (Some(lead), hold)
        });
        let complete = files.complete();
        drop(files);
        if complete {
            return Ok(());
        }
        if bank.held && !hold {
            bank.observer.refill().await?;
            bank.held = false;
            self.stall.holding().set(false);
            return Ok(());
        }
        // Segment checkpoints perform local arithmetic only until an actual
        // physical hold transition. They never replicate per-segment progress.
        if hold == bank.held && !publish_observation {
            return Ok(());
        }
        // The mirror shows the decided hold while the observer records it,
        // so a wait judged meanwhile sees production pausing, not stuck.
        self.stall.holding().set(hold);
        if let Err(error) = bank.observer.rolling(lead, low, high, hold, fresh).await {
            self.stall.holding().set(bank.held);
            return Err(error);
        }
        bank.held = hold;
        Ok(())
    }
    /// [`Self::output_zero`] in 90 kHz ticks, the clock a WebVTT
    /// `X-TIMESTAMP-MAP` is written in; `None` until the origin is known.
    pub(crate) fn output_zero_90khz(&self) -> Option<u64> {
        let &(ticks, timescale) = self.output_zero.get()?;
        let scaled = u128::from(ticks) * 90_000 / u128::from(timescale);
        u64::try_from(scaled).ok()
    }
    pub(crate) fn is_live(&self) -> bool {
        !self.stop.is_cancelled() && self.failed().is_none()
    }
    /// Mirror what `files` has committed for the stall judgement.
    fn record(&self, files: &CopyRangeFiles) {
        let committed = files.segments().len() + usize::from(files.canonical_init().is_some());
        let produced_end_ms = ProducedRange::of(files).map(|range| range.end_ms().floor() as i64);
        self.stall
            .record(committed, files.complete(), produced_end_ms);
    }
    /// Where production stands now. It takes no lock: a request may judge
    /// its deadline while its own read holds the range.
    pub(crate) fn mark(&self) -> ProductionMark {
        self.stall.mark(self.stall.committed())
    }
    /// Whether production is stuck since `mark` ([`ProductionStall`]).
    /// Lock-free, as [`Self::mark`].
    pub(crate) fn stalled_since(&self, mark: ProductionMark) -> bool {
        self.stall.stalled_since(
            mark,
            self.stall.committed(),
            self.stall.complete(),
            self.is_live(),
        )
    }
    pub(crate) fn is_holding(&self) -> bool {
        self.stall.holding().is_held()
    }
    /// A viewer asked for media at the production head while the bank
    /// held: the viewer is at least there, whatever its last demand
    /// snapshot said (a control exchange refused, a player not rendering, an
    /// extrapolation capped). Until production commits again a hold no
    /// longer excuses a wait, and the next read-bank refresh (the owner's
    /// renewal tick) re-anchors the bank to the produced end and decides the
    /// hold again. The request itself takes no lock.
    pub(crate) fn reanchor_at_head(&self) {
        if self.stall.request_reanchor() {
            // The owner loop wakes on this and applies the re-anchor now,
            // rather than at its next renewal tick.
            self.changed.notify_waiters();
        }
    }
    /// The lock-free mirrors the stall judgement reads, and the same facts
    /// read from the range itself: (committed, complete, outputs) each.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn stall_mirrors_for_test(&self) -> ((usize, bool, u64), (usize, bool)) {
        let files = self.files.lock().await;
        let real = (
            files.segments().len() + usize::from(files.canonical_init().is_some()),
            files.complete(),
        );
        (self.stall.mirrors_for_test(), real)
    }
    /// The read bank's anchor, for a test of the re-anchor's application.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn bank_anchor_for_test(&self) -> i64 {
        self.bank.lock().await.anchor_ms
    }
    /// The produced end the stall mirror holds.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn produced_end_for_test(&self) -> Option<i64> {
        self.stall.produced_end_for_test()
    }
    /// Whether a requested re-anchor waits for the next read-bank refresh.
    pub(crate) fn reanchor_pending(&self) -> bool {
        self.stall.reanchor_pending()
    }
    pub(crate) fn retire(&self) {
        self.publisher.retire();
        self.stop.cancel();
        self.changed.notify_waiters();
    }
    pub(crate) fn failed(&self) -> Option<String> {
        self.outcome
            .lock()
            .expect("copy range outcome")
            .as_ref()
            .and_then(|result| result.as_ref().err())
            .cloned()
    }
    pub(crate) async fn wait_stopped(&self) -> Result<(), String> {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(result) = self.outcome.lock().expect("copy range outcome").clone() {
                return result;
            }
            changed.await;
        }
    }
    pub(crate) async fn mark_rendered(&self) -> Result<Option<Arc<CopyRangeCheckpoint>>, String> {
        let result = self.files.lock().await.mark_rendered(&self.stop).await?;
        self.changed.notify_waiters();
        Ok(result)
    }
    /// `forward_ms` comes from the existing transport/rate policy. The title
    /// request is a film time from the container format start, as the
    /// range's origin is ([`start_window`]). Returns the origin.
    pub(crate) async fn wait_eligible(
        &self,
        requested_ms: i64,
        forward_ms: u64,
        deadline: Instant,
    ) -> Result<i64, String> {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let range = ProducedRange::of(&*self.files.lock().await);
                let window = self
                    .window_ms
                    .get()
                    .map_or(forward_ms, |ms| forward_ms.min(*ms));
                match start_window(range, requested_ms, window) {
                    StartWindow::Eligible => {
                        return Ok(range.expect("an eligible range has an origin").origin_ms)
                    }
                    StartWindow::PastEnd => return Err("copy_range_seek_past_end".into()),
                    StartWindow::Invalid => return Err("copy_range_start_invalid".into()),
                    StartWindow::NotYet => {}
                }
            }
            if let Some(error) = self.failed() {
                return Err(error);
            }
            tokio::select! {biased;()=self.stop.cancelled()=>return Err("copy_range_cancelled".into()),()=tokio::time::sleep_until(tokio::time::Instant::from_std(deadline))=>return Err("copy_range_start_deadline".into()),()=changed=>{}}
        }
    }
    async fn apply(
        &self,
        events: Vec<CopyMuxEvent>,
        census: &CopyClockCensus,
        canonical_title_start: u64,
        meter: &mut ProductionMeter,
    ) -> Result<(), String> {
        // Segments after the first from one child output are batched.
        let mut batched = false;
        for event in events {
            let committing = tokio::time::Instant::now();
            let mut published = None;
            let mut files = self.files.lock().await;
            match event {
                CopyMuxEvent::Init {
                    raw_canonical,
                    canonical,
                    av,
                } => {
                    files
                        .set_init(raw_canonical, canonical, av, &self.stop)
                        .await?
                }
                CopyMuxEvent::Origin {
                    first_packet,
                    canonical_dts,
                    av_dts,
                    timescale,
                    av_start,
                } => {
                    census.verify_seek_landing(first_packet, self.wanted_ms)?;
                    files.set_origin(census.range_origin_ms(
                        canonical_dts,
                        canonical_title_start,
                        av_dts,
                        timescale,
                        av_start,
                    )?)?;
                    if self.output_zero.set(av_start).is_err() {
                        return Err("copy_init_contract_changed".into());
                    }
                    self.seek_bootstrap.verified_landing();
                }
                CopyMuxEvent::Segment(output) => {
                    let index = output.segment.output_index;
                    let seconds = output.segment.seconds;
                    let bytes = output.segment.media.bytes.len() as u64;
                    let media_start_ms =
                        ProducedRange::of(&files).map_or(0.0, |range| range.end_ms());
                    files.commit_segment(output, &self.stop).await?;
                    self.window_ms
                        .get_or_init(|| self.supply.first_window_ms(bytes, seconds));
                    published = Some((
                        index,
                        media_start_ms,
                        media_start_ms + seconds * 1000.0,
                        bytes,
                    ));
                }
            }
            self.record(&files);
            drop(files);
            self.refresh_read_bank_inner(false).await?;
            self.changed.notify_waiters();
            meter.commit(committing.elapsed());
            if let Some((index, start, end, bytes)) = published {
                meter.segment(
                    tokio::time::Instant::now(),
                    index,
                    start,
                    end,
                    bytes,
                    batched,
                );
                batched = true;
            }
        }
        Ok(())
    }
    async fn run(
        self: Arc<Self>,
        mut running: RunningCopyGeneration,
        mut mux: ObservedCopyMux,
        census: Arc<CopyClockCensus>,
        canonical_title_start: u64,
    ) {
        let (incarnation, range_id) = self.files.lock().await.log_identity();
        let mut meter = ProductionMeter::new(incarnation, range_id, tokio::time::Instant::now());
        // The advertised target duration: a wait longer than one segment's
        // worth of wall time is worth a line, whatever the cause.
        let target = std::time::Duration::from_secs(u64::from(
            plurx_core::transcode::ROLLING_PRESENTATION_TARGET_SECS,
        ));
        let peak_held = mux.peak_held();
        let observed=async{
            loop {
                let pipes=running.pipes.as_mut().ok_or("copy_output_readers_missing")?;
                let waiting=tokio::time::Instant::now();
                let holds=self.stall.holding().mark();
                let next=await_reporting_stall(pipes.next(),target,|waited|{
                    meter.stalled("child_output",waited,self.stall.holding().held_since(holds));
                });
                let event=tokio::select!{biased;()=self.stop.cancelled()=>return Err("copy_range_cancelled".to_owned()),event=next=>event.ok_or("copy_output_readers_lost")?};
                meter.child(waiting.elapsed());
                let eof=pipes.all_eof();
                let converting=tokio::time::Instant::now();
                let advances=advances(&event);
                // Growth waits here only while the node's total would pass
                // its memory; the stall rule excuses that wait as its own.
                let (events,memory)=mux.step(event,&self.stop,self.stall.memory_wait()).await?;
                if advances{self.stall.output();}
                let cut=super::observed::cuts(&events);
                meter.memory(memory);
                meter.convert(converting.elapsed().saturating_sub(memory));
                if memory>=target{meter.waited_for_memory(memory);}
                self.apply(events,&census,canonical_title_start,&mut meter).await?;
                // Only once the cut's segment is committed and dropped.
                mux.after_apply(cut).await;
                if eof{break;}
            }
            running.slot.request_registered_completion(&running.registration).await.map_err(|_|"copy_reap_unavailable".to_owned())?;
            let status=tokio::select!{biased;()=self.stop.cancelled()=>return Err("copy_range_cancelled".to_owned()),status=running.registration.wait_child_exit()=>status};
            if !status.success(){return Err("copy_child_failed".into());}
            running.join_completed_outputs().await?;
            let (tail,inspection)=mux.finish()?;
            self.apply(tail,&census,canonical_title_start,&mut meter).await?;
            // The child is successful and every output task/parser is joined
            // before EOF publication. The registered writer remains retained
            // until after this final atomic commit acknowledges below.
            // The end commits no segment: every count was recorded at its own
            // commit, so only the end itself is recorded here.
            self.files.lock().await.finish(inspection,&self.stop).await?;
            self.stall.complete_now();
            self.changed.notify_waiters();
            Ok::<(),String>(())
        }.await;
        let observed = observed.map_err(|error| {
            let reported = landing_failure(&self.seek_bootstrap, error.clone());
            // A failed range otherwise surfaces only as a later Unavailable
            // status or control answer; the cause is named once, here, with
            // the producer's own code before any landing relabel.
            if error != "copy_range_cancelled" {
                tracing::warn!(target: "plurxd::transcode", reason = %error, reported = %reported, wanted_ms = self.wanted_ms, "Source copy range production failed");
            }
            reported
        });
        if observed.is_err() {
            self.publisher.retire();
        }
        let settled = running.settle(observed.is_ok()).await;
        let result = match (observed, settled) {
            (Err(error), _) => Err(error),
            (Ok(()), Err(error)) => Err(error),
            (Ok(()), Ok(receipt)) if !receipt.exit_success() => Err("copy_child_failed".into()),
            (Ok(()), Ok(_)) => Ok(()),
        };
        meter.finished(
            tokio::time::Instant::now(),
            &result,
            peak_held.load(std::sync::atomic::Ordering::Relaxed),
            // The copy's peak charge: what the pool gave it at most.
            self.memory_peak.load(std::sync::atomic::Ordering::SeqCst),
        );
        *self.outcome.lock().expect("copy range outcome") = Some(result);
        self.changed.notify_waiters();
    }
}

#[cfg(test)]
mod progress_tests {
    use super::super::pipes::{CopyPipeEvent, CopyPipeKind};

    /// Only media the child delivered is progress. A child looping on stderr
    /// warnings, or only closing its pipes, has produced nothing.
    #[test]
    fn only_delivered_media_is_progress() {
        assert!(super::advances(&CopyPipeEvent::Data(
            CopyPipeKind::Av,
            vec![0]
        )));
        assert!(super::advances(&CopyPipeEvent::Data(
            CopyPipeKind::Canonical,
            vec![0]
        )));
        for event in [
            CopyPipeEvent::Data(CopyPipeKind::Diagnostic, b"warning".to_vec()),
            CopyPipeEvent::Data(CopyPipeKind::Clock, b"1 2 3".to_vec()),
            CopyPipeEvent::Data(CopyPipeKind::Av, Vec::new()),
            CopyPipeEvent::Eof(CopyPipeKind::Av),
            CopyPipeEvent::Failed(CopyPipeKind::Canonical, "x".into()),
        ] {
            assert!(!super::advances(&event));
        }
    }
}

#[cfg(test)]
mod commit_wait_tests {
    use super::{CommitProgress, CommitWaiter, DeadlineEnd, ProductionMark, ProductionStall};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use std::time::Duration;
    use tokio::sync::Notify;

    /// A producer's commit count, judged by the real [`ProductionStall`] a
    /// [`super::CopyRangeProduction`] owns: only its range and child are
    /// stood in for.
    #[derive(Default)]
    struct Producer {
        committed: AtomicUsize,
        stall: ProductionStall,
        changed: Notify,
    }
    impl Producer {
        /// Commit one more segment of 6 s, mirrored as the real range is.
        fn commit(&self) {
            let committed = self.committed.fetch_add(1, Ordering::SeqCst) + 1;
            self.stall
                .record(committed, false, Some(committed as i64 * 6_000));
            self.changed.notify_waiters();
        }
        fn committed(&self) -> usize {
            self.committed.load(Ordering::SeqCst)
        }
    }
    impl CommitProgress for Producer {
        type Mark = ProductionMark;
        async fn mark(&self) -> ProductionMark {
            self.stall.mark(self.stall.committed())
        }
        async fn stalled_since(&self, mark: ProductionMark) -> bool {
            self.stall
                .stalled_since(mark, self.stall.committed(), self.stall.complete(), true)
        }
    }

    /// The Source resource wait window.
    const WINDOW: Duration = Duration::from_secs(25);

    /// One resource request for the `wanted`th commit, as the growing
    /// segment wait makes it: probe, then wait for a change or the deadline.
    async fn request(producer: &Producer, wanted: usize) -> Result<usize, DeadlineEnd> {
        let waiter = CommitWaiter::begin(producer, tokio::time::Instant::now() + WINDOW).await;
        loop {
            let changed = producer.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if producer.committed() >= wanted {
                return Ok(producer.committed());
            }
            waiter.changed(changed).await?;
        }
    }

    /// A stuck producer with a player polling it ends within one wait
    /// window: the first request that waits a whole window over no commit
    /// is stuck, however often the player asks.
    #[tokio::test(start_paused = true)]
    async fn a_stalled_producer_ends_within_one_wait_window() {
        let producer = Producer::default();
        producer.commit();
        let began = tokio::time::Instant::now();
        assert_eq!(request(&producer, 2).await, Err(DeadlineEnd::Stalled));
        assert_eq!(began.elapsed(), WINDOW);
    }

    /// A producer slower than the player, committing a segment every 20 s
    /// while the player waits 25 s for one 60 s out, passes each window it
    /// advanced in and serves the segment once committed.
    #[tokio::test(start_paused = true)]
    async fn a_slow_but_advancing_producer_stays_transient() {
        let producer = Arc::new(Producer::default());
        let producing = Arc::clone(&producer);
        let task = tokio::spawn(async move {
            for _ in 0..3 {
                tokio::time::sleep(Duration::from_secs(20)).await;
                producing.commit();
            }
        });
        let mut outcomes = Vec::new();
        loop {
            let outcome = request(&producer, 3).await;
            let served = outcome.is_ok();
            outcomes.push(outcome);
            if served {
                break;
            }
        }
        assert_eq!(
            outcomes,
            [Err(DeadlineEnd::Slow), Err(DeadlineEnd::Slow), Ok(3)]
        );
        task.await.expect("producer");
    }

    /// A healthy producer slower than one segment per wait window: its child
    /// delivers output every 2 s but a segment takes 40 s to commit. Its
    /// viewer's first wait sees no commit, and that is still not a stall; the
    /// next wait is served once the segment commits.
    #[tokio::test(start_paused = true)]
    async fn a_producer_slower_than_one_segment_per_window_is_not_stuck() {
        let producer = Arc::new(Producer::default());
        let producing = Arc::clone(&producer);
        let task = tokio::spawn(async move {
            for second in (2..=40).step_by(2) {
                tokio::time::sleep(Duration::from_secs(2)).await;
                producing.stall.output();
                if second == 40 {
                    producing.commit();
                }
            }
        });
        assert_eq!(request(&producer, 1).await, Err(DeadlineEnd::Slow));
        assert_eq!(request(&producer, 1).await, Ok(1));
        task.await.expect("producer");
    }

    /// A producer holding ahead of its viewer by design commits nothing,
    /// and that is not a stall, whether the hold began before the wait or
    /// during it.
    #[tokio::test(start_paused = true)]
    async fn a_holding_producer_is_not_stuck() {
        let producer = Producer::default();
        producer.stall.holding().set(true);
        assert_eq!(request(&producer, 1).await, Err(DeadlineEnd::Slow));
        producer.stall.holding().set(false);
        let waiter = CommitWaiter::begin(&producer, tokio::time::Instant::now() + WINDOW).await;
        producer.stall.holding().set(true);
        producer.stall.holding().set(false);
        let changed = producer.changed.notified();
        tokio::pin!(changed);
        assert_eq!(waiter.changed(changed).await, Err(DeadlineEnd::Slow));
    }

    /// A hold is the bank's decision from its last demand snapshot, not a
    /// sign the producer is alive. Once the bank is re-anchored to a viewer
    /// waiting at the head, a hold that persists excuses nothing until
    /// production commits again; a commit restores the excuse.
    #[tokio::test(start_paused = true)]
    async fn a_reanchored_hold_that_persists_is_stuck() {
        let producer = Producer::default();
        producer.commit();
        producer.stall.holding().set(true);
        assert_eq!(request(&producer, 2).await, Err(DeadlineEnd::Slow));
        producer.stall.request_reanchor();
        assert_eq!(request(&producer, 2).await, Err(DeadlineEnd::Stalled));
        // The next read-bank refresh moves the bank to the produced end,
        // once.
        assert_eq!(producer.stall.take_reanchor(), Some(6_000));
        assert_eq!(producer.stall.take_reanchor(), None);
        producer.commit();
        assert_eq!(request(&producer, 3).await, Err(DeadlineEnd::Slow));
    }

    /// A copy waiting for node memory (other copies hold it) commits nothing,
    /// and that is not a stall, whether the wait began before the request or
    /// during it; once it no longer waits, a request that sees no commit is.
    #[tokio::test(start_paused = true)]
    async fn a_copy_waiting_for_node_memory_is_not_stuck() {
        let producer = Producer::default();
        producer.commit();
        producer.stall.memory_wait().set(true);
        assert_eq!(request(&producer, 2).await, Err(DeadlineEnd::Slow));
        producer.stall.memory_wait().set(false);
        let waiter = CommitWaiter::begin(&producer, tokio::time::Instant::now() + WINDOW).await;
        producer.stall.memory_wait().set(true);
        producer.stall.memory_wait().set(false);
        let changed = producer.changed.notified();
        tokio::pin!(changed);
        assert_eq!(waiter.changed(changed).await, Err(DeadlineEnd::Slow));
        assert_eq!(request(&producer, 2).await, Err(DeadlineEnd::Stalled));
    }

    /// A copy that finished or stopped committed nothing too, and is not
    /// stuck: the callers' own checks end those.
    #[test]
    fn only_a_running_unfinished_copy_can_be_stuck() {
        let stall = ProductionStall::default();
        let mark = stall.mark(4);
        assert!(stall.stalled_since(mark, 4, false, true));
        assert!(!stall.stalled_since(mark, 4, true, true));
        assert!(!stall.stalled_since(mark, 4, false, false));
        assert!(!stall.stalled_since(mark, 5, false, true));
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;

    #[test]
    fn published_segments_alone_feed_ten_minutes_without_control() {
        let mut anchor = DeliveryAnchor::default();
        let mut produced = 0;
        let mut held = false;
        let mut holds = 0;
        for served in (4000..=600_000).step_by(4000) {
            while !held && produced < 600_000 {
                produced += 4000;
                held = anchor.hold(produced as f64, 0, held, 48000, 80000).1;
                holds += usize::from(held);
            }
            assert!(produced >= served, "cannot ask for an unpublished segment");
            anchor.served(served);
            anchor.served(4000); // a stale parallel fetch
            held = anchor.hold(produced as f64, 0, held, 48000, 80000).1;
        }
        assert!(holds > 1);
        assert_eq!((produced, anchor.0), (600_000, 600_000));
    }

    #[test]
    fn high_bitrate_copy_starts_within_source_budget_and_obeys_slower_link() {
        let mut supply = CopySupply::new(80_000_000, None);
        let window = |s: CopySupply| {
            s.window_ms(30_000_000, 3000.0, std::time::Duration::from_secs(4), 12000)
        };
        let native = window(supply);
        assert_eq!(native, 9000);
        let range = ProducedRange {
            origin_ms: 90_000,
            produced_ms: 12_000.0,
            segments: 4,
            complete: false,
        };
        assert_eq!(
            start_window(Some(range), 93_000, native),
            StartWindow::Eligible
        );
        supply.link_kbps = Some(40_000);
        assert_eq!(window(supply), 6000);
        supply.title_bps = 0;
        assert_eq!(window(supply), 6000);
    }
}
