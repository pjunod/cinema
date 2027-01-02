use plurx_core::domain::MediaFile;

use super::start_response::DecisionResponse;

/// The header that carries a viewer's remaining start, from the client to its
/// create and, on a shared create, from the receiver on to the Source.
pub const STARTUP_REMAINING_HEADER: &str = "x-plurx-startup-remaining-ms";

pub fn exact_manual_encode_candidate(
    catalog: &[plurx_core::playback::candidate::QualityCandidate],
    height: i64,
    hdr10_requested: bool,
) -> Option<&plurx_core::playback::candidate::QualityCandidate> {
    use plurx_core::playback::candidate::CandidateRoute;
    catalog.iter().find(|candidate| {
        candidate.route == CandidateRoute::Encode
            && candidate.decoder_compatible
            && i64::from(candidate.target_height) == height
            && (candidate.grade == plurx_core::transcode::OutputGrade::Hdr10) == hdr10_requested
    })
}

/// One resolved plan: the recipe a create body would produce right now.
///
/// M6's preparation decision has to ask *"if this client's selection were
/// honoured, what would we deliver?"* without creating anything, and that is
/// the same question `create` answers on its way to admission. Answered once,
/// here, rather than twice in two places that agree today —
/// [M6-CALLER-HANDOFF.md](../../../docs/playback-control/M6-CALLER-HANDOFF.md) §3.2. **Do
/// not grow a second resolver.** The drift would be invisible, because both
/// sides would look correct in isolation.
pub struct ResolvedPlan {
    pub selected_candidate: Option<plurx_core::playback::candidate::QualityCandidate>,
    /// Canonical request-local evidence. Never reconstruct it from control caps.
    pub quality_catalog: Option<crate::media_pool::QualityCatalogResult>,
    pub request: crate::transcode::SessionRequest,
    /// Actual Auto policy after geometry/copy normalization, not wire intent.
    pub candidate_auto_policy: bool,
    pub candidate_route: Option<plurx_core::playback::candidate::CandidateRoute>,
    pub candidate_cost_proof: Option<crate::vodserve::retained::MeasuredCandidateCostProof>,
    /// The height this plan resolved to, which is not always the one asked
    /// for.
    pub height: i64,
    /// The client's intent **as sent**, fingerprinted before the plan review
    /// is applied.
    ///
    /// Taken inside this function rather than by the caller, because the order
    /// is the contract: a transport retry that lands on a node running a
    /// different binary — or after a rescan changed the file's HDR facts —
    /// must fingerprint identically and get its own session back rather than a
    /// 409. A caller taking it afterwards would take a different fingerprint
    /// and have no way to notice.
    pub intent_fingerprint: String,
    pub plan_notes: Vec<String>,
    /// The client asked for a native text track rather than a burn, and which
    /// one. Resolved here because it is validated here — an index that names
    /// no track, or one that needs burning in, is refused before a recipe
    /// exists.
    pub native_subtitles: bool,
    pub native_subtitle: Option<i64>,
}

/// Full expected Source file identity. Construction does not authorize a read.
#[allow(dead_code)]
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcePlaybackTarget {
    pub server_id: uuid::Uuid,
    pub catalogue_epoch: uuid::Uuid,
    pub library_id: plurx_core::sharing::SourceId,
    pub item_id: plurx_core::sharing::SourceId,
    pub file_id: plurx_core::sharing::SourceId,
    pub revision: plurx_core::sharing_catalogue_details::FileRevision,
}

/// Immutable presentation selected by authenticated Source normalization and
/// bound with the exact durable invocation. Raw client capabilities cannot mint it.
///
/// A video copy is only ever `BoundedRange`; an encoded or direct delivery is
/// whichever its receiver asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceCopyPresentation {
    FullVod,
    BoundedRange,
}

/// The prepared playback cannot be bound to this invocation and presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceInvocationMismatch;

/// Prepared by current Source authority and the actual shared planning engine.
/// No wire constructor, serialization, local account, physical readiness or
/// replicated-write authority is carried by this observation.
#[allow(dead_code)]
pub struct PreparedSourcePlayback {
    target: SourcePlaybackTarget,
    principal: plurx_core::playback_principal::PlaybackPrincipal,
    pub file: MediaFile,
    pub resolved: ResolvedPlan,
    source_fingerprint: String,
    source_invocation_fingerprint: Option<String>,
    pub source_presentation: Option<SourceCopyPresentation>,
    copy_head_caps: plurx_core::playback::DeviceCaps,
    processed_upgrade_requested: bool,
    pub processed_upgrade_offered: bool,
    processed_upgrade_ask: crate::transcode::ProcessedUpgradeAsk,
    decision: DecisionResponse,
    policy_ladder: bool,
    /// The receiver affirmed Dolby Vision relay, and with it that its Start
    /// decoder relays the enhancement rows.
    pub relays_enhancement: bool,
    /// Receiver's negotiated C4 Start estimate, absent for older peers.
    pub link_down_kbps: Option<u32>,
}
#[allow(dead_code)]
impl PreparedSourcePlayback {
    #[cfg(feature = "test-support")]
    pub fn plan_notes_for_test(&self) -> &[String] {
        self.plan_notes()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        target: SourcePlaybackTarget,
        principal: plurx_core::playback_principal::PlaybackPrincipal,
        file: MediaFile,
        resolved: ResolvedPlan,
        source_fingerprint: String,
        copy_head_caps: plurx_core::playback::DeviceCaps,
        processed_upgrade_requested: bool,
        processed_upgrade_offered: bool,
        processed_upgrade_ask: crate::transcode::ProcessedUpgradeAsk,
        decision: DecisionResponse,
        policy_ladder: bool,
    ) -> Self {
        Self {
            target,
            principal,
            file,
            resolved,
            source_fingerprint,
            source_invocation_fingerprint: None,
            source_presentation: None,
            copy_head_caps,
            processed_upgrade_requested,
            processed_upgrade_offered,
            processed_upgrade_ask,
            decision,
            policy_ladder,
            relays_enhancement: false,
            link_down_kbps: None,
        }
    }

    pub(crate) fn processed_upgrade_requested(&self) -> bool {
        self.processed_upgrade_requested
    }
    pub(crate) fn processed_upgrade_ask(&self) -> &crate::transcode::ProcessedUpgradeAsk {
        &self.processed_upgrade_ask
    }
    /// The rung this plan resolved; a copy's output is still the source's.
    #[cfg(any(test, feature = "test-support"))]
    pub fn resolved_height(&self) -> i64 {
        self.resolved.height
    }
    pub fn request(&self) -> &crate::transcode::SessionRequest {
        &self.resolved.request
    }
    /// The Source copy should carry the title's generated HDR10+: it strips
    /// Dolby Vision for a viewer whose caps report no peak to target.
    pub(crate) fn wants_generated_hdr10plus(&self) -> bool {
        crate::hdr10plus_copy_serving::wants_generated_for(
            &self.resolved.request.kind,
            Some(&self.copy_head_caps),
        )
    }
    pub(crate) fn target(&self) -> &SourcePlaybackTarget {
        &self.target
    }
    pub fn file(&self) -> &MediaFile {
        &self.file
    }
    pub fn start_ladder(&self, ceiling: i64) -> Vec<super::Rung> {
        if !self.policy_ladder {
            return super::advertised_ladder(self.file.height, ceiling);
        }
        // A node ceiling can remove choices, but cannot restore a row
        // rejected by the grant or rebuild its peak with default audio.
        self.decision
            .ladder
            .iter()
            .copied()
            .filter(|row| row.height <= ceiling)
            .collect()
    }

    pub fn decision(&self) -> &DecisionResponse {
        &self.decision
    }
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn decision_for_test(&self) -> &DecisionResponse {
        self.decision()
    }
    pub fn principal(&self) -> &plurx_core::playback_principal::PlaybackPrincipal {
        &self.principal
    }
    pub(crate) fn plan_notes(&self) -> &[String] {
        &self.resolved.plan_notes
    }
    /// The receiver affirmed Dolby Vision relay: the Start carries the
    /// enhancement rows.
    pub fn relay_enhancement(&mut self) {
        self.relays_enhancement = true;
    }
    /// A note the Source's own start policy adds to what this plan says.
    pub fn add_plan_note(&mut self, note: &str) {
        self.resolved.plan_notes.push(note.to_owned());
    }
    pub fn native_subtitles(&self) -> (bool, Option<i64>) {
        (
            self.resolved.native_subtitles,
            self.resolved.native_subtitle,
        )
    }
    pub fn bind_source_invocation(
        &mut self,
        binding: &plurx_core::sharing_source_sessions::SourceBindingHandle,
        presentation: SourceCopyPresentation,
    ) -> Result<(), SourceInvocationMismatch> {
        if self
            .source_presentation
            .is_some_and(|current| current != presentation)
            || self
                .source_invocation_fingerprint
                .as_deref()
                .is_some_and(|current| current != binding.request_fingerprint())
            || binding.principal() != &self.principal
            || binding.source_server_id() != self.target.server_id
            || binding.catalogue_epoch() != self.target.catalogue_epoch
            || binding.library_id() != &self.target.library_id
            || binding.item_id() != &self.target.item_id
            || binding.file_id() != &self.target.file_id
            || binding.file_revision() != &self.target.revision
            || binding.playback_id() != self.resolved.request.playback_id
            || Some(binding.request_id()) != self.resolved.request.request_id.as_deref()
        {
            return Err(SourceInvocationMismatch);
        }
        self.source_invocation_fingerprint = Some(binding.request_fingerprint().to_owned());
        self.source_presentation = Some(presentation);
        Ok(())
    }
    /// Whether this recipe copies its video rather than encoding it.
    pub fn copies_video(&self) -> bool {
        !crate::transcode::source_actor::source_recipe_is_encoded(self.request())
    }
    pub(crate) fn source_presentation(&self) -> Option<SourceCopyPresentation> {
        self.source_presentation
    }
    /// Validate declared bytes from this held object's selected copy head
    /// against the exact prepared recipe and client. This does not certify
    /// the whole elementary stream; the common kernel/Trace check each range.
    pub(crate) fn validate_copy_head(
        &self,
        init: &plurx_core::fmp4::Init,
    ) -> Result<(), CopyHeadRefusal> {
        let facts = plurx_core::fmp4::copy_video_sample_entry_facts(init)
            .map_err(|error| CopyHeadRefusal::HeadUnreadable(error.to_string()))?;
        self.validate_copy_head_facts(&facts)
    }
    #[cfg(feature = "test-support")]
    pub fn validate_copy_head_facts_for_test(
        &self,
        facts: &plurx_core::fmp4::CopyVideoSampleEntryFacts,
    ) -> Result<(), CopyHeadRefusal> {
        self.validate_copy_head_facts(facts)
    }

    /// [`Self::validate_copy_head`] over the head's parsed sample-entry facts.
    pub(crate) fn validate_copy_head_facts(
        &self,
        facts: &plurx_core::fmp4::CopyVideoSampleEntryFacts,
    ) -> Result<(), CopyHeadRefusal> {
        let crate::transcode::SessionKind::Copy {
            preserve_dolby_vision,
            convert_dolby_vision,
            ..
        } = self.resolved.request.kind
        else {
            return Err(CopyHeadRefusal::NotACopy);
        };
        validate_prepared_copy_head(
            &self.file,
            &self.copy_head_caps,
            (preserve_dolby_vision, convert_dolby_vision),
            facts,
        )
    }
    pub fn fingerprint(&self) -> &str {
        self.source_invocation_fingerprint
            .as_deref()
            .unwrap_or(&self.source_fingerprint)
    }
    pub(crate) fn matches_assignment(
        &self,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
    ) -> bool {
        let binding = assignment.binding();
        binding.principal() == &self.principal
            && binding.source_server_id() == self.target.server_id
            && binding.catalogue_epoch() == self.target.catalogue_epoch
            && binding.library_id() == &self.target.library_id
            && binding.item_id() == &self.target.item_id
            && binding.file_id() == &self.target.file_id
            && binding.file_revision() == &self.target.revision
            && binding.playback_id() == self.resolved.request.playback_id
            && Some(binding.request_id()) == self.resolved.request.request_id.as_deref()
            && self.source_invocation_fingerprint.as_deref() == Some(binding.request_fingerprint())
    }
}

/// What a rescan of the file could do about a refused copy head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyHeadRefusalClass {
    /// The scan row lacks the fact the head is compared with. A rescan can
    /// record it.
    ScanFactMissing,
    /// The file's own container declaration is one this copy cannot carry:
    /// it disagrees with the scan of the same fenced bytes, or it is outside
    /// what the copy delivers. A rescan reads the same bytes again.
    SourceDeclaration,
    /// The head is what the scan promised; this client's capabilities do not
    /// admit it.
    Client,
    /// The head disagrees with what this delivery's own copy recipe asked the
    /// muxer to write (a Dolby Vision record kept or dropped, the transfer it
    /// signals), so the fault may be the recipe's rather than the file's.
    CopyRecipe,
}

/// The one condition that refused a copy head, with what the head declared
/// (`head`) and what the prepared playback expected (`scan` for a fact of the
/// scan row, `expected` for one derived from the delivery).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CopyHeadRefusal {
    /// The head's video sample entry could not be read at all.
    HeadUnreadable(String),
    /// The prepared playback is not a copy.
    NotACopy,
    /// The head declares a codec profile no copy delivers.
    CodecProfileUnknown {
        codec: plurx_core::fmp4::VideoCodec,
        profile_idc: u8,
    },
    /// The head declares an empty picture.
    EmptyRaster {
        width: u16,
        height: u16,
    },
    Codec {
        head: &'static str,
        scan: Option<String>,
    },
    Profile {
        head: &'static str,
        scan: Option<String>,
    },
    Width {
        head: u16,
        scan: Option<i64>,
    },
    Height {
        head: u16,
        scan: Option<i64>,
    },
    BitDepth {
        head: u8,
        scan: Option<i64>,
    },
    /// Only 4:2:0 (`chroma_format_idc` 1) is delivered.
    ChromaFormat {
        head: u8,
    },
    /// Whether the head carries a Dolby Vision configuration record, against
    /// whether this delivery preserves the source's Dolby Vision.
    DolbyVisionConfig {
        head: bool,
        expected: bool,
    },
    /// A Dolby Vision delivery whose scan row names no profile.
    DolbyVisionProfileMissing,
    /// The delivered dynamic range is not one a copy head is checked for.
    DeliveredRangeUnknown {
        range: &'static str,
    },
    /// The head's H.273 transfer code (`None`: no `colr` box) against the
    /// transfer the delivery needs (`None`: the base layer's is unknown).
    Transfer {
        head: Option<u16>,
        expected: Option<plurx_core::playback::Transfer>,
    },
    /// No video entry of the client's capabilities admits this head.
    ClientDecoder {
        codec: &'static str,
        profile: &'static str,
        width: u16,
        height: u16,
        dolby_vision_profile: Option<u8>,
        transfer: Option<plurx_core::playback::Transfer>,
    },
    /// The HEVC sample entry's four bytes are not a tag.
    SampleEntryUnreadable {
        head: [u8; 4],
    },
    /// A Dolby Vision sample entry on a delivery that is not Dolby Vision.
    DolbyVisionSampleEntry {
        head: String,
    },
    /// The client names the HEVC sample entries it plays and this is not one.
    ClientSampleEntry {
        head: String,
        accepted: Vec<String>,
    },
}

impl CopyHeadRefusal {
    #[cfg(feature = "test-support")]
    pub fn condition_for_test(&self) -> &'static str {
        self.condition()
    }
    #[cfg(feature = "test-support")]
    pub fn class_for_test(&self) -> CopyHeadRefusalClass {
        self.class()
    }

    /// The condition's stable name: a closed identifier for logs and replies.
    pub(crate) fn condition(&self) -> &'static str {
        match self {
            Self::HeadUnreadable(_) => "head_unreadable",
            Self::NotACopy => "not_a_copy",
            Self::CodecProfileUnknown { .. } => "codec_profile_unknown",
            Self::EmptyRaster { .. } => "empty_raster",
            Self::Codec { .. } => "codec",
            Self::Profile { .. } => "profile",
            Self::Width { .. } => "width",
            Self::Height { .. } => "height",
            Self::BitDepth { .. } => "bit_depth",
            Self::ChromaFormat { .. } => "chroma_format",
            Self::DolbyVisionConfig { .. } => "dolby_vision_config",
            Self::DolbyVisionProfileMissing => "dolby_vision_profile_missing",
            Self::DeliveredRangeUnknown { .. } => "delivered_range_unknown",
            Self::Transfer { .. } => "transfer",
            Self::ClientDecoder { .. } => "client_decoder",
            Self::SampleEntryUnreadable { .. } => "sample_entry_unreadable",
            Self::DolbyVisionSampleEntry { .. } => "dolby_vision_sample_entry",
            Self::ClientSampleEntry { .. } => "client_sample_entry",
        }
    }

    /// The Source holds a fence on the scanned object while it copies, so a
    /// head that disagrees with a recorded scan fact disagrees with the same
    /// bytes the scan read: only a fact the scan never recorded is a rescan's
    /// to supply.
    pub(crate) fn class(&self) -> CopyHeadRefusalClass {
        use CopyHeadRefusalClass::{Client, CopyRecipe, ScanFactMissing, SourceDeclaration};
        match self {
            Self::Codec { scan: None, .. }
            | Self::Profile { scan: None, .. }
            | Self::Width { scan: None, .. }
            | Self::Height { scan: None, .. }
            | Self::BitDepth { scan: None, .. }
            | Self::DolbyVisionProfileMissing => ScanFactMissing,
            Self::NotACopy | Self::ClientDecoder { .. } | Self::ClientSampleEntry { .. } => Client,
            Self::DolbyVisionConfig { .. }
            | Self::Transfer { .. }
            | Self::DolbyVisionSampleEntry { .. } => CopyRecipe,
            Self::HeadUnreadable(_)
            | Self::CodecProfileUnknown { .. }
            | Self::EmptyRaster { .. }
            | Self::Codec { .. }
            | Self::Profile { .. }
            | Self::Width { .. }
            | Self::Height { .. }
            | Self::BitDepth { .. }
            | Self::ChromaFormat { .. }
            | Self::DeliveredRangeUnknown { .. }
            | Self::SampleEntryUnreadable { .. } => SourceDeclaration,
        }
    }
}

impl std::fmt::Display for CopyHeadRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fn scan<T: std::fmt::Display>(value: &Option<T>) -> String {
            value
                .as_ref()
                .map_or_else(|| "not recorded".to_owned(), ToString::to_string)
        }
        write!(f, "{}: ", self.condition())?;
        match self {
            Self::HeadUnreadable(error) => write!(f, "{error}"),
            Self::NotACopy => f.write_str("the prepared playback is not a copy"),
            Self::CodecProfileUnknown { codec, profile_idc } => {
                write!(f, "head declares {codec:?} profile_idc {profile_idc}")
            }
            Self::EmptyRaster { width, height } => write!(f, "head declares {width}x{height}"),
            Self::Codec { head, scan: row } => {
                write!(f, "head codec {head}, scan codec {}", scan(row))
            }
            Self::Profile { head, scan: row } => {
                write!(f, "head profile {head}, scan profile {}", scan(row))
            }
            Self::Width { head, scan: row } => {
                write!(f, "head width {head}, scan width {}", scan(row))
            }
            Self::Height { head, scan: row } => {
                write!(f, "head height {head}, scan height {}", scan(row))
            }
            Self::BitDepth { head, scan: row } => {
                write!(f, "head depth {head}, scan depth {}", scan(row))
            }
            Self::ChromaFormat { head } => {
                write!(f, "head chroma_format_idc {head}, expected 1 (4:2:0)")
            }
            Self::DolbyVisionConfig { head, expected } => write!(
                f,
                "head Dolby Vision record present {head}, delivery expects {expected}"
            ),
            Self::DolbyVisionProfileMissing => {
                f.write_str("the scan names no profile for this Dolby Vision delivery")
            }
            Self::DeliveredRangeUnknown { range } => write!(f, "delivered range {range:?}"),
            Self::Transfer { head, expected } => write!(
                f,
                "head transfer code {}, delivery expects {}",
                head.map_or_else(|| "absent".to_owned(), |code| code.to_string()),
                expected.map_or_else(|| "an unknown base".to_owned(), |t| format!("{t:?}")),
            ),
            Self::ClientDecoder {
                codec,
                profile,
                width,
                height,
                dolby_vision_profile,
                transfer,
            } => write!(
                f,
                "no client video entry admits {codec} {profile} {width}x{height} \
                 dolby_vision_profile={dolby_vision_profile:?} transfer={transfer:?}"
            ),
            Self::SampleEntryUnreadable { head } => write!(f, "head sample entry bytes {head:?}"),
            Self::DolbyVisionSampleEntry { head } => write!(
                f,
                "head sample entry {head} on a delivery that is not Dolby Vision"
            ),
            Self::ClientSampleEntry { head, accepted } => {
                write!(f, "head sample entry {head}, client accepts {accepted:?}")
            }
        }
    }
}

/// Checks only declared decoder configuration/raster/color. Missing facts do
/// not acquire an optimistic source or decoder qualification. Each condition
/// refuses with its own [`CopyHeadRefusal`], in a fixed order that the
/// refusal class depends on (pinned by `copy_head_refusal_order_is_pinned`).
///
/// Only the shared Source start runs this, and every condition is
/// shared-specific (W1 Task 2). A head that disagrees with the scan is a fact
/// about the file here only because the start holds a fence on the scanned
/// object (`growing.object_version`), and these checks protect what only the
/// shared path does: its Start response declares the scanned facts to another
/// server. Local rolling copy has no such identity check, and a file replaced
/// before its rescan, a Matroska `PixelCrop` on a newer ffmpeg, or a row from
/// an older ffprobe plays there today; a refusal would end it as a terminal
/// `producer_ended`. Several conditions also refuse heads local plays
/// knowingly: profiles ffprobe names outside this table ("High 10 Intra",
/// "Rext"), 4:2:2 and 4:4:4 chroma, a head with no `colr` box. `bit_depth`
/// compares the `hvcC` header byte, not the SPS, until W3's repair covers
/// every copy init. The two client-capability checks belong in planning, for
/// both paths (follow-up).
///
/// A Dolby Vision delivery (a preserve, or the Profile 7 → 8.1 conversion,
/// which also preserves) is checked against the client's Dolby Vision claim
/// rather than its HDR presentation list: some video entry must enumerate the
/// delivered profile (8 for a conversion). The head's transfer must be its
/// compatible base's (PQ for an HDR10 base, HLG for an HLG base, SDR for an
/// SDR base); a Profile 5 head has no compatible base, so its declared
/// transfer is accepted as is. A `dvh1`/`dvhe` sample entry is admitted by
/// that same Dolby Vision claim: `hls_hevc_sample_entries` can only name the
/// plain `hvc1`/`hev1` entries.
pub fn validate_prepared_copy_head(
    file: &MediaFile,
    caps: &plurx_core::playback::DeviceCaps,
    (preserve_dolby_vision, convert_dolby_vision): (bool, bool),
    facts: &plurx_core::fmp4::CopyVideoSampleEntryFacts,
) -> Result<(), CopyHeadRefusal> {
    use plurx_core::{
        fmp4::VideoCodec,
        playback::{PlaybackMethod, Transfer},
        transcode::OutputGrade,
    };
    let (codec, profile) = match (facts.codec, facts.profile_idc) {
        (VideoCodec::H264, 66)
            if facts
                .avc_profile_compatibility
                .is_some_and(|flags| flags & 0x40 != 0) =>
        {
            ("h264", "constrainedbaseline")
        }
        (VideoCodec::H264, 66) => ("h264", "baseline"),
        (VideoCodec::H264, 77) => ("h264", "main"),
        (VideoCodec::H264, 88) => ("h264", "extended"),
        (VideoCodec::H264, 100)
            if facts
                .avc_profile_compatibility
                .is_some_and(|flags| flags & 0x0c == 0x0c) =>
        {
            ("h264", "constrainedhigh")
        }
        (VideoCodec::H264, 100) => ("h264", "high"),
        (VideoCodec::H264, 110) => ("h264", "high10"),
        (VideoCodec::Hevc, 1) => ("hevc", "main"),
        (VideoCodec::Hevc, 2) => ("hevc", "main10"),
        (codec, profile_idc) => {
            return Err(CopyHeadRefusal::CodecProfileUnknown { codec, profile_idc })
        }
    };
    if facts.width == 0 || facts.height == 0 {
        return Err(CopyHeadRefusal::EmptyRaster {
            width: facts.width,
            height: facts.height,
        });
    }
    // The scan names these codecs either way; the rest of the copy path
    // accepts both (`copy_video_args`, `copyseg::supports`).
    let scanned_codec = match file.video_codec.as_deref() {
        Some("h265") => Some("hevc"),
        Some("avc") => Some("h264"),
        other => other,
    };
    if scanned_codec != Some(codec) {
        return Err(CopyHeadRefusal::Codec {
            head: codec,
            scan: file.video_codec.clone(),
        });
    }
    let normalized_profile = file.video_profile.as_deref().map(|profile| {
        profile
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    });
    // FFprobe can report the broader family even when the validated AVC
    // configuration proves its constrained subset.
    let profile_matches = normalized_profile.as_deref().is_some_and(|value| {
        value == profile
            || matches!(
                (value, profile),
                ("baseline", "constrainedbaseline") | ("high", "constrainedhigh")
            )
    });
    if !profile_matches {
        return Err(CopyHeadRefusal::Profile {
            head: profile,
            scan: file.video_profile.clone(),
        });
    }
    // A copy delivers the source's own pictures, and the Start reports the
    // scanned source height as its output, so the geometry checked here is
    // the source's. The plan's resolved height is a rung (an explicit ask
    // snapped, or Auto under this node's transcode ceiling, which a Dolby
    // Vision reshape keeps below 2160) that a processed upgrade encodes to;
    // it never names a copy's geometry and is not an input here.
    if file.width != Some(i64::from(facts.width)) {
        return Err(CopyHeadRefusal::Width {
            head: facts.width,
            scan: file.width,
        });
    }
    if file.height != Some(i64::from(facts.height)) {
        return Err(CopyHeadRefusal::Height {
            head: facts.height,
            scan: file.height,
        });
    }
    if file.bit_depth != Some(i64::from(facts.bit_depth)) {
        return Err(CopyHeadRefusal::BitDepth {
            head: facts.bit_depth,
            scan: file.bit_depth,
        });
    }
    if facts.chroma_format_idc != 1 {
        return Err(CopyHeadRefusal::ChromaFormat {
            head: facts.chroma_format_idc,
        });
    }
    let dolby_vision_config = preserve_dolby_vision && plurx_core::playback::is_dolby_vision(file);
    if facts.dolby_vision_config != dolby_vision_config {
        return Err(CopyHeadRefusal::DolbyVisionConfig {
            head: facts.dolby_vision_config,
            expected: dolby_vision_config,
        });
    }
    // `None`: the copied sample entry carries no `colr` box. A stream copy
    // writes one only when the source's colour is specified; otherwise the
    // colour stays in the original SPS (see the Source copy tests).
    let transfer = facts.color.map(|(_, transfer, _, _)| transfer);
    let range = plurx_core::playback::delivered_dynamic_range(
        file,
        PlaybackMethod::Remux,
        preserve_dolby_vision,
        OutputGrade::Sdr,
    );
    let actual_transfer = match transfer {
        Some(16) => Some(Transfer::Pq),
        Some(18) => Some(Transfer::Hlg),
        Some(1 | 6 | 13 | 14 | 15) => Some(Transfer::Sdr),
        _ => None,
    };
    // The Dolby Vision profile the delivered bytes carry; `None` for every
    // non-Dolby delivery (a strip, an HDR10/HLG/SDR copy).
    let dolby_vision_profile = match range {
        "dolby_vision" => Some(
            plurx_core::playback::delivered_dolby_vision_profile(
                file,
                PlaybackMethod::Remux,
                preserve_dolby_vision,
                convert_dolby_vision,
            )
            .ok_or(CopyHeadRefusal::DolbyVisionProfileMissing)?,
        ),
        _ => None,
    };
    let expected_transfer = match range {
        "hdr10" => Some(Transfer::Pq),
        "hlg" => Some(Transfer::Hlg),
        "sdr" => Some(Transfer::Sdr),
        "dolby_vision" => dolby_vision_base_transfer(file),
        range => return Err(CopyHeadRefusal::DeliveredRangeUnknown { range }),
    };
    // A head that makes no transfer claim: no `colr` box at all, or H.273
    // code 2 ("unspecified"). Many SDR encodes ship this way (an HDTV H.264
    // with only a BT.709 matrix copies with no `colr`). When the scan found
    // no HDR or Dolby Vision signalling, the prepared delivery is SDR, and the
    // copied bytes are exactly what Local plays as SDR. An HDR, HLG or Dolby
    // Vision expectation still needs its explicit code, and a reserved or
    // unknown code still refuses.
    let actual_transfer = match (actual_transfer, transfer) {
        (None, None | Some(2)) if expected_transfer == Some(Transfer::Sdr) => Some(Transfer::Sdr),
        (actual, _) => actual,
    };
    match (expected_transfer, actual_transfer) {
        (Some(expected), Some(actual)) if expected == actual => {}
        // Profile 5 alone has no compatible base; its head declares the
        // transfer. Every other Dolby Vision head must carry its known base.
        (None, _) if dolby_vision_profile == Some(5) => {}
        _ => {
            return Err(CopyHeadRefusal::Transfer {
                head: transfer,
                expected: expected_transfer,
            })
        }
    }
    if !caps.video.iter().any(|entry| {
        let profile_fits = if codec == "h264" {
            entry.accepts_h264_profile(Some(profile))
        } else {
            entry.profiles.is_empty() || entry.profiles.iter().any(|claim| claim == profile)
        };
        entry.codec == codec
            && profile_fits
            && caps.video_geometry_admission(
                entry,
                u32::from(facts.width),
                u32::from(facts.height),
                None,
            ) != Some(false)
            && match dolby_vision_profile {
                Some(delivered) => entry.dv_profiles.contains(&delivered),
                None => actual_transfer.is_some_and(|actual| entry.present.contains(&actual)),
            }
    }) {
        return Err(CopyHeadRefusal::ClientDecoder {
            codec,
            profile,
            width: facts.width,
            height: facts.height,
            dolby_vision_profile,
            transfer: actual_transfer,
        });
    }
    if codec == "hevc" {
        let tag = std::str::from_utf8(&facts.sample_entry).map_err(|_| {
            CopyHeadRefusal::SampleEntryUnreadable {
                head: facts.sample_entry,
            }
        })?;
        let dolby_vision_entry = matches!(tag, "dvh1" | "dvhe");
        if dolby_vision_entry {
            // Only a Dolby Vision delivery may carry a Dolby Vision sample
            // entry, and the profile claim checked above is what admits it.
            if dolby_vision_profile.is_none() {
                return Err(CopyHeadRefusal::DolbyVisionSampleEntry {
                    head: tag.to_owned(),
                });
            }
        } else if let Some(accepted) = caps
            .hls_hevc_sample_entries
            .as_ref()
            .filter(|entries| !entries.iter().any(|entry| entry == tag))
        {
            return Err(CopyHeadRefusal::ClientSampleEntry {
                head: tag.to_owned(),
                accepted: accepted.clone(),
            });
        }
    }
    Ok(())
}

/// The transfer a Dolby Vision copy's base layer declares, from the scan's
/// base-layer compatibility id (1 and 6 are HDR10, 4 is HLG, 2 is SDR), or
/// from its label for a row without the column. `None` for a source with no
/// compatible base (Profile 5), whose head declares its own transfer.
fn dolby_vision_base_transfer(file: &MediaFile) -> Option<plurx_core::playback::Transfer> {
    use plurx_core::playback::Transfer;
    match file.dolby_vision.bl_compat_id {
        Some(1 | 6) => return Some(Transfer::Pq),
        Some(4) => return Some(Transfer::Hlg),
        Some(2) => return Some(Transfer::Sdr),
        Some(_) => return None,
        None => {}
    }
    let label = file.hdr_format.as_deref()?;
    if label.contains("HLG-compatible") {
        Some(Transfer::Hlg)
    } else if label.contains("HDR10-compatible") {
        Some(Transfer::Pq)
    } else {
        None
    }
}
