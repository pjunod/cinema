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
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Path as AxPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use plurx_core::auth;
use plurx_core::store::{
    DeviceSignInDecision, DeviceSignInDecisionOutcome, DeviceSignInRedemption, DeviceSignInStatus,
    NewDeviceSignIn, DEVICE_SIGN_IN_TTL_SECS,
};
use serde::{Deserialize, Serialize};

use super::auth::{client_ip, ClientPeer};
use super::dto::UserDto;
use super::error::ApiError;
use super::extract::{AuthUser, RawToken};
use crate::state::AppState;

/// Where a new device starts a request; every other route is below it.
pub(super) const PATH: &str = "/api/v1/auth/device-sign-ins";
/// Seconds the new device waits between polls.
const POLL_INTERVAL_SECS: i64 = 2;
/// How long an ended request still answers `denied` or `expired` before its
/// row goes and the answer becomes 404.
const RETAIN_ENDED_SECS: i64 = 10 * 60;

static STARTED: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicU64 = AtomicU64::new(0);
static CLAIM_UNKNOWN: AtomicU64 = AtomicU64::new(0);
static CLAIM_BACKOFF: AtomicU64 = AtomicU64::new(0);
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

/// Whether `path` is one of this file's routes. They are admitted exactly
/// where `/auth/login` is: a node that can sign someone in with a password can
/// sign them in this way.
pub(super) fn is_route(path: &str) -> bool {
    let Some(rest) = path.strip_prefix(PATH) else {
        return false;
    };
    match rest.split('/').collect::<Vec<_>>().as_slice() {
        [""] => true,
        ["", "claim"] => true,
        ["", id, "poll" | "approve" | "deny"] => !id.is_empty(),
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
        && (trusted.iter().any(|network| network.contains(&direct))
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

fn request_unknown() -> ApiError {
    ApiError::NotFound("sign-in request")
}

#[derive(Deserialize)]
pub struct StartRequest {
    #[serde(default)]
    device: Option<String>,
}

#[derive(Serialize)]
pub struct StartResponse {
    id: String,
    code: String,
    secret: String,
    expires_in: i64,
    interval: i64,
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
    let internal = |error: plurx_core::error::AuthError| ApiError::Internal(error.to_string());
    let code = auth::generate_sign_in_code().map_err(internal)?;
    let secret = auth::generate_handoff_code().map_err(internal)?;
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    let created = state
        .store
        .create_device_sign_in(NewDeviceSignIn {
            id: id.clone(),
            secret_hash: auth::hash_token(&secret),
            code_hash: auth::hash_token(&code),
            device: request.device,
            address,
            address_proxied,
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
    // Counted before the lookup, so parallel guesses cannot outrun the limit;
    // anything but a wrong code gives the attempt back.
    let attempt = state
        .sign_in_code_throttle
        .begin(user.id)
        .map_err(|retry_after_seconds| {
            CLAIM_BACKOFF.fetch_add(1, Ordering::Relaxed);
            ApiError::TypedRetry {
                status: StatusCode::TOO_MANY_REQUESTS,
                code: "sign_in_code_backoff",
                message: "Too many wrong codes. Wait a few minutes and try again.".into(),
                retry_after_seconds,
            }
        })?;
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
    let (own_address, own_proxied) = caller_address(&headers, peer.0, &state.trusted_proxies);
    // An address that is only a proxy's proves nothing, and the approver's
    // warning is the defence against a forwarded code, so it stays on.
    let same_network = !claimed.address_proxied
        && !own_proxied
        && claimed
            .address
            .parse::<IpAddr>()
            .is_ok_and(|address| on_same_network(address, own_address));
    Ok(Json(ClaimResponse {
        id: claimed.id,
        device: claimed.device,
        address: claimed.address,
        same_network,
        expires_in: claimed.expires_at - now,
    }))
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
    fn only_this_files_routes_are_recognized() {
        for path in ["", "/claim", "/abc/poll", "/abc/approve", "/abc/deny"] {
            assert!(is_route(&format!("{PATH}{path}")), "{path}");
        }
        for path in ["x", "/", "/abc", "//poll", "/abc/poll/x", "/abc/other"] {
            assert!(!is_route(&format!("{PATH}{path}")), "{path}");
        }
    }
}
