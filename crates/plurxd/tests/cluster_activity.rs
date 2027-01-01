//! Real-daemon proof for clustered activity aggregation, and for the one
//! other two-voter property a single process cannot show: a portable backup
//! built on the follower.
//!
//! This belongs to `make cluster-check`: the ordinary handler regressions can
//! prove response shaping, but only separate daemons can prove that node A's
//! authenticated peer read observes work owned by node B.

// A test, never a daemon child: the launcher rule in clippy.toml is for
// production code.
#![allow(clippy::disallowed_methods)]
#![cfg(unix)]

use std::fs::{File, Permissions};
use std::io::{Read, Seek, SeekFrom};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, Response, StatusCode};
use axum::routing::get;
use axum::Router;
use plurx_core::cluster::membership::UNKNOWN_HOSTNAME;
use plurx_core::store::SqliteStore;
use serde_json::{json, Value};
use tokio::net::TcpListener as TokioTcpListener;
use tokio_util::sync::CancellationToken;

const FORWARD: u8 = 0;
const HTTP_ERROR: u8 = 1;
const HUNG: u8 = 2;
const REPLAYED_PROOF_BURST: u8 = 3;
const KEY_LOOKUP_BURST: u8 = 4;
const ACTIVITY_PATH: &str = "/_internal/v1/activity-snapshot";
// The paused-time unit contract in `http::internal_activity` pins the common
// peer deadline itself at exactly two seconds. This separate-daemon test also
// measures process scheduling, HTTP delivery, and JSON decoding on a shared CI
// host, so leave wall-clock headroom without weakening the exact unit proof.
const ACTIVITY_TIMEOUT_WALL_CEILING: Duration = Duration::from_secs(5);
// Node A reuses a completed peer wave for one second. A measured wave starts
// only after the proxy has been idle for longer than that, so it can never be
// served from a snapshot some earlier wave left behind.
const SHARED_WAVE_EXPIRY: Duration = Duration::from_millis(1_500);
// Background readers share node A's wave on a 30-second cadence, so one quiet
// expiry interval is always reachable well inside this bound.
const QUIET_WAVE_BOUND: Duration = Duration::from_secs(20);

fn canonical_tempdir() -> tempfile::TempDir {
    let root =
        std::fs::canonicalize(std::env::temp_dir()).expect("canonical system temporary directory");
    tempfile::tempdir_in(root).expect("cluster activity root")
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

    fn into_listener(mut self) -> TcpListener {
        self.listener.take().expect("reserved listener")
    }
}

fn reserved_ports(count: usize) -> Vec<ReservedPort> {
    (0..count).map(|_| ReservedPort::new()).collect()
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

enum SchedulerCadence {
    Production,
    Accelerated,
}

impl Daemon {
    fn spawn(config: &Path, log: PathBuf, hostname: &str) -> Self {
        Self::spawn_with(config, log, hostname, SchedulerCadence::Production, |_| {})
    }

    fn spawn_with(
        config: &Path,
        log: PathBuf,
        hostname: &str,
        cadence: SchedulerCadence,
        configure: impl FnOnce(&mut Command),
    ) -> Self {
        let output = File::create(&log).expect("daemon log");
        let errors = output.try_clone().expect("clone daemon log");
        let mut command = Command::new(env!("CARGO_BIN_EXE_plurxd"));
        configure(&mut command);
        command
            .args(["--config", config.to_str().expect("config path"), "run"])
            // Keep process diagnostics readable when a test fails.
            .env("NO_COLOR", "1")
            // Both daemons share one machine, so without this they would share
            // one machine name — and on a container runner they would have
            // none at all, because `short_hostname` rejects a Docker container
            // id. Naming them apart makes the roster's names a test input
            // rather than a property of whichever box CI landed on.
            .env("PLURX_NODE_HOSTNAME", hostname)
            .stdin(Stdio::null())
            .stdout(Stdio::from(output))
            .stderr(Stdio::from(errors));
        // Membership cases need the ordinary background workload while voters
        // join and probe their media runtime. Media cases that wait on scheduled
        // work can opt into the shorter tick.
        match cadence {
            SchedulerCadence::Production => command.env_remove("PLURX_TEST_SCHEDULER_TICK_MS"),
            SchedulerCadence::Accelerated => command.env("PLURX_TEST_SCHEDULER_TICK_MS", "250"),
        };
        let child = command.spawn().expect("spawn plurxd");
        Self { child, log }
    }

    fn assert_running(&mut self, context: &str) {
        if let Some(status) = self.child.try_wait().expect("daemon status") {
            let log = std::fs::read_to_string(&self.log).unwrap_or_default();
            panic!("{context}: daemon exited {status}: {log}");
        }
    }

    fn diagnostics(&self) -> String {
        std::fs::read_to_string(&self.log)
            .unwrap_or_else(|error| format!("<cannot read {}: {error}>", self.log.display()))
    }

    fn create_request_failed(&mut self, context: &str, error: reqwest::Error) -> ! {
        let status = self.child.try_wait();
        let stack_overflow = File::open(&self.log).and_then(|mut log| {
            const TAIL_BYTES: u64 = 16 * 1024;
            let end = log.seek(SeekFrom::End(0))?;
            log.seek(SeekFrom::Start(end.saturating_sub(TAIL_BYTES)))?;
            let mut tail = Vec::new();
            log.take(TAIL_BYTES).read_to_end(&mut tail)?;
            Ok(String::from_utf8_lossy(&tail).contains("fatal runtime error: stack overflow"))
        });
        panic!("{context}: {error:?}; daemon status before cleanup: {status:?}; stack overflow in log: {stack_overflow:?}");
    }
}

impl Daemon {
    /// SIGKILL: the node vanishes without a goodbye, as a lost machine does.
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// SIGTERM: what a supervisor sends for a planned stop. The daemon keeps
    /// running through its drain; `exited` reports when it is gone.
    fn terminate(&mut self) {
        let pid = libc::pid_t::try_from(self.child.id()).expect("daemon pid fits pid_t");
        // SAFETY: `pid` is this test's own live child, and SIGTERM is a fixed
        // POSIX constant.
        let sent = unsafe { libc::kill(pid, libc::SIGTERM) };
        assert_eq!(sent, 0, "send SIGTERM: {}", std::io::Error::last_os_error());
    }

    /// The exit status once the process is gone, without waiting for it.
    fn exited(&mut self) -> Option<std::process::ExitStatus> {
        self.child.try_wait().expect("daemon status")
    }

    /// The instant the process exits, from a dedicated thread blocked in
    /// `waitid(WNOWAIT)`: it observes the exit without reaping, so `exited`
    /// still reads the status afterwards.
    fn exit_watch(&self) -> std::sync::mpsc::Receiver<Instant> {
        let pid = libc::id_t::from(self.child.id());
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // SAFETY: an all-zero `siginfo_t` is a valid out-parameter, and
            // `pid` is this test's own child.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let waited =
                unsafe { libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT) };
            if waited == 0 {
                let _ = sender.send(Instant::now());
            }
        });
        receiver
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

/// Node B's own answers to one replayed-proof burst: (status, refusal class).
type ReplayedAnswers = Arc<std::sync::Mutex<Vec<(StatusCode, Option<String>)>>>;

/// Every Activity read node A sent through the proxy, whoever on node A led
/// it, and when the last one settled. One lock, so a quiet-window check reads
/// a consistent count, in-flight total and settle time.
struct ProxyTraffic {
    requests: u64,
    in_flight: u64,
    settled: Instant,
}

type SharedTraffic = Arc<std::sync::Mutex<ProxyTraffic>>;

/// Held for one proxied request; dropping it (answered, or abandoned when
/// node A gives up on the connection) settles the request.
struct InFlightRequest(SharedTraffic);

impl InFlightRequest {
    fn enter(traffic: &SharedTraffic) -> Self {
        let mut held = traffic.lock().expect("proxy traffic");
        held.requests += 1;
        held.in_flight += 1;
        drop(held);
        Self(Arc::clone(traffic))
    }
}

impl Drop for InFlightRequest {
    fn drop(&mut self) {
        let mut held = self.0.lock().expect("proxy traffic");
        held.in_flight -= 1;
        held.settled = Instant::now();
    }
}

#[derive(Clone)]
struct ActivityProxyState {
    mode: Arc<AtomicU8>,
    traffic: SharedTraffic,
    /// Node B's own answers to the last replayed-proof burst, as (status,
    /// peer-auth refusal class).
    replayed: ReplayedAnswers,
    target: String,
    client: reqwest::Client,
}

async fn activity_proxy(
    State(state): State<ActivityProxyState>,
    headers: HeaderMap,
) -> Response<Body> {
    let _in_flight = InFlightRequest::enter(&state.traffic);
    let mode = state.mode.load(Ordering::Acquire);
    match mode {
        HTTP_ERROR => {
            return response(
                StatusCode::SERVICE_UNAVAILABLE,
                HeaderMap::new(),
                Vec::new(),
            )
        }
        HUNG => {
            tokio::time::sleep(Duration::from_secs(10)).await;
            return response(
                StatusCode::SERVICE_UNAVAILABLE,
                HeaderMap::new(),
                Vec::new(),
            );
        }
        _ => {}
    }

    if mode == REPLAYED_PROOF_BURST {
        let responses = futures_util::future::join_all(
            (0..3).map(|_| forward_activity(&state, &headers, None, None)),
        )
        .await;
        *state.replayed.lock().expect("replayed answers") = responses
            .iter()
            .map(|(status, headers, _)| {
                (
                    *status,
                    headers
                        .get("x-plurx-peer-auth-refusal")
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned),
                )
            })
            .collect();
        let selected = responses
            .iter()
            .find(|(status, _, _)| *status == StatusCode::UNAUTHORIZED)
            .or_else(|| responses.first())
            .expect("three upstream Activity responses");
        return response(selected.0, selected.1.clone(), selected.2.clone());
    }

    if mode == KEY_LOOKUP_BURST {
        let started = Instant::now();
        let responses = futures_util::future::join_all((0..5).map(|index| {
            let state = state.clone();
            let headers = headers.clone();
            let node_id = format!("missing-activity-key-{index}");
            async move {
                forward_activity(
                    &state,
                    &headers,
                    Some(node_id.as_str()),
                    Some("00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000"),
                )
                .await
            }
        }))
        .await;
        let refusal_classes = responses
            .iter()
            .map(|(status, headers, _)| {
                let class = headers
                    .get("x-plurx-peer-auth-refusal")
                    .and_then(|value| value.to_str().ok())
                    .filter(|class| {
                        matches!(
                            *class,
                            "invalid_proof"
                                | "rate_limited"
                                | "replay_capacity"
                                | "authority_unavailable"
                        )
                    });
                (*status, class)
            })
            .collect::<Vec<_>>();
        eprintln!(
            "node B cold-key fixture refusals after {:?}: {refusal_classes:?}",
            started.elapsed()
        );
        assert!(responses
            .iter()
            .all(|(status, _, _)| *status == StatusCode::UNAUTHORIZED));
        return response(StatusCode::UNAUTHORIZED, HeaderMap::new(), Vec::new());
    }

    let (status, headers, body) = forward_activity(&state, &headers, None, None).await;
    response(status, headers, body)
}

/// Relay one Activity read to node B as the transparent hop it stands in for.
///
/// Activity reads are exact-request, member-response peer calls: node A signs
/// the method, path, raw body and a fresh nonce, and accepts only an answer
/// that node B signed over that nonce, its status and its exact body. Every
/// request header therefore crosses the hop (the auth set has grown before —
/// the nonce arrived with exact-request auth and an allow-list here silently
/// dropped it), and every response header comes back, so the proxy changes
/// nothing a real network path would not. Only hop-by-hop framing is left to
/// each leg's own HTTP stack. The two overrides forge an unknown sender.
async fn forward_activity(
    state: &ActivityProxyState,
    headers: &HeaderMap,
    node_override: Option<&str>,
    signature_override: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut forwarded = relayed_headers(headers);
    for (name, value) in [
        ("x-plurx-cluster-node", node_override),
        ("x-plurx-cluster-signature", signature_override),
    ] {
        if let Some(value) = value {
            forwarded.insert(name, value.parse().expect("override header value"));
        }
    }
    let request = state
        .client
        .get(format!("{}{}", state.target, ACTIVITY_PATH))
        .headers(forwarded);
    match request.send().await {
        Ok(upstream) => {
            let status = upstream.status();
            let headers = relayed_headers(upstream.headers());
            let bytes = upstream
                .bytes()
                .await
                .map_or_else(|_| Vec::new(), |body| body.to_vec());
            (status, headers, bytes)
        }
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            HeaderMap::new(),
            Vec::new(),
        ),
    }
}

/// End-to-end headers only: each leg frames its own connection and body.
fn relayed_headers(headers: &HeaderMap) -> HeaderMap {
    let mut relayed = headers.clone();
    for name in [
        header::HOST,
        header::CONNECTION,
        header::CONTENT_LENGTH,
        header::TRANSFER_ENCODING,
        header::TE,
        header::TRAILER,
        header::UPGRADE,
        header::PROXY_AUTHORIZATION,
    ] {
        relayed.remove(name);
    }
    relayed.remove("keep-alive");
    relayed
}

fn response(status: StatusCode, headers: HeaderMap, body: Vec<u8>) -> Response<Body> {
    let mut response = Response::builder()
        .status(status)
        .body(Body::from(body))
        .expect("proxy response");
    *response.headers_mut() = headers;
    response
}

struct ActivityProxy {
    mode: Arc<AtomicU8>,
    traffic: SharedTraffic,
    replayed: ReplayedAnswers,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl ActivityProxy {
    async fn start(listener: TcpListener, target_port: u16) -> Self {
        let mode = Arc::new(AtomicU8::new(FORWARD));
        let traffic = Arc::new(std::sync::Mutex::new(ProxyTraffic {
            requests: 0,
            in_flight: 0,
            settled: Instant::now(),
        }));
        let replayed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shutdown = CancellationToken::new();
        let state = ActivityProxyState {
            mode: Arc::clone(&mode),
            traffic: Arc::clone(&traffic),
            replayed: Arc::clone(&replayed),
            target: format!("http://127.0.0.1:{target_port}"),
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("proxy client"),
        };
        let app = Router::new()
            .route(ACTIVITY_PATH, get(activity_proxy))
            .with_state(state);
        listener
            .set_nonblocking(true)
            .expect("activity proxy nonblocking");
        let listener = TokioTcpListener::from_std(listener).expect("activity proxy listener");
        let stopped = shutdown.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(stopped.cancelled_owned())
                .await;
        });
        Self {
            mode,
            traffic,
            replayed,
            shutdown,
            task,
        }
    }

    fn set(&self, mode: u8) {
        self.mode.store(mode, Ordering::Release);
    }

    fn request_count(&self) -> u64 {
        self.traffic.lock().expect("proxy traffic").requests
    }

    /// Wait until node A's shared peer wave has expired, and return the
    /// request count a measured wave starts from.
    ///
    /// The wave is process-wide by design: node A's own background readers
    /// share it too (the retired-engine analysis reconciler reads every
    /// peer's engine digest through it every 30 seconds). A background wave
    /// that settles just before a measured read legitimately serves that read
    /// from its snapshot, which made the read look like zero physical
    /// requests, and one led in a forged proxy mode moved node B's refusal
    /// counters before the test read its baseline. A sleep measured from the
    /// test's own last action cannot see either. Measure the expiry from the
    /// last request anyone on node A sent instead: nothing in flight, and
    /// nothing settled for longer than the reuse interval. Every measured
    /// wave is then still asserted exactly from the returned count; a
    /// background reader that arrives after this point is one more reader of
    /// that same single wave.
    async fn expired_wave(&self) -> u64 {
        let deadline = Instant::now() + QUIET_WAVE_BOUND;
        let entered = self.request_count();
        loop {
            let (requests, wait) = {
                let held = self.traffic.lock().expect("proxy traffic");
                let idle = held.settled.elapsed();
                let wait = if held.in_flight > 0 {
                    Some(Duration::from_millis(100))
                } else {
                    SHARED_WAVE_EXPIRY.checked_sub(idle)
                };
                (held.requests, wait)
            };
            let Some(wait) = wait.filter(|wait| !wait.is_zero()) else {
                if requests != entered {
                    eprintln!(
                        "another node A reader led {} shared Activity wave request(s) \
                         while the test waited for expiry",
                        requests - entered
                    );
                }
                return requests;
            };
            assert!(
                Instant::now() < deadline,
                "node A's shared Activity wave never stayed idle for {SHARED_WAVE_EXPIRY:?}"
            );
            tokio::time::sleep(wait).await;
        }
    }

    fn replayed_answers(&self) -> Vec<(StatusCode, Option<String>)> {
        self.replayed.lock().expect("replayed answers").clone()
    }

    async fn stop(self) {
        self.shutdown.cancel();
        let _ = self.task.await;
    }
}

async fn wait_ready(client: &reqwest::Client, daemon: &mut Daemon, port: u16) {
    let started = Instant::now();
    let ordinary_deadline = started + Duration::from_secs(90);
    let mut deadline = ordinary_deadline;
    let probe_timeout = Duration::from_secs(2);
    let mut last = String::from("<no answer yet>");
    let mut last_starting: Option<Instant> = None;
    loop {
        daemon.assert_running("waiting for readiness");
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            // A recent startup response allows the app time to acquire serving
            // authority after the startup listener hands off to the router.
            if deadline == ordinary_deadline
                && last_starting.is_some_and(|at| {
                    ordinary_deadline.saturating_duration_since(at) <= Duration::from_secs(5)
                })
            {
                deadline = started + Duration::from_secs(120);
                continue;
            }
            panic!(
                "daemon readiness timed out at port {port}; last /readyz answer was {last}\n{}",
                daemon.diagnostics(),
            );
        }

        let response = tokio::time::timeout(remaining.min(probe_timeout), async {
            let response = client
                .get(format!("http://127.0.0.1:{port}/readyz"))
                .send()
                .await?;
            let status = response.status();
            Ok::<_, reqwest::Error>((status, response.text().await?))
        })
        .await;
        match response {
            Ok(Ok((status, body))) => {
                if status.is_success() {
                    return;
                }
                let body = body.trim();
                if status == StatusCode::SERVICE_UNAVAILABLE && body == "starting" {
                    last_starting = Some(Instant::now());
                }
                last = format!("{status} {body}");
            }
            Ok(Err(error)) => {
                last = format!("readiness request failed: {error}");
            }
            Err(_) if remaining >= probe_timeout => {
                last = "readiness request timed out".to_owned();
            }
            // The harness cut this probe short to meet its own deadline.
            // A fresh startup answer may still justify the one grace period.
            Err(_) => {}
        }
        tokio::time::sleep(
            Duration::from_millis(100).min(deadline.saturating_duration_since(Instant::now())),
        )
        .await;
    }
}

async fn wait_for_voters(
    client: &reqwest::Client,
    daemon: &mut Daemon,
    base: &str,
    token: &str,
    count: usize,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        daemon.assert_running("waiting for voters");
        if let Ok(response) = client
            .get(format!("{base}/api/v1/cluster/nodes"))
            .bearer_auth(token)
            .send()
            .await
        {
            if let Ok(body) = response.json::<Value>().await {
                if body["nodes"].as_array().is_some_and(|nodes| {
                    nodes.len() == count
                        && nodes
                            .iter()
                            .all(|node| node["is_voter"].as_bool() == Some(true))
                }) {
                    return body;
                }
            }
        }
        assert!(Instant::now() < deadline, "{count}-voter join timed out");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_for_remote_file(
    client: &reqwest::Client,
    daemon: &mut Daemon,
    base: &str,
    token: &str,
    item_id: i64,
    file_id: i64,
) {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        daemon.assert_running("waiting for the joined node to apply replicated state");
        if let Ok(response) = client
            .get(format!("{base}/api/v1/items/{item_id}"))
            .bearer_auth(token)
            .send()
            .await
        {
            if response.status().is_success() {
                if let Ok(body) = response.json::<Value>().await {
                    if body["files"]
                        .as_array()
                        .is_some_and(|files| files.iter().any(|file| file["id"] == file_id))
                    {
                        return;
                    }
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "joined node did not apply the fixture's replicated file state:\n{}",
            daemon.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn analysis_request_has_local_index(job: &Value) -> bool {
    // The cache-keyed worker can be cancelled after the targeted analysis
    // request published its local artifact. Follow the durable request.
    job["request_state"] == "ready" && job["preparation"]["local_available"] == true
}

fn analysis_history_has_ready_index(history: &Value, file_id: &str, request_id: &str) -> bool {
    history["rows"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["file_id"] == file_id
                && row["request_id"] == request_id
                && row["component"] == "fragment_index"
                && row["request_state"] == "ready"
        })
    })
}

async fn wait_for_fragment_index(
    client: &reqwest::Client,
    daemon: &mut Daemon,
    base: &str,
    token: &str,
    item_id: i64,
    file_id: i64,
) {
    let deadline = Instant::now() + Duration::from_secs(60);
    let url = format!("{base}/api/v1/items/{item_id}");
    loop {
        daemon.assert_running("waiting for the published fragment index");
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "file {file_id} did not publish a fragment index on the serving node:\n{}",
            daemon.diagnostics()
        );
        if let Ok(response) = client
            .get(&url)
            .bearer_auth(token)
            .timeout(remaining.min(Duration::from_secs(5)))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
        {
            let item = response.json::<Value>().await.unwrap_or_default();
            if item["files"].as_array().is_some_and(|files| {
                files.iter().any(|file| {
                    file["id"].as_i64() == Some(file_id)
                        && file["vod_index_status"].as_str() == Some("indexed")
                })
            }) {
                return;
            }
        }
        tokio::time::sleep(
            Duration::from_millis(100).min(deadline.saturating_duration_since(Instant::now())),
        )
        .await;
    }
}

async fn prepare_fragment_index_on_voter(
    client: &reqwest::Client,
    daemon: &mut Daemon,
    base: &str,
    token: &str,
    item_id: i64,
    file_id: i64,
) {
    // The serving gate can refuse this setup request before it creates an
    // analysis job. Wait for the voter to regain authority and keep every
    // other rejection fatal.
    let setup_deadline = Instant::now() + Duration::from_secs(30);
    let retry_delay = Duration::from_secs(1);
    let request = loop {
        daemon.assert_running("requesting an index on the playback voter");
        let response = client
            .post(format!("{base}/api/v1/files/{file_id}/analysis"))
            .bearer_auth(token)
            .json(&json!({"components":["fragment_index"]}))
            .timeout(setup_deadline.saturating_duration_since(Instant::now()))
            .send()
            .await
            .expect("request analysis on the playback voter");
        let status = response.status();
        if status == StatusCode::ACCEPTED {
            break response;
        }
        let gate_retry = positive_retry_after(response.headers()).is_some();
        let body = response.text().await.expect("read analysis refusal");
        let fenced = status == StatusCode::SERVICE_UNAVAILABLE
            && gate_retry
            && serde_json::from_str::<Value>(&body)
                .is_ok_and(|error| error["code"] == "serving_fenced");
        assert!(
            fenced && setup_deadline.saturating_duration_since(Instant::now()) > retry_delay,
            "fragment-index request on the playback voter returned {status}: {body}\n{}",
            daemon.diagnostics(),
        );
        tokio::time::sleep(retry_delay).await;
    };
    let request = request
        .json::<Value>()
        .await
        .expect("analysis acknowledgement");
    let job_id = request["request_id"].as_str().expect("analysis request id");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        daemon.assert_running("waiting for an index on the playback voter");
        let job = client
            .get(format!("{base}/api/v1/analysis/jobs/{job_id}"))
            .bearer_auth(token)
            .send()
            .await
            .expect("read the targeted analysis job")
            .error_for_status()
            .expect("analysis job status")
            .json::<Value>()
            .await
            .expect("analysis job JSON");
        if analysis_request_has_local_index(&job) {
            let item = client
                .get(format!("{base}/api/v1/items/{item_id}"))
                .bearer_auth(token)
                .send()
                .await
                .expect("read indexed item on the playback voter")
                .error_for_status()
                .expect("indexed item status")
                .json::<Value>()
                .await
                .expect("indexed item JSON");
            if item["files"].as_array().is_some_and(|files| {
                files
                    .iter()
                    .any(|file| file["id"] == file_id && file["vod_index_status"] == "indexed")
            }) {
                return;
            }
        }
        assert!(
            Instant::now() < deadline,
            "file {file_id} never became indexed on the playback voter: {job}\n{}",
            daemon.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_for_file_id(
    client: &reqwest::Client,
    daemon: &mut Daemon,
    base: &str,
    token: &str,
    item_id: i64,
) -> i64 {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        daemon.assert_running("waiting for the scanned file row");
        let observation = match client
            .get(format!("{base}/api/v1/items/{item_id}"))
            .bearer_auth(token)
            .send()
            .await
        {
            Ok(response) => {
                let status = response.status();
                match response.json::<Value>().await {
                    Ok(detail) => {
                        if let Some(file_id) = detail["files"]
                            .as_array()
                            .and_then(|files| files.first())
                            .and_then(|file| file["id"].as_i64())
                        {
                            return file_id;
                        }
                        format!("status={status}, detail={detail}")
                    }
                    Err(error) => format!("status={status}, invalid JSON: {error}"),
                }
            }
            Err(error) => format!("request failed: {error}"),
        };
        assert!(
            Instant::now() < deadline,
            "scan published item {item_id} without its file row ({observation})\nnode A log:\n{}",
            daemon.diagnostics(),
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Remove terminal control sequences from process diagnostics.
fn strip_ansi_csi(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut plain = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == 0x1b && bytes.get(index + 1) == Some(&b'[') {
            index += 2;
            while index < bytes.len() && !(0x40..=0x7e).contains(&bytes[index]) {
                index += 1;
            }
            index = index.saturating_add(1);
        } else {
            plain.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(plain).expect("removing ASCII control sequences preserves UTF-8")
}

#[test]
fn fragment_index_readiness_requires_the_exact_published_file() {
    let mut history = json!({"rows": [
        {"file_id":"11", "request_id":"target", "component":"fragment_index", "request_state":"ready"},
        {"file_id":"1", "request_id":"other", "component":"fragment_index", "request_state":"ready"},
        {"file_id":"1", "request_id":"target", "component":"skip_markers", "request_state":"ready"},
        {"file_id":"1", "request_id":"target", "component":"fragment_index",
         "request_state":"running", "state":"ready"},
    ]});
    assert!(!analysis_history_has_ready_index(&history, "1", "target"));
    history["rows"][3]["request_state"] = json!("ready");
    history["rows"][3]["state"] = json!("cancelled");
    assert!(analysis_history_has_ready_index(&history, "1", "target"));

    let mut detail = json!({"request_state":"ready", "state":"canceled",
                            "preparation":{"local_available":false}});
    assert!(!analysis_request_has_local_index(&detail));
    detail["preparation"]["local_available"] = json!(true);
    assert!(analysis_request_has_local_index(&detail));
}

#[test]
fn stripping_terminal_color_preserves_diagnostic_fields() {
    let line = "store operation \x1b[3mreads\x1b[0m\x1b[2m=\x1b[0m1";
    assert_eq!(strip_ansi_csi(line), "store operation reads=1");
}

/// Thirty seconds of the same video as `write_av_fixture_secs`, with no audio
/// track. An indexed copy that carries audio starts as rolling until this node
/// has verified that audio once; a copy without audio is VOD from its first
/// play.
fn write_video_fixture(path: &Path) {
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("testsrc=size=96x64:rate=2:duration=30")
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-g", "4"])
        .args(["-pix_fmt", "yuv420p", "-y"])
        .arg(path)
        .output()
        .expect("run ffmpeg fixture generator");
    assert!(
        output.status.success(),
        "ffmpeg fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn write_av_fixture_secs(path: &Path, seconds: u32) {
    // At 2 fps this gives rolling stream copy a keyframe every two seconds.
    write_av_fixture_sized(
        path,
        seconds,
        "96x64",
        &["libx264", "-preset", "ultrafast", "-g", "4"],
    );
}

fn write_av_fixture_sized(path: &Path, seconds: u32, size: &str, video_codec: &[&str]) {
    let video = format!("testsrc=size={size}:rate=2:duration={seconds}");
    let audio = format!("sine=frequency=440:sample_rate=48000:duration={seconds}");
    let output = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            &video,
            "-f",
            "lavfi",
            "-i",
            &audio,
            "-c:v",
        ])
        .args(video_codec)
        .args([
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            "-y",
            path.to_str().expect("fixture path"),
        ])
        .output()
        .expect("run ffmpeg fixture generator");
    assert!(
        output.status.success(),
        "ffmpeg fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn activity_detail(client: &reqwest::Client, base: &str, token: &str) -> Value {
    let response = client
        .get(format!("{base}/api/v1/activity/detail"))
        .bearer_auth(token)
        .send()
        .await
        .expect("activity detail request");
    assert_eq!(response.status(), StatusCode::OK);
    response.json().await.expect("activity detail JSON")
}

fn peer_activity_temporarily_unavailable(detail: &Value, node_id: &str) -> bool {
    let remote = detail["activity_nodes"]
        .as_array()
        .expect("activity nodes")
        .iter()
        .find(|node| node["node_id"] == node_id);
    let unavailable = remote.is_none_or(|node| {
        matches!(
            node["status"].as_str(),
            Some("unhealthy" | "unreachable" | "timed_out" | "local_unavailable")
        )
    });
    unavailable
        && !detail["deliveries"]
            .as_array()
            .expect("deliveries")
            .iter()
            .any(|delivery| delivery["node_id"] == node_id)
}

async fn set_analysis_paused(client: &reqwest::Client, base: &str, token: &str, paused: bool) {
    let response = client
        .post(format!("{base}/api/v1/cluster/jobs/pause"))
        .bearer_auth(token)
        .json(&json!({"group": "analysis", "paused": paused}))
        .send()
        .await
        .expect("set background analysis pause");
    assert!(
        response.status().is_success(),
        "setting analysis pause to {paused} failed: {}",
        response.text().await.unwrap_or_default()
    );
}

/// Node B's receiver-guard counters as a forged proxy mode's measured wave
/// starts from them: `(wave start, auth refusals, key-lookup refusals)`.
///
/// The counters are read after node A's shared wave has expired, and kept
/// only if no node A reader started a wave while they were read; a wave led
/// in the forged mode moves them on its own. Every request counted before
/// the returned start had settled before the counters were read.
async fn receiver_guard_baselines(
    client: &reqwest::Client,
    b_base: &str,
    proxy: &ActivityProxy,
) -> (u64, u64, u64) {
    // Background readers arrive every 30 seconds; three disturbed reads in a
    // row would be a reader this test does not know about.
    for _ in 0..3 {
        let wave = proxy.expired_wave().await;
        let auth = metric_value(
            client,
            b_base,
            "plurx_cluster_activity_auth_admission_refusals_total",
        )
        .await;
        let key = metric_value(
            client,
            b_base,
            "plurx_cluster_activity_key_lookup_refusals_total",
        )
        .await;
        if proxy.request_count() == wave {
            return (wave, auth, key);
        }
    }
    panic!("a node A peer wave started during every receiver-guard baseline read");
}

async fn metric_value(client: &reqwest::Client, base: &str, name: &str) -> u64 {
    let body = client
        .get(format!("{base}/metrics"))
        .send()
        .await
        .expect("metrics request")
        .text()
        .await
        .expect("metrics text");
    body.lines()
        .find_map(|line| {
            let (metric, value) = line.split_once(' ')?;
            (metric == name).then(|| value.parse::<u64>().expect("integer counter"))
        })
        .unwrap_or_else(|| panic!("{name} was absent from metrics:\n{body}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn node_a_coalesces_activity_reads_and_reports_peer_failures_truthfully() {
    let root = canonical_tempdir();
    let media = root.path().join("media");
    std::fs::create_dir_all(&media).expect("media directory");
    let fixture = media.join("Cluster Activity Proof.mp4");
    // At 2 fps, four frames give rolling copy a two-second GOP.
    write_av_fixture_sized(
        &fixture,
        30,
        "96x64",
        &["libx264", "-preset", "ultrafast", "-g", "4"],
    );

    // Keep the whole set reserved at once so it contains no duplicates. The
    // proxy takes ownership of its listener; each daemon's three reservations
    // are released only immediately before that child is spawned.
    let mut ports = reserved_ports(7).into_iter();
    let mut a_http = ports.next().expect("node A HTTP reservation");
    let mut a_raft = ports.next().expect("node A Raft reservation");
    let mut a_api = ports.next().expect("node A API reservation");
    let mut b_http = ports.next().expect("node B HTTP reservation");
    let mut b_raft = ports.next().expect("node B Raft reservation");
    let mut b_api = ports.next().expect("node B API reservation");
    let proxy_port = ports.next().expect("proxy reservation");
    let proxy_port_number = proxy_port.port;
    let proxy = ActivityProxy::start(proxy_port.into_listener(), b_http.port).await;

    let a_data = root.path().join("node-a");
    std::fs::create_dir_all(&a_data).expect("node A data");
    drop(SqliteStore::open(&a_data.join("plurx.db")).expect("legacy SQLite source"));
    let a_config = root.path().join("node-a.toml");
    std::fs::write(
        &a_config,
        format!(
            "[server]\nbind = \"127.0.0.1:{}\"\n\
             [storage]\ndata_dir = \"{}\"\n\
             [cluster]\nraft_bind = \"127.0.0.1:{}\"\n\
             api_bind = \"127.0.0.1:{}\"\n\
             advertise_host = \"127.0.0.1\"\n\
             join_url = \"http://127.0.0.1:{}\"\n\
             artwork_url = \"http://127.0.0.1:{}\"\n",
            a_http.port,
            toml_path(&a_data),
            a_raft.port,
            a_api.port,
            a_http.port,
            a_http.port,
        ),
    )
    .expect("node A config");

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        // This is only the harness ceiling for setup and outer API calls. The
        // product's peer fetch remains exactly two seconds, and the explicit
        // hung-peer assertion below still requires the response inside five.
        .timeout(Duration::from_secs(30))
        .build()
        .expect("test client");
    let a_http_port = a_http.port;
    a_http.release();
    a_raft.release();
    a_api.release();
    let mut node_a = Daemon::spawn(&a_config, root.path().join("node-a.log"), "plurx-node-a");
    wait_ready(&client, &mut node_a, a_http_port).await;
    let a_base = format!("http://127.0.0.1:{a_http_port}");
    let setup = client
        .post(format!("{a_base}/api/v1/setup"))
        .json(&json!({"username":"owner","password":"cluster-proof-password"}))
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
        format!(
            "[server]\nbind = \"127.0.0.1:{}\"\n\
             [storage]\ndata_dir = \"{}\"\n\
             [cluster]\nraft_bind = \"127.0.0.1:{}\"\n\
             api_bind = \"127.0.0.1:{}\"\n\
             advertise_host = \"127.0.0.1\"\n\
             artwork_url = \"http://127.0.0.1:{}\"\n\
             join_token_file = \"{}\"\n",
            b_http.port,
            toml_path(&b_data),
            b_raft.port,
            b_api.port,
            proxy_port_number,
            toml_path(&join_file),
        ),
    )
    .expect("node B config");
    let b_http_port = b_http.port;
    b_http.release();
    b_raft.release();
    b_api.release();
    let mut node_b = Daemon::spawn(&b_config, root.path().join("node-b.log"), "plurx-node-b");
    wait_ready(&client, &mut node_b, b_http_port).await;
    let roster = wait_for_voters(&client, &mut node_a, &a_base, &token, 2).await;
    let local_node = roster["local_node_id"].as_str().expect("local node id");
    let remote_node = roster["nodes"]
        .as_array()
        .expect("node rows")
        .iter()
        .find_map(|node| {
            let node_id = node["node_id"].as_str()?;
            (node_id != local_node).then_some(node_id.to_owned())
        })
        .expect("remote node id");

    // The fixture needs media delivery, so keep background analysis from
    // taking admission capacity for the newly scanned file.
    set_analysis_paused(&client, &a_base, &token, true).await;

    let library = client
        .post(format!("{a_base}/api/v1/libraries"))
        .bearer_auth(&token)
        .json(&json!({
            "name":"Cluster proof",
            "kind":"movies",
            "paths":[media.to_string_lossy()]
        }))
        .send()
        .await
        .expect("create library");
    assert_eq!(library.status(), StatusCode::OK);
    let library_id = library.json::<Value>().await.expect("library JSON")["id"]
        .as_i64()
        .expect("library id");

    let deadline = Instant::now() + Duration::from_secs(60);
    let item_id = loop {
        let page = client
            .get(format!("{a_base}/api/v1/libraries/{library_id}/items"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("library items")
            .json::<Value>()
            .await
            .expect("library items JSON");
        if let Some(item_id) = page["items"]
            .as_array()
            .and_then(|items| items.first())
            .and_then(|item| item["id"].as_i64())
        {
            break item_id;
        }
        assert!(
            Instant::now() < deadline,
            "library scan did not publish fixture"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    // The item row and its file association are committed separately. Linux
    // runners exposed the short interval where the list endpoint can publish
    // the item before its detail has a file; wait for the actual prerequisite.
    let file_id = wait_for_file_id(&client, &mut node_a, &a_base, &token, item_id).await;
    let b_base = format!("http://127.0.0.1:{b_http_port}");

    wait_for_remote_file(&client, &mut node_b, &b_base, &token, item_id, file_id).await;

    // VOD deliberately refuses to start until this prerequisite is durable,
    // and the prerequisite is node B's own. The indexing lease is
    // cluster-wide, so the publication can be node A's; node B then holds no
    // exact index attested against its own source object, refuses VOD with
    // `vod_index_pending` while it queues that preparation, and falls back to
    // live-HLS recovery, a different transport from the one measured here
    // (rolling copy planning, which a host without a statically linked
    // FFprobe refuses with a 500). Complete the exact index on the voter that
    // serves the playback, as the create-path proof does.
    wait_ready(&client, &mut node_b, b_http_port).await;
    // The admin request is normal-priority analysis and cannot run while its
    // group is paused. Restore the pause before starting either delivery.
    set_analysis_paused(&client, &a_base, &token, false).await;
    prepare_fragment_index_on_voter(&client, &mut node_b, &b_base, &token, item_id, file_id).await;
    set_analysis_paused(&client, &a_base, &token, true).await;

    // Complete the short direct read before a rolling HLS start can reserve
    // the bounded media capacity. Activity keeps the real direct delivery
    // visible while the following HLS session is active.
    let direct = client
        .get(format!("{b_base}/api/v1/files/{file_id}/direct"))
        .bearer_auth(&token)
        .header("range", "bytes=0-3")
        .send()
        .await
        .expect("start node B direct play");
    let direct_status = direct.status();
    if direct_status != StatusCode::PARTIAL_CONTENT {
        let body = direct.text().await.unwrap_or_default();
        panic!(
            "node B direct range failed: {direct_status}: {body}\nnode B log:\n{}",
            node_b.diagnostics()
        );
    }
    assert_eq!(direct.bytes().await.expect("node B direct bytes").len(), 4);

    // The joined voter refreshes its serving fence after quorum startup.
    // On a capped worker HLS create can also encounter temporary CPU pressure.
    // Follow the server's Retry-After for its typed pending reply within the
    // same deadline used for the serving fence.
    let hls_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let hls = client
            .post(format!("{b_base}/api/v1/files/{file_id}/hls/sessions"))
            .timeout(hls_deadline.saturating_duration_since(Instant::now()))
            .bearer_auth(&token)
            .json(&json!({"playback_id":"cluster-activity-proof","copy":true}))
            .send()
            .await
            .unwrap_or_else(|error| {
                node_b.create_request_failed("start node B HLS session", error)
            });
        let hls_status = hls.status();
        let retry_after = positive_retry_after(hls.headers());
        let hls_body = hls
            .text()
            .await
            .unwrap_or_else(|error| format!("<cannot read response body: {error}>"));
        if hls_status.is_success() {
            break;
        }
        let retry_delay = if hls_status != StatusCode::SERVICE_UNAVAILABLE {
            None
        } else if hls_body.contains("local media worker has no serving authority") {
            Some(Duration::from_millis(100))
        } else if serde_json::from_str::<Value>(&hls_body)
            .is_ok_and(|body| body["code"] == "transcode_capacity_pending")
        {
            retry_after
        } else {
            None
        };
        let remaining = hls_deadline.saturating_duration_since(Instant::now());
        let Some(delay) = retry_delay.filter(|delay| *delay < remaining) else {
            panic!(
                "HLS start failed: {hls_status}: {hls_body}\nnode A log:\n{}\nnode B log:\n{}",
                node_a.diagnostics(),
                node_b.diagnostics(),
            );
        };
        tokio::time::sleep(delay).await;
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let healthy = loop {
        let detail = activity_detail(&client, &a_base, &token).await;
        let methods = detail["deliveries"]
            .as_array()
            .expect("deliveries")
            .iter()
            .filter(|delivery| delivery["node_id"] == remote_node)
            .filter_map(|delivery| delivery["method"].as_str())
            .collect::<Vec<_>>();
        if methods.contains(&"direct") && methods.contains(&"hls-copy") {
            break detail;
        }
        assert!(
            Instant::now() < deadline,
            "node B deliveries never appeared: {detail}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(
        healthy["sessions"].as_array().is_some(),
        "sessions remains an array"
    );
    assert!(healthy["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .all(|session| session.get("node_id").is_none()));
    assert!(healthy["activity_nodes"]
        .as_array()
        .expect("activity nodes")
        .iter()
        .all(|node| node["status"] == "answered"));

    // A node id names no machine. The page is sent the roster's own short
    // hostnames so the Node column can say which box is serving the stream.
    // The two reads are compared rather than each being separately plausible.
    let roster_view = client
        .get(format!("{a_base}/api/v1/cluster/nodes"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("cluster roster request")
        .json::<Value>()
        .await
        .expect("cluster roster JSON");
    let named = healthy["node_hostnames"]
        .as_object()
        .expect("a clustered admin read carries the roster's machine names");
    for node in roster_view["nodes"].as_array().expect("roster nodes") {
        let node_id = node["node_id"].as_str().expect("roster node id");
        let hostname = node["hostname"].as_str().unwrap_or_default();
        // The local node is deliberately named from memory rather than from the
        // replicated row the heartbeat writes, so it is the one node the two
        // reads may disagree about — and only until the first heartbeat lands.
        if node_id == local_node {
            continue;
        }
        assert_eq!(
            named.get(node_id).and_then(Value::as_str),
            Some(hostname),
            "the page names {node_id} differently from the roster"
        );
    }
    // Both daemons were started with a name of their own, so nothing here
    // should have fallen back to the sentinel — and the sentinel is never a
    // published value in any case.
    assert_eq!(
        named.get(local_node).and_then(Value::as_str),
        Some("plurx-node-a")
    );
    assert_eq!(
        named.get(&remote_node).and_then(Value::as_str),
        Some("plurx-node-b")
    );
    assert!(!named.values().any(|hostname| hostname == UNKNOWN_HOSTNAME));
    // The invariant the column actually needs: every row it will draw has a
    // name to draw. A map that named some other node would satisfy the loop
    // above and still leave the operator reading a UUID.
    for delivery in healthy["deliveries"].as_array().expect("deliveries") {
        let node_id = delivery["node_id"].as_str().expect("delivery node id");
        assert!(
            named.contains_key(node_id),
            "a delivery on {node_id} has no machine name to render"
        );
    }

    // `GET /api/v1/cluster/nodes` is admin-only. The activity page is not, so
    // an ungated map here would make this page the one place an ordinary
    // household member can read the fleet's machine names.
    let created = client
        .post(format!("{a_base}/api/v1/users"))
        .bearer_auth(&token)
        .json(&json!({ "username": "household", "password": "longenough" }))
        .send()
        .await
        .expect("create household user");
    assert_eq!(created.status(), StatusCode::OK);
    let household = client
        .post(format!("{a_base}/api/v1/auth/login"))
        .json(&json!({ "username": "household", "password": "longenough" }))
        .send()
        .await
        .expect("household login")
        .json::<Value>()
        .await
        .expect("household login JSON")["token"]
        .as_str()
        .expect("household token")
        .to_owned();
    // Admin and household reads share one peer wave. The roster projection is
    // still made per caller, so sharing peer data cannot leak machine names.
    // A saturated CI host can miss the peer deadline before the proxy sees
    // a request. Retry an unavailable wave as a unit and require both
    // callers to share exactly one physical request on the successful wave.
    let privacy_deadline = Instant::now() + Duration::from_secs(12);
    let (admin_view, household_view) = loop {
        let before_privacy_wave = proxy.expired_wave().await;
        let (admin_view, household_view) = tokio::join!(
            activity_detail(&client, &a_base, &token),
            activity_detail(&client, &a_base, &household),
        );
        let requests = proxy.request_count() - before_privacy_wave;
        assert!(
            requests <= 1,
            "admin and household readers generated duplicate peer requests: {requests}"
        );
        if requests == 0 {
            // No new physical request: a reader either joined a peer wave that
            // was already in flight or still cached, which answered, or the
            // peer deadline expired before the proxy saw a request. Each
            // caller must report one of those truthfully. The loop retries
            // until one wave makes exactly one request.
            let truthful = |detail: &Value| {
                let answered = detail["activity_nodes"]
                    .as_array()
                    .expect("activity nodes")
                    .iter()
                    .any(|node| node["node_id"] == remote_node && node["status"] == "answered");
                answered || peer_activity_temporarily_unavailable(detail, &remote_node)
            };
            assert!(
                truthful(&admin_view) && truthful(&household_view),
                "zero peer requests produced a non-truthful peer result:\nadmin: {admin_view}\nhousehold: {household_view}"
            );
        }
        assert!(
            admin_view.get("node_hostnames").is_some(),
            "a clustered admin read always carries its per-request hostname projection"
        );
        // The field is present for every clustered admin read even when the
        // roster named nobody, so its absence here is the gate and not an
        // empty roster.
        assert!(
            household_view.get("node_hostnames").is_none(),
            "a household member was sent the fleet's machine names"
        );
        let has_remote_delivery = |detail: &Value| {
            detail["deliveries"]
                .as_array()
                .expect("deliveries")
                .iter()
                .any(|delivery| delivery["node_id"] == remote_node)
        };
        if requests == 1 && has_remote_delivery(&admin_view) && has_remote_delivery(&household_view)
        {
            break (admin_view, household_view);
        }
        assert!(
            Instant::now() < privacy_deadline,
            "node B did not answer a bounded coalesced privacy wave:\nadmin: {admin_view}\n\
             household: {household_view}\nnode A log:\n{}\nnode B log:\n{}",
            node_a.diagnostics(),
            node_b.diagnostics(),
        );
    };
    // …and both callers still see the streams themselves, so the gate narrows
    // one field rather than changing the shared peer snapshot.
    for (reader, detail) in [("admin", &admin_view), ("household", &household_view)] {
        assert!(
            detail["deliveries"]
                .as_array()
                .expect("deliveries")
                .iter()
                .any(|delivery| delivery["node_id"] == remote_node),
            "{reader} lost node B's delivery during the shared privacy wave: {detail}\n\
             node A log:\n{}\nnode B log:\n{}",
            node_a.diagnostics(),
            node_b.diagnostics(),
        );
    }

    // The burst used to exceed the receiver's two-per-second legacy authority
    // guard. Fixed code performs one authenticated request; the exact physical
    // request count proves coalescing without delaying that request inside the
    // real two-second peer deadline.
    let auth_refusals_before = metric_value(
        &client,
        &b_base,
        "plurx_cluster_activity_auth_admission_refusals_total",
    )
    .await;
    let key_refusals_before = metric_value(
        &client,
        &b_base,
        "plurx_cluster_activity_key_lookup_refusals_total",
    )
    .await;
    let mut zero_request_waves = Vec::new();
    let burst = loop {
        let before_burst = proxy.expired_wave().await;
        let burst = futures_util::future::join_all(
            (0..8).map(|_| activity_detail(&client, &a_base, &token)),
        )
        .await;
        let requests = proxy.request_count() - before_burst;
        if requests == 1 {
            break burst;
        }
        let peer_views = burst
            .iter()
            .map(|detail| &detail["activity_nodes"])
            .collect::<Vec<_>>();
        assert_eq!(
            requests,
            0,
            "eight public callers generated duplicate peer requests: {peer_views:?}\n\
             node A log:\n{}\nnode B log:\n{}",
            node_a.diagnostics(),
            node_b.diagnostics(),
        );
        let temporarily_unavailable = burst
            .iter()
            .all(|detail| peer_activity_temporarily_unavailable(detail, &remote_node));
        assert!(
            temporarily_unavailable,
            "a zero-request burst reported a non-transient peer result: {peer_views:?}\n\
             node A log:\n{}\nnode B log:\n{}",
            node_a.diagnostics(),
            node_b.diagnostics(),
        );
        // The peer was temporarily unavailable before the proxy observed a
        // request. Only a fresh wave with a healthy peer can pass the test.
        zero_request_waves.push(peer_views.into_iter().cloned().collect::<Vec<_>>());
        assert!(
            zero_request_waves.len() < 3,
            "no fresh burst reached node B's proxy: {zero_request_waves:?}\n\
             node A log:\n{}\nnode B log:\n{}",
            node_a.diagnostics(),
            node_b.diagnostics(),
        );
    };
    for (reader, detail) in burst.iter().enumerate() {
        assert!(
            detail["activity_nodes"]
                .as_array()
                .expect("activity nodes")
                .iter()
                .all(|node| node["status"] == "answered"),
            "burst reader {reader} received a failed healthy peer snapshot: {detail}\n\
             node A log:\n{}\nnode B log:\n{}",
            node_a.diagnostics(),
            node_b.diagnostics(),
        );
        assert!(
            detail["deliveries"]
                .as_array()
                .expect("deliveries")
                .iter()
                .any(|delivery| delivery["node_id"] == remote_node),
            "burst reader {reader} lost node B's delivery: {detail}\n\
             node A log:\n{}\nnode B log:\n{}",
            node_a.diagnostics(),
            node_b.diagnostics(),
        );
    }
    assert_eq!(
        metric_value(
            &client,
            &b_base,
            "plurx_cluster_activity_auth_admission_refusals_total",
        )
        .await,
        auth_refusals_before,
        "the coalesced valid wave must not hit the receiver authority guard"
    );
    assert_eq!(
        metric_value(
            &client,
            &b_base,
            "plurx_cluster_activity_key_lookup_refusals_total",
        )
        .await,
        key_refusals_before,
        "the coalesced valid wave must not hit the receiver key-lookup guard"
    );

    // Summary and detail are two views of one process-wide peer wave. Expire
    // every preceding wave deliberately, the burst's and any node A
    // background reader's: neither may decide whether this assertion starts
    // from a live snapshot.
    let before_views = proxy.expired_wave().await;
    let (summary, detail) = tokio::join!(
        async {
            client
                .get(format!("{a_base}/api/v1/activity"))
                .bearer_auth(&token)
                .send()
                .await
                .expect("Activity summary request")
        },
        activity_detail(&client, &a_base, &token),
    );
    assert_eq!(summary.status(), StatusCode::OK);
    let summary = summary
        .json::<Value>()
        .await
        .expect("Activity summary JSON");
    assert_eq!(
        proxy.request_count() - before_views,
        1,
        "summary and detail created more than one physical peer request"
    );
    assert!(
        detail["activity_nodes"]
            .as_array()
            .expect("activity nodes")
            .iter()
            .any(|node| node["node_id"] == remote_node && node["status"] == "answered"),
        "summary/detail sharing returned a failed healthy peer snapshot: {detail}\n\
         node A log:\n{}\nnode B log:\n{}",
        node_a.diagnostics(),
        node_b.diagnostics(),
    );
    // The summary can be the wave leader here, so this is the only place the
    // detail projection is proven to retain remote deliveries off a snapshot it
    // did not lead. Asserting peer status alone passed with the streams gone.
    assert!(
        detail["deliveries"]
            .as_array()
            .expect("deliveries")
            .iter()
            .any(|delivery| delivery["node_id"] == remote_node),
        "detail lost node B's remote-only streams on the summary-led wave: {detail}\n\
         node A log:\n{}\nnode B log:\n{}",
        node_a.diagnostics(),
        node_b.diagnostics(),
    );
    // Both views share that one wave, so the summary must count exactly the
    // remote deliveries the detail lists. The two-stream population itself was
    // proven above; the test keeps neither delivery fresh past that proof, so
    // the live count here is whatever node B still serves, not a constant.
    let remote_rows = detail["deliveries"]
        .as_array()
        .expect("deliveries")
        .iter()
        .filter(|delivery| delivery["node_id"] == remote_node)
        .count();
    let expected_label = if remote_rows == 1 {
        "1 active stream".to_owned()
    } else {
        format!("{remote_rows} active streams")
    };
    assert!(
        summary
            .as_array()
            .expect("Activity summary array")
            .iter()
            .any(|row| row["kind"] == "stream" && row["label"] == expected_label.as_str()),
        "summary disagreed with the shared wave's {remote_rows} remote deliveries: \
         {summary}\ndetail: {detail}\nnode A log:\n{}\nnode B log:\n{}",
        node_a.diagnostics(),
        node_b.diagnostics(),
    );

    // A later view beyond the completed-result TTL starts exactly one new
    // fanout. The paused-time unit pins the exact boundary itself.
    let after_views = proxy.expired_wave().await;
    let _ = activity_detail(&client, &a_base, &token).await;
    assert_eq!(proxy.request_count(), after_views + 1);

    // Replay one valid exact-request proof three times at once. Since #1732
    // the snapshot is an exact-request read: node B admits each nonce once,
    // so exactly one copy is answered and the other two are refused as
    // invalid proofs, by B itself, before any authority read. Node A must
    // report that 401 as an authentication refusal, never as transport. The
    // legacy per-sender Activity guard is no longer on this route, so its
    // counter does not move, and a replay never reaches the key-lookup guard.
    proxy.set(REPLAYED_PROOF_BURST);
    let (replay_wave, auth_before, key_before) =
        receiver_guard_baselines(&client, &b_base, &proxy).await;
    let replay_refused = activity_detail(&client, &a_base, &token).await;
    assert_eq!(
        proxy.request_count(),
        replay_wave + 1,
        "the replay read was not one fresh peer wave"
    );
    assert!(
        replay_refused["activity_nodes"]
            .as_array()
            .expect("activity nodes")
            .iter()
            .any(|node| node["node_id"] == remote_node && node["status"] == "refused"),
        "a replayed proof was not reported as refused: {replay_refused}"
    );
    let mut replayed = proxy.replayed_answers();
    replayed.sort_by_key(|(status, _)| status.as_u16());
    assert_eq!(
        replayed,
        vec![
            (StatusCode::OK, None),
            (StatusCode::UNAUTHORIZED, Some("invalid_proof".to_owned())),
            (StatusCode::UNAUTHORIZED, Some("invalid_proof".to_owned())),
        ],
        "node B must answer one copy of a replayed proof and refuse the rest"
    );
    assert_eq!(
        metric_value(
            &client,
            &b_base,
            "plurx_cluster_activity_auth_admission_refusals_total",
        )
        .await,
        auth_before
    );
    assert_eq!(
        metric_value(
            &client,
            &b_base,
            "plurx_cluster_activity_key_lookup_refusals_total",
        )
        .await,
        key_before
    );

    // Five forged cold-key envelopes consume the receiver's four admitted
    // misses and drive the separate global guard. They cannot reach the
    // verified-sender authority guard.
    proxy.set(KEY_LOOKUP_BURST);
    let (key_wave, auth_before, key_before) =
        receiver_guard_baselines(&client, &b_base, &proxy).await;
    let key_refused = activity_detail(&client, &a_base, &token).await;
    assert_eq!(
        proxy.request_count(),
        key_wave + 1,
        "the forged cold-key read was not one fresh peer wave: {key_refused}"
    );
    assert!(key_refused["activity_nodes"]
        .as_array()
        .expect("activity nodes")
        .iter()
        .any(|node| node["node_id"] == remote_node && node["status"] == "refused"));
    assert_eq!(
        metric_value(
            &client,
            &b_base,
            "plurx_cluster_activity_auth_admission_refusals_total",
        )
        .await,
        auth_before
    );
    let key_after = metric_value(
        &client,
        &b_base,
        "plurx_cluster_activity_key_lookup_refusals_total",
    )
    .await;
    assert!(
        key_after > key_before,
        "node B key-lookup refusals: before {key_before}, after {key_after}"
    );

    proxy.set(HTTP_ERROR);
    let http_error_wave = proxy.expired_wave().await;
    let http_error = activity_detail(&client, &a_base, &token).await;
    assert_eq!(proxy.request_count(), http_error_wave + 1);
    assert!(http_error["activity_nodes"]
        .as_array()
        .expect("activity nodes")
        .iter()
        .any(|node| node["node_id"] == remote_node && node["status"] == "http_error"));
    assert!(http_error["deliveries"]
        .as_array()
        .expect("deliveries")
        .iter()
        .all(|delivery| delivery["node_id"] != remote_node));

    proxy.set(HUNG);
    let hung_wave = proxy.expired_wave().await;
    let started = Instant::now();
    let timed_out = activity_detail(&client, &a_base, &token).await;
    let elapsed = started.elapsed();
    assert_eq!(proxy.request_count(), hung_wave + 1);
    assert!(
        elapsed >= Duration::from_millis(1_500),
        "hung peer returned too early: {elapsed:?}"
    );
    assert!(
        elapsed < ACTIVITY_TIMEOUT_WALL_CEILING,
        "hung peer exceeded the common deadline plus scheduler allowance: {elapsed:?}"
    );
    assert!(timed_out["activity_nodes"]
        .as_array()
        .expect("activity nodes")
        .iter()
        .any(|node| node["node_id"] == remote_node && node["status"] == "timed_out"));

    // A stopped listener is the transport-only unreachable case. An HTTP 503
    // above must never be collapsed into this outcome.
    proxy.stop().await;
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let unreachable = activity_detail(&client, &a_base, &token).await;
    assert!(unreachable["activity_nodes"]
        .as_array()
        .expect("activity nodes")
        .iter()
        .any(|node| node["node_id"] == remote_node && node["status"] == "unreachable"));

    drop(node_b);
    drop(node_a);
}

fn two_voter_config(
    http: u16,
    data: &Path,
    raft: u16,
    api: u16,
    join_token_file: Option<&Path>,
) -> String {
    let mut config = format!(
        "[server]\nbind = \"127.0.0.1:{http}\"\n\
         [storage]\ndata_dir = \"{}\"\n\
         [cluster]\nraft_bind = \"127.0.0.1:{raft}\"\n\
         api_bind = \"127.0.0.1:{api}\"\n\
         advertise_host = \"127.0.0.1\"\n\
         artwork_url = \"http://127.0.0.1:{http}\"\n",
        toml_path(data),
    );
    match join_token_file {
        Some(token_file) => config.push_str(&format!(
            "join_token_file = \"{}\"\n",
            toml_path(token_file)
        )),
        None => config.push_str(&format!("join_url = \"http://127.0.0.1:{http}\"\n")),
    }
    config
}

/// How a test's voters listen.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    Loopback,
    /// All interfaces, which is what starts a node's GDM responder. It takes
    /// the UDP port with the HTTP port's number; Bonjour stays off the LAN.
    Discoverable,
}

fn spawn_voter(reach: Reach, http: u16, config: &Path, log: PathBuf, hostname: &str) -> Daemon {
    if reach == Reach::Discoverable {
        let loopback = std::fs::read_to_string(config).expect("voter config");
        let wildcard = loopback.replace(
            &format!("bind = \"127.0.0.1:{http}\"\n"),
            &format!("bind = \"0.0.0.0:{http}\"\njellyfin_port = 0\n"),
        );
        assert_ne!(loopback, wildcard, "the HTTP bind is rewritten");
        std::fs::write(config, wildcard).expect("discoverable voter config");
    }
    Daemon::spawn_with(
        config,
        log,
        hostname,
        SchedulerCadence::Production,
        |command| {
            if reach == Reach::Discoverable {
                command
                    .env("PLURX_GDM_PORT", http.to_string())
                    .env("PLURX_MDNS_ADVERTISE", "0");
            }
        },
    )
}

fn two_voter_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(60))
        .build()
        .expect("test client")
}

/// Two joined voters on loopback: node A bootstrapped with the `owner`
/// admin, node B joined through a one-use token.
struct TwoVoters {
    node_a: Daemon,
    node_b: Daemon,
    a_base: String,
    b_base: String,
    token: String,
    /// Node A's roster once both voters are listed.
    roster: Value,
}

async fn start_two_voters(client: &reqwest::Client, root: &Path) -> TwoVoters {
    start_two_voters_reaching(client, root, Reach::Loopback).await
}

async fn start_two_voters_reaching(
    client: &reqwest::Client,
    root: &Path,
    reach: Reach,
) -> TwoVoters {
    let mut reserved = reserved_ports(6);
    let [a_http, a_raft, a_api, b_http, b_raft, b_api] =
        std::array::from_fn(|index| reserved[index].port);

    let a_data = root.join("node-a");
    std::fs::create_dir_all(&a_data).expect("node A data");
    drop(SqliteStore::open(&a_data.join("plurx.db")).expect("legacy SQLite source"));
    let a_config = root.join("node-a.toml");
    std::fs::write(
        &a_config,
        two_voter_config(a_http, &a_data, a_raft, a_api, None),
    )
    .expect("node A config");
    for port in &mut reserved[..3] {
        port.release();
    }
    let mut node_a = spawn_voter(
        reach,
        a_http,
        &a_config,
        root.join("node-a.log"),
        "plurx-node-a",
    );
    wait_ready(client, &mut node_a, a_http).await;
    let a_base = format!("http://127.0.0.1:{a_http}");
    let setup = client
        .post(format!("{a_base}/api/v1/setup"))
        .json(&json!({"username":"owner","password":"cluster-proof-password"}))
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

    let b_data = root.join("node-b");
    std::fs::create_dir_all(&b_data).expect("node B data");
    let join_file = root.join("node-b.join");
    std::fs::write(&join_file, format!("{join_token}\n")).expect("write join token");
    std::fs::set_permissions(&join_file, Permissions::from_mode(0o600))
        .expect("protect join token");
    let b_config = root.join("node-b.toml");
    std::fs::write(
        &b_config,
        two_voter_config(b_http, &b_data, b_raft, b_api, Some(&join_file)),
    )
    .expect("node B config");
    for port in &mut reserved[3..] {
        port.release();
    }
    let mut node_b = spawn_voter(
        reach,
        b_http,
        &b_config,
        root.join("node-b.log"),
        "plurx-node-b",
    );
    wait_ready(client, &mut node_b, b_http).await;
    let b_base = format!("http://127.0.0.1:{b_http}");
    let roster = wait_for_voters(client, &mut node_a, &a_base, &token, 2).await;
    TwoVoters {
        node_a,
        node_b,
        a_base,
        b_base,
        token,
        roster,
    }
}

/// CLUSTER-DRILLS-2026-10-11 F1: the `backup:cluster` lease can land on any
/// voter, and a follower cannot propose the leader-only `RTT` entry that
/// anchored the cut. A backup requested on the follower must build there,
/// and its cut must cover a write the leader committed before the request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_follower_builds_the_portable_cluster_backup() {
    let root = canonical_tempdir();
    let client = two_voter_client();
    let TwoVoters {
        mut node_a,
        mut node_b,
        a_base,
        b_base,
        token,
        roster,
    } = start_two_voters(&client, root.path()).await;
    let local_node = roster["local_node_id"].as_str().expect("local node id");
    let nodes = roster["nodes"].as_array().expect("node rows");
    let leader = nodes
        .iter()
        .find(|node| node["is_leader"].as_bool() == Some(true))
        .and_then(|node| node["node_id"].as_str())
        .expect("a leader");
    let follower = nodes
        .iter()
        .filter_map(|node| node["node_id"].as_str())
        .find(|node_id| *node_id != leader)
        .expect("a follower")
        .to_owned();
    let (leader_base, follower_base) = if leader == local_node {
        (a_base.as_str(), b_base.as_str())
    } else {
        (b_base.as_str(), a_base.as_str())
    };

    // A write the leader commits before the backup is requested.
    let media = root.path().join("media");
    std::fs::create_dir_all(&media).expect("media directory");
    let library = client
        .post(format!("{leader_base}/api/v1/libraries"))
        .bearer_auth(&token)
        .json(&json!({"name":"Backup cut proof","kind":"movies","paths":[media.to_string_lossy()]}))
        .send()
        .await
        .expect("create library on the leader");
    assert_eq!(library.status(), StatusCode::OK);

    let destination = root.path().join("backups");
    std::fs::create_dir_all(&destination).expect("backup destination");
    let response = client
        .post(format!("{follower_base}/api/v1/cluster/backups"))
        .bearer_auth(&token)
        .json(&json!({"output": destination.to_string_lossy()}))
        .send()
        .await
        .expect("request a backup on the follower");
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    node_a.assert_running("after the follower backup");
    node_b.assert_running("after the follower backup");
    assert_eq!(
        status,
        StatusCode::OK,
        "the follower refused to build a backup: {body}\nnode A: {}\nnode B: {}",
        node_a.diagnostics(),
        node_b.diagnostics()
    );
    let body: Value = serde_json::from_str(&body).expect("backup JSON");
    assert_eq!(body["status"], "ok", "{body}");
    let manifest = &body["manifest"];
    assert_eq!(manifest["node_id"].as_str(), Some(follower.as_str()));
    assert!(manifest["raft_cut"]["index"]
        .as_u64()
        .is_some_and(|index| index > 0));
    assert_eq!(
        manifest["table_counts"]["libraries"].as_u64(),
        Some(1),
        "the follower's cut misses the library the leader committed first: {manifest}"
    );
    assert!(body["path"]
        .as_str()
        .is_some_and(|path| Path::new(path).is_dir()));
}

/// CLUSTER-DRILLS-2026-10-11 F6: two sign-outs at the same moment, one
/// through each voter. Each passes its own node's admission queue, and the
/// membership exclusion both need is one cluster-wide row, so one of them
/// finds it held by the other. Both must succeed and both tokens must stop
/// working; refusing the second used to leave its user signed in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_sign_outs_through_both_voters_both_revoke() {
    let root = canonical_tempdir();
    let client = two_voter_client();
    let mut voters = start_two_voters(&client, root.path()).await;
    let login = |base: String| {
        let client = client.clone();
        async move {
            let response = client
                .post(format!("{base}/api/v1/auth/login"))
                .json(&json!({"username":"owner","password":"cluster-proof-password"}))
                .send()
                .await
                .expect("login");
            assert_eq!(response.status(), StatusCode::OK);
            response.json::<Value>().await.expect("login JSON")["token"]
                .as_str()
                .expect("login token")
                .to_owned()
        }
    };
    let logout = |base: String, token: String| {
        let client = client.clone();
        async move {
            let response = client
                .post(format!("{base}/api/v1/auth/logout"))
                .bearer_auth(&token)
                .send()
                .await
                .expect("logout");
            let status = response.status();
            (status, response.text().await.unwrap_or_default())
        }
    };
    // The revocation capability is published by the heartbeats that follow
    // the join; a lone sign-out proves it before the contended rounds.
    let ready_by = Instant::now() + Duration::from_secs(60);
    loop {
        let token = login(voters.a_base.clone()).await;
        let (status, body) = logout(voters.a_base.clone(), token).await;
        if status == StatusCode::OK {
            break;
        }
        assert!(
            Instant::now() < ready_by,
            "a lone sign-out never succeeded: {status} {body}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    for round in 0..5 {
        let (a_token, b_token) =
            tokio::join!(login(voters.a_base.clone()), login(voters.b_base.clone()));
        let ((a_status, a_body), (b_status, b_body)) = tokio::join!(
            logout(voters.a_base.clone(), a_token.clone()),
            logout(voters.b_base.clone(), b_token.clone())
        );
        voters.node_a.assert_running("after simultaneous sign-outs");
        voters.node_b.assert_running("after simultaneous sign-outs");
        assert_eq!(
            (a_status, b_status),
            (StatusCode::OK, StatusCode::OK),
            "round {round}: node A answered {a_body}; node B answered {b_body}"
        );
        for (base, token) in [(&voters.a_base, &a_token), (&voters.b_base, &b_token)] {
            let me = client
                .get(format!("{base}/api/v1/me"))
                .bearer_auth(token)
                .send()
                .await
                .expect("signed-out token probe");
            assert_eq!(
                me.status(),
                StatusCode::UNAUTHORIZED,
                "round {round}: a signed-out token still works on {base}"
            );
        }
    }
}

/// Join one more voter through node A, returning it and its base URL.
async fn join_voter(
    client: &reqwest::Client,
    root: &Path,
    voters: &TwoVoters,
    name: &str,
    reach: Reach,
) -> (Daemon, String) {
    let mut reserved = reserved_ports(3);
    let [http, raft, api] = std::array::from_fn(|index| reserved[index].port);
    let issued = client
        .post(format!("{}/api/v1/cluster/join-tokens", voters.a_base))
        .bearer_auth(&voters.token)
        .json(&json!({"expires_in_seconds":600}))
        .send()
        .await
        .expect("issue join token");
    assert_eq!(issued.status(), StatusCode::OK);
    let join_token = issued.json::<Value>().await.expect("join-token JSON")["token"]
        .as_str()
        .expect("join token")
        .to_owned();
    let data = root.join(name);
    std::fs::create_dir_all(&data).expect("joiner data");
    let join_file = root.join(format!("{name}.join"));
    std::fs::write(&join_file, format!("{join_token}\n")).expect("write join token");
    std::fs::set_permissions(&join_file, Permissions::from_mode(0o600))
        .expect("protect join token");
    let config = root.join(format!("{name}.toml"));
    std::fs::write(
        &config,
        two_voter_config(http, &data, raft, api, Some(&join_file)),
    )
    .expect("joiner config");
    for port in &mut reserved {
        port.release();
    }
    let mut daemon = spawn_voter(
        reach,
        http,
        &config,
        root.join(format!("{name}.log")),
        &format!("plurx-{name}"),
    );
    wait_ready(client, &mut daemon, http).await;
    (daemon, format!("http://127.0.0.1:{http}"))
}

/// Three joined voters: the leader, and a follower to remove.
struct ThreeVoters {
    voters: TwoVoters,
    node_c: Daemon,
    leader_base: String,
    target: String,
    /// Which of node A, B and C (0, 1, 2) the target is.
    target_index: usize,
    /// Which of node A, B and C the leader was when the cluster formed.
    leader_index: usize,
    /// Node A, B and C's HTTP bases, in that order.
    bases: [String; 3],
}

impl ThreeVoters {
    async fn start(client: &reqwest::Client, root: &Path) -> Self {
        Self::start_reaching(client, root, Reach::Loopback).await
    }

    async fn start_reaching(client: &reqwest::Client, root: &Path, reach: Reach) -> Self {
        let mut voters = start_two_voters_reaching(client, root, reach).await;
        let (node_c, c_base) = join_voter(client, root, &voters, "node-c", reach).await;
        let roster =
            wait_for_voters(client, &mut voters.node_a, &voters.a_base, &voters.token, 3).await;
        let mut bases = Vec::new();
        for base in [&voters.a_base, &voters.b_base, &c_base] {
            let own: Value = client
                .get(format!("{base}/api/v1/cluster/nodes"))
                .bearer_auth(&voters.token)
                .send()
                .await
                .expect("own roster")
                .json()
                .await
                .expect("own roster JSON");
            let node_id = own["local_node_id"]
                .as_str()
                .expect("local node id")
                .to_owned();
            bases.push((node_id, base.clone()));
        }
        let leader = roster["nodes"]
            .as_array()
            .expect("node rows")
            .iter()
            .find(|node| node["is_leader"].as_bool() == Some(true))
            .and_then(|node| node["node_id"].as_str())
            .expect("a leader")
            .to_owned();
        let leader_base = bases
            .iter()
            .find(|(node_id, _)| *node_id == leader)
            .map(|(_, base)| base.clone())
            .expect("the leader's base");
        let target_index = bases
            .iter()
            .position(|(node_id, _)| *node_id != leader)
            .expect("a follower");
        let leader_index = bases
            .iter()
            .position(|(node_id, _)| *node_id == leader)
            .expect("the leader's index");
        Self {
            voters,
            node_c,
            leader_base,
            target: bases[target_index].0.clone(),
            target_index,
            leader_index,
            bases: std::array::from_fn(|index| bases[index].1.clone()),
        }
    }

    fn target_daemon(&mut self) -> &mut Daemon {
        self.daemon(self.target_index)
    }

    fn daemon(&mut self, index: usize) -> &mut Daemon {
        match index {
            0 => &mut self.voters.node_a,
            1 => &mut self.voters.node_b,
            _ => &mut self.node_c,
        }
    }

    fn diagnostics(&self) -> String {
        format!(
            "node A: {}\nnode B: {}\nnode C: {}",
            self.voters.node_a.diagnostics(),
            self.voters.node_b.diagnostics(),
            self.node_c.diagnostics()
        )
    }

    /// Remove the target through the leader's operator route. Answers that
    /// name a condition the cluster clears on its own are retried until
    /// `within`; anything else, the old `no such column` included, fails at
    /// once.
    async fn remove_target(
        &self,
        client: &reqwest::Client,
        retryable: &[&str],
        within: Duration,
    ) -> Value {
        let ready_by = Instant::now() + within;
        let removed = loop {
            let response = client
                .delete(format!(
                    "{}/api/v1/cluster/nodes/{}",
                    self.leader_base, self.target
                ))
                .bearer_auth(&self.voters.token)
                .send()
                .await
                .expect("remove a follower");
            let status = response.status();
            let body: Value = response.json().await.unwrap_or_default();
            if status == StatusCode::OK {
                break body;
            }
            let code = body["code"].as_str().unwrap_or_default();
            assert!(
                retryable.contains(&code) && Instant::now() < ready_by,
                "voter removal answered {status} {body}\n{}",
                self.diagnostics()
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        };
        assert_eq!(
            removed["capacity"]["voting_nodes"].as_u64(),
            Some(2),
            "{removed}"
        );
        assert!(
            removed["nodes"]
                .as_array()
                .expect("node rows")
                .iter()
                .all(|node| node["node_id"] != self.target.as_str() || node["is_voter"] == false),
            "the removed follower is still a voter: {removed}"
        );
        removed
    }
}

/// One voter's own Raft view, read from its store-free `/metrics`: its term,
/// whether it knows a leader, and whether it is that leader. `None` when the
/// process does not answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RaftView {
    term: u64,
    leader_known: bool,
    is_leader: bool,
}

async fn raft_view(client: &reqwest::Client, base: &str) -> Option<RaftView> {
    let body = client
        .get(format!("{base}/metrics"))
        .timeout(Duration::from_millis(500))
        .send()
        .await
        .ok()?
        .text()
        .await
        .ok()?;
    let value = |name: &str| {
        body.lines().find_map(|line| {
            let (metric, value) = line.split_once(' ')?;
            (metric == name)
                .then(|| value.parse::<u64>().ok())
                .flatten()
        })
    };
    Some(RaftView {
        term: value("plurx_raft_current_term")?,
        leader_known: value("plurx_raft_leader_known")? == 1,
        is_leader: value("plurx_raft_is_leader")? == 1,
    })
}

/// The survivors' common leader: both know a leader in the same term and one
/// of them is it. Raft has one leader per term, so that names who both follow.
fn surviving_leader(views: &[(usize, Option<RaftView>)]) -> Option<(usize, u64)> {
    let term = views.first()?.1?.term;
    if views
        .iter()
        .any(|(_, view)| view.is_none_or(|view| !view.leader_known || view.term != term))
    {
        return None;
    }
    views
        .iter()
        .find(|(_, view)| view.is_some_and(|view| view.is_leader))
        .map(|(index, _)| (*index, term))
}

/// Wait until the leader's roster shows both followers as handoff candidates:
/// reachable, out of maintenance, with zero apply lag. A stopping leader's
/// handoff chooses from exactly this roster.
async fn wait_for_handoff_candidates(client: &reqwest::Client, cluster: &mut ThreeVoters) {
    let deadline = Instant::now() + Duration::from_secs(90);
    let leader_base = cluster.leader_base.clone();
    let token = cluster.voters.token.clone();
    loop {
        let leader_index = cluster.leader_index;
        cluster
            .daemon(leader_index)
            .assert_running("waiting for handoff candidates");
        if let Ok(response) = client
            .get(format!("{leader_base}/api/v1/cluster/nodes"))
            .bearer_auth(&token)
            .send()
            .await
        {
            if let Ok(body) = response.json::<Value>().await {
                if body["nodes"].as_array().is_some_and(|nodes| {
                    nodes.len() == 3
                        && nodes.iter().all(|node| {
                            node["is_voter"] == true
                                && node["reachable"] == true
                                && node["maintenance"] == false
                                && (node["is_leader"] == true
                                    || node["apply_lag_entries"].as_u64() == Some(0))
                        })
                }) {
                    return;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "the followers never became handoff candidates\n{}",
            cluster.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Audit C2: SIGTERM to the leader's plurxd moves leadership to a survivor
/// while the old process is still draining, and that leader holds after the
/// old process exits. Before, the leader led through its whole drain and
/// stopped Raft cold, and the survivors waited out a timeout election.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sigterm_on_the_leader_moves_leadership_before_its_raft_stops() {
    let root = canonical_tempdir();
    let client = two_voter_client();
    let mut cluster = ThreeVoters::start(&client, root.path()).await;
    wait_for_handoff_candidates(&client, &mut cluster).await;
    // Older than its 4 s leader lease, as any leader a deploy stops is.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let leader = cluster.leader_index;
    let before = raft_view(&client, &cluster.bases[leader])
        .await
        .expect("the leader answers metrics");
    assert!(before.is_leader, "node {leader} leads: {before:?}");
    let survivors = (0..3).filter(|index| *index != leader).collect::<Vec<_>>();

    let survivor_count = survivors.len();
    let exit = cluster.daemon(leader).exit_watch();
    cluster.daemon(leader).terminate();
    let signalled = Instant::now();
    // Evidence only from answered samples: a sample a busy survivor does not
    // answer in time proves nothing either way.
    let mut first_named = vec![None::<(Instant, u64)>; 3];
    let mut successor = None::<(usize, u64)>;
    let mut answered = 0_u32;
    let mut exited_at = None::<Instant>;
    loop {
        for index in survivors.iter().copied() {
            let Some(view) = raft_view(&client, &cluster.bases[index]).await else {
                continue;
            };
            answered += 1;
            if view.term > before.term && view.is_leader {
                match successor {
                    None => successor = Some((index, view.term)),
                    Some(known) => assert_eq!(
                        known,
                        (index, view.term),
                        "two survivors led after the handoff\n{}",
                        cluster.diagnostics()
                    ),
                }
            }
            if let Some((at, named_term)) = first_named[index] {
                // Once a survivor follows the successor it must keep doing so.
                assert!(
                    view.leader_known && view.term == named_term,
                    "survivor {index} stopped following the successor {:?} after SIGTERM \
                     (named at {:?}): {view:?}\n{}",
                    signalled.elapsed(),
                    at - signalled,
                    cluster.diagnostics()
                );
            } else if view.leader_known && view.term > before.term {
                first_named[index] = Some((Instant::now(), view.term));
            }
        }
        if exited_at.is_none() {
            exited_at = exit.try_recv().ok();
        }
        let named = survivors
            .iter()
            .filter(|index| first_named[**index].is_some())
            .count();
        assert!(
            named == survivor_count || signalled.elapsed() < Duration::from_secs(3),
            "no surviving leader named by both survivors within 3 s of SIGTERM: \
             {first_named:?}\n{}",
            cluster.diagnostics()
        );
        assert!(
            signalled.elapsed() < Duration::from_secs(120),
            "the old leader never finished its drain\n{}",
            cluster.diagnostics()
        );
        if exited_at.is_some_and(|at| at.elapsed() >= Duration::from_secs(10)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let exited_at = exited_at.expect("the loop ends after the exit");
    let status = cluster
        .daemon(leader)
        .exited()
        .expect("the dedicated wait saw the old leader exit");
    assert!(
        status.success(),
        "the old leader's drain ended {status}\n{}",
        cluster.diagnostics()
    );
    let (successor, term) = successor.expect("a survivor led after the handoff");
    for index in survivors.iter().copied() {
        let (named, named_term) = first_named[index].expect("both survivors named the successor");
        assert_eq!(
            named_term, term,
            "survivor {index} named a leader in another term"
        );
        assert!(
            named < exited_at,
            "survivor {index} first named the successor {:?} after SIGTERM, but the old \
             process exited at {:?}\n{}",
            named - signalled,
            exited_at - signalled,
            cluster.diagnostics()
        );
    }
    // At least half the 100 ms rounds over the whole window were answered by
    // each survivor on average: enough samples that "held" means something.
    let rounds = (exited_at - signalled + Duration::from_secs(10)).as_millis() / 100;
    assert!(
        u128::from(answered) >= rounds,
        "only {answered} survivor samples answered over {rounds} rounds"
    );
    println!(
        "sigterm on the leader: node {leader} -> node {successor}, term {} -> {term}, \
         named {:?} after SIGTERM, old process exited {:?} after it, {answered} answered samples",
        before.term,
        survivors
            .iter()
            .filter_map(|index| first_named[*index].map(|(at, _)| at))
            .max()
            .map(|at| at - signalled)
            .unwrap_or_default(),
        exited_at - signalled
    );
}

/// Audit C7: a follower whose database Raft core dies on a storage error
/// ends its process with a non-zero status instead of serving fenced for
/// hours; the other two keep a leader; once storage is back, a restart
/// rejoins. The storage error is real: the follower's snapshots directory is
/// replaced by a file, so the backup's snapshot build cannot write, and
/// OpenRaft 0.9 makes a failed build fatal to its core.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_follower_whose_raft_core_dies_exits_non_zero_and_rejoins_after_restart() {
    let root = canonical_tempdir();
    let client = two_voter_client();
    let mut cluster = ThreeVoters::start(&client, root.path()).await;
    wait_for_handoff_candidates(&client, &mut cluster).await;
    let follower = cluster.target_index;
    let name = ["node-a", "node-b", "node-c"][follower];
    let snapshots = state_machine_snapshots(&root.path().join(name));
    let parked = snapshots.with_file_name("snapshots.parked");
    std::fs::rename(&snapshots, &parked).expect("park the snapshots directory");
    std::fs::write(&snapshots, b"not a directory").expect("block the snapshots path");

    let destination = root.path().join("backups");
    std::fs::create_dir_all(&destination).expect("backup destination");
    // The answer does not matter: the build this asks for is what kills the
    // core.
    let _ = client
        .post(format!(
            "{}/api/v1/cluster/backups",
            cluster.bases[follower]
        ))
        .bearer_auth(&cluster.voters.token)
        .json(&json!({"output": destination.to_string_lossy()}))
        .timeout(Duration::from_secs(20))
        .send()
        .await;
    let deadline = Instant::now() + Duration::from_secs(90);
    let status = loop {
        if let Some(status) = cluster.daemon(follower).exited() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "the follower kept running with a dead Raft core\n{}",
            cluster.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert!(
        !status.success(),
        "a dead core must exit non-zero for its supervisor: {status}\n{}",
        cluster.diagnostics()
    );
    let log = cluster.daemon(follower).diagnostics();
    assert!(
        log.contains("the database Raft core stopped with a fatal error"),
        "the exit names the dead core:\n{log}"
    );
    // The drained store closed its SQL writer, which removes the lock file;
    // a lock left behind would make auto-heal rebuild the state machine on
    // the restart below, and the rejoin would still pass.
    let lock = snapshots.with_file_name("lock");
    assert!(
        !lock.exists(),
        "a dead core's drain releases the state machine lock {}",
        lock.display()
    );
    let others = (0..3)
        .filter(|index| *index != follower)
        .collect::<Vec<_>>();
    let mut views = Vec::new();
    for index in others.iter().copied() {
        views.push((index, raft_view(&client, &cluster.bases[index]).await));
    }
    assert!(
        surviving_leader(&views).is_some(),
        "the other two keep a leader: {views:?}\n{}",
        cluster.diagnostics()
    );

    std::fs::remove_file(&snapshots).expect("unblock the snapshots path");
    std::fs::rename(&parked, &snapshots).expect("restore the snapshots directory");
    let config = root.path().join(format!("{name}.toml"));
    *cluster.daemon(follower) = Daemon::spawn(
        &config,
        root.path().join(format!("{name}-restarted.log")),
        &format!("plurx-{name}"),
    );
    let port = cluster.bases[follower]
        .rsplit(':')
        .next()
        .and_then(|port| port.parse::<u16>().ok())
        .expect("follower port");
    wait_ready(&client, cluster.daemon(follower), port).await;
    let token = cluster.voters.token.clone();
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let rejoined = raft_view(&client, &cluster.bases[follower])
            .await
            .is_some_and(|view| view.leader_known && !view.is_leader);
        // Whoever leads now: leadership may have moved since the fault.
        let mut leader_base = None;
        for base in &cluster.bases {
            if raft_view(&client, base)
                .await
                .is_some_and(|view| view.is_leader)
            {
                leader_base = Some(base.clone());
                break;
            }
        }
        let reachable = match &leader_base {
            Some(leader_base) => client
                .get(format!("{leader_base}/api/v1/cluster/nodes"))
                .bearer_auth(&token)
                .send()
                .await
                .ok(),
            None => None,
        };
        let roster_ok = match reachable {
            Some(response) => response.json::<Value>().await.is_ok_and(|body| {
                body["nodes"].as_array().is_some_and(|nodes| {
                    nodes.len() == 3
                        && nodes
                            .iter()
                            .all(|node| node["is_voter"] == true && node["reachable"] == true)
                })
            }),
            None => false,
        };
        if rejoined && roster_ok {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the restarted follower did not rejoin\n{}",
            cluster.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// The voter's one `state_machine/snapshots` directory under its data root.
fn state_machine_snapshots(data: &Path) -> PathBuf {
    let mut stack = vec![data.to_path_buf()];
    let mut found = Vec::new();
    while let Some(directory) = stack.pop() {
        for entry in std::fs::read_dir(&directory).expect("readable data dir") {
            let path = entry.expect("data entry").path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name == "snapshots")
                    && path
                        .parent()
                        .is_some_and(|parent| parent.ends_with("state_machine"))
                {
                    found.push(path.clone());
                }
                stack.push(path);
            }
        }
    }
    assert_eq!(
        found.len(),
        1,
        "exactly one live state machine under {}: {found:?}",
        data.display()
    );
    found.remove(0)
}

/// A follower's SIGTERM moves nothing: the leader and its term hold through
/// the follower's whole drain and after it exits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sigterm_on_a_follower_changes_no_leader() {
    let root = canonical_tempdir();
    let client = two_voter_client();
    let mut cluster = ThreeVoters::start(&client, root.path()).await;
    wait_for_handoff_candidates(&client, &mut cluster).await;
    let leader = cluster.leader_index;
    let follower = cluster.target_index;
    let others = (0..3)
        .filter(|index| *index != follower)
        .collect::<Vec<_>>();
    let before = raft_view(&client, &cluster.bases[leader])
        .await
        .expect("the leader answers metrics");
    assert!(before.is_leader, "node {leader} leads: {before:?}");

    cluster.daemon(follower).terminate();
    let signalled = Instant::now();
    let mut exited_at = None;
    loop {
        let mut views = Vec::new();
        for index in others.iter().copied() {
            views.push((index, raft_view(&client, &cluster.bases[index]).await));
        }
        assert_eq!(
            surviving_leader(&views),
            Some((leader, before.term)),
            "a follower's stop changed leadership ({:?} after SIGTERM): {views:?}\n{}",
            signalled.elapsed(),
            cluster.diagnostics()
        );
        if exited_at.is_none() {
            if let Some(status) = cluster.daemon(follower).exited() {
                assert!(status.success(), "the follower's drain ended {status}");
                exited_at = Some(Instant::now());
            } else {
                assert!(
                    signalled.elapsed() < Duration::from_secs(120),
                    "the follower never finished its drain\n{}",
                    cluster.diagnostics()
                );
            }
        }
        if exited_at.is_some_and(|at| at.elapsed() >= Duration::from_secs(10)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A cluster this young may not have published every member's removal
/// capability and clock observation yet; those answers name themselves.
const YOUNG_CLUSTER_REFUSALS: [&str; 2] =
    ["membership_upgrade_required", "cluster_clock_unbounded"];

/// CLUSTER-DRILLS-2026-10-11 F2: an operator removes a follower from three
/// voters, on the schema the daemon really creates. The removal proof once
/// read `last_applied_index` from `cluster_nodes`, which has no such column,
/// so every removal answered 503 and no lost member could be replaced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_operator_removes_a_follower_from_three_voters() {
    let root = canonical_tempdir();
    let client = two_voter_client();
    let cluster = ThreeVoters::start(&client, root.path()).await;
    cluster
        .remove_target(&client, &YOUNG_CLUSTER_REFUSALS, Duration::from_secs(60))
        .await;
}

/// The drill's real case: the follower is gone (killed, not stopped), so it
/// can never apply the removal barrier. The removal is proved instead by its
/// heartbeat going stale on the real schema, and until then answers that the
/// removal is pending.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_operator_removes_a_killed_follower_from_three_voters() {
    let root = canonical_tempdir();
    let client = two_voter_client();
    let mut cluster = ThreeVoters::start(&client, root.path()).await;
    cluster.target_daemon().kill();
    let mut retryable = YOUNG_CLUSTER_REFUSALS.to_vec();
    retryable.push("membership_removal_pending");
    cluster
        .remove_target(&client, &retryable, Duration::from_secs(150))
        .await;
}

/// One GDM answer, by header.
async fn gdm_search(base: &str) -> std::collections::BTreeMap<String, String> {
    let port: u16 = base
        .rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .expect("GDM port");
    let client = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("GDM client");
    client.connect(("127.0.0.1", port)).await.expect("connect");
    let mut buf = [0; 2048];
    for _ in 0..20 {
        // A responder that has not bound yet refuses the datagram.
        let _ = client.send(b"M-SEARCH * HTTP/1.0\r\n\r\n").await;
        if let Ok(Ok(read)) =
            tokio::time::timeout(Duration::from_millis(500), client.recv(&mut buf)).await
        {
            return String::from_utf8_lossy(&buf[..read])
                .lines()
                .filter_map(|line| line.split_once(": "))
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no GDM answer from {base}");
}

/// The `machineIdentifier` a Plex client reads at `path`.
async fn plex_identifier(client: &reqwest::Client, base: &str, path: &str) -> String {
    let response = client
        .get(format!("{base}{path}"))
        .header("X-Plex-Product", "cluster-proof")
        .send()
        .await
        .expect("Plex facade");
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    let body = response.text().await.expect("Plex facade body");
    body.split_once("machineIdentifier=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .unwrap_or_else(|| panic!("no machineIdentifier in {body}"))
        .0
        .to_owned()
}

/// Three real voters are one server to a Plex client: their GDM answers and
/// `/identity` carry the cluster id. The admin's switch makes every node its
/// own server and back, and a rename reaches GDM, with no restart. The web app
/// has one public address, and a sign-in there survives its serving node.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_voters_present_one_server_until_the_admin_shows_nodes() {
    let root = canonical_tempdir();
    let client = two_voter_client();
    let mut cluster = ThreeVoters::start_reaching(&client, root.path(), Reach::Discoverable).await;
    let bases = cluster.bases.clone();
    let mut nodes = Vec::new();
    let mut clusters = std::collections::BTreeSet::new();
    for base in &bases {
        let info: Value = client
            .get(format!("{base}/api/v1/server"))
            .send()
            .await
            .expect("server info")
            .json()
            .await
            .expect("server info JSON");
        assert_eq!(info["present_nodes"], false, "{info}");
        clusters.insert(info["instance_id"].as_str().expect("cluster id").to_owned());
        nodes.push(info["node_id"].as_str().expect("node id").to_owned());
    }
    assert_eq!(clusters.len(), 1, "one cluster id: {clusters:?}");
    let cluster_id = clusters.pop_first().expect("cluster id");
    assert_eq!(
        nodes
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        3,
        "three node ids: {nodes:?}"
    );

    // Off by default, on through a follower, off through another node.
    for (step, (present_nodes, through)) in [
        (None, 0),
        (Some(true), cluster.target_index),
        (Some(false), 0),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("Cinema {step}");
        let mut body = json!({"server_name": name});
        if let Some(present_nodes) = present_nodes {
            body["cluster_present_nodes"] = json!(present_nodes);
        }
        let saved = client
            .put(format!("{}/api/v1/settings", bases[through]))
            .bearer_auth(&cluster.voters.token)
            .json(&body)
            .send()
            .await
            .expect("save settings");
        assert_eq!(saved.status(), StatusCode::OK);
        for (base, node_id) in bases.iter().zip(&nodes) {
            let expected = if present_nodes == Some(true) {
                node_id
            } else {
                &cluster_id
            };
            // Each replica applies the save in its own time.
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let answer = gdm_search(base).await;
                assert_eq!(answer["Logical-Identifier"], cluster_id, "{answer:?}");
                assert_eq!(&answer["Node-Identifier"], node_id, "{answer:?}");
                let identity = plex_identifier(&client, base, "/identity").await;
                let capabilities = plex_identifier(&client, base, "/").await;
                if [&answer["Resource-Identifier"], &identity, &capabilities]
                    .iter()
                    .all(|shown| *shown == expected)
                    && answer["Name"] == name
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "step {step}: {base} shows {answer:?}, /identity {identity}, / {capabilities}; \
                     expected {expected}\n{}",
                    cluster.diagnostics()
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    // The web app's address: a save through one node sends page loads on every
    // node there, and the recovery command works through a node's own address.
    let saved = client
        .put(format!("{}/api/v1/settings", bases[0]))
        .bearer_auth(&cluster.voters.token)
        .json(&json!({"cluster_public_url": "https://cinema.example"}))
        .send()
        .await
        .expect("save the public address");
    assert_eq!(saved.status(), StatusCode::OK);
    await_page_loads(&bases, Some("https://cinema.example/some/page?x=1")).await;
    let cleared = clear_public_url(
        root.path(),
        &cluster.voters.token,
        &["--show-nodes", "--server", &bases[cluster.target_index]],
    )
    .await;
    assert!(cleared.status.success(), "{cleared:?}");
    await_page_loads(&bases, None).await;
    let settings: Value = client
        .get(format!("{}/api/v1/settings", bases[cluster.target_index]))
        .bearer_auth(&cluster.voters.token)
        .send()
        .await
        .expect("settings")
        .json()
        .await
        .expect("settings JSON");
    assert_eq!(settings["cluster_public_url"], "");
    assert_eq!(settings["cluster_present_nodes"], true);

    for (index, base) in bases.iter().enumerate() {
        cluster.daemon(index).assert_running("after the switch");
        let node: Value = client
            .get(format!("{base}/api/v1/server/node"))
            .bearer_auth(&cluster.voters.token)
            .send()
            .await
            .expect("server node")
            .json()
            .await
            .expect("server node JSON");
        assert_eq!(node["cluster_member"], true, "{node}");
    }

    // One sign-in at the public address, served by the leader, outlives it:
    // the same token reads and writes through another node under that name.
    let through = |method: reqwest::Method, index: usize, path: &str| {
        client
            .request(method, format!("{}{path}", bases[index]))
            .header(header::HOST, "cinema.example")
    };
    let served = cluster.leader_index;
    let other = cluster.target_index;
    let signed_in = through(reqwest::Method::POST, served, "/api/v1/auth/login")
        .json(&json!({"username": "owner", "password": "cluster-proof-password"}))
        .send()
        .await
        .expect("sign in");
    assert_eq!(signed_in.status(), StatusCode::OK);
    let session = signed_in.json::<Value>().await.expect("sign-in JSON")["token"]
        .as_str()
        .expect("session token")
        .to_owned();
    assert_ne!(session, cluster.voters.token, "a sign-in of its own");
    cluster.daemon(served).terminate();
    let deadline = Instant::now() + Duration::from_secs(120);
    while cluster.daemon(served).exited().is_none() {
        assert!(
            Instant::now() < deadline,
            "the serving node never stopped\n{}",
            cluster.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    for (method, path, body) in [
        (reqwest::Method::GET, "/api/v1/me", None),
        (
            reqwest::Method::PUT,
            "/api/v1/settings",
            Some(json!({"server_name": "Cinema after a stop"})),
        ),
    ] {
        // A new leader may take a moment; the sign-in is never refused.
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let mut request = through(method.clone(), other, path).bearer_auth(&session);
            if let Some(body) = &body {
                request = request.json(body);
            }
            let response = request.send().await.expect("the other node answers");
            let status = response.status();
            assert_ne!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
            if status == StatusCode::OK {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{method} {path} answered {status}\n{}",
                cluster.diagnostics()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let info: Value = through(reqwest::Method::GET, other, "/api/v1/server")
        .send()
        .await
        .expect("server info")
        .json()
        .await
        .expect("server info JSON");
    assert_eq!(info["name"], "Cinema after a stop", "{info}");
}

/// Run the real recovery command as an operator does, with the token in an
/// owner-only file under `root`.
async fn clear_public_url(root: &Path, token: &str, arguments: &[&str]) -> std::process::Output {
    let token_file = root.join("admin-token");
    std::fs::write(&token_file, token).expect("token file");
    std::fs::set_permissions(&token_file, Permissions::from_mode(0o600))
        .expect("owner-only token file");
    let config = root.join("node-a.toml");
    tokio::process::Command::new(env!("CARGO_BIN_EXE_plurxd"))
        .arg("--config")
        .arg(config)
        .args(["cluster", "clear-public-url", "--token-file"])
        .arg(&token_file)
        .args(arguments)
        .current_dir(root)
        .output()
        .await
        .expect("run the recovery command")
}

/// On a node with built-in HTTPS the settings API answers plain HTTP with a
/// redirect, and https with a certificate only that node knows. The recovery
/// command still works there from the plain loopback address, and trusts the
/// certificate only because it can read it from the node's data directory.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_recovery_command_works_on_a_node_with_its_own_https() {
    let root = canonical_tempdir();
    let mut ports = reserved_ports(4);
    let [http, raft, api, https] = std::array::from_fn(|index| ports[index].port);
    let data = root.path().join("node-a");
    std::fs::create_dir_all(&data).expect("node data");
    drop(SqliteStore::open(&data.join("plurx.db")).expect("legacy SQLite source"));
    let config = root.path().join("node-a.toml");
    std::fs::write(
        &config,
        format!(
            "{}[server.https]\nenabled = true\nport = {https}\n",
            two_voter_config(http, &data, raft, api, None)
        ),
    )
    .expect("node config");
    for port in &mut ports {
        port.release();
    }
    let mut daemon = Daemon::spawn(&config, root.path().join("node-a.log"), "plurx-node-a");
    wait_ready(&two_voter_client(), &mut daemon, http).await;

    let pem = std::fs::read(data.join("https/identity.pem")).expect("generated identity");
    let certificate = String::from_utf8(pem).expect("PEM");
    let end = "-----END CERTIFICATE-----";
    let certificate = &certificate[..certificate.find(end).expect("certificate") + end.len()];
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .add_root_certificate(
            reqwest::Certificate::from_pem(certificate.as_bytes()).expect("certificate"),
        )
        .build()
        .expect("client that trusts the node");
    let secure = format!("https://127.0.0.1:{https}");
    let setup = client
        .post(format!("{secure}/api/v1/setup"))
        .json(&json!({"username": "owner", "password": "cluster-proof-password"}))
        .send()
        .await
        .expect("setup");
    assert_eq!(setup.status(), StatusCode::OK);
    let token = setup.json::<Value>().await.expect("setup JSON")["token"]
        .as_str()
        .expect("token")
        .to_owned();
    let public_url = || async {
        let info: Value = client
            .get(format!("{secure}/api/v1/server"))
            .send()
            .await
            .expect("server info")
            .json()
            .await
            .expect("server info JSON");
        info["public_url"].as_str().map(str::to_owned)
    };
    let plain = format!("http://127.0.0.1:{http}");
    for server in [&plain, &secure] {
        let saved = client
            .put(format!("{secure}/api/v1/settings"))
            .bearer_auth(&token)
            .json(&json!({"cluster_public_url": "https://cinema.example"}))
            .send()
            .await
            .expect("save the public address");
        assert_eq!(saved.status(), StatusCode::OK);
        assert_eq!(
            public_url().await.as_deref(),
            Some("https://cinema.example")
        );

        // Without the node's certificate it is not trusted, and nothing is sent.
        let directory = data.join("https");
        let aside = data.join("https-aside");
        std::fs::rename(&directory, &aside).expect("hide the identity");
        let refused = clear_public_url(root.path(), &token, &["--server", server]).await;
        std::fs::rename(&aside, &directory).expect("restore the identity");
        assert_eq!(refused.status.code(), Some(3), "{refused:?}");
        let message = String::from_utf8_lossy(&refused.stderr).into_owned();
        assert!(
            message.contains("the public address was not cleared")
                && message.contains("certificate could not be read"),
            "{message}"
        );
        assert_eq!(
            public_url().await.as_deref(),
            Some("https://cinema.example")
        );

        let cleared = clear_public_url(root.path(), &token, &["--server", server]).await;
        assert!(cleared.status.success(), "{cleared:?}");
        assert_eq!(public_url().await, None);
    }
    let refused = clear_public_url(root.path(), "not-a-token", &["--server", &plain]).await;
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("refused the token"),
        "{refused:?}"
    );
    daemon.assert_running("after the recovery command");
}

/// Wait until a browser's page load on every node is sent to `target`, or is
/// served there when `target` is `None`.
async fn await_page_loads(bases: &[String], target: Option<&str>) {
    let browser = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("browser client");
    for base in bases {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let response = browser
                .get(format!("{base}/some/page?x=1"))
                .header(header::ACCEPT, "text/html")
                .send()
                .await
                .expect("page load");
            let status = response.status();
            let location = response
                .headers()
                .get(header::LOCATION)
                .map(|value| value.to_str().expect("location"));
            let expected = if target.is_some() {
                StatusCode::FOUND
            } else {
                StatusCode::OK
            };
            if status == expected && location == target {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{base} answered {status} {location:?}; expected {target:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

// ---------------------------------------------------------------------------
// Create-path Store operation counts (startup and tone-map handoff §5.3).
//
// SQLite records no operation counts, and there is no in-process `AppState`
// to wrap, so this is black-box: a real two-voter hiqlite cluster, a create
// posted over HTTP, and the corrected `create startup read budget finished`
// line parsed out of the ingress daemon's log. The media pool is left at its
// default (off), so the ingress node is always the owner and the local
// worker's Store operations land in the same request; every shape asserts
// that its `worker` phase was recorded, which is only true of a local start.

/// One parsed `create startup read budget finished` line.
#[derive(Debug)]
struct CreateBudgetLine {
    local_catalog_resolver_calls: u64,
    authority_reads: u64,
    local_reads: u64,
    mutations: u64,
    store_ms: u64,
    elapsed_ms: u64,
    phases: String,
    /// `(method, (authority, local, writes))`, sorted by method: the same
    /// operations by the Store method that issued them (D3a).
    methods: Vec<(String, (u64, u64, u64))>,
}

/// Parse the budget line's `methods=a=1/0/0,b=0/0/2` field.
fn parse_methods(text: &str) -> Vec<(String, (u64, u64, u64))> {
    let mut methods = text
        .split(',')
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let (name, counts) = entry
                .split_once('=')
                .unwrap_or_else(|| panic!("method entry without counts: {entry}"));
            let mut parts = counts.split('/').map(|part| {
                part.parse::<u64>()
                    .unwrap_or_else(|_| panic!("method counts are numbers: {entry}"))
            });
            let counts = (
                parts.next().expect("authority"),
                parts.next().expect("local"),
                parts.next().expect("writes"),
            );
            assert!(
                parts.next().is_none(),
                "method counts have three parts: {entry}"
            );
            (name.to_owned(), counts)
        })
        .collect::<Vec<_>>();
    methods.sort();
    methods
}

fn log_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}=");
    line.split_whitespace()
        .find_map(|token| token.strip_prefix(prefix.as_str()))
}

fn create_budget_lines(log: &str) -> Vec<CreateBudgetLine> {
    log.lines()
        .map(strip_ansi_csi)
        .filter(|line| line.contains("create startup read budget finished"))
        .map(|line| {
            let number = |key: &str| {
                log_field(&line, key)
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or_else(|| panic!("`{key}` missing from create budget line: {line}"))
            };
            CreateBudgetLine {
                local_catalog_resolver_calls: number("local_catalog_resolver_calls"),
                authority_reads: number("authority_reads"),
                local_reads: number("local_reads"),
                mutations: number("mutations"),
                store_ms: number("store_ms"),
                elapsed_ms: number("elapsed_ms"),
                phases: log_field(&line, "phases").unwrap_or_default().to_owned(),
                methods: parse_methods(log_field(&line, "methods").unwrap_or_default()),
            }
        })
        .collect()
}

#[test]
fn create_budget_line_parser_reads_the_corrected_fields() {
    let log = "2026-10-04T00:00:00Z  INFO plurxd::http::hls: create startup read budget \
               finished \x1b[3mfile_id\x1b[0m=7 catalog_calls=1 local_catalog_resolver_calls=2 authority_reads=21 \
               local_reads=2 mutations=6 store_ms=48 elapsed_ms=90 \
               phases=lookup:3ms/1a/0l/0w,tail:0ms/0a/0l/0w \
               methods=get_user=1/0/0,claim_media_session_request=0/0/1,get_file=1/1/0\n\
               unrelated line\n";
    let lines = create_budget_lines(log);
    assert_eq!(lines.len(), 1);
    let line = &lines[0];
    assert_eq!(line.local_catalog_resolver_calls, 2);
    assert_eq!(
        (line.authority_reads, line.local_reads, line.mutations),
        (21, 2, 6)
    );
    assert_eq!((line.store_ms, line.elapsed_ms), (48, 90));
    assert_eq!(line.phases, "lookup:3ms/1a/0l/0w,tail:0ms/0a/0l/0w");
    assert_eq!(
        line.methods,
        vec![
            ("claim_media_session_request".to_owned(), (0, 0, 1)),
            ("get_file".to_owned(), (1, 1, 0)),
            ("get_user".to_owned(), (1, 0, 0)),
        ]
    );
    assert!(parse_methods("").is_empty());
}

// A generation change after worker startup invalidates this measurement.
// Require evidence from this request's time window, not a startup outage.
fn rolling_measurement_interrupted(status: StatusCode, text: &str, log: &str) -> bool {
    let Ok(error) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    status == StatusCode::SERVICE_UNAVAILABLE
        && error["code"] == "media_owner_transition"
        && error["message"]
            == "media serving authority is unavailable: the local worker lost authority before shared-cache pinning"
        && log
            .split_once("serving authority expired; mutable media is self-fenced")
            .is_some_and(|(_, after)| {
                after.contains("serving authority recovered from a fresh quorum watermark")
            })
}

#[test]
fn rolling_measurement_requires_a_confirmed_generation_change() {
    let mut error = json!({
        "code": "media_owner_transition",
        "message": "media serving authority is unavailable: the local worker lost authority before shared-cache pinning"
    });
    let lost = "serving authority expired; mutable media is self-fenced";
    let back = "serving authority recovered from a fresh quorum watermark";
    let log = format!("{lost}\n{back}");
    let unavailable = StatusCode::SERVICE_UNAVAILABLE;
    let text = error.to_string();
    assert!(rolling_measurement_interrupted(unavailable, &text, &log));
    for missing in ["", lost, back, &format!("{back}\n{lost}")] {
        assert!(!rolling_measurement_interrupted(
            unavailable,
            &text,
            missing
        ));
    }
    assert!(!rolling_measurement_interrupted(
        StatusCode::BAD_GATEWAY,
        &text,
        &log
    ));
    assert!(!rolling_measurement_interrupted(
        unavailable,
        "not JSON",
        &log
    ));
    for field in ["code", "message"] {
        let original = error[field].take();
        error[field] = json!("other");
        assert!(!rolling_measurement_interrupted(
            unavailable,
            &error.to_string(),
            &log
        ));
        error[field] = original;
    }
}

fn positive_retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
}

enum MeasuredCreate<'a> {
    Fixed(i64, Value),
    Rolling(std::slice::Iter<'a, (i64, i64)>),
}

/// Return the budget line for the create that succeeds. Wait for a renewed
/// serving fence or the server's capacity retry interval within one deadline.
async fn create_and_measure(
    client: &reqwest::Client,
    daemon: &mut Daemon,
    base: &str,
    token: &str,
    mut target: MeasuredCreate<'_>,
) -> Result<(Value, CreateBudgetLine), String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let (response, before, body) = loop {
        daemon.assert_running("creating a measured session");
        let (file_id, body) = match &mut target {
            MeasuredCreate::Fixed(file_id, body) => (*file_id, body.clone()),
            MeasuredCreate::Rolling(fixtures) => {
                let (item_id, file_id) = *fixtures
                    .next()
                    .expect("measured rolling create exhausted its fresh fixtures");
                let item = client
                    .get(format!("{base}/api/v1/items/{item_id}"))
                    .timeout(deadline.saturating_duration_since(Instant::now()))
                    .bearer_auth(token)
                    .send()
                    .await
                    .expect("read the rolling fixture")
                    .error_for_status()
                    .expect("the rolling fixture exists")
                    .json::<Value>()
                    .await
                    .expect("rolling fixture JSON");
                assert!(
                    item["files"]
                        .as_array()
                        .is_some_and(|files| files
                            .iter()
                            .any(|file| file["id"].as_i64() == Some(file_id)
                                && file["vod_index_status"] == "pending")),
                    "rolling fixture {file_id} did not have a pending index: {item}"
                );
                (
                    file_id,
                    json!({"playback_id": format!("create-path-rolling-{file_id}"), "copy": true}),
                )
            }
        };
        // Refused creates also log Store operations. Count only the line
        // emitted after the cursor for the request that succeeds.
        let prior = daemon.diagnostics();
        let before = create_budget_lines(&prior).len();
        let response = client
            .post(format!("{base}/api/v1/files/{file_id}/hls/sessions"))
            .timeout(deadline.saturating_duration_since(Instant::now()))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .unwrap_or_else(|error| daemon.create_request_failed("measured create request", error));
        let status = response.status();
        let retry_after = positive_retry_after(response.headers());
        let text = response.text().await.unwrap_or_default();
        if status.is_success() {
            break (
                serde_json::from_str::<Value>(&text).expect("create response JSON"),
                before,
                body,
            );
        }
        if body["playback_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("create-path-rolling"))
        {
            let log = daemon.diagnostics();
            if let Some(recent) = log.strip_prefix(&prior) {
                if rolling_measurement_interrupted(status, &text, recent) {
                    return Err(format!("rolling create interrupted: {text}\n{recent}"));
                }
            }
        }
        let delay = if status == StatusCode::SERVICE_UNAVAILABLE {
            serde_json::from_str::<Value>(&text).ok().and_then(|error| {
                match error["code"].as_str() {
                    Some("media_owner_transition") => Some(Duration::from_millis(100)),
                    Some("transcode_capacity_pending") => retry_after,
                    _ => None,
                }
            })
        } else {
            None
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Some(delay) = delay.filter(|delay| *delay < remaining) else {
            panic!(
                "measured create {body} failed: {status}: {text}\nlog:\n{}",
                daemon.diagnostics()
            );
        };
        eprintln!("retrying measured create {body} after {status}: {text}");
        tokio::time::sleep(delay).await;
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let mut lines = create_budget_lines(&daemon.diagnostics());
        if lines.len() > before {
            let line = lines.pop().expect("a new budget line");
            assert!(
                line.phases.contains("worker:"),
                "create {body} did not run on the ingress node's local worker: {line:?}"
            );
            return Ok((response, line));
        }
        assert!(
            Instant::now() < deadline,
            "create {body} logged no budget line:\n{}",
            daemon.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn wait_for_library_file(
    client: &reqwest::Client,
    daemon: &mut Daemon,
    base: &str,
    token: &str,
    library_id: i64,
    title: &str,
    rescan: bool,
) -> (i64, i64) {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut next_scan = Instant::now();
    loop {
        daemon.assert_running("waiting for a scanned fixture");
        // A scan request while one is still running is not queued
        // (`started: false`), so a fixture added late asks again until a scan
        // that began after it publishes it.
        if rescan && Instant::now() >= next_scan {
            let triggered = client
                .post(format!("{base}/api/v1/libraries/{library_id}/scan"))
                .bearer_auth(token)
                .send()
                .await
                .expect("rescan library");
            assert!(triggered.status().is_success(), "rescan was refused");
            next_scan = Instant::now() + Duration::from_secs(2);
        }
        let page = client
            .get(format!("{base}/api/v1/libraries/{library_id}/items"))
            .bearer_auth(token)
            .send()
            .await
            .expect("library items")
            .json::<Value>()
            .await
            .expect("library items JSON");
        let item = page["items"].as_array().and_then(|items| {
            items
                .iter()
                .find(|item| item["title"].as_str().is_some_and(|t| t.contains(title)))
                .and_then(|item| item["id"].as_i64())
        });
        if let Some(item_id) = item {
            let file_id = wait_for_file_id(client, daemon, base, token, item_id).await;
            return (item_id, file_id);
        }
        assert!(
            Instant::now() < deadline,
            "library scan did not publish {title}: {page}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn release_measured_session(
    client: &reqwest::Client,
    daemon: &mut Daemon,
    base: &str,
    token: &str,
    create: &Value,
) {
    let session = create["session_id"].as_str().expect("measured session id");
    let response = client
        .delete(format!("{base}/api/v1/hls/{session}"))
        .bearer_auth(token)
        .send()
        .await
        .expect("release measured session");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    // On Linux, DELETE settles the session while the producer's native
    // cleanup can still hold a charge. Observe that charge outside the POST
    // being measured before admitting the next independent shape.
    if cfg!(target_os = "linux") {
        // The diagnostic route also awaits cluster and transcode state.
        // Bound each read separately from the wait for ownership to settle.
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut last_accounting = Value::Null;
        let mut timed_out_reads = 0;
        loop {
            daemon.assert_running("waiting for measured playback resources to drain");
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "measured session resources did not drain: last accounting {last_accounting}, \
                 {timed_out_reads} capacity reads timed out\n{}",
                daemon.diagnostics()
            );
            let sample = async {
                client
                    .get(format!("{base}/api/v1/system"))
                    .bearer_auth(token)
                    .timeout(remaining.min(Duration::from_secs(20)))
                    .send()
                    .await?
                    .error_for_status()?
                    .json::<Value>()
                    .await
            }
            .await;
            match sample {
                Ok(mut system) => {
                    last_accounting = system["resource_ownership"]["accounting"].take();
                    if [
                        "unknown_peak_producers",
                        "unknown_task_peak_producers",
                        "active_bounded_producers",
                    ]
                    .iter()
                    .all(|name| last_accounting[*name].as_u64() == Some(0))
                    {
                        return;
                    }
                }
                Err(error) if error.is_timeout() => timed_out_reads += 1,
                Err(error) => panic!("read measured worker capacity: {error:?}"),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn create_path_store_operations_are_pinned_per_shape() {
    // The interrupted rolling attempt already wrote to the Store. Start
    // with two fresh voters so those writes cannot warm a measured path.
    if let Err(interruption) = measure_create_shapes().await {
        eprintln!("{interruption}");
        measure_create_shapes()
            .await
            .expect("rolling create interrupted twice");
    }
}

async fn measure_create_shapes() -> Result<(), String> {
    let root = canonical_tempdir();
    let media = root.path().join("media");
    std::fs::create_dir_all(&media).expect("media directory");
    write_video_fixture(&media.join("Create Path Indexed.mp4"));

    let mut ports = reserved_ports(6).into_iter();
    let mut a_http = ports.next().expect("node A HTTP reservation");
    let mut a_raft = ports.next().expect("node A Raft reservation");
    let mut a_api = ports.next().expect("node A API reservation");
    let mut b_http = ports.next().expect("node B HTTP reservation");
    let mut b_raft = ports.next().expect("node B Raft reservation");
    let mut b_api = ports.next().expect("node B API reservation");

    let a_data = root.path().join("node-a");
    std::fs::create_dir_all(&a_data).expect("node A data");
    drop(SqliteStore::open(&a_data.join("plurx.db")).expect("legacy SQLite source"));
    let a_config = root.path().join("node-a.toml");
    std::fs::write(
        &a_config,
        format!(
            "[server]\nbind = \"127.0.0.1:{}\"\n\
             [storage]\ndata_dir = \"{}\"\n\
             [cluster]\nraft_bind = \"127.0.0.1:{}\"\n\
             api_bind = \"127.0.0.1:{}\"\n\
             advertise_host = \"127.0.0.1\"\n\
             join_url = \"http://127.0.0.1:{}\"\n\
             artwork_url = \"http://127.0.0.1:{}\"\n",
            a_http.port,
            toml_path(&a_data),
            a_raft.port,
            a_api.port,
            a_http.port,
            a_http.port,
        ),
    )
    .expect("node A config");
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(30))
        .build()
        .expect("test client");
    let a_http_port = a_http.port;
    a_http.release();
    a_raft.release();
    a_api.release();
    let mut node_a = Daemon::spawn(&a_config, root.path().join("node-a.log"), "plurx-node-a");
    wait_ready(&client, &mut node_a, a_http_port).await;
    let a_base = format!("http://127.0.0.1:{a_http_port}");
    let setup = client
        .post(format!("{a_base}/api/v1/setup"))
        .json(&json!({"username":"owner","password":"cluster-proof-password"}))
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
        format!(
            "[server]\nbind = \"127.0.0.1:{}\"\n\
             [storage]\ndata_dir = \"{}\"\n\
             [cluster]\nraft_bind = \"127.0.0.1:{}\"\n\
             api_bind = \"127.0.0.1:{}\"\n\
             advertise_host = \"127.0.0.1\"\n\
             artwork_url = \"http://127.0.0.1:{}\"\n\
             join_token_file = \"{}\"\n",
            b_http.port,
            toml_path(&b_data),
            b_raft.port,
            b_api.port,
            b_http.port,
            toml_path(&join_file),
        ),
    )
    .expect("node B config");
    let b_http_port = b_http.port;
    b_http.release();
    b_raft.release();
    b_api.release();
    let mut node_b = Daemon::spawn(&b_config, root.path().join("node-b.log"), "plurx-node-b");
    wait_ready(&client, &mut node_b, b_http_port).await;
    wait_for_voters(&client, &mut node_a, &a_base, &token, 2).await;
    let b_base = format!("http://127.0.0.1:{b_http_port}");

    let library = client
        .post(format!("{a_base}/api/v1/libraries"))
        .bearer_auth(&token)
        .json(&json!({
            "name":"Create path",
            "kind":"movies",
            "paths":[media.to_string_lossy()]
        }))
        .send()
        .await
        .expect("create library");
    assert_eq!(library.status(), StatusCode::OK);
    let library_id = library.json::<Value>().await.expect("library JSON")["id"]
        .as_i64()
        .expect("library id");
    let (indexed_item, indexed_file) = wait_for_library_file(
        &client,
        &mut node_a,
        &a_base,
        &token,
        library_id,
        "Create Path Indexed",
        false,
    )
    .await;
    wait_for_remote_file(
        &client,
        &mut node_b,
        &b_base,
        &token,
        indexed_item,
        indexed_file,
    )
    .await;
    // The item badge can see an attested cluster artifact before it is
    // available on the follower. Request analysis there and wait for its
    // local result before measuring the first playback create.
    let analysis = client
        .post(format!("{b_base}/api/v1/files/{indexed_file}/analysis"))
        .bearer_auth(&token)
        .json(&json!({"components": ["fragment_index"]}))
        .send()
        .await
        .expect("request the indexed fixture on the follower");
    assert_eq!(analysis.status(), StatusCode::ACCEPTED);
    let analysis = analysis
        .json::<Value>()
        .await
        .expect("analysis request JSON");
    let request_id = analysis["request_id"]
        .as_str()
        .expect("analysis request ID");
    let analysis_url = format!("{b_base}/api/v1/analysis/jobs/{request_id}");
    let item_url = format!("{b_base}/api/v1/items/{indexed_item}");
    let history_url = format!("{b_base}/api/v1/analysis/jobs");
    let indexed_file_id = indexed_file.to_string();
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        node_b.assert_running("waiting for the follower's local fragment index");
        let job = client
            .get(&analysis_url)
            .bearer_auth(&token)
            .send()
            .await
            .expect("read the indexed fixture's analysis job")
            .error_for_status()
            .expect("the indexed fixture's analysis job exists")
            .json::<Value>()
            .await
            .expect("analysis job JSON");
        let request_state = job["request_state"].as_str();
        if analysis_request_has_local_index(&job) {
            let item = client
                .get(&item_url)
                .bearer_auth(&token)
                .send()
                .await
                .expect("read the indexed item on the follower")
                .error_for_status()
                .expect("indexed item status")
                .json::<Value>()
                .await
                .expect("indexed item JSON");
            let indexed = item["files"].as_array().is_some_and(|files| {
                files.iter().any(|file| {
                    file["id"].as_i64() == Some(indexed_file)
                        && file["vod_index_status"] == "indexed"
                })
            });
            // History's state filter follows the worker too. Search the
            // durable request row and verify its own publication below.
            let history = client
                .get(&history_url)
                .bearer_auth(&token)
                .query(&[("q", request_id)])
                .send()
                .await
                .expect("read the follower's durable analysis history")
                .error_for_status()
                .expect("analysis history status")
                .json::<Value>()
                .await
                .expect("analysis history JSON");
            if indexed && analysis_history_has_ready_index(&history, &indexed_file_id, request_id) {
                break;
            }
        }
        assert!(
            Instant::now() < deadline && !matches!(request_state, Some("failed" | "cancelled")),
            "the follower did not receive the indexed fixture: {job}\n{}",
            node_b.diagnostics(),
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // The index-miss shape needs a title with no index when it is created.
    // Activity's pause of the analysis group is the one stop: with it stored,
    // no node looks for new files to index, so the next fixture stays
    // unindexed until a viewer asks for it.
    let paused = client
        .post(format!("{a_base}/api/v1/cluster/jobs/pause"))
        .bearer_auth(&token)
        .json(&json!({"group": "analysis", "paused": true}))
        .send()
        .await
        .expect("pause background indexing");
    assert!(
        paused.status().is_success(),
        "pausing indexing failed: {}",
        paused.text().await.unwrap_or_default()
    );
    // A refused rolling create can start foreground indexing. Use a
    // different file and playback ID on each retry so it still measures a
    // viewer's first request on an index miss. Vary the duration to give
    // each fixture distinct content from the indexed file and its peers.
    let rolling_titles: Vec<_> = (24..30)
        .map(|seconds| {
            let title = format!("Create Path Unindexed {seconds}");
            write_av_fixture_secs(&media.join(format!("{title}.mp4")), seconds);
            title
        })
        .collect();
    // The 64-line copy fixtures cannot be encoded sessions. The encode
    // fixture fits the lowest transcode rung and needs no fragment index.
    write_av_fixture_sized(
        &media.join("Create Path Encode.mp4"),
        20,
        "426x240",
        &["libx264", "-preset", "ultrafast"],
    );
    let mut rolling_fixtures = Vec::with_capacity(rolling_titles.len());
    for title in &rolling_titles {
        let (item, file) = wait_for_library_file(
            &client,
            &mut node_a,
            &a_base,
            &token,
            library_id,
            title,
            true,
        )
        .await;
        wait_for_remote_file(&client, &mut node_b, &b_base, &token, item, file).await;
        rolling_fixtures.push((item, file));
    }
    let (encode_item, encode_file) = wait_for_library_file(
        &client,
        &mut node_a,
        &a_base,
        &token,
        library_id,
        "Create Path Encode",
        true,
    )
    .await;
    wait_for_remote_file(
        &client,
        &mut node_b,
        &b_base,
        &token,
        encode_item,
        encode_file,
    )
    .await;

    // Each create goes to node B, a follower: its Authority reads travel to
    // the leader, as on every non-leader fleet node.
    let mut measured = Vec::new();
    let (first, line) = create_and_measure(
        &client,
        &mut node_b,
        &b_base,
        &token,
        MeasuredCreate::Fixed(
            indexed_file,
            json!({"playback_id":"create-path-first","copy":true}),
        ),
    )
    .await?;
    assert_eq!(
        first["vod"],
        true,
        "first play is a VOD session: {first}\nStore operations: {line:?}\n{}",
        node_b.diagnostics()
    );
    measured.push(("first play, VOD index", line));
    let (reopen, line) = create_and_measure(
        &client,
        &mut node_b,
        &b_base,
        &token,
        MeasuredCreate::Fixed(
            indexed_file,
            json!({"playback_id":"create-path-first","copy":true,"start":10.0}),
        ),
    )
    .await?;
    assert_ne!(
        reopen["session_id"], first["session_id"],
        "a reopen at a new position is a new session"
    );
    measured.push(("reopen, new position", line));
    release_measured_session(&client, &mut node_b, &b_base, &token, &reopen).await;
    let (encode, line) = create_and_measure(
        &client,
        &mut node_b,
        &b_base,
        &token,
        MeasuredCreate::Fixed(encode_file, json!({"playback_id":"create-path-encode"})),
    )
    .await?;
    assert_eq!(
        encode["vod"], true,
        "an Auto encode is a VOD session: {encode}"
    );
    assert_ne!(
        encode["encoder"], "vod",
        "an Auto encode runs an encoder: {encode}"
    );
    measured.push(("Auto encode, VOD", line));
    release_measured_session(&client, &mut node_b, &b_base, &token, &encode).await;
    let (rolling, line) = create_and_measure(
        &client,
        &mut node_b,
        &b_base,
        &token,
        MeasuredCreate::Rolling(rolling_fixtures.iter()),
    )
    .await?;
    assert_ne!(
        rolling["vod"], true,
        "an index miss falls back to rolling: {rolling}"
    );
    assert!(
        line.phases.contains("rolling:"),
        "the index-miss create did not take the rolling fallback: {line:?}"
    );
    measured.push(("index miss, rolling copy", line));
    release_measured_session(&client, &mut node_b, &b_base, &token, &rolling).await;
    // The fifth shape is the one a current client sends: capabilities (v2)
    // and an intent envelope. The intent adds the selection write, which
    // since D3c rides in the claim's transaction (no write of its own).
    // Since #1802 display-aware Auto is always on, so this create builds its
    // quality catalog from the plan (D3d: no planning-snapshot re-read). The
    // caps carry no audio sinks, so no rung can prove a measured cost and the
    // catalog makes no source-row read for one.
    let (with_intent, line) = create_and_measure(
        &client,
        &mut node_b,
        &b_base,
        &token,
        MeasuredCreate::Fixed(
            encode_file,
            json!({
                "playback_id":"create-path-caps-intent",
                "caps":{
                    "v":2,
                    "video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],
                    "audio":["aac"],
                    "containers":["mp4"],
                    "transports":["hls"]
                },
                "intent":{
                    "lifetime_id":"create-path-lifetime",
                    "recipe_revision":1,
                    "destination_revision":1,
                    "transport_revision":1,
                    "selection":{
                        "quality":{"mode":"auto"},
                        "codec":"auto",
                        "dynamic_range":"auto",
                        "audio_track":null,
                        "audio_offset_ms":0,
                        "subtitles":{"mode":"off"}
                    }
                }
            }),
        ),
    )
    .await?;
    assert_eq!(
        with_intent["vod"], true,
        "a caps-v2 Auto create is a VOD session: {with_intent}"
    );
    assert_eq!(
        line.local_catalog_resolver_calls, 1,
        "caps-v2 Auto must resolve the ingress catalog once: {line:?}"
    );
    measured.push(("caps-v2 Auto, intent", line));

    let table = measured
        .iter()
        .map(|(shape, line)| {
            format!(
                "{shape}: authority={} local={} writes={} handler_ms={} store_ms={} local_catalog_resolver_calls={} phases={}",
                line.authority_reads,
                line.local_reads,
                line.mutations,
                line.elapsed_ms,
                line.store_ms,
                line.local_catalog_resolver_calls,
                line.phases
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    eprintln!("create-path store operations:\n{table}");
    // (authority reads, local reads, writes) for the create handler and the
    // activation task it awaits. Bearer-token lookup precedes this window.
    // Reopen also projects and hands off its predecessor. On Linux the
    // selected rolling producer rereads planning inputs before admission.
    // `docs/streaming/PLAYBACK-START-D3-RECORD.md` §9 describes the
    // earlier single-plan baseline.
    let adaptive_auto = cfg!(target_os = "linux");
    let auto_planning_method = if cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    )) {
        "local_bounded_playback_planning_snapshot"
    } else {
        "local_playback_planning_snapshot"
    };
    // Reopen's session maintenance asks the committed catalogue for the
    // adaptive attempt tables only until this store has seen them: they are
    // permanent once installed, so the probe is cached
    // (`maintain_media_sessions` 2 -> 1 below).
    // The clustered copy path reads the exact legacy artifact after the v3
    // lookup misses, then records its verified location on the serving voter.
    // An index miss instead submits an exact analysis request and joins its
    // viewer interest before continuing with rolling copy.
    let expected = [
        ("first play, VOD index", (23, 1, 7)),
        ("reopen, new position", (33, 1, 9)),
        (
            "Auto encode, VOD",
            if adaptive_auto {
                (28, 1, 6)
            } else {
                (17, 1, 7)
            },
        ),
        (
            "index miss, rolling copy",
            if adaptive_auto {
                (22, 1, 9)
            } else {
                (21, 1, 10)
            },
        ),
        (
            "caps-v2 Auto, intent",
            if adaptive_auto {
                (30, 1, 6)
            } else {
                (19, 1, 7)
            },
        ),
    ];
    // The rolling start reads its three scratch bounds through `ahead_limits`,
    // a process-wide two-second snapshot that the maintenance loop also
    // refreshes. Whether this create finds it fresh is timing, so the rolling
    // shape may carry exactly those three reads on top of its pinned count
    // (measured: 33 or 36 at B-M1, on otherwise identical runs). Any other
    // difference fails.
    const AHEAD_LIMITS_REFRESH_READS: u64 = 3;
    // Auto asks the cached peer directory for media workers on Linux.
    // The caps-v2 path can also ask for the directory through its catalog.
    // A changed applied roster revision makes the lookup reload once. On
    // those two shapes, remove exactly that method's one Local read.
    const ROSTER_RELOAD: (&str, (u64, u64, u64)) = ("read_roster", (0, 1, 0));
    let roster_reloaded = |shape: &str, line: &CreateBudgetLine| {
        (shape == "caps-v2 Auto, intent" || (adaptive_auto && shape == "Auto encode, VOD"))
            && line
                .methods
                .iter()
                .any(|(method, counts)| (method.as_str(), *counts) == ROSTER_RELOAD)
    };
    // Pin the observed methods as well as their sum. On Linux, Auto goes
    // through software-worker discovery and the bounded planning snapshot.
    // The worker offer still makes separate Store reads in placement: two
    // settings, and the planned limits read whole four times. Keep them
    // visible so a later reduction must be verified rather than absorbed by
    // a total.
    // This fixture has the Legacy layout. A fleet with permanent v82 layout
    // installed does not pay these `session_layout` marker and guard reads.
    #[allow(clippy::type_complexity)]
    let expected_methods: [(&str, &[(&str, (u64, u64, u64))]); 5] = [
        (
            "first play, VOD index",
            &[
                ("activate_media_session", (2, 0, 1)),
                ("assign_media_session_request_owner", (0, 0, 1)),
                ("claim_media_session_request", (1, 0, 1)),
                ("cluster_fragment_index_artifact", (1, 0, 0)),
                ("copy_index_source_attestation", (1, 0, 0)),
                ("copy_index_v3_variant", (1, 0, 0)),
                ("fragment_index_source", (2, 0, 0)),
                ("get_file_probe_json", (1, 0, 0)),
                ("get_setting", (1, 0, 0)),
                ("local_playback_planning_snapshot", (0, 1, 0)),
                ("media_session_route_for_playback", (1, 0, 0)),
                ("publish_media_session_activation", (2, 0, 1)),
                ("put_cluster_fragment_index_location", (0, 0, 1)),
                ("session_layout", (7, 0, 0)),
                // Two timed writes, one physical UPDATE: Confirm is double-timed
                // (`source_layout_idempotent` times its retry loop and the inner
                // `txn_source_layout_attempt` times the statement). Left as is
                // for Paul; a Confirm retry makes it 4.
                ("settle_media_session_activation", (1, 0, 2)),
                ("timeline_annotation_set", (2, 0, 0)),
            ],
        ),
        (
            "reopen, new position",
            &[
                ("activate_media_session", (3, 0, 1)),
                ("assign_media_session_request_owner", (0, 0, 1)),
                ("claim_media_session_request", (1, 0, 1)),
                ("cluster_fragment_index_artifact", (1, 0, 0)),
                ("complete_media_session_handoff", (1, 0, 1)),
                ("complete_media_session_terminal_projection", (1, 0, 1)),
                ("copy_index_source_attestation", (1, 0, 0)),
                ("copy_index_v3_variant", (1, 0, 0)),
                ("fragment_index_source", (2, 0, 0)),
                ("get_file_probe_json", (1, 0, 0)),
                ("local_playback_planning_snapshot", (0, 1, 0)),
                ("maintain_media_sessions", (1, 0, 0)),
                ("media_session_route_by_incarnation", (1, 0, 0)),
                ("media_session_route_for_playback", (1, 0, 0)),
                ("publish_media_session_activation", (2, 0, 1)),
                ("put_cluster_fragment_index_location", (0, 0, 1)),
                ("session_layout", (13, 0, 0)),
                ("settle_media_session_activation", (1, 0, 2)),
                ("timeline_annotation_set", (2, 0, 0)),
            ],
        ),
        (
            "Auto encode, VOD",
            if adaptive_auto {
                &[
                    ("activate_media_session", (2, 0, 1)),
                    ("assign_media_session_request_owner", (0, 0, 1)),
                    ("cache_hit", (1, 0, 0)),
                    ("claim_media_session_request", (1, 0, 1)),
                    ("get_file", (1, 0, 0)),
                    ("get_file_probe_json", (2, 0, 0)),
                    ("get_setting", (2, 0, 0)),
                    ("get_settings", (1, 0, 0)),
                    (auto_planning_method, (0, 1, 0)),
                    ("media_session_route_for_playback", (1, 0, 0)),
                    ("publish_media_session_activation", (2, 0, 1)),
                    ("queue_sql", (1, 0, 0)),
                    ("resource_capacity_snapshot", (4, 0, 0)),
                    ("session_layout", (7, 0, 0)),
                    ("settle_media_session_activation", (1, 0, 2)),
                    ("timeline_annotation_set", (2, 0, 0)),
                ]
            } else {
                &[
                    ("activate_media_session", (2, 0, 1)),
                    ("assign_media_session_request_owner", (0, 0, 1)),
                    ("claim_media_session_request", (1, 0, 1)),
                    ("get_file_probe_json", (1, 0, 0)),
                    ("local_playback_planning_snapshot", (0, 1, 0)),
                    ("media_session_route_for_playback", (1, 0, 0)),
                    ("publish_media_session_activation", (2, 0, 1)),
                    ("register_foreground_source", (0, 0, 1)),
                    ("session_layout", (7, 0, 0)),
                    ("settle_media_session_activation", (1, 0, 2)),
                    ("timeline_annotation_set", (2, 0, 0)),
                ]
            },
        ),
        (
            "index miss, rolling copy",
            &[
                ("activate_media_session", (2, 0, 1)),
                ("assign_media_session_request_owner", (0, 0, 1)),
                ("claim_media_session_request", (1, 0, 1)),
                ("copy_index_source_attestation", (1, 0, 0)),
                ("copy_index_v3_variant", (1, 0, 0)),
                ("enqueue_analysis_request_with", (2, 0, 1)),
                ("fragment_index_source", (2, 0, 0)),
                ("get_file_probe_json", (1, 0, 0)),
                ("local_playback_planning_snapshot", (0, 1, 0)),
                ("media_session_route_for_playback", (1, 0, 0)),
                #[cfg(target_os = "linux")]
                ("playback_planning_snapshot", (1, 0, 0)),
                ("publish_media_session_activation", (2, 0, 1)),
                ("queue_sql", (0, 0, 1)),
                #[cfg(not(target_os = "linux"))]
                ("register_foreground_source", (0, 0, 1)),
                ("session_layout", (7, 0, 0)),
                ("settle_media_session_activation", (1, 0, 2)),
                ("suspend_playback_analysis_interest", (0, 0, 1)),
            ],
        ),
        (
            "caps-v2 Auto, intent",
            if adaptive_auto {
                &[
                    ("activate_media_session", (2, 0, 1)),
                    ("assign_media_session_request_owner", (0, 0, 1)),
                    ("cache_hit", (1, 0, 0)),
                    ("claim_media_session_request", (2, 0, 1)),
                    ("get_file", (1, 0, 0)),
                    ("get_file_probe_json", (2, 0, 0)),
                    ("get_setting", (2, 0, 0)),
                    ("get_settings", (1, 0, 0)),
                    (auto_planning_method, (0, 1, 0)),
                    ("media_session_route_for_playback", (1, 0, 0)),
                    ("publish_media_session_activation", (2, 0, 1)),
                    ("queue_sql", (1, 0, 0)),
                    ("resource_capacity_snapshot", (4, 0, 0)),
                    ("session_layout", (8, 0, 0)),
                    ("settle_media_session_activation", (1, 0, 2)),
                    ("timeline_annotation_set", (2, 0, 0)),
                ]
            } else {
                &[
                    ("activate_media_session", (2, 0, 1)),
                    ("assign_media_session_request_owner", (0, 0, 1)),
                    // The claim's one transaction carries the ask (D3c); its
                    // second authority read is the recorded row.
                    ("claim_media_session_request", (2, 0, 1)),
                    ("get_file_probe_json", (1, 0, 0)),
                    ("local_playback_planning_snapshot", (0, 1, 0)),
                    ("media_session_route_for_playback", (1, 0, 0)),
                    ("publish_media_session_activation", (2, 0, 1)),
                    ("register_foreground_source", (0, 0, 1)),
                    ("session_layout", (8, 0, 0)),
                    ("settle_media_session_activation", (1, 0, 2)),
                    ("timeline_annotation_set", (2, 0, 0)),
                ]
            },
        ),
    ];
    // The same counts by the Store method that makes them. `methods_table`
    // prints the observed split in the shape below so a deliberate change is
    // a paste, and the assertion keeps each method's count, not just the
    // total, from drifting.
    let methods_table = measured
        .iter()
        .map(|(shape, line)| {
            format!(
                "(\"{shape}\", &[{}]),",
                line.methods
                    .iter()
                    .map(|(method, (a, l, w))| format!("(\"{method}\", ({a}, {l}, {w}))"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    eprintln!("create-path store operations by method:\n{methods_table}");
    for (((shape, line), (expected_shape, mut totals)), (pinned_shape, pinned)) in
        measured.iter().zip(expected).zip(expected_methods)
    {
        assert_eq!(*shape, expected_shape);
        assert_eq!(*shape, pinned_shape);
        let mut pinned: std::collections::BTreeMap<_, _> = pinned.iter().copied().collect();
        // A stale applied view may send the single origin snapshot to the
        // leader. Require that transfer to be visible in both the lookup
        // phase and the exact corresponding Store method. Rolling's later
        // planning snapshot is separate, even if it has the same method.
        let lookup_counts = line
            .phases
            .split(',')
            .find_map(|phase| phase.strip_prefix("lookup:"))
            .and_then(|phase| phase.split_once('/'))
            .map(|(_, counts)| counts)
            .expect("one measured origin lookup phase");
        assert!(
            matches!(lookup_counts, "0a/1l/0w" | "1a/0l/0w"),
            "{shape}: unexpected origin lookup operations: {lookup_counts}"
        );
        if lookup_counts == "1a/0l/0w" {
            let (local, authority) =
                if pinned.contains_key("local_bounded_playback_planning_snapshot") {
                    (
                        "local_bounded_playback_planning_snapshot",
                        "bounded_playback_planning_snapshot",
                    )
                } else {
                    (
                        "local_playback_planning_snapshot",
                        "playback_planning_snapshot",
                    )
                };
            assert_eq!(pinned.remove(local), Some((0, 1, 0)));
            pinned.entry(authority).or_default().0 += 1;
            totals.0 += 1;
            totals.1 -= 1;
        }
        if roster_reloaded(shape, line) {
            assert_eq!(pinned.insert(ROSTER_RELOAD.0, ROSTER_RELOAD.1), None);
            totals.1 += 1;
        }
        // After an own-head miss, v3 resolution lists other origins only
        // if this voter already has a current source attestation. The
        // legacy index can be ready either way. Pin the extra authority
        // read by method so another queue query cannot take its place.
        const ATTESTED_HEADS: (&str, (u64, u64, u64)) = ("copy_index_v3_healthy_heads", (1, 0, 0));
        if matches!(*shape, "first play, VOD index" | "reopen, new position")
            && line
                .methods
                .iter()
                .any(|(method, counts)| (method.as_str(), *counts) == ATTESTED_HEADS)
        {
            assert_eq!(pinned.insert(ATTESTED_HEADS.0, ATTESTED_HEADS.1), None);
            totals.0 += 1;
        }
        if *shape == "index miss, rolling copy"
            && line.authority_reads == totals.0 + AHEAD_LIMITS_REFRESH_READS
        {
            pinned.entry("get_setting").or_default().0 += AHEAD_LIMITS_REFRESH_READS;
            totals.0 += AHEAD_LIMITS_REFRESH_READS;
        }
        let actual = (line.authority_reads, line.local_reads, line.mutations);
        assert_eq!(
            actual, totals,
            "{shape}: create-path counts changed:\n{table}"
        );
        let pinned = pinned
            .into_iter()
            .map(|(method, counts)| (method.to_owned(), counts))
            .collect::<Vec<_>>();
        assert_eq!(
            line.methods, pinned,
            "{shape}: operations by Store method changed:\n{methods_table}"
        );
        // The split is the total, not a sample of it.
        let sum = |pick: fn(&(u64, u64, u64)) -> u64| {
            line.methods
                .iter()
                .map(|(_, counts)| pick(counts))
                .sum::<u64>()
        };
        assert_eq!(
            (sum(|c| c.0), sum(|c| c.1), sum(|c| c.2)),
            actual,
            "{shape}: the method split does not add up to the totals"
        );
    }

    drop(node_b);
    drop(node_a);
    Ok(())
}

/// A voter with cross-node placement enabled publishes a route that serves a
/// real segment. Linux x86-64 GNU requires delegated whole-planner authority
/// for adaptive Adopt, so this undelegated fixture exercises local fallback.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn single_voter_create_publishes_its_local_route() {
    let Ok(ffmpeg) = std::env::var("PLURX_FFMPEG") else {
        eprintln!("SKIP: PLURX_FFMPEG is unset; the adaptive worker needs a real encoder");
        return;
    };
    let root = canonical_tempdir();
    let media = root.path().join("media");
    std::fs::create_dir_all(&media).expect("media directory");
    let fixture = media.join("Adaptive Single Voter (2024).mkv");
    let generated = Command::new(&ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=640x360:rate=24:duration=8",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=8",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "48",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            "-y",
        ])
        .arg(&fixture)
        .output()
        .expect("run ffmpeg fixture generator");
    assert!(
        generated.status.success(),
        "ffmpeg fixture failed: {}",
        String::from_utf8_lossy(&generated.stderr)
    );

    let mut ports = reserved_ports(3).into_iter();
    let mut http = ports.next().expect("HTTP reservation");
    let mut raft = ports.next().expect("Raft reservation");
    let mut api = ports.next().expect("API reservation");
    let data = root.path().join("node-a");
    std::fs::create_dir_all(&data).expect("node data");
    drop(SqliteStore::open(&data.join("plurx.db")).expect("legacy SQLite source"));
    let config = root.path().join("node-a.toml");
    std::fs::write(
        &config,
        format!(
            "[server]\nbind = \"127.0.0.1:{}\"\n\
             [storage]\ndata_dir = \"{}\"\n\
             [cluster]\nraft_bind = \"127.0.0.1:{}\"\n\
             api_bind = \"127.0.0.1:{}\"\n\
             advertise_host = \"127.0.0.1\"\n\
             join_url = \"http://127.0.0.1:{}\"\n\
             artwork_url = \"http://127.0.0.1:{}\"\n",
            http.port,
            toml_path(&data),
            raft.port,
            api.port,
            http.port,
            http.port,
        ),
    )
    .expect("node config");
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(45))
        .build()
        .expect("test client");
    let port = http.port;
    http.release();
    raft.release();
    api.release();
    let needs_whole_planner = cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    ));
    let mut node = Daemon::spawn_with(
        &config,
        root.path().join("node-a.log"),
        "plurx-node-a",
        SchedulerCadence::Accelerated,
        |command| {
            if needs_whole_planner {
                // Use a private path outside cgroupfs so startup cannot
                // discover delegation from the runner's own cgroup.
                command
                    .env("PLURX_NATIVE_CGROUP_ROOT", root.path())
                    .env_remove("PLURX_NATIVE_CGROUP_LEAF_LIMITS");
            }
        },
    );
    wait_ready(&client, &mut node, port).await;
    let base = format!("http://127.0.0.1:{port}");
    let setup = client
        .post(format!("{base}/api/v1/setup"))
        .json(&json!({"username":"owner","password":"cluster-proof-password"}))
        .send()
        .await
        .expect("setup request");
    assert_eq!(setup.status(), StatusCode::OK);
    let token = setup.json::<Value>().await.expect("setup JSON")["token"]
        .as_str()
        .expect("setup token")
        .to_owned();
    let enabled = client
        .put(format!("{base}/api/v1/settings"))
        .bearer_auth(&token)
        .json(&json!({"cluster_media_pool_enabled": true}))
        .send()
        .await
        .expect("enable adaptive placement");
    assert_eq!(enabled.status(), StatusCode::OK);
    let library = client
        .post(format!("{base}/api/v1/libraries"))
        .bearer_auth(&token)
        .json(&json!({"name":"Adaptive","kind":"movies","paths":[media.to_string_lossy()]}))
        .send()
        .await
        .expect("create library");
    assert_eq!(library.status(), StatusCode::OK);
    let library_id = library.json::<Value>().await.expect("library JSON")["id"]
        .as_i64()
        .expect("library id");
    let (item_id, file_id) = wait_for_library_file(
        &client,
        &mut node,
        &base,
        &token,
        library_id,
        "Adaptive Single Voter",
        false,
    )
    .await;
    // VOD refuses to start until the fixture's fragment index is durable.
    wait_for_fragment_index(&client, &mut node, &base, &token, item_id, file_id).await;

    // Verify worker eligibility for the rendition height. Linux needs a
    // software offer for the adaptive path. Other platforms can offer a local
    // hardware encoder. The playback decision supplies the source presence
    // check that would otherwise come from a media peer.
    let node_id = client
        .get(format!("{base}/api/v1/cluster/media"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("cluster media directory")
        .json::<Value>()
        .await
        .expect("cluster media JSON")["nodes"][0]["node_id"]
        .as_str()
        .expect("own node id")
        .to_owned();
    let height = 240;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        node.assert_running("waiting for the local adaptive quote");
        let decision = client
            .get(format!("{base}/api/v1/files/{file_id}/decision"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("playback decision");
        assert!(
            decision.status().is_success(),
            "playback decision refused: {}",
            decision.text().await.unwrap_or_default()
        );
        let offers = client
            .post(format!("{base}/api/v1/cluster/media/offers"))
            .bearer_auth(&token)
            .json(&json!({"file_id": file_id, "target_height": height}))
            .send()
            .await
            .expect("diagnostic offers")
            .json::<Value>()
            .await
            .unwrap_or_default();
        let eligible = offers["offers"].as_array().is_some_and(|offers| {
            offers.iter().any(|offer| {
                offer["node_id"] == node_id.as_str()
                    && offer["eligible"] == true
                    && (!cfg!(target_os = "linux") || offer["encoder"] == "software")
            })
        });
        if eligible {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the voter never offered itself as an eligible playback worker: {offers}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let playback_id = "adaptive-single-voter";
    let response = client
        .post(format!("{base}/api/v1/files/{file_id}/hls/sessions"))
        .bearer_auth(&token)
        .json(&json!({"playback_id": playback_id, "height": height}))
        .send()
        .await
        .unwrap_or_else(|error| node.create_request_failed("adaptive create", error));
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    assert_eq!(
        status,
        StatusCode::OK,
        "adaptive create refused: {body}\nlog:\n{}",
        node.diagnostics()
    );
    let uses_local_worker = needs_whole_planner || !cfg!(target_os = "linux");
    let started: Value = serde_json::from_str(&body).expect("start JSON");
    let session_id = started["session_id"].as_str().expect("session ID");
    let (has_attempt, adopted): (bool, bool) = {
        let store = rusqlite::Connection::open_with_flags(
            data.join("hiqlite/state_machine/db/plurx.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open isolated voter Store for route readback");
        store
            .busy_timeout(Duration::from_secs(1))
            .expect("bound route readback");
        store
            .query_row(
                "SELECT EXISTS(
                 SELECT 1 FROM media_resource_attempts a
                 WHERE a.route_incarnation_id = s.incarnation_id OR a.session_id = s.session_id
             ), EXISTS(
                 SELECT 1 FROM media_resource_attempts a
                 JOIN media_resource_requests r USING(owner_key, request_id, request_incarnation_id)
                 WHERE a.route_incarnation_id = s.incarnation_id AND a.session_id = s.session_id
                   AND a.worker_node_id = s.owner_node_id AND a.phase = 'winner'
                   AND r.disposition = 'adopted' AND r.winner_attempt_id = a.attempt_id
             ) FROM media_sessions s
             WHERE s.session_id = ?1 AND s.playback_id = ?2 AND s.owner_node_id = ?3
               AND s.state = 'active' AND s.publication_ready_at_ms = 0",
                [session_id, playback_id, node_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("the response must name the active, published local route")
    };
    assert_eq!(
        (has_attempt, adopted),
        (!uses_local_worker, !uses_local_worker),
        "incorrect route for the worker's native startup prerequisites"
    );
    let playlist = started["playlist_url"].as_str().expect("playlist URL");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        node.assert_running("reading the adaptive rendition");
        let text = client
            .get(format!("{base}{playlist}"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("playlist request")
            .text()
            .await
            .unwrap_or_default();
        if let Some(segment) = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let directory = playlist.rsplit_once('/').map_or("", |(dir, _)| dir);
            let url = if segment.starts_with('/') {
                format!("{base}{segment}")
            } else {
                format!("{base}{directory}/{segment}")
            };
            let fetched = client
                .get(url)
                .bearer_auth(&token)
                .send()
                .await
                .expect("segment request");
            let status = fetched.status();
            let bytes = fetched.bytes().await.expect("segment body");
            assert_eq!(
                status,
                StatusCode::OK,
                "listed segment {segment} was refused: {}\nlog:\n{}",
                String::from_utf8_lossy(&bytes),
                node.diagnostics()
            );
            assert!(!bytes.is_empty(), "listed segment {segment} was empty");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "playlist never listed a segment: {text}\nlog:\n{}",
            node.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    drop(node);
}

/// Activity › Nodes "Stop taking work" and "Take work again": node A
/// forwards an intake change for node B to B (`/cluster/nodes/B/intake`),
/// and B fences itself into maintenance, then leaves it. Three voters, so
/// fencing one keeps quorum; with two, maintenance is refused
/// (`maintenance_would_lose_quorum`) by design.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn node_a_forwards_intake_and_node_b_enters_and_leaves_maintenance() {
    let root = canonical_tempdir();
    let client = two_voter_client();
    let mut cluster = ThreeVoters::start(&client, root.path()).await;
    let token = cluster.voters.token.clone();
    let a_base = cluster.bases[0].clone();
    let b_base = cluster.bases[1].clone();
    let own: Value = client
        .get(format!("{b_base}/api/v1/cluster/nodes"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("node B roster")
        .json()
        .await
        .expect("node B roster JSON");
    let b_id = own["local_node_id"].as_str().expect("node B id").to_owned();
    for (accepting, fenced) in [(false, true), (true, false)] {
        // The first answer can name a condition the cluster clears on its
        // own (a fresh voter's preflight); anything else fails at once.
        let ready_by = Instant::now() + Duration::from_secs(90);
        loop {
            // Longer than node A's 120 s forward deadline, so a slow entry
            // comes back as A's typed answer, not a client timeout.
            let response = client
                .post(format!("{a_base}/api/v1/cluster/nodes/{b_id}/intake"))
                .bearer_auth(&token)
                .timeout(Duration::from_secs(150))
                .json(&json!({"accepting": accepting}))
                .send()
                .await
                .expect("intake through node A");
            let status = response.status();
            let body: Value = response.json().await.unwrap_or_default();
            if status == StatusCode::OK {
                break;
            }
            assert!(
                matches!(
                    status,
                    StatusCode::CONFLICT
                        | StatusCode::BAD_GATEWAY
                        | StatusCode::SERVICE_UNAVAILABLE
                        | StatusCode::GATEWAY_TIMEOUT
                ) && Instant::now() < ready_by,
                "intake accepting={accepting} answered {status} {body}\n{}",
                cluster.diagnostics()
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if accepting {
            // Resuming is complete when it answers: node B's own readiness
            // must not still report the fence it just lifted, with no wait.
            let readiness = client
                .get(format!("{b_base}/readyz"))
                .send()
                .await
                .expect("node B readiness after resuming");
            let readiness = readiness.text().await.unwrap_or_default();
            assert_ne!(
                readiness.trim(),
                "maintenance",
                "node B still reports maintenance after resuming\n{}",
                cluster.diagnostics()
            );
        }
        let settled_by = Instant::now() + Duration::from_secs(30);
        loop {
            cluster.daemon(1).assert_running("after the intake change");
            let roster: Value = client
                .get(format!("{a_base}/api/v1/cluster/nodes"))
                .bearer_auth(&token)
                .send()
                .await
                .expect("node A roster")
                .json()
                .await
                .expect("node A roster JSON");
            let maintenance = roster["nodes"]
                .as_array()
                .expect("node rows")
                .iter()
                .find(|node| node["node_id"] == b_id.as_str())
                .map(|node| node["maintenance"].clone());
            if maintenance == Some(json!(fenced)) {
                break;
            }
            assert!(
                Instant::now() < settled_by,
                "node B maintenance never became {fenced}: {roster}\n{}",
                cluster.diagnostics()
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    // A Stop names the node that runs the stream. Sent to node A, a Stop for
    // node B is carried over the signed control path and comes back as B's
    // own answer (nothing by that id is playing there: 404 not_found), while
    // the same Stop for a node no member knows is refused by A itself
    // (node_not_found). A node that ran every Stop locally would answer both
    // alike; a broken forward would answer 401, 502 or 503.
    let missing = format!("direct-{}", "0".repeat(64));
    for (node, expected) in [
        (b_id.as_str(), "not_found"),
        ("no-such-node", "node_not_found"),
    ] {
        let response = client
            .post(format!("{a_base}/api/v1/activity/streams/stop"))
            .bearer_auth(&token)
            .timeout(Duration::from_secs(60))
            .json(&json!({"node_id": node, "kind": "direct", "id": missing}))
            .send()
            .await
            .expect("stop through node A");
        let status = response.status();
        let body: Value = response.json().await.unwrap_or_default();
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::NOT_FOUND, Some(expected)),
            "a stop for {node} through node A: {body}\n{}",
            cluster.diagnostics()
        );
    }

    // Job control is a replicated-store write: a job queued through node A is
    // moved to the front, pinned to node C and cancelled through node B, and
    // node A's own list shows each change. Library work is paused first so
    // the scan stays queued while it is controlled.
    let c_base = cluster.bases[2].clone();
    let c_id = client
        .get(format!("{c_base}/api/v1/cluster/nodes"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("node C roster")
        .json::<Value>()
        .await
        .expect("node C roster JSON")["local_node_id"]
        .as_str()
        .expect("node C id")
        .to_owned();
    let paused = client
        .post(format!("{b_base}/api/v1/cluster/jobs/pause"))
        .bearer_auth(&token)
        .json(&json!({"group": "library", "paused": true}))
        .send()
        .await
        .expect("pause library work through node B");
    let paused_status = paused.status();
    let paused_body = paused.text().await.unwrap_or_default();
    assert_eq!(
        paused_status,
        StatusCode::OK,
        "pause through node B: {paused_body}"
    );
    let media = root.path().join("control-media");
    std::fs::create_dir_all(&media).expect("control media directory");
    let library = client
        .post(format!("{a_base}/api/v1/libraries"))
        .bearer_auth(&token)
        .json(
            &json!({"name": "Control proof", "kind": "movies", "paths": [media.to_string_lossy()]}),
        )
        .send()
        .await
        .expect("create library through node A");
    assert_eq!(library.status(), StatusCode::OK);
    let library_id = library.json::<Value>().await.expect("library JSON")["id"]
        .as_i64()
        .expect("library id");
    let scan = client
        .post(format!("{a_base}/api/v1/libraries/{library_id}/scan"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("scan through node A");
    assert!(scan.status().is_success(), "scan through node A refused");
    // What node A lists for library work, read from A itself.
    let a_jobs = |client: reqwest::Client, base: String, token: String| async move {
        client
            .get(format!(
                "{base}/api/v1/cluster/jobs?group=library&state=all&q=Control%20proof&limit=100"
            ))
            .bearer_auth(&token)
            .send()
            .await
            .expect("node A jobs")
            .json::<Value>()
            .await
            .expect("node A jobs JSON")["jobs"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    };
    let job_id = {
        let by = Instant::now() + Duration::from_secs(30);
        loop {
            let jobs = a_jobs(client.clone(), a_base.clone(), token.clone()).await;
            if let Some(id) = jobs
                .iter()
                .find(|job| job["state"] == "queued")
                .and_then(|job| job["id"].as_str())
            {
                break id.to_owned();
            }
            assert!(
                Instant::now() < by,
                "node A never listed the queued scan: {jobs:?}\n{}",
                cluster.diagnostics()
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    for (verb, body, field, expected) in [
        ("front", json!({}), "front", json!(true)),
        (
            "run-on",
            json!({"node_id": c_id}),
            "target_node_id",
            json!(c_id),
        ),
        ("cancel", json!({}), "state", json!("cancelled")),
    ] {
        let response = client
            .post(format!("{b_base}/api/v1/cluster/jobs/{job_id}/{verb}"))
            .bearer_auth(&token)
            .json(&body)
            .send()
            .await
            .expect("job control through node B");
        let status = response.status();
        let answer: Value = response.json().await.unwrap_or_default();
        assert_eq!(status, StatusCode::OK, "{verb} through node B: {answer}");
        let by = Instant::now() + Duration::from_secs(30);
        loop {
            let jobs = a_jobs(client.clone(), a_base.clone(), token.clone()).await;
            let row = jobs
                .iter()
                .find(|job| job["id"] == job_id.as_str())
                .cloned();
            if row.as_ref().is_some_and(|row| row[field] == expected) {
                break;
            }
            assert!(
                Instant::now() < by,
                "node A never showed {verb} ({field} = {expected}): {row:?}\n{}",
                cluster.diagnostics()
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    let resumed = client
        .post(format!("{b_base}/api/v1/cluster/jobs/pause"))
        .bearer_auth(&token)
        .json(&json!({"group": "library", "paused": false}))
        .send()
        .await
        .expect("resume library work");
    assert_eq!(resumed.status(), StatusCode::OK, "resume through node B");
}

async fn wait_exited(daemon: &mut Daemon, context: &str) {
    let by = Instant::now() + Duration::from_secs(90);
    while daemon.exited().is_none() {
        assert!(
            Instant::now() < by,
            "{context} did not stop:\n{}",
            daemon.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Take a stopped voter's replica back to the cluster tables of v0.12.0.
/// Returns what was removed: everything this build adds to that release.
fn return_replica_to_v0_12_0(data: &Path) -> Vec<String> {
    let release = include_str!("fixtures/cluster-tables-v0.12.0.txt")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| {
            let mut words = line.split_whitespace();
            let table = words.next().expect("table name");
            (table, words.collect::<Vec<_>>())
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    let replica = rusqlite::Connection::open(data.join("hiqlite/state_machine/db/plurx.db"))
        .expect("stopped replica");
    let names = |sql: &str| {
        replica
            .prepare(sql)
            .expect("schema query")
            .query_map([], |row| row.get::<_, String>(0))
            .expect("schema rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("schema names")
    };
    let mut removed = Vec::new();
    for table in names(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name GLOB 'cluster_*' \
         ORDER BY name",
    ) {
        let Some(columns) = release.get(table.as_str()) else {
            // A trigger on an older table that uses this one arrived with it.
            for trigger in names(&format!(
                "SELECT name FROM sqlite_master WHERE type = 'trigger' \
                 AND instr(sql, '{table}') > 0"
            )) {
                replica
                    .execute_batch(&format!("DROP TRIGGER {trigger}"))
                    .expect("drop a newer trigger");
            }
            replica
                .execute_batch(&format!("DROP TABLE {table}"))
                .expect("drop a newer table");
            removed.push(table);
            continue;
        };
        if columns.is_empty() {
            continue;
        }
        for column in names(&format!("SELECT name FROM pragma_table_info('{table}')")) {
            if !columns.contains(&column.as_str()) {
                replica
                    .execute_batch(&format!("ALTER TABLE {table} DROP COLUMN {column}"))
                    .expect("drop a newer column");
                removed.push(format!("{table}.{column}"));
            }
        }
    }
    removed
}

/// A voter upgraded to a build with a new cluster table starts on a cluster
/// where nobody has created that table yet. On 2026-12-25 it waited for the
/// table instead, exited, and two such voters took the cluster down. One voter
/// alone does not show it: a cluster of one installs its tables first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upgraded_voters_start_on_the_previous_releases_cluster_tables() {
    let root = canonical_tempdir();
    let client = two_voter_client();
    let TwoVoters {
        mut node_a,
        mut node_b,
        a_base,
        b_base,
        ..
    } = start_two_voters(&client, root.path()).await;
    let port = |base: &str| {
        base.rsplit(':')
            .next()
            .and_then(|port| port.parse::<u16>().ok())
            .expect("voter port")
    };
    node_a.terminate();
    node_b.terminate();
    wait_exited(&mut node_a, "node A").await;
    wait_exited(&mut node_b, "node B").await;

    let removed = return_replica_to_v0_12_0(&root.path().join("node-a"));
    assert!(!removed.is_empty(), "nothing is newer than v0.12.0");
    assert_eq!(
        return_replica_to_v0_12_0(&root.path().join("node-b")),
        removed
    );

    let restart = |name: &str| {
        Daemon::spawn(
            &root.path().join(format!("{name}.toml")),
            root.path().join(format!("{name}-upgraded.log")),
            &format!("plurx-{name}"),
        )
    };
    node_a = restart("node-a");
    node_b = restart("node-b");
    tokio::join!(
        wait_ready(&client, &mut node_a, port(&a_base)),
        wait_ready(&client, &mut node_b, port(&b_base)),
    );

    node_a.terminate();
    node_b.terminate();
    wait_exited(&mut node_a, "upgraded node A").await;
    wait_exited(&mut node_b, "upgraded node B").await;
    for name in ["node-a", "node-b"] {
        assert_eq!(
            return_replica_to_v0_12_0(&root.path().join(name)),
            removed,
            "{name} must hold everything the cluster lacked before the upgrade"
        );
    }
}

/// What `scripts/replace-server` asks on a voter's own host: the exit code and
/// everything the command said.
async fn ask_replacement(root: &Path, index: usize, arguments: &[&str]) -> (Option<i32>, String) {
    let config = root.join(["node-a.toml", "node-b.toml", "node-c.toml"][index]);
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_plurxd"))
        .arg("--config")
        .arg(config)
        .args(["cluster", "admit-replacement"])
        .args(arguments)
        .output()
        .await
        .expect("ask the running server");
    let words = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.code(), words)
}

/// Two hosts deploying at the same moment, then a voter that is down: at most
/// one voter is ever given leave to stop, and only while the others are ready.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_one_voter_at_a_time_may_be_replaced() {
    let root = canonical_tempdir();
    let client = two_voter_client();
    let mut cluster = ThreeVoters::start(&client, root.path()).await;
    wait_for_handoff_candidates(&client, &mut cluster).await;

    let by = Instant::now() + Duration::from_secs(60);
    let (first, second) = loop {
        let (a, b) = tokio::join!(
            ask_replacement(root.path(), 0, &[]),
            ask_replacement(root.path(), 1, &[]),
        );
        match (a.0, b.0) {
            (Some(0), Some(1)) => break (0, 1),
            (Some(1), Some(0)) => break (1, 0),
            (Some(1), Some(1)) if Instant::now() < by => {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            _ => panic!(
                "simultaneous answers {a:?} and {b:?}\n{}",
                cluster.diagnostics()
            ),
        }
    };
    for other in [second, 2] {
        let answer = ask_replacement(root.path(), other, &[]).await;
        assert_eq!(answer.0, Some(1), "beside a reserved restart: {answer:?}");
    }
    let released = ask_replacement(root.path(), first, &["--release"]).await;
    assert_eq!(released.0, Some(0), "{released:?}");

    // The first host's new build does not start.
    cluster.daemon(first).kill();
    let nobody = ask_replacement(root.path(), first, &[]).await;
    assert_eq!(nobody.0, Some(4), "nothing is left to answer: {nobody:?}");
    let down = format!(
        "{} is not answering",
        ["plurx-node-a", "plurx-node-b"][first]
    );
    for other in [second, 2] {
        let by = Instant::now() + Duration::from_secs(60);
        loop {
            let answer = ask_replacement(root.path(), other, &[]).await;
            assert_eq!(answer.0, Some(1), "beside a voter that is down: {answer:?}");
            if answer.1.contains(&down) {
                break;
            }
            assert!(Instant::now() < by, "never named the voter: {answer:?}");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    // It is fixed, and the rollout goes on.
    restart_voter(&client, root.path(), &mut cluster, first, "fixed").await;
    wait_admitted(root.path(), &mut cluster, second).await;
    // Asked again, the server renews its own reservation instead of refusing.
    let renewed = ask_replacement(root.path(), second, &[]).await;
    assert_eq!(renewed.0, Some(0), "{renewed:?}");
    let reserved = Instant::now();
    let refused = ask_replacement(root.path(), 2, &[]).await;
    assert_eq!(
        refused.0,
        Some(1),
        "beside a renewed reservation: {refused:?}"
    );

    // An ordinary deploy: nobody releases the reservation by hand, and the
    // next host need not wait for it to run out.
    cluster.daemon(second).terminate();
    wait_exited(cluster.daemon(second), "the replaced voter").await;
    restart_voter(&client, root.path(), &mut cluster, second, "replaced").await;
    wait_admitted(root.path(), &mut cluster, 2).await;
    assert!(
        reserved.elapsed() < Duration::from_secs(115),
        "too slow to tell a released reservation from an expired one"
    );
}

async fn restart_voter(
    client: &reqwest::Client,
    root: &Path,
    cluster: &mut ThreeVoters,
    index: usize,
    log: &str,
) {
    let name = ["node-a", "node-b", "node-c"][index];
    let port = cluster.bases[index]
        .rsplit(':')
        .next()
        .and_then(|port| port.parse::<u16>().ok())
        .expect("voter port");
    *cluster.daemon(index) = Daemon::spawn(
        &root.join(format!("{name}.toml")),
        root.join(format!("{name}-{log}.log")),
        &format!("plurx-{name}"),
    );
    wait_ready(client, cluster.daemon(index), port).await;
}

async fn wait_admitted(root: &Path, cluster: &mut ThreeVoters, index: usize) {
    let by = Instant::now() + Duration::from_secs(60);
    loop {
        let answer = ask_replacement(root, index, &[]).await;
        if answer.0 == Some(0) {
            return;
        }
        assert!(
            Instant::now() < by,
            "still refused with every voter ready: {answer:?}\n{}",
            cluster.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
