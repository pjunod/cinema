//! Receiver-side accounting for an authenticated Source response.
//!
//! Pass the channel's per-request owner and verified Content-Length through
//! [owned_body] before calling [relay_body]. The driver keeps its own guard
//! through socket closure. Forwarders leave framing to reqwest and keep the
//! accepted writer's custody independent of the request admission permit.
use axum::body::Body;
use http_body_util::BodyExt;
use std::time::Duration;
use tokio::time::Instant;

#[derive(Clone, Copy, Debug)]
pub struct BodyBounds {
    /// The caller bounds the exchange through receipt of the head with this
    /// deadline. A body may be polled long after that exchange finishes.
    pub head_deadline: Instant,
    pub idle: Duration,
}

#[derive(Clone, Copy, Debug)]
pub struct BodyReceipt {
    pub bytes: u64,
    /// For an empty or unpolled body both instants equal construction time.
    pub first_byte_at: Instant,
    pub last_byte_at: Instant,
    pub complete: bool,
}

struct Meter<F: FnOnce(BodyReceipt)> {
    receipt: BodyReceipt,
    finish: Option<F>,
}

impl<F: FnOnce(BodyReceipt)> Drop for Meter<F> {
    fn drop(&mut self) {
        if let Some(finish) = self.finish.take() {
            finish(self.receipt);
        }
    }
}

/// Retain the connection (or cluster custody) until the body drops. Attach
/// the authenticated length independently of transport framing.
pub fn owned_body<O: Send + Unpin + 'static>(
    owner: O,
    incoming: Body,
    length: Option<u64>,
) -> Body {
    struct Owned<O> {
        _owner: O,
        incoming: Body,
        remaining: Option<u64>,
    }
    impl<O: Unpin> hyper::body::Body for Owned<O> {
        type Data = axum::body::Bytes;
        type Error = axum::Error;
        fn size_hint(&self) -> hyper::body::SizeHint {
            self.remaining
                .map(hyper::body::SizeHint::with_exact)
                .unwrap_or_default()
        }
        fn poll_frame(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
            let poll = std::pin::Pin::new(&mut self.incoming).poll_frame(cx);
            if let std::task::Poll::Ready(Some(Ok(frame))) = &poll {
                if let (Some(bytes), Some(remaining)) = (frame.data_ref(), self.remaining.as_mut())
                {
                    *remaining = remaining.saturating_sub(bytes.len() as u64);
                }
            }
            poll
        }
    }
    Body::new(Owned {
        _owner: owner,
        incoming,
        remaining: length,
    })
}

#[derive(Debug)]
pub(super) struct Interrupted;
impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("shared media connection interrupted")
    }
}
impl std::error::Error for Interrupted {}

/// The head deadline is checked at handoff, never against downstream demand.
/// Each read has a fresh silence budget. Empty frames cannot buy more time.
pub fn relay_body(
    incoming: Body,
    bounds: BodyBounds,
    on_complete: impl FnOnce(BodyReceipt) + Send + 'static,
) -> Body {
    use axum::body::Bytes;
    use hyper::body::Body as _;
    let now = Instant::now();
    let meter = Meter {
        receipt: BodyReceipt {
            bytes: 0,
            first_byte_at: now,
            last_byte_at: now,
            complete: false,
        },
        finish: Some(on_complete),
    };
    let expected = incoming.size_hint().exact();
    let late = now >= bounds.head_deadline;
    Body::from_stream(futures_util::stream::try_unfold(
        (incoming, meter, Bytes::new()),
        move |(mut incoming, mut meter, mut pending)| async move {
            if late {
                return Err(axum::Error::new(std::io::Error::other(
                    "sharing head deadline",
                )));
            }
            // A length-delimited downstream may drop immediately after its
            // final frame. If it polls again, require clean EOF or fail closed.
            meter.receipt.complete = false;
            let until = Instant::now() + bounds.idle;
            while pending.is_empty() {
                if Instant::now() >= until {
                    return Err(axum::Error::new(std::io::Error::other("sharing body idle")));
                }
                match tokio::time::timeout_at(until, incoming.frame()).await {
                    Ok(Some(Ok(frame))) => {
                        pending = frame.into_data().map_err(|_| {
                            axum::Error::new(std::io::Error::other("sharing body trailers"))
                        })?;
                        if expected
                            .is_some_and(|len| pending.len() as u64 > len - meter.receipt.bytes)
                        {
                            return Err(axum::Error::new(std::io::Error::other(
                                "sharing body length",
                            )));
                        }
                        if pending.is_empty() {
                            tokio::task::yield_now().await;
                        }
                    }
                    Ok(None) if expected.is_none_or(|len| len == meter.receipt.bytes) => {
                        meter.receipt.complete = true;
                        drop(meter);
                        return Ok(None);
                    }
                    Ok(None | Some(Err(_))) => return Err(axum::Error::new(Interrupted)),
                    Err(_) => {
                        return Err(axum::Error::new(std::io::Error::other("sharing body idle")))
                    }
                }
            }
            let bytes = pending.split_to(pending.len().min(64 * 1024));
            let now = Instant::now();
            if meter.receipt.bytes == 0 {
                meter.receipt.first_byte_at = now;
            }
            meter.receipt.last_byte_at = now;
            meter.receipt.bytes += bytes.len() as u64;
            meter.receipt.complete = expected == Some(meter.receipt.bytes);
            Ok(Some((bytes, (incoming, meter, pending))))
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(body: Body) -> (Body, tokio::sync::oneshot::Receiver<BodyReceipt>) {
        let (send, receive) = tokio::sync::oneshot::channel();
        let bounds = BodyBounds {
            head_deadline: Instant::now() + Duration::from_secs(30),
            idle: Duration::from_secs(30),
        };
        (
            relay_body(body, bounds, move |receipt| {
                send.send(receipt).expect("receipt listener");
            }),
            receive,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn shared_body_counts_delivered_frames_and_only_progress_extends_idle() {
        let (mut body, done) = measured(Body::from("exact"));
        tokio::time::advance(Duration::from_secs(301)).await;
        body.frame().await.expect("frame").expect("on-time head");
        drop(body);
        assert!(done.await.expect("receipt").complete);

        let empty = futures_util::stream::unfold((), |()| async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Some((Ok::<_, std::io::Error>(axum::body::Bytes::new()), ()))
        });
        let (body, done) = measured(Body::from_stream(empty));
        let started = Instant::now();
        assert!(body.collect().await.is_err());
        assert!(started.elapsed() < Duration::from_secs(31));
        let receipt = done.await.expect("receipt");
        assert!(!receipt.complete);
        assert_eq!(receipt.bytes, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn shared_body_receipt_distinguishes_eof_error_and_cancellation() {
        let (mut body, done) = measured(Body::from_stream(futures_util::stream::iter([
            Ok::<_, std::io::Error>("one"),
            Ok("two"),
        ])));
        let first = Instant::now();
        body.frame().await.expect("frame").expect("data");
        tokio::time::advance(Duration::from_secs(2)).await;
        body.frame().await.expect("frame").expect("data");
        assert!(body.frame().await.is_none());
        let receipt = done.await.expect("body receipt");
        assert!(receipt.complete);
        assert_eq!(receipt.bytes, 6);
        assert_eq!(receipt.first_byte_at, first);
        assert_eq!(receipt.last_byte_at, Instant::now());

        let (body, done) = measured(Body::from_stream(futures_util::stream::iter([
            Ok("abc"),
            Err(std::io::Error::other("cut")),
        ])));
        assert!(body.collect().await.is_err());
        let receipt = done.await.expect("body receipt");
        assert!(!receipt.complete);
        assert_eq!(receipt.bytes, 3);

        let (body, done) = measured(Body::from("unread"));
        drop(body);
        let receipt = done.await.expect("body receipt");
        assert!(!receipt.complete);
        assert_eq!(receipt.bytes, 0);
    }
}
