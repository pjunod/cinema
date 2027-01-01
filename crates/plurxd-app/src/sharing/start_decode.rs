//! Closed private Source HLS wire decoding. This handle carries no admission,
//! worker, producer or receiver delivery authority.
use super::decision_wire::bounded_decision_value;
use plurx_core::sharing_resources::{
    SharingHlsResource, SharingHlsResourceKind, SharingResourceUnsupported,
};
use plurxd_media_core::transcode::{
    source_playback::SourcePlaybackTarget, start_response::StartResponse,
};
use serde::{Deserialize, Serialize};
use uuid::{Uuid, Variant};

/// Every typed 422 a Source Start answers, as the Source Start handler
/// writes it: what a refusal of the title itself (not of this attempt) is
/// called. A receiver relays any of these to its viewer as it is, rather
/// than as its own "unresolved".
pub const SOURCE_START_REFUSAL_CODES: &[&str] = &[
    "copy_target_exceeded",
    "copy_clock_unknown",
    "copy_sync_unverified",
    "copy_range_input_limit",
    "copy_observation_skew",
    "hevc_configuration_unsupported",
    "source_declaration_unsupported",
    "copy_recipe_disagrees",
    "sharing_start_unsupported",
];

/// Every other code a Source answers a Start with: a refusal of this attempt,
/// not of the title. A receiver answers its viewer in its own words and keeps
/// this code, and the stage beside it, as the reason.
pub const SOURCE_START_FAILURE_CODES: &[&str] = &[
    "copy_hevc_inspection_failed",
    "copy_init_contract_changed",
    "sharing_authority_unavailable",
    "sharing_body_authority_unavailable",
    "sharing_body_capacity",
    "sharing_capacity_busy",
    "sharing_invalid_request",
    "sharing_playback_authority_unavailable",
    "sharing_source_not_prepared",
    "sharing_source_retry",
    "sharing_start_capacity",
    "sharing_start_conflict",
    "sharing_start_deadline",
    "sharing_start_relocate_unassigned",
    "sharing_start_unavailable",
    "sharing_start_unresolved",
    "sharing_transport_authority_unavailable",
    "source_rescan_required",
    "startup_timeout",
];
/// What a receiver calls a Start answer whose code is in neither list.
pub const SOURCE_START_UNRECOGNIZED: &str = "unrecognized";

/// The closed set of stages a typed Start refusal may name (AC-7): every
/// `startup_stage` of the Source owners (`run_source_owner`,
/// `run_source_growing_owner`) and every `SourceStartTaskStage` name. Wire
/// code only looks a stage up here, so a new stage is added in one place; a
/// unit test fails if an owner assigns a stage missing from this list.
pub const SOURCE_START_STAGES: &[&str] = &[
    "activation_authority",
    "activation_members",
    "activation_write",
    "assigning",
    "claim_refused",
    "claiming",
    "deadline",
    "delivery_policy",
    "factory_invocation",
    "factory_refused",
    "growing.activation_authority",
    "growing.activation_write",
    "growing.catalog_namespace",
    "growing.census",
    "growing.copy_admission",
    "growing.copy_args",
    "growing.copy_head_begin",
    "growing.copy_head_caps",
    "growing.copy_head_census",
    "growing.copy_head_clock",
    "growing.copy_kind",
    "growing.copy_memory",
    "growing.copy_mux",
    "growing.deadline",
    "growing.deadline_or_retirement",
    "growing.delivery_refusal",
    "growing.eligible_window",
    "growing.existing_route",
    "growing.head_dispatch",
    "growing.head_input",
    "growing.hdr10plus",
    "growing.native_tracks",
    "growing.normalization_contract",
    "growing.object_version",
    "growing.observation_root",
    "growing.observation_source",
    "growing.physical_fence",
    "growing.playback_fence",
    "growing.preparation_authority",
    "growing.primary_dispatch",
    "growing.primary_input",
    "growing.primary_spawn",
    "growing.probe_bound",
    "growing.probe_evidence",
    "growing.publication_authority",
    "growing.publication_write",
    "growing.published_physical_fence",
    "growing.range_files",
    "growing.rendition_owner",
    "growing.retirement_requested",
    "growing.source_height",
    "growing.source_observer",
    "growing.source_request",
    "growing.start_budget",
    "growing.start_response",
    "ingress_admission",
    "intent_ready",
    "physical_readiness",
    "preparation_custody",
    "preparing",
    "publication_authority",
    "publication_write",
    "reading_intent",
    "recipe_preparation",
    "registered",
    "response_projection",
    "route_absence",
    "start_facts",
    "startup_budget",
    "vod_admission",
    "vod_commit",
    "vod_reservation",
    "vod_settings",
];

/// The typed refusal an older Source answers a Dolby Vision delivery it did
/// not build with. This Source never sends it (every shape local delivers is
/// planned and built); B keeps decoding it for older peers.
pub const SHARING_START_DOLBY_VISION_UNSUPPORTED: &str = "sharing_start_dolby_vision_unsupported";

pub const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_SAFE: i64 = 9_007_199_254_740_991;
type Result<T> = std::result::Result<T, SharingResourceUnsupported>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    reference: SourcePlaybackTarget,
    incarnation_id: Uuid,
    response: StartResponse,
}

// StartResponse intentionally stores this engine status as Value. Close its
// actual emitted shape while reusing the engine's complete cause enum.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogStatus {
    complete: bool,
    causes: Vec<plurxd_media_core::media_pool::CatalogCause>,
}

/// Nonserializable decoded facts only; even a valid Source response cannot
/// mint a Source observation, physical producer proof or B session binding.
pub struct DecodedSourceHlsStart(Envelope);
impl DecodedSourceHlsStart {
    fn parse(bytes: &[u8], expected: &SourcePlaybackTarget) -> Result<Self> {
        if bytes.is_empty() || bytes.len() > MAX_BYTES {
            return Err(SharingResourceUnsupported);
        }
        let mut json = serde_json::Deserializer::from_slice(bytes);
        let value = bounded_decision_value(&mut json).map_err(|_| SharingResourceUnsupported)?;
        json.end().map_err(|_| SharingResourceUnsupported)?;
        let mut envelope: Envelope =
            serde_json::from_value(value.clone()).map_err(|_| SharingResourceUnsupported)?;
        // `StartResponse` never deserializes the local FEL / RPU / DYN rows (a
        // local replay recomputes them). A Source Start carries the ones its
        // own planner computed; B decodes them with the same type, holds them
        // to the shape the planner builds, and relays them unchanged.
        envelope.response.enhancement = relayed_enhancement(&value)?;
        if &envelope.reference != expected
            || expected.server_id.is_nil()
            || expected.catalogue_epoch.is_nil()
            || !v4(envelope.incarnation_id)
            || serde_json::to_value(&envelope).map_err(|_| SharingResourceUnsupported)? != value
        {
            return Err(SharingResourceUnsupported);
        }
        validate_response(&envelope.response, envelope.incarnation_id)?;
        Ok(Self(envelope))
    }

    pub fn reference(&self) -> &SourcePlaybackTarget {
        &self.0.reference
    }
    pub fn incarnation_id(&self) -> Uuid {
        self.0.incarnation_id
    }
    pub fn response(&self) -> &StartResponse {
        &self.0.response
    }
    pub fn into_parts(self) -> (SourcePlaybackTarget, Uuid, StartResponse) {
        (self.0.reference, self.0.incarnation_id, self.0.response)
    }
}

/// Validate the transport wrapper without granting Source admission. The
/// Source handler remains responsible for the complete ordinary session DTO.
pub fn validate_source_start_request(bytes: &[u8], expected: &SourcePlaybackTarget) -> Result<()> {
    if bytes.is_empty() || bytes.len() > 128 * 1024 {
        return Err(SharingResourceUnsupported);
    }
    let mut json = serde_json::Deserializer::from_slice(bytes);
    let value = bounded_decision_value(&mut json).map_err(|_| SharingResourceUnsupported)?;
    json.end().map_err(|_| SharingResourceUnsupported)?;
    let wrapper = value.as_object().ok_or(SharingResourceUnsupported)?;
    if wrapper.len() != 2 + usize::from(wrapper.contains_key("link"))
        || wrapper.get("link").is_some_and(|link| {
            serde_json::from_value::<super::decision_wire::LinkRate>(link.clone()).is_err()
        })
        || wrapper.get("reference")
            != Some(&serde_json::to_value(expected).map_err(|_| SharingResourceUnsupported)?)
        || expected.server_id.is_nil()
        || expected.catalogue_epoch.is_nil()
        || serde_json::to_vec(&value).map_err(|_| SharingResourceUnsupported)? != bytes
    {
        return Err(SharingResourceUnsupported);
    }
    let session = wrapper
        .get("session")
        .and_then(serde_json::Value::as_object)
        .ok_or(SharingResourceUnsupported)?;
    if serde_json::to_vec(session)
        .map_err(|_| SharingResourceUnsupported)?
        .len()
        > 24 * 1024
    {
        return Err(SharingResourceUnsupported);
    }
    let text = session
        .get("request_id")
        .and_then(serde_json::Value::as_str)
        .ok_or(SharingResourceUnsupported)?;
    let id = Uuid::parse_str(text).map_err(|_| SharingResourceUnsupported)?;
    if !v4(id) || id.to_string() != text {
        return Err(SharingResourceUnsupported);
    }
    Ok(())
}

pub fn decode_source_start_response(
    bytes: &[u8],
    expected: &SourcePlaybackTarget,
) -> Result<DecodedSourceHlsStart> {
    DecodedSourceHlsStart::parse(bytes, expected)
}

/// B's own check of a decoded Source Start against the request it retained:
/// an HDR range is accepted only when the player's own caps document — the
/// one B forwarded, unchanged — presents HDR, and a Dolby Vision range only
/// when some video entry enumerates the delivered profile. B never
/// re-derives a decision; it only refuses a delivery its viewer did not say
/// it can show.
pub fn delivered_range_presentable(request_json: &str, response: &StartResponse) -> bool {
    let Some(caps) = serde_json::from_str::<serde_json::Value>(request_json)
        .ok()
        .and_then(|request| request.get("caps").cloned())
        .and_then(|caps| serde_json::from_value::<plurx_core::playback::DeviceCaps>(caps).ok())
    else {
        return false;
    };
    let profile = plurx_core::playback::DeviceProfile::from_caps_v2(&caps);
    match response.delivered_dynamic_range.as_deref() {
        None | Some("sdr") => true,
        Some(range @ ("hdr10" | "hlg")) => {
            let transfer = if range == "hdr10" {
                plurx_core::playback::Transfer::Pq
            } else {
                plurx_core::playback::Transfer::Hlg
            };
            profile.supports_hdr
                && profile
                    .presents
                    .values()
                    .any(|claimed| claimed.contains(&transfer))
        }
        Some("dolby_vision") => response
            .delivered_dolby_vision_profile
            .is_some_and(|delivered| {
                caps.video
                    .iter()
                    .any(|video| video.dv_profiles.contains(&delivered))
            }),
        Some(_) => false,
    }
}

fn relayed_enhancement(
    value: &serde_json::Value,
) -> Result<Option<plurx_core::playback::enhancement::PlaybackEnhancement>> {
    let Some(raw) = value
        .get("response")
        .and_then(|response| response.get("enhancement"))
    else {
        return Ok(None);
    };
    let mut enhancement: plurx_core::playback::enhancement::PlaybackEnhancement =
        serde_json::from_value(raw.clone()).map_err(|_| SharingResourceUnsupported)?;
    enhancement.drop_ill_formed_rows();
    if !enhancement.is_well_formed() {
        return Err(SharingResourceUnsupported);
    }
    Ok(Some(enhancement))
}
fn v4(id: Uuid) -> bool {
    id.get_version_num() == 4 && id.get_variant() == Variant::RFC4122 && !id.is_nil()
}
fn validate_response(response: &StartResponse, incarnation: Uuid) -> Result<()> {
    let session = Uuid::parse_str(&response.session_id).map_err(|_| SharingResourceUnsupported)?;
    if !v4(session)
        || session.to_string() != response.session_id
        || !response.start_seconds.is_finite()
        || !(0.0..=9_007_199_254_740.0).contains(&response.start_seconds)
        || response
            .duration_ms
            .is_some_and(|n| !(0..=MAX_SAFE).contains(&n))
        || response
            .media_origin_ms
            .is_some_and(|n| !(-MAX_SAFE..=MAX_SAFE).contains(&n))
        || response
            .processed_upgrade
            .as_deref()
            .is_some_and(|value| value != "offered")
        || response.ladder.len() > 64
        || response.plan_notes.len() > 64
        || response
            .quality_candidates
            .as_ref()
            .is_some_and(|v| v.len() > 64)
    {
        return Err(SharingResourceUnsupported);
    }
    let prefix = format!("/api/v1/hls/{session}/");
    let suffix = response
        .playlist_url
        .strip_prefix(&prefix)
        .ok_or(SharingResourceUnsupported)?;
    if !matches!(
        SharingHlsResource::parse(suffix)?.kind(),
        SharingHlsResourceKind::Master
            | SharingHlsResourceKind::Index
            | SharingHlsResourceKind::Video
    ) {
        return Err(SharingResourceUnsupported);
    }
    let control = response
        .control
        .as_ref()
        .ok_or(SharingResourceUnsupported)?;
    if control.url != format!("{prefix}control")
        || control.generation != incarnation.to_string()
        || control.protocol != plurxd_playback::playback_control::PROTOCOL_V1
        || !(1..=MAX_SAFE as u64).contains(&control.control_epoch)
        || control.next_exchange_ms != plurxd_playback::playback_control::NEXT_EXCHANGE_MS
        || !matches!(
            control.lease_timeout_ms,
            plurxd_playback::playback_control::ROLLING_LEASE_TIMEOUT_MS
                | plurxd_playback::playback_control::VOD_LEASE_TIMEOUT_MS
        )
    {
        return Err(SharingResourceUnsupported);
    }
    // Closed dynamic-range vocabulary. A Dolby Vision delivery names the
    // profile its bytes carry (8 for the Profile 7 conversion), and only a
    // Dolby Vision delivery carries a profile.
    if !matches!(
        (
            response.delivered_dynamic_range.as_deref(),
            response.delivered_dolby_vision_profile,
        ),
        (None | Some("sdr" | "hdr10" | "hlg"), None) | (Some("dolby_vision"), Some(5 | 7 | 8))
    ) {
        return Err(SharingResourceUnsupported);
    }
    if let Some(status) = &response.quality_catalog_status {
        let decoded: CatalogStatus =
            serde_json::from_value(status.clone()).map_err(|_| SharingResourceUnsupported)?;
        if decoded.causes.len() > 64
            || serde_json::to_value(decoded).map_err(|_| SharingResourceUnsupported)? != *status
        {
            return Err(SharingResourceUnsupported);
        }
    }
    Ok(())
}
