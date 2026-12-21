//! Concrete ordinary AVC writer. No caller future, descriptor export, or
//! detached drain can enter this adapter. Completion remains metadata: the
//! graph must join the original task and root and close every other owner.
use super::{FiniteControl, FiniteFile, FiniteOutput};
use crate::adaptive_resources::physical_graph::finite_pipes::FiniteRootPipes;
#[cfg(target_os = "linux")]
use crate::adaptive_resources::{FamilyIdentity, ResourceLedger};
use crate::fmp4::{CutPolicy, PromotionInputs, VideoCodec};
use crate::process::priority::RegisteredChildControl;
use crate::resource_custody::codec_v2::scratch::indexed_recovery::{
    indexed_output_commitment, IndexedFileDigest,
};
use crate::segplan::SegmentPlan;
use crate::vod_generation::indexed_avc::{
    is_indexed_avc_promotion, run_bounded_indexed_avc, IndexedAvc, IndexedAvcRun,
};
use crate::vod_generation::{
    self, identity::InitIdentity, Failure, Generation, GenerationMemoryLimits, Outcome, Sink,
};
use std::{
    io,
    mem::size_of,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::io::AsyncReadExt;
mod events;
pub use events::SoftwareVodEvents;
use events::{EventSender, SoftwareVodMailbox};
#[cfg(target_os = "linux")]
mod telemetry;
#[cfg(target_os = "linux")]
use telemetry::FiniteTelemetry;
#[cfg(target_os = "linux")]
pub(in crate::adaptive_resources::runtime) use telemetry::{history_basis, HistoryBasis};

/// Planning data only. Its fields cannot carry callbacks or native close facts.
pub struct SoftwareAvcPumpPlan {
    mode: PumpMode,
    diagnostic_bytes: usize,
    metadata_bytes: usize,
}

enum PumpMode {
    Encoded(EncodedPumpPlan),
    // Only the Linux finite command (`compile_indexed_one_entry`) builds the
    // indexed mode; other targets keep the type for the shared match arms.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Indexed(IndexedAvc),
}

enum PumpExecution {
    Encoded(EncodedPumpPlan, InitIdentity),
    Indexed(IndexedAvcRun),
}

impl PumpExecution {
    fn identity(&self) -> &InitIdentity {
        match self {
            Self::Encoded(_, identity) => identity,
            Self::Indexed(run) => run.identity(),
        }
    }
}

struct EncodedPumpPlan {
    plan: SegmentPlan,
    start_entry: u32,
    audio_anchor: u64,
    frame_ticks: u32,
    policy: CutPolicy,
    memory: GenerationMemoryLimits,
    process: String,
}

impl SoftwareAvcPumpPlan {
    /// Planning allocations already owned by this request. Parser, segmenter,
    /// and future output workspaces are accounted separately at admission.
    pub(in crate::adaptive_resources::runtime) fn requested_heap_bytes(&self) -> Option<usize> {
        match &self.mode {
            PumpMode::Encoded(encoded) => encoded
                .plan
                .requested_heap_bytes()?
                .checked_add(encoded.process.capacity()),
            PumpMode::Indexed(indexed) => indexed.requested_heap_bytes(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        plan: SegmentPlan,
        start_entry: u32,
        grid: crate::transcode::VodFrameGrid,
        policy: CutPolicy,
        memory: GenerationMemoryLimits,
        diagnostic_bytes: usize,
        metadata_bytes: usize,
        encoded_process: String,
    ) -> io::Result<Self> {
        memory.validate().map_err(io::Error::other)?;
        if plan.entries.is_empty()
            || plan.timescale == 0
            || crate::transcode::VodFrameGrid::new(grid.numerator, grid.denominator) != Some(grid)
            || plan.timescale != grid.numerator
            || plan.entry(start_entry).is_none()
            || plan.entries[0].start_ticks != 0
            || diagnostic_bytes == 0
            || diagnostic_bytes > 64 * 1024
            || !(1024..=64 * 1024).contains(&metadata_bytes)
            || encoded_process.is_empty()
            || encoded_process.len() > 1024
            || encoded_process.contains(['\0', '\n', '\r'])
            || policy.max_bytes == 0
        {
            return Err(invalid("invalid finite AVC pump plan"));
        }
        let mut previous_end = 0;
        for (index, entry) in plan.entries.iter().enumerate() {
            let end = entry
                .start_ticks
                .checked_add(entry.duration_ticks)
                .ok_or_else(|| invalid("plan time overflow"))?;
            if usize::try_from(entry.index).ok() != Some(index)
                || entry.duration_ticks == 0
                || (index > 0 && entry.start_ticks != previous_end)
            {
                return Err(invalid("noncontiguous finite VOD plan"));
            }
            previous_end = end;
        }
        let start_seconds = plan
            .entry(start_entry)
            .expect("validated entry")
            .start_ticks as f64
            / f64::from(plan.timescale);
        let result = Self {
            mode: PumpMode::Encoded(EncodedPumpPlan {
                plan,
                start_entry,
                audio_anchor: crate::transcode::vod_audio_anchor(start_seconds),
                frame_ticks: grid.denominator,
                policy,
                memory,
                process: encoded_process,
            }),
            diagnostic_bytes,
            metadata_bytes,
        };
        result.minimum_memory_bytes()?;
        Ok(result)
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(super) fn new_indexed(
        indexed: IndexedAvc,
        diagnostic_bytes: usize,
        metadata_bytes: usize,
    ) -> io::Result<Self> {
        if !(1..=64 * 1024).contains(&diagnostic_bytes)
            || !(1024..=64 * 1024).contains(&metadata_bytes)
        {
            return Err(invalid("invalid finite indexed AVC writer partitions"));
        }
        let result = Self {
            mode: PumpMode::Indexed(indexed),
            diagnostic_bytes,
            metadata_bytes,
        };
        result.minimum_memory_bytes()?;
        Ok(result)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn bind_indexed_command(
        &mut self,
        source: &crate::segplan::SourceIdentity,
        binding: [u8; 32],
    ) -> io::Result<[u8; 32]> {
        match &mut self.mode {
            PumpMode::Indexed(indexed) => indexed.bind_command(source, binding),
            PumpMode::Encoded(_) => Err(invalid("an indexed command requires an indexed pump")),
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(super) fn matches_indexed_command(&self, binding: [u8; 32]) -> bool {
        matches!(&self.mode, PumpMode::Indexed(indexed) if indexed.matches_command(binding))
    }

    /// The plan entry this producer starts at. A nonzero entry produces
    /// only the suffix from it; such output is never a complete title.
    pub fn start_entry(&self) -> u32 {
        match &self.mode {
            PumpMode::Encoded(encoded) => encoded.start_entry,
            PumpMode::Indexed(_) => 0,
        }
    }

    pub(super) fn matches_clock(
        &self,
        grid: crate::transcode::VodFrameGrid,
        start_seconds: f64,
    ) -> bool {
        let PumpMode::Encoded(encoded) = &self.mode else {
            return false;
        };
        encoded.plan.timescale == grid.numerator
            && encoded.frame_ticks == grid.denominator
            && encoded
                .plan
                .entry(encoded.start_entry)
                .is_some_and(|entry| {
                    entry.start_ticks as f64 / f64::from(encoded.plan.timescale) == start_seconds
                })
            && encoded.audio_anchor == crate::transcode::vod_audio_anchor(start_seconds)
    }

    fn memory(&self) -> GenerationMemoryLimits {
        match &self.mode {
            PumpMode::Encoded(encoded) => encoded.memory,
            PumpMode::Indexed(indexed) => indexed.limits(),
        }
    }

    pub(super) fn segment_count(&self) -> usize {
        match &self.mode {
            PumpMode::Encoded(encoded) => encoded.plan.entries.len(),
            PumpMode::Indexed(indexed) => indexed.plan().entries.len(),
        }
    }

    /// Runtime/allocator overhead and the producer peak outside the
    /// explicitly paid partitions are still unknown. A fixed mailbox and
    /// bounded child envelope do not certify the whole graph's peak.
    pub(in crate::adaptive_resources::runtime) fn memory_claim(
        &self,
    ) -> crate::adaptive_resources::MemoryClaim {
        crate::adaptive_resources::MemoryClaim::UnknownProducerPeak
    }

    /// Known requested partitions, including the inline pump/receiver owners,
    /// one fixed event mailbox and both identity copies. This is requested
    /// storage, not an upper bound on task/native memory.
    pub(in crate::adaptive_resources) fn minimum_memory_bytes(&self) -> io::Result<u64> {
        let memory = self.memory();
        let marker = match &self.mode {
            PumpMode::Encoded(encoded) => encoded.process.len() + 1,
            PumpMode::Indexed(_) => 0,
        };
        let total = size_of::<SoftwarePump>()
            .checked_add(size_of::<SoftwareVodEvents>())
            .and_then(|n| n.checked_add(self.requested_heap_bytes()?))
            .and_then(|n| n.checked_add(memory.reader.buffer_bytes))
            .and_then(|n| n.checked_add(memory.read_chunk_bytes))
            .and_then(|n| n.checked_add(memory.retained_fragment_memory_bytes))
            // Muxer init, served init and engine replay can coexist. The
            // initial parser itself is dropped before the engine is entered.
            .and_then(|n| n.checked_add(memory.init_memory_bytes))
            .and_then(|n| n.checked_add(memory.segmenter.merge.workspace_bytes))
            .and_then(|n| n.checked_add(memory.segmenter.merge.output_bytes))
            .and_then(|n| n.checked_add(memory.segmenter.prefix_memory_bytes))
            .and_then(|n| n.checked_add(memory.segmenter.split_memory_bytes))
            .and_then(|n| n.checked_add(memory.segmenter.published_batch_bytes))
            .and_then(|n| n.checked_add(self.segment_count().checked_mul(size_of::<u64>())?))
            .and_then(|n| n.checked_add(marker))
            .and_then(|n| n.checked_add(self.diagnostic_bytes))
            .and_then(|n| n.checked_add(self.metadata_bytes))
            .and_then(|n| n.checked_add(initial_event_requested_bytes()?))
            // In-flight indexed digests, the synced segment slot, and
            // commitment carried by the task result and compact summaries.
            .and_then(|n| {
                n.checked_add(size_of::<
                    Option<([u8; 32], IndexedFileDigest, IndexedFileDigest)>,
                >())
            })
            .and_then(|n| n.checked_add(size_of::<std::sync::Mutex<Option<IndexedFileDigest>>>()))
            .and_then(|n| n.checked_add(3 * size_of::<Option<[u8; 32]>>()))
            .ok_or_else(overflow)?;
        u64::try_from(total).map_err(|_| overflow())
    }
}

/// Bounded-channel metadata; never a terminal receipt or a resource refund.
#[allow(
    clippy::large_enum_variant,
    reason = "The finite mailbox and writer both count the inline event; boxing would add a separate allocation."
)]
pub enum SoftwareVodEvent {
    Initialized(InitIdentity),
    Materialized {
        entry: u32,
        bytes: u64,
        digest: [u8; 32],
    },
}

// identity::digest formats two SHA-256 digests as 64-byte hex strings. The
// original and one Initialized clone coexist. Indexed AVC can carry the
// sealed scan bit, with no backing storage for promotion facts.
const IDENTITY_DIGEST_BYTES: usize = 64;
const LIVE_IDENTITY_COPIES: usize = 2;

fn initial_event_requested_bytes() -> Option<usize> {
    size_of::<SoftwareVodMailbox>()
        .checked_add(2 * size_of::<usize>())? // Arc ownership counters
        .checked_add(
            LIVE_IDENTITY_COPIES
                .checked_mul(2)?
                .checked_mul(IDENTITY_DIGEST_BYTES)?,
        )
}

fn initialized_event(identity: &InitIdentity, encoded: bool) -> io::Result<SoftwareVodEvent> {
    if identity.muxer_init.len() != IDENTITY_DIGEST_BYTES
        || identity.served_init.len() != IDENTITY_DIGEST_BYTES
        || identity.muxer_init.capacity() != IDENTITY_DIGEST_BYTES
        || identity.served_init.capacity() != IDENTITY_DIGEST_BYTES
        || !is_indexed_avc_promotion(&identity.promotion)
        || (encoded && identity.promotion.indexed_hdr10_metadata)
    {
        return Err(invalid(
            "finite AVC event identity exceeds its requested partition",
        ));
    }
    Ok(SoftwareVodEvent::Initialized(identity.clone()))
}

pub(in crate::adaptive_resources) struct SoftwarePump {
    output: FiniteOutput,
    plan: SoftwareAvcPumpPlan,
    events: EventSender,
    // The same registration an owner stops. Once it is requested, the writer
    // arms no further publication: cleanup owns whatever is already durable.
    stop: Arc<FiniteControl>,
    #[cfg(target_os = "linux")]
    history_context: Option<(telemetry::HistoryBasis, ResourceLedger, FamilyIdentity)>,
}
pub(in crate::adaptive_resources) struct PumpFinished {
    pub outcome: Outcome,
    indexed_output: Option<[u8; 32]>,
    pub diagnostics: Diagnostics,
    pub completed_output: bool,
    pub kill_error: Option<io::ErrorKind>,
}

/// Copy-only classification retained by the graph after the original writer
/// task is joined. It contains no owned diagnostic text or physical proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FiniteWriterOutcome {
    NotStarted,
    Ran,
    Failed(FiniteWriterFailureKind),
    TaskAbandoned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FiniteWriterFailureKind {
    InitDrift,
    Landing,
    Unplaced,
    Stream,
    Sink,
    EngineChanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FiniteWriterCompletion {
    pub outcome: FiniteWriterOutcome,
    pub(crate) indexed_output: Option<[u8; 32]>,
    pub produced_through: Option<u32>,
    pub completed_output: bool,
    pub diagnostic_bytes: usize,
    pub diagnostics_truncated: bool,
    pub diagnostic_read_error: Option<io::ErrorKind>,
    pub kill_error: Option<io::ErrorKind>,
}

impl PumpFinished {
    pub(in crate::adaptive_resources) fn summary(&self) -> FiniteWriterCompletion {
        let (outcome, produced_through) = match &self.outcome {
            Outcome::Ran { produced_through } => (FiniteWriterOutcome::Ran, *produced_through),
            Outcome::Failed(failure) => {
                let kind = match failure {
                    Failure::InitDrift(_) | Failure::SealedInit(_) => {
                        FiniteWriterFailureKind::InitDrift
                    }
                    Failure::Landing(_) => FiniteWriterFailureKind::Landing,
                    Failure::Unplaced { .. } => FiniteWriterFailureKind::Unplaced,
                    // Ordinary-only; the finite path has explicit limits.
                    Failure::Stream(_) | Failure::MemoryBound { .. } => {
                        FiniteWriterFailureKind::Stream
                    }
                    Failure::Sink(_) => FiniteWriterFailureKind::Sink,
                    Failure::EngineChanged(_) => FiniteWriterFailureKind::EngineChanged,
                };
                (FiniteWriterOutcome::Failed(kind), None)
            }
        };
        FiniteWriterCompletion {
            outcome,
            indexed_output: self.indexed_output,
            produced_through,
            completed_output: self.completed_output,
            diagnostic_bytes: self.diagnostics.bytes.len(),
            diagnostics_truncated: self.diagnostics.truncated,
            diagnostic_read_error: self.diagnostics.read_error,
            kill_error: self.kill_error,
        }
    }
}
pub(in crate::adaptive_resources) struct Diagnostics {
    pub bytes: Vec<u8>,
    pub truncated: bool,
    pub read_error: Option<io::ErrorKind>,
}

impl SoftwarePump {
    #[cfg(all(test, target_os = "linux"))]
    pub(in crate::adaptive_resources) fn new(
        output: FiniteOutput,
        plan: SoftwareAvcPumpPlan,
    ) -> io::Result<(Self, SoftwareVodEvents)> {
        if !output.has_encoded_process_metadata() {
            return Err(invalid("ordinary AVC requires encoded-process metadata"));
        }
        Ok(Self::from_validated_output(
            output,
            plan,
            Arc::new(FiniteControl::new()),
        ))
    }

    /// The fixed preparation builder validates the output marker before R
    /// acceptance. Binding that same output performs no fallible validation.
    pub(in crate::adaptive_resources::runtime) fn from_validated_output(
        output: FiniteOutput,
        plan: SoftwareAvcPumpPlan,
        stop: Arc<FiniteControl>,
    ) -> (Self, SoftwareVodEvents) {
        let (events, receiver) = events::channel();
        (
            Self {
                output,
                plan,
                events,
                stop,
                #[cfg(target_os = "linux")]
                history_context: None,
            },
            receiver,
        )
    }
    pub(in crate::adaptive_resources) fn minimum_memory_bytes(&self) -> io::Result<u64> {
        self.plan.minimum_memory_bytes()
    }
    #[cfg(target_os = "linux")]
    pub(in crate::adaptive_resources::runtime) fn bind_history_context(
        &mut self,
        basis: telemetry::HistoryBasis,
        ledger: ResourceLedger,
        selected_family: FamilyIdentity,
    ) {
        self.history_context = Some((basis, ledger, selected_family));
    }
    pub(in crate::adaptive_resources) async fn run(
        self,
        pipes: FiniteRootPipes,
        control: RegisteredChildControl,
    ) -> PumpFinished {
        let diagnostic_bytes = self.plan.diagnostic_bytes;
        let (production, diagnostics) = tokio::join!(
            self.produce(pipes.stdout, control),
            drain(pipes.stderr, diagnostic_bytes, control)
        );
        let (outcome, indexed_output, completed_output, kill_error) = production;
        PumpFinished {
            outcome,
            indexed_output,
            diagnostics,
            completed_output,
            kill_error,
        }
    }
    async fn produce(
        self,
        mut stdout: super::super::super::physical_graph::finite_pipes::FinitePipeReader,
        control: RegisteredChildControl,
    ) -> (Outcome, Option<[u8; 32]>, bool, Option<io::ErrorKind>) {
        let complete = AtomicBool::new(false);
        let (outcome, indexed_output) =
            match self.produce_inner(&mut stdout, &complete, control).await {
                Ok(result) => result,
                Err(error) => (Outcome::Failed(Failure::Sink(error)), None),
            };
        // Signal the original launcher registration before waiting for stderr.
        // The original ChildJob stays in graph custody; a PID lookup is absent.
        let kill_error =
            if matches!(outcome, Outcome::Failed(_)) || !complete.load(Ordering::Acquire) {
                control.start_kill().err().map(|error| error.kind())
            } else {
                None
            };
        (
            outcome,
            indexed_output,
            complete.load(Ordering::Acquire),
            kill_error,
        )
    }
    async fn produce_inner(
        self,
        stdout: &mut crate::adaptive_resources::physical_graph::finite_pipes::FinitePipeReader,
        complete: &AtomicBool,
        control: RegisteredChildControl,
    ) -> io::Result<(Outcome, Option<[u8; 32]>)> {
        #[cfg(target_os = "linux")]
        let telemetry = FiniteTelemetry::new(
            self.history_context,
            control,
            std::sync::Arc::clone(&self.output.runtime.history),
        );
        #[cfg(not(target_os = "linux"))]
        let _ = control;
        let mut stdout = ProducerWaitTimed {
            inner: stdout,
            control: &self.stop,
            blocked_since: None,
            first_output_seen: false,
        };
        let memory = self.plan.memory();
        let indexed_binding = match &self.plan.mode {
            PumpMode::Encoded(_) => None,
            PumpMode::Indexed(indexed) => Some(indexed.command_binding().ok_or_else(|| {
                invalid("indexed writer is missing its approved command binding")
            })?),
        };
        let encoded = indexed_binding.is_none();
        if self.output.has_encoded_process_metadata() != encoded {
            return Err(invalid("finite output marker differs from writer mode"));
        }
        let mut muxer = read_avc_init(&mut stdout, memory).await?;
        tracing::debug!(
            target: "plurx_core::adaptive_resources::finite_startup",
            phase = "init_read",
            "original finite producer startup"
        );
        let first_entry = self.plan.start_entry();
        let execution = match self.plan.mode {
            PumpMode::Encoded(encoded) => PumpExecution::Encoded(
                encoded,
                InitIdentity::establish(&muxer, PromotionInputs::default())
                    .map_err(io::Error::other)?,
            ),
            PumpMode::Indexed(indexed) => match indexed.with_init(&muxer) {
                Ok(checked) => PumpExecution::Indexed(checked),
                Err(error) => {
                    return Ok((
                        Outcome::Failed(Failure::SealedInit(error.to_string())),
                        None,
                    ))
                }
            },
        };
        let identity = execution.identity();
        let mut served = identity
            .served_init_for(&muxer)
            .map_err(|error| io::Error::other(error.to_string()))?;
        if let PumpExecution::Encoded(encoded, _) = &execution {
            let mut marker = Vec::with_capacity(encoded.process.len() + 1);
            marker.extend_from_slice(encoded.process.as_bytes());
            marker.push(b'\n');
            self.output
                .validate_sources()
                .await
                .map_err(io::Error::other)?;
            publish_file(
                &self.output,
                FiniteFile::EncodedProcessMetadata,
                &mut marker,
                deadline()?,
            )
            .await?;
        }
        self.output
            .validate_sources()
            .await
            .map_err(io::Error::other)?;
        let mut metadata = BoundedBytes::new(self.plan.metadata_bytes)?;
        #[derive(serde::Serialize)]
        struct Identity<'a> {
            muxer_init: &'a str,
            served_init: &'a str,
            promotion: &'a PromotionInputs,
        }
        serde_json::to_writer(
            &mut metadata,
            &Identity {
                muxer_init: &identity.muxer_init,
                served_init: &identity.served_init,
                promotion: &identity.promotion,
            },
        )
        .map_err(io::Error::other)?;
        let indexed_headers = indexed_binding.map(|binding| {
            (
                binding,
                IndexedFileDigest::from_bytes(&served.bytes),
                IndexedFileDigest::from_bytes(&metadata.bytes),
            )
        });
        publish_file(
            &self.output,
            FiniteFile::IdentityMetadata,
            &mut metadata.bytes,
            deadline()?,
        )
        .await?;
        self.output
            .validate_sources()
            .await
            .map_err(io::Error::other)?;
        let init_deadline = deadline()?;
        publish_file(
            &self.output,
            FiniteFile::Init,
            &mut served.bytes,
            init_deadline,
        )
        .await?;
        self.output
            .validate_sources()
            .await
            .map_err(io::Error::other)?;
        drop(served);
        #[cfg(target_os = "linux")]
        let defer_init = self.stop.trial_startup.is_some();
        #[cfg(not(target_os = "linux"))]
        let defer_init = false;
        let deferred_init = if defer_init {
            // The trial is private until it verifies service. Its first
            // segment can sync the same init files before either event.
            Some(initialized_event(identity, encoded)?)
        } else {
            if encoded {
                sync_files(
                    &self.output,
                    [
                        FiniteFile::EncodedProcessMetadata,
                        FiniteFile::IdentityMetadata,
                        FiniteFile::Init,
                    ],
                    init_deadline,
                )
                .await?;
            } else {
                sync_files(
                    &self.output,
                    [FiniteFile::IdentityMetadata, FiniteFile::Init],
                    init_deadline,
                )
                .await?;
            }
            self.output
                .validate_sources()
                .await
                .map_err(io::Error::other)?;
            announce_init(&self.events, initialized_event(identity, encoded)?).await?;
            None
        };
        let replay = replay_avc_init(&mut muxer, stdout);
        drop(muxer);
        let sink = FiniteSink {
            output: &self.output,
            events: &self.events,
            stop: &self.stop,
            complete,
            first_entry,
            encoded,
            deferred_init: std::sync::Mutex::new(deferred_init),
            segment_zero: std::sync::Mutex::new(None),
            #[cfg(target_os = "linux")]
            telemetry: std::sync::Mutex::new(telemetry),
        };
        let outcome = match execution {
            PumpExecution::Encoded(encoded, identity) => {
                let generation = Generation {
                    plan: encoded.plan,
                    index: None,
                    landing_clock: None,
                    encoded_audio_anchor: Some(encoded.audio_anchor),
                    source_audio: None,
                    copied_audio: None,
                    encoded_frame_ticks: Some(encoded.frame_ticks),
                    encoded_video_origin: None,
                    identity,
                    convert_dolby_vision: false,
                    dv_refit: None,
                    hdr10plus: None,
                    hdr10plus_copy: None,
                    retain_hevc_parameter_sets: false,
                    start_entry: encoded.start_entry,
                    policy: encoded.policy,
                    parser_input_bytes: memory.reader.buffer_bytes,
                };
                vod_generation::run_bounded(
                    replay,
                    generation,
                    &sink,
                    "finite-software-vod",
                    memory,
                )
                .await
            }
            PumpExecution::Indexed(indexed) => {
                run_bounded_indexed_avc(replay, indexed, &sink, "finite-indexed-avc").await
            }
        };
        #[cfg(target_os = "linux")]
        let recorded_history = {
            sink.telemetry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recorded_history()
        };
        #[cfg(target_os = "linux")]
        if let Some(history) = recorded_history {
            telemetry::persist_history(history).await;
        }
        let indexed_output = match (indexed_headers, &outcome) {
            (
                Some((binding, init, identity)),
                Outcome::Ran {
                    produced_through: Some(0),
                },
            ) if complete.load(Ordering::Acquire) => {
                let segment = sink
                    .segment_zero
                    .into_inner()
                    .map_err(|_| io::Error::other("indexed segment evidence unavailable"))?
                    .ok_or_else(|| {
                        invalid("indexed output completed without synced segment evidence")
                    })?;
                Some(indexed_output_commitment(binding, init, identity, segment))
            }
            _ => None,
        };
        Ok((outcome, indexed_output))
    }
}

async fn read_avc_init(
    stdout: &mut (impl tokio::io::AsyncRead + Unpin),
    memory: GenerationMemoryLimits,
) -> io::Result<crate::fmp4::Init> {
    let muxer =
        super::initial_unit::read_initial_unit(stdout, memory.reader, memory.read_chunk_bytes)
            .await?;
    if muxer
        .resident_memory_bytes()
        .ok()
        .and_then(|n| n.checked_mul(4))
        .is_none_or(|n| n > memory.init_memory_bytes)
    {
        return Err(invalid("finite AVC init partition exceeded"));
    }
    if muxer
        .video()
        .is_none_or(|video| video.codec != Some(VideoCodec::H264))
        || muxer.tracks.iter().any(|track| {
            track.kind == crate::fmp4::TrackKind::Video
                && (track.codec != Some(VideoCodec::H264) || track.dolby_vision_config)
        })
    {
        return Err(invalid(
            "software AVC pump received a different video codec",
        ));
    }
    Ok(muxer)
}

/// Replay exactly what was read from the original pipe. The bounded initial
/// reader stops before consuming any of its first media fragment.
fn replay_avc_init<R: tokio::io::AsyncRead + Unpin>(
    muxer: &mut crate::fmp4::Init,
    stdout: R,
) -> tokio::io::Chain<std::io::Cursor<Vec<u8>>, R> {
    std::io::Cursor::new(std::mem::take(&mut muxer.bytes)).chain(stdout)
}

struct FiniteSink<'a> {
    output: &'a FiniteOutput,
    events: &'a EventSender,
    stop: &'a FiniteControl,
    complete: &'a AtomicBool,
    first_entry: u32,
    encoded: bool,
    deferred_init: std::sync::Mutex<Option<SoftwareVodEvent>>,
    segment_zero: std::sync::Mutex<Option<IndexedFileDigest>>,
    #[cfg(target_os = "linux")]
    telemetry: std::sync::Mutex<FiniteTelemetry>,
}
impl Sink for FiniteSink<'_> {
    async fn materialize(&self, entry: u32, mut bytes: Vec<u8>) -> io::Result<()> {
        use sha2::Digest as _;
        if !self.encoded && entry != 0 {
            return Err(invalid("indexed writer only publishes segment zero"));
        }
        let count = u64::try_from(bytes.len()).map_err(|_| overflow())?;
        let digest: [u8; 32] = sha2::Sha256::digest(&bytes).into();
        let entered_publish = Instant::now();
        let deferred_init = self
            .deferred_init
            .lock()
            .map_err(|_| io::Error::other("finite init state unavailable"))?
            .take();
        let segment = FiniteFile::Segment(entry);
        if let Some(initialized) = deferred_init {
            if entry != self.first_entry {
                return Err(invalid(
                    "finite init cannot sync with a different first segment",
                ));
            }
            if self.encoded {
                publish(
                    self.output,
                    segment,
                    &mut bytes,
                    self.stop,
                    [
                        FiniteFile::EncodedProcessMetadata,
                        FiniteFile::IdentityMetadata,
                        FiniteFile::Init,
                        segment,
                    ],
                )
                .await?;
            } else {
                publish(
                    self.output,
                    segment,
                    &mut bytes,
                    self.stop,
                    [FiniteFile::IdentityMetadata, FiniteFile::Init, segment],
                )
                .await?;
            }
            announce_init(self.events, initialized).await?;
        } else {
            publish(self.output, segment, &mut bytes, self.stop, [segment]).await?;
        }
        if !self.encoded {
            let mut evidence = self
                .segment_zero
                .lock()
                .map_err(|_| io::Error::other("indexed segment evidence unavailable"))?;
            *evidence = Some(IndexedFileDigest {
                len: count,
                sha256: digest,
            });
        }
        if entry == self.first_entry {
            #[cfg(target_os = "linux")]
            self.stop.update_trial_startup(
                super::super::finite_policy::TrialStartupWork::first_segment_published,
            );
            tracing::debug!(
                target: "plurx_core::adaptive_resources::finite_startup",
                phase = "first_segment_published",
                publication_ms = entered_publish.elapsed().as_millis(),
                "original finite producer startup"
            );
        }
        #[cfg(target_os = "linux")]
        self.telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .durable_unit(entered_publish, Instant::now());
        #[cfg(not(target_os = "linux"))]
        let _ = entered_publish;
        let send_started = Instant::now();
        let result = self
            .events
            .send(SoftwareVodEvent::Materialized {
                entry,
                bytes: count,
                digest,
            })
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "finite VOD observer dropped"));
        #[cfg(target_os = "linux")]
        self.telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .delivered(send_started, Instant::now());
        #[cfg(not(target_os = "linux"))]
        let _ = send_started;
        result
    }
    async fn completed_output(&self) {
        self.complete.store(true, Ordering::Release);
    }
}

async fn announce_init(events: &EventSender, initialized: SoftwareVodEvent) -> io::Result<()> {
    tracing::debug!(
        target: "plurx_core::adaptive_resources::finite_startup",
        phase = "init_published",
        "original finite producer startup"
    );
    events
        .send(initialized)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "finite VOD observer dropped"))
}

/// One bound for the whole segment: the queue, publication, sync queue and
/// sync each wait out a reader's turn on the asset's single journaled I/O
/// slot within it. Expiry surfaces as `TimedOut`, not as a sink fault.
///
/// A requested owner stop ends the generation before each
/// durable arm, as the generation's ordinary session-gone end. Output that
/// cleanup removes at once is never published or synced after the request.
async fn publish<const N: usize>(
    output: &FiniteOutput,
    file: FiniteFile,
    bytes: &mut Vec<u8>,
    stop: &FiniteControl,
    sync: [FiniteFile; N],
) -> io::Result<()> {
    output.validate_sources().await.map_err(io::Error::other)?;
    stopping(stop)?;
    let deadline = deadline()?;
    publish_file(output, file, bytes, deadline).await?;
    stopping(stop)?;
    sync_files(output, sync, deadline).await?;
    output.validate_sources().await.map_err(io::Error::other)
}

async fn publish_file(
    output: &FiniteOutput,
    file: FiniteFile,
    bytes: &mut Vec<u8>,
    deadline: Instant,
) -> io::Result<()> {
    let ticket = output
        .queue_file_wait(file, bytes, deadline)
        .await
        .map_err(|error| error.into_io_error())?;
    output
        .finish(&ticket, deadline)
        .await
        .map_err(|error| error.into_io_error())
}

async fn sync_files<const N: usize>(
    output: &FiniteOutput,
    files: [FiniteFile; N],
    deadline: Instant,
) -> io::Result<()> {
    let ticket = output
        .queue_sync_wait(files, deadline)
        .await
        .map_err(|error| error.into_io_error())?;
    output
        .finish(&ticket, deadline)
        .await
        .map_err(|error| error.into_io_error())
}
/// The producer's stdout as the writer reads it. Time the writer is blocked
/// waiting for the encoder's output is reported to the trial startup witness,
/// which excludes the encoder's warm-up from plurx's own startup bound.
struct ProducerWaitTimed<'a, R> {
    inner: R,
    control: &'a FiniteControl,
    blocked_since: Option<Instant>,
    first_output_seen: bool,
}
impl<R: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for ProducerWaitTimed<'_, R> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        let this = &mut *self;
        let before = buf.filled().len();
        let poll = std::pin::Pin::new(&mut this.inner).poll_read(cx, buf);
        // Tokio can also return Pending to yield a task that has exhausted
        // its cooperative budget. That yield is not a wait on the encoder.
        if poll.is_pending() && tokio::task::coop::has_budget_remaining() {
            if this.blocked_since.is_none() {
                let now = Instant::now();
                this.blocked_since = Some(now);
                #[cfg(target_os = "linux")]
                this.control
                    .update_trial_startup(|work| work.begin_pipe_wait(now));
                if !this.first_output_seen {
                    tracing::debug!(
                        target: "plurx_core::adaptive_resources::finite_startup",
                        phase = "first_pipe_wait",
                        "original finite producer startup"
                    );
                }
            }
        } else {
            let blocked = this.blocked_since.take().map(|since| {
                let now = Instant::now();
                #[cfg(target_os = "linux")]
                this.control
                    .update_trial_startup(|work| work.end_pipe_wait(now));
                now.saturating_duration_since(since)
            });
            if let Some(wait) = blocked {
                this.control.producer_waited(wait);
            }
            if !this.first_output_seen && buf.filled().len() > before {
                this.first_output_seen = true;
                tracing::debug!(
                    target: "plurx_core::adaptive_resources::finite_startup",
                    phase = "first_pipe_bytes",
                    wait_ms = blocked.unwrap_or_default().as_millis(),
                    "original finite producer startup"
                );
            }
        }
        poll
    }
}

fn stopping(stop: &FiniteControl) -> io::Result<()> {
    if stop.requested() {
        // NotFound is the generation's session-gone end, reported as `Ran`.
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "finite producer stop requested",
        ));
    }
    Ok(())
}
fn deadline() -> io::Result<Instant> {
    Instant::now()
        .checked_add(Duration::from_secs(30))
        .ok_or_else(overflow)
}

async fn drain(
    mut source: crate::adaptive_resources::physical_graph::finite_pipes::FinitePipeReader,
    limit: usize,
    control: RegisteredChildControl,
) -> Diagnostics {
    let mut result = Diagnostics {
        bytes: Vec::new(),
        truncated: false,
        read_error: None,
    };
    if result.bytes.try_reserve_exact(limit).is_err() || result.bytes.capacity() > limit {
        result.read_error = Some(io::ErrorKind::OutOfMemory);
        let _ = control.start_kill();
        return result;
    }
    let mut buffer = [0u8; 8192];
    loop {
        match source.read(&mut buffer).await {
            Ok(0) => break,
            Ok(count) => {
                let keep = count.min(limit - result.bytes.len());
                result.bytes.extend_from_slice(&buffer[..keep]);
                result.truncated |= keep < count;
            }
            Err(error) => {
                result.read_error = Some(error.kind());
                let _ = control.start_kill();
                break;
            }
        }
    }
    result
}
struct BoundedBytes {
    bytes: Vec<u8>,
    limit: usize,
}
impl BoundedBytes {
    fn new(limit: usize) -> io::Result<Self> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(limit).map_err(io::Error::other)?;
        if bytes.capacity() > limit {
            return Err(overflow());
        }
        Ok(Self { bytes, limit })
    }
}
impl io::Write for BoundedBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::Error::new(
                io::ErrorKind::OutOfMemory,
                "identity metadata partition exhausted",
            ));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
fn overflow() -> io::Error {
    invalid("finite pump memory accounting overflow")
}

#[cfg(test)]
mod memory_tests;

#[cfg(test)]
mod indexed_tests;
