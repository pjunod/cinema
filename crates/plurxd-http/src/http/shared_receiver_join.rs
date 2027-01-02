//! Join only outstanding opens on this exact Receiver owner. Nothing is
//! replayed after the head, and no request borrows another viewer's authority.
use super::*;
use crate::http::sharing_direct_wire::DirectByteRequest;
use crate::sharing_client::SourcePeerDirect;
use axum::body::Body;
use futures_util::StreamExt;
use plurxd_app::sharing_client::{ResourceRange, SourceResourceHead};
use std::{future::Future, sync::Weak};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

type Answer<T> = Result<T, ReceiverStartError>;
pub(super) trait Opened: Send + 'static {
    fn body(&mut self) -> &mut Body;
    fn with_body(&self, body: Body) -> Self;
}
// Clone the authenticated head, including the representation's lineage,
// range and validator, independently for each consumer.
impl<H: Clone + Send + 'static> Opened for (H, Body) {
    fn body(&mut self) -> &mut Body {
        &mut self.1
    }
    fn with_body(&self, body: Body) -> Self {
        (self.0.clone(), body)
    }
}
impl Opened for SourcePeerDirect {
    fn body(&mut self) -> &mut Body {
        &mut self.body
    }
    fn with_body(&self, body: Body) -> Self {
        Self {
            head: self.head.clone(),
            body,
        }
    }
}

type ResourceKey = (String, Option<ResourceRange>);
#[derive(Default)]
pub(super) struct Requests {
    pub media: Joining<ResourceKey, (SourceResourceHead, Body)>,
    pub direct: Joining<DirectByteRequest, SourcePeerDirect>,
}

type Waiters<T> = Vec<oneshot::Sender<Answer<T>>>;
struct Pending<K, T> {
    key: K,
    source: budget::SourceWait,
    // Closing the last waiter cancels even a parked dial or response head.
    _cancel: tokio_util::sync::DropGuard,
    waiters: Mutex<Option<Waiters<T>>>,
}
pub(super) struct Joining<K, T>(Mutex<Vec<Weak<Pending<K, T>>>>);
impl<K, T> Default for Joining<K, T> {
    fn default() -> Self {
        Self(Mutex::new(Vec::new()))
    }
}
impl<K: Eq + Send + Sync + 'static, T: Opened> Joining<K, T> {
    pub async fn open<F: Future<Output = Answer<T>> + Send + 'static>(
        &self,
        key: K,
        deadline: Instant,
        open: impl FnOnce(budget::SourceWait) -> F + Send,
    ) -> Answer<T> {
        let (tx, rx) = oneshot::channel();
        let (pending, leader) = {
            let mut all = self.0.lock().expect("in-flight requests");
            all.retain(|weak| weak.strong_count() > 0);
            let mut tx = Some(tx);
            let joined = all.iter().filter_map(Weak::upgrade).find(|existing| {
                if existing.key != key {
                    return false;
                }
                let mut entries = existing.waiters.lock().expect("pending head");
                if let Some(waiters) = entries.as_mut() {
                    waiters.retain(|w| !w.is_closed());
                    waiters.push(tx.take().expect("one join"));
                    true
                } else {
                    false
                }
            });
            if let Some(existing) = joined {
                (existing, None)
            } else {
                let stop = CancellationToken::new();
                let entry = Arc::new(Pending {
                    key,
                    source: budget::SourceWait::default(),
                    _cancel: stop.clone().drop_guard(),
                    waiters: Mutex::new(Some(vec![tx.expect("leader")])),
                });
                all.push(Arc::downgrade(&entry));
                (entry, Some(stop))
            }
        };
        pending.source.attach();
        if let Some(stop) = leader {
            let source = pending.source.clone();
            let open = open(source.clone());
            let weak = Arc::downgrade(&pending);
            tokio::spawn(async move {
                let result = tokio::select! {
                    biased;
                    ()=stop.cancelled()=>return,
                    result=tokio::time::timeout_at(deadline.into(),open)=>result.unwrap_or_else(|_|Err(wait_timeout(&source))),
                };
                let Some(entry) = weak.upgrade() else { return };
                let mut waiters = entry
                    .waiters
                    .lock()
                    .expect("pending head")
                    .take()
                    .expect("one producer");
                drop(entry);
                waiters.retain(|w| !w.is_closed());
                if waiters.len() == 1 {
                    let _ = waiters.pop().expect("one waiter").send(result);
                    return;
                }
                match result {
                    Err(error) => {
                        for waiter in waiters {
                            let _ = waiter.send(Err(error));
                        }
                    }
                    Ok(mut value) => {
                        // Bounded per-reader queues propagate backpressure without
                        // copying payloads or collecting whole films. Cancelling
                        // the final reader interrupts a blocked upstream read.
                        let mut outputs = Vec::new();
                        for waiter in waiters {
                            // Reserve an error slot so lag cannot look like clean EOF.
                            let (tx, rx) = mpsc::channel(3);
                            let terminal = tx.clone().try_reserve_owned().expect("new queue");
                            let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                                rx.recv().await.map(|chunk| (chunk, rx))
                            });
                            if waiter
                                .send(Ok(value.with_body(Body::from_stream(stream))))
                                .is_ok()
                            {
                                outputs.push((tx, terminal));
                            }
                        }
                        let mut incoming =
                            std::mem::replace(value.body(), Body::empty()).into_data_stream();
                        loop {
                            outputs.retain(|(tx, _)| !tx.is_closed());
                            if outputs.is_empty() {
                                break;
                            }
                            let chunk = tokio::select! {
                                biased;
                                _=futures_util::future::join_all(outputs.iter().map(|(tx, _)| tx.closed()))=>break,
                                chunk=incoming.next()=>match chunk{Some(chunk)=>chunk,None=>break}
                            };
                            // Keep the cause chain intact. T2 may reopen a
                            // transport interruption, never an idle timeout.
                            let chunk = chunk.map_err(Arc::new);
                            // Two data frames absorb bursts. Bound backpressure
                            // concurrently so delays cannot add up per reader.
                            let sent = futures_util::future::join_all(outputs.drain(..).map(
                                |(tx, terminal)| {
                                    let chunk = chunk.clone();
                                    async move {
                                        match tx
                                            .send_timeout(chunk, Duration::from_millis(250))
                                            .await
                                        {
                                            Ok(()) => Some((tx, terminal)),
                                            Err(mpsc::error::SendTimeoutError::Closed(_)) => None,
                                            Err(mpsc::error::SendTimeoutError::Timeout(_)) => {
                                                terminal.send(Err(Arc::new(axum::Error::new(
                                                    std::io::Error::new(
                                                        std::io::ErrorKind::TimedOut,
                                                        "joined reader stalled",
                                                    ),
                                                ))));
                                                None
                                            }
                                        }
                                    }
                                },
                            ))
                            .await;
                            outputs.extend(sent.into_iter().flatten());
                            if chunk.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
        let result = tokio::time::timeout_at(deadline.into(), rx)
            .await
            .map_err(|_| wait_timeout(&pending.source));
        drop(pending);
        result?.map_err(|_| ReceiverStartError::PeerUnavailable)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn media(body: Body) -> ((), Body) {
        ((), body)
    }
    #[tokio::test(start_paused = true)]
    async fn shared_timeout_joined_viewers_reconnect_on_their_own_deadlines() {
        use axum::http::{header, StatusCode};
        let flights = Joining::<u32, ((), Body)>::default();
        let now = tokio::time::Instant::now();
        let viewer = |seconds, leader: bool| {
            let flights = &flights;
            async move {
                let deadline = (now + Duration::from_secs(seconds)).into_std();
                let response = Budget(deadline)
                    .receiver_head(async {
                        let result = flights
                            .open(1, deadline, |wait| async move {
                                assert!(leader, "a follower must not dial");
                                wait.during(std::future::pending()).await
                            })
                            .await;
                        panic!("outer deadline should win: {:?}", result.err())
                    })
                    .await;
                assert_eq!(tokio::time::Instant::now().into_std(), deadline);
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(
                    response
                        .headers()
                        .get(header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok()),
                    Some("1")
                );
                let body = axum::body::to_bytes(response.into_body(), 256)
                    .await
                    .unwrap();
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                    serde_json::json!({"code":"sharing_source_reconnecting","retry_after_ms":1000})
                );
            }
        };
        tokio::join!(biased; viewer(2, true), viewer(1, false));
    }
    #[tokio::test(start_paused = true)]
    async fn shared_timeout_open_distinguishes_source_from_authority() {
        let flights = Joining::<u32, ((), Body)>::default();
        for in_source in [true, false] {
            let deadline = (tokio::time::Instant::now() + Duration::from_secs(1)).into_std();
            let error = flights
                .open(1, deadline, |wait| async move {
                    if in_source {
                        return wait.during(std::future::pending()).await;
                    }
                    wait.during(std::future::ready(())).await;
                    std::future::pending().await // local authority recheck
                })
                .await
                .err();
            assert_eq!(
                error,
                Some(if in_source {
                    ReceiverStartError::PeerUnavailable
                } else {
                    ReceiverStartError::Unknown
                })
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn shared_timeout_preserves_actual_busy_and_pending_replies() {
        let flights = Joining::<u32, ((), Body)>::default();
        for reply in [
            ReceiverStartError::ResourceBusy {
                retry_after_secs: 3,
            },
            ReceiverStartError::LiveRetry(LiveRetry {
                pending: true,
                retry_after_ms: 500,
            }),
        ] {
            let deadline = (tokio::time::Instant::now() + Duration::from_secs(1)).into_std();
            let result = flights
                .open(1, deadline, |wait| async move {
                    wait.during(std::future::ready(Err(reply))).await
                })
                .await;
            assert_eq!(result.err(), Some(reply));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn shared_timeout_viewer_during_authority_recheck_is_local() {
        let deadline = (tokio::time::Instant::now() + Duration::from_secs(1)).into_std();
        let response = Budget(deadline)
            .receiver_head(async {
                let wait = budget::SourceWait::default();
                wait.attach();
                wait.during(std::future::ready(())).await;
                std::future::pending().await
            })
            .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        assert!(!response
            .headers()
            .contains_key(axum::http::header::RETRY_AFTER));
    }

    #[tokio::test]
    async fn channel_joins_one_open_and_cancels_only_after_last_waiter() {
        let flights = Joining::<u32, ((), Body)>::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        let cancelled = CancellationToken::new();
        let guard = cancelled.clone().drop_guard();
        let mut first = Box::pin(flights.open(1, deadline, |_| async move {
            let _guard = guard;
            std::future::pending().await
        }));
        assert!(futures_util::poll!(&mut first).is_pending());
        let mut second = Box::pin(flights.open(1, deadline, |_| async { panic!("second dial") }));
        assert!(futures_util::poll!(&mut second).is_pending());
        drop(first);
        tokio::task::yield_now().await;
        assert!(!cancelled.is_cancelled());
        drop(second);
        tokio::time::timeout(Duration::from_secs(1), cancelled.cancelled())
            .await
            .expect("upstream dropped");
        let (a, b) = tokio::join!(biased;flights.open(1,deadline,|_| async{Ok(media(Body::from("data")))}),flights.open(1,deadline,|_| async{panic!("duplicate")}));
        for reply in [a, b] {
            assert_eq!(
                axum::body::to_bytes(reply.expect("joined head").1, 4)
                    .await
                    .expect("joined body"),
                "data"
            );
        }
    }
    #[tokio::test]
    async fn channel_join_preserves_range_keys_and_interruption_cause() {
        #[derive(Debug)]
        struct Cut;
        impl std::fmt::Display for Cut {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("cut")
            }
        }
        impl std::error::Error for Cut {}
        let flights = Joining::<ResourceKey, ((), Body)>::default();
        let key = |start| {
            (
                "seg00001.m4s".to_owned(),
                Some(ResourceRange { start, end: None }),
            )
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let interrupted = Body::from_stream(futures_util::stream::once(async {
            Err::<axum::body::Bytes, _>(Cut)
        }));
        let (a, b, c) = tokio::join!(biased;
            flights.open(key(12), deadline, |_| async move { Ok(media(interrupted)) }),
            flights.open(key(12), deadline, |_| async { panic!("duplicate open") }),
            flights.open(key(20), deadline, |_| async { Ok(media(Body::from("next"))) }),
        );
        for reply in [a, b] {
            let err = axum::body::to_bytes(reply.expect("joined").1, 4)
                .await
                .expect_err("cut");
            let mut cause: &(dyn std::error::Error + 'static) = &err;
            while let Some(next) = cause.source() {
                cause = next;
            }
            assert!(cause.is::<Cut>(), "lost interruption cause: {err:?}");
        }
        assert_eq!(
            axum::body::to_bytes(c.expect("distinct range").1, 4)
                .await
                .expect("bytes"),
            "next"
        );
    }
    #[tokio::test]
    async fn channel_parked_reader_fails_without_blocking_active_sibling() {
        let flights = Joining::<u32, ((), Body)>::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        let chunks = futures_util::stream::iter(
            (0..64u8).map(|i| Ok::<_, std::io::Error>(axum::body::Bytes::from(vec![i]))),
        );
        let (parked, active) = tokio::join!(biased;
            flights.open(1, deadline, |_| async move { Ok(media(Body::from_stream(chunks))) }),
            flights.open(1, deadline, |_| async { panic!("duplicate") }),
        );
        let bytes = tokio::time::timeout(
            Duration::from_secs(2),
            axum::body::to_bytes(active.expect("active").1, 64),
        )
        .await
        .expect("active reader progresses")
        .expect("complete body");
        assert_eq!(bytes.as_ref(), (0..64u8).collect::<Vec<_>>());
        let error = axum::body::to_bytes(parked.expect("parked").1, 64)
            .await
            .expect_err("lag is explicit");
        assert!(error.to_string().contains("joined reader stalled"));
    }
    #[tokio::test]
    async fn channel_last_reader_cancels_parked_body() {
        let flights = Joining::<u32, ((), Body)>::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        let cancelled = CancellationToken::new();
        let guard = cancelled.clone().drop_guard();
        let stream = futures_util::stream::once(async move {
            let _guard = guard;
            std::future::pending::<Result<axum::body::Bytes, std::io::Error>>().await
        });
        let (a, b) = tokio::join!(biased;flights.open(1,deadline,|_| async move{Ok(media(Body::from_stream(stream)))}),flights.open(1,deadline,|_| async{panic!("duplicate")}));
        drop(a.expect("first reader"));
        tokio::task::yield_now().await;
        assert!(!cancelled.is_cancelled());
        drop(b.expect("second reader"));
        tokio::time::timeout(Duration::from_secs(1), cancelled.cancelled())
            .await
            .expect("body dropped");
    }
}
