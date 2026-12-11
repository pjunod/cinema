//! The process-wide 30-second media-I/O observation window: storage-read
//! latency, delivered and peer byte rates, and relay-ingress waits. A leaf:
//! writers (telemetry, media_sessions, transcode responses, the relay pump)
//! record here; media_pool reads it into its worker offers.

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::Duration;

/// Recent observations, never capacity certificates. No sample is unknown,
/// and each fixed 30-second window expires without background probing.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct MediaIoObservation {
    pub storage_read_micros: Option<u64>,
    pub delivered_bytes_per_second: Option<u64>,
    pub peer_bytes_per_second: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_ingress: Option<RelayIngressObservation>,
}

/// The two waits inside the bounded ingress body pump. These observations
/// describe local relay responses, never capacity of a worker or network link.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RelayIngressObservation {
    pub downstream_queue: RelayWaitObservation,
    pub upstream_body: RelayWaitObservation,
    pub body_bytes_handed_to_http: u64,
    pub network_capacity_bytes_per_second: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RelayWaitObservation {
    pub waits: u64,
    pub waited_micros: u64,
    pub no_progress_deadlines: u64,
}

#[derive(Clone, Copy)]
pub(crate) enum RelayIngressLeg {
    DownstreamQueue,
    UpstreamBody,
}

impl RelayIngressObservation {
    pub(crate) fn record_wait(
        &mut self,
        leg: RelayIngressLeg,
        waited: Option<Duration>,
        no_progress: bool,
    ) {
        let event = match leg {
            RelayIngressLeg::DownstreamQueue => &mut self.downstream_queue,
            RelayIngressLeg::UpstreamBody => &mut self.upstream_body,
        };
        if let Some(elapsed) = waited {
            event.waits = event.waits.saturating_add(1);
            event.waited_micros = event
                .waited_micros
                .saturating_add(u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX));
        }
        if no_progress {
            event.no_progress_deadlines = event.no_progress_deadlines.saturating_add(1);
        }
    }
}

struct IoWindow {
    started: std::time::Instant,
    reads: u64,
    read_micros: u64,
    delivered: u64,
    peer: u64,
    relay_ingress: RelayIngressObservation,
}
impl Default for IoWindow {
    fn default() -> Self {
        Self {
            started: std::time::Instant::now(),
            reads: 0,
            read_micros: 0,
            delivered: 0,
            peer: 0,
            relay_ingress: RelayIngressObservation::default(),
        }
    }
}
static MEDIA_IO: std::sync::LazyLock<Mutex<IoWindow>> =
    std::sync::LazyLock::new(|| Mutex::new(IoWindow::default()));
fn active_media_io_window() -> std::sync::MutexGuard<'static, IoWindow> {
    let mut window = MEDIA_IO
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if window.started.elapsed() >= Duration::from_secs(30) {
        *window = IoWindow::default();
    }
    window
}

pub(crate) fn observe_relay_ingress_wait(
    leg: RelayIngressLeg,
    waited: Option<Duration>,
    no_progress: bool,
) {
    if waited.is_some() || no_progress {
        active_media_io_window()
            .relay_ingress
            .record_wait(leg, waited, no_progress);
    }
}

pub(crate) fn observe_relay_http_handoff(bytes: u64) {
    if bytes > 0 {
        let mut window = active_media_io_window();
        let observation = &mut window.relay_ingress;
        observation.body_bytes_handed_to_http =
            observation.body_bytes_handed_to_http.saturating_add(bytes);
    }
}

pub(crate) fn observe_media_io(delivered: u64, peer: u64, storage_read: Option<Duration>) {
    let mut window = active_media_io_window();
    window.delivered = window.delivered.saturating_add(delivered);
    window.peer = window.peer.saturating_add(peer);
    if let Some(elapsed) = storage_read {
        window.reads = window.reads.saturating_add(1);
        window.read_micros = window
            .read_micros
            .saturating_add(elapsed.as_micros().min(u64::MAX as u128) as u64);
    }
}
pub(crate) fn media_io_observation() -> MediaIoObservation {
    let window = MEDIA_IO
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let elapsed = window.started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    if elapsed >= 30_000 {
        return MediaIoObservation::default();
    }
    let rate = |bytes: u64| {
        (elapsed >= 1500 && bytes > 0).then(|| bytes.saturating_mul(1000) / elapsed.max(1))
    };
    MediaIoObservation {
        storage_read_micros: (window.reads > 0).then(|| window.read_micros / window.reads.max(1)),
        delivered_bytes_per_second: rate(window.delivered),
        peer_bytes_per_second: rate(window.peer),
        relay_ingress: (window.relay_ingress != RelayIngressObservation::default())
            .then_some(window.relay_ingress),
    }
}
