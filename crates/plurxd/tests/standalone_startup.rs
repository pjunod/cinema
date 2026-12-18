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

// The production prepare command is crate-private. Seed one audited legacy
// prepare in a private test journal initialized by the native store's real
// custody authority. The child must pass normal journal reconstruction.
#[cfg(unix)]
async fn seed_unproven_custody(data: &std::path::Path, protected: &std::path::Path) {
    use plurx_core::adaptive_resources::runtime::NodeResourceRuntime;
    use plurx_core::resource_custody::{
        Adapter, InstallationContext, Manifest, MemberKind, PlannedMember, RecoveryMethod,
    };
    use rusqlite::params;
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use uuid::Uuid;

    let mut opened = plurx_core::storage::open_native_store_at(data, &data.join("credentials.key"))
        .await
        .expect("initialize native authority");
    let options = opened
        .resource_custody_options(
            data.to_owned(),
            vec![],
            InstallationContext::FirstInstallation,
        )
        .expect("production resource custody options");
    let runtime = NodeResourceRuntime::open(options).expect("initialize real custody journal");
    let owner = runtime.owner().owner_id;
    runtime.drain().expect("close empty real custody journal");

    let member = PlannedMember {
        member_id: Uuid::new_v4(),
        kind: MemberKind::Root,
        adapter: Adapter::ProcessRoot,
        adapter_version: 1,
        domain: "fixture-domain".into(),
        locator: "predeclared-root-slot".into(),
        recovery: RecoveryMethod::LiveOnly {
            reason: "no containment witness".into(),
        },
        owned_by: None,
        depends_on: vec![],
        maximum_cardinality: 1,
        protected_paths: vec![protected.to_str().expect("fixture is UTF-8").into()],
    };
    let manifest = Manifest {
        version: 1,
        graph_id: Uuid::new_v4(),
        owner_id: owner,
        attempt_id: None,
        members: vec![member.clone()],
    };
    let (obligation, family, trial, operation) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let resources: Vec<u8> = [2u64; 7].into_iter().flat_map(u64::to_le_bytes).collect();
    let request = json!({
        "prepare": [{
            "id": obligation, "graph": manifest.graph_id, "owner": owner,
            "epoch": 1, "resources": resources, "manifest": manifest,
        }],
        "families": [[family, [["video", obligation]]]],
        "trial": trial,
    });
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&request).expect("encode prepare request"))
    );
    let result = json!({
        "kind": "prepared", "sequence": 1, "obligations": [obligation], "trial": trial,
    });
    let mut db = rusqlite::Connection::open(data.join("resource-custody/obligations.sqlite3"))
        .expect("open test-only custody fixture");
    let tx = db.transaction().expect("build the fixture atomically");
    tx.execute(
        "INSERT INTO obligations
            (obligation_id,owner_id,graph_id,allocation_epoch,resources,trial_group_id,phase,sequence,last_operation_id,manifest_json)
         VALUES (?1,?2,?3,?4,?5,?6,'prepared',1,?7,?8)",
        params![obligation.as_bytes(), owner.as_bytes(), manifest.graph_id.as_bytes(),
            1u64.to_le_bytes(), resources, trial.as_bytes(), operation.as_bytes(),
            serde_json::to_string(&manifest).expect("encode fixture manifest")],
    ).expect("fixture obligation");
    tx.execute(
        "INSERT INTO members
            (obligation_id,member_id,kind,adapter,adapter_version,phase,identity_json)
         VALUES (?1,?2,'root','process_root',1,'planned',?3)",
        params![
            obligation.as_bytes(),
            member.member_id.as_bytes(),
            json!({"version": 1, "planned": member, "observed": null}).to_string()
        ],
    )
    .expect("fixture member");
    tx.execute(
        "INSERT INTO family_roles (family_id,role,obligation_id) VALUES (?1,'video',?2)",
        params![family.as_bytes(), obligation.as_bytes()],
    )
    .expect("fixture family");
    tx.execute(
        "INSERT INTO operations (operation_id,request_json,result_json) VALUES (?1,?2,?3)",
        params![
            operation.as_bytes(),
            serde_json::to_string(&fingerprint).expect("encode prepare fingerprint"),
            result.to_string()
        ],
    )
    .expect("fixture operation");
    tx.execute(
        "UPDATE journal_meta SET next_sequence=1 WHERE singleton=1",
        [],
    )
    .expect("fixture head");
    tx.commit().expect("publish auditable fixture");
    drop(db);
    opened.sqlite.close().await.expect("close native fixture");
}

#[cfg(unix)]
#[tokio::test]
async fn standalone_starts_control_plane_with_unproven_custody_and_preserves_scratch() {
    use reqwest::StatusCode;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root");
    let root = tempfile::Builder::new()
        .prefix(".plurx-quarantine.")
        .tempdir_in(workspace)
        .expect("durable quarantine fixture");
    let fixture = root.path().canonicalize().expect("canonical fixture root");
    let data = fixture.join("data");
    let scratch = fixture.join("scratch");
    let old = scratch
        .join("live-tv")
        .join("prior-job")
        .join("segment.m4s");
    std::fs::create_dir_all(old.parent().expect("scratch parent")).expect("create old scratch");
    std::fs::write(&old, b"original scratch bytes").expect("old scratch bytes");
    seed_unproven_custody(&data, &old).await;
    let incarnation = data.join("cache/runtime/live-tv/incarnation.json");
    std::fs::create_dir_all(incarnation.parent().expect("incarnation directory"))
        .expect("old Live TV directory");
    std::fs::write(&incarnation, b"retained Live TV incarnation").expect("old incarnation");

    let probe = fixture.join("unexpected-media-tool");
    let probe_marker = fixture.join("media-tool-ran");
    std::fs::write(
        &probe,
        r#"#!/bin/sh
printf invoked > "$PLURX_TEST_MEDIA_PROBE_MARKER"
exit 1
"#,
    )
    .expect("write media tool sentinel");
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700))
        .expect("make sentinel executable");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("reserve loopback address");
    let address = listener.local_addr().expect("loopback address");
    let config = fixture.join("plurx.toml");
    std::fs::write(
        &config,
        format!(
            "[server]
bind = {:?}
jellyfin_port = 0
[storage]
data_dir = {data:?}
transcode_dir = {scratch:?}
",
            address.to_string()
        ),
    )
    .expect("standalone config");
    let log_path = fixture.join("daemon.log");
    let log = std::fs::File::create(&log_path).expect("daemon log");
    let mut command = Command::new(env!("CARGO_BIN_EXE_plurxd"));
    command
        .arg("--config")
        .arg(config)
        .arg("run")
        .env("PLURX_FFMPEG", &probe)
        .env("PLURX_FFPROBE", &probe)
        .env("PLURX_TEST_MEDIA_PROBE_MARKER", &probe_marker)
        .current_dir(&fixture)
        .stdin(Stdio::null())
        .stderr(log.try_clone().expect("combined daemon log"))
        .stdout(log);
    drop(listener);
    let mut daemon = PlaybackDaemon(command.spawn().expect("start standalone daemon"));
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .expect("loopback client");
    let base = format!("http://{address}");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if client
            .get(format!("{base}/readyz"))
            .send()
            .await
            .is_ok_and(|response| response.status() == StatusCode::OK)
        {
            break;
        }
        assert!(
            daemon.0.try_wait().expect("daemon status").is_none() && Instant::now() < deadline,
            "quarantined daemon never became ready: {}",
            std::fs::read_to_string(&log_path).unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let media_readiness = client
        .get(format!("{base}/readyz?scope=media"))
        .send()
        .await
        .expect("media readiness");
    assert_eq!(media_readiness.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        media_readiness.text().await.expect("media readiness body"),
        "local job quarantine\n"
    );
    let web = client
        .get(format!("{base}/web/"))
        .send()
        .await
        .expect("web");
    assert_eq!(web.status(), StatusCode::OK);
    assert!(web.text().await.expect("web HTML").contains("<html"));
    let metrics = client
        .get(format!("{base}/metrics"))
        .send()
        .await
        .expect("metrics")
        .error_for_status()
        .expect("successful metrics")
        .text()
        .await
        .expect("metrics text");
    assert!(metrics.contains("plurx_startup_job_quarantine 1"));
    let media = client
        .get(format!("{base}/api/v1/files/777/direct"))
        .send()
        .await
        .expect("request blocked before media handler");
    assert_eq!(media.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(media.headers()[reqwest::header::RETRY_AFTER], "5");
    let error: serde_json::Value = media.json().await.expect("typed quarantine response");
    assert_eq!(error["code"], "local_job_quarantine");
    assert_eq!(
        std::fs::read(&old).expect("old scratch is preserved"),
        b"original scratch bytes"
    );
    assert!(!probe_marker.exists(), "quarantine ran a media probe");
    assert!(!scratch.join(".runtime-cache").exists());
    assert_eq!(
        std::fs::read(&incarnation).expect("unchanged prior Live TV incarnation"),
        b"retained Live TV incarnation"
    );

    // SAFETY: the PID is this test's still-owned child and SIGTERM is constant.
    assert_eq!(
        unsafe { libc::kill(daemon.0.id() as libc::pid_t, libc::SIGTERM) },
        0
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = daemon.0.try_wait().expect("daemon shutdown status") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not drain after SIGTERM"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        status.success(),
        "quarantined daemon could not stop cleanly: {}",
        std::fs::read_to_string(&log_path).unwrap_or_default()
    );
    assert_eq!(
        std::fs::read(&old).expect("shutdown preserved scratch"),
        b"original scratch bytes"
    );
    assert!(!probe_marker.exists(), "shutdown ran a media probe");
    assert!(!scratch.join(".runtime-cache").exists());
    assert_eq!(
        std::fs::read(&incarnation).expect("unchanged prior Live TV incarnation"),
        b"retained Live TV incarnation"
    );
    let db = rusqlite::Connection::open_with_flags(
        data.join("resource-custody/obligations.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open stopped fixture journal");
    let prepared: u64 = db
        .query_row(
            "SELECT count(*) FROM obligations WHERE phase='prepared'",
            [],
            |row| row.get(0),
        )
        .expect("read restored hold");
    assert_eq!(
        prepared, 1,
        "quarantine must preserve the original obligation"
    );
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
        .env("RUST_LOG", "info,plurxd::transcode=debug")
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
