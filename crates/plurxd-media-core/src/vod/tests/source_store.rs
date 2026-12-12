use plurx_core as observer_core;

#[allow(dead_code)]
#[path = "../../../../plurx-core/tests/fixtures/startup_observer.rs"]
mod sharing_fixture_clock;

pub fn source_http_fixture_store<C: crate::cluster::StartupClock + ?Sized + 'static>(
    config: plurx_core::config::Config,
    startup_clock: Option<std::sync::Arc<C>>,
) -> std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = Result<
                    plurx_core::cluster::migration::SelectedStore,
                    plurx_core::error::StoreError,
                >,
            > + Send,
    >,
> {
    Box::pin(async move {
        // Only pre-R Store setup gets the existing fixture debug-frame
        // allowance. Construct AND poll the selector on this owned thread,
        // using the ORIGINAL runtime for its tasks, timers and I/O.
        let runtime = tokio::runtime::Handle::current();
        let bootstrap = std::thread::Builder::new()
            .name("source-http-fixture-store-bootstrap".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                runtime.block_on(Box::pin(async move {
                    if let Some(clock) = startup_clock {
                        Box::pin(
                            plurx_core::cluster::migration::select_daemon_store_observing(
                                &config,
                                Some(&crate::cluster::StartupClockAdapter(clock.as_ref())),
                            ),
                        )
                        .await
                    } else {
                        sharing_fixture_clock::select_applied_singleton(&config).await
                    }
                }))
            })
            .expect("owned Source HTTP fixture Store bootstrap thread");
        // The current-thread runtime must keep driving I/O while setup runs.
        // This bridge owns and positively joins the SAME setup thread, with
        // no cancellable await inside the bridge and no replacement runtime.
        let mut joined = tokio::task::spawn_blocking(move || match bootstrap.join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        });
        match (&mut joined).await {
            Ok(result) => result,
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            Err(error) => panic!("owned Source HTTP Store join bridge cancelled: {error}"),
        }
    })
}
