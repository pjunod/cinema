//! Native serving, restore and cluster refusal through the standalone binary.
#![cfg(not(feature = "cluster"))]
#![allow(clippy::disallowed_methods)] // These fixtures launch the executable under test.

use std::process::Command;

#[test]
fn standalone_refuses_cluster_config_before_creating_storage() {
    let root = tempfile::tempdir().expect("config directory");
    let data = root.path().join("data");
    let scratch = root.path().join("scratch");
    let config = root.path().join("plurx.toml");
    std::fs::write(
        &config,
        format!("[storage]\ndata_dir = {data:?}\ntranscode_dir = {scratch:?}\n[cluster]\nread_pool_size = 0\n"),
    )
    .expect("write test config");

    let result = Command::new(env!("CARGO_BIN_EXE_plurxd"))
        .arg("--config")
        .arg(config)
        .arg("run")
        .output()
        .expect("launch standalone daemon");
    assert!(!result.status.success());
    let message = String::from_utf8_lossy(&result.stderr);
    assert!(
        message.contains("cluster configuration requires a cluster-enabled plurxd build"),
        "{message}"
    );
    assert!(!data.exists());
    assert!(!scratch.exists());
}

#[test]
fn standalone_preserves_a_previously_admitted_cluster_root() {
    let root = tempfile::tempdir().expect("config directory");
    let data = root.path().join("data");
    let active = data.join("hiqlite");
    std::fs::create_dir_all(&active).expect("create active fixture");
    std::fs::write(
        active.join("activation.json"),
        r#"{"admitted_role":"learner"}"#,
    )
    .expect("durable admission");
    std::fs::write(active.join("db"), b"preserve cluster store").expect("fixture database");

    let config = root.path().join("plurx.toml");
    std::fs::write(&config, format!("[storage]\ndata_dir = {data:?}\n"))
        .expect("write test config");
    let result = Command::new(env!("CARGO_BIN_EXE_plurxd"))
        .arg("--config")
        .arg(config)
        .arg("run")
        .output()
        .expect("launch standalone daemon");
    assert!(!result.status.success());
    let message = String::from_utf8_lossy(&result.stderr);
    assert!(
        message.contains("cluster storage requires a cluster-enabled plurxd build"),
        "{message}"
    );
    assert_eq!(
        std::fs::read(active.join("db")).expect("read preserved cluster image"),
        b"preserve cluster store"
    );
    assert!(!data.join("plurx.db").exists());
    assert!(!data.join("storage-mode.json").exists());
}

#[tokio::test]
async fn standalone_cli_restores_a_native_archive() {
    let fixture = tempfile::tempdir().expect("backup fixture");
    let source = fixture.path().join("source");
    let key_path = source.join("credentials.key");
    let opened = plurx_core::storage::open_native_store_at(&source, &key_path)
        .await
        .expect("native source");
    let (archive, manifest) = opened
        .sqlite
        .build_native_backup(
            fixture.path().to_owned(),
            opened.identity.clone(),
            key_path,
            opened.credential_key.id().to_owned(),
            "fixture".into(),
        )
        .await
        .expect("archive");
    opened.sqlite.close().await.expect("source close");
    drop(opened);
    let destination = fixture.path().join("restored");
    let config = fixture.path().join("plurx.toml");
    std::fs::write(&config, "").expect("default configuration");
    let result = Command::new(env!("CARGO_BIN_EXE_plurxd"))
        .arg("--config")
        .arg(config)
        .args(["restore", "--archive"])
        .arg(archive)
        .arg("--data-dir")
        .arg(&destination)
        .output()
        .expect("launch native restore");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let restored = plurx_core::storage::mode::StorageManifest::read(&destination)
        .expect("restore manifest read")
        .expect("restore manifest");
    assert_eq!(restored.instance_id, manifest.instance_id);
    assert_ne!(restored.generation, manifest.storage_generation);
}

struct PlaybackDaemon(std::process::Child);

impl Drop for PlaybackDaemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn standalone_starts_real_playback_with_local_authority() {
    use plurx_core::storage::mode::{StorageManifest, StorageMode};
    use reqwest::StatusCode;
    use serde_json::{json, Value};
    use std::time::{Duration, Instant};

    let root = tempfile::tempdir().expect("playback fixture");
    let data = root.path().join("data");
    let old_store = data.join("hiqlite");
    plurx_core::testfixtures::legacy_private_singleton(&data);
    let legacy_image = "hiqlite/state_machine/db/plurx.db";
    let original = std::fs::read(data.join(legacy_image)).expect("legacy fixture bytes");
    let media = root.path().join("media");
    std::fs::create_dir(&media).expect("library directory");
    let movie = media.join("Standalone Qualification.mkv");
    std::fs::copy(plurx_core::testfixtures::source("h264"), &movie).expect("fixture media");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("reserve loopback address");
    let address = listener.local_addr().expect("loopback address");
    let config = root.path().join("plurx.toml");
    std::fs::write(
        &config,
        format!(
            "[server]\nbind = {:?}\njellyfin_port = 0\n[storage]\ndata_dir = {data:?}\n",
            address.to_string()
        ),
    )
    .expect("standalone config");
    let log_path = root.path().join("daemon.log");
    let log = std::fs::File::create(&log_path).expect("daemon log");
    let mut command = Command::new(env!("CARGO_BIN_EXE_plurxd"));
    command
        .arg("--config")
        .arg(&config)
        .arg("run")
        .env("RUST_LOG", "info,plurxd::transcode::local_direct=debug")
        .current_dir(root.path())
        .stdin(std::process::Stdio::null())
        .stderr(log.try_clone().expect("combined daemon log"))
        .stdout(log);
    drop(listener);
    let mut daemon = PlaybackDaemon(command.spawn().expect("start standalone daemon"));
    let base = format!("http://{address}");
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("loopback client");
    let deadline = Instant::now() + Duration::from_secs(45);
    while !client
        .get(format!("{base}/readyz"))
        .send()
        .await
        .is_ok_and(|response| response.status().is_success())
    {
        assert!(
            daemon.0.try_wait().expect("daemon status").is_none() && Instant::now() < deadline,
            "standalone daemon never became ready: {}",
            std::fs::read_to_string(&log_path).unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let setup: Value = client
        .post(format!("{base}/api/v1/setup"))
        .json(&json!({"username":"owner","password": uuid::Uuid::new_v4().to_string()}))
        .send()
        .await
        .expect("create fixture account")
        .error_for_status()
        .expect("fixture account created")
        .json()
        .await
        .expect("setup response");
    let token = setup["token"].as_str().expect("local session token");
    let library: Value = client
        .post(format!("{base}/api/v1/libraries"))
        .bearer_auth(token)
        .json(&json!({"name":"Standalone qualification","kind":"home","paths":[media]}))
        .send()
        .await
        .expect("add fixture library")
        .error_for_status()
        .expect("fixture library created")
        .json()
        .await
        .expect("library response");
    let library_id = library["id"].as_i64().expect("library id");
    let deadline = Instant::now() + Duration::from_secs(45);
    let file_id = loop {
        let page = playback_json(
            &client,
            &base,
            &format!("/api/v1/libraries/{library_id}/items"),
            token,
        )
        .await;
        if let Some(id) = page["items"][0]["id"].as_i64() {
            let detail = playback_json(&client, &base, &format!("/api/v1/items/{id}"), token).await;
            if let Some(id) = detail["files"][0]["id"].as_i64() {
                break id;
            }
        }
        assert!(Instant::now() < deadline, "fixture file was not scanned");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(direct_play_bytes(&client, &base).await, 0);
    let response = client
        .get(format!("{base}/api/v1/files/{file_id}/direct"))
        .bearer_auth(token)
        .header(reqwest::header::RANGE, "bytes=0-1023")
        .send()
        .await
        .expect("start direct playback");
    if response.status() != StatusCode::PARTIAL_CONTENT {
        let status = response.status();
        let error = response.text().await.expect("read playback refusal");
        let log = std::fs::read_to_string(&log_path).expect("fixture daemon log");
        panic!("direct playback returned {status}: {error}\n{log}");
    }
    let bytes = response.bytes().await.expect("streamed media bytes");
    assert_eq!(bytes, std::fs::read(&movie).expect("fixture data")[..1024]);
    assert_eq!(direct_play_bytes(&client, &base).await, 1024);

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let activity = playback_json(&client, &base, "/api/v1/activity/starts", token).await;
        assert_eq!(activity["clustered"], false);
        let starts = activity["rows"].as_array().expect("playback start rows");
        if starts.iter().any(|row| {
            row["file_id"] == file_id && row["route"] == "direct" && row["refusal"].is_null()
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no successful local direct start recorded"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let manifest = StorageManifest::read(&data)
        .expect("read active manifest")
        .expect("active manifest");
    assert_eq!(manifest.mode, StorageMode::Sqlite);
    assert!(!old_store.exists());
    let retired = std::fs::read_dir(&data)
        .expect("native data directory")
        .map(|entry| entry.expect("storage entry"))
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(plurx_core::storage::native::RETIRED_CLUSTER_PREFIX)
        })
        .expect("retired private singleton")
        .path();
    assert_eq!(
        std::fs::read(retired.join(legacy_image)).expect("retired legacy image"),
        original
    );
    assert_eq!(
        std::fs::read(retired.join("plurx.db")).expect("retired rollback image"),
        b"preserve the rollback source"
    );
    let log = std::fs::read_to_string(&log_path).expect("startup log");
    assert!(log.contains(data.to_str().expect("original path")));
    assert!(log.contains(retired.to_str().expect("retired path")));
    assert!(!log.contains("lost quorum"));
}

async fn playback_json(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    token: &str,
) -> serde_json::Value {
    client
        .get(format!("{base}{path}"))
        .bearer_auth(token)
        .send()
        .await
        .expect("read playback fixture API")
        .error_for_status()
        .expect("successful playback fixture API response")
        .json()
        .await
        .expect("decode playback fixture response")
}

async fn direct_play_bytes(client: &reqwest::Client, base: &str) -> u64 {
    client
        .get(format!("{base}/metrics"))
        .send()
        .await
        .expect("metrics request")
        .error_for_status()
        .expect("metrics available")
        .text()
        .await
        .expect("metrics text")
        .lines()
        .find_map(|line| {
            line.strip_prefix("plurx_delivered_bytes_total{method=\"direct_play\"} ")
                .and_then(|value| value.parse().ok())
        })
        .expect("direct play bytes counter")
}
