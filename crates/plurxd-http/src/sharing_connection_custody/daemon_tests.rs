// Daemon-owned regression for the accepted sharing writer registry.

use std::time::Duration;

use uuid::Uuid;

use super::{AcceptedDriverRegistry, SharingConnectionCancellation};

#[tokio::test]
async fn sharing_ingress_principal_registration_order_survives_keepalive_and_unknown_answer() {
    let registry = AcceptedDriverRegistry::default();
    let old_connection = SharingConnectionCancellation::new();
    let new_connection = SharingConnectionCancellation::new();
    let old = registry
        .capture(&old_connection, "owner")
        .expect("custody fixture operation");
    let newer = registry
        .capture(&new_connection, "owner")
        .expect("custody fixture operation");
    let principal = Uuid::new_v4();
    let hash = "a".repeat(64);
    let mut permit = registry
        .registration_guard()
        .await
        .expect("custody fixture operation");
    let first = newer
        .prepare_obligation(&mut permit, "source", principal, &hash)
        .expect("custody fixture operation");
    permit.complete();
    let mut permit = registry
        .registration_guard()
        .await
        .expect("custody fixture operation");
    let late_keepalive = old
        .prepare_obligation(&mut permit, "source", principal, &hash)
        .expect("custody fixture operation");
    assert!(late_keepalive.registration_sequence() > first.registration_sequence());
    let mut unrelated = tokio::time::timeout(Duration::from_secs(1), registry.registration_guard())
        .await
        .expect("in-flight principal does not hold the shared gate")
        .expect("unrelated gate");
    newer
        .prepare_obligation(&mut unrelated, "source", Uuid::new_v4(), &hash)
        .expect("unrelated principal progresses while original exchange is in-flight");
    unrelated.complete();
    // Losing the caller retains the exact unknown registration, but not a
    // locked mutex or a node-wide admission blockade.
    drop(permit);
    let another_connection = SharingConnectionCancellation::new();
    let another = registry
        .capture(&another_connection, "owner")
        .expect("custody fixture operation");
    let mut permit = registry
        .registration_guard()
        .await
        .expect("custody fixture operation");
    assert!(another
        .prepare_obligation(&mut permit, "source", principal, &hash)
        .is_err());
    let other_principal = Uuid::new_v4();
    another
        .prepare_obligation(&mut permit, "source", other_principal, &hash)
        .expect("custody fixture operation");
    permit.complete();
    let mut permit = registry
        .reconcile_guard(&late_keepalive)
        .await
        .expect("custody fixture operation");
    let replay = old
        .prepare_obligation(&mut permit, "source", principal, &hash)
        .expect("custody fixture operation");
    assert_eq!(
        replay.registration_sequence(),
        late_keepalive.registration_sequence()
    );
    permit.complete();
    let mut permit = registry
        .registration_guard()
        .await
        .expect("custody fixture operation");
    let next = another
        .prepare_obligation(&mut permit, "source", principal, &hash)
        .expect("custody fixture operation");
    assert!(next.registration_sequence() > replay.registration_sequence());
    permit.complete();
}
