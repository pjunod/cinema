//! `GET /api/v1/cluster/features` and its peer route. The serving node
//! answers for itself and asks every committed peer for its own cells over
//! the authenticated internal route, the way Activity aggregates; a node
//! that does not answer is shown `reachable: false`, never guessed. With no
//! peers (one voter, or a SQLite server) it polls no one. The wire shape is
//! `docs/cluster/CLUSTER-FEATURE-VISIBILITY.md`.

use std::time::Duration;

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::{stream, StreamExt};

use super::extract::CacheOnlyAdminUser;
use super::peer_transport::{deadline_after, exact_auth_from_headers, PeerAuthMode};
use crate::cluster::Purpose;
use crate::cluster_features::{
    assemble, local_features, ClusterFeatures, LocalClusterFeatures, NodeReport,
};
use crate::state::AppState;

pub(crate) const INTERNAL_PATH: &str = "/internal/v1/cluster/features/local";
const TIMEOUT: Duration = Duration::from_secs(2);
const PEER_CONCURRENCY: usize = 8;
/// Twelve features with 32-entry rings of short sentences fit well inside.
const MAX_RESPONSE_BYTES: usize = 256 * 1024;

/// `GET /api/v1/cluster/features` (admin).
pub(crate) async fn features(
    _admin: CacheOnlyAdminUser,
    State(state): State<AppState>,
) -> Response {
    crate::cluster_features::refresh_admission(&state).await;
    let local = local_features(&state).await;
    let peers = match state.cluster.directory().peers(Purpose::Operations).await {
        Ok(peers) => peers.all().to_vec(),
        // Without a roster there is no one to ask; this node still answers.
        Err(_) => Vec::new(),
    };
    let deadline = deadline_after(TIMEOUT);
    let transport = state.cluster.calls();
    let mut remote = stream::iter(peers.into_iter().map(|peer| {
        let transport = transport.clone();
        async move {
            let answer = match (peer.reachable, peer.http_base.as_deref()) {
                (true, Some(base)) => tokio::time::timeout_at(
                    deadline,
                    transport.request(
                        &peer.node_id,
                        base,
                        reqwest::Method::GET,
                        INTERNAL_PATH,
                        Vec::new(),
                        deadline,
                        MAX_RESPONSE_BYTES,
                        PeerAuthMode::ExactRequestAndMemberResponse,
                    ),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .filter(|response| response.status.is_success())
                .and_then(|response| decode_peer(&response.body, &peer.node_id)),
                _ => None,
            };
            match answer {
                Some(local) => NodeReport::Answered(local),
                None => NodeReport::Unreachable {
                    name: peer.node_id.clone(),
                    node_id: peer.node_id,
                },
            }
        }
    }))
    .buffer_unordered(PEER_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;
    remote.sort_by(|left, right| report_node(left).cmp(report_node(right)));
    let mut reports = Vec::with_capacity(remote.len() + 1);
    reports.push(NodeReport::Answered(local));
    reports.extend(remote);
    let body: ClusterFeatures = assemble(unix_now(), reports);
    (private_no_store(), Json(body)).into_response()
}

fn report_node(report: &NodeReport) -> &str {
    match report {
        NodeReport::Answered(local) => &local.node.node_id,
        NodeReport::Unreachable { node_id, .. } => node_id,
    }
}

/// A peer's answer is accepted only for the node that was asked.
fn decode_peer(body: &[u8], expected_node_id: &str) -> Option<LocalClusterFeatures> {
    let local = serde_json::from_slice::<LocalClusterFeatures>(body).ok()?;
    (local.node.node_id == expected_node_id
        && local
            .features
            .iter()
            .all(|feature| feature.cell.node_id == expected_node_id))
    .then_some(local)
}

/// `GET /internal/v1/cluster/features/local`: this node's own cells, to an
/// authenticated cluster member.
pub(crate) async fn local(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let auth = exact_auth_from_headers(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    if !state
        .cluster
        .authentication()
        .authorize_read_request(&auth, "GET", INTERNAL_PATH, &[])
        .await
        .unwrap_or(false)
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    crate::cluster_features::refresh_admission(&state).await;
    let body = serde_json::to_vec(&local_features(&state).await)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let payload = super::peer_transport::signed_response_payload(StatusCode::OK.as_u16(), &body);
    let signature = state
        .cluster
        .authentication()
        .sign_exact_response(&auth.node_id, &auth.nonce, INTERNAL_PATH, &payload)
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let mut response = (StatusCode::OK, body).into_response();
    response.headers_mut().extend(private_no_store());
    response.headers_mut().insert(
        super::peer_transport::RESPONSE_SIGNATURE_HEADER,
        HeaderValue::from_str(&signature).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
    );
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Ok(response)
}

fn private_no_store() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster_features::{FeatureNode, LocalFeature};

    fn answer(node_id: &str, cell_node: &str) -> Vec<u8> {
        let mut local = LocalClusterFeatures {
            node: FeatureNode {
                node_id: node_id.into(),
                name: node_id.into(),
                reachable: true,
                admission: None,
            },
            features: Vec::new(),
        };
        let template: LocalFeature = serde_json::from_value(serde_json::json!({
            "id": "remote_placement",
            "setting": {"kind": "always", "enabled": true},
            "cell": {"node_id": cell_node, "state": "idle", "ready": true}
        }))
        .expect("cell");
        local.features.push(template);
        serde_json::to_vec(&local).expect("body")
    }

    #[test]
    fn a_peer_answer_is_accepted_only_for_the_node_asked() {
        assert!(decode_peer(&answer("node-b", "node-b"), "node-b").is_some());
        assert!(decode_peer(&answer("node-b", "node-b"), "node-c").is_none());
        assert!(decode_peer(&answer("node-b", "node-c"), "node-b").is_none());
        assert!(decode_peer(b"not json", "node-b").is_none());
    }
}
