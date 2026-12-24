//! Daemon startup when a real reconcile phase returns an error.
use super::super::tests::UnreconcilableCustody;
use super::*;

/// Register an adoption for the former job in the state each error needs. The
/// native import that normally creates it requires a delegated cgroup.
fn adoption(runtime: &NodeResourceRuntime, former_owner: Uuid, acknowledged: bool) {
    let obligation_id = runtime.recovery().obligations[0].obligation_id;
    runtime.recovered_adoptions.lock().unwrap().insert(
        obligation_id,
        Arc::new(tokio::sync::Mutex::new(RecoveryAdoption {
            operation_id: Uuid::new_v4(),
            obligation_id,
            previous_owner_id: former_owner,
            proof: None,
            exit: None,
            pending: None,
            result: None,
            acknowledged,
            handle: None,
            preparation: None,
        })),
    );
}

#[tokio::test]
async fn a_failed_job_reconciliation_keeps_its_custody_and_startup_serves() {
    let fixture = UnreconcilableCustody::prepare().await;
    let runtime = fixture.reopen_as_daemon();
    // Acknowledged without a journal handle: this one job cannot be prepared.
    adoption(&runtime, fixture.former_owner, true);
    assert!(matches!(
        runtime.reconcile_startup_recovery().await,
        Err(RuntimeOpenError::Accounting(AdmissionRefusal::Unavailable))
    ));
    runtime
        .finish_daemon_startup()
        .await
        .expect("a retained job failure never stops the daemon");
    fixture.assert_still_held(&runtime);
}

#[tokio::test]
async fn an_untrusted_journal_error_still_fails_startup() {
    use crate::resource_custody::ErrorKind;

    let fixture = UnreconcilableCustody::prepare().await;
    let runtime = fixture.reopen_as_daemon();
    // The journal does not own this operation, so its retry reports the
    // custody owner itself as unavailable rather than one job's conflict.
    adoption(&runtime, fixture.former_owner, false);
    assert!(matches!(
        runtime.finish_daemon_startup().await,
        Err(RuntimeOpenError::Custody(error)) if error.kind == ErrorKind::WorkerStopped
    ));
    fixture.assert_still_held(&runtime);
}
