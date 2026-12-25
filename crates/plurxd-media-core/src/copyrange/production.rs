//! A single already-authorized physical producer and its append-only range.
//! The Source actor retains grant/assignment/lease authority; this owner only
//! joins the child and outputs and commits the verified physical observations.
use super::{
    meter::{await_reporting_stall, ProductionMark, ProductionMeter, ProductionStall},
    CopyClockCensus, CopyMuxEvent, CopyRangeFiles, CopyRangePublisher, ObservedCopyMux,
    RunningCopyGeneration,
};
use crate::copy_analysis::{
    CopyAnalysisRegistry, CopyRangeCheckpoint, CopyRecipe, LocalPlaybackOwner,
};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
pub enum ReadBankRule {
    Source,
    Rolling,
}

struct ReadBank {
    rule: ReadBankRule,
    startup_protected: bool,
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
/// time of its earliest decode time, [`super::CopyClockCensus::range_origin_ms`])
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

/// Publication state of the exact local range. The existing producer and
/// rolling flow retry a full Analysis inbox with the newest checkpoint.
pub struct LocalRangeObservation {
    registry: Arc<CopyAnalysisRegistry>,
    file: Arc<plurx_core::domain::MediaFile>,
    recipe: CopyRecipe,
    owner: LocalPlaybackOwner,
    delivery: Mutex<LocalCheckpointDelivery>,
}

#[derive(Default)]
struct LocalCheckpointDelivery {
    notified: Option<String>,
    transferred: Option<String>,
}

impl LocalRangeObservation {
    pub(super) fn new(
        registry: Arc<CopyAnalysisRegistry>,
        file: Arc<plurx_core::domain::MediaFile>,
        recipe: CopyRecipe,
        owner: LocalPlaybackOwner,
    ) -> Self {
        Self {
            registry,
            file,
            recipe,
            owner,
            delivery: Mutex::default(),
        }
    }

    fn offer(&self, files: &CopyRangeFiles) {
        let Some(checkpoint) = files.current() else {
            return;
        };
        let mut delivery = self.delivery.lock().expect("local checkpoint delivery");
        if delivery.notified.as_ref() == Some(&checkpoint.manifest_sha256) {
            return;
        }
        if let Some(message) = files.local_observation(&self.file, &self.recipe, &self.owner) {
            if self.registry.notify(message) {
                delivery.notified = Some(checkpoint.manifest_sha256.clone());
            }
        }
    }

    async fn transfer(&self, files: &CopyRangeFiles) {
        let Some(message) = files.local_observation(&self.file, &self.recipe, &self.owner) else {
            return;
        };
        let digest = message.checkpoint.manifest_sha256.clone();
        if self
            .delivery
            .lock()
            .expect("local checkpoint delivery")
            .transferred
            .as_ref()
            == Some(&digest)
        {
            return;
        }
        self.registry.accept_retiring_local_range(message).await;
        let mut delivery = self.delivery.lock().expect("local checkpoint delivery");
        delivery.notified = Some(digest.clone());
        delivery.transferred = Some(digest);
    }
}

pub(crate) struct CopyRangeProduction {
    pub(crate) files: AsyncMutex<CopyRangeFiles>,
    pub(crate) changed: Notify,
    publisher: CopyRangePublisher,
    local_observation: Option<LocalRangeObservation>,
    stop: CancellationToken,
    outcome: Mutex<Option<Result<(), String>>>,
    bank: AsyncMutex<ReadBank>,
    /// `bank.held`, readable without the bank's lock, and whether a wait
    /// that saw no commit met a stuck producer.
    stall: ProductionStall,
    seek_bootstrap: crate::source_input::SourceSeekBootstrap,
    wanted_ms: i64,
    /// The playback output's decode clock at the playlist's start (its first
    /// fragment's earliest decode time, as ticks and timescale), set with the
    /// origin. A player places captions against this clock.
    output_zero: std::sync::OnceLock<(u64, u32)>,
    /// How long after that start the first picture is shown, set with it.
    picture_lead_ms: std::sync::OnceLock<i64>,
    /// How long after the video track's own start that is, set with it.
    video_lead_ms: std::sync::OnceLock<i64>,
    /// The most this copy was charged. The mux owns the charge and the
    /// local generation retains it through physical settlement. The
    /// production itself only reads the peak.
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
    pub fn start(
        files: CopyRangeFiles,
        running: RunningCopyGeneration,
        mux: ObservedCopyMux,
        census: Arc<CopyClockCensus>,
        canonical_title_start: u64,
        observer: crate::source_custody::SourceObserver,
        initial_anchor_ms: i64,
        watermarks: (u64, u64),
        seek_bootstrap: crate::source_input::SourceSeekBootstrap,
        rule: ReadBankRule,
        local_observation: Option<LocalRangeObservation>,
    ) -> Arc<Self> {
        let production = Self::new(
            files,
            observer,
            initial_anchor_ms,
            watermarks,
            seek_bootstrap,
            rule,
            &mux.memory(),
            local_observation,
        );
        let task = Arc::clone(&production);
        tokio::spawn(async move {
            task.run(running, mux, census, canonical_title_start).await;
        });
        production
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        files: CopyRangeFiles,
        observer: crate::source_custody::SourceObserver,
        initial_anchor_ms: i64,
        watermarks: (u64, u64),
        seek_bootstrap: crate::source_input::SourceSeekBootstrap,
        rule: ReadBankRule,
        memory: &Arc<crate::admission::CopyMemoryPermit>,
        local_observation: Option<LocalRangeObservation>,
    ) -> Arc<Self> {
        let publisher = files.publisher();
        let memory_peak = memory.peak_handle();
        #[cfg(any(test, feature = "test-support"))]
        let memory = Arc::downgrade(memory);
        Arc::new(Self {
            memory_peak,
            #[cfg(any(test, feature = "test-support"))]
            memory,
            files: AsyncMutex::new(files),
            changed: Notify::new(),
            publisher,
            local_observation,
            stop: CancellationToken::new(),
            outcome: Mutex::new(None),
            seek_bootstrap,
            wanted_ms: initial_anchor_ms,
            output_zero: std::sync::OnceLock::new(),
            picture_lead_ms: std::sync::OnceLock::new(),
            video_lead_ms: std::sync::OnceLock::new(),
            bank: AsyncMutex::new(ReadBank {
                rule,
                startup_protected: false,
                observer,
                anchor_ms: initial_anchor_ms,
                snapshot: None,
                observed_at: Instant::now(),
                low_ms: watermarks.0,
                high_ms: watermarks.1,
                held: false,
            }),
            stall: ProductionStall::default(),
        })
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
    /// A local range's newly accepted control exchange, under the rolling
    /// rule: its watermarks are the demand's own.
    pub async fn observe_rolling_demand(
        &self,
        demand: crate::playback_control::PlaybackDemandSnapshot,
        startup_protected: bool,
        observed_at: Instant,
    ) -> Result<(), String> {
        {
            let mut bank = self.bank.lock().await;
            self.stall.cancel_reanchor();
            bank.anchor_ms = demand.buffer_anchor_ms();
            bank.snapshot = Some(demand);
            bank.observed_at = observed_at;
            bank.startup_protected = startup_protected;
        }
        self.refresh_read_bank().await
    }
    /// Re-read a rolling-rule bank as its demand has aged and its session's
    /// startup protection now stands.
    pub async fn refresh_rolling_read_bank(&self, startup_protected: bool) -> Result<(), String> {
        self.bank.lock().await.startup_protected = startup_protected;
        self.refresh_read_bank().await?;
        if self.local_observation.is_some() {
            let files = self.files.lock().await;
            self.notify_checkpoint(&files);
        }
        Ok(())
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
        let age = bank.observed_at.elapsed();
        let files = self.files.lock().await;
        let range = ProducedRange::of(&files);
        let (lead, fresh) = match bank.rule {
            ReadBankRule::Source => {
                let position = bank
                    .snapshot
                    .as_ref()
                    .map(|demand| {
                        crate::playback_control::rolling_estimated_position_ms(demand, age)
                    })
                    .unwrap_or(bank.anchor_ms)
                    .max(0);
                let fresh = bank.snapshot.as_ref().is_some_and(|demand| {
                    age <= std::time::Duration::from_secs(5)
                        && demand.render_state == crate::playback_control::RenderState::Rendering
                });
                let lead = range.map(|range| {
                    ((range.end_ms() - position as f64)
                        .floor()
                        .max(0.0)
                        .min(u64::MAX as f64)) as u64
                });
                (lead, fresh)
            }
            ReadBankRule::Rolling => {
                // Produced media, measured from the range's media origin as
                // a rolling session's is from its own.
                let produced_end_ms = range
                    .filter(|range| range.segments > 0)
                    .map(|range| range.produced_ms.floor().clamp(0.0, i64::MAX as f64) as i64);
                let observation = crate::transcode::rolling_source_observation(
                    bank.snapshot.as_ref(),
                    bank.snapshot.as_ref().map(|_| age),
                    bank.startup_protected,
                    files.media_origin_ms().unwrap_or(0),
                    produced_end_ms,
                    bank.held,
                );
                bank.low_ms = observation.low_ms;
                bank.high_ms = observation.high_ms;
                (observation.lead_ms, observation.fresh)
            }
        };
        let complete = files.complete();
        drop(files);
        if bank.low_ms == 0 || bank.high_ms <= bank.low_ms {
            return Err("copy_source_watermarks_invalid".into());
        }
        if complete {
            return Ok(());
        }
        let hold = lead.is_some_and(|lead| {
            if bank.held {
                lead > bank.low_ms
            } else {
                lead >= bank.high_ms
            }
        });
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
        if let Err(error) = bank
            .observer
            .rolling(lead, bank.low_ms, bank.high_ms, hold, fresh)
            .await
        {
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
    /// [`Self::picture_lead_ms`]; zero until the origin is known.
    pub(crate) fn picture_lead_ms(&self) -> i64 {
        self.picture_lead_ms.get().copied().unwrap_or(0)
    }
    /// [`Self::picture_lead_ms`] on a split session's video rendition, whose
    /// media begins with the video's own first decode time.
    pub(crate) fn video_lead_ms(&self) -> i64 {
        self.video_lead_ms.get().copied().unwrap_or(0)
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
    pub fn retire(&self) {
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
        let mut files = self.files.lock().await;
        let result = files.mark_rendered(&self.stop).await?;
        self.notify_checkpoint(&files);
        drop(files);
        self.changed.notify_waiters();
        Ok(result)
    }
    fn notify_checkpoint(&self, files: &CopyRangeFiles) {
        if let Some(observation) = &self.local_observation {
            observation.offer(files);
        }
    }

    pub(super) async fn transfer_checkpoint(&self, files: &CopyRangeFiles) {
        if let Some(observation) = &self.local_observation {
            observation.transfer(files).await;
        }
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
                match start_window(range, requested_ms, forward_ms) {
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
                CopyMuxEvent::Init { canonical, av } => {
                    files.set_init(canonical, av, &self.stop).await?
                }
                CopyMuxEvent::Origin {
                    first_packet,
                    canonical_dts,
                    av_dts,
                    timescale,
                    av_start,
                    picture_lead_ms,
                    video_lead_ms,
                } => {
                    census.verify_seek_landing(first_packet, self.wanted_ms)?;
                    files.set_origin(census.range_origin_ms(
                        canonical_dts,
                        canonical_title_start,
                        av_dts,
                        timescale,
                        av_start,
                    )?)?;
                    if self.output_zero.set(av_start).is_err()
                        || self.picture_lead_ms.set(picture_lead_ms).is_err()
                        || self.video_lead_ms.set(video_lead_ms).is_err()
                    {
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
                    self.notify_checkpoint(&files);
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
    pub(super) fn end_on_drop(self: &Arc<Self>) -> RunEnded {
        RunEnded(Arc::clone(self))
    }

    async fn run(
        self: Arc<Self>,
        mut running: RunningCopyGeneration,
        mut mux: ObservedCopyMux,
        census: Arc<CopyClockCensus>,
        canonical_title_start: u64,
    ) {
        let _ended = self.end_on_drop();
        let (incarnation, range_id) = self.files.lock().await.log_identity();
        let mut meter = ProductionMeter::new(incarnation, range_id, tokio::time::Instant::now());
        // The advertised target duration: a wait longer than one segment's
        // worth of wall time is worth a line, whatever the cause.
        let target = std::time::Duration::from_secs(u64::from(
            plurx_core::transcode::ROLLING_PRESENTATION_TARGET_SECS,
        ));
        let peak_held = mux.peak_held();
        use futures_util::FutureExt;
        let observed = std::panic::AssertUnwindSafe(async {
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
            {
                let mut files = self.files.lock().await;
                files.finish(inspection,&self.stop).await?;
                self.notify_checkpoint(&files);
            }
            self.stall.complete_now();
            self.changed.notify_waiters();
            Ok::<(),String>(())
        })
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err("copy_range_panicked".into()));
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
        if self.local_observation.is_some() {
            let files = self.files.lock().await;
            self.transfer_checkpoint(&files).await;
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

/// Held by the run task. A task that unwinds before it stored an outcome
/// records an unconfirmed settlement so waiters can stop while the files remain
/// available for boot cleanup.
pub(super) struct RunEnded(Arc<CopyRangeProduction>);
impl Drop for RunEnded {
    fn drop(&mut self) {
        let production = &self.0;
        let mut outcome = production
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if outcome.is_some() {
            return;
        }
        *outcome = Some(Err("copy_range_settlement_unconfirmed".into()));
        drop(outcome);
        production.publisher.retire();
        production.stop.cancel();
        production.changed.notify_waiters();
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
