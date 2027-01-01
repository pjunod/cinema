//! Which node owns which Tailscale device, across a change of key holder.
use super::*;
use crate::sharing_network::record_tests::{
    authorize, device, joined, keyed, last_error, Cluster, KEY_A,
};

fn owned(device: &str) -> Record {
    Record {
        device: device.into(),
        absent_since_ms: None,
    }
}
fn legacy_file(state: &AppState, records: &Records) -> std::path::PathBuf {
    let directory = state
        .sharing
        .host_directory()
        .with_file_name("sharing-network");
    crate::sharing_host::private_directory(&directory).expect("private directory");
    let path = directory.join(LEGACY_DEVICES);
    crate::sharing_host::write_json(&path, &json!({ "members": records })).expect("record file");
    path
}
fn runs_own_node(state: &AppState, device: &str) {
    let directory = state.sharing.own_node_directory();
    std::fs::create_dir_all(&directory).expect("own node directory");
    crate::sharing_host::write_json(
        &directory.join("device.json"),
        &json!({"device":device,"expiry_disabled":true}),
    )
    .expect("own device");
}
/// List `node`'s own device under the name the holder expects.
fn list_member(cluster: &Cluster, holder: &AppState, node: &str, id: &str) {
    let host = crate::sharing_node::hostname(&holder.server_name, node);
    cluster
        .api
        .lock()
        .expect("api")
        .listings
        .get_mut(KEY_A)
        .expect("listing")
        .push(device(id, &host, "tail-a", "100.64.1.9"));
}

#[tokio::test]
async fn a_new_holder_deletes_the_device_a_departed_member_gave_the_old_one() {
    let cluster = Cluster::new().await;
    let a = cluster.node("move-a", true);
    let b = cluster.node("move-b", true);
    let c = cluster.node("move-c", true);
    joined(&c, &a);
    joined(&a, &b);
    joined(&b, &a);
    authorize(&a, KEY_A).await.expect("holder");
    list_member(&cluster, &a, "move-c", "33");
    keep_device(&c, "n33").await.expect("kept by the holder");
    assert_eq!(load(&b).await.expect("records")["move-c"], owned("n33"));

    authorize(&b, KEY_A).await.expect("designation moves");
    cluster.calls();
    prune_departed(&a).await;
    assert_eq!(
        load(&b).await.expect("records")["move-c"],
        owned("n33"),
        "only the holder marks who left"
    );
    prune_departed(&b).await;
    let marked = load(&b).await.expect("records")["move-c"].clone();
    let since = marked.absent_since_ms.expect("missing from the roster");
    assert!(
        cluster.calls().is_empty(),
        "the grace period has not passed"
    );
    let expired = Record {
        absent_since_ms: Some(since - DEPARTED_GRACE_MS),
        ..marked
    };
    put(&b, "move-c", &expired).await.expect("time passes");
    prune_departed(&b).await;
    assert_eq!(cluster.calls(), ["remove n33"]);
    assert!(load(&b).await.expect("records").is_empty());
}

#[tokio::test]
async fn the_last_server_deletes_the_devices_of_the_others() {
    let cluster = Cluster::new().await;
    let a = cluster.node("last-a", true);
    authorize(&a, KEY_A).await.expect("holder");
    put(&a, "last-b", &owned("n33")).await.expect("recorded");
    cluster.calls();
    prune_departed(&a).await;
    let kept = load(&a).await.expect("records")["last-b"].clone();
    assert_eq!(kept, owned("n33"), "an empty roster shows nothing");

    a.sharing.network_fixture.lock().expect("fixture").alone = true;
    prune_departed(&a).await;
    let marked = load(&a).await.expect("records")["last-b"].clone();
    let since = marked.absent_since_ms.expect("missing from the roster");
    assert!(cluster.calls().is_empty(), "the grace period");
    let expired = Record {
        absent_since_ms: Some(since - DEPARTED_GRACE_MS),
        ..marked
    };
    put(&a, "last-b", &expired).await.expect("time passes");
    prune_departed(&a).await;
    assert_eq!(cluster.calls(), ["remove n33"]);
    assert!(load(&a).await.expect("records").is_empty());
}

#[tokio::test]
async fn a_member_rejoining_through_a_new_holder_loses_its_earlier_device_first() {
    let cluster = Cluster::new().await;
    let a = cluster.node("rejoin-a", true);
    let b = cluster.node("rejoin-b", true);
    let c = cluster.node("rejoin-c", true);
    joined(&c, &a);
    joined(&c, &b);
    authorize(&a, KEY_A).await.expect("holder");
    list_member(&cluster, &a, "rejoin-c", "33");
    keep_device(&c, "n33").await.expect("kept by the holder");
    authorize(&b, KEY_A).await.expect("designation moves");
    cluster.calls();
    join_key(&c).await.expect("join key");
    assert_eq!(cluster.calls(), ["remove n33", "mint"]);
    assert!(load(&b).await.expect("records").is_empty());
}

#[tokio::test]
async fn a_former_holders_own_device_is_known_to_the_next() {
    let cluster = Cluster::new().await;
    let a = cluster.node("own-a", true);
    let b = cluster.node("own-b", true);
    joined(&a, &b);
    runs_own_node(&a, "nA");
    authorize(&a, KEY_A).await.expect("holder");
    // The device this node had before it was set up again.
    put(&a, "own-a", &owned("nOld"))
        .await
        .expect("stale record");
    authorize(&b, KEY_A).await.expect("designation moves");
    crate::sharing_network::pass(&a).await;
    assert!(!keyed(&a));
    assert_eq!(load(&b).await.expect("records")["own-a"], owned("nA"));

    // The holder keeps its own record current, and removing the device ends it.
    runs_own_node(&b, "nB");
    prune_departed(&b).await;
    assert_eq!(load(&b).await.expect("records")["own-b"], owned("nB"));
    remove_device(&b, "nB").await.expect("removed");
    assert!(!load(&b).await.expect("records").contains_key("own-b"));
}

#[tokio::test]
async fn device_records_move_once_and_only_after_the_store_holds_them() {
    let cluster = Cluster::new().await;
    let a = cluster.node("file-a", true);
    let b = cluster.node("file-b", true);
    authorize(&b, KEY_A).await.expect("holder");
    put(&b, "file-c", &owned("nNew"))
        .await
        .expect("newer record");
    let departed = Record {
        device: "nD".into(),
        absent_since_ms: Some(5),
    };
    let records: Records = [
        ("file-c".to_owned(), owned("nOld")),
        ("file-d".to_owned(), departed.clone()),
    ]
    .into();
    let file = legacy_file(&a, &records);
    let database =
        rusqlite::Connection::open(cluster.root.path().join("store.sqlite")).expect("database");
    database
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON settings
             WHEN NEW.key = 'sharing.network.device.file-d'
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .expect("inject a failing store");
    crate::sharing_network::pass(&a).await;
    assert!(file.exists(), "the store refused a record");
    assert_eq!(last_error(&a), Some(AUTHORITY));
    database
        .execute_batch("DROP TRIGGER refuse;")
        .expect("store recovers");

    let expected: Records = [
        ("file-c".to_owned(), owned("nNew")),
        ("file-d".to_owned(), departed),
    ]
    .into();
    for _ in 0..2 {
        // The second round is a crash between the store write and the delete.
        legacy_file(&a, &records);
        crate::sharing_network::pass(&a).await;
        assert!(!file.exists());
        assert_eq!(load(&b).await.expect("records"), expected);
    }
    assert_eq!(last_error(&a), None);
}

#[tokio::test]
async fn a_device_is_kept_only_once_its_owner_is_recorded() {
    let cluster = Cluster::new().await;
    let a = cluster.node("order-a", true);
    let c = cluster.node("order-c", true);
    joined(&c, &a);
    authorize(&a, KEY_A).await.expect("holder");
    list_member(&cluster, &a, "order-c", "33");
    rusqlite::Connection::open(cluster.root.path().join("store.sqlite"))
        .expect("database")
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON settings
             WHEN NEW.key LIKE 'sharing.network.device.%'
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .expect("inject a failing store");
    cluster.calls();
    assert_eq!(keep_device(&c, "n33").await, Err(AUTHORITY));
    assert_eq!(
        cluster.calls(),
        ["list"],
        "the member still has an expiry, so it asks again"
    );
}

#[tokio::test]
async fn an_unreadable_device_file_holds_up_neither_the_key_nor_the_cluster() {
    let cluster = Cluster::new().await;
    let a = cluster.node("corrupt-a", true);
    authorize(&a, KEY_A).await.expect("key");
    a.store
        .delete_settings(&["sharing.network.holder"])
        .await
        .expect("open designation");
    let file = legacy_file(&a, &Records::new());
    std::fs::write(&file, "{").expect("corrupt file");
    crate::sharing_network::pass(&a).await;
    assert!(crate::sharing_network::is_designated(&a)
        .await
        .expect("designation"));
    assert_eq!(last_error(&a), Some(STORAGE));
    assert!(file.exists());
}
