//! The processed upgrade's scheduling: it runs after a first frame for its own
//! session, never before one, and never for a session that has gone.

use super::*;
use crate::media_sessions::processed_upgrade_wire::linux_picture_splice_admitted;

#[test]
fn linux_picture_splice_requires_the_negotiated_mpv_hevc_split() {
    use crate::transcode::Presentation;
    use plurx_core::playback::DeviceCaps;

    let mut caps = DeviceCaps {
        transports: vec!["hls-split-av-v1".to_owned()],
        hls_hevc_sample_entries: Some(vec!["hev1".to_owned()]),
        ..DeviceCaps::default()
    };
    assert!(linux_picture_splice_admitted(
        Presentation::Vod,
        Some("mpv"),
        Some(&caps)
    ));
    assert!(!linux_picture_splice_admitted(
        Presentation::Live,
        Some("mpv"),
        Some(&caps)
    ));
    for (transport, claims) in [(Some("native"), Some(&caps)), (Some("mpv"), None)] {
        assert!(!linux_picture_splice_admitted(
            Presentation::Vod,
            transport,
            claims
        ));
    }
    caps.hls_hevc_sample_entries = Some(vec!["hvc1".to_owned()]);
    assert!(!linux_picture_splice_admitted(
        Presentation::Vod,
        Some("mpv"),
        Some(&caps)
    ));
    caps.hls_hevc_sample_entries = Some(vec!["hvc1".to_owned(), "hev1".to_owned()]);
    assert!(linux_picture_splice_admitted(
        Presentation::Vod,
        Some("mpv"),
        Some(&caps)
    ));
    caps.transports.clear();
    assert!(!linux_picture_splice_admitted(
        Presentation::Vod,
        Some("mpv"),
        Some(&caps)
    ));
}

#[test]
fn browser_hdr10_split_splice_requires_both_capability_and_confirmed_fel() {
    for (capable_web, confirmed_fel) in [(false, false), (false, true), (true, false)] {
        assert!(!hdr10_picture_splice_route_admitted(
            false,
            false,
            capable_web,
            confirmed_fel
        ));
    }
    assert!(hdr10_picture_splice_route_admitted(
        false, false, true, true
    ));
    assert!(hdr10_picture_splice_route_admitted(
        true, false, false, false
    ));
    assert!(hdr10_picture_splice_route_admitted(
        false, true, false, false
    ));
}

pub(in crate::http) fn ordinary_request(playback_id: &str) -> crate::transcode::SessionRequest {
    crate::transcode::SessionRequest {
        subtitle_burn_pq: false,
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        speaker_atmos_source: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        retain_output: None,
        dv_refit_digest: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        file_id: 7,
        playback_id: playback_id.to_owned(),
        request_id: None,
        control_sequence: None,
        automatic: true,
        previous_session_id: None,
        reopen_reason: None,
        kind: crate::transcode::SessionKind::Transcode { height: 1080 },
        start_seconds: 0.0,
        audio_index: None,
        audio_delivery: None,
        audio_claim: None,
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: true,
        dv_processing_destination: None,
        presentation: crate::transcode::Presentation::Vod,
        block_budget_secs: None,
        transport: None,
    }
}

/// A waiting upgrade for a fresh session of a fresh playback, by `user_id`.
pub(super) fn waiting(user_id: i64) -> (String, String, String) {
    let playback = uuid::Uuid::new_v4().to_string();
    let session = uuid::Uuid::new_v4().to_string();
    let incarnation = uuid::Uuid::new_v4().to_string();
    register(UpgradeIntent {
        user_id,
        playback_id: playback.clone(),
        session_id: session.clone(),
        incarnation_id: incarnation.clone(),
        request: ordinary_request(&playback),
        hdr10_intent: false,
        auto_policy: true,
        network: None,
        network_prior: None,
        incumbent_receipt: None,
    });
    (playback, session, incarnation)
}

#[test]
fn an_upgrade_is_scheduled_only_by_its_own_sessions_first_frame() {
    let (_, session, _) = waiting(11);
    // Registered at create: nothing runs before a first frame.
    assert!(is_waiting(&session));
    assert!(!is_running(&session));
    // Another viewer's frame, or a frame for another session, is not this
    // session's first frame.
    assert!(take_on_first_frame(12, &session).is_none());
    assert!(take_on_first_frame(11, &uuid::Uuid::new_v4().to_string()).is_none());
    assert!(is_waiting(&session));
    let (intent, run) = take_on_first_frame(11, &session).expect("its own first frame");
    assert_eq!(intent.session_id, session);
    assert!(is_running(&session));
    // A later frame (a seek's picture, a stall's recovery) schedules nothing.
    assert!(take_on_first_frame(11, &session).is_none());
    drop(run);
    assert!(!is_running(&session) && !is_waiting(&session));
}

#[cfg(target_os = "linux")]
#[test]
fn a_busy_reconstruction_slot_holds_the_waiting_upgrade_without_running_it() {
    let (_, session, incarnation) = waiting(81);
    // An Automatic upgrade may find a peer with a slot, so it is not held.
    assert!(!hold_while_reconstruction_busy(81, &session, &incarnation));
    if let Some(Entry::Waiting { intent, .. }) = lock().get_mut(&session) {
        intent.auto_policy = false;
    }
    // Another viewer or generation proves nothing about this session.
    assert!(!hold_while_reconstruction_busy(82, &session, &incarnation));
    assert!(!hold_while_reconstruction_busy(
        81,
        &session,
        &uuid::Uuid::new_v4().to_string()
    ));
    // Its own exchange keeps it waiting; nothing starts.
    assert!(hold_while_reconstruction_busy(81, &session, &incarnation));
    assert!(is_waiting(&session) && !is_running(&session));
    // Once the slot frees, the next exchange takes it as before.
    let (_, run) = take_on_rendering(81, &session, &incarnation).expect("slot freed");
    // A running upgrade is not held.
    assert!(!hold_while_reconstruction_busy(81, &session, &incarnation));
    drop(run);

    // An HDR10 upgrade never takes the reconstruction slot, so it is not held.
    let playback = uuid::Uuid::new_v4().to_string();
    let hdr10 = uuid::Uuid::new_v4().to_string();
    let hdr10_incarnation = uuid::Uuid::new_v4().to_string();
    register(UpgradeIntent {
        user_id: 81,
        playback_id: playback.clone(),
        session_id: hdr10.clone(),
        incarnation_id: hdr10_incarnation.clone(),
        request: ordinary_request(&playback),
        hdr10_intent: true,
        auto_policy: true,
        network: None,
        network_prior: None,
        incumbent_receipt: None,
    });
    assert!(!hold_while_reconstruction_busy(
        81,
        &hdr10,
        &hdr10_incarnation
    ));
}

#[test]
fn the_trial_and_release_paths_keep_their_reconstruction_contracts() {
    // A trial refused for another play's slot must reach the upgrade
    // recognisably, not wrapped as a terminal "processed window refused".
    let create = include_str!("../../../../plurxd-media-core/src/transcode/manager/create.rs");
    let arm = create
        .find("if pending_fel_qualification(&reason).is_some()")
        .expect("the trial's refusal arm");
    let wrapped = arm
        + create[arm..]
            .find("processed window refused")
            .expect("the trial's wrapped refusal");
    assert!(create[arm..wrapped].contains("Self::is_reconstruction_slot_busy(&reason)"));
    // Releasing a session retires the successor staged to replace it, after
    // its terminal is published and before any remote stop await.
    let release = include_str!("release.rs");
    let terminal = release
        .find(".begin_session_terminal(&session, projected_terminal, projected_reason)")
        .expect("terminal publication");
    let retire = release
        .find("super::preparation::cancel_preparations_for_released_incumbent(&route.incarnation_id);")
        .expect("released incumbent retirement");
    let stop = release
        .find(".complete_release_with_route(")
        .expect("durable release");
    assert!(terminal < retire && retire < stop);
}

#[test]
fn a_recovered_session_without_ttff_is_upgraded_by_its_own_rendering_exchange() {
    // 2026-11-12: Safari's Twilight play stalled, reconnected and resumed.
    // Neither the recovery nor the resume sends `ttff`, so the successor's
    // waiting upgrade was never taken and the play stayed on DYN.
    let (_, session, incarnation) = waiting(61);
    // Another viewer, or an exchange from another generation, proves nothing
    // about this incarnation's picture.
    assert!(take_on_rendering(62, &session, &incarnation).is_none());
    assert!(take_on_rendering(61, &session, &uuid::Uuid::new_v4().to_string()).is_none());
    assert!(is_waiting(&session));
    let (intent, run) =
        take_on_rendering(61, &session, &incarnation).expect("its own rendering exchange");
    assert_eq!(intent.incarnation_id, incarnation);
    assert!(is_running(&session));
    // Every later exchange, or a late ttff, schedules nothing more.
    assert!(take_on_rendering(61, &session, &incarnation).is_none());
    assert!(take_on_first_frame(61, &session).is_none());
    drop(run);
    assert!(!is_running(&session) && !is_waiting(&session));
}

#[test]
fn only_an_accepted_active_rendering_exchange_of_its_own_generation_starts_an_upgrade() {
    let source = include_str!("control.rs");
    let gate = source
        .split_once("super::processed_upgrade::note_rendering(state, route);")
        .expect("the control exchange offers the waiting upgrade")
        .0;
    let gate = &gate[gate.len().saturating_sub(700)..];
    for clause in [
        "ControlDisposition::Accepted",
        "!durable_receipt_response",
        "request.generation == route.incarnation_id",
        "PlaybackDemand::Active",
        "RenderState::Rendering",
    ] {
        assert!(gate.contains(clause), "{clause} missing from {gate}");
    }
}

#[test]
fn a_session_released_before_its_first_frame_schedules_nothing() {
    let (_, session, _) = waiting(21);
    cancel_for_session(&session);
    assert!(take_on_first_frame(21, &session).is_none());
}

#[test]
fn a_release_during_the_trial_cancels_it() {
    let (_, session, _) = waiting(31);
    let (_intent, run) = take_on_first_frame(31, &session).expect("first frame");
    cancel_for_session(&session);
    assert!(run.cancelled().is_cancelled());
    assert!(!is_running(&session));
}

#[test]
fn a_newer_session_for_the_playback_cancels_its_predecessors_upgrade() {
    let (playback, session, incarnation) = waiting(41);
    let (_intent, run) = take_on_first_frame(41, &session).expect("first frame");
    // The session's own activation (or its committed successor's, which is
    // registered under another incarnation) is not a supersession of it.
    cancel_for_playback(&playback, Some(&incarnation));
    assert!(!run.cancelled().is_cancelled());
    cancel_for_playback(&playback, Some(&uuid::Uuid::new_v4().to_string()));
    assert!(run.cancelled().is_cancelled());
    assert!(!is_running(&session));
    // A waiting one goes too.
    let (playback, session, _) = waiting(42);
    cancel_for_playback(&playback, None);
    assert!(take_on_first_frame(42, &session).is_none());
}

#[test]
fn a_viewer_change_owns_the_playback_slot_over_an_upgrade() {
    use super::super::preparation::{begin_processed_upgrade, PendingCandidateGuard};
    let playback = uuid::Uuid::new_v4().to_string();
    // A viewer's own change in flight: the upgrade does not take its slot.
    let viewer = PendingCandidateGuard::begin(&playback, "viewer-ask");
    assert!(
        begin_processed_upgrade(&playback, &tokio_util::sync::CancellationToken::new()).is_none()
    );
    assert!(
        !viewer.cancelled(),
        "an upgrade never cancels the viewer's ask"
    );
    drop(viewer);
    // An upgrade in its trial: a viewer's change takes the slot and cancels it.
    let upgrade = begin_processed_upgrade(&playback, &tokio_util::sync::CancellationToken::new())
        .expect("an idle playback");
    assert!(!upgrade.cancelled());
    let viewer = PendingCandidateGuard::begin(&playback, "viewer-ask");
    assert!(upgrade.cancelled() && upgrade.cancellation_token().is_cancelled());
    assert!(!viewer.cancelled());
}

#[test]
fn displaced_native_fel_splice_rearms_only_the_surviving_incumbent() {
    use super::super::preparation::{begin_processed_upgrade, PendingCandidateGuard};

    for had_published in [false, true] {
        let (playback, session, generation) = waiting(45);
        let (intent, run) = take_on_first_frame(45, &session).expect("first frame");
        let claim = begin_processed_upgrade(&playback, run.cancelled()).expect("splice claim");
        let cancellation = claim.cancellation_token();
        let viewer = PendingCandidateGuard::begin(&playback, "viewer-ask");
        let outcome = run.finish_native_splice(Ok(had_published), &cancellation);
        assert_eq!(finish_upgrade_run(intent, run, outcome), "displaced");
        assert!(processing_skip(&session, &generation).is_none());
        drop(viewer);
        drop(claim);

        let (intent, retry) =
            take_on_rendering(45, &session, &generation).expect("current session may try again");
        let claim = begin_processed_upgrade(&playback, retry.cancelled()).expect("retry claim");
        let cancellation = claim.cancellation_token();
        cancel_for_session(&session);
        let outcome = retry.finish_native_splice(Ok(false), &cancellation);
        assert_eq!(finish_upgrade_run(intent, retry, outcome), "cancelled");
        assert!(!is_waiting(&session));
    }
}

/// Review 3 S1: cancellation reaches the staging half through the playback
/// claim, not by dropping the upgrade's future. The claim's token is the one
/// the trial races and the staged successor registers under, so a release
/// cancels it and staging exits by its own cleanup.
#[test]
fn a_release_cancels_the_upgrades_playback_claim() {
    use super::super::preparation::begin_processed_upgrade;
    let (playback, session, _) = waiting(51);
    let (_intent, run) = take_on_first_frame(51, &session).expect("first frame");
    let claim = begin_processed_upgrade(&playback, run.cancelled()).expect("an idle playback");
    assert!(!claim.cancelled());
    cancel_for_session(&session);
    assert!(claim.cancelled() && claim.cancellation_token().is_cancelled());
    // A run already cancelled claims nothing.
    let (playback, session, _) = waiting(52);
    let (_intent, run) = take_on_first_frame(52, &session).expect("first frame");
    cancel_for_session(&session);
    assert!(begin_processed_upgrade(&playback, run.cancelled()).is_none());
}

#[test]
fn a_skipped_upgrade_explains_only_its_own_generation_until_release_or_replacement() {
    let (playback, session, generation) = waiting(51);
    let (_, run) = take_on_first_frame(51, &session).expect("first frame");
    run.skipped("the title is being measured");
    drop(run);
    assert_eq!(
        processing_skip(&session, &generation)
            .expect("current explanation")
            .reason,
        "the title is being measured"
    );
    assert!(processing_skip(&session, "other-generation").is_none());
    cancel_for_playback(&playback, Some("replacement-generation"));
    assert!(processing_skip(&session, &generation).is_none());

    let (_, session, generation) = waiting(52);
    let (_, run) = take_on_first_frame(52, &session).expect("first frame");
    cancel_for_session(&session);
    run.skipped("a cancelled run must not republish a reason");
    drop(run);
    assert!(processing_skip(&session, &generation).is_none());
}

#[test]
fn a_scan_without_full_layer_detail_has_a_distinct_status() {
    let (_, session, generation) = waiting(94);
    let (_, run) = take_on_first_frame(94, &session).expect("first frame");
    let message = "No consistent full layer";
    run.skipped(&crate::transcode::vod_refusal_error(
        crate::transcode::NO_FEL_CODE,
        message,
    ));
    drop(run);
    let status = enhancement_status(&session, &generation).expect("scan result");
    assert_eq!(status.stage, "declined");
    assert_eq!(status.reason_code.as_deref(), Some("dv_no_full_layer"));
    assert_eq!(status.reason.as_deref(), Some(message));
    assert_eq!(
        processing_skip(&session, &generation)
            .expect("the scan explains the unused layer")
            .reason,
        message
    );
}

/// An EL pairing refusal reaches the viewer's status typed: its own reason
/// code and the readable sentence, not the generic decline.
#[test]
fn a_pairing_refusal_declines_with_its_own_reason_code() {
    use plurx_core::transcode::dv_processing::EL_PAIRING_REFUSAL_CODE;
    let (_, session, generation) = waiting(91);
    let (_, run) = take_on_first_frame(91, &session).expect("first frame");
    run.skipped(&crate::transcode::vod_refusal_error(
        EL_PAIRING_REFUSAL_CODE,
        "renderer could not pair the base and enhancement layers frame for frame",
    ));
    drop(run);
    let status = enhancement_status(&session, &generation).expect("declined status");
    assert_eq!(status.stage, "declined");
    assert_eq!(status.reason_code.as_deref(), Some(EL_PAIRING_REFUSAL_CODE));
    assert_eq!(
        status.reason.as_deref(),
        Some("renderer could not pair the base and enhancement layers frame for frame")
    );
    // Playback info's FEL row reads `processing_skip`: the same sentence, and
    // never the internal refusal tag.
    assert_eq!(
        processing_skip(&session, &generation)
            .expect("the refusal explains the unused enhancement")
            .reason,
        "renderer could not pair the base and enhancement layers frame for frame"
    );

    // The trial window's own wrapper keeps its sentence and drops the tag.
    let (_, session, generation) = waiting(9301);
    let (_, run) = take_on_first_frame(9301, &session).expect("first frame");
    run.skipped(&format!(
        "processed window refused: {}",
        crate::transcode::vod_refusal_error("vod_decoder_plan_refused", "no decoder fits")
    ));
    drop(run);
    let shown = "processed window refused: no decoder fits";
    let status = enhancement_status(&session, &generation).expect("declined status");
    assert_eq!(status.reason.as_deref(), Some(shown));
    let skip = processing_skip(&session, &generation).expect("skip reason");
    assert_eq!(skip.reason, shown);

    let (_, session, generation) = waiting(92);
    let (_, run) = take_on_first_frame(92, &session).expect("first frame");
    run.skipped("the title is being measured");
    drop(run);
    let status = enhancement_status(&session, &generation).expect("declined status");
    assert_eq!(status.reason_code.as_deref(), Some("declined"));

    // A refusal that names no Dolby Vision fallback stays a generic decline,
    // and is untagged in both places too.
    let (_, session, generation) = waiting(93);
    let (_, run) = take_on_first_frame(93, &session).expect("first frame");
    run.skipped(&crate::transcode::vod_refusal_error(
        "vod_dv_planning_invalid",
        "the Dolby Vision plan does not fit this source",
    ));
    drop(run);
    let status = enhancement_status(&session, &generation).expect("declined status");
    assert_eq!(status.reason_code.as_deref(), Some("declined"));
    assert_eq!(
        status.reason.as_deref(),
        Some("the Dolby Vision plan does not fit this source")
    );
    assert_eq!(
        processing_skip(&session, &generation).map(|skip| skip.reason),
        status.reason
    );
}

/// An engine attestation's refusal names the font, rule or library file it
/// stopped on. That is for the log: the viewer reads the sentence a refused
/// start gives for the same code, in both places a reason is shown.
#[test]
fn an_unattested_engine_never_names_a_server_path_to_the_viewer() {
    let refusal = crate::transcode::vod_refusal_error(
        "vod_engine_unattested",
        "Fontconfig rules and resolved font files could not be attested: \
         /srv/fonts/Face.ttf changed while it was being attested",
    );
    let ApiError::Typed { message, .. } =
        super::super::create::session_start_error(95, refusal.clone())
    else {
        panic!("not a typed refusal");
    };
    for (file, reason, shown) in [
        (95, refusal.clone(), message.clone()),
        (
            96,
            format!("processed window refused: {refusal}"),
            format!("processed window refused: {message}"),
        ),
    ] {
        let (_, session, generation) = waiting(file);
        let (_, run) = take_on_first_frame(file, &session).expect("first frame");
        run.skipped(&reason);
        drop(run);
        let status = enhancement_status(&session, &generation).expect("declined status");
        assert_eq!(status.reason.as_deref(), Some(shown.as_str()));
        let skip = processing_skip(&session, &generation).expect("skip reason");
        assert_eq!(skip.reason, shown);
    }
}

/// A failed encoder's or renderer's refusal carries the tool's own stderr, and
/// an untagged system error can name the file it failed on. The viewer reads
/// what failed and never a server path, whichever way the reason is tagged.
#[test]
fn a_failed_media_tool_never_shows_the_viewer_its_log_or_a_server_path() {
    use crate::transcode::{vod_refusal_error, with_helper_log};
    use plurx_core::transcode::dv_processing::EL_PAIRING_REFUSAL_CODE;
    let log = Some("/opt/plurx/ffmpeg: error while loading shared libraries: libva.so.2");
    let withheld = "this server could not prepare the enhanced stream; its log names the cause";
    for (file, reason, shown) in [
        (
            97,
            with_helper_log(
                "processed window refused: DV encoder failed: exit status: 127",
                log,
            ),
            "processed window refused: DV encoder failed: exit status: 127",
        ),
        (
            98,
            vod_refusal_error(
                EL_PAIRING_REFUSAL_CODE,
                with_helper_log("unmatched BL/EL PTS/duration at 24000/1001", log),
            ),
            "unmatched BL/EL PTS/duration at 24000/1001",
        ),
        (
            99,
            "processed window refused: No such file or directory (os error 2) at path \
             \"/srv/cache/.tmpA1\""
                .to_owned(),
            withheld,
        ),
        (
            101,
            "the probe stopped at stream 0\n/srv/media/Film.mkv: denied".to_owned(),
            withheld,
        ),
        (
            100,
            vod_refusal_error(
                "vod_source_rescan_required",
                "the source could not be held: opening /srv/media/Film.mkv: denied",
            ),
            withheld,
        ),
    ] {
        let (_, session, generation) = waiting(file);
        let (_, run) = take_on_first_frame(file, &session).expect("first frame");
        run.skipped(&reason);
        drop(run);
        let status = enhancement_status(&session, &generation).expect("declined status");
        assert_eq!(status.reason.as_deref(), Some(shown));
        let skip = processing_skip(&session, &generation).expect("skip reason");
        assert_eq!(skip.reason, shown);
    }
}

/// Reading a source's mastering frames fails with FFprobe's own stderr, which a
/// damaged file fills. The viewer reads what failed; the stderr stays in the
/// recorded reason, for the log.
#[test]
fn a_failed_source_frame_probe_never_shows_the_viewer_its_stderr() {
    use crate::decode_facts::DecodeFactError;
    let stderr = "[matroska,webm @ 0x55d0a1] EBML header parsing failed";
    let error = DecodeFactError::Failed(Some(1), stderr.into());
    for (file, range) in [(5_101, "SDR"), (5_102, "HDR10")] {
        let failed = format!("targeted {range} held source frame probe failed");
        let (_, session, generation) = waiting(file);
        let (_, run) = take_on_first_frame(file, &session).expect("first frame");
        run.skipped(&format!("processed window refused: {failed}: {error}"));
        drop(run);
        let shown = format!("processed window refused: {failed}: bound FFprobe failed (Some(1))");
        let status = enhancement_status(&session, &generation).expect("declined status");
        assert_eq!(status.reason.as_deref(), Some(shown.as_str()));
        let skip = processing_skip(&session, &generation).expect("skip reason");
        assert_eq!(skip.reason, shown);
        let recorded = recorded_skip(&session, &generation).expect("recorded reason");
        assert!(recorded.reason.contains(stderr), "{}", recorded.reason);
    }
}

#[test]
fn an_unreadable_link_memory_lets_the_trial_run_but_never_grants_after_it() {
    use super::{link_admission, Admission, AdmissionStage};
    use crate::http::hls::link_receipts::ProcessedLinkEvidence as Evidence;
    // Measured 2026-11-12 on the Google TV: every re-open declined the
    // upgrade before its trial although no negative was held for the recipe.
    // Only an exact negative is a verdict before the GPU runs.
    assert_eq!(
        link_admission(Evidence::Unavailable, AdmissionStage::BeforeTrial),
        Ok(Admission::Unproven)
    );
    assert_eq!(
        link_admission(Evidence::Admissible, AdmissionStage::BeforeTrial),
        Ok(Admission::Proven)
    );
    assert!(link_admission(Evidence::Negative, AdmissionStage::BeforeTrial).is_err());
    // The reserved read after the trial is the last word before a grant.
    assert!(link_admission(Evidence::Unavailable, AdmissionStage::AfterTrial).is_err());
    assert!(link_admission(Evidence::Negative, AdmissionStage::AfterTrial).is_err());
    assert_eq!(
        link_admission(Evidence::Admissible, AdmissionStage::AfterTrial),
        Ok(Admission::Proven)
    );
}

fn processed_candidate_fixture() -> plurx_core::playback::candidate::QualityCandidate {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let digest = [7; 32];
    QualityCandidate {
        processed_dv: true,
        id: CandidateId::for_recipe_digest(digest),
        recipe_digest: digest,
        route: CandidateRoute::Encode,
        planned_codec: None,
        normalized_geometry: true,
        width: 3840,
        height: 2160,
        target_height: 2160,
        average_bps: Some(40_000_000),
        peak_bps: Some(60_000_000),
        grade: plurx_core::transcode::OutputGrade::Sdr,
        decoder_compatible: true,
        complete_cache: false,
        sustainable: true,
    }
}

#[test]
fn an_unproven_pre_trial_admission_never_skips_the_check_after_the_trial() {
    use super::post_trial_admission_needed;
    let projected = processed_candidate_fixture();
    let same = projected.clone();
    let mut rebudgeted = projected.clone();
    rebudgeted.peak_bps = rebudgeted.peak_bps.map(|bps| bps + 1).or(Some(1));
    // Proven before the trial and frozen exactly as projected: spared.
    assert!(!post_trial_admission_needed(true, Some(&projected), &same));
    // Unproven before the trial: never spared, even for the same recipe.
    assert!(post_trial_admission_needed(false, Some(&projected), &same));
    // A different bitrate, or no projection at all, always needs the check.
    assert!(post_trial_admission_needed(
        true,
        Some(&projected),
        &rebudgeted
    ));
    assert!(post_trial_admission_needed(true, None, &same));
}

#[test]
fn an_unreadable_recovery_memory_lets_the_trial_run_but_never_grants_after_it() {
    use super::{recovery_admission, Admission, AdmissionStage};
    use crate::http::hls::candidate_recovery::{
        ProcessedRecoveryEvidence as Evidence, RecoveryUnavailable,
    };
    for reason in RecoveryUnavailable::ALL {
        assert_eq!(
            recovery_admission(Evidence::Unavailable(reason), AdmissionStage::BeforeTrial),
            Ok(Admission::Unproven)
        );
        let failure = recovery_admission(Evidence::Unavailable(reason), AdmissionStage::AfterTrial)
            .expect_err("unreadable evidence cannot authorize playback");
        assert_eq!(
            matches!(failure, AdmissionFailure::RecoveryDeadline(_)),
            reason.is_deadline(),
            "{}",
            reason.label()
        );
    }
    assert!(recovery_admission(Evidence::Rejected, AdmissionStage::BeforeTrial).is_err());
    assert!(recovery_admission(Evidence::Rejected, AdmissionStage::AfterTrial).is_err());
    assert_eq!(
        recovery_admission(Evidence::Admissible, AdmissionStage::AfterTrial),
        Ok(Admission::Proven)
    );
}

#[test]
fn a_processed_successor_begins_at_its_verified_window_unless_the_viewer_passed_it() {
    use super::successor_start_ms;
    // The trial verified the window at 18 s while the viewer reached 15 s:
    // the successor begins at the produced window, not behind it.
    assert_eq!(successor_start_ms(15_000, 18_000), Some(18_000));
    // A fast trial must wait before staging rather than clamp backward
    // into unprepared media. At the lead boundary it uses the exact entry.
    assert_eq!(successor_start_ms(11_000, 18_000), None);
    assert_eq!(successor_start_ms(14_000, 18_000), Some(18_000));
    assert_eq!(successor_start_ms(1_000, 8_000), None);
    assert_eq!(successor_start_ms(4_000, 8_000), Some(8_000));
    // A viewer already past the window is never sent back to it.
    assert_eq!(successor_start_ms(21_000, 18_000), Some(21_000));
}

#[test]
fn a_fel_offer_requires_a_reachable_materialized_switch_interval() {
    use super::{fel_offer_head_start_ms, fel_offer_interval};
    use crate::playback_control::ClientPlatform;

    let android = fel_offer_head_start_ms(Some(ClientPlatform::Android)).expect("android runway");
    assert_eq!(fel_offer_interval(7_999, 12_000, android), None);
    assert_eq!(
        fel_offer_interval(8_000, 12_000, android),
        Some(12_000..15_000)
    );
    assert_eq!(
        fel_offer_interval(12_000, 12_000, android),
        Some(12_000..19_000)
    );
    assert_eq!(fel_offer_interval(16_001, 12_000, android), None);
    assert_eq!(fel_offer_head_start_ms(Some(ClientPlatform::Linux)), None);
    assert_eq!(fel_offer_head_start_ms(None), None);
}

#[test]
fn an_apple_fel_offer_waits_until_the_viewer_is_inside_prepared_media() {
    use super::{fel_offer_head_start_ms, fel_offer_interval};

    let apple = fel_offer_head_start_ms(Some(crate::playback_control::ClientPlatform::Apple))
        .expect("apple runway");
    // 2026-12-20: offers with a 6.006 s floor. AVPlayer acquired one at
    // 3.084 s, waited for two unprepared entries and spent its overlap.
    assert_eq!(fel_offer_interval(3_084, 6_006, apple), None);
    assert_eq!(fel_offer_interval(5_931, 6_006, apple), None);
    assert_eq!(fel_offer_interval(6_006, 6_006, apple), Some(6_006..13_006));
    // Every admitted position is inside the interval proved before the offer.
    for viewer in [6_006, 8_000, 10_006] {
        let proved = fel_offer_interval(viewer, 6_006, apple).expect("offered");
        assert!(proved.contains(&viewer), "{viewer} outside {proved:?}");
    }
    assert_eq!(fel_offer_interval(10_007, 6_006, apple), None);
}

/// 2026-12-30: Safari was offered a FEL successor with one entry rendered. It
/// re-aimed 3 and 4 times and switched after 31 s and 88 s.
#[test]
fn a_browser_fel_offer_waits_until_its_aim_is_inside_prepared_media() {
    use super::{fel_offer_head_start_ms, fel_offer_interval};

    // `PREPARED_CHASE_LEAD_MS` and `PREPARED_BUFFER_LEAD_MS` in the player.
    const AIM_MS: i64 = 3_000;
    const BUFFER_MS: i64 = 2_000;
    let web = fel_offer_head_start_ms(Some(crate::playback_control::ClientPlatform::Web))
        .expect("browser runway");
    // The staged entry was 6.006 s and the viewer was at 4.99 s.
    assert_eq!(fel_offer_interval(4_990, 6_006, web), None);
    for viewer in [6_006, 8_000, 10_006] {
        let proved = fel_offer_interval(viewer, 6_006, web).expect("offered");
        assert!(proved.contains(&(viewer + AIM_MS)), "{viewer}: {proved:?}");
        assert!(proved.contains(&(viewer + AIM_MS + BUFFER_MS)));
    }
}

#[test]
fn a_trial_that_did_not_prove_production_is_never_staged() {
    let mut candidate = processed_candidate_fixture();
    candidate.planned_codec = Some("hevc".into());
    assert_eq!(super::trial_proved_production(&candidate), Ok(()));
    candidate.sustainable = false;
    assert!(super::trial_proved_production(&candidate).is_err());
    candidate.complete_cache = true;
    assert_eq!(super::trial_proved_production(&candidate), Ok(()));
}

#[test]
fn an_upgrade_displaced_by_another_preparation_waits_for_the_free_slot() {
    // 2026-11-12: every Twilight play's in-session preparation took the
    // playback's slot, which cancelled the processed upgrade for good.
    let (playback, session, incarnation) = waiting(71);
    let holder = tokio_util::sync::CancellationToken::new();
    let held = super::super::preparation::begin_processed_upgrade(&playback, &holder)
        .expect("another preparation holds the slot");
    // While the slot is held, a rendering exchange leaves the upgrade waiting.
    assert!(take_on_rendering(71, &session, &incarnation).is_none());
    assert!(is_waiting(&session));
    drop(held);
    let (intent, run) = take_on_rendering(71, &session, &incarnation).expect("slot is free");
    // Losing the slot is not the session ending: the upgrade waits again.
    assert!(run.displaced("cancelled") && run.displaced(SLOT_HELD));
    assert!(run.displaced(STORE_UNAVAILABLE));
    assert!(!run.displaced("declined"));
    run.wait_again(intent);
    drop(run);
    assert!(is_waiting(&session));
    // A released session's run is cancelled, never displaced.
    let (intent, run) = take_on_rendering(71, &session, &incarnation).expect("retaken");
    cancel_for_session(&session);
    assert!(!run.displaced("cancelled"));
    run.wait_again(intent);
    drop(run);
    assert!(!is_waiting(&session) && !is_running(&session));
}

/// What the peers a trial selected answer, in place of the Linux-only
/// placement ([`super::stage_remote_fel_after_capacity_refusal`]).
#[derive(Clone)]
pub(in crate::http::hls) enum PeerAnswer {
    Staged,
    /// The worker ran the trial and could not produce the recipe.
    RecipeUnverified,
    RecoveryDeadline,
    RunwayLate,
    /// The worker had no room after all.
    Refused,
    /// The attempt failed and its close was never confirmed.
    LeftOpen(plurx_core::playback_principal::PlaybackPrincipal),
}

/// Peers that answer `answer`, and the ones each trial selected.
pub(in crate::http::hls) struct AnsweringPeers<'a> {
    pub(in crate::http::hls) answer: PeerAnswer,
    pub(in crate::http::hls) asked: &'a std::sync::Mutex<Vec<Vec<String>>>,
}

impl PeerStage for AnsweringPeers<'_> {
    async fn stage(
        &self,
        ask: PeerAsk<'_>,
    ) -> Result<super::super::preparation::PreparationStageOutcome, DeferredFelPeerFailure> {
        let PeerAsk { run, workers, .. } = ask;
        self.asked
            .lock()
            .expect("asked")
            .push(workers.iter().map(|peer| peer.node_id.clone()).collect());
        match &self.answer {
            PeerAnswer::Staged => Ok(super::super::preparation::PreparationStageOutcome::Staged),
            PeerAnswer::RunwayLate => Err(DeferredFelPeerFailure::RunwayLate),
            PeerAnswer::RecoveryDeadline => Err(DeferredFelPeerFailure::RecoveryDeadline(
                "deadline_route_read".into(),
            )),
            PeerAnswer::RecipeUnverified => {
                assert!(recipe_unverified(Some("processed_recipe_unverified")));
                run.recipe_refused(workers[0].worker);
                Err("the worker could not verify the recipe".into())
            }
            PeerAnswer::Refused => Err(DeferredFelPeerFailure::AdmissionRefused(
                "the worker is full".into(),
            )),
            PeerAnswer::LeftOpen(principal) => {
                run.peer_request_opened(PeerRequest {
                    key: plurx_core::store::adaptive_resource_attempts::RequestKey {
                        request_id: uuid::Uuid::new_v4().to_string(),
                        request_incarnation_id: uuid::Uuid::new_v4(),
                    },
                    principal: principal.clone(),
                    expires: peer_request_expiry(std::time::Instant::now()),
                });
                Err("the attempt was not confirmed closed".into())
            }
        }
    }
}

fn waiting_memory(session: &str) -> SharedCapacityMemory {
    match lock().get(session) {
        Some(Entry::Waiting { memory, .. }) => Arc::clone(memory),
        _ => panic!("the upgrade waits"),
    }
}

/// `passed` goes by for everything the waiting upgrade is spacing out.
pub(in crate::http::hls) fn time_passes(session: &str, passed: std::time::Duration) {
    let earlier = |at: &mut std::time::Instant| {
        *at = at.checked_sub(passed).expect("a time still ahead");
    };
    if let Some(Entry::Waiting {
        capacity: Some(wait),
        ..
    }) = lock().get_mut(session)
    {
        earlier(&mut wait.not_before);
    }
    let memory = waiting_memory(session);
    let mut memory = memory.lock().expect("memory");
    memory.next_trial.iter_mut().for_each(earlier);
    memory
        .workers
        .iter_mut()
        .for_each(|known| earlier(&mut known.ask_after));
    if let Some(request) = memory.open_request.as_mut() {
        earlier(&mut request.expires);
    }
}

#[test]
fn only_an_unproduced_recipe_counts_against_a_worker() {
    assert!(recipe_unverified(Some("processed_recipe_unverified")));
    for passing in [
        Some("processed_worker_capacity"),
        Some("processed_cleanup_pending"),
        None,
    ] {
        assert!(!recipe_unverified(passing), "{passing:?}");
    }
}

/// One peer's refusal does not end the trial once its attempt is closed; one
/// that may still be running does. Either way the reason keeps its kind.
#[test]
fn only_a_closed_refusal_lets_the_trial_ask_the_next_peer() {
    use crate::media_sessions::{
        ADAPTIVE_PROCESSED_CAPACITY_REFUSED as CAPACITY,
        ADAPTIVE_PROCESSED_RECIPE_UNVERIFIED as UNVERIFIED,
    };
    use std::ops::ControlFlow;
    let (_, session, incarnation) = waiting(75);
    let (_intent, run) = take_on_rendering(75, &session, &incarnation).expect("due");
    let ask = |code, settled| {
        let peer = crate::media_pool::DeferredFelPeer {
            node_id: "peer".to_owned(),
            worker: uuid::Uuid::new_v4(),
            room: crate::media_pool::PeerRoom::Free,
        };
        let error = ApiError::typed(StatusCode::SERVICE_UNAVAILABLE, code, "refused");
        let (goes_on, refusal) = match after_peer_failure(&run, &peer, error, settled) {
            ControlFlow::Continue(refusal) => (true, refusal),
            ControlFlow::Break(refusal) => (false, refusal),
        };
        let after = |seconds| {
            let at = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
            run.memory().may_ask(peer.worker, at)
        };
        assert!(
            !after(0) && after(301),
            "{code}: it waits, but not for good"
        );
        (
            goes_on,
            matches!(refusal, DeferredFelPeerFailure::AdmissionRefused(_)),
            matches!(refusal, DeferredFelPeerFailure::Unverified(_)),
            !after(16),
        )
    };
    // (next peer asked, admission reason, unverified reason, long wait)
    assert_eq!(ask(CAPACITY, true), (true, true, false, false));
    assert_eq!(ask(UNVERIFIED, true), (true, false, true, true));
    assert_eq!(ask(CAPACITY, false), (false, true, false, false));
    assert_eq!(ask(UNVERIFIED, false), (false, false, true, true));
    assert_eq!(
        ask("processed_cleanup_pending", false),
        (false, false, true, false)
    );
}

/// Let the waiting upgrade look for room at the next exchange, one look
/// spacing later.
pub(in crate::http::hls) fn make_look_due(session: &str) {
    match lock().get(session) {
        Some(Entry::Waiting {
            capacity: Some(_), ..
        }) => {}
        _ => panic!("the upgrade waits for capacity"),
    }
    time_passes(session, CAPACITY_LOOK_SPACING);
}

/// 2026-12-30: a film resumed on Apple TV was refused because another play
/// held the CPU threads, and stayed on the ordinary picture for good.
#[test]
fn a_capacity_refusal_waits_with_its_reason_for_as_long_as_the_session_plays() {
    let (_, session, incarnation) = waiting(77);
    for expected in [15, 30, 60, 120, 240, 300, 300] {
        let (intent, run) = take_on_rendering(77, &session, &incarnation).expect("due");
        run.trial_started();
        let trial = enhancement_status(&session, &incarnation).expect("running");
        assert_eq!(trial.stage, "preparing");
        assert_eq!(
            (trial.reason_code, trial.reason),
            (None, None),
            "a started trial clears the reason of the wait before it"
        );
        assert_eq!(run.refused_here().as_secs(), expected);
        run.capacity_busy("other work holds the threads");
        assert_eq!(finish_upgrade_run(intent, run, CAPACITY_BUSY), "displaced");
        // Neither exchange nor commit looks again before it is due.
        assert!(take_on_rendering(77, &session, &incarnation).is_none());
        assert!(take_on_first_frame(77, &session).is_none());
        assert!(is_waiting(&session));
        let status = enhancement_status(&session, &incarnation).expect("still pending");
        assert_eq!(status.stage, "preparing");
        assert_eq!(status.reason_code.as_deref(), Some("capacity_busy"));
        assert_eq!(
            status.reason.as_deref(),
            Some("other work holds the threads")
        );
        let wire = status.owner_header().expect("bounded header");
        assert_eq!(
            EnhancementStatus::from_owner_wire(wire.as_bytes(), &incarnation),
            Some(status)
        );
        // Nothing was refused for this play: a client must not read both
        // "preparing" and "not used for this play".
        assert!(processing_skip(&session, &incarnation).is_none());
        make_look_due(&session);
    }
    // No busy spell ends the wait, however long ago it began.
    if let Some(Entry::Waiting { registered, .. }) = lock().get_mut(&session) {
        if let Some(old) = std::time::Instant::now().checked_sub(FIRST_FRAME_WINDOW * 60) {
            *registered = old;
        }
    }
    let (intent, run) = take_on_rendering(77, &session, &incarnation).expect("still waiting");
    // A look that finds nobody free keeps the reason and starts no trial.
    let looking = enhancement_status(&session, &incarnation).expect("looking");
    assert_eq!(looking.reason_code.as_deref(), Some("capacity_busy"));
    run.wait_for_capacity(intent);
    assert!(is_waiting(&session));
    make_look_due(&session);
    // The session's release ends it, and the internal label is not recorded.
    let (intent, run) = take_on_rendering(77, &session, &incarnation).expect("due");
    cancel_for_session(&session);
    run.capacity_busy("other work holds the threads");
    assert_eq!(finish_upgrade_run(intent, run, CAPACITY_BUSY), "displaced");
    assert!(!is_waiting(&session) && !is_running(&session));
}

#[test]
fn a_quality_pick_during_a_wait_takes_the_slot_and_the_wait_goes_on() {
    let (playback, session, incarnation) = waiting(74);
    let (intent, run) = take_on_rendering(74, &session, &incarnation).expect("due");
    run.capacity_busy("other work holds the threads");
    finish_upgrade_run(intent, run, CAPACITY_BUSY);
    make_look_due(&session);
    // The viewer's own change holds the playback's one preparation slot.
    let pick = super::super::preparation::begin_processed_upgrade(
        &playback,
        &tokio_util::sync::CancellationToken::new(),
    )
    .expect("the slot is free");
    assert!(take_on_rendering(74, &session, &incarnation).is_none());
    assert!(is_waiting(&session));
    drop(pick);
    // A pick that lands during a look displaces it: the wait and its reason
    // stay, and the next exchange looks again.
    let (intent, run) = take_on_rendering(74, &session, &incarnation).expect("slot freed");
    assert_eq!(finish_upgrade_run(intent, run, "cancelled"), "displaced");
    let status = enhancement_status(&session, &incarnation).expect("still pending");
    assert_eq!(status.reason_code.as_deref(), Some("capacity_busy"));
    assert!(take_on_rendering(74, &session, &incarnation).is_some());
}

/// The cost of a wait: trials run on room that a look saw, at a growing
/// spacing, or once per [`CAPACITY_RETRY_LONGEST`] when nobody has any.
#[test]
fn a_trial_runs_only_on_room_a_look_saw_or_when_none_has_asked_for_long() {
    use crate::media_pool::PeerRoom::{self, Busy, Free};
    let look = |slot: Option<&str>, permits_free: bool, peers: Option<PeerRoom>| CapacityLook {
        slot_held: slot.map(str::to_owned),
        permits_free,
        peers,
    };
    let start = std::time::Instant::now();
    let at = |seconds: u64| start + std::time::Duration::from_secs(seconds);
    let local = |ask_busy_peers, room_seen| TrialPlan::Local {
        ask_busy_peers,
        room_seen,
    };
    let peers = |reason: &str, ask_busy_peers| TrialPlan::PeersOnly {
        local_reason: reason.to_owned(),
        ask_busy_peers,
    };

    // A first trial needs nothing known.
    let mut memory = CapacityMemory::default();
    assert_eq!(
        memory.plan(look(None, true, None), start),
        local(false, true)
    );
    // Another play's reconstruction holds the slot: a peer with room is asked
    // at once, and a busy or absent one is not.
    assert_eq!(
        memory.plan(look(Some("slot"), true, Some(Free)), start),
        peers("slot", false)
    );
    for nobody in [None, Some(Busy)] {
        let mut memory = CapacityMemory::default();
        assert_eq!(
            memory.plan(look(Some("slot"), true, nobody), start),
            TrialPlan::Wait("slot".to_owned())
        );
        // The first look starts the clock of the unconditional trial.
        assert_eq!(memory.asked_at, Some(start));
        assert_eq!(
            memory.plan(look(Some("slot"), true, nobody), at(300)),
            match nobody {
                Some(_) => peers("slot", true),
                None => TrialPlan::Wait("slot".to_owned()),
            }
        );
    }

    let mut memory = CapacityMemory {
        refusals: 3,
        asked_at: Some(start),
        next_trial: Some(at(60)),
        local_reason: Some("threads".to_owned()),
        ..Default::default()
    };
    // Room that was there and refused: spaced, but a peer with room is not
    // held back by it.
    assert_eq!(
        memory.plan(look(None, true, None), at(30)),
        TrialPlan::Wait("threads".to_owned())
    );
    assert_eq!(
        memory.plan(look(None, true, Some(Free)), at(30)),
        peers("threads", false)
    );
    assert_eq!(
        memory.plan(look(None, true, None), at(60)),
        local(false, true)
    );
    // Nobody has room, then a peer does.
    assert_eq!(
        memory.plan(look(None, false, Some(Busy)), at(75)),
        TrialPlan::Wait("threads".to_owned())
    );
    assert_eq!(
        memory.plan(look(None, false, Some(Free)), at(90)),
        peers("threads", false)
    );
    // The estimates have said no for long enough: ask for real.
    assert_eq!(
        memory.plan(look(None, false, Some(Busy)), at(300)),
        local(true, false)
    );

    // A peer the last trial had no time for goes first, once it has room.
    let mut memory = CapacityMemory {
        peer_first: true,
        ..Default::default()
    };
    assert_eq!(
        memory.plan(look(None, true, Some(Busy)), start),
        local(false, true)
    );
    assert!(matches!(
        memory.plan(look(None, true, Some(Free)), start),
        TrialPlan::PeersOnly { .. }
    ));
    assert_eq!(
        memory.plan(look(None, true, Some(Free)), start),
        local(false, true)
    );
}

/// Room that comes and goes but always refuses keeps the spacing its refusals
/// earned, at a peer and here; the other place, and room that has refused
/// nothing, is still tried on the first look that sees it.
#[test]
fn flapping_room_that_refuses_keeps_its_spacing() {
    use crate::media_pool::PeerRoom::{Busy, Free};
    let start = std::time::Instant::now();
    let looks = || (0..120u64).map(|look| (look, look * 15));
    let at = |seconds: u64| start + std::time::Duration::from_secs(seconds);
    let expected = [0, 30, 60, 120, 240, 480, 780, 1080, 1380, 1680];

    // Every other look sees room.
    let peer = uuid::Uuid::new_v4();
    let mut memory = CapacityMemory::default();
    let mut asked = Vec::new();
    for (look, seconds) in looks() {
        let room = if look % 2 == 0 { Free } else { Busy };
        let plan = memory.plan(
            CapacityLook {
                slot_held: Some("slot".to_owned()),
                permits_free: true,
                peers: memory.may_ask(peer, at(seconds)).then_some(room),
            },
            at(seconds),
        );
        if matches!(plan, TrialPlan::PeersOnly { .. }) {
            asked.push(seconds);
            memory.asked_at = Some(at(seconds));
            memory.peer_failed(peer, at(seconds));
        }
    }
    assert_eq!(asked, expected);
    // Neither another peer nor this node waits for that one.
    assert!(memory.may_ask(uuid::Uuid::new_v4(), at(1_690)));
    let free_here = || CapacityLook {
        slot_held: None,
        permits_free: true,
        peers: None,
    };
    assert_eq!(
        memory.plan(free_here(), at(1_690)),
        TrialPlan::Local {
            ask_busy_peers: false,
            room_seen: true
        }
    );

    let mut memory = CapacityMemory::default();
    let mut tried = Vec::new();
    for (look, seconds) in looks() {
        let plan = memory.plan(
            CapacityLook {
                slot_held: None,
                permits_free: look % 2 == 0,
                peers: None,
            },
            at(seconds),
        );
        if let TrialPlan::Local { room_seen, .. } = plan {
            memory.asked_at = Some(at(seconds));
            if room_seen {
                tried.push(seconds);
                memory.refused_here(at(seconds));
            }
        }
    }
    assert_eq!(tried, expected);
}

/// One such answer may be a slow cold trial, and the worker may be the only
/// peer there is.
#[test]
fn a_worker_is_excluded_for_good_only_by_its_second_unproduced_recipe() {
    let start = std::time::Instant::now();
    let at = |seconds: u64| start + std::time::Duration::from_secs(seconds);
    let (worker, other) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let mut memory = CapacityMemory::default();
    assert!(memory.may_ask(worker, start));
    memory.recipe_refused(worker, start);
    assert!(!memory.may_ask(worker, at(299)));
    assert!(memory.may_ask(worker, at(300)));
    // A capacity refusal in between neither counts as one nor clears one.
    memory.peer_failed(worker, at(300));
    assert!(memory.may_ask(worker, at(315)));
    memory.recipe_refused(worker, at(315));
    assert!(!memory.may_ask(worker, at(86_400)));
    assert!(memory.may_ask(other, start));
}

/// A pause or a seek away from the prepared switch is not a verdict: the
/// upgrade waits for playback again. A runway that cannot be had is one.
#[test]
fn a_viewer_who_left_the_prepared_switch_is_offered_another() {
    use super::super::preparation::{PreparationStageOutcome, PreparationStageRefusal};
    let moved = PreparationStageOutcome::Refused(PreparationStageRefusal::FelViewerMoved);
    let (_, session, incarnation) = waiting(73);
    for _ in 0..MAX_VIEWER_MOVES {
        let (intent, run) = take_on_rendering(73, &session, &incarnation).expect("playing");
        let outcome = run.finish_staging(moved);
        assert_eq!(finish_upgrade_run(intent, run, outcome), "displaced");
        assert!(is_waiting(&session));
        assert!(processing_skip(&session, &incarnation).is_none());
    }
    // Each attempt costs a trial, so they end.
    let (intent, run) = take_on_rendering(73, &session, &incarnation).expect("the last attempt");
    let outcome = run.finish_staging(moved);
    assert_eq!(finish_upgrade_run(intent, run, outcome), "not_staged");
    assert!(processing_skip(&session, &incarnation).is_some());

    let (_, session, incarnation) = waiting(74);
    let (intent, run) = take_on_rendering(74, &session, &incarnation).expect("playing");
    let outcome = run.finish_staging(PreparationStageOutcome::Refused(
        PreparationStageRefusal::FelRunwayUnavailable,
    ));
    assert_eq!(finish_upgrade_run(intent, run, outcome), "not_staged");
    assert!(!is_waiting(&session));
}

/// A switch missed because rendering was slow is prepared again from further
/// ahead, twice. A renderer late even then is a verdict.
#[test]
fn a_late_runway_is_prepared_again_with_a_longer_head_start() {
    use super::super::preparation::{PreparationStageOutcome, PreparationStageRefusal};
    let late = PreparationStageOutcome::Refused(PreparationStageRefusal::FelRunwayLate);
    let (_, session, incarnation) = waiting(75);
    let mut previous_peer_lead = None;
    for lead_ms in [12_000, 20_000] {
        let (intent, run) = take_on_rendering(75, &session, &incarnation).expect("playing");
        assert_eq!(run.private_runway_lead_ms(), lead_ms);
        let peer_lead = run.peer_lead_ms(8_000);
        assert!(peer_lead < 8_000 + SUCCESSOR_MAX_HEAD_START_MS);
        if let Some(previous) = previous_peer_lead {
            assert!(peer_lead > previous);
        } else {
            assert_eq!(peer_lead, 8_000);
        }
        previous_peer_lead = Some(peer_lead);
        let outcome = run.finish_staging(late);
        assert_eq!(finish_upgrade_run(intent, run, outcome), "displaced");
        assert!(is_waiting(&session));
        assert!(processing_skip(&session, &incarnation).is_none());
    }
    let (intent, run) = take_on_rendering(75, &session, &incarnation).expect("the last attempt");
    let last_peer_lead = run.peer_lead_ms(8_000);
    assert!(last_peer_lead > previous_peer_lead.expect("earlier peer attempt"));
    assert!(last_peer_lead < 8_000 + SUCCESSOR_MAX_HEAD_START_MS);
    let longest = run.private_runway_lead_ms();
    assert_eq!(longest, 28_000);
    assert!(
        u128::try_from(longest).expect("a positive lead")
            < super::super::preparation::PREPARATION_PRIME_BUDGET.as_millis()
    );
    let outcome = run.finish_staging(late);
    assert_eq!(finish_upgrade_run(intent, run, outcome), "not_staged");
    assert!(processing_skip(&session, &incarnation).is_some());
}

#[test]
fn only_a_jump_faster_than_playback_is_a_seek() {
    use super::viewer_sought_forward;
    let poll = std::time::Duration::from_millis(250);
    assert!(!viewer_sought_forward(10_000, 10_250, poll));
    assert!(!viewer_sought_forward(10_000, 10_500, poll), "double speed");
    assert!(!viewer_sought_forward(10_000, 11_500, poll), "a correction");
    assert!(!viewer_sought_forward(10_000, 9_000, poll), "backward");
    assert!(viewer_sought_forward(10_000, 20_000, poll));
    // The 10 s skip, however long staging had been running.
    for seconds in [0, 5, 20] {
        assert!(viewer_sought_forward(
            10_000,
            20_000 + seconds * 1_000,
            std::time::Duration::from_secs(seconds as u64)
        ));
    }
    // A slow poll is elapsed playback, not a seek.
    assert!(!viewer_sought_forward(
        10_000,
        15_000,
        std::time::Duration::from_secs(5)
    ));
}

#[test]
fn only_a_store_that_did_not_answer_is_a_planning_store_outage() {
    use crate::transcode::{
        catalog_input_error, is_catalog_input_error, is_planning_store_deadline,
        planning_store_deadline_error,
    };
    let outage = planning_store_deadline_error();
    assert!(is_planning_store_deadline(&outage), "{outage}");
    // Still a catalog input error for the create's own 503 mapping.
    assert!(is_catalog_input_error(&outage), "{outage}");
    // A changed or missing source is a verdict, and so is a failed read: the
    // store cannot yet tell a lasting failure from a transient one.
    for verdict in [
        catalog_input_error("candidate source missing"),
        catalog_input_error("candidate source or settings changed before admission"),
        catalog_input_error("database error: malformed row"),
        format!("{outage} and more"),
    ] {
        assert!(!is_planning_store_deadline(&verdict), "{verdict}");
    }
}

#[test]
fn an_unreadable_recovery_memory_names_the_read_that_missed() {
    use super::{recovery_admission, AdmissionStage};
    use crate::http::hls::candidate_recovery::{
        ProcessedRecoveryEvidence as Evidence, RecoveryUnavailable,
    };
    // A deadline names the read it cut, and keeps the deadline wording.
    let Err(AdmissionFailure::RecoveryDeadline(deadline)) = recovery_admission(
        Evidence::Unavailable(RecoveryUnavailable::DeadlineSourceIdentity),
        AdmissionStage::AfterTrial,
    ) else {
        panic!("a deadline read refuses after the trial");
    };
    assert!(deadline.contains("before its deadline"), "{deadline}");
    assert!(
        deadline.ends_with("(deadline_source_identity)"),
        "{deadline}"
    );
    // An answered miss is not called a deadline.
    let Err(AdmissionFailure::Refused(answered)) = recovery_admission(
        Evidence::Unavailable(RecoveryUnavailable::RouteLeaseExpired),
        AdmissionStage::AfterTrial,
    ) else {
        panic!("an answered miss refuses after the trial");
    };
    assert!(!answered.contains("deadline"), "{answered}");
    assert!(answered.ends_with("(route_lease_expired)"), "{answered}");
    // Every reason has its own label, and only the four deadline reads are
    // deadlines.
    let labels: std::collections::BTreeSet<_> = RecoveryUnavailable::ALL
        .iter()
        .map(|reason| reason.label())
        .collect();
    assert_eq!(labels.len(), RecoveryUnavailable::ALL.len());
    assert_eq!(
        RecoveryUnavailable::ALL
            .iter()
            .filter(|reason| reason.is_deadline())
            .count(),
        4
    );
    for reason in RecoveryUnavailable::ALL {
        assert_eq!(
            reason.is_deadline(),
            reason.label().starts_with("deadline_")
        );
    }
}

#[test]
fn each_unavailable_recovery_reason_is_counted_by_stage_and_exported() {
    use super::{recovery_admission, AdmissionStage};
    use crate::http::hls::candidate_recovery::{
        ProcessedRecoveryEvidence as Evidence, RecoveryUnavailable,
    };
    use crate::playback_control::processed_recovery_unavailable_count as count;
    // Every reason has the slot its exhaustive index names.
    for (index, reason) in RecoveryUnavailable::ALL.iter().enumerate() {
        assert_eq!(reason.index(), index, "{}", reason.label());
    }
    // The admission records the reason under its own stage; only the
    // after-trial read is a refusal. Counters are process-global, so other
    // tests may add to them concurrently: only a lower bound is exact.
    let reason = RecoveryUnavailable::RouteRereadMissing;
    let (before, after) = (count(reason, false), count(reason, true));
    let _ = recovery_admission(Evidence::Unavailable(reason), AdmissionStage::BeforeTrial);
    assert!(count(reason, false) > before);
    let _ = recovery_admission(Evidence::Unavailable(reason), AdmissionStage::AfterTrial);
    assert!(count(reason, true) > after);
    let metrics = crate::playback_control::prometheus();
    for stage in ["before_trial", "after_trial"] {
        for reason in RecoveryUnavailable::ALL {
            let series = format!(
                "plurx_playback_preparation_processed_recovery_unavailable_total{{stage=\"{stage}\",reason=\"{}\"}}",
                reason.label()
            );
            assert!(metrics.contains(&series), "missing {series}");
        }
    }
}

#[test]
fn a_recovery_deadline_names_the_read_it_was_waiting_on() {
    use crate::http::hls::candidate_recovery::{RecoveryReadStage, RecoveryUnavailable};
    let stage = RecoveryReadStage::default();
    // Nothing entered yet is the first read: the route.
    assert_eq!(stage.deadline(), RecoveryUnavailable::DeadlineRouteRead);
    for (entered, named) in [
        (
            RecoveryReadStage::SOURCE,
            RecoveryUnavailable::DeadlineSourceIdentity,
        ),
        (
            RecoveryReadStage::REREAD,
            RecoveryUnavailable::DeadlineRouteReread,
        ),
        (
            RecoveryReadStage::MEMORY,
            RecoveryUnavailable::DeadlineMemoryRead,
        ),
        // The second bind enters the route read again, so a memory stage
        // left from the first bind never labels it.
        (
            RecoveryReadStage::ROUTE,
            RecoveryUnavailable::DeadlineRouteRead,
        ),
    ] {
        stage.enter(entered);
        assert_eq!(stage.deadline(), named);
    }
}

#[test]
fn every_client_that_waits_for_a_runway_starts_rendering_it_early() {
    use super::renders_private_runway_early;
    use crate::playback_control::ClientPlatform;
    use crate::transcode::Presentation;

    for platform in [
        ClientPlatform::Android,
        ClientPlatform::Apple,
        ClientPlatform::Web,
    ] {
        assert!(renders_private_runway_early(
            Some(platform),
            Presentation::Vod,
            true
        ));
        assert!(!renders_private_runway_early(
            Some(platform),
            Presentation::Vod,
            false
        ));
    }
    for platform in [None, Some(ClientPlatform::Linux)] {
        assert!(!renders_private_runway_early(
            platform,
            Presentation::Vod,
            true
        ));
    }
}

/// 2026-12-23: an iPhone's first-frame report started its upgrade 6 s before
/// its first control exchange. Without the lead its successor began 8 s ahead,
/// and the viewer passed it before the runway was rendered.
#[test]
fn an_upgrade_started_before_the_client_is_named_leaves_the_runway_lead() {
    use super::leaves_private_runway_lead;
    use crate::playback_control::ClientPlatform;
    use crate::transcode::Presentation::{Live, Vod};

    assert!(leaves_private_runway_lead(None, Vod, true, false));
    for platform in [
        ClientPlatform::Android,
        ClientPlatform::Apple,
        ClientPlatform::Web,
    ] {
        assert!(leaves_private_runway_lead(Some(platform), Vod, true, false));
    }
    // A named client that never waits, a native split, a live presentation
    // and a node that primes nothing keep the ordinary start.
    assert!(!leaves_private_runway_lead(
        Some(ClientPlatform::Linux),
        Vod,
        true,
        false
    ));
    assert!(!leaves_private_runway_lead(None, Vod, true, true));
    assert!(!leaves_private_runway_lead(
        Some(ClientPlatform::Web),
        Vod,
        true,
        true
    ));
    assert!(!leaves_private_runway_lead(None, Live, true, false));
    assert!(!leaves_private_runway_lead(None, Vod, false, false));
}

/// A busy server and a viewer who skips are counted apart: waiting for room
/// neither spends nor restores the attempts a moving viewer has left.
#[test]
fn a_wait_for_room_keeps_the_count_of_switches_the_viewer_left() {
    use super::super::preparation::{PreparationStageOutcome, PreparationStageRefusal};
    let moved = PreparationStageOutcome::Refused(PreparationStageRefusal::FelViewerMoved);
    let (_, session, incarnation) = waiting(78);
    for _ in 0..MAX_VIEWER_MOVES {
        let (intent, run) = take_on_rendering(78, &session, &incarnation).expect("playing");
        run.capacity_busy("other work holds the threads");
        assert_eq!(finish_upgrade_run(intent, run, CAPACITY_BUSY), "displaced");
        make_look_due(&session);
        let (intent, run) = take_on_rendering(78, &session, &incarnation).expect("due");
        run.trial_started();
        let outcome = run.finish_staging(moved);
        assert_eq!(finish_upgrade_run(intent, run, outcome), "displaced");
        assert!(is_waiting(&session));
    }
    let (intent, run) = take_on_rendering(78, &session, &incarnation).expect("the last attempt");
    let outcome = run.finish_staging(moved);
    assert_eq!(finish_upgrade_run(intent, run, outcome), "not_staged");
    assert!(processing_skip(&session, &incarnation).is_some());
}
