//! What a built session delivers, read off the session itself: its dynamic
//! range, Dolby Vision profile and enhancement indicator, and whether a
//! claimless Copy converts its audio.
//!
//! These read a [`SessionKind`](crate::transcode::SessionKind), the source
//! row, plurx-core facts and the Store, never the application state, so the
//! transcode owners that describe their own sessions call them here and the
//! HLS routes re-export them.

use plurx_core::domain::MediaFile;
use plurx_core::playback::PlaybackMethod;
use serde::Deserialize;

pub fn selected_copy_audio(
    file: &MediaFile,
    audio_index: Option<i64>,
) -> Option<&plurx_core::domain::AudioStream> {
    audio_index.map_or_else(
        || file.audio_streams.first(),
        |index| {
            file.audio_streams
                .iter()
                .find(|stream| stream.index == index)
        },
    )
}

/// Whether a copy for caps that name no audio sinks converts its audio. With
/// no claim for `http::hls::reconcile_request_audio` to resolve, the client's `aac` ask
/// stood alone; the caps' decoder list still bounds what the copy may pass
/// through, as the plan derived from the same caps says, and the copy's MP4
/// output must be able to carry the track at all. Either refusal converts.
/// This only raises the conversion; a client may always ask for it. The
/// quality catalog's copy contract and the built request both answer here, so
/// the candidate a selection names is the recipe the copy runs.
pub fn claimless_copy_converts_audio(
    source: &MediaFile,
    caps: &plurx_core::playback::DeviceProfile,
    audio_index: Option<i64>,
    asked: bool,
) -> bool {
    // The track the copy's `-map 0:a:N?` takes: the selected one, else the first.
    let selected = selected_copy_audio(source, audio_index);
    asked
        || selected.is_some_and(|stream| {
            !caps.allows_audio_stream(stream)
                || !plurx_core::transcode::copy_mp4_carries_audio_codec(&stream.codec)
        })
}

/// The dynamic range this session puts on the wire, read off the session it
/// actually built rather than the decision that suggested it — a burn or a
/// forced rung produces a transcode `/decision` never promised, and the
/// badge has to follow the session (MEDIA-BADGES-PLAN §3.2).
///
/// `None` only when the source row could not be loaded; there is nothing
/// honest to say about a file we cannot see.
pub fn session_delivered_dynamic_range(
    source: Option<&MediaFile>,
    kind: &crate::transcode::SessionKind,
    grade: plurx_core::transcode::OutputGrade,
) -> Option<&'static str> {
    let file = source?;
    let (method, preserve, _) = session_delivery_shape(kind);
    Some(plurx_core::playback::delivered_dynamic_range(
        file, method, preserve, grade,
    ))
}

/// The Dolby Vision profile this session's bytes carry, read off the session
/// it actually built — same rule, same reason, as the range beside it.
pub fn session_delivered_dolby_vision_profile(
    source: Option<&MediaFile>,
    kind: &crate::transcode::SessionKind,
) -> Option<u8> {
    let file = source?;
    let (method, preserve, convert) = session_delivery_shape(kind);
    plurx_core::playback::delivered_dolby_vision_profile(file, method, preserve, convert)
}

/// The prepared processing result may author P81 while still physically
/// re-encoding a PQ base. Only the owner-projected marker overrides the ordinary
/// route; requests, source tags and saved processing preferences do not.
pub fn session_delivered_processing_shape(
    source: Option<&MediaFile>,
    kind: &crate::transcode::SessionKind,
    grade: plurx_core::transcode::OutputGrade,
    processed_dv_profile: Option<u8>,
) -> (Option<&'static str>, Option<u8>) {
    // The completed processing plan, not source tags or a request flag,
    // authors the reconstructed Profile 8.1 output.
    if processed_dv_profile == Some(8) && grade == plurx_core::transcode::OutputGrade::Hdr10 {
        return (Some("dolby_vision"), Some(8));
    }
    (
        session_delivered_dynamic_range(source, kind, grade),
        session_delivered_dolby_vision_profile(source, kind),
    )
}

/// Enhancement is deliberately not deserialized from a persisted create
/// response. A prepared offer instead projects the exact live attachment under
/// its lifecycle fence; no stored receipt or source-only plan can replace it.
pub async fn prepared_successor_enhancement(
    transcode: &crate::transcode::TranscodeManager,
    session_id: &str,
    incarnation_id: &str,
    file_id: i64,
    delivered_range: Option<&str>,
    delivered_dolby_vision_profile: Option<u8>,
    title: Option<&plurx_core::playback::enhancement::TitleScanFacts>,
) -> Option<plurx_core::playback::enhancement::PlaybackEnhancement> {
    let (facts, _owner) = transcode
        .prepared_hls_facts(session_id, incarnation_id)
        .await?;
    let encoding = facts.encoding.as_ref()?;
    if facts.file.id != file_id {
        return None;
    }
    let kind = crate::transcode::SessionKind::Transcode {
        height: encoding.options.target_height,
    };
    let grade = encoding.delivered_output_grade();
    let profile = encoding.preserves_processed_dv().then_some(8);
    let (range, delivered_profile) =
        session_delivered_processing_shape(Some(&facts.file), &kind, grade, profile);
    if range != delivered_range || delivered_profile != delivered_dolby_vision_profile {
        return None;
    }
    session_enhancement_with_title(
        Some(&facts.file),
        &kind,
        grade,
        profile,
        encoding.processed_fel(),
        None,
        None,
        None,
        title,
    )
}

/// Read the enhancement sidecar only for the exact authenticated staged
/// response. Ordinary StartResponse replay deliberately discards it.
pub fn deferred_fel_stage_enhancement(
    response_json: &str,
) -> Option<plurx_core::playback::enhancement::PlaybackEnhancement> {
    #[derive(Deserialize)]
    struct Enhancement {
        deferred_fel_stage: bool,
        enhancement: plurx_core::playback::enhancement::PlaybackEnhancement,
    }
    serde_json::from_str::<Enhancement>(response_json)
        .ok()
        .filter(|response| response.deferred_fel_stage)
        .map(|response| response.enhancement)
}

/// Which delivered fact of a staged peer FEL's response differs from what its
/// worker verified, if any. The origin writes the response and the worker
/// checks it against its own preview before it attaches the prepared root.
pub fn deferred_fel_stage_mismatch(
    response_json: &str,
    preview: &crate::media_sessions::RemoteStartResponse,
    candidate_id: Option<plurx_core::playback::candidate::CandidateId>,
    control: Option<crate::playback_control::ControlBootstrap>,
    source: &MediaFile,
    title_scan: Option<&plurx_core::playback::enhancement::TitleScanFacts>,
) -> Option<&'static str> {
    let Ok(response) =
        serde_json::from_str::<crate::transcode::start_response::StartResponse>(response_json)
    else {
        return Some("response");
    };
    let enhancement = session_enhancement_with_title(
        Some(source),
        &preview.kind,
        preview.grade,
        preview.processed_dv_profile,
        preview.processed_fel,
        None,
        None,
        None,
        title_scan,
    );
    [
        ("candidate", response.quality_candidate_id == candidate_id),
        ("session", response.session_id == preview.session_id),
        (
            "playlist",
            crate::media_sessions::PreparedVodPlaylist::offers(
                &response.playlist_url,
                &preview.session_id,
                preview.start_seconds,
            ),
        ),
        ("start", response.start_seconds == preview.start_seconds),
        ("duration", response.duration_ms == preview.duration_ms),
        ("audio", response.delivered_audio == preview.audio_delivery),
        ("height", response.height == preview.target_height),
        ("control", response.control == control),
        (
            "enhancement",
            enhancement.is_some() && deferred_fel_stage_enhancement(response_json) == enhancement,
        ),
        (
            "dynamic range",
            response.delivered_dynamic_range.as_deref() == Some("dolby_vision")
                && response.delivered_dolby_vision_profile == Some(8),
        ),
    ]
    .into_iter()
    .find_map(|(fact, same)| (!same).then_some(fact))
}

/// `http::hls::session_title_scan` for an owner that holds the Store but not the
/// application state, such as the adaptive staged Adopt that re-derives the
/// staged response's indicator.
pub async fn session_title_scan_in(
    store: &dyn plurx_core::store::Store,
    source: Option<&MediaFile>,
) -> Option<plurx_core::playback::enhancement::TitleScanFacts> {
    let file = source.filter(|file| file.dolby_vision.profile.is_some())?;
    let probe = store.get_file_probe_json(file.id).await.ok().flatten();
    Some(plurx_core::playback::enhancement::TitleScanFacts::from_probe(probe.as_deref()))
}

#[expect(
    clippy::too_many_arguments,
    reason = "each is an independent fact of the session being described"
)]
pub fn session_enhancement_with_title(
    source: Option<&MediaFile>,
    kind: &crate::transcode::SessionKind,
    grade: plurx_core::transcode::OutputGrade,
    processed_dv_profile: Option<u8>,
    processed_fel: Option<bool>,
    effective: Option<&plurx_core::transcode::dv_processing::DvEffectiveProcessingReport>,
    snapshot: Option<&plurx_core::store::PlaybackPlanningSnapshot>,
    decline: Option<&str>,
    title: Option<&plurx_core::playback::enhancement::TitleScanFacts>,
) -> Option<plurx_core::playback::enhancement::PlaybackEnhancement> {
    use plurx_core::playback::enhancement::{EnhancementFacts, EnhancementRoute};
    let file = source?;
    let profile = file
        .dolby_vision
        .profile
        .and_then(|profile| u8::try_from(profile).ok());
    let (delivered, _) =
        session_delivered_processing_shape(source, kind, grade, processed_dv_profile);
    let (_, preserve, convert) = session_delivery_shape(kind);
    let route = if processed_dv_profile == Some(8) {
        // FEL is claimed only from processing truth: the current served-window
        // receipt when one is published, else the selected plan (which admits
        // a reconstructed 8.1 only for a composed FEL picture). Never from the
        // source's tags.
        EnhancementRoute::ReconstructedProfile81 {
            fel_contributed: effective
                .filter(|report| report.profile81_reconstructed())
                .map(|report| report.fel_contributed())
                .or(processed_fel)
                .unwrap_or(false),
        }
    } else {
        match delivered {
            Some("dolby_vision") if convert => EnhancementRoute::ConvertedProfile81,
            Some("dolby_vision") if preserve || !convert => EnhancementRoute::NativeDolbyVision,
            Some("hdr10") => match (effective, processed_fel) {
                (Some(report), _) => EnhancementRoute::ProcessedHdr10 {
                    fel_contributed: report.fel_contributed(),
                    display_target: report.display_target_nits(),
                    creative_trims: report.creative_trims(),
                },
                (None, Some(fel)) => EnhancementRoute::ProcessedHdr10 {
                    fel_contributed: fel,
                    display_target: None,
                    creative_trims: plurx_core::playback::enhancement::CreativeTrims::None,
                },
                (None, None) => EnhancementRoute::Hdr10Base,
            },
            Some("sdr") => match effective.filter(|report| report.sdr_processed()) {
                Some(report) => EnhancementRoute::ProcessedSdr {
                    fel_contributed: report.fel_contributed(),
                    display_target: report.display_target_nits(),
                    creative_trims: report.creative_trims(),
                },
                None => EnhancementRoute::ToneMappedSdr,
            },
            _ => EnhancementRoute::Other,
        }
    };
    let setting = |key: &str| {
        snapshot.map(|snapshot| {
            plurx_core::store::stored_switch(snapshot.settings.get(key).map(String::as_str), false)
        })
    };
    plurx_core::playback::enhancement::playback_enhancement(&EnhancementFacts {
        source_profile: profile,
        source_el_present: file.dolby_vision.el_present,
        el_kind: title.and_then(|title| title.el_kind),
        route,
        hdr_processing_enabled: setting(plurx_core::store::keys::DV_HDR_PROCESSING),
        fel_reencode_enabled: setting(plurx_core::store::keys::DV_FEL_REENCODE),
        decline_reason: decline,
        levels: title.and_then(|title| title.levels.as_ref()),
    })
}

/// What a session kind means to the two badge helpers.
///
/// One reading for both, so the range and the profile can never disagree
/// about the same delivery — a session badged `dolby_vision` with no profile,
/// or a profile on a stream whose range says HDR10, is a worse answer than
/// either field alone.
pub fn session_delivery_shape(
    kind: &crate::transcode::SessionKind,
) -> (PlaybackMethod, bool, bool) {
    use crate::transcode::SessionKind;
    match kind {
        SessionKind::Copy {
            preserve_dolby_vision,
            convert_dolby_vision,
            ..
        } => (
            PlaybackMethod::Remux,
            *preserve_dolby_vision,
            *convert_dolby_vision,
        ),
        SessionKind::Transcode { .. } => (PlaybackMethod::Transcode, false, false),
    }
}
