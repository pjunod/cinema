//! Device sign-in — a new device shows a QR code and a short code, and a
//! person already signed in elsewhere approves it. The contract is
//! `docs/features/DEVICE-SIGN-IN.md`.
//!
//! The new device holds a secret nobody else sees; the code on its screen
//! only lets a signed-in person offer to sign it in as themselves. The login
//! token is made by the poll that reports the approval, in the transaction
//! that spends the request, and is an ordinary sign-in from then on.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{Path as AxPath, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::Json;
use plurx_core::auth;
use plurx_core::sharing::is_tailnet_address;
use plurx_core::store::{
    ClaimedDeviceSignIn, DeviceSignInDecision, DeviceSignInDecisionOutcome, DeviceSignInRedemption,
    DeviceSignInStatus, NewDeviceSignIn, DEVICE_SIGN_IN_TTL_SECS,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::auth::{client_ip, is_trusted_proxy, ClientPeer};
use super::dto::UserDto;
use super::error::ApiError;
use super::extract::{AuthUser, RawToken};
use crate::state::AppState;

/// Where a new device starts a request; every other route is below it.
pub(super) const PATH: &str = "/api/v1/auth/device-sign-ins";
/// Seconds the new device waits between polls.
const POLL_INTERVAL_SECS: i64 = 2;
/// Seconds a signed-in client waits between looks for nearby requests.
const NEARBY_POLL_SECS: i64 = 10;
/// Nearby requests offered to one caller at a time.
const NEARBY_MAX_LISTED: usize = 3;
/// How long an ended request still answers `denied` or `expired` before its
/// row goes and the answer becomes 404.
const RETAIN_ENDED_SECS: i64 = 10 * 60;

static STARTED: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicU64 = AtomicU64::new(0);
static CLAIM_UNKNOWN: AtomicU64 = AtomicU64::new(0);
static CLAIM_BACKOFF: AtomicU64 = AtomicU64::new(0);
static MATCH_WRONG: AtomicU64 = AtomicU64::new(0);
static DENIED: AtomicU64 = AtomicU64::new(0);
static SIGNED_IN: AtomicU64 = AtomicU64::new(0);

pub(crate) fn prometheus() -> String {
    let mut out = String::from(
        "# HELP plurx_device_sign_ins_total Sign-ins of a new device from a signed-in one, by step.\n\
         # TYPE plurx_device_sign_ins_total counter\n",
    );
    for (outcome, count) in [
        ("started", &STARTED),
        ("busy", &BUSY),
        ("code_unknown", &CLAIM_UNKNOWN),
        ("code_backoff", &CLAIM_BACKOFF),
        ("match_wrong", &MATCH_WRONG),
        ("denied", &DENIED),
        ("signed_in", &SIGNED_IN),
    ] {
        out.push_str(&format!(
            "plurx_device_sign_ins_total{{outcome=\"{outcome}\"}} {}\n",
            count.load(Ordering::Relaxed)
        ));
    }
    out
}

/// Whether this is one of this file's routes. They are admitted exactly
/// where `/auth/login` is: a node that can sign someone in with a password can
/// sign them in this way.
pub(super) fn is_route(method: &Method, path: &str) -> bool {
    let Some(rest) = path.strip_prefix(PATH) else {
        return false;
    };
    if method == Method::GET {
        return rest == "/nearby";
    }
    method == Method::POST
        && match rest.split('/').collect::<Vec<_>>().as_slice() {
            [""] | ["", "claim"] => true,
            ["", id, "poll" | "claim" | "approve" | "deny"] => !id.is_empty(),
            _ => false,
        }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Headers a reverse proxy leaves on a request it passes along.
const PROXY_HEADERS: [&str; 4] = ["x-forwarded-for", "forwarded", "x-real-ip", "via"];

/// The caller's address, and whether it is only a proxy's. It is the caller's
/// own when a trusted proxy named it, or when the peer is no known proxy and
/// the request carries no trace of one. A proxy that is not listed and adds no
/// header looks like any other caller and cannot be told apart here.
fn caller_address(
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    trusted: &[ipnet::IpNet],
) -> (IpAddr, bool) {
    let address = client_ip(headers, peer, trusted);
    let direct = peer.map_or(IpAddr::from([127, 0, 0, 1]), |peer| peer.ip());
    let proxied = address == direct
        && (is_trusted_proxy(trusted, direct)
            || PROXY_HEADERS.iter().any(|name| headers.contains_key(*name)));
    // A dual-stack listener reports IPv4 peers as `::ffff:a.b.c.d`.
    (address.to_canonical(), proxied)
}

/// Whether two callers' own addresses show they are near each other. Loopback
/// is this server's machine, so it is near nothing but itself: a proxy there
/// that adds no header must not make the internet look like the living room.
fn on_same_network(a: IpAddr, b: IpAddr) -> bool {
    a == b || (is_private(a) && is_private(b) && a.is_loopback() == b.is_loopback())
}

/// RFC 1918, link-local, unique-local and loopback addresses.
fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.is_unicast_link_local() || (v6.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

/// The caller's address when it connected here itself. `None` for anything a
/// proxy had a hand in, even one that named the caller: the nearby prompt acts
/// on the address alone, so nothing but the connection may supply it.
fn direct_address(
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    trusted: &[ipnet::IpNet],
) -> Option<IpAddr> {
    let peer = peer?.ip();
    let relayed = is_trusted_proxy(trusted, peer)
        || PROXY_HEADERS.iter().any(|name| headers.contains_key(*name));
    (!relayed).then(|| peer.to_canonical())
}

/// The home network an address is assumed to be in when none of this server's
/// own shows better: the /24 of an RFC 1918 address, the /64 of a unique-local
/// IPv6 one. Tailscale, loopback, carrier-grade NAT and public addresses have
/// none, and are never prompted. Nor have link-local ones: every link uses the
/// same prefix, and nothing here says which link an address is on.
fn home_network(address: IpAddr) -> Option<ipnet::IpNet> {
    let address = address.to_canonical();
    let prefix = match address {
        IpAddr::V4(v4) if v4.is_private() => 24,
        IpAddr::V6(v6) if v6.is_unique_local() && !is_tailnet_address(address) => 64,
        _ => return None,
    };
    ipnet::IpNet::new(address, prefix)
        .ok()
        .map(|network| network.trunc())
}

/// The home network one of this server's interfaces is on, as configured, or
/// `None` when it is a point-to-point link such as a VPN, its address is not
/// a home one, or the prefix is too wide to be one home: wider than /16 for
/// IPv4, /48 for IPv6.
fn interface_network(address: IpAddr, prefix: u8, point_to_point: bool) -> Option<ipnet::IpNet> {
    if point_to_point {
        return None;
    }
    home_network(address)?;
    let widest = if address.is_ipv4() { 16 } else { 48 };
    if prefix < widest {
        return None;
    }
    ipnet::IpNet::new(address, prefix)
        .ok()
        .map(|network| network.trunc())
}

/// Whether a signed-in caller at `b` may be offered the request a device at
/// `a` started. Both are [`direct_address`]es, and both must be in one of
/// `own`, the networks this server is on, or failing that in one
/// [`home_network`]: a server in a container sees only its bridge. Equal
/// addresses are one host, or everyone behind a relay that left no trace.
fn can_prompt(a: IpAddr, b: IpAddr, own: &[ipnet::IpNet]) -> bool {
    let (a, b) = (a.to_canonical(), b.to_canonical());
    let (Some(a_home), Some(b_home)) = (home_network(a), home_network(b)) else {
        return false;
    };
    a != b
        && (a_home == b_home
            || own
                .iter()
                .any(|network| network.contains(&a) && network.contains(&b)))
}

/// How long one look at the interfaces is used; they can change.
const INTERFACES_FRESH: Duration = Duration::from_secs(60);

/// The [`interface_network`]s of this server, at most a minute old. None when
/// they cannot be read, which leaves only the assumed home networks.
fn cached_interface_networks() -> Vec<ipnet::IpNet> {
    static CACHE: Mutex<Option<(Instant, Vec<ipnet::IpNet>)>> = Mutex::new(None);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((read_at, networks)) = cache.as_ref() {
        if read_at.elapsed() < INTERFACES_FRESH {
            return networks.clone();
        }
    }
    let networks = read_interface_networks().unwrap_or_else(|error| {
        tracing::warn!(%error, "network interfaces could not be read for the nearby sign-in prompt");
        Vec::new()
    });
    *cache = Some((Instant::now(), networks.clone()));
    networks
}

fn read_interface_networks() -> std::io::Result<Vec<ipnet::IpNet>> {
    let mut networks: Vec<_> = if_addrs::get_if_addrs()?
        .into_iter()
        .filter_map(|interface| {
            let prefix = match &interface.addr {
                if_addrs::IfAddr::V4(v4) => v4.prefixlen,
                if_addrs::IfAddr::V6(v6) => v6.prefixlen,
            };
            interface_network(interface.ip(), prefix, interface.is_p2p())
        })
        .collect();
    networks.sort_unstable();
    networks.dedup();
    Ok(networks)
}

#[cfg(not(test))]
use cached_interface_networks as own_networks;

// Router tests choose the server's networks; the machine they run on has its
// own, which must not decide them. Each test runs on its own thread.
#[cfg(test)]
thread_local! {
    pub(super) static TEST_NETWORKS: std::cell::RefCell<Vec<ipnet::IpNet>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn own_networks() -> Vec<ipnet::IpNet> {
    TEST_NETWORKS.with_borrow(Clone::clone)
}

/// The number the new device shows, and its two decoys. All three derive from
/// the stored code digest, which never leaves the server, so every node agrees
/// on them and nothing more is stored.
fn match_numbers(code_hash: &str) -> [u8; 3] {
    let digest = Sha256::new()
        .chain_update(b"plurx device sign-in match\0")
        .chain_update(code_hash)
        .finalize();
    let mut left: Vec<u8> = (10..=99).collect();
    std::array::from_fn(|index| {
        let draw = u16::from_be_bytes([digest[2 * index], digest[2 * index + 1]]);
        left.swap_remove(usize::from(draw) % left.len())
    })
}

fn request_unknown() -> ApiError {
    ApiError::NotFound("sign-in request")
}

#[derive(Deserialize)]
pub struct StartRequest {
    #[serde(default)]
    device: Option<String>,
    /// Offer the request to signed-in devices on the same home network.
    #[serde(default)]
    nearby: bool,
}

#[derive(Serialize)]
pub struct StartResponse {
    id: String,
    code: String,
    secret: String,
    expires_in: i64,
    interval: i64,
    /// The number to show for the nearby prompt, when there can be one.
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    match_number: Option<u8>,
}

/// POST /api/v1/auth/device-sign-ins — no bearer; the new device starts.
pub async fn start(
    State(state): State<AppState>,
    peer: ClientPeer,
    headers: HeaderMap,
    Json(request): Json<StartRequest>,
) -> Result<(StatusCode, Json<StartResponse>), ApiError> {
    super::auth::validate_device_label(request.device.as_deref())?;
    let (address, address_proxied) = caller_address(&headers, peer.0, &state.trusted_proxies);
    let nearby = request.nearby
        && direct_address(&headers, peer.0, &state.trusted_proxies)
            .and_then(home_network)
            .is_some();
    let internal = |error: plurx_core::error::AuthError| ApiError::Internal(error.to_string());
    let code = auth::generate_sign_in_code().map_err(internal)?;
    let secret = auth::generate_handoff_code().map_err(internal)?;
    let code_hash = auth::hash_token(&code);
    let [match_number, ..] = match_numbers(&code_hash);
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    let created = state
        .store
        .create_device_sign_in(NewDeviceSignIn {
            id: id.clone(),
            secret_hash: auth::hash_token(&secret),
            code_hash,
            device: request.device,
            address,
            address_proxied,
            nearby,
            created_at: now,
            expires_at: now + DEVICE_SIGN_IN_TTL_SECS,
        })
        .await?;
    if !created {
        BUSY.fetch_add(1, Ordering::Relaxed);
        return Err(ApiError::typed(
            StatusCode::TOO_MANY_REQUESTS,
            "sign_in_requests_busy",
            "Too many devices are waiting to be signed in. Try again in a few minutes, or sign in with a password.",
        ));
    }
    STARTED.fetch_add(1, Ordering::Relaxed);
    let (left, right) = code.split_at(auth::SIGN_IN_CODE_LEN / 2);
    Ok((
        StatusCode::CREATED,
        Json(StartResponse {
            id,
            code: format!("{left}-{right}"),
            secret,
            expires_in: DEVICE_SIGN_IN_TTL_SECS,
            interval: POLL_INTERVAL_SECS,
            match_number: nearby.then_some(match_number),
        }),
    ))
}

#[derive(Deserialize)]
pub struct PollRequest {
    secret: String,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PollResponse {
    Pending { expires_in: i64 },
    Scanned { expires_in: i64 },
    Approved { token: String, user: UserDto },
    Denied,
    Expired,
}

/// POST /api/v1/auth/device-sign-ins/{id}/poll — no bearer; the secret is the
/// credential. An unknown id and a wrong secret are the same 404.
pub async fn poll(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
    Json(request): Json<PollRequest>,
) -> Result<Json<PollResponse>, ApiError> {
    if !auth::is_handoff_code(&request.secret) {
        return Err(request_unknown());
    }
    let secret_hash = auth::hash_token(&request.secret);
    let now = now_unix();
    // Waiting is a read. Only an approved request reaches the transaction, so
    // a polling screen does not write to the cluster every two seconds.
    let progress = state
        .store
        .device_sign_in_progress(&id, &secret_hash, now)
        .await?
        .ok_or_else(request_unknown)?;
    let expires_in = progress.expires_at - now;
    Ok(Json(match progress.status {
        DeviceSignInStatus::Pending => PollResponse::Pending { expires_in },
        DeviceSignInStatus::Scanned => PollResponse::Scanned { expires_in },
        DeviceSignInStatus::Denied => PollResponse::Denied,
        DeviceSignInStatus::Expired => PollResponse::Expired,
        DeviceSignInStatus::Approved => redeem(&state, id, secret_hash, now).await?,
    }))
}

async fn redeem(
    state: &AppState,
    id: String,
    secret_hash: String,
    now: i64,
) -> Result<PollResponse, ApiError> {
    let token = auth::generate_token().map_err(|error| ApiError::Internal(error.to_string()))?;
    // Unlike a password sign-in, this publishes no admin proof to
    // `cache_only_admin_proofs`: that cache only remembers an authentication
    // the store already vouched for, and the token's first ordinary request
    // records one. A new random digest can have no stale entry to clear.
    let user = state
        .store
        .redeem_device_sign_in(&DeviceSignInRedemption {
            id,
            secret_hash,
            token_hash: auth::hash_token(&token),
            now,
        })
        .await?;
    // Another poll redeemed it, or the approving sign-in ended, in between.
    let Some(user) = user else {
        return Ok(PollResponse::Expired);
    };
    SIGNED_IN.fetch_add(1, Ordering::Relaxed);
    Ok(PollResponse::Approved {
        token,
        user: user.into(),
    })
}

#[derive(Deserialize)]
pub struct ClaimRequest {
    code: String,
}

#[derive(Serialize)]
pub struct ClaimResponse {
    id: String,
    device: Option<String>,
    address: String,
    same_network: bool,
    expires_in: i64,
}

/// Count one attempt to look a request up. It is counted before the lookup, so
/// parallel guesses cannot outrun the limit; the caller releases it when the
/// guess was not wrong.
fn begin_attempt(state: &AppState, user_id: i64) -> Result<tokio::time::Instant, ApiError> {
    state
        .sign_in_code_throttle
        .begin(user_id)
        .map_err(|retry_after_seconds| {
            CLAIM_BACKOFF.fetch_add(1, Ordering::Relaxed);
            ApiError::TypedRetry {
                status: StatusCode::TOO_MANY_REQUESTS,
                code: "sign_in_code_backoff",
                message: "Too many wrong codes. Wait a few minutes and try again.".into(),
                retry_after_seconds,
            }
        })
}

/// What the approver is shown, however it claimed the request.
fn claimed_response(
    claimed: ClaimedDeviceSignIn,
    (own_address, own_proxied): (IpAddr, bool),
    now: i64,
) -> Json<ClaimResponse> {
    // An address that is only a proxy's proves nothing, and the approver's
    // warning is the defence against a forwarded code, so it stays on.
    let same_network = !claimed.address_proxied
        && !own_proxied
        && claimed
            .address
            .parse::<IpAddr>()
            .is_ok_and(|address| on_same_network(address, own_address));
    Json(ClaimResponse {
        id: claimed.id,
        device: claimed.device,
        address: claimed.address,
        same_network,
        expires_in: claimed.expires_at - now,
    })
}

/// POST /api/v1/auth/device-sign-ins/claim — the approver looks the code up,
/// which binds the request to this sign-in.
pub async fn claim(
    AuthUser(user): AuthUser,
    RawToken(token): RawToken,
    State(state): State<AppState>,
    peer: ClientPeer,
    headers: HeaderMap,
    Json(request): Json<ClaimRequest>,
) -> Result<Json<ClaimResponse>, ApiError> {
    super::access_tokens::require_interactive(&token)?;
    let attempt = begin_attempt(&state, user.id)?;
    let now = now_unix();
    let claimed = match auth::normalize_sign_in_code(&request.code) {
        Some(code) => {
            state
                .store
                .claim_device_sign_in(
                    &auth::hash_token(&code),
                    user.id,
                    &auth::hash_token(&token),
                    now,
                )
                .await
        }
        None => Ok(None),
    };
    if !matches!(claimed, Ok(None)) {
        state.sign_in_code_throttle.release(user.id, attempt);
    }
    let Some(claimed) = claimed? else {
        CLAIM_UNKNOWN.fetch_add(1, Ordering::Relaxed);
        return Err(ApiError::typed(
            StatusCode::NOT_FOUND,
            "sign_in_code_unknown",
            "No device is waiting with that code. Check the code on its screen; it changes every few minutes.",
        ));
    };
    let own = caller_address(&headers, peer.0, &state.trusted_proxies);
    Ok(claimed_response(claimed, own, now))
}

#[derive(Serialize)]
pub struct NearbyRequest {
    id: String,
    device: Option<String>,
    expires_in: i64,
    choices: [u8; 3],
}

#[derive(Serialize)]
pub struct NearbyResponse {
    requests: Vec<NearbyRequest>,
    /// `None` when this caller's address can never be prompted.
    poll_after: Option<i64>,
}

/// GET /api/v1/auth/device-sign-ins/nearby — requests this signed-in client
/// may offer to approve without a scan. It never names an address.
pub async fn nearby(
    AuthUser(_): AuthUser,
    RawToken(token): RawToken,
    State(state): State<AppState>,
    peer: ClientPeer,
    headers: HeaderMap,
) -> Result<Json<NearbyResponse>, ApiError> {
    super::access_tokens::require_interactive(&token)?;
    let Some(own) = direct_address(&headers, peer.0, &state.trusted_proxies)
        .filter(|address| home_network(*address).is_some())
    else {
        return Ok(Json(NearbyResponse {
            requests: Vec::new(),
            poll_after: None,
        }));
    };
    let now = now_unix();
    let networks = own_networks();
    let requests = state
        .store
        .nearby_device_sign_ins(now)
        .await?
        .into_iter()
        .filter(|request| {
            request
                .address
                .parse()
                .is_ok_and(|address| can_prompt(address, own, &networks))
        })
        .take(NEARBY_MAX_LISTED)
        .map(|request| {
            let mut choices = match_numbers(&request.code_hash);
            choices.sort_unstable();
            NearbyRequest {
                id: request.id,
                device: request.device,
                expires_in: request.expires_at - now,
                choices,
            }
        })
        .collect();
    Ok(Json(NearbyResponse {
        requests,
        poll_after: Some(NEARBY_POLL_SECS),
    }))
}

#[derive(Deserialize)]
pub struct NearbyClaimRequest {
    number: i64,
}

/// POST /api/v1/auth/device-sign-ins/{id}/claim — the approver picked the
/// number it saw on the new device. One wrong pick ends the nearby prompt for
/// the request; its code keeps working.
pub async fn claim_nearby(
    AuthUser(user): AuthUser,
    RawToken(token): RawToken,
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
    peer: ClientPeer,
    headers: HeaderMap,
    Json(request): Json<NearbyClaimRequest>,
) -> Result<Json<ClaimResponse>, ApiError> {
    super::access_tokens::require_interactive(&token)?;
    let attempt = begin_attempt(&state, user.id)?;
    let now = now_unix();
    let own = direct_address(&headers, peer.0, &state.trusted_proxies);
    let picked = pick_nearby(&state, user.id, &token, &id, request.number, own, now).await;
    if !matches!(picked, Ok(NearbyPick::Wrong)) {
        state.sign_in_code_throttle.release(user.id, attempt);
    }
    match picked? {
        NearbyPick::Claimed(claimed) => {
            let own = caller_address(&headers, peer.0, &state.trusted_proxies);
            Ok(claimed_response(claimed, own, now))
        }
        NearbyPick::Wrong => {
            MATCH_WRONG.fetch_add(1, Ordering::Relaxed);
            // Only now, so that a failure to close still counts the guess.
            state.store.close_nearby_device_sign_in(&id, now).await?;
            Err(ApiError::typed(
                StatusCode::CONFLICT,
                "sign_in_match_wrong",
                "That is not the number on the new device. Scan its QR code or type its code instead.",
            ))
        }
        NearbyPick::Gone => Err(ApiError::typed(
            StatusCode::NOT_FOUND,
            "sign_in_request_gone",
            "This sign-in request is no longer available here.",
        )),
    }
}

enum NearbyPick {
    Claimed(ClaimedDeviceSignIn),
    Wrong,
    Gone,
}

async fn pick_nearby(
    state: &AppState,
    user_id: i64,
    token: &str,
    id: &str,
    number: i64,
    own: Option<IpAddr>,
    now: i64,
) -> Result<NearbyPick, ApiError> {
    let Some(own) = own else {
        return Ok(NearbyPick::Gone);
    };
    let networks = own_networks();
    let token_hash = auth::hash_token(token);
    let Some(request) = state
        .store
        .nearby_device_sign_in(id, &token_hash, now)
        .await?
        .filter(|request| {
            request
                .address
                .parse()
                .is_ok_and(|address| can_prompt(address, own, &networks))
        })
    else {
        return Ok(NearbyPick::Gone);
    };
    let [shown, ..] = match_numbers(&request.code_hash);
    if number != i64::from(shown) {
        return Ok(NearbyPick::Wrong);
    }
    let claimed = state
        .store
        .claim_nearby_device_sign_in(&request.code_hash, user_id, &token_hash, now)
        .await?;
    // Another sign-in took it, or a wrong pick closed it, in between.
    Ok(claimed.map_or(NearbyPick::Gone, NearbyPick::Claimed))
}

/// POST /api/v1/auth/device-sign-ins/{id}/approve
pub async fn approve(
    AuthUser(user): AuthUser,
    RawToken(token): RawToken,
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> Result<StatusCode, ApiError> {
    decide(&state, user.id, &token, &id, DeviceSignInDecision::Approve).await
}

/// POST /api/v1/auth/device-sign-ins/{id}/deny
pub async fn deny(
    AuthUser(user): AuthUser,
    RawToken(token): RawToken,
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> Result<StatusCode, ApiError> {
    let status = decide(&state, user.id, &token, &id, DeviceSignInDecision::Deny).await?;
    DENIED.fetch_add(1, Ordering::Relaxed);
    Ok(status)
}

async fn decide(
    state: &AppState,
    user_id: i64,
    token: &str,
    id: &str,
    decision: DeviceSignInDecision,
) -> Result<StatusCode, ApiError> {
    match state
        .store
        .decide_device_sign_in(id, user_id, &auth::hash_token(token), decision, now_unix())
        .await?
    {
        DeviceSignInDecisionOutcome::Recorded => Ok(StatusCode::NO_CONTENT),
        DeviceSignInDecisionOutcome::Gone => Err(ApiError::typed(
            StatusCode::GONE,
            "sign_in_request_gone",
            "This sign-in request has expired or was already answered.",
        )),
        DeviceSignInDecisionOutcome::Unknown => Err(request_unknown()),
    }
}

/// Part of the hourly handoff housekeeping.
pub(super) async fn prune(state: &AppState) {
    if let Err(error) = state
        .store
        .prune_device_sign_ins(now_unix().saturating_sub(RETAIN_ENDED_SECS))
        .await
    {
        tracing::warn!(%error, "device sign-in pruning failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_addresses_are_the_ones_that_never_cross_the_internet() {
        for private in [
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.40",
            "169.254.9.9",
            "127.0.0.1",
            "::1",
            "fe80::1",
            "fd12::1",
        ] {
            assert!(is_private(private.parse().expect(private)), "{private}");
        }
        for public in ["8.8.8.8", "172.32.0.1", "100.64.0.1", "2001:4860::1"] {
            assert!(!is_private(public.parse().expect(public)), "{public}");
        }
    }

    #[test]
    fn loopback_is_near_only_itself() {
        let near = |a: &str, b: &str| on_same_network(a.parse().expect(a), b.parse().expect(b));
        assert!(near("192.168.1.40", "10.0.0.7"));
        assert!(near("127.0.0.1", "::1"));
        assert!(near("203.0.113.9", "203.0.113.9"));
        assert!(!near("127.0.0.1", "192.168.1.40"));
        assert!(!near("fd12::1", "::1"));
        assert!(!near("192.168.1.40", "203.0.113.9"));
    }

    #[test]
    fn an_address_is_a_proxys_unless_a_trusted_proxy_named_the_caller() {
        let trusted = ["10.0.0.0/8".parse().expect("network")];
        let seen = |peer: &str, headers: &[(&'static str, &str)]| {
            let mut map = HeaderMap::new();
            for (name, value) in headers {
                map.append(*name, value.parse().expect("header"));
            }
            let (address, proxied) =
                caller_address(&map, Some(peer.parse().expect("peer")), &trusted);
            (address.to_string(), proxied)
        };
        let own = |address: &str| (address.to_owned(), false);
        let proxys = |address: &str| (address.to_owned(), true);
        assert_eq!(seen("192.168.1.40:1", &[]), own("192.168.1.40"));
        assert_eq!(seen("[::ffff:192.168.1.40]:1", &[]), own("192.168.1.40"));
        // A trusted proxy that names the caller, with the usual extras.
        let named = [
            ("x-forwarded-for", "192.168.1.40"),
            ("x-real-ip", "192.168.1.40"),
            ("via", "1.1 edge"),
        ];
        assert_eq!(seen("10.0.0.2:1", &named), own("192.168.1.40"));
        // A trusted proxy that names nobody.
        assert_eq!(seen("10.0.0.2:1", &[]), proxys("10.0.0.2"));
        // The same proxy on a dual-stack listener.
        assert_eq!(seen("[::ffff:10.0.0.2]:1", &named), own("192.168.1.40"));
        assert_eq!(seen("[::ffff:10.0.0.2]:1", &[]), proxys("10.0.0.2"));
        // Any trace of a proxy that is not trusted.
        for name in PROXY_HEADERS {
            assert_eq!(
                seen("172.17.0.1:1", &[(name, "192.168.1.40")]),
                proxys("172.17.0.1"),
                "{name}"
            );
        }
    }

    #[test]
    fn a_prompt_needs_two_hosts_on_one_home_network() {
        let prompts = |a: &str, b: &str| {
            let (a, b) = (a.parse().expect(a), b.parse().expect(b));
            assert_eq!(can_prompt(a, b, &[]), can_prompt(b, a, &[]), "{a} {b}");
            can_prompt(a, b, &[])
        };
        for (a, b) in [
            ("192.168.1.40", "192.168.1.7"),
            ("10.1.2.3", "10.1.2.200"),
            ("172.16.5.1", "172.16.5.2"),
            ("::ffff:192.168.1.40", "192.168.1.7"),
            ("fd12:3456:789a:1::40", "fd12:3456:789a:1::7"),
        ] {
            assert!(prompts(a, b), "{a} {b}");
        }
        for (a, b) in [
            // One host, however it is written.
            ("192.168.1.40", "192.168.1.40"),
            ("::ffff:192.168.1.40", "192.168.1.40"),
            ("fd12:3456:789a:1::40", "fd12:3456:789a:1::40"),
            // Another subnet.
            ("192.168.1.40", "192.168.2.40"),
            ("192.168.1.40", "10.1.2.3"),
            ("fd12:3456:789a:1::40", "fd12:3456:789a:2::40"),
            ("fd12::1", "fe80::1"),
            ("192.168.1.40", "fe80::1"),
            // Link-local on two different links would look the same.
            ("fe80::40", "fe80::7"),
            // Tailscale's range is unique-local and spans the internet.
            ("fd7a:115c:a1e0::1", "fd7a:115c:a1e0::2"),
            // Never a home network, even within one prefix.
            ("127.0.0.1", "127.0.0.2"),
            ("::1", "127.0.0.1"),
            ("100.64.0.1", "100.64.0.2"),
            ("169.254.9.1", "169.254.9.2"),
            ("203.0.113.9", "203.0.113.10"),
            ("172.32.0.1", "172.32.0.2"),
            ("2001:db8:1:2::1", "2001:db8:1:2::2"),
        ] {
            assert!(!prompts(a, b), "{a} {b}");
        }
    }

    #[test]
    fn this_servers_own_subnets_say_what_one_home_network_is() {
        // The interface as configured, through the same filter as a real one.
        let prompts = |interface: &str, a: &str, b: &str| {
            let interface: ipnet::IpNet = interface.parse().expect(interface);
            let own: Vec<_> = interface_network(interface.addr(), interface.prefix_len(), false)
                .into_iter()
                .collect();
            let (a, b) = (a.parse().expect(a), b.parse().expect(b));
            assert_eq!(can_prompt(a, b, &own), can_prompt(b, a, &own), "{a} {b}");
            can_prompt(a, b, &own)
        };
        for (interface, a, b) in [
            // A home /23 holds two /24s, however the pair is written.
            ("192.168.20.2/23", "192.168.20.10", "192.168.21.20"),
            ("192.168.20.2/23", "::ffff:192.168.20.10", "192.168.21.20"),
            ("10.1.0.2/16", "10.1.2.3", "10.1.200.3"),
            (
                "fd12:3456:789a::2/48",
                "fd12:3456:789a:1::40",
                "fd12:3456:789a:2::7",
            ),
            // In no subnet of this server, as from inside a container.
            ("172.17.0.2/16", "192.168.20.10", "192.168.20.20"),
            // Narrower than the assumed home network.
            ("192.168.20.2/25", "192.168.20.10", "192.168.20.200"),
            // Too wide to count, so back to the /24.
            ("10.0.0.2/8", "10.1.2.3", "10.1.2.4"),
        ] {
            assert!(prompts(interface, a, b), "{interface} {a} {b}");
        }
        for (interface, a, b) in [
            // One of the pair, or both, outside.
            ("192.168.20.2/23", "192.168.21.20", "192.168.22.20"),
            ("172.17.0.2/16", "192.168.20.10", "192.168.21.20"),
            ("192.168.20.2/23", "192.168.20.10", "192.168.20.10"),
            // Too wide to be one home.
            ("10.0.0.2/8", "10.1.2.3", "10.200.2.3"),
            ("172.16.0.2/12", "172.16.2.3", "172.17.2.3"),
            (
                "fd12:3456:789a::2/47",
                "fd12:3456:789a:1::40",
                "fd12:3456:789a:2::7",
            ),
            // Never a home network, whatever this server is on.
            ("203.0.113.2/24", "203.0.113.9", "203.0.113.10"),
            ("100.64.0.2/16", "100.64.0.9", "100.64.0.10"),
            ("127.0.0.1/16", "127.0.0.2", "127.0.0.3"),
            ("169.254.0.2/16", "169.254.9.1", "169.254.9.2"),
            ("2001:db8:1:2::2/64", "2001:db8:1:2::9", "2001:db8:1:2::a"),
            ("fe80::2/64", "fe80::9", "fe80::a"),
            (
                "fd7a:115c:a1e0::3/48",
                "fd7a:115c:a1e0::1",
                "fd7a:115c:a1e0::2",
            ),
        ] {
            assert!(!prompts(interface, a, b), "{interface} {a} {b}");
        }
        for interface in [
            "203.0.113.2/24",
            "100.64.0.2/16",
            "2001:db8:1:2::2/64",
            "fe80::2/64",
            "fd7a:115c:a1e0::3/48",
        ] {
            let interface: ipnet::IpNet = interface.parse().expect(interface);
            assert_eq!(
                interface_network(interface.addr(), interface.prefix_len(), false),
                None
            );
        }
        // A VPN's own link is not the home, whatever its addresses.
        let address = "192.168.20.2".parse().expect("address");
        assert!(interface_network(address, 23, false).is_some());
        assert_eq!(interface_network(address, 23, true), None);
    }

    #[test]
    fn reading_the_interfaces_yields_only_home_networks() {
        let networks = read_interface_networks().expect("interfaces");
        for network in &networks {
            assert_eq!(
                interface_network(network.addr(), network.prefix_len(), false),
                Some(*network)
            );
        }
        assert_eq!(cached_interface_networks(), networks);
    }

    #[test]
    fn only_a_connection_of_its_own_gives_a_direct_address() {
        let trusted = ["10.0.0.0/8".parse().expect("network")];
        let direct = |peer: &str, header: Option<&'static str>| {
            let mut map = HeaderMap::new();
            if let Some(header) = header {
                map.append(header, "192.168.1.40".parse().expect("header"));
            }
            direct_address(&map, Some(peer.parse().expect("peer")), &trusted)
                .map(|address| address.to_string())
        };
        assert_eq!(
            direct("192.168.1.40:1", None).as_deref(),
            Some("192.168.1.40")
        );
        assert_eq!(
            direct("[::ffff:192.168.1.40]:1", None).as_deref(),
            Some("192.168.1.40")
        );
        assert_eq!(direct("10.0.0.2:1", None), None);
        assert_eq!(direct("[::ffff:10.0.0.2]:1", None), None);
        for name in PROXY_HEADERS {
            assert_eq!(direct("192.168.1.2:1", Some(name)), None, "{name}");
            assert_eq!(direct("10.0.0.2:1", Some(name)), None, "{name}");
        }
        assert_eq!(direct_address(&HeaderMap::new(), None, &trusted), None);
    }

    #[test]
    fn match_numbers_are_stable_two_digit_and_distinct() {
        let mut seen = std::collections::HashSet::new();
        for index in 0..5000 {
            let digest = auth::hash_token(&format!("code-{index}"));
            let numbers = match_numbers(&digest);
            assert_eq!(numbers, match_numbers(&digest));
            let [shown, first, second] = numbers;
            assert!(shown != first && shown != second && first != second);
            assert!(numbers.iter().all(|n| (10..=99).contains(n)), "{numbers:?}");
            seen.insert(shown);
        }
        assert_eq!(seen.len(), 90, "every number is used");
        // Nodes of different versions must agree, so the derivation is fixed.
        assert_eq!(match_numbers(&auth::hash_token("K7QM2XRD")), [54, 68, 39]);
    }

    #[test]
    fn only_this_files_routes_are_recognized() {
        let get = |path: &str| is_route(&Method::GET, &format!("{PATH}{path}"));
        let post = |path: &str| is_route(&Method::POST, &format!("{PATH}{path}"));
        for path in [
            "",
            "/claim",
            "/abc/poll",
            "/abc/claim",
            "/abc/approve",
            "/abc/deny",
        ] {
            assert!(post(path) && !get(path), "{path}");
        }
        assert!(get("/nearby") && !post("/nearby"));
        assert!(!is_route(&Method::DELETE, &format!("{PATH}/nearby")));
        for path in ["x", "/", "/abc", "//poll", "/abc/poll/x", "/abc/other"] {
            assert!(!post(path) && !get(path), "{path}");
        }
    }
}
