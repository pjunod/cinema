//! Receiver-side accounting for an authenticated Source response.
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

/// Report only bytes handed downstream. The callback runs exactly once,
/// including when the consumer disappears while waiting for the next frame.
/// The incoming owner still enforces its framing and transport bounds.
pub fn relay_body(
    incoming: Body,
    _bounds: BodyBounds,
    on_complete: impl FnOnce(BodyReceipt) + Send + 'static,
) -> Body {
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
    Body::from_stream(futures_util::stream::unfold(
        Some((incoming, meter)),
        |state| async move {
            let (mut incoming, mut meter) = state?;
            let Some(frame) = incoming.frame().await else {
                meter.receipt.complete = true;
                return None;
            };
            let bytes = match frame {
                Ok(frame) => match frame.into_data() {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        return Some((Err(std::io::Error::other("sharing body trailers")), None))
                    }
                },
                Err(error) => return Some((Err(std::io::Error::other(error)), None)),
            };
            if !bytes.is_empty() {
                let now = Instant::now();
                if meter.receipt.bytes == 0 {
                    meter.receipt.first_byte_at = now;
                }
                meter.receipt.last_byte_at = now;
                meter.receipt.bytes += bytes.len() as u64;
            }
            Some((Ok(bytes), Some((incoming, meter))))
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
