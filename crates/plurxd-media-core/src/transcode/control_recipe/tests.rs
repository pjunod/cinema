use super::*;
use crate::playback_control::{
    decide_preparation,
    tests::{can_prepare, roomy, selection_at, view},
    CodecPolicy, DynamicRangePolicy, PreparationAxis, PreparationDecision, RecipeView,
    SubtitleSelection,
};

fn session_request(kind: SessionKind) -> crate::transcode::SessionRequest {
    crate::transcode::SessionRequest {
        subtitle_burn_pq: false,
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        speaker_atmos_source: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        file_id: 5615,
        playback_id: "player-a".to_owned(),
        request_id: None,
        control_sequence: None,
        automatic: false,
        previous_session_id: None,
        reopen_reason: None,
        kind,
        start_seconds: 12.5,
        audio_index: Some(0),
        audio_delivery: None,
        audio_claim: None,
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: crate::transcode::Presentation::Vod,
        block_budget_secs: None,
        transport: None,
    }
}

fn converting_copy() -> crate::transcode::SessionRequest {
    session_request(SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: true,
        convert_dolby_vision: true,
        dual_layer_as_copied: false,
    })
}

/// The property that ruled the candidate's shape: a converting Profile 7
/// session, with the client changing nothing, must read `Unchanged`.
///
/// It fails on both obvious implementations. A candidate round-tripped
/// through a `CreateSession` loses `convert_dolby_vision` — `into_request`
/// hardcodes it false, because a client cannot ask to be handed a
/// conversion — so the candidate's `GradeIntent` differs from the
/// delivered one on that field alone, and every exchange reports a grade
/// crossing for a viewer who changed nothing. Dolby Vision titles would
/// simply never prepare, and the metric would look entirely plausible.
#[test]
fn a_converting_session_that_changed_nothing_is_unchanged() {
    let current = converting_copy();
    let candidate = candidate_request(
        &current,
        &selection_at(QualitySelection::Manual { height: 2160 }),
        2160,
        Some(2160),
    );
    assert_eq!(
        candidate.kind, current.kind,
        "a source-height ask on a copy is that copy, asked for by name",
    );
    assert_eq!(
        grade_intent_from_request(&candidate),
        grade_intent_from_request(&current),
        "the conversion must survive the round trip, or DV never prepares",
    );

    let delivered = effective_selection_from_request(&current, 2160, Some("dolby_vision".into()));
    let proposed = effective_selection_from_request(&candidate, 2160, None);
    assert_eq!(
        decide_preparation(
            RecipeView {
                selection: &delivered,
                grade: grade_intent_from_request(&current),
            },
            RecipeView {
                selection: &proposed,
                grade: grade_intent_from_request(&candidate),
            },
            Some(&can_prepare(true)),
            roomy(),
        ),
        PreparationDecision::Unchanged,
    );
}

#[test]
fn original_keeps_a_copy_and_revokes_automatic_authority() {
    let current = converting_copy();
    let candidate = candidate_request(
        &current,
        &selection_at(QualitySelection::Original),
        2160,
        None,
    );
    assert_eq!(candidate.kind, current.kind);
    assert!(!candidate.automatic);
}

/// A copy has no rung, so a manual rung that is not the source's own is a
/// request to stop copying — and the candidate must say so rather than
/// silently keep copying. The decision then refuses it, which is the
/// point: the candidate reports what was asked for, and the decision is
/// what says no.
///
/// It is refused as a **grade** change, not a delivery-method one, and
/// that is not an accident of this fixture: leaving a Dolby Vision copy
/// *always* crosses the grade axis, because a transcode carries no RPUs at
/// all — `grade_intent_from_request` answers both DV questions `false` for
/// a transcode as a statement about its output. So the hardest axis names
/// it, and for a DV title that is `dynamic_range`.
#[test]
fn a_rung_a_copy_cannot_serve_becomes_a_transcode() {
    let current = converting_copy();
    let candidate = candidate_request(
        &current,
        &selection_at(QualitySelection::Manual { height: 1080 }),
        1080,
        Some(2160),
    );
    assert_eq!(candidate.kind, SessionKind::Transcode { height: 1080 });

    let delivered = effective_selection_from_request(&current, 2160, None);
    let proposed = effective_selection_from_request(&candidate, 1080, None);
    assert_eq!(
        decide_preparation(
            RecipeView {
                selection: &delivered,
                grade: grade_intent_from_request(&current),
            },
            RecipeView {
                selection: &proposed,
                grade: grade_intent_from_request(&candidate),
            },
            Some(&can_prepare(true)),
            roomy(),
        ),
        PreparationDecision::Prepare {
            axis: PreparationAxis::DynamicRange,
        },
        "method, height and grade all move; the hardest names it",
    );
    // A copy with no Dolby Vision to lose crosses method and height only.
    // That pair is the set the 2026-09-03 hardware run admitted, so it
    // prepares, and the delivery method is the hardest axis moving.
    let plain = session_request(SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    });
    let plain_candidate = candidate_request(
        &plain,
        &selection_at(QualitySelection::Manual { height: 1080 }),
        1080,
        Some(2160),
    );
    let plain_delivered = effective_selection_from_request(&plain, 2160, None);
    let plain_proposed = effective_selection_from_request(&plain_candidate, 1080, None);
    assert_eq!(
        decide_preparation(
            RecipeView {
                selection: &plain_delivered,
                grade: grade_intent_from_request(&plain),
            },
            RecipeView {
                selection: &plain_proposed,
                grade: grade_intent_from_request(&plain_candidate),
            },
            Some(&can_prepare(true)),
            roomy(),
        ),
        PreparationDecision::Prepare {
            axis: PreparationAxis::DeliveryMethod,
        },
    );
}

/// The comparison that decides it is against the **source** height, never
/// against the resolved one. A 1080 ask on a 2160 source resolves to 1080
/// — it is already a ladder rung, so the snap is the identity — and
/// comparing the ask to the result would find them equal and leave a copy
/// copying a rung it cannot serve.
#[test]
fn the_copy_escape_is_the_source_height_not_the_resolved_one() {
    let current = converting_copy();
    let resolved_equals_ask = candidate_request(
        &current,
        &selection_at(QualitySelection::Manual { height: 1080 }),
        1080,
        Some(2160),
    );
    assert_eq!(
        resolved_equals_ask.kind,
        SessionKind::Transcode { height: 1080 },
        "ask == resolved height is not the escape; ask == source height is",
    );
}

/// Auto never changes the delivery method. It asks the server to choose a
/// rung, not to stop copying — turning a direct play into a transcode
/// because the viewer selected Auto would be a downgrade nobody asked for.
#[test]
fn auto_leaves_a_copy_copying() {
    let current = converting_copy();
    let candidate = candidate_request(
        &current,
        &selection_at(QualitySelection::Auto {
            height: None,
            candidate_id: None,
        }),
        1080,
        Some(2160),
    );
    assert_eq!(candidate.kind, current.kind);
    assert!(candidate.automatic, "and it is Auto now");
}

/// A named Auto rung is an explicit ask on the candidate, and it does NOT
/// switch the server's own Auto policy off for the successor.
///
/// Both halves matter. Without the first the staged successor is built at
/// the rung the client is already on and the switch delivers nothing. With
/// `automatic` cleared, the viewer would silently leave Auto by having
/// used it.
#[test]
fn quality_selection_auto_rung_is_an_explicit_ask_that_stays_automatic() {
    let current = session_request(SessionKind::Transcode { height: 720 });
    let candidate = candidate_request(
        &current,
        &selection_at(QualitySelection::Auto {
            height: Some(1080),
            candidate_id: None,
        }),
        1080,
        Some(2160),
    );
    assert_eq!(
        candidate.kind,
        SessionKind::Transcode { height: 1080 },
        "the rung the client named is the rung the successor is built at",
    );
    assert!(
        candidate.automatic,
        "Auto with a rung is still Auto; the server may move again",
    );

    // Unnamed Auto is unchanged in every respect.
    let plain = candidate_request(
        &current,
        &selection_at(QualitySelection::Auto {
            height: None,
            candidate_id: None,
        }),
        720,
        Some(2160),
    );
    assert_eq!(plain.kind, current.kind);
    assert!(plain.automatic);

    // And Auto never turns a copy into a transcode, named rung or not.
    let copying = converting_copy();
    assert_eq!(
        candidate_request(
            &copying,
            &selection_at(QualitySelection::Auto {
                height: Some(1080),
                candidate_id: None
            }),
            1080,
            Some(2160),
        )
        .kind,
        copying.kind,
        "Auto is a request to let the server choose, not to stop copying",
    );
}

/// Only a burn is a burn. Off, Native and Overlay are not video
/// replacements at all, and mapping their track into `subtitle_burn` would
/// turn every native-subtitle change into a whole new encode recipe.
#[test]
fn only_a_burn_reaches_subtitle_burn() {
    let mut current = session_request(SessionKind::Transcode { height: 1080 });
    current.subtitle_burn = Some(2);

    for mode in [
        SubtitleMode::Off,
        SubtitleMode::Native,
        SubtitleMode::Overlay,
    ] {
        let mut selection = selection_at(QualitySelection::Manual { height: 1080 });
        selection.subtitle = SubtitleSelection {
            mode,
            track: if matches!(mode, SubtitleMode::Off) {
                None
            } else {
                Some(3)
            },
        };
        let candidate = candidate_request(&current, &selection, 1080, Some(2160));
        assert_eq!(candidate.subtitle_burn, None, "{mode:?} is not a burn");
    }

    let mut burning = selection_at(QualitySelection::Manual { height: 1080 });
    burning.subtitle = SubtitleSelection {
        mode: SubtitleMode::Burn,
        track: Some(3),
    };
    assert_eq!(
        candidate_request(&current, &burning, 1080, Some(2160)).subtitle_burn,
        Some(3),
    );
}

/// The client's codec and dynamic-range answers are *policies*, and the
/// server's are answers. A selection carries the first and cannot carry the
/// second, so the session's own are carried through untouched — a change on
/// those axes means re-review, which nothing does yet.
#[test]
fn a_selection_cannot_rewrite_the_servers_plan_answers() {
    let mut current = converting_copy();
    current.hdr10 = true;
    let mut selection = selection_at(QualitySelection::Auto {
        height: None,
        candidate_id: None,
    });
    selection.codec = CodecPolicy::Av1;
    selection.dynamic_range = DynamicRangePolicy::Sdr;

    let candidate = candidate_request(&current, &selection, 1080, Some(2160));
    assert_eq!(
        grade_intent_from_request(&candidate),
        grade_intent_from_request(&current),
        "a policy is not an answer",
    );
    // And everything the selection does not name survives.
    assert_eq!(candidate.file_id, current.file_id);
    assert_eq!(candidate.start_seconds, current.start_seconds);
    assert_eq!(candidate.playback_id, current.playback_id);
}

/// The grade intent is read off the request, and a transcode answers both
/// Dolby Vision questions `false` as a statement rather than a default:
/// a transcode never carries RPUs through.
#[test]
fn a_grade_intent_comes_off_the_request() {
    use crate::transcode::SessionRequest;

    fn request(kind: SessionKind, hdr10: bool) -> SessionRequest {
        SessionRequest {
            subtitle_burn_pq: false,
            split_audio: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            source_telemetry: None,
            speaker_atmos_source: None,
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            file_id: 1,
            playback_id: "player-a".to_owned(),
            request_id: None,
            control_sequence: None,
            automatic: false,
            previous_session_id: None,
            reopen_reason: None,
            kind,
            start_seconds: 0.0,
            audio_index: None,
            audio_delivery: None,
            audio_claim: None,
            subtitle_burn: None,
            audio_offset_ms: 0,
            hdr10,
            presentation: crate::transcode::Presentation::Vod,
            block_budget_secs: None,
            transport: None,
        }
    }

    assert_eq!(
        grade_intent_from_request(&request(SessionKind::Transcode { height: 1080 }, true)),
        GradeIntent {
            hdr10: true,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
        },
    );
    assert_eq!(
        grade_intent_from_request(&request(
            SessionKind::Copy {
                aac: true,
                preserve_dolby_vision: true,
                convert_dolby_vision: true,
                dual_layer_as_copied: false,
            },
            false,
        )),
        GradeIntent {
            hdr10: false,
            preserve_dolby_vision: true,
            convert_dolby_vision: true,
        },
        "the AAC re-encode is an audio fact and is not a grade fact",
    );
    // Preserving without converting is a third answer, not a rounding of
    // the other two: the RPUs survive but are not rewritten.
    assert_ne!(
        grade_intent_from_request(&request(
            SessionKind::Copy {
                aac: false,
                preserve_dolby_vision: true,
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
            },
            false,
        )),
        grade_intent_from_request(&request(
            SessionKind::Copy {
                aac: false,
                preserve_dolby_vision: true,
                convert_dolby_vision: true,
                dual_layer_as_copied: false,
            },
            false,
        )),
    );
}

#[test]
fn only_a_copy_that_negotiated_split_audio_delivers_alternates() {
    let mut request = session_request(SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    });
    assert!(!effective_selection_from_request(&request, 1080, None).audio_alternates);
    request.split_audio = true;
    assert!(effective_selection_from_request(&request, 1080, None).audio_alternates);
    // Delivered alternates follow the presentation the start actually named:
    // a negotiated split admitted as the muxed copy delivers none.
    let started =
        |url: &str| effective_selection_from_request(&request, 1080, None).started_as(url);
    assert!(started("/api/v1/hls/s/master.m3u8").audio_alternates);
    assert!(!started("/api/v1/hls/s/index.m3u8").audio_alternates);
    // A rolling split copy carries one soundtrack behind its master, so
    // another track is a new recipe, not an alternate.
    let mut rolling = request.clone();
    rolling.rolling_hls_layout = Some(crate::transcode::RollingHlsLayout::SplitV1 {
        video: "a".repeat(64),
        audio: "b".repeat(64),
        audio_index: 0,
    });
    let rolling_started = effective_selection_from_request(&rolling, 1080, None)
        .started_as("/api/v1/hls/s/master.m3u8");
    assert!(!rolling_started.audio_alternates);
    let mut other_track = rolling_started.clone();
    other_track.audio_track = Some(1);
    assert!(matches!(
        decide_preparation(
            view(&rolling_started),
            view(&other_track),
            Some(&can_prepare(true)),
            roomy()
        ),
        PreparationDecision::Prepare { .. }
    ));
    // A staged rolling successor leaves its layout to the engine, so its
    // durable recipe has no layout; its Live delivery still carries one
    // soundtrack.
    let mut successor = request.clone();
    successor.presentation = crate::transcode::Presentation::Live;
    assert!(successor.rolling_hls_layout.is_none());
    assert!(
        !effective_selection_from_request(&successor, 1080, None)
            .started_as("/api/v1/hls/s/master.m3u8")
            .audio_alternates
    );
    request.kind = SessionKind::Transcode { height: 1080 };
    assert!(!effective_selection_from_request(&request, 1080, None).audio_alternates);
}
