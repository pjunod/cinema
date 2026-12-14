//! The first-play HEVC census of a shared growing start is the start's own
//! read: registered through its foreground request, before its copy head.
use super::*;
use std::sync::Arc;

/// W5's finding (2026-11-28): the census read the Source file before the
/// start had a foreground request, as background work, so other background
/// readers of the same storage were not told to yield until the copy head
/// opened. The start's foreground owners are watched while it runs: the
/// census registers as one of them, and before the copy head does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_a_first_play_census_reads_as_the_starts_foreground() {
    let mut fixture =
        real_source_start_fixture_with(SourceFixtureMode::RangeDolbyVisionConverted, None).await;
    fixture.keep_fixture_membership_stable().await;
    let store = Arc::clone(&fixture.state.store);
    let file = store
        .get_file(1)
        .await
        .expect("fixture file read")
        .expect("fixture file");
    let probe = store.get_file_probe_json(1).await.expect("fixture probe");
    assert!(
        plurx_core::transcode::hevc_census::needs_census(&file, probe.as_deref()),
        "the fixture's HEVC title has no census yet, so its first play measures one"
    );
    // Every foreground owner the node holds while the start runs, in the
    // order each was first seen.
    let node = fixture.state.node_id.clone();
    let watching = tokio_util::sync::CancellationToken::new();
    let watcher = {
        let store = Arc::clone(&store);
        let watching = watching.clone();
        tokio::spawn(async move {
            let mut seen: Vec<String> = Vec::new();
            while !watching.is_cancelled() {
                for token in store
                    .list_foreground_source_owners(&node)
                    .await
                    .expect("foreground owners")
                {
                    if !seen.contains(&token.owner.producer_attempt) {
                        seen.push(token.owner.producer_attempt);
                    }
                }
                // Each foreground read lasts at least one child run.
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            seen
        })
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(crate::serve_http(
        listener,
        crate::http::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let sessions = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let response = actual_resource_request(
        address,
        true,
        &sessions,
        fixture.headers.clone(),
        fixture.request.clone(),
    )
    .await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("Start envelope");
    watching.cancel();
    let seen = watcher.await.expect("owner watcher");
    let probe = store
        .get_file_probe_json(1)
        .await
        .expect("probe after Start");
    let _ = stop.send(());
    let _ = server.await;
    fixture.shutdown().await;
    assert_eq!(
        status,
        StatusCode::OK,
        "Start: {}",
        String::from_utf8_lossy(&bytes)
    );
    assert!(
        !plurx_core::transcode::hevc_census::needs_census(&file, probe.as_deref()),
        "the start measured and recorded the census"
    );
    let census = seen
        .iter()
        .position(|attempt| attempt == "source-hevc-census");
    let head = seen
        .iter()
        .position(|attempt| attempt == "source-copy-head");
    assert!(
        matches!((census, head), (Some(census), Some(head)) if census < head),
        "the census reads as the start's foreground, before its copy head: {seen:?}"
    );
}
