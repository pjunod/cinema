//! The VOD generation runner: film-addressed segments a plan already promised.
//!
//! Sibling of [`crate::copyseg`], built from the same [`FragmentReader`] and
//! [`Segmenter`] machinery, with the one difference that changes everything
//! downstream: **the plan decides where the cuts fall, not the stream**
//! (ledger D10). A copy session invents its boundaries as it reads and
//! authors a playlist to announce them; a VOD generation is handed a
//! [`SegmentPlan`] whose boundaries are already in a playlist a client holds,
//! cuts exactly there via [`Segmenter::following`], and hands each segment to
//! a [`Sink`] under the plan's own film index. No playlist is written here —
//! the rendition rendered it once at attach — and no init either: the
//! rendition owns `init.mp4`, wrote it at establish time, and this runner only
//! proves that this generation's pipe still produces it
//! ([`InitIdentity::served_init_for`]).
//!
//! The other difference is what failure means. `copyseg` keeps a fallback
//! door open — until its playlist is out, a stream it cannot follow respawns
//! on ffmpeg's own muxer and the viewer never learns anything happened. A VOD
//! generation has no such door, because the client is already holding a plan
//! playlist declared VOD and closed with ENDLIST: bytes that do not follow
//! the plan are not an alternative presentation, they are the wrong film. So
//! a generation that cannot follow its plan **fails typed** — [`Failure`],
//! every variant a `producer_failed` the serving layer reports — and never
//! falls back to legacy.
//!
//! A generation that did not start at entry 0 carries no film time in its
//! own timestamps (plan §12.3, ruling A1), so before anything is cut it is
//! *landed*: fragments are buffered until their video-sample byte sequence
//! places them in the [`FragmentIndex`] ([`match_landing`]) at or before the
//! row that begins the target entry ([`entry_row`]), the discard to that
//! boundary is counted, and only then is
//! the segmenter built and fed. `-noaccurate_seek -ss` lands at the RAP
//! at-or-before the boundary by design, so the discard only ever runs
//! forward. When the byte sequence repeats — every fragment of a static
//! picture weighs the same — the generation asks its [`LandingClock`] where
//! the demuxer landed and places the landing by that time instead
//! ([`match_landing_at`]); the bytes must still agree with it.

use plurx_core::fmp4::{CutPolicy, Fragment, FragmentReader, Init, Published, Segmenter, Unit};
use plurx_core::segplan::{
    entry_row, match_landing, match_landing_at, FragmentIndex, LandingError, PlanEntryKind,
    SegmentPlan, LANDING_WINDOW,
};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::copyseg::sanitize_stale_dolby_brand;
use crate::renditiondir::{InitIdentity, InitRefused};

/// How much pipe is read at a time — [`crate::copyseg::READ_CHUNK`]'s
/// reasoning, unchanged: big enough that a fast copy is not a syscall storm,
/// small enough that a SIGSTOPped producer leaves the reader parked in one
/// `read` rather than holding a large buffer.
const READ_CHUNK: usize = 256 * 1024;
// Demuxing after a seek can infer wrong DTS for its initial reordered
// pictures. Stay within the existing three-fragment landing evidence window
// and retain at least one fully proven row. This is a supported bound, not
// a claim that every demuxer recovers within it; longer damage refuses.
const FITTED_MAX_PREROLL_FRAGMENTS: usize = LANDING_WINDOW - 1;

/// Mirror of [`crate::copyseg::MEMORY_WARN_BYTES`], with the landing buffer
/// counted in: before the landing resolves nothing can be published, so the
/// buffered fragments are held memory exactly as pending segments are. The
/// landing itself is bounded — [`LANDING_WINDOW`] fragments decide it, and an
/// ambiguous one reads further only while it holds less than the policy's
/// segment byte ceiling — so a generation that trips this is one whose plan
/// has stopped cutting, not one that is still finding its feet.
const MEMORY_WARN_BYTES: usize = 160 * 1024 * 1024;

/// Why a generation could not serve its plan. Every variant is a typed
/// producer failure the serving layer reports; none of them is a fallback.
#[derive(Debug)]
pub enum Failure {
    /// The muxer init drifted from the rendition's identity, or promotion
    /// stopped being pure — the string says which. Muxer drift is real
    /// pipeline change under a rendition a client already holds a playlist
    /// for; promotion drift should be unreachable and is logged loudly
    /// before this is returned (VOD-M3-HANDOFF §4).
    InitDrift(String),
    /// The stream could not be located against the fragment index.
    Landing(String),
    /// The landing at this generation's start position is undetermined:
    /// its fragments' bytes repeat from more than one row, and the landing
    /// time could not settle it. A statement about this one seek position,
    /// not about the rendition — a generation positioned anywhere else lands
    /// on its own evidence — so the serving layer scopes it to the start
    /// entry rather than failing the rendition.
    ///
    /// `transient` when the landing time was never measured (the probe failed
    /// or timed out): the bytes alone did not settle it, but a later attempt
    /// at the same entry may get its time, so the refusal is not kept.
    Unplaced { why: String, transient: bool },
    /// The pipe broke or was unparseable mid-generation.
    Stream(String),
    /// The sink refused a write.
    Sink(std::io::Error),
    /// A publication fence refused because the fragment-index engine moved
    /// under a rendition planned against it. Distinct from `Stream`, which is
    /// the producer's output genuinely failing: filing this as a read fault
    /// would name the wrong subsystem in the class a client acts on.
    ///
    /// The sibling source-moved fence has no variant here because it is
    /// reached from the sink, which can only answer an `io::Error`; it records
    /// its own class directly and `record_failure` is first-wins, so the
    /// consequence vodgen reports afterwards cannot overwrite it.
    EngineChanged(String),
    /// The rendition was planned from a v3 copy index, and this generation's
    /// promoted muxer init does not have the init contract that index was
    /// sealed with: this node's engine emits another init than the one the
    /// publisher observed. Nothing is published. The contract is remembered
    /// as unserved by this process, so a reopened session plans from its
    /// next index.
    SealedInit(String),
}

/// How a generation ended.
#[derive(Debug)]
pub enum Outcome {
    /// The generation ran (to EOF or a killed pipe). `produced_through` is
    /// the highest film entry index the sink accepted, `None` if none were.
    Ran {
        produced_through: Option<u32>,
    },
    Failed(Failure),
}

/// Where a repositioned copy generation's demuxer landed, in index ticks.
///
/// Measured by the caller with the generation's own seek: the producer's
/// output cannot say, because `-avoid_negative_ts make_zero` rebases every
/// generation to zero. Asked at most once, and only when the fragments' byte
/// sequence leaves more than one landing possible.
pub type LandingClock = Box<
    dyn FnOnce() -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<LandingTime, String>> + Send>,
        > + Send,
>;

pub use plurx_core::segplan::LandingTime;

/// Reads the source's HDR10+ payloads for film seconds `[start, start +
/// duration)`: every picture presenting there, each with its ST 2094-40
/// message or none (`plurx_core::transcode::vod_hdr10plus`).
pub type Hdr10PlusSpans = std::sync::Arc<
    dyn Fn(
            f64,
            f64,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<plurx_core::fmp4::Hdr10PlusTimeline, String>,
                    > + Send,
            >,
        > + Send
        + Sync,
>;

/// What an encoded generation needs to carry its source's HDR10+ metadata.
pub struct Hdr10PlusCarriage {
    pub spans: Hdr10PlusSpans,
    pub grid: plurx_core::transcode::VodFrameGrid,
    /// Film seconds the title runs for; no span is read past it.
    pub film_seconds: f64,
    /// Shared with whoever reports the session, so Playback info can say
    /// whether the metadata reached the encoded pictures.
    pub report: std::sync::Arc<Hdr10PlusReport>,
}

/// Encoded pictures written so far, across a rendition's generations.
#[derive(Debug, Default)]
pub struct Hdr10PlusReport {
    /// Pictures that carry their source picture's ST 2094-40 message.
    pub carried: std::sync::atomic::AtomicU64,
    /// Pictures whose source picture carried none.
    pub uncovered: std::sync::atomic::AtomicU64,
}

/// One generation's progress through the source's HDR10+ timeline.
struct Hdr10PlusState {
    carriage: Hdr10PlusCarriage,
    /// Film ticks the generation's trim starts at.
    first_ticks: u64,
    timeline: plurx_core::fmp4::Hdr10PlusTimeline,
    /// Film seconds read so far, from the generation's start.
    covered: f64,
    next: Option<tokio::task::JoinHandle<Result<plurx_core::fmp4::Hdr10PlusTimeline, String>>>,
}

impl Hdr10PlusState {
    fn new(carriage: Hdr10PlusCarriage, first_ticks: u64) -> Self {
        let covered = first_ticks as f64 / f64::from(carriage.grid.numerator);
        let mut state = Self {
            carriage,
            first_ticks,
            timeline: plurx_core::fmp4::Hdr10PlusTimeline::default(),
            covered,
            next: None,
        };
        // Overlap the first read with the encoder's start-up.
        state.prefetch();
        state
    }

    fn prefetch(&mut self) {
        if self.next.is_none() && self.covered < self.carriage.film_seconds {
            let spans = std::sync::Arc::clone(&self.carriage.spans);
            let start = self.covered;
            self.next = Some(tokio::spawn(async move {
                spans(
                    start,
                    plurx_core::transcode::vod_hdr10plus::HDR10PLUS_SPAN_SECONDS,
                )
                .await
            }));
        }
    }

    /// Read spans until film second `until` is covered (or the title ends).
    async fn cover(&mut self, until: f64) -> Result<(), String> {
        while self.covered < until && self.covered < self.carriage.film_seconds {
            self.prefetch();
            let span = self
                .next
                .take()
                .expect("a span is in flight while coverage is short")
                .await
                .map_err(|error| format!("the HDR10+ source read stopped: {error}"))??;
            self.timeline
                .extend(span)
                .map_err(|error| error.to_string())?;
            self.covered += plurx_core::transcode::vod_hdr10plus::HDR10PLUS_SPAN_SECONDS;
        }
        self.prefetch();
        Ok(())
    }
}

impl Drop for Hdr10PlusState {
    fn drop(&mut self) {
        if let Some(next) = self.next.take() {
            next.abort();
        }
    }
}

/// Why the landing time did not place an ambiguous landing.
#[derive(Debug, Clone)]
enum TimeRefusal {
    /// The time was measured and named no row the bytes agree with.
    Disagrees(String),
    /// The time could not be measured.
    Unmeasured(String),
}

impl std::fmt::Display for TimeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TimeRefusal::Disagrees(why) => write!(f, "the landing time disagrees: {why}"),
            TimeRefusal::Unmeasured(why) => {
                write!(f, "the landing time could not be measured: {why}")
            }
        }
    }
}

/// An undetermined landing, scoped to its start entry. Transient only when
/// the time that could have settled it was never measured.
fn unplaced(ambiguous: &LandingError, refusal: Option<&TimeRefusal>) -> Outcome {
    Outcome::Failed(Failure::Unplaced {
        why: match refusal {
            Some(refusal) => format!("{ambiguous}; {refusal}"),
            None => ambiguous.to_string(),
        },
        transient: matches!(refusal, Some(TimeRefusal::Unmeasured(_))),
    })
}

/// Everything a generation needs to know, owned so the task is `'static`.
pub struct Generation {
    pub plan: SegmentPlan,
    /// Copy pipes locate their demuxer landing against the indexed source.
    /// Encoded pipes start on the exact frame grid and have no copy index.
    pub index: Option<FragmentIndex>,
    /// The demuxer's landing time, for a byte sequence that repeats. `None`
    /// leaves the byte sequence as the only evidence.
    pub landing_clock: Option<LandingClock>,
    /// Encoded AAC begins before video so its transform/overlap state is
    /// warm at the cut. Its origin is a film-global 1024-sample boundary.
    pub encoded_audio_anchor: Option<u64>,
    pub source_audio: Option<plurx_core::transcode::VodSourceAudio>,
    /// Frozen output cadence; copy generations have no encoded grid.
    pub encoded_frame_ticks: Option<u32>,
    /// Explicit reconstructed video phase on the encoder's AAC-preroll
    /// clock, validated before this publisher sees the private output.
    pub encoded_video_origin: Option<u64>,
    pub identity: InitIdentity,
    /// Rewrite this generation's Dolby Vision RPUs to Profile 8.1 as its
    /// fragments arrive.
    ///
    /// The conversion lives here, after the muxer, because the alternative —
    /// converting a raw elementary stream between two ffmpegs — destroyed the
    /// video timeline: ffmpeg's raw HEVC demuxer emits packets with no
    /// timestamps and the muxer fabricates a decode-order grid, so
    /// presentation order is erased. See `crate::dvpipe`.
    ///
    /// It is a property of the generation rather than of the run because the
    /// index this generation is matched against was built with the same
    /// answer: a converted stream's fragments are a different size, so an
    /// index built the other way describes media this generation never
    /// produces.
    pub convert_dolby_vision: bool,
    /// The exact fitted table named by this generation's rendition identity.
    /// Its source clock is established only after the index landing is known.
    pub dv_refit: Option<std::sync::Arc<plurx_core::transcode::dv_refit_serve::ServedCurveTable>>,
    /// The generated-HDR10+ scan a stripped copy carries
    /// (`crate::hdr10plus_copy_serving`). Like `dv_refit`, its rewrite is
    /// placed on the source clock only once the landing is known.
    pub hdr10plus_copy:
        Option<std::sync::Arc<plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>>,
    /// Keep the video samples' in-band HEVC parameter sets when merging.
    ///
    /// The recipe's own answer, for the same reason as
    /// `convert_dolby_vision`: the index this generation is matched against
    /// was built by a pipe that kept them, so a segmenter that deleted them
    /// would serve bytes the index never described — and pictures decoded
    /// against the stale definitions the source redefined.
    pub retain_hevc_parameter_sets: bool,
    /// Plan entry the spawner positioned this generation at (its `-ss` landed
    /// at or before this entry's start).
    pub start_entry: u32,
    pub policy: CutPolicy,
    /// Carry the source's HDR10+ metadata into this encoded generation's
    /// pictures. `None` for copy generations, which keep it in place.
    pub hdr10plus: Option<Hdr10PlusCarriage>,
}

/// Where film-indexed segments go. Implemented by the rendition layer
/// (`RenditionDir::materialize` under its manifest lock); kept as a trait so
/// this module tests against memory.
pub trait Sink: Send + Sync {
    /// Metadata-only notification after a verified trailer and every final
    /// planned/tail materialization succeeded. A killed pipe never calls it.
    fn completed_output(&self) -> impl std::future::Future<Output = ()> + Send {
        std::future::ready(())
    }
    fn materialize(
        &self,
        entry: u32,
        bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = std::io::Result<()>> + Send;
}

/// Did this write fail because the rendition was torn down under us?
///
/// Same rule as `copyseg`'s `session_gone`, for the same scar: teardown
/// removes the directory while a generation can still be materializing, and
/// that is a session ending normally, not a fault to shout about.
fn session_gone(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
}

/// Read one generation's pipe to exhaustion, materializing plan entries into
/// `sink`.
///
/// Generic over the source so the tests can drive a whole generation from a
/// byte slice, exactly as [`crate::copyseg::run`] is.
pub async fn run<R, S>(
    mut src: R,
    mut generation: Generation,
    sink: &S,
    session_log: &str,
) -> Outcome
where
    R: AsyncRead + Unpin,
    S: Sink,
{
    let mut reader = FragmentReader::new();
    let encoded_entry = generation.start_entry;
    let landing_clock = generation.landing_clock.take();
    let hdr10plus = generation.hdr10plus.take().and_then(|carriage| {
        let first = generation.plan.entry(generation.start_entry)?.start_ticks;
        Some(Hdr10PlusState::new(carriage, first))
    });
    let mut state = GenerationRun {
        hdr10plus,
        generated_copy: None,
        generation,
        landing_clock,
        fitted_landing_time: None,
        fitted_init: None,
        fitted_next_row: None,
        fitted_translation: None,
        time_refusal: None,
        sink,
        session_log,
        served: None,
        video_id: None,
        converter: None,
        landing: Vec::new(),
        landing_bytes: 0,
        observed: Vec::new(),
        discard_remaining: 0,
        verify_row: None,
        segmenter: None,
        produced_through: None,
        warned_memory: false,
        encoded_entry,
        encoded_init: None,
        audio_segmenter: None,
    };
    let mut buf = vec![0u8; READ_CHUNK];

    loop {
        let n = match src.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) => {
                // A killed producer closes the pipe under us. That is a
                // generation ending; finish with what was produced.
                tracing::debug!(
                    session = %crate::transcode::session_log_id(session_log),
                    "vod generation pipe read: {error}"
                );
                break;
            }
        };
        reader.push(&buf[..n]);

        loop {
            let unit = match reader.next_unit() {
                Ok(Some(unit)) => unit,
                Ok(None) => break,
                Err(error) => {
                    // No fallback door here — see the module header. A stream
                    // this reader cannot follow is a typed producer failure.
                    return Outcome::Failed(Failure::Stream(format!(
                        "lost the fragment stream: {error}"
                    )));
                }
            };
            let step = match unit {
                Unit::Init(muxer) => state.on_init(muxer),
                Unit::Fragment(fragment) => state.on_fragment(fragment, reader.buffered()).await,
                // ffmpeg's random-access index, written at EOF. Never
                // published; a plan entry's bytes are already complete.
                Unit::Trailer => Ok(()),
            };
            if let Err(outcome) = step {
                return outcome;
            }
        }
    }

    // A generation's end is trustworthy only when ffmpeg said so: the `mfra`
    // trailer. `copyseg` also accepts "buffer drained on a fragment
    // boundary", and for a live session that is harmless — its playlist only
    // ever names what it actually published. Here the plan already named
    // every entry, and ffmpeg flushes the pipe per fragment, so a SIGKILL
    // routinely leaves the pipe drained exactly on a boundary in the middle
    // of an entry: publishing the pending rump would materialize a fraction
    // of an entry's media under its real index — a permanent cache hit,
    // which admission can then make durable — while dropping it merely
    // leaves a segment unmaterialized for a later generation to redo. So:
    // trailer or nothing.
    let complete = reader.saw_trailer();
    state.finish(complete).await
}

/// One generation's mutable state, so the phases — identity, landing,
/// producing — read as methods rather than as one loop with six locals.
struct GenerationRun<'a, S> {
    generation: Generation,
    sink: &'a S,
    session_log: &'a str,
    /// The served init — muxer init with the stored promotion applied — held
    /// until the landing resolves and the segmenter is built from it.
    served: Option<Init>,
    video_id: Option<u32>,
    /// Built from the served init the first time one arrives, and only when
    /// this generation converts. Held so every fragment is rewritten with the
    /// same NAL framing the init declared.
    converter: Option<crate::dvpipe::Converter>,
    /// Taken from the generation; consumed by the first ambiguous landing.
    landing_clock: Option<LandingClock>,
    /// Saved after the one-shot seek probe, so a short fitted landing can
    /// collect more fragments without changing the candidate row or clock.
    fitted_landing_time: Option<LandingTime>,
    fitted_init: Option<Init>,
    fitted_next_row: Option<usize>,
    fitted_translation: Option<i128>,
    /// What the landing time said when it could not place the landing, kept
    /// for the refusal should the bytes not settle it either.
    time_refusal: Option<TimeRefusal>,
    /// Fragments buffered while the landing is undecided.
    landing: Vec<Fragment>,
    landing_bytes: usize,
    /// Video-sample byte counts of the buffered fragments, in order — the
    /// quantity [`match_landing`] compares (its tests say so: index
    /// `video_bytes`, never the wire length).
    observed: Vec<u32>,
    /// Video-carrying fragments still to drop before the target entry
    /// begins. The landing can sit further before the target than the
    /// buffer that decided it reaches, so the discard outlives the buffer.
    discard_remaining: usize,
    /// The index row the next video-carrying fragment must weigh, from the
    /// landing through the generation's last video fragment. A successful
    /// first segment does not establish that a later fragment still matches
    /// the candidate index; a disagreement must stop before its publication.
    verify_row: Option<usize>,
    segmenter: Option<Segmenter>,
    produced_through: Option<u32>,
    warned_memory: bool,
    encoded_entry: u32,
    encoded_init: Option<Init>,
    audio_segmenter: Option<plurx_core::fmp4::PlannedAudioSegmenter>,
    hdr10plus: Option<Hdr10PlusState>,
    /// The stripped copy's generated-HDR10+ rewrite, placed at the landing.
    generated_copy: Option<GeneratedCopyRewrite>,
}

/// Select a fully proven suffix; the only omitted rows are identified preroll
/// strictly before the requested target. There is no timestamp repair here.
fn proved_fitted_preroll_start(
    index: &FragmentIndex,
    candidate: usize,
    target: usize,
    raw: &[(
        usize,
        plurx_core::segplan::refit_proof::FittedFragmentProof,
        u64,
    )],
    allow_preroll: bool,
) -> Option<(usize, usize, u64, i128)> {
    let proofs = index
        .dv_refit_proofs
        .as_ref()
        .filter(|proofs| proofs.len() == index.rows.len())?;
    if candidate.checked_add(raw.len())? > index.rows.len()
        || raw
            .iter()
            .enumerate()
            .any(|(offset, (_, proof, _))| !proofs[candidate + offset].same_pictures(proof))
    {
        return None;
    }
    for skip in 0..raw.len().min(FITTED_MAX_PREROLL_FRAGMENTS + 1) {
        let landed = candidate + skip;
        if landed > target || (skip > 0 && !allow_preroll) {
            break;
        }
        let translation = i128::from(index.rows[landed].dts) - i128::from(raw[skip].2);
        // These proofs were observed once from the immutable raw fragments.
        // Equality includes every coded payload, duration, CTO and first CTO.
        if raw[skip..]
            .iter()
            .enumerate()
            .all(|(offset, (_, proof, dts))| {
                *proof == proofs[landed + offset]
                    && i128::from(*dts) + translation == i128::from(index.rows[landed + offset].dts)
            })
        {
            return Some((
                landed,
                if skip == 0 { 0 } else { raw[skip].0 },
                raw[skip].2,
                translation,
            ));
        }
    }
    None
}

/// A stripped copy's generated-HDR10+ rewrite on its landing's source clock.
struct GeneratedCopyRewrite {
    generation: std::sync::Arc<plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>,
    clock: plurx_core::transcode::dv_refit_serve::SourceClock,
    init: Init,
}

impl GeneratedCopyRewrite {
    fn apply(&self, fragment: &mut Fragment) -> Result<(), String> {
        let clock = self.clock;
        // The scan's shots and the landing's clock must count the same ticks,
        // or every shot lands on the wrong pictures.
        if clock.source_time_base != self.generation.time_base {
            return Err(format!(
                "the generated HDR10+ scan is in {:?}, the copy's source clock in {:?}",
                self.generation.time_base, clock.source_time_base
            ));
        }
        plurx_core::fmp4::write_st2094_40_fragment(fragment, &self.init, |time| {
            let pts = clock
                .source_pts(time.presentation())
                .map_err(|error| plurx_core::fmp4::Fmp4Error::Unsupported(error.to_string()))?;
            Ok(crate::hdr10plus_copy_serving::payload_at(
                &self.generation,
                pts,
            ))
        })
        .map(|_| ())
        .map_err(|error| format!("writing generated HDR10+: {error}"))
    }
}

impl<S: Sink> GenerationRun<'_, S> {
    /// Whether this generation rewrites its copy on the landing's source
    /// clock: the F+ refit or generated HDR10+.
    fn fitted(&self) -> bool {
        self.generation.dv_refit.is_some() || self.generation.hdr10plus_copy.is_some()
    }

    /// Prove this generation's pipe still produces the rendition's init, and
    /// keep the *served* form for the segmenter.
    ///
    /// This runs before a single segment is written, and the init is never
    /// written anywhere — the rendition owns `init.mp4` and wrote it at
    /// establish time. Rejection is immediate: a generation whose muxer init
    /// drifted would materialize bytes the stored init does not describe, and
    /// an evicted-and-regenerated URI must fail loudly rather than serve
    /// quietly incompatible media (plan §2.2).
    fn on_init(&mut self, mut muxer: Init) -> Result<(), Outcome> {
        sanitize_stale_dolby_brand(&mut muxer);
        match self.generation.identity.served_init_for(&muxer) {
            Ok(served) => {
                self.video_id = served.video().map(|video| video.id);
                if self.fitted() {
                    self.fitted_init = Some(served.clone());
                }
                if self.generation.index.is_none() {
                    self.encoded_init = Some(served.clone());
                }
                if self.generation.index.is_none()
                    && served.video().is_none()
                    && !self.generation.plan.entries.is_empty()
                    && self
                        .generation
                        .plan
                        .entries
                        .iter()
                        .all(|entry| entry.kind == PlanEntryKind::AudioTail)
                {
                    if self.generation.encoded_audio_anchor.is_none()
                        && self.generation.source_audio.is_none()
                    {
                        return Err(landing_failed(
                            "soundtrack generation has no film-clock anchor".into(),
                        ));
                    }
                    self.audio_segmenter = Some(
                        plurx_core::fmp4::PlannedAudioSegmenter::with_source_copy(
                            served.clone(),
                            self.generation.plan.clone(),
                            self.generation.start_entry,
                            self.generation.source_audio.clone(),
                        )
                        .map_err(|error| landing_failed(error.to_string()))?,
                    );
                }
                if self.generation.convert_dolby_vision && self.generation.dv_refit.is_none() {
                    match crate::dvpipe::Converter::for_init(&served) {
                        Ok(converter) => self.converter = Some(converter),
                        Err(refused) => {
                            // Refuse before a single fragment is published.
                            // Serving unrewritten Profile 7 RPUs under a
                            // Profile 8.1 label is the one outcome worse than
                            // failing this generation.
                            return Err(Outcome::Failed(Failure::Stream(format!(
                                "this stream cannot be converted: {refused}"
                            ))));
                        }
                    }
                }
                self.served = Some(served);
                Ok(())
            }
            Err(refused) => {
                if matches!(refused, InitRefused::PromotionDrift { .. }) {
                    // The impossible one: promotion stopped being a pure
                    // function of stored facts. Loud, per the handoff — a
                    // quiet refusal here would look like ordinary drift.
                    tracing::error!(
                        session = %crate::transcode::session_log_id(self.session_log),
                        "promotion is no longer a pure function of stored \
                         inputs: {refused}"
                    );
                }
                Err(Outcome::Failed(Failure::InitDrift(refused.to_string())))
            }
        }
    }

    async fn on_fragment(&mut self, fragment: Fragment, reader_held: usize) -> Result<(), Outcome> {
        // Before anything measures it. The landing matcher compares video
        // byte counts against the index, and the index for a converting
        // identity was built from converted fragments — so the count taken
        // here has to be the converted one or the match is against the wrong
        // stream.
        let mut fragment = fragment;
        self.place_reconstructed_video(&mut fragment)?;
        self.validate_encoded_fragment(&fragment)?;
        self.carry_hdr10plus(&mut fragment).await?;
        self.place_encoded_audio(&mut fragment)?;
        if let Some(segmenter) = self.audio_segmenter.as_mut() {
            if fragment.tracks.is_empty() {
                return Ok(());
            }
            // The producer clock starts at this interval's origin. The
            // independent soundtrack cutter requires absolute film ticks.
            let origin = self
                .generation
                .plan
                .entry(self.generation.start_entry)
                .expect("audio plan validated at init")
                .start_ticks;
            for track in &mut fragment.tracks {
                track.base_decode_time = track
                    .base_decode_time
                    .checked_add(origin)
                    .ok_or_else(|| landing_failed("soundtrack film clock overflow".into()))?;
            }
            let published = segmenter
                .push(fragment)
                .map_err(|error| landing_failed(error.to_string()))?;
            for segment in published {
                self.deliver(segment).await?;
            }
            return Ok(());
        }
        if self.fitted() && self.segmenter.is_some() && self.video_bytes_of(&fragment).is_some() {
            let row = self
                .fitted_next_row
                .ok_or_else(|| landing_failed("fitted producer lost its proof cursor".into()))?;
            let translation = self
                .fitted_translation
                .ok_or_else(|| landing_failed("fitted producer lost its fixed clock".into()))?;
            let index = self
                .generation
                .index
                .as_ref()
                .ok_or_else(|| landing_failed("fitted producer lost its index".into()))?;
            let init = self
                .fitted_init
                .as_ref()
                .ok_or_else(|| landing_failed("fitted producer lost its proof init".into()))?;
            plurx_core::segplan::refit_proof::verify_fitted_fragment(
                index,
                row,
                &fragment,
                init,
                translation,
            )
            .map_err(landing_failed)?;
            self.fitted_next_row = Some(row + 1);
        }
        if let Some(converter) = self.converter.as_mut() {
            let before = converter.report().source_profile;
            if let Err(refused) = converter.convert(&mut fragment) {
                return Err(Outcome::Failed(Failure::Stream(format!(
                    "this stream cannot be converted: {refused}"
                ))));
            }
            // Said once, on the fragment that first carried an RPU, because
            // this is the only place the answer exists. What the conversion
            // costs a viewer is not in the file's columns and not in the
            // decision: MEL carries no picture detail of its own so dropping
            // it is lossless, while FEL carries real residual detail and
            // dropping it is not, and only the RPU says which. Until the badge
            // carries it (M5a's client half), this line is what an operator
            // reading a "why does this look softer" report has to go on.
            let report = converter.report();
            if before.is_none() && report.source_profile.is_some() {
                tracing::info!(
                    session = %crate::transcode::session_log_id(self.session_log),
                    source_profile = report.source_profile,
                    enhancement_layer = ?report.enhancement_layer,
                    "converting Dolby Vision to Profile 8.1: {}",
                    report.enhancement_layer.reason()
                );
            }
        }
        if let Some(rewrite) = self.generated_copy.as_ref() {
            rewrite
                .apply(&mut fragment)
                .map_err(|why| Outcome::Failed(Failure::Stream(why)))?;
        }
        let fragment = fragment;
        if self.segmenter.is_some() {
            self.feed_landed(fragment).await?;
        } else {
            if self.served.is_none() {
                return Err(Outcome::Failed(Failure::Stream(
                    "a fragment arrived before the moov".into(),
                )));
            }
            if let Some(bytes) = self.video_bytes_of(&fragment) {
                self.observed.push(bytes);
            }
            self.landing_bytes += fragment.len();
            self.landing.push(fragment);
            // A full window is answered at once unless it is ambiguous, in
            // which case `engage` keeps the buffer and every further fragment
            // asks again with a longer probe. A shorter window is only
            // consulted at end of stream, where "the pipe ran out" is itself
            // evidence.
            if self.observed.len() >= LANDING_WINDOW
                || (self.generation.index.is_none() && !self.observed.is_empty())
            {
                self.engage(false).await?;
            }
        }
        self.warn_memory(reader_held);
        Ok(())
    }

    /// Write each encoded picture's source HDR10+ message into it.
    ///
    /// The encoder dropped the metadata (no FFmpeg encoder wrapper forwards
    /// it), so the generation puts it back after the muxer, the way `dvpipe`
    /// rewrites Dolby Vision RPUs. A refusal fails the generation: its
    /// rendition identity promises the metadata, and publishing a segment
    /// without it would serve media that identity does not describe.
    async fn carry_hdr10plus(&mut self, fragment: &mut Fragment) -> Result<(), Outcome> {
        let (Some(state), Some(init)) = (self.hdr10plus.as_mut(), self.encoded_init.as_ref())
        else {
            return Ok(());
        };
        let Some(track) = init.video().and_then(|video| fragment.track(video.id)) else {
            return Ok(());
        };
        let failed =
            |why: String| Outcome::Failed(Failure::Stream(format!("HDR10+ carriage: {why}")));
        let origin = self
            .generation
            .plan
            .entry(self.generation.start_entry)
            .expect("start entry")
            .start_ticks;
        let grid = state.carriage.grid;
        if self.generation.plan.timescale != grid.numerator {
            return Err(failed(format!(
                "the plan's {}-tick clock is not the {}-tick frame grid",
                self.generation.plan.timescale, grid.numerator
            )));
        }
        let timescale = f64::from(grid.numerator);
        let start = origin + track.base_decode_time;
        let end = start + track.duration();
        state
            .cover(
                end as f64 / timescale
                    + plurx_core::transcode::vod_hdr10plus::HDR10PLUS_SPAN_TAIL_SECONDS,
            )
            .await
            .map_err(failed)?;
        // Pictures more than a span before this fragment cannot be shown again.
        let (num, den) = state.timeline.time_base();
        if num != 0 {
            let keep = (start as f64 / timescale
                - plurx_core::transcode::vod_hdr10plus::HDR10PLUS_SPAN_LEAD_SECONDS)
                * f64::from(den)
                / f64::from(num);
            state.timeline.forget_before(keep.floor() as i64);
        }
        let frames = state.timeline.frozen();
        let first = state.first_ticks;
        let written = plurx_core::fmp4::write_st2094_40_fragment(fragment, init, |time| {
            let film = u64::try_from(i128::from(origin) + time.presentation()).map_err(|_| {
                plurx_core::fmp4::Fmp4Error::Unsupported(
                    "encoded picture precedes film zero".into(),
                )
            })?;
            plurx_core::transcode::vod_hdr10plus::vod_hdr10plus_payload(&frames, grid, film, first)
                .map_err(plurx_core::fmp4::Fmp4Error::Unsupported)
        })
        .map_err(|error| failed(error.to_string()))?;
        let report = &state.carriage.report;
        report
            .carried
            .fetch_add(written.carried, std::sync::atomic::Ordering::Relaxed);
        report
            .uncovered
            .fetch_add(written.uncovered, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Encoder flags are an instruction, not proof. Refuse off-grid or
    /// non-random-access output before publishing even the first URI.
    fn validate_encoded_fragment(&mut self, fragment: &Fragment) -> Result<(), Outcome> {
        let Some(init) = &self.encoded_init else {
            return Ok(());
        };
        let Some(_) = init.video().and_then(|video| fragment.track(video.id)) else {
            return Ok(());
        };
        let Some(entry) = self.generation.plan.entry(self.encoded_entry) else {
            return Err(landing_failed(
                "encoded video exceeded its immutable plan".into(),
            ));
        };
        let origin = self
            .generation
            .plan
            .entry(self.generation.start_entry)
            .expect("start entry")
            .start_ticks;
        let frame_ticks = self
            .generation
            .encoded_frame_ticks
            .ok_or_else(|| landing_failed("encoded recipe has no frozen frame cadence".into()))?;
        let start = entry
            .start_ticks
            .checked_sub(origin)
            .ok_or_else(|| landing_failed("encoded entry precedes generation origin".into()))?;
        plurx_core::fmp4::validate_encoded_grid(
            fragment,
            init,
            self.generation.plan.timescale,
            start,
            entry.duration_ticks,
            frame_ticks,
        )
        .map_err(|reason| landing_failed(format!("encoded entry {}: {reason}", entry.index)))?;
        self.encoded_entry += 1;
        Ok(())
    }

    fn place_reconstructed_video(&self, fragment: &mut Fragment) -> Result<(), Outcome> {
        let Some(origin) = self.generation.encoded_video_origin else {
            return Ok(());
        };
        let init = self
            .encoded_init
            .as_ref()
            .ok_or_else(|| landing_failed("reconstructed video has no encoded init".into()))?;
        let video = init
            .video()
            .ok_or_else(|| landing_failed("reconstructed output has no video track".into()))?;
        if video.timescale != self.generation.plan.timescale {
            return Err(landing_failed(
                "reconstructed video clock differs from the plan".into(),
            ));
        }
        for track in &mut fragment.tracks {
            if track.track_id == video.id {
                track.base_decode_time =
                    track.base_decode_time.checked_sub(origin).ok_or_else(|| {
                        landing_failed("reconstructed video precedes its validated origin".into())
                    })?;
            }
        }
        Ok(())
    }

    fn place_encoded_audio(&self, fragment: &mut Fragment) -> Result<(), Outcome> {
        use plurx_core::transcode::{VOD_AAC_FRAME_SAMPLES, VOD_AUDIO_RATE};
        let Some(anchor) = self.generation.encoded_audio_anchor else {
            return Ok(());
        };
        let Some(init) = &self.encoded_init else {
            return Ok(());
        };
        let start = self
            .generation
            .plan
            .entry(self.generation.start_entry)
            .expect("start entry")
            .start_ticks;
        // This is also the common shift Segmenter::following applies from
        // video's zero tfdt to the film clock. Match its outward rounding.
        let shift = start
            .saturating_mul(u64::from(VOD_AUDIO_RATE))
            .div_ceil(u64::from(self.generation.plan.timescale));
        let first = shift.div_ceil(VOD_AAC_FRAME_SAMPLES) * VOD_AAC_FRAME_SAMPLES;
        for track in &mut fragment.tracks {
            if !init.tracks.iter().any(|item| {
                item.id == track.track_id && item.kind == plurx_core::fmp4::TrackKind::Audio
            }) {
                continue;
            }
            if init
                .tracks
                .iter()
                .find(|item| item.id == track.track_id)
                .is_none_or(|item| item.timescale != VOD_AUDIO_RATE)
            {
                return Err(landing_failed(
                    "encoded AAC did not retain its declared 48kHz clock".into(),
                ));
            }
            let mut absolute = i128::from(anchor) + i128::from(track.base_decode_time)
                - i128::from(VOD_AAC_FRAME_SAMPLES);
            for run in &mut track.runs {
                let mut discard = 0;
                for sample in &run.samples {
                    if absolute >= i128::from(first) {
                        break;
                    }
                    absolute += i128::from(sample.duration);
                    run.data_offset += sample.size as usize;
                    discard += 1;
                }
                run.samples.drain(..discard);
                if !run.samples.is_empty() {
                    break;
                }
            }
            if track.sample_count() > 0 {
                if absolute < i128::from(shift) || absolute % i128::from(VOD_AAC_FRAME_SAMPLES) != 0
                {
                    return Err(landing_failed(
                        "encoded AAC lost its global sample phase".into(),
                    ));
                }
                track.base_decode_time = (absolute - i128::from(shift)) as u64;
            }
        }
        fragment.tracks.retain(|track| track.sample_count() > 0);
        Ok(())
    }

    /// The landing: place the buffered fragments in the index, discard
    /// forward to the target entry's boundary, and start cutting on the
    /// plan's boundaries from there.
    ///
    /// An ambiguous landing is first put to the [`LandingClock`]: the time
    /// the demuxer landed at names the row, and the bytes must agree with it.
    /// Without a clock, or when it cannot answer, an ambiguous landing before
    /// the end of the pipe is not an answer yet: the buffer is kept and the
    /// next fragment asks again with one more fragment of evidence, while the
    /// buffer holds less than one segment's byte ceiling — the memory the
    /// segmenter is entitled to hold pending anyway. Past that, or at the end
    /// of the pipe, it is the typed failure.
    async fn match_fitted_landing(
        &mut self,
        index: &FragmentIndex,
        target: usize,
        readable: bool,
    ) -> Result<Option<usize>, Outcome> {
        // `match_landing_at` needs the full byte window except at real EOF.
        // Keep the original fragments until then: each candidate is
        // converted once, after enough evidence exists to decide it.
        if readable && self.observed.len() < LANDING_WINDOW {
            return Ok(None);
        }
        let time = match self.fitted_landing_time {
            Some(time) => Some(time),
            None => match self.landing_clock.take() {
                Some(probe) => {
                    let time = probe().await.map_err(|why| {
                        landing_failed(format!(
                            "fitted conversion could not measure its landing: {why}"
                        ))
                    })?;
                    self.fitted_landing_time = Some(time);
                    Some(time)
                }
                None if self.generation.start_entry == 0 => None,
                None => {
                    return Err(landing_failed(
                        "fitted seek conversion needs an index landing clock".into(),
                    ))
                }
            },
        };
        let init = self
            .served
            .as_ref()
            .ok_or_else(|| landing_failed("fitted conversion has no served init".into()))?;
        let video = init
            .video()
            .ok_or_else(|| landing_failed("fitted conversion has no video track".into()))?;
        if video.timescale != index.timescale {
            return Err(landing_failed(
                "fitted output changed its video timescale".into(),
            ));
        }
        let proofs = index
            .dv_refit_proofs
            .as_ref()
            .filter(|proofs| proofs.len() == index.rows.len())
            .ok_or_else(|| {
                landing_failed("fitted index lacks complete pre-conversion proofs".into())
            })?;
        let mut raw = Vec::new();
        for (slot, fragment) in self.landing.iter().enumerate() {
            if let Some(track) = fragment.track(video.id) {
                let proof =
                    plurx_core::segplan::refit_proof::FittedFragmentProof::observe(fragment, init)
                        .map_err(landing_failed)?;
                raw.push((slot, proof, track.base_decode_time));
            }
        }
        let first = raw.first().ok_or_else(|| {
            landing_failed("fitted conversion has no first video fragment".into())
        })?;
        let first_presentation = index
            .rows
            .first()
            .zip(proofs.first())
            .map(|(row, proof)| i128::from(row.dts) + i128::from(proof.first_cto()))
            .ok_or_else(|| landing_failed("fitted index has no presentation origin".into()))?;
        // The probe measures source packet PTS. A seek can temporarily invent
        // DTS, so compare it with the canonical RAP's PTS, not its DTS.
        let candidates: Vec<_> = (0..=target.min(index.rows.len().saturating_sub(1)))
            .filter(|&row| proofs[row].same_pictures(&first.1))
            .filter(|&row| match time {
                Some(time) => {
                    let presentation = i128::from(index.rows[row].dts)
                        + i128::from(proofs[row].first_cto())
                        - first_presentation;
                    time.admits(time.offset_from(presentation), index.rows[row].duration)
                }
                None => row == 0,
            })
            .collect();
        let table = self.generation.dv_refit.clone();
        let generated = self.generation.hdr10plus_copy.clone();
        if table.is_none() && generated.is_none() {
            return Err(landing_failed(
                "fitted conversion lost its pinned table".into(),
            ));
        }
        let mut match_found = None;
        for candidate in candidates {
            let Some((landed, first_slot, first_dts, translation)) = proved_fitted_preroll_start(
                index,
                candidate,
                target,
                &raw,
                self.generation.start_entry > 0,
            ) else {
                continue;
            };
            let clock = plurx_core::transcode::dv_refit_serve::SourceClock::for_index_landing(
                index, landed, first_dts,
            )
            .map_err(|error| landing_failed(format!("fitted landing clock: {error}")))?;
            let mut converter = match &table {
                Some(table) => Some(
                    crate::dvpipe::Converter::for_init(init)
                        .and_then(|ready| ready.with_refit(std::sync::Arc::clone(table), clock))
                        .map_err(|error| landing_failed(format!("fitted conversion: {error}")))?,
                ),
                None => None,
            };
            let rewrite = generated.as_ref().map(|generation| GeneratedCopyRewrite {
                generation: std::sync::Arc::clone(generation),
                clock,
                init: init.clone(),
            });
            let mut converted = Vec::with_capacity(self.landing.len() - first_slot);
            let mut observed = Vec::with_capacity(raw.len());
            for original in &self.landing[first_slot..] {
                let mut fragment = original.clone();
                if let Some(converter) = converter.as_mut() {
                    converter
                        .convert(&mut fragment)
                        .map_err(|error| landing_failed(format!("fitted conversion: {error}")))?;
                }
                if let Some(rewrite) = rewrite.as_ref() {
                    rewrite.apply(&mut fragment).map_err(landing_failed)?;
                }
                if let Some(bytes) = self.video_bytes_of(&fragment) {
                    observed.push(bytes);
                }
                converted.push(fragment);
            }
            let matches = !observed.is_empty()
                && landed + observed.len() <= index.rows.len()
                && observed
                    .iter()
                    .enumerate()
                    .all(|(offset, &bytes)| index.rows[landed + offset].video_bytes == bytes);
            if matches {
                if match_found.is_some() {
                    return Err(landing_failed(
                        "multiple fitted landing rows agree with the converted bytes".into(),
                    ));
                }
                match_found = Some((landed, converted, observed, converter, rewrite, translation));
            }
        }
        let Some((landed, converted, observed, converter, rewrite, translation)) = match_found
        else {
            return Err(landing_failed(
                "no fitted landing row agrees with coded samples, cadence and converted bytes"
                    .into(),
            ));
        };
        self.fitted_translation = Some(translation);
        self.fitted_next_row = Some(landed + observed.len());
        self.landing_bytes = converted.iter().map(|fragment| fragment.bytes.len()).sum();
        self.landing = converted;
        self.observed = observed;
        self.converter = converter;
        self.generated_copy = rewrite;
        Ok(Some(landed))
    }

    async fn engage(&mut self, at_end: bool) -> Result<(), Outcome> {
        let start_entry = self.generation.start_entry;
        let Some(entry) = self.generation.plan.entry(start_entry) else {
            return Err(landing_failed(format!(
                "start entry {start_entry} is not in the plan, which has {} \
                 entries",
                self.generation.plan.len()
            )));
        };
        let entry_start_ticks = entry.start_ticks;
        let mut landed = None;
        let discards = if let Some(index) = &self.generation.index {
            let Some(target) = entry_row(index, entry) else {
                return Err(landing_failed(format!(
                    "entry {start_entry} at {entry_start_ticks} ticks does not \
                     begin at an index row"
                )));
            };
            // Copy's demuxer may land before, but never after, the plan RAP,
            // so the target row bounds every possible landing.
            let readable = !at_end && self.landing_bytes < self.generation.policy.max_bytes;
            let row = if self.fitted() {
                let index = index.clone();
                let Some(row) = self.match_fitted_landing(&index, target, readable).await? else {
                    return Ok(());
                };
                row
            } else {
                match match_landing(index, &self.observed, target) {
                    Ok(row) => row,
                    Err(ambiguous @ LandingError::Ambiguous { .. })
                        if self.landing_clock.is_some() =>
                    {
                        let clock = self.landing_clock.take().expect("checked by the guard");
                        let placed = match clock().await {
                            Ok(time) => match_landing_at(index, &self.observed, target, time)
                                .map_err(|error| TimeRefusal::Disagrees(error.to_string())),
                            Err(why) => Err(TimeRefusal::Unmeasured(why)),
                        };
                        match placed {
                            Ok(row) => row,
                            // The time is one more piece of evidence, not a
                            // verdict on the rendition: a repeat the next
                            // fragments settle still lands by its bytes.
                            Err(refusal) if readable => {
                                tracing::warn!(
                                    session = %crate::transcode::session_log_id(self.session_log),
                                    "{refusal}; reading further"
                                );
                                self.time_refusal = Some(refusal);
                                return Ok(());
                            }
                            Err(refusal) => return Err(unplaced(&ambiguous, Some(&refusal))),
                        }
                    }
                    Err(LandingError::Ambiguous { .. }) if readable => return Ok(()),
                    Err(ambiguous @ LandingError::Ambiguous { .. }) => {
                        return Err(unplaced(&ambiguous, self.time_refusal.as_ref()))
                    }
                    Err(error) => return Err(landing_failed(error.to_string())),
                }
            };
            landed = Some(row);
            target - row
        } else {
            if self
                .served
                .as_ref()
                .and_then(Init::video)
                .is_none_or(|video| video.timescale != self.generation.plan.timescale)
            {
                return Err(landing_failed(
                    "encoded video timescale differs from the plan".into(),
                ));
            }
            0
        };
        // The boundaries this generation will cut on: the plan's VIDEO
        // entries from the start entry onward. Audio-tail entries have no
        // video boundary — `Segmenter::finish` splits the tail at the
        // policy's ceiling exactly as the plan did, so the tail entries come
        // out of `finish` under the right indexes.
        let starts: Vec<u64> = self
            .generation
            .plan
            .entries
            .iter()
            .filter(|entry| entry.index >= start_entry && entry.kind == PlanEntryKind::Video)
            .map(|entry| entry.start_ticks)
            .collect();
        if starts.is_empty() {
            return Err(landing_failed(format!(
                "no video boundary at or after entry {start_entry}; a \
                 generation cannot start inside the audio tail"
            )));
        }
        let init = self
            .served
            .take()
            .expect("the landing buffer fills only after the init");
        let following = if self.generation.encoded_audio_anchor.is_some() {
            Segmenter::following_encoded
        } else {
            Segmenter::following
        };
        let segmenter =
            match following(init, self.generation.policy, u64::from(start_entry), starts) {
                Ok(segmenter) => segmenter
                    .retaining_hevc_parameter_sets(self.generation.retain_hevc_parameter_sets),
                Err(error) => {
                    return Err(Outcome::Failed(Failure::Stream(format!(
                        "placing the generation against its plan: {error}"
                    ))))
                }
            };
        self.segmenter = Some(segmenter);

        // Drop the first `discards` video-carrying fragments — the index
        // counts fragments of the video-only pipe, so a fragment without
        // video (a leading audio-only flush) does not count against the
        // discard — and feed everything after them onward. The count runs on
        // past the buffer into the fragments still to come, and every one of
        // them is checked against the index through the rest of the range.
        self.discard_remaining = discards;
        self.verify_row = landed;
        let buffered = std::mem::take(&mut self.landing);
        self.landing_bytes = 0;
        for fragment in buffered {
            self.feed_landed(fragment).await?;
        }
        Ok(())
    }

    /// One fragment after the landing: keep verifying the candidate index,
    /// including after earlier segments were published, drop it while the
    /// discard to the target entry is unfinished, and otherwise cut it.
    async fn feed_landed(&mut self, fragment: Fragment) -> Result<(), Outcome> {
        let video_bytes = self.video_bytes_of(&fragment);
        if let (Some(bytes), Some(row)) = (video_bytes, self.verify_row) {
            let expected = self
                .generation
                .index
                .as_ref()
                .and_then(|index| index.rows.get(row))
                .map(|row| row.video_bytes);
            if expected != Some(bytes) {
                return Err(landing_failed(format!(
                    "the landing did not hold: the fragment placed at index \
                     row {row} weighs {bytes} video bytes and the index says \
                     {expected:?}"
                )));
            }
            self.verify_row = Some(row + 1);
        }
        if self.discard_remaining > 0 {
            if video_bytes.is_some() {
                self.discard_remaining -= 1;
            }
            return Ok(());
        }
        self.push_to_segmenter(fragment).await?;
        Ok(())
    }

    async fn push_to_segmenter(&mut self, fragment: Fragment) -> Result<(), Outcome> {
        let segmenter = self
            .segmenter
            .as_mut()
            .expect("only called once the landing built the segmenter");
        let published = match segmenter.push(fragment) {
            Ok(published) => published,
            Err(error) => {
                return Err(Outcome::Failed(Failure::Stream(format!(
                    "merging a segment: {error}"
                ))))
            }
        };
        if let Some(published) = published {
            self.deliver(published).await?;
        }
        Ok(())
    }

    /// Hand one plan entry's bytes to the sink.
    ///
    /// `NotFound` is the rendition being torn down under a running
    /// generation — a session ending, not a fault (`copyseg` learned this
    /// within an hour of its first deploy); anything else is a typed sink
    /// failure. `produced_through` counts only what the sink accepted, so
    /// the caller can resume from the entry after it.
    async fn deliver(&mut self, published: Published) -> Result<(), Outcome> {
        let entry = u32::try_from(published.index).unwrap_or(u32::MAX);
        // One generation's segments leave the segmenter in plan order; the
        // sink is entitled to rely on that.
        debug_assert!(
            self.produced_through.is_none_or(|through| entry > through),
            "entry {entry} would arrive out of order after {:?}",
            self.produced_through
        );
        match self.sink.materialize(entry, published.segment.bytes).await {
            Ok(()) => {
                self.produced_through = Some(entry);
                Ok(())
            }
            Err(error) if session_gone(&error) => {
                tracing::debug!(
                    session = %crate::transcode::session_log_id(self.session_log),
                    "rendition went away mid-materialize; stopping"
                );
                Err(Outcome::Ran {
                    produced_through: self.produced_through,
                })
            }
            Err(error) => Err(Outcome::Failed(Failure::Sink(error))),
        }
    }

    /// End of pipe: land whatever is still undecided, then publish the tail
    /// if — and only if — ffmpeg's trailer says the film really ended.
    async fn finish(&mut self, complete: bool) -> Outcome {
        if let Some(segmenter) = self.audio_segmenter.take() {
            if complete && !segmenter.complete() {
                return landing_failed(
                    "shared AAC ended before its promised sample interval".into(),
                );
            }
            return Outcome::Ran {
                produced_through: self.produced_through,
            };
        }
        if self.served.is_none() && self.segmenter.is_none() {
            return Outcome::Failed(Failure::Stream(
                "the pipe ended before its moov arrived".into(),
            ));
        }
        if self.segmenter.is_none() {
            // Legacy byte matching accepts a short window only at the index
            // tail. Fitted coded proofs can settle a unique short window;
            // their complete EOF coverage check below remains mandatory.
            if let Err(outcome) = self.engage(true).await {
                return outcome;
            }
        }
        if complete
            && self.fitted()
            && self.fitted_next_row != self.generation.index.as_ref().map(|index| index.rows.len())
        {
            return landing_failed(
                "fitted producer ended before every indexed row was verified".into(),
            );
        }
        let Some(mut segmenter) = self.segmenter.take() else {
            unreachable!("engage constructs the segmenter or fails typed");
        };
        if !complete {
            // Killed without a trailer — whether mid-fragment or exactly on
            // a fragment boundary. The pending media is real but its entry
            // is not whole, and a plan entry is served complete or not at
            // all — the wait pool blocks on it and a later generation
            // produces it.
            tracing::debug!(
                session = %crate::transcode::session_log_id(self.session_log),
                "pipe ended without its trailer; the tail entries stay \
                 unmaterialized"
            );
            return Outcome::Ran {
                produced_through: self.produced_through,
            };
        }
        // One index past the plan is a shape `finish` can legitimately emit:
        // the source's audio outruns the last planned entry by a tail the
        // plan skipped (plan_copy plans nothing under its 50 ms threshold,
        // and its probe can call the tracks equal), while the segmenter
        // splits at the exact video boundary and hands the trailing audio
        // back as its own chunk. The playlist never names that index, so
        // nothing can ever fetch it — dropping it with a warning is the
        // honest end of a complete film, where handing it to the sink would
        // be refused as out-of-plan and poison the whole rendition at the
        // end of every complete watch. Any other out-of-plan index stays the
        // hard sink failure it is.
        let planned = self.generation.plan.len() as u64;
        match segmenter.finish() {
            Ok(published) => {
                for segment in published {
                    if segment.index == planned {
                        tracing::warn!(
                            session = %crate::transcode::session_log_id(self.session_log),
                            bytes = segment.segment.bytes.len(),
                            "dropping an unplanned sub-threshold audio rump \
                             one past the plan's last entry"
                        );
                        continue;
                    }
                    if let Err(outcome) = self.deliver(segment).await {
                        return outcome;
                    }
                }
            }
            Err(error) => {
                return Outcome::Failed(Failure::Stream(format!(
                    "merging the final segment: {error}"
                )))
            }
        }
        self.sink.completed_output().await;
        Outcome::Ran {
            produced_through: self.produced_through,
        }
    }

    /// The landing matcher's quantity for one fragment: summed video sample
    /// bytes, no container overhead — `None` for a fragment carrying no
    /// video, which says nothing about where in the film we are.
    fn video_bytes_of(&self, fragment: &Fragment) -> Option<u32> {
        let track = fragment.track(self.video_id?)?;
        Some(u32::try_from(track.byte_len()).unwrap_or(u32::MAX))
    }

    fn warn_memory(&mut self, reader_held: usize) {
        if self.warned_memory {
            return;
        }
        let pending = self
            .segmenter
            .as_ref()
            .map(Segmenter::pending_bytes)
            .unwrap_or(0);
        let held = pending + self.landing_bytes + reader_held;
        if held > MEMORY_WARN_BYTES {
            self.warned_memory = true;
            tracing::warn!(
                session = %crate::transcode::session_log_id(self.session_log),
                held_bytes = held,
                "vod generation is holding more than a segment's worth of \
                 bytes; the plan's ceiling should have cut before here"
            );
        }
    }
}

fn landing_failed(why: String) -> Outcome {
    Outcome::Failed(Failure::Landing(why))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use plurx_core::domain::MediaFile;
    use plurx_core::segplan::{SourceIdentity, TrackDurations};
    use plurx_core::testfixtures::{self, pipe};
    use plurx_core::transcode::{copy_pipe_args, Pacing};

    use crate::fragindex::{index_stream, DolbyVisionPass, IndexOutcome};

    #[tokio::test]
    async fn reconstructed_nonzero_window_publishes_aligned_video_and_aac_timestamps() {
        let mut command = std::process::Command::new(testfixtures::ffmpeg());
        command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-copyts",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:r=24:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=4",
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-vf",
            "format=yuv420p10le,settb=1/24,setpts=PTS+48",
            "-c:v",
            "libx265",
            "-x265-params",
            "pools=none:frame-threads=1:wpp=0",
            "-threads:v",
            "1",
            "-bf",
            "0",
            "-g",
            "48",
            "-c:a",
            "aac",
            "-af",
            "asettb=expr=1/48000,asetpts=PTS+1024",
            "-threads:a",
            "1",
            "-ar",
            "48000",
            "-enc_time_base:v",
            "1:24",
            "-video_track_timescale",
            "24",
            "-fps_mode:v",
            "passthrough",
            "-avoid_negative_ts",
            "disabled",
            "-use_editlist",
            "0",
            "-movflags",
            "+empty_moov+delay_moov+default_base_moof+frag_keyframe+frag_discont",
            "-t",
            "4.021333333",
            "-f",
            "mp4",
            "pipe:1",
        ]);
        let feed = testfixtures::run(&mut command);
        let init = muxer_init(&feed);
        let video_id = init.video().expect("encoded video").id;
        let audio_id = init
            .tracks
            .iter()
            .find(|track| track.kind == plurx_core::fmp4::TrackKind::Audio)
            .expect("encoded AAC")
            .id;
        let identity =
            InitIdentity::establish(&init, Default::default()).expect("encoded init identity");
        let grid = plurx_core::transcode::VodFrameGrid::new(24, 1).expect("video clock");
        let generation = Generation {
            hdr10plus: None,
            plan: grid.plan(4_000, 0),
            index: None,
            landing_clock: None,
            encoded_frame_ticks: Some(1),
            encoded_audio_anchor: Some(0),
            source_audio: None,
            encoded_video_origin: Some(48),
            identity,
            start_entry: 1,
            policy: CutPolicy::new(2, 2, 48_000_000, 15, 24),
            convert_dolby_vision: false,
            dv_refit: None,
            hdr10plus_copy: None,
            retain_hevc_parameter_sets: true,
        };
        let sink = MemSink::default();
        let outcome = run(&feed[..], generation, &sink, "reconstructed-audio").await;
        assert!(
            matches!(
                outcome,
                Outcome::Ran {
                    produced_through: Some(1)
                }
            ),
            "{outcome:?}"
        );
        let writes = sink.taken();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].0, 1);
        let mut reader = FragmentReader::new();
        reader.push(&init.bytes);
        reader.push(&writes[0].1);
        let mut first_video = None;
        let mut first_audio = None;
        let mut video_frames = 0;
        let mut video_end = 0;
        let mut audio_end = 0;
        while let Some(unit) = reader.next_unit().expect("actual published boxes") {
            if let Unit::Fragment(fragment) = unit {
                for track in fragment.tracks {
                    if track.track_id == video_id {
                        first_video.get_or_insert(track.base_decode_time);
                        video_frames += track.sample_count();
                        video_end = video_end.max(
                            track.base_decode_time
                                + track
                                    .samples()
                                    .map(|sample| u64::from(sample.duration))
                                    .sum::<u64>(),
                        );
                    }
                    if track.track_id == audio_id {
                        first_audio.get_or_insert(track.base_decode_time);
                        audio_end = audio_end.max(
                            track.base_decode_time
                                + track
                                    .samples()
                                    .map(|sample| u64::from(sample.duration))
                                    .sum::<u64>(),
                        );
                    }
                }
            }
        }
        assert_eq!(first_video, Some(48));
        assert_eq!(first_audio, Some(96_256));
        assert_eq!(video_frames, 48);
        assert_eq!(video_end, 96);
        assert!(
            (192_000..=193_024).contains(&audio_end),
            "AAC reaches the same window end: {audio_end}"
        );
        assert!(
            first_audio.expect("actual audio") - first_video.expect("actual video") * 2_000 < 1_024,
            "AAC remains within one packet of the same film cut"
        );
    }

    #[tokio::test]
    async fn completed_profile81_authoring_reaches_the_real_publisher() {
        use plurx_core::transcode::dv_processing::dv_author_profile81_window;
        let encoded = include_bytes!("../../plurx-core/tests/fixtures/dv-runtime/authored.mp4");
        let rpus = vec![
            include_bytes!("../../plurx-core/tests/fixtures/dv-runtime/frame-000.nal").to_vec(),
            include_bytes!("../../plurx-core/tests/fixtures/dv-runtime/frame-001.nal").to_vec(),
            include_bytes!("../../plurx-core/tests/fixtures/dv-runtime/frame-002.nal").to_vec(),
        ];
        let mut reader = FragmentReader::new();
        reader.push(encoded);
        let Some(Unit::Init(mut base_init)) = reader.next_unit().expect("fixture init") else {
            panic!("missing init")
        };
        plurx_core::fmp4::remove_dolby_vision_record(&mut base_init).expect("base config");
        let video = base_init.video().expect("video").id;
        let mut base = base_init.bytes.clone();
        while let Some(unit) = reader.next_unit().expect("fixture fragment") {
            if let Unit::Fragment(mut fragment) = unit {
                plurx_core::fmp4::rewrite_video_samples(
                    &mut fragment,
                    &base_init.tracks,
                    video,
                    |sample| {
                        let mut output = Vec::new();
                        let mut at = 0;
                        while at < sample.len() {
                            let length = u32::from_be_bytes(
                                sample[at..at + 4].try_into().expect("NAL length"),
                            ) as usize;
                            let end = at + 4 + length;
                            if (sample[at + 4] >> 1) & 63 != 62 {
                                output.extend_from_slice(&sample[at..end]);
                            }
                            at = end;
                        }
                        Ok(output)
                    },
                )
                .expect("strip control RPU");
                base.extend_from_slice(&fragment.bytes);
            }
        }
        assert!(
            reader.saw_trailer(),
            "the retained encoder actually completed"
        );
        // Preserve its authentic completion input. The author rebuilds the
        // random-access trailer after changing sample sizes.
        let mut offset = 0;
        while offset < encoded.len() {
            let length =
                u32::from_be_bytes(encoded[offset..offset + 4].try_into().expect("box length"))
                    as usize;
            if &encoded[offset + 4..offset + 8] == b"mfra" {
                base.extend_from_slice(&encoded[offset..offset + length]);
            }
            offset += length;
        }
        let feed = dv_author_profile81_window(&base, (64, 64), 24000, 48048, 1001, &rpus, 1)
            .expect("completed author");
        let init = muxer_init(&feed);
        let grid = plurx_core::transcode::VodFrameGrid::new(24000, 1001).expect("grid");
        let generation = Generation {
            hdr10plus: None,
            plan: grid.plan(125, 0),
            index: None,
            landing_clock: None,
            encoded_frame_ticks: Some(1001),
            encoded_audio_anchor: None,
            source_audio: None,
            encoded_video_origin: Some(48048),
            identity: InitIdentity::establish(&init, Default::default())
                .expect("authored identity"),
            start_entry: 0,
            policy: CutPolicy::new(2, 2, 48_000_000, 15, 24000),
            convert_dolby_vision: false,
            dv_refit: None,
            hdr10plus_copy: None,
            retain_hevc_parameter_sets: false,
        };
        let sink = MemSink::default();
        let outcome = run(&feed[..], generation, &sink, "completed-p81").await;
        assert!(
            matches!(
                outcome,
                Outcome::Ran {
                    produced_through: Some(0)
                }
            ),
            "P81 publisher outcome: {outcome:?}"
        );
        assert_eq!(sink.taken().len(), 1);
    }

    /// A real encoded generation of a real HDR10+ title: the encoder drops
    /// every HDR10+ message, and the carriage puts each picture's back.
    ///
    /// The source is 24 fps and the grid 24000/1001, so the `fps` filter
    /// resamples: each published frame must carry the message of the source
    /// picture FFmpeg's filter chose for it, worked out here from the
    /// source's own packet times rather than from the carriage's code.
    /// FFmpeg's decoder reads the published segments independently.
    #[tokio::test]
    async fn an_encoded_generation_carries_each_shown_pictures_hdr10plus_message() {
        use plurx_core::transcode::vod_hdr10plus;
        use plurx_core::transcode::{VodFrameGrid, VodSourceClock};
        testfixtures::require_ffmpeg();
        let source = testfixtures::hdr10plus_source();
        let grid = VodFrameGrid::new(24_000, 1001).expect("grid");
        let plan = grid.plan(10_000, 0);
        let end = plan
            .entries
            .last()
            .map(|entry| entry.start_ticks + entry.duration_ticks)
            .expect("entries");
        let frames = end / 1001;
        let keyint = grid.frames_per_segment;
        let mut encode = std::process::Command::new(testfixtures::ffmpeg());
        encode
            .args(["-hide_banner", "-loglevel", "error"])
            .args([
                "-copyts",
                "-noaccurate_seek",
                "-itsoffset",
                "0.000000",
                "-i",
            ])
            .arg(&source)
            .args(["-map", "0:v:0", "-an", "-vf"])
            .arg("trim=start=0,fps=24000/1001:start_time=0")
            .args(["-c:v", "libx265", "-preset", "ultrafast", "-x265-params"])
            .arg(format!(
                "keyint={keyint}:min-keyint={keyint}:scenecut=0:bframes=0:open-gop=0:\
                 repeat-headers=1:log-level=none"
            ))
            .args(["-frames:v", &frames.to_string(), "-tag:v", "hvc1"])
            .args([
                "-f",
                "mp4",
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof",
            ])
            .args([
                "-use_editlist",
                "0",
                "-video_track_timescale",
                "24000",
                "pipe:1",
            ]);
        let feed = testfixtures::run(&mut encode);
        let init = muxer_init(&feed);
        let identity = InitIdentity::establish(&init, Default::default()).expect("identity");
        let served = identity.served_init_for(&init).expect("served init");

        let input = source.to_string_lossy().into_owned();
        let spans: Hdr10PlusSpans = std::sync::Arc::new(move |start, duration| {
            let input = input.clone();
            Box::pin(async move {
                let reads = vod_hdr10plus::hdr10plus_span_reads(
                    &input,
                    vod_hdr10plus::Hdr10PlusCodec::Hevc,
                    VodSourceClock::ReportedOrigin(0),
                    0,
                    start,
                    duration,
                );
                let run = |args: Vec<String>| async move {
                    let output = tokio::process::Command::new(testfixtures::ffmpeg())
                        .args(args)
                        .output()
                        .await
                        .map_err(|error| error.to_string())?;
                    if output.status.success() {
                        Ok(output.stdout)
                    } else {
                        Err(String::from_utf8_lossy(&output.stderr).into_owned())
                    }
                };
                let listing = vod_hdr10plus::parse_hdr10plus_listing(&String::from_utf8_lossy(
                    &run(reads.listing).await?,
                ))?;
                vod_hdr10plus::assemble_hdr10plus_span(
                    vod_hdr10plus::Hdr10PlusCodec::Hevc,
                    &listing,
                    &run(reads.payloads).await?,
                )
            })
        });
        let report = std::sync::Arc::new(Hdr10PlusReport::default());
        let generation = Generation {
            hdr10plus: Some(Hdr10PlusCarriage {
                spans,
                grid,
                film_seconds: 12.0,
                report: std::sync::Arc::clone(&report),
            }),
            plan: plan.clone(),
            index: None,
            landing_clock: None,
            encoded_frame_ticks: Some(1001),
            encoded_audio_anchor: None,
            source_audio: None,
            encoded_video_origin: None,
            identity,
            start_entry: 0,
            policy: CutPolicy::new(2, 2, 48_000_000, 15, 24000),
            convert_dolby_vision: false,
            dv_refit: None,
            hdr10plus_copy: None,
            retain_hevc_parameter_sets: false,
        };
        let sink = MemSink::default();
        let outcome = run(&feed[..], generation, &sink, "hdr10plus-carriage").await;
        assert!(
            matches!(
                outcome,
                Outcome::Ran {
                    produced_through: Some(_)
                }
            ),
            "{outcome:?}"
        );
        use std::sync::atomic::Ordering::Relaxed;
        assert_eq!(report.carried.load(Relaxed), frames);
        assert_eq!(report.uncovered.load(Relaxed), 0);

        // The source pictures' own times, and the published frames' payloads.
        let probe = |path: &std::path::Path, entries: &str| -> serde_json::Value {
            let output = testfixtures::run(
                std::process::Command::new(testfixtures::ffprobe())
                    .args(["-v", "error", "-select_streams", "v:0"])
                    .args(["-show_entries", entries, "-of", "json"])
                    .args(if entries.starts_with("frame") {
                        vec!["-show_frames"]
                    } else {
                        vec!["-show_packets"]
                    })
                    .arg(path),
            );
            serde_json::from_slice(&output).expect("ffprobe json")
        };
        let source_probe = probe(&source, "stream=time_base:packet=pts");
        let (num, den) = source_probe["streams"][0]["time_base"]
            .as_str()
            .and_then(|base| base.split_once('/'))
            .map(|(num, den)| {
                (
                    num.parse::<i128>().expect("num"),
                    den.parse::<i128>().expect("den"),
                )
            })
            .expect("time base");
        let mut pictures: Vec<i64> = source_probe["packets"]
            .as_array()
            .expect("packets")
            .iter()
            .map(|packet| packet["pts"].as_i64().expect("pts"))
            .collect();
        pictures.sort_unstable();
        // fps: round(pts · tb · 24000/1001) to nearest, halves away from zero.
        let rounded =
            |pts: i64| (2 * i128::from(pts) * num * 24_000 + den * 1001) / (2 * den * 1001);
        let expected = |frame: i64| {
            let chosen = pictures
                .iter()
                .rev()
                .find(|pts| rounded(**pts) <= i128::from(frame))
                .unwrap_or(&pictures[0]);
            format!("{}/100000", chosen % 100_000)
        };

        let mut published = served.bytes.clone();
        for (_, bytes) in sink.taken() {
            published.extend_from_slice(&bytes);
        }
        let path = testfixtures::fixture_dir()
            .join(format!("hdr10plus-published-{}.mp4", std::process::id()));
        std::fs::write(&path, &published).expect("published copy");
        let frames_probe = probe(&path, "frame=pts:frame_side_data");
        std::fs::remove_file(&path).ok();
        let decoded = frames_probe["frames"].as_array().expect("frames");
        assert_eq!(decoded.len() as u64, frames);
        let mut resampled = 0;
        for frame in decoded {
            let index = frame["pts"].as_i64().expect("pts") / 1001;
            let side = frame["side_data_list"]
                .as_array()
                .and_then(|list| {
                    list.iter().find(|sd| {
                        sd["side_data_type"]
                            .as_str()
                            .is_some_and(|kind| kind.contains("2094-40"))
                    })
                })
                .unwrap_or_else(|| panic!("frame {index} carries no HDR10+: {frame}"));
            assert_eq!(
                side["average_maxrgb"].as_str(),
                Some(expected(index).as_str()),
                "frame {index}"
            );
            resampled += usize::from(expected(index) != expected(index - 1));
        }
        assert!(resampled > 0);
    }

    /// A sink that remembers what it was handed and can start refusing.
    #[derive(Default)]
    struct MemSink {
        writes: Mutex<Vec<(u32, Vec<u8>)>>,
        /// Refuse with this error kind once this many writes have landed.
        refuse_after: Option<(usize, std::io::ErrorKind)>,
    }

    impl MemSink {
        fn refusing(after: usize, kind: std::io::ErrorKind) -> MemSink {
            MemSink {
                writes: Mutex::new(Vec::new()),
                refuse_after: Some((after, kind)),
            }
        }

        fn taken(&self) -> Vec<(u32, Vec<u8>)> {
            self.writes.lock().expect("sink lock").clone()
        }
    }

    impl Sink for MemSink {
        async fn materialize(&self, entry: u32, bytes: Vec<u8>) -> std::io::Result<()> {
            let mut writes = self.writes.lock().expect("sink lock");
            if let Some((after, kind)) = self.refuse_after {
                if writes.len() >= after {
                    return Err(std::io::Error::from(kind));
                }
            }
            writes.push((entry, bytes));
            Ok(())
        }
    }

    /// Everything one fixture film's generations share.
    struct Film {
        index: FragmentIndex,
        plan: SegmentPlan,
        identity: InitIdentity,
        policy: CutPolicy,
        video_id: u32,
        /// The production pipe, cached — what a full-film generation reads.
        feed: Vec<u8>,
    }

    /// The video-only index pipe over a fixture — the exact command
    /// `fragindex`'s own tests run (`copy_index_pipe_args`' shape).
    fn index_pipe_bytes(kind: &str) -> Vec<u8> {
        let source = testfixtures::source(kind);
        let mut command = std::process::Command::new(testfixtures::ffmpeg());
        command
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&source)
            .args(["-map_chapters", "-1", "-map", "0:v:0?", "-an", "-sn"])
            .args(["-c:v", "copy", "-tag:v", "hvc1"])
            .args(["-bsf:v", "filter_units=remove_types=32-34"])
            .args(["-avoid_negative_ts", "make_zero"])
            .args([
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof+delay_moov",
            ])
            .args(["-use_editlist", "0", "-f", "mp4", "pipe:1"]);
        testfixtures::run(&mut command)
    }

    /// The production pipe's muxer init — `Unit::Init`, the byte string the
    /// identity check compares.
    fn muxer_init(feed: &[u8]) -> Init {
        let mut reader = FragmentReader::new();
        reader.push(feed);
        loop {
            match reader.next_unit().expect("parsing the pipe") {
                Some(Unit::Init(init)) => return init,
                Some(_) => continue,
                None => panic!("the pipe carried no init"),
            }
        }
    }

    /// A real film: index from the video-only pipe, plan from the index,
    /// identity established from the production pipe's own first generation —
    /// the whole M3 attach sequence, in miniature.
    ///
    /// Brisk policy for `copyseg`'s reason: the 12 s fixture cannot reach a
    /// mid-film entry under the shipped 6 s floor, and the property under
    /// test is the plan being followed, not the constant.
    async fn film() -> Film {
        let feed = pipe("clean-cra");
        let index = match index_stream(
            std::io::Cursor::new(index_pipe_bytes("clean-cra")),
            SourceIdentity::new(1, 1, "fingerprint"),
            None,
            DolbyVisionPass::Untouched,
        )
        .await
        {
            IndexOutcome::Built(index) => *index,
            other => panic!("the fixture must index: {other:?}"),
        };
        let policy = CutPolicy::new(3, 1, 48_000_000, 15, index.timescale);
        let plan = plurx_core::segplan::plan_copy(
            &index,
            &policy,
            &TrackDurations {
                video_ms: 12_000,
                audio_ms: 12_000,
                audio_bits_per_second: 256_000,
            },
        );
        let mut init = muxer_init(&feed);
        sanitize_stale_dolby_brand(&mut init);
        let video_id = init.video().expect("a video track").id;
        let identity =
            InitIdentity::establish(&init, index.promotion.clone()).expect("establishing identity");
        Film {
            index,
            plan,
            identity,
            policy,
            video_id,
            feed,
        }
    }

    /// The same fixture with real Profile 7 RPUs in every video sample,
    /// indexed and identified the way a converting session's rendition is.
    ///
    /// Every step is the production one: the index is built by the converting
    /// index pass, the identity is established from the converted pass's
    /// promotion inputs, and the feed is a production pipe — video and audio
    /// from one open of one file, which is the whole design.
    async fn converting_film() -> Film {
        testfixtures::require_ffmpeg();
        let feed = testfixtures::with_dolby_vision_rpus(&pipe("clean-cra"));
        let record = plurx_core::fmp4::DolbyVisionRecord::new(8, 6, false, true, true, 1)
            .expect("a describable record");
        let indexed = testfixtures::with_dolby_vision_rpus(&index_pipe_bytes("clean-cra"));
        let index = match index_stream(
            std::io::Cursor::new(indexed),
            SourceIdentity::new(1, 1, "fingerprint+p81"),
            None,
            DolbyVisionPass::Rewrite(Box::new(record)),
        )
        .await
        {
            IndexOutcome::Built(index) => *index,
            other => panic!("the converting pass must index: {other:?}"),
        };
        let policy = CutPolicy::new(3, 1, 48_000_000, 15, index.timescale);
        let plan = plurx_core::segplan::plan_copy(
            &index,
            &policy,
            &TrackDurations {
                video_ms: 12_000,
                audio_ms: 12_000,
                audio_bits_per_second: 256_000,
            },
        );
        let mut init = muxer_init(&feed);
        sanitize_stale_dolby_brand(&mut init);
        let video_id = init.video().expect("a video track").id;
        let identity =
            InitIdentity::establish(&init, index.promotion.clone()).expect("establishing identity");
        Film {
            index,
            plan,
            identity,
            policy,
            video_id,
            feed,
        }
    }

    /// Build a fitted index from the same RPU-bearing video-only pipe that
    /// `converting_film` used. An identity scene and a fitted scene straddle
    /// row one, so the two candidate clocks rewrite the first RPU with
    /// different lengths.
    async fn fitted_film() -> (
        Film,
        std::sync::Arc<plurx_core::transcode::dv_refit_serve::ServedCurveTable>,
    ) {
        use plurx_core::transcode::dv_refit::{servable, RefitCurves};
        use plurx_core::transcode::dv_refit_serve::{ServedCurveTable, SourceClock};
        let mut film = converting_film().await;
        let mut right = RefitCurves::identity();
        for piece in &mut right.luma {
            piece[0] += 90.0 / 4095.0;
        }
        let right = servable(&right).expect("second fitted scene");
        let split =
            i64::try_from(film.index.rows[1].dts - film.index.rows[0].dts).expect("scene boundary");
        let last = film.index.rows.last().expect("index rows");
        let end =
            i64::try_from(last.dts + last.duration - film.index.rows[0].dts).expect("scene end");
        let base = format!("1/{}", film.index.timescale);
        let table = std::sync::Arc::new(
            ServedCurveTable::from_servable(
                "d".repeat(64),
                [
                    (0, split, base.as_str(), None),
                    (split, end, base.as_str(), Some(&right)),
                ],
            )
            .expect("servable fitted table"),
        );

        let indexed = testfixtures::with_dolby_vision_rpus(&index_pipe_bytes("clean-cra"));
        // This regression isolates candidate-specific RPU byte matching. The
        // cached A/V fixture's AAC muxer repairs its first video duration,
        // so that fixture is not the exact source clock indexed above. Use
        // the actual video-only indexed pipe for both sides of this proof.
        film.feed = indexed.clone();
        let mut reader = FragmentReader::new();
        reader.push(&indexed);
        let Some(Unit::Init(init)) = reader.next_unit().expect("index init") else {
            panic!("index init missing");
        };
        let video = init.video().expect("index video");
        film.video_id = video.id;
        let mut muxer = init.clone();
        sanitize_stale_dolby_brand(&mut muxer);
        film.identity = InitIdentity::establish(&muxer, film.index.promotion.clone())
            .expect("video-only fitted identity");
        film.plan = plurx_core::segplan::plan_copy(
            &film.index,
            &film.policy,
            &TrackDurations {
                video_ms: 12_000,
                audio_ms: 0,
                audio_bits_per_second: 0,
            },
        );
        let mut converter = None;
        let mut row = 0;
        let mut first_cto = None;
        let mut proofs = Vec::new();
        while let Some(unit) = reader.next_unit().expect("index fragment") {
            if let Unit::Fragment(mut fragment) = unit {
                proofs.push(
                    plurx_core::segplan::refit_proof::FittedFragmentProof::observe(
                        &fragment, &init,
                    )
                    .expect("raw fitted fixture proof"),
                );
                if converter.is_none() {
                    let track = fragment.track(video.id).expect("video track");
                    first_cto = track.samples().next().map(|sample| sample.cto);
                    let clock = SourceClock {
                        track_timescale: video.timescale,
                        track_ticks: i128::from(track.base_decode_time),
                        source_pts: 0,
                        source_time_base: (1, video.timescale),
                    };
                    converter = Some(
                        crate::dvpipe::Converter::for_init(&init)
                            .and_then(|ready| {
                                ready.with_refit(std::sync::Arc::clone(&table), clock)
                            })
                            .expect("fitted index converter"),
                    );
                }
                converter
                    .as_mut()
                    .expect("converter")
                    .convert(&mut fragment)
                    .expect("fitted index fragment");
                let measured = plurx_core::segplan::IndexRow::from_fragment(&fragment, &init)
                    .expect("fitted row");
                film.index.rows[row].video_bytes = measured.video_bytes;
                row += 1;
            }
        }
        assert_eq!(row, film.index.rows.len());
        film.index.dv_refit_proofs = Some(proofs);
        film.index.dv_refit_origin = Some(plurx_core::segplan::DvRefitOrigin {
            first_dts: 0,
            first_pts: first_cto.expect("first composition offset"),
            time_base_num: 1,
            time_base_den: video.timescale,
        });
        (film, table)
    }

    /// A stripped copy carrying generated HDR10+, indexed as the index pass
    /// indexes it: two shots split at the second index row, each row's size
    /// measured after the rewrite on the origin's clock, with the raw proofs
    /// and origin a generation lands with.
    async fn generated_copy_film() -> (
        Film,
        std::sync::Arc<plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>,
    ) {
        use plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration;
        use plurx_core::transcode::dv_refit_serve::SourceClock;
        use plurx_core::transcode::hdr10plus_scan::GeneratedShot;
        testfixtures::require_ffmpeg();
        let mut film = film().await;
        let indexed = index_pipe_bytes("clean-cra");
        film.feed = indexed.clone();
        let mut reader = FragmentReader::new();
        reader.push(&indexed);
        let Some(Unit::Init(init)) = reader.next_unit().expect("index init") else {
            panic!("index init missing");
        };
        let video = init.video().expect("index video");
        film.video_id = video.id;
        let mut muxer = init.clone();
        sanitize_stale_dolby_brand(&mut muxer);
        film.identity = InitIdentity::establish(&muxer, film.index.promotion.clone())
            .expect("video-only identity");
        film.plan = plurx_core::segplan::plan_copy(
            &film.index,
            &film.policy,
            &TrackDurations {
                video_ms: 12_000,
                audio_ms: 0,
                audio_bits_per_second: 0,
            },
        );
        let split = i64::try_from(film.index.rows[1].dts - film.index.rows[0].dts).expect("split");
        let last = film.index.rows.last().expect("rows");
        let end = i64::try_from(last.dts + last.duration - film.index.rows[0].dts).expect("end")
            + 1_000_000;
        let generation = std::sync::Arc::new(Hdr10PlusGeneration::succeeded(
            1,
            1,
            1,
            "test",
            (1, video.timescale),
            vec![
                GeneratedShot {
                    first_pts: i64::MIN / 2,
                    end_pts: split,
                    payload: testfixtures::st2094_40(11),
                },
                GeneratedShot {
                    first_pts: split,
                    end_pts: end,
                    payload: testfixtures::st2094_40(22),
                },
            ],
        ));
        let mut row = 0;
        let mut first_cto = None;
        let mut proofs = Vec::new();
        let mut rewrite = None;
        while let Some(unit) = reader.next_unit().expect("index fragment") {
            if let Unit::Fragment(mut fragment) = unit {
                proofs.push(
                    plurx_core::segplan::refit_proof::FittedFragmentProof::observe(
                        &fragment, &init,
                    )
                    .expect("raw proof"),
                );
                if rewrite.is_none() {
                    let track = fragment.track(video.id).expect("video track");
                    first_cto = track.samples().next().map(|sample| sample.cto);
                    rewrite = Some(GeneratedCopyRewrite {
                        generation: std::sync::Arc::clone(&generation),
                        clock: SourceClock {
                            track_timescale: video.timescale,
                            track_ticks: i128::from(track.base_decode_time),
                            source_pts: 0,
                            source_time_base: (1, video.timescale),
                        },
                        init: init.clone(),
                    });
                }
                rewrite
                    .as_ref()
                    .expect("rewrite")
                    .apply(&mut fragment)
                    .expect("rewrite");
                film.index.rows[row].video_bytes =
                    plurx_core::segplan::IndexRow::from_fragment(&fragment, &init)
                        .expect("row")
                        .video_bytes;
                row += 1;
            }
        }
        assert_eq!(row, film.index.rows.len());
        film.index.dv_refit_proofs = Some(proofs);
        film.index.dv_refit_origin = Some(plurx_core::segplan::DvRefitOrigin {
            first_dts: 0,
            first_pts: first_cto.expect("first composition offset"),
            time_base_num: 1,
            time_base_den: video.timescale,
        });
        (film, generation)
    }

    /// Every published sample of a stripped copy carries the generated
    /// HDR10+ message of the shot its source time falls in, from the title's
    /// start and from a later entry reached by a seek.
    #[tokio::test]
    async fn a_stripped_copy_carries_each_samples_generated_hdr10plus() {
        let (film, generation) = generated_copy_film().await;
        let step = film.index.rows[1].dts - film.index.rows[0].dts;
        let later = film
            .plan
            .entries
            .iter()
            .filter(|entry| entry.kind == PlanEntryKind::Video)
            .find(|entry| entry_row(&film.index, entry).is_some_and(|row| row > 1))
            .map(|entry| entry.index)
            .expect("later video entry");
        let served = film
            .identity
            .served_init_for(&muxer_init(&film.feed))
            .expect("served init");
        for start_entry in [0, later] {
            let mut run_generation = generation_for(&film, start_entry);
            run_generation.hdr10plus_copy = Some(std::sync::Arc::clone(&generation));
            if start_entry > 0 {
                // The demuxer landed at the title's first row, before the
                // requested entry: the preroll rows are discarded.
                run_generation.landing_clock = clock(Ok(LandingTime::from_ticks(0, step)));
            }
            let sink = MemSink::default();
            let outcome = run(&film.feed[..], run_generation, &sink, "generated-copy").await;
            assert!(
                matches!(outcome, Outcome::Ran { .. }),
                "entry {start_entry}: {outcome:?}"
            );
            let taken = sink.taken();
            assert_eq!(taken.first().map(|(entry, _)| *entry), Some(start_entry));
            let mut bytes = served.bytes.clone();
            for (_, segment) in &taken {
                bytes.extend_from_slice(segment);
            }
            let mut reader = FragmentReader::new();
            reader.push(&bytes);
            let mut init = None;
            let mut seen = [0usize; 2];
            while let Some(unit) = reader.next_unit().expect("published unit") {
                match unit {
                    Unit::Init(parsed) => init = Some(parsed),
                    Unit::Fragment(fragment) => {
                        let init = init.as_ref().expect("init first");
                        let video = init.video().expect("video");
                        let Some(track) = fragment.track(video.id) else {
                            continue;
                        };
                        let mut decode = track.base_decode_time;
                        for (sample, data) in fragment.samples_with_bytes(video.id) {
                            let presentation = i128::from(decode) + i128::from(sample.cto);
                            decode += u64::from(sample.duration);
                            let payload = plurx_core::fmp4::sample_st2094_40(
                                data.expect("sample bytes"),
                                video.nal_length_size,
                            )
                            .expect("parses")
                            .expect("every sample carries HDR10+");
                            let shot = usize::from(
                                presentation >= i128::from(generation.shots[1].first_pts),
                            );
                            assert_eq!(
                                payload, generation.shots[shot].payload,
                                "entry {start_entry} at {presentation}"
                            );
                            seen[shot] += 1;
                        }
                    }
                    Unit::Trailer => {}
                }
            }
            assert!(
                seen[1] > 0,
                "entry {start_entry}: the second shot was published"
            );
            if start_entry == 0 {
                assert!(seen[0] > 0, "the first shot was published");
            }
        }
    }

    /// The nearest measured row may use a different scene and therefore a
    /// different RPU length. Matching raw bytes (or converting only that
    /// nearest row) refuses the valid landing; every clock-permitted row must
    /// be converted against its own scene before the byte comparison.
    #[tokio::test]
    async fn fitted_landing_checks_converted_bytes_for_each_clock_candidate() {
        use plurx_core::transcode::dv_refit_serve::SourceClock;
        let (mut film, table) = fitted_film().await;
        assert!(film.index.rows.len() > LANDING_WINDOW);
        let step = film.index.rows[1].dts - film.index.rows[0].dts;
        assert!(step > 3);
        let near_second = film.index.rows[1].dts - step / 3;
        // A long first row makes both starts plausible under the clock's
        // half-duration rule. Its real fitted bytes still identify row zero.
        film.index.rows[0].duration = step * 4;
        let start_entry = film
            .plan
            .entries
            .iter()
            .filter(|entry| entry.kind == PlanEntryKind::Video)
            .find(|entry| entry_row(&film.index, entry).is_some_and(|row| row > 1))
            .map(|entry| entry.index)
            .expect("later video entry");
        let mut reader = FragmentReader::new();
        reader.push(&film.feed);
        let Some(Unit::Init(init)) = reader.next_unit().expect("production init") else {
            panic!("production init missing");
        };
        let first = loop {
            match reader.next_unit().expect("production fragment") {
                Some(Unit::Fragment(fragment)) if fragment.track(film.video_id).is_some() => {
                    break fragment
                }
                Some(_) => continue,
                None => panic!("first video fragment missing"),
            }
        };
        let first_dts = first.track(film.video_id).expect("video").base_decode_time;
        let converted_size = |row| {
            let clock = SourceClock::for_index_landing(&film.index, row, first_dts)
                .expect("candidate clock");
            let mut converter = crate::dvpipe::Converter::for_init(&init)
                .and_then(|ready| ready.with_refit(std::sync::Arc::clone(&table), clock))
                .expect("candidate converter");
            let mut fragment = first.clone();
            converter
                .convert(&mut fragment)
                .expect("candidate conversion");
            fragment
                .track(film.video_id)
                .expect("video")
                .samples()
                .map(|sample| sample.size)
                .sum::<u32>()
        };
        assert_eq!(converted_size(0), film.index.rows[0].video_bytes);
        assert_ne!(
            converted_size(0),
            converted_size(1),
            "the wrong scene must change the RPU size in this regression"
        );
        let mut generation = generation(&film, start_entry);
        generation.convert_dolby_vision = true;
        generation.dv_refit = Some(table);
        generation.landing_clock = clock(Ok(LandingTime::from_ticks(near_second, step * 2)));
        let sink = MemSink::default();
        let outcome = run(&film.feed[..], generation, &sink, "fitted-candidates").await;
        assert!(matches!(outcome, Outcome::Ran { .. }), "{outcome:?}");
        assert_eq!(
            sink.taken().first().map(|(entry, _)| *entry),
            Some(start_entry)
        );
    }

    fn preroll_proof(
        coded: u8,
        cadence: u8,
    ) -> plurx_core::segplan::refit_proof::FittedFragmentProof {
        let mut bytes = [0u8; 72];
        bytes[..32].fill(coded);
        bytes[32..64].fill(cadence);
        serde_json::from_value(serde_json::json!(hex::encode(bytes))).expect("v4 proof")
    }
    fn preroll_index() -> FragmentIndex {
        let mut index = FragmentIndex::new(
            1000,
            (0..4)
                .map(|at| plurx_core::segplan::IndexRow {
                    dts: at * 100,
                    first_cto: None,
                    duration: 100,
                    bytes: 1,
                    video_bytes: 1,
                    class: plurx_core::fmp4::CutClass::CleanIdr,
                })
                .collect(),
            "a".repeat(64),
            plurx_core::segplan::SourceIdentity::new(1, 1, "fitted-v4"),
        );
        index.dv_refit_proofs = Some((1..=4).map(|code| preroll_proof(code, 7)).collect());
        index
    }
    #[test]
    fn fitted_preroll_discards_only_identified_pre_target_clock_damage() {
        let index = preroll_index();
        let full = [(2, preroll_proof(1, 7), 10_000)];
        assert_eq!(
            proved_fitted_preroll_start(&index, 0, 0, &full, false),
            Some((0, 0, 10_000, -10_000)),
            "without a preroll discard, retain leading audio-only fragments"
        );
        let raw = [
            (0, preroll_proof(1, 9), 10_000),
            (1, preroll_proof(2, 7), 10_083),
            (2, preroll_proof(3, 7), 10_183),
        ];
        assert_eq!(
            proved_fitted_preroll_start(&index, 0, 1, &raw, true),
            Some((1, 1, 10_083, -9_983))
        );
        assert!(
            proved_fitted_preroll_start(&index, 0, 0, &raw, true).is_none(),
            "cannot discard target row"
        );
        assert!(
            proved_fitted_preroll_start(&index, 0, 1, &raw, false).is_none(),
            "whole playback cannot discard"
        );
        let mut wrong_picture = raw;
        wrong_picture[0].1 = preroll_proof(9, 9);
        assert!(
            proved_fitted_preroll_start(&index, 0, 1, &wrong_picture, true).is_none(),
            "skipped pictures also require identity"
        );
    }
    #[test]
    fn fitted_preroll_keeps_every_served_row_clock_and_prefix_bound() {
        let index = preroll_index();
        let raw = [
            (0, preroll_proof(1, 9), 10_000),
            (1, preroll_proof(2, 7), 10_083),
            (2, preroll_proof(3, 9), 10_183),
        ];
        assert!(
            proved_fitted_preroll_start(&index, 0, 1, &raw, true).is_none(),
            "later served cadence cannot differ"
        );
        let target_damage = [
            (0, preroll_proof(1, 9), 10_000),
            (1, preroll_proof(2, 9), 10_083),
            (2, preroll_proof(3, 7), 10_183),
        ];
        assert!(
            proved_fitted_preroll_start(&index, 0, 1, &target_damage, true).is_none(),
            "damage intersecting target cannot be discarded"
        );
        let drift = [
            (0, preroll_proof(1, 9), 10_000),
            (1, preroll_proof(2, 7), 10_083),
            (2, preroll_proof(3, 7), 10_184),
        ];
        assert!(
            proved_fitted_preroll_start(&index, 0, 1, &drift, true).is_none(),
            "fixed translation includes every served row"
        );
        let over_bound = [
            (0, preroll_proof(1, 9), 10_000),
            (1, preroll_proof(2, 9), 10_100),
            (2, preroll_proof(3, 9), 10_200),
            (3, preroll_proof(4, 7), 10_300),
        ];
        assert!(
            proved_fitted_preroll_start(&index, 0, 3, &over_bound, true).is_none(),
            "at most two preroll fragments"
        );
    }

    /// The A/V fixture really has the AAC-induced initial video clock repair
    /// that exposed this defect. Its coded pictures still weigh the same,
    /// but a fitted generation must refuse before rewriting/publishing them.
    #[tokio::test]
    async fn fitted_copy_refuses_the_aac_muxer_clock_repair_before_publication() {
        let (film, table) = fitted_film().await;
        let warped = testfixtures::with_dolby_vision_rpus(&pipe("clean-cra"));
        let mut muxer = muxer_init(&warped);
        sanitize_stale_dolby_brand(&mut muxer);
        let identity =
            InitIdentity::establish(&muxer, film.index.promotion.clone()).expect("actual A/V init");
        let mut request = generation(&film, 0);
        request.identity = identity;
        request.convert_dolby_vision = true;
        request.dv_refit = Some(table);
        let sink = MemSink::default();
        let outcome = run(&warped[..], request, &sink, "aac-clock-repair").await;
        assert!(
            matches!(outcome, Outcome::Failed(Failure::Landing(_))),
            "{outcome:?}"
        );
        assert!(
            sink.taken().is_empty(),
            "warped cadence cannot publish even its first fitted segment"
        );
    }

    /// M7 bounds its fitted copy and its sink refuses every entry after
    /// `last`. A fragment that cannot match its proof (FFmpeg's `-t` cut)
    /// is harmless after the fragment whose push closes entry `last + 1`,
    /// and fatal when it is that fragment.
    #[tokio::test]
    async fn a_bounded_fitted_window_ends_before_its_cut_fragment() {
        let (film, table) = fitted_film().await;
        assert!(film.plan.len() >= 4, "{} plan entries", film.plan.len());
        let last = 0u32;
        let origin = film.index.rows[0].dts;
        let first_row_of = |entry: u32| {
            let start = film.plan.entry(entry).expect("plan entry").start_ticks;
            film.index
                .rows
                .iter()
                .position(|row| row.dts - origin == start)
                .expect("entry starts on an indexed row")
        };
        let bounded = |closing_row: usize| {
            // Every fragment through `closing_row`, then a contradicting
            // fragment (an earlier one again) and the real trailer.
            let cut = fragment_boundary_cut(&film.feed, closing_row + 1);
            let first_end = fragment_boundary_cut(&film.feed, 1);
            let init_end = muxer_init(&film.feed).bytes.len();
            let mut feed = film.feed[..cut].to_vec();
            feed.extend_from_slice(&film.feed[init_end..first_end]);
            box_walk(&film.feed, |name, body| {
                if name == b"mfra" {
                    feed.extend_from_slice(
                        &u32::try_from(body.len() + 8)
                            .expect("small trailer")
                            .to_be_bytes(),
                    );
                    feed.extend_from_slice(name);
                    feed.extend_from_slice(body);
                }
            });
            feed
        };
        let request = || {
            let mut request = generation(&film, 0);
            request.convert_dolby_vision = true;
            request.dv_refit = Some(std::sync::Arc::clone(&table));
            request
        };
        let window = (last + 1) as usize;

        let ended = bounded(first_row_of(last + 2));
        let sink = MemSink::refusing(window, std::io::ErrorKind::NotFound);
        let outcome = run(&ended[..], request(), &sink, "bounded-fitted").await;
        assert!(
            matches!(outcome, Outcome::Ran { produced_through: Some(through) } if through == last),
            "{outcome:?}"
        );
        assert_eq!(sink.taken().len(), window);

        let closing_cut = bounded(first_row_of(last + 2) - 1);
        let sink = MemSink::refusing(window, std::io::ErrorKind::NotFound);
        let outcome = run(&closing_cut[..], request(), &sink, "bounded-fitted-cut").await;
        assert!(
            matches!(outcome, Outcome::Failed(Failure::Landing(_))),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn fitted_copy_rejects_a_complete_trailer_that_omits_a_later_indexed_row() {
        let (film, table) = fitted_film().await;
        assert!(film.index.rows.len() > LANDING_WINDOW);
        let cutoff = fragment_boundary_cut(&film.feed, film.index.rows.len() - 1);
        let mut omitted = film.feed[..cutoff].to_vec();
        box_walk(&film.feed, |name, body| {
            if name == b"mfra" {
                omitted.extend_from_slice(
                    &u32::try_from(body.len() + 8)
                        .expect("small trailer")
                        .to_be_bytes(),
                );
                omitted.extend_from_slice(name);
                omitted.extend_from_slice(body);
            }
        });
        let mut request = generation(&film, 0);
        request.convert_dolby_vision = true;
        request.dv_refit = Some(table);
        let sink = MemSink::default();
        let outcome = run(&omitted[..], request, &sink, "missing-fitted-row").await;
        assert!(
            matches!(outcome, Outcome::Failed(Failure::Landing(ref reason)) if reason.contains("every indexed row")),
            "{outcome:?}"
        );
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|at| at == needle)
    }

    /// A converting generation converts, and what it materializes is the
    /// converted stream.
    ///
    /// Two halves, and both are load-bearing. The first is that no Profile 7
    /// RPU reaches the client: the media is what the playlist says it is,
    /// checked against the fixture's own bytes rather than against a tally the
    /// conversion keeps about itself. The second is that a generation which
    /// did *not* convert cannot land at all — the index it lands against was
    /// built from converted fragments, and an 8.1 RPU is smaller than the
    /// Profile 7 one it replaces, so every `video_bytes` disagrees. That is
    /// the property that makes the two streams uncombinable by construction,
    /// which is what stops a converting session ever being served unconverted
    /// bytes under a Dolby Vision label.
    #[tokio::test]
    async fn a_converting_generation_serves_the_converted_stream() {
        let film = converting_film().await;
        let rpu = testfixtures::p7_rpu();
        assert!(
            contains(&film.feed, &rpu),
            "the feed carries the Profile 7 RPUs the conversion is for"
        );

        let sink = MemSink::default();
        let mut converting = generation(&film, 0);
        converting.convert_dolby_vision = true;
        let outcome = run(&film.feed[..], converting, &sink, "test").await;
        let Outcome::Ran { produced_through } = outcome else {
            panic!("the converting generation did not run: {outcome:?}");
        };
        assert_eq!(produced_through, Some(film.plan.len() as u32 - 1));

        let writes = sink.taken();
        assert_eq!(writes.len(), film.plan.len());
        for (entry, bytes) in &writes {
            assert!(
                !contains(mdat_payload(bytes), &rpu),
                "entry {entry} carried an unrewritten Profile 7 RPU"
            );
        }

        // And the same generation with the conversion off cannot land.
        let off = MemSink::default();
        let refused = run(&film.feed[..], generation(&film, 0), &off, "off").await;
        assert!(
            matches!(refused, Outcome::Failed(_)),
            "an unconverted generation must not land on a converted index, \
             got {refused:?}"
        );
        assert!(off.taken().is_empty());
    }

    /// A refusal after the landing fails the generation rather than
    /// publishing what it could not rewrite.
    ///
    /// This is the last guard, and it is the only one. Once `engage()` has
    /// run, `push_to_segmenter` compares nothing against the index — the
    /// landing matcher reads only what was buffered before it resolved — so a
    /// conversion that refuses on fragment 200 (an unreadable RPU, a Profile 8
    /// one spliced in from another source, a `trun` shape the rewrite cannot
    /// correct) would otherwise pass that fragment through with its Profile 7
    /// RPUs intact, into a segment served under a playlist advertising
    /// `dvh1.08.06`. A decoder that said it takes 8 and not 7 would be handed
    /// 7 partway through the film, with nothing anywhere reporting a problem.
    #[tokio::test]
    async fn a_refusal_after_the_landing_fails_the_generation() {
        let film = converting_film().await;
        // Past the landing window, so the generation is producing by the time
        // the bad fragment arrives — which is the whole point of the test.
        let broken_at = LANDING_WINDOW + 1;
        assert!(
            film.index.rows.len() > broken_at,
            "the fixture must have a fragment past the landing window"
        );
        let feed = testfixtures::with_one_unconvertible_rpu(&film.feed, broken_at);

        let sink = MemSink::default();
        let mut converting = generation(&film, 0);
        converting.convert_dolby_vision = true;
        let outcome = run(&feed[..], converting, &sink, "test").await;
        let Outcome::Failed(Failure::Stream(reason)) = outcome else {
            panic!("an unconvertible RPU must fail the generation, got {outcome:?}");
        };
        assert!(reason.contains("cannot be converted"), "{reason}");

        // Whatever it published before the refusal is entries the plan
        // promised, produced from fragments that did convert. What must not
        // exist is a segment built from the fragment that did not — so the
        // run has to have stopped, not skipped.
        let writes = sink.taken();
        assert!(
            writes.len() < film.plan.len(),
            "a refused generation must not have finished the plan"
        );

        // The same feed with the conversion off is the control: it fails for a
        // different reason (it cannot land on a converted index at all), which
        // is what makes the assertion above about the refusal and not about
        // the corruption.
        let off = MemSink::default();
        let refused = run(&feed[..], generation(&film, 0), &off, "off").await;
        assert!(matches!(refused, Outcome::Failed(_)), "{refused:?}");
    }

    /// An init the conversion cannot describe fails before a single segment.
    ///
    /// Refusing here rather than at the first fragment is the difference
    /// between a failed generation and a published segment: the rendition's
    /// playlist already names every entry, so anything materialized under one
    /// of those indexes is a permanent cache hit that admission can make
    /// durable.
    #[tokio::test]
    async fn an_init_the_conversion_cannot_describe_fails_before_any_segment() {
        let film = converting_film().await;
        // `hvcC` spells the NAL length width as `lengthSizeMinusOne`, so 2
        // means a three-byte prefix — a value the field can hold and no
        // container carries. A converter that accepted it would read a byte of
        // picture as the top of a NAL length.
        let feed = with_hvcc_length_size(&film.feed, 3);
        let mut init = muxer_init(&feed);
        sanitize_stale_dolby_brand(&mut init);
        let identity = InitIdentity::establish(&init, film.index.promotion.clone())
            .expect("establishing identity");

        let sink = MemSink::default();
        let outcome = run(
            &feed[..],
            Generation {
                convert_dolby_vision: true,
                identity,
                ..generation(&film, 0)
            },
            &sink,
            "test",
        )
        .await;
        let Outcome::Failed(Failure::Stream(reason)) = outcome else {
            panic!("an undescribable init must fail the generation, got {outcome:?}");
        };
        assert!(reason.contains("cannot be converted"), "{reason}");
        assert!(
            sink.taken().is_empty(),
            "the refusal must land before any segment is materialized"
        );
    }

    /// Rewrite the `hvcC`'s `lengthSizeMinusOne` in a stream's init.
    ///
    /// A one-byte edit in a fixed-width field, so nothing resizes and every
    /// offset in the stream stays where it was.
    fn with_hvcc_length_size(stream: &[u8], width: u8) -> Vec<u8> {
        let mut out = stream.to_vec();
        let at = out
            .windows(4)
            .position(|window| window == b"hvcC")
            .expect("an hvcC box");
        // The field is the 22nd byte of the record, low two bits.
        let field = at + 4 + 21;
        out[field] = (out[field] & 0xfc) | (width - 1);
        out
    }

    fn generation_for(film: &Film, start_entry: u32) -> Generation {
        generation(film, start_entry)
    }

    fn generation(film: &Film, start_entry: u32) -> Generation {
        Generation {
            hdr10plus: None,
            convert_dolby_vision: false,
            dv_refit: None,
            hdr10plus_copy: None,
            retain_hevc_parameter_sets: false,
            plan: film.plan.clone(),
            index: Some(film.index.clone()),
            landing_clock: None,
            encoded_audio_anchor: None,
            source_audio: None,
            encoded_frame_ticks: None,
            encoded_video_origin: None,
            identity: film.identity.clone(),
            start_entry,
            policy: film.policy,
        }
    }

    /// Walk one level of MP4 boxes.
    fn box_walk<'a>(region: &'a [u8], mut visit: impl FnMut(&[u8; 4], &'a [u8])) {
        let mut at = 0usize;
        while at + 8 <= region.len() {
            let size =
                u32::from_be_bytes(region[at..at + 4].try_into().expect("a box size")) as usize;
            if size < 8 || at + size > region.len() {
                break;
            }
            let name: [u8; 4] = region[at + 4..at + 8].try_into().expect("a box name");
            visit(&name, &region[at + 8..at + size]);
            at += size;
        }
    }

    /// A materialized segment's `mdat` payload. The merger copies each
    /// track's samples contiguously, video first, so the film's video bytes
    /// are the payload's prefix.
    fn mdat_payload(segment: &[u8]) -> &[u8] {
        let mut found = None;
        box_walk(segment, |name, body| {
            if name == b"mdat" && found.is_none() {
                found = Some(body);
            }
        });
        found.expect("a materialized segment carries an mdat")
    }

    /// The video `tfdt` a materialized segment actually carries, read off the
    /// bytes rather than off what the segmenter believed.
    fn video_tfdt(segment: &[u8], video_id: u32) -> u64 {
        let mut moofs = Vec::new();
        box_walk(segment, |name, body| {
            if name == b"moof" {
                moofs.push(body);
            }
        });
        let moof = moofs.first().expect("a segment carries a moof");
        let mut trafs = Vec::new();
        box_walk(moof, |name, body| {
            if name == b"traf" {
                trafs.push(body);
            }
        });
        for traf in trafs {
            let mut id = None;
            let mut tfdt = None;
            box_walk(traf, |name, body| match name {
                b"tfhd" if body.len() >= 8 => {
                    id = Some(u32::from_be_bytes(
                        body[4..8].try_into().expect("a track id"),
                    ));
                }
                b"tfdt" if body.len() >= 12 => {
                    tfdt = Some(if body[0] == 1 {
                        u64::from_be_bytes(body[4..12].try_into().expect("a v1 tfdt"))
                    } else {
                        u64::from(u32::from_be_bytes(
                            body[4..8].try_into().expect("a v0 tfdt"),
                        ))
                    });
                }
                _ => {}
            });
            if id == Some(video_id) {
                return tfdt.expect("the video traf carries a tfdt");
            }
        }
        panic!("no video traf in the segment");
    }

    /// The byte offset of the end of the pipe's `fragments`-th fragment —
    /// a cut there is exactly what a SIGKILL between two flushes leaves:
    /// a drained pipe, on a boundary, with no trailer. Verbatim contiguity
    /// (init, then moof+mdat pairs, nothing between) is asserted as we walk,
    /// so the cut cannot silently land inside some box this walk skipped.
    fn fragment_boundary_cut(feed: &[u8], fragments: usize) -> usize {
        let mut reader = FragmentReader::new();
        reader.push(feed);
        let mut cut = 0usize;
        let mut seen = 0usize;
        while let Some(unit) = reader.next_unit().expect("parsing the pipe") {
            match unit {
                Unit::Init(init) => {
                    assert_eq!(&feed[..init.bytes.len()], &init.bytes[..]);
                    cut += init.bytes.len();
                }
                Unit::Fragment(fragment) => {
                    assert_eq!(&feed[cut..cut + fragment.len()], &fragment.bytes[..]);
                    cut += fragment.len();
                    seen += 1;
                    if seen == fragments {
                        return cut;
                    }
                }
                Unit::Trailer => {}
            }
        }
        panic!("the pipe carried only {seen} fragments");
    }

    /// The film's video payload of one plan entry, in bytes — summed
    /// `video_bytes` of the index rows the entry covers. This is the quantity
    /// that must come out identical from every generation, because video
    /// samples are copied.
    fn video_payload_len(film: &Film, entry: u32) -> usize {
        let mut row = 0usize;
        for earlier in &film.plan.entries[..entry as usize] {
            row += earlier.fragments as usize;
        }
        let count = film.plan.entries[entry as usize].fragments as usize;
        film.index.rows[row..row + count]
            .iter()
            .map(|row| row.video_bytes as usize)
            .sum()
    }

    /// The whole point, end to end: a generation started at entry 0
    /// materializes every entry the plan promised, in order, each exactly
    /// once, and says how far it got.
    #[tokio::test]
    async fn a_full_film_generation_materializes_every_plan_entry_in_order() {
        let film = film().await;
        assert!(
            film.plan.len() >= 4,
            "the fixture must plan several entries under the brisk policy, \
             got {}",
            film.plan.len()
        );
        let sink = MemSink::default();
        let outcome = run(&film.feed[..], generation(&film, 0), &sink, "test").await;
        let Outcome::Ran { produced_through } = outcome else {
            panic!("the generation did not run: {outcome:?}");
        };
        let writes = sink.taken();
        assert_eq!(writes.len(), film.plan.len(), "an entry per plan entry");
        for (offset, (entry, bytes)) in writes.iter().enumerate() {
            assert_eq!(*entry as usize, offset, "entries must arrive in order");
            assert!(!bytes.is_empty());
        }
        assert_eq!(produced_through, Some(film.plan.len() as u32 - 1));
    }

    /// The rendition serves whichever generation's bytes happen to be on
    /// disk, so a re-run of the same generation must produce the same bytes.
    #[tokio::test]
    async fn rerunning_a_generation_materializes_identical_bytes() {
        let film = film().await;
        let first = MemSink::default();
        let second = MemSink::default();
        let one = run(&film.feed[..], generation(&film, 0), &first, "test").await;
        let two = run(&film.feed[..], generation(&film, 0), &second, "test").await;
        assert!(matches!(one, Outcome::Ran { .. }), "{one:?}");
        assert!(matches!(two, Outcome::Ran { .. }), "{two:?}");
        let first = first.taken();
        let second = second.taken();
        assert_eq!(first.len(), second.len());
        assert_eq!(
            first[0], second[0],
            "entry 0's bytes must not depend on which run produced them"
        );
        assert_eq!(first, second, "every entry, not only the first");
    }

    /// Plan §2.2's identity check, at the runner: a pipe whose muxer init is
    /// not the rendition's is refused before a single sink write.
    #[tokio::test]
    async fn a_drifted_muxer_init_is_refused_before_a_single_sink_write() {
        let film = film().await;
        // A different fixture's pipe: a stand-in for a changed video
        // pipeline under a rendition whose playlist a client already holds.
        let drifted = pipe("closed-gop");
        let sink = MemSink::default();
        let outcome = run(&drifted[..], generation(&film, 0), &sink, "test").await;
        assert!(
            matches!(outcome, Outcome::Failed(Failure::InitDrift(_))),
            "a drifted init must fail typed, got {outcome:?}"
        );
        assert!(
            sink.taken().is_empty(),
            "a refused generation must not have written anything"
        );
    }

    /// The core noncontiguous-correctness assertion: a real repositioned
    /// producer — `copy_pipe_args` with a start offset, a live ffmpeg —
    /// lands, discards forward to its entry's boundary, and its first
    /// materialized index is exactly `start_entry`, carrying the same film
    /// video bytes the full-film run put under that index and starting at
    /// the film time the plan named.
    ///
    /// Whole-segment byte identity across generations is not a property this
    /// path has: the audio branch is re-encoded from the seek point, so its
    /// bytes differ by construction, and each generation's timeline is
    /// anchored at its own first boundary. What is invariant — and what a
    /// player needs — is the entry's video payload and its planned index and
    /// start.
    #[tokio::test]
    async fn a_mid_film_generation_lands_on_its_entry_and_matches_the_full_run() {
        let film = film().await;
        // The reference: the same entries from a full-film generation.
        let full = MemSink::default();
        let outcome = run(&film.feed[..], generation(&film, 0), &full, "full").await;
        assert!(matches!(outcome, Outcome::Ran { .. }), "{outcome:?}");
        let full = full.taken();

        let start_entry = 2u32;
        let entry = film.plan.entry(start_entry).expect("a mid-film entry");
        assert_eq!(entry.kind, PlanEntryKind::Video);
        let target_row = film
            .index
            .rows
            .iter()
            .position(|row| row.dts == entry.start_ticks)
            .expect("the entry begins at an index row");
        assert!(
            target_row >= 1,
            "the entry must have a fragment in front of it for the seek to \
             land on"
        );
        // Seek strictly between the previous fragment boundary and the
        // entry's: `-noaccurate_seek` then lands on the RAP *before* the
        // entry, so the landing has a real discard to count.
        let mid_ticks = (film.index.rows[target_row - 1].dts + entry.start_ticks) / 2;
        let start_seconds = mid_ticks as f64 / f64::from(film.index.timescale);

        let src = testfixtures::source("clean-cra");
        let file = MediaFile {
            downloaded_subtitles: Vec::new(),
            id: 1,
            item_id: 1,
            path: src.clone(),
            size: 1,
            mtime: 1,
            duration_ms: Some(12_000),
            container: Some("mkv".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: None,
            field_order: None,
            video_profile: Some("Main".into()),
            width: Some(640),
            height: Some(360),
            bit_depth: Some(8),
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            bitrate: Some(1_000_000),
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        };
        let args = copy_pipe_args(&file, start_seconds, None, true, Pacing::unpaced(), false);
        let mut child = tokio::process::Command::new(testfixtures::ffmpeg())
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawning ffmpeg");
        let stdout = child.stdout.take().expect("stdout pipe");

        let sink = MemSink::default();
        let outcome = run(stdout, generation(&film, start_entry), &sink, "mid").await;
        let _ = child.wait().await;

        let Outcome::Ran { produced_through } = outcome else {
            panic!("the repositioned generation did not run: {outcome:?}");
        };
        let writes = sink.taken();
        assert!(!writes.is_empty(), "it must have materialized something");
        assert_eq!(
            writes[0].0, start_entry,
            "the discards must land the generation exactly on its entry"
        );
        for (offset, (entry, _)) in writes.iter().enumerate() {
            assert_eq!(*entry, start_entry + offset as u32);
        }
        assert_eq!(
            produced_through,
            Some(film.plan.len() as u32 - 1),
            "a mid-film generation runs to the end of the plan"
        );

        // The media-time contract: the segment begins at the film time the
        // plan named for it, whatever timestamps ffmpeg handed us.
        assert_eq!(
            video_tfdt(&writes[0].1, film.video_id),
            entry.start_ticks,
            "the entry must begin at the plan's own film time"
        );

        // And it carries the same film: the entry's video payload —
        // copied samples, the invariant quantity — is byte-identical to
        // what the full-film run put under the same index.
        let payload = video_payload_len(&film, start_entry);
        assert!(payload > 0);
        let of_full = mdat_payload(&full[start_entry as usize].1);
        let of_mid = mdat_payload(&writes[0].1);
        assert!(of_full.len() >= payload && of_mid.len() >= payload);
        assert_eq!(
            of_mid[..payload],
            of_full[..payload],
            "entry {start_entry}'s video bytes differ between generations"
        );
    }

    /// A killed producer: the pipe stops mid-fragment. What reached the sink
    /// is exactly the entries that completed — no tail, no claim of the rest
    /// of the film — and the generation still Ran.
    #[tokio::test]
    async fn a_truncated_pipe_materializes_what_completed_and_no_more() {
        let film = film().await;
        let cut = film.feed.len() * 2 / 3;
        let sink = MemSink::default();
        let outcome = run(&film.feed[..cut], generation(&film, 0), &sink, "test").await;
        let Outcome::Ran { produced_through } = outcome else {
            panic!("a killed pipe still Ran: {outcome:?}");
        };
        let writes = sink.taken();
        assert!(!writes.is_empty(), "two thirds of the film cut something");
        assert!(
            writes.len() < film.plan.len(),
            "a killed pipe must not claim the whole plan"
        );
        for (offset, (entry, _)) in writes.iter().enumerate() {
            assert_eq!(*entry as usize, offset);
        }
        assert_eq!(produced_through, Some(writes.len() as u32 - 1));
    }

    /// The kill that copyseg's rule would mistake for a clean end: ffmpeg
    /// flushes the pipe per fragment, so a SIGKILL routinely leaves the pipe
    /// drained exactly on a fragment boundary, mid-entry, with no trailer.
    /// The pending rump of the half-read entry must NOT reach the sink —
    /// published under its real index it would be a permanent cache hit
    /// carrying a fraction of its media — and the generation still Ran,
    /// ending at the last complete entry.
    #[tokio::test]
    async fn a_kill_on_a_fragment_boundary_publishes_no_partial_entry() {
        let film = film().await;
        // Four fragments in: entry 0 (fragment 0) and entry 1 (fragments
        // 1-2) are complete, and fragment 3 — half of entry 2 — is pending.
        let cut = fragment_boundary_cut(&film.feed, 4);
        assert!(cut < film.feed.len());
        let sink = MemSink::default();
        let outcome = run(&film.feed[..cut], generation(&film, 0), &sink, "test").await;
        let Outcome::Ran { produced_through } = outcome else {
            panic!("a killed pipe still Ran: {outcome:?}");
        };
        let indexes: Vec<u32> = sink.taken().iter().map(|(entry, _)| *entry).collect();
        assert_eq!(
            indexes,
            vec![0, 1],
            "only the entries whose media fully arrived may materialize; a \
             drained pipe with no trailer is a killed pipe, not a finished \
             film"
        );
        assert_eq!(produced_through, Some(1));
    }

    #[tokio::test]
    async fn completed_output_notification_requires_real_trailer_and_successful_tail_writes() {
        use std::sync::atomic::{AtomicU32, Ordering};
        #[derive(Default)]
        struct ObservedSink {
            inner: MemSink,
            completed: AtomicU32,
        }
        impl Sink for ObservedSink {
            async fn materialize(&self, entry: u32, bytes: Vec<u8>) -> std::io::Result<()> {
                self.inner.materialize(entry, bytes).await
            }
            async fn completed_output(&self) {
                self.completed.fetch_add(1, Ordering::Relaxed);
            }
        }
        let film = film().await;
        let full = ObservedSink::default();
        assert!(matches!(
            run(
                &film.feed[..],
                generation(&film, 0),
                &full,
                "measurement-full"
            )
            .await,
            Outcome::Ran { .. }
        ));
        assert_eq!(full.completed.load(Ordering::Relaxed), 1);
        let truncated = ObservedSink::default();
        let cut = fragment_boundary_cut(&film.feed, 4);
        assert!(matches!(
            run(
                &film.feed[..cut],
                generation(&film, 0),
                &truncated,
                "measurement-cut"
            )
            .await,
            Outcome::Ran { .. }
        ));
        assert_eq!(truncated.completed.load(Ordering::Relaxed), 0);
        let refused = ObservedSink {
            inner: MemSink::refusing(1, std::io::ErrorKind::Other),
            completed: AtomicU32::new(0),
        };
        assert!(matches!(
            run(
                &film.feed[..],
                generation(&film, 0),
                &refused,
                "measurement-refused"
            )
            .await,
            Outcome::Failed(_)
        ));
        assert_eq!(refused.completed.load(Ordering::Relaxed), 0);
    }

    /// The production pipe with its audio outrunning the plan: the fixture's
    /// 12 s of film against 12.3 s of tone, under a plan whose probe said the
    /// tracks are equal — the shape of a tail the plan skipped. The plan
    /// names no tail entry, while `Segmenter::finish` splits at the exact
    /// video boundary and hands the trailing audio back as its own chunk —
    /// one index past the plan. (The tone runs 0.3 s over rather than the
    /// threshold's 50 ms because `-avoid_negative_ts make_zero` stretches
    /// the video timeline by the audio priming delay, and a sliver under one
    /// AAC frame past the stretched video end never leaves the last chunk.)
    fn audiotail_pipe() -> Vec<u8> {
        let source = testfixtures::source("clean-cra");
        let mut command = std::process::Command::new(testfixtures::ffmpeg());
        command
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&source)
            .args(["-f", "lavfi", "-t", "12.3"])
            .args(["-i", "sine=frequency=440:sample_rate=48000"])
            .args(["-map", "0:v:0", "-map", "1:a:0", "-sn"])
            .args(["-c:v", "copy", "-tag:v", "hvc1"])
            .args(["-bsf:v", "filter_units=remove_types=32-34"])
            .args(["-c:a", "aac", "-b:a", "256k"])
            .args(["-avoid_negative_ts", "make_zero"])
            .args([
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof+delay_moov",
            ])
            .args(["-use_editlist", "0", "-f", "mp4", "pipe:1"]);
        testfixtures::run(&mut command)
    }

    /// The end-of-film twin of the kill test: a source whose audio outruns
    /// the plan's last entry makes `finish` emit one chunk at an index the
    /// playlist never names. Nothing can ever fetch it, so it is dropped
    /// with a warning — not handed to a sink that would refuse it as
    /// out-of-plan and poison the rendition at the end of every complete
    /// watch of an affected title.
    #[tokio::test]
    async fn an_unplanned_rump_one_past_the_plan_is_dropped_not_a_failure() {
        let film = film().await;
        let feed = audiotail_pipe();
        // The sliver-bearing pipe is its own first generation: same video
        // branch (so the film's index and plan still describe it), its own
        // muxer init to establish against.
        let mut init = muxer_init(&feed);
        sanitize_stale_dolby_brand(&mut init);
        let identity = InitIdentity::establish(&init, film.index.promotion.clone())
            .expect("establishing identity");
        let generation = Generation {
            hdr10plus: None,
            convert_dolby_vision: false,
            dv_refit: None,
            hdr10plus_copy: None,
            retain_hevc_parameter_sets: false,
            plan: film.plan.clone(),
            index: Some(film.index.clone()),
            landing_clock: None,
            encoded_audio_anchor: None,
            source_audio: None,
            encoded_frame_ticks: None,
            encoded_video_origin: None,
            identity,
            start_entry: 0,
            policy: film.policy,
        };
        let planned = film.plan.len() as u32;
        let sink = MemSink::default();
        let outcome = run(&feed[..], generation, &sink, "test").await;
        let Outcome::Ran { produced_through } = outcome else {
            panic!("an unplanned rump must not fail the generation: {outcome:?}");
        };
        let writes = sink.taken();
        assert_eq!(
            writes.len(),
            planned as usize,
            "every planned entry and nothing else"
        );
        assert!(
            writes.iter().all(|(entry, _)| *entry < planned),
            "the sink must never see an index the plan does not name"
        );
        assert_eq!(produced_through, Some(planned - 1));
    }

    /// A sink whose directory went away is a session ending, not a fault:
    /// stop quietly, report what was produced.
    #[tokio::test]
    async fn a_sink_that_vanished_ends_the_generation_quietly() {
        let film = film().await;
        let sink = MemSink::refusing(1, std::io::ErrorKind::NotFound);
        let outcome = run(&film.feed[..], generation(&film, 0), &sink, "test").await;
        assert!(
            matches!(
                outcome,
                Outcome::Ran {
                    produced_through: Some(0)
                }
            ),
            "a vanished sink ends the session with what landed: {outcome:?}"
        );
        assert_eq!(sink.taken().len(), 1);
    }

    /// Any other sink refusal is a typed failure the serving layer reports.
    #[tokio::test]
    async fn a_sink_refusal_other_than_absence_fails_typed() {
        let film = film().await;
        let sink = MemSink::refusing(1, std::io::ErrorKind::PermissionDenied);
        let outcome = run(&film.feed[..], generation(&film, 0), &sink, "test").await;
        let Outcome::Failed(Failure::Sink(error)) = outcome else {
            panic!("a refused write must fail typed: {outcome:?}");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    }

    /// The ffmpeg-upgrade case, at the runner: an index that no longer
    /// describes the pipe's fragments misses rather than misaligns, and the
    /// generation fails typed before anything is written.
    #[tokio::test]
    async fn an_index_that_no_longer_describes_the_pipe_fails_the_landing() {
        let mut film = film().await;
        for row in &mut film.index.rows {
            row.video_bytes = row.video_bytes.wrapping_add(1);
        }
        let sink = MemSink::default();
        let outcome = run(&film.feed[..], generation(&film, 0), &sink, "test").await;
        assert!(
            matches!(outcome, Outcome::Failed(Failure::Landing(_))),
            "a stale index must be a typed landing failure, got {outcome:?}"
        );
        assert!(sink.taken().is_empty());
    }

    /// A good prefix does not attest the rest of a candidate index. A late
    /// mismatch must leave the already published prefix usable but keep the
    /// contradicted segment out of the sink.
    #[tokio::test]
    async fn a_late_index_mismatch_stops_before_publishing_its_segment() {
        let mut film = film().await;
        assert!(film.index.rows.len() > LANDING_WINDOW + 1);
        let row = film.index.rows.last_mut().expect("fixture rows");
        row.video_bytes = row.video_bytes.wrapping_add(1);
        let sink = MemSink::default();
        let outcome = run(&film.feed[..], generation(&film, 0), &sink, "late-mismatch").await;
        assert!(
            matches!(outcome, Outcome::Failed(Failure::Landing(_))),
            "{outcome:?}"
        );
        let writes = sink.taken();
        assert!(
            !writes.is_empty(),
            "a verified prefix must have been published"
        );
        assert!(
            writes.len() < film.plan.len(),
            "the contradicted tail must stay unpublished"
        );
    }

    /// The fixture film behind four extra index rows whose first three
    /// weigh what the film's opening three fragments weigh, and the first
    /// video entry past them.
    ///
    /// A generation fed the film from its top lands at index row 4, but its
    /// first three fragments match rows 0..3 just as well: three fragments
    /// cannot tell the two apart, and the fourth — which the extra rows make
    /// different — can. Both sit at or before the target row.
    async fn film_with_an_early_repeat() -> (Film, u32) {
        let mut film = film().await;
        let real = film.index.rows.clone();
        assert!(real.len() >= 4, "the fixture needs four fragments");
        let step = real[0].duration;
        let base = real[0].dts;
        let mut rows: Vec<plurx_core::segplan::IndexRow> = (0..4u64)
            .map(|offset| plurx_core::segplan::IndexRow {
                dts: base + offset * step,
                duration: step,
                ..real[(offset % 3) as usize].clone()
            })
            .collect();
        rows[3].video_bytes = real[3].video_bytes.wrapping_add(1);
        rows.extend(real.iter().map(|row| plurx_core::segplan::IndexRow {
            dts: row.dts + 4 * step,
            ..row.clone()
        }));
        film.index.rows = rows;
        film.plan = plurx_core::segplan::plan_copy(
            &film.index,
            &film.policy,
            &TrackDurations {
                video_ms: 12_000,
                audio_ms: 12_000,
                audio_bits_per_second: 256_000,
            },
        );
        let start_entry = film
            .plan
            .entries
            .iter()
            .filter(|entry| entry.kind == PlanEntryKind::Video)
            .find(|entry| entry_row(&film.index, entry).is_some_and(|row| row >= 4))
            .map(|entry| entry.index)
            .expect("the shifted plan has a video entry inside the real film");
        (film, start_entry)
    }

    /// Lab F1 (2026-10-11): a frontier generation failed "landing
    /// undetermined" because three byte counts elsewhere in the index matched
    /// its first three fragments. The producer now reads on while the landing
    /// is ambiguous, and the true landing is the one that keeps matching.
    #[tokio::test]
    async fn an_ambiguous_landing_reads_further_and_lands_on_its_entry() {
        let (film, start_entry) = film_with_an_early_repeat().await;
        let sink = MemSink::default();
        let outcome = run(&film.feed[..], generation(&film, start_entry), &sink, "f1").await;
        assert!(
            matches!(outcome, Outcome::Ran { .. }),
            "an early byte-count repeat must not fail the landing: {outcome:?}"
        );
        let writes = sink.taken();
        assert_eq!(
            writes.first().map(|(entry, _)| *entry),
            Some(start_entry),
            "the landing at row 4 must discard forward to entry {start_entry}"
        );
    }

    /// The first video entry whose row is further from row 0 than a landing
    /// window, so a generation fed from the top of the film lands more
    /// fragments before its target than the buffer that decided the landing.
    fn an_entry_past_the_landing_window(film: &Film) -> u32 {
        film.plan
            .entries
            .iter()
            .filter(|entry| entry.kind == PlanEntryKind::Video)
            .find(|entry| entry_row(&film.index, entry).is_some_and(|row| row > LANDING_WINDOW))
            .map(|entry| entry.index)
            .expect("the fixture needs a video entry past the landing window")
    }

    /// Review of F1 (2026-10-11): `engage` dropped only the discards its
    /// three-fragment buffer held. A landing further back than that threw the
    /// rest of the count away and published the fragments in front of the
    /// target under the target's index — the wrong film, silently.
    #[tokio::test]
    async fn a_landing_further_back_than_its_buffer_discards_all_the_way_to_its_entry() {
        let film = film().await;
        let full = MemSink::default();
        let outcome = run(&film.feed[..], generation(&film, 0), &full, "full").await;
        assert!(matches!(outcome, Outcome::Ran { .. }), "{outcome:?}");
        let full = full.taken();

        let start_entry = an_entry_past_the_landing_window(&film);
        let sink = MemSink::default();
        let outcome = run(&film.feed[..], generation(&film, start_entry), &sink, "far").await;
        assert!(matches!(outcome, Outcome::Ran { .. }), "{outcome:?}");
        let writes = sink.taken();
        assert_eq!(writes.first().map(|(entry, _)| *entry), Some(start_entry));
        let payload = video_payload_len(&film, start_entry);
        assert!(payload > 0);
        let of_full = mdat_payload(&full[start_entry as usize].1);
        let of_far = mdat_payload(&writes[0].1);
        assert!(of_full.len() >= payload && of_far.len() >= payload);
        assert_eq!(
            of_far[..payload],
            of_full[..payload],
            "entry {start_entry} must carry its own video, not the fragments in front of it"
        );
    }

    /// A landing that the next fragments contradict is a coincidence, not a
    /// landing: rows 0..3 still weigh what the generation emits, row 3 no
    /// longer does. This is also the shape of a true landing past the target
    /// with a three-fragment coincidence before it.
    #[tokio::test]
    async fn a_landing_its_later_fragments_contradict_fails_typed() {
        let mut film = film().await;
        let start_entry = an_entry_past_the_landing_window(&film);
        let row = &mut film.index.rows[LANDING_WINDOW];
        row.video_bytes = row.video_bytes.wrapping_add(1);
        let sink = MemSink::default();
        let outcome = run(
            &film.feed[..],
            generation(&film, start_entry),
            &sink,
            "liar",
        )
        .await;
        let Outcome::Failed(Failure::Landing(why)) = &outcome else {
            panic!("a contradicted landing must fail typed: {outcome:?}");
        };
        assert!(why.contains("did not hold"), "{why}");
        assert!(
            sink.taken().is_empty(),
            "nothing of the wrong film is published"
        );
    }

    /// Reading further is bounded by one segment's byte ceiling; past it a
    /// landing that is still ambiguous stays the typed refusal it always was.
    #[tokio::test]
    async fn an_ambiguous_landing_past_the_segment_ceiling_is_refused() {
        let (film, start_entry) = film_with_an_early_repeat().await;
        let mut generation = generation(&film, start_entry);
        generation.policy.max_bytes = 1;
        let sink = MemSink::default();
        let outcome = run(&film.feed[..], generation, &sink, "f1").await;
        let Outcome::Failed(Failure::Unplaced { why, transient }) = &outcome else {
            panic!("an unresolved landing must fail typed: {outcome:?}");
        };
        assert!(why.contains("undetermined"), "{why}");
        assert!(!transient, "nothing could change the same bytes' answer");
        assert!(sink.taken().is_empty());
    }

    /// A clock that answers `answer` once.
    fn clock(answer: Result<LandingTime, String>) -> Option<LandingClock> {
        Some(Box::new(move || Box::pin(async move { answer })))
    }

    /// A time between two fragment starts: it names no row.
    fn off_index(film: &Film) -> LandingTime {
        let row = &film.index.rows[1];
        LandingTime::from_ticks(row.dts + row.duration / 2, 1)
    }

    /// Review of F1: the first ambiguity went straight to the landing time,
    /// and a time the index refused failed the whole rendition — where before
    /// a repeat the next fragment settles landed by its bytes. The time is
    /// now one more piece of evidence: refused or unmeasured, the producer
    /// reads further.
    #[tokio::test]
    async fn a_landing_time_that_does_not_place_it_leaves_the_bytes_to_settle_it() {
        let (film, start_entry) = film_with_an_early_repeat().await;
        for answer in [Ok(off_index(&film)), Err("probe timed out".to_owned())] {
            let mut generation = generation(&film, start_entry);
            generation.landing_clock = clock(answer.clone());
            let sink = MemSink::default();
            let outcome = run(&film.feed[..], generation, &sink, "f1").await;
            assert!(
                matches!(outcome, Outcome::Ran { .. }),
                "{answer:?} must not fail the landing: {outcome:?}"
            );
            assert_eq!(
                sink.taken().first().map(|(entry, _)| *entry),
                Some(start_entry)
            );
        }
    }

    /// Past the reading ceiling an unsettled landing is entry-scoped, and only
    /// a time that was never measured leaves it open to another try.
    #[tokio::test]
    async fn an_unsettled_landing_names_what_the_time_said() {
        let (film, start_entry) = film_with_an_early_repeat().await;
        for (answer, expect_transient) in [
            (Ok(off_index(&film)), false),
            (Err("probe timed out".to_owned()), true),
        ] {
            let mut generation = generation(&film, start_entry);
            generation.policy.max_bytes = 1;
            generation.landing_clock = clock(answer);
            let sink = MemSink::default();
            let outcome = run(&film.feed[..], generation, &sink, "f1").await;
            let Outcome::Failed(Failure::Unplaced { why, transient }) = &outcome else {
                panic!("an unsettled landing is entry-scoped: {outcome:?}");
            };
            assert_eq!(*transient, expect_transient, "{why}");
            assert!(why.contains("landing time"), "{why}");
            assert!(sink.taken().is_empty());
        }
    }
}
