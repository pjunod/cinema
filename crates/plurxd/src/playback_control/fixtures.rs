//! Playback fixtures shared with the daemon’s media-session and transcode tests.

use super::*;

pub(crate) async fn activate_route(
    store: &plurx_core::store::SqliteStore,
    now_ms: i64,
    lease_expires_at_ms: i64,
) -> (String, String) {
    activate_route_with_recipe(store, now_ms, lease_expires_at_ms, None).await
}

/// `recipe` decides, for an expired route, whether a successor could ever
/// take it over — and so which of the two owner-transition answers the
/// authority check returns. `None` is the `{}` recipe every other test
/// here uses, which no takeover can act on.
pub(crate) async fn activate_route_with_recipe(
    store: &plurx_core::store::SqliteStore,
    now_ms: i64,
    lease_expires_at_ms: i64,
    recipe: Option<&dyn Fn(&str) -> String>,
) -> (String, String) {
    use plurx_core::store::MediaSessionStore as _;

    let incarnation = uuid::Uuid::new_v4().to_string();
    let session = uuid::Uuid::new_v4().to_string();
    let fingerprint = "a".repeat(64);
    store
        .claim_media_session_request(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            &incarnation,
            &fingerprint,
            "player-a",
            &incarnation,
            now_ms,
            now_ms.saturating_add(60_000),
        )
        .await
        .expect("claim route");
    assert!(store
        .assign_media_session_request_owner(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            &incarnation,
            &incarnation,
            "node-a",
            now_ms,
        )
        .await
        .expect("assign owner"));
    let activation = plurx_core::domain::MediaSessionActivation {
        recovery_epoch: String::new(),
        expected_desired_revision: None,
        incarnation_id: incarnation.clone(),
        session_id: session.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id: "player-a".to_owned(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: false,
        request_id: Some(incarnation.clone()),
        request_fingerprint: fingerprint,
        owner_node_id: "node-a".to_owned(),
        recipe_json: recipe.map_or_else(|| "{}".to_owned(), |build| build(&incarnation)),
        response_json: "{}".to_owned(),
        publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms,
        lease_expires_at_ms,
    };
    store
        .activate_media_session(&activation)
        .await
        .expect("activate route")
        .expect("activation accepted");
    store
        .settle_media_session_activation(
            &activation,
            plurx_core::domain::MediaSessionActivationSettlement::Confirm {
                publication_ready_at_ms: 0,
            },
            now_ms,
        )
        .await
        .expect("confirm route")
        .expect("route confirmed");
    (incarnation, session)
}

/// A recipe's grade intent. `sdr()` is the default both sides use, so a
/// test that does not mention the grade is testing a transition that does
/// not cross it.
pub(super) fn sdr() -> GradeIntent {
    GradeIntent {
        hdr10: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
    }
}

pub(crate) fn view(selection: &EffectiveSelection) -> RecipeView<'_> {
    RecipeView {
        selection,
        grade: sdr(),
    }
}

pub(crate) fn can_prepare(dual_player_preparation: bool) -> DynamicCapabilities {
    DynamicCapabilities {
        presentation_target: None,
        decoder_caps: None,
        platform: ClientPlatform::Apple,
        max_height: 2160,
        codecs: vec![CodecPolicy::H264, CodecPolicy::Hevc],
        dynamic_ranges: vec![DynamicRangePolicy::Sdr, DynamicRangePolicy::Hdr10],
        dual_player_preparation,
    }
}

/// Representative advisory telemetry. Admission deliberately ignores it.
pub(crate) fn roomy() -> PreparationConditions {
    PreparationConditions {
        observed_download_bps: Some(80_000_000),
        delivered_bps: Some(12_000_000),
    }
}

pub(crate) fn selection_at(quality: QualitySelection) -> ClientSelection {
    ClientSelection {
        quality,
        audio_track: Some(0),
        subtitle: SubtitleSelection {
            mode: SubtitleMode::Off,
            track: None,
        },
        audio_offset_ms: 0,
        codec: CodecPolicy::Auto,
        dynamic_range: DynamicRangePolicy::Auto,
    }
}
