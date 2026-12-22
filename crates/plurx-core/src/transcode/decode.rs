//! Pure decoder and renderer planning.
//!
//! This module deliberately does not spawn FFmpeg or read process environment.
//! Callers collect one bound [`DecodeFacts`] snapshot, one capability snapshot,
//! and one policy snapshot, then resolve exactly once. Command construction and
//! recipe identity consume the resulting [`ResolvedTranscode`] in the next
//! migration step; keeping resolution pure here makes that migration testable.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{
    EffectiveRateControl, Encoder, MacosProcessingAvailability, MacosProcessingContext,
    MacosProcessingGraph, MacosProcessingIdentity, MacosProcessingSelection, OutputGrade, Pipeline,
    SubtitleBurn, ToneMap, TranscodeOptions,
};
use crate::domain::{
    ContinuationDecodeRestriction, DecodeRestrictionError, DolbyVisionFacts, MediaFile, ScanType,
};

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
mod resolved_worker_wire;
#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
mod worker_wire;

const MAX_FACT_TOKEN_BYTES: usize = 128;
const MAX_METADATA_TEXT_BYTES: usize = 512;
const MAX_DECODER_NAME_BYTES: usize = 128;

/// Stable revision of the explicit legacy-preference extraction.
pub const LEGACY_DECODE_POLICY_REVISION: u32 = 1;
/// Stored-probe key for a persisted HEVC scan verdict
/// ([`DecodeFacts::with_stored_hevc_scan`]). Rescanning replaces the probe
/// JSON, so a verdict never outlives the source revision it described.
pub const HEVC_SCAN_PROBE_KEY: &str = "plurx_hevc_scan_v1";

/// Stable serialization contract for [`ResolvedTranscode::plan_digest`].
/// Changing the meaning or order of any fed field requires a revision bump.
///
/// 2 is what S-08 published on main: the frozen `deinterlace` decision entered
/// the digest there. S-07 independently drafted its `tone_map_peak` pair as 2
/// against the older main. Merged, the digest feeds both, so the serialization
/// is neither branch's 2 and takes the next number rather than reusing a
/// revision an already-shipped tree means something else by.
pub const RESOLVED_TRANSCODE_PLAN_VERSION: u32 = 3;

/// Semantic file-transcode deinterlace decision frozen into the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deinterlace {
    None,
    BwdifSendFrame,
}

/// Effective output signaling correction for a renderer that consumes HDR
/// static metadata without previously removing it from its SDR output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMetadataPolicy {
    ConsumedHdrStaticV1,
}

impl OutputMetadataPolicy {
    pub fn name(self) -> &'static str {
        match self {
            Self::ConsumedHdrStaticV1 => "consumed_hdr_static_v1",
        }
    }
}

/// Bounded content verification for a source whose container reports an
/// interlaced field order. `NotChecked` is the neutral value for progressive
/// and unknown sources; unavailable verification keeps the conservative flag
/// decision rather than silently discarding fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InterlaceVerdict {
    #[default]
    NotChecked,
    FlagConfirmed,
    FlagOverruled,
    IdetUnavailable,
}

impl InterlaceVerdict {
    pub fn name(self) -> &'static str {
        match self {
            Self::NotChecked => "not_checked",
            Self::FlagConfirmed => "flag_confirmed",
            Self::FlagOverruled => "flag_overruled",
            Self::IdetUnavailable => "idet_unavailable",
        }
    }
}

impl Deinterlace {
    pub fn for_scan_type(scan_type: ScanType) -> Self {
        match scan_type {
            ScanType::Interlaced(_) => Self::BwdifSendFrame,
            ScanType::Progressive | ScanType::Unknown => Self::None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::BwdifSendFrame => "bwdif:send_frame",
        }
    }
}

/// Where a plan's artifacts live when nothing enforces a health receipt over
/// them. Observation-only rollout keeps this identity, so a node that is
/// merely *watching* its decoders never writes under the qualified keys.
pub const UNQUALIFIED_ARTIFACT_NAMESPACE: &str = "decoder-plan-v1-unqualified";
/// Where a plan's artifacts live when the qualified receipt contract is
/// enforced over them. Nothing under this identity was produced without an
/// authenticated receipt permitting its reuse, which is the only thing the
/// name is allowed to mean.
///
/// The receipt schema version is part of the name, and the assertion below is
/// what keeps it that way. A build that cannot read a receipt refuses to reuse
/// the artifact carrying it, so if the two could disagree — one namespace,
/// two receipt versions — a rollback or a mixed-version cluster would find
/// rows it had produced, could not read, and could not replace: every request
/// refused, every retry refused the same way, and nothing to remove the row.
/// Naming the version makes that a key-space change instead, which is the one
/// shape this effort already knows how to survive.
pub const HEALTH_QUALIFIED_ARTIFACT_NAMESPACE: &str = "decoder-plan-v1-health-qualified-r1";
const _: () = assert!(
    super::health::PRODUCER_HEALTH_RECEIPT_VERSION == 1,
    "the qualified artifact namespace names the receipt version it can read; bump both together"
);

/// Which artifact identity a plan's output belongs to.
///
/// This is a *plan-time* decision and it has to stay one. It cannot be derived
/// from the health receipt: the receipt describes bytes this plan has not
/// produced yet, and a cache key that depended on it would depend on its own
/// contents. It also must not be derived from whether the running FFmpeg build
/// happens to have a diagnostic contract, because contract coverage is matched
/// on `binary_sha256` — two distribution builds of one FFmpeg version would
/// then compute two different cache keys for the same source and the same
/// encode, splitting a cluster's cache down the middle mid-upgrade.
///
/// What it is derived from is the effective qualification mode: an operator's
/// persisted request, bounded by what the node can actually do. Turning that
/// on rotates the key space once, deliberately, which is the cost the plan
/// document explicitly accepts. No migration may relabel an old artifact as
/// health-qualified without reprocessing it, and separate namespaces are how
/// that is enforced rather than promised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArtifactQualification {
    /// Observation only. Receipts are recorded; nothing refuses an artifact
    /// for what one says.
    #[default]
    Unqualified,
    /// The receipt contract is enforced over every artifact under this
    /// identity.
    HealthQualified,
}

impl ArtifactQualification {
    pub fn namespace(self) -> &'static str {
        match self {
            Self::Unqualified => UNQUALIFIED_ARTIFACT_NAMESPACE,
            Self::HealthQualified => HEALTH_QUALIFIED_ARTIFACT_NAMESPACE,
        }
    }

    /// Whether artifacts under this identity must present a receipt that
    /// permits their reuse.
    ///
    /// Exhaustive rather than a `matches!`, so that adding an identity is a
    /// compile error here. A mechanism whose purpose is refusing unverified
    /// artifacts must not default a new state to "no enforcement".
    pub fn enforces_receipt(self) -> bool {
        match self {
            Self::Unqualified => false,
            Self::HealthQualified => true,
        }
    }
}

/// The input decoder family, independent of the output encoder family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DecodeBackend {
    Software,
    VideoToolbox,
    Cuda,
    Qsv,
    Vaapi,
    V4l2Request,
}

impl DecodeBackend {
    pub fn name(self) -> &'static str {
        match self {
            Self::Software => "software",
            Self::VideoToolbox => "videotoolbox",
            Self::Cuda => "cuda",
            Self::Qsv => "qsv",
            Self::Vaapi => "vaapi",
            Self::V4l2Request => "v4l2_request",
        }
    }

    /// FFmpeg's method name, independently of the durable backend identity.
    pub fn hwaccel_method(self) -> &'static str {
        match self {
            Self::Software => "none",
            Self::V4l2Request => "drm",
            _ => self.name(),
        }
    }

    pub fn hardware_frame_format(self) -> Option<&'static str> {
        match self {
            Self::Software => None,
            Self::VideoToolbox => Some("videotoolbox_vld"),
            Self::Cuda => Some("cuda"),
            Self::Qsv => Some("qsv"),
            Self::Vaapi => Some("vaapi"),
            Self::V4l2Request => Some("drm_prime"),
        }
    }

    /// Shared by startup probes and production; optional implicit output is
    /// retained for the existing CUDA and VideoToolbox production paths.
    pub fn input_args(self, explicit_hardware_frames: bool) -> Vec<String> {
        let mut args = vec!["-hwaccel".into(), self.hwaccel_method().into()];
        if explicit_hardware_frames {
            if let Some(format) = self.hardware_frame_format() {
                args.extend(["-hwaccel_output_format".into(), format.into()]);
            }
        }
        args
    }

    /// Every backend, in declaration order.
    ///
    /// Exhaustiveness is not something the compiler can check about an array,
    /// so it is checked by a test that matches exhaustively over the variants:
    /// adding one fails to compile there, and the arm it makes you write is
    /// the reminder to extend this list and [`Self::parse`] with it.
    pub const ALL: [Self; 6] = [
        Self::Software,
        Self::VideoToolbox,
        Self::Cuda,
        Self::Qsv,
        Self::Vaapi,
        Self::V4l2Request,
    ];

    /// The exact inverse of [`Self::name`], and no more than that.
    ///
    /// A durable continuation restriction stores backend names as strings, so
    /// something has to turn one back into a backend. `None` is the only
    /// answer for a name this build does not know — never a default, never the
    /// nearest match, never a case-insensitive or trimmed match.
    ///
    /// **This inverts [`Self::name`], which is not the only string form this
    /// type has.** The `serde` derive renames variants to snake_case, so
    /// `VideoToolbox` serializes as `video_toolbox` while `name` spells it
    /// `videotoolbox`. Both are stored somewhere. A record whose backend field
    /// was filled from the serde form rather than from `name` will not parse
    /// here, and the round-trip test pins both spellings so that divergence
    /// stays deliberate rather than becoming a surprise at the writer.
    ///
    /// Deliberately not `FromStr`. The names are a stored wire vocabulary
    /// rather than a user-facing spelling, and a trait implementation invites
    /// `"Software".parse()` and `" software".parse()` to be expected to work.
    pub fn parse(name: &str) -> Option<Self> {
        // A string match, matching `Encoder::parse` and
        // `ProducerRecoveryState::parse`. An earlier draft used a search over
        // an array literal and claimed in its own comment that a new variant
        // would fail to compile here. It would not. `name` is an exhaustive
        // match, so the compiler forces a spelling to be *written* and never
        // forces it to be *readable* — which would leave a build refusing
        // records naming a backend it runs perfectly well.
        match name {
            "software" => Some(Self::Software),
            "videotoolbox" => Some(Self::VideoToolbox),
            "cuda" => Some(Self::Cuda),
            "qsv" => Some(Self::Qsv),
            "vaapi" => Some(Self::Vaapi),
            "v4l2_request" => Some(Self::V4l2Request),
            _ => None,
        }
    }
}

impl DecodeEvidence {
    /// Diagnostic spelling. Deliberately not part of `plan_digest` — see the
    /// comment where the other fields are fed.
    pub fn name(self) -> &'static str {
        match self {
            Self::Qualified => "qualified_selection",
            Self::Operational => "operational_selection",
            Self::LegacyUnverified => "legacy_unverified_selection",
        }
    }
}

/// Whether selection was supported by a qualified input probe or inherited
/// from the pre-plan routing policy during migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DecodeEvidence {
    Qualified,
    /// Startup decoded, transferred and encoded this class; no performance or health qualification.
    Operational,
    LegacyUnverified,
}

/// Capability inventory must not collapse advertised and exercised support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    Unavailable,
    Advertised,
    /// A bounded production-shaped probe succeeded, without a qualified envelope.
    Operational,
    Qualified,
    Rejected,
}

/// Proven input dynamic-range class. `None` on [`DecodeFacts`] remains
/// genuinely unknown; SDR is represented explicitly only when stream color
/// metadata proves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DynamicRangeClass {
    Sdr,
    Hdr10,
    Hdr10Plus,
    Hlg,
    DolbyVision,
}

impl DynamicRangeClass {
    pub fn name(self) -> &'static str {
        match self {
            Self::Sdr => "sdr",
            Self::Hdr10 => "hdr10",
            Self::Hdr10Plus => "hdr10plus",
            Self::Hlg => "hlg",
            Self::DolbyVision => "dolby_vision",
        }
    }

    fn is_hdr(self) -> bool {
        self != Self::Sdr
    }
}

/// Why one complete pipeline was selected. Display text is derived elsewhere;
/// these stable values are safe for identity and bounded diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DecodeReason {
    RendererRequirement,
    CompatibilityExclusion,
    OperatorSoftwareOverride,
    ContinuationRestriction,
    LegacyPreference,
    MeasuredPreference,
    CapabilityFallback,
}

/// Where decoded frames live before rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameDomain {
    SystemMemory,
    VideoToolbox,
    Cuda,
    DrmPrime,
    Qsv,
    Vaapi,
    Vulkan,
    OpenCl,
}

impl FrameDomain {
    fn name(self) -> &'static str {
        match self {
            Self::SystemMemory => "system_memory",
            Self::VideoToolbox => "videotoolbox",
            Self::Cuda => "cuda",
            Self::DrmPrime => "drm_prime",
            Self::Qsv => "qsv",
            Self::Vaapi => "vaapi",
            Self::Vulkan => "vulkan",
            Self::OpenCl => "opencl",
        }
    }
}

/// The validated handoff between the selected decoder and renderer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct DecodeSurfaceContract {
    decode_domain: FrameDomain,
    decoder_download_format: Option<String>,
    renderer_domain: FrameDomain,
    renderer_upload_format: Option<String>,
    renderer_download_format: Option<String>,
    encoder_upload_domain: Option<FrameDomain>,
    encoder_upload_format: Option<String>,
    required_side_data: bool,
}

impl DecodeSurfaceContract {
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = 0usize;
        for value in [
            self.decoder_download_format.as_ref(),
            self.renderer_upload_format.as_ref(),
            self.renderer_download_format.as_ref(),
            self.encoder_upload_format.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            bytes = bytes.checked_add(value.capacity())?;
        }
        Some(bytes)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        decode_domain: FrameDomain,
        decoder_download_format: Option<String>,
        renderer_domain: FrameDomain,
        renderer_upload_format: Option<String>,
        renderer_download_format: Option<String>,
        encoder_upload_domain: Option<FrameDomain>,
        encoder_upload_format: Option<String>,
        required_side_data: bool,
    ) -> Result<Self, PlanError> {
        for format in [
            decoder_download_format.as_deref(),
            renderer_upload_format.as_deref(),
            renderer_download_format.as_deref(),
            encoder_upload_format.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if format.is_empty()
                || format.len() > MAX_FACT_TOKEN_BYTES
                || !format
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                return Err(PlanError::InvalidFact("surface pixel format"));
            }
        }
        if encoder_upload_domain.is_some() != encoder_upload_format.is_some() {
            return Err(PlanError::InvalidFact("encoder surface upload"));
        }
        Ok(Self {
            decode_domain,
            decoder_download_format,
            renderer_domain,
            renderer_upload_format,
            renderer_download_format,
            encoder_upload_domain,
            encoder_upload_format,
            required_side_data,
        })
    }

    pub fn for_plan(
        backend: DecodeBackend,
        pipeline: Pipeline,
        facts: &DecodeFacts,
        encoder: Encoder,
        subtitle_rendering: SubtitleRendering,
    ) -> Self {
        surface_contract(backend, pipeline, facts, encoder, subtitle_rendering)
    }

    pub fn decode_domain(&self) -> FrameDomain {
        self.decode_domain
    }

    pub fn decoder_download_format(&self) -> Option<&str> {
        self.decoder_download_format.as_deref()
    }

    pub fn renderer_domain(&self) -> FrameDomain {
        self.renderer_domain
    }

    pub fn renderer_upload_format(&self) -> Option<&str> {
        self.renderer_upload_format.as_deref()
    }

    pub fn renderer_download_format(&self) -> Option<&str> {
        self.renderer_download_format.as_deref()
    }

    pub fn encoder_upload_domain(&self) -> Option<FrameDomain> {
        self.encoder_upload_domain
    }

    pub fn encoder_upload_format(&self) -> Option<&str> {
        self.encoder_upload_format.as_deref()
    }

    pub fn requires_side_data(&self) -> bool {
        self.required_side_data
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamSelectionProvenance {
    FirstPlayableVideo,
    ExplicitAbsoluteIndex,
}

/// A reduced, strictly positive rational.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Rational {
    numerator: u32,
    denominator: u32,
}

impl Rational {
    pub fn new(numerator: u32, denominator: u32) -> Option<Self> {
        if numerator == 0 || denominator == 0 {
            return None;
        }
        let divisor = gcd(numerator, denominator);
        Some(Self {
            numerator: numerator / divisor,
            denominator: denominator / divisor,
        })
    }

    pub fn numerator(self) -> u32 {
        self.numerator
    }

    pub fn denominator(self) -> u32 {
        self.denominator
    }
}

fn gcd(mut left: u32, mut right: u32) -> u32 {
    while right != 0 {
        let remainder = left % right;
        left = right;
        right = remainder;
    }
    left
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameRateProvenance {
    Average,
    Nominal,
    Variable,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FrameRate {
    value: Option<Rational>,
    provenance: FrameRateProvenance,
}

impl FrameRate {
    pub fn value(self) -> Option<Rational> {
        self.value
    }

    pub fn provenance(self) -> FrameRateProvenance {
        self.provenance
    }
}

/// Identity of the already-bound source used for both fact collection and
/// later execution. The caller computes this from its held-source contract.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct DecodeSourceIdentity(String);

impl DecodeSourceIdentity {
    pub fn from_sha256(value: impl Into<String>) -> Result<Self, PlanError> {
        let value = value.into();
        if value.len() != 64
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(PlanError::InvalidSourceIdentity);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Which source a cached artifact belongs to, in the one spelling every
/// producer can compute.
///
/// This is deliberately *not* [`DecodeSourceIdentity`]. That one fingerprints a
/// held descriptor — device, inode, ctime — and is the right answer to "are the
/// bytes I probed still the bytes I am about to encode?". It is the wrong answer
/// to "have we already made this?", because two producers looking at the same
/// film through different means compute different fingerprints for it. The
/// speculative producer holds a descriptor; live and offline resolution work
/// from the catalog row. Keying artifacts on the descriptor fingerprint gives
/// those paths disjoint key spaces for identical work: the producer fills the
/// cache forever and playback never hits it — which looks exactly like a cache
/// that is merely cold, and is the failure this module's header warns about.
///
/// So the artifact key uses the catalog's identity — file id, size, mtime —
/// which every path can compute from the row it already has, and which still
/// invalidates by mismatch: a replaced file changes size or mtime and simply
/// stops matching. Descriptor continuity is a separate question, answered
/// separately, and never mixed into this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecodeCacheIdentity(String);

impl DecodeCacheIdentity {
    pub fn requested_heap_bytes(&self) -> usize {
        self.0.capacity()
    }

    /// The catalog row's identity. Length-prefixed so that adjacent values
    /// cannot run together into another row's bytes.
    pub fn from_media_file(file: &MediaFile) -> Self {
        let mut digest = Sha256::new();
        for (name, value) in [
            ("file_id", file.id.to_string()),
            ("size", file.size.to_string()),
            ("mtime", file.mtime.to_string()),
        ] {
            digest.update((name.len() as u32).to_le_bytes());
            digest.update(name.as_bytes());
            digest.update((value.len() as u32).to_le_bytes());
            digest.update(value.as_bytes());
        }
        Self(hex::encode(digest.finalize()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// How a plan's facts were obtained, so that callers can refuse to claim more
/// than they proved.
///
/// Deliberately absent from [`ResolvedTranscode::plan_digest`]: a film measured
/// through a held descriptor and the same film measured from its catalog row
/// must name the same artifact, or the producer and the player stop sharing a
/// cache. What the binding governs is not identity but *trust* — whether a
/// caller may assert that the bytes it is about to serve are the bytes that
/// were measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanSourceBinding {
    /// The facts were read through a descriptor held across the measurement.
    DescriptorBound,
    /// The facts came from stored probe output identified by the catalog row.
    /// Correct for planning; not proof that the file has not since changed.
    CatalogRow,
}

/// Already-scanned source metadata that selective on-demand FFprobe output
/// cannot be trusted to reproduce on every supported build. Its digest enters
/// both the fact cache key and the resolved fact digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecodeCatalogMetadata {
    dynamic_range: Option<DynamicRangeClass>,
    hdr_format: Option<String>,
    dolby_vision: DolbyVisionFacts,
    max_cll: Option<u32>,
    mastering_max_luminance: Option<u32>,
    digest: String,
}

impl DecodeCatalogMetadata {
    /// Requested backing capacities; inline facts are part of the owning frame.
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        self.digest
            .capacity()
            .checked_add(self.hdr_format.as_ref().map_or(0, String::capacity))
    }

    pub fn from_media_file(file: &MediaFile) -> Result<Self, PlanError> {
        Self::new_with_luminance(
            file.hdr.as_deref(),
            file.hdr_format.as_deref(),
            file.dolby_vision,
            file.max_cll.and_then(|value| u32::try_from(value).ok()),
            file.mastering_max_luminance
                .and_then(|value| u32::try_from(value).ok()),
        )
    }

    pub fn new(
        dynamic_range: Option<&str>,
        hdr_format: Option<&str>,
        dolby_vision: DolbyVisionFacts,
    ) -> Result<Self, PlanError> {
        Self::new_with_luminance(dynamic_range, hdr_format, dolby_vision, None, None)
    }

    fn new_with_luminance(
        dynamic_range: Option<&str>,
        hdr_format: Option<&str>,
        dolby_vision: DolbyVisionFacts,
        max_cll: Option<u32>,
        mastering_max_luminance: Option<u32>,
    ) -> Result<Self, PlanError> {
        let mut dynamic_range = dynamic_range.map(parse_catalog_dynamic_range).transpose()?;
        let hdr_format = validated_optional_text(hdr_format, "catalog hdr format")?;
        if hdr_format
            .as_deref()
            .is_some_and(|value| value.to_ascii_lowercase().contains("hdr10+"))
        {
            dynamic_range = Some(DynamicRangeClass::Hdr10Plus);
        }
        if !dolby_vision.is_empty() {
            if !matches!(dolby_vision.profile, Some(4 | 5 | 7 | 8 | 9 | 10))
                || !dolby_vision
                    .level
                    .is_none_or(|level| (0..=13).contains(&level))
                || !dolby_vision
                    .bl_compat_id
                    .is_none_or(|id| (0..=6).contains(&id))
            {
                return Err(PlanError::InvalidFact("catalog dolby vision"));
            }
            if dynamic_range != Some(DynamicRangeClass::DolbyVision) {
                return Err(PlanError::ConflictingMetadata("dolby vision"));
            }
            let labelled_base = hdr_format.as_deref().and_then(|format| {
                if format.contains("HDR10-compatible") {
                    Some(DynamicRangeClass::Hdr10)
                } else if format.contains("HLG-compatible") {
                    Some(DynamicRangeClass::Hlg)
                } else {
                    None
                }
            });
            if dolby_vision.profile == Some(5) {
                if !dolby_vision.bl_compat_id.is_none_or(|id| id == 0) || labelled_base.is_some() {
                    return Err(PlanError::ConflictingMetadata("dolby compatibility"));
                }
            } else if let Some(compatibility_id) = dolby_vision.bl_compat_id {
                let typed_base = match compatibility_id {
                    1 | 6 => Some(DynamicRangeClass::Hdr10),
                    4 => Some(DynamicRangeClass::Hlg),
                    _ => None,
                };
                if labelled_base.is_some() && labelled_base != typed_base {
                    return Err(PlanError::ConflictingMetadata("dolby compatibility"));
                }
            }
        }
        let encoded = serde_json::to_vec(&(
            dynamic_range,
            hdr_format.as_deref(),
            dolby_vision,
            max_cll,
            mastering_max_luminance,
        ))
        .map_err(|_| PlanError::InvalidFact("catalog serialization"))?;
        Ok(Self {
            dynamic_range,
            hdr_format,
            dolby_vision,
            max_cll,
            mastering_max_luminance,
            digest: hex::encode(Sha256::digest(encoded)),
        })
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }
}

fn parse_catalog_dynamic_range(value: &str) -> Result<DynamicRangeClass, PlanError> {
    let value = value.trim();
    if value.len() > MAX_FACT_TOKEN_BYTES || value.chars().any(char::is_control) {
        return Err(PlanError::InvalidFact("catalog hdr"));
    }
    match value.to_ascii_lowercase().as_str() {
        "hdr10" => Ok(DynamicRangeClass::Hdr10),
        "hdr10plus" | "hdr10+" => Ok(DynamicRangeClass::Hdr10Plus),
        "hlg" => Ok(DynamicRangeClass::Hlg),
        "dolby_vision" => Ok(DynamicRangeClass::DolbyVision),
        _ => Err(PlanError::InvalidFact("catalog hdr")),
    }
}

fn validated_optional_text(
    value: Option<&str>,
    field: &'static str,
) -> Result<Option<String>, PlanError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.len() > MAX_METADATA_TEXT_BYTES || value.chars().any(char::is_control) {
        return Err(PlanError::InvalidFact(field));
    }
    Ok(Some(value.to_owned()))
}

/// Immutable input facts parsed from selective FFprobe JSON for one selected
/// absolute stream. Fields stay unknown when FFprobe cannot prove them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecodeFacts {
    input_video_stream: u32,
    selection_provenance: StreamSelectionProvenance,
    codec: Option<String>,
    profile: Option<String>,
    pixel_format: Option<String>,
    chroma_sampling: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    frame_rate: FrameRate,
    sample_aspect_ratio: Option<Rational>,
    rotation_degrees: Option<i32>,
    normalization_transform_known: bool,
    field_order: Option<String>,
    interlace_verdict: InterlaceVerdict,
    hevc_progressive_constraint: bool,
    bit_depth: Option<u8>,
    color_range: Option<String>,
    color_space: Option<String>,
    color_transfer: Option<String>,
    color_primaries: Option<String>,
    dynamic_range: Option<DynamicRangeClass>,
    hdr_format: Option<String>,
    dolby_vision: DolbyVisionFacts,
    max_cll: Option<u32>,
    mastering_max_luminance: Option<u32>,
    source_identity: DecodeSourceIdentity,
    binding: PlanSourceBinding,
    facts_digest: String,
}

/// What the measurement found, not how the measurement was made.
///
/// `input_video_stream` belongs here: it decides which bytes are encoded.
/// `selection_provenance` does not, and used to — the stored-probe route
/// resolves `FirstPlayableVideo` while the descriptor-bound route resolves
/// `ExplicitAbsoluteIndex`, so including it gave the player and the producer
/// disjoint key spaces for every file, exactly as the descriptor fingerprint
/// did. Two routes that agree on which stream to encode must agree on the
/// name of the result.
#[derive(Serialize)]
struct FactsDigest<'a> {
    input_video_stream: u32,
    codec: &'a Option<String>,
    profile: &'a Option<String>,
    pixel_format: &'a Option<String>,
    chroma_sampling: &'a Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    frame_rate: FrameRate,
    field_order: &'a Option<String>,
    bit_depth: Option<u8>,
    color_range: &'a Option<String>,
    color_space: &'a Option<String>,
    color_transfer: &'a Option<String>,
    color_primaries: &'a Option<String>,
    dynamic_range: Option<DynamicRangeClass>,
    hdr_format: &'a Option<String>,
    dolby_vision: DolbyVisionFacts,
    max_cll: Option<u32>,
    mastering_max_luminance: Option<u32>,
}

impl DecodeFacts {
    /// Dynamic String capacities retained by this immutable facts value.
    /// Inline fields and Arc/task/allocator overhead are counted separately by
    /// their actual owner; this is not a measured process-memory upper bound.
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self
            .source_identity
            .0
            .capacity()
            .checked_add(self.facts_digest.capacity())?;
        for value in [
            &self.codec,
            &self.profile,
            &self.pixel_format,
            &self.chroma_sampling,
            &self.field_order,
            &self.color_range,
            &self.color_space,
            &self.color_transfer,
            &self.color_primaries,
            &self.hdr_format,
        ] {
            bytes = bytes.checked_add(value.as_ref().map_or(0, String::capacity))?;
        }
        Some(bytes)
    }

    /// Parse the first non-attached video stream, preserving its absolute
    /// FFprobe index. Callers that selected a different stream pass its index
    /// to [`Self::from_ffprobe_json_at`].
    pub fn from_ffprobe_json(
        json: &Value,
        source_identity: DecodeSourceIdentity,
    ) -> Result<Self, PlanError> {
        Self::from_ffprobe_json_inner(json, source_identity, None, None)
    }

    /// Parse the first playable video stream and merge the source's retained
    /// typed HDR/Dolby facts. Contradictions refuse planning rather than
    /// letting a build-specific omission downgrade a known source.
    pub fn from_ffprobe_json_with_catalog(
        json: &Value,
        source_identity: DecodeSourceIdentity,
        catalog: &DecodeCatalogMetadata,
    ) -> Result<Self, PlanError> {
        Self::from_ffprobe_json_inner(json, source_identity, None, Some(catalog))
    }

    /// Parse one explicitly selected absolute video stream.
    pub fn from_ffprobe_json_at(
        json: &Value,
        source_identity: DecodeSourceIdentity,
        absolute_index: u32,
    ) -> Result<Self, PlanError> {
        Self::from_ffprobe_json_inner(json, source_identity, Some(absolute_index), None)
    }

    /// Parse one explicitly selected absolute video stream and merge catalog
    /// metadata already bound to that same stream. Explicit selection follows
    /// FFmpeg's stream specifier semantics exactly, including attached video.
    pub fn from_ffprobe_json_at_with_catalog(
        json: &Value,
        source_identity: DecodeSourceIdentity,
        absolute_index: u32,
        catalog: &DecodeCatalogMetadata,
    ) -> Result<Self, PlanError> {
        Self::from_ffprobe_json_inner(json, source_identity, Some(absolute_index), Some(catalog))
    }

    fn from_ffprobe_json_inner(
        json: &Value,
        source_identity: DecodeSourceIdentity,
        requested_index: Option<u32>,
        catalog: Option<&DecodeCatalogMetadata>,
    ) -> Result<Self, PlanError> {
        let streams = json
            .get("streams")
            .and_then(Value::as_array)
            .ok_or(PlanError::MissingVideoStream)?;
        let selected = streams.iter().find(|stream| {
            if stream.get("codec_type").and_then(Value::as_str) != Some("video") {
                return false;
            }
            // The default fact-selection contract chooses the first playable
            // stream. An explicit absolute index has already been resolved
            // from the command's stream specifier and must not silently skip
            // attached pictures, which FFmpeg counts as video streams.
            if requested_index.is_none() && attached_picture(stream) {
                return false;
            }
            requested_index.is_none_or(|wanted| stream_index(stream) == Some(wanted))
        });
        let selected = selected.ok_or(PlanError::MissingVideoStream)?;
        let input_video_stream = stream_index(selected).ok_or(PlanError::InvalidStreamIndex)?;
        let selection_provenance = if requested_index.is_some() {
            StreamSelectionProvenance::ExplicitAbsoluteIndex
        } else {
            StreamSelectionProvenance::FirstPlayableVideo
        };
        let codec = bounded_token(selected, "codec_name")?;
        let profile = bounded_token(selected, "profile")?;
        let pixel_format = bounded_token(selected, "pix_fmt")?;
        let chroma_sampling = pixel_format.as_deref().and_then(chroma_from_pixel_format);
        let width = positive_u32(selected, "width");
        let height = positive_u32(selected, "height");
        let frame_rate = parse_frame_rate(selected);
        let sample_aspect_ratio = selected
            .get("sample_aspect_ratio")
            .and_then(Value::as_str)
            .and_then(|value| {
                let (numerator, denominator) = value.split_once(':')?;
                Rational::new(numerator.parse().ok()?, denominator.parse().ok()?)
            });
        let rotation_degrees = parse_display_rotation(selected);
        let normalization_transform_known = pure_display_transform(selected, rotation_degrees);
        let field_order = bounded_token(selected, "field_order")?;
        let bit_depth = parse_bit_depth(selected, pixel_format.as_deref());
        let color_range = bounded_token(selected, "color_range")?;
        let color_space = bounded_token(selected, "color_space")?;
        let color_transfer = bounded_token(selected, "color_transfer")?;
        let color_primaries = bounded_token(selected, "color_primaries")?;
        let probed_dynamic_range = parse_dynamic_range(selected);
        let dynamic_range = merge_dynamic_range(probed_dynamic_range, catalog)?;
        let hdr_format = catalog.and_then(|metadata| metadata.hdr_format.clone());
        let dolby_vision =
            catalog.map_or_else(DolbyVisionFacts::default, |metadata| metadata.dolby_vision);
        let (probed_max_cll, probed_mastering_max_luminance) = parse_luminance(selected);
        let max_cll = merge_luminance(
            probed_max_cll,
            catalog.and_then(|metadata| metadata.max_cll),
            "max cll",
        )?;
        let mastering_max_luminance = merge_luminance(
            probed_mastering_max_luminance,
            catalog.and_then(|metadata| metadata.mastering_max_luminance),
            "mastering luminance",
        )?;
        let mut facts = Self {
            input_video_stream,
            selection_provenance,
            codec,
            profile,
            pixel_format,
            chroma_sampling,
            width,
            height,
            frame_rate,
            sample_aspect_ratio,
            rotation_degrees,
            normalization_transform_known,
            field_order,
            interlace_verdict: InterlaceVerdict::NotChecked,
            hevc_progressive_constraint: false,
            bit_depth,
            color_range,
            color_space,
            color_transfer,
            color_primaries,
            dynamic_range,
            hdr_format,
            dolby_vision,
            max_cll,
            mastering_max_luminance,
            source_identity,
            binding: PlanSourceBinding::CatalogRow,
            facts_digest: String::new(),
        };
        facts.facts_digest = facts.base_digest()?;
        Ok(facts)
    }

    fn base_digest(&self) -> Result<String, PlanError> {
        let digest_input = FactsDigest {
            input_video_stream: self.input_video_stream,
            codec: &self.codec,
            profile: &self.profile,
            pixel_format: &self.pixel_format,
            chroma_sampling: &self.chroma_sampling,
            width: self.width,
            height: self.height,
            frame_rate: self.frame_rate,
            field_order: &self.field_order,
            bit_depth: self.bit_depth,
            color_range: &self.color_range,
            color_space: &self.color_space,
            color_transfer: &self.color_transfer,
            color_primaries: &self.color_primaries,
            dynamic_range: self.dynamic_range,
            hdr_format: &self.hdr_format,
            dolby_vision: self.dolby_vision,
            max_cll: self.max_cll,
            mastering_max_luminance: self.mastering_max_luminance,
        };
        let encoded = serde_json::to_vec(&digest_input)
            .map_err(|_| PlanError::InvalidFact("serialization"))?;
        Ok(hex::encode(Sha256::digest(encoded)))
    }

    pub fn input_video_stream(&self) -> u32 {
        self.input_video_stream
    }

    pub fn selection_provenance(&self) -> StreamSelectionProvenance {
        self.selection_provenance
    }

    pub fn codec(&self) -> Option<&str> {
        self.codec.as_deref()
    }

    pub fn profile(&self) -> Option<&str> {
        self.profile.as_deref()
    }

    pub fn pixel_format(&self) -> Option<&str> {
        self.pixel_format.as_deref()
    }

    pub fn chroma_sampling(&self) -> Option<&str> {
        self.chroma_sampling.as_deref()
    }

    pub fn width(&self) -> Option<u32> {
        self.width
    }

    pub fn height(&self) -> Option<u32> {
        self.height
    }

    /// Measured sample aspect; missing/invalid probe metadata remains unknown.
    pub fn sample_aspect_ratio(&self) -> Option<Rational> {
        self.sample_aspect_ratio
    }

    /// A successfully selected FFprobe stream without rotation metadata is upright.
    /// Malformed or conflicting metadata remains unknown rather than guessed.
    pub fn rotation_degrees(&self) -> Option<i32> {
        self.rotation_degrees
    }

    /// Scalar rotation is insufficient to rule out reflection/shear. New
    /// normalized routes require a complete pure quarter-turn matrix proof.
    pub fn normalization_transform_known(&self) -> bool {
        self.normalization_transform_known
    }

    pub fn displayed_aspect(&self) -> Option<crate::playback::geometry::DisplayAspect> {
        let sar = self.sample_aspect_ratio?;
        crate::playback::geometry::DisplayAspect::from_source(
            self.width?,
            self.height?,
            Some((sar.numerator(), sar.denominator())),
            self.rotation_degrees,
        )
    }

    pub fn frame_rate(&self) -> FrameRate {
        self.frame_rate
    }

    /// The rate a rate-controlled plan encodes at: the standard cadence the
    /// measured rate stands for, as every other rung's frame grid has it, so
    /// rungs of one title can pair. Dolby Vision keeps the measured rate.
    pub(crate) fn planned_frame_rate(&self) -> Option<Rational> {
        let measured = self.frame_rate.value()?;
        if self.dolby_vision.profile.is_some() {
            return Some(measured);
        }
        super::nominal_cadence(f64::from(measured.numerator) / f64::from(measured.denominator))
            .and_then(|(numerator, denominator)| Rational::new(numerator, denominator))
            .or(Some(measured))
    }

    pub fn field_order(&self) -> Option<&str> {
        self.field_order.as_deref()
    }

    pub fn scan_type(&self) -> ScanType {
        if self.interlace_verdict == InterlaceVerdict::FlagOverruled
            || self.hevc_progressive_constraint
        {
            ScanType::Progressive
        } else {
            ScanType::from_field_order(self.field_order())
        }
    }

    /// Refine missing HEVC scan metadata from the same held source and parser.
    /// The selected absolute stream must match; a failed or contradictory
    /// configuration preserves the incumbent scan decision and facts digest.
    pub fn with_hevc_scan_metadata(self, document: &Value) -> Self {
        if self.codec() != Some("hevc")
            || self.scan_type() != ScanType::Unknown
            || self.field_order().is_some_and(|order| order != "unknown")
        {
            return self;
        }
        if Self::hevc_configuration_is_progressive(document, self.input_video_stream) {
            return self.mark_hevc_progressive();
        }
        self
    }

    pub(crate) fn hevc_configuration_is_progressive(document: &Value, absolute: u32) -> bool {
        let Some(streams) = document.get("streams").and_then(Value::as_array) else {
            return false;
        };
        let mut selected = streams.iter().filter(|stream| {
            stream_index(stream) == Some(absolute)
                && stream.get("codec_type").and_then(Value::as_str) == Some("video")
        });
        let Some(stream) = selected.next() else {
            return false;
        };
        selected.next().is_none() && super::hevc_scan::progressive_configuration(stream)
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(crate) fn with_verified_hevc_configuration(self, absolute: u32) -> Self {
        if absolute == self.input_video_stream
            && self.codec() == Some("hevc")
            && self.scan_type() == ScanType::Unknown
            && self.field_order().is_none_or(|order| order == "unknown")
        {
            return self.mark_hevc_progressive();
        }
        self
    }

    /// Apply a verdict that [`Self::with_hevc_scan_metadata`] reached on an
    /// earlier probe of the same source revision and persisted under
    /// [`HEVC_SCAN_PROBE_KEY`]. It needs the same missing scan metadata and
    /// the same absolute stream, and yields the same facts and digest, so a
    /// stored plan and a probed plan agree without probing again.
    pub fn with_stored_hevc_scan(self, document: &Value) -> Self {
        if self.codec() != Some("hevc")
            || self.scan_type() != ScanType::Unknown
            || self.field_order().is_some_and(|order| order != "unknown")
        {
            return self;
        }
        let Some(stored) = document.get(HEVC_SCAN_PROBE_KEY) else {
            return self;
        };
        let stream = stored
            .get("stream_index")
            .and_then(Value::as_u64)
            .and_then(|index| u32::try_from(index).ok());
        let progressive = stored
            .get("progressive_frame_only")
            .and_then(Value::as_bool)
            == Some(true);
        if stream != Some(self.input_video_stream) || !progressive {
            return self;
        }
        self.mark_hevc_progressive()
    }

    /// The persisted form of a progressive verdict this probe reached, if any.
    pub fn hevc_scan_evidence(&self) -> Option<Value> {
        self.hevc_progressive_constraint.then(|| {
            serde_json::json!({
                "stream_index": self.input_video_stream,
                "progressive_frame_only": true,
            })
        })
    }

    fn mark_hevc_progressive(mut self) -> Self {
        self.hevc_progressive_constraint = true;
        self.facts_digest = hevc_progressive_digest(&self.facts_digest);
        self
    }

    pub fn interlace_verdict(&self) -> InterlaceVerdict {
        self.interlace_verdict
    }

    /// Bind a descriptor-based content verdict into both the facts and their
    /// stable identity. The existing digest already commits every parsed
    /// field, so hashing it with the bounded verdict is equivalent to adding
    /// that verdict as the final digest member without reserializing facts.
    pub fn with_interlace_verdict(mut self, verdict: InterlaceVerdict) -> Self {
        self.interlace_verdict = verdict;
        self.facts_digest = interlace_digest(&self.facts_digest, verdict);
        self
    }

    pub fn bit_depth(&self) -> Option<u8> {
        self.bit_depth
    }

    pub fn dynamic_range(&self) -> Option<&str> {
        self.dynamic_range.map(DynamicRangeClass::name)
    }

    pub fn dynamic_range_class(&self) -> Option<DynamicRangeClass> {
        self.dynamic_range
    }

    pub fn is_hdr(&self) -> bool {
        self.dynamic_range.is_some_and(DynamicRangeClass::is_hdr)
    }

    fn routing_dynamic_range(&self) -> Option<&'static str> {
        match self.dynamic_range {
            Some(DynamicRangeClass::DolbyVision) if self.dolby_vision.profile == Some(5) => {
                Some(DynamicRangeClass::DolbyVision.name())
            }
            Some(DynamicRangeClass::DolbyVision) => match self.dolby_vision.bl_compat_id {
                Some(1 | 6) => Some(DynamicRangeClass::Hdr10.name()),
                Some(4) => Some(DynamicRangeClass::Hlg.name()),
                Some(_) => Some(DynamicRangeClass::DolbyVision.name()),
                None if self.dolby_vision.is_empty()
                    && self
                        .hdr_format
                        .as_deref()
                        .is_some_and(|format| format.contains("HDR10-compatible")) =>
                {
                    Some(DynamicRangeClass::Hdr10.name())
                }
                None if self.dolby_vision.is_empty()
                    && self
                        .hdr_format
                        .as_deref()
                        .is_some_and(|format| format.contains("HLG-compatible")) =>
                {
                    Some(DynamicRangeClass::Hlg.name())
                }
                _ => Some(DynamicRangeClass::DolbyVision.name()),
            },
            Some(dynamic_range) if dynamic_range.is_hdr() => Some(dynamic_range.name()),
            _ => None,
        }
    }

    fn requires_dolby_rpu_processing(&self) -> bool {
        self.dynamic_range == Some(DynamicRangeClass::DolbyVision)
            && self.routing_dynamic_range() == Some(DynamicRangeClass::DolbyVision.name())
    }

    pub fn color_range(&self) -> Option<&str> {
        self.color_range.as_deref()
    }

    pub fn color_space(&self) -> Option<&str> {
        self.color_space.as_deref()
    }

    pub fn color_transfer(&self) -> Option<&str> {
        self.color_transfer.as_deref()
    }

    pub fn color_primaries(&self) -> Option<&str> {
        self.color_primaries.as_deref()
    }

    pub fn hdr_format(&self) -> Option<&str> {
        self.hdr_format.as_deref()
    }

    pub fn dolby_vision(&self) -> DolbyVisionFacts {
        self.dolby_vision
    }

    pub fn max_cll(&self) -> Option<u32> {
        self.max_cll
    }

    pub fn mastering_max_luminance(&self) -> Option<u32> {
        self.mastering_max_luminance
    }

    pub fn source_identity(&self) -> &DecodeSourceIdentity {
        &self.source_identity
    }

    pub fn binding(&self) -> PlanSourceBinding {
        self.binding
    }

    /// Mark facts that were read through a descriptor held across the
    /// measurement. Only the bound collector may say this, and it says it at
    /// the one place that holds the descriptor.
    #[must_use]
    pub fn descriptor_bound(mut self) -> Self {
        self.binding = PlanSourceBinding::DescriptorBound;
        self
    }

    pub fn facts_digest(&self) -> &str {
        &self.facts_digest
    }
}

fn hevc_progressive_digest(digest: &str) -> String {
    let encoded = serde_json::to_vec(&(digest, "hevc_progressive_frame_only_v1"))
        .expect("HEVC scan evidence serialization is infallible");
    hex::encode(Sha256::digest(encoded))
}

fn interlace_digest(digest: &str, verdict: InterlaceVerdict) -> String {
    let encoded = serde_json::to_vec(&(digest, verdict))
        .expect("interlace verdict serialization is infallible");
    hex::encode(Sha256::digest(encoded))
}

fn parse_luminance(stream: &Value) -> (Option<u32>, Option<u32>) {
    let mut max_cll = None;
    let mut mastering_max_luminance = None;
    for side_data in stream
        .get("side_data_list")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match side_data.get("side_data_type").and_then(Value::as_str) {
            Some(kind) if kind.contains("Content light level") => {
                max_cll = side_data
                    .get("max_content")
                    .and_then(|value| {
                        value
                            .as_u64()
                            .or_else(|| value.as_str()?.parse::<u64>().ok())
                    })
                    .and_then(|value| u32::try_from(value).ok())
                    .filter(|value| *value > 0);
            }
            Some(kind) if kind.contains("Mastering display metadata") => {
                mastering_max_luminance = side_data
                    .get("max_luminance")
                    .and_then(Value::as_str)
                    .and_then(|value| value.split_once('/'))
                    .and_then(|(numerator, denominator)| {
                        let numerator = numerator.parse::<u64>().ok()?;
                        let denominator = denominator.parse::<u64>().ok()?;
                        (denominator > 0).then_some(numerator / denominator)
                    })
                    .and_then(|value| u32::try_from(value).ok())
                    .filter(|value| *value > 0);
            }
            _ => {}
        }
    }
    (max_cll, mastering_max_luminance)
}

fn merge_luminance(
    probed: Option<u32>,
    catalog: Option<u32>,
    field: &'static str,
) -> Result<Option<u32>, PlanError> {
    match (probed, catalog) {
        (Some(probed), Some(catalog)) if probed != catalog => {
            Err(PlanError::ConflictingMetadata(field))
        }
        (Some(value), _) | (_, Some(value)) => Ok(Some(value)),
        (None, None) => Ok(None),
    }
}

fn attached_picture(stream: &Value) -> bool {
    stream
        .get("disposition")
        .and_then(|value| value.get("attached_pic"))
        .and_then(Value::as_i64)
        .is_some_and(|value| value != 0)
}

fn stream_index(stream: &Value) -> Option<u32> {
    u32::try_from(stream.get("index")?.as_i64()?).ok()
}

fn bounded_token(stream: &Value, key: &'static str) -> Result<Option<String>, PlanError> {
    let Some(value) = stream.get(key).and_then(Value::as_str) else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.len() > MAX_FACT_TOKEN_BYTES || value.chars().any(char::is_control) {
        return Err(PlanError::InvalidFact(key));
    }
    Ok(Some(value.to_ascii_lowercase()))
}

fn positive_u32(stream: &Value, key: &str) -> Option<u32> {
    u32::try_from(stream.get(key)?.as_i64()?)
        .ok()
        // The presentation contract guarantees an even result without
        // upscaling. A one-pixel dimension has no positive even
        // representation and therefore remains unknown rather than becoming
        // a falsely claimed two-pixel output.
        .filter(|value| *value >= 2)
}

fn parse_display_rotation(stream: &Value) -> Option<i32> {
    let mut rotation = None;
    if let Some(side_data) = stream.get("side_data_list") {
        for item in side_data.as_array()? {
            if item.get("side_data_type").and_then(Value::as_str) == Some("Display Matrix")
                && item.get("rotation").is_none()
            {
                return None;
            }
            if let Some(value) = item.get("rotation") {
                let measured = i32::try_from(value.as_i64()?).ok()?.rem_euclid(360);
                if rotation.is_some_and(|previous| previous != measured) {
                    return None;
                }
                rotation = Some(measured);
            }
        }
    }
    if let Some(value) = stream.get("tags").and_then(|tags| tags.get("rotate")) {
        let measured = value.as_str()?.parse::<i32>().ok()?.rem_euclid(360);
        if rotation.is_some_and(|previous| previous != measured) {
            return None;
        }
        rotation = Some(measured);
    }
    let rotation = rotation.unwrap_or(0);
    matches!(rotation, 0 | 90 | 180 | 270).then_some(rotation)
}

fn pure_display_transform(stream: &Value, rotation: Option<i32>) -> bool {
    let Some(rotation) = rotation else {
        return false;
    };
    let matrices = stream
        .get("side_data_list")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| {
            item.get("side_data_type").and_then(Value::as_str) == Some("Display Matrix")
                || item.get("rotation").is_some()
                || item.get("displaymatrix").is_some()
        })
        .collect::<Vec<_>>();
    if matrices.is_empty() {
        return rotation == 0
            && stream
                .get("tags")
                .and_then(|tags| tags.get("rotate"))
                .is_none_or(|value| value.as_str() == Some("0"));
    }
    if matrices.len() != 1 {
        return false;
    }
    let Some(matrix) = matrices[0].get("displaymatrix").and_then(Value::as_str) else {
        return false;
    };
    if matrix.len() > 512 {
        return false;
    }
    let mut coefficients = Vec::new();
    for row in matrix.lines().filter(|row| !row.trim().is_empty()) {
        let Some((_, values)) = row.split_once(':') else {
            return false;
        };
        let values = values
            .split_whitespace()
            .map(str::parse::<i64>)
            .collect::<Result<Vec<_>, _>>();
        let Ok(values) = values else {
            return false;
        };
        if values.len() != 3 {
            return false;
        }
        coefficients.extend(values);
    }
    let (a, b, c, d) = match rotation {
        0 => (65536, 0, 0, 65536),
        90 => (0, -65536, 65536, 0),
        180 => (-65536, 0, 0, -65536),
        270 => (0, 65536, -65536, 0),
        _ => return false,
    };
    coefficients == [a, b, 0, c, d, 0, 0, 0, 1073741824]
}

fn parse_rational(value: Option<&str>) -> Option<Rational> {
    let (numerator, denominator) = value?.split_once('/')?;
    Rational::new(numerator.parse().ok()?, denominator.parse().ok()?)
}

/// |average − nominal| ≤ nominal / 10 000, in exact integer arithmetic.
fn agrees_with_nominal(average: Rational, nominal: Rational) -> bool {
    let average_scaled = u128::from(average.numerator()) * u128::from(nominal.denominator());
    let nominal_scaled = u128::from(nominal.numerator()) * u128::from(average.denominator());
    average_scaled.abs_diff(nominal_scaled) * 10_000 <= nominal_scaled
}

fn parse_frame_rate(stream: &Value) -> FrameRate {
    let average = parse_rational(stream.get("avg_frame_rate").and_then(Value::as_str));
    let nominal = parse_rational(stream.get("r_frame_rate").and_then(Value::as_str));
    // A container's average is computed from its sample durations and total
    // duration, so a constant-rate stream often averages a hair off its
    // nominal rate (1814437059/75601540 for a 24/1 WEB-DL). Within one part
    // in ten thousand that is the nominal rate, measured; only a real
    // difference is a variable rate.
    if let (Some(measured), Some(declared)) = (average, nominal) {
        if measured != declared && agrees_with_nominal(measured, declared) {
            return FrameRate {
                value: Some(declared),
                provenance: FrameRateProvenance::Average,
            };
        }
    }
    match (average, nominal) {
        (Some(average), Some(nominal)) if average != nominal => FrameRate {
            value: None,
            provenance: FrameRateProvenance::Variable,
        },
        (Some(average), _) => FrameRate {
            value: Some(average),
            provenance: FrameRateProvenance::Average,
        },
        (None, Some(nominal)) => FrameRate {
            value: Some(nominal),
            provenance: FrameRateProvenance::Nominal,
        },
        (None, None) => FrameRate {
            value: None,
            provenance: FrameRateProvenance::Unknown,
        },
    }
}

fn parse_bit_depth(stream: &Value, pixel_format: Option<&str>) -> Option<u8> {
    if let Some(value) = stream
        .get("bits_per_raw_sample")
        .and_then(Value::as_str)
        .and_then(|value| value.parse::<u8>().ok())
        .filter(|value| (1..=32).contains(value))
    {
        return Some(value);
    }
    let pixel_format = pixel_format?;
    if pixel_format.starts_with("p010") {
        return Some(10);
    }
    if pixel_format.starts_with("p012") {
        return Some(12);
    }
    if let Some(planar) = pixel_format.rsplit_once('p').map(|(_, suffix)| suffix) {
        let digits = planar
            .bytes()
            .take_while(u8::is_ascii_digit)
            .collect::<Vec<_>>();
        if !digits.is_empty() {
            return std::str::from_utf8(&digits)
                .ok()?
                .parse::<u8>()
                .ok()
                .filter(|depth| (1..=32).contains(depth));
        }
    }
    if (pixel_format.starts_with("yuv") && pixel_format.contains('p'))
        || matches!(pixel_format, "nv12" | "nv21")
    {
        return Some(8);
    }
    None
}

fn chroma_from_pixel_format(pixel_format: &str) -> Option<String> {
    if pixel_format.starts_with("nv12")
        || pixel_format.starts_with("nv21")
        || pixel_format.starts_with("p010")
        || pixel_format.starts_with("p012")
    {
        return Some("420".to_owned());
    }
    ["420", "422", "444"]
        .into_iter()
        .find(|sampling| pixel_format.contains(sampling))
        .map(str::to_owned)
}

fn parse_dynamic_range(stream: &Value) -> Option<DynamicRangeClass> {
    let side_data = stream
        .get("side_data_list")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("side_data_type").and_then(Value::as_str))
        .map(|value| value.to_ascii_lowercase())
        .collect::<Vec<_>>();
    if side_data
        .iter()
        .any(|value| value.contains("dovi") || value.contains("dolby vision"))
    {
        return Some(DynamicRangeClass::DolbyVision);
    }
    if side_data
        .iter()
        .any(|value| value.contains("smpte2094-40") || value.contains("dynamic hdr plus"))
    {
        return Some(DynamicRangeClass::Hdr10Plus);
    }
    match stream
        .get("color_transfer")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("smpte2084") => Some(DynamicRangeClass::Hdr10),
        Some("arib-std-b67") => Some(DynamicRangeClass::Hlg),
        Some("bt709" | "iec61966-2-1") => Some(DynamicRangeClass::Sdr),
        _ => None,
    }
}

fn merge_dynamic_range(
    probed: Option<DynamicRangeClass>,
    catalog: Option<&DecodeCatalogMetadata>,
) -> Result<Option<DynamicRangeClass>, PlanError> {
    let catalog_range = catalog.and_then(|metadata| metadata.dynamic_range);
    match (probed, catalog_range) {
        (Some(probed), Some(catalog)) if probed == catalog => Ok(Some(probed)),
        // A selective probe commonly retains only the PQ transfer and omits
        // the side data that distinguishes HDR10+, or Dolby Vision. The
        // catalog is a compatible refinement of that common HDR10 base.
        (
            Some(DynamicRangeClass::Hdr10),
            Some(refined @ (DynamicRangeClass::Hdr10Plus | DynamicRangeClass::DolbyVision)),
        ) => Ok(Some(refined)),
        (Some(DynamicRangeClass::Hlg), Some(DynamicRangeClass::DolbyVision))
            if catalog.is_some_and(|metadata| match metadata.dolby_vision.bl_compat_id {
                Some(id) => id == 4,
                None => metadata
                    .hdr_format
                    .as_deref()
                    .is_some_and(|format| format.contains("HLG-compatible")),
            }) =>
        {
            Ok(Some(DynamicRangeClass::DolbyVision))
        }
        // Conversely, a richer probe result must not be downgraded by a
        // coarser catalog row.
        (
            Some(refined @ (DynamicRangeClass::Hdr10Plus | DynamicRangeClass::DolbyVision)),
            Some(DynamicRangeClass::Hdr10),
        ) => Ok(Some(refined)),
        (Some(_), Some(_)) => Err(PlanError::ConflictingMetadata("dynamic range")),
        (Some(probed), None) => Ok(Some(probed)),
        (None, catalog) => Ok(catalog),
    }
}

/// Exact identity of the build and device environment that produced a
/// capability snapshot. It is deliberately node-local and never contains a
/// device path or physical identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeCapabilitySnapshotIdentity {
    ffmpeg_build_digest: String,
    device_class: String,
    driver_environment_digest: Option<String>,
}

impl DecodeCapabilitySnapshotIdentity {
    pub fn new(
        ffmpeg_build_digest: String,
        device_class: String,
        driver_environment_digest: Option<String>,
    ) -> Result<Self, PlanError> {
        validate_sha256(&ffmpeg_build_digest)
            .map_err(|_| PlanError::InvalidCapabilityIdentity("ffmpeg build digest"))?;
        let device_class = validated_capability_token(device_class, "device class")?;
        if !device_class
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
        {
            return Err(PlanError::InvalidCapabilityIdentity("device class"));
        }
        if let Some(digest) = driver_environment_digest.as_deref() {
            validate_sha256(digest)
                .map_err(|_| PlanError::InvalidCapabilityIdentity("driver environment digest"))?;
        }
        Ok(Self {
            ffmpeg_build_digest,
            device_class,
            driver_environment_digest,
        })
    }

    pub fn ffmpeg_build_digest(&self) -> &str {
        &self.ffmpeg_build_digest
    }

    pub fn device_class(&self) -> &str {
        &self.device_class
    }

    pub fn driver_environment_digest(&self) -> Option<&str> {
        self.driver_environment_digest.as_deref()
    }
}

fn validate_sha256(value: &str) -> Result<(), ()> {
    if value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(())
    }
}

/// One build/device qualification row. A qualified row has no wildcards: it
/// describes the exact tested input class, maximum geometry/pixel rate, and
/// the full surface-transfer contract exercised by the fixture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeCapability {
    pub backend: DecodeBackend,
    pub codec: String,
    pub profile: Option<String>,
    pub pixel_format: Option<String>,
    pub bit_depth: Option<u8>,
    pub dynamic_range: Option<DynamicRangeClass>,
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub max_pixel_rate: Option<u64>,
    pub surface: Option<DecodeSurfaceContract>,
    pub status: CapabilityStatus,
}

/// An explicit mapping from a codec class to an inventoried software decoder
/// implementation. A codec family is never treated as an implementation name.
///
/// `implementation` is `None` when the inventory knows the build can decode the
/// codec but has not measured *which* decoder it will use. That is the honest
/// state for a startup inventory read from `ffmpeg -decoders`: it lists codec
/// families, and FFmpeg's default for a family is not always the decoder named
/// after it — `av1` selects the native decoder where FFmpeg would otherwise
/// choose `libdav1d`. A plan with no named implementation emits no `-c:v`, so
/// FFmpeg picks exactly as it did before decode planning existed, and the
/// digest records no implementation because none was measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoftwareDecoder {
    pub codec: String,
    pub implementation: Option<String>,
}

/// Node-local capability snapshot for the exact FFmpeg build and device class.
#[derive(Debug, Clone)]
pub struct DecodeCapabilities {
    identity: DecodeCapabilitySnapshotIdentity,
    capabilities: Vec<DecodeCapability>,
    software_decoders: BTreeMap<String, Option<String>>,
}

impl DecodeCapabilities {
    pub fn new(
        identity: DecodeCapabilitySnapshotIdentity,
        capabilities: Vec<DecodeCapability>,
        software_decoders: Vec<SoftwareDecoder>,
    ) -> Result<Self, PlanError> {
        let mut mapped = BTreeMap::new();
        for decoder in software_decoders {
            let codec = validated_capability_token(decoder.codec, "software codec")?;
            let implementation = decoder
                .implementation
                .map(validated_decoder_name)
                .transpose()?;
            if mapped.insert(codec, implementation).is_some() {
                return Err(PlanError::DuplicateCapability);
            }
        }
        let mut keys = BTreeSet::new();
        let mut validated = Vec::with_capacity(capabilities.len());
        for capability in capabilities {
            let capability = DecodeCapability {
                backend: capability.backend,
                codec: validated_capability_token(capability.codec, "capability codec")?,
                profile: capability
                    .profile
                    .map(|value| validated_capability_token(value, "capability profile"))
                    .transpose()?,
                pixel_format: capability
                    .pixel_format
                    .map(|value| validated_capability_token(value, "capability pixel format"))
                    .transpose()?,
                bit_depth: capability.bit_depth,
                dynamic_range: capability.dynamic_range,
                max_width: capability.max_width,
                max_height: capability.max_height,
                max_pixel_rate: capability.max_pixel_rate,
                surface: capability.surface,
                status: capability.status,
            };
            if capability.status == CapabilityStatus::Qualified
                && (capability.profile.is_none()
                    || capability.pixel_format.is_none()
                    || capability.bit_depth.is_none()
                    || capability.dynamic_range.is_none()
                    || capability.max_width.is_none()
                    || capability.max_height.is_none()
                    || capability.max_pixel_rate.is_none()
                    || capability.surface.is_none())
            {
                return Err(PlanError::IncompleteQualifiedCapability);
            }
            if capability
                .bit_depth
                .is_some_and(|depth| !(1..=32).contains(&depth))
                || capability.max_width == Some(0)
                || capability.max_height == Some(0)
                || capability.max_pixel_rate == Some(0)
            {
                return Err(PlanError::InvalidFact("capability envelope"));
            }
            let key = (
                capability.backend,
                capability.codec.clone(),
                capability.profile.clone(),
                capability.pixel_format.clone(),
                capability.bit_depth,
                capability.dynamic_range,
                capability.max_width,
                capability.max_height,
                capability.max_pixel_rate,
                capability.surface.clone(),
            );
            if !keys.insert(key) {
                return Err(PlanError::DuplicateCapability);
            }
            if validated.iter().any(|existing: &DecodeCapability| {
                existing.backend == capability.backend
                    && existing.codec == capability.codec
                    && capability_specificity(existing) == capability_specificity(&capability)
                    && capability_dimensions_overlap(existing, &capability)
            }) {
                return Err(PlanError::AmbiguousCapability);
            }
            validated.push(capability);
        }
        Ok(Self {
            identity,
            capabilities: validated,
            software_decoders: mapped,
        })
    }

    pub fn identity(&self) -> &DecodeCapabilitySnapshotIdentity {
        &self.identity
    }

    /// Whether this build can decode the codec at all.
    fn decodes_in_software(&self, codec: &str) -> bool {
        self.software_decoders.contains_key(codec)
    }

    /// The measured implementation for the codec, when one was measured.
    fn software_decoder(&self, codec: &str) -> Option<&str> {
        self.software_decoders.get(codec).and_then(Option::as_deref)
    }

    fn status(
        &self,
        backend: DecodeBackend,
        facts: &DecodeFacts,
        surface: &DecodeSurfaceContract,
    ) -> CapabilityStatus {
        let Some(codec) = facts.codec() else {
            return CapabilityStatus::Unavailable;
        };
        let matching = self
            .capabilities
            .iter()
            .filter(|entry| {
                entry.backend == backend
                    && entry.codec == codec
                    && entry
                        .profile
                        .as_deref()
                        .is_none_or(|profile| facts.profile() == Some(profile))
                    && entry
                        .pixel_format
                        .as_deref()
                        .is_none_or(|pixel_format| facts.pixel_format() == Some(pixel_format))
                    && entry
                        .bit_depth
                        .is_none_or(|depth| facts.bit_depth() == Some(depth))
                    && entry
                        .dynamic_range
                        .is_none_or(|range| facts.dynamic_range_class() == Some(range))
                    && entry
                        .max_width
                        .is_none_or(|width| facts.width().is_some_and(|actual| actual <= width))
                    && entry
                        .max_height
                        .is_none_or(|height| facts.height().is_some_and(|actual| actual <= height))
                    && entry.max_pixel_rate.is_none_or(|limit| {
                        source_pixel_rate(facts).is_some_and(|actual| actual <= limit)
                    })
                    && entry
                        .surface
                        .as_ref()
                        .is_none_or(|expected| expected == surface)
            })
            .collect::<Vec<_>>();
        let most_specific_rejection = matching
            .iter()
            .filter(|entry| entry.status == CapabilityStatus::Rejected)
            .map(|entry| capability_specificity(entry))
            .max();
        let most_specific_qualification = matching
            .iter()
            .filter(|entry| entry.status == CapabilityStatus::Qualified)
            .map(|entry| capability_specificity(entry))
            .max();
        if let Some(rejected) = most_specific_rejection {
            if most_specific_qualification.is_none_or(|qualified| qualified <= rejected) {
                return CapabilityStatus::Rejected;
            }
        }
        if most_specific_qualification.is_some() {
            return CapabilityStatus::Qualified;
        }
        matching
            .into_iter()
            .max_by_key(|entry| capability_specificity(entry))
            .map(|entry| entry.status)
            .unwrap_or(CapabilityStatus::Unavailable)
    }
}

fn capability_specificity(capability: &DecodeCapability) -> usize {
    [
        capability.profile.is_some(),
        capability.pixel_format.is_some(),
        capability.bit_depth.is_some(),
        capability.dynamic_range.is_some(),
        capability.max_width.is_some(),
        capability.max_height.is_some(),
        capability.max_pixel_rate.is_some(),
        capability.surface.is_some(),
    ]
    .into_iter()
    .map(usize::from)
    .sum()
}

fn capability_dimensions_overlap(left: &DecodeCapability, right: &DecodeCapability) -> bool {
    (left.profile.is_none()
        || right.profile.is_none()
        || left.profile.as_deref() == right.profile.as_deref())
        && (left.pixel_format.is_none()
            || right.pixel_format.is_none()
            || left.pixel_format.as_deref() == right.pixel_format.as_deref())
        && (left.bit_depth.is_none()
            || right.bit_depth.is_none()
            || left.bit_depth == right.bit_depth)
        && (left.dynamic_range.is_none()
            || right.dynamic_range.is_none()
            || left.dynamic_range == right.dynamic_range)
        && (left.surface.is_none() || right.surface.is_none() || left.surface == right.surface)
}

fn source_pixel_rate(facts: &DecodeFacts) -> Option<u64> {
    let width = u128::from(facts.width()?);
    let height = u128::from(facts.height()?);
    let rate = facts.frame_rate().value()?;
    let numerator = width
        .checked_mul(height)?
        .checked_mul(u128::from(rate.numerator()))?;
    let denominator = u128::from(rate.denominator());
    u64::try_from(numerator.div_ceil(denominator)).ok()
}

fn validated_capability_token(value: String, field: &'static str) -> Result<String, PlanError> {
    let value = value.trim();
    if value.is_empty() || value.len() > MAX_FACT_TOKEN_BYTES || value.chars().any(char::is_control)
    {
        return Err(PlanError::InvalidFact(field));
    }
    Ok(value.to_ascii_lowercase())
}

/// Whether a plan could carry this decoder name.
///
/// Public because a name reaches a plan from outside this module — it is
/// measured from a running FFmpeg — and the measurement has to be able to ask
/// the same question the plan will ask. Two spellings of this rule is one
/// spelling too many: a measurement that accepted a name the plan refuses does
/// not merely leave that codec unnamed, it makes `DecodeCapabilities::new`
/// reject the whole snapshot, so one odd name would refuse every plan on the
/// node including the codecs that measured fine.
pub fn plan_can_name_decoder(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && name.len() <= MAX_DECODER_NAME_BYTES
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn validated_decoder_name(value: String) -> Result<String, PlanError> {
    let value = value.trim();
    if !plan_can_name_decoder(value) {
        return Err(PlanError::InvalidSoftwareDecoder);
    }
    Ok(value.to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodePlanPolicy {
    Legacy,
    Enforce,
}

/// One preparation-time policy read. This type never reads the environment;
/// callers pass the compatibility value they observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodePolicySnapshot {
    plan_policy: DecodePlanPolicy,
    force_software_decode: bool,
    compatibility_value: Option<String>,
    policy_revision: u32,
    artifact_qualification: ArtifactQualification,
    macos_processing: Option<MacosProcessingContext>,
    linux_dolby: Option<super::LinuxDolbyContext>,
}

impl DecodePolicySnapshot {
    pub fn new(plan_policy: DecodePlanPolicy, compatibility_value: Option<&str>) -> Self {
        let compatibility_value = compatibility_value
            .filter(|value| {
                value.len() <= MAX_FACT_TOKEN_BYTES && !value.chars().any(char::is_control)
            })
            .map(str::to_owned);
        let force_software_decode = compatibility_value
            .as_deref()
            .is_some_and(|value| matches!(value, "off" | "0" | "false" | "no"));
        Self {
            plan_policy,
            force_software_decode,
            compatibility_value,
            policy_revision: LEGACY_DECODE_POLICY_REVISION,
            artifact_qualification: ArtifactQualification::Unqualified,
            macos_processing: None,
            linux_dolby: None,
        }
    }

    /// Resolve plans into the health-qualified artifact identity.
    ///
    /// Deliberately not a parameter of [`Self::new`]: every existing caller
    /// keeps the identity it had, and a caller that wants the other one says
    /// so at the site where the effective mode was decided.
    #[must_use]
    pub fn qualifying_artifacts(mut self, qualification: ArtifactQualification) -> Self {
        self.artifact_qualification = qualification;
        self
    }

    pub fn plan_policy(&self) -> DecodePlanPolicy {
        self.plan_policy
    }

    pub fn force_software_decode(&self) -> bool {
        self.force_software_decode
    }

    pub fn compatibility_value(&self) -> Option<&str> {
        self.compatibility_value.as_deref()
    }

    pub fn policy_revision(&self) -> u32 {
        self.policy_revision
    }

    pub fn artifact_qualification(&self) -> ArtifactQualification {
        self.artifact_qualification
    }

    #[must_use]
    pub fn with_macos_processing(mut self, context: MacosProcessingContext) -> Self {
        self.macos_processing = Some(context);
        self
    }

    #[must_use]
    pub fn with_linux_dolby(mut self, context: super::LinuxDolbyContext) -> Self {
        self.linux_dolby = Some(context);
        self
    }

    pub fn linux_dolby(&self) -> Option<&super::LinuxDolbyContext> {
        self.linux_dolby.as_ref()
    }

    pub fn macos_processing(&self) -> Option<&MacosProcessingContext> {
        self.macos_processing.as_ref()
    }
}

/// Attempt-scoped or durable continuation restrictions. Construction rejects
/// contradictory requirements instead of relying on selection order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptRestrictions {
    excluded: BTreeSet<DecodeBackend>,
    required: Option<DecodeBackend>,
}

impl AttemptRestrictions {
    pub fn none() -> Self {
        Self {
            excluded: BTreeSet::new(),
            required: None,
        }
    }

    pub fn excluding(backends: impl IntoIterator<Item = DecodeBackend>) -> Self {
        Self {
            excluded: backends.into_iter().collect(),
            required: None,
        }
    }

    pub fn requiring(backend: DecodeBackend) -> Self {
        Self {
            excluded: BTreeSet::new(),
            required: Some(backend),
        }
    }

    /// The restriction a durable continuation record asks for.
    ///
    /// [`ContinuationDecodeRestriction`] stores both backends as strings and
    /// its own validation deliberately does not check that either names a real
    /// decoder — it checks length, and that the required backend differs from
    /// the failed one, because "require the backend that just failed" is a
    /// loop rather than a restriction. Turning the record into a selection
    /// input is where a name has to mean something.
    ///
    /// **Only the required name has to parse.** An earlier draft refused on
    /// the failed one too, reasoning that a record naming a decoder family
    /// this build has never heard of was written by a build that knew
    /// something this one does not. That is true and it is not a reason to
    /// refuse, because the failed name is never used: the returned value is
    /// `requiring(required)`, and `requiring` is strictly narrower than
    /// automatic selection. These records are explicitly cross-node, a new
    /// backend name is not a schema change so `version` does not bump, and the
    /// case is therefore an ordinary rolling upgrade — a newer node writes
    /// `failed_backend: "<something new>", required_backend: "software"`, the
    /// playback moves to an older node, and refusing there would restore
    /// hardware decode for a source that already failed on hardware. That is
    /// the exact loop this record exists to stop, reached by being careful.
    ///
    /// An unreadable *required* name is still a refusal rather than an
    /// absence, for the same reason stated the other way round: there is no
    /// safe substitute for the answer.
    ///
    /// **This does not check that the restriction applies to the plan.** A
    /// record carries `source_revision_digest`, `input_video_stream`,
    /// `input_codec` and `policy_revision` precisely so a caller can refuse to
    /// apply one written about a different source, a different stream, or
    /// under a policy snapshot that has since moved. All four comparisons
    /// belong at the call site, which is the only place those facts are known.
    /// A caller that skips them restricts the wrong thing, or inherits a stale
    /// policy silently.
    ///
    /// **Nor does it check that this node can run what the record requires.**
    /// A record may legitimately require a hardware backend, and a node
    /// without that capability gets `PlanError::CapabilityUnavailable` with no
    /// software rescue — the fallback branches are all gated on the
    /// restriction permitting software, which a hardware requirement does not.
    /// That is fail-closed and correct, and it is permanent for as long as the
    /// record stands, so a caller placing one is choosing that.
    pub fn for_continuation(
        restriction: &ContinuationDecodeRestriction,
    ) -> Result<Self, DecodeRestrictionError> {
        let required = DecodeBackend::parse(&restriction.required_backend).ok_or_else(|| {
            DecodeRestrictionError::UnknownBackend(restriction.required_backend.clone())
        })?;
        // `requiring` rather than `excluding(failed)`: the required form is
        // the branch `resolve_transcode` reads first, and it names the
        // successor outright instead of leaving preference order to decide
        // what is left. An exclusion would also permit a third backend that
        // nobody measured.
        Ok(Self::requiring(required))
    }

    fn permits(&self, backend: DecodeBackend) -> bool {
        !self.excluded.contains(&backend)
            && self.required.is_none_or(|required| required == backend)
    }
}

/// The codec envelope an immutable video rendition promises. This is output
/// recipe data, distinct from whether a feature is enabled in client settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoSampleEnvelope {
    EncoderDefault,
    ContinuousAvcHigh50,
    AvcConstrainedBaseline,
}

impl VideoSampleEnvelope {
    pub(super) fn avc_output_profile(self) -> Option<&'static str> {
        match self {
            Self::AvcConstrainedBaseline => Some("constrainedbaseline"),
            Self::ContinuousAvcHigh50 => Some("high"),
            Self::EncoderDefault => None,
        }
    }
}

fn validate_constrained_baseline(
    request: &TranscodeRequest,
    facts: &DecodeFacts,
    geometry: Option<(u32, u32)>,
    deinterlace: Deinterlace,
) -> Result<(), PlanError> {
    let refused = PlanError::InvalidMediaOption("constrained_baseline_video_envelope");
    let (width, height) = geometry.ok_or(PlanError::InvalidFact("output_geometry"))?;
    let rate = facts
        .frame_rate()
        .value()
        .ok_or(PlanError::InvalidFact("frame_rate"))?;
    let width_mbs = u64::from(width.div_ceil(16));
    let height_mbs = u64::from(height.div_ceil(16));
    let frame_mbs = width_mbs * height_mbs;
    // Level 4.0 VCL limits, with the ordinary encoder's 1.5x peak and
    // two-second VBV. Admission uses the same effective raster and exact
    // cadence as the output contract.
    if request.encoder != Encoder::Software
        || !request.normalized_geometry
        || request.rate_profile.is_some()
        || request.options.output_codec == Some(super::VideoCodec::Hevc)
        || request.options.pipeline.output_grade() != OutputGrade::Sdr
        || request.options.effective_rate_control != EffectiveRateControl::Vbr
        || deinterlace != Deinterlace::None
        || facts.frame_rate().provenance() == FrameRateProvenance::Nominal
        || frame_mbs > 8192
        || width_mbs * width_mbs > 8 * 8192
        || height_mbs * height_mbs > 8 * 8192
        || frame_mbs * u64::from(rate.numerator()) > 245_760 * u64::from(rate.denominator())
        || request.options.video_bitrate_kbps > 12_500
    {
        return Err(refused);
    }
    Ok(())
}

/// Level 5.0 frame-size and macroblock-rate limits, using the exact rational
/// output cadence. VBR admission bounds both the 3/2 peak and the two-second
/// coded-picture buffer below High's conservative VCL limits.
pub fn continuous_avc_envelope_accepts(
    width: u32,
    height: u32,
    rate_numerator: u32,
    rate_denominator: u32,
    bitrate_kbps: u32,
) -> bool {
    let width_mbs = u64::from(width).div_ceil(16);
    let height_mbs = u64::from(height).div_ceil(16);
    let frame_mbs = width_mbs.saturating_mul(height_mbs);
    width > 0
        && height > 0
        && width.is_multiple_of(2)
        && height.is_multiple_of(2)
        && rate_numerator > 0
        && rate_denominator > 0
        && bitrate_kbps > 0
        && frame_mbs <= 22_080
        && width_mbs * width_mbs <= 8 * 22_080
        && height_mbs * height_mbs <= 8 * 22_080
        && frame_mbs * u64::from(rate_numerator) <= 589_824 * u64::from(rate_denominator)
        && u64::from(bitrate_kbps) * 3 <= 337_500
        && u64::from(bitrate_kbps) * 2 <= 168_750
}

/// Semantic subset of today's transcode options. Execution coordinates,
/// paths, pacing, and thread reservations intentionally do not enter it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodeMediaOptions {
    pub output_codec: Option<super::VideoCodec>,
    pub strict_dolby: Option<super::StrictDolbyPolicy>,
    pub video_sample_envelope: VideoSampleEnvelope,
    pub target_height: i64,
    pub video_bitrate_kbps: u32,
    pub effective_rate_control: EffectiveRateControl,
    pub audio_channels: u32,
    pub audio_bitrate_kbps: u32,
    pub audio: Option<crate::playback::audio::AudioDelivery>,
    pub audio_index: Option<i64>,
    pub audio_offset_ms: i64,
    pub input_has_audio: bool,
    pub tone_map: ToneMap,
    pub tone_map_peak_nits: u32,
    pub tone_map_peak_source: ToneMapPeakSource,
    pub pipeline: Pipeline,
    pub subtitle_burn: Option<SubtitleBurn>,
    /// Which source this is, for the artifact key. Semantic, not execution:
    /// two requests differing only here are two different outputs.
    pub cache_identity: DecodeCacheIdentity,
}

impl TranscodeMediaOptions {
    fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self.cache_identity.requested_heap_bytes();
        if let Some(audio) = &self.audio {
            bytes = bytes.checked_add(audio.requested_heap_bytes()?)?;
        }
        if let Some(policy) = &self.strict_dolby {
            bytes = bytes.checked_add(policy.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }

    /// Copy only media semantics from the legacy aggregate. Attempt-local
    /// paths, positions, pacing, and resource caps stay in execution state.
    pub fn from_options(source: &MediaFile, options: &TranscodeOptions) -> Self {
        let (tone_map_peak_nits, tone_map_peak_source) = source.max_cll.map_or_else(
            || {
                source
                    .mastering_max_luminance
                    .map_or((1000, ToneMapPeakSource::Default), |nits| {
                        (u32::try_from(nits).unwrap_or(1000), ToneMapPeakSource::Mdcv)
                    })
            },
            |nits| (u32::try_from(nits).unwrap_or(1000), ToneMapPeakSource::Cll),
        );
        Self {
            output_codec: options.output_codec,
            strict_dolby: options.strict_dolby.clone(),
            video_sample_envelope: options.video_sample_envelope,
            target_height: options.target_height,
            video_bitrate_kbps: options.video_bitrate_kbps,
            effective_rate_control: options.effective_rate_control,
            audio_channels: options.audio_channels,
            audio_bitrate_kbps: options.audio_bitrate_kbps,
            audio: options.audio.clone(),
            audio_index: options.audio_index,
            audio_offset_ms: source.audio_offset_ms,
            input_has_audio: !source.audio_streams.is_empty()
                && options.video_sample_envelope != VideoSampleEnvelope::ContinuousAvcHigh50,
            tone_map: options.tone_map,
            tone_map_peak_nits,
            tone_map_peak_source,
            pipeline: options.pipeline,
            subtitle_burn: options.subtitle_burn.clone(),
            cache_identity: DecodeCacheIdentity::from_media_file(source),
        }
    }

    /// Copy media semantics while preferring facts observed from the exact
    /// descriptor that the encoder will inherit.
    ///
    /// A retained catalog row can predate luminance collection. When the held
    /// probe sees stream-level CLL/MDCV, keeping the catalog-derived default in
    /// the filter would make the digest describe a fact the argv ignored. The
    /// decoder collector already merges and rejects contradictions, so its
    /// values are the authoritative refinement here.
    pub fn from_options_with_facts(
        source: &MediaFile,
        options: &TranscodeOptions,
        facts: &DecodeFacts,
    ) -> Self {
        let mut media = Self::from_options(source, options);
        if let Some(nits) = facts.max_cll() {
            (media.tone_map_peak_nits, media.tone_map_peak_source) = (nits, ToneMapPeakSource::Cll);
        } else if let Some(nits) = facts.mastering_max_luminance() {
            (media.tone_map_peak_nits, media.tone_map_peak_source) =
                (nits, ToneMapPeakSource::Mdcv);
        }
        media
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToneMapPeakSource {
    Cll,
    Mdcv,
    Default,
}

impl ToneMapPeakSource {
    pub fn name(self) -> &'static str {
        match self {
            Self::Cll => "cll",
            Self::Mdcv => "mdcv",
            Self::Default => "default",
        }
    }
}

/// Requested semantic pipeline before decode resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodeRequest {
    encoder: Encoder,
    options: TranscodeMediaOptions,
    normalized_geometry: bool,
    rate_profile: Option<AutoQualityRateProfile>,
}

impl TranscodeRequest {
    pub fn new(encoder: Encoder, options: TranscodeMediaOptions) -> Self {
        let normalized_geometry =
            options.video_sample_envelope == VideoSampleEnvelope::ContinuousAvcHigh50;
        Self {
            encoder,
            options,
            normalized_geometry,
            rate_profile: None,
        }
    }

    /// Opt in only for routes whose complete normalized recipe is supported.
    pub fn with_normalized_geometry(mut self) -> Self {
        self.normalized_geometry = true;
        self
    }

    /// A video-only, normalized H.264 High level 5.0 recipe. The soundtrack
    /// is resolved separately and shared by every compatible rendition.
    pub fn with_continuous_avc_video(mut self) -> Self {
        self.normalized_geometry = true;
        self.options.input_has_audio = false;
        self.options.video_sample_envelope = VideoSampleEnvelope::ContinuousAvcHigh50;
        self
    }

    pub fn with_auto_quality_rate_profile(mut self, profile: AutoQualityRateProfile) -> Self {
        self.normalized_geometry = true;
        self.rate_profile = Some(profile);
        self
    }

    pub fn encoder(&self) -> Encoder {
        self.encoder
    }

    pub fn options(&self) -> &TranscodeMediaOptions {
        &self.options
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SubtitleRendering {
    None,
    TextBurn,
    BitmapBurn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputWidthRule {
    PreserveAspectEven,
    UprightSquareEvenV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct OutputBandwidth {
    pub average_bps: u64,
    pub peak_bps: u64,
}

/// Versioned rate policy for a measured output class, not a height-only rung.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoQualityRateProfile {
    H264Sdr1440P30V1,
}

impl AutoQualityRateProfile {
    pub fn name(self) -> &'static str {
        match self {
            Self::H264Sdr1440P30V1 => "h264-sdr-1440p30-v1",
        }
    }

    pub fn video_bitrate_kbps(self) -> u32 {
        match self {
            Self::H264Sdr1440P30V1 => 12_000,
        }
    }

    /// Wire peak includes the actual resolved audio budget. Input pacing is
    /// excluded from encode sustainability and never turns this into link proof.
    pub fn peak_bitrate_bps(self, audio_bitrate_kbps: u32) -> u64 {
        super::vbv_maxrate_bps(self.video_bitrate_kbps()) + u64::from(audio_bitrate_kbps) * 1000
    }

    pub fn bandwidth(self, audio_bitrate_kbps: u32) -> OutputBandwidth {
        OutputBandwidth {
            average_bps: (u64::from(self.video_bitrate_kbps()) + u64::from(audio_bitrate_kbps))
                * 1000,
            peak_bps: self.peak_bitrate_bps(audio_bitrate_kbps),
        }
    }

    pub fn hls_video_codec(self) -> &'static str {
        "avc1.640032"
    }
}

/// Conditional byte-producing transform; absent for every legacy route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct NormalizedGeometry {
    pub rotation_degrees: i32,
    pub sample_aspect_ratio: Rational,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_profile: Option<AutoQualityRateProfile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<Rational>,
}

impl NormalizedGeometry {
    /// FFprobe +90 is counter-clockwise, as measured against autorotation.
    pub fn rotation_filter(self) -> Option<&'static str> {
        match self.rotation_degrees {
            0 => None,
            90 => Some("transpose=cclock"),
            180 => Some("hflip,vflip"),
            270 => Some("transpose=clock"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PresentationContract {
    output_grade: OutputGrade,
    output_codec: String,
    output_encoder: String,
    output_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sdr_avc: Option<super::QualifiedSdrAvc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vaapi_hdr_policy: Option<super::VaapiHdrPolicy>,
    output_pixel_format: String,
    output_dynamic_range: String,
    output_transfer: String,
    output_matrix: String,
    output_primaries: String,
    width_rule: OutputWidthRule,
    #[serde(skip_serializing_if = "Option::is_none")]
    normalized_geometry: Option<NormalizedGeometry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_present: Option<bool>,
    requested_max_height: u32,
    effective_width: Option<u32>,
    effective_height: Option<u32>,
    audio_channels: u32,
    audio_bitrate_kbps: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    audio: Option<crate::playback::audio::AudioDelivery>,
    audio_index: Option<i64>,
    subtitle_index: Option<i64>,
    subtitle_rendering: SubtitleRendering,
    audio_offset_ms: i64,
}

impl PresentationContract {
    fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = 0usize;
        for value in [
            &self.output_codec,
            &self.output_encoder,
            &self.output_pixel_format,
            &self.output_dynamic_range,
            &self.output_transfer,
            &self.output_matrix,
            &self.output_primaries,
        ] {
            bytes = bytes.checked_add(value.capacity())?;
        }
        if let Some(value) = &self.output_profile {
            bytes = bytes.checked_add(value.capacity())?;
        }
        if let Some(audio) = &self.audio {
            bytes = bytes.checked_add(audio.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }

    pub fn output_grade(&self) -> OutputGrade {
        self.output_grade
    }

    pub fn output_codec(&self) -> &str {
        &self.output_codec
    }

    pub fn output_encoder(&self) -> &str {
        &self.output_encoder
    }

    pub fn output_profile(&self) -> Option<&str> {
        self.output_profile.as_deref()
    }

    pub fn vaapi_hdr_policy(&self) -> Option<super::VaapiHdrPolicy> {
        self.vaapi_hdr_policy
    }

    pub fn sdr_avc(&self) -> Option<&super::QualifiedSdrAvc> {
        self.sdr_avc.as_ref()
    }

    pub fn output_pixel_format(&self) -> &str {
        &self.output_pixel_format
    }

    pub fn output_dynamic_range(&self) -> &str {
        &self.output_dynamic_range
    }

    pub fn output_transfer(&self) -> &str {
        &self.output_transfer
    }

    pub fn output_matrix(&self) -> &str {
        &self.output_matrix
    }

    pub fn output_primaries(&self) -> &str {
        &self.output_primaries
    }

    pub fn normalized_geometry(&self) -> Option<NormalizedGeometry> {
        self.normalized_geometry
    }

    pub fn output_bandwidth(&self) -> Option<OutputBandwidth> {
        self.normalized_geometry?.rate_profile.map(|profile| {
            profile.bandwidth(if self.audio_present == Some(false) {
                0
            } else {
                self.audio_bitrate_kbps
            })
        })
    }

    pub fn hls_codecs(&self) -> Option<String> {
        let profile = self.normalized_geometry?.rate_profile?;
        Some(format!(
            "{}{}",
            profile.hls_video_codec(),
            if self.audio_present == Some(false) {
                ""
            } else {
                ",mp4a.40.2"
            }
        ))
    }

    pub fn width_rule(&self) -> OutputWidthRule {
        self.width_rule
    }

    pub fn requested_max_height(&self) -> u32 {
        self.requested_max_height
    }

    pub fn effective_width(&self) -> Option<u32> {
        self.effective_width
    }

    pub fn effective_height(&self) -> Option<u32> {
        self.effective_height
    }

    pub fn subtitle_rendering(&self) -> SubtitleRendering {
        self.subtitle_rendering
    }

    pub fn audio_offset_ms(&self) -> i64 {
        self.audio_offset_ms
    }
}

/// Decoder decision validated as part of one complete pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedDecode {
    backend: DecodeBackend,
    software_decoder: Option<String>,
    /// The codec of the stream this plan decodes, as the facts reported it.
    ///
    /// Carried for the diagnostic grammar, which has to know which codec name
    /// FFmpeg will print inside `vist#<file>:<stream>/<codec>` before it can
    /// attribute a failure to this decode. It is *not* fed to the plan digest:
    /// the facts digest already binds it, and adding it again would change
    /// every artifact name without changing any artifact.
    input_codec: Option<String>,
    input_video_stream: u32,
    surface: DecodeSurfaceContract,
    reason: DecodeReason,
    evidence: DecodeEvidence,
    policy_revision: u32,
}

impl ResolvedDecode {
    fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self
            .software_decoder
            .as_ref()
            .map_or(0, String::capacity)
            .checked_add(self.input_codec.as_ref().map_or(0, String::capacity))?;
        bytes = bytes.checked_add(self.surface.requested_heap_bytes()?)?;
        Some(bytes)
    }

    pub fn backend(&self) -> DecodeBackend {
        self.backend
    }

    pub fn software_decoder(&self) -> Option<&str> {
        self.software_decoder.as_deref()
    }

    pub fn input_codec(&self) -> Option<&str> {
        self.input_codec.as_deref()
    }

    pub fn input_video_stream(&self) -> u32 {
        self.input_video_stream
    }

    pub fn surface(&self) -> &DecodeSurfaceContract {
        &self.surface
    }

    pub fn reason(&self) -> DecodeReason {
        self.reason
    }

    pub fn evidence(&self) -> DecodeEvidence {
        self.evidence
    }

    pub fn policy_revision(&self) -> u32 {
        self.policy_revision
    }
}

/// One validated semantic plan. Fields are private so callers cannot create a
/// decoder/renderer/encoder combination that skipped validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTranscode {
    /// Which artifact identity this plan's output belongs to. Set from the
    /// policy snapshot at resolution, never from anything observed afterwards.
    artifact_qualification: ArtifactQualification,
    enhancement_rate: Option<super::EnhancementRateEnvelope>,
    decode: ResolvedDecode,
    encoder: Encoder,
    options: TranscodeMediaOptions,
    source_facts_digest: String,
    /// The descriptor fingerprint the facts were read through. Carried for
    /// continuity checks, never for identity — see
    /// [`ResolvedTranscode::observed_source_identity`].
    source_identity: DecodeSourceIdentity,
    source_binding: PlanSourceBinding,
    output_contract: PresentationContract,
    codec_contract: super::OutputCodecContract,
    input_dynamic_range: Option<DynamicRangeClass>,
    routing_dynamic_range: Option<String>,
    deinterlace: Deinterlace,
    macos_processing_identity: Option<MacosProcessingIdentity>,
    macos_processing_selection: Option<MacosProcessingSelection>,
    output_metadata_policy: Option<OutputMetadataPolicy>,
}

/// A reconstructed-output encoder attached to its unchanged source plan.
/// Ordinary producer entry points accept ResolvedTranscode, never this wrapper.
#[derive(Debug, Clone, Copy)]
pub struct CompletedReconstructedOutputPlan<'a> {
    source: &'a ResolvedTranscode,
    codec: super::encoder::CompletedReconstructedOutputContract,
    vaapi_hdr_policy: Option<super::VaapiHdrPolicy>,
    reconstructed_profile81: bool,
}
impl<'a> CompletedReconstructedOutputPlan<'a> {
    /// The reconstructed Profile 8.1 route's own encoder recipe
    /// ([`super::RECONSTRUCTED_P81_RECIPE`]); every other encode keeps its policy.
    pub fn with_reconstructed_profile81(mut self) -> Self {
        self.reconstructed_profile81 = true;
        self
    }
    /// The ordinary source plan remains unchanged; the completed GPU export
    /// owns the final SDR transfer/gamut and encoder declaration.
    pub fn with_sdr_output(mut self) -> Self {
        self.codec = self.codec.with_sdr();
        self
    }
    pub fn source_plan(&self) -> &'a ResolvedTranscode {
        self.source
    }
    pub fn encoder(&self) -> Encoder {
        self.codec.encoder()
    }
    pub fn encoder_name(&self) -> &'static str {
        self.codec.encoder_name()
    }
    pub fn input_contract(&self) -> super::pipeline::ReconstructedPqInput {
        self.codec.input_contract()
    }
    pub fn codec_contract(&self) -> &super::encoder::CompletedReconstructedOutputContract {
        &self.codec
    }
    pub fn encode_args(&self, bitrate_kbps: u32, force_idr: bool) -> Vec<String> {
        let mut args = self.codec.encode_args(bitrate_kbps, force_idr, Some(1));
        if let Some(envelope) = self.source.enhancement_rate {
            envelope.apply_args(&mut args, self.encoder());
        }
        args.extend(self.vaapi_hdr_policy.into_iter().flat_map(|policy| {
            if self.reconstructed_profile81 {
                policy.reconstructed_profile81_flags()
            } else {
                policy.flags()
            }
            .into_iter()
            .map(str::to_owned)
        }));
        args
    }
    /// The completed encoder can differ from its Software reconstruction plan.
    /// Freeze the actual proved driver's policy without changing that plan.
    pub fn with_vaapi_hdr_policy(mut self, policy: Option<super::VaapiHdrPolicy>) -> Self {
        self.vaapi_hdr_policy = (self.encoder() == Encoder::Vaapi)
            .then_some(policy)
            .flatten();
        self
    }
}

impl ResolvedTranscode {
    /// The private HDR10 picture splice uses the same proved decode and
    /// rendition parameters. The incumbent produces its own soundtrack.
    pub fn into_hdr10_splice_video(mut self) -> Option<Self> {
        if self.output_contract.output_grade() != OutputGrade::Hdr10
            || self.output_contract.output_codec() != "hevc"
            || self.options.subtitle_burn.is_some()
        {
            return None;
        }
        self.options.input_has_audio = false;
        self.options.audio = None;
        self.options.audio_index = None;
        self.options.audio_offset_ms = 0;
        self.output_contract.audio_present = Some(false);
        Some(self)
    }

    /// Requested heap capacity retained by the immutable semantic plan,
    /// excluding the inline `ResolvedTranscode` value.
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self
            .decode
            .requested_heap_bytes()?
            .checked_add(self.options.requested_heap_bytes()?)?
            .checked_add(self.source_facts_digest.capacity())?
            .checked_add(self.source_identity.0.capacity())?
            .checked_add(self.output_contract.requested_heap_bytes()?)?;
        if let Some(value) = &self.routing_dynamic_range {
            bytes = bytes.checked_add(value.capacity())?;
        }
        if let Some(identity) = &self.macos_processing_identity {
            bytes = bytes.checked_add(identity.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }

    pub fn enhancement_rate_envelope(&self) -> Option<super::EnhancementRateEnvelope> {
        self.enhancement_rate
    }
    pub fn with_enhancement_rate_envelope(
        mut self,
        envelope: super::EnhancementRateEnvelope,
    ) -> Result<Self, &'static str> {
        if self.options.video_bitrate_kbps != envelope.target_kbps()
            || self.output_contract.output_codec() != "hevc"
        {
            return Err("enhancement envelope differs from resolved video plan");
        }
        self.enhancement_rate = Some(envelope);
        Ok(self)
    }
    /// Select only the encode half of an independently reconstructed PQ route.
    /// Source binding, decode, ordinary options and their digest stay unchanged.
    pub fn completed_reconstructed_output(
        &self,
        encoder: Encoder,
    ) -> Option<CompletedReconstructedOutputPlan<'_>> {
        if self.output_contract.output_grade() != OutputGrade::Hdr10
            || self.output_contract.output_codec() != "hevc"
            || self.options.subtitle_burn.is_some()
            || self.options.video_sample_envelope == super::VideoSampleEnvelope::ContinuousAvcHigh50
        {
            return None;
        }
        let codec = super::encoder::CompletedReconstructedOutputContract::resolve(encoder)?;
        Some(CompletedReconstructedOutputPlan {
            source: self,
            codec,
            vaapi_hdr_policy: None,
            reconstructed_profile81: false,
        })
    }

    pub fn output_metadata_policy(&self) -> Option<OutputMetadataPolicy> {
        self.output_metadata_policy
    }

    pub fn macos_processing_identity(&self) -> Option<&MacosProcessingIdentity> {
        self.macos_processing_identity.as_ref()
    }

    /// Selected processing and strict recovery must launch the frozen binary.
    /// Ordinary plans retain their existing executable selection behavior.
    pub fn captured_processing_ffmpeg_sha256(&self) -> Option<&str> {
        self.options
            .strict_dolby
            .as_ref()
            .map(super::StrictDolbyPolicy::ffmpeg_sha256)
            .or_else(|| {
                self.macos_processing_identity
                    .as_ref()
                    .map(MacosProcessingIdentity::ffmpeg_sha256)
            })
    }

    pub fn macos_processing_selection(&self) -> Option<MacosProcessingSelection> {
        self.macos_processing_selection
    }

    /// Freeze the loaded driver's HDR recipe in both the output contract and
    /// cache identity. Rebinding always clears an obsolete policy.
    pub fn with_vaapi_hdr_policy(mut self, caps: &super::EncoderCaps) -> Self {
        self.output_contract.vaapi_hdr_policy = if caps.vaapi
            && self.encoder == Encoder::Vaapi
            && self.codec_contract.codec == super::VideoCodec::Hevc
            && self.codec_contract.grade == OutputGrade::Hdr10
        {
            caps.vaapi_hdr_policy
        } else {
            None
        };
        self
    }

    /// Bind only a completed exact-node experiment to this output plan. The
    /// caller supplies the resolved OUTPUT grid; VOD must rebind after choosing
    /// its fps-filter grid rather than reuse a source's average cadence.
    pub fn with_sdr_avc_qualification(
        mut self,
        caps: &super::EncoderCaps,
        cadence: Option<Rational>,
        forced_idr: bool,
    ) -> Self {
        if self.output_contract.sdr_avc.take().is_some()
            && self.codec_contract.grade == OutputGrade::Sdr
        {
            self.output_contract.output_profile =
                (self.encoder == Encoder::Software).then(|| "high".to_owned());
        }
        let (Some(width), Some(height), Some(cadence)) = (
            self.output_contract.effective_width,
            self.output_contract.effective_height,
            cadence,
        ) else {
            return self;
        };
        if self.codec_contract.codec != super::VideoCodec::H264
            || self.output_contract.width_rule != OutputWidthRule::PreserveAspectEven
            || self.codec_contract.grade != OutputGrade::Sdr
            || u64::from(cadence.numerator()) > 60 * u64::from(cadence.denominator())
        {
            return self;
        }
        self.output_contract.sdr_avc = caps
            .sdr_avc
            .iter()
            .find(|proof| {
                proof.matches(
                    self.encoder,
                    (width, height),
                    cadence,
                    self.options.video_bitrate_kbps,
                    self.options.effective_rate_control,
                    forced_idr,
                )
            })
            .cloned();
        if self.output_contract.sdr_avc.is_some() {
            self.output_contract.output_profile = Some("high".to_owned());
        }
        self
    }

    pub fn decode(&self) -> &ResolvedDecode {
        &self.decode
    }

    pub fn encoder(&self) -> Encoder {
        self.encoder
    }

    pub fn options(&self) -> &TranscodeMediaOptions {
        &self.options
    }

    pub fn source_facts_digest(&self) -> &str {
        &self.source_facts_digest
    }

    pub fn output_contract(&self) -> &PresentationContract {
        &self.output_contract
    }

    /// Delivered dimensions, resolved from this node's graph, never the source codec.
    pub fn codec_contract(&self) -> &super::OutputCodecContract {
        &self.codec_contract
    }

    pub fn input_dynamic_range(&self) -> Option<DynamicRangeClass> {
        self.input_dynamic_range
    }

    pub fn input_dynamic_range_name(&self) -> Option<&'static str> {
        self.input_dynamic_range.map(DynamicRangeClass::name)
    }

    /// The source's HDR format for the filter chain, or `None` when the source
    /// is not HDR.
    ///
    /// Not the same as [`Self::input_dynamic_range_name`], which answers
    /// `Some("sdr")` for an ordinary file. The renderers take this as
    /// `Option<&str>` and tone-map on `is_some()`, so passing the dynamic-range
    /// name there tone-maps every SDR source on every GPU pipeline.
    pub fn input_hdr_format(&self) -> Option<&'static str> {
        self.input_dynamic_range
            .filter(|range| range.is_hdr())
            .map(DynamicRangeClass::name)
    }

    pub fn input_is_hdr(&self) -> bool {
        self.input_dynamic_range
            .is_some_and(DynamicRangeClass::is_hdr)
    }

    /// HDR input delivered as SDR: the picture is tone-mapped, whichever
    /// graph does it (zscale, libplacebo, tonemapx, VA-API, QSV, CUDA, OpenCL
    /// or Metal). Only some of those expose an explicit peak option; this
    /// fact does not depend on one.
    pub fn tone_maps_to_sdr(&self) -> bool {
        self.input_is_hdr() && self.output_contract().output_grade() == OutputGrade::Sdr
    }

    pub fn routing_dynamic_range(&self) -> Option<&str> {
        self.routing_dynamic_range.as_deref()
    }

    pub fn deinterlace(&self) -> Deinterlace {
        self.deinterlace
    }

    pub fn plan_version(&self) -> u32 {
        RESOLVED_TRANSCODE_PLAN_VERSION
    }

    /// Content-stable identity for the complete validated semantic plan.
    /// Length-prefixed fields prevent adjacent values from colliding, while
    /// explicit spellings keep this independent of Rust debug output.
    pub fn plan_digest(&self) -> String {
        let mut digest = Sha256::new();
        let mut feed = |name: &str, value: &[u8]| {
            digest.update((name.len() as u32).to_le_bytes());
            digest.update(name.as_bytes());
            digest.update((value.len() as u32).to_le_bytes());
            digest.update(value);
        };
        feed(
            "plan_version",
            RESOLVED_TRANSCODE_PLAN_VERSION.to_string().as_bytes(),
        );
        feed(
            "artifact_namespace",
            self.artifact_qualification.namespace().as_bytes(),
        );
        feed("decode_backend", self.decode.backend.name().as_bytes());
        feed(
            "software_decoder",
            self.decode
                .software_decoder
                .as_deref()
                .unwrap_or("")
                .as_bytes(),
        );
        feed(
            "input_video_stream",
            self.decode.input_video_stream.to_string().as_bytes(),
        );
        // Deliberately absent: `decode.evidence`. Whether this node happened
        // to hold a qualified capability inventory does not change the bytes.
        // Two nodes selecting the same backend and the same implementation
        // produce the same picture, and giving the qualified one a private key
        // space would split the fleet's cache mid-rollout. The
        // qualified-versus-unqualified separation is `artifact_qualification`,
        // fed above and by `Recipe::hash` separately — and that one is a
        // fleet-wide operator decision precisely so it cannot vary per node
        // the way an inventory or an FFmpeg build digest does.
        feed(
            "decode_policy_revision",
            self.decode.policy_revision.to_string().as_bytes(),
        );
        let surface = &self.decode.surface;
        feed("decode_domain", surface.decode_domain.name().as_bytes());
        feed(
            "decoder_download_format",
            surface
                .decoder_download_format
                .as_deref()
                .unwrap_or("")
                .as_bytes(),
        );
        feed("renderer_domain", surface.renderer_domain.name().as_bytes());
        feed(
            "renderer_upload_format",
            surface
                .renderer_upload_format
                .as_deref()
                .unwrap_or("")
                .as_bytes(),
        );
        feed(
            "renderer_download_format",
            surface
                .renderer_download_format
                .as_deref()
                .unwrap_or("")
                .as_bytes(),
        );
        feed(
            "encoder_upload_domain",
            surface
                .encoder_upload_domain
                .map(FrameDomain::name)
                .unwrap_or("")
                .as_bytes(),
        );
        feed(
            "encoder_upload_format",
            surface
                .encoder_upload_format
                .as_deref()
                .unwrap_or("")
                .as_bytes(),
        );
        feed(
            "required_side_data",
            if surface.required_side_data {
                b"1"
            } else {
                b"0"
            },
        );
        feed("encoder", self.encoder.label().as_bytes());
        if let Some(policy) = self.output_contract.vaapi_hdr_policy() {
            feed("vaapi_hdr_policy", policy.recipe_value().as_bytes());
        }
        if let Some(proof) = self.output_contract.sdr_avc() {
            // Conditional: old/unqualified plans retain their exact digest.
            // Qualified software changes level flags too, so it is not exempt
            // from cache identity merely because its old profile was High.
            feed("sdr_avc_codec", proof.codec().as_bytes());
            feed(
                "sdr_avc_grid",
                format!(
                    "{}/{}",
                    proof.cadence().numerator(),
                    proof.cadence().denominator()
                )
                .as_bytes(),
            );
        }
        if let Some(envelope) = self.enhancement_rate {
            feed(
                "enhancement_rate_envelope_v2",
                envelope.identity().as_bytes(),
            );
        }
        let options = &self.options;
        // Preserve established standalone artifact keys. The new explicit
        // envelope has its own semantic namespace and never aliases them.
        match options.video_sample_envelope {
            VideoSampleEnvelope::EncoderDefault => {}
            VideoSampleEnvelope::ContinuousAvcHigh50 => {
                feed(
                    "video_sample_envelope",
                    b"continuous-avc-high50-bt709-colr-v4",
                );
            }
            VideoSampleEnvelope::AvcConstrainedBaseline => {
                feed("video_sample_envelope", b"avc-constrained-baseline-v1");
            }
        }

        feed("height", options.target_height.to_string().as_bytes());
        feed(
            "video_bitrate",
            options.video_bitrate_kbps.to_string().as_bytes(),
        );
        feed(
            "rate_control",
            options.effective_rate_control.recipe_value().as_bytes(),
        );
        feed(
            "audio_channels",
            options.audio_channels.to_string().as_bytes(),
        );
        feed(
            "audio_bitrate",
            options.audio_bitrate_kbps.to_string().as_bytes(),
        );
        feed(
            "audio_index",
            options.audio_index.unwrap_or(-1).to_string().as_bytes(),
        );
        if let Some(audio) = &options.audio {
            use crate::playback::audio::AudioAction;
            feed(
                "audio_action",
                match audio.action {
                    AudioAction::None => b"none",
                    AudioAction::Copy { .. } => b"copy",
                    AudioAction::Encode { .. } => b"encode",
                },
            );
            feed("audio_codec", audio.codec().unwrap_or("none").as_bytes());
            match &audio.action {
                AudioAction::Encode {
                    layout,
                    sample_rate,
                    ..
                } => {
                    feed(
                        "audio_layout",
                        layout.as_deref().unwrap_or("default").as_bytes(),
                    );
                    feed("audio_sample_rate", sample_rate.to_string().as_bytes());
                }
                AudioAction::Copy { .. } | AudioAction::None => {
                    feed("audio_layout", b"source");
                    feed("audio_sample_rate", b"source");
                }
            }
            // The incumbent fold (no filter) keeps its historical spelling so
            // no existing key moves; a measured fold feeds its exact filter
            // chain, so any change to its gains or limiter is a new key.
            match audio.downmix_filter() {
                Some(filter) => feed("audio_downmix", filter.as_bytes()),
                None => feed("audio_downmix", b"default"),
            }
        }
        feed(
            "audio_offset_ms",
            options.audio_offset_ms.to_string().as_bytes(),
        );
        feed(
            "input_has_audio",
            if options.input_has_audio { b"1" } else { b"0" },
        );
        feed(
            "tone_map",
            match options.tone_map {
                ToneMap::Zscale => b"zscale",
                ToneMap::Libplacebo => b"libplacebo",
                ToneMap::Tonemapx => b"tonemapx",
                ToneMap::None => b"none",
            },
        );
        feed(
            "tone_map_peak_nits",
            options.tone_map_peak_nits.to_string().as_bytes(),
        );
        feed(
            "tone_map_peak_source",
            options.tone_map_peak_source.name().as_bytes(),
        );
        feed("renderer", options.pipeline.name().as_bytes());
        // Conditional: a graph that names no operator terms keeps its exact
        // digest. One that does is keyed by them, read from the same source
        // its filter string is built from, so a rendition cached under one
        // curve is never served for another under the same renderer name.
        if let Some(terms) = options.pipeline.tone_map_terms(self.input_hdr_format()) {
            feed("renderer_tone_map_terms", terms.as_bytes());
        }
        // The VA-API scale moved the libplacebo VA-API graph's raster path
        // under the same renderer name (HDR: scale_vaapi at P010, then
        // libplacebo; SDR: scale_vaapi alone). Key only that graph on it, so a
        // rendition scaled by libplacebo is not served for one scaled on the
        // VA-API block; every other renderer keeps its key.
        if options.pipeline.scales_on_vaapi() {
            let path: &[u8] = if self.input_hdr_format().is_some() {
                b"scale_vaapi_p010"
            } else {
                b"scale_vaapi_nv12"
            };
            feed("renderer_prescale", path);
        }
        // Metal's explicit peak unit changed after real-title acceptance found
        // the 1,000-nit fixture masking a factor-of-ten conversion error. Bind
        // the serialized option so older bright/clipped renditions cannot be
        // reused under the corrected graph. Other renderers keep their keys.
        if options.pipeline == Pipeline::VtToneMapMetal {
            if let Some(peak) = options
                .pipeline
                .tone_map_peak_option(self.input_hdr_format(), options.tone_map_peak_nits)
            {
                feed("renderer_tone_map_peak_option", peak.to_string().as_bytes());
            }
        }
        feed("deinterlace", self.deinterlace.name().as_bytes());
        let subtitle = match options.subtitle_burn.as_ref() {
            None => "none".to_owned(),
            Some(subtitle) => format!(
                "{}:{}",
                subtitle.subtitle_index,
                if subtitle.bitmap { "bitmap" } else { "text" }
            ),
        };
        feed("subtitle", subtitle.as_bytes());
        feed("source_facts", self.source_facts_digest.as_bytes());
        feed(
            "source_cache_identity",
            options.cache_identity.as_str().as_bytes(),
        );
        let presentation = &self.output_contract;
        feed("output_grade", presentation.output_grade.name().as_bytes());
        feed("output_codec", presentation.output_codec.as_bytes());
        feed("output_encoder", presentation.output_encoder.as_bytes());
        feed(
            "output_profile",
            presentation
                .output_profile
                .as_deref()
                .unwrap_or("")
                .as_bytes(),
        );
        feed(
            "output_pixel_format",
            presentation.output_pixel_format.as_bytes(),
        );
        feed(
            "output_dynamic_range",
            presentation.output_dynamic_range.as_bytes(),
        );
        feed("output_transfer", presentation.output_transfer.as_bytes());
        feed("output_matrix", presentation.output_matrix.as_bytes());
        feed("output_primaries", presentation.output_primaries.as_bytes());
        feed(
            "output_width_rule",
            match presentation.width_rule {
                OutputWidthRule::PreserveAspectEven => b"preserve_aspect_even",
                OutputWidthRule::UprightSquareEvenV1 => b"upright_square_even_v1",
            },
        );
        if let Some(geometry) = presentation.normalized_geometry {
            feed("normalization_version", b"upright-square-v1");
            if let Some(profile) = geometry.rate_profile {
                feed("auto_quality_rate_profile", profile.name().as_bytes());
                feed("avc_high50_signaling", b"level-idc-constraints-v1");
            }
            if let Some(rate) = geometry.frame_rate {
                feed(
                    "normalized_output_rate_num",
                    rate.numerator().to_string().as_bytes(),
                );
                feed(
                    "normalized_output_rate_den",
                    rate.denominator().to_string().as_bytes(),
                );
            }
            feed(
                "source_rotation",
                geometry.rotation_degrees.to_string().as_bytes(),
            );
            feed(
                "source_sar_num",
                geometry
                    .sample_aspect_ratio
                    .numerator()
                    .to_string()
                    .as_bytes(),
            );
            feed(
                "source_sar_den",
                geometry
                    .sample_aspect_ratio
                    .denominator()
                    .to_string()
                    .as_bytes(),
            );
        }
        feed(
            "requested_max_height",
            presentation.requested_max_height.to_string().as_bytes(),
        );
        feed(
            "effective_width",
            presentation
                .effective_width
                .unwrap_or(0)
                .to_string()
                .as_bytes(),
        );
        feed(
            "effective_height",
            presentation
                .effective_height
                .unwrap_or(0)
                .to_string()
                .as_bytes(),
        );
        feed(
            "subtitle_rendering",
            match presentation.subtitle_rendering {
                SubtitleRendering::None => b"none",
                SubtitleRendering::TextBurn => b"text_burn",
                SubtitleRendering::BitmapBurn => b"bitmap_burn",
            },
        );
        // Only effective Apple processing changes identity. Pending probes,
        // disabled settings and unsupported inputs preserve existing hashes.
        if let Some(identity) = &self.macos_processing_identity {
            feed("macos_processing_v1", identity.digest().as_bytes());
        }
        if let Some(super::StrictDolbyImplementation::LinuxVaapi(identity)) = self
            .options
            .strict_dolby
            .as_ref()
            .map(super::StrictDolbyPolicy::implementation)
        {
            feed("strict_dolby_linux_vaapi_v1", identity.digest().as_bytes());
        }
        if let Some(policy) = self.output_metadata_policy {
            // A scoped signaling correction rotates only the affected output
            // routes. Existing SDR and HDR-preserving recipes retain identity.
            feed("output_metadata_policy", policy.name().as_bytes());
        }
        hex::encode(digest.finalize())
    }

    pub fn artifact_namespace(&self) -> &'static str {
        self.artifact_qualification.namespace()
    }

    /// Whether artifacts this plan produces must present a receipt permitting
    /// their reuse before anything may keep them.
    pub fn enforces_receipt(&self) -> bool {
        self.artifact_qualification.enforces_receipt()
    }

    /// Which source the artifact this plan names belongs to.
    pub fn cache_identity(&self) -> &DecodeCacheIdentity {
        &self.options.cache_identity
    }

    /// The descriptor this plan's facts were read through, when they were read
    /// through one. Deliberately absent from [`Self::plan_digest`]: it answers
    /// "are these still the bytes I measured?", not "is this the same output?".
    /// Callers that hold a source must check it before trusting the plan;
    /// callers that hold none must fail closed rather than assume.
    pub fn observed_source_identity(&self) -> &DecodeSourceIdentity {
        &self.source_identity
    }

    /// How this plan's facts were obtained. A caller that must prove the bytes
    /// it serves are the bytes that were measured requires
    /// [`PlanSourceBinding::DescriptorBound`] and fails closed otherwise.
    pub fn source_binding(&self) -> PlanSourceBinding {
        self.source_binding
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    MissingVideoStream,
    InvalidStreamIndex,
    InvalidSourceIdentity,
    InvalidFact(&'static str),
    ConflictingMetadata(&'static str),
    InvalidSoftwareDecoder,
    InvalidCapabilityIdentity(&'static str),
    IncompleteQualifiedCapability,
    DuplicateCapability,
    AmbiguousCapability,
    InvalidMediaOption(&'static str),
    MissingCodec,
    SoftwareDecoderUnavailable,
    IncompatibleRenderer,
    IncompatibleRestriction,
    CapabilityUnavailable(DecodeBackend),
}

impl fmt::Display for PlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingVideoStream => formatter.write_str("no selected playable video stream"),
            Self::InvalidStreamIndex => {
                formatter.write_str("selected video stream index is invalid")
            }
            Self::InvalidSourceIdentity => formatter.write_str("bound source identity is invalid"),
            Self::InvalidFact(field) => write!(formatter, "decode fact {field} is invalid"),
            Self::ConflictingMetadata(field) => {
                write!(formatter, "decode metadata disagrees about {field}")
            }
            Self::InvalidSoftwareDecoder => formatter.write_str("software decoder name is invalid"),
            Self::InvalidCapabilityIdentity(field) => {
                write!(formatter, "decode capability {field} is invalid")
            }
            Self::IncompleteQualifiedCapability => formatter
                .write_str("qualified decode capability is missing tested envelope evidence"),
            Self::DuplicateCapability => {
                formatter.write_str("decode capability snapshot contains a duplicate class")
            }
            Self::AmbiguousCapability => {
                formatter.write_str("decode capability snapshot contains overlapping classes")
            }
            Self::InvalidMediaOption(field) => {
                write!(formatter, "transcode media option {field} is invalid")
            }
            Self::MissingCodec => formatter.write_str("selected video codec is unknown"),
            Self::SoftwareDecoderUnavailable => {
                formatter.write_str("no inventoried software decoder covers the selected codec")
            }
            Self::IncompatibleRenderer => {
                formatter.write_str("renderer cannot preserve the requested presentation")
            }
            Self::IncompatibleRestriction => {
                formatter.write_str("attempt restriction excludes every compatible decoder")
            }
            Self::CapabilityUnavailable(backend) => {
                write!(formatter, "{} decode is not qualified", backend.name())
            }
        }
    }
}

impl std::error::Error for PlanError {}

/// Resolve a complete decoder/renderer/encoder plan without environment reads
/// or mutable global state.
pub fn resolve_transcode(
    request: &TranscodeRequest,
    facts: &DecodeFacts,
    capabilities: &DecodeCapabilities,
    policy: &DecodePolicySnapshot,
    restrictions: &AttemptRestrictions,
) -> Result<ResolvedTranscode, PlanError> {
    let codec = facts.codec().ok_or(PlanError::MissingCodec)?;
    let mut options = request.options.clone();
    validate_media_options(&options)?;
    if options.strict_dolby.is_some() && !options.pipeline.requires_strict_dovi() {
        options.pipeline = Pipeline::DoviStrictTonemapx;
    }

    let linux_strict_decoder =
        select_linux_strict_p5(policy, facts, &options, request, restrictions);
    if options
        .strict_dolby
        .as_ref()
        .is_some_and(|strict| strict.linux_identity().is_some())
        && linux_strict_decoder.is_none()
    {
        return Err(PlanError::IncompatibleRenderer);
    }
    if linux_strict_decoder.is_some() {
        options.pipeline = Pipeline::DoviStrictTonemapx;
        if options.strict_dolby.is_none() {
            options.strict_dolby = Some(super::StrictDolbyPolicy::new_linux(
                policy
                    .linux_dolby()
                    .expect("selected Linux strict graph has captured context")
                    .clone(),
            ));
        }
    }

    let mut macos_processing_selection = policy
        .macos_processing()
        .map(|context| select_macos_processing(context, request, facts, policy, restrictions));
    if macos_processing_selection == Some(MacosProcessingSelection::Selected) {
        options.pipeline = if let Some(pipeline) = policy.macos_processing().and_then(|context| {
            select_strict_p5_pipeline(context, request, facts, policy, restrictions)
        }) {
            pipeline
        } else if options.pipeline.output_grade() == OutputGrade::Hdr10 {
            Pipeline::VtScaleHdr10
        } else {
            match facts.dynamic_range_class() {
                Some(DynamicRangeClass::Sdr) => Pipeline::VtScaleSdr,
                Some(DynamicRangeClass::Hdr10 | DynamicRangeClass::Hlg) => Pipeline::VtToneMapMetal,
                _ => unreachable!("macOS selection validates the exact color class"),
            }
        };
    } else if matches!(
        options.pipeline,
        Pipeline::VtScaleSdr | Pipeline::VtToneMapMetal | Pipeline::VtScaleHdr10
    ) {
        // Recovery re-resolves the selected plan's media options. Software
        // decode must reach the existing grade-preserving renderer downgrade,
        // even if the saved Mac preference or readiness has changed. This
        // restriction cannot execute a Mac graph and needs no Mac identity.
        // Unrestricted explicit Mac requests still require authorization.
        let software_restricted = restrictions.permits(DecodeBackend::Software)
            && (policy.force_software_decode()
                || !restrictions.permits(DecodeBackend::VideoToolbox));
        let host_recovery = options.output_codec == Some(super::VideoCodec::Hevc)
            && policy.macos_processing().is_some_and(|context| {
                let graph = match options.pipeline {
                    Pipeline::VtScaleSdr => MacosProcessingGraph::HevcSdrHost,
                    Pipeline::VtScaleHdr10 => MacosProcessingGraph::HevcHdr10Host,
                    _ => return false,
                };
                context.hevc_output_enabled()
                    && context.graph(graph) == MacosProcessingAvailability::Available
                    && options
                        .pipeline
                        .fallback()
                        .is_some_and(|pipeline| context.permits(pipeline))
            });
        if host_recovery {
            options.pipeline = options.pipeline.fallback().expect("observed host recovery");
            macos_processing_selection = Some(MacosProcessingSelection::CapabilityFallback);
        } else if !software_restricted {
            return Err(PlanError::IncompatibleRenderer);
        }
    }
    if options.video_sample_envelope == VideoSampleEnvelope::ContinuousAvcHigh50
        && (!request.normalized_geometry
            || options.input_has_audio
            || options.subtitle_burn.is_some()
            || options.pipeline.output_grade() != OutputGrade::Sdr
            || options.output_codec == Some(super::VideoCodec::Hevc))
    {
        return Err(PlanError::InvalidMediaOption("continuous_video_envelope"));
    }

    if options.pipeline.requires_strict_dovi() {
        authorize_strict_p5(policy, facts, &options, request.encoder)?;
        if options.strict_dolby.is_none() {
            options.strict_dolby = Some(super::StrictDolbyPolicy::new(
                policy
                    .macos_processing()
                    .expect("authorized strict P5 context")
                    .identity()
                    .clone(),
            ));
        }
    }

    let deinterlace = Deinterlace::for_scan_type(facts.scan_type());
    if deinterlace == Deinterlace::BwdifSendFrame
        && matches!(
            options.pipeline,
            Pipeline::TonemapCuda
                | Pipeline::VppQsv
                | Pipeline::TonemapVaapi
                | Pipeline::Libplacebo
                | Pipeline::LibplaceboSoftware
                | Pipeline::LibplaceboVaapi
                | Pipeline::TonemapOpencl
        )
    {
        options.pipeline = grade_preserving_software_renderer(options.pipeline)?;
    }
    let requested_max_height = u32::try_from(options.target_height)
        .map_err(|_| PlanError::InvalidMediaOption("target_height"))?;
    if !options.pipeline.pairs_with(request.encoder)
        || !options.pipeline.handles(facts.routing_dynamic_range())
        || (facts.requires_dolby_rpu_processing()
            && !options.pipeline.requires_strict_dovi()
            && !matches!(
                options.pipeline,
                Pipeline::DoviTonemapx | Pipeline::DoviPassthrough
            ))
        || request
            .encoder
            .video_codec_for(options.pipeline.output_grade())
            .is_none()
    {
        return Err(PlanError::IncompatibleRenderer);
    }
    let subtitle_rendering = match options.subtitle_burn.as_ref() {
        None => SubtitleRendering::None,
        Some(subtitle) if subtitle.bitmap => SubtitleRendering::BitmapBurn,
        Some(_) => SubtitleRendering::TextBurn,
    };

    let (mut preferred, mut reason) = preferred_backend(request.encoder, options.pipeline, facts);
    // Request decode is independent of the encoder. Require the exact known
    // class and CPU transfer exercised at startup; generic DRM advertisement
    // must never inherit Legacy's speculative hardware admission.
    if request.encoder == Encoder::Software
        && options.pipeline == Pipeline::Cpu
        && facts.normalization_transform_known()
        && facts.rotation_degrees() == Some(0)
        && matches!(facts.codec(), Some("hevc"))
        && matches!(
            (facts.profile(), facts.pixel_format(), facts.bit_depth()),
            (Some("main"), Some("yuv420p"), Some(8))
                | (Some("main 10"), Some("yuv420p10le"), Some(10))
        )
    {
        let surface = surface_contract(
            DecodeBackend::V4l2Request,
            options.pipeline,
            facts,
            request.encoder,
            subtitle_rendering,
        );
        if capabilities.status(DecodeBackend::V4l2Request, facts, &surface)
            == CapabilityStatus::Operational
        {
            preferred = DecodeBackend::V4l2Request;
            reason = DecodeReason::MeasuredPreference;
        }
    }
    if let Some(required) = restrictions.required {
        preferred = required;
        reason = DecodeReason::ContinuationRestriction;
    } else if !restrictions.permits(preferred) {
        if restrictions.permits(DecodeBackend::Software) {
            preferred = DecodeBackend::Software;
            reason = DecodeReason::ContinuationRestriction;
        } else {
            return Err(PlanError::IncompatibleRestriction);
        }
    }
    if policy.force_software_decode() {
        if !restrictions.permits(DecodeBackend::Software) {
            return Err(PlanError::IncompatibleRestriction);
        }
        preferred = DecodeBackend::Software;
        reason = DecodeReason::OperatorSoftwareOverride;
    } else if request.encoder == Encoder::VideoToolbox && codec == "mpeg4" {
        if !restrictions.permits(DecodeBackend::Software) {
            return Err(PlanError::IncompatibleRestriction);
        }
        preferred = DecodeBackend::Software;
        reason = DecodeReason::CompatibilityExclusion;
    }

    // FFmpeg skips autorotation on opaque hardware frames. The initial
    // request path has no post-download transform, including continuations:
    // scalar zero alone cannot rule out a mirrored or malformed matrix.
    if preferred == DecodeBackend::V4l2Request
        && (!facts.normalization_transform_known() || facts.rotation_degrees() != Some(0))
    {
        if restrictions.required == Some(DecodeBackend::V4l2Request) {
            return Err(PlanError::IncompatibleRenderer);
        }
        preferred = DecodeBackend::Software;
        reason = DecodeReason::CompatibilityExclusion;
    }

    if let Some(decoder) = linux_strict_decoder {
        preferred = decoder;
        reason = if policy.force_software_decode() {
            DecodeReason::OperatorSoftwareOverride
        } else if restrictions.required.is_some() {
            DecodeReason::ContinuationRestriction
        } else {
            DecodeReason::MeasuredPreference
        };
    }
    if !pipeline_accepts_decode(options.pipeline, preferred)
        && !(preferred == DecodeBackend::Vaapi
            && options.pipeline == Pipeline::DoviStrictTonemapx
            && options
                .strict_dolby
                .as_ref()
                .is_some_and(|strict| strict.linux_identity().is_some()))
    {
        if preferred == DecodeBackend::Software {
            options.pipeline = grade_preserving_software_renderer(options.pipeline)?;
        } else {
            return Err(PlanError::IncompatibleRenderer);
        }
    }

    let (backend, evidence, reason) = if preferred == DecodeBackend::Software {
        let surface = surface_contract(
            DecodeBackend::Software,
            options.pipeline,
            facts,
            request.encoder,
            subtitle_rendering,
        );
        (
            DecodeBackend::Software,
            software_evidence(capabilities, facts, &surface, policy)?,
            reason,
        )
    } else {
        let preferred_surface = surface_contract(
            preferred,
            options.pipeline,
            facts,
            request.encoder,
            subtitle_rendering,
        );
        match capabilities.status(preferred, facts, &preferred_surface) {
            CapabilityStatus::Qualified => (preferred, DecodeEvidence::Qualified, reason),
            CapabilityStatus::Operational if policy.plan_policy() == DecodePlanPolicy::Legacy => {
                (preferred, DecodeEvidence::Operational, reason)
            }
            CapabilityStatus::Advertised
                if policy.plan_policy() == DecodePlanPolicy::Legacy
                    && preferred != DecodeBackend::V4l2Request =>
            {
                (preferred, DecodeEvidence::LegacyUnverified, reason)
            }
            CapabilityStatus::Unavailable
                if policy.plan_policy() == DecodePlanPolicy::Legacy
                    && preferred != DecodeBackend::V4l2Request =>
            {
                // The old route inferred hardware decode from the encoder and
                // did not carry an independent input capability inventory.
                (preferred, DecodeEvidence::LegacyUnverified, reason)
            }
            CapabilityStatus::Rejected
            | CapabilityStatus::Operational
            | CapabilityStatus::Unavailable
            | CapabilityStatus::Advertised => {
                if !restrictions.permits(DecodeBackend::Software) {
                    return Err(PlanError::CapabilityUnavailable(preferred));
                }
                if !options.pipeline.decode_args().is_empty() {
                    options.pipeline = grade_preserving_software_renderer(options.pipeline)?;
                }
                let surface = surface_contract(
                    DecodeBackend::Software,
                    options.pipeline,
                    facts,
                    request.encoder,
                    subtitle_rendering,
                );
                (
                    DecodeBackend::Software,
                    software_evidence(capabilities, facts, &surface, policy)?,
                    DecodeReason::CapabilityFallback,
                )
            }
        }
    };

    if options
        .strict_dolby
        .as_ref()
        .is_some_and(|strict| strict.linux_identity().is_some())
        && !options
            .strict_dolby
            .as_ref()
            .and_then(|strict| strict.linux_observed_context())
            .is_some_and(|context| context.permits_source(backend, request.encoder, facts))
    {
        return Err(PlanError::IncompatibleRenderer);
    }

    // `None` means the inventory did not name an implementation, so the
    // command names none either and FFmpeg selects its default. The digest
    // records the absence rather than a decoder nobody measured.
    let software_decoder = if backend == DecodeBackend::Software && options.strict_dolby.is_some() {
        if capabilities
            .software_decoder(codec)
            .is_some_and(|implementation| implementation != "hevc")
        {
            return Err(PlanError::SoftwareDecoderUnavailable);
        }
        Some("hevc".to_owned())
    } else if backend == DecodeBackend::Software {
        capabilities.software_decoder(codec).map(str::to_owned)
    } else {
        None
    };
    let codec_contract = super::OutputCodecContract::resolve_with_codec(
        request.encoder,
        options.pipeline,
        options.effective_rate_control,
        options.output_codec,
    )
    .ok_or(PlanError::IncompatibleRenderer)?;
    if request.encoder == Encoder::VideoToolbox && codec_contract.codec == super::VideoCodec::Hevc {
        authorize_macos_hevc(policy, facts, &options)?;
    }
    if options.pipeline.requires_strict_dovi() {
        authorize_strict_p5(policy, facts, &options, request.encoder)?;
    }
    let output_grade = codec_contract.grade;
    let output_encoder = codec_contract
        .encoder_name()
        .ok_or(PlanError::IncompatibleRenderer)?;
    let surface = surface_contract(
        backend,
        options.pipeline,
        facts,
        request.encoder,
        subtitle_rendering,
    );
    let normalization = if request.normalized_geometry {
        if !facts.normalization_transform_known() {
            return Err(PlanError::InvalidFact("display_matrix"));
        }
        let rotation = facts
            .rotation_degrees()
            .ok_or(PlanError::InvalidFact("rotation"))?;
        let sar = facts
            .sample_aspect_ratio()
            .ok_or(PlanError::InvalidFact("sample_aspect_ratio"))?;
        // Manual rotation filters consume software frames. Never silently apply
        // a CPU transpose to opaque hardware surfaces or change a proved route.
        if rotation != 0
            && (backend != DecodeBackend::Software
                || !matches!(
                    options.pipeline,
                    Pipeline::Cpu
                        | Pipeline::DoviTonemapx
                        | Pipeline::DoviPassthrough
                        | Pipeline::Hdr10Passthrough
                ))
        {
            return Err(PlanError::IncompatibleRenderer);
        }
        Some(NormalizedGeometry {
            rotation_degrees: rotation,
            sample_aspect_ratio: sar,
            rate_profile: request.rate_profile,
            frame_rate: request
                .rate_profile
                .and_then(|_| facts.planned_frame_rate()),
        })
    } else {
        None
    };
    let effective_geometry = if let Some(normalization) = normalization {
        let (width, height) = (
            facts.width.ok_or(PlanError::InvalidFact("width"))?,
            facts.height.ok_or(PlanError::InvalidFact("height"))?,
        );
        // Square-pixel normalization preserves the source's displayed raster.
        // Bounding anamorphic width by coded width would discard vertical detail
        // (1440x1080 SAR4:3 must normalize to 1920x1080, not 1440x810).
        let width = u32::try_from(
            u64::from(width) * u64::from(normalization.sample_aspect_ratio.numerator())
                / u64::from(normalization.sample_aspect_ratio.denominator()),
        )
        .map_err(|_| PlanError::InvalidFact("square_pixel_source_width"))?;
        let (width, height) = if matches!(normalization.rotation_degrees, 90 | 270) {
            (height, width)
        } else {
            (width, height)
        };
        Some(
            facts
                .displayed_aspect()
                .ok_or(PlanError::InvalidFact("display_geometry"))?
                .output_within(width, height.min(requested_max_height))
                .ok_or(PlanError::InvalidFact("output_geometry"))?,
        )
    } else {
        effective_output_geometry(facts, requested_max_height)
    };
    if options
        .strict_dolby
        .as_ref()
        .is_some_and(|strict| strict.linux_identity().is_some())
    {
        let (width, height) =
            effective_geometry.ok_or(PlanError::InvalidFact("output_geometry"))?;
        if !options
            .strict_dolby
            .as_ref()
            .and_then(|strict| strict.linux_observed_context())
            .is_some_and(|context| {
                context.permits_output(backend, request.encoder, facts, width, height)
            })
        {
            return Err(PlanError::IncompatibleRenderer);
        }
    }
    if options.video_sample_envelope == VideoSampleEnvelope::AvcConstrainedBaseline {
        validate_constrained_baseline(request, facts, effective_geometry, deinterlace)?;
    }
    if options.video_sample_envelope == VideoSampleEnvelope::ContinuousAvcHigh50 {
        let (width, height) =
            effective_geometry.ok_or(PlanError::InvalidFact("output_geometry"))?;
        let rate = facts
            .frame_rate()
            .value()
            .ok_or(PlanError::InvalidFact("frame_rate"))?;
        if options.effective_rate_control != EffectiveRateControl::Vbr
            || deinterlace != Deinterlace::None
            || facts.frame_rate().provenance() == FrameRateProvenance::Nominal
            || !continuous_avc_envelope_accepts(
                width,
                height,
                rate.numerator(),
                rate.denominator(),
                options.video_bitrate_kbps,
            )
        {
            return Err(PlanError::InvalidMediaOption("continuous_video_envelope"));
        }
    }
    if let Some(profile) = request.rate_profile {
        let (width, height) =
            effective_geometry.ok_or(PlanError::InvalidFact("output_geometry"))?;
        let rate = facts
            .frame_rate()
            .value()
            .ok_or(PlanError::InvalidFact("frame_rate"))?;
        if output_grade != OutputGrade::Sdr
            || height != 1440
            || width > 2560
            || options.video_bitrate_kbps != profile.video_bitrate_kbps()
            || options.effective_rate_control != EffectiveRateControl::Vbr
            || u64::from(rate.numerator()) > 30 * u64::from(rate.denominator())
            || facts.frame_rate().provenance() == FrameRateProvenance::Nominal
            || deinterlace != Deinterlace::None
        {
            return Err(PlanError::InvalidMediaOption("auto_quality_rate_profile"));
        }
    }
    let output_contract = PresentationContract {
        output_grade,
        output_codec: codec_contract.codec.name().to_owned(),
        output_encoder: output_encoder.to_owned(),
        output_profile: match output_grade {
            OutputGrade::Sdr if codec_contract.codec == super::VideoCodec::Hevc => {
                Some("main".to_owned())
            }
            OutputGrade::Hdr10 => Some("main10".to_owned()),
            OutputGrade::Sdr if options.video_sample_envelope.avc_output_profile().is_some() => {
                options
                    .video_sample_envelope
                    .avc_output_profile()
                    .map(str::to_owned)
            }
            OutputGrade::Sdr
                if request.encoder == Encoder::Software || request.rate_profile.is_some() =>
            {
                Some("high".to_owned())
            }
            OutputGrade::Sdr => None,
        },
        sdr_avc: None,
        vaapi_hdr_policy: None,
        output_pixel_format: output_grade.pixel_format().to_owned(),
        output_dynamic_range: output_grade.delivered_dynamic_range().to_owned(),
        output_transfer: output_grade.transfer().to_owned(),
        output_matrix: output_grade.matrix().to_owned(),
        output_primaries: output_grade.primaries().to_owned(),
        width_rule: if normalization.is_some() {
            OutputWidthRule::UprightSquareEvenV1
        } else {
            OutputWidthRule::PreserveAspectEven
        },
        normalized_geometry: normalization,
        audio_present: normalization.map(|_| options.input_has_audio),
        requested_max_height,
        effective_width: effective_geometry.map(|geometry| geometry.0),
        effective_height: effective_geometry.map(|geometry| geometry.1),
        audio_channels: options.audio_channels,
        audio_bitrate_kbps: options.audio_bitrate_kbps,
        audio: options.audio.clone(),
        audio_index: options.audio_index,
        subtitle_index: options
            .subtitle_burn
            .as_ref()
            .map(|subtitle| subtitle.subtitle_index),
        subtitle_rendering,
        audio_offset_ms: options.audio_offset_ms,
    };
    if macos_processing_selection == Some(MacosProcessingSelection::Selected)
        && !options.pipeline.requires_strict_dovi()
        && !matches!(
            options.pipeline,
            Pipeline::VtScaleSdr | Pipeline::VtToneMapMetal | Pipeline::VtScaleHdr10
        )
    {
        macos_processing_selection = Some(MacosProcessingSelection::CapabilityFallback);
    }
    let macos_processing_identity = if let Some(strict) = &options.strict_dolby {
        strict.macos_identity().cloned()
    } else if matches!(
        options.pipeline,
        Pipeline::VtScaleSdr | Pipeline::VtToneMapMetal | Pipeline::VtScaleHdr10
    ) || (request.encoder == Encoder::VideoToolbox
        && codec_contract.codec == super::VideoCodec::Hevc)
    {
        let context = policy
            .macos_processing()
            .expect("selected Mac graph has context");
        Some(if subtitle_rendering == SubtitleRendering::TextBurn {
            context.text_identity().clone()
        } else {
            context.identity().clone()
        })
    } else {
        if macos_processing_selection == Some(MacosProcessingSelection::Selected) {
            macos_processing_selection = Some(MacosProcessingSelection::CapabilityFallback);
        }
        None
    };
    let output_metadata_policy =
        super::output_metadata_policy_for(options.pipeline, options.tone_map, facts.is_hdr());
    Ok(ResolvedTranscode {
        artifact_qualification: policy.artifact_qualification(),
        enhancement_rate: None,
        decode: ResolvedDecode {
            backend,
            software_decoder,
            input_codec: facts.codec().map(str::to_owned),
            input_video_stream: facts.input_video_stream,
            surface,
            reason,
            evidence,
            policy_revision: policy.policy_revision,
        },
        encoder: request.encoder,
        options,
        source_facts_digest: facts.facts_digest.clone(),
        source_identity: facts.source_identity.clone(),
        source_binding: facts.binding,
        output_contract,
        codec_contract,
        input_dynamic_range: facts.dynamic_range,
        routing_dynamic_range: facts.routing_dynamic_range().map(str::to_owned),
        deinterlace,
        macos_processing_identity,
        macos_processing_selection,
        output_metadata_policy,
    })
}

fn strict_p5_source(facts: &DecodeFacts) -> bool {
    let dolby = facts.dolby_vision();
    facts.codec() == Some("hevc")
        && facts.profile() == Some("main 10")
        && facts.bit_depth() == Some(10)
        && facts.pixel_format() == Some("yuv420p10le")
        && facts.dynamic_range_class() == Some(DynamicRangeClass::DolbyVision)
        && dolby.profile == Some(5)
        && dolby.bl_compat_id == Some(0)
        && dolby.el_present == Some(false)
        && dolby.rpu_present == Some(true)
        && facts.color_space() == Some("ipt-c2")
        && facts.color_range() == Some("pc")
        && facts.scan_type() == ScanType::Progressive
        && facts.normalization_transform_known()
        && facts.rotation_degrees() == Some(0)
        && facts.sample_aspect_ratio() == Rational::new(1, 1)
        && facts
            .width()
            .is_some_and(|width| width >= 2 && width.is_multiple_of(2))
        && facts
            .height()
            .is_some_and(|height| height >= 2 && height.is_multiple_of(2))
        && facts.frame_rate().provenance() == FrameRateProvenance::Average
}

fn strict_p5_graph(pipeline: Pipeline) -> Option<MacosProcessingGraph> {
    match pipeline {
        Pipeline::DoviStrictTonemapx => Some(MacosProcessingGraph::P5SoftwareCpu),
        Pipeline::VtDoviTonemapx => Some(MacosProcessingGraph::P5VtTonemapx),
        Pipeline::VtDoviMetal => Some(MacosProcessingGraph::P5VtMetal),
        Pipeline::DoviMetal => Some(MacosProcessingGraph::P5SoftwareMetal),
        _ => None,
    }
}

fn authorize_strict_p5(
    policy: &DecodePolicySnapshot,
    facts: &DecodeFacts,
    options: &TranscodeMediaOptions,
    encoder: Encoder,
) -> Result<(), PlanError> {
    if let Some(identity) = options
        .strict_dolby
        .as_ref()
        .and_then(super::StrictDolbyPolicy::linux_identity)
    {
        // A pending reprobe publishes no observation. The plan's captured
        // context then authorizes it, exactly as `select_linux_strict_p5`
        // admits it; a current report with another identity still refuses.
        let authorized = match policy.linux_dolby() {
            Some(current) => current.identity() == identity,
            None => options
                .strict_dolby
                .as_ref()
                .and_then(super::StrictDolbyPolicy::linux_observed_context)
                .is_some_and(|captured| captured.identity() == identity),
        };
        if !authorized
            || options.pipeline != Pipeline::DoviStrictTonemapx
            || !strict_p5_source(facts)
            || options.subtitle_burn.is_some()
            || options.output_codec == Some(super::VideoCodec::Hevc)
        {
            return Err(PlanError::IncompatibleRenderer);
        }
        return Ok(());
    }
    let context = policy
        .macos_processing()
        .ok_or(PlanError::IncompatibleRenderer)?;
    let graph = strict_p5_graph(options.pipeline).ok_or(PlanError::IncompatibleRenderer)?;
    if (!context.enabled() && options.strict_dolby.is_none())
        || !(encoder == Encoder::VideoToolbox
            || (encoder == Encoder::Software
                && options.pipeline == Pipeline::DoviStrictTonemapx
                && options.strict_dolby.is_some()))
        || !strict_p5_source(facts)
        || options.subtitle_burn.is_some()
        || options.output_codec == Some(super::VideoCodec::Hevc)
        || !context.permits(options.pipeline)
        || context.graph(graph) != MacosProcessingAvailability::Available
        || options
            .strict_dolby
            .as_ref()
            .is_some_and(|strict| strict.macos_identity() != Some(context.identity()))
    {
        return Err(PlanError::IncompatibleRenderer);
    }
    Ok(())
}

fn select_linux_strict_p5(
    policy: &DecodePolicySnapshot,
    facts: &DecodeFacts,
    options: &TranscodeMediaOptions,
    request: &TranscodeRequest,
    restrictions: &AttemptRestrictions,
) -> Option<DecodeBackend> {
    let captured = options
        .strict_dolby
        .as_ref()
        .and_then(|strict| strict.linux_observed_context());
    let context = captured.or_else(|| policy.linux_dolby())?;
    // Pending reprobe has no new observation. A positively different current
    // identity still refuses recovery; launch fences independently validate
    // the captured objects rather than reacquiring the report's package.
    if captured.is_some()
        && policy
            .linux_dolby()
            .is_some_and(|current| current.identity() != context.identity())
    {
        return None;
    }
    if !strict_p5_source(facts)
        || !matches!(
            options.pipeline,
            Pipeline::DoviTonemapx | Pipeline::DoviStrictTonemapx
        )
        || options.subtitle_burn.is_some()
        || options.output_codec == Some(super::VideoCodec::Hevc)
        || request.rate_profile.is_some()
        || options
            .strict_dolby
            .as_ref()
            .is_some_and(|strict| strict.linux_identity() != Some(context.identity()))
    {
        return None;
    }
    let (width, height) =
        effective_output_geometry(facts, u32::try_from(options.target_height).ok()?)?;
    [DecodeBackend::Vaapi, DecodeBackend::Software]
        .into_iter()
        .find(|backend| {
            restrictions.permits(*backend)
                && restrictions
                    .required
                    .is_none_or(|required| required == *backend)
                && (!policy.force_software_decode() || *backend == DecodeBackend::Software)
                && context.permits_output(*backend, request.encoder, facts, width, height)
        })
}

fn select_strict_p5_pipeline(
    context: &MacosProcessingContext,
    request: &TranscodeRequest,
    facts: &DecodeFacts,
    policy: &DecodePolicySnapshot,
    restrictions: &AttemptRestrictions,
) -> Option<Pipeline> {
    if (!context.enabled() && request.options.strict_dolby.is_none())
        || !strict_p5_source(facts)
        || !(request.encoder == Encoder::VideoToolbox
            || (request.encoder == Encoder::Software && request.options.strict_dolby.is_some()))
        || request.options.subtitle_burn.is_some()
        || request.options.pipeline.output_grade() != OutputGrade::Sdr
        || request.options.output_codec == Some(super::VideoCodec::Hevc)
        || request.rate_profile.is_some()
        || !matches!(
            request.options.pipeline,
            Pipeline::Cpu
                | Pipeline::DoviTonemapx
                | Pipeline::DoviStrictTonemapx
                | Pipeline::VtDoviTonemapx
                | Pipeline::VtDoviMetal
                | Pipeline::DoviMetal
        )
    {
        return None;
    }
    let retained = request.options.strict_dolby.is_some();
    let candidates = if retained {
        [
            request.options.pipeline,
            Pipeline::DoviStrictTonemapx,
            Pipeline::DoviStrictTonemapx,
            Pipeline::DoviStrictTonemapx,
        ]
    } else {
        [
            Pipeline::VtDoviMetal,
            Pipeline::VtDoviTonemapx,
            Pipeline::DoviMetal,
            Pipeline::DoviStrictTonemapx,
        ]
    };
    candidates.into_iter().find(|pipeline| {
        let backend = if pipeline.requires_software_decode() {
            DecodeBackend::Software
        } else {
            DecodeBackend::VideoToolbox
        };
        (!policy.force_software_decode() || backend == DecodeBackend::Software)
            && pipeline.pairs_with(request.encoder)
            && restrictions.permits(backend)
            && context.permits(*pipeline)
            && strict_p5_graph(*pipeline)
                .is_some_and(|graph| context.graph(graph) == MacosProcessingAvailability::Available)
    })
}

fn authorize_macos_hevc(
    policy: &DecodePolicySnapshot,
    facts: &DecodeFacts,
    options: &TranscodeMediaOptions,
) -> Result<(), PlanError> {
    let context = policy
        .macos_processing()
        .ok_or(PlanError::IncompatibleRenderer)?;
    if options.output_codec != Some(super::VideoCodec::Hevc)
        || !context.hevc_output_enabled()
        || options.subtitle_burn.is_some()
        || options.effective_rate_control != EffectiveRateControl::Vbr
        || options.video_sample_envelope != VideoSampleEnvelope::EncoderDefault
        || facts.scan_type() != ScanType::Progressive
        || !facts.normalization_transform_known()
        || facts.rotation_degrees() != Some(0)
        || facts.sample_aspect_ratio() != Rational::new(1, 1)
        || facts
            .width()
            .is_none_or(|width| width < 2 || width % 2 != 0)
        || facts
            .height()
            .is_none_or(|height| height < 2 || height % 2 != 0)
        || facts.frame_rate().provenance() != FrameRateProvenance::Average
        || facts.color_range() != Some("tv")
    {
        return Err(PlanError::IncompatibleRenderer);
    }
    if !matches!(
        (
            facts.codec(),
            facts.profile(),
            facts.bit_depth(),
            facts.pixel_format()
        ),
        (
            Some("h264"),
            Some("baseline" | "constrained baseline" | "main" | "high"),
            Some(8),
            Some("yuv420p")
        ) | (Some("hevc"), Some("main"), Some(8), Some("yuv420p"))
            | (Some("hevc"), Some("main 10"), Some(10), Some("yuv420p10le"))
    ) {
        return Err(PlanError::IncompatibleRenderer);
    }
    let graph = match (
        facts.dynamic_range_class(),
        options.pipeline,
        options.pipeline.output_grade(),
    ) {
        (Some(DynamicRangeClass::Sdr), Pipeline::VtScaleSdr, OutputGrade::Sdr)
            if facts.color_space() == Some("bt709")
                && facts.color_primaries() == Some("bt709")
                && facts.color_transfer() == Some("bt709") =>
        {
            MacosProcessingGraph::HevcSdr
        }
        (Some(DynamicRangeClass::Sdr), Pipeline::Cpu, OutputGrade::Sdr)
            if facts.color_space() == Some("bt709")
                && facts.color_primaries() == Some("bt709")
                && facts.color_transfer() == Some("bt709") =>
        {
            MacosProcessingGraph::HevcSdrHost
        }
        (Some(DynamicRangeClass::Hdr10), Pipeline::VtScaleHdr10, OutputGrade::Hdr10)
            if facts.bit_depth() == Some(10)
                && facts.color_space() == Some("bt2020nc")
                && facts.color_primaries() == Some("bt2020")
                && facts.color_transfer() == Some("smpte2084") =>
        {
            MacosProcessingGraph::HevcHdr10
        }
        (Some(DynamicRangeClass::Hdr10), Pipeline::Hdr10Passthrough, OutputGrade::Hdr10)
            if facts.bit_depth() == Some(10)
                && facts.color_space() == Some("bt2020nc")
                && facts.color_primaries() == Some("bt2020")
                && facts.color_transfer() == Some("smpte2084") =>
        {
            MacosProcessingGraph::HevcHdr10Host
        }
        _ => return Err(PlanError::IncompatibleRenderer),
    };
    if context.graph(graph) != MacosProcessingAvailability::Available
        || !context.permits(options.pipeline)
    {
        return Err(PlanError::IncompatibleRenderer);
    }
    Ok(())
}

fn select_macos_processing(
    context: &MacosProcessingContext,
    request: &TranscodeRequest,
    facts: &DecodeFacts,
    policy: &DecodePolicySnapshot,
    restrictions: &AttemptRestrictions,
) -> MacosProcessingSelection {
    use MacosProcessingSelection as Selection;
    if select_strict_p5_pipeline(context, request, facts, policy, restrictions).is_some() {
        return Selection::Selected;
    }
    if !context.enabled() {
        return Selection::Disabled;
    }
    if policy.force_software_decode() {
        return Selection::DecoderOverride;
    }
    if !restrictions.permits(DecodeBackend::VideoToolbox) {
        return Selection::RecoveryRestriction;
    }
    let options = &request.options;
    if request.encoder != Encoder::VideoToolbox
        || !matches!(
            options.pipeline,
            Pipeline::Cpu
                | Pipeline::VtScaleSdr
                | Pipeline::VtToneMapMetal
                | Pipeline::VtScaleHdr10
                | Pipeline::Hdr10Passthrough
        )
        || (options.pipeline.output_grade() == OutputGrade::Hdr10
            && options.subtitle_burn.is_some())
        || (request.rate_profile.is_some()
            && !(request.rate_profile == Some(AutoQualityRateProfile::H264Sdr1440P30V1)
                && request.normalized_geometry
                && options.pipeline.output_grade() == OutputGrade::Sdr
                && options.output_codec != Some(super::VideoCodec::Hevc)
                && facts.scan_type() == ScanType::Progressive
                && matches!(
                    facts.dynamic_range_class(),
                    Some(DynamicRangeClass::Sdr | DynamicRangeClass::Hdr10)
                )))
        || !matches!(
            options.video_sample_envelope,
            VideoSampleEnvelope::EncoderDefault | VideoSampleEnvelope::ContinuousAvcHigh50
        )
    {
        return Selection::PresentationConstraint;
    }
    // ContinuousAvcHigh50 retains the existing normalized, video-only VBR
    // envelope admission and its High5.0 encoder/sample-clock owners below.
    // The proved Mac graphs can transport that unchanged presentation recipe.
    // Opaque VT frames do not inherit CPU rotation/SAR/rate normalization.
    // Initial graphs preserve only a proved progressive, upright, even raster
    // with square pixels and a known constant cadence.
    if !matches!(
        facts.scan_type(),
        ScanType::Progressive | ScanType::Interlaced(_)
    ) || (matches!(facts.scan_type(), ScanType::Interlaced(_))
        && options.subtitle_burn.is_some())
        || !facts.normalization_transform_known()
        || facts.rotation_degrees() != Some(0)
        || facts.sample_aspect_ratio() != Rational::new(1, 1)
        || facts
            .width()
            .is_none_or(|width| width < 2 || width % 2 != 0)
        || facts
            .height()
            .is_none_or(|height| height < 2 || height % 2 != 0)
        || facts.frame_rate().provenance() != FrameRateProvenance::Average
    {
        return Selection::PresentationConstraint;
    }
    // The interlace extension observes H.2648-bit TFF/BFF. MPEG-2/A53
    // recordings and unobserved interlaced HEVC remain incumbent routes;
    // the live-only caption suppression is not copied into file output.
    if matches!(facts.scan_type(), ScanType::Interlaced(_))
        && (facts.codec() != Some("h264") || facts.bit_depth() != Some(8))
    {
        return Selection::IncompatibleInput;
    }
    let codec_supported = matches!(
        (
            facts.codec(),
            facts.profile(),
            facts.bit_depth(),
            facts.pixel_format()
        ),
        (
            Some("h264"),
            Some("baseline" | "constrained baseline" | "main" | "high"),
            Some(8),
            Some("yuv420p")
        ) | (Some("hevc"), Some("main"), Some(8), Some("yuv420p"))
            | (Some("hevc"), Some("main 10"), Some(10), Some("yuv420p10le"))
    );
    if !codec_supported || facts.color_range() != Some("tv") {
        return Selection::IncompatibleInput;
    }
    let (pipeline, availability) = match facts.dynamic_range_class() {
        Some(DynamicRangeClass::Sdr)
            if facts.color_space() == Some("bt709")
                && facts.color_primaries() == Some("bt709")
                && facts.color_transfer() == Some("bt709") =>
        {
            if options.output_codec == Some(super::VideoCodec::Hevc)
                && (!context.hevc_output_enabled()
                    || options.subtitle_burn.is_some()
                    || facts.scan_type() != ScanType::Progressive)
            {
                return Selection::PresentationConstraint;
            }
            let graph = match options.subtitle_burn.as_ref() {
                None if matches!(facts.scan_type(), ScanType::Interlaced(_)) => {
                    MacosProcessingGraph::SdrBwdifFrame
                }
                None if options.output_codec == Some(super::VideoCodec::Hevc) => {
                    MacosProcessingGraph::HevcSdr
                }
                None => MacosProcessingGraph::SdrScale,
                Some(burn) if burn.bitmap => MacosProcessingGraph::SdrBitmapBurn,
                Some(_) => MacosProcessingGraph::SdrTextBurn,
            };
            (Pipeline::VtScaleSdr, context.graph(graph))
        }
        Some(DynamicRangeClass::Hdr10)
            if facts.bit_depth() == Some(10)
                && facts.color_space() == Some("bt2020nc")
                && facts.color_primaries() == Some("bt2020")
                && facts.color_transfer() == Some("smpte2084") =>
        {
            if options.pipeline.output_grade() == OutputGrade::Hdr10 {
                if !context.hevc_output_enabled() || facts.scan_type() != ScanType::Progressive {
                    return Selection::PresentationConstraint;
                }
                return match context.graph(MacosProcessingGraph::HevcHdr10) {
                    MacosProcessingAvailability::Available
                        if context.permits(Pipeline::VtScaleHdr10) =>
                    {
                        Selection::Selected
                    }
                    MacosProcessingAvailability::Available => Selection::RecoveryRestriction,
                    MacosProcessingAvailability::Pending => Selection::ProbePending,
                    MacosProcessingAvailability::Unavailable => Selection::RuntimeProbeFailed,
                };
            }
            if options.tone_map == ToneMap::None {
                return Selection::PresentationConstraint;
            }
            let graph = match options.subtitle_burn.as_ref() {
                None => MacosProcessingGraph::Hdr10Metal,
                Some(burn) if burn.bitmap => MacosProcessingGraph::Hdr10BitmapBurn,
                Some(_) => MacosProcessingGraph::Hdr10TextBurn,
            };
            (Pipeline::VtToneMapMetal, context.graph(graph))
        }
        Some(DynamicRangeClass::Hlg)
            if facts.bit_depth() == Some(10)
                && facts.color_space() == Some("bt2020nc")
                && facts.color_primaries() == Some("bt2020")
                && facts.color_transfer() == Some("arib-std-b67") =>
        {
            if options.tone_map == ToneMap::None {
                return Selection::PresentationConstraint;
            }
            let graph = match options.subtitle_burn.as_ref() {
                None => MacosProcessingGraph::HlgMetal,
                Some(burn) if burn.bitmap => MacosProcessingGraph::HlgBitmapBurn,
                Some(_) => MacosProcessingGraph::HlgTextBurn,
            };
            (Pipeline::VtToneMapMetal, context.graph(graph))
        }
        _ => return Selection::IncompatibleInput,
    };
    if options.pipeline != Pipeline::Cpu && options.pipeline != pipeline {
        return Selection::IncompatibleInput;
    }
    if !context.permits(pipeline) {
        return Selection::RecoveryRestriction;
    }
    match availability {
        MacosProcessingAvailability::Pending => Selection::ProbePending,
        MacosProcessingAvailability::Unavailable => Selection::RuntimeProbeFailed,
        MacosProcessingAvailability::Available => Selection::Selected,
    }
}

fn effective_output_geometry(facts: &DecodeFacts, requested_max_height: u32) -> Option<(u32, u32)> {
    let source_width = u64::from(facts.width?);
    let source_height = u64::from(facts.height?);
    let raw_height = u64::from(requested_max_height).min(source_height).max(2);
    // Preserve the shipping builder's order: derive aspect width from the raw
    // capped height, then round both output dimensions down for yuv420p.
    let width =
        ((source_width.checked_mul(raw_height)? + source_height / 2) / source_height).max(2) & !1;
    let height = raw_height & !1;
    Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
}

fn validate_media_options(options: &TranscodeMediaOptions) -> Result<(), PlanError> {
    if let Some(audio) = &options.audio {
        if !audio.valid_snapshot() {
            return Err(PlanError::InvalidMediaOption("audio_delivery"));
        }
        match &audio.action {
            crate::playback::audio::AudioAction::Encode {
                channels,
                bitrate_kbps,
                ..
            } if options.audio_channels != u32::from(*channels)
                || options.audio_bitrate_kbps != *bitrate_kbps =>
            {
                return Err(PlanError::InvalidMediaOption("audio_delivery"));
            }
            crate::playback::audio::AudioAction::Copy { .. } if options.audio_offset_ms != 0 => {
                return Err(PlanError::InvalidMediaOption("audio_delivery"));
            }
            _ => {}
        }
    }
    if options.target_height < 2 {
        return Err(PlanError::InvalidMediaOption("target_height"));
    }
    if options.video_bitrate_kbps == 0 {
        return Err(PlanError::InvalidMediaOption("video_bitrate_kbps"));
    }
    if options.audio_channels == 0 {
        return Err(PlanError::InvalidMediaOption("audio_channels"));
    }
    if options.audio_bitrate_kbps == 0 {
        return Err(PlanError::InvalidMediaOption("audio_bitrate_kbps"));
    }
    if options.audio_index.is_some_and(|index| index < 0) {
        return Err(PlanError::InvalidMediaOption("audio_index"));
    }
    if options
        .subtitle_burn
        .as_ref()
        .is_some_and(|subtitle| subtitle.subtitle_index < 0)
    {
        return Err(PlanError::InvalidMediaOption("subtitle_index"));
    }
    if !(-15_000..=15_000).contains(&options.audio_offset_ms) {
        return Err(PlanError::InvalidMediaOption("audio_offset_ms"));
    }
    Ok(())
}

fn pipeline_accepts_decode(pipeline: Pipeline, backend: DecodeBackend) -> bool {
    match pipeline {
        Pipeline::VtDoviTonemapx | Pipeline::VtDoviMetal => backend == DecodeBackend::VideoToolbox,
        Pipeline::DoviStrictTonemapx | Pipeline::DoviMetal => backend == DecodeBackend::Software,
        Pipeline::VtScaleSdr | Pipeline::VtToneMapMetal | Pipeline::VtScaleHdr10 => {
            backend == DecodeBackend::VideoToolbox
        }
        Pipeline::TonemapCuda => backend == DecodeBackend::Cuda,
        Pipeline::VppQsv => backend == DecodeBackend::Qsv,
        Pipeline::TonemapVaapi | Pipeline::LibplaceboVaapi => backend == DecodeBackend::Vaapi,
        Pipeline::DoviTonemapx | Pipeline::DoviPassthrough => backend == DecodeBackend::Software,
        Pipeline::Libplacebo
        | Pipeline::LibplaceboSoftware
        | Pipeline::TonemapOpencl
        | Pipeline::Hdr10Passthrough
        | Pipeline::Cpu => true,
    }
}

fn software_evidence(
    capabilities: &DecodeCapabilities,
    facts: &DecodeFacts,
    surface: &DecodeSurfaceContract,
    policy: &DecodePolicySnapshot,
) -> Result<DecodeEvidence, PlanError> {
    let codec = facts.codec().ok_or(PlanError::MissingCodec)?;
    // The startup inventory lists a small canonical set of codec families. A
    // VC-1, MPEG-1 or ProRes source is absent from it and still decodes: the
    // pre-plan command named no decoder and FFmpeg chose one. Refusing here
    // would turn "this node has not inventoried your codec" into "this title
    // cannot be played", which is a regression, not a safety property. Under
    // `Enforce` the inventory is the contract and the refusal stands.
    if !capabilities.decodes_in_software(codec) && policy.plan_policy() != DecodePlanPolicy::Legacy
    {
        return Err(PlanError::SoftwareDecoderUnavailable);
    }
    match capabilities.status(DecodeBackend::Software, facts, surface) {
        CapabilityStatus::Qualified => Ok(DecodeEvidence::Qualified),
        CapabilityStatus::Unavailable | CapabilityStatus::Advertised
            if policy.plan_policy() == DecodePlanPolicy::Legacy =>
        {
            Ok(DecodeEvidence::LegacyUnverified)
        }
        CapabilityStatus::Unavailable
        | CapabilityStatus::Advertised
        | CapabilityStatus::Operational
        | CapabilityStatus::Rejected => {
            Err(PlanError::CapabilityUnavailable(DecodeBackend::Software))
        }
    }
}

fn preferred_backend(
    encoder: Encoder,
    pipeline: Pipeline,
    facts: &DecodeFacts,
) -> (DecodeBackend, DecodeReason) {
    if pipeline.requires_software_decode() {
        return (DecodeBackend::Software, DecodeReason::RendererRequirement);
    }
    match pipeline {
        Pipeline::VtDoviTonemapx
        | Pipeline::VtDoviMetal
        | Pipeline::VtScaleSdr
        | Pipeline::VtToneMapMetal
        | Pipeline::VtScaleHdr10 => {
            return (
                DecodeBackend::VideoToolbox,
                DecodeReason::RendererRequirement,
            );
        }
        Pipeline::TonemapCuda => return (DecodeBackend::Cuda, DecodeReason::LegacyPreference),
        Pipeline::VppQsv => return (DecodeBackend::Qsv, DecodeReason::LegacyPreference),
        Pipeline::TonemapVaapi | Pipeline::LibplaceboVaapi => {
            return (DecodeBackend::Vaapi, DecodeReason::LegacyPreference);
        }
        _ => {}
    }
    let heavy =
        super::heavy_hevc_source(facts.codec(), facts.is_hdr(), facts.width(), facts.height());
    let backend = match encoder {
        Encoder::Software => DecodeBackend::Software,
        Encoder::Nvenc => DecodeBackend::Cuda,
        Encoder::VideoToolbox => DecodeBackend::VideoToolbox,
        Encoder::Qsv if heavy => DecodeBackend::Qsv,
        Encoder::Vaapi if heavy => DecodeBackend::Vaapi,
        Encoder::Qsv | Encoder::Vaapi => DecodeBackend::Software,
    };
    (backend, DecodeReason::LegacyPreference)
}

fn grade_preserving_software_renderer(pipeline: Pipeline) -> Result<Pipeline, PlanError> {
    let fallback = pipeline.fallback().ok_or(PlanError::IncompatibleRenderer)?;
    if fallback.output_grade() != pipeline.output_grade() {
        return Err(PlanError::IncompatibleRenderer);
    }
    Ok(fallback)
}

fn surface_contract(
    backend: DecodeBackend,
    pipeline: Pipeline,
    facts: &DecodeFacts,
    encoder: Encoder,
    subtitle_rendering: SubtitleRendering,
) -> DecodeSurfaceContract {
    let ten_bit = facts.bit_depth().is_some_and(|depth| depth >= 10) || facts.is_hdr();
    let decode_domain = match backend {
        DecodeBackend::VideoToolbox
            if matches!(
                pipeline,
                Pipeline::VtDoviTonemapx
                    | Pipeline::VtDoviMetal
                    | Pipeline::VtScaleSdr
                    | Pipeline::VtToneMapMetal
                    | Pipeline::VtScaleHdr10
            ) =>
        {
            FrameDomain::VideoToolbox
        }
        DecodeBackend::Cuda if pipeline == Pipeline::TonemapCuda => FrameDomain::Cuda,
        DecodeBackend::Qsv => FrameDomain::Qsv,
        DecodeBackend::Vaapi => FrameDomain::Vaapi,
        DecodeBackend::V4l2Request => FrameDomain::DrmPrime,
        DecodeBackend::Software | DecodeBackend::VideoToolbox | DecodeBackend::Cuda => {
            FrameDomain::SystemMemory
        }
    };
    let vendor_native = matches!(
        (decode_domain, pipeline),
        (FrameDomain::Cuda, Pipeline::TonemapCuda)
            | (FrameDomain::Qsv, Pipeline::VppQsv)
            | (
                FrameDomain::Vaapi,
                Pipeline::TonemapVaapi | Pipeline::LibplaceboVaapi
            )
    );
    let decoder_download_format = if decode_domain == FrameDomain::DrmPrime {
        // The Pi FFmpeg DRM transfer converts SAND to planar 4:2:0;
        // preserve Main10 rather than requesting its lossy NV12 option.
        Some(if ten_bit { "yuv420p10le" } else { "yuv420p" }.to_owned())
    } else if matches!(decode_domain, FrameDomain::Qsv | FrameDomain::Vaapi) && !vendor_native {
        Some(if ten_bit { "p010le" } else { "nv12" }.to_owned())
    } else {
        None
    };
    let renderer_domain = match pipeline {
        Pipeline::VtDoviMetal | Pipeline::DoviMetal => FrameDomain::VideoToolbox,
        Pipeline::DoviStrictTonemapx | Pipeline::VtDoviTonemapx => FrameDomain::SystemMemory,
        Pipeline::VtScaleSdr | Pipeline::VtToneMapMetal | Pipeline::VtScaleHdr10 => {
            FrameDomain::VideoToolbox
        }
        Pipeline::TonemapCuda => FrameDomain::Cuda,
        Pipeline::VppQsv => FrameDomain::Qsv,
        Pipeline::TonemapVaapi => FrameDomain::Vaapi,
        Pipeline::Libplacebo | Pipeline::LibplaceboVaapi => FrameDomain::Vulkan,
        Pipeline::TonemapOpencl if facts.is_hdr() => FrameDomain::OpenCl,
        Pipeline::TonemapOpencl
        | Pipeline::LibplaceboSoftware
        | Pipeline::DoviTonemapx
        | Pipeline::DoviPassthrough
        | Pipeline::Hdr10Passthrough
        | Pipeline::Cpu => FrameDomain::SystemMemory,
    };
    let renderer_upload_format = match renderer_domain {
        FrameDomain::VideoToolbox if pipeline == Pipeline::DoviMetal => Some("p010le".to_owned()),
        FrameDomain::Vulkan if pipeline == Pipeline::LibplaceboVaapi => None,
        FrameDomain::Vulkan => decoder_download_format
            .clone()
            .or_else(|| facts.pixel_format.clone()),
        FrameDomain::OpenCl => Some("p010le".to_owned()),
        FrameDomain::VideoToolbox
        | FrameDomain::Cuda
        | FrameDomain::Qsv
        | FrameDomain::Vaapi
        | FrameDomain::SystemMemory
        | FrameDomain::DrmPrime => None,
    };
    let renderer_download_format = match pipeline {
        Pipeline::DoviStrictTonemapx
        | Pipeline::VtDoviTonemapx
        | Pipeline::VtDoviMetal
        | Pipeline::DoviMetal => None,
        Pipeline::Libplacebo => Some("nv12".to_owned()),
        Pipeline::TonemapOpencl if facts.is_hdr() => Some("nv12".to_owned()),
        Pipeline::VtScaleSdr
        | Pipeline::VtToneMapMetal
        | Pipeline::VtScaleHdr10
        | Pipeline::TonemapCuda
        | Pipeline::VppQsv
        | Pipeline::TonemapVaapi
        | Pipeline::LibplaceboVaapi
            if subtitle_rendering != SubtitleRendering::None =>
        {
            Some("nv12".to_owned())
        }
        Pipeline::VtScaleSdr
        | Pipeline::VtToneMapMetal
        | Pipeline::VtScaleHdr10
        | Pipeline::TonemapCuda
        | Pipeline::VppQsv
        | Pipeline::TonemapVaapi
        | Pipeline::LibplaceboVaapi
        | Pipeline::TonemapOpencl
        | Pipeline::LibplaceboSoftware
        | Pipeline::DoviTonemapx
        | Pipeline::DoviPassthrough
        | Pipeline::Hdr10Passthrough
        | Pipeline::Cpu => None,
    };
    let rendered_domain = if renderer_download_format.is_some() {
        FrameDomain::SystemMemory
    } else if pipeline == Pipeline::LibplaceboVaapi && encoder == Encoder::Qsv {
        // Mapped back to VA-API, then into QSV on the shared VA display
        // (`Pipeline::encoder_handoff`): the encoder reads it with no upload.
        FrameDomain::Qsv
    } else if pipeline == Pipeline::LibplaceboVaapi {
        // The renderer's Vulkan output is hardware-mapped back to VA-API.
        FrameDomain::Vaapi
    } else {
        renderer_domain
    };
    let encoder_upload_domain = match encoder {
        Encoder::Qsv if rendered_domain != FrameDomain::Qsv => Some(FrameDomain::Qsv),
        Encoder::Vaapi if rendered_domain != FrameDomain::Vaapi => Some(FrameDomain::Vaapi),
        Encoder::Software
        | Encoder::Nvenc
        | Encoder::Qsv
        | Encoder::Vaapi
        | Encoder::VideoToolbox => None,
    };
    let encoder_upload_format = match encoder_upload_domain {
        Some(FrameDomain::Qsv) if pipeline.output_grade() == OutputGrade::Hdr10 => {
            Some("p010le".to_owned())
        }
        Some(FrameDomain::Qsv | FrameDomain::Vaapi) => Some("nv12".to_owned()),
        Some(
            FrameDomain::VideoToolbox
            | FrameDomain::SystemMemory
            | FrameDomain::Cuda
            | FrameDomain::Vulkan
            | FrameDomain::OpenCl
            | FrameDomain::DrmPrime,
        )
        | None => None,
    };
    DecodeSurfaceContract {
        decode_domain,
        decoder_download_format,
        renderer_domain,
        renderer_upload_format,
        renderer_download_format,
        encoder_upload_domain,
        encoder_upload_format,
        required_side_data: pipeline.requires_software_decode() || pipeline.requires_strict_dovi(),
    }
}

#[cfg(test)]
mod software_vulkan_tests;

#[cfg(test)]
mod frame_rate_tests {
    use super::{parse_frame_rate, FrameRateProvenance, Rational};

    /// A constant-rate WEB-DL whose container average misses 24/1 by 99 in
    /// 1.8 billion has a frame rate; it is not a variable-rate stream.
    #[test]
    fn an_average_within_a_hair_of_the_nominal_rate_is_the_nominal_rate() {
        let rate = parse_frame_rate(&serde_json::json!({
            "avg_frame_rate": "1814437059/75601540",
            "r_frame_rate": "24/1",
        }));
        assert_eq!(rate.value, Rational::new(24, 1));
        assert_eq!(rate.provenance, FrameRateProvenance::Average);
        let variable = parse_frame_rate(&serde_json::json!({
            "avg_frame_rate": "2950/100",
            "r_frame_rate": "30/1",
        }));
        assert_eq!(variable.value, None);
        assert_eq!(variable.provenance, FrameRateProvenance::Variable);
    }
}
