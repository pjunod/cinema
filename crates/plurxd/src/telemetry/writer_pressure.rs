//! Exercise the real telemetry queue while the daemon supplies the HLS requests.
use super::*;

pub(super) fn isolated_metrics() -> &'static QueueMetrics {
    Box::leak(Box::new(QueueMetrics::new()))
}

pub(crate) async fn exercise<F, Fut>(store: &Arc<dyn Store>, samples: F)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Vec<u128>>,
{
    struct ControlledWriter {
        block_next: AtomicBool,
        entered: Notify,
        release: Notify,
    }
    impl WriterStore for ControlledWriter {
        fn write_batch<'a>(
            &'a self,
            events: &'a [PlaybackEvent],
            _observations: &'a [NetworkPriorObservation],
        ) -> BoxFuture<'a, Result<u64, StoreError>> {
            Box::pin(async move {
                assert!(events.len() <= BATCH, "writer clone batch bound");
                if self.block_next.swap(false, Ordering::AcqRel) {
                    self.entered.notify_one();
                    tokio::time::timeout(Duration::from_secs(15), self.release.notified())
                        .await
                        .expect("controlled writer must be released");
                    return Err(StoreError::Task("injected node-local writer error".into()));
                }
                Ok(events.len() as u64)
            })
        }
        fn retain_days(&self) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
            Box::pin(async { Ok(Some("30".into())) })
        }
    }

    let metrics = isolated_metrics();
    let writer = Arc::new(ControlledWriter {
        block_next: AtomicBool::new(false),
        entered: Notify::new(),
        release: Notify::new(),
    });
    let sink = install_test_sink(store, writer.clone(), metrics);
    let queue_capacity = sink.queue.locked().jobs.capacity();
    assert_eq!(queue_capacity, QUEUE);
    let _warm = samples().await;
    let baseline = samples().await;

    writer.block_next.store(true, Ordering::Release);
    emit(
        Arc::clone(store),
        PlaybackEvent {
            event: "producer_pass".into(),
            session_id: Some("seed".into()),
            ..PlaybackEvent::default()
        },
    );
    tokio::time::timeout(Duration::from_secs(2), writer.entered.notified())
        .await
        .expect("prove writer entered before pressure");
    let inflight_capacity = sink
        .inflight
        .lock()
        .expect("inflight mutex")
        .as_ref()
        .expect("writer owns inflight batch")
        .capacity();
    assert!(inflight_capacity <= BATCH);
    // Distinct, bounded ordinary samples model concurrent playback
    // telemetry pressure; they are not handler-raised terminals.
    for index in 0..5_000 {
        emit(
            Arc::clone(store),
            PlaybackEvent {
                event: "producer_pass".into(),
                session_id: Some(format!("pressure-{index:04}")),
                ..PlaybackEvent::default()
            },
        );
    }
    {
        let queue = sink.queue.locked();
        assert!(queue.jobs.len() <= QUEUE);
        assert_eq!(queue.jobs.capacity(), queue_capacity);
        assert!(
            queue.jobs.iter().all(|job| {
                job.event
                    .session_id
                    .as_ref()
                    .is_some_and(|id| id.len() <= 13)
                    && job.event.extra.is_none()
                    && job.network.is_none()
                    && serde_json::to_vec(&job.event)
                        .expect("fixture event JSON")
                        .len()
                        <= 512
            }),
            "known bounded fixture payloads"
        );
    }
    assert!(metrics.dropped_queue_full.load(Ordering::Relaxed) > 0);
    let stressed = samples().await;
    assert!(
        sink.inflight.lock().expect("inflight mutex").is_some(),
        "writer still blocked"
    );
    assert_eq!(metrics.written_error.load(Ordering::Relaxed), 0);
    writer.release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        while metrics.written_error.load(Ordering::Relaxed) == 0
            || sink.queue.len() != 0
            || sink.inflight.lock().expect("inflight mutex").is_some()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("count error and recover the bounded queue");
    assert!(metrics.written_ok.load(Ordering::Relaxed) > 0);
    let recovered = samples().await;
    let mut base_sorted = baseline.clone();
    base_sorted.sort_unstable();
    let mut stress_sorted = stressed.clone();
    stress_sorted.sort_unstable();
    let noise = base_sorted[7] - base_sorted[0];
    let median_delta = stress_sorted[4].saturating_sub(base_sorted[4]);
    // Report actual distribution/noise; do not turn host scheduling
    // noise into a flaky correctness assertion or claim fleet latency.
    println!("C06 wall_us baseline={baseline:?} blocked={stressed:?} recovered={recovered:?}; baseline_span_us={noise}; median_increase_us={median_delta}; within_observed_span={}", median_delta <= noise);
    println!("C06 capacities queue={queue_capacity} inflight={inflight_capacity}; dropped={} error={} written={}", metrics.dropped_queue_full.load(Ordering::Relaxed), metrics.written_error.load(Ordering::Relaxed), metrics.written_ok.load(Ordering::Relaxed));
    drain_sink(&sink).await;
    assert!(sink.queue.is_closed());
    assert_eq!(sink.queue.len(), 0);
    assert!(sink.inflight.lock().expect("inflight mutex").is_none());
}
