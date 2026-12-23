//! Cluster-authenticated closure of an accepted sharing driver.
use crate::sharing_connection_custody::{owner_identity_valid, DriverCloseRequest, CLOSE_PATH};

pub(super) async fn close_http(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::{http::StatusCode, response::IntoResponse};
    let Some(auth) = plurxd_cluster::cluster::calls::exact_auth_from_headers(&headers) else {
        #[cfg(test)]
        eprintln!("Source close diagnostic stage=headers");
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !state
        .cluster
        .authentication()
        .authorize_exact_request(&auth, "POST", CLOSE_PATH, &body)
        .await
        .unwrap_or(false)
    {
        #[cfg(test)]
        eprintln!("Source close diagnostic stage=authentication");
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(request) = serde_json::from_slice::<DriverCloseRequest>(&body) else {
        #[cfg(test)]
        eprintln!("Source close diagnostic stage=request_decode");
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !matches!(request.principal_kind.as_str(), "source" | "receiver")
        || request.incarnation_id.is_nil()
        || !owner_identity_valid(&request.owner_identity)
    {
        #[cfg(test)]
        eprintln!("Source close diagnostic stage=request_identity");
        return StatusCode::BAD_REQUEST.into_response();
    }
    // Source dispatch generation1 may owe ingress before any media route exists.
    // This guard authorizes cleanup only; actual retained registry debt and
    // authenticated joined receipt remain required below.
    let authorized_owner = if request.principal_kind == "source" {
        state
            .store
            .current_source_ingress_owner(
                request.incarnation_id,
                &request.owner_identity,
                &auth.node_id,
                request.expected_owner_epoch,
            )
            .await
            .unwrap_or(false)
    } else {
        matches!(state.store.media_session_route_by_incarnation(
            &request.incarnation_id.to_string()).await,
            Ok(Some(route)) if route.owner_node_id == auth.node_id
                && route.owner_epoch == request.expected_owner_epoch)
    };
    if !authorized_owner {
        #[cfg(test)]
        eprintln!("Source close diagnostic stage=current_owner");
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let registration = plurx_core::sharing_ingress_custody::IngressRegistration {
        node_id: state.node_id.clone(),
        boot_id: request.driver.boot_id,
        connection_id: request.driver.connection_id,
        driver_sequence: request.driver.driver_sequence,
        registration_sequence: request.registration_sequence,
        closed_confirmation: None,
    };
    if !state
        .store
        .registered_ingress_driver(
            &request.principal_kind,
            request.incarnation_id,
            &request.owner_identity,
            &registration,
        )
        .await
        .unwrap_or(false)
    {
        #[cfg(test)]
        eprintln!("Source close diagnostic stage=registered_driver");
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    // Current authenticated cleanup fence may differ from initial admission;
    // the exact original principal/driver stays retained in the local registry.
    if state
        .sharing
        .accepted_drivers
        .authorize_current_cleanup_owner(&auth.node_id, &request)
        .is_err()
    {
        #[cfg(test)]
        eprintln!("Source close diagnostic stage=cleanup_owner");
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    match state
        .sharing
        .accepted_drivers
        .close(&auth.node_id, &request)
        .await
    {
        Ok(receipt) => {
            let Ok(body) = serde_json::to_vec(&receipt) else {
                #[cfg(test)]
                eprintln!("Source close diagnostic stage=receipt_encode");
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            let payload = plurxd_cluster::cluster::calls::signed_response_payload(200, &body);
            let Ok(signature) = state.cluster.authentication().sign_exact_response(
                &auth.node_id,
                &auth.nonce,
                CLOSE_PATH,
                &payload,
            ) else {
                #[cfg(test)]
                eprintln!("Source close diagnostic stage=response_sign");
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            axum::http::Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .header(
                    plurxd_cluster::cluster::calls::RESPONSE_SIGNATURE_HEADER,
                    signature,
                )
                .body(axum::body::Body::from(body))
                .expect("validated close response headers")
        }
        Err(()) => {
            #[cfg(test)]
            eprintln!("Source close diagnostic stage=actual_driver_close");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}
