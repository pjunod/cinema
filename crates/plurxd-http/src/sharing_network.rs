//! External connectivity belongs to the Cinema invitation lifecycle.
//! Only user-owned API authorization reaches the fixed Tailscale control API.
//!
//! The saved API key never leaves the node that holds it. In a cluster the
//! replicated setting [`HOLDER`] names the one node whose saved key is the
//! cluster's; the other nodes ask it through `sharing_handoff`. What each
//! invitation shared on Tailscale is a replicated record under
//! [`JOB_PREFIX`], which only the holder changes, so whichever node holds the
//! key next can finish it. A server outside a cluster is its own holder.
use crate::{clock::clock_ms, sharing_host, state::AppState};
use plurx_core::{
    secrets::{SealedSecret, Secret, SharingSecretPurpose},
    sharing::{ConnectionInvitation, Endpoint, Invitation, NetworkShare},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Mutex,
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) type Result<T> = std::result::Result<T, &'static str>;
const API: &str = "https://api.tailscale.com/api/v2/";
const AUTH_ID: Uuid = Uuid::from_u128(0x8ab154b2_8186_4e80_9a04_7eacb3425a18);
const LIMIT: usize = 2 * 1024 * 1024;
/// The node ID of the one cluster node whose saved API key is the cluster's.
const HOLDER: &str = "sharing.network.holder";
/// One record per invitation with Tailscale shares, by invitation ID.
const JOB_PREFIX: &str = "sharing.network.job.";
/// The Cinema invitation a Tailscale device invite belongs to, by invite ID.
const INVITE_PREFIX: &str = "sharing.network.invite.";
const MAX_JOBS: usize = 128;
const UNAUTHORIZED: &str = "sharing_network_authorization_required";
const AUTHORITY: &str = "sharing_authority_unavailable";
const STORAGE: &str = "sharing_network_storage_unavailable";

fn directory(state: &AppState) -> Result<PathBuf> {
    let p = state
        .sharing
        .host_directory()
        .with_file_name("sharing-network");
    sharing_host::private_directory(&p).map_err(|_| "sharing_network_storage_unavailable")?;
    Ok(p)
}
pub(crate) fn good_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}
fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        // Unit tests answer for the control API on a loopback listener.
        .https_only(!cfg!(test))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| "sharing_network_unavailable")
}
/// What the control API last refused, for the log line that names the cause.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refused {
    code: &'static str,
    /// Absent when no response arrived.
    status: Option<u16>,
    /// The method and path with every ID replaced.
    route: String,
}
/// A failed pass over the share records, with the provider refusal behind it.
#[derive(Debug)]
pub(crate) struct Failed {
    code: &'static str,
    refused: Option<Refused>,
}
impl From<&'static str> for Failed {
    fn from(code: &'static str) -> Self {
        Self {
            code,
            refused: None,
        }
    }
}
/// One user-owned API key and the control API it is used with.
struct Account {
    token: Secret,
    api: String,
    refused: Mutex<Option<Refused>>,
}
impl Account {
    fn new(state: &AppState, token: Secret) -> Self {
        #[cfg(test)]
        let api = state
            .sharing
            .network_fixture
            .lock()
            .expect("network fixture")
            .api
            .clone()
            .unwrap_or_else(|| API.to_owned());
        #[cfg(not(test))]
        let api = {
            let _ = state;
            API.to_owned()
        };
        Self {
            token,
            api,
            refused: Mutex::new(None),
        }
    }
    /// The refusal behind `code`, when the control API gave it.
    fn failed(&self, code: &'static str) -> Failed {
        let refused = self.refused.lock().expect("refusal").clone();
        Failed {
            code,
            refused: refused.filter(|refused| refused.code == code),
        }
    }
}
/// The path with its IDs replaced, for logs.
fn route_template(path: &str) -> String {
    let mut segments: Vec<&str> = path.split('/').collect();
    if matches!(segments[0], "device" | "device-invites") && segments.len() > 1 {
        segments[1] = "{id}";
    }
    segments.join("/")
}
async fn request(
    account: &Account,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    let route = format!("{method} {}", route_template(path));
    exchange(account, method, path, body)
        .await
        .map_err(|(code, status)| {
            *account.refused.lock().expect("refusal") = Some(Refused {
                code,
                status,
                route,
            });
            code
        })
}
async fn exchange(
    account: &Account,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> std::result::Result<Value, (&'static str, Option<u16>)> {
    let mut req = client()
        .map_err(|code| (code, None))?
        .request(method, format!("{}{path}", account.api))
        .bearer_auth(account.token.expose());
    if let Some(body) = body {
        req = req.json(&body);
    }
    let mut reply = req
        .send()
        .await
        .map_err(|_| ("sharing_network_outcome_unknown", None))?;
    let status = Some(reply.status().as_u16());
    if !reply.status().is_success() {
        return Err((
            match reply.status().as_u16() {
                401 | 403 => UNAUTHORIZED,
                429 => "sharing_network_rate_limited",
                404 => "sharing_network_not_found",
                _ => "sharing_network_unavailable",
            },
            status,
        ));
    }
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    while let Some(chunk) = reply
        .chunk()
        .await
        .map_err(|_| ("sharing_network_outcome_unknown", status))?
    {
        if bytes.len().saturating_add(chunk.len()) > LIMIT {
            return Err(("sharing_network_invalid_response", status));
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|_| ("sharing_network_invalid_response", status))
}
fn authorization_path(state: &AppState) -> Result<PathBuf> {
    Ok(directory(state)?.join("authorization.json"))
}
pub(crate) fn clustered(state: &AppState) -> bool {
    #[cfg(test)]
    if let Some(clustered) = state
        .sharing
        .network_fixture
        .lock()
        .expect("network fixture")
        .clustered
    {
        return clustered;
    }
    state.cluster.role().is_clustered()
}
/// The node whose saved API key acts for this server: the designated cluster
/// node, or this node itself outside a cluster. `None` while no cluster node
/// has been designated.
pub(crate) async fn designated(state: &AppState) -> Result<Option<String>> {
    if !clustered(state) {
        return Ok(Some(state.node_id.clone()));
    }
    state.store.get_setting(HOLDER).await.map_err(|_| AUTHORITY)
}
pub(crate) async fn is_designated(state: &AppState) -> Result<bool> {
    Ok(designated(state).await?.as_deref() == Some(state.node_id.as_str()))
}
/// This node's saved key, while it may act: a node that another node has
/// replaced as holder has none, even before its saved key is discarded. A
/// node with no saved key never reads the store here.
async fn account(state: &AppState) -> Result<Account> {
    let token = token(state).await?;
    match designated(state).await? {
        Some(holder) if holder != state.node_id => Err(UNAUTHORIZED),
        _ => Ok(Account::new(state, token)),
    }
}
async fn token(state: &AppState) -> Result<Secret> {
    let raw = sharing_host::read_json(&authorization_path(state)?).map_err(|_| UNAUTHORIZED)?;
    let sealed = SealedSecret::from_persisted(
        raw.get("sealed")
            .and_then(Value::as_str)
            .ok_or("sharing_network_authorization_required")?
            .to_owned(),
    )
    .map_err(|_| "sharing_network_authorization_required")?;
    let identity = state
        .store
        .sharing_identity(clock_ms())
        .await
        .map_err(|_| "sharing_authority_unavailable")?;
    state
        .sharing
        .key
        .open_sharing(
            SharingSecretPurpose::NetworkAuthorization,
            identity.server_id,
            AUTH_ID,
            &sealed,
        )
        .map_err(|_| "sharing_network_authorization_required")
}
/// A single-use, preauthorized, non-ephemeral auth key that lets this
/// Cinema's own Tailscale node join the tailnet once, as a device of the API
/// key's user. Expires in ten minutes; never stored.
pub(crate) async fn mint_join_key(state: &AppState) -> Result<Secret> {
    let account = account(state).await?;
    let reply = request(
        &account,
        reqwest::Method::POST,
        "tailnet/-/keys",
        Some(json!({
            "capabilities": {"devices": {"create": {
                "reusable": false, "ephemeral": false, "preauthorized": true}}},
            "expirySeconds": 600,
            "description": "Cinema sharing node"
        })),
    )
    .await?;
    join_key(&reply)
}
fn join_key(reply: &Value) -> Result<Secret> {
    auth_key(
        reply
            .get("key")
            .and_then(Value::as_str)
            .ok_or("sharing_network_invalid_response")?,
    )
}
/// A Tailscale auth key in its only accepted form, wherever it came from:
/// this node's own API call, or the cluster's key holder (`sharing_handoff`).
pub(crate) fn auth_key(key: &str) -> Result<Secret> {
    Some(key)
        .filter(|key| {
            key.starts_with("tskey-auth-")
                && key.len() <= 512
                && !key
                    .bytes()
                    .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        })
        .map(Secret::from_cleartext)
        .ok_or("sharing_network_invalid_response")
}
/// Whether this node holds the usable saved API key that acts for this
/// server: then it acts for the cluster's other nodes (`sharing_handoff`).
pub(crate) async fn holds_authorization(state: &AppState) -> bool {
    account(state).await.is_ok()
}
/// How a device a cluster member names relates to that member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceMatch {
    /// The API key's user has no such device (already removed).
    Absent,
    /// The device exists and carries the member's own name.
    Named,
    /// The device exists under another name, or is shared in from outside.
    Other,
}
/// Look `device` up among the API key's devices, by either ID, and check
/// that it is a non-external device named `hostname`.
pub(crate) async fn device_match(
    state: &AppState,
    device: &str,
    hostname: &str,
) -> Result<DeviceMatch> {
    if !good_id(device) {
        return Err("sharing_network_invalid_response");
    }
    let account = account(state).await?;
    Ok(classify_device(&devices(&account).await?, device, hostname))
}
fn classify_device(rows: &[Device], device: &str, hostname: &str) -> DeviceMatch {
    match rows.iter().find(|d| d.id == device || d.node_id == device) {
        None => DeviceMatch::Absent,
        Some(d) if !d.is_external && d.name.split('.').next() == Some(hostname) => {
            DeviceMatch::Named
        }
        Some(_) => DeviceMatch::Other,
    }
}
/// Keep this Cinema's own device signed in after the API key expires.
/// `device` is the node's own stable ID, from its own status.
pub(crate) async fn disable_key_expiry(state: &AppState, device: &str) -> Result<()> {
    if !good_id(device) {
        return Err("sharing_network_invalid_response");
    }
    let account = account(state).await?;
    request(
        &account,
        reqwest::Method::POST,
        &format!("device/{device}/key"),
        Some(json!({"keyExpiryDisabled": true})),
    )
    .await
    .map(|_| ())
}
/// Remove this Cinema's own device from the tailnet. An already removed
/// device is reported as `sharing_network_not_found`.
pub(crate) async fn delete_device(state: &AppState, device: &str) -> Result<()> {
    if !good_id(device) {
        return Err("sharing_network_invalid_response");
    }
    let account = account(state).await?;
    request(
        &account,
        reqwest::Method::DELETE,
        &format!("device/{device}"),
        None,
    )
    .await
    .map(|_| ())
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Device {
    id: String,
    /// The stable ID a node reports as its own (`Self.ID`); `id` is legacy.
    #[serde(default)]
    node_id: String,
    name: String,
    addresses: Vec<String>,
    #[serde(default)]
    is_external: bool,
}
/// The complete device listing of the key's tailnet; never a partial one.
async fn devices(account: &Account) -> Result<Vec<Device>> {
    let raw = request(account, reqwest::Method::GET, "tailnet/-/devices", None).await?;
    let rows: Vec<Device> = serde_json::from_value(
        raw.get("devices")
            .cloned()
            .ok_or("sharing_network_invalid_response")?,
    )
    .map_err(|_| "sharing_network_invalid_response")?;
    if rows.len() > 10000 {
        return Err("sharing_network_invalid_response");
    }
    Ok(rows)
}
/// The tailnet a device listing belongs to, from its own devices.
fn tailnet_in(rows: &[Device]) -> Option<String> {
    rows.iter()
        .filter(|d| !d.is_external)
        .find_map(|d| tailnet_of(&d.name))
}
fn find_device<'a>(rows: &'a [Device], id: &str) -> Option<&'a Device> {
    rows.iter().find(|d| d.id == id || d.node_id == id)
}
fn select_devices(rows: &[Device], endpoints: &[Endpoint]) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for endpoint in endpoints {
        let matches: Vec<_> = rows
            .iter()
            .filter(|d| {
                !d.is_external
                    && d.name == endpoint.ts_fqdn
                    && d.addresses.contains(&endpoint.ipv4.to_string())
                    && good_id(&d.id)
            })
            .collect();
        if matches.len() != 1 {
            return Err("sharing_network_device_mismatch");
        }
        ids.push(matches[0].id.clone());
    }
    Ok(ids)
}
pub(crate) async fn authorization(state: &AppState, value: Secret) -> Result<()> {
    if !value.expose().starts_with("tskey-api-")
        || value.expose().len() > 512
        || value
            .expose()
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err("sharing_network_user_token_required");
    }
    // What the key being replaced could reach, from whichever node holds it.
    let current = status(state).await.ok();
    // Never persist an unverified key, or broaden an OAuth application's scope.
    let _guard = state.sharing.network_invite_lock.lock().await;
    let sealed = seal_authorization(state, &value).await?;
    let account = Account::new(state, value);
    let owned = devices(&account).await?;
    let tailnet = tailnet_in(&owned);
    let legacy = legacy_jobs(state)?;
    if !legacy.is_empty() {
        let listing = own_listing(state).await.map_err(|failed| failed.code)?;
        hand_over(state, legacy, &listing.unwrap_or_default()).await?;
    }
    // A key for the same tailnet reaches every share the replaced key did.
    let renewal = tailnet.is_some()
        && current
            .as_ref()
            .is_some_and(|c| c["tailnet"] == json!(tailnet));
    let stranded: BTreeSet<String> = current
        .as_ref()
        .and_then(|c| c["stranded"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|s| s["invitation_id"].as_str().map(str::to_owned))
        .collect();
    for job in jobs(state).await? {
        if job.devices().next().is_none() {
            continue;
        }
        if !job.within(&owned, tailnet.as_deref()) {
            // Shares no key here can finish do not keep a key out: they are,
            // or become, stranded records the owner can discard.
            if renewal
                || stranded.contains(&job.invitation.to_string())
                || (job.cleanup && job.tailnet.is_none())
            {
                continue;
            }
            return Err("sharing_network_account_mismatch");
        }
        for device in job.devices() {
            if find_device(&owned, device).is_some_and(|d| d.is_external) {
                return Err("sharing_network_account_mismatch");
            }
        }
        for share in &job.shares {
            // Tailscale ended this share with its device.
            if find_device(&owned, &share.device).is_none() {
                continue;
            }
            let record = request(
                &account,
                reqwest::Method::GET,
                &format!("device-invites/{}", share.id),
                None,
            )
            .await?;
            if record.get("id").and_then(Value::as_str) != Some(share.id.as_str()) {
                return Err("sharing_network_account_mismatch");
            }
        }
    }
    // The key first, then the designation: a node is never designated without
    // the key, and a key whose designation failed is discarded or claimed by
    // the next pass.
    write_authorization(state, &sealed, tailnet.as_deref())?;
    if clustered(state) {
        state
            .store
            .put_setting(HOLDER, &state.node_id)
            .await
            .map_err(|_| AUTHORITY)?;
    }
    {
        let mut observation = state
            .sharing
            .network_observation
            .lock()
            .expect("network share observation");
        observation.checked_at_ms = Some(clock_ms());
        observation.tailnet = tailnet;
        observation.error = None;
    }
    crate::sharing_handoff::forget_status(state).await;
    Ok(())
}
async fn seal_authorization(state: &AppState, value: &Secret) -> Result<String> {
    let identity = state
        .store
        .sharing_identity(clock_ms())
        .await
        .map_err(|_| AUTHORITY)?;
    let sealed = state
        .sharing
        .key
        .seal_sharing(
            SharingSecretPurpose::NetworkAuthorization,
            identity.server_id,
            AUTH_ID,
            value.expose(),
        )
        .map_err(|_| STORAGE)?;
    Ok(sealed.to_persist().map_err(|_| STORAGE)?.to_owned())
}
/// The sealed key, with the tailnet it was verified against: that name stays
/// known after the key expires.
fn write_authorization(state: &AppState, sealed: &str, tailnet: Option<&str>) -> Result<()> {
    sharing_host::write_json(
        &authorization_path(state)?,
        &json!({"sealed":sealed,"tailnet":tailnet}),
    )
    .map_err(|_| STORAGE)
}
fn authorized_tailnet(state: &AppState) -> Option<String> {
    let raw = sharing_host::read_json(&authorization_path(state).ok()?).ok()?;
    raw["tailnet"].as_str().map(str::to_owned)
}

/// What the holder says about the server's Tailscale account and shares; the
/// same from whichever node it is read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct AccountStatus {
    pub configured: bool,
    /// Counts cover every record, stranded ones included; `None` when they
    /// could not be read.
    pub pending_cleanup: Option<usize>,
    pub unknown_outcomes: Option<usize>,
    pub last_error: Option<String>,
    pub tailnet: Option<String>,
    pub observed_at_ms: Option<i64>,
    pub observation_error: Option<String>,
    pub shares: Vec<Value>,
    pub stranded: Vec<Stranded>,
}
/// A share record the holder's key cannot reach and nothing has shown to be
/// finished: its device belongs to another tailnet, or to an unknown one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Stranded {
    pub invitation_id: Uuid,
    pub created_at_ms: i64,
    pub tailnet: Option<String>,
    pub devices: Vec<StrandedDevice>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct StrandedDevice {
    pub id: String,
    /// Its Tailscale name, when the record or the last listing had one.
    pub name: Option<String>,
}
/// The account and every share record as this node sees them.
pub(crate) async fn account_status(state: &AppState) -> AccountStatus {
    let configured = holds_authorization(state).await;
    let jobs = jobs(state).await;
    let observation = state
        .sharing
        .network_observation
        .lock()
        .expect("network share observation")
        .clone();
    let stranded = state
        .sharing
        .network_stranded
        .lock()
        .expect("stranded shares")
        .clone();
    let cleanup_error = *state
        .sharing
        .network_invite_error
        .lock()
        .expect("network cleanup observation");
    let known = jobs.as_deref().ok();
    AccountStatus {
        configured,
        pending_cleanup: known.map(|jobs| jobs.iter().filter(|j| j.cleanup).count()),
        unknown_outcomes: known.map(|jobs| jobs.iter().filter(|j| j.attempting.is_some()).count()),
        last_error: jobs
            .as_ref()
            .err()
            .copied()
            .or(cleanup_error)
            .map(str::to_owned),
        tailnet: configured
            .then(|| observation.tailnet.or_else(|| authorized_tailnet(state)))
            .flatten(),
        observed_at_ms: observation.checked_at_ms,
        observation_error: observation.error.map(str::to_owned),
        shares: observation.invites.iter().map(|i| json!(i)).collect(),
        stranded: known
            .unwrap_or_default()
            .iter()
            .filter_map(|job| Some((job, stranded.get(&job.invitation)?)))
            .map(|(job, listed)| Stranded {
                invitation_id: job.invitation,
                created_at_ms: job.created_at_ms,
                tailnet: job.tailnet.clone(),
                devices: job
                    .devices()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .map(|id| StrandedDevice {
                        id: id.to_owned(),
                        name: job.device_names.get(id).or(listed.get(id)).cloned(),
                    })
                    .collect(),
            })
            .collect(),
    }
}
/// The account status any member answers with. `node_id` is this node.
pub(crate) async fn status(state: &AppState) -> Result<Value> {
    let clustered = clustered(state);
    let designated = designated(state).await?;
    let (account, holder, reachable) = match designated {
        Some(holder) if holder == state.node_id => {
            let account = account_status(state).await;
            let holder = (clustered || account.configured).then_some(holder);
            (account, holder, clustered.then_some(true))
        }
        Some(holder) => match crate::sharing_handoff::holder_status(state, &holder).await {
            Some(account) => (account, Some(holder), Some(true)),
            // A key is saved; only its node can say more.
            None => (
                AccountStatus {
                    configured: true,
                    ..Default::default()
                },
                Some(holder),
                Some(false),
            ),
        },
        None => (
            AccountStatus {
                configured: false,
                ..account_status(state).await
            },
            None,
            Some(false),
        ),
    };
    let mut value = json!(account);
    value["node_id"] = json!(state.node_id);
    value["scope"] = json!(if clustered { "cluster" } else { "server" });
    value["holder_node_id"] = json!(holder);
    value["holder_reachable"] = json!(reachable);
    Ok(value)
}

/// What the Tailscale control API says about the device shares this node
/// issued: whether each was accepted, and by which account. Advisory only.
#[derive(Clone, Default, Serialize)]
pub(crate) struct NetworkObservation {
    pub checked_at_ms: Option<i64>,
    /// The tailnet the saved API key belongs to, derived from its devices.
    pub tailnet: Option<String>,
    pub error: Option<&'static str>,
    pub invites: Vec<InviteObservation>,
}
#[derive(Clone, Serialize)]
pub(crate) struct InviteObservation {
    pub invitation_id: Uuid,
    pub created_at_ms: i64,
    pub shares: Vec<ShareObservation>,
}
#[derive(Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ShareObservation {
    /// The shared machine's Tailscale name.
    pub device: String,
    /// The provider's device ID, the stable key for carrying an observation.
    #[serde(skip)]
    pub device_id: String,
    pub accepted: Option<bool>,
    pub accepted_by: Option<String>,
    pub error: Option<&'static str>,
}
const OBSERVED_INVITES: usize = 16;
fn tailnet_of(name: &str) -> Option<String> {
    let (_, rest) = name.split_once('.')?;
    rest.ends_with(".ts.net").then(|| rest.to_owned())
}
fn accepted_login(record: &Value) -> Option<String> {
    let login = record.get("acceptedBy")?.get("loginName")?.as_str()?.trim();
    (!login.is_empty() && login.len() <= 256 && !login.chars().any(char::is_control))
        .then(|| login.to_owned())
}
/// How often the account itself is re-read when no share awaits acceptance:
/// enough to notice an expired key without a steady stream of API calls.
const ACCOUNT_RECHECK_MS: i64 = 10 * 60 * 1000;
async fn observe(state: &AppState) {
    let account = match account(state).await {
        Ok(account) => account,
        Err(_) => {
            *state
                .sharing
                .network_observation
                .lock()
                .expect("network share observation") = NetworkObservation::default();
            return;
        }
    };
    let previous = state
        .sharing
        .network_observation
        .lock()
        .expect("network share observation")
        .clone();
    let mut open: Vec<Job> = {
        let _guard = state.sharing.network_invite_lock.lock().await;
        jobs(state)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|j| j.completed && !j.cleanup && !j.shares.is_empty())
            .collect()
    };
    open.sort_by_key(|j| std::cmp::Reverse(j.created_at_ms));
    open.truncate(OBSERVED_INVITES);
    // Acceptance is final: a share once seen accepted is never asked again.
    let settled = |invitation: Uuid, device: &str| {
        previous
            .invites
            .iter()
            .find(|i| i.invitation_id == invitation)
            .and_then(|i| i.shares.iter().find(|s| s.device_id == device))
            .filter(|s| s.accepted == Some(true))
            .cloned()
    };
    let pending = open.iter().any(|job| {
        job.shares
            .iter()
            .any(|share| settled(job.invitation, &share.device).is_none())
    });
    let now = clock_ms();
    let account_due = previous
        .checked_at_ms
        .is_none_or(|at| now.saturating_sub(at) >= ACCOUNT_RECHECK_MS)
        || previous.error.is_some();
    let mut current = NetworkObservation {
        checked_at_ms: previous.checked_at_ms,
        tailnet: previous.tailnet.clone(),
        ..Default::default()
    };
    let mut names: std::collections::HashMap<String, String> = previous
        .invites
        .iter()
        .flat_map(|i| i.shares.iter())
        .map(|s| (s.device_id.clone(), s.device.clone()))
        .collect();
    if pending || account_due {
        current.checked_at_ms = Some(now);
        match devices(&account).await {
            Ok(rows) => {
                current.tailnet = tailnet_in(&rows);
                names.extend(
                    rows.into_iter()
                        .filter(|d| !d.is_external)
                        .map(|d| (d.id, d.name)),
                );
            }
            Err(error) => current.error = Some(error),
        }
    }
    for job in open {
        let mut shares = Vec::with_capacity(job.shares.len());
        for share in &job.shares {
            if let Some(done) = settled(job.invitation, &share.device) {
                shares.push(done);
                continue;
            }
            let device = names
                .get(&share.device)
                .cloned()
                .unwrap_or_else(|| format!("device {}", share.device));
            let device_id = share.device.clone();
            shares.push(
                match request(
                    &account,
                    reqwest::Method::GET,
                    &format!("device-invites/{}", share.id),
                    None,
                )
                .await
                {
                    Ok(record) => ShareObservation {
                        device,
                        device_id,
                        accepted: record.get("accepted").and_then(Value::as_bool),
                        accepted_by: accepted_login(&record),
                        error: None,
                    },
                    Err(error) => ShareObservation {
                        device,
                        device_id,
                        accepted: None,
                        accepted_by: None,
                        error: Some(error),
                    },
                },
            );
        }
        current.invites.push(InviteObservation {
            invitation_id: job.invitation,
            created_at_ms: job.created_at_ms,
            shares,
        });
    }
    for invite in &current.invites {
        let before = previous
            .invites
            .iter()
            .find(|old| old.invitation_id == invite.invitation_id);
        for share in &invite.shares {
            let earlier =
                before.and_then(|b| b.shares.iter().find(|s| s.device_id == share.device_id));
            if earlier.map(|p| (p.accepted, &p.accepted_by))
                == Some((share.accepted, &share.accepted_by))
            {
                continue;
            }
            match (share.accepted, share.accepted_by.as_deref()) {
                (Some(true), by) => tracing::info!(
                    invitation_id = %invite.invitation_id,
                    device = %share.device,
                    accepted_by = by.unwrap_or("unknown account"),
                    "Tailscale device share accepted"
                ),
                (Some(false), _) => tracing::info!(
                    invitation_id = %invite.invitation_id,
                    device = %share.device,
                    "Tailscale device share is waiting for the recipient to accept it"
                ),
                _ => {}
            }
        }
    }
    if current.error != previous.error {
        match current.error {
            Some(error) => {
                let refused = account.failed(error).refused;
                tracing::warn!(
                    code = error,
                    status = refused.as_ref().and_then(|r| r.status),
                    route = refused.as_ref().map(|r| r.route.as_str()),
                    "Tailscale account check failed"
                )
            }
            None => tracing::info!("Tailscale account check recovered"),
        }
    }
    *state
        .sharing
        .network_observation
        .lock()
        .expect("network share observation") = current;
}
/// What one invitation shared on Tailscale and what is left to finish.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Job {
    invitation: Uuid,
    created_at_ms: i64,
    cleanup: bool,
    completed: bool,
    /// The device a share was requested for with no recorded outcome.
    attempting: Option<String>,
    shares: Vec<Share>,
    /// The tailnet of the key that created the shares, where known.
    tailnet: Option<String>,
    /// The node that created the record.
    origin_node: String,
    /// The names of its devices, by ID, where a listing showed them: a
    /// stranded record's devices are in no listing any more.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    device_names: BTreeMap<String, String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Share {
    device: String,
    id: String,
}
impl Job {
    fn valid(&self) -> bool {
        self.shares.len() <= 4
            && self
                .shares
                .iter()
                .all(|s| good_id(&s.id) && good_id(&s.device))
    }
    fn devices(&self) -> impl Iterator<Item = &str> {
        self.shares
            .iter()
            .map(|s| s.device.as_str())
            .chain(self.attempting.as_deref())
    }
    /// The names `rows` gives this record's devices.
    fn names_in(&self, rows: &[Device]) -> BTreeMap<String, String> {
        self.devices()
            .filter_map(|id| Some((id.to_owned(), find_device(rows, id)?.name.clone())))
            .collect()
    }
    /// Whether the key behind this device listing answers for this record:
    /// the tailnets match, or one of its devices is the key's own. Only then
    /// does a device missing from the listing mean that it is gone.
    fn within(&self, rows: &[Device], tailnet: Option<&str>) -> bool {
        (self.tailnet.is_some() && self.tailnet.as_deref() == tailnet)
            || self
                .devices()
                .any(|id| find_device(rows, id).is_some_and(|d| !d.is_external))
    }
    /// Tailscale ends a device's shares with the device, so a share whose
    /// device is gone is finished, and an unknown outcome for one is "no
    /// share". Only for a record [`within`](Self::within) the listing.
    fn finish_absent(&mut self, rows: &[Device]) -> bool {
        let before = self.devices().count();
        self.shares
            .retain(|share| find_device(rows, &share.device).is_some());
        self.attempting
            .take_if(|device| find_device(rows, device).is_none());
        self.devices().count() != before
    }
    fn finished(&self) -> bool {
        self.attempting.is_none() && self.shares.is_empty()
    }
}
fn job_key(id: Uuid) -> String {
    format!("{JOB_PREFIX}{id}")
}
async fn save(state: &AppState, job: &Job) -> Result<()> {
    let value = serde_json::to_string(job).map_err(|_| STORAGE)?;
    state
        .store
        .put_setting(&job_key(job.invitation), &value)
        .await
        .map_err(|_| AUTHORITY)
}
/// Create a record; false when this invitation already has one.
async fn create(state: &AppState, job: &Job) -> Result<bool> {
    let value = serde_json::to_string(job).map_err(|_| STORAGE)?;
    state
        .store
        .put_setting_if_absent(&job_key(job.invitation), &value)
        .await
        .map_err(|_| AUTHORITY)
}
/// Every share record, whichever node created it.
async fn jobs(state: &AppState) -> Result<Vec<Job>> {
    state
        .store
        .settings_with_prefix(JOB_PREFIX)
        .await
        .map_err(|_| AUTHORITY)?
        .iter()
        .map(|(key, value)| {
            serde_json::from_str::<Job>(value)
                .ok()
                .filter(|job| job.valid() && *key == job_key(job.invitation))
                .ok_or(STORAGE)
        })
        .collect()
}

/// A record as releases before the replicated ones kept it, in one file per
/// invitation on the node that created it, with its own copy of the key.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyJob {
    invitation: Uuid,
    created_at_ms: i64,
    cleanup: bool,
    completed: bool,
    authorization: String,
    attempting: Option<String>,
    shares: Vec<Share>,
}
fn legacy_jobs(state: &AppState) -> Result<Vec<(PathBuf, LegacyJob)>> {
    let mut jobs = Vec::new();
    for entry in std::fs::read_dir(directory(state)?).map_err(|_| STORAGE)? {
        let entry = entry.map_err(|_| STORAGE)?;
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.strip_suffix(".json"))
            .and_then(|n| Uuid::parse_str(n).ok())
        else {
            continue;
        };
        let raw = sharing_host::read_json(&entry.path()).map_err(|_| STORAGE)?;
        let job: LegacyJob = serde_json::from_value(raw).map_err(|_| STORAGE)?;
        if job.invitation != id {
            return Err(STORAGE);
        }
        jobs.push((entry.path(), job));
    }
    Ok(jobs)
}
/// The devices this node's own saved key lists, whether or not this node is
/// the holder. A key Tailscale refuses is `Ok(Err(..))`; an outage, which
/// says nothing about the key, is `Err`.
async fn own_listing(
    state: &AppState,
) -> std::result::Result<std::result::Result<Vec<Device>, Failed>, Failed> {
    let token = match token(state).await {
        Ok(token) => token,
        Err(AUTHORITY) => return Err(AUTHORITY.into()),
        Err(code) => return Ok(Err(code.into())),
    };
    let account = Account::new(state, token);
    match devices(&account).await {
        Ok(rows) => Ok(Ok(rows)),
        Err(code) => {
            let failed = account.failed(code);
            match failed.refused.as_ref().and_then(|r| r.status) {
                None | Some(429 | 500..=599) => Err(failed),
                _ => Ok(Err(failed)),
            }
        }
    }
}
/// Move this node's record files into the replicated store. A file goes only
/// after the store holds its record, so an interrupted move repeats safely.
async fn hand_over(
    state: &AppState,
    legacy: Vec<(PathBuf, LegacyJob)>,
    rows: &[Device],
) -> Result<()> {
    let tailnet = tailnet_in(rows);
    for (path, old) in legacy {
        let mut job = Job {
            invitation: old.invitation,
            created_at_ms: old.created_at_ms,
            cleanup: old.cleanup,
            completed: old.completed,
            attempting: old.attempting,
            shares: old.shares,
            tailnet: tailnet.clone(),
            origin_node: state.node_id.clone(),
            device_names: BTreeMap::new(),
        };
        if !job.valid() {
            return Err(STORAGE);
        }
        job.device_names = job.names_in(rows);
        // False: an earlier pass stored it and stopped before the file went.
        create(state, &job).await?;
        std::fs::remove_file(&path).map_err(|_| STORAGE)?;
        tracing::info!(invitation_id = %job.invitation, "moved a Tailscale share record into the replicated store");
    }
    Ok(())
}
/// Bring this node's own files in line with the designation: hand its legacy
/// records over, claim an open designation with a key Tailscale accepts, and
/// discard a key that is not the designated one. A node with neither records
/// nor a key does nothing and reads nothing.
async fn settle(state: &AppState) -> std::result::Result<(), Failed> {
    let _guard = state.sharing.network_invite_lock.lock().await;
    crate::sharing_handoff::hand_over_devices(state).await?;
    let legacy = legacy_jobs(state)?;
    let key = authorization_path(state)?;
    let keyed = key.exists();
    if legacy.is_empty() && !keyed {
        return Ok(());
    }
    let holder = designated(state).await?;
    let unclaimed = keyed && holder.is_none();
    let listing = if unclaimed || !legacy.is_empty() {
        own_listing(state).await?
    } else {
        Ok(Vec::new())
    };
    let rows = listing.as_deref().unwrap_or_default();
    let tailnet = tailnet_in(rows);
    hand_over(state, legacy, rows).await?;
    match holder {
        Some(holder) if holder != state.node_id => {
            if keyed {
                crate::sharing_handoff::record_own_device(state).await?;
                std::fs::remove_file(&key).map_err(|_| STORAGE)?;
                tracing::info!(
                    holder,
                    "discarded this node's saved Tailscale API key; another cluster node holds the cluster's"
                );
            }
        }
        None if keyed => {
            listing?;
            let raw = sharing_host::read_json(&key).map_err(|_| STORAGE)?;
            let sealed = raw["sealed"].as_str().ok_or(STORAGE)?;
            write_authorization(state, sealed, tailnet.as_deref())?;
            // A lost race leaves the winner's name; the next pass discards.
            if state
                .store
                .put_setting_if_absent(HOLDER, &state.node_id)
                .await
                .map_err(|_| AUTHORITY)?
            {
                tracing::info!("this node's saved Tailscale API key is now the cluster's");
            }
        }
        _ => {}
    }
    Ok(())
}
/// Tailscale omits false-valued flags in DeviceInvite responses.
/// Missing means the requested default, while explicit broader permissions
/// and malformed flag values remain refusals.
fn created_invite(value: Value) -> Result<(String, String)> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CreatedInvite {
        id: String,
        invite_url: String,
        #[serde(default)]
        multi_use: bool,
        #[serde(default)]
        allow_exit_node: bool,
    }
    let mut rows: Vec<CreatedInvite> =
        serde_json::from_value(value).map_err(|_| "sharing_network_invalid_response")?;
    if rows.len() != 1 {
        return Err("sharing_network_invalid_response");
    }
    let row = rows.remove(0);
    if !good_id(&row.id) || row.multi_use || row.allow_exit_node {
        return Err("sharing_network_invalid_response");
    }
    plurx_core::sharing::validate_network_invite_url(&row.invite_url)
        .map_err(|_| "sharing_network_invalid_response")?;
    Ok((row.id, row.invite_url))
}

async fn issue_inner(state: &AppState, invite: &Invitation) -> Result<Secret> {
    let _guard = state.sharing.network_invite_lock.lock().await;
    let account = account(state).await?;
    if !is_designated(state).await? {
        return Err(UNAUTHORIZED);
    }
    if jobs(state).await?.len() >= MAX_JOBS {
        return Err("sharing_network_capacity");
    }
    let rows = devices(&account).await?;
    let ids = select_devices(&rows, &invite.endpoints)?;
    let mut job = Job {
        invitation: invite.id,
        created_at_ms: clock_ms(),
        cleanup: false,
        completed: false,
        attempting: None,
        shares: Vec::new(),
        tailnet: tailnet_in(&rows),
        origin_node: state.node_id.clone(),
        device_names: ids
            .iter()
            .filter_map(|id| Some((id.clone(), find_device(&rows, id)?.name.clone())))
            .collect(),
    };
    // An invitation that already has a record was issued before; its shares
    // are never created again.
    if !create(state, &job).await? {
        return Err("sharing_network_outcome_unknown");
    }
    let mut network = Vec::new();
    for (endpoint, device) in invite.endpoints.iter().zip(ids) {
        if network
            .iter()
            .any(|s: &NetworkShare| s.ts_fqdn == endpoint.ts_fqdn)
        {
            continue;
        }
        // Write intent before calling a provider without idempotency keys.
        // An unknown outcome is retained and never blindly re-created.
        job.attempting = Some(device.clone());
        save(state, &job).await?;
        let raw = request(
            &account,
            reqwest::Method::POST,
            &format!("device/{device}/device-invites"),
            Some(json!([{"multiUse":false,"allowExitNode":false}])),
        )
        .await;
        let result = raw.and_then(created_invite);
        match result {
            Ok((id, url)) => {
                job.shares.push(Share {
                    device,
                    id: id.clone(),
                });
                job.attempting = None;
                save(state, &job).await?;
                // Non-secret cluster metadata lets another publishing node
                // retain a shared user's other live Cinema grants.
                state
                    .store
                    .put_setting(&format!("{INVITE_PREFIX}{id}"), &invite.id.to_string())
                    .await
                    .map_err(|_| AUTHORITY)?;
                network.push(NetworkShare {
                    ts_fqdn: endpoint.ts_fqdn.clone(),
                    invite_url: url,
                });
            }
            Err(error) => {
                job.cleanup = true;
                // Definitive refusals did not create a share.
                if matches!(
                    error,
                    "sharing_network_authorization_required"
                        | "sharing_network_rate_limited"
                        | "sharing_network_not_found"
                ) {
                    job.attempting = None;
                }
                save(state, &job).await?;
                return Err(error);
            }
        }
    }
    let combined = ConnectionInvitation {
        invitation: invite.encode().map_err(|_| "sharing_invalid_request")?,
        network,
    }
    .encode()
    .map_err(|_| "sharing_invalid_request")?;
    job.completed = true;
    save(state, &job).await?;
    tracing::info!(
        invitation_id = %invite.id,
        shares = job.shares.len(),
        "invitation created with single-use Tailscale device shares"
    );
    Ok(combined)
}
/// Finish the shares of ended invitations. Only the holder changes records;
/// on any other node this does nothing.
pub(crate) async fn cleanup(state: &AppState) -> std::result::Result<(), Failed> {
    let _guard = state.sharing.network_invite_lock.lock().await;
    let mut used = None;
    let result = async {
        // A cluster node with no saved key costs no store read here.
        if clustered(state)
            && !(authorization_path(state)?.exists() && is_designated(state).await?)
        {
            set_stranded(state, BTreeMap::new());
            return Ok(());
        }
        sweep(state, &mut used).await
    }
    .await;
    result.map_err(|code| match &used {
        Some(account) => account.failed(code),
        None => code.into(),
    })
}
fn set_stranded(state: &AppState, stranded: BTreeMap<Uuid, BTreeMap<String, String>>) {
    *state
        .sharing
        .network_stranded
        .lock()
        .expect("stranded shares") = stranded;
}
async fn sweep(state: &AppState, used: &mut Option<Account>) -> Result<()> {
    let mut due = Vec::new();
    for mut job in jobs(state).await? {
        if !job.completed || job.cleanup {
            if !job.cleanup {
                job.cleanup = true;
                save(state, &job).await?;
            }
            state
                .store
                .cancel_share_invitation(job.invitation)
                .await
                .map_err(|_| AUTHORITY)?;
        } else if state
            .store
            .sharing_network_retained(job.invitation, clock_ms())
            .await
            .map_err(|_| AUTHORITY)?
        {
            continue;
        } else {
            job.cleanup = true;
            save(state, &job).await?;
        }
        if job.finished() {
            remove(state, &job).await?;
        } else {
            due.push(job);
        }
    }
    if due.is_empty() {
        set_stranded(state, BTreeMap::new());
        return Ok(());
    }
    let account = used.insert(account(state).await?);
    // One complete listing decides the whole pass; without it nothing is
    // finished and nothing is called stranded.
    let rows = devices(account).await?;
    let tailnet = tailnet_in(&rows);
    let (due, stranded): (Vec<_>, Vec<_>) = due
        .into_iter()
        .partition(|job| job.within(&rows, tailnet.as_deref()));
    set_stranded(
        state,
        stranded
            .iter()
            .map(|job| (job.invitation, job.names_in(&rows)))
            .collect(),
    );
    for mut job in due {
        let learned = job.tailnet.is_none() && tailnet.is_some();
        if learned {
            job.tailnet.clone_from(&tailnet);
            job.device_names = job.names_in(&rows);
        }
        let ended = job.finish_absent(&rows);
        if ended {
            tracing::info!(invitation_id = %job.invitation, "Tailscale shares ended with their removed device");
        }
        if job.finished() {
            remove(state, &job).await?;
            continue;
        }
        if learned || ended {
            save(state, &job).await?;
        }
        let mut index = 0;
        while index < job.shares.len() {
            let share = &job.shares[index];
            if retain_other_authority(state, account, share).await? {
                index += 1;
                continue;
            }
            match request(
                account,
                reqwest::Method::DELETE,
                &format!("device-invites/{}", share.id),
                None,
            )
            .await
            {
                Ok(_) | Err("sharing_network_not_found") => {
                    job.shares.remove(index);
                    save(state, &job).await?;
                }
                Err(error) => return Err(error),
            }
        }
        if job.finished() {
            remove(state, &job).await?;
        }
    }
    Ok(())
}
async fn remove(state: &AppState, job: &Job) -> Result<()> {
    state
        .store
        .delete_settings(&[&job_key(job.invitation)])
        .await
        .map_err(|_| AUTHORITY)
}
/// Forget one stranded record, from any node. The holder checks it against a
/// fresh listing: a record its key can still finish is refused.
pub(crate) async fn discard(state: &AppState, invitation: Uuid) -> Result<()> {
    match designated(state).await? {
        Some(holder) if holder != state.node_id => {
            crate::sharing_handoff::discard(state, &holder, invitation).await
        }
        Some(_) => discard_here(state, invitation).await,
        None => Err(UNAUTHORIZED),
    }
}
pub(crate) async fn discard_here(state: &AppState, invitation: Uuid) -> Result<()> {
    let _guard = state.sharing.network_invite_lock.lock().await;
    let account = account(state).await?;
    let job = jobs(state)
        .await?
        .into_iter()
        .find(|job| job.invitation == invitation)
        .ok_or("sharing_not_found")?;
    if !job.cleanup || job.finished() {
        return Err("sharing_network_not_stranded");
    }
    let rows = devices(&account).await?;
    if job.within(&rows, tailnet_in(&rows).as_deref()) {
        return Err("sharing_network_not_stranded");
    }
    let keys: Vec<String> = std::iter::once(job_key(invitation))
        .chain(
            job.shares
                .iter()
                .map(|share| format!("{INVITE_PREFIX}{}", share.id)),
        )
        .collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    state
        .store
        .delete_settings(&keys)
        .await
        .map_err(|_| AUTHORITY)?;
    state
        .sharing
        .network_stranded
        .lock()
        .expect("stranded shares")
        .remove(&invitation);
    tracing::info!(invitation_id = %invitation, "discarded a stranded Tailscale share record");
    Ok(())
}
/// Record what a pass ended with, and log it once when it changes.
fn record_outcome(state: &AppState, result: std::result::Result<(), Failed>) {
    let failed = result.err();
    let error = failed.as_ref().map(|failed| failed.code);
    let previous = std::mem::replace(
        &mut *state
            .sharing
            .network_invite_error
            .lock()
            .expect("network cleanup observation"),
        error,
    );
    if previous == error {
        return;
    }
    match failed {
        Some(Failed { code, refused }) => tracing::warn!(
            code,
            status = refused.as_ref().and_then(|r| r.status),
            route = refused.as_ref().map(|r| r.route.as_str()),
            "Tailscale share cleanup failed; retrying every 30 s"
        ),
        None => tracing::info!(
            previous = previous.unwrap_or(""),
            "Tailscale share cleanup recovered"
        ),
    }
}
/// One pass of the share loop: own files first, then the records.
pub(crate) async fn pass(state: &AppState) {
    let settled = settle(state).await;
    let cleaned = cleanup(state).await;
    record_outcome(state, settled.and(cleaned));
}
pub(crate) async fn run(state: AppState, stop: CancellationToken) {
    loop {
        pass(&state).await;
        observe(&state).await;
        crate::sharing_handoff::prune_departed(&state).await;
        tokio::select! { _ = stop.cancelled() => break, _ = tokio::time::sleep(Duration::from_secs(30)) => {} }
    }
}

/// Create the device shares of an invitation and return it combined with
/// them: here on the holder, otherwise through it. Without a reachable holder
/// this is `sharing_network_authorization_required`.
pub(crate) async fn issue(state: &AppState, invite: Invitation) -> Result<Secret> {
    let invitation_id = invite.id;
    let result = async {
        let mut holder = designated(state).await?;
        if holder.is_none() {
            // The first pass has not claimed yet.
            settle(state).await.map_err(|failed| failed.code)?;
            holder = designated(state).await?;
        }
        match holder {
            Some(holder) if holder != state.node_id => {
                crate::sharing_handoff::issue(state, &holder, &invite).await
            }
            Some(_) => issue_owned(state, invite).await,
            None => Err(UNAUTHORIZED),
        }
    }
    .await;
    if let Err(code) = result {
        tracing::warn!(%invitation_id, code, "invitation with Tailscale device shares could not be created");
    }
    result
}
/// The holder's side of a member's [`issue`]. Only this server's own open
/// invitation, and only for the devices in its published endpoints: a member
/// cannot have any other of the key user's devices shared.
pub(crate) async fn issue_for_member(state: &AppState, invite: Invitation) -> Result<Secret> {
    let identity = state
        .store
        .sharing_identity(clock_ms())
        .await
        .map_err(|_| AUTHORITY)?;
    let published = state
        .store
        .sharing_endpoint_manifest()
        .await
        .map_err(|_| AUTHORITY)?
        .map(|manifest| manifest.endpoints)
        .unwrap_or_default();
    if invite.identity.server_id != identity.server_id
        || !invite.endpoints.iter().all(|e| published.contains(e))
        || !state
            .store
            .sharing_network_retained(invite.id, clock_ms())
            .await
            .map_err(|_| AUTHORITY)?
    {
        return Err("sharing_invalid_request");
    }
    issue_owned(state, invite).await
}

async fn issue_owned(state: &AppState, invite: Invitation) -> Result<Secret> {
    let state = state.clone();
    let (send, receive) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let result = tokio::time::timeout(Duration::from_secs(22), issue_inner(&state, &invite))
            .await
            .unwrap_or(Err("sharing_network_outcome_unknown"));
        let failed = result.is_err();
        let delivered = send.send(result).is_ok();
        if failed || !delivered {
            if let Err(code) = abandon(&state, invite.id).await {
                tracing::warn!(invitation_id = %invite.id, code, "could not mark an undelivered invitation's Tailscale shares for cleanup");
            }
            observe_failed_issue_cleanup(&state, invite.id).await;
        }
    });
    receive
        .await
        .map_err(|_| "sharing_network_outcome_unknown")?
}

async fn observe_failed_issue_cleanup(state: &AppState, invitation: Uuid) {
    let cancellation = state
        .store
        .cancel_share_invitation(invitation)
        .await
        .map_err(|error| {
            crate::store_result::observe(
                crate::store_result::Operation::CancelUnpublishedShareInvitation,
                crate::store_result::Discard::LostWork,
                Err::<(), _>(error),
            );
            "sharing_authority_unavailable"
        });
    // Always attempt cleanup. A failed issue may have no saved job, so an
    // empty successful sweep must not hide its failed authority cancellation.
    let cleanup = cleanup(state).await;
    record_outcome(state, cancellation.map_err(Failed::from).and(cleanup));
}

/// Keep the intent to clean up an invitation nobody received, even when its
/// record was already complete.
async fn abandon(state: &AppState, invitation: Uuid) -> Result<()> {
    let _guard = state.sharing.network_invite_lock.lock().await;
    let Some(mut job) = jobs(state)
        .await?
        .into_iter()
        .find(|job| job.invitation == invitation)
    else {
        return Ok(());
    };
    job.cleanup = true;
    save(state, &job).await
}

fn accepted_user(record: &Value) -> Option<String> {
    if record.get("accepted").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let value = record.get("acceptedBy")?.get("id")?;
    value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|n| n.to_string()))
}
async fn retain_other_authority(
    state: &AppState,
    account: &Account,
    share: &Share,
) -> Result<bool> {
    let record = match request(
        account,
        reqwest::Method::GET,
        &format!("device-invites/{}", share.id),
        None,
    )
    .await
    {
        Ok(value) => value,
        Err("sharing_network_not_found") => return Ok(false),
        Err(error) => return Err(error),
    };
    let Some(user) = accepted_user(&record) else {
        return Ok(false);
    };
    let raw = request(
        account,
        reqwest::Method::GET,
        &format!("device/{}/device-invites", share.device),
        None,
    )
    .await?;
    let rows = raw.as_array().ok_or("sharing_network_invalid_response")?;
    for other in rows {
        let Some(id) = other
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| good_id(id))
        else {
            return Err("sharing_network_invalid_response");
        };
        if id == share.id || accepted_user(other).as_ref() != Some(&user) {
            continue;
        }
        let owner = state
            .store
            .get_setting(&format!("{INVITE_PREFIX}{id}"))
            .await
            .map_err(|_| "sharing_authority_unavailable")?;
        // A manual/external share is independent authority. Never revoke its
        // relationship merely because this Cinema grant ended.
        let Some(invitation) = owner.and_then(|s| Uuid::parse_str(&s).ok()) else {
            return Ok(true);
        };
        if state
            .store
            .sharing_network_retained(invitation, clock_ms())
            .await
            .map_err(|_| "sharing_authority_unavailable")?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    #[test]
    fn join_keys_are_single_auth_keys_only() {
        assert_eq!(
            super::join_key(&serde_json::json!({"key":"tskey-auth-kAbc-123"}))
                .expect("auth key")
                .expose(),
            "tskey-auth-kAbc-123"
        );
        for reply in [
            serde_json::json!({}),
            serde_json::json!({"key":"tskey-api-kAbc-123"}),
            serde_json::json!({"key":"tskey-auth-a b"}),
            serde_json::json!({"key": format!("tskey-auth-{}", "x".repeat(600))}),
        ] {
            assert!(super::join_key(&reply).is_err());
        }
    }
    use super::*;
    #[test]
    fn share_acceptance_reads_the_accepting_login_and_the_keys_tailnet() {
        let accepted = json!({"id":"1","accepted":true,"acceptedBy":{"id":42,"loginName":"owner-b@example.com"}});
        assert_eq!(
            accepted_login(&accepted).as_deref(),
            Some("owner-b@example.com")
        );
        assert_eq!(accepted_login(&json!({"id":"1","accepted":false})), None);
        assert_eq!(
            accepted_login(&json!({"acceptedBy":{"loginName":"a\u{7}b"}})),
            None,
            "control characters never reach a page or log"
        );
        assert_eq!(
            tailnet_of("cinema.tail111.ts.net").as_deref(),
            Some("tail111.ts.net")
        );
        assert_eq!(tailnet_of("cinema.example.com"), None);
        assert_eq!(tailnet_of("cinema"), None);
    }
    #[test]
    fn provider_invite_accepts_omitted_false_flags() {
        for fields in [
            json!({"id":"123","inviteUrl":"https://login.tailscale.com/admin/invite/fixture"}),
            json!({"id":"123","inviteUrl":"https://login.tailscale.com/admin/invite/fixture","multiUse":false,"allowExitNode":false}),
        ] {
            let result = created_invite(json!([fields]))
                .expect("single-use response uses default false flags");
            assert_eq!(result.0, "123");
        }
    }
    #[test]
    fn provider_invite_refuses_reusable_exit_node_and_malformed_flags() {
        for (key, value) in [
            ("multiUse", json!(true)),
            ("allowExitNode", json!(true)),
            ("multiUse", json!("false")),
            ("allowExitNode", Value::Null),
        ] {
            let mut row =
                json!({"id":"123","inviteUrl":"https://login.tailscale.com/admin/invite/fixture"});
            row[key] = value;
            assert!(created_invite(json!([row])).is_err());
        }
        assert!(created_invite(json!([])).is_err());
        assert!(created_invite(
            json!([{"id":"123","inviteUrl":"https://evil.invalid/invite/fixture"}])
        )
        .is_err());
    }
    fn endpoint() -> Endpoint {
        Endpoint {
            ipv4: "100.64.1.2".parse().expect("fixture IP"),
            ipv6: None,
            ts_fqdn: "cinema.tail123.ts.net".into(),
            port: 32443,
            spki_sha256: "a".repeat(64),
        }
    }
    #[test]
    fn external_invite_targets_only_exact_owned_manifest_devices() {
        let endpoint = endpoint();
        let mut rows = vec![Device {
            id: "12345".into(),
            node_id: "nStable12345".into(),
            name: endpoint.ts_fqdn.clone(),
            addresses: vec![endpoint.ipv4.to_string()],
            is_external: false,
        }];
        assert_eq!(
            select_devices(&rows, std::slice::from_ref(&endpoint)).expect("owned device"),
            vec!["12345"]
        );
        rows[0].is_external = true;
        assert!(select_devices(&rows, std::slice::from_ref(&endpoint)).is_err());
        rows[0].is_external = false;
        rows[0].addresses = vec!["100.64.9.9".into()];
        assert!(select_devices(&rows, std::slice::from_ref(&endpoint)).is_err());
        rows[0].addresses = vec![endpoint.ipv4.to_string()];
        rows[0].id = "../other".into();
        assert!(select_devices(&rows, std::slice::from_ref(&endpoint)).is_err());
    }
    #[test]
    fn a_member_device_is_found_by_either_id_and_must_carry_the_member_name() {
        let device = |id: &str, node_id: &str, name: &str, is_external: bool| Device {
            id: id.into(),
            node_id: node_id.into(),
            name: name.into(),
            addresses: vec!["100.64.0.2".into()],
            is_external,
        };
        let rows = vec![
            device("111", "nMember", "cinema-home-b.tail123.ts.net", false),
            device("222", "nOther", "laptop.tail123.ts.net", false),
            device("333", "nShared", "cinema-home-c.tail123.ts.net", true),
        ];
        assert_eq!(
            classify_device(&rows, "nMember", "cinema-home-b"),
            DeviceMatch::Named
        );
        assert_eq!(
            classify_device(&rows, "111", "cinema-home-b"),
            DeviceMatch::Named
        );
        assert_eq!(
            classify_device(&rows, "nMember", "cinema-home-c"),
            DeviceMatch::Other
        );
        assert_eq!(
            classify_device(&rows, "nOther", "cinema-home-b"),
            DeviceMatch::Other
        );
        assert_eq!(
            classify_device(&rows, "nShared", "cinema-home-c"),
            DeviceMatch::Other
        );
        assert_eq!(
            classify_device(&rows, "nGone", "cinema-home-b"),
            DeviceMatch::Absent
        );
        // A name that only starts with the member's name is someone else's.
        let rows = vec![device(
            "444",
            "nLonger",
            "cinema-home-b2.tail123.ts.net",
            false,
        )];
        assert_eq!(
            classify_device(&rows, "nLonger", "cinema-home-b"),
            DeviceMatch::Other
        );
    }
    #[test]
    fn external_invite_ids_cannot_escape_fixed_control_paths() {
        for id in [
            "",
            "../admin",
            "123?x=y",
            "https://other.invalid",
            "123/456",
            "123#x",
        ] {
            assert!(!good_id(id));
        }
        assert!(good_id("n123_CNTRL-456"));
    }
}

#[cfg(test)]
pub(crate) mod record_tests;
