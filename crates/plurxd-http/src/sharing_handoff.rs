//! The cluster hand-off for Cinema's own Tailscale node
//! (docs/features/SHARING-OWN-NODE.md, "Cluster").
//!
//! The saved Tailscale API key stays sealed on the one node that holds it and
//! is never sent anywhere. A member node without it asks the holder, over the
//! authenticated internal peer channel, to act for that member's own device
//! only:
//!
//! - `join`: mint a single-use join key and return it sealed to a one-time
//!   X25519 key the member sent, so the key stays confidential even when the
//!   peer link is cleartext. The holder signs the reply, so a member accepts
//!   it only from a committed member.
//! - `keep`: disable key expiry for the member's device.
//! - `remove`: delete the member's device.
//!
//! The holder checks that the device is the requesting member's
//! (`cinema-<server>-<node>`), records which member owns which device, and
//! deletes the device of a node that has left the cluster.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use plurx_core::secrets::Secret;
use ring::{aead, agreement, hkdf, rand::SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::clock::clock_ms;
use crate::cluster::calls::{
    deadline_after, exact_auth_from_headers, signed_response_payload, PeerAuthMode,
    RESPONSE_SIGNATURE_HEADER,
};
use crate::cluster::Purpose;
use crate::sharing_network::{DeviceMatch, Result};
use crate::state::AppState;

pub(crate) const PATH: &str = "/internal/cluster/sharing/node/key";
pub(crate) const MAX_REQUEST_BYTES: usize = 1024;
const MAX_RESPONSE_BYTES: usize = 4096;
/// The holder makes at most two Tailscale API calls of at most 15 s each.
const TIMEOUT: Duration = Duration::from_secs(35);
/// At most one request of each kind per member in this interval. A member's
/// own join backoff and hourly expiry retry already space its requests; this
/// bounds a member stuck in a loop, so it cannot spend the holder's Tailscale
/// API budget that the holder's own sharing also needs.
const REQUEST_INTERVAL: Duration = Duration::from_secs(20);
/// A recorded member must be missing from the roster this long, across
/// passes, before the holder deletes its device. A roster read during a
/// restart or a brief removal and re-add costs nothing.
const DEPARTED_GRACE_MS: u64 = 10 * 60 * 1000;
const INFO: &[u8] = b"plurx sharing own-node join key v1";
const RECORDS: &str = "member-devices.json";
const UNAUTHORIZED: &str = "sharing_network_authorization_required";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Op {
    Join,
    Keep,
    Remove,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    op: Op,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sealed {
    public_key: String,
    sealed: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    device: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    absent_since_ms: Option<u64>,
}

type Records = BTreeMap<String, Record>;

fn record_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn admitted(op: Op, member: &str, now: Instant) -> bool {
    static LAST: OnceLock<Mutex<HashMap<(Op, String), Instant>>> = OnceLock::new();
    let mut last = LAST
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    last.retain(|_, at| now.duration_since(*at) < REQUEST_INTERVAL);
    let key = (op, member.to_owned());
    if last.contains_key(&key) {
        return false;
    }
    last.insert(key, now);
    true
}

fn now_ms() -> u64 {
    u64::try_from(clock_ms()).unwrap_or(0)
}

// ---- Sealing a join key to the member's one-time key ----

fn derive(
    shared: &[u8],
    member_public: &[u8],
    holder_public: &[u8],
    member: &str,
    holder: &str,
) -> std::result::Result<aead::LessSafeKey, ring::error::Unspecified> {
    let salt_bytes = [member_public, holder_public].concat();
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt_bytes);
    let info = [INFO, member.as_bytes(), b"\0", holder.as_bytes()];
    let prk = salt.extract(shared);
    let okm = prk.expand(&info, &aead::CHACHA20_POLY1305)?;
    Ok(aead::LessSafeKey::new(aead::UnboundKey::from(okm)))
}

/// Both X25519 keys are fresh for every exchange, so each derived key seals
/// exactly one message and a fixed nonce is never reused under one key.
fn nonce() -> aead::Nonce {
    aead::Nonce::assume_unique_for_key([0; aead::NONCE_LEN])
}

fn seal(key: &Secret, member_public: &[u8], member: &str, holder: &str) -> Result<Sealed> {
    const FAILED: &str = "sharing_handoff_crypto_failed";
    if member_public.len() != 32 {
        return Err("sharing_handoff_invalid_request");
    }
    let rng = SystemRandom::new();
    let private =
        agreement::EphemeralPrivateKey::generate(&agreement::X25519, &rng).map_err(|_| FAILED)?;
    let public = private.compute_public_key().map_err(|_| FAILED)?;
    let peer = agreement::UnparsedPublicKey::new(&agreement::X25519, member_public);
    let sealing = agreement::agree_ephemeral(private, &peer, |shared| {
        derive(shared, member_public, public.as_ref(), member, holder)
    })
    .map_err(|_| FAILED)?
    .map_err(|_| FAILED)?;
    let mut buffer = Zeroizing::new(key.expose().as_bytes().to_vec());
    sealing
        .seal_in_place_append_tag(nonce(), aead::Aad::from(INFO), &mut *buffer)
        .map_err(|_| FAILED)?;
    Ok(Sealed {
        public_key: STANDARD.encode(public.as_ref()),
        sealed: STANDARD.encode(&*buffer),
    })
}

/// A member's one-time key pair for one join request.
struct Opener {
    private: agreement::EphemeralPrivateKey,
    public: Vec<u8>,
}

impl Opener {
    fn new() -> Result<Self> {
        let rng = SystemRandom::new();
        let private = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &rng)
            .map_err(|_| "sharing_handoff_crypto_failed")?;
        let public = private
            .compute_public_key()
            .map_err(|_| "sharing_handoff_crypto_failed")?
            .as_ref()
            .to_vec();
        Ok(Self { private, public })
    }

    fn open(self, reply: &Sealed, member: &str, holder: &str) -> Result<Secret> {
        const INVALID: &str = "sharing_network_invalid_response";
        let holder_public = STANDARD.decode(&reply.public_key).map_err(|_| INVALID)?;
        if holder_public.len() != 32 || reply.sealed.len() > 2048 {
            return Err(INVALID);
        }
        let mut buffer = Zeroizing::new(STANDARD.decode(&reply.sealed).map_err(|_| INVALID)?);
        let peer = agreement::UnparsedPublicKey::new(&agreement::X25519, &holder_public);
        let public = self.public;
        let opening = agreement::agree_ephemeral(self.private, &peer, |shared| {
            derive(shared, &public, &holder_public, member, holder)
        })
        .map_err(|_| INVALID)?
        .map_err(|_| INVALID)?;
        let plain = opening
            .open_in_place(nonce(), aead::Aad::from(INFO), &mut buffer)
            .map_err(|_| INVALID)?;
        let text = std::str::from_utf8(plain).map_err(|_| INVALID)?;
        crate::sharing_network::auth_key(text)
    }
}

// ---- Member side ----

/// Ask the holder (whichever committed member answers) to act for this node.
/// Returns the holder's node ID and its signed reply body. With no holder in
/// the cluster this is `sharing_network_authorization_required`, so callers
/// fall back exactly as a node without a key always has.
async fn ask_holder(state: &AppState, request: &Request) -> Result<(String, Vec<u8>)> {
    let peers = match state.cluster.directory().peers(Purpose::Operations).await {
        Ok(peers) => peers.all().to_vec(),
        Err(_) => return Err(UNAUTHORIZED),
    };
    let body = serde_json::to_vec(request).map_err(|_| "sharing_handoff_invalid_request")?;
    let deadline = deadline_after(TIMEOUT);
    let transport = state.cluster.calls();
    let mut failure = UNAUTHORIZED;
    for peer in peers {
        let (true, Some(base)) = (peer.reachable, peer.http_base.as_deref()) else {
            continue;
        };
        // The transport enforces the shared deadline across all peers.
        let answer = transport
            .request(
                &peer.node_id,
                base,
                reqwest::Method::POST,
                PATH,
                body.clone(),
                deadline,
                MAX_RESPONSE_BYTES,
                PeerAuthMode::ExactRequestAndMemberResponse,
            )
            .await;
        match answer {
            Ok(response) if response.status.is_success() => {
                return Ok((peer.node_id, response.body))
            }
            // Not the holder, or a node from before the hand-off existed.
            Ok(response) if response.status == reqwest::StatusCode::NOT_FOUND => {}
            Ok(response) => failure = reply_code(&response.body),
            Err(_) => {}
        }
    }
    Err(failure)
}

/// The holder's failure code, limited to the codes it can send.
fn reply_code(body: &[u8]) -> &'static str {
    let code = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v["code"].as_str().map(str::to_owned));
    const KNOWN: &[&str] = &[
        "sharing_handoff_invalid_request",
        "sharing_handoff_rate_limited",
        "sharing_handoff_device_mismatch",
        "sharing_handoff_crypto_failed",
        "sharing_network_authorization_required",
        "sharing_network_rate_limited",
        "sharing_network_unavailable",
        "sharing_network_outcome_unknown",
        "sharing_network_invalid_response",
        "sharing_network_storage_unavailable",
        "sharing_authority_unavailable",
    ];
    KNOWN
        .iter()
        .find(|known| Some(**known) == code.as_deref())
        .copied()
        .unwrap_or("sharing_handoff_failed")
}

/// A single-use join key for this node: minted here when this node holds the
/// API key, otherwise minted by the holder and sealed to this node.
pub(crate) async fn join_key(state: &AppState) -> Result<Secret> {
    match crate::sharing_network::mint_join_key(state).await {
        Err(UNAUTHORIZED) => {}
        other => return other,
    }
    let opener = Opener::new()?;
    let request = Request {
        op: Op::Join,
        public_key: Some(STANDARD.encode(&opener.public)),
        device: None,
    };
    let (holder, body) = ask_holder(state, &request).await?;
    let reply: Sealed =
        serde_json::from_slice(&body).map_err(|_| "sharing_network_invalid_response")?;
    opener.open(&reply, &state.node_id, &holder)
}

/// Disable key expiry for this node's own device, here or through the holder.
pub(crate) async fn keep_device(state: &AppState, device: &str) -> Result<()> {
    match crate::sharing_network::disable_key_expiry(state, device).await {
        Err(UNAUTHORIZED) => {}
        other => return other,
    }
    let request = Request {
        op: Op::Keep,
        public_key: None,
        device: Some(device.to_owned()),
    };
    ask_holder(state, &request).await.map(|_| ())
}

/// Delete this node's own device from the tailnet, here or through the
/// holder. An already removed device counts as removed.
pub(crate) async fn remove_device(state: &AppState, device: &str) -> Result<()> {
    match crate::sharing_network::delete_device(state, device).await {
        Err(UNAUTHORIZED) => {}
        Err("sharing_network_not_found") => return Ok(()),
        other => return other,
    }
    let request = Request {
        op: Op::Remove,
        public_key: None,
        device: Some(device.to_owned()),
    };
    ask_holder(state, &request).await.map(|_| ())
}

// ---- Holder side ----

/// `POST /internal/cluster/sharing/node/key`: act for the requesting member's
/// own device. Every answer from the holder logic, refusals included, is
/// signed for that member; only a request that fails peer authentication, or a
/// reply that cannot be signed, gets a bare status the member ignores.
pub(crate) async fn receive(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(auth) = exact_auth_from_headers(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !state
        .cluster
        .authentication()
        .authorize_exact_request(&auth, "POST", PATH, &body)
        .await
        .unwrap_or(false)
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let (status, reply) = act(&state, &auth.node_id, &body).await;
    let Ok(bytes) = serde_json::to_vec(&reply) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let payload = signed_response_payload(status.as_u16(), &bytes);
    let Ok(signature) = state.cluster.authentication().sign_exact_response(
        &auth.node_id,
        &auth.nonce,
        PATH,
        &payload,
    ) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok(signature) = HeaderValue::from_str(&signature) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let mut response = (status, bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(RESPONSE_SIGNATURE_HEADER, signature);
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

fn refusal(status: StatusCode, code: &'static str) -> (StatusCode, Value) {
    (status, json!({ "code": code }))
}

fn failure_status(code: &str) -> StatusCode {
    match code {
        "sharing_network_rate_limited" => StatusCode::TOO_MANY_REQUESTS,
        _ => StatusCode::BAD_GATEWAY,
    }
}

async fn act(state: &AppState, member: &str, body: &[u8]) -> (StatusCode, Value) {
    let Ok(request) = serde_json::from_slice::<Request>(body) else {
        return refusal(StatusCode::BAD_REQUEST, "sharing_handoff_invalid_request");
    };
    if !request.valid() {
        return refusal(StatusCode::BAD_REQUEST, "sharing_handoff_invalid_request");
    }
    if !crate::sharing_network::holds_authorization(state).await {
        return refusal(StatusCode::NOT_FOUND, "sharing_handoff_not_holder");
    }
    if !admitted(request.op, member, Instant::now()) {
        return refusal(
            StatusCode::TOO_MANY_REQUESTS,
            "sharing_handoff_rate_limited",
        );
    }
    let hostname = crate::sharing_node::hostname(&state.server_name, member);
    match request.op {
        Op::Join => {
            // `valid` checked the key decodes to 32 bytes.
            let public = request
                .public_key
                .as_deref()
                .and_then(member_public_key)
                .unwrap_or_default();
            retire_recorded(state, member).await;
            let key = match crate::sharing_network::mint_join_key(state).await {
                Ok(key) => key,
                Err(code) => return refusal(failure_status(code), code),
            };
            match seal(&key, &public, member, &state.node_id) {
                Ok(sealed) => {
                    tracing::info!(
                        member,
                        "minted a Tailscale join key for a cluster member's own node"
                    );
                    (StatusCode::OK, json!(sealed))
                }
                Err(code) => refusal(StatusCode::INTERNAL_SERVER_ERROR, code),
            }
        }
        Op::Keep | Op::Remove => {
            let device = request.device.unwrap_or_default();
            let found = match crate::sharing_network::device_match(state, &device, &hostname).await
            {
                Ok(found) => found,
                Err(code) => return refusal(failure_status(code), code),
            };
            let result = match (request.op, found) {
                (_, DeviceMatch::Other) => {
                    tracing::warn!(
                        member,
                        "a cluster member asked about a device that is not its own; refused"
                    );
                    return refusal(StatusCode::CONFLICT, "sharing_handoff_device_mismatch");
                }
                (Op::Keep, DeviceMatch::Absent) => {
                    return refusal(StatusCode::CONFLICT, "sharing_handoff_device_mismatch")
                }
                (Op::Keep, DeviceMatch::Named) => {
                    crate::sharing_network::disable_key_expiry(state, &device).await
                }
                (_, DeviceMatch::Absent) => Ok(()),
                (_, DeviceMatch::Named) => {
                    match crate::sharing_network::delete_device(state, &device).await {
                        Err("sharing_network_not_found") => Ok(()),
                        other => other,
                    }
                }
            };
            if let Err(code) = result {
                return refusal(failure_status(code), code);
            }
            let _guard = record_lock().lock().await;
            let mut records = load(state);
            if request.op == Op::Keep {
                records.insert(
                    member.to_owned(),
                    Record {
                        device,
                        absent_since_ms: None,
                    },
                );
            } else {
                records.remove(member);
            }
            if save(state, &records).is_err() {
                tracing::warn!(
                    member,
                    "could not record a cluster member's Tailscale device"
                );
            }
            (StatusCode::OK, json!({}))
        }
    }
}

/// A member's one-time X25519 public key, only in its exact 32-byte form.
fn member_public_key(encoded: &str) -> Option<Vec<u8>> {
    if encoded.len() > 64 {
        return None;
    }
    STANDARD.decode(encoded).ok().filter(|key| key.len() == 32)
}

impl Request {
    /// The whole request is checked before the holder spends anything on it,
    /// so a malformed one never mints a key or uses the member's turn.
    fn valid(&self) -> bool {
        match self.op {
            Op::Join => {
                self.device.is_none()
                    && self
                        .public_key
                        .as_deref()
                        .and_then(member_public_key)
                        .is_some()
            }
            Op::Keep | Op::Remove => {
                self.public_key.is_none()
                    && self
                        .device
                        .as_deref()
                        .is_some_and(crate::sharing_network::good_id)
            }
        }
    }
}

/// A member asking to join has no working node: a reinstall or lost data
/// directory, or a node signed out. The device it had before, recorded when
/// its expiry was disabled, is deleted first, so the new node takes the plain
/// `cinema-<server>-<node>` name instead of a suffixed one the device check
/// would refuse. Only that recorded device ID is deleted.
async fn retire_recorded(state: &AppState, member: &str) {
    let device = {
        let _guard = record_lock().lock().await;
        load(state).get(member).map(|record| record.device.clone())
    };
    let Some(device) = device else {
        return;
    };
    match crate::sharing_network::delete_device(state, &device).await {
        Ok(()) | Err("sharing_network_not_found") => {
            forget(state, member, &device).await;
            tracing::info!(
                member,
                "deleted a cluster member's earlier Tailscale device before it joins again"
            );
        }
        Err(code) => {
            tracing::warn!(member, code, "could not delete a cluster member's earlier Tailscale device; its new device may take a suffixed name")
        }
    }
}

/// Drop a member's record if it still names `device`.
async fn forget(state: &AppState, member: &str, device: &str) {
    let _guard = record_lock().lock().await;
    let mut records = load(state);
    if records
        .get(member)
        .is_some_and(|record| record.device == device)
    {
        records.remove(member);
        if save(state, &records).is_err() {
            tracing::warn!(
                member,
                "could not record cluster members' Tailscale devices"
            );
        }
    }
}

fn records_path(state: &AppState) -> std::path::PathBuf {
    state
        .sharing
        .host_directory()
        .with_file_name("sharing-network")
        .join(RECORDS)
}

fn load(state: &AppState) -> Records {
    crate::sharing_host::read_json(&records_path(state))
        .ok()
        .and_then(|value| serde_json::from_value(value["members"].clone()).ok())
        .unwrap_or_default()
}

fn save(state: &AppState, records: &Records) -> std::io::Result<()> {
    let path = records_path(state);
    if let Some(parent) = path.parent() {
        crate::sharing_host::private_directory(parent)?;
    }
    crate::sharing_host::write_json(&path, &json!({ "members": records }))
}

/// Mark which recorded members are missing from the roster and return the
/// devices of those missing for at least the grace period.
fn departed(
    records: &mut Records,
    members: &BTreeSet<String>,
    now_ms: u64,
) -> Vec<(String, String)> {
    let mut gone = Vec::new();
    for (node, record) in records.iter_mut() {
        if members.contains(node) {
            record.absent_since_ms = None;
            continue;
        }
        let since = *record.absent_since_ms.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) >= DEPARTED_GRACE_MS {
            gone.push((node.clone(), record.device.clone()));
        }
    }
    gone
}

/// On the holder: delete the devices of members that have left the cluster.
/// Runs with the share cleanup loop; does nothing without records, never acts
/// on a roster it could not read, and never on an empty one: a holder outside
/// any cluster (standalone, removed, or recovering) cannot tell who left. The
/// record lock is not held across Tailscale calls, so members' requests are
/// never kept waiting behind a pass.
pub(crate) async fn prune_departed(state: &AppState) {
    let gone = {
        let _guard = record_lock().lock().await;
        let mut records = load(state);
        if records.is_empty() {
            return;
        }
        let Ok(peers) = state.cluster.directory().peers(Purpose::Operations).await else {
            return;
        };
        if peers.all().is_empty() {
            return;
        }
        let members: BTreeSet<String> = peers
            .all()
            .iter()
            .map(|peer| peer.node_id.clone())
            .chain(std::iter::once(state.node_id.clone()))
            .collect();
        let before = records.clone();
        let gone = departed(&mut records, &members, now_ms());
        if records != before && save(state, &records).is_err() {
            tracing::warn!("could not record cluster members' Tailscale devices");
        }
        gone
    };
    for (node, device) in gone {
        match crate::sharing_network::delete_device(state, &device).await {
            Ok(()) | Err("sharing_network_not_found") => {
                forget(state, &node, &device).await;
                tracing::info!(
                    node,
                    "deleted the Tailscale device of a node that left the cluster"
                );
            }
            // No key any more: nothing here can act; the records wait for it.
            Err(UNAUTHORIZED) if !crate::sharing_network::holds_authorization(state).await => break,
            Err(code) => {
                tracing::warn!(node, code, "could not delete the Tailscale device of a node that left the cluster; retrying")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "tskey-auth-kExample-0123456789abcdef";

    fn exchange(member: &str, holder: &str, open_as: (&str, &str)) -> Result<Secret> {
        let opener = Opener::new()?;
        let sealed = seal(&Secret::from_cleartext(KEY), &opener.public, member, holder)?;
        opener.open(&sealed, open_as.0, open_as.1)
    }

    #[test]
    fn a_join_key_opens_only_for_the_member_and_holder_it_was_sealed_between() {
        let opened = exchange("node-b", "node-a", ("node-b", "node-a")).expect("opens");
        assert_eq!(opened.expose(), KEY);
        assert!(exchange("node-b", "node-a", ("node-c", "node-a")).is_err());
        assert!(exchange("node-b", "node-a", ("node-b", "node-c")).is_err());
    }

    #[test]
    fn a_sealed_join_key_does_not_contain_the_key_and_refuses_tampering() {
        let opener = Opener::new().expect("opener");
        let mut sealed =
            seal(&Secret::from_cleartext(KEY), &opener.public, "b", "a").expect("seal");
        let raw = STANDARD.decode(&sealed.sealed).expect("base64");
        assert!(!raw.windows(KEY.len()).any(|w| w == KEY.as_bytes()));
        let mut flipped = raw.clone();
        flipped[0] ^= 1;
        sealed.sealed = STANDARD.encode(flipped);
        assert!(opener.open(&sealed, "b", "a").is_err());
    }

    #[test]
    fn a_sealed_reply_must_carry_a_real_auth_key() {
        let opener = Opener::new().expect("opener");
        let sealed = seal(
            &Secret::from_cleartext("tskey-api-not-a-join-key"),
            &opener.public,
            "b",
            "a",
        )
        .expect("seal");
        assert!(opener.open(&sealed, "b", "a").is_err());
        assert!(seal(&Secret::from_cleartext(KEY), &[0; 31], "b", "a").is_err());
    }

    #[test]
    fn requests_name_exactly_what_their_operation_needs() {
        let key = STANDARD.encode([7u8; 32]);
        let parse = |raw: String| {
            serde_json::from_str::<Request>(&raw)
                .ok()
                .filter(Request::valid)
        };
        assert!(parse(format!(r#"{{"op":"join","public_key":"{key}"}}"#)).is_some());
        assert!(parse(r#"{"op":"keep","device":"nABC"}"#.into()).is_some());
        assert!(parse(r#"{"op":"remove","device":"nABC"}"#.into()).is_some());
        assert!(parse(format!(
            r#"{{"op":"join","public_key":"{key}","device":"nABC"}}"#
        ))
        .is_none());
        assert!(parse(format!(
            r#"{{"op":"keep","public_key":"{key}","device":"nABC"}}"#
        ))
        .is_none());
        assert!(parse(r#"{"op":"keep"}"#.into()).is_none());
        assert!(parse(r#"{"op":"join"}"#.into()).is_none());
        assert!(parse(format!(
            r#"{{"op":"join","public_key":"{key}","token":"x"}}"#
        ))
        .is_none());
        assert!(parse(format!(r#"{{"op":"mint","public_key":"{key}"}}"#)).is_none());
        // Checked in full before anything is spent: a key of the wrong
        // length, or a device ID Tailscale could never issue, is refused.
        for short in [
            STANDARD.encode([7u8; 31]),
            STANDARD.encode([7u8; 48]),
            "AAAA".to_owned(),
        ] {
            assert!(parse(format!(r#"{{"op":"join","public_key":"{short}"}}"#)).is_none());
        }
        assert!(parse(r#"{"op":"keep","device":"../n"}"#.into()).is_none());
        assert!(parse(r#"{"op":"remove","device":""}"#.into()).is_none());
    }

    #[test]
    fn only_known_holder_codes_are_passed_on() {
        assert_eq!(
            reply_code(br#"{"code":"sharing_handoff_rate_limited"}"#),
            "sharing_handoff_rate_limited"
        );
        assert_eq!(
            reply_code(br#"{"code":"made_up"}"#),
            "sharing_handoff_failed"
        );
        assert_eq!(reply_code(b"not json"), "sharing_handoff_failed");
    }

    #[test]
    fn each_kind_of_request_is_admitted_at_most_once_per_member_per_interval() {
        let now = Instant::now();
        assert!(admitted(Op::Join, "rate-b", now));
        assert!(!admitted(Op::Join, "rate-b", now + Duration::from_secs(1)));
        assert!(admitted(Op::Keep, "rate-b", now + Duration::from_secs(1)));
        assert!(!admitted(Op::Keep, "rate-b", now + Duration::from_secs(2)));
        assert!(admitted(Op::Join, "rate-c", now));
        assert!(admitted(Op::Join, "rate-b", now + REQUEST_INTERVAL));
    }

    #[test]
    fn a_member_device_is_deleted_only_after_it_stays_out_of_the_roster() {
        let mut records = Records::new();
        records.insert(
            "b".into(),
            Record {
                device: "nB".into(),
                absent_since_ms: None,
            },
        );
        records.insert(
            "c".into(),
            Record {
                device: "nC".into(),
                absent_since_ms: None,
            },
        );
        let members: BTreeSet<String> = ["a".to_owned(), "b".to_owned()].into();
        assert!(departed(&mut records, &members, 1_000).is_empty());
        assert_eq!(records["c"].absent_since_ms, Some(1_000));
        assert_eq!(records["b"].absent_since_ms, None);
        assert!(departed(&mut records, &members, 1_000 + DEPARTED_GRACE_MS - 1).is_empty());
        assert_eq!(
            departed(&mut records, &members, 1_000 + DEPARTED_GRACE_MS),
            vec![("c".to_owned(), "nC".to_owned())]
        );
        // Back in the roster before the grace ends: the clock restarts.
        let all: BTreeSet<String> = ["a".to_owned(), "b".to_owned(), "c".to_owned()].into();
        assert!(departed(&mut records, &all, 1_000 + DEPARTED_GRACE_MS).is_empty());
        assert_eq!(records["c"].absent_since_ms, None);
    }
}
