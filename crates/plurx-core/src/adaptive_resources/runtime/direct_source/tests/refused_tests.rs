//! Direct sources whose prepare the real journal refused or left uncertain.
use super::*;
use crate::resource_custody::{CommitCertainty, CommitFault};

struct Payload {
    _owner: Arc<DirectSourceOwner>,
}

/// A source as the daemon holds it: a charged payload under an application
/// reference, and an original worker that retires it when told to.
struct Play {
    owner: Arc<DirectSourceOwner>,
    payload: DirectSourceApplication<Payload>,
    worker: DirectSourceApplicationWorker,
    ended: oneshot::Sender<()>,
}

fn play(runtime: &Arc<NodeResourceRuntime>, path: &std::path::Path, id: i64) -> Play {
    let mut request = local_request(path.to_owned(), id, 1);
    request.application_owner_bytes = 4096;
    if let Metric::Known(resources) = &mut request.demand.resources {
        resources.peak_memory_bytes += request.application_owner_bytes;
    }
    let (owner, lease) = runtime
        .prepare_direct_source(request, deadline())
        .expect("the ledger admits the source");
    let owner = Arc::new(owner);
    let payload = lease
        .wrap(Payload {
            _owner: Arc::clone(&owner),
        })
        .unwrap();
    drop(lease);
    let (ended, receive) = oneshot::channel();
    let original = Arc::clone(&owner);
    let worker = owner
        .spawn_application_worker(async move {
            let _ = receive.await;
            original
                .prepare_retirement(Instant::now() + Duration::from_secs(5))
                .await
        })
        .unwrap();
    Play {
        owner,
        payload,
        worker,
        ended,
    }
}

impl Play {
    /// End the play and join its original worker, as the manager does.
    async fn retire(self) -> DirectSourceRetirementTicket {
        let _ = self.ended.send(());
        let ticket = tokio::time::timeout(Duration::from_secs(20), self.worker)
            .await
            .expect("the retirement ends")
            .expect("the original worker hands over its ticket");
        drop(self.owner);
        drop(self.payload);
        ticket
    }
}

/// Hold the journal's write lock from outside, as a slow or failing disk
/// would: every transaction the worker starts now fails before COMMIT.
fn blocked_journal(root: &std::path::Path) -> rusqlite::Connection {
    let blocker =
        rusqlite::Connection::open(root.join("resource-custody/obligations.sqlite3")).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    blocker
}

async fn assert_refused(play: &Play) {
    let error = play
        .owner
        .open(deadline())
        .await
        .expect_err("the journal cannot be written");
    assert!(
        matches!(&error.0, OperationError::Custody(error)
            if error.certainty == CommitCertainty::RolledBack),
        "a failure before COMMIT is a definite refusal: {error}"
    );
}

fn assert_nothing_held(runtime: &NodeResourceRuntime) {
    assert_eq!(
        runtime.accounting().unwrap().used,
        ResourceVector::default()
    );
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        0
    );
    assert!(runtime.direct_read_domain.lock().unwrap().is_none());
}

#[tokio::test]
async fn copy_repair_cannot_queue_ahead_of_a_direct_open() {
    let root = crate::test_tempdir().unwrap();
    let path = root.path().join("source");
    std::fs::write(&path, b"original source").unwrap();
    let runtime = actual_runtime(root.path());
    let first = play(&runtime, &path, 1);
    let next = play(&runtime, &path, 2);

    // Simulate the journal holding the first domain + source and a later
    // source-only preparation. A queued Tokio waiter can take the permit
    // before the opening task registers its file with try_lock.
    let domain = first.owner.preparation.hold_preparation_for_test().await;
    let range = next.owner.preparation.hold_preparation_for_test().await;
    tokio::select! {
        biased;
        result = runtime.maintain_failed_copy_admissions(deadline()) => {
            assert_eq!(result.unwrap(), 0);
        }
        () = tokio::task::yield_now() => panic!("copy repair waited on a direct source"),
    }
    drop(range);
    drop(domain);
    first.owner.open(deadline()).await.expect("first range");
    next.owner.open(deadline()).await.expect("shared domain");
    for source in [first, next] {
        let mut ticket = source.retire().await;
        ticket.finish_retirement(deadline()).await.unwrap();
    }
    assert_nothing_held(&runtime);
}

/// The journal refused the prepare, so there is no obligation to settle and
/// no source was opened. The retirement used to ask for that prepare again
/// forever, which kept the play's owner slot and charge until restart.
#[tokio::test]
async fn a_source_whose_prepare_was_refused_retires_and_refunds_once() {
    let root = crate::test_tempdir().unwrap();
    let path = root.path().join("source");
    std::fs::write(&path, b"original source").unwrap();
    let runtime = actual_runtime(root.path());

    let blocker = blocked_journal(root.path());
    let refused = play(&runtime, &path, 41);
    let charged = runtime.accounting().unwrap().used;
    assert_refused(&refused).await;
    assert_eq!(
        runtime.accounting().unwrap().used,
        charged,
        "the daemon still holds what the charge pays for"
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);

    let mut ticket = refused.retire().await;
    ticket.finish_retirement(deadline()).await.unwrap();
    assert_nothing_held(&runtime);
    ticket
        .finish_retirement(deadline())
        .await
        .expect("a finished retirement stays finished");
    assert_nothing_held(&runtime);

    let next = play(&runtime, &path, 42);
    next.owner
        .open(deadline())
        .await
        .expect("the next play opens");
    let mut ticket = next.retire().await;
    ticket.finish_retirement(deadline()).await.unwrap();
    assert_nothing_held(&runtime);
}

/// The first source's prepare also carries the shared read domain. Once it is
/// refused, no source can join that domain: a new one waits for it to leave
/// instead of being refused behind it and keeping it alive.
#[tokio::test]
async fn a_refused_read_domain_takes_no_new_source_and_leaves_with_its_last() {
    let root = crate::test_tempdir().unwrap();
    let path = root.path().join("source");
    std::fs::write(&path, b"original source").unwrap();
    let runtime = actual_runtime(root.path());

    let blocker = blocked_journal(root.path());
    let first = play(&runtime, &path, 43);
    assert_refused(&first).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    let second = play(&runtime, &path, 44);
    let error = second
        .owner
        .open(deadline())
        .await
        .expect_err("its read domain was never stored");
    assert!(
        matches!(&error.0, OperationError::Custody(error)
            if error.certainty == CommitCertainty::RolledBack),
        "{error}"
    );

    let mut first = first.retire().await;
    first.finish_retirement(deadline()).await.unwrap();
    let error = runtime
        .prepare_direct_source(local_request(path.clone(), 45, 1), deadline())
        .err()
        .expect("the refused domain takes no new source");
    assert!(error.read_domain_closing(), "{error}");
    assert!(runtime.accounting().unwrap().used.peak_memory_bytes > 0);

    let mut second = second.retire().await;
    second.finish_retirement(deadline()).await.unwrap();
    assert_nothing_held(&runtime);
    runtime
        .direct_read_domain_open(deadline())
        .await
        .expect("the refused domain has gone");
    let next = play(&runtime, &path, 45);
    next.owner.open(deadline()).await.unwrap();
    let mut ticket = next.retire().await;
    ticket.finish_retirement(deadline()).await.unwrap();
    assert_nothing_held(&runtime);
}

/// A refused source in a healthy domain takes only itself away.
#[tokio::test]
async fn a_refused_source_leaves_the_other_sources_of_its_domain_open() {
    let root = crate::test_tempdir().unwrap();
    let path = root.path().join("source");
    std::fs::write(&path, b"original source").unwrap();
    let runtime = actual_runtime(root.path());
    let serving = play(&runtime, &path, 46);
    serving.owner.open(deadline()).await.unwrap();
    let charged = runtime.accounting().unwrap().used;

    let blocker = blocked_journal(root.path());
    let refused = play(&runtime, &path, 47);
    assert_refused(&refused).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    let mut ticket = refused.retire().await;
    ticket.finish_retirement(deadline()).await.unwrap();
    assert_eq!(runtime.accounting().unwrap().used, charged);

    let joined = play(&runtime, &path, 48);
    joined
        .owner
        .open(deadline())
        .await
        .expect("the serving domain still takes sources");
    for play in [serving, joined] {
        let mut ticket = play.retire().await;
        ticket.finish_retirement(deadline()).await.unwrap();
    }
    assert_nothing_held(&runtime);
}

/// The journal stored the prepare, but the open came too late, for an older
/// capacity epoch or during a drain. The source may not open, yet it must
/// still be able to end.
async fn a_stored_but_inadmissible_source_retires(
    open_by: Instant,
    id: i64,
    before_open: impl FnOnce(&NodeResourceRuntime),
) {
    let root = crate::test_tempdir().unwrap();
    let path = root.path().join("source");
    std::fs::write(&path, b"original source").unwrap();
    let runtime = actual_runtime(root.path());
    let late = play(&runtime, &path, id);
    let charged = runtime.accounting().unwrap().used;
    before_open(&runtime);
    assert!(late.owner.open(open_by).await.is_err());
    assert_eq!(
        runtime.accounting().unwrap().used,
        charged,
        "the daemon still holds what the charge pays for"
    );
    let mut ticket = late.retire().await;
    ticket.finish_retirement(deadline()).await.unwrap();
    assert_nothing_held(&runtime);
}

#[tokio::test]
async fn a_source_whose_open_deadline_passed_while_its_prepare_committed_retires() {
    a_stored_but_inadmissible_source_retires(Instant::now(), 50, |_| {}).await;
}

#[tokio::test]
async fn a_source_prepared_under_an_older_capacity_epoch_retires() {
    a_stored_but_inadmissible_source_retires(deadline(), 51, move_capacity_epoch).await;
}

#[tokio::test]
async fn a_source_that_did_not_open_before_a_drain_retires() {
    a_stored_but_inadmissible_source_retires(deadline(), 54, |runtime| {
        runtime.begin_drain().unwrap();
    })
    .await;
}

fn move_capacity_epoch(runtime: &NodeResourceRuntime) {
    let used = runtime.accounting().unwrap().used;
    runtime.update_capacity(2, Metric::Known(used)).unwrap();
}

/// The first source's prepare carries the read domain the others read through,
/// so its refused open must not cancel that domain or return its charge.
#[tokio::test]
async fn an_inadmissible_first_source_leaves_the_shared_read_domain_to_the_others() {
    let root = crate::test_tempdir().unwrap();
    let path = root.path().join("source");
    std::fs::write(&path, b"original source").unwrap();
    let runtime = actual_runtime(root.path());
    let late = play(&runtime, &path, 52);
    let serving = play(&runtime, &path, 53);
    serving.owner.open(deadline()).await.unwrap();
    let domain_cpu = runtime.accounting().unwrap().used.cpu_ns_per_second;
    assert!(domain_cpu > 0);

    move_capacity_epoch(&runtime);
    assert!(late.owner.open(deadline()).await.is_err());
    assert_eq!(
        runtime.accounting().unwrap().used.cpu_ns_per_second,
        domain_cpu
    );
    let mut ticket = late.retire().await;
    ticket.finish_retirement(deadline()).await.unwrap();
    assert_eq!(
        runtime.accounting().unwrap().used.cpu_ns_per_second,
        domain_cpu,
        "the serving source still reads through the charged domain"
    );
    let mut ticket = serving.retire().await;
    ticket.finish_retirement(deadline()).await.unwrap();
    assert_nothing_held(&runtime);
}

/// An unknown COMMIT is no refusal, whichever way it went: the source keeps
/// its charge until the maintenance pass learns the outcome, and then settles.
async fn uncertain_prepare_stays_held_until_resolved(fault: CommitFault) {
    let root = crate::test_tempdir().unwrap();
    let path = root.path().join("source");
    std::fs::write(&path, b"original source").unwrap();
    let runtime = actual_runtime(root.path());
    runtime.journal.fail_next_commit_for_test(fault);
    let (owner, lease) = runtime
        .prepare_direct_source(local_request(path, 49, 1), deadline())
        .unwrap();
    drop(lease);
    let charged = runtime.accounting().unwrap().used;
    for _ in 0..2 {
        let error = owner
            .prepare_retirement(deadline())
            .await
            .err()
            .expect("the outcome is unknown");
        assert!(
            matches!(&error.0, OperationError::Custody(error)
                if error.certainty == CommitCertainty::Unknown),
            "{error}"
        );
        assert_eq!(runtime.accounting().unwrap().used, charged);
    }

    runtime.maintain_planning_cleanup(deadline()).await;
    assert_eq!(runtime.accounting().unwrap().used, charged);
    let mut ticket = owner
        .prepare_retirement(deadline())
        .await
        .expect("the resolved prepare retires as a stored one");
    drop(owner);
    ticket.finish_retirement(deadline()).await.unwrap();
    assert_nothing_held(&runtime);
}

#[tokio::test]
async fn a_source_whose_acknowledgement_was_lost_stays_held_until_resolved() {
    uncertain_prepare_stays_held_until_resolved(CommitFault::LostAcknowledgement).await;
}

#[tokio::test]
async fn a_source_whose_commit_stored_nothing_stays_held_until_resolved() {
    uncertain_prepare_stays_held_until_resolved(CommitFault::NothingStored).await;
}
