//! Separate-daemon durable sharing restart proof.
//!
//! The recipient reaches the source through Cinema's own Tailscale node, the
//! route every container and new install uses, so the test runs the same way in
//! a container and on a plain machine. The two Tailscale programs are stand-ins:
//! this proves Cinema's restart behaviour, not Tailscale or a topology.
#![cfg(unix)]
#![allow(clippy::disallowed_methods)]
use plurx_core::store::SqliteStore;
use reqwest::{Client, Method};
use serde_json::{json, Value};
use std::{
    fs::File,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// The source's address on the stand-in tailnet. No interface has it: only the
/// recipient's own node can reach it.
const SOURCE: std::net::SocketAddrV4 =
    std::net::SocketAddrV4::new(std::net::Ipv4Addr::new(100, 127, 250, 2), 32443);
/// The one sharing listener that Cinema's own node forwards to.
const NODE_LISTENER: &str = "127.0.0.1:32444";

struct Daemon {
    program: PathBuf,
    child: Child,
    config: PathBuf,
    log: PathBuf,
    port: u16,
}
impl Daemon {
    fn spawn(program: PathBuf, config: PathBuf, log: PathBuf, port: u16) -> Self {
        let output = File::create(&log).expect("daemon log");
        let tools = config.with_file_name("tools");
        let child = Command::new(&program)
            .args(["--config", config.to_str().expect("config path"), "run"])
            .env("NO_COLOR", "1")
            .env("PLURX_NODE_HOSTNAME", format!("sharing-restart-{port}"))
            .env("PLURX_FFMPEG", tools.join("ffmpeg"))
            .env("PLURX_FFPROBE", tools.join("ffprobe"))
            // The data directory, as an installed service: a debug daemon
            // refuses to start a named media tool outside its own folders.
            .current_dir(config.with_extension(""))
            .stdin(Stdio::null())
            .stderr(output.try_clone().expect("stderr log"))
            .stdout(output)
            .spawn()
            .expect("start separate daemon");
        Self {
            program,
            child,
            config,
            log,
            port,
        }
    }
    fn stop(&mut self) {
        if self.child.try_wait().expect("child status").is_none() {
            self.child.kill().expect("stop fixture daemon");
        }
        self.child.wait().expect("reap fixture daemon");
    }
    fn restart(&mut self) {
        self.stop();
        *self = Self::spawn(
            self.program.clone(),
            self.config.clone(),
            self.log.clone(),
            self.port,
        );
    }
    fn assert_running(&mut self) {
        if let Some(status) = self.child.try_wait().expect("child status") {
            panic!(
                "daemon exited {status}: {}",
                std::fs::read_to_string(&self.log).unwrap_or_default()
            );
        }
    }
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}
impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
    }
}

fn reserve() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").expect("reserve fixture port")
}
fn config(root: &Path, name: &str, sharing: &str) -> (PathBuf, u16) {
    let sockets = [reserve(), reserve(), reserve()];
    let ports = sockets
        .each_ref()
        .map(|s| s.local_addr().expect("port").port());
    let data = root.join(name);
    std::fs::create_dir_all(&data).expect("fixture data");
    drop(SqliteStore::open(&data.join("plurx.db")).expect("initial SQLite import source"));
    let config = root.join(format!("{name}.toml"));
    let data = data
        .to_str()
        .expect("data path")
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    std::fs::write(&config, format!(
        "[server]\nname=\"{name}\"\nbind=\"127.0.0.1:{}\"\n[storage]\ndata_dir=\"{data}\"\n[cluster]\nraft_bind=\"127.0.0.1:{}\"\napi_bind=\"127.0.0.1:{}\"\nadvertise_host=\"127.0.0.1\"\n[sharing]\nbind=\"{sharing}\"\n", ports[0], ports[1], ports[2]
    )).expect("daemon config");
    (config, ports[0])
}
/// Cargo bakes the build path in; nextest runs archived tests from wherever the
/// archive was extracted and publishes the real path at run time
/// (docs/ci/RUST-UNIT-FANOUT.md).
fn built_plurxd() -> PathBuf {
    std::env::var_os("CARGO_BIN_EXE_plurxd")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_plurxd").into())
        .into()
}
fn script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, body).expect("stand-in program");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
        .expect("executable stand-in");
}
/// Media tools for both daemons that refuse every request, as on a server whose
/// FFmpeg is broken. Sharing uses neither. With the real ones each start first
/// measures the machine's encoders, decoders and a 4K tone map before it is
/// ready.
fn media_tools(directory: &Path) {
    std::fs::create_dir(directory).expect("media tool directory");
    for tool in ["ffmpeg", "ffprobe"] {
        script(&directory.join(tool), "#!/bin/sh\nexit 1\n");
    }
}
/// An installed Cinema: `plurxd` with Tailscale programs beside it. `tailscale`
/// reports a joined node with its Serve rule in place. `tailscaled` becomes this
/// test binary running [`own_node_stand_in_process`]. Its copy has the name that
/// `plurxd` looks for when it stops a node left by a killed daemon, which can
/// happen on macOS; on Linux the node dies with its daemon.
fn install(directory: &Path, source_tls: u16) -> PathBuf {
    let script = |name: &str, body: String| script(&directory.join(name), &body);
    std::fs::create_dir_all(directory.join("node")).expect("program directory");
    let program = directory.join("plurxd");
    let built = built_plurxd();
    if std::fs::hard_link(&built, &program).is_err() {
        std::fs::copy(built, &program).expect("copy plurxd");
    }
    let node = directory.join("node/tailscaled");
    // Never a hard link: macOS may report a linked program by its other name.
    std::fs::copy(std::env::current_exe().expect("test executable"), &node)
        .expect("copy test executable");
    script(
        "tailscaled",
        format!(
            r#"#!/bin/sh
for argument; do
  case "$argument" in --socket=*) PLURX_STAND_IN_SOCKET=${{argument#--socket=}} ;; esac
done
export PLURX_STAND_IN_SOCKET PLURX_STAND_IN_UPSTREAM=127.0.0.1:{source_tls} PLURX_STAND_IN_TEST={}
exec '{}' own_node_stand_in_process --exact --nocapture
"#,
            std::process::id(),
            node.display()
        ),
    );
    script(
        "tailscale",
        r#"#!/bin/sh
# As the real one, it cannot answer before its node listens.
[ -S "${1#--socket=}" ] || exit 1
shift
case "$*" in
  'status --json --peers=false') printf '%s' '{"BackendState":"Running","Self":{"ID":"stand-in","DNSName":"recipient.fixture.ts.net.","TailscaleIPs":["100.127.250.3"],"Online":true}}' ;;
  'serve status --json') printf '%s' '{"TCP":{"32443":{"TCPForward":"127.0.0.1:32444"}}}' ;;
  *) exit 97 ;;
esac
"#
        .to_owned(),
    );
    program
}
/// One request on the stand-in's control socket: the three that `plurxd` makes.
async fn answer(mut stream: tokio::net::UnixStream, upstream: &str) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        // `plurxd` also connects only to ask which process is listening.
        head.push(stream.read_u8().await?);
    }
    let head = String::from_utf8_lossy(&head);
    let (address, port) = (SOURCE.ip(), SOURCE.port());
    if head.starts_with("GET /localapi/v0/status ") {
        let body = json!({"Peer":{"source":{"DNSName":"source.fixture.ts.net.","TailscaleIPs":[address]}}});
        stream
            .write_all(format!("HTTP/1.0 200 OK\r\n\r\n{body}").as_bytes())
            .await
    } else if head.starts_with(&format!("GET /localapi/v0/whois?addr={address} ")) {
        stream.write_all(b"HTTP/1.0 200 OK\r\n\r\n{}").await
    } else if head.starts_with("POST /localapi/v0/dial ")
        && head.contains(&format!(
            "\r\nDial-Host: {address}\r\nDial-Port: {port}\r\n"
        ))
    {
        // The raw connection keeps the production TLS handshake and pin.
        let Ok(mut source) = tokio::net::TcpStream::connect(upstream).await else {
            return stream
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 18\r\n\r\nconnection refused",
                )
                .await;
        };
        stream
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: ts-dial\r\nConnection: upgrade\r\n\r\n")
            .await?;
        tokio::io::copy_bidirectional(&mut stream, &mut source)
            .await
            .map(|_| ())
    } else {
        stream.write_all(b"HTTP/1.0 404 Not Found\r\n\r\n").await
    }
}
/// The body of the stand-in `tailscaled`, not a test: it returns at once unless
/// the script that [`install`] writes started it.
#[tokio::test]
async fn own_node_stand_in_process() {
    let Some(socket) = std::env::var_os("PLURX_STAND_IN_SOCKET").map(PathBuf::from) else {
        return;
    };
    let upstream: &'static str = std::env::var("PLURX_STAND_IN_UPSTREAM")
        .expect("source listener")
        .leak();
    let test: libc::pid_t = std::env::var("PLURX_STAND_IN_TEST")
        .expect("test process")
        .parse()
        .expect("test process ID");
    // A killed node leaves its socket file behind.
    let _ = std::fs::remove_file(&socket);
    let listener = tokio::net::UnixListener::bind(&socket).expect("own the control socket");
    // The fixture directory outlives every daemon, so its end is this one's; a
    // killed test cannot remove it.
    // SAFETY: signal 0 only asks whether the process exists.
    while socket.exists() && unsafe { libc::kill(test, 0) } == 0 {
        if let Ok(accepted) =
            tokio::time::timeout(Duration::from_millis(200), listener.accept()).await
        {
            let (stream, _) = accepted.expect("control connection");
            tokio::spawn(answer(stream, upstream));
        }
    }
}
async fn ready(client: &Client, daemon: &mut Daemon) {
    // Creating an unoptimised daemon's Store took 24 s on a loaded runner.
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        daemon.assert_running();
        if client
            .get(daemon.url("/readyz"))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "daemon readiness deadline: {}",
            std::fs::read_to_string(&daemon.log).unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
/// Sharing's typed "unavailable for now". `authority` answers it when the
/// replicated Store misses a deadline: 1 s for the sharing switch, 3 s for a
/// write. Under heavy load both pass on a healthy server.
const AUTHORITY: (u16, &str) = (503, "sharing_authority_unavailable");
/// The same outage of the Source, as its recipient reports it.
const PEER: (u16, &str) = (502, "sharing_peer_unavailable");
/// How long a client keeps asking while the answer is one of the two above.
const UNAVAILABLE_LIMIT: Duration = Duration::from_secs(60);

/// One request: its status, its error code and its body.
async fn attempt(
    client: &Client,
    daemon: &Daemon,
    method: &Method,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> (u16, String, Value) {
    let mut request = client.request(method.clone(), daemon.url(path));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.expect("fixture API request");
    let status = response.status().as_u16();
    let value = response.json::<Value>().await.expect("fixture JSON");
    let code = value["code"].as_str().unwrap_or_default().to_owned();
    (status, code, value)
}
/// Never prints an invitation or credential-bearing API body.
fn refused(daemon: &Daemon, path: &str, status: u16, code: &str) -> ! {
    for line in std::fs::read_to_string(&daemon.log)
        .unwrap_or_default()
        .lines()
    {
        if line.contains("sharing rotation failed")
            || line.contains("sharing authority unavailable")
            || line.contains("sharing connection check failed")
        {
            eprintln!("{line}");
        }
    }
    panic!("{path}: HTTP {status}; code={code:?}");
}
/// One attempt, for a request that is not known to be safe to repeat.
async fn call(
    client: &Client,
    daemon: &Daemon,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> Value {
    let (status, code, value) = attempt(client, daemon, &method, path, token, body.as_ref()).await;
    if !(200..300).contains(&status) {
        refused(daemon, path, status, &code);
    }
    value
}
/// What a repeated request ended with.
enum Repeated {
    Done(Value),
    /// `conflict` answered an attempt after one whose outcome is unknown: a
    /// Store write that missed its deadline may still have been committed. The
    /// caller must prove that it was.
    MaybeEarlier(Value),
}
/// Ask again, as a client does, while the answer is exactly one of `transient`,
/// for at most [`UNAVAILABLE_LIMIT`]. Any other refusal fails at once, and so
/// does `conflict` unless an earlier attempt may have been committed.
async fn repeat(
    client: &Client,
    daemon: &Daemon,
    (method, path): (Method, &str),
    token: &str,
    body: Option<Value>,
    transient: &[(u16, &str)],
    conflict: Option<&str>,
) -> Repeated {
    let deadline = Instant::now() + UNAVAILABLE_LIMIT;
    let mut maybe_committed = false;
    loop {
        let (status, code, value) =
            attempt(client, daemon, &method, path, Some(token), body.as_ref()).await;
        if (200..300).contains(&status) {
            return Repeated::Done(value);
        }
        if maybe_committed && status == 409 && conflict == Some(code.as_str()) {
            return Repeated::MaybeEarlier(value);
        }
        let answer = (status, code.as_str());
        if !transient.contains(&answer) || Instant::now() >= deadline {
            refused(daemon, path, status, &code);
        }
        eprintln!("{path}: HTTP {status}; code={code:?}; asking again");
        maybe_committed |= answer == AUTHORITY;
        // `Retry-After` of the 503.
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
/// A request that ends the same however often it is made.
async fn repeatable(
    client: &Client,
    daemon: &Daemon,
    request: (Method, &str),
    token: &str,
    body: Option<Value>,
    transient: &[(u16, &str)],
) -> Value {
    match repeat(client, daemon, request, token, body, transient, None).await {
        Repeated::Done(value) => value,
        Repeated::MaybeEarlier(_) => unreachable!("no conflict was named"),
    }
}
async fn read(client: &Client, daemon: &Daemon, path: &str, token: &str) -> Value {
    repeatable(
        client,
        daemon,
        (Method::GET, path),
        token,
        None,
        &[AUTHORITY],
    )
    .await
}
/// Publish the Source's one endpoint. The expected revision admits the write
/// once, so a repeat cannot publish twice: it conflicts with its own first
/// attempt, and the manifest shows that.
async fn publish(client: &Client, source: &Daemon, token: &str, pin: &Value, expected: i64) {
    let path = "/api/v1/sharing/endpoints";
    let endpoints = json!([{"ipv4":SOURCE.ip().to_string(),"ts_fqdn":"source.fixture.ts.net","port":SOURCE.port(),"spki_sha256":pin}]);
    let body = json!({"expected_revision":expected,"endpoints":endpoints});
    if let Repeated::MaybeEarlier(_) = repeat(
        client,
        source,
        (Method::PUT, path),
        token,
        Some(body),
        &[AUTHORITY],
        Some("sharing_generation_conflict"),
    )
    .await
    {
        let manifest = read(client, source, path, token).await["manifest"].take();
        assert_eq!(manifest["revision"], expected + 1, "someone else published");
        for field in ["ipv4", "ts_fqdn", "port", "spki_sha256"] {
            assert_eq!(manifest["endpoints"][0][field], endpoints[0][field]);
        }
        assert_eq!(manifest["endpoints"].as_array().map(Vec::len), Some(1));
    }
}
/// Accept the invitation. A Source is imported once, so a repeat cannot import
/// it twice: it is refused with the import that the first attempt created.
async fn accept(client: &Client, recipient: &Daemon, token: &str, invitation: &Value) {
    let path = "/api/v1/sharing/imports";
    if let Repeated::MaybeEarlier(conflict) = repeat(
        client,
        recipient,
        (Method::POST, path),
        token,
        Some(json!({"invitation":invitation})),
        &[AUTHORITY, PEER],
        Some("already_imported"),
    )
    .await
    {
        let listed = read(client, recipient, path, token).await;
        assert_eq!(listed["imports"].as_array().map(Vec::len), Some(1));
        assert!(
            conflict["import_id"].is_string(),
            "no import in the refusal"
        );
        assert_eq!(listed["imports"][0]["import"]["id"], conflict["import_id"]);
    }
}
/// The state of the Source's one grant.
async fn only_export(client: &Client, source: &Daemon, token: &str) -> Value {
    let mut exports = read(client, source, "/api/v1/sharing/exports", token).await;
    assert_eq!(exports["exports"].as_array().map(Vec::len), Some(1));
    exports["exports"][0].take()
}
/// Approve the pending grant. Its mutation generation admits the approval once.
async fn approve(client: &Client, source: &Daemon, token: &str, export: &Value, code: &Value) {
    let grant = export["grant"]["id"].as_str().expect("grant ID");
    if let Repeated::MaybeEarlier(_) = repeat(
        client,
        source,
        (Method::POST, &format!("/api/v1/sharing/exports/{grant}/approve")),
        token,
        Some(json!({"expected_mutation_generation":export["grant"]["mutation_generation"],"pairing_code":code})),
        &[AUTHORITY],
        Some("sharing_generation_conflict"),
    )
    .await
    {
        let approved = only_export(client, source, token).await;
        assert_eq!(approved["grant"]["id"], export["grant"]["id"]);
        assert_eq!(approved["grant"]["state"], "active");
    }
}
/// Replace the recipient's credential once. A repeat resumes a rotation that is
/// under way, but after a complete one it starts another, which the Source
/// refuses for ten minutes. So ask again only while the Source still has the old
/// credential. Once it has the new one, the recipient finishes by itself.
async fn rotate(
    client: &Client,
    (source, source_token): (&Daemon, &str),
    (recipient, recipient_token): (&Daemon, &str),
    import: &str,
) {
    let path = format!("/api/v1/sharing/imports/{import}/rotate");
    let before = credential_generation(client, source, source_token).await;
    let deadline = Instant::now() + UNAVAILABLE_LIMIT;
    loop {
        let (status, code, _) = attempt(
            client,
            recipient,
            &Method::POST,
            &path,
            Some(recipient_token),
            Some(&json!({})),
        )
        .await;
        let done = (200..300).contains(&status);
        if !done && ![AUTHORITY, PEER].contains(&(status, code.as_str())) {
            refused(recipient, &path, status, &code);
        }
        let now = credential_generation(client, source, source_token).await;
        if done || now != before {
            assert_eq!(now, before + 1, "the credential is replaced once");
            return;
        }
        if Instant::now() >= deadline {
            refused(recipient, &path, status, &code);
        }
        eprintln!("{path}: HTTP {status}; code={code:?}; asking again");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
async fn credential_generation(client: &Client, source: &Daemon, token: &str) -> i64 {
    only_export(client, source, token).await["grant"]["credential_generation"]
        .as_i64()
        .expect("credential generation")
}
async fn setup(client: &Client, daemon: &mut Daemon) -> String {
    ready(client, daemon).await;
    call(
        client,
        daemon,
        Method::POST,
        "/api/v1/setup",
        None,
        Some(json!({"username":"owner","password":"sharing-restart-fixture-password"})),
    )
    .await["token"]
        .as_str()
        .expect("admin token")
        .to_owned()
}
async fn sharing_status(client: &Client, daemon: &mut Daemon, token: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        daemon.assert_running();
        let status = read(client, daemon, "/api/v1/sharing/status", token).await;
        if status["listener"] == "listening" && status["certificate"].is_object() {
            return status;
        }
        assert!(Instant::now() < deadline, "sharing listener deadline");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
/// Until the own node is ready the recipient has no route, and dials nothing.
async fn own_node_ready(client: &Client, daemon: &mut Daemon, token: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let status = sharing_status(client, daemon, token).await;
        let setup = &status["host_setup"];
        let ready = setup["state"] == "ready";
        // A daemon names no route before its first look at the host, which a
        // restarted one may finish after its listener is up.
        if ready || !setup["route"].is_null() {
            assert_eq!(setup["route"], "own_node", "the recipient's sharing route");
        }
        if ready {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "own node deadline: {} ({})",
            setup["state"],
            setup["detail"]
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
/// How long the recipient may take to follow its import. Its claim loop looks
/// again after at most 60 s, both at a healthy import (ACTIVE_IMPORT_REFRESH)
/// and at one it failed to reach (claim_retry_delay). Nothing at the Source
/// wakes it. Allow one such wait plus 30 s for transport and scheduling.
const IMPORT_LIMIT: Duration = Duration::from_secs(90);
async fn import_state(client: &Client, daemon: &mut Daemon, token: &str, state: &str) -> Value {
    let deadline = Instant::now() + IMPORT_LIMIT;
    loop {
        daemon.assert_running();
        let status = read(client, daemon, "/api/v1/sharing/imports", token).await;
        if let Some(entry) = status["imports"]
            .as_array()
            .expect("imports")
            .iter()
            .find(|entry| entry["import"]["state"] == state)
        {
            return entry.clone();
        }
        assert!(Instant::now() < deadline, "import state {state} deadline");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
#[tokio::test]
async fn sharing_separate_daemons_preserve_pending_pairing_and_rotation_across_restart() {
    // The node's socket path may have at most 103 characters on macOS and 107 on
    // Linux, and the unit shards' TMPDIR takes 64: every name here is short.
    let root = tempfile::Builder::new()
        .prefix("")
        .rand_bytes(4)
        .tempdir_in(std::env::temp_dir().canonicalize().expect("TMPDIR"))
        .expect("disposable process state");
    let socket = root.path().join("r/sharing-node/tailscaled.sock");
    assert!(
        socket.as_os_str().len() <= 103,
        "TMPDIR is too long for the node's socket: {}",
        socket.display()
    );
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(15))
        .build()
        .expect("fixture admin client");
    drop(TcpListener::bind(NODE_LISTENER).expect("free sharing port; does a Cinema run here?"));
    let source_tls = reserve().local_addr().expect("port").port();
    let (source_config, source_port) = config(root.path(), "s", &format!("127.0.0.1:{source_tls}"));
    let (recipient_config, recipient_port) = config(root.path(), "r", NODE_LISTENER);
    // Installed before any child starts, so none can inherit a program that is
    // still open for writing.
    let program = install(&root.path().join("program"), source_tls);
    media_tools(&root.path().join("tools"));
    let mut source = Daemon::spawn(
        built_plurxd(),
        source_config,
        root.path().join("source.log"),
        source_port,
    );
    let mut recipient = Daemon::spawn(
        program,
        recipient_config,
        root.path().join("recipient.log"),
        recipient_port,
    );
    let source_token = setup(&client, &mut source).await;
    let recipient_token = setup(&client, &mut recipient).await;
    for (daemon, token) in [(&source, &source_token), (&recipient, &recipient_token)] {
        repeatable(
            &client,
            daemon,
            (Method::PUT, "/api/v1/sharing/settings"),
            token,
            Some(json!({"enabled":true})),
            &[AUTHORITY],
        )
        .await;
    }
    let source_status = sharing_status(&client, &mut source, &source_token).await;
    let source_pin = source_status["certificate"]["spki_sha256"].clone();
    own_node_ready(&client, &mut recipient, &recipient_token).await;
    publish(&client, &source, &source_token, &source_pin, 0).await;
    let media = root.path().join("media");
    std::fs::create_dir(&media).expect("empty library directory");
    let library = call(
        &client,
        &source,
        Method::POST,
        "/api/v1/libraries",
        Some(&source_token),
        Some(json!({"name":"Restart proof","kind":"movies","paths":[media]})),
    )
    .await;
    // Each request makes its own invitation; only the one answered is used.
    let invitation = repeatable(
        &client,
        &source,
        (Method::POST, "/api/v1/sharing/invitations"),
        &source_token,
        // The stand-in node provides this fixture's connectivity.
        Some(json!({"library_ids":[library["id"].as_i64().expect("library ID").to_string()],"include_network":false})),
        &[AUTHORITY],
    )
    .await;
    accept(
        &client,
        &recipient,
        &recipient_token,
        &invitation["invitation"],
    )
    .await;
    let pending = import_state(&client, &mut recipient, &recipient_token, "pending").await;
    recipient.restart();
    ready(&client, &mut recipient).await;
    let pending_after = import_state(&client, &mut recipient, &recipient_token, "pending").await;
    assert_eq!(pending_after["pairing_code"], pending["pairing_code"]);
    assert_eq!(pending_after["import"]["id"], pending["import"]["id"]);
    assert_eq!(
        pending_after["import"]["source_server_id"],
        pending["import"]["source_server_id"]
    );
    // Without its route the recipient cannot follow the approval.
    own_node_ready(&client, &mut recipient, &recipient_token).await;
    let export = only_export(&client, &source, &source_token).await;
    assert_eq!(export["pairing_code"], pending["pairing_code"]);
    approve(
        &client,
        &source,
        &source_token,
        &export,
        &pending["pairing_code"],
    )
    .await;
    let active = import_state(&client, &mut recipient, &recipient_token, "active").await;
    let import_id = active["import"]["id"].as_str().expect("import ID");
    rotate(
        &client,
        (&source, &source_token),
        (&recipient, &recipient_token),
        import_id,
    )
    .await;
    source.restart();
    recipient.restart();
    ready(&client, &mut source).await;
    ready(&client, &mut recipient).await;
    let recovered_source = sharing_status(&client, &mut source, &source_token).await;
    assert_eq!(recovered_source["certificate"]["spki_sha256"], source_pin);
    own_node_ready(&client, &mut recipient, &recipient_token).await;
    let after = import_state(&client, &mut recipient, &recipient_token, "active").await;
    assert_eq!(after["import"]["id"], active["import"]["id"]);
    assert_eq!(
        after["import"]["remote_grant_id"],
        active["import"]["remote_grant_id"]
    );
    assert_eq!(
        after["import"]["catalogue_epoch"],
        active["import"]["catalogue_epoch"]
    );
    // Publish a new authenticated manifest revision after restarting. The
    // recipient must recover its rotated credential to retrieve this revision;
    // its retained active label cannot satisfy this assertion.
    publish(&client, &source, &source_token, &source_pin, 1).await;
    let deadline = Instant::now() + IMPORT_LIMIT;
    loop {
        let recovered = import_state(&client, &mut recipient, &recipient_token, "active").await;
        if recovered["import"]["observed_endpoint_revision"] == 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "recovered credential must authenticate the new manifest; observed revision={:?}",
            recovered["import"]["observed_endpoint_revision"].as_i64()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let export_after = only_export(&client, &source, &source_token).await;
    assert_eq!(
        export_after["grant"]["id"],
        active["import"]["remote_grant_id"]
    );
    let renewed = sharing_status(&client, &mut source, &source_token).await;
    assert_eq!(renewed["certificate"]["spki_sha256"], source_pin);
}
