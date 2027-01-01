//! The cluster hand-off for Cinema's own Tailscale node
//! (docs/features/SHARING-OWN-NODE.md, "Cluster").
//!
//! The saved Tailscale API key stays sealed on the one node that holds it and
//! is never sent anywhere. A member node without it asks the holder, over the
//! authenticated internal peer channel, to act for that member's own device:
//!
//! - `join`: mint a single-use join key and return it sealed to a one-time
//!   X25519 key the member sent, so the key stays confidential even when the
//!   peer link is cleartext. The holder signs the reply, so a member accepts
//!   it only from a committed member.
//! - `keep`: disable key expiry for the member's device.
//! - `remove`: delete the member's device.
//!
//! A member also asks the holder to act for the whole server, whose shares
//! only the holder's key can create and finish:
//!
//! - `issue`: create an invitation's device shares and return the combined
//!   invitation, sealed like a join key. The invitation the member sends
//!   carries a stand-in for its secret, which never crosses the link.
//! - `status`: the account status (`sharing_network::AccountStatus`).
//! - `discard`: forget one stranded share record.
//! - `accept`: accept another Cinema's device shares for the member's own
//!   Tailscale user (`sharing_network::accept`). The member seals the links to
//!   a one-time key it asks for first (`accept_key`): whoever reads a link
//!   could accept it instead.
//!
//! `node` is asked of every member, holder or not: its own Tailscale setup.
//!
//! For `keep` and `remove` the holder checks that the device is the
//! requesting member's (`cinema-<server>-<node>`), records which member owns
//! which device, and deletes the device of a node that has left the cluster.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use futures_util::{stream, StreamExt};
use plurx_core::cluster::membership_types::ActivityPeer;
use plurx_core::secrets::Secret;
use plurx_core::sharing::{
    validate_network_invite_url, ConnectionInvitation, Invitation, NetworkShare,
};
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
use crate::sharing_host::TailscaleIdentity;
use crate::sharing_network::accept::{Outcome, Recipient, ShareOutcome};
use crate::sharing_network::{AccountStatus, DeviceMatch, Result, HOLDER_UNREACHABLE};
use crate::state::AppState;

pub(crate) const PATH: &str = "/internal/cluster/sharing/node/key";
/// Room for the longest invitation; every request without one is under 1 KiB.
pub(crate) const MAX_REQUEST_BYTES: usize = 128 * 1024;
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
pub(crate) const DEPARTED_GRACE_MS: u64 = 10 * 60 * 1000;
/// A mutation the owner asked for from a member's page: short enough for two
/// invitations in a row, long enough to stop a member stuck in a loop.
const OWNER_INTERVAL: Duration = Duration::from_secs(2);
/// How long a member waits for the holder's status, or for every node's
/// report together, before it calls them unreachable.
const READ_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a member answers from the holder's last status, or from its last
/// failure to answer. Every open page on a member shares one request.
const STATUS_AGE: Duration = Duration::from_secs(10);
const NODE_CONCURRENCY: usize = 8;
/// How long a member has to use a one-time key it asked for.
const SHARE_KEY_AGE: Duration = Duration::from_secs(60);
/// Unused one-time keys kept per member: enough for several open pages.
const SHARE_KEYS: usize = 4;
/// Which Tailscale device is each node's own, by node ID: cluster state that
/// only the current holder changes, so the next holder can act on it too.
const DEVICE_PREFIX: &str = plurx_core::sharing::NETWORK_DEVICE_PREFIX;
/// Where releases before the replicated records kept them, on the holder.
const LEGACY_DEVICES: &str = "member-devices.json";
const AUTHORITY: &str = "sharing_authority_unavailable";
const STORAGE: &str = "sharing_network_storage_unavailable";
const UNAUTHORIZED: &str = "sharing_network_authorization_required";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Op {
    Join,
    Keep,
    Remove,
    Issue,
    Reshare,
    Status,
    Discard,
    AcceptKey,
    Accept,
    Node,
}

impl Op {
    /// The least time between two requests of this kind from one member.
    /// `status` and `node` make no Tailscale call and are bounded by the
    /// asking member's own cache and its page's polling.
    fn interval(self) -> Option<Duration> {
        match self {
            Op::Join | Op::Keep | Op::Remove => Some(REQUEST_INTERVAL),
            Op::Issue | Op::Reshare | Op::Discard | Op::Accept => Some(OWNER_INTERVAL),
            // No Tailscale call, and only a member's own last keys are kept.
            Op::AcceptKey => None,
            Op::Status | Op::Node => None,
        }
    }

    fn max_response_bytes(self) -> usize {
        match self {
            Op::Join | Op::Keep | Op::Remove | Op::Discard | Op::AcceptKey => 4 * 1024,
            Op::Node => 16 * 1024,
            // One entry for each server of the other Cinema.
            Op::Issue | Op::Reshare | Op::Accept => MAX_REQUEST_BYTES,
            Op::Status => 512 * 1024,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    op: Op,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<String>,
    /// The encoded invitation to create shares for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    invitation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    invitation_id: Option<uuid::Uuid>,
    /// The device-share links to accept, sealed to the holder's one-time key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shares: Option<Sealed>,
    /// The asking member's own Tailscale device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recipient: Option<Recipient>,
}

impl Request {
    fn new(op: Op) -> Self {
        Self {
            op,
            public_key: None,
            device: None,
            invitation: None,
            invitation_id: None,
            shares: None,
            recipient: None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sealed {
    public_key: String,
    sealed: String,
}

/// The holder's one-time key for one `accept`.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareKey {
    public_key: String,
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
    let Some(interval) = op.interval() else {
        return true;
    };
    static LAST: OnceLock<Mutex<HashMap<(Op, String), Instant>>> = OnceLock::new();
    let mut last = LAST
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    last.retain(|_, at| now.duration_since(*at) < REQUEST_INTERVAL);
    let key = (op, member.to_owned());
    if last
        .get(&key)
        .is_some_and(|at| now.duration_since(*at) < interval)
    {
        return false;
    }
    last.insert(key, now);
    true
}

fn now_ms() -> u64 {
    u64::try_from(clock_ms()).unwrap_or(0)
}

// ---- Sealing a reply to the member's one-time key ----

/// One kind of sealed reply. Its label separates it from every other kind.
struct Envelope {
    info: &'static [u8],
    /// The longest sealed text a member accepts, in base64.
    max: usize,
}
const JOIN_KEY: Envelope = Envelope {
    info: b"plurx sharing own-node join key v1",
    max: 2048,
};
const RESHARE: Envelope = Envelope {
    info: b"plurx sharing member device links v1",
    max: 24 * 1024,
};
const INVITATION: Envelope = Envelope {
    info: b"plurx sharing member invitation v1",
    max: 24 * 1024,
};
const SHARES: Envelope = Envelope {
    info: b"plurx sharing member device shares v1",
    max: 8 * 1024,
};

fn derive(
    envelope: &Envelope,
    shared: &[u8],
    member_public: &[u8],
    holder_public: &[u8],
    member: &str,
    holder: &str,
) -> std::result::Result<aead::LessSafeKey, ring::error::Unspecified> {
    let salt_bytes = [member_public, holder_public].concat();
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt_bytes);
    let info = [envelope.info, member.as_bytes(), b"\0", holder.as_bytes()];
    let prk = salt.extract(shared);
    let okm = prk.expand(&info, &aead::CHACHA20_POLY1305)?;
    Ok(aead::LessSafeKey::new(aead::UnboundKey::from(okm)))
}

/// Both X25519 keys are fresh for every exchange, so each derived key seals
/// exactly one message and a fixed nonce is never reused under one key.
fn nonce() -> aead::Nonce {
    aead::Nonce::assume_unique_for_key([0; aead::NONCE_LEN])
}

fn seal(
    envelope: &Envelope,
    text: &Secret,
    member_public: &[u8],
    member: &str,
    holder: &str,
) -> Result<Sealed> {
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
        derive(
            envelope,
            shared,
            member_public,
            public.as_ref(),
            member,
            holder,
        )
    })
    .map_err(|_| FAILED)?
    .map_err(|_| FAILED)?;
    let mut buffer = Zeroizing::new(text.expose().as_bytes().to_vec());
    sealing
        .seal_in_place_append_tag(nonce(), aead::Aad::from(envelope.info), &mut *buffer)
        .map_err(|_| FAILED)?;
    Ok(Sealed {
        public_key: STANDARD.encode(public.as_ref()),
        sealed: STANDARD.encode(&*buffer),
    })
}

/// A member's one-time key pair for one sealed reply.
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

    fn open(
        self,
        envelope: &Envelope,
        reply: &Sealed,
        member: &str,
        holder: &str,
    ) -> Result<Secret> {
        const INVALID: &str = "sharing_network_invalid_response";
        let holder_public = STANDARD.decode(&reply.public_key).map_err(|_| INVALID)?;
        if holder_public.len() != 32 || reply.sealed.len() > envelope.max {
            return Err(INVALID);
        }
        let mut buffer = Zeroizing::new(STANDARD.decode(&reply.sealed).map_err(|_| INVALID)?);
        let peer = agreement::UnparsedPublicKey::new(&agreement::X25519, &holder_public);
        let public = self.public;
        let opening = agreement::agree_ephemeral(self.private, &peer, |shared| {
            derive(envelope, shared, &public, &holder_public, member, holder)
        })
        .map_err(|_| INVALID)?
        .map_err(|_| INVALID)?;
        let plain = opening
            .open_in_place(nonce(), aead::Aad::from(envelope.info), &mut buffer)
            .map_err(|_| INVALID)?;
        let text = std::str::from_utf8(plain).map_err(|_| INVALID)?;
        Ok(Secret::from_cleartext(text))
    }
}

// ---- Member side ----

/// Ask the holder to act for this node, and return its node ID and signed
/// reply body. The designated node is the only one asked; before one is
/// designated, whichever member answers. With no holder in the cluster this
/// is `sharing_network_authorization_required`, so callers fall back exactly
/// as a node without a key always has.
async fn ask_holder(state: &AppState, request: &Request) -> Result<(String, Vec<u8>)> {
    let holder = crate::sharing_network::designated(state).await?;
    ask(state, holder.as_deref(), request, TIMEOUT, UNAUTHORIZED).await
}

/// Every committed member's node ID, this node's included; `None` when that
/// is not known. An empty roster says nothing about who left (a standalone or
/// removed node has one), unless Raft lists this node alone: the others left.
pub(crate) async fn roster(state: &AppState) -> Option<BTreeSet<String>> {
    let peers = members(state).await?;
    if peers.is_empty() && !alone(state).await {
        return None;
    }
    let peers = peers.into_iter().map(|peer| peer.node_id);
    Some(
        peers
            .chain(std::iter::once(state.node_id.clone()))
            .collect(),
    )
}

/// Whether this node is the last one of its cluster.
async fn alone(state: &AppState) -> bool {
    #[cfg(test)]
    if state.sharing.network_fixture.lock().expect("fixture").alone {
        return true;
    }
    matches!(state.cluster.directory().is_sole_member().await, Ok(true))
}

/// The other committed members, reachable or not.
async fn members(state: &AppState) -> Option<Vec<ActivityPeer>> {
    #[cfg(test)]
    {
        let fixture = state.sharing.network_fixture.lock().expect("fixture");
        if !fixture.members.is_empty() {
            return Some(
                fixture
                    .members
                    .iter()
                    .map(|member| ActivityPeer {
                        node_id: member.node_id.clone(),
                        raft_id: 0,
                        http_base: Some("fixture".into()),
                        reachable: true,
                    })
                    .collect(),
            );
        }
    }
    let peers = state.cluster.directory().peers(Purpose::Operations).await;
    peers.ok().map(|peers| peers.all().to_vec())
}

/// One request to one member: its signed status and body, or `None` when it
/// did not answer before `deadline`.
async fn call(
    state: &AppState,
    peer: &ActivityPeer,
    op: Op,
    body: Vec<u8>,
    deadline: tokio::time::Instant,
) -> Option<(StatusCode, Vec<u8>)> {
    let (true, Some(base)) = (peer.reachable, peer.http_base.as_deref()) else {
        return None;
    };
    #[cfg(test)]
    {
        let member = state
            .sharing
            .network_fixture
            .lock()
            .expect("fixture")
            .members
            .iter()
            .find(|member| member.node_id == peer.node_id)
            .cloned();
        if let Some(member) = member {
            let (status, reply) = act(&member, &state.node_id, &body).await;
            let answer = state
                .sharing
                .network_fixture
                .lock()
                .expect("fixture")
                .member_reply;
            let (status, reply) = match answer {
                Some(answer) => {
                    let name = json!(op);
                    answer(name.as_str().unwrap_or_default(), (status, reply))?
                }
                None => (status, reply),
            };
            return Some((status, serde_json::to_vec(&reply).expect("reply")));
        }
    }
    // The transport enforces the deadline.
    let response = state
        .cluster
        .calls()
        .request(
            &peer.node_id,
            base,
            reqwest::Method::POST,
            PATH,
            body,
            deadline,
            op.max_response_bytes(),
            PeerAuthMode::ExactRequestAndMemberResponse,
        )
        .await
        .ok()?;
    Some((response.status, response.body))
}

/// Ask `only`, or every member in turn until one answers. `unanswered` is the
/// failure when none of them did.
async fn ask(
    state: &AppState,
    only: Option<&str>,
    request: &Request,
    timeout: Duration,
    unanswered: &'static str,
) -> Result<(String, Vec<u8>)> {
    let peers = members(state).await.ok_or(unanswered)?;
    let body = serde_json::to_vec(request).map_err(|_| "sharing_handoff_invalid_request")?;
    // One deadline shared by all peers.
    let deadline = deadline_after(timeout);
    let mut failure = unanswered;
    for peer in peers {
        if only.is_some_and(|only| only != peer.node_id) {
            continue;
        }
        match call(state, &peer, request.op, body.clone(), deadline).await {
            Some((status, reply)) if status.is_success() => return Ok((peer.node_id, reply)),
            None => {}
            // Not the holder, or a node from before the hand-off existed.
            Some((StatusCode::NOT_FOUND, _)) => failure = UNAUTHORIZED,
            Some((_, reply)) => failure = reply_code(&reply),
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
        "sharing_network_capacity",
        "sharing_network_device_mismatch",
        "sharing_network_not_found",
        "sharing_network_not_stranded",
        "sharing_invalid_request",
        "sharing_not_found",
        "sharing_endpoints_unavailable",
        "sharing_generation_conflict",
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
        public_key: Some(STANDARD.encode(&opener.public)),
        ..Request::new(Op::Join)
    };
    let (holder, body) = ask_holder(state, &request).await?;
    let reply: Sealed =
        serde_json::from_slice(&body).map_err(|_| "sharing_network_invalid_response")?;
    let key = opener.open(&JOIN_KEY, &reply, &state.node_id, &holder)?;
    crate::sharing_network::auth_key(key.expose())
}

/// Disable key expiry for this node's own device, here or through the holder.
pub(crate) async fn keep_device(state: &AppState, device: &str) -> Result<()> {
    match crate::sharing_network::disable_key_expiry(state, device).await {
        Err(UNAUTHORIZED) => {}
        other => return other,
    }
    let request = Request {
        device: Some(device.to_owned()),
        ..Request::new(Op::Keep)
    };
    ask_holder(state, &request).await.map(|_| ())
}

/// Delete this node's own device from the tailnet, here or through the
/// holder. An already removed device counts as removed.
pub(crate) async fn remove_device(state: &AppState, device: &str) -> Result<()> {
    match crate::sharing_network::delete_device(state, device).await {
        Err(UNAUTHORIZED) => {}
        Ok(()) | Err("sharing_network_not_found") => {
            forget(state, &state.node_id, device).await;
            return Ok(());
        }
        other => return other,
    }
    let request = Request {
        device: Some(device.to_owned()),
        ..Request::new(Op::Remove)
    };
    ask_holder(state, &request).await.map(|_| ())
}

/// `invite` as the holder sees it: everything its shares need, with a
/// stand-in secret, so the real one never crosses a link that may be
/// cleartext.
fn stand_in(invite: &Invitation) -> Result<Invitation> {
    Ok(Invitation {
        identity: invite.identity.clone(),
        name: invite.name.clone(),
        endpoints: invite.endpoints.clone(),
        id: invite.id,
        secret: plurx_core::sharing::new_secret().map_err(|_| "sharing_handoff_crypto_failed")?,
        expires_at_ms: invite.expires_at_ms,
    })
}

/// The holder's combined invitation with the member's own in place of the
/// stand-in.
fn combine(invite: &Invitation, reply: &Secret) -> Result<Secret> {
    const INVALID: &str = "sharing_network_invalid_response";
    let combined = ConnectionInvitation::parse(reply).map_err(|_| INVALID)?;
    let inner = Invitation::parse(&combined.invitation).map_err(|_| INVALID)?;
    if inner.id != invite.id || combined.network.is_empty() {
        return Err(INVALID);
    }
    ConnectionInvitation {
        invitation: invite.encode().map_err(|_| "sharing_invalid_request")?,
        network: combined.network,
    }
    .encode()
    .map_err(|_| INVALID)
}

/// Have `holder` create the invitation's device shares.
pub(crate) async fn issue(state: &AppState, holder: &str, invite: &Invitation) -> Result<Secret> {
    let opener = Opener::new()?;
    let request = Request {
        public_key: Some(STANDARD.encode(&opener.public)),
        invitation: Some(
            stand_in(invite)?
                .encode()
                .map_err(|_| "sharing_invalid_request")?
                .expose()
                .to_owned(),
        ),
        ..Request::new(Op::Issue)
    };
    let reply = ask(state, Some(holder), &request, TIMEOUT, HOLDER_UNREACHABLE).await;
    // A failed issue changes the holder's records too.
    forget_status(state).await;
    let (holder, body) = reply?;
    let reply: Sealed =
        serde_json::from_slice(&body).map_err(|_| "sharing_network_invalid_response")?;
    let combined = opener.open(&INVITATION, &reply, &state.node_id, &holder)?;
    combine(invite, &combined)
}

/// Have `holder` share the current devices with an existing recipient.
pub(crate) async fn reshare(
    state: &AppState,
    holder: &str,
    invitation: uuid::Uuid,
) -> Result<crate::sharing_network::Reshared> {
    let opener = Opener::new()?;
    let request = Request {
        public_key: Some(STANDARD.encode(&opener.public)),
        invitation_id: Some(invitation),
        ..Request::new(Op::Reshare)
    };
    let reply = ask(state, Some(holder), &request, TIMEOUT, HOLDER_UNREACHABLE).await;
    forget_status(state).await;
    let (holder, body) = reply?;
    let reply: Sealed =
        serde_json::from_slice(&body).map_err(|_| "sharing_network_invalid_response")?;
    let links = opener.open(&RESHARE, &reply, &state.node_id, &holder)?;
    let links: crate::sharing_network::Reshared =
        serde_json::from_str(links.expose()).map_err(|_| "sharing_network_invalid_response")?;
    for link in &links.shares {
        plurx_core::sharing::validate_network_invite_url(&link.invite_url)
            .map_err(|_| "sharing_network_invalid_response")?;
    }
    Ok(links)
}

/// Have `holder` forget one stranded record.
pub(crate) async fn discard(state: &AppState, holder: &str, invitation: uuid::Uuid) -> Result<()> {
    let request = Request {
        invitation_id: Some(invitation),
        ..Request::new(Op::Discard)
    };
    let result = ask(state, Some(holder), &request, TIMEOUT, HOLDER_UNREACHABLE)
        .await
        .map(|_| ());
    forget_status(state).await;
    result
}

/// The one-time keys this node, as holder, gave members to seal links to, by
/// member and public key, oldest first. Each is used once.
fn share_openers() -> &'static Mutex<Vec<(String, Opener, Instant)>> {
    static OPENERS: OnceLock<Mutex<Vec<(String, Opener, Instant)>>> = OnceLock::new();
    OPENERS.get_or_init(Default::default)
}

fn offer_share_key(member: &str) -> Result<ShareKey> {
    let opener = Opener::new()?;
    let public_key = STANDARD.encode(&opener.public);
    let mut openers = share_openers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    openers.retain(|(_, _, at)| at.elapsed() < SHARE_KEY_AGE);
    if openers.iter().filter(|(of, ..)| of == member).count() >= SHARE_KEYS {
        if let Some(oldest) = openers.iter().position(|(of, ..)| of == member) {
            openers.remove(oldest);
        }
    }
    openers.push((member.to_owned(), opener, Instant::now()));
    Ok(ShareKey { public_key })
}

/// The links a member sealed to `public`, each checked as strictly as in an
/// invitation.
fn open_shares(
    member: &str,
    holder: &str,
    public: &[u8],
    sealed: &Sealed,
) -> Result<Vec<NetworkShare>> {
    const INVALID: &str = "sharing_invalid_request";
    let opener = {
        let mut openers = share_openers()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        openers.retain(|(_, _, at)| at.elapsed() < SHARE_KEY_AGE);
        let offered = openers
            .iter()
            .position(|(of, opener, _)| of == member && opener.public == public);
        openers.remove(offered.ok_or(INVALID)?).1
    };
    let text = opener
        .open(&SHARES, sealed, member, holder)
        .map_err(|_| INVALID)?;
    let shares: Vec<NetworkShare> = serde_json::from_str(text.expose()).map_err(|_| INVALID)?;
    let names: BTreeSet<_> = shares.iter().map(|share| &share.ts_fqdn).collect();
    let bounded = !shares.is_empty() && names.len() == shares.len();
    let strict = |s: &NetworkShare| validate_network_invite_url(&s.invite_url).is_ok();
    if !bounded || !shares.iter().all(strict) {
        return Err(INVALID);
    }
    Ok(shares)
}

/// The holder's failure to accept shares, as every share's outcome.
fn accept_failure(code: &'static str) -> Outcome {
    match code {
        HOLDER_UNREACHABLE => Outcome::HolderUnreachable,
        UNAUTHORIZED => Outcome::NoKey,
        // These requests are well formed, so their holder predates them.
        "sharing_handoff_invalid_request" => Outcome::HolderOutdated,
        "sharing_handoff_rate_limited" => Outcome::RateLimited,
        _ => Outcome::Unavailable,
    }
}

/// Have `holder` accept an invitation's device shares for this member.
pub(crate) async fn accept(
    state: &AppState,
    holder: &str,
    invitation: uuid::Uuid,
    recipient: Recipient,
    shares: &[NetworkShare],
) -> std::result::Result<Vec<ShareOutcome>, Outcome> {
    let unusable = |_| Outcome::Unavailable;
    let offer = Request::new(Op::AcceptKey);
    let (_, body) = ask(
        state,
        Some(holder),
        &offer,
        READ_TIMEOUT,
        HOLDER_UNREACHABLE,
    )
    .await
    .map_err(accept_failure)?;
    let key: ShareKey = serde_json::from_slice(&body).map_err(|_| Outcome::Unavailable)?;
    let public = member_public_key(&key.public_key).ok_or(Outcome::Unavailable)?;
    let text = serde_json::to_string(shares).map_err(|_| Outcome::Unavailable)?;
    let text = Secret::from_cleartext(text);
    let request = Request {
        invitation_id: Some(invitation),
        public_key: Some(key.public_key),
        shares: Some(seal(&SHARES, &text, &public, &state.node_id, holder).map_err(unusable)?),
        recipient: Some(recipient),
        ..Request::new(Op::Accept)
    };
    let (_, body) = ask(state, Some(holder), &request, TIMEOUT, HOLDER_UNREACHABLE)
        .await
        .map_err(|code| match code {
            // It answered a moment ago, so it may have accepted them.
            HOLDER_UNREACHABLE => Outcome::Unknown,
            other => accept_failure(other),
        })?;
    let outcomes: Vec<ShareOutcome> =
        serde_json::from_slice(&body).map_err(|_| Outcome::Unknown)?;
    let asked = shares.iter().map(|share| &share.ts_fqdn);
    if !asked.eq(outcomes.iter().map(|share| &share.ts_fqdn)) {
        return Err(Outcome::Unknown);
    }
    Ok(outcomes)
}

/// What the holder last answered, or that it did not.
pub(crate) struct HolderStatus {
    holder: String,
    at: Instant,
    status: Option<AccountStatus>,
}

impl HolderStatus {
    fn current(&self, holder: &str, now: Instant) -> bool {
        self.holder == holder && now.duration_since(self.at) < STATUS_AGE
    }
}

/// The holder's account status, at most [`STATUS_AGE`] old; `None` when it
/// did not answer. Concurrent pages wait for one request.
pub(crate) async fn holder_status(state: &AppState, holder: &str) -> Option<AccountStatus> {
    let mut last = state.sharing.network_holder_status.lock().await;
    if let Some(known) = last
        .as_ref()
        .filter(|known| known.current(holder, Instant::now()))
    {
        return known.status.clone();
    }
    let status = ask_status(state, holder).await;
    *last = Some(HolderStatus {
        holder: holder.to_owned(),
        at: Instant::now(),
        status: status.clone(),
    });
    status
}

async fn ask_status(state: &AppState, holder: &str) -> Option<AccountStatus> {
    let request = Request::new(Op::Status);
    let (_, body) = ask(
        state,
        Some(holder),
        &request,
        READ_TIMEOUT,
        HOLDER_UNREACHABLE,
    )
    .await
    .ok()?;
    serde_json::from_slice(&body).ok()
}

/// What the holder's last check of its own key showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HolderKey {
    Accepted,
    /// Tailscale refused it.
    Refused,
    /// The holder did not answer, has not checked, or could not.
    Unknown,
}

pub(crate) async fn holder_key(state: &AppState, holder: &str) -> HolderKey {
    let Some(status) = ask_status(state, holder).await else {
        return HolderKey::Unknown;
    };
    match status.observation_error.as_deref() {
        Some(UNAUTHORIZED) => HolderKey::Refused,
        None if status.configured && status.observed_at_ms.is_some() => HolderKey::Accepted,
        _ => HolderKey::Unknown,
    }
}

/// The next status is asked for again: this node just changed what it says.
pub(crate) async fn forget_status(state: &AppState) {
    *state.sharing.network_holder_status.lock().await = None;
}

/// One node's own Tailscale setup, without anything secret: no sign-in link.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct NodeReport {
    node_id: String,
    name: String,
    holds_key: bool,
    setup_state: crate::sharing_host::SetupState,
    tailscale_online: Option<bool>,
    tailscale: Option<TailscaleIdentity>,
    message: String,
}

async fn report(state: &AppState) -> NodeReport {
    let setup = state.sharing.status().host_setup;
    NodeReport {
        node_id: state.node_id.clone(),
        name: state
            .node_hostname
            .clone()
            .unwrap_or_else(|| state.server_name.clone()),
        holds_key: crate::sharing_network::holds_authorization(state).await,
        setup_state: setup.state,
        tailscale_online: setup.tailscale_online,
        tailscale: setup.tailscale,
        message: setup.message,
    }
}

/// One `nodes` row; `None` for a node that did not answer for itself.
/// `hostname` is the machine name the cluster's roster has for it: every node
/// of a cluster can share one server name, which would tell none apart.
fn node_row(
    node_id: &str,
    is_self: bool,
    hostname: Option<&String>,
    report: Option<NodeReport>,
) -> Value {
    let tailscale = report
        .as_ref()
        .and_then(|r| r.tailscale.as_ref())
        .map(|t| {
            json!({"dns_name":t.dns_name,"ipv4":t.ipv4,"login_name":t.login_name,"tailnet":t.tailnet})
        });
    json!({
        "node_id": node_id,
        "name": hostname.or(report.as_ref().map(|r| &r.name)).map_or(node_id, String::as_str),
        "is_self": is_self,
        "reachable": report.is_some(),
        "holds_key": report.as_ref().map(|r| r.holds_key),
        "setup_state": report.as_ref().map(|r| r.setup_state),
        "tailscale_online": report.as_ref().and_then(|r| r.tailscale_online),
        "tailscale": tailscale,
        "message": report.as_ref().map(|r| r.message.as_str()),
    })
}

/// Every committed member's own report, this node first. A member that does
/// not answer in time is listed as unreachable, never guessed.
pub(crate) async fn nodes(state: &AppState) -> Value {
    // Without a roster there is no one to ask; this node still answers.
    let peers = members(state).await.unwrap_or_default();
    let body = serde_json::to_vec(&Request::new(Op::Node)).unwrap_or_default();
    let deadline = deadline_after(READ_TIMEOUT);
    let mut remote = stream::iter(peers.into_iter().map(|peer| {
        let body = body.clone();
        async move {
            let report = call(state, &peer, Op::Node, body, deadline)
                .await
                .filter(|(status, _)| status.is_success())
                .and_then(|(_, reply)| serde_json::from_slice::<NodeReport>(&reply).ok())
                .filter(|report| report.node_id == peer.node_id);
            (peer.node_id, report)
        }
    }))
    .buffer_unordered(NODE_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;
    remote.sort_by(|a, b| a.0.cmp(&b.0));
    let hostnames = state
        .cluster
        .node_names()
        .await
        .inspect_err(|error| tracing::warn!(?error, "roster machine names unavailable"))
        .unwrap_or_default();
    let mut rows = vec![node_row(
        &state.node_id,
        true,
        hostnames.get(&state.node_id),
        Some(report(state).await),
    )];
    rows.extend(
        remote
            .into_iter()
            .map(|(node, report)| node_row(&node, false, hostnames.get(&node), report)),
    );
    json!({ "nodes": rows })
}

// ---- Holder side ----

/// `POST /internal/cluster/sharing/node/key`: act for the requesting member. Every answer from the holder logic, refusals included, is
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
        // Never 404: that says this node is not the holder.
        "sharing_not_found"
        | "sharing_invalid_request"
        | "sharing_network_not_stranded"
        | "sharing_network_capacity"
        | "sharing_network_device_mismatch" => StatusCode::CONFLICT,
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
    match request.op {
        Op::Node => return (StatusCode::OK, json!(report(state).await)),
        // The designated node answers even when its key is unusable: that is
        // what the other nodes' pages must show.
        Op::Status if matches!(crate::sharing_network::is_designated(state).await, Ok(true)) => {
            return (
                StatusCode::OK,
                json!(crate::sharing_network::account_status(state).await),
            )
        }
        _ => {}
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
            match seal(&JOIN_KEY, &key, &public, member, &state.node_id) {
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
        Op::Issue => {
            let public = request
                .public_key
                .as_deref()
                .and_then(member_public_key)
                .unwrap_or_default();
            let invite = request
                .invitation
                .map(Secret::from_cleartext)
                .and_then(|blob| Invitation::parse(&blob).ok());
            let Some(invite) = invite else {
                return refusal(StatusCode::BAD_REQUEST, "sharing_handoff_invalid_request");
            };
            let invitation_id = invite.id;
            let combined = match crate::sharing_network::issue_for_member(state, invite).await {
                Ok(combined) => combined,
                Err(code) => {
                    tracing::warn!(member, %invitation_id, code, "a cluster member's invitation with Tailscale device shares could not be created");
                    return refusal(failure_status(code), code);
                }
            };
            match seal(&INVITATION, &combined, &public, member, &state.node_id) {
                Ok(sealed) => (StatusCode::OK, json!(sealed)),
                Err(code) => refusal(StatusCode::INTERNAL_SERVER_ERROR, code),
            }
        }
        Op::Reshare => {
            // Checked first: links made for a key that cannot be sealed to
            // would replace the recipient's and then be lost.
            let Some(public) = request.public_key.as_deref().and_then(member_public_key) else {
                return refusal(StatusCode::BAD_REQUEST, "sharing_handoff_invalid_request");
            };
            let invitation = request.invitation_id.unwrap_or_default();
            let links = match crate::sharing_network::reshare_here(state, invitation).await {
                Ok(links) => links,
                Err(code) => return refusal(failure_status(code), code),
            };
            let links = match serde_json::to_string(&links) {
                Ok(links) => Secret::from_cleartext(links),
                Err(_) => {
                    return refusal(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "sharing_handoff_crypto_failed",
                    )
                }
            };
            match seal(&RESHARE, &links, &public, member, &state.node_id) {
                Ok(sealed) => (StatusCode::OK, json!(sealed)),
                Err(code) => refusal(StatusCode::INTERNAL_SERVER_ERROR, code),
            }
        }
        Op::Discard => {
            let invitation = request.invitation_id.unwrap_or_default();
            match crate::sharing_network::discard_here(state, invitation).await {
                Ok(()) => (StatusCode::OK, json!({})),
                Err(code) => refusal(failure_status(code), code),
            }
        }
        Op::AcceptKey => match offer_share_key(member) {
            Ok(key) => (StatusCode::OK, json!(key)),
            Err(code) => refusal(StatusCode::INTERNAL_SERVER_ERROR, code),
        },
        Op::Accept => {
            let invitation = request.invitation_id.unwrap_or_default();
            let (Some(recipient), Some(sealed)) = (request.recipient, request.shares) else {
                return refusal(StatusCode::BAD_REQUEST, "sharing_handoff_invalid_request");
            };
            let public = request.public_key.as_deref().and_then(member_public_key);
            let public = public.unwrap_or_default();
            let shares = match open_shares(member, &state.node_id, &public, &sealed) {
                Ok(shares) => shares,
                Err(code) => return refusal(failure_status(code), code),
            };
            let outcomes =
                crate::sharing_network::accept::accept_here(state, invitation, &recipient, &shares)
                    .await;
            (StatusCode::OK, json!(outcomes))
        }
        // Answered above by any node, or by the designated one.
        Op::Status | Op::Node => refusal(StatusCode::NOT_FOUND, "sharing_handoff_not_holder"),
        Op::Keep | Op::Remove => {
            let device = request.device.unwrap_or_default();
            let found = match crate::sharing_network::device_match(state, &device, &hostname).await
            {
                Ok(found) => found,
                Err(code) => return refusal(failure_status(code), code),
            };
            // Recorded before its expiry is disabled: the member asks again
            // only while it has one, so a lost record would stay lost.
            if (request.op, found) == (Op::Keep, DeviceMatch::Named) {
                let _guard = record_lock().lock().await;
                let record = Record {
                    device: device.clone(),
                    absent_since_ms: None,
                };
                if let Err(code) = put(state, member, &record).await {
                    return refusal(failure_status(code), code);
                }
            }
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
            if request.op == Op::Remove {
                forget(state, member, &device).await;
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
        let key = self
            .public_key
            .as_deref()
            .map(|key| member_public_key(key).is_some());
        let device = self.device.as_deref().map(crate::sharing_network::good_id);
        let invitation = self.invitation.as_deref().map(|text| !text.is_empty());
        let named = (key, device, invitation, self.invitation_id.is_some());
        let accepts = (self.shares.is_some(), self.recipient.is_some());
        if accepts != (self.op == Op::Accept, self.op == Op::Accept) {
            return false;
        }
        match self.op {
            Op::Join => named == (Some(true), None, None, false),
            Op::Keep | Op::Remove => named == (None, Some(true), None, false),
            Op::Issue => named == (Some(true), None, Some(true), false),
            Op::Reshare => named == (Some(true), None, None, true),
            Op::Discard => named == (None, None, None, true),
            Op::Accept => named == (Some(true), None, None, true),
            Op::Status | Op::Node | Op::AcceptKey => named == (None, None, None, false),
        }
    }
}

/// A member asking to join has no working node: a reinstall or lost data
/// directory, or a node signed out. The device it had before, recorded when
/// its expiry was disabled, is deleted first, so the new node takes the plain
/// `cinema-<server>-<node>` name instead of a suffixed one the device check
/// would refuse. Only that recorded device ID is deleted.
async fn retire_recorded(state: &AppState, member: &str) {
    let device = match load(state).await {
        Ok(records) => records.get(member).map(|record| record.device.clone()),
        Err(code) => {
            tracing::warn!(member, code, "could not read a cluster member's earlier Tailscale device; its new device may take a suffixed name");
            return;
        }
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
    let dropped = async {
        if load(state)
            .await?
            .get(member)
            .is_some_and(|record| record.device == device)
        {
            state
                .store
                .delete_settings(&[&device_key(member)])
                .await
                .map_err(|_| AUTHORITY)?;
        }
        Ok::<_, &'static str>(())
    }
    .await;
    if let Err(code) = dropped {
        tracing::warn!(
            member,
            code,
            "could not drop a cluster member's Tailscale device record"
        );
    }
}

fn device_key(node: &str) -> String {
    format!("{DEVICE_PREFIX}{node}")
}

async fn load(state: &AppState) -> Result<Records> {
    state
        .store
        .settings_with_prefix(DEVICE_PREFIX)
        .await
        .map_err(|_| AUTHORITY)?
        .iter()
        .map(|(key, value)| {
            let record = serde_json::from_str(value).map_err(|_| STORAGE)?;
            Ok((key[DEVICE_PREFIX.len()..].to_owned(), record))
        })
        .collect()
}

async fn put(state: &AppState, node: &str, record: &Record) -> Result<()> {
    let value = serde_json::to_string(record).map_err(|_| STORAGE)?;
    state
        .store
        .put_setting(&device_key(node), &value)
        .await
        .map_err(|_| AUTHORITY)
}

async fn put_if_absent(state: &AppState, node: &str, record: &Record) -> Result<()> {
    let value = serde_json::to_string(record).map_err(|_| STORAGE)?;
    state
        .store
        .put_setting_if_absent(&device_key(node), &value)
        .await
        .map(|_| ())
        .map_err(|_| AUTHORITY)
}

/// The device of this node's own Tailscale node, when it runs one.
fn own_device(state: &AppState) -> Option<String> {
    let path = state.sharing.own_node_directory().join("device.json");
    let value = crate::sharing_host::read_json(&path).ok()?;
    value["device"]
        .as_str()
        .filter(|device| crate::sharing_network::good_id(device))
        .map(str::to_owned)
}

/// Record this node's own device as it stops being the holder. Until then it
/// acted for its own device itself, so nobody else knows which one it is.
pub(crate) async fn record_own_device(state: &AppState) -> Result<()> {
    let Some(device) = own_device(state) else {
        return Ok(());
    };
    let record = Record {
        device,
        absent_since_ms: None,
    };
    put(state, &state.node_id, &record).await
}

/// Move this node's record file into the replicated store. The file goes only
/// after the store holds every record, so an interrupted move repeats safely;
/// a record the store already has is newer and stays.
pub(crate) async fn hand_over_devices(state: &AppState) -> Result<()> {
    let path = state
        .sharing
        .host_directory()
        .with_file_name("sharing-network")
        .join(LEGACY_DEVICES);
    if !path.exists() {
        return Ok(());
    }
    let value = crate::sharing_host::read_json(&path).map_err(|_| STORAGE)?;
    let records: Records = serde_json::from_value(value["members"].clone()).map_err(|_| STORAGE)?;
    for (node, record) in &records {
        put_if_absent(state, node, record).await?;
    }
    std::fs::remove_file(&path).map_err(|_| STORAGE)?;
    tracing::info!(
        members = records.len(),
        "moved the cluster members' Tailscale device records into the replicated store"
    );
    Ok(())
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

/// Bring the records in line with the roster, and return the devices to
/// delete. The holder's own device is recorded too: it may leave after
/// another node has become the holder.
async fn mark_departed(state: &AppState) -> Result<Vec<(String, String)>> {
    let _guard = record_lock().lock().await;
    let before = load(state).await?;
    let mut records = before.clone();
    if let Some(device) = own_device(state) {
        records.entry(state.node_id.clone()).or_default().device = device;
    }
    let mut gone = Vec::new();
    if let Some(members) = roster(state).await {
        gone = departed(&mut records, &members, now_ms());
    }
    for (node, record) in &records {
        if before.get(node) != Some(record) {
            put(state, node, record).await?;
        }
    }
    Ok(gone)
}

/// On the holder: delete the devices of members that have left the cluster.
/// Runs with the share cleanup loop; never acts on a roster it could not
/// read, nor outside a cluster (standalone or removed), where nobody can tell
/// who left; the last node of a cluster can. A node without the key reads
/// nothing. The record lock is not held across Tailscale calls, so members'
/// requests are never kept waiting behind a pass.
pub(crate) async fn prune_departed(state: &AppState) {
    if !crate::sharing_network::clustered(state)
        || !crate::sharing_network::holds_authorization(state).await
        || !matches!(crate::sharing_network::is_designated(state).await, Ok(true))
    {
        return;
    }
    let gone = match mark_departed(state).await {
        Ok(gone) => gone,
        Err(code) => {
            tracing::warn!(
                code,
                "could not keep the cluster members' Tailscale device records"
            );
            Vec::new()
        }
    };
    let mut deleted = false;
    for (node, device) in gone {
        match crate::sharing_network::delete_device(state, &device).await {
            Ok(()) | Err("sharing_network_not_found") => {
                forget(state, &node, &device).await;
                deleted = true;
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
    if let Err(code) = unpublish_departed(state, deleted).await {
        tracing::warn!(
            code,
            "could not remove the published addresses of nodes that left the cluster; retrying"
        );
    }
}

/// The address each node publishes, by node ID; empty for a node that
/// publishes none. It tells whose an address is after that node has left, and
/// a node that keeps one reads an address list of any length.
const ADDRESS_PREFIX: &str = "sharing.endpoint.node.";

/// Record this node's own address. A pass that learned none leaves the earlier
/// one: the node may only be offline.
pub(crate) async fn record_address(state: &AppState, name: Option<&str>) {
    if !crate::sharing_network::clustered(state) {
        return;
    }
    let key = format!("{ADDRESS_PREFIX}{}", state.node_id);
    let result = match (state.store.get_setting(&key).await, name) {
        (Err(error), _) => Err(error),
        (Ok(None), _) => state.store.put_setting(&key, name.unwrap_or("")).await,
        (Ok(Some(known)), Some(name)) if known != name => state.store.put_setting(&key, name).await,
        _ => Ok(()),
    };
    if let Err(error) = result {
        tracing::warn!(
            ?error,
            "this server's sharing address could not be recorded; retrying"
        );
    }
}

/// Every address a member recorded or is retiring; `None` while a member has
/// recorded nothing, because it runs an earlier release.
async fn recorded_addresses(
    state: &AppState,
    members: &BTreeSet<String>,
) -> Result<Option<BTreeSet<String>>> {
    let rows = state.store.settings_with_prefix(ADDRESS_PREFIX).await;
    let rows: BTreeMap<_, _> = rows
        .map_err(|_| AUTHORITY)?
        .into_iter()
        .map(|(key, name)| (key[ADDRESS_PREFIX.len()..].to_owned(), name))
        .collect();
    if !members.iter().all(|member| rows.contains_key(member)) {
        return Ok(None);
    }
    let retiring = state
        .store
        .settings_with_prefix(crate::sharing_host::RETIRING_PREFIX)
        .await
        .map_err(|_| AUTHORITY)?;
    Ok(Some(
        rows.into_values().chain(retiring.into_values()).collect(),
    ))
}

/// Whether every other member runs a release that reads a long address list.
pub(crate) async fn every_member_records_its_address(state: &AppState) -> bool {
    if !crate::sharing_network::clustered(state) {
        return true;
    }
    let Some(mut members) = roster(state).await else {
        return false;
    };
    members.remove(&state.node_id);
    matches!(recorded_addresses(state, &members).await, Ok(Some(_)))
}

/// What this cluster can store of another Cinema's addresses: every member
/// dials with the same saved list, and one that runs an earlier release refuses
/// a longer one. The rest follow with the refresh after its update.
pub(crate) async fn storable_endpoints(
    state: &AppState,
    mut endpoints: Vec<plurx_core::sharing::Endpoint>,
) -> Vec<plurx_core::sharing::Endpoint> {
    let most = plurx_core::sharing::OLDER_CINEMA_ENDPOINTS;
    if endpoints.len() > most && !every_member_records_its_address(state).await {
        endpoints.truncate(most);
    }
    endpoints
}

/// On every member: take the recorded addresses of nodes that have been out of
/// the cluster for the grace period off the published list. This needs neither
/// a Tailscale key nor the device to be gone: a computer that no longer runs
/// this Cinema can stay in the tailnet.
pub(crate) async fn purge_departed_addresses(state: &AppState) {
    if !crate::sharing_network::clustered(state) {
        return;
    }
    if let Err(code) = purge_recorded(state).await {
        tracing::warn!(
            code,
            "could not remove the recorded addresses of nodes that left the cluster; retrying"
        );
    }
}

async fn purge_recorded(state: &AppState) -> Result<()> {
    let Some(members) = roster(state).await else {
        return Ok(());
    };
    let mut live = BTreeSet::new();
    let mut left: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for prefix in [ADDRESS_PREFIX, crate::sharing_host::RETIRING_PREFIX] {
        let rows = state.store.settings_with_prefix(prefix).await;
        for (key, name) in rows.map_err(|_| AUTHORITY)? {
            let node = key[prefix.len()..].to_owned();
            if members.contains(&node) {
                live.insert(name);
            } else {
                left.entry(node).or_default().push((key, name));
            }
        }
    }
    let now = now_ms();
    {
        let mut since = state.sharing.departed_since.lock().expect("departed nodes");
        since.retain(|node, _| left.contains_key(node));
        left.retain(|node, _| {
            let since = *since.entry(node.clone()).or_insert(now);
            now.saturating_sub(since) >= DEPARTED_GRACE_MS
        });
    }
    if left.is_empty() {
        return Ok(());
    }
    let published: Vec<String> = state
        .store
        .sharing_endpoint_manifest()
        .await
        .map_err(|_| AUTHORITY)?
        .map(|manifest| manifest.endpoints)
        .unwrap_or_default()
        .into_iter()
        .map(|endpoint| endpoint.ts_fqdn)
        .collect();
    let mut dead: Vec<String> = published
        .iter()
        .filter(|name| {
            // A server set up again keeps its computer's Tailscale name.
            !live.contains(*name) && left.values().flatten().any(|(_, known)| known == *name)
        })
        .cloned()
        .collect();
    // The list is never emptied; the last address goes after a member's own.
    let kept = (dead.len() == published.len())
        .then(|| dead.pop())
        .flatten();
    if !dead.is_empty() {
        crate::sharing_host::unpublish(state, &dead).await?;
        tracing::info!(addresses = ?dead, "removed the published addresses of nodes that left the cluster");
    }
    let done: Vec<&str> = left
        .values()
        .flatten()
        .filter(|(_, name)| Some(name) != kept.as_ref())
        .map(|(key, _)| key.as_str())
        .collect();
    // The store removes at most 32 at a time.
    for keys in done.chunks(32) {
        state
            .store
            .delete_settings(keys)
            .await
            .map_err(|_| AUTHORITY)?;
    }
    Ok(())
}

/// Take the addresses of nodes that left the cluster off the published list,
/// once Tailscale no longer has their devices. A new invitation shares every
/// published device, so one address without a device refuses them all. This also
/// covers addresses from before nodes recorded theirs. `deleted` says that this
/// pass just removed a device.
async fn unpublish_departed(state: &AppState, deleted: bool) -> Result<()> {
    let Some(members) = roster(state).await else {
        return Ok(());
    };
    let Some(manifest) = state
        .store
        .sharing_endpoint_manifest()
        .await
        .map_err(|_| AUTHORITY)?
    else {
        return Ok(());
    };
    let published = manifest.endpoints.len();
    // Once every member has said which address is its own, any other is
    // nobody's, whatever its name.
    let recorded = recorded_addresses(state, &members).await?;
    let strangers: Vec<String> = manifest
        .endpoints
        .into_iter()
        .map(|endpoint| endpoint.ts_fqdn)
        .filter(|name| {
            crate::sharing_node::names_a_non_member(name, &members)
                || recorded.as_ref().is_some_and(|known| !known.contains(name))
        })
        .collect();
    // The list is never emptied: a sole address waits for a member's own.
    if strangers.is_empty() || published == 1 {
        return Ok(());
    }
    // Devices that still exist are asked about again only now and then.
    let now = i64::try_from(now_ms()).unwrap_or(i64::MAX);
    let settled = state
        .sharing
        .departed_addresses
        .lock()
        .expect("departed addresses")
        .as_ref()
        .is_some_and(|(names, at)| {
            *names == strangers
                && now.saturating_sub(*at) < crate::sharing_network::ACCOUNT_RECHECK_MS
        });
    if settled && !deleted {
        return Ok(());
    }
    let mut dead = crate::sharing_network::without_device(state, &strangers).await?;
    let kept = strangers
        .into_iter()
        .filter(|name| !dead.contains(name))
        .collect();
    if dead.len() == published {
        // Make room for the members' addresses; the last one goes after them.
        dead.pop();
    }
    if !dead.is_empty() {
        crate::sharing_host::unpublish(state, &dead).await?;
        tracing::info!(addresses = ?dead, "removed the published addresses of nodes that left the cluster");
    }
    *state
        .sharing
        .departed_addresses
        .lock()
        .expect("departed addresses") = Some((kept, now));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "tskey-auth-kExample-0123456789abcdef";

    fn exchange(member: &str, holder: &str, open_as: (&str, &str)) -> Result<Secret> {
        let opener = Opener::new()?;
        let sealed = seal(
            &JOIN_KEY,
            &Secret::from_cleartext(KEY),
            &opener.public,
            member,
            holder,
        )?;
        opener.open(&JOIN_KEY, &sealed, open_as.0, open_as.1)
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
        let mut sealed = seal(
            &JOIN_KEY,
            &Secret::from_cleartext(KEY),
            &opener.public,
            "b",
            "a",
        )
        .expect("seal");
        let raw = STANDARD.decode(&sealed.sealed).expect("base64");
        assert!(!raw.windows(KEY.len()).any(|w| w == KEY.as_bytes()));
        let mut flipped = raw.clone();
        flipped[0] ^= 1;
        sealed.sealed = STANDARD.encode(flipped);
        assert!(opener.open(&JOIN_KEY, &sealed, "b", "a").is_err());
    }

    #[test]
    fn a_sealed_reply_must_carry_a_real_auth_key() {
        let opener = Opener::new().expect("opener");
        let sealed = seal(
            &JOIN_KEY,
            &Secret::from_cleartext("tskey-api-not-a-join-key"),
            &opener.public,
            "b",
            "a",
        )
        .expect("seal");
        let opened = opener.open(&JOIN_KEY, &sealed, "b", "a").expect("opens");
        assert!(crate::sharing_network::auth_key(opened.expose()).is_err());
        assert!(seal(&JOIN_KEY, &Secret::from_cleartext(KEY), &[0; 31], "b", "a").is_err());
    }

    #[test]
    fn a_sealed_invitation_opens_only_for_its_node_pair_and_never_as_a_join_key() {
        let invitation = Secret::from_cleartext("cinema-connect-v1:example");
        let sealed = |opener: &Opener| {
            seal(&INVITATION, &invitation, &opener.public, "node-b", "node-a").expect("seal")
        };
        let opener = Opener::new().expect("opener");
        let reply = sealed(&opener);
        assert_eq!(
            opener
                .open(&INVITATION, &reply, "node-b", "node-a")
                .expect("opens")
                .expose(),
            invitation.expose()
        );
        for (envelope, member, holder) in [
            (&INVITATION, "node-c", "node-a"),
            (&INVITATION, "node-b", "node-c"),
            (&JOIN_KEY, "node-b", "node-a"),
        ] {
            let opener = Opener::new().expect("opener");
            let reply = sealed(&opener);
            assert!(opener.open(envelope, &reply, member, holder).is_err());
        }
        let other = Opener::new().expect("opener");
        assert!(other.open(&INVITATION, &reply, "node-b", "node-a").is_err());
    }

    #[test]
    fn sealed_links_open_once_for_the_member_that_asked_and_stay_strict() {
        let links = |url: &str| {
            Secret::from_cleartext(format!(
                r#"[{{"ts_fqdn":"s.tail-x.ts.net","invite_url":"{url}"}}]"#
            ))
        };
        let sealed = |member: &str, url: &str| {
            let key = offer_share_key(member).expect("key").public_key;
            let public = member_public_key(&key).expect("public key");
            let reply = seal(&SHARES, &links(url), &public, member, "holder").expect("seal");
            (public, reply)
        };
        let open = |member: &str, (public, reply): &(Vec<u8>, Sealed)| {
            open_shares(member, "holder", public, reply).map(|shares| shares[0].invite_url.clone())
        };
        let good = "https://login.tailscale.com/admin/invite/code";
        let first = sealed("seal-b", good);
        // Another page of the same member asks before the first one is used.
        let second = sealed("seal-b", good);
        assert!(open("seal-c", &first).is_err());
        assert_eq!(open("seal-b", &first).as_deref(), Ok(good));
        assert_eq!(open("seal-b", &second).as_deref(), Ok(good));
        assert!(open("seal-b", &first).is_err(), "used");
        let elsewhere = sealed("seal-b", "https://example.com/admin/invite/code");
        assert!(open("seal-b", &elsewhere).is_err());
        let oldest = sealed("seal-b", good);
        for _ in 0..SHARE_KEYS {
            sealed("seal-b", good);
        }
        assert!(
            open("seal-b", &oldest).is_err(),
            "only the last keys are kept"
        );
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
        let id = "8ab154b2-8186-4e80-9a04-7eacb3425a18";
        let accept = |extra: &str| {
            parse(format!(
                r#"{{"op":"accept","invitation_id":"{id}","public_key":"{key}","shares":{{"public_key":"{key}","sealed":"x"}}{extra}}}"#
            ))
        };
        let recipient = r#","recipient":{"ts_fqdn":"b.tail-a.ts.net","ipv4":"100.64.1.9"}"#;
        assert!(accept(recipient).is_some());
        assert!(accept("").is_none());
        assert!(accept(&format!(r#"{recipient},"device":"nABC""#)).is_none());
        assert!(parse(format!(r#"{{"op":"status"{recipient}}}"#)).is_none());
        assert!(parse(r#"{"op":"accept_key"}"#.into()).is_some());
        assert!(parse(r#"{"op":"status"}"#.into()).is_some());
        assert!(parse(r#"{"op":"node"}"#.into()).is_some());
        assert!(parse(format!(r#"{{"op":"discard","invitation_id":"{id}"}}"#)).is_some());
        assert!(parse(format!(
            r#"{{"op":"issue","public_key":"{key}","invitation":"cinema-share-v1:x"}}"#
        ))
        .is_some());
        assert!(parse(r#"{"op":"status","device":"nABC"}"#.into()).is_none());
        assert!(parse(r#"{"op":"discard"}"#.into()).is_none());
        assert!(parse(r#"{"op":"issue","invitation":"cinema-share-v1:x"}"#.into()).is_none());
        assert!(parse(format!(r#"{{"op":"issue","public_key":"{key}"}}"#)).is_none());
    }

    #[test]
    fn a_node_is_listed_by_the_rosters_machine_name() {
        let host = "lab6".to_owned();
        let report = || NodeReport {
            node_id: "node-b".into(),
            name: "plurx".into(),
            holds_key: false,
            setup_state: crate::sharing_host::SetupState::Pending,
            tailscale_online: None,
            tailscale: None,
            message: String::new(),
        };
        let name = |host, report| node_row("node-b", false, host, report)["name"].clone();
        assert_eq!(name(Some(&host), Some(report())), "lab6");
        assert_eq!(name(Some(&host), None), "lab6", "it did not answer");
        assert_eq!(name(None, Some(report())), "plurx");
        assert_eq!(name(None, None), "node-b");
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
        assert!(admitted(Op::Issue, "rate-b", now));
        assert!(!admitted(Op::Issue, "rate-b", now + Duration::from_secs(1)));
        assert!(admitted(Op::Issue, "rate-b", now + OWNER_INTERVAL));
        assert!(admitted(Op::Status, "rate-b", now));
        assert!(admitted(Op::Status, "rate-b", now));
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

#[cfg(test)]
mod device_tests;
