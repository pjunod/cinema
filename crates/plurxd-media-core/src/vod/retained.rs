//! Private immutable names for observed, completely published VOD output.
//! A recipe directory is mutable; an issued artifact is never that directory.
use super::output_measurement::CompleteOutputObservation;
use super::*;

const MAX_ARTIFACTS: usize = 64;
const RETAINED_GC_BATCH: usize = 32;

#[path = "rolling_retained.rs"]
mod rolling_retained;
pub use rolling_retained::RetainedRelease;
pub(crate) use rolling_retained::{RetainedOutputRow, RollingArtifact, RollingCollection};

/// Process-private measured authority. Serialized rates cannot construct it.
pub struct MeasuredCandidateCostProof {
    artifact: Arc<RetainedVodArtifact>,
    binding: RetainedCandidateBinding,
}

/// Advisory PUBLIC HTTP sidecar only. Never a worker envelope or authority.
#[derive(Clone, Debug, serde::Serialize)]
pub struct MeasuredCandidateOutput {
    pub candidate_id: plurx_core::playback::candidate::CandidateId,
    pub recipe_digest: [u8; 32],
    pub route: plurx_core::playback::candidate::CandidateRoute,
    pub(crate) artifact_id: String,
    pub(crate) output_identity: String,
    pub qualification: &'static str,
    pub average_bps: u64,
    pub peak_bps: u64,
}

#[derive(Clone, Debug)]
pub struct CatalogMeasuredOutput {
    pub audio_identity: String,
    pub canonical_audio: bool,
    pub output: MeasuredCandidateOutput,
}

#[cfg(feature = "test-support")]
impl MeasuredCandidateOutput {
    pub fn complete_for_test(
        candidate_id: plurx_core::playback::candidate::CandidateId,
        recipe_digest: [u8; 32],
        route: plurx_core::playback::candidate::CandidateRoute,
        artifact_id: String,
        output_identity: String,
        average_bps: u64,
        peak_bps: u64,
    ) -> Self {
        Self {
            candidate_id,
            recipe_digest,
            route,
            artifact_id,
            output_identity,
            qualification: "complete_full_mux_rfc8216_v1",
            average_bps,
            peak_bps,
        }
    }

    pub fn artifact_id_for_test(&self) -> &str {
        &self.artifact_id
    }
}

impl MeasuredCandidateCostProof {
    pub(crate) fn average_bps(&self) -> u64 {
        self.artifact.observation.rates.average_bps
    }
    pub fn rfc_peak_bps(&self) -> u64 {
        self.artifact.observation.rates.rfc_peak_bps
    }
    pub fn artifact_facts(&self) -> crate::transcode::RetainedOutputFacts {
        self.artifact.facts()
    }
    pub(crate) fn public_descriptor(&self) -> MeasuredCandidateOutput {
        let facts = self.artifact_facts();
        MeasuredCandidateOutput {
            candidate_id: self.binding.candidate_id,
            recipe_digest: self.binding.recipe_digest,
            route: self.binding.route,
            artifact_id: facts.artifact_id,
            output_identity: facts.output_identity,
            qualification: "complete_full_mux_rfc8216_v1",
            average_bps: self.average_bps(),
            peak_bps: self.rfc_peak_bps(),
        }
    }
}

impl VodServe {
    /// Publishing a carried measurement is a use of that exact output. The
    /// registry may have removed it since discovery; this touch never restores
    /// an artifact or remeasures its bytes.
    pub(crate) fn note_catalog_measurements_used(&self, outputs: &[MeasuredCandidateOutput]) {
        let used: HashMap<_, _> = outputs
            .iter()
            .filter_map(|output| {
                Some((
                    uuid::Uuid::parse_str(&output.artifact_id).ok()?,
                    &output.output_identity,
                ))
            })
            .collect();
        let mut state = self
            .shared
            .retained_artifacts
            .state
            .lock()
            .expect("retained registry lock");
        for entry in state.entries.values_mut() {
            if used
                .get(&entry.artifact.id)
                .is_some_and(|identity| entry.artifact.facts().output_identity == identity.as_str())
            {
                entry.used = Instant::now();
                entry.idle_since = None;
            }
        }
    }

    pub(crate) fn measured_candidate_cost(
        &self,
        candidate: &plurx_core::playback::candidate::QualityCandidate,
        request: &SessionRequest,
        source: &crate::fragment_index_cluster::SourceFence,
    ) -> Option<MeasuredCandidateCostProof> {
        let audio = request.audio_delivery.as_ref()?;
        if !audio.valid_snapshot() {
            return None;
        }
        let audio_identity = audio.byte_identity();
        self.observe_candidate_costs(candidate, request, source, Some(&audio_identity), false)
            .0
    }

    /// Collect the remux recipe's exact retained audio identities in one
    /// observation. The selected delivery keeps the ordinary cost-read
    /// renewal semantics. Merely observing another delivery does not use it.
    pub(crate) fn catalog_remux_costs(
        &self,
        candidate: &plurx_core::playback::candidate::QualityCandidate,
        request: &SessionRequest,
        source: &crate::fragment_index_cluster::SourceFence,
    ) -> (
        Option<MeasuredCandidateCostProof>,
        Vec<CatalogMeasuredOutput>,
    ) {
        let audio_identity = request
            .audio_delivery
            .as_ref()
            .filter(|audio| audio.valid_snapshot())
            .map(|audio| audio.byte_identity());
        self.observe_candidate_costs(candidate, request, source, audio_identity.as_deref(), true)
    }

    fn observe_candidate_costs(
        &self,
        candidate: &plurx_core::playback::candidate::QualityCandidate,
        request: &SessionRequest,
        source: &crate::fragment_index_cluster::SourceFence,
        selected_audio: Option<&str>,
        collect_all_audio: bool,
    ) -> (
        Option<MeasuredCandidateCostProof>,
        Vec<CatalogMeasuredOutput>,
    ) {
        let Some(context) = request.candidate_context.as_ref() else {
            return (None, Vec::new());
        };
        if !source.unchanged_in_place()
            || !candidate.identity_matches()
            || !candidate.decoder_compatible
            || candidate.id != context.candidate_id
            || candidate.recipe_digest != context.recipe_digest
            || candidate.normalized_geometry != context.normalized_geometry
            || candidate.grade != context.grade
            || request.presentation != crate::transcode::Presentation::Vod
            || context
                .owner_node_id
                .as_ref()
                .is_some_and(|owner| Some(owner) != self.shared.cluster_node_id.as_ref())
        {
            return (None, Vec::new());
        }
        let mut state = self
            .shared
            .retained_artifacts
            .state
            .lock()
            .expect("retained registry lock");
        let mut selected = None;
        let mut outputs = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for entry in state.entries.values_mut() {
            let artifact = &entry.artifact;
            let (Some(binding), Some(actual_audio)) = (
                artifact.candidate.as_ref(),
                artifact.audio_delivery.as_ref(),
            ) else {
                continue;
            };
            if !(binding.candidate_id == candidate.id
                && binding.kind == request.kind
                && binding.normalized_geometry == context.normalized_geometry
                && binding.profile == context.profile
                && binding.recipe_digest == candidate.recipe_digest
                && binding.route == candidate.route
                && binding.grade == candidate.grade
                && binding.file_id == request.file_id
                && binding.audio_index == request.audio_index
                && binding.audio_offset_ms == request.audio_offset_ms
                && binding.subtitle_burn == request.subtitle_burn
                && artifact.source_version == source.object_version()
                && actual_audio.valid_snapshot())
            {
                continue;
            }
            let audio_identity = actual_audio.byte_identity();
            let is_selected = selected_audio == Some(audio_identity.as_str());
            if !collect_all_audio && !is_selected {
                continue;
            }
            if collect_all_audio && !seen.insert(audio_identity.clone()) {
                continue;
            }
            let proof = MeasuredCandidateCostProof {
                artifact: Arc::clone(artifact),
                binding: binding.clone(),
            };
            if proof.artifact_facts().valid() {
                if collect_all_audio {
                    outputs.push(CatalogMeasuredOutput {
                        audio_identity,
                        canonical_audio: is_selected,
                        output: proof.public_descriptor(),
                    });
                }
                if is_selected {
                    // A validated cost read is use of the exact retained output.
                    entry.used = Instant::now();
                    entry.idle_since = None;
                    selected = Some(proof);
                }
            }
            if !collect_all_audio {
                break;
            }
        }
        (selected, outputs)
    }
}

/// Actual cached response graph for enqueue-boundary regression tests.
#[cfg(any(test, feature = "test-support"))]
pub async fn test_post_attachment_output_facts() -> (
    tempfile::TempDir,
    Arc<VodServe>,
    crate::vodserve::VodHlsFacts,
    SessionRequest,
) {
    attachment_fixture::post_attachment_output_facts_fixture().await
}

/// Model a prior first attachment which captured None while a compatible
/// artifact subsequently exists. Repeating it must not promote that absence.
#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn test_make_attachment_uncaptured(serve: &VodServe, id: &str) {
    let mut sessions = serve.shared.sessions.lock().await;
    let session = sessions.get_mut(id).expect("fixture attachment");
    session.retained_output = None;
    let reader = session.attachment_reader(0);
    session
        .rendition
        .as_ref()
        .expect("fixture rendition")
        .readers
        .lock()
        .await
        .insert(id.into(), reader);
}

/// A sealed receipt drives real GET delivery and exact registry restoration.
#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn test_assert_sealed_cached_delivery(
    serve: &VodServe,
    id: &str,
    expected: &crate::transcode::RetainedOutputFacts,
) {
    let publication = serve
        .segment_before(
            id,
            "seg00000.m4s",
            Some(Instant::now() + Duration::from_secs(1)),
        )
        .await
        .expect("cached session");
    let mut member = publication
        .result
        .expect("cached delivery")
        .expect("member");
    let bytes = member
        .file
        .read_all_bounded(member.len, Instant::now() + Duration::from_secs(1))
        .await
        .expect("real body");
    assert_eq!(bytes, vec![0; 1000]);
    assert!(member.etag.contains(&expected.artifact_id));
    let rendition = publication
        .owner
        .rendition
        .as_ref()
        .expect("exact rendition");
    assert!(
        serve
            .shared
            .retained_artifacts
            .acquire_expected_for_request(
                expected,
                &rendition.retained_probe(),
                &rendition.recipe.retained_logical,
            )
            .is_some(),
        "sealed receipt is strict restore authority"
    );
    let mut changed = expected.clone();
    changed.artifact_id = uuid::Uuid::new_v4().to_string();
    assert!(serve
        .shared
        .retained_artifacts
        .acquire_expected_for_request(
            &changed,
            &rendition.retained_probe(),
            &rendition.recipe.retained_logical,
        )
        .is_none());
    let readers = rendition.readers.lock().await;
    let manifest = rendition.manifest.lock().await;
    assert!(
        super::driver::playback_demands(&serve.shared.pool, rendition, &readers, &manifest)
            .is_empty()
    );
}

/// Synthetic completed bytes through the existing Sink/retained registry.
/// This checks digest-key isolation, not encoded-media qualification.
#[cfg(test)]
pub(crate) async fn test_reorder_candidate_cost_isolation(
    off: &plurx_core::playback::candidate::QualityCandidate,
    on: &plurx_core::playback::candidate::QualityCandidate,
) -> ([u8; 32], Option<[u8; 32]>) {
    use crate::vodgen::Sink;
    let temp = crate::test_tempdir().expect("reorder cost fixture");
    let serve = super::tests::bare_serve(temp.path());
    let mut rendition = super::tests::synthetic_rendition(temp.path()).await;
    let path = temp.path().join("source.bin");
    tokio::fs::write(&path, b"reorder cost source")
        .await
        .expect("source");
    let file = super::tests::media_file_at(path, 10_000);
    let source = crate::fragment_index_cluster::open_source_fence(&file, None)
        .await
        .expect("source fence");
    let audio = plurx_core::playback::audio::AudioDelivery {
        source_index: None,
        action: plurx_core::playback::audio::AudioAction::None,
        downmix: None,
        reason: "synthetic producer has no audio".to_owned(),
    };
    let kind = SessionKind::Transcode {
        height: i64::from(off.target_height),
    };
    let context = crate::transcode::TranscodeManager::candidate_context(off);
    let owned = Arc::get_mut(&mut rendition).expect("unshared synthetic rendition");
    owned.source = Some(source);
    owned.recipe.file = file.clone();
    owned.recipe.audio_delivery = Some(audio.clone());
    owned.recipe.measured_candidate = Some(RetainedCandidateBinding {
        kind,
        normalized_geometry: off.normalized_geometry,
        profile: context.profile,
        candidate_id: off.id,
        recipe_digest: off.recipe_digest,
        file_id: file.id,
        audio_index: None,
        audio_offset_ms: 0,
        subtitle_burn: None,
        grade: off.grade,
        route: off.route,
    });
    let init = b"synthetic reorder init";
    let init_digest = hex::encode(Sha256::digest(init));
    *owned.identity.get_mut() = IdentityState {
        identity: Some(InitIdentity {
            muxer_init: init_digest.clone(),
            served_init: init_digest,
            promotion: Default::default(),
        }),
        from_disk: false,
    };
    tokio::fs::write(rendition.dir.path().join(INIT_NAME), init)
        .await
        .expect("init");
    serve.shared.retained_artifacts.collect(temp.path()).await;
    let mut request = SessionRequest {
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        speaker_atmos_source: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        quality_catalog: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        candidate_context: Some(Box::new(context)),
        file_id: file.id,
        playback_id: "reorder-cost".to_owned(),
        request_id: None,
        control_sequence: None,
        automatic: true,
        previous_session_id: None,
        reopen_reason: None,
        kind,
        start_seconds: 0.0,
        audio_index: None,
        audio_delivery: Some(audio),
        audio_claim: None,
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: crate::transcode::Presentation::Vod,
        block_budget_secs: None,
        transport: None,
    };
    let source = rendition.source.as_ref().expect("held source");
    assert!(
        serve
            .measured_candidate_cost(off, &request, source)
            .is_none(),
        "planned numbers cannot substitute for complete bytes"
    );
    let sink = RenditionSink {
        retirement: tokio_util::sync::CancellationToken::new(),
        shared: Arc::clone(&serve.shared),
        rendition: Arc::clone(&rendition),
        epoch: 0,
    };
    for entry in 0..rendition.plan.len() {
        sink.materialize(entry as u32, vec![7; 1000 + entry])
            .await
            .expect("synthetic publication");
    }
    sink.completed_output().await;
    let deadline = Instant::now() + Duration::from_secs(5);
    let proof = loop {
        if let Some(proof) = serve.measured_candidate_cost(off, &request, source) {
            break proof;
        }
        assert!(
            Instant::now() < deadline,
            "complete retained proof not issued"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let descriptor = proof.public_descriptor();
    assert_eq!(descriptor.qualification, "complete_full_mux_rfc8216_v1");
    assert!(proof.average_bps() > 0 && proof.rfc_peak_bps() > 0);
    request.candidate_context = Some(Box::new(
        crate::transcode::TranscodeManager::candidate_context(on),
    ));
    let other = serve
        .measured_candidate_cost(on, &request, source)
        .map(|proof| proof.public_descriptor().recipe_digest);
    // Existing artifact and its proof remain held while the other exact
    // candidate is queried; a miss is not caused by GC or a mismatched context.
    assert!(serve
        .shared
        .retained_artifacts
        .acquire_expected(&proof.artifact_facts(), &rendition)
        .is_some());
    (descriptor.recipe_digest, other)
}

pub struct RetainedVodArtifact {
    pub(super) private_preparation_origin: std::sync::OnceLock<PreparedOrigin>,
    pub(super) id: uuid::Uuid,
    pub(super) observation: CompleteOutputObservation,
    pub(super) directory: PathBuf,
    /// The first typed static artifact reads from the SAME retained S. Its
    /// directory path remains display/identity data, never read authority.
    #[cfg(target_os = "linux")]
    pub(super) finite_output:
        Option<plurx_core::adaptive_resources::runtime::finite_vod::FiniteOutput>,
    #[cfg(target_os = "linux")]
    pub(super) static_policy: Option<super::background_artifact::StaticArtifactPolicy>,
    pub(super) charge: u64,
    pub(super) init_bytes: u64,
    pub(super) repair: Mutex<()>,
    pub(super) recipe_key: String,
    pub(super) source_version: String,
    pub(super) candidate: Option<RetainedCandidateBinding>,
    pub(super) audio_delivery: Option<plurx_core::playback::audio::AudioDelivery>,
    pub(super) durable: bool,
    pub(super) logical: Option<super::retained_manifest::LogicalOutput>,
    pub(super) validated: AtomicBool,
    pub(super) sealed_identity: std::sync::OnceLock<[u8; 32]>,
}

impl std::fmt::Debug for RetainedVodArtifact {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut item = formatter.debug_struct("RetainedVodArtifact");
        item.field("id", &self.id)
            .field("directory", &self.directory)
            .field("durable", &self.durable);
        #[cfg(target_os = "linux")]
        item.field("finite_output", &self.finite_output.is_some());
        item.finish_non_exhaustive()
    }
}

/// Process-private provenance minted only by post-settlement exposure. It is
/// absent from manifests, facts and every public/worker envelope.
#[derive(Debug)]
pub(super) struct PreparedOrigin {
    _reservation: uuid::Uuid,
    artifact_id: uuid::Uuid,
    executable: String,
    engine: String,
    source_metadata: [u8; 32],
}

impl PreparedOrigin {
    /// Mint the origin of a settled static S from the same run that encoded
    /// it. The run's own executable and engine digests and the admitted
    /// source metadata are the authority; no Store row or manifest is read.
    #[cfg(target_os = "linux")]
    pub(super) fn settled_static(
        reservation: uuid::Uuid,
        artifact_id: uuid::Uuid,
        provenance: &super::background_artifact::StaticArtifactProvenance,
    ) -> Self {
        Self {
            _reservation: reservation,
            artifact_id,
            executable: provenance.executable.clone(),
            engine: provenance.engine.clone(),
            source_metadata: provenance.source_metadata,
        }
    }
}

/// Private versioned metadata identity complements the held physical object
/// and LogicalOutput. It is never serialized as acquisition authority.
pub(crate) fn manual_source_metadata(file: &MediaFile) -> Option<[u8; 32]> {
    let bytes = serde_json::to_vec(&(
        "manual-source-v1",
        file.id,
        file.item_id,
        &file.container,
        &file.video_codec,
        &file.video_profile,
        file.width,
        file.height,
        file.bit_depth,
        &file.hdr,
        &file.hdr_format,
        &file.dolby_vision,
        &file.audio_streams,
    ))
    .ok()?;
    (bytes.len() <= 64 * 1024).then(|| Sha256::digest(bytes).into())
}

/// Fixed part of a copy preparation's footprint beside its media: the init
/// segment, playlist and identity metadata the allowance charges, and the
/// retained manifest ([`super::retained_manifest::MAX_MANIFEST`]) publication
/// moves out of the same reservation.
const COPY_FOOTPRINT_SLACK: u64 = 64 * 1024 * 1024;

/// The most a copy preparation of a `source_size`-byte source writes, and so
/// the reservation it holds against the retained-output budget while it runs.
///
/// A copy keeps the source's video bitstream, and publication hard-links the
/// prepared segments into the retained artifact rather than copying them
/// (`retained_hard_link`), so the peak is one copy of the output, never two.
/// The output is the source's bitstream re-wrapped in fragmented MP4 (a
/// sixty-fourth of the source covers its per-sample fragment headers over
/// the source container's own), plus `added_audio_bytes` for a soundtrack
/// the copy encodes rather than carries ([`copy_added_audio_bytes`]), plus
/// [`COPY_FOOTPRINT_SLACK`]. Writes past it fail the preparation, and
/// assembly refuses wire bytes above it, so it must not under-count.
pub fn copy_preparation_footprint(source_size: i64, added_audio_bytes: u64) -> Option<u64> {
    let source = u64::try_from(source_size).ok()?;
    source
        .checked_add(source / 64)?
        .checked_add(added_audio_bytes)?
        .checked_add(COPY_FOOTPRINT_SLACK)
}

/// Audio bytes a copy writes beyond the source's own: a soundtrack it encodes
/// at `bitrate_kbps` for the title's duration. A copied or absent soundtrack
/// adds nothing (its bytes are part of the source). `None` when an encoded
/// soundtrack's duration is unknown, so its size cannot be bounded.
pub(crate) fn copy_added_audio_bytes(
    audio: &plurx_core::playback::audio::AudioDelivery,
    duration_ms: Option<i64>,
) -> Option<u64> {
    match &audio.action {
        plurx_core::playback::audio::AudioAction::Encode { bitrate_kbps, .. } => {
            let duration_ms = u64::try_from(duration_ms?).ok().filter(|ms| *ms > 0)?;
            // kbit/s × ms = bits; ÷ 8 for bytes.
            u64::from(*bitrate_kbps)
                .checked_mul(duration_ms)
                .map(|bits| bits.div_ceil(8))
        }
        _ => Some(0),
    }
}

/// Whether a copy preparation reserving `footprint` bytes can ever be
/// admitted into a retained-output budget of `budget` bytes. Enqueue refuses
/// a copy this rejects, and the output drain cancels a queued one: no claim
/// pass and no reservation can ever admit more than the whole budget.
pub(crate) fn copy_fits_output_budget(footprint: Option<u64>, budget: u64) -> bool {
    footprint.is_some_and(|bytes| bytes <= budget)
}

/// The cap a VOD start queues for a copy of a `source_size`-byte source
/// delivering `audio`: its [`copy_preparation_footprint`]. `None` when an
/// encoded soundtrack's duration is unknown, so it cannot be bounded.
pub fn copy_output_cap(
    source_size: i64,
    duration_ms: Option<i64>,
    audio: &plurx_core::playback::audio::AudioDelivery,
) -> Option<u64> {
    copy_added_audio_bytes(audio, duration_ms)
        .and_then(|added| copy_preparation_footprint(source_size, added))
}

/// The reservation an encoded preparation of a `source_size`-byte source
/// holds while it runs. An encode's size is not bounded by its plan: the rate
/// is a target the encoders do not hold over a whole title (`-qmax` has
/// overridden `-maxrate` to 151 Mb/s), and a codec change can need more bits
/// than the source spent, so the bound is twice the source and its metadata.
pub(crate) fn encoded_output_cap(source_size: i64) -> Option<u64> {
    u64::try_from(source_size)
        .ok()?
        .checked_mul(2)?
        .checked_add(64 * 1024 * 1024)
}

/// Whether the retained-output budget can hold an encoded preparation's
/// reservation. The reservation is never cut down to the budget: one asking
/// for all of it is admitted only while nothing else is retained, and while
/// it runs no viewer's rolling output can be kept.
pub fn encoded_fits_output_budget(source_size: i64, budget: u64) -> bool {
    encoded_output_cap(source_size).is_some_and(|cap| cap <= budget)
}

/// What the output drain does with a queued copy row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueuedCopyCap {
    /// Its cap is the one a VOD start queues now, and the budget holds it.
    Keep,
    /// No reservation can ever admit it: its footprint, or what it asks
    /// for, is larger than the whole budget (or cannot be bounded).
    Unpublishable,
    /// It asks for more than its footprint: queued under the former
    /// twice-the-source cap, which clamped a source over half the budget to
    /// the whole budget. The next playback queues the same output with its
    /// footprint (the cap is part of the dedupe key), so this row only
    /// waits beside it and holds an active-row slot.
    Superseded,
}

/// Judge a queued copy row asking for `scratch_bytes` against `current`, the
/// cap a VOD start would queue for it now ([`copy_output_cap`]). `exact` is
/// false when `current` is only the floor (its encoded soundtrack's duration
/// could not be read); a floor proves a row unpublishable, never superseded.
pub fn queued_copy_cap(
    scratch_bytes: i64,
    current: Option<u64>,
    exact: bool,
    budget: u64,
) -> QueuedCopyCap {
    let Ok(asked) = u64::try_from(scratch_bytes) else {
        return QueuedCopyCap::Unpublishable;
    };
    if asked > budget || !copy_fits_output_budget(current, budget) {
        return QueuedCopyCap::Unpublishable;
    }
    if exact && current.is_some_and(|current| asked > current) {
        return QueuedCopyCap::Superseded;
    }
    QueuedCopyCap::Keep
}

/// Closed manual intent binding; source metadata alone cannot identify a
/// selected audio stream, offset, delivery, grade or output transform.
pub(crate) fn manual_copy_policy_generation(
    file: &MediaFile,
    intent: &plurx_core::store::background_jobs::CopyOutputIntent,
) -> Option<String> {
    let bytes = serde_json::to_vec(&(
        "manual-copy-intent-v2",
        manual_source_metadata(file)?,
        intent,
    ))
    .ok()?;
    (bytes.len() <= 64 * 1024)
        .then(|| format!("manual-copy-v2:{}", hex::encode(Sha256::digest(bytes))))
}

pub(crate) fn encoded_policy_generation(
    file: &MediaFile,
    intent: &plurx_core::store::background_jobs::EncodedOutputIntent,
) -> Option<String> {
    let bytes = serde_json::to_vec(&(
        "encoded-output-intent-v1",
        manual_source_metadata(file)?,
        &file.subtitle_streams,
        intent,
    ))
    .ok()?;
    (bytes.len() <= 64 * 1024)
        .then(|| format!("encoded-output-v1:{}", hex::encode(Sha256::digest(bytes))))
}

impl RetainedVodArtifact {
    #[cfg(target_os = "linux")]
    pub(super) async fn static_policy_current(
        &self,
        store: &dyn plurx_core::store::Store,
    ) -> Result<bool, String> {
        if self.finite_output.is_none() {
            return Ok(true);
        }
        let policy = self
            .static_policy
            .ok_or("static S has no original policy binding")?;
        let current = store
            .playback_planning_snapshot(policy.file_id, &[])
            .await
            .map_err(|error| error.to_string())?;
        Ok(current
            .as_ref()
            .is_some_and(|snapshot| policy.matches_snapshot(snapshot)))
    }

    pub(super) fn facts(&self) -> crate::transcode::RetainedOutputFacts {
        crate::transcode::RetainedOutputFacts {
            artifact_id: self.id.to_string(),
            output_identity: if self.logical.is_some() {
                self.sealed_identity
                    .get()
                    .map(hex::encode)
                    .unwrap_or_default()
            } else {
                // Private runtime-only legacy observations have no durable
                // manifest. They cannot be discovered/adopted after restart.
                hex::encode(self.observation.rates.identity)
            },
            average_bps: self.observation.rates.average_bps,
            peak_bps: self.observation.rates.rfc_peak_bps,
        }
    }
    pub(super) async fn open(
        self: &Arc<Self>,
        index: Option<u32>,
        delivery: &Arc<crate::meter::Meter>,
        shared: &Shared,
        rendition: &Rendition,
        budget: Duration,
    ) -> Result<SegmentReady, VodError> {
        let (name, digest) = match index {
            Some(index) => {
                let member = self
                    .observation
                    .members
                    .get(index as usize)
                    .ok_or_else(|| VodError::Io(io::ErrorKind::NotFound.into()))?;
                (segment_name(u64::from(index)), hex::encode(member.digest))
            }
            None => (INIT_NAME.to_owned(), self.observation.served_init.clone()),
        };
        let etag = format!("{}-{digest}", self.id);
        #[cfg(target_os = "linux")]
        if let Some(output) = &self.finite_output {
            use plurx_core::adaptive_resources::runtime::finite_vod::FiniteFile;
            let (file, expected_len) = match index {
                Some(index) => (
                    FiniteFile::Segment(index),
                    self.observation.members[index as usize].bytes,
                ),
                None => (FiniteFile::Init, self.init_bytes),
            };
            let len = output
                .file_len(file)
                .await
                .map_err(|error| VodError::Io(error.into_io_error()))?
                .filter(|len| *len == expected_len)
                .ok_or_else(|| {
                    VodError::ProducerFailed(
                        "retained finite artifact length differs from its sealed manifest"
                            .to_owned(),
                    )
                })?;
            return Ok(SegmentReady {
                observed_media_duration_ms: index
                    .and_then(|entry| plan_media_duration_ms(rendition, entry)),
                file: ReadyFile::Finite {
                    output: output.clone(),
                    file,
                    len,
                },
                len,
                etag: format!("{etag}-{len}"),
                delivery: Arc::clone(delivery),
                retained_lease: Some(Arc::clone(self)),
                // The original counted S reader gates exact finite eviction.
                cache_pin: None,
                projection_scratch: None,
            });
        }
        let path = self.directory.join(&name);
        let opened = open_ready(&path, &etag, delivery).await;
        let mut ready = match opened {
            Ok(ready) => ready,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Ok(_repair) = self.repair.try_lock() else {
                    return Err(VodError::Pending {
                        retry_after: PENDING_RETRY_AFTER,
                    });
                };
                match tokio::time::timeout(
                    budget,
                    self.repair_exact(shared, rendition, &name, &digest, index),
                )
                .await
                {
                    Ok(Ok(())) => open_ready(&path, &etag, delivery)
                        .await
                        .map_err(VodError::Io)?,
                    // Artifact-local: never record_failure on a live rendition.
                    _ => {
                        return Err(VodError::ProducerFailed(
                            "retained_artifact_unavailable: exact bytes could not be restored"
                                .to_owned(),
                        ))
                    }
                }
            }
            Err(error) => return Err(VodError::Io(error)),
        };
        ready.retained_lease = Some(Arc::clone(self));
        ready.observed_media_duration_ms =
            index.and_then(|index| plan_media_duration_ms(rendition, index));
        Ok(ready)
    }

    async fn repair_exact(
        self: &Arc<Self>,
        shared: &Shared,
        rendition: &Rendition,
        name: &str,
        digest: &str,
        index: Option<u32>,
    ) -> io::Result<()> {
        if self.durable {
            // Verified old bytes are never authority for a new producer.
            return Err(io::ErrorKind::InvalidData.into());
        }
        let gate = shared
            .rendition_build_gate(&rendition.key)
            .map_err(io::Error::other)?;
        let _gate = gate.lock().await;
        let init = rendition.identity.lock().await.identity.clone();
        let _manifest = rendition.manifest.lock().await;
        let valid = || {
            !rendition.closed.load(Acquire)
                && rendition.gen_epoch.load(Acquire) == self.observation.epoch
                && rendition
                    .source
                    .as_ref()
                    .is_some_and(|source| source.unchanged_in_place())
                && init
                    .as_ref()
                    .is_some_and(|init| init.served_init == self.observation.served_init)
                && rendition
                    .output_measurement
                    .lock()
                    .expect("output measurement lock")
                    .matches_origin(
                        &self.observation.rates.identity,
                        self.observation.epoch,
                        &self.observation.served_init,
                    )
        };
        if !valid() || !recipe_engine_is_current(&rendition.recipe).await {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let expected_bytes = index.map_or(self.init_bytes, |index| {
            self.observation.members[index as usize].bytes
        });
        let source = rendition.dir.path().join(name);
        let mut file = tokio::fs::File::open(&source).await?;
        if file.metadata().await?.len() != expected_bytes {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut hash = Sha256::new();
        // On the heap: an array here would sit inside this future and inside
        // every future that awaits it, and each of those is copied onto the
        // stack of the frame that polls it.
        let mut buffer = vec![0_u8; 65_536];
        let mut read_bytes = 0_u64;
        loop {
            let read = file.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            read_bytes = read_bytes
                .checked_add(read as u64)
                .ok_or(io::ErrorKind::InvalidData)?;
            if read_bytes > expected_bytes {
                return Err(io::ErrorKind::InvalidData.into());
            }
            hash.update(&buffer[..read]);
        }
        if read_bytes != expected_bytes
            || hex::encode(hash.finalize()) != digest
            || !valid()
            || !recipe_engine_is_current(&rendition.recipe).await
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        retained_hard_link(self, source, self.directory.join(name)).await
    }
}

struct RetainedEntry {
    artifact: Arc<RetainedVodArtifact>,
    used: Instant,
    idle_since: Option<Instant>,
}

/// Why a completed output was not handed to assembly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AssemblyRefusal {
    /// Another assembly holds the registry's single metadata-clone slot.
    Busy,
    /// This output can never be assembled under the current budget/identity.
    Refused,
}

/// The reservation precedes the bounded metadata clone and detached task.
/// Cancellation keeps any possibly-created links charged until collection.
pub(super) struct AssemblyReservation {
    shared: Arc<Shared>,
    charge: u64,
    staging: Option<Arc<RetainedVodArtifact>>,
    published: bool,
    preparation_owner: Option<Arc<super::copy_preparation::PreparationAllowance>>,
}

impl Drop for AssemblyReservation {
    fn drop(&mut self) {
        let mut state = self
            .shared
            .retained_artifacts
            .state
            .lock()
            .expect("retained registry lock");
        state.assembling = false;
        if let Some(storage) = self.preparation_owner.as_ref() {
            storage.assembly_end();
        }
        if self.published {
            return;
        }
        if let Some(artifact) = self.staging.take() {
            state.retired.push_back(artifact);
        } else {
            // No directory exists: restore scratch coverage in the same lock
            // that removes the temporary retained charge.
            if let Some(storage) = self.preparation_owner.as_ref() {
                if let Some(capacity) = state.preparations.get_mut(&storage.nonce) {
                    *capacity = storage.cap;
                }
            }
            state.bytes = state
                .bytes
                .checked_sub(self.charge)
                .expect("owned assembly charge");
        }
    }
}

#[derive(Default)]
struct RetainedState {
    entries: HashMap<[u8; 32], RetainedEntry>,
    retired: VecDeque<Arc<RetainedVodArtifact>>,
    #[cfg(target_os = "linux")]
    finite_closing: VecDeque<FiniteArtifactClosing>,
    #[cfg(target_os = "linux")]
    static_policy_cursor: Option<[u8; 32]>,
    rolling: HashMap<[u8; 32], rolling_retained::RollingEntry>,
    rolling_retired: VecDeque<Arc<RollingArtifact>>,
    bytes: u64,
    preparations: HashMap<uuid::Uuid, u64>,
    /// The preparations still being built. Leftovers awaiting cleanup stay in
    /// `preparations` only.
    constructing: HashSet<uuid::Uuid>,
    cold_capacity: u64,
    cold_ready: bool,
    assembling: bool,
    namespace_owner: Option<std::fs::File>,
    namespace: Option<PathBuf>,
    startup_scan: Option<std::fs::ReadDir>,
    startup_done: bool,
    orphans: VecDeque<PathBuf>,
    /// Live, unpublished rolling collections: what free-space shedding
    /// abandons and what Activity lists as collecting. Weak, so this index
    /// never keeps a session's collection alive.
    collections: HashMap<uuid::Uuid, Weak<rolling_retained::RollingCollection>>,
}

impl RetainedState {
    fn remaining(&self, budget: u64) -> u64 {
        let reserved = self
            .preparations
            .values()
            .fold(0_u64, |sum, bytes| sum.saturating_add(*bytes));
        budget.saturating_sub(
            self.bytes
                .saturating_add(self.cold_capacity)
                .saturating_add(reserved),
        )
    }

    fn artifact_count(&self) -> usize {
        self.entries.len()
            + self.retired.len()
            + {
                #[cfg(target_os = "linux")]
                {
                    self.finite_closing.len()
                }
                #[cfg(not(target_os = "linux"))]
                {
                    0
                }
            }
            + self.rolling.len()
            + self.rolling_retired.len()
            + self.preparations.len()
    }
}

#[cfg(target_os = "linux")]
struct FiniteArtifactClosing {
    ticket: Arc<
        tokio::sync::Mutex<plurx_core::adaptive_resources::runtime::finite_vod::FiniteCloseTicket>,
    >,
    charge: u64,
}

struct PreparationAssemblyOutcome {
    preparation: Option<Arc<super::copy_preparation::CopyPreparation>>,
    completed: bool,
}

impl Drop for PreparationAssemblyOutcome {
    fn drop(&mut self) {
        if let Some(preparation) = self.preparation.as_ref() {
            if !self.completed {
                preparation.fail();
            }
            preparation.progress.notify_waiters();
        }
    }
}

#[derive(Default)]
pub(super) struct RetainedArtifactRegistry {
    state: StdMutex<RetainedState>,
    /// Serialises collection, assembly and the AWAITED half of a lazy
    /// validation. Only async owners hold it, so it is always released when
    /// its holder returns or times out.
    collector: Arc<Mutex<()>>,
    /// The single blocking lazy-validation slot. The blocking reader owns it
    /// for as long as its thread runs, so a storage read that hangs past its
    /// request's timeout pins only this slot (later validations refuse
    /// instead of piling up blocked threads), never the collector.
    validation: Arc<Mutex<()>>,
}

impl RetainedArtifactRegistry {
    /// Install only a known-retained finite S after the exact background
    /// Store publication committed. The caller keeps the original Arc on
    /// refusal; no pathname link, repair or decoded Store DTO creates S.
    #[cfg(target_os = "linux")]
    pub(super) fn expose_finite_static(
        &self,
        artifact: Arc<RetainedVodArtifact>,
        budget: u64,
    ) -> Result<(), Arc<RetainedVodArtifact>> {
        if artifact.finite_output.is_none()
            || artifact.static_policy.is_none()
            || !artifact.durable
            || artifact.logical.is_none()
        {
            return Err(artifact);
        }
        let mut state = self.state.lock().expect("retained registry lock");
        if state
            .entries
            .get(&artifact.observation.rates.identity)
            .is_some_and(|entry| Arc::ptr_eq(&entry.artifact, &artifact))
        {
            return Ok(());
        }
        let Some(total) = state.bytes.checked_add(artifact.charge) else {
            return Err(artifact);
        };
        if !state.startup_done
            || !state.cold_ready
            || !state.orphans.is_empty()
            || state.artifact_count() >= MAX_ARTIFACTS
            || state
                .entries
                .contains_key(&artifact.observation.rates.identity)
            || total
                .checked_add(state.cold_capacity)
                .is_none_or(|bytes| bytes > budget)
            || state.entries.try_reserve(1).is_err()
        {
            return Err(artifact);
        }
        artifact.validated.store(true, Release);
        state.bytes = total;
        state.entries.insert(
            artifact.observation.rates.identity,
            RetainedEntry {
                artifact,
                used: Instant::now(),
                idle_since: None,
            },
        );
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn test_has_artifact(&self, facts: &crate::transcode::RetainedOutputFacts) -> bool {
        self.state
            .lock()
            .expect("retained registry lock")
            .entries
            .values()
            .any(|entry| entry.artifact.facts() == *facts)
    }

    #[cfg(test)]
    pub(super) fn test_expire_artifact(&self, facts: &crate::transcode::RetainedOutputFacts) {
        let mut state = self.state.lock().expect("retained registry lock");
        for entry in state
            .entries
            .values_mut()
            .filter(|entry| entry.artifact.facts() == *facts)
        {
            entry.idle_since = Some(Instant::now() - SESSION_IDLE_TTL - Duration::from_secs(1));
        }
    }

    #[cfg(test)]
    pub(super) fn test_capacity_snapshot(&self) -> (u64, u64, u64, usize) {
        let state = self.state.lock().expect("retained registry lock");
        (
            state.bytes,
            state.preparations.values().copied().sum(),
            state.cold_capacity,
            state.artifact_count(),
        )
    }

    /// Charge `bytes` of retained output as a published artifact would.
    #[cfg(test)]
    pub(super) fn test_hold_retained_bytes(&self, bytes: u64) {
        self.state.lock().expect("retained registry lock").bytes += bytes;
    }

    #[cfg(test)]
    pub(super) fn test_preparation_count(&self) -> usize {
        self.state
            .lock()
            .expect("retained registry lock")
            .preparations
            .len()
    }

    pub(super) async fn reserve_preparation(
        shared: &Arc<Shared>,
        cap: u64,
        budget: u64,
    ) -> Option<Arc<super::copy_preparation::PreparationAllowance>> {
        if cap == 0 || cap > budget || !shared.retained_artifacts.own_namespace(&shared.base).await
        {
            return None;
        }
        shared.retained_artifacts.collect_orphans().await;
        shared.preparation_storage.reconcile(shared).await;
        shared.preparation_storage.maintain(shared).await;
        let mut state = shared
            .retained_artifacts
            .state
            .lock()
            .expect("retained registry lock");
        let reserved = state
            .preparations
            .values()
            .try_fold(0_u64, |sum, cap| sum.checked_add(*cap))?;
        if !state.startup_done
            || !state.cold_ready
            || !state.orphans.is_empty()
            || state.artifact_count() >= MAX_ARTIFACTS
            || state
                .bytes
                .checked_add(state.cold_capacity)?
                .checked_add(reserved)?
                .checked_add(cap)?
                > budget
        {
            return None;
        }
        let nonce = uuid::Uuid::new_v4();
        state.preparations.insert(nonce, cap);
        state.constructing.insert(nonce);
        Some(Arc::new(
            super::copy_preparation::PreparationAllowance::new(shared, nonce, cap),
        ))
    }

    /// What `budget` still admits beside retained bytes and open
    /// reservations.
    pub(super) fn remaining(&self, budget: u64) -> u64 {
        self.state
            .lock()
            .expect("retained registry lock")
            .remaining(budget)
    }

    /// [`Self::remaining`] as the next preparation claim will find it. `None`
    /// until the startup inventories are done, and while a preparation is
    /// being built: it holds its whole cap and gives back what it does not
    /// use before the next claim, so what is left now is not what others
    /// wait for.
    pub(super) fn settled_remaining(&self, budget: u64) -> Option<u64> {
        let state = self.state.lock().expect("retained registry lock");
        (state.startup_done && state.cold_ready && state.constructing.is_empty())
            .then(|| state.remaining(budget))
    }

    pub(super) fn end_construction(&self, nonce: uuid::Uuid) {
        self.state
            .lock()
            .expect("retained registry lock")
            .constructing
            .remove(&nonce);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn test_finish_startup(&self) {
        let mut state = self.state.lock().expect("retained registry lock");
        state.startup_done = true;
        state.cold_ready = true;
    }

    pub(super) fn set_cold_capacity(&self, bytes: u64, ready: bool) {
        let mut state = self.state.lock().expect("retained registry lock");
        state.cold_capacity = bytes;
        state.cold_ready = ready;
    }
    pub(super) fn cold_capacity(&self) -> u64 {
        self.state
            .lock()
            .expect("retained registry lock")
            .cold_capacity
    }
    pub(super) fn cold_ready(&self) -> bool {
        self.state
            .lock()
            .expect("retained registry lock")
            .cold_ready
    }
    pub(super) fn restore_preparation(&self, nonce: uuid::Uuid, cap: u64) -> Result<bool, ()> {
        let mut state = self.state.lock().expect("retained registry lock");
        if state.preparations.contains_key(&nonce) {
            return Err(());
        }
        if state.artifact_count() >= MAX_ARTIFACTS {
            return Ok(false);
        }
        state.preparations.insert(nonce, cap);
        Ok(true)
    }

    pub(super) fn release_preparation(&self, nonce: uuid::Uuid) {
        let mut state = self.state.lock().expect("retained registry lock");
        state.preparations.remove(&nonce);
        state.constructing.remove(&nonce);
    }
    pub(super) fn retire_prepared(&self, artifact: Arc<RetainedVodArtifact>) {
        self.state
            .lock()
            .expect("retained registry lock")
            .retired
            .push_back(artifact);
    }

    /// Reuses the existing maintenance owner for a refused/busy completion;
    /// there is no second scheduler and no payload or cold-title scan.
    ///
    /// Returns true only when this call handed a new assembly to a detached
    /// owner. A completion already handed off (in flight or assembled) is not
    /// offered again, and a registry busy with another assembly defers: the
    /// next maintenance tick offers it again. Only a reservation that cannot
    /// ever fit this rendition's own completed output fails its preparation.
    pub(super) fn offer(shared: &Arc<Shared>, rendition: &Arc<Rendition>) -> bool {
        if rendition.ephemeral_processing {
            return false;
        }
        if rendition.private_storage.is_some() && rendition.preparation().is_none() {
            return false;
        }
        let preparation = rendition.preparation();
        let measurement = rendition
            .output_measurement
            .lock()
            .expect("output measurement lock");
        let Some(rates) = measurement.complete_rates() else {
            return false;
        };
        let mut offered = rendition
            .retained_offer
            .lock()
            .expect("retained offer lock");
        if *offered == Some(rates.identity) {
            return false;
        }
        let reservation = match Self::reserve(shared, rendition, &rates) {
            Ok(reservation) => reservation,
            Err(AssemblyRefusal::Busy) => return false,
            Err(AssemblyRefusal::Refused) => {
                if let Some(preparation) = preparation.as_ref() {
                    preparation.fail();
                }
                return false;
            }
        };
        let Some(observation) = measurement.complete_observation() else {
            return false;
        };
        *offered = Some(rates.identity);
        drop(offered);
        drop(measurement);
        let shared = Arc::clone(shared);
        let rendition = Arc::clone(rendition);
        tokio::spawn(async move {
            let identity = observation.rates.identity;
            let published = shared
                .retained_artifacts
                .assemble(&shared, &rendition, observation, reservation, preparation)
                .await;
            if !published {
                // Make an unassembled completion offerable again by the
                // existing maintenance owner.
                let mut offered = rendition
                    .retained_offer
                    .lock()
                    .expect("retained offer lock");
                if *offered == Some(identity) {
                    *offered = None;
                }
            }
        });
        true
    }

    pub(super) async fn own_namespace(&self, base: &Path) -> bool {
        let namespace = base.join(".retained");
        {
            let state = self.state.lock().expect("retained registry lock");
            if state.namespace_owner.is_some() {
                return state.namespace.as_ref() == Some(&namespace);
            }
        }
        let owned_namespace = namespace.clone();
        let opened = tokio::task::spawn_blocking(move || -> io::Result<_> {
            match std::fs::symlink_metadata(&namespace) {
                Ok(metadata) if !metadata.is_dir() || metadata.file_type().is_symlink() => {
                    return Err(io::ErrorKind::InvalidData.into())
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    std::fs::create_dir(&namespace)?
                }
                Err(error) => return Err(error),
            }
            let path = namespace.join(".owner.lock");
            if std::fs::symlink_metadata(&path)
                .is_ok_and(|metadata| metadata.file_type().is_symlink() || !metadata.is_file())
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut options = std::fs::OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
            }
            let owner = options.open(path)?;
            if owner.metadata()?.file_type().is_symlink() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            owner.try_lock().map_err(io::Error::other)?;
            Ok((owner, std::fs::read_dir(namespace)?))
        })
        .await;
        let Ok(Ok((owner, scan))) = opened else {
            return false;
        };
        let mut state = self.state.lock().expect("retained registry lock");
        if state.namespace_owner.is_none() {
            state.namespace_owner = Some(owner);
            state.namespace = Some(owned_namespace);
            state.startup_scan = Some(scan);
        }
        true
    }

    /// A single owned namespace lease permits orphan cleanup. Until startup
    /// cleanup converges, unknown stale bytes conservatively reserve the whole
    /// retained allowance: no new allocation is admitted, playback is unchanged.
    async fn collect_orphans(&self) {
        let restart = {
            let state = self.state.lock().expect("retained registry lock");
            (!state.startup_done && state.startup_scan.is_none())
                .then(|| state.namespace.clone())
                .flatten()
        };
        if let Some(namespace) = restart {
            let scan = tokio::task::spawn_blocking(move || std::fs::read_dir(namespace)).await;
            match scan {
                Ok(Ok(scan)) => {
                    self.state
                        .lock()
                        .expect("retained registry lock")
                        .startup_scan = Some(scan);
                }
                _ => return,
            }
        }
        let scan = {
            let mut state = self.state.lock().expect("retained registry lock");
            if state.startup_done || state.orphans.len() >= MAX_ARTIFACTS {
                None
            } else {
                state.startup_scan.take()
            }
        };
        if let Some(mut scan) = scan {
            // Directory reads may block. The iterator is never advanced while
            // holding the registry lock or on the async maintenance executor.
            // Cancellation leaves None, causing a conservative restart.
            let room = MAX_ARTIFACTS.saturating_sub({
                let state = self.state.lock().expect("retained registry lock");
                state.orphans.len() + state.artifact_count()
            });
            let batch = tokio::task::spawn_blocking(move || {
                let mut paths = Vec::new();
                let mut durable = Vec::new();
                let mut done = false;
                let mut error = None;
                for _ in 0..RETAINED_GC_BATCH.min(room) {
                    match scan.next() {
                        Some(Ok(entry)) => {
                            let name = entry.file_name();
                            if name == ".owner.lock" {
                                continue;
                            }
                            if entry
                                .file_type()
                                .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink())
                                && uuid::Uuid::parse_str(&name.to_string_lossy()).is_ok()
                            {
                                let path = entry.path();
                                // Only bounded manifest metadata is read at
                                // startup. Payload authority remains absent.
                                match super::retained_manifest::ArtifactManifest::read(&path)
                                    .and_then(|manifest| manifest.into_artifact(path.clone()))
                                {
                                    Ok(artifact) => durable.push(Arc::new(artifact)),
                                    Err(_) => paths.push(path),
                                }
                            } else {
                                // Never delete or silently stop accounting for
                                // unknown occupants of the private namespace.
                                error = Some(io::ErrorKind::InvalidData.into());
                                break;
                            }
                        }
                        Some(Err(failure)) => {
                            error = Some(failure);
                            break;
                        }
                        None => {
                            done = true;
                            break;
                        }
                    }
                }
                (scan, paths, durable, done, error)
            })
            .await;
            let Ok((scan, paths, durable, done, mut error)) = batch else {
                return;
            };
            let mut state = self.state.lock().expect("retained registry lock");
            for path in paths {
                if !state.orphans.contains(&path) {
                    state.orphans.push_back(path);
                }
            }
            for artifact in durable {
                let identity = artifact.observation.rates.identity;
                if let Some(existing) = state.entries.get(&identity) {
                    if existing.artifact.id != artifact.id {
                        error = Some(io::ErrorKind::InvalidData.into());
                    }
                    continue;
                }
                let Some(bytes) = state.bytes.checked_add(artifact.charge) else {
                    error = Some(io::ErrorKind::InvalidData.into());
                    continue;
                };
                state.bytes = bytes;
                state.entries.insert(
                    identity,
                    RetainedEntry {
                        artifact,
                        used: Instant::now(),
                        idle_since: None,
                    },
                );
            }
            if let Some(error) = error {
                tracing::warn!(target: "plurxd::vodserve", %error, "retained orphan discovery remains unresolved");
            } else {
                state.startup_done = done;
                if !done {
                    state.startup_scan = Some(scan);
                }
            }
        }
        let candidate = self
            .state
            .lock()
            .expect("retained registry lock")
            .orphans
            .front()
            .cloned();
        let Some(path) = candidate else {
            return;
        };
        match remove_artifact_within(&path, Instant::now() + RETAINED_GC_TICK_BUDGET).await {
            Ok(true) => {
                self.state
                    .lock()
                    .expect("retained registry lock")
                    .orphans
                    .pop_front();
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(target: "plurxd::vodserve", %error, path = %path.display(), "retained orphan keeps the allowance reserved")
            }
        }
    }
    pub(super) fn acquire_expected_for_request(
        &self,
        facts: &crate::transcode::RetainedOutputFacts,
        probe: &RetainedAttachProbe<'_>,
        incoming_logical: &Option<super::retained_manifest::LogicalOutput>,
    ) -> Option<Arc<RetainedVodArtifact>> {
        if !facts.valid() {
            return None;
        }
        let origin = {
            let state = self.state.lock().expect("retained registry lock");
            *state
                .entries
                .iter()
                .find(|(_, entry)| entry.artifact.facts() == *facts)?
                .0
        };
        let artifact = self.acquire(&origin)?;
        (artifact.facts() == *facts
            && super::retained_manifest::resumes(&artifact.logical, incoming_logical)
            && (artifact.recipe_key == probe.key
                || ((artifact.durable
                    || artifact
                        .private_preparation_origin
                        .get()
                        .is_some_and(|origin| origin.artifact_id == artifact.id))
                    && artifact.logical.is_some()
                    && super::retained_manifest::same_playlist(
                        (&artifact.logical, &artifact.observation.preimage.playlist),
                        (incoming_logical, probe.playlist),
                    )))
            && probe.attaches_under_source_version(&artifact.source_version))
        .then_some(artifact)
    }

    /// Manual NEW attachments may acquire only locally minted, settled private
    /// preparation. A manifest, job result, recipe alias or rate cannot mint
    /// PreparedOrigin; restart discovery does not participate in this lookup.
    pub(super) async fn acquire_prepared_manual(
        &self,
        probe: &RetainedAttachProbe<'_>,
        incoming_logical: &Option<super::retained_manifest::LogicalOutput>,
        incoming_file: &MediaFile,
    ) -> Option<Arc<RetainedVodArtifact>> {
        if probe.recipe.measured_candidate.is_some() || incoming_logical.is_none() {
            return None;
        }
        self.acquire_prepared_private(probe, incoming_logical, incoming_file, None)
            .await
    }

    /// A new candidate attachment may borrow only a locally settled origin,
    /// never a persisted job result or a discovered manifest.
    pub(super) async fn acquire_prepared_candidate(
        &self,
        probe: &RetainedAttachProbe<'_>,
        incoming_logical: &Option<super::retained_manifest::LogicalOutput>,
        incoming_file: &MediaFile,
        request: &SessionRequest,
    ) -> Option<Arc<RetainedVodArtifact>> {
        if tracing::enabled!(target: "plurxd::vodserve", tracing::Level::DEBUG) {
            tracing::debug!(target: "plurxd::vodserve",
                context_present = request.candidate_context.is_some(),
                binding_present = probe.recipe.measured_candidate.is_some(),
                incoming_logical_present = incoming_logical.is_some(),
                request_audio_present = request.audio_delivery.is_some(),
                recipe_audio_present = probe.recipe.audio_delivery.is_some(),
                request_audio_valid = request.audio_delivery.as_ref().is_some_and(|a| a.valid_snapshot()),
                recipe_audio_valid = probe.recipe.audio_delivery.as_ref().is_some_and(|a| a.valid_snapshot()),
                audio_identity_matches = request.audio_delivery.as_ref().zip(probe.recipe.audio_delivery.as_ref())
                    .is_some_and(|(r, a)| r.byte_identity() == a.byte_identity()),
                "Prepared candidate acquisition prerequisites");
            if let Some((context, binding)) = request
                .candidate_context
                .as_ref()
                .zip(probe.recipe.measured_candidate.as_ref())
            {
                let candidate = &context.selected_candidate;
                let matches = serde_json::json!({
                    "presentation_vod": request.presentation == crate::transcode::Presentation::Vod,
                    "candidate_identity": candidate.identity_matches(),
                    "decoder_compatible": candidate.decoder_compatible,
                    "candidate_id": candidate.id == context.candidate_id,
                    "candidate_recipe": candidate.recipe_digest == context.recipe_digest,
                    "candidate_geometry": candidate.normalized_geometry == context.normalized_geometry,
                    "candidate_grade": candidate.grade == context.grade,
                    "binding_id": binding.candidate_id == context.candidate_id,
                    "binding_recipe": binding.recipe_digest == context.recipe_digest,
                    "binding_geometry": binding.normalized_geometry == context.normalized_geometry,
                    "binding_profile": binding.profile == context.profile,
                    "binding_grade": binding.grade == context.grade,
                    "binding_route": binding.route == candidate.route,
                    "binding_kind": binding.kind == request.kind,
                    "binding_request_file": binding.file_id == request.file_id,
                    "binding_incoming_file": binding.file_id == incoming_file.id,
                    "binding_audio_index": binding.audio_index == request.audio_index,
                    "binding_request_audio_offset": binding.audio_offset_ms == request.audio_offset_ms,
                    "binding_incoming_audio_offset": binding.audio_offset_ms == incoming_file.audio_offset_ms,
                    "binding_subtitle": binding.subtitle_burn == request.subtitle_burn,
                });
                tracing::debug!(target: "plurxd::vodserve", request_binding_fields = %matches,
                    "Prepared candidate acquisition request comparisons");
            }
        }
        let context = request.candidate_context.as_ref()?;
        let binding = probe.recipe.measured_candidate.as_ref()?;
        let candidate = &context.selected_candidate;
        if request.presentation != crate::transcode::Presentation::Vod
            || !candidate.identity_matches()
            || !candidate.decoder_compatible
            || candidate.id != context.candidate_id
            || candidate.recipe_digest != context.recipe_digest
            || candidate.normalized_geometry != context.normalized_geometry
            || candidate.grade != context.grade
            || binding.candidate_id != context.candidate_id
            || binding.recipe_digest != context.recipe_digest
            || binding.normalized_geometry != context.normalized_geometry
            || binding.profile != context.profile
            || binding.grade != context.grade
            || binding.route != candidate.route
            || binding.kind != request.kind
            || binding.file_id != request.file_id
            || binding.file_id != incoming_file.id
            || binding.audio_index != request.audio_index
            || binding.audio_offset_ms != request.audio_offset_ms
            || binding.audio_offset_ms != incoming_file.audio_offset_ms
            || binding.subtitle_burn != request.subtitle_burn
        {
            return None;
        }
        // HTTP encoded delivery remains provisional until this incoming
        // producer selects its route. Never borrow a shared recipe as authority.
        let audio = if matches!(request.kind, SessionKind::Transcode { .. }) {
            incoming_logical
                .as_ref()?
                .encoded_audio_for_request(request, incoming_file)?
        } else {
            request.audio_delivery.as_ref()?
        };
        if !audio.valid_snapshot()
            || !probe.recipe.audio_delivery.as_ref().is_some_and(|actual| {
                actual.valid_snapshot() && actual.byte_identity() == audio.byte_identity()
            })
        {
            return None;
        }
        self.acquire_prepared_private(probe, incoming_logical, incoming_file, Some(binding))
            .await
    }

    async fn acquire_prepared_private(
        &self,
        probe: &RetainedAttachProbe<'_>,
        incoming_logical: &Option<super::retained_manifest::LogicalOutput>,
        incoming_file: &MediaFile,
        candidate: Option<&RetainedCandidateBinding>,
    ) -> Option<Arc<RetainedVodArtifact>> {
        if incoming_logical.is_none() {
            tracing::debug!(target: "plurxd::vodserve",
                incoming_logical_present = false,
                "Prepared retained output acquisition unavailable");
            return None;
        }
        let (executable_digest, engine_digest) = match &probe.recipe.encoding {
            Some(encoding) => {
                if !recipe_engine_is_current(probe.recipe).await {
                    tracing::debug!(target: "plurxd::vodserve",
                        recipe_engine_current = false,
                        "Prepared retained output acquisition unavailable");
                    return None;
                }
                (
                    encoding.executable.digest.clone(),
                    encoding.engine.digest.clone(),
                )
            }
            None => {
                let executable = crate::ffmpeg::EncodedExecutable::capture().await.ok()?;
                let engine = crate::ffmpeg::EncodedEngine::capture(None).await.ok()?;
                (executable.digest, engine.digest)
            }
        };
        let Some(source_metadata) = manual_source_metadata(incoming_file) else {
            tracing::debug!(target: "plurxd::vodserve",
                source_metadata_available = false,
                "Prepared retained output acquisition unavailable");
            return None;
        };
        let facts = {
            // Registry is capped at MAX_ARTIFACTS. Keep no lock over awaits.
            let state = self.state.lock().expect("retained registry lock");
            state.entries.values().find_map(|entry| {
                let artifact = &entry.artifact;
                // Emit only bounded equality facts for a relevant retained
                // candidate. The authoritative predicate below stays separate.
                if tracing::enabled!(target: "plurxd::vodserve", tracing::Level::DEBUG)
                    && artifact.candidate.as_ref().zip(candidate).is_some_and(|(actual, requested)| {
                        actual.candidate_id == requested.candidate_id
                    })
                {
                    let origin = artifact.private_preparation_origin.get();
                    let actual = artifact.candidate.as_ref().expect("matched candidate");
                    let requested = candidate.expect("matched candidate");
                    let binding = serde_json::json!({
                        "kind": actual.kind == requested.kind,
                        "normalized_geometry": actual.normalized_geometry == requested.normalized_geometry,
                        "profile": actual.profile == requested.profile,
                        "candidate_id": actual.candidate_id == requested.candidate_id,
                        "recipe_digest": actual.recipe_digest == requested.recipe_digest,
                        "file_id": actual.file_id == requested.file_id,
                        "audio_index": actual.audio_index == requested.audio_index,
                        "audio_offset_ms": actual.audio_offset_ms == requested.audio_offset_ms,
                        "subtitle_burn": actual.subtitle_burn == requested.subtitle_burn,
                        "grade": actual.grade == requested.grade,
                        "route": actual.route == requested.route,
                    });
                    let logical = artifact.logical.as_ref().zip(incoming_logical.as_ref())
                        .map(|(actual, requested)| actual.comparison(requested));
                    tracing::debug!(target: "plurxd::vodserve",
                        origin_present = origin.is_some(),
                        origin_artifact_matches = origin.is_some_and(|o| o.artifact_id == artifact.id),
                        executable_matches = origin.is_some_and(|o| o.executable == executable_digest),
                        engine_matches = origin.is_some_and(|o| o.engine == engine_digest),
                        source_metadata_matches = origin.is_some_and(|o| o.source_metadata == source_metadata),
                        candidate_matches = artifact.candidate.as_ref() == candidate,
                        actual_audio_valid = artifact.audio_delivery.as_ref().is_some_and(|a| a.valid_snapshot()),
                        requested_audio_valid = probe.recipe.audio_delivery.as_ref().is_some_and(|a| a.valid_snapshot()),
                        audio_identity_matches = artifact.audio_delivery.as_ref().zip(probe.recipe.audio_delivery.as_ref())
                            .is_some_and(|(a, r)| a.byte_identity() == r.byte_identity()),
                        validated = artifact.validated.load(Acquire),
                        logical_matches = artifact.logical == *incoming_logical,
                        playlist_matches = artifact.observation.preimage.playlist.as_slice() == probe.playlist,
                        source_present = probe.source_present(),
                        source_unchanged = probe.source_unchanged(),
                        source_version_matches = probe.attaches_under_source_version(&artifact.source_version),
                        candidate_fields = %binding,
                        logical_fields = ?logical,
                        "Prepared retained output acquisition comparison");
                }
                let origin = artifact.private_preparation_origin.get()?;
                (origin.artifact_id == artifact.id
                    && origin.executable == executable_digest
                    && origin.engine == engine_digest
                    && origin.source_metadata == source_metadata
                    && artifact.candidate.as_ref() == candidate
                    && candidate.is_none_or(|_| {
                        artifact
                            .audio_delivery
                            .as_ref()
                            .zip(probe.recipe.audio_delivery.as_ref())
                            .is_some_and(|(actual, requested)| {
                                actual.valid_snapshot()
                                    && requested.valid_snapshot()
                                    && actual.byte_identity() == requested.byte_identity()
                            })
                    })
                    && artifact.validated.load(Acquire)
                    && artifact.logical == *incoming_logical
                    && artifact.observation.preimage.playlist.as_slice() == probe.playlist
                    && probe.attaches_under_source_version(&artifact.source_version))
                .then(|| artifact.facts())
            })
        }?;
        self.acquire_expected_for_request(&facts, probe, incoming_logical)
    }

    /// Only an exact issued proof may request lazy full-byte validation. The
    /// registry lease protects it from GC throughout the blocking operation.
    pub(super) async fn reacquire_expected_for_request(
        &self,
        facts: &crate::transcode::RetainedOutputFacts,
        shared: &Shared,
        rendition: &Arc<Rendition>,
        incoming_logical: &Option<super::retained_manifest::LogicalOutput>,
        budget: Duration,
    ) -> Option<Arc<RetainedVodArtifact>> {
        if let Some(artifact) =
            self.acquire_expected_for_request(facts, &rendition.retained_probe(), incoming_logical)
        {
            return Some(artifact);
        }
        if !facts.valid() {
            return None;
        }
        let deadline = Instant::now().checked_add(budget)?;
        // A previous validation's blocking read may still be running past its
        // own timeout; refuse rather than start a second blocked thread.
        let validator = Arc::clone(&self.validation).try_lock_owned().ok()?;
        // The collector is held by this awaiting request only, and dropped
        // the moment it returns, including when its timeout below fires. The
        // blocking reader's artifact lease (not the collector) is what keeps
        // `collect` from deleting the bytes it is still reading.
        let _collector = self.collector.try_lock().ok()?;
        if !self.own_namespace(&shared.base).await {
            return None;
        }
        self.collect_orphans().await;
        let artifact = {
            let state = self.state.lock().expect("retained registry lock");
            Arc::clone(
                &state
                    .entries
                    .values()
                    .find(|entry| entry.artifact.facts() == *facts)?
                    .artifact,
            )
        };
        if artifact.facts() != *facts
            || !artifact.durable
            || artifact.logical.is_none()
            || !super::retained_manifest::resumes(&artifact.logical, incoming_logical)
            || !super::retained_manifest::same_playlist(
                (&artifact.logical, &artifact.observation.preimage.playlist),
                (incoming_logical, &rendition.playlist),
            )
            // The collector and validation locks are held here: check in
            // place, so they are never held while queued for a media slot.
            || !rendition.source.as_ref().is_some_and(|source| {
                source.object_version() == artifact.source_version
                    && source.unchanged_in_place()
            })
        {
            return None;
        }
        let lease = Arc::clone(&artifact);
        let expected_rendition = Arc::clone(rendition);
        let expected_logical = artifact.logical.clone();
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let validated = tokio::time::timeout(
            remaining,
            tokio::task::spawn_blocking(move || {
                // Timeout/cancellation cannot release the single validation slot
                // while blocking file reads still hold their artifact lease;
                // the collector is not held here, so a hung read cannot keep
                // assembly or collection waiting behind it.
                let _reservation = validator;
                let manifest = super::retained_manifest::ArtifactManifest::read(&lease.directory)?;
                if !manifest.matches_request(&expected_rendition, &expected_logical)
                    || manifest.id != lease.id.to_string()
                    || Some(&manifest.logical) != expected_logical.as_ref()
                    || Some(&manifest.seal()?) != lease.sealed_identity.get()
                    || manifest.observation()?.rates != lease.observation.rates
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                manifest.validate_files(&lease.directory, deadline)
            }),
        )
        .await;
        if !matches!(validated, Ok(Ok(Ok(()))))
            // The collector and validation locks are held here: check in
            // place, so they are never held while queued for a media slot.
            || !rendition.source.as_ref().is_some_and(|source| {
                source.object_version() == artifact.source_version
                    && source.unchanged_in_place()
            })
        {
            return None;
        }
        artifact.validated.store(true, Release);
        self.acquire_expected_for_request(facts, &rendition.retained_probe(), incoming_logical)
    }
    #[cfg(test)]
    pub(super) fn acquire_expected(
        &self,
        facts: &crate::transcode::RetainedOutputFacts,
        rendition: &Rendition,
    ) -> Option<Arc<RetainedVodArtifact>> {
        self.acquire_expected_for_request(
            facts,
            &rendition.retained_probe(),
            &rendition.recipe.retained_logical,
        )
    }
    #[cfg(test)]
    async fn reacquire_expected(
        &self,
        facts: &crate::transcode::RetainedOutputFacts,
        shared: &Shared,
        rendition: &Arc<Rendition>,
        budget: Duration,
    ) -> Option<Arc<RetainedVodArtifact>> {
        self.reacquire_expected_for_request(
            facts,
            shared,
            rendition,
            &rendition.recipe.retained_logical,
            budget,
        )
        .await
    }
    pub(super) fn acquire(&self, identity: &[u8; 32]) -> Option<Arc<RetainedVodArtifact>> {
        let mut state = self.state.lock().expect("retained registry lock");
        let entry = state.entries.get_mut(identity)?;
        if !entry.artifact.validated.load(Acquire) {
            return None;
        }
        entry.used = Instant::now();
        entry.idle_since = None;
        Some(Arc::clone(&entry.artifact))
    }

    pub(super) fn reserve(
        shared: &Arc<Shared>,
        rendition: &Rendition,
        rates: &plurx_core::output_measurement::CompleteOutputRates,
    ) -> Result<AssemblyReservation, AssemblyRefusal> {
        let preparation = rendition.preparation();
        let prepare_nonce = preparation.as_ref().map(|prepare| prepare.allowance.nonce);
        if preparation
            .as_ref()
            .is_some_and(|prepare| prepare.allowance.footprint().is_none())
        {
            tracing::debug!(target: "plurxd::vodserve", phase = "reserve", reason = "footprint_missing", "complete output assembly refused");
            return Err(AssemblyRefusal::Refused);
        }
        let mut state = shared
            .retained_artifacts
            .state
            .lock()
            .expect("retained registry lock");
        // One queued metadata clone at a time. Another rendition's assembly
        // is not a property of this output: defer, never refuse.
        if state.assembling {
            tracing::debug!(target: "plurxd::vodserve", phase = "reserve", reason = "assembly_busy", "complete output assembly refused");
            return Err(AssemblyRefusal::Busy);
        }
        let reserved = state
            .preparations
            .values()
            .try_fold(0_u64, |sum, cap| sum.checked_add(*cap))
            .ok_or_else(|| {
                tracing::debug!(target: "plurxd::vodserve", phase = "reserve", reason = "reserved_overflow", "complete output assembly refused");
                AssemblyRefusal::Refused
            })?;
        let own_cap = prepare_nonce
            .and_then(|nonce| state.preparations.get(&nonce).copied())
            .unwrap_or(0);
        let reserved = reserved
            .checked_sub(own_cap)
            .ok_or_else(|| {
                tracing::debug!(target: "plurxd::vodserve", phase = "reserve", reason = "own_cap_underflow", "complete output assembly refused");
                AssemblyRefusal::Refused
            })?;
        let refusal = if state.entries.contains_key(&rates.identity) {
            Some("identity_exists")
        } else if state.artifact_count() - usize::from(prepare_nonce.is_some()) >= MAX_ARTIFACTS {
            Some("artifact_limit")
        } else if prepare_nonce.is_some() && rates.wire_bytes > own_cap {
            Some("wire_exceeds_own_cap")
        } else if state
            .bytes
            .checked_add(state.cold_capacity)
            .and_then(|bytes| bytes.checked_add(reserved))
            .and_then(|bytes| bytes.checked_add(own_cap.max(rates.wire_bytes)))
            .is_none_or(|bytes| bytes > rendition.completed_cache_budget)
        {
            Some("completed_budget")
        } else {
            None
        };
        if let Some(reason) = refusal {
            tracing::debug!(target: "plurxd::vodserve", phase = "reserve", reason,
                own_cap, wire_bytes = rates.wire_bytes, registry_bytes = state.bytes,
                cold_capacity = state.cold_capacity, reserved_bytes = reserved,
                completed_budget = rendition.completed_cache_budget,
                artifact_count = state.artifact_count(), "complete output assembly refused");
            return Err(AssemblyRefusal::Refused);
        }
        let preparation_owner = preparation
            .as_ref()
            .map(|preparation| Arc::clone(&preparation.allowance));
        if preparation_owner
            .as_ref()
            .is_some_and(|storage| !storage.assembly_begin())
        {
            tracing::debug!(target: "plurxd::vodserve", phase = "reserve", reason = "storage_owner_not_ready", "complete output assembly refused");
            return Err(AssemblyRefusal::Refused);
        }
        state.bytes += rates.wire_bytes;
        if let Some(nonce) = prepare_nonce {
            state.preparations.insert(nonce, own_cap - rates.wire_bytes);
        }
        state.assembling = true;
        Ok(AssemblyReservation {
            shared: Arc::clone(shared),
            charge: rates.wire_bytes,
            staging: None,
            published: false,
            preparation_owner,
        })
    }

    /// A detached owner runs this after the completion callback releases all
    /// manifest locks. No cold create waits for this bounded link operation.
    /// Returns whether the artifact was published (or privately staged).
    pub(super) async fn assemble(
        &self,
        shared: &Shared,
        rendition: &Arc<Rendition>,
        observation: CompleteOutputObservation,
        mut reservation: AssemblyReservation,
        preparation: Option<Arc<super::copy_preparation::CopyPreparation>>,
    ) -> bool {
        let _source_pin = match crate::playback_cache::pin(rendition.dir.path()) {
            Ok(pin) => pin,
            Err(_) => return false,
        };
        let mut completion = PreparationAssemblyOutcome {
            preparation: preparation.clone(),
            completed: false,
        };
        // Queue behind a running collection or validation instead of giving
        // up: this owner is detached, and giving up here would fail a
        // completed full-title preparation for a momentary GC pass.
        let preparing = self.collector.lock().await;
        if !self.own_namespace(&shared.base).await {
            tracing::debug!(target: "plurxd::vodserve", phase = "namespace", reason = "ownership_unavailable", "complete output assembly refused");
            return false;
        }
        self.collect_orphans().await;
        let Ok(init_metadata) = tokio::fs::metadata(rendition.dir.path().join(INIT_NAME)).await
        else {
            tracing::debug!(target: "plurxd::vodserve", phase = "init_metadata", reason = "metadata_unavailable", "complete output assembly refused");
            return false;
        };
        let init_bytes = init_metadata.len();
        let manifest_charge = if rendition.recipe.retained_logical.is_some() {
            super::retained_manifest::MAX_MANIFEST
        } else {
            0
        };
        let Some(extra_charge) = init_bytes.checked_add(manifest_charge) else {
            tracing::debug!(target: "plurxd::vodserve", phase = "capacity", reason = "extra_charge_overflow", "complete output assembly refused");
            return false;
        };
        let Some(charge) = observation.rates.wire_bytes.checked_add(extra_charge) else {
            tracing::debug!(target: "plurxd::vodserve", phase = "capacity", reason = "charge_overflow", "complete output assembly refused");
            return false;
        };
        drop(preparing);
        {
            let mut state = self.state.lock().expect("retained registry lock");
            let Some(reserved) = state
                .preparations
                .values()
                .try_fold(0_u64, |sum, cap| sum.checked_add(*cap))
            else {
                tracing::debug!(target: "plurxd::vodserve", phase = "capacity", reason = "reserved_overflow", "complete output assembly refused");
                return false;
            };
            let transfer = reservation
                .preparation_owner
                .as_ref()
                .and_then(|storage| state.preparations.get(&storage.nonce).copied())
                .unwrap_or(0)
                .min(extra_charge);
            let refusal = if !state.startup_done {
                Some("startup_pending")
            } else if !state.orphans.is_empty() {
                Some("orphans_pending")
            } else if state
                .bytes
                .checked_add(state.cold_capacity)
                .and_then(|bytes| bytes.checked_add(reserved))
                .and_then(|bytes| bytes.checked_add(extra_charge - transfer))
                .is_none_or(|bytes| bytes > rendition.completed_cache_budget)
            {
                Some("completed_budget")
            } else {
                None
            };
            if let Some(reason) = refusal {
                tracing::debug!(target: "plurxd::vodserve", phase = "capacity", reason,
                    registry_bytes = state.bytes, cold_capacity = state.cold_capacity,
                    reserved_bytes = reserved, extra_charge, transfer,
                    completed_budget = rendition.completed_cache_budget,
                    startup_done = state.startup_done, orphan_count = state.orphans.len(),
                    "complete output assembly refused");
                return false;
            }
            if let Some(storage) = reservation.preparation_owner.as_ref() {
                let remaining = state
                    .preparations
                    .get_mut(&storage.nonce)
                    .expect("assembly owns scratch capacity");
                *remaining = remaining
                    .checked_sub(transfer)
                    .expect("exact capacity handoff");
            }
            state.bytes += extra_charge;
            reservation.charge = charge;
        }
        let id = uuid::Uuid::new_v4();
        let directory = shared.base.join(".retained").join(id.to_string());
        let artifact = Arc::new(RetainedVodArtifact {
            private_preparation_origin: std::sync::OnceLock::new(),
            id,
            observation,
            directory,
            #[cfg(target_os = "linux")]
            finite_output: None,
            #[cfg(target_os = "linux")]
            static_policy: None,
            charge,
            init_bytes,
            repair: Mutex::new(()),
            recipe_key: rendition.key.clone(),
            source_version: rendition
                .source
                .as_ref()
                .map_or(String::new(), |source| source.object_version().to_owned()),
            candidate: rendition.recipe.measured_candidate.clone(),
            audio_delivery: rendition.recipe.audio_delivery.clone(),
            durable: false,
            logical: rendition.recipe.retained_logical.clone(),
            validated: AtomicBool::new(true),
            sealed_identity: std::sync::OnceLock::new(),
        });
        if let Some(storage) = reservation.preparation_owner.as_ref() {
            storage.pin(Arc::clone(&artifact));
        }
        reservation.staging = Some(Arc::clone(&artifact));
        let result = self.link_complete(shared, rendition, &artifact).await;
        if let Err(error) = &result {
            tracing::debug!(target: "plurxd::vodserve", %error, artifact = %artifact.id,
                "complete retained artifact assembly unavailable");
        }
        if let Err(error) = &result {
            tracing::debug!(target: "plurxd::vodserve", phase = "link", reason = "io_failure", io_kind = ?error.kind(), "complete output assembly refused");
        }
        if let Some(preparation) = preparation {
            // The origin captured at offer time remains private until the
            // exact job settlement and post-statement source revalidation.
            // A revoked origin must never fall through to ordinary exposure.
            let linked = result.is_ok();
            let live = linked && preparation.live(rendition).await;
            let staged = live && preparation.stage(Arc::clone(&artifact));
            if staged {
                reservation.published = true;
                completion.completed = true;
            } else {
                let reason = if !linked {
                    "link_failed"
                } else if !live {
                    "preparation_not_live"
                } else {
                    "stage_refused"
                };
                tracing::debug!(target: "plurxd::vodserve", phase = "stage", reason, linked, live, staged, "complete output assembly refused");
            }
            preparation.progress.notify_waiters();
            return completion.completed;
        }
        let mut state = self.state.lock().expect("retained registry lock");
        if result.is_ok() {
            state.entries.insert(
                artifact.observation.rates.identity,
                RetainedEntry {
                    artifact,
                    used: Instant::now(),
                    idle_since: None,
                },
            );
            reservation.published = true;
        }
        reservation.published
    }

    /// A successful queue statement is historical evidence, not registry
    /// authority. Expose only the still-held private body after independent
    /// post-statement source, engine and complete observation checks.
    pub(super) async fn expose_prepared(
        &self,
        shared: &Arc<Shared>,
        rendition: &Arc<Rendition>,
        preparation: &super::copy_preparation::CopyPreparation,
        artifact: &Arc<RetainedVodArtifact>,
    ) -> Result<bool, String> {
        let gate = shared.rendition_build_gate(&rendition.key)?;
        let _gate = gate.lock_owned().await;
        let readers = rendition.readers.lock().await;
        if !readers.is_empty()
            || !preparation.publication_current(rendition)
            || !preparation
                .engine
                .is_current_with_executable(&preparation.executable)
                .await
            || !recipe_engine_is_current(&rendition.recipe).await
            || !rendition
                .output_measurement
                .lock()
                .expect("output measurement lock")
                .complete_observation()
                .is_some_and(|current| current == artifact.observation)
        {
            return Ok(false);
        }
        let Some(source_metadata) = manual_source_metadata(&rendition.recipe.file) else {
            return Ok(false);
        };
        Ok(preparation.publish_staged(rendition, artifact, |artifact| {
            let mut state = self.state.lock().expect("retained registry lock");
            let _ = artifact.private_preparation_origin.set(PreparedOrigin {
                _reservation: preparation.allowance.nonce,
                artifact_id: artifact.id,
                executable: preparation.executable.digest.clone(),
                engine: preparation.engine.digest.clone(),
                source_metadata,
            });
            // Scratch capacity and the artifact pin survive SQL exposure. Cleanup owns them.
            state.entries.insert(
                artifact.observation.rates.identity,
                RetainedEntry {
                    artifact,
                    used: Instant::now(),
                    idle_since: None,
                },
            );
        }))
    }

    async fn link_complete(
        &self,
        shared: &Shared,
        rendition: &Rendition,
        artifact: &Arc<RetainedVodArtifact>,
    ) -> io::Result<()> {
        fn trace_io(reason: &'static str, error: io::Error) -> io::Error {
            tracing::debug!(target: "plurxd::vodserve", phase = "link", reason, io_kind = ?error.kind(), "complete output assembly refused");
            error
        }
        let gate = shared
            .rendition_build_gate(&rendition.key)
            .map_err(io::Error::other)?;
        let _gate = gate.lock().await;
        let init = rendition.identity.lock().await.identity.clone();
        let _manifest = rendition.manifest.lock().await;
        if !recipe_engine_is_current(&rendition.recipe).await {
            return Err(trace_io("engine_before", io::ErrorKind::InvalidData.into()));
        }
        let valid = |reason: &'static str| {
            let open = !rendition.closed.load(Acquire);
            let source_current = open
                && rendition
                    .source
                    .as_ref()
                    .is_some_and(|source| source.unchanged_in_place());
            let init_matches = source_current
                && init
                    .as_ref()
                    .is_some_and(|init| init.served_init == artifact.observation.served_init);
            let observation_matches = init_matches
                && rendition
                    .output_measurement
                    .lock()
                    .expect("output measurement lock")
                    .complete_observation()
                    .is_some_and(|now| now == artifact.observation);
            if !observation_matches {
                tracing::debug!(target: "plurxd::vodserve", phase = "link", reason, open, source_current, init_matches, observation_matches, "complete output assembly refused");
            }
            observation_matches
        };
        if !valid("valid_before") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if !recipe_engine_is_current(&rendition.recipe).await {
            return Err(trace_io(
                "engine_recheck",
                io::ErrorKind::InvalidData.into(),
            ));
        }
        let lease = Arc::clone(artifact);
        tokio::task::spawn_blocking(move || {
            // If the async owner is canceled, the filesystem operation itself
            // retains a lease until settlement; GC cannot overtake it.
            std::fs::create_dir(&lease.directory)
        })
        .await
        .map_err(|error| trace_io("directory_task", io::Error::other(error)))?
        .map_err(|error| trace_io("directory_create", error))?;
        let versions = rendition
            .publication_versions
            .lock()
            .expect("publication versions lock")
            .clone();
        let actual_init_bytes = tokio::fs::metadata(rendition.dir.path().join(INIT_NAME))
            .await
            .map_err(|error| trace_io("init_metadata", error))?
            .len();
        if actual_init_bytes != artifact.init_bytes {
            tracing::debug!(target: "plurxd::vodserve", phase = "link", reason = "init_size", actual_bytes = actual_init_bytes, expected_bytes = artifact.init_bytes, "complete output assembly refused");
            return Err(io::ErrorKind::InvalidData.into());
        }
        retained_hard_link(
            artifact,
            rendition.dir.path().join(INIT_NAME),
            artifact.directory.join(INIT_NAME),
        )
        .await
        .map_err(|error| trace_io("init_link", error))?;
        if rendition.private_storage.is_some()
            && shared
                .hooks
                .get()
                .private_cleanup_failure("link_after_init")
        {
            return Err(trace_io(
                "injected_link_failure",
                io::ErrorKind::PermissionDenied.into(),
            ));
        }
        for (index, member) in artifact.observation.members.iter().enumerate() {
            if versions.get(index).copied().flatten() != Some(member.publication) {
                tracing::debug!(target: "plurxd::vodserve", phase = "link", reason = "member_version", member_index = index, "complete output assembly refused");
                return Err(io::ErrorKind::InvalidData.into());
            }
            let name = segment_name(index as u64);
            let source = rendition.dir.path().join(&name);
            let actual_bytes = tokio::fs::metadata(&source)
                .await
                .map_err(|error| trace_io("member_metadata", error))?
                .len();
            if actual_bytes != member.bytes {
                tracing::debug!(target: "plurxd::vodserve", phase = "link", reason = "member_size", member_index = index, actual_bytes, expected_bytes = member.bytes, "complete output assembly refused");
                return Err(io::ErrorKind::InvalidData.into());
            }
            retained_hard_link(artifact, source, artifact.directory.join(name))
                .await
                .map_err(|error| trace_io("member_link", error))?;
        }
        if !valid("valid_after") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let Some(logical) = rendition.recipe.retained_logical.clone() {
            let manifest =
                super::retained_manifest::ArtifactManifest::from_artifact(artifact, logical);
            let seal = manifest
                .seal()
                .map_err(|error| trace_io("manifest_seal", error))?;
            let bytes = serde_json::to_vec(&manifest)
                .map_err(io::Error::other)?
                .len() as u64;
            let reservation = crate::playback_cache::reserve(&artifact.directory, bytes).await?;
            let lease = Arc::clone(artifact);
            tokio::task::spawn_blocking(move || {
                manifest.commit(&lease.directory)?;
                if let Some(reservation) = reservation {
                    reservation.commit(bytes);
                }
                Ok::<_, io::Error>(())
            })
            .await
            .map_err(|error| trace_io("manifest_task", io::Error::other(error)))?
            .map_err(|error| trace_io("manifest_commit", error))?;
            artifact
                .sealed_identity
                .set(seal)
                .map_err(|_| trace_io("seal_already_set", io::ErrorKind::InvalidData.into()))?;
        }
        Ok(())
    }

    /// Reconcile one original finite S per existing maintenance pass. The
    /// compact cursor prevents a Store error or a hot reader from starving
    /// other entries; no growing selection Vec or second scheduler is needed.
    /// A successful changed/missing snapshot removes exposure only. Original
    /// readers and typed native/journal cleanup still precede any refund.
    #[cfg(target_os = "linux")]
    pub(super) async fn reconcile_static_policy(&self, store: &dyn plurx_core::store::Store) {
        let Ok(_collector) = self.collector.try_lock() else {
            return;
        };
        let selected = {
            let mut state = self.state.lock().expect("retained registry lock");
            let eligible = |entry: &&RetainedEntry| {
                entry.artifact.finite_output.is_some() && entry.artifact.static_policy.is_some()
            };
            let after = state
                .entries
                .iter()
                .filter(|(identity, entry)| {
                    eligible(entry)
                        && state
                            .static_policy_cursor
                            .is_none_or(|cursor| **identity > cursor)
                })
                .min_by_key(|(identity, _)| **identity)
                .or_else(|| {
                    state
                        .entries
                        .iter()
                        .filter(|(_, entry)| eligible(entry))
                        .min_by_key(|(identity, _)| **identity)
                })
                .map(|(identity, entry)| (*identity, Arc::clone(&entry.artifact)));
            if let Some((identity, _)) = &after {
                state.static_policy_cursor = Some(*identity);
            }
            after
        };
        let Some((_identity, artifact)) = selected else {
            return;
        };
        match artifact.static_policy_current(store).await {
            Ok(true) => {}
            Ok(false) => self.withdraw_static_policy(&artifact),
            Err(error) => {
                tracing::warn!(target: "plurxd::vodserve", %error, "static policy observation unavailable; original S remains charged");
            }
        }
    }

    /// Stop new lookups atomically against this exact original Arc. Current
    /// readers retain their rich owner; retirement uses the same typed queue.
    #[cfg(target_os = "linux")]
    pub(super) fn withdraw_static_policy(&self, artifact: &Arc<RetainedVodArtifact>) {
        let identity = artifact.observation.rates.identity;
        let mut state = self.state.lock().expect("retained registry lock");
        if artifact.finite_output.is_some()
            && state
                .entries
                .get(&identity)
                .is_some_and(|entry| Arc::ptr_eq(&entry.artifact, artifact))
        {
            let entry = state
                .entries
                .remove(&identity)
                .expect("same selected static entry");
            state.retired.push_back(entry.artifact);
        }
    }

    /// The single maintenance owner keeps failed cleanup charged. An artifact
    /// cannot be reacquired once moved from the index to the deletion queue.
    pub(super) async fn collect(&self, base: &Path) {
        let Ok(_collector) = self.collector.try_lock() else {
            return;
        };
        #[cfg(target_os = "linux")]
        self.collect_finite_closing().await;
        if !self.own_namespace(base).await {
            return;
        }
        self.collect_orphans().await;
        self.collect_rolling().await;
        {
            let mut state = self.state.lock().expect("retained registry lock");
            for entry in state.entries.values_mut() {
                if Arc::strong_count(&entry.artifact) == 1 {
                    entry.idle_since.get_or_insert_with(Instant::now);
                } else {
                    entry.idle_since = None;
                }
            }
            if state.retired.is_empty() {
                let idle = state
                    .entries
                    .iter()
                    .filter(|(_, entry)| {
                        entry
                            .idle_since
                            .is_some_and(|since| since.elapsed() >= SESSION_IDLE_TTL)
                    })
                    .min_by_key(|(_, entry)| entry.used)
                    .map(|(identity, _)| *identity);
                if let Some(identity) = idle {
                    let entry = state
                        .entries
                        .remove(&identity)
                        .expect("selected retained entry");
                    state.retired.push_back(entry.artifact);
                }
            }
        }
        let artifact = self
            .state
            .lock()
            .expect("retained registry lock")
            .retired
            .front()
            .cloned();
        let Some(artifact) = artifact else {
            return;
        };
        if Arc::strong_count(&artifact) != 2 {
            return;
        }
        #[cfg(target_os = "linux")]
        if artifact.finite_output.is_some() {
            self.retire_finite_artifact(artifact).await;
            return;
        }
        let result = remove_artifact_batch(&artifact.directory).await;
        match result {
            Ok(true) => {
                let mut state = self.state.lock().expect("retained registry lock");
                state.retired.pop_front();
                state.bytes = state.bytes.saturating_sub(artifact.charge);
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(target: "plurxd::vodserve", %error, artifact = %artifact.id, "retained artifact cleanup remains charged")
            }
        }
    }

    /// `Some` identifies an original finite S even when its aliases or
    /// collector are busy. Such a selection must never fall through to raw
    /// legacy namespace cleanup.
    #[cfg(target_os = "linux")]
    pub(super) async fn pressure_evict_finite(&self, path: &Path) -> Option<bool> {
        let selected = {
            let state = self.state.lock().expect("retained registry lock");
            state
                .entries
                .values()
                .map(|entry| &entry.artifact)
                .chain(state.retired.iter())
                .find(|artifact| artifact.directory == path && artifact.finite_output.is_some())
                .map(|artifact| (Arc::strong_count(artifact) == 1, Arc::clone(artifact)))
        };
        let (exclusive, artifact) = selected?;
        if !exclusive {
            return Some(false);
        }
        let Ok(_collector) = self.collector.try_lock() else {
            return Some(false);
        };
        {
            let mut state = self.state.lock().expect("retained registry lock");
            let identity = state.entries.iter().find_map(|(identity, entry)| {
                Arc::ptr_eq(&entry.artifact, &artifact).then_some(*identity)
            });
            if let Some(identity) = identity {
                let entry = state
                    .entries
                    .remove(&identity)
                    .expect("selected finite artifact");
                state.retired.push_back(entry.artifact);
            }
        }
        self.retire_finite_artifact(artifact).await;
        // The budget refreshes real inventory after every callback. Only the
        // original typed close below may alter S, never this path lookup.
        Some(false)
    }

    #[cfg(target_os = "linux")]
    async fn retire_finite_artifact(&self, artifact: Arc<RetainedVodArtifact>) {
        if Arc::strong_count(&artifact) != 2 {
            return;
        }
        let Some(output) = &artifact.finite_output else {
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        match output.prepare_eviction(deadline).await {
            Ok(ticket) => {
                let closing = FiniteArtifactClosing {
                    ticket: Arc::new(tokio::sync::Mutex::new(ticket)),
                    charge: artifact.charge,
                };
                // Install the same compact selector before dropping any rich
                // original owner. A cancelled waiter leaves it in this book.
                let removed = {
                    let mut state = self.state.lock().expect("retained registry lock");
                    let Some(index) = state
                        .retired
                        .iter()
                        .position(|entry| Arc::ptr_eq(entry, &artifact))
                    else {
                        return;
                    };
                    let removed = state.retired.remove(index);
                    state.finite_closing.push_back(closing);
                    removed
                };
                drop(removed);
                drop(artifact);
                self.collect_finite_closing().await;
            }
            Err(error) => {
                tracing::warn!(target: "plurxd::vodserve", %error, artifact = %artifact.id, "finite artifact eviction remains charged")
            }
        }
    }

    #[cfg(target_os = "linux")]
    async fn collect_finite_closing(&self) {
        let ticket = self
            .state
            .lock()
            .expect("retained registry lock")
            .finite_closing
            .front()
            .map(|entry| Arc::clone(&entry.ticket));
        let Some(ticket) = ticket else {
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        let result = ticket.lock().await.finish_retirement(deadline).await;
        match result {
            Ok(()) => {
                let mut state = self.state.lock().expect("retained registry lock");
                if let Some(finished) = state
                    .finite_closing
                    .pop_front_if(|entry| Arc::ptr_eq(&entry.ticket, &ticket))
                {
                    state.bytes = state.bytes.saturating_sub(finished.charge);
                }
            }
            Err(error) => {
                tracing::warn!(target: "plurxd::vodserve", %error, "finite artifact closure remains charged")
            }
        }
    }
}

async fn retained_hard_link(
    artifact: &Arc<RetainedVodArtifact>,
    source: PathBuf,
    destination: PathBuf,
) -> io::Result<()> {
    // Links add names, not a second copy of the payload. Both paths stay
    // pinned through the blocking operation; inventory deduplicates inodes.
    let source_pin = crate::playback_cache::pin(&source)?;
    let reservation = crate::playback_cache::reserve(&destination, 0).await?;
    let lease = Arc::clone(artifact);
    tokio::task::spawn_blocking(move || {
        let _lease = lease;
        let _source_pin = source_pin;
        std::fs::hard_link(source, destination)?;
        if let Some(reservation) = reservation {
            reservation.commit(0);
        }
        Ok(())
    })
    .await
    .map_err(io::Error::other)?
}

/// How long one collector tick may spend unlinking one directory. A batch of
/// 32 files per 30 s tick took about 56 minutes to release a two-hour rolling
/// title; this keeps each tick bounded without a second scheduler.
pub(super) const RETAINED_GC_TICK_BUDGET: Duration = Duration::from_millis(250);

/// [`remove_artifact_batch`] repeated until the directory is gone or the
/// deadline passes. `Ok(true)` only when the directory no longer exists.
pub(super) async fn remove_artifact_within(path: &Path, deadline: Instant) -> io::Result<bool> {
    if crate::playback_cache::is_pinned(path) {
        return Ok(false);
    }
    loop {
        if remove_artifact_batch(path).await? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
    }
}

async fn remove_artifact_batch(path: &Path) -> io::Result<bool> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) if !metadata.is_dir() || metadata.file_type().is_symlink() => {
            return Err(io::ErrorKind::InvalidData.into())
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    }
    let mut entries = tokio::fs::read_dir(path).await?;
    for _ in 0..RETAINED_GC_BATCH {
        let Some(entry) = entries.next_entry().await? else {
            tokio::fs::remove_dir(path).await?;
            return Ok(true);
        };
        let name = entry.file_name();
        let name = name.to_str().ok_or(io::ErrorKind::InvalidData)?;
        if name != INIT_NAME
            && planned_index(name).is_none()
            && name != super::retained_manifest::MANIFEST_NAME
            && name != ".complete.tmp"
            && !rolling_retained::owned_name(name)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if !entry.file_type().await?.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        tokio::fs::remove_file(entry.path()).await?;
    }
    Ok(false)
}

impl RetainedArtifactRegistry {
    pub(super) async fn pressure_candidates(
        &self,
        base: &Path,
    ) -> Vec<crate::playback_cache::CacheCandidate> {
        if self.own_namespace(base).await {
            self.collect_orphans().await;
        }
        let state = self.state.lock().expect("retained registry lock");
        let mut candidates = state
            .entries
            .values()
            .filter(|entry| Arc::strong_count(&entry.artifact) == 1)
            .map(|entry| crate::playback_cache::CacheCandidate {
                path: entry.artifact.directory.clone(),
                last_used: SystemTime::now()
                    .checked_sub(entry.used.elapsed())
                    .unwrap_or(UNIX_EPOCH),
            })
            .collect::<Vec<_>>();
        candidates.extend(
            state
                .retired
                .iter()
                .filter(|artifact| Arc::strong_count(artifact) == 1)
                .map(|artifact| crate::playback_cache::CacheCandidate {
                    path: artifact.directory.clone(),
                    last_used: UNIX_EPOCH,
                }),
        );
        candidates.extend(
            state
                .rolling
                .values()
                .filter(|entry| Arc::strong_count(&entry.artifact) == 1)
                .map(|entry| crate::playback_cache::CacheCandidate {
                    path: entry.artifact.directory.clone(),
                    last_used: UNIX_EPOCH,
                }),
        );
        candidates.extend(
            state
                .rolling_retired
                .iter()
                .filter(|artifact| Arc::strong_count(artifact) == 1)
                .map(|artifact| crate::playback_cache::CacheCandidate {
                    path: artifact.directory.clone(),
                    last_used: UNIX_EPOCH,
                }),
        );
        candidates
    }

    pub(super) async fn pressure_evict(
        &self,
        path: &Path,
        runtime: Option<&plurx_core::adaptive_resources::runtime::NodeResourceRuntime>,
    ) -> io::Result<bool> {
        #[cfg(target_os = "linux")]
        if let Some(result) = self.pressure_evict_finite(path).await {
            return Ok(result);
        }
        let Ok(_collector) = self.collector.try_lock() else {
            return Ok(false);
        };
        let artifact = {
            let mut state = self.state.lock().expect("retained registry lock");
            let identity = state.entries.iter().find_map(|(identity, entry)| {
                (entry.artifact.directory == path && Arc::strong_count(&entry.artifact) == 1)
                    .then_some(*identity)
            });
            if let Some(identity) = identity {
                let entry = state
                    .entries
                    .remove(&identity)
                    .expect("selected cache entry");
                state.retired.push_back(entry.artifact);
            }
            state
                .retired
                .iter()
                .find(|artifact| artifact.directory == path && Arc::strong_count(artifact) == 1)
                .cloned()
        };
        let Some(artifact) = artifact else {
            return self.pressure_evict_rolling(path, runtime).await;
        };
        if runtime.is_some_and(|runtime| runtime.protects_output_path(path)) {
            return Ok(false);
        }
        if !remove_artifact_within(path, Instant::now() + RETAINED_GC_TICK_BUDGET).await? {
            return Ok(false);
        }
        let mut state = self.state.lock().expect("retained registry lock");
        if let Some(index) = state
            .retired
            .iter()
            .position(|entry| Arc::ptr_eq(entry, &artifact))
        {
            state.retired.remove(index);
            state.bytes = state.bytes.saturating_sub(artifact.charge);
        }
        Ok(true)
    }
}

#[cfg(any(test, feature = "test-support"))]
mod attachment_fixture {
    use super::*;
    use crate::vodserve::copy_preparation_fixture::{
        media_file_at,
        retained_support::{bare_serve, synthetic_rendition},
    };

    pub(super) async fn durable_fixture() -> (
        tempfile::TempDir,
        Arc<VodServe>,
        Arc<Rendition>,
        crate::transcode::RetainedOutputFacts,
    ) {
        let (temp, serve, rendition, facts, _) = durable_fixture_with_candidate(false).await;
        (temp, serve, rendition, facts)
    }

    pub(super) async fn durable_fixture_with_candidate(
        encoded_candidate: bool,
    ) -> (
        tempfile::TempDir,
        Arc<VodServe>,
        Arc<Rendition>,
        crate::transcode::RetainedOutputFacts,
        SessionRequest,
    ) {
        use crate::vodgen::Sink;
        let temp = crate::test_tempdir().expect("durable fixture");
        let serve = bare_serve(temp.path());
        let mut rendition = synthetic_rendition(temp.path()).await;
        let source_path = temp.path().join("source.bin");
        tokio::fs::write(&source_path, b"exact durable source")
            .await
            .expect("source");
        let mut file = media_file_at(
            source_path,
            if encoded_candidate {
                plan_duration_ms(&rendition.plan)
            } else {
                10_000
            },
        );
        if encoded_candidate {
            file.audio_streams = vec![plurx_core::domain::AudioStream {
                stream_id: None,
                sample_entry: None,
                commentary: false,
                descriptions: false,
                profile: None,
                index: 0,
                codec: "aac".into(),
                channels: Some(2),
                sample_rate: Some(48_000),
                channel_layout: Some("stereo".into()),
                language: None,
                title: None,
                default: true,
            }];
        }
        let mut request = SessionRequest {
            split_audio: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            source_telemetry: None,
            speaker_atmos_source: None,
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            file_id: file.id,
            playback_id: "durable".into(),
            quality_catalog: None,
            request_id: None,
            control_sequence: None,
            automatic: false,
            previous_session_id: None,
            reopen_reason: None,
            kind: SessionKind::Copy {
                aac: false,
                preserve_dolby_vision: false,
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
            },
            start_seconds: 0.0,
            audio_index: None,
            audio_delivery: None,
            audio_claim: None,
            subtitle_burn: None,
            audio_offset_ms: 0,
            hdr10: false,
            presentation: crate::transcode::Presentation::Vod,
            block_budget_secs: None,
            transport: None,
        };
        if encoded_candidate {
            use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
            let digest = [42; 32];
            let candidate = QualityCandidate {
                processed_dv: false,
                id: CandidateId::for_recipe_digest(digest),
                recipe_digest: digest,
                route: CandidateRoute::Encode,
                normalized_geometry: true,
                width: 854,
                height: 480,
                target_height: 480,
                planned_codec: None,
                average_bps: None,
                peak_bps: None,
                grade: plurx_core::transcode::OutputGrade::Sdr,
                decoder_compatible: true,
                complete_cache: false,
                sustainable: true,
            };
            request.kind = SessionKind::Transcode { height: 480 };
            request.audio_claim = Some(plurx_core::playback::audio::canonical_producer_claim());
            request.candidate_context = Some(Box::new(
                crate::transcode::TranscodeManager::candidate_context(&candidate),
            ));
        }
        let mut resolved_request = request.clone();
        if encoded_candidate {
            let audio = plurx_core::playback::audio::resolve_program_audio(
                &file.audio_streams,
                &file.audio_equivalence,
                file.audio_streams.first(),
                &request.audio_claim.as_ref().expect("typed claim").profile(),
                plurx_core::playback::audio::AudioRoute::EncodedVod,
                file.audio_offset_ms,
            );
            resolved_request.audio_delivery = Some(audio);
        }
        let owned = Arc::get_mut(&mut rendition).expect("unshared rendition");
        if let Some(context) = request.candidate_context.as_ref() {
            owned.recipe.measured_candidate = Some(RetainedCandidateBinding {
                kind: request.kind,
                normalized_geometry: context.normalized_geometry,
                profile: context.profile,
                candidate_id: context.candidate_id,
                recipe_digest: context.recipe_digest,
                file_id: file.id,
                audio_index: request.audio_index,
                audio_offset_ms: request.audio_offset_ms,
                subtitle_burn: request.subtitle_burn,
                grade: context.grade,
                route: context.selected_candidate.route,
            });
            owned.recipe.audio_delivery = resolved_request.audio_delivery.clone();
        }
        owned.key = "a".repeat(64);
        owned.source = Some(
            crate::fragment_index_cluster::open_source_fence(&file, None)
                .await
                .expect("fence"),
        );
        owned.recipe.retained_logical =
            Some(super::super::retained_manifest::LogicalOutput::resolve(
                &resolved_request,
                None,
                &file,
                owned.recipe.video,
            ));
        owned.recipe.file = file;
        let init = b"actual retained fixture init";
        let digest = hex::encode(Sha256::digest(init));
        *owned.identity.get_mut() = IdentityState {
            identity: Some(InitIdentity {
                muxer_init: digest.clone(),
                served_init: digest,
                promotion: Default::default(),
            }),
            from_disk: false,
        };
        tokio::fs::write(rendition.dir.path().join(INIT_NAME), init)
            .await
            .expect("init");
        serve.shared.retained_artifacts.collect(temp.path()).await;
        let sink = RenditionSink {
            retirement: tokio_util::sync::CancellationToken::new(),
            shared: Arc::clone(&serve.shared),
            rendition: Arc::clone(&rendition),
            epoch: 0,
        };
        for index in 0..rendition.plan.len() {
            sink.materialize(index as u32, vec![index as u8; 1000 + index])
                .await
                .expect("actual sink commit");
        }
        sink.completed_output().await;
        let deadline = Instant::now() + Duration::from_secs(5);
        let artifact = loop {
            let rates = rendition
                .output_measurement
                .lock()
                .expect("measurement")
                .complete_rates()
                .expect("full coverage");
            if let Some(artifact) = serve.shared.retained_artifacts.acquire(&rates.identity) {
                break artifact;
            }
            assert!(Instant::now() < deadline, "assembly did not complete");
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let facts = artifact.facts();
        if encoded_candidate {
            // This fixture publishes real complete Sink bytes and source fences;
            // its private preparation authority is minted only inside the test.
            // It is a registry reuse regression, not encoded-media qualification.
            artifact
                .private_preparation_origin
                .set(PreparedOrigin {
                    _reservation: uuid::Uuid::new_v4(),
                    artifact_id: artifact.id,
                    executable: crate::ffmpeg::EncodedExecutable::capture()
                        .await
                        .expect("current executable")
                        .digest,
                    engine: crate::ffmpeg::EncodedEngine::capture(None)
                        .await
                        .expect("current engine")
                        .digest,
                    source_metadata: manual_source_metadata(&rendition.recipe.file)
                        .expect("source metadata"),
                })
                .expect("one private origin");
        }
        drop(artifact);
        drop(sink);
        (temp, serve, rendition, facts, request)
    }

    pub(super) async fn cached_session_fixture_for(
        start: Option<f64>,
    ) -> (
        tempfile::TempDir,
        Arc<VodServe>,
        Arc<Rendition>,
        crate::transcode::RetainedOutputFacts,
        Session,
        Option<SessionRequest>,
    ) {
        let (temp, serve, completed, facts, request) = if let Some(start) = start {
            let (temp, serve, completed, facts, mut request) =
                durable_fixture_with_candidate(true).await;
            request.start_seconds = start;
            (temp, serve, completed, facts, Some(request))
        } else {
            let (temp, serve, completed, facts) = durable_fixture().await;
            (temp, serve, completed, facts, None)
        };
        // A new attachment can have no live manifest bytes, even though its
        // independently verified immutable response covers the whole title.
        let mut fresh = synthetic_rendition(&temp.path().join("incoming")).await;
        let incoming = Arc::get_mut(&mut fresh).expect("new incoming rendition");
        incoming.key = if request.is_some() {
            "b".repeat(64)
        } else {
            // An ordinary non-durable attachment has no cross-recipe proof.
            completed.key.clone()
        };
        incoming.recipe.file = completed.recipe.file.clone();
        incoming.recipe.retained_logical = completed.recipe.retained_logical.clone();
        incoming.recipe.audio_delivery = completed.recipe.audio_delivery.clone();
        incoming.recipe.measured_candidate = completed.recipe.measured_candidate.clone();
        incoming.source = Some(
            crate::fragment_index_cluster::open_source_fence(&incoming.recipe.file, None)
                .await
                .expect("same held source"),
        );
        let artifact = if let Some(request) = request.as_ref() {
            let mut resolved = request.clone();
            resolved.audio_delivery = completed.recipe.audio_delivery.clone();
            let logical = super::super::retained_manifest::LogicalOutput::resolve(
                &resolved,
                None,
                &fresh.recipe.file,
                fresh.recipe.video,
            );
            assert!(
                Some(logical) == fresh.recipe.retained_logical,
                "70.841 seek changes demand, not the full zero-origin delivery tuple"
            );
            assert!(
                fresh
                    .output_measurement
                    .lock()
                    .expect("measurement")
                    .complete_rates()
                    .is_none(),
                "no fresh measurement shortcut"
            );
            assert!(
                request.start_seconds * 1000.0
                    < fresh.recipe.file.duration_ms.expect("full fixture source") as f64
            );
            assert!(entry_containing(&fresh.plan, request.start_seconds) > 0);
            assert!(
                fresh.readers.lock().await.is_empty(),
                "actual New acquisition precedes attachment"
            );
            serve
                .capture_retained_output(
                    RetainedOutputCapture::New,
                    &fresh,
                    &fresh.recipe.retained_logical,
                    request,
                    &fresh.recipe.file,
                    false,
                )
                .await
                .expect("first capture")
                .expect("actual private candidate acquired")
        } else {
            serve
                .shared
                .retained_artifacts
                .acquire_expected_for_request(
                    &facts,
                    &fresh.retained_probe(),
                    &fresh.recipe.retained_logical,
                )
                .expect("verified incoming cached attachment")
        };
        let session = Session {
            original_subtitle_catalog: true,
            adopted_reader: None,
            requested_audio_index: None,
            speaker_atmos_source: None,
            vod_copy_layout: None,
            encoded_projection: None,
            children: Vec::new(),
            parked_children: Vec::new(),
            #[cfg(target_os = "linux")]
            succession: None,
            root_admission: None,
            processed_reuse_scope: None,
            processed_reuse_seed: None,

            preferred_start_ms: None,
            passive_grant: None,
            rendition: Some(Arc::clone(&fresh)),
            retained_output: Some(artifact),
            rendition_key: fresh.key.clone(),
            client: None,
            file: Arc::new(fresh.recipe.file.clone()),
            playback_id: "cached-attachment".into(),
            user_name: "fixture".into(),
            item_title: "Fixture".into(),
            started_unix: 1,
            target_height: request.as_ref().map_or(360, |request| match request.kind {
                SessionKind::Transcode { height } => height,
                _ => 360,
            }),
            kind: request.as_ref().map_or(
                SessionKind::Copy {
                    aac: false,
                    preserve_dolby_vision: false,
                    convert_dolby_vision: false,
                    dual_layer_as_copied: false,
                },
                |request| request.kind,
            ),
            supersession_user: "fixture".into(),
            block_budget: Duration::from_secs(1),
            lifecycle: serve.shared.session_lifecycle("cached"),
            incarnation: Arc::new(()),
            last_touch: StdMutex::new(Instant::now()),
            delivery: Arc::new(crate::meter::Meter::default()),
            control: StdMutex::new(crate::playback_control::ControlState::default()),
            marker_destinations: Vec::new(),
            control_observed_at: None,
            placed_by: std::sync::OnceLock::new(),
            last_control_snapshot: None,
            control_end: None,
            control_end_snapshot: None,
            prepared_incarnation: None,
            #[cfg(target_os = "linux")]
            finite_session_slot: None,
            #[cfg(target_os = "linux")]
            finite_control_slot: None,
            terminal_cleanup: None,
            tombstone: None,
        };
        (temp, serve, fresh, facts, session, request)
    }

    pub(super) async fn post_attachment_output_facts_fixture() -> (
        tempfile::TempDir,
        Arc<VodServe>,
        crate::vodserve::VodHlsFacts,
        SessionRequest,
    ) {
        // Exercise the SAME New capture branch as FirstPreparation at 70.841s,
        // before any reader/Session exists. Bytes are synthetic Sink publications.
        let (temp, serve, rendition, _, mut session, request) =
            cached_session_fixture_for(Some(70.841)).await;
        let mut request = request.expect("actual first acquisition request");
        request.playback_id = "first-capture".into();
        session.playback_id = request.playback_id.clone();
        let at = entry_containing(&rendition.plan, 70.841);
        let reader = session.attachment_reader(at);
        assert_eq!(reader.frontier, at);
        assert!(reader.authority_only);
        rendition
            .readers
            .lock()
            .await
            .insert("00000000-0000-4000-8000-00000000cace".into(), reader);
        serve
            .shared
            .sessions
            .lock()
            .await
            .insert("00000000-0000-4000-8000-00000000cace".into(), session);
        let facts = serve
            .hls_facts("00000000-0000-4000-8000-00000000cace")
            .await
            .expect("actual cached post-attachment snapshot");
        (temp, serve, facts, request)
    }
}

#[cfg(test)]
mod tests {
    use super::attachment_fixture::{
        cached_session_fixture_for, durable_fixture, durable_fixture_with_candidate,
        post_attachment_output_facts_fixture,
    };
    use super::*;

    /// `repair_exact` is awaited beneath every segment and playlist answer.
    /// With its 64 KiB read buffer inline, each of those futures was over
    /// 70 KB, and the HLS playlist path alone put 1.3 MB of poll frames on an
    /// unoptimized build's stack.
    #[test]
    fn repair_exact_keeps_its_read_buffer_out_of_its_future() {
        fn future_size<A, B, C, D, E, F, Fut>(_: impl FnOnce(A, B, C, D, E, F) -> Fut) -> usize {
            std::mem::size_of::<Fut>()
        }
        let size = future_size(RetainedVodArtifact::repair_exact);
        assert!(size < 16 * 1024, "repair_exact future is {size} bytes");
    }

    #[tokio::test]
    async fn encoded_candidate_reuses_completed_output_with_resolved_claim_audio() {
        let (_temp, serve, rendition, facts, request) = durable_fixture_with_candidate(true).await;
        assert!(
            request.audio_delivery.is_none(),
            "ordinary encoded create is provisional"
        );
        let logical = &rendition.recipe.retained_logical;
        let reused = serve
            .shared
            .retained_artifacts
            .acquire_prepared_candidate(
                &rendition.retained_probe(),
                logical,
                &rendition.recipe.file,
                &request,
            )
            .await
            .expect("reuse exact server-resolved encoded audio");
        assert_eq!(reused.facts(), facts);
        let member = reused
            .open(
                Some(0),
                &Arc::new(crate::meter::Meter::default()),
                &serve.shared,
                &rendition,
                Duration::from_secs(1),
            )
            .await
            .expect("exact retained member");
        assert_eq!(member.len, 1000);
        assert!(member.etag.contains(&facts.artifact_id));

        let mut altered = request.clone();
        altered.audio_claim.as_mut().expect("claim").sinks[0].max_channels = 1;
        assert!(
            serve
                .shared
                .retained_artifacts
                .acquire_prepared_candidate(
                    &rendition.retained_probe(),
                    logical,
                    &rendition.recipe.file,
                    &altered
                )
                .await
                .is_none(),
            "changed route claim refuses"
        );
        altered = request.clone();
        altered.audio_offset_ms = 1;
        assert!(
            serve
                .shared
                .retained_artifacts
                .acquire_prepared_candidate(
                    &rendition.retained_probe(),
                    logical,
                    &rendition.recipe.file,
                    &altered
                )
                .await
                .is_none(),
            "changed source offset refuses"
        );
        altered = request.clone();
        altered.audio_delivery = Some(plurx_core::playback::audio::AudioDelivery {
            source_index: None,
            action: plurx_core::playback::audio::AudioAction::None,
            downmix: None,
            reason: "wrong retained snapshot".into(),
        });
        assert!(
            serve
                .shared
                .retained_artifacts
                .acquire_prepared_candidate(
                    &rendition.retained_probe(),
                    logical,
                    &rendition.recipe.file,
                    &altered
                )
                .await
                .is_none(),
            "explicit mismatched audio must not fallback"
        );
        let mut invalid = request.clone();
        invalid.audio_delivery = Some(plurx_core::playback::audio::AudioDelivery {
            source_index: None,
            action: plurx_core::playback::audio::AudioAction::Encode {
                codec: "aac".into(),
                channels: 0,
                layout: None,
                bitrate_kbps: 0,
                sample_rate: 0,
            },
            downmix: None,
            reason: "invalid issued snapshot".into(),
        });
        assert!(
            serve
                .shared
                .retained_artifacts
                .acquire_prepared_candidate(
                    &rendition.retained_probe(),
                    logical,
                    &rendition.recipe.file,
                    &invalid
                )
                .await
                .is_none(),
            "invalid explicit snapshot must not fallback"
        );
        let mut claimless = request.clone();
        claimless.audio_claim = None;
        assert!(
            serve
                .shared
                .retained_artifacts
                .acquire_prepared_candidate(
                    &rendition.retained_probe(),
                    logical,
                    &rendition.recipe.file,
                    &claimless
                )
                .await
                .is_none(),
            "missing snapshot cannot borrow authority without its typed claim"
        );
        let mut altered_logical = serde_json::to_value(logical).expect("logical");
        altered_logical["audio_delivery"] =
            serde_json::to_value(altered.audio_delivery).expect("wrong audio");
        let altered_logical = serde_json::from_value(altered_logical).expect("altered logical");
        assert!(
            serve
                .shared
                .retained_artifacts
                .acquire_prepared_candidate(
                    &rendition.retained_probe(),
                    &altered_logical,
                    &rendition.recipe.file,
                    &request
                )
                .await
                .is_none(),
            "wrong resolved audio refuses"
        );
    }

    async fn cached_session_fixture() -> (
        tempfile::TempDir,
        Arc<VodServe>,
        Arc<Rendition>,
        crate::transcode::RetainedOutputFacts,
        Session,
    ) {
        let (temp, serve, fresh, facts, session, _) = cached_session_fixture_for(None).await;
        (temp, serve, fresh, facts, session)
    }

    #[tokio::test]
    async fn failed_preparation_cleanup_does_not_end_replacement_owner() {
        let (_temp, serve, initial, _) = post_attachment_output_facts_fixture().await;
        let id = "00000000-0000-4000-8000-00000000cace";
        {
            let mut sessions = serve.shared.sessions.lock().await;
            let replacement = sessions.get_mut(id).expect("replacement");
            replacement.incarnation = Arc::new(());
        }
        let replacement = serve.hls_facts(id).await.expect("replacement facts");
        serve.end_for_owner(id, &initial.response_owner).await;
        assert!(
            serve
                .response_status_owner_is_current(id, &replacement.response_owner)
                .await
        );
        super::test_assert_sealed_cached_delivery(
            &serve,
            id,
            &replacement
                .response_owner
                .retained_output_facts()
                .expect("private proof"),
        )
        .await;
        serve.end_for_owner(id, &replacement.response_owner).await;
        assert!(serve.hls_facts(id).await.is_none());
    }

    #[tokio::test]
    async fn cached_attachment_serves_retained_bytes_without_driver_demand() {
        let (_temp, serve, fresh, facts, mut session) = cached_session_fixture().await;
        let owner = session.response_owner();
        let mut cached = session.attachment_reader(0);
        cached.accept_control(1, 33);
        fresh.readers.lock().await.insert("cached".into(), cached);
        let cached_wait = serve
            .shared
            .pool
            .register(
                WaitKey {
                    rendition: fresh.key.clone(),
                    index: 33,
                },
                "cached",
            )
            .expect("bounded accidental cached wait");
        {
            let readers = fresh.readers.lock().await;
            let manifest = fresh.manifest.lock().await;
            assert!(
                super::super::driver::playback_demands(
                    &serve.shared.pool,
                    &fresh,
                    &readers,
                    &manifest
                )
                .is_empty(),
                "neither cached frontier nor a cached waiter starts a producer"
            );
            assert_eq!(readers["cached"].control_sequence, Some(1));
            assert_eq!(readers["cached"].frontier, 33);
        }
        assert!(fresh.reader_windows().await.is_empty());
        let member = owner
            .retained_output
            .as_ref()
            .expect("response owns exact lease")
            .open(
                Some(0),
                &session.delivery,
                &serve.shared,
                &fresh,
                Duration::from_secs(1),
            )
            .await
            .expect("retained bytes remain available without a producer");
        assert_eq!(member.len, 1000);
        assert!(member.etag.contains(&facts.artifact_id));

        session.retained_output = None;
        fresh
            .readers
            .lock()
            .await
            .insert("ordinary".into(), session.attachment_reader(2));
        let ordinary_wait = serve
            .shared
            .pool
            .register(
                WaitKey {
                    rendition: fresh.key.clone(),
                    index: 2,
                },
                "ordinary",
            )
            .expect("ordinary missing media");
        {
            let readers = fresh.readers.lock().await;
            let manifest = fresh.manifest.lock().await;
            let demands = super::super::driver::playback_demands(
                &serve.shared.pool,
                &fresh,
                &readers,
                &manifest,
            );
            assert!(
                demands
                    .iter()
                    .any(|d| d.blocked_on == Some(2) && d.foreground),
                "an ordinary missing byte still demands production"
            );
            assert!(!demands.iter().any(|d| d.blocked_on == Some(33)));
        }
        fresh.detach_reader(&serve.shared.pool, "ordinary").await;
        fresh.detach_reader(&serve.shared.pool, "cached").await;
        drop(ordinary_wait);
        drop(cached_wait);
        {
            let readers = fresh.readers.lock().await;
            let manifest = fresh.manifest.lock().await;
            assert!(readers.is_empty());
            assert!(
                super::super::driver::playback_demands(
                    &serve.shared.pool,
                    &fresh,
                    &readers,
                    &manifest
                )
                .is_empty(),
                "actual detach retires every frontier and waiter"
            );
        }
    }

    #[tokio::test]
    async fn pressure_preserves_retained_reader_lease_then_releases_idle_names() {
        let (_temp, serve, rendition, facts) = durable_fixture().await;
        let artifact = serve
            .shared
            .retained_artifacts
            .acquire_expected(&facts, &rendition)
            .expect("artifact");
        let path = artifact.directory.clone();
        assert!(!serve
            .shared
            .retained_artifacts
            .pressure_evict(&path, None)
            .await
            .expect("reader protected"));
        assert!(path.join(INIT_NAME).exists());
        drop(artifact);
        // One ask may answer "not yet": a collector pass holds its lock, or the
        // removal outlives its tick on a busy machine. The budget asks again.
        tokio::time::timeout(Duration::from_secs(10), async {
            while !serve
                .shared
                .retained_artifacts
                .pressure_evict(&path, None)
                .await
                .expect("idle eviction")
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("an idle artifact is released");
        assert!(!path.exists());
        assert!(
            rendition.dir.path().join(INIT_NAME).exists(),
            "the source hardlink remains owned by its rendition"
        );
        assert!(serve
            .shared
            .retained_artifacts
            .acquire_expected(&facts, &rendition)
            .is_none());
    }

    #[tokio::test]
    async fn durable_manifest_commits_only_complete_exact_full_mux_observation() {
        let (_temp, serve, rendition, facts) = durable_fixture().await;
        let artifact = serve
            .shared
            .retained_artifacts
            .acquire_expected(&facts, &rendition)
            .expect("issued artifact");
        let manifest = super::super::retained_manifest::ArtifactManifest::read(&artifact.directory)
            .expect("atomic complete manifest");
        assert_eq!(
            manifest.observation().expect("recomputed reducer").rates,
            artifact.observation.rates
        );
        assert_eq!(
            manifest.origin.identity(),
            artifact.observation.rates.identity
        );
        assert!(manifest.matches(&rendition));
        let incomplete = artifact
            .directory
            .parent()
            .expect("namespace")
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&incomplete).expect("interrupted directory");
        std::fs::write(incomplete.join(".complete.tmp"), b"{partial").expect("crash residue");
        assert!(super::super::retained_manifest::ArtifactManifest::read(&incomplete).is_err());
        let mut incomplete_observation = PublishedOutputMeasurement::default();
        let init = rendition
            .identity
            .lock()
            .await
            .identity
            .clone()
            .expect("init");
        incomplete_observation.observe(
            &rendition,
            &init,
            0,
            0,
            artifact.observation.members[0].clone(),
        );
        incomplete_observation.complete(0, true);
        assert!(incomplete_observation.complete_observation().is_none());
    }

    #[tokio::test]
    async fn durable_manifest_refuses_paths_duplicates_bounds_and_contradictory_identity() {
        let (_temp, serve, rendition, facts) = durable_fixture().await;
        let artifact = serve
            .shared
            .retained_artifacts
            .acquire_expected(&facts, &rendition)
            .expect("artifact");
        let path = artifact
            .directory
            .join(super::super::retained_manifest::MANIFEST_NAME);
        let original = std::fs::read(&path).expect("manifest");
        let value: serde_json::Value = serde_json::from_slice(&original).expect("JSON");
        for altered in [
            {
                let mut v = value.clone();
                v["version"] = 2.into();
                v
            },
            {
                let mut v = value.clone();
                v["members"] = serde_json::json!([]);
                v
            },
            {
                let mut v = value.clone();
                v["origin"]["served_init"] = "not-a-digest".into();
                v
            },
            {
                let mut v = value.clone();
                v["id"] = uuid::Uuid::new_v4().to_string().into();
                v
            },
        ] {
            std::fs::write(&path, serde_json::to_vec(&altered).expect("encode"))
                .expect("negative fixture");
            assert!(
                super::super::retained_manifest::ArtifactManifest::read(&artifact.directory)
                    .is_err()
            );
        }
        let duplicate = format!(
            "{{\"version\":1,{}",
            std::str::from_utf8(&original)
                .expect("utf8")
                .trim_start_matches('{')
        );
        std::fs::write(&path, duplicate).expect("duplicate field");
        assert!(
            super::super::retained_manifest::ArtifactManifest::read(&artifact.directory).is_err()
        );
        std::fs::write(
            &path,
            vec![b' '; super::super::retained_manifest::MAX_MANIFEST as usize + 1],
        )
        .expect("bounded refusal fixture");
        assert!(
            super::super::retained_manifest::ArtifactManifest::read(&artifact.directory).is_err()
        );
        std::fs::write(&path, &original).expect("restore fixture");
        let mut manifest =
            super::super::retained_manifest::ArtifactManifest::read(&artifact.directory)
                .expect("original");
        manifest.origin.playlist = String::from_utf8(manifest.origin.playlist)
            .expect("playlist")
            .replace(&segment_name(0), "../outside.m4s")
            .into_bytes();
        assert!(manifest.observation().is_err());
    }

    /// A copy sealed with an older sample order, recorded or not, still resumes the
    /// session it was issued to, so an upgrade does not end that session. It
    /// is not offered to a new viewer, and any other difference still refuses.
    #[tokio::test]
    async fn a_copy_sealed_with_an_older_layout_only_resumes_an_issued_session() {
        for older in [None, Some("audio_first_v1")] {
            an_older_layout_only_resumes_an_issued_session(older).await;
        }
    }

    async fn an_older_layout_only_resumes_an_issued_session(older: Option<&str>) {
        let (temp, old, rendition, mut facts) = durable_fixture().await;
        let directory = old
            .shared
            .retained_artifacts
            .acquire_expected(&facts, &rendition)
            .expect("artifact")
            .directory
            .clone();
        let path = directory.join(super::super::retained_manifest::MANIFEST_NAME);
        drop(old);
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("manifest")).expect("JSON");
        let logical = manifest["logical"].as_object_mut().expect("logical fields");
        logical
            .remove("copy_layout")
            .expect("a copy records its layout");
        if let Some(older) = older {
            logical.insert("copy_layout".into(), older.into());
        }
        // The older build rounded each duration on its own.
        let older_playlist = rendition.plan.playlist().into_bytes();
        assert_ne!(older_playlist, rendition.playlist);
        manifest["origin"]["playlist"] =
            serde_json::to_value(&older_playlist).expect("older playlist");
        std::fs::write(&path, serde_json::to_vec(&manifest).expect("encode"))
            .expect("manifest of the older build");
        // The older build issued the identity of the manifest it sealed.
        facts.output_identity = hex::encode(
            super::super::retained_manifest::ArtifactManifest::read(&directory)
                .expect("older manifest")
                .seal()
                .expect("older seal"),
        );
        let requested = rendition.recipe.retained_logical.clone();
        let mut shifted = serde_json::to_value(&requested).expect("logical");
        shifted["audio_offset_ms"] = serde_json::json!(250);
        let shifted = serde_json::from_value(shifted).expect("different logical");

        let fresh = crate::vodserve::tests::bare_serve(temp.path());
        let registry = &fresh.shared.retained_artifacts;
        registry.collect(temp.path()).await;
        let budget = Duration::from_secs(5);
        assert!(registry
            .reacquire_expected_for_request(&facts, &fresh.shared, &rendition, &shifted, budget)
            .await
            .is_none());
        let artifact = registry
            .reacquire_expected_for_request(&facts, &fresh.shared, &rendition, &requested, budget)
            .await
            .expect("the issued session resumes");
        assert!(artifact.logical != requested, "a new viewer needs equality");
        let same = |requested: &_, playlist: &[u8]| {
            super::super::retained_manifest::same_playlist(
                (&artifact.logical, &older_playlist),
                (requested, playlist),
            )
        };
        assert!(same(&requested, &rendition.playlist));
        assert!(!same(&artifact.logical, &rendition.playlist));
        let moved = String::from_utf8(rendition.playlist.clone())
            .expect("playlist")
            .replacen("#EXTINF:", "#EXTINF:1", 1);
        assert!(!same(&requested, moved.as_bytes()), "a moved cut refuses");
        // The shared video of a split copy never had an order to record.
        let split =
            requested.map(super::super::retained_manifest::LogicalOutput::without_soundtrack);
        assert_eq!(artifact.logical == split, older.is_none());
    }

    #[tokio::test]
    async fn durable_reacquisition_ignores_the_dispatch_owner_of_the_sealed_tuple() {
        // A first preparation seals with its bound dispatch owner, while
        // recovery rebuilds the context from the durable catalog with no
        // owner. The bytes are the same, so the restart must still restore.
        let (temp, old, rendition, facts) = durable_fixture().await;
        drop(old);
        let sealed = rendition
            .recipe
            .retained_logical
            .clone()
            .expect("sealed logical tuple");
        let mut recovered = serde_json::to_value(&sealed).expect("logical");
        recovered["owner_node_id"] = match recovered["owner_node_id"] {
            serde_json::Value::Null => serde_json::json!("node-that-dispatched"),
            _ => serde_json::Value::Null,
        };
        let recovered: super::super::retained_manifest::LogicalOutput =
            serde_json::from_value(recovered).expect("recovered logical");
        let fresh = crate::vodserve::tests::bare_serve(temp.path());
        fresh.shared.retained_artifacts.collect(temp.path()).await;
        let artifact = fresh
            .shared
            .retained_artifacts
            .reacquire_expected_for_request(
                &facts,
                &fresh.shared,
                &rendition,
                &Some(recovered.clone()),
                Duration::from_secs(5),
            )
            .await
            .expect("owner-independent durable restore");
        assert_eq!(artifact.facts(), facts);
        drop(artifact);
        let sealed = serde_json::to_value(&recovered).expect("logical");
        let mut shifted = sealed.clone();
        shifted["audio_offset_ms"] = serde_json::json!(250);
        // A request that records no layout never resumes output that does.
        let mut unrecorded = sealed.clone();
        unrecorded
            .as_object_mut()
            .expect("logical fields")
            .remove("copy_layout")
            .expect("a copy records its layout");
        for (field, different) in [("audio offset", shifted), ("copy layout", unrecorded)] {
            let different = serde_json::from_value(different).expect("different logical");
            assert!(
                fresh
                    .shared
                    .retained_artifacts
                    .reacquire_expected_for_request(
                        &facts,
                        &fresh.shared,
                        &rendition,
                        &Some(different),
                        Duration::from_secs(5),
                    )
                    .await
                    .is_none(),
                "a different {field} still refuses"
            );
        }
    }

    #[tokio::test]
    async fn durable_artifact_lazy_reacquisition_validates_bytes_without_startup_scan() {
        let (temp, old, rendition, facts) = durable_fixture().await;
        let directory = old
            .shared
            .retained_artifacts
            .acquire_expected(&facts, &rendition)
            .expect("artifact")
            .directory
            .clone();
        drop(old);
        let fresh = crate::vodserve::tests::bare_serve(temp.path());
        fresh.shared.retained_artifacts.collect(temp.path()).await;
        let identity = super::super::retained_manifest::ArtifactManifest::read(&directory)
            .expect("manifest")
            .origin
            .identity();
        assert!(
            fresh.shared.retained_artifacts.acquire(&identity).is_none(),
            "metadata is not payload validation"
        );
        let artifact = fresh
            .shared
            .retained_artifacts
            .reacquire_expected(&facts, &fresh.shared, &rendition, Duration::from_secs(5))
            .await
            .expect("exact lazy restore");
        assert!(artifact.durable);
        assert!(
            artifact.candidate.is_none(),
            "old execution is not new proposal authority"
        );
        assert_eq!(artifact.facts(), facts);
        drop(artifact);
        drop(fresh);
        std::fs::write(directory.join(segment_name(0)), b"contradictory bytes")
            .expect("corruption");
        let refusing = crate::vodserve::tests::bare_serve(temp.path());
        assert!(refusing
            .shared
            .retained_artifacts
            .reacquire_expected(&facts, &refusing.shared, &rendition, Duration::from_secs(5))
            .await
            .is_none());
        assert!(refusing
            .shared
            .retained_artifacts
            .acquire(&identity)
            .is_none());
    }

    /// A lazy validation whose blocking read is still running (here: its slot
    /// is held, as a read hung past its timeout would hold it) pins only the
    /// validation slot. The collector stays free, so assembly and collection
    /// do not wait behind storage, and a second validation refuses at once
    /// instead of starting another blocked thread.
    #[tokio::test]
    async fn a_hung_lazy_validation_pins_its_slot_not_the_collector() {
        let (temp, old, rendition, facts) = durable_fixture().await;
        drop(old);
        let fresh = crate::vodserve::tests::bare_serve(temp.path());
        fresh.shared.retained_artifacts.collect(temp.path()).await;
        let hung = Arc::clone(&fresh.shared.retained_artifacts.validation)
            .try_lock_owned()
            .expect("the blocking slot is free");
        let started = Instant::now();
        assert!(fresh
            .shared
            .retained_artifacts
            .reacquire_expected(&facts, &fresh.shared, &rendition, Duration::from_secs(5))
            .await
            .is_none());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a second validation refuses instead of waiting for the hung one"
        );
        assert!(
            fresh.shared.retained_artifacts.collector.try_lock().is_ok(),
            "a hung validation never holds the collector assembly waits on"
        );
        drop(hung);
        let artifact = fresh
            .shared
            .retained_artifacts
            .reacquire_expected(&facts, &fresh.shared, &rendition, Duration::from_secs(5))
            .await
            .expect("validates once the slot is free");
        assert_eq!(artifact.facts(), facts);
        assert!(
            fresh.shared.retained_artifacts.collector.try_lock().is_ok(),
            "the awaiting request released the collector when it returned"
        );
    }

    #[tokio::test]
    async fn durable_validation_and_get_leases_block_gc_until_last_owner_releases() {
        let (temp, old, rendition, facts) = durable_fixture().await;
        drop(old);
        let fresh = crate::vodserve::tests::bare_serve(temp.path());
        fresh.shared.retained_artifacts.collect(temp.path()).await;
        let charged = fresh
            .shared
            .retained_artifacts
            .state
            .lock()
            .expect("registry")
            .bytes;
        assert!(
            charged > 0,
            "discovered bytes are charged before validation"
        );
        assert!(fresh
            .shared
            .retained_artifacts
            .reacquire_expected(&facts, &fresh.shared, &rendition, Duration::ZERO)
            .await
            .is_none());
        assert_eq!(
            fresh
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry")
                .bytes,
            charged
        );
        let artifact = fresh
            .shared
            .retained_artifacts
            .reacquire_expected(&facts, &fresh.shared, &rendition, Duration::from_secs(5))
            .await
            .expect("validated lease");
        let directory = artifact.directory.clone();
        let init = artifact
            .open(
                None,
                &Arc::new(crate::meter::Meter::default()),
                &fresh.shared,
                &rendition,
                Duration::from_secs(1),
            )
            .await
            .expect("private init GET");
        let media = artifact
            .open(
                Some(0),
                &Arc::new(crate::meter::Meter::default()),
                &fresh.shared,
                &rendition,
                Duration::from_secs(1),
            )
            .await
            .expect("private media GET");
        let identity = artifact.observation.rates.identity;
        drop(artifact);
        {
            let mut state = fresh
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry");
            state.entries.get_mut(&identity).expect("entry").idle_since =
                Some(Instant::now() - SESSION_IDLE_TTL);
        }
        fresh.shared.retained_artifacts.collect(temp.path()).await;
        assert!(
            directory.exists(),
            "init/media response leases protect the private incarnation"
        );
        drop(init);
        drop(media);
        {
            let mut state = fresh
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry");
            state.entries.get_mut(&identity).expect("entry").idle_since =
                Some(Instant::now() - SESSION_IDLE_TTL);
        }
        for _ in 0..4 {
            fresh.shared.retained_artifacts.collect(temp.path()).await;
        }
        assert!(
            !directory.exists(),
            "GC removes only the unleased incarnation"
        );
        assert_eq!(
            fresh
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry")
                .bytes,
            0
        );
    }

    #[tokio::test]
    async fn durable_content_seal_refuses_same_cost_body_and_logical_manifest_forgery() {
        let (temp, old, rendition, facts) = durable_fixture().await;
        let artifact = old
            .shared
            .retained_artifacts
            .acquire_expected(&facts, &rendition)
            .expect("sealed artifact");
        let directory = artifact.directory.clone();
        let path = directory.join(super::super::retained_manifest::MANIFEST_NAME);
        let original = std::fs::read(&path).expect("manifest");
        let mut value: serde_json::Value = serde_json::from_slice(&original).expect("JSON");
        let bytes = value["members"][0]["bytes"]
            .as_u64()
            .expect("actual member length") as usize;
        let forged_body = vec![99_u8; bytes];
        value["members"][0]["digest"] =
            serde_json::to_value(<[u8; 32]>::from(Sha256::digest(&forged_body))).expect("digest");
        std::fs::write(directory.join(segment_name(0)), forged_body)
            .expect("same-length contradictory body");
        std::fs::write(&path, serde_json::to_vec(&value).expect("encode"))
            .expect("contradictory manifest");
        let forged = super::super::retained_manifest::ArtifactManifest::read(&directory)
            .expect("structurally valid hint");
        assert_eq!(
            forged.origin.identity(),
            artifact.observation.rates.identity,
            "execution origin alone cannot bind members"
        );
        assert_eq!(
            forged.observation().expect("rates").rates,
            artifact.observation.rates,
            "same cost is not same bytes"
        );
        assert_ne!(
            hex::encode(forged.seal().expect("seal")),
            facts.output_identity
        );
        drop(artifact);
        drop(old);
        let fresh = crate::vodserve::tests::bare_serve(temp.path());
        assert!(fresh
            .shared
            .retained_artifacts
            .reacquire_expected(&facts, &fresh.shared, &rendition, Duration::from_secs(5))
            .await
            .is_none());
        drop(fresh);
        value["logical"]["audio_offset_ms"] = 17.into();
        std::fs::write(&path, serde_json::to_vec(&value).expect("encode"))
            .expect("forged logical facts");
        let forged = super::super::retained_manifest::ArtifactManifest::read(&directory)
            .expect("typed untrusted hint");
        assert_ne!(
            hex::encode(forged.seal().expect("seal")),
            facts.output_identity
        );
        assert!(!forged.matches(&rendition));
        let refusing = crate::vodserve::tests::bare_serve(temp.path());
        assert!(refusing
            .shared
            .retained_artifacts
            .reacquire_expected(&facts, &refusing.shared, &rendition, Duration::from_secs(5))
            .await
            .is_none());
    }

    async fn measured_cost_activity_fixture() -> (
        tempfile::TempDir,
        Arc<VodServe>,
        Arc<Rendition>,
        crate::transcode::RetainedOutputFacts,
        SessionRequest,
        plurx_core::playback::candidate::QualityCandidate,
    ) {
        let (temp, serve, rendition, facts, mut request) =
            durable_fixture_with_candidate(true).await;
        // Actual AAC producer delivery and Sink-completed hard-linked bytes;
        // advertised candidate rates cannot create the returned proof.
        request.audio_delivery = rendition.recipe.audio_delivery.clone();
        let candidate = request
            .candidate_context
            .as_ref()
            .expect("bound candidate")
            .selected_candidate
            .clone();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let assembling = serve
                    .shared
                    .retained_artifacts
                    .state
                    .lock()
                    .expect("registry")
                    .assembling;
                if !assembling {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("assembly reservation settled");
        let directory = temp.path().join(".retained").join(&facts.artifact_id);
        assert_eq!(
            tokio::fs::read(directory.join(INIT_NAME))
                .await
                .expect("retained init bytes"),
            b"actual retained fixture init"
        );
        assert!(rendition.plan.len() > 1, "nonzero fragment fixture");
        let last = rendition.plan.len() - 1;
        assert_eq!(
            tokio::fs::read(directory.join(segment_name(last as u64)))
                .await
                .expect("actual hard-linked complete body"),
            vec![last as u8; 1000 + last]
        );
        (temp, serve, rendition, facts, request, candidate)
    }

    #[tokio::test]
    async fn measured_candidate_cost_refreshes_use_then_retires_after_reads_stop() {
        let (temp, serve, rendition, facts, request, candidate) =
            measured_cost_activity_fixture().await;
        let registry = &serve.shared.retained_artifacts;
        let source = rendition.source.as_ref().expect("actual source fence");
        let directory = temp.path().join(".retained").join(&facts.artifact_id);
        assert!(directory.join(INIT_NAME).exists(), "real retained init");
        let charged = registry.test_capacity_snapshot();
        assert!(charged.0 > 0 && charged.3 == 1);
        registry.test_expire_artifact(&facts);
        let proof = serve
            .measured_candidate_cost(&candidate, &request, source)
            .expect("valid measured read renews the exact output");
        assert_eq!(proof.artifact_facts(), facts);
        assert!(proof.average_bps() > 0 && proof.rfc_peak_bps() > 0);
        drop(proof);
        registry.collect(temp.path()).await;
        assert!(
            directory.exists(),
            "renewed output survives collection without a held proof"
        );
        assert_eq!(
            registry.test_capacity_snapshot(),
            charged,
            "cost use adds no pin, charge, reservation or artifact"
        );
        let next = serve
            .measured_candidate_cost(&candidate, &request, source)
            .expect("real measured bytes remain available");
        assert_eq!(next.artifact_facts(), facts);
        let descriptor = next.public_descriptor();
        drop(next);
        registry.test_expire_artifact(&facts);
        serve.note_catalog_measurements_used(&[descriptor]);
        registry.collect(temp.path()).await;
        assert!(
            directory.exists(),
            "publishing a catalog measurement renews the exact output"
        );
        registry.test_expire_artifact(&facts);
        for _ in 0..4 {
            registry.collect(temp.path()).await;
        }
        assert!(
            !directory.exists(),
            "same idle TTL reclaims output after reads stop"
        );
        assert_eq!(registry.test_capacity_snapshot(), (0, 0, 0, 0));
        assert!(serve
            .measured_candidate_cost(&candidate, &request, source)
            .is_none());
    }

    #[tokio::test]
    async fn rejected_measured_candidate_reads_do_not_extend_retention() {
        use plurx_core::playback::candidate::CandidateRoute;
        let (temp, serve, rendition, facts, request, candidate) =
            measured_cost_activity_fixture().await;
        let registry = &serve.shared.retained_artifacts;
        let source = rendition.source.as_ref().expect("actual source fence");
        let directory = temp.path().join(".retained").join(&facts.artifact_id);
        registry.test_expire_artifact(&facts);
        let charged = registry.test_capacity_snapshot();
        let before = {
            let state = registry.state.lock().expect("registry");
            let entry = state.entries.values().next().expect("real artifact");
            (entry.used, entry.idle_since)
        };
        let mut wrong = request.clone();
        wrong
            .candidate_context
            .as_mut()
            .expect("context")
            .owner_node_id = Some("foreign-node".into());
        assert!(serve
            .measured_candidate_cost(&candidate, &wrong, source)
            .is_none());
        wrong = request.clone();
        wrong.audio_index = Some(7);
        assert!(serve
            .measured_candidate_cost(&candidate, &wrong, source)
            .is_none());
        wrong = request.clone();
        wrong.audio_delivery = None;
        assert!(serve
            .measured_candidate_cost(&candidate, &wrong, source)
            .is_none());
        wrong = request.clone();
        wrong.file_id += 1;
        assert!(serve
            .measured_candidate_cost(&candidate, &wrong, source)
            .is_none());
        let mut other = candidate.clone();
        other.decoder_compatible = false;
        assert!(serve
            .measured_candidate_cost(&other, &request, source)
            .is_none());
        other = candidate.clone();
        other.recipe_digest[31] ^= 1;
        assert!(serve
            .measured_candidate_cost(&other, &request, source)
            .is_none());
        other = candidate.clone();
        other.route = CandidateRoute::Remux;
        assert!(serve
            .measured_candidate_cost(&other, &request, source)
            .is_none());
        other = candidate.clone();
        other.grade = plurx_core::transcode::OutputGrade::Hdr10;
        assert!(serve
            .measured_candidate_cost(&other, &request, source)
            .is_none());
        let foreign_path = temp.path().join("other-source.bin");
        tokio::fs::write(&foreign_path, b"different actual source object bytes")
            .await
            .expect("foreign source bytes");
        let foreign_file = crate::vodserve::tests::media_file_at(foreign_path, 10_000);
        let foreign_source = crate::fragment_index_cluster::open_source_fence(&foreign_file, None)
            .await
            .expect("foreign source fence");
        assert!(serve
            .measured_candidate_cost(&candidate, &request, &foreign_source)
            .is_none());
        // Corrupt one scalar on an already real, completed artifact. It must
        // not produce or renew a proof; restoring it does not invent costs.
        let average = {
            let mut state = registry.state.lock().expect("registry");
            let entry = state.entries.values_mut().next().expect("real artifact");
            let artifact = Arc::get_mut(&mut entry.artifact).expect("sole registry owner");
            let actual = artifact.observation.rates.average_bps;
            artifact.observation.rates.average_bps = 0;
            actual
        };
        assert!(serve
            .measured_candidate_cost(&candidate, &request, source)
            .is_none());
        {
            let mut state = registry.state.lock().expect("registry");
            let entry = state.entries.values_mut().next().expect("real artifact");
            Arc::get_mut(&mut entry.artifact)
                .expect("no leaked rejected proof")
                .observation
                .rates
                .average_bps = average;
            assert_eq!(
                (entry.used, entry.idle_since),
                before,
                "rejected claims and invalid facts never touch recency or idle grace"
            );
        }
        assert_eq!(registry.test_capacity_snapshot(), charged);
        for _ in 0..4 {
            registry.collect(temp.path()).await;
        }
        assert!(
            !directory.exists(),
            "invalid reads do not prevent actual collection"
        );
        assert_eq!(registry.test_capacity_snapshot(), (0, 0, 0, 0));
    }

    #[tokio::test]
    async fn measured_candidate_cost_requires_complete_actual_audio_route_source_and_digest() {
        use crate::vodgen::Sink;
        use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
        let temp = crate::test_tempdir().expect("cost fixture");
        let serve = crate::vodserve::tests::bare_serve(temp.path());
        let mut rendition = crate::vodserve::tests::synthetic_rendition(temp.path()).await;
        let path = temp.path().join("source.bin");
        tokio::fs::write(&path, b"cost source")
            .await
            .expect("source");
        let file = crate::vodserve::tests::media_file_at(path, 10_000);
        let source = crate::fragment_index_cluster::open_source_fence(&file, None)
            .await
            .expect("source fence");
        let digest = [42; 32];
        let candidate_id = CandidateId::for_recipe_digest(digest);
        let audio = plurx_core::playback::audio::AudioDelivery {
            source_index: None,
            action: plurx_core::playback::audio::AudioAction::None,
            downmix: None,
            reason: "actual fixture producer has no audio".to_owned(),
        };
        let kind = SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        };
        let owned = Arc::get_mut(&mut rendition).expect("unshared");
        owned.source = Some(source);
        owned.recipe.file = file.clone();
        owned.recipe.audio_delivery = Some(audio.clone());
        // This unit supplies the private dispatch-attested binding. Production
        // can mint it only after the actual recipe equality check.
        owned.recipe.measured_candidate = Some(RetainedCandidateBinding {
            kind,
            normalized_geometry: true,
            profile: None,
            candidate_id,
            recipe_digest: digest,
            file_id: file.id,
            audio_index: None,
            audio_offset_ms: 0,
            subtitle_burn: None,
            grade: plurx_core::transcode::OutputGrade::Sdr,
            route: CandidateRoute::Remux,
        });
        let init = b"actual fixture init";
        let init_digest = hex::encode(Sha256::digest(init));
        *owned.identity.get_mut() = IdentityState {
            identity: Some(InitIdentity {
                muxer_init: init_digest.clone(),
                served_init: init_digest,
                promotion: Default::default(),
            }),
            from_disk: false,
        };
        tokio::fs::write(rendition.dir.path().join(INIT_NAME), init)
            .await
            .expect("init");
        serve.shared.retained_artifacts.collect(temp.path()).await;
        let candidate = QualityCandidate {
            processed_dv: false,
            id: candidate_id,
            recipe_digest: digest,
            route: CandidateRoute::Remux,
            planned_codec: None,
            normalized_geometry: true,
            width: 1280,
            height: 720,
            target_height: 720,
            average_bps: Some(u64::MAX),
            peak_bps: Some(u64::MAX),
            grade: plurx_core::transcode::OutputGrade::Sdr,
            decoder_compatible: true,
            complete_cache: true,
            sustainable: true,
        };
        let request = SessionRequest {
            split_audio: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            source_telemetry: None,
            speaker_atmos_source: None,
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            candidate_context: Some(Box::new(
                crate::transcode::TranscodeManager::candidate_context(&candidate),
            )),
            quality_catalog: None,
            file_id: file.id,
            playback_id: "cost-fixture".to_owned(),
            request_id: None,
            control_sequence: None,
            automatic: true,
            previous_session_id: None,
            reopen_reason: None,
            kind,
            start_seconds: 0.0,
            audio_index: None,
            audio_delivery: Some(audio),
            audio_claim: None,
            subtitle_burn: None,
            audio_offset_ms: 0,
            hdr10: false,
            presentation: crate::transcode::Presentation::Vod,
            block_budget_secs: None,
            transport: None,
        };
        let source = rendition.source.as_ref().expect("source");
        assert!(
            serve
                .measured_candidate_cost(&candidate, &request, source)
                .is_none(),
            "complete_cache and planned numbers are not measurement"
        );
        let (_, early_catalog) = serve.catalog_remux_costs(&candidate, &request, source);
        let sink = RenditionSink {
            retirement: tokio_util::sync::CancellationToken::new(),
            shared: Arc::clone(&serve.shared),
            rendition: Arc::clone(&rendition),
            epoch: 0,
        };
        for entry in 0..rendition.plan.len() {
            sink.materialize(entry as u32, vec![7; 1000 + entry])
                .await
                .expect("actual sink publication");
        }
        sink.completed_output().await;
        let deadline = Instant::now() + Duration::from_secs(5);
        let proof = loop {
            if let Some(proof) = serve.measured_candidate_cost(&candidate, &request, source) {
                break proof;
            }
            assert!(
                Instant::now() < deadline,
                "completed retained proof never issued"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(proof.average_bps() > 0 && proof.average_bps() < u64::MAX);
        assert!(proof.rfc_peak_bps() > 0 && proof.rfc_peak_bps() < u64::MAX);
        let descriptor = proof.public_descriptor();
        assert_eq!(descriptor.recipe_digest, digest);
        assert_eq!(descriptor.qualification, "complete_full_mux_rfc8216_v1");
        assert_eq!(descriptor.artifact_id, proof.artifact_facts().artifact_id);
        let (catalog_proof, current_catalog) =
            serve.catalog_remux_costs(&candidate, &request, source);
        assert!(
            early_catalog.is_empty(),
            "the earlier catalog missed late publication"
        );
        assert_eq!(current_catalog.len(), 1);
        assert!(current_catalog[0].canonical_audio);
        assert_eq!(
            current_catalog[0].output.artifact_id,
            descriptor.artifact_id
        );
        let catalog_descriptor = catalog_proof
            .expect("matched audio proof")
            .public_descriptor();
        assert_eq!(
            serde_json::to_value(catalog_descriptor).expect("encoded catalog proof"),
            serde_json::to_value(&descriptor).expect("encoded legacy proof"),
        );
        assert!(serve
            .shared
            .retained_artifacts
            .acquire_expected(&proof.artifact_facts(), &rendition)
            .is_some());
        let mut altered = request.clone();
        altered.audio_delivery = None;
        assert!(serve
            .measured_candidate_cost(&candidate, &altered, source)
            .is_none());
        altered = request.clone();
        altered.audio_index = Some(7);
        assert!(serve
            .measured_candidate_cost(&candidate, &altered, source)
            .is_none());
        altered = request.clone();
        altered.kind = SessionKind::Copy {
            aac: true,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        };
        assert!(serve
            .measured_candidate_cost(&candidate, &altered, source)
            .is_none());
        altered = request.clone();
        altered
            .candidate_context
            .as_mut()
            .expect("context")
            .owner_node_id = Some("other-node".to_owned());
        assert!(serve
            .measured_candidate_cost(&candidate, &altered, source)
            .is_none());
        let mut other_candidate = candidate.clone();
        other_candidate.route = CandidateRoute::Encode;
        assert!(serve
            .measured_candidate_cost(&other_candidate, &request, source)
            .is_none());
        other_candidate = candidate.clone();
        other_candidate.recipe_digest[31] ^= 1;
        assert!(serve
            .measured_candidate_cost(&other_candidate, &request, source)
            .is_none());
        let private = temp.path().join(".retained").join(&descriptor.artifact_id);
        serve.shared.retained_artifacts.collect(temp.path()).await;
        assert!(
            private.exists(),
            "held opaque proof pins the exact artifact"
        );
        drop(proof);
        // Registry publication precedes reservation release by a few
        // instructions. Wait for that actual assembly boundary, not a timer.
        for _ in 0..100 {
            if !serve
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry")
                .assembling
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        serve.shared.retained_artifacts.collect(temp.path()).await;
        let state = serve
            .shared
            .retained_artifacts
            .state
            .lock()
            .expect("registry");
        assert!(
            state.entries.values().all(|entry| entry
                .idle_since
                .is_some_and(|since| since.elapsed() < Duration::from_secs(1))),
            "idle grace starts after final proof release"
        );
    }

    #[tokio::test]
    async fn namespace_lease_unknown_orphans_and_preclone_reservations_fail_closed() {
        let temp = crate::test_tempdir().expect("namespace fixture");
        let serve = crate::vodserve::tests::bare_serve(temp.path());
        let rendition = crate::vodserve::tests::synthetic_rendition(temp.path()).await;
        serve.shared.retained_artifacts.collect(temp.path()).await;
        assert!(
            serve
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry")
                .startup_done
        );
        let other = crate::vodserve::tests::bare_serve(temp.path());
        other.shared.retained_artifacts.collect(temp.path()).await;
        assert!(
            other
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry")
                .namespace_owner
                .is_none(),
            "another owner never scans or deletes our namespace"
        );
        let rates = plurx_core::output_measurement::CompleteOutputRates {
            identity: [3; 32],
            wire_bytes: 1000,
            duration_micros: 1_000_000,
            average_bps: 8000,
            rfc_peak_bps: 8000,
            segment_burst_bps: 8000,
        };
        let reserved = RetainedArtifactRegistry::reserve(&serve.shared, &rendition, &rates)
            .expect("first reservation");
        assert!(
            matches!(
                RetainedArtifactRegistry::reserve(&serve.shared, &rendition, &rates),
                Err(AssemblyRefusal::Busy)
            ),
            "no second queued metadata clone; busy defers rather than refuses"
        );
        assert_eq!(
            serve
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry")
                .bytes,
            1000
        );
        drop(reserved);
        assert_eq!(
            serve
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry")
                .bytes,
            0,
            "no filesystem mutation releases reservation on cancellation"
        );
        assert!(
            !serve
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry")
                .assembling
        );
        drop(other);
        drop(serve);
        tokio::fs::write(
            temp.path().join(".retained").join("unknown-occupant"),
            b"must not delete",
        )
        .await
        .expect("unknown namespace occupant");
        let restored = crate::vodserve::tests::bare_serve(temp.path());
        restored
            .shared
            .retained_artifacts
            .collect(temp.path())
            .await;
        assert!(
            !restored
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry")
                .startup_done,
            "unknown bytes cannot silently become uncharged free capacity"
        );
        assert!(temp
            .path()
            .join(".retained")
            .join("unknown-occupant")
            .exists());
        #[cfg(unix)]
        {
            let symlink_fixture = crate::test_tempdir().expect("symlink fixture");
            let outside = crate::test_tempdir().expect("outside fixture");
            std::os::unix::fs::symlink(outside.path(), symlink_fixture.path().join(".retained"))
                .expect("symlink");
            let refused = crate::vodserve::tests::bare_serve(symlink_fixture.path());
            refused
                .shared
                .retained_artifacts
                .collect(symlink_fixture.path())
                .await;
            assert!(refused
                .shared
                .retained_artifacts
                .state
                .lock()
                .expect("registry")
                .namespace_owner
                .is_none());
            assert!(!outside.path().join(".owner.lock").exists());
        }
    }

    // ---- D3 (main-merge defects 2026-10-04): prompt, bounded release ------

    fn d3_rolling_tree(dir: &Path, segments: usize) {
        std::fs::create_dir_all(dir).expect("artifact dir");
        std::fs::write(dir.join("init.mp4"), b"init").expect("init");
        for index in 0..segments {
            std::fs::write(dir.join(format!("seg{index:05}.m4s")), [index as u8; 16])
                .expect("segment");
        }
    }

    #[tokio::test]
    async fn retired_rolling_directory_is_deleted_within_one_tick() {
        // A two-hour title is ~1,800 segments: at 32 files per 30 s tick
        // the old collector needed about 56 minutes to release it.
        //
        // What a tick releases is bounded by its deadline and by nothing
        // else. How many unlinks fit in `RETAINED_GC_TICK_BUDGET` is the
        // host's speed, not this code's (a loaded runner fits fewer than
        // 1,800), so neither half below races the budget: the first tick's
        // deadline is never reached and the second's has already passed.
        let temp = crate::test_tempdir().expect("tick");
        let dir = temp.path().join("artifact");
        d3_rolling_tree(&dir, 1_800);
        let unreached = Instant::now() + Duration::from_secs(3600);
        assert!(
            remove_artifact_within(&dir, unreached)
                .await
                .expect("bounded removal"),
            "a tick inside its budget releases a whole two-hour rolling artifact, \
             not one batch of it"
        );
        assert!(!dir.exists());

        d3_rolling_tree(&dir, 1_800);
        assert!(
            !remove_artifact_within(&dir, Instant::now())
                .await
                .expect("bounded removal"),
            "a tick past its budget stops with the directory still there"
        );
        let left = std::fs::read_dir(&dir).expect("kept directory").count();
        assert_eq!(
            left,
            1_801 - RETAINED_GC_BATCH,
            "a spent budget costs the one batch in hand, then the tick ends"
        );
    }

    #[tokio::test]
    async fn rolling_orphans_from_a_crash_are_swept_at_first_maintain() {
        let temp = crate::test_tempdir().expect("orphan");
        let orphan = temp
            .path()
            .join(".retained")
            .join(uuid::Uuid::new_v4().to_string());
        // A rolling collection's directory has no manifest: after a crash it
        // is an orphan, and retention is refused while any remain.
        let segments = 600;
        d3_rolling_tree(&orphan, segments);
        let serve = crate::vodserve::tests::bare_serve(temp.path());
        let mut files_remaining = segments + 1;
        // Every tick can remove one batch even when its clock budget is spent.
        // Allow the final tick to remove the empty directory itself.
        for _ in 0..=files_remaining / RETAINED_GC_BATCH {
            serve.shared.retained_artifacts.collect(temp.path()).await;
            if !orphan.exists() {
                break;
            }
            let remaining = std::fs::read_dir(&orphan)
                .expect("orphan directory")
                .count();
            assert!(
                remaining < files_remaining,
                "each maintenance tick sweeps the orphan"
            );
            assert_eq!(serve.retained_cleanup_pending(), 1);
            files_remaining = remaining;
        }
        assert!(
            !orphan.exists(),
            "bounded maintenance removes the crash-orphaned rolling directory"
        );
        assert_eq!(serve.retained_cleanup_pending(), 0);
    }
}
