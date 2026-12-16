//! The recording engine: one transport per channel, one sink per recording.
//!
//! The live path opens exactly one tuner GET per session and pumps the
//! response into FFmpeg's stdin. A capture is the same open and the same
//! prefix probe with the pump's sink replaced by a fan-out to files — no
//! encoder, no FFmpeg process. HDHomeRun's `/auto/v{n}` is already a
//! single-programme MPEG-TS and the finite-media path already opens a `.ts`,
//! so the bytes the tuner sends are the bytes that land on disk.
//!
//! Three shapes carry the whole design:
//!
//! - A **transport** is one tuner GET on one channel. It counts against the
//!   tuner limit.
//! - A **sink** is one recording's file, with its own capture window. Several
//!   sinks share a transport when their windows meet, which is how the 8:30
//!   programme's tail padding and the 9:00 programme's head padding cost one
//!   tuner and produce two files. A sink costs no tuner.
//! - An **attempt** is one file: `<base>.a1.part`, `<base>.a2.part`. A capture
//!   that loses its worker — a restart, an owner handoff, a stalled tuner —
//!   resumes into a *new* file, so a fenced old process that is still draining
//!   can never write into the bytes the new attempt is writing. Finishing
//!   concatenates them in order and the gap is recorded rather than hidden.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use plurx_core::dvr::{
    recording_basename, recording_folder, DvrEventInput, DvrInsertOutcome, DvrKeepMode, DvrOrigin,
    DvrRecording, DvrState, DvrStatePatch, DvrTransition, DVR_ATTEMPTS_MAX, DVR_EVENT_PRUNE_BATCH,
    DVR_EVENT_RETENTION_MS, DVR_MIN_USEFUL_S, DVR_SCHEDULE_DAYS_MAX,
};
use plurx_core::process::observation::{Metric, UnknownReason};
use plurx_core::resource_observation::{ServiceUnit, ServiceWindow, WorkPhase, WorkSample};
use plurx_core::scan::TargetError;
use plurx_core::store::{AppliedView, Store};
use tokio_util::sync::CancellationToken;

pub(crate) mod capture_owner;
pub mod guide_rows;
use capture_owner::{CaptureLease, JoinState, OriginalTask};

use super::schedule;
use super::{
    collect_live_prefix, open_tuner_stream, pinned_url, probe_live_source, unix_seconds, DvrConfig,
    GuideWindow, LiveTunerInput, LiveTvChannel, LiveTvConfig, LiveTvError, LiveTvManager,
    LiveTvMetrics, TUNER_READ_TIMEOUT,
};
use crate::live_tv_delivery::LiveSourceFacts;

/// How often the owner re-reads the world. Fast enough that a capture starts
/// within a quarter of a minute of its padding, slow enough that it is not a
/// poll loop on the replicated Store.
pub(crate) const DVR_TICK: std::time::Duration = std::time::Duration::from_secs(15);
/// How often a sink's byte count reaches the row, so the Activity page can
/// show a rising number without a write per chunk.
const DVR_PROGRESS_INTERVAL_MS: i64 = 30_000;
/// Retention is an hourly sweep, not a per-tick one: it reads every rule's
/// recordings and deletes files, and neither is work worth doing 240 times an
/// hour.
const DVR_RETENTION_INTERVAL_S: i64 = 3600;
/// How long a spent reminder is kept before it is swept. Long enough that a
/// viewer can still see what fired yesterday, short enough that it never
/// becomes the reason they cannot set another one.
const REMINDER_RETENTION_S: i64 = 7 * 24 * 3600;
/// How long after a capture finishes the library sweep keeps offering it to
/// the scanner. Past this, a row that still has no item is one the scan cannot
/// place, and repeating the request cannot change that.
const UNLINKED_SCAN_WINDOW_S: i64 = 24 * 3600;
const DVR_WRITE_RATE_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);
pub const DVR_OBSERVATIONS_MAX: usize = 64;
/// About 3.3 seconds of a 19.4 Mbit/s ATSC 1.0 multiplex. One stalled disk
/// costs this much memory, then only that sink ends its current attempt.
pub const DVR_SINK_QUEUE_BYTES: u64 = 8 * 1024 * 1024;
/// The byte bound is authoritative; this second bound stops a pathological
/// stream of tiny chunks from allocating an unbounded number of queue nodes.
const DVR_SINK_QUEUE_CHUNKS: usize = 512;

/// A viewer's queue: about 1.6 s of a 19.4 Mbit/s multiplex. Smaller than a
/// recording's because the consumer is FFmpeg reading its own stdin, the fast
/// path; a queue this deep that is still full means that FFmpeg has stopped,
/// and evicting it now is what keeps its siblings and the tuner read moving.
///
/// Measured from where the viewer started. A viewer attached when the fan-out
/// starts is handed the held opening prefix — up to `SOURCE_PREFIX_BYTES`,
/// about three seconds of a full-rate multiplex and more than this whole
/// queue. The limit includes that held input plus 4 MiB of additional
/// backlog, with at most two partially used blocks per viewer.
pub(crate) const VIEWER_QUEUE_BYTES: u64 = 4 * 1024 * 1024;
/// Bound queue metadata by packing pending fragments into these blocks.
const VIEWER_QUEUE_BLOCK_BYTES: usize = 16 * 1024;
/// Viewers one transport may feed. A household does not reach it; it exists
/// so the memory a transport can hold in viewer queues is a number
/// (16 times one viewer's limit), independent of how many starts arrive.
pub(crate) const MAX_CONSUMERS_PER_TRANSPORT: usize = 16;
/// Set in `DvrTransport::seats` once the fan-out has found nothing that wants
/// the transport: from then on no consumer may reserve a seat on it, which is
/// what makes "the last detach releases the tuner" race-free against a start
/// that is joining at the same moment.
const SEATS_RETIRED: usize = 1 << (usize::BITS - 1);

/// How far the transport's own probe has got. Viewers plan from it and
/// wait for it; recordings do not need it and never wait.
#[derive(Clone, Debug)]
pub(crate) enum TransportProbe {
    Pending,
    Ready(Box<LiveSourceFacts>),
    Failed(LiveTvError),
}

/// The newest probe of a transport's bytes (plan L-03 §2.4 D1, D5). The first
/// is of the opening prefix; each later one is of a sample the running
/// fan-out takes from the live edge because a viewer asked for newer facts.
#[derive(Clone, Debug)]
pub(crate) struct ProbePublication {
    /// Which sample these facts describe: 1 is the opening prefix, and each
    /// re-probe's sample takes the next number when its collection starts.
    pub(crate) epoch: u64,
    pub(crate) probe: TransportProbe,
    /// When these facts were published, for their age.
    pub(crate) at: tokio::time::Instant,
    /// The worker has ended: nothing will be published again.
    pub(crate) ended: bool,
}

/// Facts older than this are re-probed from the live edge before a viewer
/// plans from them. A broadcast changes format at programme boundaries and a
/// recording keeps its transport open for hours. The joiner's own input check
/// (`input_contradicts_plan` in the session) is what guarantees a plan matches
/// its bytes; this bound keeps that check from failing joins into a long
/// recording on facts from its first minute.
pub(crate) const TRANSPORT_FACTS_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(60);

/// Who asked for a transport first. Only used to count a recording's
/// transport against the recording reserve in the moment between its
/// reservation and its first sink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransportOrigin {
    Viewer,
    Recording,
}

type TransportWorkerTask = OriginalTask<Result<(), LiveTvError>>;

/// One tuner GET on one channel of one device, feeding every recording sink
/// and every live viewer on it (plan L-03 §3.1).
///
/// The name predates viewers sharing it. The plan renames it `LiveTransport`,
/// keyed by `(device_id, channel_id)`, in its own module; M1 kept the name,
/// the module and the `channel_id` key, and checks the device on join
/// (`same_tuner`). That is a recorded deviation from the plan, not something
/// it left optional.
pub(crate) struct DvrTransport {
    pub(crate) channel: LiveTvChannel,
    /// The tuner configuration generation this transport opened under. A viewer
    /// may join across it (§2.4 D7, option (b)): the bytes do not depend on
    /// any generation-scoped setting except the device, which is checked
    /// separately below.
    pub(crate) generation: i64,
    /// The serving-fence generation. Checked on every chunk, so a transport
    /// whose node has lost authority closes its files within one read timeout
    /// rather than writing into a file another owner may already be writing.
    pub(crate) owner_serving_generation: u64,
    /// The device this GET went to: its reported id (empty when the opener
    /// did not know it) and the address it was opened on. A join requires
    /// both to match what the joiner would itself open.
    pub(crate) device_id: String,
    pub(crate) address: std::net::Ipv4Addr,
    pub(crate) origin: TransportOrigin,
    pub(crate) cancel: CancellationToken,
    pub(crate) delivered: Arc<AtomicU64>,
    pub(crate) sinks: std::sync::Mutex<Vec<Arc<DvrSink>>>,
    pub(crate) viewers: std::sync::Mutex<Vec<Arc<ViewerConsumer>>>,
    /// Consumers admitted but not yet attached (a viewer building its FFmpeg,
    /// a recording opening its file), plus `SEATS_RETIRED` once retired.
    seats: AtomicUsize,
    consumers_changed: tokio::sync::Notify,
    worker: std::sync::Mutex<Option<std::sync::Weak<TransportWorkerTask>>>,
    #[cfg(target_os = "linux")]
    probe_owner: std::sync::Mutex<Option<OriginalTask<()>>>,
    /// What the prefix probe saw, for every sidecar this transport writes.
    pub(crate) source: std::sync::Mutex<Option<LiveSourceFacts>>,
    probe: tokio::sync::watch::Sender<ProbePublication>,
    /// The highest sample epoch whose collection has started (1 is the
    /// opening prefix). Only the fan-out advances it.
    sampled: AtomicU64,
    /// A viewer needs facts from a sample numbered at least this, because the
    /// published ones failed, went stale or grew old. The fan-out starts a
    /// sample of the live edge when this exceeds `sampled`.
    reprobe_wanted: AtomicU64,
    /// Facts from samples numbered up to this no longer describe the mux: a
    /// viewer's FFmpeg saw the broadcast change format, or opened an input
    /// that contradicts the facts it planned from (§2.4 D5). Stale facts are
    /// never planned from and never offered; the next viewer re-probes.
    stale_through: AtomicU64,
    /// Why the worker ended, for the viewers whose feed it closed.
    terminal: std::sync::Mutex<Option<LiveTvError>>,
    /// Fired once the transport is out of the registry and its worker —
    /// which owns the tuner response — has been joined.
    closed: CancellationToken,
    /// Where the prefix probe writes its sample.
    pub(crate) scratch: PathBuf,
    metrics: std::sync::Weak<LiveTvMetrics>,
    /// A warm opening (plan L-02 §3.3): the opener already planned from
    /// cached facts, so the fan-out feeds it from the first byte instead of
    /// holding a prefix, and probes the opening sample beside the feed as
    /// verification. Set before the worker starts; never changes after.
    warm_opening: AtomicBool,
    /// A warm opening's opener, by capability, until it has attached or given
    /// its seat back. Joiners wait for the opening sample's probe, and on a
    /// warm opening only the running fan-out collects that sample, so once
    /// the opener is gone without attaching the fan-out must run without it
    /// (see `await_first_consumer`).
    warm_opener: std::sync::Mutex<Option<String>>,
    /// The probe of the opening sample (epoch 1), kept apart from the newest
    /// publication so a warm opener reads the verdict on *this tune's first
    /// bytes* even if a later re-probe has already replaced it.
    opening: std::sync::Mutex<Option<Result<LiveSourceFacts, LiveTvError>>>,
}

struct CaptureSeat<'a> {
    manager: &'a LiveTvManager,
    transport: Arc<DvrTransport>,
    opened: bool,
    armed: bool,
}
impl CaptureSeat<'_> {
    fn commit(mut self) {
        self.transport.release_seat();
        self.armed = false;
    }
}
impl Drop for CaptureSeat<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.transport.release_seat();
            if self.opened {
                self.manager.abandon_unstarted_transport(&self.transport);
            }
        }
    }
}

pub(crate) struct TransportInit {
    pub(crate) channel: LiveTvChannel,
    pub(crate) generation: i64,
    pub(crate) owner_serving_generation: u64,
    pub(crate) device_id: String,
    pub(crate) address: std::net::Ipv4Addr,
    pub(crate) origin: TransportOrigin,
    pub(crate) scratch: PathBuf,
    pub(crate) metrics: Arc<LiveTvMetrics>,
    /// Seats reserved at creation: the opener's own.
    pub(crate) seats: usize,
}

impl DvrTransport {
    pub(crate) fn new(init: TransportInit) -> Arc<Self> {
        Arc::new(Self {
            channel: init.channel,
            generation: init.generation,
            owner_serving_generation: init.owner_serving_generation,
            device_id: init.device_id,
            address: init.address,
            origin: init.origin,
            cancel: CancellationToken::new(),
            delivered: Arc::new(AtomicU64::new(0)),
            sinks: std::sync::Mutex::new(Vec::new()),
            viewers: std::sync::Mutex::new(Vec::new()),
            seats: AtomicUsize::new(init.seats),
            consumers_changed: tokio::sync::Notify::new(),
            worker: std::sync::Mutex::new(None),
            #[cfg(target_os = "linux")]
            probe_owner: std::sync::Mutex::new(None),
            source: std::sync::Mutex::new(None),
            probe: tokio::sync::watch::Sender::new(ProbePublication {
                epoch: 1,
                probe: TransportProbe::Pending,
                at: tokio::time::Instant::now(),
                ended: false,
            }),
            sampled: AtomicU64::new(1),
            reprobe_wanted: AtomicU64::new(0),
            stale_through: AtomicU64::new(0),
            terminal: std::sync::Mutex::new(None),
            closed: CancellationToken::new(),
            scratch: init.scratch,
            metrics: Arc::downgrade(&init.metrics),
            warm_opening: AtomicBool::new(false),
            warm_opener: std::sync::Mutex::new(None),
            opening: std::sync::Mutex::new(None),
        })
    }

    /// Mark this transport's opening as warm, opened by the session
    /// `opener`. Only its opener may call this, and only before
    /// `spawn_transport_worker`.
    pub(crate) fn open_warm(&self, opener: &str) {
        *self
            .warm_opener
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(opener.to_owned());
        self.warm_opening.store(true, Ordering::Release);
    }

    /// The session `capability` has attached, or is giving its seat back.
    /// If it is this warm opening's opener, the opening stops waiting for it.
    /// Called before the seat is released, so an opener that attached is
    /// already in the viewer list when it is seen gone.
    pub(crate) fn warm_opener_done(&self, capability: &str) {
        let mut opener = self
            .warm_opener
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if opener.as_deref() == Some(capability) {
            *opener = None;
        }
    }

    fn warm_opener_gone(&self) -> bool {
        self.is_warm_opening()
            && self
                .warm_opener
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_none()
    }

    fn is_warm_opening(&self) -> bool {
        self.warm_opening.load(Ordering::Acquire)
    }

    /// The verdict of the opening sample's probe: `None` while it is still
    /// being collected or probed; the transport's own end if it stopped first.
    pub(crate) fn opening_facts(&self) -> Option<Result<LiveSourceFacts, LiveTvError>> {
        if let Some(opening) = self
            .opening
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Some(opening);
        }
        let ended = self.probe.borrow().ended;
        ended.then(|| {
            Err(self.terminal_error().unwrap_or_else(|| {
                LiveTvError::StreamFailed(
                    "the tuner transport stopped before its source was observed".into(),
                )
            }))
        })
    }

    pub(crate) fn live_sinks(&self) -> Vec<Arc<DvrSink>> {
        self.sinks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|sink| !sink.cancel.is_cancelled())
            .cloned()
            .collect()
    }

    /// Viewers that are still reading: not cancelled, not evicted.
    pub(crate) fn live_viewers(&self) -> Vec<Arc<ViewerConsumer>> {
        self.viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|viewer| viewer.is_live())
            .cloned()
            .collect()
    }

    pub(crate) fn pending_seats(&self) -> usize {
        self.seats.load(Ordering::Acquire) & !SEATS_RETIRED
    }

    /// Viewer seats in use: attached viewers plus admitted ones on their way.
    pub(crate) fn viewer_seats(&self) -> usize {
        self.live_viewers().len() + self.pending_seats()
    }

    /// A recording transport counts against the recording reserve: it has a
    /// live sink, or it was opened for one that is still opening its file.
    pub(crate) fn is_recording(&self) -> bool {
        !self.live_sinks().is_empty()
            || (self.origin == TransportOrigin::Recording
                && self
                    .sinks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty()
                && self.pending_seats() > 0)
    }

    /// Closed, closing, or retired: nothing may join it.
    pub(crate) fn is_closing(&self) -> bool {
        self.cancel.is_cancelled() || self.seats.load(Ordering::Acquire) & SEATS_RETIRED != 0
    }

    /// Whether any consumer, attached or admitted, still wants its bytes.
    pub(crate) fn wanted(&self) -> bool {
        !self.live_sinks().is_empty() || !self.live_viewers().is_empty() || self.pending_seats() > 0
    }

    /// Whether this transport is the tuner GET a joiner would itself open.
    pub(crate) fn same_tuner(&self, device_id: &str, address: std::net::Ipv4Addr) -> bool {
        self.address == address
            && (self.device_id.is_empty() || device_id.is_empty() || self.device_id == device_id)
    }

    /// Reserve a seat for a consumer that will attach shortly. Refused once
    /// the transport is closing or retired.
    pub(crate) fn reserve_seat(&self) -> bool {
        if self.cancel.is_cancelled() {
            return false;
        }
        self.seats
            .try_update(Ordering::AcqRel, Ordering::Acquire, |seats| {
                (seats & SEATS_RETIRED == 0).then_some(seats + 1)
            })
            .is_ok()
    }

    /// Give back a seat that was reserved and not (or no longer) needed.
    pub(crate) fn release_seat(&self) {
        let _ = self
            .seats
            .try_update(Ordering::AcqRel, Ordering::Acquire, |seats| {
                (seats & !SEATS_RETIRED > 0).then(|| seats - 1)
            });
        self.consumers_changed.notify_waiters();
    }

    /// Retire the seat book when nothing wants the transport. After this no
    /// consumer can reserve a seat, so the caller may end the transport
    /// knowing nobody is on their way to it.
    ///
    /// Both consumer lists stay locked from the check through the swap. A
    /// consumer on its way holds a seat, so the swap from zero fails; one
    /// that has attached is in its list, so the check fails. An attach pushes
    /// under its list's lock and only then gives its seat back, so it cannot
    /// land between the two — which it could when the lists were read and
    /// released before the swap, retiring a transport with a consumer on it.
    fn try_retire(&self) -> bool {
        let sinks = self
            .sinks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let viewers = self
            .viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if sinks.iter().any(|sink| !sink.cancel.is_cancelled())
            || viewers.iter().any(|viewer| viewer.is_live())
        {
            return false;
        }
        match self
            .seats
            .compare_exchange(0, SEATS_RETIRED, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(seats) => seats & SEATS_RETIRED != 0,
        }
    }

    /// Attach a viewer that holds a reserved seat. The caller releases that
    /// seat afterwards, so the transport is never seen with neither the seat
    /// nor the viewer. Refused if the transport is closing:
    /// `close_transport_arc` cancels before it takes the viewer list, and this checks under that
    /// list's lock, so a viewer is either seen by the close or refused here.
    pub(crate) fn attach_viewer(&self, viewer: Arc<ViewerConsumer>) -> bool {
        let mut viewers = self
            .viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.cancel.is_cancelled() {
            return false;
        }
        viewers.retain(|existing| existing.is_live());
        viewers.push(viewer);
        drop(viewers);
        self.consumers_changed.notify_waiters();
        true
    }

    /// The same guarantee for a recording's sink.
    fn attach_sink(&self, sink: Arc<DvrSink>) -> bool {
        let mut sinks = self
            .sinks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.cancel.is_cancelled() || sink.capture.as_ref().is_some_and(|c| !c.demand_alive()) {
            return false;
        }
        sinks.push(sink);
        drop(sinks);
        self.consumers_changed.notify_waiters();
        true
    }

    /// Detach a viewer. No reference is kept: its queue is dropped with it.
    pub(crate) fn detach_viewer(&self, capability: &str) {
        let removed = {
            let mut viewers = self
                .viewers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let before = viewers.len();
            viewers.retain(|viewer| viewer.capability != capability);
            before != viewers.len()
        };
        if removed {
            self.consumers_changed.notify_waiters();
        }
    }

    /// The facts published so far no longer describe the mux (§2.4 D5).
    /// Every sample begun before now is stale, including one being collected
    /// or probed; the next viewer re-probes. The transport itself, and every
    /// recording and viewer on it, carries on.
    pub(crate) fn mark_source_stale(&self) {
        self.stale_through
            .fetch_max(self.sampled.load(Ordering::Acquire), Ordering::AcqRel);
    }

    fn is_stale_epoch(&self, epoch: u64) -> bool {
        epoch <= self.stale_through.load(Ordering::Acquire)
    }

    /// Whether the newest published facts are stale.
    #[cfg(test)]
    pub(crate) fn source_stale(&self) -> bool {
        self.is_stale_epoch(self.probe.borrow().epoch)
    }

    /// Whether this transport's format is known: its newest probe succeeded
    /// and is not stale. A pending, failed or stale transport is not offered
    /// as "watch instead" (§3.4) — a viewer sent there could not be told what
    /// it would get.
    pub(crate) fn source_known(&self) -> bool {
        let publication = self.probe.borrow();
        matches!(publication.probe, TransportProbe::Ready(_))
            && !self.is_stale_epoch(publication.epoch)
    }

    /// Ask the running fan-out for facts newer than the sample `seen`.
    fn request_reprobe(&self, seen: u64) {
        self.reprobe_wanted
            .fetch_max(seen.saturating_add(1), Ordering::AcqRel);
    }

    /// The fan-out's side: the epoch of a sample to start now, if a viewer
    /// wants newer facts than any sample begun so far. Viewers that ask while
    /// a sample is being collected or probed wait for that one.
    fn begin_reprobe_sample(&self) -> Option<u64> {
        let sampled = self.sampled.load(Ordering::Acquire);
        (self.reprobe_wanted.load(Ordering::Acquire) > sampled)
            .then(|| self.sampled.fetch_add(1, Ordering::AcqRel) + 1)
    }

    /// Publish the probe of sample `epoch`. Never replaces newer facts, and
    /// nothing is published once the worker has ended.
    fn publish_source(&self, epoch: u64, result: Result<LiveSourceFacts, LiveTvError>) {
        if epoch == 1 {
            self.opening
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_or_insert_with(|| result.clone());
        }
        let probe = match result {
            Ok(facts) => {
                // A recording's sidecar describes the first facts this
                // transport established; a later re-probe is for viewers.
                self.source
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get_or_insert_with(|| facts.clone());
                TransportProbe::Ready(Box::new(facts))
            }
            Err(error) => TransportProbe::Failed(error),
        };
        self.probe.send_if_modified(|current| {
            if current.ended || epoch < current.epoch {
                return false;
            }
            *current = ProbePublication {
                epoch,
                probe,
                at: tokio::time::Instant::now(),
                ended: false,
            };
            true
        });
    }

    /// The facts a viewer plans from (plan L-03 §2.4 D1, D5).
    ///
    /// Waits for the opening probe. If the newest facts failed, went stale or
    /// are older than `TRANSPORT_FACTS_MAX_AGE`, asks the running fan-out for
    /// a fresh sample of the live edge and waits for that instead: one start's
    /// probe never decides every later viewer. A re-probe this viewer asked
    /// for that fails fails this viewer only, and the next viewer asks again.
    /// Bounded by the viewer's own start deadline and cancellation.
    pub(crate) async fn source_for_viewer(
        &self,
        cancel: &CancellationToken,
        deadline: tokio::time::Instant,
    ) -> Result<LiveSourceFacts, LiveTvError> {
        let mut probe = self.probe.subscribe();
        let mut asked_after: Option<u64> = None;
        loop {
            let current = probe.borrow_and_update().clone();
            let answered = !matches!(current.probe, TransportProbe::Pending)
                && asked_after.is_none_or(|seen| current.epoch > seen);
            if answered {
                match current.probe {
                    TransportProbe::Ready(facts)
                        if !self.is_stale_epoch(current.epoch)
                            && current.at.elapsed() < TRANSPORT_FACTS_MAX_AGE =>
                    {
                        return Ok(*facts);
                    }
                    TransportProbe::Failed(error) if current.ended || asked_after.is_some() => {
                        return Err(error);
                    }
                    _ => {}
                }
            }
            if current.ended {
                return Err(self.terminal_error().unwrap_or_else(|| {
                    LiveTvError::StreamFailed(
                        "the tuner transport stopped before its source was observed".into(),
                    )
                }));
            }
            if answered {
                self.request_reprobe(current.epoch);
                asked_after = Some(current.epoch);
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return Err(LiveTvError::CapabilityExpired(
                        "the live-TV start was cancelled while its tuner was being observed".into(),
                    ));
                }
                _ = tokio::time::sleep_until(deadline) => {
                    return Err(LiveTvError::StartupTimeout(
                        "the tuner's source could not be observed before the start deadline".into(),
                    ));
                }
                changed = probe.changed() => changed
                    .map_err(|_| LiveTvError::StreamFailed("the tuner transport stopped".into()))?,
            }
        }
    }

    /// Record how the worker ended and close every viewer's feed, so each
    /// viewer's pump ends and its session reports this error.
    fn finish(&self, result: &Result<(), LiveTvError>) {
        let error = result.as_ref().err().cloned().unwrap_or_else(|| {
            LiveTvError::StreamFailed("the shared tuner connection closed".into())
        });
        {
            let mut terminal = self
                .terminal
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            terminal.get_or_insert(error.clone());
        }
        self.probe.send_modify(|current| {
            if matches!(current.probe, TransportProbe::Pending) {
                current.probe = TransportProbe::Failed(error);
            }
            current.ended = true;
        });
        self.close_viewer_feeds();
    }

    fn close_viewer_feeds(&self) {
        for viewer in self
            .viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
        {
            viewer.close_feed();
        }
        self.consumers_changed.notify_waiters();
    }

    pub(crate) fn terminal_error(&self) -> Option<LiveTvError> {
        self.terminal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Resolves once this transport has left the registry and its worker —
    /// the owner of the tuner response — has been joined.
    pub(crate) async fn closed(&self) {
        self.closed.cancelled().await;
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.is_cancelled()
    }

    /// The furthest moment anything still wants bytes. A recording may join
    /// while it has not passed; a live viewer wants bytes now.
    pub(crate) fn open_until(&self) -> i64 {
        let sinks = self
            .live_sinks()
            .iter()
            .map(|sink| sink.window.1)
            .max()
            .unwrap_or(i64::MIN);
        if !self.live_viewers().is_empty() || self.pending_seats() > 0 {
            sinks.max(unix_seconds())
        } else {
            sinks
        }
    }

    /// Hold the prefix until the first consumer is attached, so the opener's
    /// FFmpeg starts from the bytes its plan was made from. Returns false if
    /// nothing will ever attach (every admitted consumer gave up) or the
    /// transport was cancelled.
    ///
    /// A warm opening also stops waiting once its opener has gone without
    /// attaching while another consumer still holds a seat (plan L-02 §3.3).
    /// That consumer is a joiner waiting for the opening sample's probe, and
    /// on a warm opening the sample is collected by the running fan-out, not
    /// before it; waiting on for an attach that the joiner is itself waiting
    /// behind would hold both until the joiner's start deadline. The fan-out
    /// then collects and probes the sample from the tuner's first byte with
    /// nobody attached, exactly as a cold transport probes its prefix before
    /// anyone attaches, and the joiner plans from it.
    async fn await_first_consumer(&self) -> bool {
        loop {
            let changed = self.consumers_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            // Read before the consumer lists: an opener that attached pushed
            // its viewer before it was marked done, so gone-and-unattached
            // below means it really left without attaching.
            let opener_gone = self.warm_opener_gone();
            if !self.live_sinks().is_empty() || !self.live_viewers().is_empty() {
                return true;
            }
            if self.try_retire() {
                return false;
            }
            if opener_gone {
                return true;
            }
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return false,
                _ = &mut changed => {}
                _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {}
            }
        }
    }
}

/// One viewer's seat on a transport: a bounded queue its own pump drains into
/// its own FFmpeg. The transport authorises nothing; this carries no
/// capability beyond the name used to detach it.
pub(crate) struct ViewerConsumer {
    pub(crate) capability: String,
    /// The session's own token: a viewer detaches on its own cancel.
    cancel: CancellationToken,
    queue: Arc<ViewerQueue>,
    evicted: std::sync::Mutex<Option<&'static str>>,
    /// Bytes of the held opening prefix this viewer was handed: it started
    /// that far behind the live edge, and its queue bound counts from there.
    started_behind: AtomicU64,
}

#[derive(Default)]
struct ViewerQueue {
    state: std::sync::Mutex<ViewerQueueState>,
    ready: tokio::sync::Notify,
}

#[derive(Default)]
struct ViewerQueueState {
    pending: VecDeque<bytes::BytesMut>,
    /// Includes the block currently being written to FFmpeg.
    outstanding: u64,
    closed: bool,
}

/// The receiving half of a viewer's queue.
pub(crate) struct ViewerFeed(Arc<ViewerQueue>);

impl ViewerFeed {
    pub(crate) async fn recv(&mut self) -> Option<bytes::Bytes> {
        loop {
            {
                let mut state = self
                    .0
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(block) = state.pending.pop_front() {
                    return Some(block.freeze());
                }
                if state.closed {
                    return None;
                }
            }
            // There is one reader. notify_one retains a permit if enqueue or
            // close races the transition from the lock to this await.
            self.0.ready.notified().await;
        }
    }

    pub(crate) fn written(&self, bytes: usize) {
        self.0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .outstanding -= bytes as u64;
    }
}

impl Drop for ViewerFeed {
    fn drop(&mut self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.closed = true;
        state.pending.clear();
    }
}

impl ViewerConsumer {
    pub(crate) fn new(capability: String, cancel: CancellationToken) -> (Arc<Self>, ViewerFeed) {
        let queue = Arc::new(ViewerQueue::default());
        (
            Arc::new(Self {
                capability,
                cancel,
                queue: Arc::clone(&queue),
                evicted: std::sync::Mutex::new(None),
                started_behind: AtomicU64::new(0),
            }),
            ViewerFeed(queue),
        )
    }

    fn is_live(&self) -> bool {
        !self.cancel.is_cancelled()
            && !self
                .queue
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .closed
    }

    /// Enqueue before returning to the shared tuner reader. All pending
    /// blocks except the tail are full, so the byte limit also bounds the
    /// number of allocations regardless of how HTTP fragments the response.
    fn enqueue(&self, mut bytes: &[u8], limit: u64) -> Result<(), u64> {
        let wake = {
            let mut state = self
                .queue
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.closed || bytes.is_empty() {
                return Ok(());
            }
            let next = state.outstanding.saturating_add(bytes.len() as u64);
            if next > limit {
                return Err(state.outstanding);
            }
            let wake = state.pending.is_empty();
            state.outstanding = next;
            while !bytes.is_empty() {
                if state
                    .pending
                    .back()
                    .is_none_or(|block| block.len() == VIEWER_QUEUE_BLOCK_BYTES)
                {
                    state
                        .pending
                        .push_back(bytes::BytesMut::with_capacity(VIEWER_QUEUE_BLOCK_BYTES));
                }
                let tail = state.pending.back_mut().expect("pending block");
                let take = bytes.len().min(VIEWER_QUEUE_BLOCK_BYTES - tail.len());
                tail.extend_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
            }
            wake
        };
        if wake {
            self.queue.ready.notify_one();
        }
        Ok(())
    }

    /// This viewer is being handed the held opening prefix, `bytes` long.
    fn start_behind(&self, bytes: u64) {
        self.started_behind.fetch_max(bytes, Ordering::AcqRel);
    }

    /// How far behind the live edge this viewer may fall before it is
    /// evicted: `VIEWER_QUEUE_BYTES` from where it started.
    fn queue_limit(&self) -> u64 {
        VIEWER_QUEUE_BYTES.saturating_add(self.started_behind.load(Ordering::Acquire))
    }

    /// Why the transport stopped feeding this viewer, if it chose to.
    pub(crate) fn evicted(&self) -> Option<&'static str> {
        *self
            .evicted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn evict(&self, reason: &'static str, metrics: Option<&LiveTvMetrics>) {
        let first = {
            let mut evicted = self
                .evicted
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let first = evicted.is_none();
            evicted.get_or_insert(reason);
            first
        };
        if first {
            if let Some(metrics) = metrics {
                metrics.observe_consumer_eviction("viewer", reason);
            }
        }
        self.close_feed();
    }

    fn close_feed(&self) {
        self.queue
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closed = true;
        self.queue.ready.notify_one();
    }
}

/// One recording's file within a transport.
pub(crate) struct DvrSink {
    // Client reference only. The independent root owns the same original
    // acquisition/native jobs/File/admission even after every sink disappears.
    capture: Option<CaptureLease>,
    pub(crate) recording_id: String,
    pub(crate) channel_id: String,
    pub(crate) airing_start: i64,
    pub(crate) title: String,
    pub(crate) attempt: i64,
    /// `[capture_start, capture_end)`. Bytes outside it belong to a different
    /// programme and are simply not written here.
    pub(crate) window: (i64, i64),
    pub(crate) base: PathBuf,
    /// The fan-out owns only this bounded queue. The writer task is the sole
    /// owner of the file, so a slow filesystem can never stall the tuner read.
    writer: std::sync::Mutex<Option<SinkQueue>>,
    /// Test-only writer seams retain their original task in place. Production
    /// original writer custody is in capture, outside this sink graph.
    writer_task: OriginalTask<SinkWriterOutcome>,
    pub(crate) bytes: AtomicU64,
    pub(crate) prior_attempt_bytes: Option<u64>,
    observation: std::sync::Mutex<DvrSinkObservation>,
    metrics: std::sync::Weak<LiveTvMetrics>,
    pub(crate) cancel: CancellationToken,
}

#[derive(Clone)]
struct SinkQueue {
    tx: tokio::sync::mpsc::Sender<bytes::Bytes>,
    queued_bytes: Arc<AtomicU64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SinkWriterOutcome {
    Closed { bytes: u64 },
    Failed { reason: &'static str },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SinkStopResult {
    NotFound,
    Settled,
    Settling,
}

/// Production needs `sync_all`; tests need an in-memory `AsyncWrite`. Keeping
/// the durability operation on this object-safe seam avoids a test-only field
/// on the shipping sink while preserving the file contract.
trait SinkWriter: tokio::io::AsyncWrite + Send + Unpin {
    fn sync_all<'a>(&'a mut self)
        -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>>;
}

#[cfg(test)]
impl SinkWriter for tokio::fs::File {
    fn sync_all<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>> {
        Box::pin(tokio::fs::File::sync_all(self))
    }
}

#[cfg(test)]
impl SinkWriter for tokio::io::DuplexStream {
    fn sync_all<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>> {
        Box::pin(async { tokio::io::AsyncWriteExt::flush(self).await })
    }
}

#[derive(Debug)]
struct DvrSinkObservation {
    attempt: i64,
    service: ServiceWindow,
    phase: &'static str,
    first_write_at_ms: Option<i64>,
    last_write_at: Option<std::time::Instant>,
    rate_samples: VecDeque<(std::time::Instant, u64)>,
    reason_code: Option<String>,
    pending_events: VecDeque<LatchedDvrEvent>,
}

#[derive(Clone, Debug)]
struct LatchedDvrEvent {
    event_id: String,
    kind: &'static str,
    occurred_at_ms: i64,
    reason_code: Option<String>,
    actionable: bool,
}

impl DvrSinkObservation {
    fn new(attempt: i64) -> Self {
        Self {
            attempt,
            service: ServiceWindow::default(),
            phase: if attempt > 1 {
                "reconnecting"
            } else {
                "starting"
            },
            first_write_at_ms: None,
            last_write_at: None,
            rate_samples: VecDeque::new(),
            reason_code: None,
            pending_events: VecDeque::new(),
        }
    }

    fn successful_write(
        &mut self,
        now: std::time::Instant,
        at_ms: i64,
        total: u64,
        deadline_slack_ms: i64,
        queued_bytes: Option<u64>,
    ) {
        if total
            > self
                .rate_samples
                .back()
                .map_or(0, |(_, previous)| *previous)
        {
            if let Ok(generation) = u64::try_from(self.attempt) {
                let (phase, deadline_slack_ms, queued_bytes) = if self.capture_service_available() {
                    (
                        WorkPhase::InputPaced,
                        Metric::Known(deadline_slack_ms),
                        queued_bytes.map_or(
                            Metric::Unknown(UnknownReason::InvalidCounter),
                            Metric::Known,
                        ),
                    )
                } else {
                    (
                        WorkPhase::Retiring,
                        Metric::Unknown(UnknownReason::InsufficientEvidence),
                        Metric::Unknown(UnknownReason::InsufficientEvidence),
                    )
                };
                self.service.observe(WorkSample {
                    generation,
                    phase,
                    unit: ServiceUnit::Bytes,
                    completed: total,
                    deadline_slack_ms,
                    queued_bytes,
                    at: now,
                });
            }
        }
        if !matches!(self.phase, "finishing" | "settling") {
            self.phase = "writing";
        }
        if self.first_write_at_ms.is_none() {
            self.first_write_at_ms = Some(at_ms);
            self.pending_events.push_back(LatchedDvrEvent {
                event_id: uuid::Uuid::new_v4().to_string(),
                kind: "first_bytes_written",
                occurred_at_ms: at_ms,
                reason_code: None,
                actionable: false,
            });
        }
        self.last_write_at = Some(now);
        self.rate_samples.push_back((now, total));
        while self
            .rate_samples
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) > DVR_WRITE_RATE_WINDOW)
        {
            self.rate_samples.pop_front();
        }
    }

    fn begin_finishing(&mut self, at_ms: i64) {
        if self.phase == "finishing" {
            return;
        }
        self.phase = "finishing";
        self.pending_events.push_back(LatchedDvrEvent {
            event_id: uuid::Uuid::new_v4().to_string(),
            kind: "finishing",
            occurred_at_ms: at_ms,
            reason_code: None,
            actionable: false,
        });
    }

    fn interrupted(&mut self, reason: &'static str) -> bool {
        let first = self.reason_code.is_none();
        if first {
            self.pending_events.push_back(LatchedDvrEvent {
                event_id: uuid::Uuid::new_v4().to_string(),
                kind: "capture_interrupted",
                occurred_at_ms: unix_millis(),
                reason_code: Some(reason.to_owned()),
                actionable: true,
            });
            self.reason_code = Some(reason.to_owned());
        }
        first
    }

    fn settling(&mut self) {
        self.phase = "settling";
    }

    fn capture_service_available(&self) -> bool {
        !matches!(self.phase, "finishing" | "settling") && self.reason_code.is_none()
    }

    fn capture_service(&self, now: std::time::Instant) -> Option<DvrCaptureService> {
        let (sample, service) = self.service.snapshot_with_sample(now)?;
        let current_input =
            self.capture_service_available() && service.phase == WorkPhase::InputPaced;
        Some(DvrCaptureService {
            sample_age_ms: u64::try_from(now.checked_duration_since(sample.at)?.as_millis())
                .unwrap_or(u64::MAX),
            acknowledged_bytes: service.completed,
            write_deadline_slack_ms: match service.deadline_slack_ms {
                Metric::Known(slack) if current_input => Some(slack),
                _ => None,
            },
            queued_write_bytes: match service.queued_bytes {
                Metric::Known(bytes) if current_input => Some(bytes),
                _ => None,
            },
        })
    }

    fn write_bps(&self) -> Option<u64> {
        let (first_at, first_bytes) = self.rate_samples.front()?;
        let (last_at, last_bytes) = self.rate_samples.back()?;
        let elapsed_ms = last_at.duration_since(*first_at).as_millis() as u64;
        (elapsed_ms > 0 && last_bytes > first_bytes).then(|| {
            last_bytes
                .saturating_sub(*first_bytes)
                .saturating_mul(1_000)
                / elapsed_ms
        })
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct DvrCaptureObservation {
    pub recording_id: String,
    pub channel_id: String,
    pub airing_start: i64,
    pub owner_node_id: String,
    pub config_generation: i64,
    pub(crate) serving_generation: u64,
    pub attempt: i64,
    pub phase: String,
    pub observation_age_ms: u64,
    pub last_write_age_ms: Option<u64>,
    pub(crate) first_write_at_ms: Option<i64>,
    pub attempt_bytes_written: u64,
    pub prior_attempt_bytes: Option<u64>,
    pub(crate) write_bps: Option<u64>,
    pub reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_service: Option<DvrCaptureService>,
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub struct DvrCaptureObservationFixture {
    pub recording_id: String,
    pub channel_id: String,
    pub airing_start: i64,
    pub owner_node_id: String,
    pub config_generation: i64,
    pub serving_generation: u64,
    pub attempt: i64,
    pub phase: String,
    pub observation_age_ms: u64,
    pub last_write_age_ms: Option<u64>,
    pub first_write_at_ms: Option<i64>,
    pub attempt_bytes_written: u64,
    pub prior_attempt_bytes: Option<u64>,
    pub write_bps: Option<u64>,
    pub reason_code: Option<String>,
    pub capture_service: Option<DvrCaptureService>,
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
impl DvrCaptureObservation {
    pub fn for_test(fixture: DvrCaptureObservationFixture) -> Self {
        Self {
            recording_id: fixture.recording_id,
            channel_id: fixture.channel_id,
            airing_start: fixture.airing_start,
            owner_node_id: fixture.owner_node_id,
            config_generation: fixture.config_generation,
            serving_generation: fixture.serving_generation,
            attempt: fixture.attempt,
            phase: fixture.phase,
            observation_age_ms: fixture.observation_age_ms,
            last_write_age_ms: fixture.last_write_age_ms,
            first_write_at_ms: fixture.first_write_at_ms,
            attempt_bytes_written: fixture.attempt_bytes_written,
            prior_attempt_bytes: fixture.prior_attempt_bytes,
            write_bps: fixture.write_bps,
            reason_code: fixture.reason_code,
            capture_service: fixture.capture_service,
        }
    }
}

/// One original write observation on the attempt named by its enclosing row.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct DvrCaptureService {
    pub(crate) sample_age_ms: u64,
    pub(crate) acknowledged_bytes: u64,
    pub(crate) write_deadline_slack_ms: Option<i64>,
    pub(crate) queued_write_bytes: Option<u64>,
}

impl DvrCaptureService {
    pub fn age(&mut self, elapsed_ms: u64) {
        self.sample_age_ms = self.sample_age_ms.saturating_add(elapsed_ms);
        if std::time::Duration::from_millis(self.sample_age_ms)
            > plurx_core::resource_observation::SERVICE_SAMPLE_MAX_AGE
        {
            self.write_deadline_slack_ms = None;
            self.queued_write_bytes = None;
        }
    }

    pub fn bounded(&self, attempt_bytes_written: u64) -> bool {
        self.acknowledged_bytes > 0
            && self.acknowledged_bytes <= attempt_bytes_written
            && self
                .queued_write_bytes
                .is_none_or(|bytes| bytes <= DVR_SINK_QUEUE_BYTES)
    }
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
impl DvrCaptureService {
    pub fn for_test(
        sample_age_ms: u64,
        acknowledged_bytes: u64,
        write_deadline_slack_ms: Option<i64>,
        queued_write_bytes: Option<u64>,
    ) -> Self {
        Self {
            sample_age_ms,
            acknowledged_bytes,
            write_deadline_slack_ms,
            queued_write_bytes,
        }
    }

    pub fn sample_age_ms_for_test(&self) -> u64 {
        self.sample_age_ms
    }

    pub fn acknowledged_bytes_for_test(&self) -> u64 {
        self.acknowledged_bytes
    }

    pub fn write_deadline_slack_ms_for_test(&self) -> Option<i64> {
        self.write_deadline_slack_ms
    }

    pub fn queued_write_bytes_for_test(&self) -> Option<u64> {
        self.queued_write_bytes
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct DvrObservationSnapshot {
    pub observed_sink_count: usize,
    pub truncated: bool,
    pub observations: Vec<DvrCaptureObservation>,
    pub recording_transports: usize,
    #[serde(default)]
    pub storage_free_bytes: Option<u64>,
}

impl DvrSink {
    fn final_path(&self) -> PathBuf {
        final_path(&self.base)
    }
}

fn reserve_sink_queue_bytes(queued: &AtomicU64, bytes: usize) -> bool {
    reserve_queue_bytes(queued, bytes, DVR_SINK_QUEUE_BYTES)
}

fn reserve_queue_bytes(queued: &AtomicU64, bytes: usize, limit: u64) -> bool {
    let Ok(bytes) = u64::try_from(bytes) else {
        return false;
    };
    queued
        .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            current.checked_add(bytes).filter(|next| *next <= limit)
        })
        .is_ok()
}

fn interrupt_sink(sink: &Arc<DvrSink>, reason: &'static str) {
    let first = sink
        .observation
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .interrupted(reason);
    if first {
        if let Some(metrics) = sink.metrics.upgrade() {
            metrics.observe_dvr_sink_failure(reason);
        }
    }
    sink.cancel.cancel();
    sink.writer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
}

fn start_sink_writer(sink: &Arc<DvrSink>, writer: Box<dyn SinkWriter>, delivered: Arc<AtomicU64>) {
    let (tx, rx) = tokio::sync::mpsc::channel(DVR_SINK_QUEUE_CHUNKS);
    let queued_bytes = Arc::new(AtomicU64::new(0));
    *sink
        .writer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(SinkQueue {
        tx,
        queued_bytes: Arc::clone(&queued_bytes),
    });
    let weak = Arc::downgrade(sink);
    let cancel = sink.cancel.clone();
    let (enter, registered) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        if registered.await.is_err() {
            return SinkWriterOutcome::Failed {
                reason: "writer_not_registered",
            };
        }
        sink_writer_loop(weak, writer, rx, queued_bytes, delivered, cancel).await
    });
    let start = if let Some(capture) = &sink.capture {
        capture.install_writer(task)
    } else {
        sink.writer_task.install(task);
        true
    };
    if start {
        let _ = enter.send(());
    }
}

fn write_deadline_slack_ms(deadline: tokio::time::Instant, completed: tokio::time::Instant) -> i64 {
    if deadline >= completed {
        i64::try_from(deadline.duration_since(completed).as_millis()).unwrap_or(i64::MAX)
    } else {
        -i64::try_from(completed.duration_since(deadline).as_millis()).unwrap_or(i64::MAX)
    }
}

async fn sink_writer_loop(
    sink: std::sync::Weak<DvrSink>,
    mut writer: Box<dyn SinkWriter>,
    mut rx: tokio::sync::mpsc::Receiver<bytes::Bytes>,
    queued_bytes: Arc<AtomicU64>,
    delivered: Arc<AtomicU64>,
    cancel: CancellationToken,
) -> SinkWriterOutcome {
    use tokio::io::AsyncWriteExt as _;

    loop {
        let bytes = tokio::select! {
            biased;
            bytes = rx.recv() => match bytes { Some(bytes) => bytes, None => break },
            _ = cancel.cancelled() => break,
        };
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let write_deadline = tokio::time::Instant::now() + TUNER_READ_TIMEOUT;
        match tokio::time::timeout_at(write_deadline, writer.write_all(&bytes)).await {
            Ok(Ok(())) => {
                let completed = tokio::time::Instant::now();
                let queued_after_write = queued_bytes
                    .fetch_sub(len, Ordering::AcqRel)
                    .checked_sub(len);
                let Some(sink) = sink.upgrade() else {
                    return SinkWriterOutcome::Closed { bytes: 0 };
                };
                let total = sink
                    .bytes
                    .fetch_add(len, Ordering::AcqRel)
                    .saturating_add(len);
                sink.observation
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .successful_write(
                        completed.into_std(),
                        unix_millis(),
                        total,
                        write_deadline_slack_ms(write_deadline, completed),
                        queued_after_write,
                    );
                delivered.fetch_add(len, Ordering::Release);
            }
            Ok(Err(error)) => {
                queued_bytes.store(0, Ordering::Release);
                if let Some(sink) = sink.upgrade() {
                    tracing::warn!(
                        recording = %sink.recording_id,
                        %error,
                        "a recording's file could not be written; that capture is stopping"
                    );
                    interrupt_sink(&sink, "disk_write_failed");
                }
                return SinkWriterOutcome::Failed {
                    reason: "disk_write_failed",
                };
            }
            Err(_) => {
                queued_bytes.store(0, Ordering::Release);
                if let Some(sink) = sink.upgrade() {
                    tracing::warn!(
                        recording = %sink.recording_id,
                        "a recording's file write stalled; that capture is stopping"
                    );
                    interrupt_sink(&sink, "disk_write_timeout");
                }
                return SinkWriterOutcome::Failed {
                    reason: "disk_write_timeout",
                };
            }
        }
    }

    let close = async {
        writer.flush().await?;
        writer.sync_all().await
    };
    let failure = match tokio::time::timeout(TUNER_READ_TIMEOUT, close).await {
        Ok(Ok(())) => None,
        Ok(Err(error)) => {
            if let Some(sink) = sink.upgrade() {
                tracing::warn!(recording = %sink.recording_id, %error, "closing a recording file");
            }
            Some("disk_write_failed")
        }
        Err(_) => Some("disk_write_timeout"),
    };
    if let Some(reason) = failure {
        if let Some(sink) = sink.upgrade() {
            interrupt_sink(&sink, reason);
        }
        SinkWriterOutcome::Failed { reason }
    } else {
        SinkWriterOutcome::Closed {
            bytes: sink
                .upgrade()
                .map(|sink| sink.bytes.load(Ordering::Acquire))
                .unwrap_or_default(),
        }
    }
}

async fn settle_sink(sink: &Arc<DvrSink>) -> SinkStopResult {
    sink.cancel.cancel();
    sink.writer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let deadline = tokio::time::Instant::now() + super::SESSION_DRAIN_TIMEOUT;
    loop {
        let joined = if let Some(capture) = &sink.capture {
            capture.settled()
        } else {
            sink.writer_task.observe() == JoinState::Joined
        };
        if joined {
            return SinkStopResult::Settled;
        }
        if tokio::time::Instant::now() >= deadline {
            sink.observation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .settling();
            return SinkStopResult::Settling;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// The actual cleanup F retains only its original transport/cell and a weak
/// registry reference. It never owns a manager or the capture root.
async fn close_transport_original(
    registry: std::sync::Weak<std::sync::Mutex<super::LiveTvRegistry>>,
    transport: Arc<DvrTransport>,
) {
    transport.cancel.cancel();
    let sinks = transport
        .sinks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let mut settling = false;
    for sink in sinks {
        settling |= settle_sink(&sink).await == SinkStopResult::Settling;
    }
    transport.close_viewer_feeds();
    if settling {
        return;
    }
    // All these exact original files are positively closed. Release the
    // legitimate sink clients so root-owned Entry destruction can finish.
    transport
        .sinks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
    let original = transport
        .worker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(original) = original {
        let Some(cell) = original.upgrade() else {
            return;
        };
        let deadline = tokio::time::Instant::now() + super::SESSION_DRAIN_TIMEOUT;
        loop {
            match cell.observe() {
                JoinState::Joined => break,
                JoinState::Unknown => return,
                JoinState::Pending if tokio::time::Instant::now() >= deadline => return,
                JoinState::Pending => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    if !transport.original_probe_closed() {
        return;
    }
    {
        if let Some(registry) = registry.upgrade() {
            let mut registry = registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let key = transport.channel.id.clone();
            if registry
                .transports
                .get(&key)
                .is_some_and(|current| Arc::ptr_eq(current, &transport))
            {
                registry.transports.remove(&key);
            }
        }
    }
    // Absent is common (the probe never wrote); anything left behind is
    // the orphan sweeper's once this transport is out of the registry.
    // This inherited scratch attempt is not an original native identity
    // close receipt. `closed` certifies the original tuner-worker join;
    // complete LiveTransport/scratch containment remains a separate scope.
    let _ = tokio::fs::remove_dir_all(&transport.scratch).await;
    transport.closed.cancel();
    if let Some(cell) = transport
        .worker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .and_then(std::sync::Weak::upgrade)
    {
        cell.retire();
    }
}

/// Every path a recording owns, built by appending to the basename rather than
/// through `Path::with_extension`.
///
/// `with_extension` replaces everything after the *last* dot in the file name,
/// and a recording's basename ends `… - 7.1 - abcdef01`. It would therefore
/// truncate at the dot inside the channel number, throwing away the
/// sub-channel and the id — which are precisely what makes the name unique.
/// Two sub-channels carrying a programme called `News` at six o'clock would
/// have collided on one file.
fn final_path(base: &std::path::Path) -> PathBuf {
    sibling(base, ".ts")
}

fn sidecar_path(base: &std::path::Path) -> PathBuf {
    sibling(base, ".json")
}

fn attempt_path(base: &std::path::Path, attempt: i64) -> PathBuf {
    sibling(base, &format!(".a{attempt}.part"))
}

fn sibling(base: &std::path::Path, suffix: &str) -> PathBuf {
    let mut name = base.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

enum SinkAdmission {
    Join(Arc<DvrTransport>),
    Open(Arc<DvrTransport>),
    Replace(Arc<DvrTransport>),
}

/// What `tuner_capacity` tells a refused viewer: which channels are held, and
/// by what, so the client can offer to stop a recording rather than leaving
/// the viewer to guess.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct DvrHolder {
    pub(crate) channel_id: String,
    pub(crate) guide_number: String,
    pub(crate) channel_name: String,
    pub(crate) sinks: Vec<DvrHolderSink>,
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
impl DvrHolder {
    pub fn empty_for_test(channel_id: &str, guide_number: &str, channel_name: &str) -> Self {
        Self {
            channel_id: channel_id.to_owned(),
            guide_number: guide_number.to_owned(),
            channel_name: channel_name.to_owned(),
            sinks: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(crate) struct DvrHolderSink {
    pub(crate) recording_id: String,
    pub(crate) title: String,
    pub(crate) ends_at: i64,
}

/// One capture, as the Activity page sees it.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct DvrActivity {
    pub(crate) recording_id: String,
    pub title: String,
    pub channel_number: String,
    pub channel_name: String,
    pub owner_node_id: String,
    pub rule_name: Option<String>,
    pub bytes: u64,
    pub seconds_left: i64,
    pub percent: Option<u8>,
    pub path: Option<String>,
}

impl LiveTvManager {
    /// Both halves of the configuration from one settings read. Two reads
    /// would be two round trips on the replicated backend and could see two
    /// different commits.
    pub(crate) async fn dvr_configs(&self) -> Result<(LiveTvConfig, DvrConfig), LiveTvError> {
        let snapshot = self.store.settings_snapshot().await.map_err(|error| {
            LiveTvError::DeviceUnavailable(format!("reading live-TV settings: {error}"))
        })?;
        let live_tv = LiveTvConfig::from_snapshot(&snapshot, &self.node_id);
        self.observe_config(&live_tv);
        Ok((live_tv, DvrConfig::from_snapshot(&snapshot)))
    }

    /// An incumbent scheduler releases its own reservation after a fresh
    /// read says it has no current capture authority.
    #[cfg(target_os = "linux")]
    async fn capture_config_inactive_before(&self, deadline: std::time::Instant) -> bool {
        let Ok(Ok(snapshot)) =
            tokio::time::timeout_at(deadline.into(), self.store.settings_snapshot()).await
        else {
            return false;
        };
        let live_tv = LiveTvConfig::from_snapshot(&snapshot, &self.node_id);
        let dvr = DvrConfig::from_snapshot(&snapshot);
        std::time::Instant::now() < deadline
            && !(live_tv.owner_node_id == self.node_id && live_tv.enabled && dvr.enabled)
    }

    /// Channels currently held by captures, for the capacity refusal body.
    ///
    /// Only transports with a live recording: a transport only viewers hold
    /// is not a recording the client can offer to stop (plan L-03 §2.4 D3).
    pub fn transport_holders(&self) -> Vec<DvrHolder> {
        let transports = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.values().cloned().collect::<Vec<_>>()
        };
        transports
            .into_iter()
            .filter(|transport| !transport.live_sinks().is_empty())
            .map(|transport| DvrHolder {
                channel_id: transport.channel.id.clone(),
                guide_number: transport.channel.guide_number.clone(),
                channel_name: transport.channel.guide_name.clone(),
                sinks: transport
                    .live_sinks()
                    .into_iter()
                    .map(|sink| DvrHolderSink {
                        recording_id: sink.recording_id.clone(),
                        title: sink.title.clone(),
                        ends_at: sink.window.1,
                    })
                    .collect(),
            })
            .collect()
    }

    /// Channels a refused viewer could watch instead: transports someone is
    /// already watching or recording that would take one more viewer, so a
    /// `tuner_capacity` refusal can offer "watch 2.1 instead" (plan L-03
    /// §3.4). The same row shape as the holders; `sinks` names any recording
    /// on it.
    pub fn watchable_channels(&self) -> Vec<DvrHolder> {
        let transports = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.values().cloned().collect::<Vec<_>>()
        };
        let mut rows = transports
            .into_iter()
            .filter(|transport| {
                !transport.is_closing()
                    && transport.source_known()
                    && self.serving.running(transport.owner_serving_generation)
                    && (!transport.live_viewers().is_empty() || !transport.live_sinks().is_empty())
                    && transport.viewer_seats() < MAX_CONSUMERS_PER_TRANSPORT
            })
            .map(|transport| DvrHolder {
                channel_id: transport.channel.id.clone(),
                guide_number: transport.channel.guide_number.clone(),
                channel_name: transport.channel.guide_name.clone(),
                sinks: transport
                    .live_sinks()
                    .into_iter()
                    .map(|sink| DvrHolderSink {
                        recording_id: sink.recording_id.clone(),
                        title: sink.title.clone(),
                        ends_at: sink.window.1,
                    })
                    .collect(),
            })
            .collect::<Vec<_>>();
        rows.sort_by(|left, right| left.guide_number.cmp(&right.guide_number));
        rows
    }

    /// Live captures, for the Activity page.
    ///
    /// Anything on this server that holds a tuner and writes to a disk has to
    /// be attributable from inside the product: what it is, why it chose that
    /// work, and a way to stop it. These rows are that, for recording.
    pub fn recording_activities(&self) -> Vec<DvrActivity> {
        let now = unix_seconds();
        let transports = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.values().cloned().collect::<Vec<_>>()
        };
        let mut out = Vec::new();
        for transport in transports {
            for sink in transport.live_sinks() {
                let (start, end) = sink.window;
                let span = (end - start).max(1);
                let elapsed = (now - start).clamp(0, span);
                out.push(DvrActivity {
                    recording_id: sink.recording_id.clone(),
                    title: sink.title.clone(),
                    channel_number: transport.channel.guide_number.clone(),
                    channel_name: transport.channel.guide_name.clone(),
                    owner_node_id: self.node_id.clone(),
                    rule_name: None,
                    bytes: sink.bytes.load(Ordering::Relaxed),
                    seconds_left: (end - now).max(0),
                    percent: u8::try_from(elapsed.saturating_mul(100) / span).ok(),
                    path: sink.final_path().to_str().map(str::to_owned),
                });
            }
        }
        out.sort_by(|left, right| {
            left.channel_number
                .cmp(&right.channel_number)
                .then(left.title.cmp(&right.title))
        });
        out
    }

    /// Current owner-only capture evidence. Every age is derived from a
    /// monotonic clock, and every byte/rate sample was recorded only after a
    /// successful `write_all`; this never stats a file or touches the Store.
    pub fn capture_observation_snapshot(&self) -> DvrObservationSnapshot {
        let transports = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.values().cloned().collect::<Vec<_>>()
        };
        let recording_transports = transports
            .iter()
            .filter(|transport| !transport.live_sinks().is_empty())
            .count();
        let now = tokio::time::Instant::now().into_std();
        let mut observations = Vec::new();
        for transport in transports {
            if !self.serving.running(transport.owner_serving_generation) {
                continue;
            }
            let sinks = transport
                .sinks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            for sink in sinks {
                let sample = sink
                    .observation
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if sink.cancel.is_cancelled() && sample.phase != "finishing" {
                    continue;
                }
                let last_write_age_ms = sample
                    .last_write_at
                    .map(|at| now.duration_since(at).as_millis() as u64);
                observations.push(DvrCaptureObservation {
                    recording_id: sink.recording_id.clone(),
                    channel_id: sink.channel_id.clone(),
                    airing_start: sink.airing_start,
                    owner_node_id: self.node_id.clone(),
                    config_generation: transport.generation,
                    serving_generation: transport.owner_serving_generation,
                    attempt: sink.attempt,
                    phase: sample.phase.to_owned(),
                    // The registry was inspected synchronously for this
                    // response. Write age is separate: no bytes for 15 s can
                    // be a fresh, unhealthy observation rather than stale
                    // owner evidence.
                    observation_age_ms: 0,
                    last_write_age_ms,
                    first_write_at_ms: sample.first_write_at_ms,
                    attempt_bytes_written: sink.bytes.load(Ordering::Acquire),
                    prior_attempt_bytes: sink.prior_attempt_bytes,
                    write_bps: sample.write_bps(),
                    reason_code: sample.reason_code.clone(),
                    capture_service: sample.capture_service(now),
                });
            }
        }
        observations.sort_by(|left, right| {
            left.recording_id
                .cmp(&right.recording_id)
                .then(left.attempt.cmp(&right.attempt))
        });
        let observed_sink_count = observations.len();
        let truncated = observations.len() > DVR_OBSERVATIONS_MAX;
        observations.truncate(DVR_OBSERVATIONS_MAX);
        DvrObservationSnapshot {
            observed_sink_count,
            truncated,
            observations,
            recording_transports,
            storage_free_bytes: match self.dvr_storage_free_bytes.load(Ordering::Relaxed) {
                u64::MAX => None,
                value => Some(value),
            },
        }
    }

    /// Persist latched sink facts away from the tuner pump. A failed Store
    /// write leaves the event at the front of the queue with the same UUID so
    /// the next tick retries idempotently.
    async fn drain_dvr_observation_events(&self) -> Result<(), LiveTvError> {
        let transports = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.values().cloned().collect::<Vec<_>>()
        };
        for transport in transports {
            let sinks = transport
                .sinks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            for sink in sinks {
                loop {
                    let pending = sink
                        .observation
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .pending_events
                        .front()
                        .cloned();
                    let Some(pending) = pending else { break };
                    let event = DvrEventInput {
                        event_id: pending.event_id.clone(),
                        kind: pending.kind.to_owned(),
                        occurred_at_ms: pending.occurred_at_ms,
                        attempt: Some(sink.attempt),
                        actor_user_id: None,
                        reason_code: pending.reason_code.clone(),
                        facts_json: serde_json::json!({
                            "attempt_bytes_written": sink.bytes.load(Ordering::Acquire)
                        })
                        .to_string(),
                        actionable: pending.actionable,
                    };
                    self.store
                        .append_dvr_observation_event(
                            &sink.recording_id,
                            &self.node_id,
                            sink.attempt,
                            &event,
                        )
                        .await
                        .map_err(store_error)?;
                    let mut observation = sink
                        .observation
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if observation
                        .pending_events
                        .front()
                        .is_some_and(|event| event.event_id == pending.event_id)
                    {
                        observation.pending_events.pop_front();
                    }
                }
            }
        }
        Ok(())
    }

    /// Every serving worker may plan recordings; replicated capture claims
    /// choose the executor before it opens a file or tuner response.
    pub async fn dvr_loop(
        self: Arc<Self>,
        events: super::webhook::DvrEventSink,
        shutdown: CancellationToken,
    ) {
        let mut last_retention = 0_i64;
        #[cfg(target_os = "linux")]
        let mut capture_reservation: Option<crate::admission::ProtectedPlaybackLane> = None;
        loop {
            // The applied view says whether this node records (Live TV and
            // recording both on, A4). Only that case, or a node that holds a
            // transport, pays the Store's read, and the tick acts on the
            // Store's answer: a view that has not applied an enable saved
            // elsewhere must not close a transport or a capture started
            // under it. A node holding nothing has nothing to close, and
            // finalization re-reads the Store before it writes.
            let configs =
                match crate::live_tv::viewed_configs(&self.applied_view(), &self.node_id).await {
                    Ok((live_tv, dvr))
                        if (live_tv.owner_node_id == self.node_id
                            && live_tv.enabled
                            && dvr.enabled)
                            || self.holds_transports() =>
                    {
                        self.dvr_configs().await
                    }
                    viewed => viewed,
                };
            if let Ok((live_tv, dvr)) = configs {
                let ours = live_tv.owner_node_id == self.node_id;
                let capture_enabled = ours && live_tv.enabled && dvr.enabled;
                #[cfg(target_os = "linux")]
                if capture_enabled && capture_reservation.is_none() {
                    // Take the scheduling authority before recover or planning
                    // can encounter a due recording. The actual sink and
                    // transport retain their own lane through original cleanup.
                    let admission = self.encoding.admissions();
                    let deadline = std::time::Instant::now() + DVR_TICK;
                    capture_reservation = tokio::select! {
                        _ = shutdown.cancelled() => {
                            self.close_all_transports().await;
                            return;
                        }
                        lane = admission.acquire_protected_playback_lane(deadline) => lane.ok(),
                    };
                    if let Some(lane) = capture_reservation.as_mut() {
                        // This same original scheduler can commit capture
                        // promises. Panic or cancellation cannot certify its
                        // last submitted durable operation finished.
                        lane.arm_physical();
                    }
                }
                #[cfg(target_os = "linux")]
                let may_schedule = capture_enabled && capture_reservation.is_some();
                #[cfg(not(target_os = "linux"))]
                let may_schedule = capture_enabled;
                if may_schedule && self.serving.admit().is_some() {
                    let free = crate::live_tv::free_space_bytes(&dvr.root).await;
                    self.dvr_storage_free_bytes
                        .store(free.unwrap_or(u64::MAX), Ordering::Relaxed);
                    if let Err(error) = self
                        .dvr_tick(&live_tv, &dvr, &events, &mut last_retention)
                        .await
                    {
                        tracing::warn!(
                            code = error.code(),
                            "the recording tick did not complete; it will be retried"
                        );
                    }
                } else if !ours || !live_tv.enabled {
                    self.dvr_storage_free_bytes
                        .store(u64::MAX, Ordering::Relaxed);
                    // Not this node's work any more, or Live TV switched off.
                    // Close what we hold rather than leaving a tuner occupied
                    // by a feature the operator has turned off.
                    self.close_all_transports().await;
                } else if !dvr.enabled {
                    self.dvr_storage_free_bytes
                        .store(u64::MAX, Ordering::Relaxed);
                    // Recording switched off while Live TV stays on: stop the
                    // captures, and leave the transports viewers are watching
                    // (they are not the DVR's to close).
                    self.close_recordings().await;
                }
                // Finalization consumes sealed bytes, not tuner authority.
                // Disabling capture must still preserve useful partial work.
                if self.serving.admit().is_some() {
                    if !live_tv.enabled || !dvr.enabled {
                        self.finish_disabled_recordings(&events).await;
                    }
                    if let Err(error) = self.dvr_purge_deleted().await {
                        tracing::debug!(%error, "recording deletion will retry");
                    }
                }
                #[cfg(target_os = "linux")]
                if !capture_enabled {
                    // A local scheduler that has previously acquired capture
                    // authority only hands it back after a fresh direct read.
                    if capture_reservation.is_some()
                        && self
                            .capture_config_inactive_before(std::time::Instant::now() + DVR_TICK)
                            .await
                    {
                        if let Some(lane) = capture_reservation.take() {
                            lane.known_finished();
                        }
                    }
                }
            }
            tokio::select! {
                _ = shutdown.cancelled() => {
                    self.close_all_transports().await;
                    #[cfg(target_os = "linux")]
                    if let Some(lane) = capture_reservation.take() {
                        lane.known_finished();
                    }
                    return;
                }
                _ = tokio::time::sleep(DVR_TICK) => {}
            }
        }
    }

    async fn finish_disabled_recordings(&self, events: &super::webhook::DvrEventSink) {
        if let Ok(rows) = self.dvr_rows(&[DvrState::Recording]).await {
            if rows.is_empty() {
                return;
            }
            let Ok((live_tv, dvr)) = self.dvr_configs().await else {
                return;
            };
            if live_tv.enabled && dvr.enabled {
                return;
            }
            for row in rows {
                if self.stop_sink(&row.id, row.attempt).await == SinkStopResult::Settling {
                    continue;
                }
                if let Err(error) = self
                    .finish_row(
                        &row,
                        events,
                        unix_seconds(),
                        (row.capture_end - unix_seconds()).max(0),
                        None,
                        "recording disabled",
                        live_tv.generation,
                    )
                    .await
                {
                    tracing::debug!(recording = %row.id, %error, "finalization will retry");
                }
            }
        }
    }

    /// One pass. The order matters and is the whole tick:
    ///
    /// recover before scheduling, so a restarted owner resumes what it was
    /// already doing before it plans anything new; terminalise before
    /// allocating, so a tuner is never planned for an airing that can no
    /// longer usefully start; and start last, so a start always acts on a plan
    /// made in this same pass.
    async fn dvr_tick(
        self: &Arc<Self>,
        live_tv: &LiveTvConfig,
        dvr: &DvrConfig,
        events: &super::webhook::DvrEventSink,
        last_retention: &mut i64,
    ) -> Result<(), LiveTvError> {
        // Read once at the top and carry it through every conditional write:
        // a settings save mid-tick must land no rows from the configuration it
        // replaced. Same discipline as the live path, where a session keeps
        // the `config_generation` it started under and `validate_start_config`
        // ends it once a newer one is observed.
        let generation = live_tv.generation;
        let now = unix_seconds();

        if let Err(error) = self.drain_dvr_observation_events().await {
            tracing::warn!(%error, "could not persist pending DVR observations");
        }
        self.dvr_recover(live_tv, dvr, events, generation, now)
            .await?;
        self.dvr_expand(live_tv, dvr, now).await?;
        self.dvr_reconcile(live_tv, generation, now).await?;
        self.dvr_consume_stops(events, generation).await?;
        self.dvr_terminalise(generation, now).await?;
        self.dvr_allocate(live_tv, dvr, generation, now).await?;
        self.dvr_start(live_tv, dvr, events, generation, now)
            .await?;
        if let Err(error) = self.drain_dvr_observation_events().await {
            tracing::warn!(%error, "could not persist pending DVR observations");
        }
        self.dvr_finish(events, generation, now).await?;
        self.dvr_purge_deleted().await?;
        if now - *last_retention >= DVR_RETENTION_INTERVAL_S {
            *last_retention = now;
            self.dvr_retain(now).await?;
            self.store
                .prune_dvr_events(
                    now.saturating_mul(1000)
                        .saturating_sub(DVR_EVENT_RETENTION_MS),
                    DVR_EVENT_PRUNE_BATCH,
                )
                .await
                .map_err(store_error)?;
        }
        Ok(())
    }

    /// Step 1 — resume what this owner was doing before it stopped being able
    /// to do it.
    ///
    /// A row in `recording` with no live sink is a capture whose worker is
    /// gone: the process restarted, the owner changed, or the transport
    /// failed. While there is still a useful amount of programme left, open
    /// the next attempt — a new file, so the old process draining into the
    /// previous one cannot corrupt it — and record the gap. Otherwise finish
    /// what is on disk honestly.
    async fn dvr_recover(
        self: &Arc<Self>,
        live_tv: &LiveTvConfig,
        dvr: &DvrConfig,
        events: &super::webhook::DvrEventSink,
        generation: i64,
        now: i64,
    ) -> Result<(), LiveTvError> {
        let live = self.live_recording_ids();
        let rows = self.dvr_rows(&[DvrState::Recording]).await?;
        for row in rows {
            if self.capture_owners.unsettled(&row.id) {
                continue;
            }
            if self
                .resource_capture(&row.id)
                .await?
                .is_some_and(|c| c.expires_at_ms > super::resource::now_ms())
            {
                continue;
            }
            if live.contains(&row.id) {
                continue;
            }
            if self
                .sink_interruption_reason(&row.id, row.attempt)
                .is_none()
            {
                let interruption = DvrEventInput {
                    // Stable across retries: an owner that could not recover on
                    // this tick must not add the same interruption every 15 s.
                    event_id: format!("worker-lost:{}:{}", row.id, row.attempt),
                    kind: "capture_interrupted".to_owned(),
                    occurred_at_ms: now.saturating_mul(1_000),
                    attempt: Some(row.attempt),
                    actor_user_id: None,
                    reason_code: Some("worker_lost".to_owned()),
                    facts_json: serde_json::json!({}).to_string(),
                    actionable: true,
                };
                if let Err(error) = self
                    .store
                    .append_dvr_observation_event(
                        &row.id,
                        &self.node_id,
                        row.attempt,
                        &interruption,
                    )
                    .await
                {
                    tracing::warn!(recording = %row.id, %error, "could not persist worker-loss event");
                }
            }
            if let Err(error) = self
                .store
                .mark_dvr_history_gap(&row.id, &self.node_id, row.attempt)
                .await
            {
                // Provenance is advisory to the recovery path. A database
                // hiccup must not consume the remaining capture window.
                tracing::warn!(recording = %row.id, %error, "could not mark recovered DVR history incomplete");
            }
            // `started_at_ms`, never `created_at_ms`: the row was inserted by
            // expansion, possibly a fortnight before the capture opened, and a
            // capture that failed before its first 30-second progress write
            // would otherwise report a two-week gap.
            let last_progress = row
                .last_progress_ms
                .or(row.started_at_ms)
                .unwrap_or(row.created_at_ms)
                / 1000;
            let gap = (now - last_progress).max(0);
            if now < row.capture_end - DVR_MIN_USEFUL_S && row.attempt < DVR_ATTEMPTS_MAX {
                let attempt = row.attempt + 1;
                match self
                    .attach_sink(live_tv, dvr, &row, attempt, generation)
                    .await
                {
                    Ok(()) => {
                        tracing::info!(recording = %row.id, attempt, "recording capture reclaimed");
                        continue;
                    }
                    Err(error) => {
                        tracing::warn!(
                            recording = %row.id,
                            code = error.code(),
                            "could not resume a capture; it will be retried next tick"
                        );
                        continue;
                    }
                }
            }
            let reason = if row.attempt >= DVR_ATTEMPTS_MAX {
                "attempts exhausted"
            } else {
                "worker lost"
            };
            if let Err(error) = self
                .finish_row(&row, events, now, gap, None, reason, generation)
                .await
            {
                tracing::debug!(recording = %row.id, %error, "finalization deferred to an eligible storage worker");
            }
        }
        Ok(())
    }

    /// Step 2 — materialise the airings every enabled rule matches.
    ///
    /// Insert-if-absent, always. A rule that keeps matching an airing the
    /// viewer skipped must not bring it back, and this is the only place that
    /// could.
    async fn dvr_expand(
        &self,
        live_tv: &LiveTvConfig,
        dvr: &DvrConfig,
        now: i64,
    ) -> Result<(), LiveTvError> {
        let rules = self.store.list_dvr_rules().await.map_err(store_error)?;
        if rules.is_empty() || !live_tv.guide_fetches() {
            return Ok(());
        }
        let Some(guide) = self.local_guide_view(live_tv).await else {
            return Ok(());
        };
        let window = GuideWindow {
            start: now,
            end: now + DVR_SCHEDULE_DAYS_MAX * 86_400,
        };
        let lineup = self.cached_lineup(live_tv).await;
        let at_ms = now.saturating_mul(1000);
        for channel in &guide.guide.channels {
            let name = lineup
                .iter()
                .find(|entry| entry.id == channel.id)
                .map(|entry| entry.guide_name.clone())
                .unwrap_or_else(|| channel.guide_number.clone());
            for programme in channel.programmes_in(&window) {
                if programme.start <= now {
                    continue;
                }
                // Highest-priority matching rule wins the row it creates; the
                // rest are simply also true, and reconciliation keeps the
                // pointer current if priorities change later.
                let Some(rule) = rules
                    .iter()
                    .filter(|rule| guide_rows::rule_matches(rule, &channel.id, programme))
                    .min_by_key(|rule| rule.priority)
                else {
                    continue;
                };
                let row = guide_rows::recording_from_programme(
                    &guide_rows::ResolvedChannel {
                        id: channel.id.clone(),
                        guide_number: channel.guide_number.clone(),
                        name: name.clone(),
                    },
                    programme,
                    DvrOrigin::Rule,
                    Some(rule.id.clone()),
                    Some(rule.owner_user_id),
                    rule.pad_start_s,
                    rule.pad_end_s,
                    at_ms,
                );
                let event = DvrEventInput {
                    event_id: uuid::Uuid::new_v4().to_string(),
                    kind: "scheduled".to_owned(),
                    occurred_at_ms: at_ms,
                    attempt: None,
                    actor_user_id: Some(rule.owner_user_id),
                    reason_code: None,
                    facts_json: serde_json::json!({"origin": "rule", "rule_id": rule.id})
                        .to_string(),
                    actionable: false,
                };
                match self
                    .store
                    .insert_dvr_airing_with_event(&row, &event)
                    .await
                    .map_err(store_error)?
                {
                    DvrInsertOutcome::Inserted => tracing::info!(
                        recording = %row.id,
                        rule = %rule.name,
                        title = %row.title,
                        "scheduled a recording from a rule"
                    ),
                    DvrInsertOutcome::Exists(_) => {}
                }
                let _ = dvr;
            }
        }
        Ok(())
    }

    /// Step 3 — keep every pending row pointing at a rule that still wants it,
    /// and surface the ones nothing does.
    async fn dvr_reconcile(
        &self,
        live_tv: &LiveTvConfig,
        generation: i64,
        now: i64,
    ) -> Result<(), LiveTvError> {
        let rules = self.store.list_dvr_rules().await.map_err(store_error)?;
        let rows = self.dvr_rows(DvrState::PENDING).await?;
        if rows.is_empty() {
            return Ok(());
        }
        // An empty guide is what the cache returns while it is cold, for a
        // generation that has just changed, and past the stale window — none
        // of which is evidence that a programme moved. Reconciling against one
        // would withdraw every rule row and, worse, mark every manual row
        // `stale`, from which nothing brings it back. A settings save would
        // have silently killed every recording a person had asked for.
        let window = GuideWindow {
            start: now - 3600,
            end: now + DVR_SCHEDULE_DAYS_MAX * 86_400,
        };
        let guide = if live_tv.guide_fetches() {
            self.local_guide_view(live_tv)
                .await
                .filter(|view| !view.guide.channels.is_empty())
        } else {
            None
        };
        let mut repoint = Vec::new();
        for row in rows {
            // Does the guide still carry this exact airing, under this title?
            let still_listed = guide.as_ref().map(|guide| {
                guide.guide.channels.iter().any(|channel| {
                    channel.id == row.channel_id
                        && channel.programmes_in(&window).iter().any(|programme| {
                            programme.start == row.airing_start && programme.title == row.title
                        })
                })
            });
            if still_listed == Some(false) && row.airing_start > now {
                match row.origin {
                    DvrOrigin::Rule => {
                        self.transition(
                            &row.id,
                            DvrState::PENDING,
                            DvrState::Withdrawn,
                            Some("the guide no longer lists this programme at that time"),
                            DvrStatePatch::None,
                            Some(generation),
                        )
                        .await?;
                    }
                    // A person asked for this one, so it is theirs to
                    // re-decide. Surfaced, never withdrawn.
                    DvrOrigin::Manual => {
                        if row.state != DvrState::Stale {
                            self.transition(
                                &row.id,
                                DvrState::PENDING,
                                DvrState::Stale,
                                Some("the programme moved or was renamed"),
                                DvrStatePatch::None,
                                Some(generation),
                            )
                            .await?;
                        }
                    }
                }
                continue;
            }
            if row.origin != DvrOrigin::Rule {
                // A manual row marked `stale` because its programme vanished
                // is scheduled again the moment the guide lists it once more.
                // Without this, `stale` is a one-way door: nothing else moves
                // a row out of it, and the viewer cannot even re-create the
                // recording, because the airing is already spoken for.
                if row.state == DvrState::Stale && still_listed == Some(true) {
                    self.transition(
                        &row.id,
                        &[DvrState::Stale],
                        DvrState::Scheduled,
                        None,
                        DvrStatePatch::None,
                        Some(generation),
                    )
                    .await?;
                }
                continue;
            }
            let owner = guide.as_ref().and_then(|guide| {
                let programme = guide.guide.channels.iter().find_map(|channel| {
                    (channel.id == row.channel_id)
                        .then(|| {
                            channel
                                .programmes_in(&window)
                                .iter()
                                .find(|programme| programme.start == row.airing_start)
                        })
                        .flatten()
                })?;
                rules
                    .iter()
                    .filter(|rule| guide_rows::rule_matches(rule, &row.channel_id, programme))
                    .min_by_key(|rule| rule.priority)
                    .map(|rule| rule.id.clone())
            });
            match owner {
                Some(rule_id) => {
                    if row.rule_id.as_deref() != Some(rule_id.as_str()) {
                        repoint.push((row.id.clone(), Some(rule_id)));
                    }
                    // A row that was withdrawn and now matches again comes
                    // back: withdrawal is the absence of a rule, not a
                    // decision anybody made.
                    if row.state == DvrState::Withdrawn {
                        self.transition(
                            &row.id,
                            &[DvrState::Withdrawn],
                            DvrState::Scheduled,
                            None,
                            DvrStatePatch::None,
                            Some(generation),
                        )
                        .await?;
                    }
                }
                None if guide.is_some() && row.state != DvrState::Withdrawn => {
                    self.transition(
                        &row.id,
                        DvrState::PENDING,
                        DvrState::Withdrawn,
                        Some("no enabled rule matches this programme any more"),
                        DvrStatePatch::None,
                        Some(generation),
                    )
                    .await?;
                }
                None => {}
            }
        }
        if !repoint.is_empty() {
            self.store
                .repoint_dvr_rule_rows(&repoint, now.saturating_mul(1000))
                .await
                .map_err(store_error)?;
        }
        Ok(())
    }

    /// Step 4 — act on the Stop a viewer pressed, possibly on another node.
    async fn dvr_consume_stops(
        &self,
        events: &super::webhook::DvrEventSink,
        generation: i64,
    ) -> Result<(), LiveTvError> {
        let rows = self.dvr_rows(&[DvrState::Recording]).await?;
        for row in rows {
            if row.stop_requested_at_ms.is_none() {
                continue;
            }
            let now = unix_seconds();
            // Read the probe's facts before the transport closes: `stop_sink`
            // may take the last sink with it, and a sidecar without the source
            // codec is the one thing a stopped recording would otherwise lack
            // that a completed one has.
            let facts = self.transport_source_facts(&row.channel_id);
            self.begin_finishing(&row.id, row.attempt);
            if let Err(error) = self.drain_dvr_observation_events().await {
                tracing::warn!(recording = %row.id, %error, "could not persist finishing event");
                self.store
                    .mark_dvr_history_gap(&row.id, &self.node_id, row.attempt)
                    .await
                    .map_err(store_error)?;
            }
            if self.stop_sink(&row.id, row.attempt).await == SinkStopResult::Settling {
                tracing::warn!(
                    recording = %row.id,
                    "capture file is still settling; stop will finish on the next DVR tick"
                );
                continue;
            }
            if let Err(error) = self
                .finish_row_with_facts(
                    &row,
                    facts,
                    events,
                    now,
                    0,
                    row.stop_requested_by_user_id,
                    "stopped by a viewer",
                    generation,
                )
                .await
            {
                tracing::debug!(recording = %row.id, %error, "stopped recording finalization deferred");
            }
            self.close_finished_transports().await;
        }
        Ok(())
    }

    /// Step 5 — anything that can no longer usefully start never starts.
    ///
    /// Without this a restarted owner would find an airing whose window closed
    /// hours ago still marked `scheduled`, tune its channel, and record
    /// whatever happens to be on now under last night's title.
    async fn dvr_terminalise(&self, generation: i64, now: i64) -> Result<(), LiveTvError> {
        for row in self.dvr_rows(DvrState::PENDING).await? {
            if now < row.capture_end - DVR_MIN_USEFUL_S {
                continue;
            }
            let reason = match row.state {
                DvrState::Conflict => row
                    .state_reason
                    .clone()
                    .unwrap_or_else(|| "no tuner was free".to_owned()),
                DvrState::Withdrawn | DvrState::Stale => {
                    "the programme was no longer scheduled".to_owned()
                }
                _ => "the server was not recording when it should have started".to_owned(),
            };
            self.transition(
                &row.id,
                DvrState::PENDING,
                DvrState::Missed,
                Some(&reason),
                DvrStatePatch::None,
                Some(generation),
            )
            .await?;
        }
        Ok(())
    }

    /// Step 6 — recompute which airings have a tuner.
    async fn dvr_allocate(
        &self,
        live_tv: &LiveTvConfig,
        dvr: &DvrConfig,
        generation: i64,
        now: i64,
    ) -> Result<(), LiveTvError> {
        let rows = self
            .dvr_rows(&[DvrState::Scheduled, DvrState::Conflict, DvrState::Recording])
            .await?
            .into_iter()
            .filter(|row| row.capture_start <= now + DVR_SCHEDULE_DAYS_MAX * 86_400)
            .collect::<Vec<_>>();
        if rows.is_empty() {
            return Ok(());
        }
        let priorities = self
            .store
            .list_dvr_rules()
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|rule| (rule.id, rule.priority))
            .collect::<BTreeMap<_, _>>();
        let plan = schedule::allocate(
            &rows,
            dvr.recording_slots(live_tv.max_sessions),
            // A local disk reading cannot reject work for the whole cluster.
            true,
            &|rule_id| priorities.get(rule_id).copied().unwrap_or(i64::MAX),
        );
        for entry in plan {
            let current = rows.iter().find(|row| row.id == entry.id);
            let unchanged = current.is_some_and(|row| {
                row.state == entry.state && row.state_reason.as_deref() == entry.reason.as_deref()
            });
            if unchanged {
                continue;
            }
            self.transition(
                &entry.id,
                &[DvrState::Scheduled, DvrState::Conflict],
                entry.state,
                entry.reason.as_deref(),
                DvrStatePatch::None,
                Some(generation),
            )
            .await?;
        }
        Ok(())
    }

    /// Step 7 — open the captures whose moment has come.
    async fn dvr_start(
        self: &Arc<Self>,
        live_tv: &LiveTvConfig,
        dvr: &DvrConfig,
        events: &super::webhook::DvrEventSink,
        generation: i64,
        now: i64,
    ) -> Result<(), LiveTvError> {
        let live = self.live_recording_ids();
        for row in self.dvr_rows(&[DvrState::Scheduled]).await? {
            if row.capture_start > now || now >= row.capture_end - DVR_MIN_USEFUL_S {
                continue;
            }
            if live.contains(&row.id) {
                continue;
            }
            if let Err(error) = self.attach_sink(live_tv, dvr, &row, 1, generation).await {
                tracing::warn!(
                    recording = %row.id,
                    code = error.code(),
                    "could not start a capture; it will be retried next tick"
                );
                continue;
            }
            // If the row moved under us — a viewer cancelled it, or the
            // configuration generation changed — the capture that is already
            // opened has no row to belong to. Close it rather than letting a
            // file grow for a recording nobody asked for.
            let claimed = self.resource_capture(&row.id).await?.is_some_and(|c| {
                c.worker == self.resource_worker() && c.epoch == 1 && !c.stopped && !c.deleted
            });
            if !claimed {
                tracing::info!(
                    recording = %row.id,
                    "the recording changed under its own start; closing the capture"
                );
                let _ = self.stop_sink(&row.id, 1).await;
                self.close_finished_transports().await;
                continue;
            }
            tracing::info!(
                recording = %row.id,
                title = %row.title,
                channel = %row.guide_number,
                "recording started"
            );
            events.enqueue(super::webhook::DvrEvent::RecordingStarted {
                recording_id: row.id.clone(),
                channel_id: row.channel_id.clone(),
                guide_number: row.guide_number.clone(),
                title: row.title.clone(),
                airing_start: row.airing_start,
                capture_end: row.capture_end,
            });
        }
        Ok(())
    }

    /// Step 8 — close the captures whose window has passed.
    async fn dvr_finish(
        &self,
        events: &super::webhook::DvrEventSink,
        generation: i64,
        now: i64,
    ) -> Result<(), LiveTvError> {
        let transports = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.values().cloned().collect::<Vec<_>>()
        };
        let mut finished = HashSet::new();
        for transport in &transports {
            for sink in transport.live_sinks() {
                if now < sink.window.1 {
                    continue;
                }
                finished.insert(sink.recording_id.clone());
            }
        }
        for row in self.dvr_rows(&[DvrState::Recording]).await? {
            if !finished.contains(&row.id) && now < row.capture_end {
                continue;
            }
            // Always through `stop_sink`, which flushes and takes the file.
            // Cancelling alone leaves a buffered `tokio::fs::File` whose last
            // writes have not reached the kernel, and the concatenation below
            // would then copy a short part and unlink it — losing exactly the
            // end of every recording that finished normally.
            self.begin_finishing(&row.id, row.attempt);
            if let Err(error) = self.drain_dvr_observation_events().await {
                tracing::warn!(recording = %row.id, %error, "could not persist finishing event");
                self.store
                    .mark_dvr_history_gap(&row.id, &self.node_id, row.attempt)
                    .await
                    .map_err(store_error)?;
            }
            if self.stop_sink(&row.id, row.attempt).await == SinkStopResult::Settling {
                tracing::warn!(
                    recording = %row.id,
                    "capture file is still settling; assembly waits for the next DVR tick"
                );
                continue;
            }
            if let Err(error) = self
                .finish_row(&row, events, now, 0, None, "capture complete", generation)
                .await
            {
                tracing::debug!(recording = %row.id, %error, "completed recording finalization deferred");
            }
        }
        self.close_finished_transports().await;
        Ok(())
    }

    /// Remove the files of recordings a person deleted.
    ///
    /// The route writes the decision and cannot act on it: a viewer may press
    /// Delete on any node, and only the owner has the DVR root. So a `deleted`
    /// row that still names a path is a standing instruction, consumed here
    /// and then cleared — which is also what stops this running twice on the
    /// same file for ever.
    async fn dvr_purge_deleted(&self) -> Result<(), LiveTvError> {
        for row in self.dvr_rows(&[DvrState::Deleted]).await? {
            if row.path.is_none() {
                // Older versions purged the disk file but retained its
                // catalog links. Repair those rows without raising the scan
                // deletion budget or touching unrelated missing media.
                if row.item_id.is_some() || row.file_id.is_some() {
                    self.store
                        .purge_dvr_recording_catalog(&row.id)
                        .await
                        .map_err(store_error)?;
                }
                continue;
            }
            if !self.delete_recording_files(&row).await {
                continue;
            }
            // Keep the path until catalog cleanup succeeds, so a failed
            // replicated write is retried on the next owner tick.
            self.store
                .purge_dvr_recording_catalog(&row.id)
                .await
                .map_err(store_error)?;
            self.transition(
                &row.id,
                &[DvrState::Deleted],
                DvrState::Deleted,
                row.state_reason.as_deref(),
                DvrStatePatch::Purged,
                None,
            )
            .await?;
        }
        Ok(())
    }

    /// Step 9 — apply each rule's keep policy, hourly.
    async fn dvr_retain(&self, now: i64) -> Result<(), LiveTvError> {
        let rules = self.store.list_dvr_rules().await.map_err(store_error)?;
        let rows = self.dvr_rows(&[DvrState::Done, DvrState::Partial]).await?;
        for rule in rules {
            let mut mine = rows
                .iter()
                .filter(|row| row.rule_id.as_deref() == Some(rule.id.as_str()))
                .collect::<Vec<_>>();
            mine.sort_by_key(|row| std::cmp::Reverse(row.airing_start));
            let doomed: Vec<&&DvrRecording> = match rule.keep_mode {
                DvrKeepMode::All => Vec::new(),
                DvrKeepMode::LastN => mine.iter().skip(rule.keep_value.max(0) as usize).collect(),
                DvrKeepMode::Days => mine
                    .iter()
                    .filter(|row| now - row.airing_start > rule.keep_value.max(0) * 86_400)
                    .collect(),
                DvrKeepMode::UntilWatched => {
                    // "Until watched" means the rule's owner watched it — not
                    // anyone in the house. A recording deleted because a
                    // different viewer finished it is the failure this policy
                    // exists to avoid. A row the scan has not linked yet has
                    // no item to have been watched, and is therefore kept.
                    let mut watched = Vec::new();
                    for row in &mine {
                        let Some(item_id) = row.item_id else {
                            continue;
                        };
                        let seen = self
                            .store
                            .watch_state(rule.owner_user_id, item_id)
                            .await
                            .map_err(store_error)?
                            .is_some_and(|state| state.watched);
                        if seen {
                            watched.push(*row);
                        }
                    }
                    mine.iter().filter(|row| watched.contains(row)).collect()
                }
            };
            for row in doomed {
                self.transition(
                    &row.id,
                    &[DvrState::Done, DvrState::Partial],
                    DvrState::Deleted,
                    Some(&format!(
                        "removed by the rule's keep policy ({})",
                        rule.name
                    )),
                    DvrStatePatch::None,
                    None,
                )
                .await?;
            }
        }
        Ok(())
    }

    // ---- capture plumbing -------------------------------------------------

    /// Join the transport already tuned to this channel, or open a new one.
    ///
    /// Opening needs a tuner slot; joining does not, because the bytes are
    /// already being received and a second file costs no hardware.
    pub(crate) async fn attach_sink(
        self: &Arc<Self>,
        live_tv: &LiveTvConfig,
        dvr: &DvrConfig,
        row: &DvrRecording,
        attempt: i64,
        generation: i64,
    ) -> Result<(), LiveTvError> {
        // Scheduled recordings do not enter through HTTP. Serialize their
        // complete capture admission with the native shutdown fence as well.
        let admission = self
            .serving
            .serving
            .try_restart_admission()
            .await
            .ok_or_else(|| {
                LiveTvError::OwnerUnavailable("this node is preparing for restart".to_owned())
            })?;
        #[cfg(target_os = "linux")]
        let protection = {
            let remaining = row
                .capture_end
                .saturating_sub(DVR_MIN_USEFUL_S)
                .saturating_sub(unix_seconds())
                .max(0) as u64;
            let deadline = std::time::Instant::now()
                .checked_add(std::time::Duration::from_secs(remaining))
                .ok_or_else(|| {
                    LiveTvError::OwnerUnavailable("recording window is invalid".into())
                })?;
            self.encoding
                .admissions()
                .acquire_protected_playback_lane(deadline)
                .await
                .map_err(|reason| LiveTvError::OwnerUnavailable(reason.into()))?
        };
        let capture = self.capture_owners.reserve_original(
            &row.id,
            attempt,
            admission,
            #[cfg(target_os = "linux")]
            Some(protection),
        )?;
        if dvr.root.trim().is_empty() {
            return Err(LiveTvError::InvalidConfig(
                "no DVR root is configured, so a recording has nowhere to go".to_owned(),
            ));
        }
        if super::free_space_bytes(&dvr.root)
            .await
            .is_some_and(|free| {
                free < (dvr.free_floor_gb.max(0) as u64).saturating_mul(1_000_000_000)
            })
        {
            return Err(LiveTvError::Capacity(
                "this worker's recording storage is below its free-space floor".into(),
            ));
        }
        let snapshot = self.local_snapshot(live_tv, true, false).await?;
        let device_id = snapshot.device.device_id.clone();
        let mut effective = live_tv.clone();
        effective.max_sessions = live_tv.max_sessions.min(snapshot.device.tuner_count);
        let channel = snapshot
            .channels
            .into_iter()
            .find(|channel| channel.id == row.channel_id)
            .ok_or_else(|| {
                LiveTvError::ChannelNotFound(
                    "the channel this recording names is not in the lineup".to_owned(),
                )
            })?;
        if channel.drm {
            return Err(LiveTvError::DrmUnsupported(
                "this channel is protected and cannot be recorded".to_owned(),
            ));
        }
        let base = self.recording_base_path(dvr, row);
        let address = live_tv.device_ipv4.ok_or_else(|| {
            LiveTvError::InvalidConfig("an HDHomeRun IPv4 address is required".to_owned())
        })?;
        let client = self
            .client
            .as_ref()
            .map_err(|error| {
                LiveTvError::DeviceUnavailable(format!("the HTTP client is unavailable: {error}"))
            })?
            .clone();
        let serving_generation = self.serving.admit().ok_or_else(|| {
            LiveTvError::OwnerUnavailable(crate::serving_fence::SERVING_FENCED_MESSAGE.to_owned())
        })?;

        let storage_id = capture.storage_identity(&dvr.root).await.map_err(|error| {
            LiveTvError::InvalidConfig(format!("DVR storage identity: {error}"))
        })?;
        let (authority, command) =
            self.prepare_capture_claim(&effective, dvr, row, &device_id, &base, storage_id);
        let transport_admission = tokio::time::timeout(
            super::STARTUP_TIMEOUT,
            self.capture_owners.transport_admission(&row.channel_id),
        )
        .await
        .map_err(|_| {
            LiveTvError::OwnerUnavailable("the previous tuner reservation is still settling".into())
        })?;
        let claim = capture
            .claim_with_admission(authority, command, &transport_admission)
            .await?;
        // Preserve the original post-await current-incarnation fence. Cleanup
        // still retains the old claim's actual worker, not this fresh value.
        self.validate_capture_claim(&claim)?;
        if !capture.demand_alive() {
            return Err(LiveTvError::OwnerUnavailable(
                "original capture was stopped during admission".into(),
            ));
        }
        let base = PathBuf::from(&claim.base_path);
        if claim.epoch != attempt {
            return Err(LiveTvError::Conflict(
                "the recording attempt changed; retry the current claim".into(),
            ));
        }

        // Decide about the tuner before touching the disk. The attempt file is
        // created with `O_EXCL`, so a file left behind by a refusal makes this
        // attempt number unusable for ever: the retry next tick would find its
        // own orphan and read it as a fenced predecessor's. Every fallible step
        // that does not need the file therefore happens first, and the two
        // that remain after it undo themselves.
        //
        // The decision and the reservation are one registry lock hold (plan
        // L-03 §2.4 D2): a new transport is inserted here, before the file is
        // opened, holding the seat this sink will take; a joined transport
        // has that seat reserved on it. Nothing is ever inserted over a live
        // entry.
        #[cfg(target_os = "linux")]
        let transport_protection = self
            .encoding
            .admissions()
            .try_acquire_protected_playback_lane()
            .map_err(|reason| LiveTvError::OwnerUnavailable(reason.into()))?;
        let mut retried = false;
        let (transport, opened) = loop {
            let decision = {
                let mut registry = self
                    .registry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if registry.closing {
                    return Err(LiveTvError::OwnerUnavailable(
                        "this node is shutting down".to_owned(),
                    ));
                }
                match registry.transports.get(&row.channel_id).cloned() {
                    Some(transport)
                        if !transport.is_closing()
                            && transport.same_tuner(&device_id, address)
                            && self.serving.running(transport.owner_serving_generation)
                            && schedule::may_share_transport(
                                transport.open_until(),
                                row.capture_start,
                            ) =>
                    {
                        // A recording joining a transport only viewers hold
                        // needs no tuner, but it turns that transport into a
                        // recording transport, so the reserve is asked now
                        // (plan §3.4).
                        if !transport.is_recording()
                            && !registry.may_add_recording(live_tv.max_sessions, dvr.tuner_reserve)
                        {
                            return Err(LiveTvError::Capacity(
                                "no recording slot is free for this channel's tuner".to_owned(),
                            ));
                        }
                        if transport.reserve_seat() {
                            SinkAdmission::Join(transport)
                        } else {
                            SinkAdmission::Replace(transport)
                        }
                    }
                    Some(transport) => SinkAdmission::Replace(transport),
                    None => {
                        if !registry.may_open_transport(live_tv.max_sessions, dvr.tuner_reserve) {
                            return Err(LiveTvError::Capacity(
                                "no tuner is free for this recording".to_owned(),
                            ));
                        }
                        let transport = DvrTransport::new(TransportInit {
                            channel: channel.clone(),
                            generation,
                            owner_serving_generation: serving_generation,
                            device_id: device_id.clone(),
                            address,
                            origin: TransportOrigin::Recording,
                            scratch: self.transport_scratch(),
                            metrics: Arc::clone(&self.metrics),
                            seats: 1,
                        });
                        registry
                            .transports
                            .insert(row.channel_id.clone(), Arc::clone(&transport));
                        self.wake_settings_observer();
                        SinkAdmission::Open(transport)
                    }
                }
            };
            match decision {
                SinkAdmission::Join(transport) => break (transport, false),
                SinkAdmission::Open(transport) => break (transport, true),
                SinkAdmission::Replace(existing) => {
                    // An entry that cannot take this sink: closing, fenced,
                    // another device, or its windows have passed. Viewers
                    // still watching it are not the DVR's to end.
                    if !existing.is_closing() && !existing.live_viewers().is_empty() {
                        return Err(LiveTvError::Capacity(
                            "this channel's tuner is held by viewers on a connection a recording cannot share"
                                .to_owned(),
                        ));
                    }
                    if retried {
                        return Err(LiveTvError::Capacity(
                            "this channel's previous tuner connection is still closing".to_owned(),
                        ));
                    }
                    retried = true;
                    self.close_transport_arc(existing).await;
                }
            }
        };

        let seat = CaptureSeat {
            manager: self,
            transport: Arc::clone(&transport),
            opened,
            armed: true,
        };
        // No open file crosses this metadata await.
        let prior_attempt_bytes = prior_attempt_bytes(&base, attempt).await;
        let file = match capture.open(attempt_path(&base, attempt)).await {
            Ok(file) => file,
            Err(error) => {
                return Err(LiveTvError::StreamFailed(format!(
                    "opening attempt {attempt}: {error}"
                )));
            }
        };
        let cancel = capture.cancellation();
        let sink = Arc::new(DvrSink {
            capture: Some(capture),
            recording_id: row.id.clone(),
            channel_id: row.channel_id.clone(),
            airing_start: row.airing_start,
            title: row.title.clone(),
            attempt,
            window: (row.capture_start, row.capture_end),
            base: base.clone(),
            writer: std::sync::Mutex::new(None),
            writer_task: OriginalTask::default(),
            bytes: AtomicU64::new(0),
            prior_attempt_bytes,
            observation: std::sync::Mutex::new(DvrSinkObservation::new(attempt)),
            metrics: Arc::downgrade(&self.metrics),
            cancel,
        });
        start_sink_writer(&sink, Box::new(file), Arc::clone(&transport.delivered));

        // Publish the sink only once its file is open, so the fan-out never
        // sees a sink it cannot write to; then give back the seat that kept
        // the transport from retiring while the file was opened.
        let attached = transport.attach_sink(Arc::clone(&sink));
        if !attached {
            drop(transport_admission);
            let _ = settle_sink(&sink).await;
            return Err(LiveTvError::StreamFailed(
                "this channel's tuner connection closed while the recording file was opened"
                    .to_owned(),
            ));
        }
        seat.commit();
        if opened {
            self.spawn_transport_worker(
                &transport,
                client,
                (transport_admission, None),
                (&claim.ingest_id, claim.ingest_epoch),
                #[cfg(target_os = "linux")]
                transport_protection,
            );
        }
        Ok(())
    }

    /// Forget a transport that was reserved and never started: it holds no
    /// tuner, so there is nothing to join; it only has to leave the registry
    /// and let anyone waiting on it proceed.
    pub(crate) fn abandon_unstarted_transport(&self, transport: &Arc<DvrTransport>) {
        transport.cancel.cancel();
        {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let key = transport.channel.id.clone();
            if registry
                .transports
                .get(&key)
                .is_some_and(|current| Arc::ptr_eq(current, transport))
            {
                registry.transports.remove(&key);
            }
        }
        transport.finish(&Err(LiveTvError::StreamFailed(
            "the tuner connection was never opened".into(),
        )));
        transport.closed.cancel();
    }

    /// Start the one task that owns a transport's tuner response.
    pub(super) fn spawn_transport_worker(
        self: &Arc<Self>,
        transport: &Arc<DvrTransport>,
        client: reqwest::Client,
        admission: (
            capture_owner::TransportAdmission,
            Option<tokio_util::sync::DropGuard>,
        ),
        (ingest_id, ingest_epoch): (&str, i64),
        #[cfg(target_os = "linux")] protection: crate::admission::ProtectedPlaybackLane,
    ) {
        #[cfg(target_os = "linux")]
        let protection =
            plurxd_admission::admission::relay_lifetime::ProtectedOriginalWork::new(protection);
        let cell = match self.capture_owners.reserve_transport(
            transport,
            &self.registry,
            #[cfg(target_os = "linux")]
            Some(Arc::clone(&protection)),
        ) {
            Ok(cell) => cell,
            Err(error) => {
                transport.cancel.cancel();
                transport.finish(&Err(error));
                return;
            }
        };
        *transport
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::downgrade(&cell));
        let authority = self.transport_authority();
        let owners = Arc::downgrade(&self.capture_owners);
        let system = Arc::clone(&self.system);
        let scratch_gate = Arc::clone(&self.scratch_sweep_gate);
        let worker_transport = Arc::clone(transport);
        let serving = self.serving.clone();
        let ingest_id = ingest_id.to_owned();
        let (enter, registered) = tokio::sync::oneshot::channel();
        let worker = async move {
            if registered.await.is_err() {
                return Err(LiveTvError::OwnerUnavailable(
                    "tuner task was not registered".into(),
                ));
            }
            let ingest = authority
                .resource_transport_ingest(&worker_transport, &ingest_id, ingest_epoch)
                .await;
            let took_custody = !worker_transport.cancel.is_cancelled()
                && ingest.as_ref().is_ok_and(|(_, ingest)| {
                    owners
                        .upgrade()
                        .is_some_and(|root| root.take_transport_custody(ingest))
                });
            drop(admission);
            let mut released_ingest = None;
            let result = match ingest {
                Ok((deadline, ingest)) if took_custody => {
                    let result = match authority.resource_transport_admit(deadline, &ingest).await {
                        Ok(renewed) => {
                            let stream = run_transport(
                                client,
                                system,
                                scratch_gate,
                                serving,
                                Arc::clone(&worker_transport),
                            );
                            tokio::select! {
                                result = stream => result,
                                result = authority.resource_transport_lease(&worker_transport, deadline, renewed) => result,
                            }
                        }
                        Err(error) => Err(error),
                    };
                    released_ingest = Some(ingest);
                    result
                }
                Ok(_) => Err(LiveTvError::OwnerUnavailable(
                    "the original tuner transport is already settling".into(),
                )),
                Err(error) => Err(error),
            };
            worker_transport.cancel.cancel();
            worker_transport.finish(&result);
            if let Some(ingest) = released_ingest {
                // The stream future is gone before settling its exact
                // ingest, including when renewal failed before opening.
                authority.resource_transport_release(&ingest).await;
            }
            result
        };
        #[cfg(target_os = "linux")]
        let worker = plurx_core::process::bounded::with_original_work_keeper(protection, worker);
        cell.install(tokio::spawn(worker));
        let _ = enter.send(());
    }

    /// Cancel every writer for one recording through the row's exact attempt.
    /// The transport lives on while any other recording still wants bytes —
    /// stopping one of two recordings on a channel frees no tuner, and
    /// pretending otherwise is what would make the capacity dialog lie.
    async fn stop_sink(&self, recording_id: &str, attempt: i64) -> SinkStopResult {
        let _stop = match self.capture_owners.begin_stop(recording_id, attempt) {
            Ok(stop) => stop,
            Err(_) => return SinkStopResult::Settling,
        };
        let transports = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.values().cloned().collect::<Vec<_>>()
        };
        let sinks = transports
            .iter()
            .flat_map(|transport| {
                transport
                    .sinks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            })
            .filter(|sink| sink.recording_id == recording_id)
            .collect::<Vec<_>>();
        if sinks.iter().any(|sink| sink.attempt > attempt) {
            // The row this finalizer read is stale: recovery has already
            // attached a later attempt. Do not cancel that writer and, more
            // importantly, do not let the caller assemble/unlink its part as
            // though the older row snapshot were authoritative.
            return SinkStopResult::Settling;
        }
        if sinks.is_empty() {
            return if self.capture_owners.unsettled(recording_id) {
                SinkStopResult::Settling
            } else {
                SinkStopResult::NotFound
            };
        }
        let mut settling = false;
        for sink in sinks {
            // Assembly reads every part through the row's current attempt, so
            // every matching writer through that attempt must be joined first.
            settling |= settle_sink(&sink).await == SinkStopResult::Settling;
        }
        if settling || self.capture_owners.unsettled(recording_id) {
            SinkStopResult::Settling
        } else {
            // Each production sink's resident original owner positively joins
            // its exact SQL detach before publishing settled. No caller-owned
            // replacement mutation crosses this cancellation boundary.
            for transport in &transports {
                transport
                    .sinks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .retain(|sink| {
                        !(sink.recording_id == recording_id
                            && sink.attempt <= attempt
                            && sink.cancel.is_cancelled())
                    });
            }
            SinkStopResult::Settled
        }
    }

    /// Publish the closure phase before removing a sink from the write fanout.
    /// Its event is drained before file assembly starts, while the observation
    /// remains in the registry until the terminal row is committed.
    fn begin_finishing(&self, recording_id: &str, attempt: i64) -> bool {
        let transports = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.values().cloned().collect::<Vec<_>>()
        };
        let sinks = transports
            .iter()
            .flat_map(|transport| {
                transport
                    .sinks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            })
            .filter(|sink| sink.recording_id == recording_id)
            .collect::<Vec<_>>();
        if sinks.iter().any(|sink| sink.attempt > attempt) {
            return false;
        }
        let mut found = false;
        for sink in sinks.into_iter().filter(|sink| sink.attempt == attempt) {
            sink.observation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .begin_finishing(unix_seconds().saturating_mul(1_000));
            found = true;
        }
        found
    }

    fn live_recording_ids(&self) -> HashSet<String> {
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registry
            .transports
            .values()
            .flat_map(|transport| {
                transport
                    .live_sinks()
                    .into_iter()
                    .map(|sink| sink.recording_id.clone())
            })
            .collect()
    }

    /// A cancelled sink can still explain why the worker disappeared. The
    /// observation remains on the attempt after its durable event drains, so
    /// recovery can preserve the disk/backlog reason instead of appending a
    /// second actionable `worker_lost` diagnosis for the same interruption.
    fn sink_interruption_reason(&self, recording_id: &str, attempt: i64) -> Option<String> {
        let transports = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.values().cloned().collect::<Vec<_>>()
        };
        transports.into_iter().find_map(|transport| {
            transport
                .sinks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .find(|sink| sink.recording_id == recording_id && sink.attempt == attempt)
                .and_then(|sink| {
                    sink.observation
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .reason_code
                        .clone()
                })
        })
    }

    /// Close every transport nothing wants any more. "Nothing" includes
    /// viewers and admitted-but-unattached consumers: a transport only viewers
    /// hold is not finished because no recording is on it (§2.4 D3), and the
    /// retirement is atomic against a start reserving a seat.
    async fn close_finished_transports(&self) {
        let spent = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry
                .transports
                .values()
                .filter(|transport| transport.try_retire())
                .cloned()
                .collect::<Vec<_>>()
        };
        for transport in spent {
            self.close_transport_arc(transport).await;
        }
    }

    /// Recording switched off: stop every capture, and close only the
    /// transports that nothing else then wants.
    async fn close_recordings(&self) {
        let transports = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.values().cloned().collect::<Vec<_>>()
        };
        for transport in transports {
            for sink in transport.live_sinks() {
                let _ = settle_sink(&sink).await;
            }
            if transport.try_retire() {
                self.close_transport_arc(transport).await;
            }
        }
    }

    /// Close exactly this transport: cancel it, settle its sinks, close its
    /// viewers' feeds, take it out of the registry if it is still the entry
    /// there, join the worker that owns the tuner response, then say so.
    ///
    /// The slot is free at the removal; the tuner is released at the join,
    /// up to `SESSION_DRAIN_TIMEOUT` later (§2.4 D4). A start that needs this
    /// transport gone waits on `closed()`, which fires after the join.
    pub(crate) async fn close_transport_arc(&self, transport: Arc<DvrTransport>) {
        close_transport_original(Arc::downgrade(&self.registry), transport).await;
    }

    /// Whether this process holds any transport (and so any capture).
    fn holds_transports(&self) -> bool {
        !self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .transports
            .is_empty()
    }

    pub(crate) async fn close_all_transports(&self) {
        let transports = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.values().cloned().collect::<Vec<_>>()
        };
        for transport in transports {
            self.close_transport_arc(transport).await;
        }
    }

    // ---- rows and files ---------------------------------------------------

    async fn dvr_rows(&self, states: &[DvrState]) -> Result<Vec<DvrRecording>, LiveTvError> {
        self.store
            .list_dvr_recordings_in(states)
            .await
            .map_err(store_error)
    }

    async fn transition(
        &self,
        id: &str,
        from: &[DvrState],
        to: DvrState,
        reason: Option<&str>,
        patch: DvrStatePatch,
        fence_generation: Option<i64>,
    ) -> Result<bool, LiveTvError> {
        let now_ms = unix_seconds().saturating_mul(1000);
        let (kind, actionable) = match (&patch, to) {
            (DvrStatePatch::Started { .. }, _) => ("attempt_started", false),
            // A successful reattach resolves an interruption. The earlier
            // actionable event remains reviewable in historical attention;
            // the recovery itself must not create a new current problem.
            (DvrStatePatch::Reattempt { .. }, _) => ("retry_started", false),
            (_, DvrState::Conflict) => ("conflict", true),
            (_, DvrState::Withdrawn) => ("withdrawn", true),
            (_, DvrState::Cancelled) => ("cancelled", false),
            (_, DvrState::Done) => ("finished", false),
            (
                DvrStatePatch::Finished {
                    stopped_by_user_id: Some(_),
                    ..
                },
                DvrState::Partial,
            ) => ("finished", false),
            (_, DvrState::Partial) => ("finished", true),
            (_, DvrState::Failed) => ("failed", true),
            (_, DvrState::Missed) => ("missed", true),
            (_, DvrState::Deleted) => ("deleted", false),
            _ => ("schedule_changed", false),
        };
        let facts = match &patch {
            DvrStatePatch::Finished { bytes, gap_s, .. } => {
                serde_json::json!({"bytes": bytes, "gap_s": gap_s})
            }
            DvrStatePatch::Reattempt { attempt, gap_s } => {
                serde_json::json!({"attempt": attempt, "gap_s": gap_s})
            }
            _ => serde_json::json!({}),
        };
        let event = DvrEventInput {
            event_id: uuid::Uuid::new_v4().to_string(),
            kind: kind.to_owned(),
            occurred_at_ms: now_ms,
            attempt: match &patch {
                DvrStatePatch::Started { attempt, .. }
                | DvrStatePatch::Reattempt { attempt, .. } => Some(*attempt),
                _ => None,
            },
            actor_user_id: match &patch {
                DvrStatePatch::Finished {
                    stopped_by_user_id, ..
                } => *stopped_by_user_id,
                _ => None,
            },
            reason_code: reason.map(str::to_owned),
            facts_json: facts.to_string(),
            actionable,
        };
        self.store
            .transition_dvr_recording_with_event(
                &DvrTransition {
                    id,
                    from,
                    to,
                    reason,
                    patch,
                    fence_generation,
                    now_ms,
                },
                &event,
            )
            .await
            .map_err(store_error)
    }

    fn recording_base_path(&self, dvr: &DvrConfig, row: &DvrRecording) -> PathBuf {
        PathBuf::from(&dvr.root)
            .join(recording_folder(&row.title))
            .join(recording_basename(
                &row.title,
                row.airing_start,
                &row.guide_number,
                &row.id,
            ))
    }

    /// Close a capture out: join its attempts into one file, write the
    /// sidecar, and record honestly what it managed to get.
    #[allow(clippy::too_many_arguments)]
    async fn finish_row(
        &self,
        row: &DvrRecording,
        events: &super::webhook::DvrEventSink,
        now: i64,
        extra_gap: i64,
        stopped_by: Option<i64>,
        reason: &str,
        generation: i64,
    ) -> Result<(), LiveTvError> {
        let facts = self.transport_source_facts(&row.channel_id);
        self.finish_row_with_facts(
            row, facts, events, now, extra_gap, stopped_by, reason, generation,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_row_with_facts(
        &self,
        row: &DvrRecording,
        facts: Option<crate::live_tv_delivery::LiveSourceFacts>,
        events: &super::webhook::DvrEventSink,
        now: i64,
        extra_gap: i64,
        stopped_by: Option<i64>,
        reason: &str,
        _generation: i64,
    ) -> Result<(), LiveTvError> {
        let admission = self
            .serving
            .serving
            .try_restart_admission()
            .await
            .ok_or_else(|| {
                LiveTvError::OwnerUnavailable("this node is preparing for restart".to_owned())
            })?;
        let _capture_finalization =
            self.capture_owners
                .begin_finalization(&row.id, row.attempt, admission)?;
        let (_, dvr) = self.dvr_configs().await?;
        let finalizer_deadline = tokio::time::Instant::now()
            + std::time::Duration::from_millis(plurx_core::live_tv_resource::LEASE_MS as u64);
        let storage_id = tokio::time::timeout_at(
            finalizer_deadline,
            _capture_finalization.storage_identity(&dvr.root),
        )
        .await
        .map_err(|_| {
            LiveTvError::OwnerUnavailable("recording finalization authority timed out".into())
        })?
        .map_err(|error| LiveTvError::InvalidConfig(format!("DVR storage identity: {error}")))?;
        let claim = tokio::time::timeout_at(
            finalizer_deadline,
            self.resource_finalize(&row.id, storage_id),
        )
        .await
        .map_err(|_| {
            LiveTvError::OwnerUnavailable("recording finalization authority timed out".into())
        })??;
        let current = self
            .store
            .get_dvr_recording(&row.id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| LiveTvError::Conflict("recording was removed".into()))?;
        if current.attempt != claim.epoch || current.state != DvrState::Recording {
            return Err(LiveTvError::Conflict(
                "recording changed during finalizer admission".into(),
            ));
        }
        let extra_gap = if row.attempt == claim.epoch {
            extra_gap
        } else {
            (now - current
                .last_progress_ms
                .or(current.started_at_ms)
                .unwrap_or(current.created_at_ms)
                / 1000)
                .max(0)
        };
        if !self
            .capture_owners
            .permits_finalization(&current.id, claim.epoch)
        {
            return Err(LiveTvError::OwnerUnavailable(
                "original capture file is still settling".into(),
            ));
        }
        let row = &current;
        let input_base = PathBuf::from(&claim.base_path);
        let base = sibling(&input_base, &format!(".f{}", claim.finalizer_epoch));
        let gap = row.gap_s + extra_gap;
        let assembled = tokio::select! {
            result = concatenate_sealed_attempts(&input_base, &base, claim.epoch) => result,
            result = self.resource_finalize_lease(&claim, finalizer_deadline) => {
                let _ = tokio::fs::remove_file(final_path(&base)).await;
                return result;
            }
        };
        let bytes = match assembled {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(
                    recording = %row.id,
                    %error,
                    "could not assemble a recording's attempts"
                );
                let _ = tokio::fs::remove_file(final_path(&base)).await;
                return Err(LiveTvError::DeviceUnavailable(format!(
                    "assembling recording: {error}"
                )));
            }
        };
        let state = if bytes == 0 {
            DvrState::Failed
        } else if gap > 0 || row.late_start_s > 0 {
            DvrState::Partial
        } else {
            DvrState::Done
        };
        let reason = if state == DvrState::Partial {
            format!("{reason}; {gap}s not captured, {}s late", row.late_start_s)
        } else {
            reason.to_owned()
        };
        if bytes > 0 {
            if let Err(error) = write_sidecar(&base, row, &facts, state, bytes, gap, now).await {
                let _ = tokio::fs::remove_file(final_path(&base)).await;
                let _ = tokio::fs::remove_file(sidecar_path(&base)).await;
                return Err(LiveTvError::DeviceUnavailable(format!(
                    "recording sidecar: {error}"
                )));
            }
        }
        self.resource_publish(
            &claim,
            &final_path(&base),
            i64::try_from(bytes).unwrap_or(i64::MAX),
            gap,
            stopped_by,
        )
        .await?;
        for attempt in 1..=claim.epoch {
            let _ = tokio::fs::remove_file(attempt_path(&input_base, attempt)).await;
        }
        tracing::info!(
            recording = %row.id,
            title = %row.title,
            state = state.as_str(),
            bytes,
            gap_s = gap,
            "recording finished"
        );
        // Enqueued, never sent from here: a tick must not wait on a network
        // call it cannot bound.
        events.enqueue(if state == DvrState::Failed {
            super::webhook::DvrEvent::RecordingFailed {
                recording_id: row.id.clone(),
                title: row.title.clone(),
                reason: reason.clone(),
            }
        } else {
            super::webhook::DvrEvent::RecordingFinished {
                recording_id: row.id.clone(),
                title: row.title.clone(),
                state: state.as_str().to_owned(),
                bytes: i64::try_from(bytes).unwrap_or(i64::MAX),
                gap_s: gap,
                path: final_path(&base).to_str().map(str::to_owned),
            }
        });
        Ok(())
    }

    fn transport_source_facts(
        &self,
        channel_id: &str,
    ) -> Option<crate::live_tv_delivery::LiveSourceFacts> {
        // Clone the transport out before releasing the registry lock: the
        // source facts live behind a second lock, and holding both at once is
        // the shape that eventually deadlocks.
        let transport = {
            let registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.transports.get(channel_id).cloned()
        }?;
        let facts = transport
            .source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        facts
    }

    async fn delete_recording_files(&self, row: &DvrRecording) -> bool {
        if self.stop_sink(&row.id, row.attempt).await == SinkStopResult::Settling {
            return false;
        }
        let Some(admission) = self.serving.serving.try_restart_admission().await else {
            return false;
        };
        let Ok(identity_owner) =
            self.capture_owners
                .begin_finalization(&row.id, row.attempt, admission)
        else {
            return false;
        };
        let mut artifacts = Vec::new();
        match self.resource_capture(&row.id).await {
            Ok(Some(claim)) => {
                let Ok((_, dvr)) = self.dvr_configs().await else {
                    return false;
                };
                if identity_owner
                    .storage_identity(&dvr.root)
                    .await
                    .ok()
                    .as_deref()
                    != Some(claim.storage_id.as_str())
                {
                    return false;
                }
                if !matches!(
                    self.store
                        .live_tv_resource_command(
                            plurx_core::live_tv_resource::Command::StopCapture {
                                recording_id: row.id.clone(),
                                delete: true,
                            },
                            super::resource::now_ms(),
                        )
                        .await,
                    Ok(plurx_core::live_tv_resource::Outcome::Applied)
                ) {
                    return false;
                }
                // Fence first, then let every previously authorized writer's
                // deadline elapse before removing its private artifacts.
                if claim.expires_at_ms > super::resource::now_ms() {
                    return false;
                }
                let base = PathBuf::from(&claim.base_path);
                for attempt in 1..=claim.epoch {
                    artifacts.push(attempt_path(&base, attempt));
                }
                for epoch in 1..=claim.finalizer_epoch {
                    let output = sibling(&base, &format!(".f{epoch}"));
                    artifacts.push(final_path(&output));
                    artifacts.push(sibling(&output, ".json"));
                }
            }
            Ok(None) if row.tuner_owner_node_id.as_deref() == Some(self.node_id.as_str()) => {}
            _ => return false,
        }
        let Some(path) = row.path.as_deref() else {
            return true;
        };
        let base = PathBuf::from(path);
        // The row stores the final `.ts` path, so the sidecar is found by
        // dropping that one suffix — never by `with_extension`, which would
        // cut the name at the dot inside the channel number.
        let sidecar = base
            .to_str()
            .and_then(|path| path.strip_suffix(".ts"))
            .map(|stem| PathBuf::from(format!("{stem}.json")));
        let mut removed = true;
        for candidate in std::iter::once(base.clone())
            .chain(sidecar)
            .chain(artifacts)
        {
            if let Err(error) = tokio::fs::remove_file(&candidate).await {
                if error.kind() != std::io::ErrorKind::NotFound {
                    removed = false;
                    tracing::warn!(%error, path = %candidate.display(), "could not remove a recording");
                }
            }
        }
        removed
    }
}

fn store_error(error: plurx_core::error::StoreError) -> LiveTvError {
    LiveTvError::DeviceUnavailable(format!("reading recording state: {error}"))
}

/// Open the tuner, keep the same prefix the live path keeps, probe it, and
/// then write every chunk to every sink whose window contains this moment.
#[cfg(target_os = "linux")]
impl DvrTransport {
    fn original_probe_closed(&self) -> bool {
        self.probe_owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_none_or(|owner| owner.observe() == JoinState::Joined)
    }

    async fn probe_source(
        &self,
        system: Arc<super::SystemInfo>,
        prefix: bytes::Bytes,
    ) -> Result<LiveSourceFacts, LiveTvError> {
        let Some(keeper) = plurx_core::process::bounded::original_keeper() else {
            // The platform-independent fan-out fixtures have no admitted
            // transport. Every actual Linux tuner worker installs its keeper.
            return probe_live_source(
                &system,
                &self.scratch,
                &prefix,
                super::SourceProbeWork::VIEWER,
            )
            .await;
        };
        let cancel = self.cancel.child_token();
        if cancel.is_cancelled() {
            return Err(LiveTvError::StreamFailed(
                "the original tuner is closing".into(),
            ));
        }
        let cancel_on_drop = cancel.clone().drop_guard();
        let directory = self.scratch.clone();
        let (send, result) = tokio::sync::oneshot::channel();
        {
            let mut original = self
                .probe_owner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if original
                .as_ref()
                .is_some_and(|o| o.observe() != JoinState::Joined)
            {
                return Err(LiveTvError::StreamFailed(
                    "the original tuner probe is still closing".into(),
                ));
            }
            let (enter, registered) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(async move {
                if registered.await.is_err() {
                    return;
                }
                let source = plurx_core::process::bounded::with_original_work_keeper(
                    keeper,
                    plurx_core::process::bounded::cancellable(
                        cancel,
                        probe_live_source(
                            &system,
                            &directory,
                            &prefix,
                            super::SourceProbeWork::VIEWER,
                        ),
                    ),
                )
                .await;
                let _ = send.send(source);
            });
            let owner = OriginalTask::default();
            owner.install(task);
            *original = Some(owner);
            let _ = enter.send(());
        }
        let _cancel_on_drop = cancel_on_drop;
        result.await.map_err(|error| {
            LiveTvError::StreamFailed(format!("joining tuner source probe: {error}"))
        })?
    }
}

async fn run_transport(
    client: reqwest::Client,
    system: Arc<super::SystemInfo>,
    scratch_gate: Arc<tokio::sync::Mutex<()>>,
    serving: super::LiveTvAuthority,
    transport: Arc<DvrTransport>,
) -> Result<(), LiveTvError> {
    if !serving.serving(transport.owner_serving_generation) {
        return Err(LiveTvError::OwnerUnavailable(
            crate::serving_fence::SERVING_FENCED_MESSAGE.into(),
        ));
    }
    let guide_number = transport.channel.guide_number.clone();
    let url = pinned_url(transport.address, 5004, &format!("/auto/v{guide_number}"))?;
    let deadline = tokio::time::Instant::now() + super::STARTUP_TIMEOUT;
    let response = tokio::select! {
        biased;
        _ = transport.cancel.cancelled() => return Ok(()),
        response = open_tuner_stream(&client, url, deadline) => response?,
    };
    // A warm opening keeps no prefix: its opener's FFmpeg was planned from
    // cached facts and is fed from the first byte, while the fan-out probes
    // those same first bytes as the opening sample (plan L-02 §3.3).
    let warm = transport.is_warm_opening();
    let input = if warm {
        LiveTunerInput {
            prefix: bytes::Bytes::new(),
            queued: None,
            remainder: futures_util::StreamExt::boxed(response.bytes_stream()),
        }
    } else {
        collect_live_prefix(response, &transport.cancel).await?
    };
    // Probe the prefix here, for every consumer (plan L-03 §2.4 D1): the
    // opener plans from these facts and every sidecar this transport writes
    // describes them. Before this the transport never probed, so `source`
    // was always empty. Later viewers may ask the fan-out to re-probe the
    // live edge (`source_for_viewer`).
    {
        let _gate = scratch_gate.lock().await;
        if let Err(error) = tokio::fs::create_dir_all(&transport.scratch).await {
            tracing::warn!(%error, "could not create the transport's probe folder");
        }
    }
    if warm {
        return pump_tuner_fanout(input, serving, transport, Some(system)).await;
    }
    #[cfg(target_os = "linux")]
    let source = transport
        .probe_source(Arc::clone(&system), input.prefix.clone())
        .await;
    #[cfg(not(target_os = "linux"))]
    let source = probe_live_source(
        &system,
        &transport.scratch,
        &input.prefix,
        super::SourceProbeWork::VIEWER,
    )
    .await;
    let system = Some(system);
    if let Err(error) = &source {
        if !transport.is_recording() {
            // Nothing but viewers wants these bytes: the transport ends with
            // the probe's error, as D1 specifies. The viewers waiting on it
            // report that error, and the next start opens a fresh tuner GET
            // and probes again — as each start did before sharing.
            tracing::warn!(
                code = error.code(),
                channel = %guide_number,
                "the shared tuner transport could not observe its source; closing it"
            );
            return Err(error.clone());
        }
        // A recording holds the tuner and needs no plan, so the transport
        // stays up; the next viewer asks the fan-out to re-probe.
        tracing::warn!(
            code = error.code(),
            channel = %guide_number,
            "the shared tuner transport could not observe its source; the recording continues and the next viewer re-probes"
        );
    }
    transport.publish_source(1, source);
    pump_tuner_fanout(input, serving, transport, system).await
}

/// A re-probe in flight on the fan-out: the sample's epoch and its facts.
type ProbeInFlight =
    Pin<Box<dyn Future<Output = (u64, Result<LiveSourceFacts, LiveTvError>)> + Send>>;

/// The live-edge bytes collected for a re-probe, bounded exactly as the
/// opening prefix is (`SOURCE_PREFIX_BYTES` or `SOURCE_PREFIX_TIME`).
struct ReprobeSample {
    epoch: u64,
    bytes: Vec<u8>,
    started: tokio::time::Instant,
}

/// Resolves when the re-probe in flight, if any, has its answer.
async fn reprobe_outcome(
    probing: &mut Option<ProbeInFlight>,
) -> (u64, Result<LiveSourceFacts, LiveTvError>) {
    match probing {
        Some(probe) => probe.as_mut().await,
        None => std::future::pending().await,
    }
}

/// The fan-out itself: one task owns the response, so cancelling and joining
/// it releases the tuner connection rather than leaving a detached reader
/// behind. Per chunk it checks the serving fence and enqueues data for each
/// live consumer without waiting for its queue to drain. Only a consumer
/// whose queue overflows is evicted (plan §3.2).
async fn pump_tuner_fanout(
    input: LiveTunerInput,
    serving: super::LiveTvAuthority,
    transport: Arc<DvrTransport>,
    prober: Option<Arc<super::SystemInfo>>,
) -> Result<(), LiveTvError> {
    use futures_util::StreamExt as _;

    let mut stream = input.remainder;
    let mut pending = std::iter::once(input.prefix)
        .chain(input.queued)
        .filter(|held| !held.is_empty())
        .collect::<std::collections::VecDeque<_>>();
    // A viewer handed the held prefix starts that far behind the live edge.
    let held_bytes = pending
        .iter()
        .map(|held| u64::try_from(held.len()).unwrap_or(u64::MAX))
        .fold(0_u64, u64::saturating_add);
    // The prefix is held for the first consumer: the opener's viewer attaches
    // once its FFmpeg exists, and its first bytes must be the bytes its plan
    // was made from. A later joiner starts at the live edge.
    if !transport.await_first_consumer().await {
        return Ok(());
    }
    // A warm opening's sample is epoch 1, begun with the first byte its
    // opener's FFmpeg is fed; its probe is the opener's verification.
    let mut sample: Option<ReprobeSample> = transport.is_warm_opening().then(|| ReprobeSample {
        epoch: 1,
        bytes: Vec::new(),
        started: tokio::time::Instant::now(),
    });
    let mut probing: Option<ProbeInFlight> = None;
    loop {
        // Buffered tuner chunks can all be ready without yielding. Give
        // runnable pumps/writers a scheduling opportunity before their
        // bounded queues are mistaken for stalled consumers. One budget
        // unit per chunk is insufficient: large chunks can fill the byte
        // bound before the task budget expires. Never wait on a consumer.
        tokio::task::yield_now().await;
        let (bytes, held) = match pending.pop_front() {
            Some(bytes) => (bytes, true),
            None => {
                let next = tokio::select! {
                    biased;
                    _ = transport.cancel.cancelled() => return Ok(()),
                    (epoch, result) = reprobe_outcome(&mut probing) => {
                        probing = None;
                        transport.publish_source(epoch, result);
                        continue;
                    }
                    next = tokio::time::timeout(TUNER_READ_TIMEOUT, stream.next()) => next,
                }
                .map_err(|_| {
                    LiveTvError::StreamFailed("the HDHomeRun stream stopped producing bytes".into())
                })?;
                let Some(bytes) = next else {
                    return Err(LiveTvError::StreamFailed(
                        "the HDHomeRun stream ended".into(),
                    ));
                };
                let bytes = bytes.map_err(|_| {
                    LiveTvError::StreamFailed("the HDHomeRun stream body failed".into())
                })?;
                (bytes, false)
            }
        };
        // Checked per chunk, exactly as a session's fence is. A node whose
        // loss of serving authority outlasts the session grace must stop
        // writing within one read timeout. Writing on through a loss inside
        // the grace is safe: a replacement owner can claim this capture only
        // after this owner's 30 s ledger lease has lapsed, and at least
        // twenty seconds of it remain when the grace runs out, so two
        // processes never write one recording.
        if !serving.running(transport.owner_serving_generation) {
            for sink in transport.live_sinks() {
                if let Some(metrics) = transport.metrics.upgrade() {
                    metrics.observe_consumer_eviction("recording", "fenced");
                }
                sink.cancel.cancel();
            }
            for viewer in transport.live_viewers() {
                viewer.evict("fenced", transport.metrics.upgrade().as_deref());
            }
            return Err(LiveTvError::OwnerUnavailable(
                crate::serving_fence::SERVING_FENCED_MESSAGE.to_owned(),
            ));
        }
        // A viewer wants newer facts than any sample so far (§2.4 D1, D5):
        // collect the next bytes of the live edge — the bytes a joiner
        // attaching now starts near — and probe them beside this loop, which
        // keeps feeding every consumer while the probe runs.
        if sample.is_none() && probing.is_none() {
            if let Some(epoch) = transport.begin_reprobe_sample() {
                sample = Some(ReprobeSample {
                    epoch,
                    bytes: Vec::new(),
                    started: tokio::time::Instant::now(),
                });
            }
        }
        if let Some(collecting) = sample.as_mut() {
            let room = super::SOURCE_PREFIX_BYTES.saturating_sub(collecting.bytes.len());
            collecting
                .bytes
                .extend_from_slice(&bytes[..bytes.len().min(room)]);
            if collecting.bytes.len() >= super::SOURCE_PREFIX_BYTES
                || collecting.started.elapsed() >= super::SOURCE_PREFIX_TIME
            {
                if let Some(ReprobeSample {
                    epoch,
                    bytes: collected,
                    ..
                }) = sample.take()
                {
                    #[cfg(not(target_os = "linux"))]
                    let directory = transport.scratch.clone();
                    #[cfg(target_os = "linux")]
                    let source_transport = Arc::clone(&transport);
                    let system = prober.clone();
                    probing = Some(Box::pin(async move {
                        let result = match system {
                            #[cfg(target_os = "linux")]
                            Some(system) => {
                                source_transport
                                    .probe_source(system, collected.into())
                                    .await
                            }
                            #[cfg(not(target_os = "linux"))]
                            Some(system) => {
                                probe_live_source(
                                    &system,
                                    &directory,
                                    &collected,
                                    super::SourceProbeWork::VIEWER,
                                )
                                .await
                            }
                            None => {
                                Err(LiveTvError::StreamFailed("live-TV manager stopped".into()))
                            }
                        };
                        (epoch, result)
                    }));
                }
            }
        }
        let sinks = transport.live_sinks();
        let viewers = transport.live_viewers();
        if sinks.is_empty() && viewers.is_empty() {
            // Nothing attached. Retire unless a consumer is admitted and on
            // its way; in that case the live edge waits for nobody, and the
            // chunk is dropped.
            if transport.try_retire() {
                return Ok(());
            }
            continue;
        }
        let now = unix_seconds();
        for sink in sinks {
            // A sink takes only the bytes inside its own window. The pads of
            // two adjacent programmes overlap deliberately, and in that
            // overlap both files get the same bytes — which is what makes a
            // shared transport correct rather than merely cheap.
            if now < sink.window.0 || now >= sink.window.1 {
                continue;
            }
            let queue = sink
                .writer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let Some(queue) = queue else {
                continue;
            };
            if !reserve_sink_queue_bytes(&queue.queued_bytes, bytes.len()) {
                tracing::warn!(
                    recording = %sink.recording_id,
                    queued_bytes = queue.queued_bytes.load(Ordering::Acquire),
                    "a recording's disk queue filled; that capture is stopping"
                );
                if let Some(metrics) = transport.metrics.upgrade() {
                    metrics.observe_consumer_eviction("recording", "backlog");
                }
                interrupt_sink(&sink, "disk_write_backlog");
                continue;
            }
            let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
            match queue.tx.try_send(bytes.clone()) {
                Ok(()) => {}
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                    queue.queued_bytes.fetch_sub(len, Ordering::AcqRel);
                    if let Some(metrics) = transport.metrics.upgrade() {
                        metrics.observe_consumer_eviction("recording", "backlog");
                    }
                    interrupt_sink(&sink, "disk_write_backlog");
                }
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                    queue.queued_bytes.fetch_sub(len, Ordering::AcqRel);
                    interrupt_sink(&sink, "disk_write_failed");
                }
            }
        }
        for viewer in viewers {
            if held {
                viewer.start_behind(held_bytes);
            }
            let limit = viewer.queue_limit();
            if let Err(outstanding_bytes) = viewer.enqueue(&bytes, limit) {
                tracing::warn!(
                    outstanding_bytes,
                    offered_bytes = bytes.len(),
                    limit,
                    "a live viewer's FFmpeg input exceeded its backlog limit; evicting that viewer only"
                );
                viewer.evict("backlog", transport.metrics.upgrade().as_deref());
            }
        }
    }
}

fn unix_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or_default()
}

async fn prior_attempt_bytes(base: &std::path::Path, attempt: i64) -> Option<u64> {
    if attempt <= 1 {
        return Some(0);
    }
    let mut total = 0_u64;
    for prior in 1..attempt {
        let metadata = tokio::fs::metadata(attempt_path(base, prior)).await.ok()?;
        total = total.checked_add(metadata.len())?;
    }
    Some(total)
}

/// Copy a stable prefix of each append-only attempt into an exclusive output.
/// Expired writers may still append; they cannot alter bytes already copied or
/// extend this finalizer's captured length. Publication is a separate epoch CAS.
async fn concatenate_sealed_attempts(
    input_base: &std::path::Path,
    output_base: &std::path::Path,
    attempts: i64,
) -> std::io::Result<u64> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut output = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(final_path(output_base))
        .await?;
    let mut written = 0;
    for attempt in 1..=attempts.max(1) {
        let input = match tokio::fs::File::open(attempt_path(input_base, attempt)).await {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let length = input.metadata().await?.len();
        let mut sealed = input.take(length);
        written += tokio::io::copy(&mut sealed, &mut output).await?;
    }
    output.flush().await?;
    output.sync_all().await?;
    Ok(written)
}

/// Join `<base>.a1.part`, `<base>.a2.part`, … into `<base>.ts` and remove the
/// parts. MPEG-TS packets concatenate, so the join is a byte copy; the
/// discontinuity between attempts is a gap, which the row and the sidecar name
/// rather than paper over.
#[cfg(test)]
async fn concatenate_attempts(base: &std::path::Path, attempts: i64) -> std::io::Result<u64> {
    use tokio::io::AsyncWriteExt as _;

    let final_path = final_path(base);
    let mut parts = Vec::new();
    for attempt in 1..=attempts.max(1) {
        let part = attempt_path(base, attempt);
        if tokio::fs::metadata(&part).await.is_ok() {
            parts.push(part);
        }
    }
    if parts.is_empty() {
        return Ok(tokio::fs::metadata(&final_path)
            .await
            .map(|meta| meta.len())
            .unwrap_or(0));
    }
    // One attempt is the common case, and a rename beats copying gigabytes.
    if parts.len() == 1 {
        tokio::fs::rename(&parts[0], &final_path).await?;
        return Ok(tokio::fs::metadata(&final_path).await?.len());
    }
    let mut out = tokio::fs::File::create(&final_path).await?;
    for part in &parts {
        let mut input = tokio::fs::File::open(part).await?;
        tokio::io::copy(&mut input, &mut out).await?;
    }
    out.flush().await?;
    drop(out);
    for part in &parts {
        let _ = tokio::fs::remove_file(part).await;
    }
    Ok(tokio::fs::metadata(&final_path).await?.len())
}

/// Everything the library scan needs, beside the file.
///
/// Written at finish rather than at start, because half of it — how many
/// attempts it took, what was missed, how big it is — is only true at the end.
async fn write_sidecar(
    base: &std::path::Path,
    row: &DvrRecording,
    facts: &Option<crate::live_tv_delivery::LiveSourceFacts>,
    state: DvrState,
    bytes: u64,
    gap_s: i64,
    now: i64,
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let document = serde_json::json!({
        "plurx_dvr": 1,
        "recording_id": row.id,
        "channel": {
            "id": row.channel_id,
            "guide_number": row.guide_number,
            "name": row.channel_name,
        },
        "airing": { "start": row.airing_start, "end": row.airing_end },
        "capture": {
            "start": row.capture_start,
            "end": row.capture_end,
            "actual_end": now,
        },
        "attempts": row.attempt,
        "gap_s": gap_s,
        "late_start_s": row.late_start_s,
        "programme": {
            "title": row.title,
            "episode_title": row.episode_title,
            "episode": row.episode,
            "synopsis": row.synopsis,
            "image_url": row.image_url,
            "original_air_date": row.original_air_date,
            "series_id": row.series_id,
            "programme_id": row.programme_id,
        },
        "source": facts,
        "rule": row.rule_id.as_ref().map(|id| serde_json::json!({ "id": id })),
        "state": state.as_str(),
        "bytes": bytes,
    });
    let path = sidecar_path(base);
    let body = serde_json::to_vec_pretty(&document)?;
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .await?;
    file.write_all(&body).await?;
    file.sync_all().await?;
    Ok(())
}

/// Byte counts reaching the Store, so the Activity row's number rises without
/// a write per chunk.
pub async fn dvr_progress_loop(manager: Arc<LiveTvManager>, shutdown: CancellationToken) {
    let mut last: HashMap<String, u64> = HashMap::new();
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep(std::time::Duration::from_millis(
                DVR_PROGRESS_INTERVAL_MS as u64,
            )) => {}
        }
        let activities = manager.recording_activities();
        let now_ms = unix_seconds().saturating_mul(1000);
        for activity in activities {
            if last.get(&activity.recording_id) == Some(&activity.bytes) {
                continue;
            }
            last.insert(activity.recording_id.clone(), activity.bytes);
            let epoch = match manager.resource_capture(&activity.recording_id).await {
                Ok(Some(c)) if c.worker == manager.resource_worker() => c.epoch,
                _ => continue,
            };
            if let Err(error) = manager
                .store
                .live_tv_resource_command(
                    plurx_core::live_tv_resource::Command::ProgressCapture {
                        recording_id: activity.recording_id.clone(),
                        worker: manager.resource_worker(),
                        epoch,
                        bytes: i64::try_from(activity.bytes).unwrap_or(i64::MAX),
                    },
                    now_ms,
                )
                .await
            {
                tracing::warn!(%error, "could not record a capture's progress");
            }
        }
        last.retain(|id, _| {
            manager
                .recording_activities()
                .iter()
                .any(|activity| &activity.recording_id == id)
        });
    }
}

/// The reminder loop.
///
/// Gated on being the owner and being admitted to serve, and on nothing else.
/// A reminder is a row with a time in it: it needs no tuner, no disk and no
/// DVR root, so it fires with recording switched off and with Live TV itself
/// switched off. Making it wait on either would be a gate on a feature that
/// does not use them — and the person who set the reminder would simply not be
/// told, with nothing anywhere saying why.
///
/// It consults the guide only to notice that an airing has moved, and only
/// when a guide exists at all.
pub async fn reminder_loop(
    manager: Arc<LiveTvManager>,
    events: super::webhook::DvrEventSink,
    shutdown: CancellationToken,
) {
    loop {
        // The configuration's owner is the node reading it, so the read
        // decides nothing but whether settings are readable at all; the
        // applied view answers that without a leader round trip (A4). The
        // tick's own reads and writes go through the Store.
        let ours_and_serving =
            match crate::live_tv::viewed_configs(&manager.applied_view(), &manager.node_id).await {
                Ok((live_tv, _)) => {
                    live_tv.owner_node_id == manager.node_id && manager.serving.admit().is_some()
                }
                Err(_) => false,
            };
        if ours_and_serving {
            if let Err(error) = reminder_tick(&manager, &events).await {
                tracing::warn!(
                    code = error.code(),
                    "the reminder tick did not complete; it will be retried"
                );
            }
        }
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep(DVR_TICK) => {}
        }
    }
}

async fn reminder_tick(
    manager: &Arc<LiveTvManager>,
    events: &super::webhook::DvrEventSink,
) -> Result<(), LiveTvError> {
    reminder_tick_at(manager, events, unix_seconds()).await
}

/// The reminder pass with an explicit clock. Production supplies wall time;
/// the oversized-guide regression supplies the guide's deterministic epoch so
/// it can prove the late programme survives reconciliation rather than merely
/// testing whatever happens to fall within fourteen days of the test run.
async fn reminder_tick_at(
    manager: &Arc<LiveTvManager>,
    events: &super::webhook::DvrEventSink,
    now: i64,
) -> Result<(), LiveTvError> {
    let fired = manager
        .store
        .transition_dvr_reminders(now, now.saturating_mul(1000))
        .await
        .map_err(store_error)?;
    for reminder in &fired {
        tracing::info!(
            reminder = %reminder.id,
            title = %reminder.title,
            "a reminder fired"
        );
        events.enqueue(super::webhook::DvrEvent::Reminder {
            reminder_id: reminder.id.clone(),
            user_id: reminder.user_id,
            channel_id: reminder.channel_id.clone(),
            guide_number: reminder.guide_number.clone(),
            title: reminder.title.clone(),
            airing_start: reminder.airing_start,
            lead_s: reminder.lead_s,
        });
    }

    // A programme that moved is worth saying so about: the reminder names a
    // time that no longer has that programme in it, and firing it would send
    // someone to the wrong thing. Without a guide there is nothing to
    // compare: the applied view says so without a leader round trip (A4),
    // and a guide it shows on is confirmed by the Store's read.
    if matches!(
        crate::live_tv::viewed_configs(&manager.applied_view(), &manager.node_id).await,
        Ok((live_tv, _)) if !live_tv.guide_fetches()
    ) {
        return Ok(());
    }
    let (live_tv, _) = manager.dvr_configs().await?;
    if !live_tv.guide_fetches() {
        return Ok(());
    }
    let armed = manager
        .store
        .list_dvr_reminders_in(plurx_core::dvr::DvrReminderState::Armed)
        .await
        .map_err(store_error)?;
    if armed.is_empty() {
        return Ok(());
    }
    let Some(guide) = manager.local_guide_view(&live_tv).await else {
        return Ok(());
    };
    if guide.guide.channels.is_empty() {
        // No guide is not evidence that a programme moved.
        return Ok(());
    }
    // Spent reminders are history, and history is not a quota. Without this
    // sweep a long-lived account eventually cannot set another one.
    for reminder in manager
        .store
        .list_dvr_reminders_in(plurx_core::dvr::DvrReminderState::Acked)
        .await
        .map_err(store_error)?
        .into_iter()
        .chain(
            manager
                .store
                .list_dvr_reminders_in(plurx_core::dvr::DvrReminderState::Expired)
                .await
                .map_err(store_error)?,
        )
        .chain(
            manager
                .store
                .list_dvr_reminders_in(plurx_core::dvr::DvrReminderState::Moved)
                .await
                .map_err(store_error)?,
        )
    {
        if now - reminder.airing_end > REMINDER_RETENTION_S {
            // Best-effort retention cleanup: a failure leaves an inert moved
            // reminder for the next maintenance pass to delete.
            crate::store_result::observe(
                crate::store_result::Operation::DeleteExpiredDvrReminder,
                crate::store_result::Discard::BestEffort,
                manager
                    .store
                    .delete_dvr_reminder(reminder.user_id, &reminder.id)
                    .await,
            );
        }
    }

    for reminder in armed {
        let window = GuideWindow {
            start: now,
            end: now + DVR_SCHEDULE_DAYS_MAX * 86_400,
        };
        let listed = guide.guide.channels.iter().any(|channel| {
            channel.id == reminder.channel_id
                && channel.programmes_in(&window).iter().any(|programme| {
                    programme.start == reminder.airing_start && programme.title == reminder.title
                })
        });
        if listed {
            continue;
        }
        manager
            .store
            .set_dvr_reminder_state(
                None,
                &reminder.id,
                plurx_core::dvr::DvrReminderState::Armed,
                plurx_core::dvr::DvrReminderState::Moved,
                now.saturating_mul(1000),
            )
            .await
            .map_err(store_error)?;
    }
    Ok(())
}

/// Keep the recordings library in step with what the engine wrote.
///
/// Two jobs, both deliberately done by polling rather than by a signal from
/// the capture path:
///
/// 1. Create the `recordings` library the first time a DVR root is set, so an
///    operator who turns recording on does not also have to know they must
///    add a library pointed at the same folder.
/// 2. Ask for a targeted scan of every finished capture that is not yet in
///    the library, so a recording becomes playable within a minute of ending.
///
/// Polling, because the alternative is a signal that can be missed: a capture
/// that finishes while the scanner is busy, or while this node is restarting,
/// still has to reach the shelf. A row with no `item_id` is a standing request
/// that survives both.
/// Whether this node's applied settings view holds recording on, a root, and
/// this node as the owner; an unreadable view answers yes, so the Store
/// decides.
pub(super) async fn recordings_library_viewed_ours(applied: &AppliedView, node_id: &str) -> bool {
    match applied.settings_snapshot().await {
        Ok(snapshot) => {
            let live_tv = LiveTvConfig::from_snapshot(&snapshot.values, node_id);
            let dvr = DvrConfig::from_snapshot(&snapshot.values);
            dvr.enabled && !dvr.root.is_empty() && live_tv.owner_node_id == node_id
        }
        Err(_) => true,
    }
}

pub async fn dvr_library_loop<ScanFuture>(
    store: Arc<dyn Store>,
    applied: AppliedView,
    node_id: String,
    queue_scan: impl Fn(i64, PathBuf) -> ScanFuture,
    shutdown: CancellationToken,
) where
    ScanFuture: Future<Output = Result<(), TargetError>>,
{
    const SWEEP: std::time::Duration = std::time::Duration::from_secs(60);
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep(SWEEP) => {}
        }
        if let Err(error) =
            sweep_recordings_library(store.as_ref(), &applied, &node_id, &queue_scan).await
        {
            tracing::warn!(%error, "could not reconcile the recordings library");
        }
    }
}

async fn sweep_recordings_library<ScanFuture>(
    store: &dyn Store,
    applied: &AppliedView,
    node_id: &str,
    queue_scan: &impl Fn(i64, PathBuf) -> ScanFuture,
) -> Result<(), plurx_core::error::StoreError>
where
    ScanFuture: Future<Output = Result<(), TargetError>>,
{
    // The applied view says whether recording is on with a root here (A4);
    // only then is the configuration read from the Store and acted on.
    if !recordings_library_viewed_ours(applied, node_id).await {
        return Ok(());
    }
    let settings = store.settings_snapshot().await?;
    let live_tv = LiveTvConfig::from_snapshot(&settings, node_id);
    let dvr = DvrConfig::from_snapshot(&settings);
    // The owner is the node that wrote the files; every other node would be
    // racing it to index the same paths.
    if !dvr.enabled || dvr.root.is_empty() || live_tv.owner_node_id != node_id {
        return Ok(());
    }
    let root = std::path::PathBuf::from(&dvr.root);
    let library = match ensure_recordings_library(store, &root).await? {
        Some(library) => library,
        None => return Ok(()),
    };
    // Recent finishes only. A recording whose sidecar could not be written —
    // a full disk, a permission change — will never link, and asking the
    // scanner about it every sixty seconds for the life of the server is a
    // load with no possible outcome.
    let now = crate::live_tv::unix_seconds();
    let unlinked = store
        .list_dvr_recordings_in(&[DvrState::Done, DvrState::Partial])
        .await?
        .into_iter()
        .filter(|row| row.item_id.is_none())
        .filter(|row| now - row.finished_at_ms.unwrap_or(0) / 1000 < UNLINKED_SCAN_WINDOW_S)
        .filter_map(|row| row.path.clone())
        .collect::<Vec<_>>();
    for path in unlinked {
        let path = std::path::PathBuf::from(path);
        if tokio::fs::metadata(&path).await.is_err() {
            continue;
        }
        // Queued rather than dropped when a scan is already running, which is
        // what makes a burst of finishes all reach the shelf.
        if let Err(error) = queue_scan(library.id, path).await {
            tracing::warn!(%error, "could not ask for a scan of a finished recording");
            break;
        }
    }
    Ok(())
}

/// Find the recordings library for this root, creating it once if there is
/// none. Never creates a second: an operator who deleted it deliberately gets
/// it back, and an operator who renamed it keeps their name.
async fn ensure_recordings_library(
    store: &dyn Store,
    root: &std::path::Path,
) -> Result<Option<plurx_core::domain::Library>, plurx_core::error::StoreError> {
    use plurx_core::domain::{LibraryKind, NewLibrary};

    let libraries = store.list_libraries().await?;
    if let Some(existing) = libraries.iter().find(|library| {
        library.kind == LibraryKind::Recordings && library.paths.iter().any(|path| path == root)
    }) {
        return Ok(Some(existing.clone()));
    }
    // `name` is unique, so a library called "Recordings" pointed somewhere
    // else must not make this fail for ever.
    let taken = libraries
        .iter()
        .any(|library| library.name.eq_ignore_ascii_case("Recordings"));
    let name = if taken {
        format!("Recordings ({})", root.display())
    } else {
        "Recordings".to_owned()
    };
    let created = store
        .create_library(&NewLibrary {
            name,
            kind: LibraryKind::Recordings,
            paths: vec![root.to_path_buf()],
            anime: false,
        })
        .await?;
    tracing::info!(
        library = created.id,
        root = %root.display(),
        "created the recordings library for the configured DVR root"
    );
    Ok(Some(created))
}

#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod tests;
