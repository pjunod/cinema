//! The replica content check on three running voters.
use super::*;
use plurx_core::cluster::migration::HIQLITE_DATABASE_FILENAME;
use plurx_core::cluster::replica_check::{
    latest_report, ReplicaCheckReport, ReplicaCheckState, ReplicaMember,
};

#[test]
fn a_row_altered_on_one_node_is_reported_by_node_and_table() {
    startup_observer::run_full_hiqlite_fixture(
        "a_row_altered_on_one_node_is_reported_by_node_and_table",
        || async {
            let _case = HIQLITE_CASE.lock().await;
            source_contract::with_cluster(|cluster| Box::pin(scenario(cluster))).await;
        },
    );
}

async fn scenario(cluster: &source_contract::SourceContractCluster) {
    let [(_, store), ..] = cluster.voter_stores().await;
    store
        .put_setting("replica_check_probe", "replicated")
        .await
        .expect("replicated row");
    for index in 0..3 {
        tokio::spawn(cluster.membership_manager(index).await.replica_check_loop());
    }

    let clean = check(cluster).await;
    assert_eq!(clean.compared_nodes.len(), 3);
    assert_eq!(clean.mismatches, []);
    assert_eq!(clean.undecided_tables, Vec::<String>::new());

    // Behind Raft's back, and with the same row count: neither the log
    // position nor a count can show this.
    let (altered, ..) = cluster.selected_member(1).await;
    let database = cluster
        ._root
        .path()
        .join("node-2")
        .join(HIQLITE_ACTIVE_DIRNAME)
        .join("state_machine/db")
        .join(HIQLITE_DATABASE_FILENAME);
    let direct = rusqlite::Connection::open(database).expect("node 2's own database");
    direct
        .busy_timeout(Duration::from_secs(10))
        .expect("wait for the writer");
    let changed = direct
        .execute(
            "UPDATE settings SET value = 'altered' WHERE key = 'replica_check_probe'",
            [],
        )
        .expect("alter one row on one node");
    assert_eq!(changed, 1);
    drop(direct);

    let found = check(cluster).await;
    assert!(found.check_id > clean.check_id);
    assert_eq!(found.undecided_tables, Vec::<String>::new());
    let [mismatch] = found.mismatches.as_slice() else {
        panic!("one node differs: {:?}", found.mismatches);
    };
    assert_eq!(mismatch.node_id, altered);
    let [table] = mismatch.tables.as_slice() else {
        panic!("one table differs: {:?}", mismatch.tables);
    };
    assert_eq!(table.table, "settings");
    assert_eq!(table.rows, table.expected_rows);
}

/// Start a check and wait until every node has answered it.
async fn check(cluster: &source_contract::SourceContractCluster) -> ReplicaCheckReport {
    let manager = cluster.membership_manager(0).await;
    let before = manager
        .last_read_replica_checks()
        .iter()
        .map(|check| check.id)
        .max()
        .unwrap_or(0);
    manager.start_replica_check(0).await.expect("start a check");
    let nodes = cluster.voter_stores().await.map(|(node_id, _)| node_id);
    let members = nodes.each_ref().map(|node_id| ReplicaMember {
        node_id,
        is_voter: true,
        reachable: true,
    });
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            manager
                .refresh_replica_checks()
                .await
                .expect("read the checks");
            let now = i64::try_from(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock")
                    .as_millis(),
            )
            .expect("clock");
            if let Some(report) = latest_report(&manager.last_read_replica_checks(), &members, now)
            {
                if report.check_id > before && report.state == ReplicaCheckState::Complete {
                    return report;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("every node answers the check")
}
