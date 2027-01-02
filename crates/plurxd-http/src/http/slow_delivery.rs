//! Says why a video piece reached a device slower than it plays.
//!
//! A player that gets its pieces slower than they play runs dry, and the
//! server used to leave no trace of it: the segment was ready, the response
//! completed, and nothing said whether the network or the device held it up.
//! The body wrapper every response already has ([`super::MeasuredBody`]) times
//! the piece here, and a slow one is logged with the device's address and what
//! the kernel knew about its connection.
//!
//! Only time the *connection* took counts. While the body itself had nothing
//! ready (storage, a producer, a relay from another node) the clock stops,
//! because that is not the device's link and has its own reporting.
//!
//! What this cannot see: the clock stops when the last bytes enter the socket's
//! send buffer, however slowly they then leave it.

use std::net::IpAddr;
use std::sync::LazyLock;
use std::time::Duration;

use axum::response::Response;
use tokio::time::Instant;

use super::AccessLineThrottle;
use crate::connection_link::{TcpLink, TcpSample};
use crate::media_sessions::PLAYING_TIME_HEADER;

/// Allowed when the piece's own playing time is not known here: an init has
/// none, and neither a title shared from another server nor a node still
/// running an older version says.
const UNKNOWN_PLAYING_TIME: Duration = Duration::from_secs(6);
/// A short byte range plays for almost no time; do not call it slow for one
/// ordinary round trip.
const SHORTEST_ALLOWANCE: Duration = Duration::from_secs(1);

/// At most one line a second. The bounded log ring is the only log the
/// product can show, and slow pieces must not evict everything else in it.
static SLOW_PIECE_LINES: LazyLock<AccessLineThrottle> = LazyLock::new(AccessLineThrottle::default);

/// Marks a response as a video piece on its way to a device.
#[derive(Clone)]
struct VideoPiece {
    session: String,
    object: String,
}

/// Record how long the `len` bytes of a `total`-byte segment play for.
pub(super) fn note_playing_time(
    response: &mut Response,
    segment_ms: Option<u64>,
    len: u64,
    total: u64,
) {
    let Some(segment_ms) = segment_ms.filter(|_| total > 0) else {
        return;
    };
    let share = u128::from(segment_ms) * u128::from(len.min(total)) / u128::from(total);
    let share = u64::try_from(share).unwrap_or(u64::MAX);
    response
        .headers_mut()
        .insert(PLAYING_TIME_HEADER, share.into());
}

/// What [`note_playing_time`] recorded, here or on the node that answered.
pub(super) fn playing_time_ms(response: &Response) -> Option<u64> {
    response
        .headers()
        .get(PLAYING_TIME_HEADER)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

/// Called by the handlers a device fetches pieces from, and by none that
/// answers another server.
pub(super) fn mark(mut response: Response, session: &str, object: &str) -> Response {
    if response.status().is_success() {
        response.extensions_mut().insert(VideoPiece {
            session: crate::transcode::session_log_id(session),
            object: object.to_owned(),
        });
    }
    response
}

#[cfg(test)]
pub(super) fn marked(response: &Response) -> Option<(String, Option<Duration>)> {
    let piece = response.extensions().get::<VideoPiece>()?;
    let time = playing_time_ms(response).map(Duration::from_millis);
    Some((piece.object.clone(), time))
}

/// Who is on the other end of a request, read before the handler consumes it.
#[derive(Clone)]
pub(super) struct Device {
    /// The device itself, past any trusted proxy.
    pub(super) address: IpAddr,
    /// The socket's own peer, which the TCP figures describe.
    pub(super) peer: Option<IpAddr>,
    pub(super) link: Option<TcpLink>,
}

/// Times one piece. Held by the response body.
pub(super) struct DeliveryWatch {
    piece: VideoPiece,
    device: Device,
    allowance: Duration,
    started: Instant,
    opening: Option<TcpSample>,
    source_waiting_since: Option<Instant>,
    source_wait: Duration,
    lines: &'static AccessLineThrottle,
}

impl DeliveryWatch {
    pub(super) fn begin(response: &mut Response, device: Option<Device>) -> Option<Self> {
        let piece = response.extensions_mut().remove::<VideoPiece>()?;
        let playing_time = playing_time_ms(response).map(Duration::from_millis);
        response.headers_mut().remove(PLAYING_TIME_HEADER);
        let device = device?;
        Some(Self {
            opening: device.link.as_ref().and_then(TcpLink::sample),
            piece,
            device,
            allowance: playing_time
                .map_or(UNKNOWN_PLAYING_TIME, |time| time.max(SHORTEST_ALLOWANCE)),
            started: Instant::now(),
            source_waiting_since: None,
            source_wait: Duration::ZERO,
            lines: &SLOW_PIECE_LINES,
        })
    }

    /// The body was asked for bytes and had none.
    pub(super) fn source_pending(&mut self) {
        self.source_waiting_since.get_or_insert_with(Instant::now);
    }

    pub(super) fn source_ready(&mut self) {
        if let Some(since) = self.source_waiting_since.take() {
            self.source_wait += since.elapsed();
        }
    }

    pub(super) fn finish(mut self, delivered: u64, expected: Option<u64>, complete: bool) {
        self.source_ready();
        let elapsed = self.started.elapsed();
        let connection = elapsed.saturating_sub(self.source_wait);
        if connection < self.allowance {
            return;
        }
        let Some(also_suppressed) = self.lines.admit(0) else {
            return;
        };
        let closing = self.device.link.as_ref().and_then(TcpLink::sample);
        let tcp = closing.map(|closing| TcpReport::between(self.opening, closing, elapsed));
        tracing::warn!(
            target: "plurxd::http::hls",
            session = %self.piece.session,
            object = %self.piece.object,
            device = %self.device.address.to_canonical(),
            peer = self.device.peer.map(|peer| tracing::field::display(peer.to_canonical())),
            complete,
            delivered_bytes = delivered,
            expected_bytes = expected,
            allowed_ms = millis(self.allowance),
            connection_ms = millis(connection),
            source_wait_ms = millis(self.source_wait),
            taken_kbps = kbps(delivered, connection),
            acknowledged_kbps = tcp.map(|tcp| tcp.acknowledged_kbps),
            tcp_delivery_kbps = tcp.map(|tcp| tcp.delivery_kbps),
            rtt_ms = tcp.map(|tcp| tcp.rtt_ms),
            min_rtt_ms = tcp.map(|tcp| tcp.min_rtt_ms),
            sent_packets = tcp.map(|tcp| tcp.sent_segments),
            resent_packets = tcp.map(|tcp| tcp.resent_segments),
            receive_window_limited_ms = tcp.map(|tcp| tcp.receiver_limited_ms),
            unsent_bytes = tcp.map(|tcp| tcp.unsent_bytes),
            congestion_window = tcp.map(|tcp| tcp.congestion_window),
            also_suppressed,
            "a video piece reached the device slower than it plays"
        );
    }
}

/// What the connection did while the piece was going out. Counters are the
/// difference between two samples; on HTTP/2 they include whatever else the
/// connection carried meanwhile.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TcpReport {
    acknowledged_kbps: u64,
    delivery_kbps: u64,
    rtt_ms: f64,
    min_rtt_ms: f64,
    sent_segments: u32,
    resent_segments: u32,
    receiver_limited_ms: u64,
    unsent_bytes: u32,
    congestion_window: u32,
}

impl TcpReport {
    fn between(opening: Option<TcpSample>, closing: TcpSample, elapsed: Duration) -> Self {
        let opening = opening.unwrap_or_default();
        Self {
            acknowledged_kbps: kbps(
                closing.acked_bytes.saturating_sub(opening.acked_bytes),
                elapsed,
            ),
            delivery_kbps: kbps(closing.delivery_rate, Duration::from_secs(1)),
            rtt_ms: f64::from(closing.rtt_us) / 1_000.0,
            min_rtt_ms: f64::from(closing.min_rtt_us) / 1_000.0,
            // 32-bit in the kernel, so they wrap on a long-lived connection.
            sent_segments: closing.sent_segments.wrapping_sub(opening.sent_segments),
            resent_segments: closing
                .resent_segments
                .wrapping_sub(opening.resent_segments),
            receiver_limited_ms: closing
                .receiver_limited_us
                .saturating_sub(opening.receiver_limited_us)
                / 1_000,
            unsent_bytes: closing.unsent_bytes,
            congestion_window: closing.congestion_window,
        }
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Bits per millisecond, which is kilobits per second.
fn kbps(bytes: u64, over: Duration) -> u64 {
    let rate = u128::from(bytes) * 8 / over.as_millis().max(1);
    u64::try_from(rate).unwrap_or(u64::MAX)
}

#[cfg(test)]
#[path = "slow_delivery_tests.rs"]
mod tests;
