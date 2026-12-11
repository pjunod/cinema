//! Control responses projected from a session's route and retained recipe.
//!
//! Local and Source owners answer a control exchange with the same response
//! shape. Building it reads only the plurx-core route, the start response and
//! playback-control types, so it sits in transcode, where the Source control
//! actor builds its answers, and the Local control route imports it.

use plurx_core::domain::MediaSessionRoute;

use crate::transcode::start_response::StartResponse;

/// Pure bounded projection from an actual Source route and its retained recipe.
/// This helper constructs no worker, account, admission or physical evidence.
///
/// Every composed Source answer says `preparation: none`. A Source owner has
/// no preparation slot, so nothing is ever being built for the current ask,
/// and a client waiting on a directed change must stop waiting and reopen.
/// That is the same tri-state Local composes, and never the "not evaluated"
/// absence an older relay peer sends.
pub(crate) fn source_control_response(
    route: &MediaSessionRoute,
    start: &StartResponse,
    recipe: &crate::transcode::SessionRequest,
    request: &crate::playback_control::ControlRequestV1,
    result: &crate::playback_control::LocalControlResult,
    server_time_unix_ms: i64,
) -> crate::playback_control::ControlResponseV1 {
    let mut response = control_response_with_selection(
        route,
        crate::transcode::effective_selection_from_request(
            recipe,
            start.height,
            start.delivered_dynamic_range.clone(),
        )
        .started_as(&start.playlist_url),
        request,
        result,
        server_time_unix_ms,
        None,
    );
    response.delivery.preparation = Some("none".to_owned());
    response
}

pub(crate) fn control_response_with_selection(
    route: &MediaSessionRoute,
    effective_selection: crate::playback_control::EffectiveSelection,
    request: &crate::playback_control::ControlRequestV1,
    result: &crate::playback_control::LocalControlResult,
    server_time_unix_ms: i64,
    subtitle_readiness: Option<String>,
) -> crate::playback_control::ControlResponseV1 {
    let owner_epoch = u64::try_from(route.owner_epoch).unwrap_or_default();
    let response = crate::playback_control::ControlResponseV1 {
        protocol: crate::playback_control::PROTOCOL_V1.to_owned(),
        generation: route.incarnation_id.clone(),
        control_epoch: owner_epoch,
        accepted_sequence: result.accepted_sequence,
        server_time_unix_ms,
        lease: crate::playback_control::PlaybackLeaseView {
            state: result.lease_state.to_owned(),
            renew_after_ms: crate::playback_control::NEXT_EXCHANGE_MS,
            expires_at_unix_ms: if result.lease_state == "ended" {
                server_time_unix_ms
            } else {
                result.lease_expires_at_unix_ms
            },
        },
        delivery: crate::playback_control::DeliveryView::from_status(
            &result.status,
            request,
            &route.owner_node_id,
            owner_epoch,
            route.media_origin_ms,
            subtitle_readiness,
        ),
        effective_selection,
        action: crate::playback_control::ControlAction::None,
    };
    // The advisory hold is derived from the delivery this response is already
    // carrying, so the two can never disagree. Building the response first and
    // resolving after is what makes that guarantee structural rather than a
    // rule two call sites have to remember.
    let action =
        crate::playback_control::resolve_action(&result.action, &response.delivery, request);
    crate::playback_control::record_action(
        &action,
        &response.delivery,
        request,
        result.platform,
        result.action_suppressed,
    );
    crate::playback_control::ControlResponseV1 { action, ..response }
}
