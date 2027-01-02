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
    pub async fn open(
        &self,
        key: K,
        deadline: Instant,
        open: impl Future<Output = Answer<T>> + Send + 'static,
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
                    _cancel: stop.clone().drop_guard(),
                    waiters: Mutex::new(Some(vec![tx.expect("leader")])),
                });
                all.push(Arc::downgrade(&entry));
                (entry, Some(stop))
            }
        };
        if let Some(stop) = leader {
            let weak = Arc::downgrade(&pending);
            tokio::spawn(async move {
                let result = tokio::select! {
                    biased;
                    ()=stop.cancelled()=>return,
                    result=tokio::time::timeout_at(deadline.into(),open)=>result.unwrap_or(Err(ReceiverStartError::ResourceBusy{retry_after_secs:1})),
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
        let result = tokio::time::timeout_at(deadline.into(), rx).await;
        drop(pending);
        result
            .map_err(|_| ReceiverStartError::ResourceBusy {
                retry_after_secs: 1,
            })?
            .map_err(|_| ReceiverStartError::PeerUnavailable)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn media(body: Body) -> ((), Body) {
        ((), body)
    }
    #[tokio::test]
    async fn channel_joins_one_open_and_cancels_only_after_last_waiter() {
        let flights = Joining::<u32, ((), Body)>::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        let cancelled = CancellationToken::new();
        let guard = cancelled.clone().drop_guard();
        let mut first = Box::pin(flights.open(1, deadline, async move {
            let _guard = guard;
            std::future::pending().await
        }));
        assert!(futures_util::poll!(&mut first).is_pending());
        let mut second = Box::pin(flights.open(1, deadline, async { panic!("second dial") }));
        assert!(futures_util::poll!(&mut second).is_pending());
        drop(first);
        tokio::task::yield_now().await;
        assert!(!cancelled.is_cancelled());
        drop(second);
        tokio::time::timeout(Duration::from_secs(1), cancelled.cancelled())
            .await
            .expect("upstream dropped");
        let (a, b) = tokio::join!(biased;flights.open(1,deadline,async{Ok(media(Body::from("data")))}),flights.open(1,deadline,async{panic!("duplicate")}));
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
            flights.open(key(12), deadline, async move { Ok(media(interrupted)) }),
            flights.open(key(12), deadline, async { panic!("duplicate open") }),
            flights.open(key(20), deadline, async { Ok(media(Body::from("next"))) }),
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
            flights.open(1, deadline, async move { Ok(media(Body::from_stream(chunks))) }),
            flights.open(1, deadline, async { panic!("duplicate") }),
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
        let (a, b) = tokio::join!(biased;flights.open(1,deadline,async move{Ok(media(Body::from_stream(stream)))}),flights.open(1,deadline,async{panic!("duplicate")}));
        drop(a.expect("first reader"));
        tokio::task::yield_now().await;
        assert!(!cancelled.is_cancelled());
        drop(b.expect("second reader"));
        tokio::time::timeout(Duration::from_secs(1), cancelled.cancelled())
            .await
            .expect("body dropped");
    }
}
