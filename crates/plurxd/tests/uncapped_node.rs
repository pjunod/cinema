//! The default install: one node whose cgroup has no memory limit anywhere.
//!
//! Every other lane runs in a container with `memory.max` set, which hid a
//! rule that published uncapped memory as Unknown and refused all direct
//! play and adaptive creates on default installs. This test is the uncapped
//! lane's proof (E-A9CF3DE326): the node publishes its physical RAM as its
//! memory ceiling, every measured capacity dimension is Known, a ranged
//! direct read answers 206 and an adaptive create plays a segment.
//!
//! It runs only where `PLURX_UNCAPPED_LANE=1`, and there a capped cgroup is a
//! failure, never a skip: a lane misplaced on a capped slot goes red. It also
//! needs `PLURX_FFMPEG` to make its fixture.

// A test, never a daemon child: the launcher rule in clippy.toml is for
// production code.
#![allow(clippy::disallowed_methods)]
#![cfg(target_os = "linux")]

use std::fs::File;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use plurx_core::store::SqliteStore;
use reqwest::StatusCode;
use serde_json::{json, Value};

const LANE: &str = "PLURX_UNCAPPED_LANE";

/// The precondition: this process's cgroup path is the namespace root (the
/// shape of a default Docker install) and that root sets no memory ceiling.
/// Returns MemTotal in bytes.
fn assert_uncapped() -> u64 {
    let own = std::fs::read_to_string("/proc/self/cgroup").expect("own cgroup");
    let path = own
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .expect("a cgroup v2 member");
    assert_eq!(
        path.trim(),
        "/",
        "the lane must run at a private cgroup namespace root, as a default container does"
    );
    for file in ["memory.max", "memory.high"] {
        let value = std::fs::read_to_string(Path::new("/sys/fs/cgroup").join(file))
            .unwrap_or_else(|error| panic!("{file} must be readable: {error}"));
        assert_eq!(
            value.trim(),
            "max",
            "{file} sets a ceiling; this slot is capped"
        );
    }
    let meminfo = std::fs::read_to_string("/proc/meminfo").expect("meminfo");
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.trim().strip_suffix("kB"))
        .and_then(|kib| kib.trim().parse::<u64>().ok())
        .map(|kib| kib * 1024)
        .expect("MemTotal")
}

/// Three distinct free ports: every listener is held until all are bound.
fn free_ports() -> [u16; 3] {
    let listeners: Vec<TcpListener> = (0..3)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("free port"))
        .collect();
    std::array::from_fn(|index| listeners[index].local_addr().expect("free port").port())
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
    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn assert_running(&mut self, context: &str) {
        if let Some(status) = self.child.try_wait().expect("daemon status") {
            panic!("{context}: daemon exited {status}: {}", self.log());
        }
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

fn write_fixture(ffmpeg: &str, path: &Path) {
    let output = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=1280x720:rate=24:duration=8",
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
        .arg(path)
        .output()
        .expect("run ffmpeg fixture generator");
    assert!(
        output.status.success(),
        "ffmpeg fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_uncapped_node_serves_direct_play_and_adaptive_creates() {
    if std::env::var(LANE).as_deref() != Ok("1") {
        eprintln!("SKIP: {LANE} is unset; this test proves the uncapped lane only");
        return;
    }
    let mem_total = assert_uncapped();
    let ffmpeg = std::env::var("PLURX_FFMPEG").expect("the uncapped lane sets PLURX_FFMPEG");

    // The real custody store needs a durable filesystem, and the job
    // container's /tmp may be tmpfs. Use the checkout's own volume, as the
    // real-daemon contracts in ci.yml do.
    let workspace = std::fs::canonicalize(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace above crates"),
    )
    .expect("canonical checkout");
    let root = tempfile::Builder::new()
        .prefix(".plurx-uncapped.")
        .tempdir_in(workspace)
        .expect("uncapped node root");
    let media = root.path().join("media");
    std::fs::create_dir_all(&media).expect("media directory");
    write_fixture(&ffmpeg, &media.join("Uncapped Node (2024).mkv"));

    let data = root.path().join("node");
    std::fs::create_dir_all(&data).expect("node data");
    drop(SqliteStore::open(&data.join("plurx.db")).expect("legacy SQLite source"));
    let [http, raft, api] = free_ports();
    let config = root.path().join("node.toml");
    std::fs::write(
        &config,
        format!(
            "[server]\nbind = \"127.0.0.1:{http}\"\n\
             [storage]\ndata_dir = \"{}\"\n\
             [cluster]\nraft_bind = \"127.0.0.1:{raft}\"\n\
             api_bind = \"127.0.0.1:{api}\"\n\
             advertise_host = \"127.0.0.1\"\n\
             join_url = \"http://127.0.0.1:{http}\"\n",
            toml_path(&data)
        ),
    )
    .expect("node config");
    let log = root.path().join("node.log");
    let output = File::create(&log).expect("daemon log");
    let errors = output.try_clone().expect("clone daemon log");
    let mut daemon = Daemon {
        child: Command::new(env!("CARGO_BIN_EXE_plurxd"))
            .args(["--config", config.to_str().expect("config path"), "run"])
            .env("NO_COLOR", "1")
            .env("PLURX_NODE_HOSTNAME", "uncapped")
            .env("PLURX_HWACCEL", "software")
            .env("PLURX_TEST_SCHEDULER_TICK_MS", "250")
            .env("PLURX_LOG", "info")
            .stdin(Stdio::null())
            .stdout(Stdio::from(output))
            .stderr(Stdio::from(errors))
            .spawn()
            .expect("spawn plurxd"),
        log,
    };

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(45))
        .build()
        .expect("test client");
    let base = format!("http://127.0.0.1:{http}");
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        daemon.assert_running("waiting for readiness");
        if client
            .get(format!("{base}/readyz"))
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "readiness timed out: {}",
            daemon.log()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let setup = client
        .post(format!("{base}/api/v1/setup"))
        .json(&json!({"username":"owner","password":"uncapped-node-password"}))
        .send()
        .await
        .expect("setup request");
    assert_eq!(setup.status(), StatusCode::OK);
    let token = setup.json::<Value>().await.expect("setup JSON")["token"]
        .as_str()
        .expect("setup token")
        .to_owned();

    // The published memory ceiling is the machine's RAM.
    let system = get_json(&client, &base, &token, "/api/v1/system").await;
    let limits = &system["resource_limits"];
    assert_eq!(
        limits["memory_ceiling_bytes"],
        json!({"state":"known","value":mem_total}),
        "uncapped memory must be MemTotal: {limits}"
    );
    for dimension in ["cpu_ns_per_second", "open_file_ceiling"] {
        assert_eq!(limits[dimension]["state"], "known", "{dimension}: {limits}");
    }

    // Scan the fixture and wait for its durable index.
    let library = client
        .post(format!("{base}/api/v1/libraries"))
        .bearer_auth(&token)
        .json(&json!({"name":"Uncapped","kind":"movies","paths":[media.to_string_lossy()]}))
        .send()
        .await
        .expect("create library");
    assert_eq!(library.status(), StatusCode::OK);
    let library_id = library.json::<Value>().await.expect("library JSON")["id"]
        .as_i64()
        .expect("library id");
    let deadline = Instant::now() + Duration::from_secs(90);
    let file_id = loop {
        daemon.assert_running("waiting for the scan");
        let page = get_json(
            &client,
            &base,
            &token,
            &format!("/api/v1/libraries/{library_id}/items"),
        )
        .await;
        if let Some(item_id) = page["items"]
            .as_array()
            .and_then(|items| items.first())
            .and_then(|item| item["id"].as_i64())
        {
            let detail =
                get_json(&client, &base, &token, &format!("/api/v1/items/{item_id}")).await;
            if let Some(file_id) = detail["files"]
                .as_array()
                .and_then(|files| files.first())
                .and_then(|file| file["id"].as_i64())
            {
                // VOD refuses to start until the file's index is durable.
                let indexed = daemon.log().lines().any(|line| {
                    line.contains("fragment indexing pass finished")
                        && line
                            .split_once("built_files=")
                            .and_then(|(_, tail)| tail.split_once(']'))
                            .and_then(|(ids, _)| {
                                serde_json::from_str::<Vec<i64>>(&format!("{ids}]")).ok()
                            })
                            .is_some_and(|ids| ids.contains(&file_id))
                });
                if indexed {
                    break file_id;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "fixture was not indexed: {}",
            daemon.log()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    // Local direct play.
    let direct = client
        .get(format!(
            "{base}/api/v1/files/{file_id}/direct?token={token}"
        ))
        .header("range", "bytes=0-3")
        .send()
        .await
        .expect("direct read");
    let status = direct.status();
    assert_eq!(
        status,
        StatusCode::PARTIAL_CONTENT,
        "direct read: {status} {}\n{}",
        direct.text().await.unwrap_or_default(),
        daemon.log()
    );

    // An HLS create on the default install's own worker (no cluster media
    // pool), then one listed segment. A worker still acquiring its serving
    // authority answers a specific 503 for a moment after startup.
    let playback = uuid::Uuid::new_v4().to_string();
    let deadline = Instant::now() + Duration::from_secs(30);
    let (status, body) = loop {
        let created = client
            .post(format!("{base}/api/v1/files/{file_id}/hls/sessions"))
            .bearer_auth(&token)
            .json(&json!({"playback_id": playback, "height": 240}))
            .send()
            .await
            .expect("HLS create");
        let status = created.status();
        let body = created.text().await.unwrap_or_default();
        if status == StatusCode::SERVICE_UNAVAILABLE
            && body.contains("local media worker has no serving authority")
            && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }
        break (status, body);
    };
    assert_eq!(
        status,
        StatusCode::OK,
        "HLS create: {body}\n{}",
        daemon.log()
    );
    let started: Value = serde_json::from_str(&body).expect("create JSON");
    let playlist = started["playlist_url"]
        .as_str()
        .expect("playlist URL")
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        daemon.assert_running("reading the rendition");
        let response = client
            .get(format!("{base}{playlist}"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("playlist request");
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        assert!(
            status.is_success(),
            "playlist: {status} {text}\n{}",
            daemon.log()
        );
        if let Some(segment) = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let url = if segment.starts_with('/') {
                format!("{base}{segment}")
            } else {
                let parent = playlist.rsplit_once('/').map_or("", |(parent, _)| parent);
                format!("{base}{parent}/{segment}")
            };
            let response = client
                .get(url)
                .bearer_auth(&token)
                .send()
                .await
                .expect("segment request");
            if response.status() == StatusCode::SERVICE_UNAVAILABLE && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            let status = response.status();
            let bytes = response.bytes().await.expect("segment body");
            assert!(
                status.is_success() && !bytes.is_empty(),
                "segment {segment}: {status} {}\n{}",
                String::from_utf8_lossy(&bytes),
                daemon.log()
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "playlist never listed a segment\n{}",
            daemon.log()
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    // Last, so a run without the fix fails on the behaviour above, not here:
    // startup reported Known capacity, and the finalizer and attempt root
    // started.
    let log = daemon.log();
    assert!(
        log.contains("node capacity is known in every measured dimension"),
        "startup did not report Known capacity: {log}"
    );
    for refusal in [
        "node capacity is unknown",
        "ordinary finite finalizer is unavailable",
        "adaptive attempt root is unavailable",
        "local direct read refused by resource admission",
    ] {
        assert!(!log.contains(refusal), "logged {refusal:?}: {log}");
    }
}
