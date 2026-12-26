//! Two-node adaptive placement (clock split plan §7).
//!
//! One process cannot show that a create admitted on node A is prepared and
//! adopted by node B under a cross-node grant, nor that the grant-time
//! cluster-clock policy sends a create back to A when it cannot be proved.
//! Each node advertises its HTTP base through a forwarding proxy, so the test
//! can stop one direction of clock probes and count the adaptive control
//! requests that actually reached B.
//!
//! The ingress cannot be put in maintenance to withhold its own quote:
//! maintenance refuses the create itself at A's front door. The test instead
//! controls only B's advisory I/O and speed measurements in its forwarding
//! proxy, then waits for A's own diagnostics to rank the genuinely eligible B
//! first. Clock, identity, capacity and adaptive control messages are real.
//! This is placement/ownership evidence, not a performance measurement.
//!
//! Two tests share that cluster:
//!
//! - `two_voters_share_an_index_follow_clock_evidence_and_serve_a_create` runs
//!   on any Unix host with FFmpeg and is part of `make cluster-daemon-check`.
//!   It proves everything up to the placement decision, not the decision.
//! - `adaptive_create_places_on_a_peer_...` proves the decision and is ignored
//!   by default. Only Linux publishes the worker quote it needs, and on x86-64
//!   GNU a worker quotes only from its own clean delegated cgroup v2 root as a
//!   non-root user with `clone3` and Landlock ABI 6. A default container has
//!   none of these. Run on a host without them, it fails and says what is
//!   missing.
//!
//! Neither test skips. `PLURX_FFMPEG` names the encoder both daemons and the
//! fixture generator use; unset, all three use `ffmpeg` from `PATH`, and
//! without one the tests fail.

// A test, never a daemon child: the launcher rule in clippy.toml is for
// production code.
#![allow(clippy::disallowed_methods)]
#![cfg(unix)]

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, Permissions};
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use plurx_core::store::SqliteStore;
use serde_json::{json, Value};
use tokio::net::TcpListener as TokioTcpListener;
use tokio_util::sync::CancellationToken;

const CLOCK_PATH: &str = "/_internal/v1/clock";
const PREPARE_PATH: &str = "/internal/cluster/media/adaptive-attempts/prepare";
const ADOPT_PATH: &str = "/internal/cluster/media/adaptive-attempts/adopt";
const CANCEL_PATH: &str = "/internal/cluster/media/adaptive-attempts/cancel";
const SNAPSHOT_PATH: &str = "/internal/v1/media/snapshot";
const OFFERS_PATH: &str = "/internal/v1/media/offers";
const RESPONSE_SIGNATURE_HEADER: &str = "x-plurx-response-signature";
#[cfg(target_os = "linux")]
const START_PATH: &str = "/internal/cluster/media/sessions/start";
// Canonical ladder rungs. Arbitrary requested heights can resolve to the same
// rendition key, so distinct wire heights do not establish distinct owners.
const HEIGHTS: [i64; 3] = [240, 360, 480];

// ---------------------------------------------------------------------------
// Daemon harness, copied from cluster_activity.rs: integration tests are
// separate crates.
// ---------------------------------------------------------------------------

fn canonical_tempdir() -> tempfile::TempDir {
    let root =
        std::fs::canonicalize(std::env::temp_dir()).expect("canonical system temporary directory");
    tempfile::tempdir_in(root).expect("two-node adaptive root")
}

struct ReservedPort {
    listener: Option<TcpListener>,
    port: u16,
}

impl ReservedPort {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("reserve test port");
        let port = listener.local_addr().expect("reserved test port").port();
        Self {
            listener: Some(listener),
            port,
        }
    }

    fn release(&mut self) {
        drop(self.listener.take());
    }
}

fn toml_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

struct Daemon {
    child: Child,
    log: PathBuf,
}

impl Daemon {
    fn spawn(
        config: &Path,
        log: PathBuf,
        hostname: &str,
        encoder: &str,
        native_root: Option<&Path>,
    ) -> Self {
        Self::spawn_configured(config, log, hostname, |command| {
            command.env("PLURX_HWACCEL", encoder);
            if let Some(root) = native_root {
                command
                    .env("PLURX_NATIVE_CGROUP_ROOT", root)
                    .env_remove("PLURX_NATIVE_CGROUP_LEAF_LIMITS");
            }
        })
    }

    fn spawn_configured(
        config: &Path,
        log: PathBuf,
        hostname: &str,
        configure: impl FnOnce(&mut Command),
    ) -> Self {
        let output = File::create(&log).expect("daemon log");
        let errors = output.try_clone().expect("clone daemon log");
        let mut command = Command::new(env!("CARGO_BIN_EXE_plurxd"));
        command
            .args(["--config", config.to_str().expect("config path"), "run"])
            .env("NO_COLOR", "1")
            .env("PLURX_NODE_HOSTNAME", hostname)
            .env("PLURX_HWACCEL", "software")
            .env(
                "PLURX_LOG",
                concat!(
                    "info,plurxd::http::hls=debug,plurxd::transcode=debug,",
                    "plurxd::media_sessions=debug,",
                    "plurx_core::adaptive_resources::runtime::operations::planning_tasks=debug"
                ),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::from(output))
            .stderr(Stdio::from(errors));
        if std::env::var_os("PLURX_QUAL_KEEP_PRODUCTION_SCHEDULER").is_some() {
            command.env_remove("PLURX_TEST_SCHEDULER_TICK_MS");
        } else {
            command.env("PLURX_TEST_SCHEDULER_TICK_MS", "250");
        }
        configure(&mut command);
        let child = command.spawn().expect("spawn plurxd");
        Self { child, log }
    }

    fn assert_running(&mut self, context: &str) {
        if let Some(status) = self.child.try_wait().expect("daemon status") {
            let log = std::fs::read_to_string(&self.log).unwrap_or_default();
            panic!("{context}: daemon exited {status}: {log}");
        }
    }

    /// Wait outside the viewer budget. The fixture starts its first cold
    /// route with the boot-time Live TV graph self-test already joined.
    async fn wait_for_boot_caption_probe(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(360);
        loop {
            self.assert_running("waiting for the boot caption probe");
            if let Ok(file) = File::open(&self.log) {
                for line in BufReader::new(file).lines().map_while(Result::ok) {
                    if line.contains("caption graph probe complete") {
                        return;
                    }
                    assert!(
                        !line.contains("caption graph probe unavailable"),
                        "boot caption probe did not complete: {line}"
                    );
                }
            }
            assert!(
                Instant::now() < deadline,
                "boot caption probe did not settle before the playback control{}",
                self.diagnostics()
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    fn diagnostics(&self) -> String {
        std::fs::read_to_string(&self.log)
            .unwrap_or_else(|error| format!("<cannot read {}: {error}>", self.log.display()))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

async fn wait_ready(client: &reqwest::Client, daemon: &mut Daemon, port: u16) {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        daemon.assert_running("waiting for readiness");
        if client
            .get(format!("http://127.0.0.1:{port}/readyz"))
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "daemon readiness timed out on port {port}; log: {}",
            daemon.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// ---------------------------------------------------------------------------
// The advertised-base proxy: forwards everything, counts adaptive control
// requests by path, and can refuse clock probes in its direction only.
// ---------------------------------------------------------------------------

type PreparationReplies = BTreeMap<(PrepareStage, u16, bool), u64>;

#[derive(Clone)]
struct ProxyState {
    target: String,
    prefer_worker: bool,
    block_clock: Arc<AtomicBool>,
    hits: Arc<Mutex<HashMap<String, u64>>>,
    preparation: Arc<Mutex<PreparationReplies>>,
    signed_whole_planner_offers: Arc<AtomicU64>,
    #[cfg(target_os = "linux")]
    hardware_start: Arc<Mutex<Option<HardwareStartObservation>>>,
    client: reqwest::Client,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum PrepareStage {
    Register,
    Grant,
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
struct HardwareStartObservation {
    session_id: String,
    cutoff_unix_ms: i64,
}

struct PeerProxy {
    port: u16,
    state: ProxyState,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl PeerProxy {
    async fn start(target_port: u16, prefer_worker: bool) -> Self {
        let listener = TokioTcpListener::bind("127.0.0.1:0")
            .await
            .expect("proxy loopback");
        let port = listener.local_addr().expect("proxy address").port();
        let state = ProxyState {
            target: format!("http://127.0.0.1:{target_port}"),
            prefer_worker,
            block_clock: Arc::new(AtomicBool::new(false)),
            hits: Arc::new(Mutex::new(HashMap::new())),
            preparation: Arc::new(Mutex::new(BTreeMap::new())),
            signed_whole_planner_offers: Arc::new(AtomicU64::new(0)),
            #[cfg(target_os = "linux")]
            hardware_start: Arc::new(Mutex::new(None)),
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(60))
                .build()
                .expect("proxy client"),
        };
        let stop = CancellationToken::new();
        let shutdown = stop.clone();
        let app = Router::new().fallback(forward).with_state(state.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await
                .expect("advertised-base proxy");
        });
        Self {
            port,
            state,
            stop,
            task,
        }
    }

    fn block_clock(&self, blocked: bool) {
        self.state.block_clock.store(blocked, Ordering::SeqCst);
    }

    fn preparation_replies(&self) -> PreparationReplies {
        self.state
            .preparation
            .lock()
            .expect("Prepare stage observations")
            .clone()
    }

    fn hits(&self, path: &str) -> u64 {
        self.state
            .hits
            .lock()
            .expect("proxy hits")
            .get(path)
            .copied()
            .unwrap_or(0)
    }
}

impl Drop for PeerProxy {
    fn drop(&mut self) {
        self.stop.cancel();
        self.task.abort();
    }
}

async fn forward(State(state): State<ProxyState>, request: Request<Body>) -> Response {
    let (mut parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    *state
        .hits
        .lock()
        .expect("proxy hits")
        .entry(path.clone())
        .or_default() += 1;
    if path == CLOCK_PATH && state.block_clock.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let Ok(body) = to_bytes(body, 64 * 1024 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    #[cfg(target_os = "linux")]
    let hardware_cutoff = (path == START_PATH)
        .then(|| serde_json::from_slice::<Value>(&body).ok())
        .flatten()
        .and_then(|value| value["cutoff_unix_ms"].as_i64())
        .filter(|cutoff| *cutoff > 0);
    let prepare_stage = (path == PREPARE_PATH)
        .then(|| serde_json::from_slice::<Value>(&body).ok())
        .flatten()
        .and_then(|value| match value["stage"].as_str()? {
            "register" => Some(PrepareStage::Register),
            "grant" => Some(PrepareStage::Grant),
            _ => None,
        });
    parts.headers.remove("host");
    parts.headers.remove("content-length");
    let Ok(upstream) = state
        .client
        .request(parts.method, format!("{}{}", state.target, parts.uri))
        .headers(parts.headers)
        .body(body)
        .send()
        .await
    else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let status = upstream.status();
    let mut headers = upstream.headers().clone();
    headers.remove("content-length");
    headers.remove("transfer-encoding");
    let Ok(bytes) = upstream.bytes().await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    #[cfg(target_os = "linux")]
    if let Some(observation) =
        hardware_cutoff
            .filter(|_| status.is_success())
            .and_then(|cutoff_unix_ms| {
                let value: Value = serde_json::from_slice(&bytes).ok()?;
                Some(HardwareStartObservation {
                    session_id: value["session_id"].as_str()?.to_owned(),
                    cutoff_unix_ms,
                })
            })
    {
        *state
            .hardware_start
            .lock()
            .expect("hardware Start evidence") = Some(observation);
    }
    if let Some(stage) = prepare_stage {
        let clock_refused = status == StatusCode::SERVICE_UNAVAILABLE
            && serde_json::from_slice::<Value>(&bytes)
                .is_ok_and(|value| value["code"] == "cluster_clock_grant_refused");
        *state
            .preparation
            .lock()
            .expect("Prepare stage observations")
            .entry((stage, status.as_u16(), clock_refused))
            .or_default() += 1;
    }
    let signed = headers.contains_key(RESPONSE_SIGNATURE_HEADER);
    if signed
        && status.is_success()
        && path == OFFERS_PATH
        && serde_json::from_slice::<Value>(&bytes).is_ok_and(|offer| {
            offer["whole_planner_quote"].is_object()
                && offer["finite_service"].is_null()
                && offer["initial_hardware_vod"].as_bool() != Some(true)
        })
    {
        state
            .signed_whole_planner_offers
            .fetch_add(1, Ordering::Relaxed);
    }
    if status.is_success() && state.prefer_worker && !signed {
        // Only unsigned advisory readings can be adjusted for deterministic
        // ranking. Forward authenticated offer bytes unchanged.
        if path == SNAPSHOT_PATH || path == OFFERS_PATH {
            let mut value: Value = serde_json::from_slice(&bytes).expect("peer advisory JSON");
            if path == SNAPSHOT_PATH {
                value["io"]["storage_read_micros"] = json!(0);
            } else {
                // Break a possible zero-latency tie with A. A finite speed
                // keeps the normal wire validator and comparator in use.
                value["recent_speed"] = json!(f64::MAX);
            }
            return (
                status,
                headers,
                serde_json::to_vec(&value).expect("advisory JSON"),
            )
                .into_response();
        }
    }
    (status, headers, bytes).into_response()
}

// ---------------------------------------------------------------------------
// The cluster.
// ---------------------------------------------------------------------------

struct Cluster {
    node_a: Daemon,
    node_b: Daemon,
    a_base: String,
    b_base: String,
    token: String,
    a_id: String,
    b_id: String,
    proxy_a: PeerProxy,
    proxy_b: PeerProxy,
    client: reqwest::Client,
    /// Heights already created: each create gets its own rendition, so no
    /// step depends on how an earlier step's rendition owner ended.
    used_heights: Vec<i64>,
    _root: tempfile::TempDir,
}

fn node_config(
    http: u16,
    data: &Path,
    raft: u16,
    api: u16,
    advertised: u16,
    join_token_file: Option<&Path>,
) -> String {
    let mut config = format!(
        "[server]\nbind = \"127.0.0.1:{http}\"\n\
         [storage]\ndata_dir = \"{}\"\n\
         [cluster]\nraft_bind = \"127.0.0.1:{raft}\"\n\
         api_bind = \"127.0.0.1:{api}\"\n\
         advertise_host = \"127.0.0.1\"\n\
         artwork_url = \"http://127.0.0.1:{advertised}\"\n",
        toml_path(data),
    );
    match join_token_file {
        Some(file) => config.push_str(&format!("join_token_file = \"{}\"\n", toml_path(file))),
        None => config.push_str(&format!("join_url = \"http://127.0.0.1:{http}\"\n")),
    }
    config
}

impl Cluster {
    /// The hardware fixtures' cluster: daemons keep the caller's native root.
    #[cfg(target_os = "linux")]
    async fn start_with_encoder(root: tempfile::TempDir, encoder: &str, prefer_peer: bool) -> Self {
        Self::start(root, encoder, prefer_peer, [None, None]).await
    }

    /// `native_roots` are node A's and node B's delegated cgroup roots. A
    /// daemon refuses a root another daemon has used, so they never share one.
    async fn start(
        root: tempfile::TempDir,
        encoder: &str,
        prefer_peer: bool,
        native_roots: [Option<&Path>; 2],
    ) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(45))
            .build()
            .expect("test client");
        let mut reserved: Vec<ReservedPort> = (0..6).map(|_| ReservedPort::new()).collect();
        let [a_http, a_raft, a_api, b_http, b_raft, b_api] =
            std::array::from_fn(|index| reserved[index].port);
        let proxy_a = PeerProxy::start(a_http, false).await;
        let proxy_b = PeerProxy::start(b_http, prefer_peer).await;

        let a_data = root.path().join("node-a");
        std::fs::create_dir_all(&a_data).expect("node A data");
        drop(SqliteStore::open(&a_data.join("plurx.db")).expect("legacy SQLite source"));
        let a_config = root.path().join("node-a.toml");
        std::fs::write(
            &a_config,
            node_config(a_http, &a_data, a_raft, a_api, proxy_a.port, None),
        )
        .expect("node A config");
        for port in &mut reserved[..3] {
            port.release();
        }
        let mut node_a = Daemon::spawn(
            &a_config,
            root.path().join("node-a.log"),
            "adaptive-a",
            encoder,
            native_roots[0],
        );
        wait_ready(&client, &mut node_a, a_http).await;
        let a_base = format!("http://127.0.0.1:{a_http}");
        let setup = client
            .post(format!("{a_base}/api/v1/setup"))
            .json(&json!({"username":"owner","password":"adaptive-two-node-password"}))
            .send()
            .await
            .expect("setup request");
        assert_eq!(setup.status(), StatusCode::OK);
        let token = setup.json::<Value>().await.expect("setup JSON")["token"]
            .as_str()
            .expect("setup token")
            .to_owned();
        let issued = client
            .post(format!("{a_base}/api/v1/cluster/join-tokens"))
            .bearer_auth(&token)
            .json(&json!({"expires_in_seconds":600}))
            .send()
            .await
            .expect("issue join token");
        assert_eq!(issued.status(), StatusCode::OK);
        let join_token = issued.json::<Value>().await.expect("join-token JSON")["token"]
            .as_str()
            .expect("join token")
            .to_owned();

        let b_data = root.path().join("node-b");
        std::fs::create_dir_all(&b_data).expect("node B data");
        let join_file = root.path().join("node-b.join");
        std::fs::write(&join_file, format!("{join_token}\n")).expect("write join token");
        std::fs::set_permissions(&join_file, Permissions::from_mode(0o600))
            .expect("protect join token");
        let b_config = root.path().join("node-b.toml");
        std::fs::write(
            &b_config,
            node_config(
                b_http,
                &b_data,
                b_raft,
                b_api,
                proxy_b.port,
                Some(&join_file),
            ),
        )
        .expect("node B config");
        for port in &mut reserved[3..] {
            port.release();
        }
        let mut node_b = Daemon::spawn(
            &b_config,
            root.path().join("node-b.log"),
            "adaptive-b",
            encoder,
            native_roots[1],
        );
        wait_ready(&client, &mut node_b, b_http).await;
        let b_base = format!("http://127.0.0.1:{b_http}");

        let deadline = Instant::now() + Duration::from_secs(90);
        let roster = loop {
            node_a.assert_running("waiting for two voters");
            if let Ok(response) = client
                .get(format!("{a_base}/api/v1/cluster/nodes"))
                .bearer_auth(&token)
                .send()
                .await
            {
                if let Ok(body) = response.json::<Value>().await {
                    if body["nodes"].as_array().is_some_and(|nodes| {
                        nodes.len() == 2
                            && nodes
                                .iter()
                                .all(|node| node["is_voter"].as_bool() == Some(true))
                    }) {
                        break body;
                    }
                }
            }
            assert!(Instant::now() < deadline, "two-voter join timed out");
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let a_id = roster["local_node_id"]
            .as_str()
            .expect("local node id")
            .to_owned();
        let b_id = roster["nodes"]
            .as_array()
            .expect("node rows")
            .iter()
            .filter_map(|node| node["node_id"].as_str())
            .find(|id| *id != a_id)
            .expect("peer node id")
            .to_owned();
        Self {
            node_a,
            node_b,
            a_base,
            b_base,
            token,
            a_id,
            b_id,
            proxy_a,
            proxy_b,
            client,
            used_heights: Vec::new(),
            _root: root,
        }
    }

    /// `plurxd::vodserve` logs every producer death as `producer failed`.
    /// A served first segment does not prove its producer survived it.
    fn producer_failures(&self) -> usize {
        [self.node_a.diagnostics(), self.node_b.diagnostics()]
            .iter()
            .flat_map(|log| log.lines())
            .filter(|line| line.contains("producer failed"))
            .count()
    }

    fn logs(&self) -> String {
        format!(
            "\nnode A log:\n{}\nnode B log:\n{}",
            self.node_a.diagnostics(),
            self.node_b.diagnostics()
        )
    }

    async fn get_json(&self, base: &str, path: &str) -> Value {
        get_json(&self.client, base, &self.token, path).await
    }

    async fn metrics(&self, base: &str) -> String {
        self.client
            .get(format!("{base}/metrics"))
            .send()
            .await
            .expect("metrics request")
            .text()
            .await
            .expect("metrics body")
    }

    /// The Developer row's own reading of the grant-time policy.
    async fn grant_policy(&self, base: &str) -> String {
        let readiness = self.get_json(base, "/api/v1/developer/readiness").await;
        readiness["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|item| item["id"] == "adaptive_remote_placement")
            .expect("adaptive remote placement row")["requirements"]
            .as_array()
            .expect("requirements")
            .iter()
            .find(|row| row["id"] == "remote_grant_policy")
            .expect("grant policy requirement")["status"]
            .as_str()
            .expect("status")
            .to_owned()
    }

    async fn wait_grant_policy(&mut self, base: &str, wanted: &str, budget: Duration) {
        let deadline = Instant::now() + budget;
        loop {
            self.node_a.assert_running("waiting for clock evidence");
            self.node_b.assert_running("waiting for clock evidence");
            if self.grant_policy(base).await == wanted {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{base} grant policy never became {wanted}{}",
                self.logs()
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// What A's placement sees right now for one height: its ranked offers
    /// and its cached view of B. Diagnostics for a failed assertion only.
    async fn placement_view(&self, file_id: i64, height: i64) -> String {
        let offers = self
            .client
            .post(format!("{}/api/v1/cluster/media/offers", self.a_base))
            .bearer_auth(&self.token)
            .json(&json!({"file_id": file_id, "target_height": height}))
            .send()
            .await
            .expect("diagnostic offers")
            .text()
            .await
            .unwrap_or_default();
        let directory = self.get_json(&self.a_base, "/api/v1/cluster/media").await;
        let b = directory["nodes"]
            .as_array()
            .and_then(|nodes| nodes.iter().find(|node| node["node_id"] == self.b_id.as_str()))
            .map(|node| json!({"quote": node["adaptive_worker_quote"], "protocol": node["protocol_version"]}));
        format!(
            "\nA offers at {height}: {offers}\nA view of B: {b:?}\nA directory: remote_placement_ready={}",
            directory["remote_placement_ready"]
        )
    }

    /// Wait for a fresh quote and real eligibility for the next unused rung.
    /// The proxy fixes only advisory ranking, so this cannot make an unready
    /// worker eligible or authorize a grant.
    async fn height_ranking_b_first(&mut self, file_id: i64) -> i64 {
        let height = HEIGHTS
            .into_iter()
            .find(|height| !self.used_heights.contains(height))
            .expect("each clock scenario has its own canonical rendition");
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.node_a.assert_running("waiting for B's quote");
            let directory = self.get_json(&self.a_base, "/api/v1/cluster/media").await;
            let quoted = directory["nodes"].as_array().is_some_and(|nodes| {
                nodes.iter().any(|node| {
                    node["node_id"] == self.b_id.as_str()
                        && node["adaptive_worker_quote"].is_object()
                })
            });
            if quoted {
                let response = self
                    .client
                    .post(format!("{}/api/v1/cluster/media/offers", self.a_base))
                    .bearer_auth(&self.token)
                    .json(&json!({"file_id": file_id, "target_height": height}))
                    .send()
                    .await
                    .expect("diagnostic offers");
                if response.status().is_success() {
                    let offers = response.json::<Value>().await.expect("offers JSON")["offers"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    let eligible = |node: &str| {
                        offers.iter().any(|offer| {
                            offer["node_id"] == node
                                && offer["eligible"] == true
                                && offer["encoder"] == "software"
                        })
                    };
                    if offers
                        .first()
                        .is_some_and(|offer| offer["node_id"] == self.b_id.as_str())
                        && eligible(&self.b_id)
                        && eligible(&self.a_id)
                    {
                        return height;
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "rendition {height} never ranks eligible B first: {directory}{}",
                self.logs()
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// One original Create identity per scenario, including a bounded
    /// client replay when that owner reports a typed transient response.
    async fn create_for_outcome(
        &mut self,
        file_id: i64,
        playback: &str,
        outcome: &str,
        refused: &mut Vec<String>,
    ) -> i64 {
        let height = self.height_ranking_b_first(file_id).await;
        let port_a = reqwest::Url::parse(&self.a_base)
            .expect("node A URL")
            .port()
            .expect("node A port");
        let port_b = reqwest::Url::parse(&self.b_base)
            .expect("node B URL")
            .port()
            .expect("node B port");
        wait_ready(&self.client, &mut self.node_a, port_a).await;
        wait_ready(&self.client, &mut self.node_b, port_b).await;
        let before = placements(&self.metrics(&self.a_base).await, outcome);
        self.used_heights.push(height);
        if let Err(error) = self.create_and_play(file_id, height, playback).await {
            refused.push(error);
        }
        assert_eq!(
            placements(&self.metrics(&self.a_base).await, outcome),
            before + 1,
            "create did not produce outcome {outcome} (refused: {refused:?}, Prepare stage/status/clock replies: {:?}){}",
            self.proxy_b.preparation_replies(),
            self.logs()
        );
        height
    }

    /// Create on A, then read the playlist and one listed segment through A.
    /// A refused create is returned, not panicked on, so every placement
    /// decision is still asserted when publication is what failed.
    async fn create_and_play(
        &mut self,
        file_id: i64,
        height: i64,
        playback: &str,
    ) -> Result<Value, String> {
        let url = format!("{}/api/v1/files/{file_id}/hls/sessions", self.a_base);
        let request = json!({
            "request_id": uuid::Uuid::new_v4(),
            "playback_id": playback,
            "height": height,
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        let started = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "create {playback} exhausted its original startup budget"
                ));
            }
            let response = self
                .client
                .post(&url)
                .bearer_auth(&self.token)
                .header(
                    "x-plurx-startup-remaining-ms",
                    remaining.as_millis().to_string(),
                )
                .json(&request)
                .timeout(remaining)
                .send()
                .await
                .map_err(|error| format!("create {playback}: {error}"))?;
            let status = response.status();
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|seconds| *seconds > 0)
                .map(Duration::from_secs);
            let body = response
                .text()
                .await
                .map_err(|error| format!("reading create {playback}: {error}"))?;
            let payload = serde_json::from_str::<Value>(&body)
                .map_err(|_| format!("invalid create {playback} response: {status} {body}"))?;
            if status == StatusCode::OK {
                break payload;
            }
            let retryable = status == StatusCode::SERVICE_UNAVAILABLE
                && matches!(
                    payload["code"].as_str(),
                    Some("media_owner_transition" | "startup_timeout")
                );
            let Some(delay) = retry_after.filter(|delay| {
                retryable && *delay < deadline.saturating_duration_since(Instant::now())
            }) else {
                return Err(format!("create {playback} refused: {status} {body}"));
            };
            tokio::time::sleep(delay).await;
        };
        assert_eq!(
            started["height"], height,
            "scenario must use its own canonical rung"
        );
        self.play_created(&started, playback, true).await;
        let session = started["session_id"].as_str().expect("original session");
        let stop = self
            .client
            .delete(format!("{}/api/v1/hls/{session}", self.a_base))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|error| format!("ending the original viewer {playback}: {error}"))?;
        if stop.status() != StatusCode::NO_CONTENT {
            return Err(format!(
                "ending the original viewer {playback}: {}",
                stop.status()
            ));
        }
        Ok(started)
    }

    async fn play_created(&mut self, started: &Value, playback: &str, retry_pending_segment: bool) {
        let playlist = started["playlist_url"].as_str().expect("playlist URL");
        let failures = self.producer_failures();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.node_a.assert_running("reading the adaptive rendition");
            self.node_b.assert_running("reading the adaptive rendition");
            let response = self
                .client
                .get(format!("{}{playlist}", self.a_base))
                .bearer_auth(&self.token)
                .send()
                .await
                .expect("playlist request");
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            // An error body is not an empty playlist to poll again.
            assert!(
                status.is_success(),
                "playlist {playlist} for {playback}: {status} {text}{}",
                self.logs()
            );
            if let Some(segment) = text
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty() && !line.starts_with('#'))
            {
                let base = playlist.rsplit_once('/').map_or("", |(base, _)| base);
                let url = if segment.starts_with('/') {
                    format!("{}{segment}", self.a_base)
                } else {
                    format!("{}{base}/{segment}", self.a_base)
                };
                let response = self
                    .client
                    .get(url)
                    .bearer_auth(&self.token)
                    .send()
                    .await
                    .expect("segment request");
                let status = response.status();
                let content_type = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                let bytes = response.bytes().await.expect("segment body");
                if retry_pending_segment
                    && status == StatusCode::SERVICE_UNAVAILABLE
                    && serde_json::from_slice::<Value>(&bytes)
                        .is_ok_and(|error| error["code"] == "segment_pending")
                {
                    assert!(
                        Instant::now() < deadline,
                        "segment {segment} for {playback} stayed pending{}",
                        self.logs()
                    );
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
                // A failed segment has a non-empty error body: the status
                // and type, not the length, say whether media was served.
                assert!(
                    status.is_success() && !content_type.contains("json"),
                    "segment {segment} for {playback}: {status} {content_type} {}{}",
                    String::from_utf8_lossy(&bytes),
                    self.logs()
                );
                assert!(!bytes.is_empty(), "listed segment {segment} was empty");
                assert_eq!(
                    self.producer_failures(),
                    failures,
                    "a producer died while segment {segment} of {playback} was served{}",
                    self.logs()
                );
                return;
            }
            assert!(
                Instant::now() < deadline,
                "playlist never listed a segment: {text}{}",
                self.logs()
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

fn metric(text: &str, series: &str) -> u64 {
    text.lines()
        .find_map(|line| {
            line.strip_prefix(series)?
                .strip_prefix(' ')?
                .trim()
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

fn continuous_refusals(text: &str, seam: &str) -> u64 {
    let prefix = format!("plurx_cluster_clock_continuous_refusals_total{{seam=\"{seam}\",");
    text.lines()
        .filter(|line| line.starts_with(&prefix))
        .filter_map(|line| line.rsplit_once(' ')?.1.trim().parse::<u64>().ok())
        .sum()
}

fn placements(text: &str, outcome: &str) -> u64 {
    metric(
        text,
        &format!("plurx_adaptive_remote_placements_total{{outcome=\"{outcome}\"}}"),
    )
}

async fn get_json(client: &reqwest::Client, base: &str, token: &str, path: &str) -> Value {
    let response = client
        .get(format!("{base}{path}"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap_or_else(|error| panic!("GET {path}: {error}"));
    assert!(
        response.status().is_success(),
        "GET {path}: {}",
        response.status()
    );
    response.json().await.expect("JSON body")
}

/// Whether the node at `base` can serve a published index of the file: its
/// own item detail, so its source attestation reaches the artifact whichever
/// voter built it. `partial` means one of a Dolby Vision title's identities.
async fn has_fragment_index(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    item_path: &str,
    file_id: i64,
) -> bool {
    get_json(client, base, token, item_path).await["files"]
        .as_array()
        .is_some_and(|files| {
            files.iter().any(|file| {
                file["id"] == file_id
                    && matches!(
                        file["vod_index_status"].as_str(),
                        Some("indexed" | "partial")
                    )
            })
        })
}

/// Have the node at `base` prepare the file's index itself. A voter that did
/// not build the shared index attests its own source object only when asked;
/// until then a VOD start there answers `vod_index_pending`.
async fn prepare_fragment_index(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    item_path: &str,
    file_id: i64,
    logs: impl Fn() -> String,
) {
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut requested = false;
    while !has_fragment_index(client, base, token, item_path, file_id).await {
        assert!(
            Instant::now() < deadline,
            "{base} never published file {file_id}'s fragment index (requested: {requested}){}",
            logs()
        );
        if !requested {
            let response = client
                .post(format!("{base}/api/v1/files/{file_id}/analysis"))
                .bearer_auth(token)
                .json(&json!({"components": ["fragment_index"]}))
                .send()
                .await
                .expect("request the fragment index");
            let status = response.status();
            requested = status == StatusCode::ACCEPTED;
            // The serving gate answers 503 while authority refreshes.
            assert!(
                requested || status == StatusCode::SERVICE_UNAVAILABLE,
                "fragment index request on {base}: {status} {}{}",
                response.text().await.unwrap_or_default(),
                logs()
            );
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn write_fixture(ffmpeg: &str, path: &Path, video: &str, audio: &str, gop: &str) {
    let output = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            video,
            "-f",
            "lavfi",
            "-i",
            audio,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            gop,
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            "-y",
        ])
        .arg(path)
        .output()
        .expect("run ffmpeg fixture generator");
    assert!(
        output.status.success(),
        "ffmpeg fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn scan_fixture(
    client: &reqwest::Client,
    node: &mut Daemon,
    base: &str,
    token: &str,
    media: &Path,
    peer: Option<(&Daemon, &str)>,
) -> (i64, String) {
    let logs = |node: &Daemon| {
        let primary = node.diagnostics();
        match peer {
            Some((other, _)) => format!(
                "\nnode A log:\n{primary}\nnode B log:\n{}",
                other.diagnostics()
            ),
            None => primary,
        }
    };
    let library = client
        .post(format!("{base}/api/v1/libraries"))
        .bearer_auth(token)
        .json(&json!({"name":"Adaptive","kind":"movies","paths":[media.to_string_lossy()]}))
        .send()
        .await
        .expect("create library");
    assert_eq!(library.status(), StatusCode::OK);
    let library_id = library.json::<Value>().await.expect("library JSON")["id"]
        .as_i64()
        .expect("library id");
    let deadline = Instant::now() + Duration::from_secs(90);
    let (item_path, file_id) = loop {
        node.assert_running("waiting for the scan");
        let page = get_json(
            client,
            base,
            token,
            &format!("/api/v1/libraries/{library_id}/items"),
        )
        .await;
        if let Some(item_id) = page["items"]
            .as_array()
            .and_then(|items| items.first())
            .and_then(|item| item["id"].as_i64())
        {
            let path = format!("/api/v1/items/{item_id}");
            let detail = get_json(client, base, token, &path).await;
            if let Some(file_id) = detail["files"]
                .as_array()
                .and_then(|files| files.first())
                .and_then(|file| file["id"].as_i64())
            {
                if let Some((_, peer_base)) = peer {
                    let replicated = get_json(client, peer_base, token, &path).await;
                    if replicated["files"]
                        .as_array()
                        .is_some_and(|files| files.iter().any(|file| file["id"] == file_id))
                    {
                        break (path, file_id);
                    }
                } else {
                    break (path, file_id);
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "the fixture did not reach the configured voters\n{}",
            logs(node)
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    // VOD refuses to start until the index is durable. With two voters either
    // may hold the indexing lease.
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        node.assert_running("waiting for the published fragment index");
        for base in std::iter::once(base).chain(peer.map(|(_, base)| base)) {
            if has_fragment_index(client, base, token, &item_path, file_id).await {
                return (file_id, item_path);
            }
        }
        assert!(
            Instant::now() < deadline,
            "no voter published file {file_id}'s fragment index\n{}",
            logs(node)
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Two voters with cross-node placement on, one title both can serve, and
/// clock evidence in each direction.
async fn two_voters_with_an_indexed_title(native_roots: [Option<&Path>; 2]) -> (Cluster, i64) {
    plurx_core::testfixtures::require_ffmpeg();
    let root = canonical_tempdir();
    let media = root.path().join("media");
    std::fs::create_dir_all(&media).expect("media directory");
    write_fixture(
        &plurx_core::testfixtures::ffmpeg(),
        &media.join("Adaptive Two Node (2024).mkv"),
        "testsrc=size=1280x720:rate=24:duration=8",
        "sine=frequency=440:sample_rate=48000:duration=8",
        "48",
    );
    let mut cluster = Cluster::start(root, "software", true, native_roots).await;
    cluster.node_a.wait_for_boot_caption_probe().await;
    cluster.node_b.wait_for_boot_caption_probe().await;

    let enabled = cluster
        .client
        .put(format!("{}/api/v1/settings", cluster.a_base))
        .bearer_auth(&cluster.token)
        .json(&json!({"cluster_media_pool_enabled": true}))
        .send()
        .await
        .expect("enable cross-node placement");
    assert_eq!(enabled.status(), StatusCode::OK);
    let (file_id, item_path) = scan_fixture(
        &cluster.client,
        &mut cluster.node_a,
        &cluster.a_base,
        &cluster.token,
        &media,
        Some((&cluster.node_b, &cluster.b_base)),
    )
    .await;
    for base in [&cluster.a_base, &cluster.b_base] {
        prepare_fragment_index(
            &cluster.client,
            base,
            &cluster.token,
            &item_path,
            file_id,
            || cluster.logs(),
        )
        .await;
    }
    // One probe round in each direction (10 s interval).
    for base in [cluster.a_base.clone(), cluster.b_base.clone()] {
        cluster
            .wait_grant_policy(&base, "met", Duration::from_secs(60))
            .await;
    }
    (cluster, file_id)
}

/// Everything the placement test below stands on, on any host: the join, the
/// scan, an index each voter can serve, a grant policy that follows each
/// direction's clock evidence alone, and a created rendition played through A.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_voters_share_an_index_follow_clock_evidence_and_serve_a_create() {
    // A private path outside cgroupfs, so a delegated runner behaves like the
    // default container and neither daemon can become an adaptive worker.
    let undelegated = canonical_tempdir();
    let roots = [Some(undelegated.path()); 2];
    let (mut cluster, file_id) = two_voters_with_an_indexed_title(roots).await;
    let (a_base, b_base) = (cluster.a_base.clone(), cluster.b_base.clone());

    // Blocking B's clock answers removes A's evidence and leaves B's alone.
    cluster.proxy_b.block_clock(true);
    cluster
        .wait_grant_policy(&a_base, "unmet", Duration::from_secs(60))
        .await;
    assert_eq!(cluster.grant_policy(&b_base).await, "met");
    cluster.proxy_b.block_clock(false);
    cluster
        .wait_grant_policy(&a_base, "met", Duration::from_secs(60))
        .await;
    cluster.proxy_a.block_clock(true);
    cluster
        .wait_grant_policy(&b_base, "unmet", Duration::from_secs(60))
        .await;
    assert_eq!(cluster.grant_policy(&a_base).await, "met");
    cluster.proxy_a.block_clock(false);
    cluster
        .wait_grant_policy(&b_base, "met", Duration::from_secs(60))
        .await;

    // Other platforms publish no adaptive worker quote. One that starts to
    // must run the placement test too.
    #[cfg(not(target_os = "linux"))]
    {
        let directory = cluster.get_json(&a_base, "/api/v1/cluster/media").await;
        let nodes = directory["nodes"].as_array().expect("media nodes");
        assert!(
            nodes
                .iter()
                .any(|node| node["node_id"] == cluster.b_id.as_str())
                && nodes
                    .iter()
                    .all(|node| node["adaptive_worker_quote"].is_null()),
            "this platform now quotes adaptive workers: run the placement test on it: {directory}"
        );
    }
    if let Err(error) = cluster
        .create_and_play(file_id, HEIGHTS[0], "adaptive-two-node-undelegated")
        .await
    {
        panic!("{error}{}", cluster.logs());
    }
    assert_eq!(
        cluster.producer_failures(),
        0,
        "a producer died during the run{}",
        cluster.logs()
    );
}

/// Node A's and node B's delegated roots, or a panic naming what this host
/// lacks: the placement test never passes without placing.
fn placement_native_roots() -> [Option<PathBuf>; 2] {
    #[cfg(not(target_os = "linux"))]
    panic!("adaptive placement needs Linux: no other platform publishes an adaptive worker quote");
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        let roots = [
            "PLURX_TEST_FINITE_NATIVE_ROOT",
            "PLURX_TEST_FINITE_NATIVE_PEER_ROOT",
        ]
        .map(singleton_trial::unused_native_delegation);
        assert_ne!(roots[0], roots[1], "each daemon needs its own root");
        roots.map(Some)
    }
    #[cfg(all(target_os = "linux", not(target_arch = "x86_64")))]
    [None, None]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires Linux and, on x86-64, two clean delegated cgroup v2 roots, non-root clone3, Landlock ABI6 and the packaged FFmpeg"]
async fn adaptive_create_places_on_a_peer_and_falls_back_when_the_grant_cannot_be_proved() {
    let native_roots = placement_native_roots();
    let (mut cluster, file_id) =
        two_voters_with_an_indexed_title(native_roots.each_ref().map(Option::as_deref)).await;
    let (a_base, b_base) = (cluster.a_base.clone(), cluster.b_base.clone());

    // 1. Remote placement: A's ranking puts B first, so B receives Register,
    //    Grant and Adopt, and no accepted deadline is refused anywhere.
    let before_a = cluster.metrics(&a_base).await;
    let prepares = cluster.proxy_b.hits(PREPARE_PATH);
    let adopts = cluster.proxy_b.hits(ADOPT_PATH);
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    let starts = cluster.proxy_b.hits(START_PATH);
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    let signed_offers = cluster
        .proxy_b
        .state
        .signed_whole_planner_offers
        .load(Ordering::Relaxed);
    let mut refused = Vec::new();
    cluster
        .create_for_outcome(file_id, "adaptive-two-node-remote", "placed", &mut refused)
        .await;
    let after_a = cluster.metrics(&a_base).await;
    let after_b = cluster.metrics(&b_base).await;
    assert_eq!(
        placements(&after_a, "placed"),
        placements(&before_a, "placed") + 1,
        "A placed the create on B{}",
        cluster.logs()
    );
    assert!(
        cluster.proxy_b.hits(PREPARE_PATH) >= prepares + 2,
        "B received Register and Grant"
    );
    assert!(
        cluster.proxy_b.hits(ADOPT_PATH) > adopts,
        "B received Adopt"
    );
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    {
        assert!(
            cluster
                .proxy_b
                .state
                .signed_whole_planner_offers
                .load(Ordering::Relaxed)
                > signed_offers,
            "B signed a standalone whole-planner quote"
        );
        assert_eq!(
            cluster.proxy_b.hits(START_PATH),
            starts,
            "the quoted placement must not fall through to the ordinary remote Start"
        );
    }
    for (node, text) in [("A", &after_a), ("B", &after_b)] {
        assert_eq!(
            continuous_refusals(text, "entry"),
            0,
            "{node} refused an accepted deadline at entry"
        );
        assert_eq!(
            continuous_refusals(text, "grant"),
            0,
            "{node} refused a grant while the clock was bounded"
        );
    }

    // 2. A cannot prove its clock against B: B is passed over BEFORE Claim,
    //    receives no Register, and the create places on A.
    cluster.proxy_b.block_clock(true);
    cluster
        .wait_grant_policy(&a_base, "unmet", Duration::from_secs(60))
        .await;
    let before_a = cluster.metrics(&a_base).await;
    let prepares = cluster.proxy_b.hits(PREPARE_PATH);
    let height = cluster
        .create_for_outcome(
            file_id,
            "adaptive-two-node-skip",
            "clock_skipped",
            &mut refused,
        )
        .await;
    let view = cluster.placement_view(file_id, height).await;
    let after_a = cluster.metrics(&a_base).await;
    assert!(
        placements(&after_a, "clock_skipped") > placements(&before_a, "clock_skipped"),
        "A passed B over on clock evidence (refused so far: {refused:?}){view}{}",
        cluster.logs()
    );
    assert_eq!(
        placements(&after_a, "placed"),
        placements(&before_a, "placed")
    );
    assert_eq!(
        cluster.proxy_b.hits(PREPARE_PATH),
        prepares,
        "no Register reached B"
    );
    assert!(continuous_refusals(&after_a, "grant") > continuous_refusals(&before_a, "grant"));
    cluster.proxy_b.block_clock(false);
    cluster
        .wait_grant_policy(&a_base, "met", Duration::from_secs(60))
        .await;

    // 3. B cannot prove its clock against A while A still can: A registers
    //    on B, B refuses the grant with its typed 503, A fences the original
    //    attempt through B and places the create on itself.
    cluster.proxy_a.block_clock(true);
    cluster
        .wait_grant_policy(&b_base, "unmet", Duration::from_secs(60))
        .await;
    assert_eq!(cluster.grant_policy(&a_base).await, "met");
    let before_a = cluster.metrics(&a_base).await;
    let before_b = cluster.metrics(&b_base).await;
    let prepares = cluster.proxy_b.hits(PREPARE_PATH);
    let cancels = cluster.proxy_b.hits(CANCEL_PATH);
    let typed_grant = (
        PrepareStage::Grant,
        StatusCode::SERVICE_UNAVAILABLE.as_u16(),
        true,
    );
    let before_wire = cluster
        .proxy_b
        .preparation_replies()
        .get(&typed_grant)
        .copied()
        .unwrap_or(0);
    cluster
        .create_for_outcome(
            file_id,
            "adaptive-two-node-refused",
            "grant_refused",
            &mut refused,
        )
        .await;
    let after_a = cluster.metrics(&a_base).await;
    let after_b = cluster.metrics(&b_base).await;
    assert_eq!(
        placements(&after_a, "grant_refused"),
        placements(&before_a, "grant_refused") + 1,
        "A retried after B refused the grant{}",
        cluster.logs()
    );
    assert_eq!(
        placements(&after_a, "placed"),
        placements(&before_a, "placed")
    );
    assert!(
        cluster.proxy_b.hits(PREPARE_PATH) >= prepares + 2,
        "B received Register and the refused Grant"
    );
    let replies = cluster.proxy_b.preparation_replies();
    assert_eq!(
        replies.get(&typed_grant).copied().unwrap_or(0),
        before_wire + 1,
        "the worker returned a typed refusal during Grant: {replies:?}"
    );
    assert!(
        cluster.proxy_b.hits(CANCEL_PATH) > cancels,
        "A fenced the original attempt through B"
    );
    assert!(
        continuous_refusals(&after_b, "grant") > continuous_refusals(&before_b, "grant"),
        "B counted its grant-time refusal"
    );
    assert_eq!(
        continuous_refusals(&after_b, "entry"),
        continuous_refusals(&before_b, "entry"),
        "the refused Grant must not reach native entry{}",
        cluster.logs()
    );
    cluster.proxy_a.block_clock(false);
    // Every placement decision above held; each create must also have been
    // published and served.
    assert!(
        refused.is_empty(),
        "placement held but publication refused: {refused:?}{}",
        cluster.logs()
    );
    // A death just after a served first segment is still a failed create.
    assert_eq!(
        cluster.producer_failures(),
        0,
        "a producer died during the run{}",
        cluster.logs()
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "adaptive_two_node/singleton_trial.rs"]
mod singleton_trial;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "support/hdhomerun_fixture.rs"]
mod hdhomerun_fixture;

#[cfg(target_os = "linux")]
#[path = "adaptive_two_node/cold_fel.rs"]
mod cold_fel;

#[cfg(target_os = "linux")]
#[path = "adaptive_two_node/hardware_fallback.rs"]
mod hardware_fallback;
