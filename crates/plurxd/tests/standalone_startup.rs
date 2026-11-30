//! Refusal through the standalone binary before it owns or creates storage.
#![cfg(not(feature = "cluster"))]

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
