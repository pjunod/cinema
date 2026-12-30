//! Authentic original-copy native cases. Authored/compiled only: execution is
//! held for complete-candidate review. Fixture diagnostics are never receipts.
use super::*;
use crate::adaptive_resources::physical_graph::copy_vod::{
    CopyFixtureFault, CopyStartDisposition, CopyTaskHoldReason, CopyTaskTerminal,
};
use crate::adaptive_resources::runtime::copy_vod::{CopyPipeCommand, CopyVodOwner, CopyVodRequest};
use crate::adaptive_resources::AdmissionRefusal;
use crate::process::observation::Metric;
use std::future::Future;
use std::path::Path;
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(60)
}
async fn bounded<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout_at(deadline().into(), future)
        .await
        .expect(
            "FAILURE watchdog: original copy native operation did not finish; no closure inferred",
        )
}
async fn original(root: &Path) -> (Arc<NodeResourceRuntime>, CopyVodOwner, OwnedPreparation) {
    let (runtime, request) = NodeResourceRuntime::fixture_actual_copy_request(root, false).await;
    let owner = bounded(runtime.prepare_copy_vod(request, deadline()))
        .await
        .expect("actual admitted original copy");
    let preparation = NodeResourceRuntime::fixture_copy_original_preparation(&owner);
    (runtime, owner, preparation)
}
// Positive native publication needs room for the actual source's mdat and
// several FFmpeg fragments before the presentation cut. The shared negative
// fixture deliberately keeps 64KiB units/two pending slots; retain those controls.
// Change only this request before actual admission under the SAME 256MiB R.
pub(super) async fn positive_publication_request(
    root: &Path,
) -> (Arc<NodeResourceRuntime>, CopyVodRequest) {
    let (runtime, mut request) =
        NodeResourceRuntime::fixture_actual_copy_request(root, false).await;
    request.parser_limits.max_bytes = 4 * 1024 * 1024;
    request.reader_bounds.unit_bytes = 4 * 1024 * 1024;
    request.reader_bounds.buffer_bytes = 4 * 1024 * 1024;
    // Production selected copy already reserves eight pending fragment slots.
    // Two slots reject this real stream before it can reach the target cut.
    request.max_pending_fragments = 8;
    request.output.one_io_payload_bytes = 4 * 1024 * 1024;
    request.output.one_file_logical_bytes = 4 * 1024 * 1024;
    request.output.resident_file_objects = request.max_segments + 3;
    request.output.resident_logical_bytes = 48 * 1024 * 1024;
    request.output.resident_memory_bytes = 8 * 1024 * 1024;
    assert!(request.reader_bounds.validate().is_ok());
    assert!(request.output.resident_logical_bytes < request.output.reserved_storage_bytes);
    (runtime, request)
}

async fn cancel_at(
    runtime: &NodeResourceRuntime,
    owner: &mut CopyVodOwner,
    stage: CopyStartFixtureStage,
) {
    let gate = runtime.fixture_pause_copy_start(stage);
    let mut start = Box::pin(owner.start(deadline()));
    tokio::select! {
        result = &mut start => panic!("original start returned before {stage:?}: {result:?}"),
        () = gate.reached() => {},
        () = tokio::time::sleep(Duration::from_secs(20)) => panic!("FAILURE stage watchdog; no no-entry inference"),
    }
    drop(start); // cancel ONLY borrowed waiter; original R, task and child remain
    drop(gate);
}
async fn seal_registered(
    preparation: &OwnedPreparation,
) -> (SealedPhysicalGraph, GraphCopyTask, GraphRoot) {
    let mut bundle = preparation.state.lock().await;
    let role = &mut bundle.roles[0];
    let copy = role.copy_vod.as_ref().expect("original copy carrier");
    let task = copy.task.expect("original registered parser");
    let root = *role
        .roots
        .get(&copy.root_member)
        .expect("original child selector");
    if let Some(graph) = role.graph.take() {
        role.sealed = Some(graph.seal());
    }
    (
        role.sealed
            .as_ref()
            .expect("same sealed custody")
            .select_same(),
        task,
        root,
    )
}
async fn kill_and_wait(graph: &SealedPhysicalGraph, root: GraphRoot) {
    // Even an unsuccessful signal is no proof. Only this original wait is
    // used before a native closure constructor can inspect its own inventory.
    let _ = bounded(graph.start_kill_root(root)).await;
    bounded(graph.wait_root(root))
        .await
        .expect("SAME original child wait");
}
async fn finish_positive(mut owner: CopyVodOwner, runtime: Arc<NodeResourceRuntime>) {
    let mut ticket = bounded(owner.prepare_retirement(true, deadline()))
        .await
        .expect("original driver accepts exact native closure");
    drop(owner);
    bounded(ticket.finish_retirement(deadline()))
        .await
        .expect("original application destruction and one typed settlement");
    assert_eq!(
        runtime.accounting().expect("same ledger").used,
        ResourceVector::default()
    );
}
/// The live journal record of the sole unsettled unknown-peak copy
/// obligation: its stored full R. Demotion is ledger-only, so this record
/// keeps full R and its unknown-peak claim until settlement.
pub(super) fn durable_copy_r(root: &Path) -> ResourceVector {
    let journal = rusqlite::Connection::open_with_flags(
        root.join("resource-custody/obligations.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("read only the committed fixture journal");
    let mut statement = journal
        .prepare(
            "SELECT resources FROM obligations \
             WHERE phase<>'settled' AND memory_claim='unknown_producer'",
        )
        .expect("copy obligation query");
    let rows = statement
        .query_map([], |row| row.get::<_, Vec<u8>>(0))
        .expect("copy obligation rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("copy obligation bytes");
    let [bytes] = rows.as_slice() else {
        panic!(
            "expected one unsettled unknown-peak copy record, got {}",
            rows.len()
        );
    };
    let mut parts = [0u64; 7];
    assert_eq!(bytes.len(), 56, "stored ResourceVector width");
    for (part, chunk) in parts.iter_mut().zip(bytes.chunks_exact(8)) {
        *part = u64::from_le_bytes(chunk.try_into().expect("eight bytes"));
    }
    let [cpu_ns_per_second, peak_memory_bytes, handles, processes, hardware_slots, tuner_slots, scratch_bytes] =
        parts;
    ResourceVector {
        cpu_ns_per_second,
        peak_memory_bytes,
        handles,
        processes,
        hardware_slots,
        tuner_slots,
        scratch_bytes,
    }
}
/// Ledger use after a joined entered copy demotes: everything else the
/// ledger held, plus the copy's extinct-copy charge (the restart path's
/// projection of its unchanged durable R).
pub(super) fn extinct_copy_used(used: ResourceVector, durable: ResourceVector) -> ResourceVector {
    let charge = crate::resource_custody::extinct_rolling_copy_capacity(durable)
        .expect("one-root rolling copy R has an extinct-copy charge");
    used.checked_sub(durable)
        .and_then(|rest| rest.checked_add(charge))
        .expect("the copy's durable R is inside ledger use")
}

#[tokio::test]
async fn unsent_latch_is_dropped_under_seal_and_same_task_joins_never_entered() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation) = original(root.path()).await;
    cancel_at(&runtime, &mut owner, CopyStartFixtureStage::TaskObserved).await;
    let charge = runtime.accounting().expect("full original R").used;
    let (graph, task, child) = seal_registered(&preparation).await;
    kill_and_wait(&graph, child).await;
    assert_eq!(
        bounded(graph.join_copy_vod(task))
            .await
            .expect("natural original join"),
        CopyTaskTerminal::NeverEntered
    );
    assert_eq!(
        graph.fixture_copy_disposition(task).await,
        Some(CopyStartDisposition::DroppedUnsent)
    );
    assert_eq!(
        bounded(graph.join_copy_vod(task))
            .await
            .expect("same join replay"),
        CopyTaskTerminal::NeverEntered
    );
    assert_eq!(
        graph.fixture_copy_disposition(task).await,
        Some(CopyStartDisposition::DroppedUnsent)
    );
    assert_eq!(graph.fixture_copy_pipe_close_calls(task).await, [1, 1]);
    assert_eq!(
        runtime.accounting().expect("join is not refund").used,
        charge
    );
    drop(graph);
    drop(preparation); // final settlement requires destruction of SAME selector aliases
    finish_positive(owner, runtime).await;
}

#[tokio::test]
async fn taken_unsent_latch_cancelled_join_resumes_same_disposition_and_handle() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation) = original(root.path()).await;
    cancel_at(&runtime, &mut owner, CopyStartFixtureStage::TaskObserved).await;
    let charge = runtime.accounting().expect("original R").used;
    let sender = {
        let bundle = preparation.state.lock().await;
        let role = &bundle.roles[0];
        role.graph
            .as_ref()
            .expect("original unsealed graph")
            .take_copy_start(
                role.copy_vod
                    .as_ref()
                    .expect("copy")
                    .task
                    .expect("same parser"),
            )
            .await
            .expect("take SAME original sender without sending")
    };
    let (graph, task, child) = seal_registered(&preparation).await;
    // Deliberately pending original receiver, never an aborted parser task.
    assert!(
        tokio::time::timeout(Duration::from_millis(10), graph.join_copy_vod(task))
            .await
            .is_err()
    );
    assert_eq!(
        graph.fixture_copy_disposition(task).await,
        Some(CopyStartDisposition::TakenBeforeSeal)
    );
    assert!(!graph.fixture_copy_task_finished(task).await);
    assert_eq!(
        runtime.accounting().expect("cancelled join held").used,
        charge
    );
    drop(sender);
    kill_and_wait(&graph, child).await;
    assert_eq!(
        bounded(graph.join_copy_vod(task))
            .await
            .expect("same task resumed"),
        CopyTaskTerminal::NeverEntered
    );
    assert_eq!(
        graph.fixture_copy_disposition(task).await,
        Some(CopyStartDisposition::TakenBeforeSeal)
    );
    drop(graph);
    drop(preparation); // final settlement requires destruction of SAME selector aliases
    finish_positive(owner, runtime).await;
}

#[tokio::test]
async fn root_only_closure_consumes_actual_unclaimed_pipes_without_inventing_task() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation) = original(root.path()).await;
    cancel_at(&runtime, &mut owner, CopyStartFixtureStage::RootRegistered).await;
    let output_member = *preparation.state.lock().await.roles[0]
        .bootstrap
        .keys()
        .next()
        .expect("original acquired output prefix");
    runtime
        .reconcile_copy_acquisition_for_cleanup(&preparation, 0, output_member, deadline())
        .await
        .expect("same original source/root observations before native close");
    let charge = runtime.accounting().expect("original R").used;
    let (graph, child, root_member, task_member, acquisition, mut image) = {
        let mut bundle = preparation.state.lock().await;
        let role = &mut bundle.roles[0];
        let copy = role.copy_vod.as_mut().expect("same copy");
        assert!(copy.task.is_none());
        let child = *role
            .roots
            .get(&copy.root_member)
            .expect("retained original root");
        let ids = (copy.root_member, copy.task_member, copy.acquisition_id);
        let image = copy.fixed_image.take();
        role.sealed = Some(role.graph.take().expect("original graph").seal());
        (
            role.sealed.as_ref().expect("sealed").select_same(),
            child,
            ids.0,
            ids.1,
            ids.2,
            image,
        )
    };
    kill_and_wait(&graph, child).await;
    {
        let mut bundle = preparation.state.lock().await;
        let role = &mut bundle.roles[0];
        for bootstrap in role.bootstrap.values_mut() {
            bootstrap
                .join_registered_native()
                .await
                .expect("same original prefix jobs");
        }
        for source in role.sources.values_mut() {
            source
                .join_registered()
                .await
                .expect("same original source jobs");
            source
                .close_parent()
                .await
                .expect("same original source parent before proof");
        }
    }
    let closure = graph
        .try_copy_root_only_closure(child, root_member, task_member, acquisition, &mut image)
        .await
        .expect("actual waited root and both checked unclaimed-pipe closes");
    assert!(closure.matches(&graph));
    assert_eq!(closure.root(), child);
    assert_eq!(closure.root_member(), root_member);
    assert_eq!(closure.task_member(), task_member);
    assert_eq!(closure.acquisition_id(), acquisition);
    assert!(!closure.close_operation_id().is_nil());
    assert!(image.is_none());
    let snapshot = graph.snapshot().await;
    assert_eq!((snapshot.roots, snapshot.writers), (0, 0));
    assert_eq!(
        runtime
            .accounting()
            .expect("native witness not refund")
            .used,
        charge
    );
    {
        let mut bundle = preparation.state.lock().await;
        bundle.roles[0]
            .copy_vod
            .as_mut()
            .expect("same original carrier")
            .root_only_closure = Some(closure);
    }
    drop(graph);
    drop(preparation); // final settlement requires destruction of SAME selector aliases
    finish_positive(owner, runtime).await;
}

#[tokio::test]
async fn poisoned_original_terminal_never_becomes_never_entered_or_refund() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation) = original(root.path()).await;
    cancel_at(&runtime, &mut owner, CopyStartFixtureStage::TaskObserved).await;
    let charge = runtime.accounting().expect("original R").used;
    let (graph, task, child) = seal_registered(&preparation).await;
    graph
        .fixture_copy_fault(task, CopyFixtureFault::PoisonTerminal)
        .await;
    kill_and_wait(&graph, child).await;
    assert!(bounded(graph.join_copy_vod(task)).await.is_err());
    assert_eq!(
        graph.copy_task_hold_reason(task).await,
        Some(CopyTaskHoldReason::TerminalPoisoned)
    );
    assert!(graph.try_copy_process_closure(task).await.is_err());
    assert_eq!(
        runtime.accounting().expect("poison holds full R").used,
        charge
    );
    assert_eq!(graph.snapshot().await.roots, 1);
}

#[tokio::test]
async fn lost_terminal_after_actual_join_is_sticky_not_default_false_summary() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation) = original(root.path()).await;
    cancel_at(&runtime, &mut owner, CopyStartFixtureStage::TaskObserved).await;
    let charge = runtime.accounting().expect("original R").used;
    let (graph, task, child) = seal_registered(&preparation).await;
    kill_and_wait(&graph, child).await;
    assert_eq!(
        bounded(graph.join_copy_vod(task))
            .await
            .expect("actual original task joined"),
        CopyTaskTerminal::NeverEntered
    );
    graph
        .fixture_copy_fault(task, CopyFixtureFault::LoseJoinedTerminal)
        .await;
    assert!(graph.join_copy_vod(task).await.is_err());
    assert_eq!(
        graph.copy_task_hold_reason(task).await,
        Some(CopyTaskHoldReason::TerminalMissing)
    );
    assert!(graph.try_copy_process_closure(task).await.is_err());
    assert_eq!(
        runtime.accounting().expect("lost summary holds").used,
        charge
    );
}

#[tokio::test]
async fn original_pipe_close_result_loss_never_recloses_numeric_descriptor() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation) = original(root.path()).await;
    cancel_at(&runtime, &mut owner, CopyStartFixtureStage::TaskObserved).await;
    let charge = runtime.accounting().expect("original R").used;
    let (graph, task, child) = seal_registered(&preparation).await;
    graph
        .fixture_copy_fault(task, CopyFixtureFault::LosePipeCloseResult)
        .await;
    kill_and_wait(&graph, child).await;
    assert!(bounded(graph.join_copy_vod(task)).await.is_err());
    assert_eq!(
        graph.copy_task_hold_reason(task).await,
        Some(CopyTaskHoldReason::PipeCloseFailed)
    );
    assert_eq!(graph.fixture_copy_pipe_close_calls(task).await, [1, 0]);
    assert!(graph.join_copy_vod(task).await.is_err());
    assert!(graph.try_copy_process_closure(task).await.is_err());
    assert_eq!(graph.fixture_copy_pipe_close_calls(task).await, [1, 0]);
    assert_eq!(
        runtime
            .accounting()
            .expect("actual result uncertainty holds")
            .used,
        charge
    );
}

#[tokio::test]
async fn registered_writer_cannot_be_reclassified_as_root_only_when_selector_lost() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation) = original(root.path()).await;
    cancel_at(&runtime, &mut owner, CopyStartFixtureStage::TaskObserved).await;
    let charge = runtime.accounting().expect("original R").used;
    let (graph, task, child) = seal_registered(&preparation).await;
    kill_and_wait(&graph, child).await;
    assert_eq!(
        bounded(graph.join_copy_vod(task))
            .await
            .expect("original task"),
        CopyTaskTerminal::NeverEntered
    );
    let (root_member, task_member, acquisition) = {
        let bundle = preparation.state.lock().await;
        let copy = bundle.roles[0].copy_vod.as_ref().expect("same copy");
        (copy.root_member, copy.task_member, copy.acquisition_id)
    };
    // Image is owned by the ACTUAL registered record. None is not absence.
    assert!(graph
        .try_copy_root_only_closure(child, root_member, task_member, acquisition, &mut None)
        .await
        .is_err());
    assert_eq!(
        graph.copy_hold_reason().await,
        Some(CopyTaskHoldReason::StartDispositionMismatch)
    );
    assert_eq!(
        runtime.accounting().expect("task selector loss held").used,
        charge
    );
}

#[tokio::test]
async fn actual_publication_sink_panic_loses_task_result_and_holds_original_r() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, request) = positive_publication_request(root.path()).await;
    let mut owner = bounded(runtime.prepare_copy_vod(request, deadline()))
        .await
        .expect("actual positive parser profile under original R");
    let preparation = NodeResourceRuntime::fixture_copy_original_preparation(&owner);
    {
        let mut bundle = preparation.state.lock().await;
        bundle.roles[0]
            .copy_vod
            .as_mut()
            .expect("original copy")
            .work
            .as_mut()
            .expect("same original prepared parser/sink")
            .sink
            .fixture_panic_next_publication();
    }
    bounded(owner.start(deadline()))
        .await
        .expect("real copy entry");
    let charge = runtime.accounting().expect("original R").used;
    let (graph, task, child) = seal_registered(&preparation).await;
    bounded(async {
        while !graph.fixture_copy_task_finished(task).await {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let joined = bounded(graph.join_copy_vod(task)).await;
    assert!(
        joined.is_err(),
        "original sink panic was not reached; actual terminal={joined:?}"
    );
    assert_eq!(
        graph.copy_task_hold_reason(task).await,
        Some(CopyTaskHoldReason::TaskAbandoned)
    );
    kill_and_wait(&graph, child).await;
    assert!(graph.try_copy_process_closure(task).await.is_err());
    assert_eq!(
        runtime.accounting().expect("actual sink panic holds").used,
        charge
    );
}

/// Real single ELF child: malformed stdout causes parser failure, SIGPIPE is
/// ignored and stderr stays open. Post-join kill would deadlock this case.
pub(super) fn epipe_ignoring_executable(root: &Path) -> std::path::PathBuf {
    let source = root.join("ignores_epipe.c");
    let binary = root.join("ignores_epipe");
    std::fs::write(
        &source,
        br#"#include <signal.h>
#include <unistd.h>
int main(void) {
    signal(SIGPIPE, SIG_IGN);
    const unsigned char invalid[] = {0,0,0,4,'b','a','d','!'};
    (void)write(1, invalid, sizeof invalid);
    for (;;) pause(); /* stderr and stdout remain open until original kill */
}
"#,
    )
    .expect("actual helper source");
    let compiler = std::env::var_os("PLURX_TEST_CC").unwrap_or_else(|| "/usr/bin/cc".into());
    let output = std::process::Command::new(compiler)
        .args(["-O0", "-o"])
        .arg(&binary)
        .arg(&source)
        .output()
        .expect("install a real C compiler for native failure fixture");
    assert!(
        output.status.success(),
        "actual helper compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::canonicalize(binary).expect("actual ELF path")
}

#[tokio::test]
async fn parser_failure_kills_same_epipe_ignoring_root_before_stderr_join() {
    use crate::adaptive_resources::runtime::finite_vod::SoftwareAvcExecutable;
    use sha2::{Digest, Sha256};
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut request) =
        NodeResourceRuntime::fixture_actual_copy_request(root.path(), false).await;
    let binary = epipe_ignoring_executable(root.path());
    let identity = crate::source_identity::SourceIdentity::from_metadata(
        &std::fs::metadata(&binary).expect("actual ELF metadata"),
    );
    let digest = hex::encode(Sha256::digest(
        std::fs::read(&binary).expect("actual ELF bytes"),
    ));
    // This is an authentic different fixture image admitted BEFORE entry,
    // not a replacement child, PID, handle, source cell or close operation.
    request.command = CopyPipeCommand::compile(
        request.command.source().clone(),
        request.command.video(),
        SoftwareAvcExecutable::new(binary, identity, &digest)
            .expect("actual verified fixture image"),
        root.path().to_owned(),
        None,
        false,
        crate::transcode::Pacing::unpaced(),
        None,
    )
    .expect("same fixed one-input recipe");
    let mut owner = bounded(runtime.prepare_copy_vod(request, deadline()))
        .await
        .expect("actual fixture R");
    let preparation = NodeResourceRuntime::fixture_copy_original_preparation(&owner);
    bounded(owner.start(deadline()))
        .await
        .expect("real entered parser and native child");
    let charge = runtime.accounting().expect("full R").used;
    // Natural policy: no preemptive driver abort masks the parser-failure kill.
    let result = bounded(owner.stop_producer(false))
        .await
        .expect("same native task and child naturally joined after failure kill");
    assert!(!result.completed);
    {
        let bundle = preparation.state.lock().await;
        let copy = bundle.roles[0]
            .copy_vod
            .as_ref()
            .expect("same retained carrier");
        assert!(
            matches!(copy.terminal, Some(CopyTaskTerminal::Entered(summary)) if !summary.completed)
        );
        let closure = copy
            .process_closure
            .as_ref()
            .expect("actual original checked native closure");
        assert_eq!(
            closure.start_disposition(),
            CopyStartDisposition::TakenBeforeSeal
        );
        assert!(
            matches!(closure.terminal(), CopyTaskTerminal::Entered(summary) if !summary.completed)
        );
    }
    // The matched closure retires the process, CPU and unknown peak from
    // admission; memory, handles and scratch stay charged until settlement.
    assert_eq!(
        runtime
            .accounting()
            .expect("native closure keeps the extinct-copy charge")
            .used,
        extinct_copy_used(charge, durable_copy_r(root.path()))
    );
    drop(preparation); // final settlement requires destruction of SAME selector aliases
    finish_positive(owner, runtime).await;
}

#[tokio::test]
async fn actual_entered_sink_can_publish_while_join_holds_only_graph_members() {
    let root = crate::test_tempdir().expect("fixture root");
    // This no-consumer case retains all eight names plus init/playlist overlap.
    let (runtime, request) = positive_publication_request(root.path()).await;
    // Actual constructor recomputes its known requested Rust storage from
    // this exact request against the unchanged 256MiB admitted demand. This
    // neither qualifies allocator/native peaks nor changes capacity authority.
    let mut owner = bounded(runtime.prepare_copy_vod(request, deadline()))
        .await
        .expect("actual positive profile passes original known-component admission");
    let preparation = NodeResourceRuntime::fixture_copy_original_preparation(&owner);
    bounded(owner.start(deadline()))
        .await
        .expect("real original FFmpeg/parser entry");
    let charge = runtime.accounting().expect("original R").used;
    let result = bounded(owner.stop_producer(false))
        .await
        .expect("no bundle/members inversion during actual publication");
    assert!(
        result.completed && result.segments > 0,
        "actual parser/sink result: completed={}, segments={}",
        result.completed,
        result.segments
    );
    {
        let bundle = preparation.state.lock().await;
        let copy = bundle.roles[0]
            .copy_vod
            .as_ref()
            .expect("same original copy");
        assert!(
            matches!(copy.terminal, Some(CopyTaskTerminal::Entered(summary)) if summary.completed)
        );
        let closure = copy
            .process_closure
            .as_ref()
            .expect("original physical closure");
        assert_eq!(
            closure.start_disposition(),
            CopyStartDisposition::TakenBeforeSeal
        );
    }
    assert_eq!(
        runtime
            .accounting()
            .expect("P/parser closure keeps the extinct-copy charge")
            .used,
        extinct_copy_used(charge, durable_copy_r(root.path()))
    );
    drop(preparation); // final settlement requires destruction of SAME selector aliases
    finish_positive(owner, runtime).await;
}

/// The served playlist writes its own header, so the lead the producer
/// measured has to survive into every window of it, and the first picture has
/// to be where captions and native players are told the film starts.
#[tokio::test]
async fn selected_copy_serves_its_picture_lead_and_film_zero() {
    use crate::adaptive_resources::runtime::copy_vod::CopyFile;
    use crate::fmp4::{FragmentReader, Unit, PICTURE_LEAD_TAG};
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut request) = positive_publication_request(root.path()).await;
    // Room to read a whole segment back.
    request.output.response_memory_bytes = 5 * 1024 * 1024;
    let zero = crate::transcode::rolling_copy_film_zero_seconds(request.command.source(), 0.0)
        .expect("a copy from the start has a film zero");
    let mut owner = bounded(runtime.prepare_copy_vod(request, deadline()))
        .await
        .expect("actual positive copy R");
    bounded(owner.start(deadline()))
        .await
        .expect("entered copy");
    let produced = bounded(owner.wait_producer_result(deadline()))
        .await
        .expect("completed copy");
    assert!(produced.completed && produced.segments > 0, "{produced:?}");
    let last = u32::try_from(produced.segments).expect("segment index") - 1;
    let output = owner.output();
    let lead = |playlist: &[u8]| {
        let text = std::str::from_utf8(playlist).expect("playlist text");
        let leads: Vec<_> = text
            .lines()
            .filter_map(|line| line.strip_prefix(PICTURE_LEAD_TAG))
            .collect();
        assert_eq!(leads.len(), 1, "exactly one lead: {text}");
        leads[0].parse::<u32>().expect("lead in milliseconds")
    };
    let measured = {
        let playlist = output
            .produced_playlist_buffer(deadline())
            .await
            .expect("produced playlist")
            .expect("published");
        lead(playlist.as_ref())
    };
    assert!(measured > 0, "the fixture reorders pictures");
    // The whole film, then the window left once earlier segments have gone.
    for first in [0, last] {
        let served = output
            .commit_served_playlist(first, last, deadline())
            .await
            .expect("served window");
        assert_eq!(lead(served.as_ref()), measured);
    }
    let mut reader = FragmentReader::new();
    for (file, bound) in [
        (CopyFile::Init, 64 * 1024),
        (CopyFile::Segment(0), 4 * 1024 * 1024),
    ] {
        let bytes = output
            .read_all_bounded(file, bound, deadline())
            .await
            .expect("read output")
            .expect("published output");
        reader.push(bytes.as_ref());
    }
    let Some(Unit::Init(init)) = reader.next_unit().expect("init") else {
        panic!("no init");
    };
    let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("fragment") else {
        panic!("no fragment");
    };
    let video = init.video().expect("video");
    let track = fragment
        .tracks
        .iter()
        .find(|track| track.track_id == video.id)
        .expect("pictures");
    let shown = track.base_decode_time as i64 + track.runs[0].samples[0].cto;
    assert_eq!(shown, i64::from(zero) * i64::from(video.timescale));
    let earliest = fragment
        .tracks
        .iter()
        .map(|track| {
            let scale = init
                .tracks
                .iter()
                .find(|known| known.id == track.track_id)
                .expect("known track")
                .timescale;
            track.base_decode_time as f64 / f64::from(scale)
        })
        .fold(f64::INFINITY, f64::min);
    let lead = (f64::from(zero) - earliest) * 1_000.0;
    assert!(
        (f64::from(measured) - lead).abs() <= 1.0,
        "named {measured} ms, the media has {lead}"
    );
    drop((fragment, output));
    bounded(owner.stop_producer(false)).await.expect("joined");
    finish_positive(owner, runtime).await;
}

/// The next copy-shaped unknown-peak producer, admitted on the same ledger.
fn reserve_next_copy(
    runtime: &NodeResourceRuntime,
    durable: ResourceVector,
    epoch: u64,
) -> Result<
    Vec<(
        crate::adaptive_resources::ResourceReservation,
        crate::adaptive_resources::CleanupAuthority,
    )>,
    AdmissionRefusal,
> {
    use crate::adaptive_resources::{FamilyDemand, FamilyRole, FamilyRoleDemand, MemoryClaim};
    let roles = [FamilyRoleDemand {
        role: FamilyRole::Video,
        demand: crate::adaptive_resources::WorkloadDemand {
            resources: Metric::Known(durable),
            limit_epoch: epoch,
            trial: false,
        },
        retained: None,
    }];
    runtime.ledger.reserve_families_claiming(
        &[FamilyDemand {
            identity: runtime.ledger.new_family()?,
            roles: &roles,
        }],
        Some(&[MemoryClaim::UnknownProducerPeak]),
    )
}

/// A real copy under the positive publication limits, run to its natural
/// end and joined: `Entered { completed: true }`, its uncontained root
/// launched through the filtered path. Returns the R charged before the join.
async fn completed_copy(
    root: &Path,
    withhold_no_fork_filter: bool,
) -> (
    Arc<NodeResourceRuntime>,
    CopyVodOwner,
    OwnedPreparation,
    ResourceVector,
) {
    let (runtime, request) = positive_publication_request(root).await;
    let mut owner = bounded(runtime.prepare_copy_vod(request, deadline()))
        .await
        .expect("actual positive copy R");
    let preparation = NodeResourceRuntime::fixture_copy_original_preparation(&owner);
    preparation.state.lock().await.roles[0]
        .copy_vod
        .as_mut()
        .expect("same copy")
        .withhold_no_fork_filter = withhold_no_fork_filter;
    bounded(owner.start(deadline()))
        .await
        .expect("real entered copy");
    {
        let bundle = preparation.state.lock().await;
        let copy = bundle.roles[0].copy_vod.as_ref().expect("same copy");
        assert!(copy.native_plan.is_none(), "an uncontained copy root");
        assert_eq!(copy.root_process_creation_denied, !withhold_no_fork_filter);
    }
    let charge = runtime.accounting().expect("original R").used;
    let result = bounded(owner.stop_producer(false))
        .await
        .expect("same original producer joined");
    assert!(
        result.completed && result.segments > 0,
        "the copy ran to its natural end: {result:?}"
    );
    (runtime, owner, preparation, charge)
}

/// A real copy on the shared negative fixture, entered and then killed and
/// joined by a client DELETE (`stop_producer(true)`): `Entered { completed:
/// false }`. Returns the R charged before the join.
async fn deleted_copy(
    root: &Path,
    withhold_no_fork_filter: bool,
) -> (
    Arc<NodeResourceRuntime>,
    CopyVodOwner,
    OwnedPreparation,
    ResourceVector,
) {
    let (runtime, mut owner, preparation) = original(root).await;
    preparation.state.lock().await.roles[0]
        .copy_vod
        .as_mut()
        .expect("same copy")
        .withhold_no_fork_filter = withhold_no_fork_filter;
    bounded(owner.start(deadline()))
        .await
        .expect("real entered copy");
    {
        let bundle = preparation.state.lock().await;
        let copy = bundle.roles[0].copy_vod.as_ref().expect("same copy");
        assert!(copy.native_plan.is_none(), "an uncontained copy root");
        assert_eq!(copy.root_process_creation_denied, !withhold_no_fork_filter);
    }
    let charge = runtime.accounting().expect("original R").used;
    let result = bounded(owner.stop_producer(true))
        .await
        .expect("same original producer joined");
    assert!(!result.completed, "the DELETE cut the copy off: {result:?}");
    (runtime, owner, preparation, charge)
}

/// The joined role's closure carries the filtered root's group, observed
/// empty, and no hold: what `joined_copy_extinct` accepts.
async fn assert_extinct_shape(preparation: &OwnedPreparation, completed: bool) {
    let bundle = preparation.state.lock().await;
    let copy = bundle.roles[0].copy_vod.as_ref().expect("same copy");
    assert!(matches!(
        copy.terminal,
        Some(CopyTaskTerminal::Entered(summary)) if summary.completed == completed
    ));
    let closure = copy.process_closure.as_ref().expect("original closure");
    let group = closure.no_fork_group().expect("filtered root group");
    assert!(crate::process::no_fork_root::process_group_absent(group));
    assert!(copy.permanent_hold.is_none() && copy.retryable_hold.is_none());
}

/// The demoted copy spends only its extinct-copy charge, keeps its full-R
/// journal record, and no longer serializes the next uncontained copy,
/// which itself serializes the one after it.
fn assert_next_copy_admitted(runtime: &NodeResourceRuntime, root: &Path, charge: ResourceVector) {
    use crate::adaptive_resources::{MemoryClaim, TaskClaim};
    let unknown = (
        MemoryClaim::UnknownProducerPeak,
        TaskClaim::UnknownProducerPeak,
    );
    let durable = durable_copy_r(root);
    let extinct = extinct_copy_used(charge, durable);
    let accounting = runtime.accounting().expect("demoted accounting");
    assert_eq!(accounting.used, extinct);
    assert_eq!(accounting.used.processes, charge.processes - 1);
    assert_eq!(accounting.unknown_peak_producers, 0);
    assert_eq!(accounting.unknown_task_peak_producers, 0);
    {
        let state = runtime.ledger.inner.lock().unwrap();
        assert!(state.memory_claims_fit(&[unknown]).is_ok());
        assert!(state.task_claims_fit(&[unknown]).is_ok());
    }
    // Room for a second copy-sized R beside the copy's retained bytes.
    runtime
        .update_capacity(
            2,
            Metric::Known(
                durable
                    .checked_add(durable)
                    .expect("two copy-sized vectors"),
            ),
        )
        .expect("fixture capacity for a second copy");
    let mut next =
        reserve_next_copy(runtime, durable, 2).expect("the next uncontained copy is admitted");
    assert_eq!(
        runtime.accounting().unwrap().used,
        extinct.checked_add(durable).unwrap()
    );
    assert!(matches!(
        reserve_next_copy(runtime, durable, 2),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(next.pop());
    assert_eq!(runtime.accounting().unwrap().used, extinct);
    // Ledger-only: the durable record keeps full R and its unknown peak, so
    // restart derives its charge from its own proof as before.
    assert_eq!(durable_copy_r(root), durable);
}

/// F4: on a node without delegated containment a client DELETE kills and
/// joins the copy within a second, but its unknown peak used to serialize
/// every next producer until the retired presentation's grace ended and
/// settlement ran. The killed root ran under kernel-denied process creation,
/// so it could have no descendants: waited, joined, pipes closed and its
/// group empty, the role now spends only the extinct-copy charge.
#[tokio::test]
async fn a_deleted_copy_stops_serializing_the_next_copy() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation, charge) = deleted_copy(root.path(), false).await;
    assert_extinct_shape(&preparation, false).await;
    // A re-entered join returns the same terminal and changes nothing.
    let again = bounded(owner.stop_producer(true))
        .await
        .expect("same cached terminal");
    assert!(!again.completed);
    assert_next_copy_admitted(&runtime, root.path(), charge);
}

/// The same for a copy that ran to its natural end; its FFmpeg ran its
/// threads under the filter.
#[tokio::test]
async fn a_joined_copy_producer_stops_serializing_the_next_copy() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation, charge) = completed_copy(root.path(), false).await;
    assert_extinct_shape(&preparation, true).await;
    let again = bounded(owner.stop_producer(false))
        .await
        .expect("same cached terminal");
    assert!(again.completed);
    assert_next_copy_admitted(&runtime, root.path(), charge);
}

/// Restarting a rolling copy: the replacement's planning producer must pass
/// both books. The ledger stopped counting the joined copy, but the journal
/// still refused the replacement for the copy's unsettled unknown-peak row
/// ("unknown producer peak conflicts with an active producer"), so every
/// restart failed while the old presentation waited to settle.
#[tokio::test]
async fn a_joined_copy_admits_the_next_planning_producer_in_the_journal() {
    use crate::adaptive_resources::runtime::operations::planning_tasks::tests::fixture_request;
    use crate::adaptive_resources::runtime::planning_probe::plan;
    for deleted in [true, false] {
        let root = crate::test_tempdir().expect("fixture root");
        let (runtime, _owner, preparation, _) = if deleted {
            deleted_copy(root.path(), false).await
        } else {
            completed_copy(root.path(), false).await
        };
        assert_extinct_shape(&preparation, !deleted).await;
        let bound = u64::MAX / 4;
        runtime
            .update_capacity(
                2,
                Metric::Known(ResourceVector {
                    cpu_ns_per_second: bound,
                    peak_memory_bytes: bound,
                    handles: bound,
                    processes: bound,
                    hardware_slots: bound,
                    tuner_slots: bound,
                    scratch_bytes: bound,
                }),
            )
            .expect("fixture capacity for the replacement");
        let held = runtime.accounting().expect("demoted copy").used;
        std::fs::write(root.path().join("never-opened.mp4"), b"replacement source")
            .expect("replacement source");
        let request = || {
            fixture_request(
                root.path(),
                "/never-entered/ffprobe".into(),
                "/never-entered/ffmpeg".into(),
            )
        };
        let mut next = plan::prepare(&runtime, request(), deadline())
            .expect("the ledger admits the replacement");
        bounded(next.prepare_inputs(deadline()))
            .await
            .expect("the journal admits the replacement");
        // The live replacement still serializes the producer after it.
        assert!(plan::prepare(&runtime, request(), deadline()).is_err());
        drop(next);
        bounded(runtime.maintain_planning_cleanup(deadline())).await;
        assert_eq!(
            runtime.accounting().expect("replacement closed").used,
            held,
            "deleted={deleted}"
        );
    }
}

/// A copy whose descendants cannot be ruled out keeps its unknown peak in
/// the journal as well as in the ledger.
#[tokio::test]
async fn an_unproven_joined_copy_still_serializes_the_journal() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, _owner, preparation, _) = deleted_copy(root.path(), true).await;
    let binding = preparation.state.lock().await.roles[0].binding;
    {
        // Leave the refusal to the journal alone.
        let mut state = runtime.ledger.inner.lock().unwrap();
        let entry = state.entries.get_mut(&binding.reservation).unwrap();
        entry.memory_claim = crate::adaptive_resources::MemoryClaim::KnownBounded {
            active_producer: false,
        };
        entry.task_claim = crate::adaptive_resources::TaskClaim::NoProducer;
        state.cap = Metric::Known(ResourceVector {
            cpu_ns_per_second: u64::MAX / 4,
            peak_memory_bytes: u64::MAX / 4,
            handles: u64::MAX / 4,
            processes: u64::MAX / 4,
            hardware_slots: u64::MAX / 4,
            tuner_slots: u64::MAX / 4,
            scratch_bytes: u64::MAX / 4,
        })
        .into();
    }
    let mut next = crate::adaptive_resources::runtime::planning_probe::plan::prepare(
        &runtime,
        crate::adaptive_resources::runtime::operations::planning_tasks::tests::fixture_request(
            root.path(),
            "/never-entered/ffprobe".into(),
            "/never-entered/ffmpeg".into(),
        ),
        deadline(),
    )
    .expect("the ledger alone would admit it");
    let error = bounded(next.prepare_inputs(deadline()))
        .await
        .expect_err("the journal keeps the unproven copy's peak");
    assert!(
        error.to_string().contains("unknown producer peak"),
        "{error}"
    );
}

/// A root launched without the no-new-process filter (a kernel without
/// seccomp errno filters) may have left descendants a root wait cannot see:
/// a joined copy keeps full R, completed or killed.
#[tokio::test]
async fn a_copy_without_the_no_fork_filter_keeps_full_r() {
    for deleted in [false, true] {
        let root = crate::test_tempdir().expect("fixture root");
        let (runtime, _owner, preparation, charge) = if deleted {
            deleted_copy(root.path(), true).await
        } else {
            completed_copy(root.path(), true).await
        };
        {
            let bundle = preparation.state.lock().await;
            let copy = bundle.roles[0].copy_vod.as_ref().expect("same copy");
            assert!(matches!(copy.terminal, Some(CopyTaskTerminal::Entered(_))));
            let closure = copy.process_closure.as_ref().expect("original closure");
            assert_eq!(closure.no_fork_group(), None);
            assert!(copy.permanent_hold.is_none() && copy.retryable_hold.is_none());
        }
        assert_eq!(
            runtime.accounting().expect("full R").used,
            charge,
            "deleted={deleted}"
        );
        assert_eq!(runtime.accounting().unwrap().unknown_peak_producers, 1);
    }
}

/// Every condition of the live extinction decision is required on its own.
#[test]
fn joined_copy_extinction_requires_every_fact() {
    use crate::adaptive_resources::physical_graph::copy_vod::CopyTaskSummary;
    let done = CopyTaskTerminal::Entered(CopyTaskSummary {
        completed: true,
        segments: 3,
    });
    let killed = CopyTaskTerminal::Entered(CopyTaskSummary {
        completed: false,
        segments: 0,
    });
    let absent = |_: u32| true;
    // Completed or killed: a filtered root could have no descendants.
    assert!(super::joined_copy_extinct(done, Some(7), false, absent));
    assert!(super::joined_copy_extinct(killed, Some(7), false, absent));
    // A non-empty (or unobservable) process group.
    assert!(!super::joined_copy_extinct(killed, Some(7), false, |_| {
        false
    }));
    // No filter, so no group was recorded; the probe is never consulted.
    assert!(!super::joined_copy_extinct(
        killed,
        None,
        false,
        |_: u32| -> bool { panic!("no group to probe") }
    ));
    assert!(!super::joined_copy_extinct(
        CopyTaskTerminal::NeverEntered,
        Some(7),
        false,
        absent
    ));
    assert!(!super::joined_copy_extinct(killed, Some(7), true, absent));
}

/// Any cleanup hold, retryable or permanent, keeps the joined copy's full R.
#[tokio::test]
async fn a_held_joined_copy_keeps_full_r() {
    use crate::adaptive_resources::runtime::copy_vod::CopyCleanupHoldReason;
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation) = original(root.path()).await;
    bounded(owner.start(deadline()))
        .await
        .expect("real entered copy");
    let charge = runtime.accounting().expect("original R").used;
    preparation.state.lock().await.roles[0]
        .copy_vod
        .as_mut()
        .expect("same copy")
        .retryable_hold = Some(CopyCleanupHoldReason::ValidationRejected);
    bounded(owner.stop_producer(true))
        .await
        .expect("join proceeds under a retryable hold");
    {
        let bundle = preparation.state.lock().await;
        let copy = bundle.roles[0].copy_vod.as_ref().expect("same copy");
        assert!(matches!(copy.terminal, Some(CopyTaskTerminal::Entered(_))));
        assert!(copy.process_closure.is_some());
    }
    assert_eq!(
        runtime.accounting().expect("held copy").used,
        charge,
        "a held copy keeps full R"
    );
    assert_eq!(runtime.accounting().unwrap().unknown_peak_producers, 1);
}

/// A contradictory closed source fact after the closure is minted is a
/// permanent hold: no demotion, full R.
#[tokio::test]
async fn a_joined_copy_with_a_failed_source_close_keeps_full_r() {
    use crate::adaptive_resources::runtime::copy_vod::CopyCleanupHoldReason;
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation) = original(root.path()).await;
    bounded(owner.start(deadline()))
        .await
        .expect("real entered copy");
    let charge = runtime.accounting().expect("original R").used;
    preparation.state.lock().await.roles[0]
        .copy_vod
        .as_mut()
        .expect("same copy")
        .post_mint_source_collision = true;
    assert!(bounded(owner.stop_producer(true)).await.is_err());
    {
        let bundle = preparation.state.lock().await;
        let copy = bundle.roles[0].copy_vod.as_ref().expect("same copy");
        assert!(copy.process_closure.is_some() && copy.terminal.is_none());
        assert_eq!(
            copy.permanent_hold,
            Some(CopyCleanupHoldReason::TerminalIdentityMismatch)
        );
    }
    assert_eq!(
        runtime.accounting().expect("held copy").used,
        charge,
        "a failed source close keeps full R"
    );
    assert_eq!(runtime.accounting().unwrap().unknown_peak_producers, 1);
}

#[test]
fn physical_requested_layout_includes_current_original_future_and_result_payload() {
    // Requested Rust storage only. Tokio/allocator/native frame peaks remain
    // separately Unknown; a sizeof projection is never their hard bound.
    let bytes = crate::adaptive_resources::physical_graph::copy_vod::copy_task_structural_bytes()
        .expect("checked requested structural projection");
    assert!(bytes >= std::mem::size_of::<CopyTaskTerminal>());
    assert!(bytes >= std::mem::size_of::<CopyStartDisposition>());
    assert!(bytes >= std::mem::size_of::<CopyTaskHoldReason>());
}

#[tokio::test]
async fn entered_terminal_cannot_match_dropped_unsent_disposition() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation) = original(root.path()).await;
    bounded(owner.start(deadline()))
        .await
        .expect("real copy start");
    let charge = runtime.accounting().expect("original R").used;
    bounded(owner.wait_producer_result(deadline()))
        .await
        .expect("actual parser publication completed");
    let (graph, task, child) = seal_registered(&preparation).await;
    assert!(matches!(
        bounded(graph.join_copy_vod(task))
            .await
            .expect("original entered task joined"),
        CopyTaskTerminal::Entered(_)
    ));
    bounded(graph.wait_root(child))
        .await
        .expect("original root wait");
    graph
        .fixture_copy_fault(task, CopyFixtureFault::ContradictStartDisposition)
        .await;
    assert!(graph.try_copy_process_closure(task).await.is_err());
    assert_eq!(
        graph.copy_task_hold_reason(task).await,
        Some(CopyTaskHoldReason::StartDispositionMismatch)
    );
    assert_eq!(
        runtime
            .accounting()
            .expect("contradiction holds full R")
            .used,
        charge
    );
}

#[tokio::test]
async fn real_exited_root_signal_error_does_not_replace_or_permanently_hold_original_join() {
    use crate::adaptive_resources::runtime::finite_vod::SoftwareAvcExecutable;
    use sha2::{Digest, Sha256};
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut request) =
        NodeResourceRuntime::fixture_actual_copy_request(root.path(), false).await;
    let source = root.path().join("exited_invalid.c");
    let binary = root.path().join("exited_invalid");
    std::fs::write(
        &source,
        br#"#include <unistd.h>
int main(void) {
    const unsigned char invalid[] = {0,0,0,4,'b','a','d','!'};
    return write(1, invalid, sizeof invalid) == sizeof invalid ? 0 : 1;
}
"#,
    )
    .expect("actual exited-child source");
    let compiler = std::env::var_os("PLURX_TEST_CC").unwrap_or_else(|| "/usr/bin/cc".into());
    let built = std::process::Command::new(compiler)
        .args(["-O0", "-o"])
        .arg(&binary)
        .arg(&source)
        .output()
        .expect("actual C compiler required");
    assert!(
        built.status.success(),
        "native fixture compilation failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let binary = std::fs::canonicalize(binary).expect("actual ELF");
    let identity = crate::source_identity::SourceIdentity::from_metadata(
        &std::fs::metadata(&binary).expect("actual ELF metadata"),
    );
    let digest = hex::encode(Sha256::digest(
        std::fs::read(&binary).expect("actual ELF bytes"),
    ));
    request.command = CopyPipeCommand::compile(
        request.command.source().clone(),
        request.command.video(),
        SoftwareAvcExecutable::new(binary, identity, &digest).expect("actual ELF binding"),
        root.path().to_owned(),
        None,
        false,
        crate::transcode::Pacing::unpaced(),
        None,
    )
    .expect("same fixed recipe");
    let mut owner = bounded(runtime.prepare_copy_vod(request, deadline()))
        .await
        .expect("original R");
    let preparation = NodeResourceRuntime::fixture_copy_original_preparation(&owner);
    cancel_at(&runtime, &mut owner, CopyStartFixtureStage::TaskObserved).await;
    let sender = {
        let bundle = preparation.state.lock().await;
        let role = &bundle.roles[0];
        role.graph
            .as_ref()
            .expect("original graph")
            .take_copy_start(
                role.copy_vod
                    .as_ref()
                    .expect("copy")
                    .task
                    .expect("original task"),
            )
            .await
            .expect("SAME start sender taken before seal")
    };
    let (graph, task, child) = seal_registered(&preparation).await;
    // The actual root exits while the SAME original parser still awaits its
    // original receiver. This wait, not a signal result, records its exit.
    assert!(bounded(graph.wait_root(child))
        .await
        .expect("actual original wait")
        .success());
    // RegisteredChildControl deliberately treats an already-removed
    // registration as an idempotent no-op. If its original pidfd is still
    // registered, the reaped process can instead report ESRCH. This exit-path
    // regression does NOT establish genuine non-ESRCH R20 failure coverage.
    if let Err(error) = child
        .registered_control()
        .expect("original registered control selector")
        .start_kill()
    {
        assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
    }
    assert!(!graph.fixture_copy_task_finished(task).await);
    let charge = runtime
        .accounting()
        .expect("signal failure cannot refund")
        .used;
    sender
        .send(())
        .expect("deliver SAME original latch, never create replacement parser");
    let terminal = bounded(async {
        loop {
            match graph.join_copy_vod(task).await {
                Ok(terminal) => break terminal,
                Err(_) => {
                    assert!(matches!(
                        graph.copy_task_hold_reason(task).await,
                        Some(
                            CopyTaskHoldReason::FailureKillFailed
                                | CopyTaskHoldReason::FailureKillUnavailable
                        )
                    ));
                    assert!(
                        graph.copy_hold_reason().await.is_none(),
                        "signal failure must stay retryable"
                    );
                    tokio::task::yield_now().await;
                }
            }
        }
    })
    .await;
    assert!(matches!(terminal, CopyTaskTerminal::Entered(summary) if !summary.completed));
    assert!(graph.copy_task_hold_reason(task).await.is_none());
    assert_eq!(
        graph.fixture_copy_disposition(task).await,
        Some(CopyStartDisposition::TakenBeforeSeal)
    );
    assert_eq!(graph.fixture_copy_pipe_close_calls(task).await, [1, 1]);
    let closed = graph
        .try_copy_process_closure(task)
        .await
        .expect("actual wait+same join+checked pipes");
    assert_eq!(closed.terminal(), terminal);
    assert_eq!(closed.task(), task);
    assert_eq!(closed.root(), child);
    assert_eq!(
        runtime
            .accounting()
            .expect("physical closure alone is not settlement")
            .used,
        charge
    );
    // Deliberately direct native fixture: runtime start_released is false,
    // so its independent identity cross-check must not authorize a refund.
}

#[tokio::test]
async fn real_drain_refusal_drops_original_acknowledged_start_and_keeps_acquired_task_charge() {
    let root = crate::test_tempdir().expect("fixture root");
    let (runtime, mut owner, preparation) = original(root.path()).await;
    let output = owner.output();
    let application = owner
        .take_application_lease(1024)
        .expect("same admitted application alias");
    cancel_at(&runtime, &mut owner, CopyStartFixtureStage::TaskObserved).await;
    let charge = runtime.accounting().expect("full original R").used;
    assert_ne!(charge, ResourceVector::default());
    let (binding, original_task, task_member, original_observation) = {
        let bundle = preparation.state.lock().await;
        let role = &bundle.roles[0];
        let copy = role.copy_vod.as_ref().expect("original copy carrier");
        assert!(copy.task_observed_committed && !copy.start_released);
        assert!(role.invoked.contains(&copy.task_member));
        (
            role.binding,
            copy.task.expect("same registered parser"),
            copy.task_member,
            copy.task_observation,
        )
    };
    runtime
        .begin_drain()
        .expect("actual permanent runtime admission drain");
    {
        let state = runtime.ledger.inner.lock().expect("same admission ledger");
        let entry = state
            .entries
            .get(&binding.reservation)
            .expect("same original R");
        assert!(state.draining && !state.invalid && !state.native_overage_fenced);
        assert_eq!(state.epoch, binding.allocation_epoch);
        assert_eq!(entry.binding, binding);
        assert!(entry.durable.is_some());
        assert!(matches!(
            entry.state,
            ReservationState::Reserved | ReservationState::SpawnPossible
        ));
    }
    let waiter = {
        let mut bundle = preparation.state.lock().await;
        let role = &mut bundle.roles[0];
        // Production takes this SAME registered sender, then the real ledger
        // drain refuses entry and drops that sender. No injected boolean or
        // replacement latch/process/task is used by this regression.
        assert!(matches!(
            runtime.release_copy_task(role).await,
            Err(OperationError::State)
        ));
        let copy = role.copy_vod.as_ref().expect("same copy after refusal");
        assert!(!copy.start_released && copy.task_observed_committed);
        assert_eq!(copy.task, Some(original_task));
        assert_eq!(copy.task_member, task_member);
        assert_eq!(copy.task_observation, original_observation);
        role.graph
            .as_ref()
            .expect("not yet sealed")
            .copy_result_waiter(original_task)
            .await
            .expect("same original terminal cell")
    };
    // BEFORE seal/join can drop any sender: only actual release_native_entry
    // refusal can have woken this receiver. This terminal alone is no close
    // proof; the original task, child and pipes are still owned and charged.
    assert_eq!(
        bounded(waiter.wait(deadline()))
            .await
            .expect("actual refused latch returned"),
        CopyTaskTerminal::NeverEntered
    );
    assert_eq!(
        runtime.accounting().expect("refusal cannot refund R").used,
        charge
    );
    let (graph, task, child) = seal_registered(&preparation).await;
    assert_eq!(task, original_task);
    kill_and_wait(&graph, child).await;
    assert_eq!(
        bounded(graph.join_copy_vod(task))
            .await
            .expect("natural SAME parser join"),
        CopyTaskTerminal::NeverEntered
    );
    assert_eq!(
        graph.fixture_copy_disposition(task).await,
        Some(CopyStartDisposition::TakenBeforeSeal)
    );
    assert_eq!(graph.fixture_copy_pipe_close_calls(task).await, [1, 1]);
    assert_eq!(
        runtime
            .accounting()
            .expect("native join alone keeps full R")
            .used,
        charge
    );
    {
        let bundle = preparation.state.lock().await;
        let copy = bundle.roles[0]
            .copy_vod
            .as_ref()
            .expect("same observed carrier");
        assert!(copy.task_observed_committed && !copy.start_released);
        assert_eq!(copy.task_observation, original_observation);
    }
    drop(graph);
    let mut ticket = bounded(owner.prepare_retirement(true, deadline()))
        .await
        .expect("actual original closure after drain");
    let operation = {
        let bundle = preparation.state.lock().await;
        bundle.roles[0]
            .copy_vod
            .as_ref()
            .expect("same retained native ticket")
            .settlement_operation_id
    };
    drop(owner);
    assert_eq!(ticket.fixture_application_released(), Some(false));
    assert!(
        bounded(ticket.finish_retirement(Instant::now() + Duration::from_millis(1)))
            .await
            .is_err()
    );
    assert_eq!(
        runtime
            .accounting()
            .expect("output and app aliases charged")
            .used,
        charge
    );
    drop(output);
    assert_eq!(ticket.fixture_application_released(), Some(false));
    assert!(
        bounded(ticket.finish_retirement(Instant::now() + Duration::from_millis(1)))
            .await
            .is_err()
    );
    {
        let bundle = preparation.state.lock().await;
        assert_eq!(
            bundle.roles[0]
                .copy_vod
                .as_ref()
                .expect("same retained native close operation")
                .settlement_operation_id,
            operation
        );
        assert!(!bundle.roles[0].refunded);
    }
    assert_eq!(
        runtime
            .accounting()
            .expect("last actual application lease still charged")
            .used,
        charge
    );
    drop(application);
    assert_eq!(ticket.fixture_application_released(), Some(true));
    bounded(super::runtime_tests::finish_validated_ticket_with(
        &runtime,
        &mut ticket,
        preparation,
        true,
        operation,
        move |preparation| {
            Box::pin(async move {
                let actual_operation = {
                    let bundle = preparation.state.lock().await;
                    let role = &bundle.roles[0];
                    assert!(!role.refunded);
                    let pending = role
                        .pending_finite_close
                        .as_ref()
                        .expect("same prepared typed settlement");
                    let Mutation::SettleTyped(closed) = &pending.mutation else {
                        panic!("actual typed copy settlement")
                    };
                    assert_eq!(closed.settlement.members.len(), 5);
                    let task_facts: Vec<_> = closed
                        .settlement
                        .members
                        .iter()
                        .filter_map(|disposition| match disposition {
                            v2::MemberDisposition::Closed {
                                member_id,
                                fact:
                                    v2::ClosedFact::VodOutputTaskV1 {
                                        task,
                                        join_operation_id,
                                        owners,
                                    },
                            } if member_id.uuid() == task_member => {
                                Some((task, join_operation_id, owners))
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(
                        task_facts.len(),
                        1,
                        "ACKed acquired parser cannot become NeverAcquired"
                    );
                    assert_eq!(task_facts[0].0.member_id.uuid(), task_member);
                    assert_eq!(task_facts[0].0.actor, v2::VodActor::RollingCopyV1);
                    assert!(!task_facts[0].1.uuid().is_nil());
                    assert_eq!(
                        task_facts[0].2.len(),
                        3,
                        "original buffer and both readers closed"
                    );
                    assert!(
                        !closed.settlement.members.iter().any(|disposition| matches!(
                            disposition,
                            v2::MemberDisposition::Closed {
                                fact: v2::ClosedFact::VodOutputTaskNeverAcquiredV1 { .. },
                                ..
                            }
                        ))
                    );
                    pending.key.operation_id
                };
                assert_eq!(
                    actual_operation, operation,
                    "same original prepared typed command"
                );
            })
        },
    ))
    .await;
    assert_eq!(
        runtime.accounting().expect("one exact refund").used,
        ResourceVector::default()
    );
}

// R9 is distinct from successful-close result loss. This subprocess injects
// errno at the kernel boundary of the original owned stdout close itself.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn copy_root_only_actual_stdout_close_ebadf_keeps_original_r_and_never_retries_close() {
    const CHILD_ROOT: &str = "PLURX_COPY_STDOUT_EBADF_CHILD_ROOT";
    const TEST: &str = "adaptive_resources::runtime::operations::copy_vod::physical_tests::copy_root_only_actual_stdout_close_ebadf_keeps_original_r_and_never_retries_close";
    const DONE: &str = "original-root-only-stdout-ebadf-held";
    let Some(root) = std::env::var_os(CHILD_ROOT) else {
        let root = crate::test_tempdir().expect("isolated exact-close fixture root");
        let output =
            std::process::Command::new(std::env::current_exe().expect("same test harness"))
                .args(["--exact", TEST, "--nocapture"])
                .env(CHILD_ROOT, root.path())
                .output()
                .expect("isolated exact-close subprocess");
        assert!(
            output.status.success(),
            "exact close fixture failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(DONE),
            "child did not reach held-charge assertions"
        );
        return;
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("fixture current-thread runtime")
        .block_on(async move {
            let root = std::path::PathBuf::from(root);
            let (runtime, mut owner, preparation) = original(&root).await;
            cancel_at(&runtime, &mut owner, CopyStartFixtureStage::RootRegistered).await;
            let charge = runtime.accounting().expect("original full R").used;
            let (graph, child) = {
                let mut bundle = preparation.state.lock().await;
                let role = &mut bundle.roles[0];
                let copy = role.copy_vod.as_ref().expect("original copy");
                assert!(copy.task.is_none() && copy.fixed_image.is_some());
                let child = role.roots[&copy.root_member];
                role.sealed = Some(role.graph.take().expect("same original graph").seal());
                (role.sealed.as_ref().expect("same sealed graph").select_same(), child)
            };
            kill_and_wait(&graph, child).await;
            assert_eq!(graph.fixture_original_unclaimed_stdout_close_calls(), 0);
            graph.fixture_deny_original_unclaimed_stdout_close(child).await
                .expect("required thread-local kernel seccomp exact-close filter");
            let Err(error) = bounded(owner.prepare_retirement(true, deadline())).await else {
                panic!("actual owned close EBADF cannot mint a close ticket");
            };
            let native_error = error.into_io_error();
            assert_eq!(native_error.raw_os_error(), Some(libc::EBADF), "actual original close errno");
            assert_eq!(graph.copy_hold_reason().await, Some(CopyTaskHoldReason::PipeCloseFailed));
            assert_eq!(graph.fixture_original_unclaimed_stdout_close_calls(), 1);
            {
                let bundle = preparation.state.lock().await;
                let role = &bundle.roles[0];
                let copy = role.copy_vod.as_ref().expect("same original copy retained");
                assert!(copy.fixed_image.is_some() && copy.root_only_closure.is_none());
                assert!(copy.never_root_closure.is_none() && copy.process_closure.is_none());
                assert!(copy.task.is_none() && role.roots.len() == 1);
                assert!(!role.refunded && role.pending_finite_close.is_none());
                assert_eq!(copy.permanent_hold, Some(crate::adaptive_resources::runtime::copy_vod::CopyCleanupHoldReason::FailedPipeClose));
            }
            assert!(bounded(owner.prepare_retirement(true, deadline())).await.is_err());
            assert_eq!(graph.fixture_original_unclaimed_stdout_close_calls(), 1,
                "sticky failure must never issue a second numeric-descriptor close");
            assert_eq!(runtime.accounting().expect("actual close error retains full original R").used, charge);
            assert_eq!(graph.snapshot().await.roots, 1);
            // The denied syscall leaves uncertain native custody. Kernel
            // process teardown below is fixture cleanup, never a refund fact.
            use std::io::Write;
            writeln!(std::io::stdout(), "{DONE}").expect("fixture completion marker");
            std::io::stdout().flush().expect("fixture marker flush");
            std::process::exit(0);
        });
}
