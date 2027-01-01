//! Node-local incident projection: positive attribution, bounded memory, no control.
use axum::{
    body::Bytes,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use futures_util::{stream, StreamExt};
use plurx_core::{
    diagnostics::{strict_json, Component, Event, VERSION},
    domain::{MediaSessionRoute, PlaybackEvent, User},
};
use plurxd_cluster::cluster::calls::{deadline_after, PeerAuthMode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

mod history;
pub use history::incident_history;
pub(crate) const HISTORY_EVENT: &str = "server_diagnostic";

pub const PEER_PATH: &str = "/_internal/v1/diagnostic-snapshot";
const HISTORY_BYTES: usize = 2 * 1024 * 1024;
const PEER_BYTES: usize = 192 * 1024;
const JOB_BYTES: usize = 2 * 1024 * 1024;
type ReceiptNodes = BTreeMap<String, BTreeSet<String>>;
const RECEIPT_TTL: Duration = Duration::from_secs(86_400);
const JOB_TTL: Duration = Duration::from_secs(900);

struct Record {
    user: i64,
    at: i64,
    event: Event,
    bytes: usize,
    important: bool,
}
#[derive(Clone)]
struct Receipt {
    user: i64,
    correlation: String,
    node: String,
    end: Option<&'static str>,
    at: Instant,
}
struct History {
    rows: VecDeque<Record>,
    bytes: usize,
    receipts: VecDeque<Receipt>,
    losses: HashMap<i64, u64>,
}
struct Job {
    user: i64,
    generation: String,
    created: Instant,
    cancel: CancellationToken,
    result: Mutex<Option<Projection>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
struct Jobs {
    entries: HashMap<String, Arc<Job>>,
    starts: VecDeque<(i64, Instant)>,
}

/// Lives with the existing telemetry owner. Callbacks never await IO or locks.
pub struct Recorder {
    pub(crate) writer: OnceLock<std::sync::Weak<crate::telemetry::TelemetrySink>>,
    run: String,
    started: Instant,
    sequence: AtomicU64,
    dropped: AtomicU64,
    history: Mutex<History>,
    jobs: Mutex<Jobs>,
    publisher: OnceLock<crate::diagnostics_delivery::Publisher>,
}
impl Default for Recorder {
    fn default() -> Self {
        Self {
            writer: OnceLock::new(),
            publisher: OnceLock::new(),
            run: uuid::Uuid::new_v4().to_string(),
            started: Instant::now(),
            sequence: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            history: Mutex::new(History {
                rows: VecDeque::new(),
                bytes: 0,
                receipts: VecDeque::new(),
                losses: HashMap::new(),
            }),
            jobs: Mutex::new(Jobs {
                entries: HashMap::new(),
                starts: VecDeque::new(),
            }),
        }
    }
}
// Only typed durable decisions and the local producer's final teardown
// enter the report. In particular, a 410 by itself never implies expiry.
fn terminal_cause(reason: Option<&str>) -> &'static str {
    match reason {
        Some("deleted") => "client_release",
        Some("superseded") => "superseded",
        Some("admin_stop") => "admin_stop",
        Some("revoked") => "revoked",
        Some("replaced") => "replaced",
        Some("authority_fenced") => "authority_fenced",
        Some("control_expired") => "control_expired",
        Some("startup_expired") => "startup_expired",
        Some("pause_expired") => "pause_expired",
        _ => "unknown",
    }
}

fn valid_labels(primary: Option<&String>, related: &[String]) -> bool {
    related.len() <= 7
        && (related.is_empty() || primary.is_some())
        && primary.into_iter().chain(related).all(|s| {
            s.len() == 66
                && s.starts_with("s-")
                && s[2..]
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
}

fn generation(user: &User) -> String {
    hex::encode(Sha256::digest(user.password_hash.as_bytes()))
}
fn unix_ms() -> i64 {
    crate::clock::clock_ms()
}
fn date(at: i64) -> String {
    chrono::DateTime::from_timestamp_millis(at)
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

impl Recorder {
    pub fn configure_publisher(&self, config: plurx_core::config::SupportConfig) {
        let _ = self
            .publisher
            .set(crate::diagnostics_delivery::Publisher::new(config));
    }
    pub fn publisher(&self) -> Option<&crate::diagnostics_delivery::Publisher> {
        self.publisher.get()
    }
    pub fn observe(&self, raw: &PlaybackEvent) {
        let Some(user) = raw.user_id.filter(|id| *id > 0) else {
            return;
        };
        // A start refused before it had a session says nothing here that its
        // client's own report does not, and would count as a producer event.
        if raw.event == "start_attempt" && raw.session_id.is_none() {
            return;
        }
        let mut facts = BTreeMap::new();
        if let Some(ms) = raw.ms.filter(|n| (0..=604_800_000).contains(n)) {
            facts.insert("duration_ms".into(), ms.into());
        }
        if let Some(height) = raw.height.filter(|n| (0..=16_384).contains(n)) {
            facts.insert("height".into(), height.into());
        }
        if let Some(mode) = raw
            .method
            .as_deref()
            .filter(|s| ["direct", "remux", "transcode"].contains(s))
        {
            facts.insert("mode".into(), mode.into());
        }
        // Session fields supplied by client beacons are evidence only. They
        // never create ownership receipts or choose peers.
        if let Some(session) = raw.session_id.as_deref().filter(|s| s.len() <= 256) {
            let safe = if session.starts_with("s-")
                && session.len() == 66
                && session[2..]
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                session.to_owned()
            } else {
                crate::session_correlation::session_log_id(session)
            };
            facts.insert("correlation".into(), safe.into());
        }
        let (kind, state) = match raw.event.as_str() {
            "session_start" => ("state", Some("starting")),
            "stall" => ("state", Some("stalled")),
            "stall_end" | "stall_recovery" => ("state", Some("recovered")),
            "suspend" => ("state", Some("paused")),
            "resume" => ("state", Some("playing")),
            "control_terminal" => ("terminal", Some("stopped")),
            "ttff" => ("sample", None),
            _ if raw.level.as_deref() == Some("error") => ("error", Some("failed")),
            _ => ("sample", None),
        };
        if let Some(state) = state {
            facts.insert("state".into(), state.into());
        }
        self.project(user, false, raw.at_unix_ms, "producer", kind, facts);
    }

    fn project(
        &self,
        user: i64,
        persist: bool,
        at: i64,
        domain: &str,
        kind: &str,
        facts: BTreeMap<String, serde_json::Value>,
    ) {
        let event = Event {
            run_id: self.run.clone(),
            sequence: self.sequence.fetch_add(1, Ordering::Relaxed).to_string(),
            utc: date(at),
            elapsed_ms: self.started.elapsed().as_millis().min(604_800_000) as u32,
            domain: domain.into(),
            kind: kind.into(),
            facts,
        };
        if event.validate().is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if persist {
            if let Some(writer) = self.writer.get().and_then(std::sync::Weak::upgrade) {
                if let Some(row) = history::server_row(user, at, &event) {
                    crate::telemetry::enqueue_report(&writer, row);
                }
            }
        }
        let bytes = serde_json::to_vec(&event)
            .map(|v| v.len() + 1)
            .unwrap_or(2049);
        let Ok(mut history) = self.history.try_lock() else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let important = kind != "sample";
        let now = unix_ms();
        while history
            .rows
            .front()
            .is_some_and(|r| now.saturating_sub(r.at) > 600_000)
        {
            if let Some(r) = history.rows.pop_front() {
                history.bytes = history.bytes.saturating_sub(r.bytes);
            }
        }
        // Preserve a fifth of count capacity for actions/errors/terminals.
        while history.rows.len() >= if important { 10_000 } else { 8_000 }
            || history.bytes + bytes > HISTORY_BYTES
        {
            let index = history.rows.iter().position(|r| !r.important).unwrap_or(0);
            if let Some(r) = history.rows.remove(index) {
                history.bytes = history.bytes.saturating_sub(r.bytes);
                if history.losses.len() < 4096 || history.losses.contains_key(&r.user) {
                    let count = history.losses.entry(r.user).or_default();
                    *count = count.saturating_add(1);
                }
                self.dropped.fetch_add(1, Ordering::Relaxed);
            } else {
                break;
            }
        }
        history.bytes += bytes;
        history.rows.push_back(Record {
            user,
            at,
            event,
            bytes,
            important,
        });
    }
    fn receipt_owner(&self, correlation: &str) -> Option<i64> {
        let Ok(h) = self.history.try_lock() else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        let mut owners = h
            .receipts
            .iter()
            .filter(|r| r.correlation == correlation && r.at.elapsed() < RECEIPT_TTL)
            .map(|r| r.user);
        let user = owners.next()?;
        if owners.any(|other| other != user) {
            return None;
        }
        Some(user)
    }

    /// The VOD finalizer can observe a local expiry or fencing decision
    /// before an ended route is visible. Its lifecycle row has no user ID.
    /// Match a retained server receipt, never a label supplied by a beacon.
    pub fn producer_ended(&self, session: &str, reason: &'static str) {
        let correlation = crate::session_correlation::session_log_id(session);
        if let Some(user) = self.receipt_owner(&correlation) {
            self.terminal(user, correlation, terminal_cause(Some(reason)));
        }
    }

    fn terminal(&self, user: i64, correlation: String, cause: &'static str) {
        self.project(
            user,
            true,
            unix_ms(),
            "producer",
            "terminal",
            BTreeMap::from([
                ("correlation".into(), correlation.into()),
                ("state".into(), "stopped".into()),
                ("terminal_cause".into(), cause.into()),
            ]),
        );
    }

    /// The session path is a capability, not a user identity. Only an
    /// unambiguous, still-retained server receipt can attribute a refusal.
    pub fn playback_refusal(
        &self,
        session: &str,
        method: &str,
        status: u16,
        code: Option<&str>,
        elapsed: Duration,
    ) {
        if !(400..=599).contains(&status) || session.is_empty() || session.len() > 256 {
            return;
        }
        let correlation = crate::session_correlation::session_log_id(session);
        let Some(user) = self.receipt_owner(&correlation) else {
            return;
        };
        let code = match code {
            Some(value) if plurx_core::diagnostics::api_error_code(value) => value,
            Some(_) => "unlisted",
            None => "untyped",
        };
        let facts = BTreeMap::from([
            ("correlation".into(), correlation.into()),
            ("route".into(), "playback".into()),
            ("method".into(), method.into()),
            ("status".into(), status.into()),
            (
                "duration_ms".into(),
                (elapsed.as_millis().min(604_800_000) as u64).into(),
            ),
            ("code".into(), code.into()),
        ]);
        self.project(user, true, unix_ms(), "network", "request", facts);
    }

    pub fn route(&self, route: &MediaSessionRoute) {
        let Some(user) = route.principal.local_user_id() else {
            return;
        };
        if route.owner_node_id.is_empty() || route.owner_node_id.len() > 256 {
            return;
        }
        let correlation = crate::session_correlation::session_log_id(&route.session_id);
        let Ok(mut h) = self.history.try_lock() else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let end =
            (route.state == "ended").then(|| terminal_cause(route.terminal_reason.as_deref()));
        let mut previous = None;
        h.receipts.retain(|r| {
            if r.at.elapsed() >= RECEIPT_TTL {
                return false;
            }
            if r.user == user && r.correlation == correlation && r.node == route.owner_node_id {
                previous = Some(r.end);
                return false;
            }
            true
        });
        if h.receipts.len() >= 4096 {
            h.receipts.pop_front();
        }
        h.receipts.push_back(Receipt {
            user,
            correlation: correlation.clone(),
            node: route.owner_node_id.clone(),
            end,
            at: Instant::now(),
        });
        drop(h);
        // Cache refreshes are frequent. Record only first observation or a
        // change, and never copy the durable reason, owner or recipe as text.
        if previous == Some(end) {
            return;
        }
        if let Some(cause) = end {
            self.terminal(user, correlation, cause);
        } else {
            self.project(
                user,
                true,
                unix_ms(),
                "producer",
                "state",
                BTreeMap::from([
                    ("correlation".into(), correlation.into()),
                    ("state".into(), "starting".into()),
                ]),
            );
        }
    }
    fn receipt_nodes(
        &self,
        user: i64,
        correlation: Option<&str>,
        related: &[String],
    ) -> Result<ReceiptNodes, StatusCode> {
        let h = self
            .history
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let mut nodes = ReceiptNodes::new();
        for receipt in h
            .receipts
            .iter()
            .filter(|r| r.user == user && r.at.elapsed() < RECEIPT_TTL)
        {
            if correlation
                .is_none_or(|s| s == receipt.correlation || related.contains(&receipt.correlation))
            {
                let labels = nodes.entry(receipt.node.clone()).or_default();
                if correlation.is_some() {
                    labels.insert(receipt.correlation.clone());
                }
            }
        }
        if correlation.is_some() && nodes.is_empty() {
            Err(StatusCode::NOT_FOUND)
        } else {
            Ok(nodes)
        }
    }
    fn local(&self, scope: &PeerScope, budget: usize) -> Result<Projection, StatusCode> {
        let h = self
            .history
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        // Recheck each label independently under the same lock as the rows.
        // A valid session must never authorize a second client-supplied label.
        let mut allowed = BTreeSet::new();
        let requested = scope
            .correlation
            .iter()
            .chain(&scope.related)
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        if !requested.is_empty() {
            for receipt in &h.receipts {
                if receipt.user == scope.user_id
                    && receipt.at.elapsed() < RECEIPT_TTL
                    && requested.contains(receipt.correlation.as_str())
                {
                    allowed.insert(receipt.correlation.as_str());
                }
            }
            if allowed.is_empty() {
                return Err(StatusCode::NOT_FOUND);
            }
        }
        let incomplete = requested.len() != allowed.len();
        let matches = h
            .rows
            .iter()
            .rev()
            .filter(|r| {
                r.user == scope.user_id
                    && r.at >= scope.since_ms
                    && r.at <= scope.until_ms
                    && (requested.is_empty()
                        || r.event
                            .facts
                            .get("correlation")
                            .and_then(|v| v.as_str())
                            .is_some_and(|s| allowed.contains(s)))
            })
            .collect::<Vec<_>>();
        // Samples after a reconnect must not push the original refusal out
        // of the result. Restore recorder order after reserving the evidence.
        // Reserve space for the envelope and node aliases. Do not drop a
        // worker's entire projection because its samples exceed the RPC cap.
        let mut remaining = budget.saturating_sub(2048);
        let mut events = Vec::new();
        for row in matches
            .iter()
            .filter(|r| r.important)
            .chain(matches.iter().filter(|r| !r.important))
            .take(2000)
        {
            let Some(left) = remaining.checked_sub(row.bytes + 24) else {
                break;
            };
            let mut event = row.event.clone();
            // Older v1 readers reject the entire projection on an unknown fact.
            if !scope.include_terminal_cause {
                event.facts.remove("terminal_cause");
            }
            events.push(event);
            remaining = left;
        }
        let omitted = matches.len() - events.len();
        let truncated = omitted > 0;
        let incomplete = incomplete || truncated || events.is_empty();
        let losses = h.losses.get(&scope.user_id).copied().unwrap_or(0);
        drop(h);
        events.sort_by_key(|e| e.sequence.parse::<u64>().unwrap_or(0));
        Ok(Projection {
            version: VERSION.into(),
            state: if incomplete { "partial" } else { "complete" }.into(),
            events,
            components: vec![Component {
                name: "server".into(),
                state: if incomplete { "partial" } else { "complete" }.into(),
                reason: incomplete.then(|| {
                    if truncated {
                        "overflow"
                    } else {
                        "context_unavailable"
                    }
                    .into()
                }),
            }],
            dropped_events: losses.saturating_add(omitted as u64).to_string(),
        })
    }
    fn cleanup(jobs: &mut Jobs) {
        jobs.entries.retain(|_, j| j.created.elapsed() < JOB_TTL);
        jobs.starts
            .retain(|(_, at)| at.elapsed() < Duration::from_secs(300));
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PeerScope {
    user_id: i64,
    generation: String,
    since_ms: i64,
    until_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    correlation: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    related: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    include_terminal_cause: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Projection {
    version: String,
    state: String,
    events: Vec<Event>,
    components: Vec<Component>,
    dropped_events: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    incident_at_ms: i64,
    window_ms: u32,
    #[serde(default)]
    include_system: bool,
    #[serde(default)]
    correlation: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    related: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    include_terminal_cause: bool,
}

pub fn private(value: impl IntoResponse) -> Response {
    let mut r = value.into_response();
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    r
}

#[async_trait::async_trait]
pub trait SnapshotTranscode: Send + Sync {
    async fn usage(&self) -> ((usize, usize), usize);
}

pub struct SnapshotDeps {
    pub store: Arc<dyn plurx_core::store::Store>,
    pub cluster: plurxd_cluster::cluster::Cluster,
    pub node_id: String,
    pub shutdown: CancellationToken,
    pub transcode: Arc<dyn SnapshotTranscode>,
    /// Identity of the running daemon, supplied by its composition layer.
    pub app_version: &'static str,
    pub build: &'static str,
}

pub fn snapshot_capabilities(recorder: Arc<Recorder>) -> Response {
    let support = recorder
        .publisher()
        .map(|p| p.capabilities())
        .unwrap_or_else(|| serde_json::json!({"configured":false}));
    private(Json(
        serde_json::json!({"version":VERSION,"snapshots":true,"server_time_ms":unix_ms(),"max_window_ms":600000,"support":support}),
    ))
}
pub fn create_snapshot(
    user: User,
    state: SnapshotDeps,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let request: Request =
        serde_json::from_value(strict_json(&body, 16 * 1024).map_err(|_| StatusCode::BAD_REQUEST)?)
            .map_err(|_| StatusCode::BAD_REQUEST)?;
    if request.window_ms > 600_000
        || request.incident_at_ms > unix_ms() + 120_000
        || request.incident_at_ms < unix_ms() - 900_000
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    if request.include_system && !user.is_admin {
        return Err(StatusCode::FORBIDDEN);
    }
    if !valid_labels(request.correlation.as_ref(), &request.related) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let recorder = crate::telemetry::diagnostics(Arc::clone(&state.store));
    let scope = PeerScope {
        user_id: user.id,
        generation: generation(&user),
        since_ms: request
            .incident_at_ms
            .saturating_sub(i64::from(request.window_ms)),
        until_ms: request.incident_at_ms,
        correlation: request.correlation,
        related: request.related,
        include_terminal_cause: request.include_terminal_cause,
    };
    let nodes = recorder.receipt_nodes(user.id, scope.correlation.as_deref(), &scope.related);
    let id = uuid::Uuid::new_v4().to_string();
    let job = Arc::new(Job {
        user: user.id,
        generation: scope.generation.clone(),
        created: Instant::now(),
        cancel: state.shutdown.child_token(),
        result: Mutex::new(None),
    });
    {
        let mut jobs = recorder
            .jobs
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        Recorder::cleanup(&mut jobs);
        if jobs.starts.len() >= 4096
            || jobs.entries.len() >= 32
            || jobs.entries.values().filter(|j| j.user == user.id).count() >= 2
            || jobs.starts.iter().filter(|(id, _)| *id == user.id).count() >= 3
        {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        jobs.starts.push_back((user.id, Instant::now()));
        jobs.entries.insert(id.clone(), Arc::clone(&job));
    }
    // The snapshot owner enforces physical retention even if no caller polls.
    let expiry_recorder = Arc::downgrade(&recorder);
    let expiry_job = Arc::clone(&job);
    let expiry_id = id.clone();
    tokio::spawn(async move {
        tokio::select! {
            _=tokio::time::sleep(JOB_TTL)=>{},
            _=expiry_job.cancel.cancelled()=>{},
        }
        expiry_job.cancel.cancel();
        if let Ok(mut result) = expiry_job.result.lock() {
            result.take();
        }
        if let Some(recorder) = expiry_recorder.upgrade() {
            if let Ok(mut jobs) = recorder.jobs.lock() {
                jobs.entries.remove(&expiry_id);
            }
        }
    });
    // Every peer future belongs to this task and is dropped on cancel/deadline.
    // No temporary files are needed, so ENOSPC cannot erase the local capture.
    tokio::spawn(async move {
        let collect = collect(&state, &recorder, &scope, nodes, request.include_system);
        let result = tokio::select! {
            _=job.cancel.cancelled()=>None,
            r=tokio::time::timeout(Duration::from_secs(5),collect)=>Some(r.unwrap_or_else(|_| unavailable("timeout"))),
        };
        if let Some(result) = result {
            if let Ok(mut slot) = job.result.lock() {
                if !job.cancel.is_cancelled() {
                    *slot = Some(result);
                }
            }
        }
    });
    Ok(private((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({"id":id,"state":"pending","expires_in_ms":900000})),
    )))
}
fn unavailable(reason: &str) -> Projection {
    Projection {
        version: VERSION.into(),
        state: "unavailable".into(),
        events: Vec::new(),
        components: vec![Component {
            name: "server".into(),
            state: "unavailable".into(),
            reason: Some(reason.into()),
        }],
        dropped_events: "0".into(),
    }
}
async fn collect(
    state: &SnapshotDeps,
    recorder: &Recorder,
    scope: &PeerScope,
    nodes: Result<ReceiptNodes, StatusCode>,
    include_system: bool,
) -> Projection {
    let Ok(nodes) = nodes else {
        return unavailable("context_unavailable");
    };
    let mut result = recorder
        .local(scope, JOB_BYTES)
        .unwrap_or_else(|_| unavailable("context_unavailable"));
    let remote = nodes
        .keys()
        .filter(|n| *n != &state.node_id)
        .take(7)
        .cloned()
        .collect::<BTreeSet<_>>();
    let omitted = nodes.len() - usize::from(nodes.contains_key(&state.node_id)) > remote.len();
    let peers = state.cluster.voter_targets().await.unwrap_or_default();
    let transport = state.cluster.calls();
    let requests: Vec<_> = remote
        .iter()
        .cloned()
        .enumerate()
        .map(|(index, node)| {
            let peer = peers.iter().find(|p| p.node_id == node).cloned();
            let transport = transport.clone();
            // A prior session can belong to a different worker. Forward only
            // the labels attributed to this node, preserving the primary
            // when possible and the legacy shape for single-session peers.
            let mut scope = scope.clone();
            if scope.correlation.is_some() {
                let mut labels = scope
                    .correlation
                    .iter()
                    .chain(&scope.related)
                    .filter(|s| nodes[&node].contains(*s))
                    .cloned();
                let primary = labels.next();
                let related = labels.collect();
                scope.correlation = primary;
                scope.related = related;
            }
            async move {
                let peer = peer?;
                let base = peer.http_base?;
                let deadline = deadline_after(Duration::from_secs(2));
                let mut legacy = false;
                let answer = loop {
                    let answer = transport
                        .request(
                            &peer.node_id,
                            &base,
                            reqwest::Method::POST,
                            PEER_PATH,
                            serde_json::to_vec(&scope).ok()?,
                            deadline,
                            PEER_BYTES,
                            PeerAuthMode::ExactRequestAndMemberResponse,
                        )
                        .await
                        .ok()?;
                    if answer.status.is_success() {
                        break answer;
                    }
                    if answer.status != StatusCode::BAD_REQUEST
                        || (scope.related.is_empty() && !scope.include_terminal_cause)
                    {
                        return None;
                    }
                    // A worker from before multi-session reports accepts the
                    // primary only. The retry shares the original deadline.
                    scope.related.clear();
                    scope.include_terminal_cause = false;
                    legacy = true;
                };
                let value = strict_json(&answer.body, PEER_BYTES).ok()?;
                let mut projection: Projection = serde_json::from_value(value).ok()?;
                if projection.version != VERSION || projection.events.len() > 2000 {
                    return None;
                }
                for event in &mut projection.events {
                    if let Some(primary) = &scope.correlation {
                        let label = event.facts.get("correlation")?.as_str()?;
                        if label != primary && !scope.related.iter().any(|s| s == label) {
                            return None;
                        }
                    }
                    event.validate().ok()?;
                    if !scope.include_terminal_cause {
                        event.facts.remove("terminal_cause");
                    }
                    event
                        .facts
                        .insert("node".into(), format!("node-{}", index + 2).into());
                }
                if legacy && projection.state == "complete" {
                    projection.state = "partial".into();
                    projection.components.clear();
                }
                Some(projection)
            }
        })
        .collect();
    let futures = stream::iter(requests).buffer_unordered(4);
    futures_util::pin_mut!(futures);
    let mut missing = false;
    let mut partial = None;
    while let Some(peer) = futures.next().await {
        if let Some(peer) = peer {
            if peer.state != "complete" {
                let overflow = peer
                    .components
                    .iter()
                    .any(|c| c.reason.as_deref() == Some("overflow"));
                if overflow {
                    partial = Some("overflow");
                } else {
                    partial.get_or_insert("context_unavailable");
                }
            }
            if let (Ok(local), Ok(dropped)) = (
                result.dropped_events.parse::<u64>(),
                peer.dropped_events.parse::<u64>(),
            ) {
                result.dropped_events = local.saturating_add(dropped).to_string();
            }
            result.events.extend(peer.events);
        } else {
            missing = true;
        }
    }
    if missing || omitted || partial.is_some() {
        result.state = "partial".into();
        result.components.push(Component {
            name: "workers".into(),
            state: "partial".into(),
            reason: Some(
                if omitted {
                    "node_limit"
                } else if missing {
                    "peer_unavailable"
                } else {
                    partial.unwrap_or("context_unavailable")
                }
                .into(),
            ),
        });
    } else {
        result.components.push(Component {
            name: "workers".into(),
            state: if remote.is_empty() {
                "unavailable"
            } else {
                "complete"
            }
            .into(),
            reason: remote.is_empty().then(|| "not_requested".into()),
        });
    }
    if include_system {
        // Deliberately typed, bounded system facts. General/cluster log text
        // stays behind the existing independent administrator export API.
        let mut facts = BTreeMap::new();
        let ((slots, maximum), active) = state.transcode.usage().await;
        facts.insert(
            "active_producers".into(),
            (active as u64).min(604_800_000).into(),
        );
        facts.insert("hw_slots".into(), (slots as u64).min(604_800_000).into());
        facts.insert("hw_max".into(), (maximum as u64).min(604_800_000).into());
        facts.insert("app_version".into(), state.app_version.into());
        facts.insert("build".into(), state.build.into());
        facts.insert("phase".into(), "readiness".into());
        facts.insert("observed".into(), state.cluster.ready().into());
        result.events.push(Event {
            run_id: recorder.run.clone(),
            sequence: recorder
                .sequence
                .fetch_add(1, Ordering::Relaxed)
                .to_string(),
            utc: date(unix_ms()),
            elapsed_ms: recorder.started.elapsed().as_millis().min(604_800_000) as u32,
            domain: "coverage".into(),
            kind: "availability".into(),
            facts,
        });
    }
    while serde_json::to_vec(&result)
        .map(|v| v.len() > JOB_BYTES)
        .unwrap_or(true)
    {
        let dropped = if let Some(index) = result.events.iter().position(|e| e.kind == "sample") {
            Some(result.events.remove(index))
        } else if result.events.is_empty() {
            None
        } else {
            Some(result.events.remove(0))
        };
        if dropped.is_none() {
            return unavailable("overflow");
        }
        result.state = "partial".into();
        if !result
            .components
            .iter()
            .any(|c| c.reason.as_deref() == Some("overflow"))
        {
            if let Some(component) = result.components.iter_mut().find(|c| c.name == "server") {
                component.state = "partial".into();
                component.reason = Some("overflow".into());
            }
        }
    }
    result
}
fn owned_job(recorder: &Recorder, user: &User, id: &str) -> Result<Arc<Job>, StatusCode> {
    let mut jobs = recorder
        .jobs
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Recorder::cleanup(&mut jobs);
    let job = jobs.entries.get(id).ok_or(StatusCode::NOT_FOUND)?;
    if job.user != user.id || job.generation != generation(user) {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Arc::clone(job))
}
pub fn read_snapshot(
    user: User,
    recorder: Arc<Recorder>,
    id: String,
) -> Result<Response, StatusCode> {
    let job = owned_job(&recorder, &user, &id)?;
    let slot = job
        .result
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(private(match slot.as_ref() {
        Some(value) => {
            Json(serde_json::to_value(value).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?)
        }
        None => Json(serde_json::json!({"version":VERSION,"state":"pending"})),
    }))
}
pub fn erase_snapshot(
    user: User,
    recorder: Arc<Recorder>,
    id: String,
) -> Result<Response, StatusCode> {
    let job = owned_job(&recorder, &user, &id)?;
    job.cancel.cancel();
    recorder
        .jobs
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .entries
        .remove(&id);
    Ok(private(StatusCode::NO_CONTENT))
}
pub async fn peer_snapshot(
    store: Arc<dyn plurx_core::store::Store>,
    body: Bytes,
) -> Result<Vec<u8>, StatusCode> {
    let scope: PeerScope =
        serde_json::from_value(strict_json(&body, 16 * 1024).map_err(|_| StatusCode::BAD_REQUEST)?)
            .map_err(|_| StatusCode::BAD_REQUEST)?;
    if scope.user_id <= 0
        || !valid_labels(scope.correlation.as_ref(), &scope.related)
        || scope.until_ms < scope.since_ms
        || scope.until_ms - scope.since_ms > 600_000
        || scope.until_ms > unix_ms() + 120_000
        || scope.since_ms < unix_ms() - 900_000
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let user = store
        .get_user(scope.user_id)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if generation(&user) != scope.generation {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let recorder = crate::telemetry::diagnostics(store);
    let projection = recorder.local(&scope, PEER_BYTES)?;
    let bytes = serde_json::to_vec(&projection).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if bytes.len() > PEER_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_known_session_causes_enter_the_report() {
        for cause in [
            "superseded",
            "admin_stop",
            "revoked",
            "replaced",
            "authority_fenced",
            "control_expired",
            "startup_expired",
            "pause_expired",
        ] {
            assert_eq!(terminal_cause(Some(cause)), cause);
        }
        assert_eq!(terminal_cause(Some("deleted")), "client_release");
        assert_eq!(
            terminal_cause(Some("/viewer/private?token=SECRET")),
            "unknown"
        );
        assert_eq!(terminal_cause(None), "unknown");
    }
    #[test]
    fn positively_attributed_projection_never_releases_another_users_events_or_arbitrary_text() {
        let recorder = Recorder::default();
        let since_ms = unix_ms();
        for user in [1, 2] {
            let raw = PlaybackEvent {
                id: 0,
                at_unix_ms: unix_ms(),
                user_id: Some(user),
                session_id: None,
                file_id: None,
                event: "stall".into(),
                level: None,
                method: Some("transcode".into()),
                encoder: None,
                height: None,
                ms: Some(user),
                runway_ds: None,
                bandwidth_kbps: None,
                speed_recent: None,
                ahead_seconds: None,
                suspended: None,
                hold_reason: None,
                delivered_bps: None,
                readrate: None,
                detail: Some("CANARY_SECRET_/home/private?token=x".into()),
                attempt: None,
                reason: None,
                ua: None,
                extra: None,
            };
            recorder.observe(&raw);
        }
        let scope = PeerScope {
            user_id: 1,
            generation: "internal".into(),
            since_ms,
            until_ms: unix_ms(),
            correlation: None,
            related: Vec::new(),
            include_terminal_cause: false,
        };
        let result = recorder.local(&scope, JOB_BYTES).expect("own projection");
        assert_eq!(result.events.len(), 1);
        assert_eq!(result.events[0].facts["duration_ms"], 1);
        assert!(!serde_json::to_string(&result)
            .expect("JSON")
            .contains("CANARY"));
        let mut forged = scope;
        forged.correlation = Some(format!("s-{}", "0".repeat(64)));
        assert!(recorder.local(&forged, JOB_BYTES).is_err());
    }
}

/// Keep private recorder assertions with the state they inspect. The daemon
/// fixture owns the HTTP requests, users, and SQLite-backed store.
#[cfg(any(test, feature = "test-support"))]
pub mod snapshot_support {
    use super::*;

    pub const JOB_BYTES: usize = super::JOB_BYTES;

    pub fn unix_ms() -> i64 {
        super::unix_ms()
    }

    // Keep the job alive across deletion, so Drop cannot satisfy the check.
    pub struct RetainedJob(Arc<Job>);
    impl RetainedJob {
        pub fn is_cancelled(&self) -> bool {
            self.0.cancel.is_cancelled()
        }
    }

    pub fn assert_expiry(user: &User, other: &User) {
        let expired = Arc::new(Job {
            user: user.id,
            generation: generation(user),
            created: Instant::now() - JOB_TTL - Duration::from_secs(1),
            cancel: CancellationToken::new(),
            result: Mutex::new(None),
        });
        let token = expired.cancel.clone();
        let mut jobs = Jobs {
            entries: HashMap::from([("expired".into(), expired)]),
            starts: VecDeque::from([
                (user.id, Instant::now() - Duration::from_secs(301)),
                (other.id, Instant::now()),
            ]),
        };
        Recorder::cleanup(&mut jobs);
        assert!(jobs.entries.is_empty());
        assert!(token.is_cancelled());
        assert_eq!(jobs.starts.len(), 1);
    }

    impl Recorder {
        pub fn retain_job(&self, user: &User, id: &str) -> RetainedJob {
            RetainedJob(owned_job(self, user, id).expect("retained exact owner"))
        }
        pub fn jobs_empty(&self) -> bool {
            self.jobs.lock().expect("jobs").entries.is_empty()
        }
        pub fn snapshot_ids(&self) -> Vec<String> {
            self.jobs
                .lock()
                .expect("jobs")
                .entries
                .keys()
                .cloned()
                .collect()
        }
        pub fn history_len(&self) -> usize {
            self.history.lock().expect("history").rows.len()
        }
        pub fn assert_receipt_isolation(
            &self,
            user: &User,
            other: &User,
            correlation: &str,
            route: &MediaSessionRoute,
        ) {
            assert_eq!(
                self.receipt_nodes(user.id, Some(correlation), &[])
                    .expect_err("beacon is not ownership"),
                StatusCode::NOT_FOUND
            );
            self.route(route);
            self.route(route);
            assert_eq!(
                self.history.lock().expect("history").receipts.len(),
                1,
                "repeated durable observation is deduplicated"
            );
            assert!(self
                .receipt_nodes(other.id, Some(correlation), &[])
                .is_err());
        }
        pub fn assert_pressure_projection(&self, user: &User) {
            let scope = PeerScope {
                user_id: user.id,
                generation: generation(user),
                since_ms: unix_ms() - 1000,
                until_ms: unix_ms() + 1000,
                correlation: None,
                related: Vec::new(),
                include_terminal_cause: false,
            };
            {
                let h = self.history.lock().expect("history");
                assert!(h.bytes <= HISTORY_BYTES);
                assert!(h.rows.len() <= 8000);
                assert!(h.rows.iter().any(|r| r.important));
                assert!(h.losses[&user.id] > 0);
            }
            let projection = self
                .local(&scope, JOB_BYTES)
                .expect("bounded local projection");
            let worker = self.local(&scope, PEER_BYTES).expect("bounded worker");
            assert!(serde_json::to_vec(&worker).expect("projection").len() <= PEER_BYTES);
            assert!(worker.events.iter().any(|e| e.kind == "terminal"));
            assert!(projection.events.len() <= 2000);
            assert!(projection.events.iter().any(|e| e.kind == "terminal"));
            assert_eq!(projection.components[0].reason.as_deref(), Some("overflow"));
            assert_ne!(projection.dropped_events, "0");
            let before = self.dropped.load(Ordering::Relaxed);
            self.observe(&PlaybackEvent {
                user_id: None,
                ..Default::default()
            });
            assert_eq!(
                self.dropped.load(Ordering::Relaxed),
                before,
                "unattributed events never enter history"
            );
        }
    }
}
