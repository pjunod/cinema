//! FFmpeg's HLS muxer writes through this receiver, not straight to disk.
//!
//! The rolling scratch budget can only be enforced at a point where Rust sees
//! a write before it lands. The native copy writer has that point
//! (`copyseg::SessionDir::publish_file`). FFmpeg's `-f hls` muxer did not: it
//! opened and wrote its own segment and playlist files, so the only thing
//! plurx could do was measure a directory afterwards, and a measurement can
//! discover an overrun but never prevent one. That is why direct and
//! transcoded sessions had to reserve their whole per-session ceiling.
//!
//! This module gives the muxer an owned write boundary without changing the
//! muxer. `-method PUT` makes FFmpeg upload every object over HTTP. The
//! playlist tags, segment boundaries, init segments, discontinuities and
//! timestamps are the same ones it writes to a file, byte for byte. The
//! upload goes to a loopback listener owned by the session, which
//! authorizes each piece of body against the scratch ledger before writing
//! it into the session directory. When the budget refuses, the receiver
//! stops reading the socket and marks the allocation starved, which the flow
//! controller turns into a hold. The bytes FFmpeg could not write wait in
//! kernel socket buffers instead of the scratch directory.
//!
//! What stays the same for everything downstream:
//!
//! * Objects land under their FFmpeg names in the session directory through
//!   a temporary file and a rename, so a reader sees an object either
//!   absent or complete, as with `-hls_flags temp_file`.
//! * A playlist is only renamed into place once every object it names has
//!   been renamed into place. FFmpeg opens a separate connection per object
//!   and does not wait for a response, so arrival order alone would not
//!   give that guarantee. A playlist that arrives early is held as the
//!   lane's pending version and promoted by the commit that completes it.
//! * Every request holds a scratch writer registration for as long as it
//!   can write, so retirement's writer barrier covers these writes the same
//!   way it covers the copy reader. FFmpeg's exit is not the end of its
//!   writes here: a completed upload can still be queued on the socket.
//!   [`PutSink::drain`] is the exact point after which it is.
//!
//! Each producer attempt writes to its own lane (`/<token>/<lane>/<name>`).
//! Lanes only move forward: an attempt's retry always has a higher lane than
//! the attempt it replaces. The first request on a higher lane retires the
//! one before it, and every lane below the writing one is refused for good,
//! so a late upload from a replaced attempt -- even one whose first request
//! arrives after its successor's -- can never overwrite the successor's
//! objects.

pub use plurx_core::process::redact_loopback_capabilities as redact;

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::copyseg::WriteGrants;
use crate::scratch_ledger::{ScratchWrite, ScratchWriter};

// Each piece of body is authorized for exactly its own length, just before
// it is written. A larger block would refuse a piece the budget could still
// hold, and the allocation's own headroom already keeps a steady writer from
// renegotiating its ceiling on every piece.

/// How often a starved writer asks the budget again.
const GRANT_WAIT_POLL: Duration = Duration::from_millis(250);
/// How long a writer waits for the budget before a session that has never
/// published gives up. Same rule as the copy writer: before the first
/// playlist nobody can drain anything, so waiting has no end. Afterwards a
/// starved writer is the flow controller's hold and waits as long as the
/// session lives.
const PREPUBLICATION_GRANT_WAIT: Duration = Duration::from_secs(120);
/// How long a connection may take to send its request head. FFmpeg sends
/// the head in the same write as the connect; anything slower is not FFmpeg,
/// and must not hold `drain` or keep the endpoint alive.
const REQUEST_HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REQUEST_HEAD: usize = 16 * 1024;
const MAX_TRAILER_LINES: usize = 32;
const MAX_PLAYLIST_BYTES: usize = 8 << 20;
const PIECE_BYTES: usize = 64 * 1024;

/// The upload endpoint for one rolling session's FFmpeg producers.
///
/// Owned by the session. Dropping it stops accepting, closes the listening
/// socket, wakes every request that is waiting, and lets each one remove its
/// temporary file and release its writer registration.
pub(crate) struct PutSink {
    shared: Arc<Shared>,
    acceptor: tokio::task::JoinHandle<()>,
    /// Asks the acceptor to sweep the queue. The sweep runs inside the
    /// acceptor, so there is only ever one party accepting and nothing to
    /// race: an earlier version handed a lock back and forth between the
    /// acceptor and `drain`, and under load the acceptor could take it back
    /// before `drain` had queued for it, then wait for a connection that
    /// would never come while holding it.
    drains: tokio::sync::mpsc::UnboundedSender<tokio::sync::oneshot::Sender<()>>,
}

struct Shared {
    dir: PathBuf,
    accounting_dir: PathBuf,
    live_tv: bool,
    token: String,
    addr: SocketAddr,
    /// A duplicate of the accepting socket. A drain sweep accepts through
    /// it without waiting for readiness, which is what makes "nothing is
    /// queued" an observation rather than a guess. Taken on drop, so the
    /// port stops listening with the sink rather than with the last task.
    drain_listener: Mutex<Option<std::net::TcpListener>>,
    grants: Option<WriteGrants>,
    closed: AtomicBool,
    /// The writing lane's producer has exited. Its remaining uploads are bytes
    /// it already handed the kernel, bounded by socket buffers, and waiting on
    /// the budget for them could only turn a complete title into a failed one.
    /// This can be true before the lane's first request has been read: a short
    /// title's whole output can still be queued when its producer exits.
    exited: AtomicBool,
    in_flight: AtomicUsize,
    idle: tokio::sync::Notify,
    /// Wakes requests waiting on the sink closing.
    changed: tokio::sync::Notify,
    /// Serializes a lane switch, the lane check before a rename, the rename
    /// and the bookkeeping after it.
    commit: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    retained: Mutex<Option<Arc<crate::vodserve::retained::RollingCollection>>>,
    next_request: AtomicU64,
}

#[derive(Default)]
struct State {
    measurement: crate::rolling_output::RollingOutputMeasurement,
    measured_playlist: Option<Vec<u8>>,
    /// The lane that is writing, once its first request has arrived.
    lane: Option<u32>,
    /// Every lane below this one has been replaced and is refused for good.
    /// Raised past the writing lane when it is retired, and to a new lane
    /// when that lane's first request arrives.
    floor: u32,
    /// Every object name this lane has renamed into place. Pruning by the
    /// segment GC does not remove a name: the playlist still lists it, and
    /// it did land.
    committed: HashSet<String>,
    /// Subset of committed names whose DELETE is deferred by response pins.
    deferred_deletes: HashSet<String>,
    /// `(media entries, ENDLIST)` of the last playlist renamed into place in
    /// this lane. An EVENT playlist only grows, so a smaller one is stale.
    playlist_rank: Option<(usize, bool)>,
    /// The newest playlist version that arrived before everything it names
    /// had landed. Promoted by the commit that completes it.
    pending: Option<PendingPlaylist>,
    published: bool,
    /// Why this lane can no longer publish, if a write it needed failed.
    failure: Option<String>,
}

struct PendingPlaylist {
    measured_body: Option<Vec<u8>>,
    name: String,
    temporary: PathBuf,
    named: Vec<String>,
    rank: (usize, bool),
}

impl State {
    /// Retire the writing lane, if any. Returns the pending playlist's
    /// temporary for the caller to remove outside the lock.
    fn retire_lane(&mut self) -> Option<PathBuf> {
        // With no request seen yet the writing attempt is still the initial
        // one, lane 0: its uploads may simply not have arrived.
        let writing = self.lane.take().unwrap_or(self.floor);
        self.floor = self.floor.max(writing.saturating_add(1));
        self.committed.clear();
        self.deferred_deletes.clear();
        self.playlist_rank = None;
        self.failure = None;
        self.measurement = Default::default();
        self.measured_playlist = None;
        self.pending.take().map(|pending| pending.temporary)
    }
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Count a connection before it is handed to its task, so `drain` can
    /// never see zero between an accept and the task that serves it.
    fn serve(self: &Arc<Self>, stream: tokio::net::TcpStream) {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        let shared = Arc::clone(self);
        tokio::spawn(async move {
            let _flight = Flight(Arc::clone(&shared));
            serve_connection(&shared, stream).await;
        });
    }

    /// Record a failure that stops this lane publishing, unless the lane has
    /// already been replaced, in which case it is nobody's failure.
    fn fail_lane(&self, lane: u32, reason: String) {
        let mut state = self.lock();
        if state.lane == Some(lane) {
            tracing::warn!(%reason, "scratch upload failed; this attempt can no longer publish");
            state.failure.get_or_insert(reason);
        }
    }

    fn lane_is_current(&self, lane: u32) -> Result<(), Refused> {
        if self.is_closed() {
            return Err(Refused::gone("the session ended"));
        }
        if self.grants.as_ref().is_some_and(WriteGrants::fenced) {
            return Err(Refused::gone("the session was retired"));
        }
        let state = self.lock();
        if state.lane != Some(lane) {
            return Err(Refused::new(
                "409 Conflict",
                format!("lane {lane} is not the writing lane"),
            ));
        }
        Ok(())
    }
}

struct Flight(Arc<Shared>);

impl Drop for Flight {
    fn drop(&mut self) {
        if self.0.in_flight.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.idle.notify_waiters();
        }
    }
}

impl PutSink {
    /// Bind a loopback listener for one session directory.
    ///
    /// `grants` is `None` only in tests of the transport itself; a rolling
    /// session always passes its ledger allocation.
    pub(crate) fn bind(dir: PathBuf, grants: Option<WriteGrants>) -> std::io::Result<PutSink> {
        Self::bind_accounted(dir.clone(), dir, grants)
    }

    pub(crate) fn bind_live_tv(dir: PathBuf) -> std::io::Result<PutSink> {
        Self::bind_mode(dir.clone(), dir, None, true)
    }

    /// The writer may use a held directory capability while accounting uses
    /// the validated configured namespace, independent of descriptor names.
    pub(crate) fn bind_accounted(
        dir: PathBuf,
        accounting_dir: PathBuf,
        grants: Option<WriteGrants>,
    ) -> std::io::Result<PutSink> {
        Self::bind_mode(dir, accounting_dir, grants, false)
    }

    fn bind_mode(
        dir: PathBuf,
        accounting_dir: PathBuf,
        grants: Option<WriteGrants>,
        live_tv: bool,
    ) -> std::io::Result<PutSink> {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let drain_listener = listener.try_clone()?;
        drain_listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let shared = Arc::new(Shared {
            dir,
            accounting_dir,
            live_tv,
            token: uuid::Uuid::new_v4().simple().to_string(),
            addr,
            drain_listener: Mutex::new(Some(drain_listener)),
            grants,
            closed: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            in_flight: AtomicUsize::new(0),
            idle: tokio::sync::Notify::new(),
            changed: tokio::sync::Notify::new(),
            commit: tokio::sync::Mutex::new(()),
            state: Mutex::new(State::default()),
            retained: Mutex::new(None),
            next_request: AtomicU64::new(0),
        });
        let (drains, requests) = tokio::sync::mpsc::unbounded_channel();
        let acceptor = tokio::spawn(accept_loop(Arc::clone(&shared), listener, requests));
        Ok(PutSink {
            shared,
            acceptor,
            drains,
        })
    }

    /// The output base FFmpeg writes one producer attempt's objects under.
    /// The HLS argument builders append `/<object>` to it.
    pub(crate) fn base_url(&self, lane: u32) -> String {
        format!("http://{}/{}/{lane}", self.shared.addr, self.shared.token)
    }

    /// Why the writing lane can no longer publish, if a write it needed
    /// failed. The publication clock turns this into the session's failure.
    pub(crate) fn failure(&self) -> Option<String> {
        self.shared.lock().failure.clone()
    }

    /// Retire the writing lane before its directory is cleared for a retry.
    ///
    /// The replaced producer has been reaped, but uploads it had already
    /// handed the kernel can still be queued, mid-body, or pending as a
    /// playlist. Every one of them is refused from here on, and the drain
    /// that follows waits for them to finish refusing, so nothing of the
    /// old attempt can land in the directory the retry is about to use.
    pub(crate) async fn retire_writing_lane(&self) {
        let pending = {
            let _commit = self.shared.commit.lock().await;
            self.shared.exited.store(false, Ordering::Release);
            self.shared.lock().retire_lane()
        };
        if let Some(temporary) = pending {
            let _ = tokio::fs::remove_file(temporary).await;
        }
        self.shared.changed.notify_waiters();
        self.drain_queued().await;
    }

    /// Wait until every upload the producer made is in place or refused.
    ///
    /// Call this after the producer has exited. A loopback `connect` does
    /// not return until the kernel has queued the connection, so once the
    /// process is gone the set of connections is closed: this accepts every
    /// queued one directly, then waits for the requests to settle. The
    /// exited producer's remaining pieces are admitted without waiting for
    /// the budget -- they are bounded by the socket buffers it filled, they
    /// are still charged, and holding them could only fail a finished title.
    pub(crate) async fn drain(&self) {
        self.shared.exited.store(true, Ordering::Release);
        self.drain_queued().await;
    }

    /// Observation only: a successful exact-attempt owner must still retain
    /// the artifact before publishing any reusable output facts.
    pub(crate) fn observed_complete_output(
        &self,
    ) -> Option<plurx_core::output_measurement::CompleteOutputRates> {
        self.observed_complete_inventory()
            .ok()
            .map(|(rates, _, _, _)| rates)
    }

    pub(crate) fn bind_retained(
        &self,
        collector: Arc<crate::vodserve::retained::RollingCollection>,
    ) {
        *self
            .shared
            .retained
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(collector);
    }

    /// The exited producer's complete output, or why it is not complete.
    pub(crate) fn observed_complete_inventory(
        &self,
    ) -> Result<crate::rolling_output::CompleteRollingInventory, &'static str> {
        if self.shared.is_closed() {
            return Err("the upload endpoint closed");
        }
        if !self.shared.exited.load(Ordering::Acquire) {
            return Err("the producer has not exited");
        }
        if self.shared.in_flight.load(Ordering::Acquire) != 0 {
            return Err("an upload is still in flight");
        }
        let state = self.shared.lock();
        if state.lane.is_none() {
            return Err("the producer uploaded nothing");
        }
        if state.failure.is_some() {
            return Err("an upload failed");
        }
        if state.pending.is_some() {
            return Err("the last playlist names an object that did not land");
        }
        let playlist = state
            .measured_playlist
            .as_deref()
            .ok_or("no measurable playlist landed")?;
        state
            .measurement
            .complete_inventory(playlist)
            .ok_or("the playlist and the uploaded objects do not match")
    }

    async fn drain_queued(&self) {
        let shared = &self.shared;
        let (swept, sweep) = tokio::sync::oneshot::channel();
        if self.drains.send(swept).is_ok() {
            // An error means the acceptor is gone, and with it anything it
            // could still have accepted.
            let _ = sweep.await;
        }
        loop {
            let settled = shared.idle.notified();
            if shared.in_flight.load(Ordering::Acquire) == 0 {
                return;
            }
            settled.await;
        }
    }

    #[cfg(test)]
    pub(crate) fn committed(&self, name: &str) -> bool {
        self.shared.lock().committed.contains(name)
    }
}

impl Drop for PutSink {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        self.shared.changed.notify_waiters();
        // The acceptor only accepts; it never writes. Aborting it is safe.
        // Request tasks are deliberately not aborted: one may be inside a
        // file write, and a write abandoned mid-flight is not proof that it
        // stopped. They see `closed` and finish on their own.
        self.acceptor.abort();
        drop(
            self.shared
                .drain_listener
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
    }
}

impl std::fmt::Debug for PutSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "PutSink({})", self.shared.addr)
    }
}

async fn accept_loop(
    shared: Arc<Shared>,
    listener: tokio::net::TcpListener,
    mut drains: tokio::sync::mpsc::UnboundedReceiver<tokio::sync::oneshot::Sender<()>>,
) {
    loop {
        tokio::select! {
            biased;
            request = drains.recv() => {
                let Some(swept) = request else {
                    return;
                };
                sweep(&shared);
                let _ = swept.send(());
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => shared.serve(stream),
                    Err(error) => {
                        tracing::warn!(%error, "scratch upload: accept failed");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            }
        }
    }
}

/// Accept every connection the kernel has already queued, without waiting
/// for readiness, and hand each one to its task.
fn sweep(shared: &Arc<Shared>) {
    let listener = shared
        .drain_listener
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let Some(listener) = listener.as_ref() else {
        return;
    };
    let mut exhausted = 0_u32;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let adopted = stream
                    .set_nonblocking(true)
                    .and_then(|()| tokio::net::TcpStream::from_std(stream));
                match adopted {
                    Ok(stream) => shared.serve(stream),
                    Err(error) => {
                        tracing::warn!(%error, "scratch upload: could not adopt a queued connection");
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return,
            // A queued connection reset before it was accepted. The ones
            // behind it are still there.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::Interrupted | std::io::ErrorKind::ConnectionAborted
                ) => {}
            Err(error) => {
                // Descriptor exhaustion is the realistic case. Give it a
                // moment rather than report a queue as empty that is not.
                exhausted += 1;
                if exhausted > 20 {
                    tracing::warn!(%error, "scratch upload: draining the listener failed");
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// Why a request did not land.
#[derive(Debug)]
struct Refused {
    status: &'static str,
    reason: String,
}

impl Refused {
    fn new(status: &'static str, reason: impl Into<String>) -> Refused {
        Refused {
            status,
            reason: reason.into(),
        }
    }

    fn gone(reason: &str) -> Refused {
        Refused::new("410 Gone", reason)
    }
}

async fn serve_connection(shared: &Arc<Shared>, stream: tokio::net::TcpStream) {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::with_capacity(PIECE_BYTES, read);
    let status = match receive(shared, &mut reader, &mut write).await {
        Ok(status) => status,
        Err(refused) => {
            tracing::debug!(reason = %refused.reason, "scratch upload refused");
            refused.status
        }
    };
    // FFmpeg does not read the reply. It is sent for anything else that
    // speaks to this socket, and so the connection closes cleanly.
    let _ = write
        .write_all(
            format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await;
    let _ = write.shutdown().await;
}

struct Request {
    delete: bool,
    expect_continue: bool,
    lane: u32,
    name: String,
    body: BodyMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyMode {
    Chunked,
    Length(u64),
}

async fn receive<R, W>(
    shared: &Arc<Shared>,
    reader: &mut R,
    write: &mut W,
) -> Result<&'static str, Refused>
where
    R: AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let request = tokio::select! {
        request = tokio::time::timeout(REQUEST_HEAD_TIMEOUT, read_request(shared, reader)) => {
            request.map_err(|_| Refused::new("408 Request Timeout", "no request head"))??
        }
        () = closed(shared) => return Err(Refused::gone("the session ended")),
    };
    if request.expect_continue {
        tokio::time::timeout(
            REQUEST_HEAD_TIMEOUT,
            write.write_all(b"HTTP/1.1 100 Continue\r\n\r\n"),
        )
        .await
        .map_err(|_| Refused::new("408 Request Timeout", "could not continue request"))?
        .map_err(|error| {
            Refused::new(
                "400 Bad Request",
                format!("could not continue request: {error}"),
            )
        })?;
    }
    if request.delete {
        // FFmpeg sends DELETE using chunked transfer coding, with a zero
        // terminal chunk. Consume and prove that empty body before unlink:
        // accepting its header alone would also authorize nonempty requests.
        let mut body = Body::new(request.body);
        let mut unexpected = [0_u8; 1];
        let read = tokio::time::timeout(REQUEST_HEAD_TIMEOUT, body.read(reader, &mut unexpected))
            .await
            .map_err(|_| Refused::new("408 Request Timeout", "no DELETE body terminator"))?
            .map_err(|error| {
                Refused::new(
                    "400 Bad Request",
                    format!("invalid DELETE framing: {error}"),
                )
            })?;
        if read != 0 {
            return Err(Refused::new(
                "400 Bad Request",
                "Live TV DELETE body must be empty",
            ));
        }
        enter_lane(shared, request.lane).await?;
        return delete_live_segment(shared, &request).await;
    }
    let playlist = request.name.ends_with(".m3u8");
    // Registration comes before the first byte and is held to the rename.
    // `None` means retirement fenced this allocation: its final inventory
    // may already be measured, and nothing may be added to it.
    let _writer: Option<ScratchWriter> = match shared.grants.as_ref() {
        Some(grants) => Some(
            grants
                .register_writer()
                .ok_or_else(|| Refused::gone("the session was retired"))?,
        ),
        None => None,
    };
    // Pin this object, not its entire generation: playlist promotion must
    // still be able to retire expired segments under their own fences.
    let _playback_pin = crate::playback_cache::pin(&shared.accounting_dir.join(&request.name))
        .map_err(|error| Refused::new("507 Insufficient Storage", error.to_string()))?;
    enter_lane(shared, request.lane).await?;
    if shared.is_closed() {
        return Err(Refused::gone("the session ended"));
    }
    let sequence = shared.next_request.fetch_add(1, Ordering::Relaxed);
    let temporary = shared.dir.join(format!("{}.{sequence}.tmp", request.name));
    let (copy, observed) = match write_body(shared, reader, &request, &temporary, playlist).await {
        Ok(copy) => copy,
        Err(refused) => {
            let _ = tokio::fs::remove_file(&temporary).await;
            return Err(refused);
        }
    };
    let committed = if playlist {
        commit_playlist(shared, &request, temporary.clone(), &copy).await
    } else {
        commit_object(shared, &request, &temporary, observed).await
    };
    if committed.is_err() {
        let _ = tokio::fs::remove_file(&temporary).await;
    }
    committed
}

/// Admit a request to its lane. The first request on a new lane retires the
/// one before it, under the same lock as every rename, so no old-lane commit
/// can be halfway through when the switch happens.
async fn enter_lane(shared: &Arc<Shared>, lane: u32) -> Result<(), Refused> {
    {
        let state = shared.lock();
        if lane < state.floor {
            return Err(Refused::new(
                "409 Conflict",
                format!("lane {lane} was replaced"),
            ));
        }
        if state.lane == Some(lane) {
            return Ok(());
        }
    }
    let pending = {
        let _commit = shared.commit.lock().await;
        let mut state = shared.lock();
        if lane < state.floor || state.lane.is_some_and(|writing| lane < writing) {
            return Err(Refused::new(
                "409 Conflict",
                format!("lane {lane} was replaced"),
            ));
        }
        if state.lane == Some(lane) {
            None
        } else {
            // Taking over from a lane that was writing means a new attempt,
            // which is a running producer again. With no writing lane this is
            // the current attempt's own first upload, and `drain` may already
            // have recorded that attempt's exit: a fast producer can finish
            // before any of its uploads is read. That exit still stands.
            if state.lane.is_some() {
                shared.exited.store(false, Ordering::Release);
            }
            let pending = state.retire_lane();
            state.lane = Some(lane);
            state.floor = lane;
            pending
        }
    };
    if let Some(temporary) = pending {
        let _ = tokio::fs::remove_file(temporary).await;
    }
    shared.changed.notify_waiters();
    Ok(())
}

async fn read_request<R>(shared: &Shared, reader: &mut R) -> Result<Request, Refused>
where
    R: AsyncBufRead + Unpin,
{
    let bad = |reason: &str| Refused::new("400 Bad Request", reason.to_owned());
    let mut head = 0_usize;
    let mut line = String::new();
    let request_line = read_line(reader, &mut line, &mut head).await?;
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let mut chunked = None;
    let mut length = None;
    let mut expect_continue = false;
    loop {
        let header = read_line(reader, &mut line, &mut head).await?;
        if header.is_empty() {
            break;
        }
        let Some((key, value)) = header.split_once(':') else {
            return Err(bad("malformed header"));
        };
        let value = value.trim();
        if key.eq_ignore_ascii_case("expect") {
            if !value.eq_ignore_ascii_case("100-continue") {
                return Err(Refused::new(
                    "417 Expectation Failed",
                    "unsupported request expectation",
                ));
            }
            expect_continue = true;
        } else if key.eq_ignore_ascii_case("transfer-encoding") {
            if chunked.is_some() {
                return Err(bad("more than one Transfer-Encoding"));
            }
            chunked = Some(value.eq_ignore_ascii_case("chunked"));
        } else if key.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(bad("more than one Content-Length"));
            }
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(bad("bad content length"));
            }
            length = Some(
                value
                    .parse::<u64>()
                    .map_err(|_| bad("bad content length"))?,
            );
        }
    }
    let delete = method == "DELETE" && shared.live_tv;
    if method != "PUT" && !delete {
        return Err(Refused::new(
            "405 Method Not Allowed",
            format!("{method} is not an upload"),
        ));
    }
    let path = target.split('?').next().unwrap_or_default();
    let mut segments = path.strip_prefix('/').unwrap_or_default().split('/');
    let (Some(token), Some(lane), Some(name), None) = (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) else {
        return Err(not_found());
    };
    if !constant_time_eq(token.as_bytes(), shared.token.as_bytes()) {
        return Err(Refused::new("403 Forbidden", "wrong upload token"));
    }
    if lane.is_empty() || !lane.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(not_found());
    }
    let lane = lane.parse::<u32>().map_err(|_| not_found())?;
    if !valid_object_name(name) {
        return Err(bad("not an HLS object name"));
    }
    if delete && (!live_segment_name(name) || length.is_some_and(|n| n != 0)) {
        return Err(bad("not an empty Live TV segment deletion"));
    }
    let body = match (chunked, length) {
        (None, None) if delete => BodyMode::Length(0),
        (Some(true), None) => BodyMode::Chunked,
        (None, Some(length)) => BodyMode::Length(length),
        (Some(_), Some(_)) => return Err(bad("both Transfer-Encoding and Content-Length")),
        (Some(false), None) => return Err(bad("an unsupported transfer coding")),
        (None, None) => return Err(Refused::new("411 Length Required", "no body framing")),
    };
    Ok(Request {
        delete,
        expect_continue,
        lane,
        name: name.to_owned(),
        body,
    })
}

fn not_found() -> Refused {
    Refused::new("404 Not Found", "not an upload path")
}

async fn read_line<'a, R>(
    reader: &mut R,
    line: &'a mut String,
    head: &mut usize,
) -> Result<&'a str, Refused>
where
    R: AsyncBufRead + Unpin,
{
    line.clear();
    let read = reader
        .take((MAX_REQUEST_HEAD.saturating_sub(*head)) as u64)
        .read_line(line)
        .await
        .map_err(|error| {
            Refused::new("400 Bad Request", format!("reading the request: {error}"))
        })?;
    *head = head.saturating_add(read);
    if read == 0 || !line.ends_with('\n') {
        return Err(Refused::new(
            "400 Bad Request",
            "the request head ended early or is too large",
        ));
    }
    Ok(line.trim_end_matches(['\r', '\n']))
}

async fn write_body<R>(
    shared: &Arc<Shared>,
    reader: &mut R,
    request: &Request,
    temporary: &Path,
    playlist: bool,
) -> Result<(Vec<u8>, crate::rolling_output::CommittedObject), Refused>
where
    R: AsyncBufRead + Unpin,
{
    let io = |what: &str, error: std::io::Error| {
        Refused::new("500 Internal Server Error", format!("{what}: {error}"))
    };
    let mut file = match tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary)
        .await
    {
        Ok(file) => file,
        Err(error) => {
            let refused = io("creating the temporary object", error);
            shared.fail_lane(request.lane, refused.reason.clone());
            return Err(refused);
        }
    };
    let mut body = Body::new(request.body);
    let mut piece = vec![0_u8; PIECE_BYTES];
    let mut copy = Vec::new();
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let mut observed_bytes = 0_u64;
    let result = async {
        loop {
            let read = tokio::select! {
                read = body.read(reader, &mut piece) => read,
                refused = superseded(shared, request.lane) => return Err(refused),
            }
            .map_err(|error| {
                Refused::new("400 Bad Request", format!("reading the body: {error}"))
            })?;
            if read == 0 {
                break;
            }
            // A replaced lane stops here, rather than spending the budget on
            // bytes its commit would refuse anyway.
            shared.lane_is_current(request.lane)?;
            let read_bytes = i64::try_from(read).unwrap_or(i64::MAX);
            let authorized = match shared.grants.as_ref() {
                Some(grants) => Some(authorize(shared, grants, request, read_bytes).await?),
                None => None,
            };
            let playback_write = crate::playback_cache::reserve(
                &shared.accounting_dir.join(&request.name),
                read as u64,
            )
            .await
            .map_err(|error| {
                let refused = Refused::new("507 Insufficient Storage", error.to_string());
                shared.fail_lane(request.lane, refused.reason.clone());
                refused
            })?;
            // Flushed before it is landed: a tokio file write returns before
            // the bytes reach the file, and a directory walk that started
            // after `landed` must be able to see them.
            let written = match file.write_all(&piece[..read]).await {
                Ok(()) => file.flush().await,
                Err(error) => Err(error),
            };
            // Landed whether or not the write succeeded: a failed write can
            // still have put part of the piece on the disk, and the
            // temporary file stays charged as written until the caller
            // removes it and the next complete measurement subsumes it.
            if let Some(authorized) = authorized {
                authorized.landed(read_bytes);
            }
            if let Some(write) = playback_write {
                write.commit(read as u64);
            }
            if let Err(error) = written {
                // A full disk is the one failure rolling retention can be
                // the cause of: its links pin bytes the ledger stopped
                // counting. Shed every unpublished collection on this node.
                if error.kind() == std::io::ErrorKind::StorageFull {
                    let collector = shared
                        .retained
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone();
                    if let Some(collector) = collector {
                        collector.shed_all();
                    }
                }
                let refused = io("writing the temporary object", error);
                shared.fail_lane(request.lane, refused.reason.clone());
                return Err(refused);
            }
            hash.update(&piece[..read]);
            observed_bytes = observed_bytes.checked_add(read as u64).ok_or_else(|| {
                Refused::new("413 Payload Too Large", "object byte count overflow")
            })?;
            if playlist {
                if copy.len().saturating_add(read) > MAX_PLAYLIST_BYTES {
                    return Err(Refused::new(
                        "413 Payload Too Large",
                        "a playlist larger than any this daemon writes",
                    ));
                }
                copy.extend_from_slice(&piece[..read]);
            }
        }
        Ok(())
    }
    .await;
    drop(file);
    result.map(|()| {
        (
            copy,
            crate::rolling_output::CommittedObject {
                bytes: observed_bytes,
                digest: hash.finalize().into(),
            },
        )
    })
}

/// Resolves when the sink closes or `lane` stops being the writing lane, so
/// a body that is waiting on the socket stops as soon as its attempt is
/// replaced rather than when its producer next sends a byte.
async fn superseded(shared: &Shared, lane: u32) -> Refused {
    loop {
        let changed = shared.changed.notified();
        if let Err(refused) = shared.lane_is_current(lane) {
            return refused;
        }
        changed.await;
    }
}

async fn closed(shared: &Shared) {
    loop {
        let changed = shared.changed.notified();
        if shared.is_closed() {
            return;
        }
        changed.await;
    }
}

/// Wait until the budget authorizes `bytes`, the lane or the session goes
/// away, or a session that has never published has waited long enough.
///
/// A refusal marks the allocation starved for as long as this writer waits,
/// which is what makes the flow controller hold the producer: FFmpeg is
/// blocked on a socket write meanwhile, and without a hold its progress
/// deadline would read the wait as a stall.
async fn authorize(
    shared: &Shared,
    grants: &WriteGrants,
    request: &Request,
    bytes: i64,
) -> Result<ScratchWrite, Refused> {
    if shared.exited.load(Ordering::Acquire) {
        return grants
            .authorize_after_exit(bytes)
            .ok_or_else(|| Refused::gone("the session was retired"));
    }
    if let Some(write) = grants.authorize(usize::try_from(bytes).unwrap_or(usize::MAX)) {
        return Ok(write);
    }
    let started = tokio::time::Instant::now();
    let _starved = grants.starve();
    loop {
        tokio::select! {
            () = tokio::time::sleep(GRANT_WAIT_POLL) => {}
            () = closed(shared) => {}
        }
        shared.lane_is_current(request.lane)?;
        if shared.exited.load(Ordering::Acquire) {
            return grants
                .authorize_after_exit(bytes)
                .ok_or_else(|| Refused::gone("the session was retired"));
        }
        if let Some(write) = grants.authorize(usize::try_from(bytes).unwrap_or(usize::MAX)) {
            return Ok(write);
        }
        let published = shared.lock().published;
        if !published && started.elapsed() >= PREPUBLICATION_GRANT_WAIT {
            let reason = format!(
                "rolling_insufficient_capacity: {} needs {bytes} bytes before this session \
                 can publish anything, and the global budget did not free any in {}s",
                request.name,
                PREPUBLICATION_GRANT_WAIT.as_secs()
            );
            shared.fail_lane(request.lane, reason.clone());
            return Err(Refused::new("507 Insufficient Storage", reason));
        }
    }
}

fn live_segment_name(name: &str) -> bool {
    name.strip_prefix("segment-")
        .and_then(|name| {
            name.strip_suffix(".ts")
                .or_else(|| name.strip_suffix(".m4s"))
        })
        .is_some_and(|number| number.len() >= 6 && number.bytes().all(|b| b.is_ascii_digit()))
}

/// Only the token-owning live muxer can retire its sliding-window segments.
/// Deletion never reaches init/playlists or an object still advertised by a
/// current/pending playlist. Existing open descriptors remain readable.
fn live_segment_referenced(state: &State, name: &str) -> bool {
    state
        .pending
        .as_ref()
        .is_some_and(|pending| pending.named.iter().any(|entry| entry == name))
        || state
            .measured_playlist
            .as_ref()
            .and_then(|body| std::str::from_utf8(body).ok())
            .is_some_and(|text| playlist_references(text).iter().any(|entry| entry == name))
}

/// Called under commit ownership. A held eviction fence excludes a new
/// response pin until unlink settles; a busy response keeps its physical name.
async fn unlink_live_segment(shared: &Shared, name: &str) -> Result<bool, Refused> {
    let _eviction = match crate::playback_cache::begin_eviction(&shared.accounting_dir.join(name)) {
        Ok(fence) => fence,
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
        Err(error) => return Err(Refused::new("500 Internal Server Error", error.to_string())),
    };
    match tokio::fs::remove_file(shared.dir.join(name)).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Refused::new("500 Internal Server Error", error.to_string())),
    }
    let mut state = shared.lock();
    state.committed.remove(name);
    state.deferred_deletes.remove(name);
    Ok(true)
}

async fn delete_live_segment(
    shared: &Arc<Shared>,
    request: &Request,
) -> Result<&'static str, Refused> {
    let _commit = shared.commit.lock().await;
    shared.lane_is_current(request.lane)?;
    if live_segment_referenced(&shared.lock(), &request.name) {
        let mut state = shared.lock();
        if state.committed.contains(&request.name) {
            state.deferred_deletes.insert(request.name.clone());
        }
        return Err(Refused::new(
            "409 Conflict",
            "segment is still in the live playlist; deletion deferred",
        ));
    }
    if unlink_live_segment(shared, &request.name).await? {
        return Ok("200 OK");
    }
    let mut state = shared.lock();
    // No muxer stall, and no manufactured retry names. The bounded retry
    // set is a subset of physically committed members, still fully charged.
    if state.committed.contains(&request.name) {
        state.deferred_deletes.insert(request.name.clone());
    }
    Ok("202 Accepted")
}

/// FFmpeg does not retry a rejected DELETE. Every later playlist promotion
/// retries the bounded subset, after checking its new references again.
async fn retry_live_deletions(shared: &Shared) -> Result<(), Refused> {
    if !shared.live_tv {
        return Ok(());
    }
    let names = shared
        .lock()
        .deferred_deletes
        .iter()
        .cloned()
        .collect::<Vec<_>>();
    for name in names {
        let referenced = {
            let state = shared.lock();
            live_segment_referenced(&state, &name)
        };
        if !referenced {
            unlink_live_segment(shared, &name).await?;
        }
    }
    Ok(())
}

async fn commit_object(
    shared: &Arc<Shared>,
    request: &Request,
    temporary: &Path,
    observed: crate::rolling_output::CommittedObject,
) -> Result<&'static str, Refused> {
    let promoted = {
        let _commit = shared.commit.lock().await;
        shared.lane_is_current(request.lane)?;
        if let Err(error) = tokio::fs::rename(temporary, shared.dir.join(&request.name)).await {
            let reason = format!("publishing {}: {error}", request.name);
            shared.fail_lane(request.lane, reason.clone());
            return Err(Refused::new("500 Internal Server Error", reason));
        }
        let collector = shared
            .retained
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(collector) = collector {
            if request.lane == 0 {
                collector.capture(
                    shared.dir.join(&request.name),
                    &request.name,
                    observed.clone(),
                );
            } else {
                collector.refuse("a retry replaced the first attempt");
            }
        }
        let pending = {
            let mut state = shared.lock();
            if !shared.live_tv {
                state.measurement.committed(&request.name, observed);
            }
            state.committed.insert(request.name.clone());
            let ready = state.pending.as_ref().is_some_and(|pending| {
                pending
                    .named
                    .iter()
                    .all(|name| state.committed.contains(name.as_str()))
            });
            if ready {
                state.pending.take()
            } else {
                None
            }
        };
        match pending {
            Some(pending) => promote(shared, request.lane, pending).await,
            None => Ok(()),
        }
    };
    promoted.map(|()| "201 Created")
}

async fn commit_playlist(
    shared: &Arc<Shared>,
    request: &Request,
    temporary: PathBuf,
    body: &[u8],
) -> Result<&'static str, Refused> {
    let text = std::str::from_utf8(body)
        .map_err(|_| Refused::new("400 Bad Request", "the playlist is not UTF-8"))?;
    let playlist = PendingPlaylist {
        measured_body: (body.len() <= 1 << 20).then(|| body.to_vec()),
        name: request.name.clone(),
        temporary,
        named: playlist_references(text),
        rank: if shared.live_tv {
            let sequence = text
                .lines()
                .find_map(|line| {
                    line.trim()
                        .strip_prefix("#EXT-X-MEDIA-SEQUENCE:")?
                        .parse::<usize>()
                        .ok()
                })
                .unwrap_or(0);
            let (entries, ended) = playlist_rank(text);
            (sequence.saturating_add(entries), ended)
        } else {
            playlist_rank(text)
        },
    };
    let _commit = shared.commit.lock().await;
    shared.lane_is_current(request.lane)?;
    let mut playlist = Some(playlist);
    let (stale, ready) = {
        let mut state = shared.lock();
        let rank = playlist
            .as_ref()
            .map_or((0, false), |playlist| playlist.rank);
        if state
            .playlist_rank
            .is_some_and(|committed| rank < committed)
            || state
                .pending
                .as_ref()
                .is_some_and(|pending| rank < pending.rank)
        {
            // A newer version is already in place or waiting. This one is
            // not an error, it is simply late.
            return Err(Refused::new("200 OK", "superseded by a newer playlist"));
        }
        let complete = playlist.as_ref().is_some_and(|playlist| {
            playlist
                .named
                .iter()
                .all(|name| state.committed.contains(name.as_str()))
        });
        if complete {
            (state.pending.take(), playlist.take())
        } else {
            // Held for the commit that completes it. The request is done:
            // FFmpeg does not read the reply, and a waiter holding a writer
            // registration would hold up retirement for nothing.
            (
                playlist
                    .take()
                    .and_then(|playlist| state.pending.replace(playlist)),
                None,
            )
        }
    };
    if let Some(stale) = stale {
        let _ = tokio::fs::remove_file(stale.temporary).await;
    }
    match ready {
        Some(playlist) => {
            promote(shared, request.lane, playlist).await?;
            Ok("201 Created")
        }
        None => Ok("202 Accepted"),
    }
}

/// Rename a playlist whose every object is in place. Called with the commit
/// lock held.
async fn promote(
    shared: &Arc<Shared>,
    lane: u32,
    playlist: PendingPlaylist,
) -> Result<(), Refused> {
    if let Err(error) =
        tokio::fs::rename(&playlist.temporary, shared.dir.join(&playlist.name)).await
    {
        let _ = tokio::fs::remove_file(&playlist.temporary).await;
        let reason = format!("publishing {}: {error}", playlist.name);
        shared.fail_lane(lane, reason.clone());
        return Err(Refused::new("500 Internal Server Error", reason));
    }
    {
        let mut state = shared.lock();
        state.measured_playlist = playlist.measured_body;
        state.committed.insert(playlist.name);
        state.playlist_rank = Some(playlist.rank);
        state.published = true;
    }
    retry_live_deletions(shared).await
}

/// Every object a playlist names: its media URIs and its `EXT-X-MAP` init.
fn playlist_references(text: &str) -> Vec<String> {
    let mut named = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(tag) = line.strip_prefix("#EXT-X-MAP:") {
            if let Some(uri) = attribute(tag, "URI") {
                named.push(object_of(uri));
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        named.push(object_of(line));
    }
    named
}

fn playlist_rank(text: &str) -> (usize, bool) {
    let entries = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .count();
    (entries, text.contains("#EXT-X-ENDLIST"))
}

fn attribute<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
    let start = tag.find(&format!("{key}=\""))? + key.len() + 2;
    let rest = &tag[start..];
    rest.find('"').map(|end| &rest[..end])
}

fn object_of(uri: &str) -> String {
    let path = uri.split(['?', '#']).next().unwrap_or_default();
    path.rsplit('/').next().unwrap_or_default().to_owned()
}

/// The names FFmpeg's HLS muxer produces for a rolling session, and nothing
/// that could step outside the directory or collide with a temporary.
fn valid_object_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && [".ts", ".m4s", ".mp4", ".m3u8", ".vtt"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

/// A request body, chunked or length-delimited, read one piece at a time so
/// that nothing is read from the socket before there is somewhere to put it.
struct Body {
    mode: BodyMode,
    /// Bytes left in the current chunk, or in the whole body.
    remaining: u64,
    started: bool,
    done: bool,
}

impl Body {
    fn new(mode: BodyMode) -> Body {
        Body {
            mode,
            remaining: match mode {
                BodyMode::Length(length) => length,
                BodyMode::Chunked => 0,
            },
            started: false,
            done: false,
        }
    }

    async fn read<R>(&mut self, reader: &mut R, piece: &mut [u8]) -> std::io::Result<usize>
    where
        R: AsyncBufRead + Unpin,
    {
        if self.done {
            return Ok(0);
        }
        if self.remaining == 0 {
            match self.mode {
                BodyMode::Length(_) => {
                    self.done = true;
                    return Ok(0);
                }
                BodyMode::Chunked => {
                    if self.started {
                        expect_crlf(reader).await?;
                    }
                    self.started = true;
                    let size = read_chunk_size(reader).await?;
                    if size == 0 {
                        skip_trailers(reader).await?;
                        self.done = true;
                        return Ok(0);
                    }
                    self.remaining = size;
                }
            }
        }
        let wanted = usize::try_from(self.remaining.min(piece.len() as u64)).unwrap_or(piece.len());
        let read = reader.read(&mut piece[..wanted]).await?;
        if read == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the upload ended before its body did",
            ));
        }
        self.remaining -= read as u64;
        Ok(read)
    }
}

async fn read_small_line<R>(reader: &mut R) -> std::io::Result<String>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = String::new();
    let read = reader.take(1024).read_line(&mut line).await?;
    if read == 0 || !line.ends_with('\n') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "a chunk line ended early or is too long",
        ));
    }
    Ok(line)
}

async fn expect_crlf<R>(reader: &mut R) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
{
    let line = read_small_line(reader).await?;
    if line.trim_end_matches(['\r', '\n']).is_empty() {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "a chunk was longer than its declared size",
        ))
    }
}

async fn read_chunk_size<R>(reader: &mut R) -> std::io::Result<u64>
where
    R: AsyncBufRead + Unpin,
{
    let line = read_small_line(reader).await?;
    let size = line
        .trim_end_matches(['\r', '\n'])
        .split(';')
        .next()
        .unwrap_or_default()
        .trim();
    if size.is_empty() || size.len() > 16 || !size.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "a chunk size is not hex",
        ));
    }
    u64::from_str_radix(size, 16).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "a chunk size is not hex")
    })
}

async fn skip_trailers<R>(reader: &mut R) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
{
    for _ in 0..MAX_TRAILER_LINES {
        let line = read_small_line(reader).await?;
        if line.trim_end_matches(['\r', '\n']).is_empty() {
            return Ok(());
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "too many trailer lines",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch_ledger::ScratchLedger;
    use std::sync::atomic::AtomicI64;

    const MIB: i64 = 1 << 20;

    struct Fixture {
        _root: tempfile::TempDir,
        dir: PathBuf,
        ledger: Arc<ScratchLedger>,
        permit: crate::scratch_ledger::ScratchPermit,
        configured: Arc<AtomicI64>,
        sink: PutSink,
    }

    fn fixture(grant: i64, configured: i64) -> Fixture {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("w");
        std::fs::create_dir_all(&dir).expect("session dir");
        let ledger = ScratchLedger::new();
        let permit = ledger.reserve(grant, configured).expect("admission");
        let configured = Arc::new(AtomicI64::new(configured));
        let grants = WriteGrants::new(
            Arc::clone(&ledger),
            permit.key(),
            Arc::clone(&configured),
            0,
        );
        let sink = PutSink::bind(dir.clone(), Some(grants)).expect("bind");
        Fixture {
            _root: root,
            dir,
            ledger,
            permit,
            configured,
            sink,
        }
    }

    fn host_path(base: &str) -> (String, String) {
        let rest = base.strip_prefix("http://").expect("http base");
        let (host, path) = rest.split_once('/').expect("path");
        (host.to_owned(), format!("/{path}"))
    }

    async fn open_put(base: &str, name: &str, length: Option<usize>) -> tokio::net::TcpStream {
        let (host, path) = host_path(base);
        let mut stream = tokio::net::TcpStream::connect(&host)
            .await
            .expect("connect");
        let framing = match length {
            Some(length) => format!("Content-Length: {length}\r\n"),
            None => "Transfer-Encoding: chunked\r\n".to_owned(),
        };
        stream
            .write_all(
                format!("PUT {path}/{name} HTTP/1.1\r\nHost: {host}\r\n{framing}\r\n").as_bytes(),
            )
            .await
            .expect("head");
        stream
    }

    /// Write errors are ignored: the receiver refuses some requests as
    /// soon as it has read their head, and a client still writing the body
    /// then sees a reset. What each test asserts is the reply and the
    /// directory, never whether a write raced a refusal.
    async fn chunk(stream: &mut tokio::net::TcpStream, bytes: &[u8]) {
        let _ = stream
            .write_all(format!("{:x}\r\n", bytes.len()).as_bytes())
            .await;
        let _ = stream.write_all(bytes).await;
        let _ = stream.write_all(b"\r\n").await;
    }

    async fn finish(mut stream: tokio::net::TcpStream) -> String {
        // The receiver may already have refused and closed; the reply is
        // what the assertion is about, not whether the last chunk went out.
        let _ = stream.write_all(b"0\r\n\r\n").await;
        // A refusal can be followed by a reset while our remaining body is
        // in flight. read_to_string discards bytes received before an I/O
        // error; retain the actual HTTP response when that happens.
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply).await;
        String::from_utf8(reply).expect("HTTP reply is UTF-8")
    }

    async fn put(base: &str, name: &str, bytes: &[u8]) -> String {
        let mut stream = open_put(base, name, None).await;
        chunk(&mut stream, bytes).await;
        finish(stream).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_tv_deletes_only_expired_segments_and_keeps_current_playlist_members() {
        let temporary = crate::test_tempdir().expect("temporary");
        let sink = PutSink::bind_live_tv(temporary.path().to_owned()).expect("live sink");
        let base = sink.base_url(0);
        for name in ["segment-000000.ts", "segment-000001.ts"] {
            assert!(put(&base, name, &[1; 128])
                .await
                .starts_with("HTTP/1.1 201"));
        }
        let playlist = b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:1,\nsegment-000001.ts\n";
        assert!(put(&base, "index.m3u8", playlist)
            .await
            .starts_with("HTTP/1.1 201"));
        async fn delete(base: &str, name: &str) -> String {
            let (host, path) = host_path(base);
            let mut stream = tokio::net::TcpStream::connect(&host)
                .await
                .expect("connect");
            stream
                .write_all(
                    format!("DELETE {path}/{name} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes(),
                )
                .await
                .expect("head");
            let mut reply = String::new();
            stream.read_to_string(&mut reply).await.expect("reply");
            reply
        }
        assert!(delete(&base, "segment-000001.ts")
            .await
            .starts_with("HTTP/1.1 409"));
        assert!(temporary.path().join("segment-000001.ts").exists());
        assert!(delete(&base, "segment-000000.ts")
            .await
            .starts_with("HTTP/1.1 200"));
        assert!(!temporary.path().join("segment-000000.ts").exists());
        assert!(delete(&base, "index.m3u8")
            .await
            .starts_with("HTTP/1.1 400"));
        assert!(temporary.path().join("index.m3u8").exists());
        assert_eq!(sink.shared.lock().committed.len(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_tv_accepts_ffmpeg_empty_chunked_delete_and_rejects_payload() {
        let temporary = crate::test_tempdir().expect("temporary");
        let sink = PutSink::bind_live_tv(temporary.path().to_owned()).expect("live sink");
        let base = sink.base_url(0);
        for name in ["segment-000000.ts", "segment-000001.ts"] {
            assert!(put(&base, name, &[1; 128])
                .await
                .starts_with("HTTP/1.1 201"));
        }
        async fn chunked_delete(base: &str, name: &str, body: &[u8]) -> String {
            let (host, path) = host_path(base);
            let mut stream = tokio::net::TcpStream::connect(&host)
                .await
                .expect("connect");
            stream.write_all(format!("DELETE {path}/{name} HTTP/1.1\r\nHost: {host}\r\nTransfer-Encoding: chunked\r\nExpect: 100-continue\r\n\r\n").as_bytes()).await.expect("head");
            let mut interim = [0_u8; 25];
            stream
                .read_exact(&mut interim)
                .await
                .expect("100 Continue before body");
            assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
            if !body.is_empty() {
                chunk(&mut stream, body).await;
            }
            finish(stream).await
        }
        assert!(chunked_delete(&base, "segment-000000.ts", &[])
            .await
            .starts_with("HTTP/1.1 200"));
        assert!(!temporary.path().join("segment-000000.ts").exists());
        assert!(chunked_delete(&base, "segment-000001.ts", b"unexpected")
            .await
            .starts_with("HTTP/1.1 400"));
        assert_eq!(
            tokio::fs::read(temporary.path().join("segment-000001.ts"))
                .await
                .expect("untouched"),
            vec![1; 128]
        );
        // Malformed chunk syntax is refused before the same valid file can
        // be removed by a subsequent empty request.
        let (host, path) = host_path(&base);
        let mut malformed = tokio::net::TcpStream::connect(&host)
            .await
            .expect("connect");
        malformed.write_all(format!("DELETE {path}/segment-000001.ts HTTP/1.1\r\nHost: {host}\r\nTransfer-Encoding: chunked\r\n\r\nnot-hex\r\n").as_bytes()).await.expect("malformed request");
        let mut reply = Vec::new();
        malformed
            .read_to_end(&mut reply)
            .await
            .expect("malformed response");
        assert!(String::from_utf8(reply)
            .expect("HTTP")
            .starts_with("HTTP/1.1 400"));
        assert!(temporary.path().join("segment-000001.ts").exists());
        assert!(chunked_delete(&base, "segment-000001.ts", &[])
            .await
            .starts_with("HTTP/1.1 200"));
        assert!(!temporary.path().join("segment-000001.ts").exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shared_playback_budget_gates_background_uploads_without_rolling_grants() {
        let temporary = crate::test_tempdir().expect("temporary");
        let root = std::fs::canonicalize(temporary.path()).expect("root");
        let output = root.join("pretranscode");
        std::fs::create_dir(&output).expect("output");
        let subtitle = root.join("stored-subtitle");
        std::fs::write(&subtitle, vec![1u8; 48 * 1024]).expect("subtitle");
        let store: Arc<dyn plurx_core::store::Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let budget = crate::playback_cache::authority_budget_fixture(store, vec![root]);
        budget.configure_for_test(64 * 1024);
        let sink = PutSink::bind(output.clone(), None).expect("background sink");
        let response = put(&sink.base_url(0), "seg00000.m4s", &vec![2u8; 32 * 1024]).await;
        assert!(response.starts_with("HTTP/1.1 507"), "{response}");
        assert!(!output.join("seg00000.m4s").exists());
        assert!(std::fs::read_dir(&output)
            .expect("entries")
            .next()
            .is_none());
        let eviction = crate::playback_cache::begin_eviction(&subtitle).expect("fence");
        std::fs::remove_file(&subtitle).expect("cleanup");
        drop(eviction);
        let response = put(&sink.base_url(1), "seg00000.m4s", &vec![2u8; 32 * 1024]).await;
        assert!(response.starts_with("HTTP/1.1 201"), "{response}");
        assert_eq!(
            std::fs::metadata(output.join("seg00000.m4s"))
                .expect("segment")
                .len(),
            32 * 1024
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_complete_mux_observation_uses_commits_not_queued_or_replaced_bodies() {
        let fixture = fixture(64 << 20, 64 << 20);
        let base = fixture.sink.base_url(0);
        let playlist = b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:4.000000,\nseg000000.m4s\n#EXTINF:2.000000,\nseg000001.m4s\n#EXT-X-ENDLIST\n";
        assert!(put(&base, "index.m3u8", playlist)
            .await
            .starts_with("HTTP/1.1 202"));
        assert!(fixture.sink.observed_complete_output().is_none());
        assert!(put(&base, "init.mp4", &[1; 100])
            .await
            .starts_with("HTTP/1.1 201"));
        assert!(put(&base, "seg000000.m4s", &[2; 1000])
            .await
            .starts_with("HTTP/1.1 201"));
        assert!(!fixture.dir.join("index.m3u8").exists());
        assert!(put(&base, "seg000001.m4s", &[3; 2000])
            .await
            .starts_with("HTTP/1.1 201"));
        assert_eq!(
            tokio::fs::read(fixture.dir.join("index.m3u8"))
                .await
                .expect("committed playlist fixture"),
            playlist
        );
        assert!(
            fixture.sink.observed_complete_output().is_none(),
            "producer has not drained"
        );
        fixture.sink.drain().await;
        let rates = fixture
            .sink
            .observed_complete_output()
            .expect("successfully promoted full-mux tail");
        assert_eq!(
            (
                rates.wire_bytes,
                rates.duration_micros,
                rates.average_bps,
                rates.rfc_peak_bps
            ),
            (3000, 6_000_000, 4000, 8000)
        );
        // Ordinary historical body replacement remains playable, but cannot
        // renew the earlier completed observation's incarnation authority.
        assert!(put(&base, "seg000001.m4s", &[4; 2001])
            .await
            .starts_with("HTTP/1.1 201"));
        fixture.sink.drain().await;
        assert!(fixture.sink.observed_complete_output().is_none());
        let successor = fixture.sink.base_url(1);
        assert!(put(&successor, "init.mp4", &[5; 100])
            .await
            .starts_with("HTTP/1.1 201"));
        assert!(put(&base, "seg000000.m4s", &[6; 1000])
            .await
            .starts_with("HTTP/1.1 409"));
        fixture.sink.drain().await;
        assert!(
            fixture.sink.observed_complete_output().is_none(),
            "new lane cannot reuse old tail"
        );
    }

    fn regular_bytes(dir: &std::path::Path) -> u64 {
        std::fs::read_dir(dir)
            .expect("list")
            .filter_map(Result::ok)
            .filter_map(|entry| entry.metadata().ok())
            .filter(std::fs::Metadata::is_file)
            .map(|metadata| metadata.len())
            .sum()
    }

    async fn eventually(mut condition: impl FnMut() -> bool) -> bool {
        for _ in 0..200 {
            if condition() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        condition()
    }

    /// The claim this whole module rests on: routing FFmpeg's HLS muxer
    /// through the receiver changes where its bytes go and nothing about
    /// what they are. The same encode, once to files and once through
    /// `-method PUT`, produces the same objects, byte for byte.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_ffmpeg_output_is_byte_identical_to_file_output() {
        let fixture = fixture(64 << 20, 64 << 20);
        let files = fixture._root.path().join("file");
        std::fs::create_dir_all(&files).expect("file dir");
        let encode = |segment: String, playlist: String, put: bool| {
            let mut args: Vec<String> = [
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=24",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440",
                "-t",
                "7",
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-threads",
                "1",
                "-force_key_frames",
                "expr:gte(t,n_forced*2)",
                "-c:a",
                "aac",
                "-muxdelay",
                "0",
                "-muxpreload",
                "0",
                "-f",
                "hls",
                "-hls_time",
                "2",
                "-hls_playlist_type",
                "event",
                "-hls_segment_type",
                "mpegts",
            ]
            .map(str::to_owned)
            .to_vec();
            if put {
                args.extend(
                    ["-hls_flags", "independent_segments", "-method", "PUT"].map(str::to_owned),
                );
            } else {
                args.extend(["-hls_flags", "independent_segments+temp_file"].map(str::to_owned));
            }
            args.extend(["-hls_segment_filename".to_owned(), segment, playlist]);
            let status = std::process::Command::new(plurx_core::testfixtures::ffmpeg())
                .args(&args)
                .status()
                .expect("ffmpeg runs");
            assert!(status.success(), "ffmpeg failed: {args:?}");
        };
        let base = fixture.sink.base_url(0);
        let put_segment = format!("{base}/seg%05d.ts");
        let put_playlist = format!("{base}/index.m3u8");
        tokio::task::spawn_blocking(move || encode(put_segment, put_playlist, true))
            .await
            .expect("put encode");
        fixture.sink.drain().await;
        let file_segment = files.join("seg%05d.ts").to_string_lossy().into_owned();
        let file_playlist = files.join("index.m3u8").to_string_lossy().into_owned();
        tokio::task::spawn_blocking(move || encode(file_segment, file_playlist, false))
            .await
            .expect("file encode");

        let mut expected = std::fs::read_dir(&files)
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("utf8")
            })
            .collect::<Vec<_>>();
        expected.sort();
        let mut landed = std::fs::read_dir(&fixture.dir)
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("utf8")
            })
            .collect::<Vec<_>>();
        landed.sort();
        assert_eq!(
            landed, expected,
            "the same objects, and no temporaries left behind"
        );
        assert!(
            expected.len() >= 4,
            "a playlist and several segments: {expected:?}"
        );
        for name in &expected {
            assert_eq!(
                std::fs::read(fixture.dir.join(name)).expect("put object"),
                std::fs::read(files.join(name)).expect("file object"),
                "{name} differs between file and PUT output"
            );
        }
        assert!(
            std::fs::read_to_string(fixture.dir.join("index.m3u8"))
                .expect("playlist")
                .contains("#EXT-X-ENDLIST"),
            "the final playlist landed before drain returned"
        );
        drop(fixture.permit);
    }

    /// A refused grant is backpressure, and it is exact: nothing beyond the
    /// authorized bytes reaches the directory while the budget says no, and
    /// the same upload completes once the budget allows it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_a_refused_grant_writes_nothing_past_the_allowance() {
        let allowance = 2 * MIB;
        let fixture = fixture(allowance, allowance);
        let base = fixture.sink.base_url(0);
        let body = vec![7_u8; 5 << 20];
        let sender = {
            let body = body.clone();
            tokio::spawn(async move {
                let mut stream = open_put(&base, "seg00000.ts", Some(body.len())).await;
                stream.write_all(&body).await.expect("body");
                let mut reply = String::new();
                let _ = stream.read_to_string(&mut reply).await;
                reply
            })
        };
        tokio::time::sleep(Duration::from_millis(750)).await;
        let on_disk = regular_bytes(&fixture.dir);
        assert!(
            on_disk <= allowance as u64,
            "{on_disk} bytes on disk against a {allowance}-byte allowance"
        );
        assert!(!fixture.sink.committed("seg00000.ts"));
        assert!(
            fixture.ledger.charge_of(fixture.permit.key()) <= Some(allowance),
            "the charge never exceeds what the budget admitted"
        );
        assert!(
            fixture.ledger.starved(fixture.permit.key()),
            "a writer waiting on a refused grant marks the allocation starved, so it is held"
        );

        fixture.configured.store(64 << 20, Ordering::Relaxed);
        let reply = tokio::time::timeout(Duration::from_secs(10), sender)
            .await
            .expect("the upload completes once the budget grows")
            .expect("sender");
        assert!(reply.starts_with("HTTP/1.1 201"), "{reply}");
        assert_eq!(
            std::fs::read(fixture.dir.join("seg00000.ts")).expect("landed"),
            body
        );
        assert!(
            !fixture.ledger.starved(fixture.permit.key()),
            "and the wait ending releases the hold"
        );
        drop(fixture.permit);
    }

    /// FFmpeg names a segment in its playlist as soon as it has *sent* the
    /// segment, not when a receiver has finished writing it. File output
    /// never exposed a playlist that named a missing object; neither may
    /// this.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_a_playlist_waits_for_the_objects_it_names() {
        let fixture = fixture(64 << 20, 64 << 20);
        let base = fixture.sink.base_url(0);
        let mut segment = open_put(&base, "seg00000.ts", None).await;
        chunk(&mut segment, &[1_u8; 4096]).await;
        let playlist = {
            let base = base.clone();
            tokio::spawn(async move {
                put(
                    &base,
                    "index.m3u8",
                    b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nseg00000.ts\n",
                )
                .await
            })
        };
        // The playlist request itself is finished at once -- FFmpeg does
        // not wait for replies -- and held as the lane's pending version.
        let reply = playlist.await.expect("playlist");
        assert!(reply.starts_with("HTTP/1.1 202"), "{reply}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !fixture.dir.join("index.m3u8").exists(),
            "the playlist cannot land before the segment it names"
        );
        chunk(&mut segment, &[2_u8; 4096]).await;
        assert!(finish(segment).await.starts_with("HTTP/1.1 201"));
        assert!(
            fixture.dir.join("index.m3u8").exists(),
            "the commit that completed it promoted it"
        );

        // And a stale version never replaces a newer one.
        let newer = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXT-X-ENDLIST\n";
        assert!(put(&base, "index.m3u8", newer.as_bytes())
            .await
            .starts_with("HTTP/1.1 201"));
        let _ = put(&base, "index.m3u8", b"#EXTM3U\n").await;
        assert_eq!(
            std::fs::read_to_string(fixture.dir.join("index.m3u8")).expect("playlist"),
            newer
        );
        drop(fixture.permit);
    }

    /// A replaced producer attempt keeps uploading until it is reaped. Its
    /// late objects must never land over its successor's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_a_replaced_lane_cannot_overwrite_its_successor() {
        let fixture = fixture(64 << 20, 64 << 20);
        let old = fixture.sink.base_url(0);
        let new = fixture.sink.base_url(1);
        let mut late = open_put(&old, "seg00000.ts", None).await;
        chunk(&mut late, b"old").await;
        assert!(put(&new, "seg00000.ts", b"new")
            .await
            .starts_with("HTTP/1.1 201"));
        // Refused at its head or at its commit, depending on which request
        // the receiver reached first; a refusal at the head can reset the
        // connection before the reply is read.
        let reply = finish(late).await;
        assert!(
            reply.is_empty() || reply.starts_with("HTTP/1.1 409"),
            "{reply}"
        );
        assert!(put(&old, "seg00001.ts", b"old")
            .await
            .starts_with("HTTP/1.1 409"));
        assert_eq!(
            std::fs::read(fixture.dir.join("seg00000.ts")).expect("landed"),
            b"new"
        );
        assert!(!fixture.dir.join("seg00001.ts").exists());
        assert!(
            eventually(|| regular_bytes(&fixture.dir) == 3).await,
            "the refused uploads left no temporary behind"
        );
        drop(fixture.permit);
    }

    /// Every upload holds a writer registration, so retirement's writer
    /// barrier waits for it, and the fence wakes a writer that is waiting
    /// for a grant instead of leaving the barrier to time out.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_an_upload_is_a_scratch_writer_until_it_settles() {
        let fixture = fixture(MIB, MIB);
        let key = fixture.permit.key();
        let base = fixture.sink.base_url(0);
        let mut stream = open_put(&base, "seg00000.ts", None).await;
        chunk(&mut stream, &vec![3_u8; MIB as usize]).await;
        chunk(&mut stream, &[3_u8; 4096]).await;
        assert!(
            eventually(|| !fixture.ledger.writers_settled(key)).await,
            "the upload registered as a writer"
        );
        let barrier = fixture.ledger.begin_retirement(key).expect("entry");
        assert!(
            barrier
                .settle(
                    &fixture.ledger,
                    key,
                    tokio::time::Instant::now() + Duration::from_secs(5)
                )
                .await,
            "the fence woke the starved upload and it settled"
        );
        let reply = finish(stream).await;
        assert!(
            reply.is_empty() || reply.starts_with("HTTP/1.1 410"),
            "{reply}"
        );
        assert!(!fixture.dir.join("seg00000.ts").exists());
        assert!(put(&base, "seg00001.ts", b"x")
            .await
            .starts_with("HTTP/1.1 410"));
        drop(fixture.permit);
    }

    /// A short title's producer can finish before the endpoint has read one
    /// byte from it. The first upload then enters its lane after `drain` has
    /// recorded the exit, and must not turn that exit back into a running
    /// producer: nothing would record it again, so the finished output would
    /// never count as complete. One thread makes the order certain, because
    /// nothing here yields between the uploads and `drain`.
    #[tokio::test(flavor = "current_thread")]
    async fn scratch_put_a_first_upload_read_after_the_exit_leaves_the_producer_exited() {
        use std::io::Write as _;
        let fixture = fixture(64 << 20, 64 << 20);
        for lane in 0..2 {
            let base = fixture.sink.base_url(lane);
            let (host, path) = host_path(&base);
            let playlist: &[u8] = b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.000000,\nseg00000.ts\n#EXT-X-ENDLIST\n";
            for (name, body) in [("seg00000.ts", &[7_u8; 1000][..]), ("index.m3u8", playlist)] {
                let mut stream = std::net::TcpStream::connect(&host).expect("connect");
                write!(
                    stream,
                    "PUT {path}/{name} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .expect("request head");
                stream.write_all(body).expect("request body");
            }
            assert!(
                !fixture.sink.committed("seg00000.ts"),
                "nothing is read yet"
            );
            fixture.sink.drain().await;
            assert!(fixture.sink.committed("index.m3u8"));
            let inventory = fixture.sink.observed_complete_inventory();
            assert!(
                inventory.is_ok(),
                "lane {lane} uploaded everything and exited: {:?}",
                inventory.err()
            );
            // A retry is a running producer until its own exit, and then its
            // fast exit counts the same way.
            fixture.sink.retire_writing_lane().await;
            assert_eq!(
                fixture.sink.observed_complete_inventory().err(),
                Some("the producer has not exited")
            );
        }
        // So is an attempt that takes over from a drained lane directly.
        for lane in 2..4 {
            assert!(put(&fixture.sink.base_url(lane), "seg00000.ts", b"next")
                .await
                .starts_with("HTTP/1.1 201"));
            assert_eq!(
                fixture.sink.observed_complete_inventory().err(),
                Some("the producer has not exited")
            );
            fixture.sink.drain().await;
        }
        drop(fixture.permit);
    }

    /// After the producer is gone, `drain` is the moment its uploads are all
    /// in place: it adopts connections still queued on the socket.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_drain_covers_an_upload_still_queued_on_the_socket() {
        let fixture = fixture(64 << 20, 64 << 20);
        let base = fixture.sink.base_url(0);
        let mut stream = open_put(&base, "seg00007.ts", None).await;
        chunk(&mut stream, b"tail").await;
        stream.write_all(b"0\r\n\r\n").await.expect("last chunk");
        drop(stream);
        fixture.sink.drain().await;
        assert!(fixture.sink.committed("seg00007.ts"));
        assert_eq!(
            std::fs::read(fixture.dir.join("seg00007.ts")).expect("landed"),
            b"tail"
        );
        drop(fixture.permit);
    }

    #[tokio::test]
    async fn scratch_put_refuses_anything_that_is_not_an_hls_upload() {
        let fixture = fixture(64 << 20, 64 << 20);
        let base = fixture.sink.base_url(0);
        let (host, path) = host_path(&base);
        let wrong_token = format!("http://{host}/{}/0", "0".repeat(32));
        assert!(put(&wrong_token, "seg00000.ts", b"x")
            .await
            .starts_with("HTTP/1.1 403"));
        assert!(put(&base, "..", b"x").await.starts_with("HTTP/1.1 400"));
        assert!(put(&base, "notes.txt", b"x")
            .await
            .starts_with("HTTP/1.1 400"));
        assert!(put(&base, "seg.ts.tmp", b"x")
            .await
            .starts_with("HTTP/1.1 400"));
        let mut get = tokio::net::TcpStream::connect(&host)
            .await
            .expect("connect");
        get.write_all(format!("GET {path}/index.m3u8 HTTP/1.1\r\n\r\n").as_bytes())
            .await
            .expect("get");
        let mut reply = String::new();
        let _ = get.read_to_string(&mut reply).await;
        assert!(reply.starts_with("HTTP/1.1 405"), "{reply}");
        assert_eq!(regular_bytes(&fixture.dir), 0);
        drop(fixture.permit);
    }

    #[test]
    fn scratch_put_logs_never_carry_the_upload_token() {
        let token = "0123456789abcdef0123456789abcdef";
        let line = format!(
            "-hls_segment_filename http://127.0.0.1:41234/{token}/0/seg%05d.ts \
             http://127.0.0.1:41234/{token}/0/index.m3u8"
        );
        let redacted = redact(&line);
        assert!(!redacted.contains(token), "{redacted}");
        assert!(redacted.contains("http://127.0.0.1:41234/REDACTED/0/index.m3u8"));
        assert_eq!(redact("no urls here"), "no urls here");
    }

    #[test]
    fn scratch_put_playlist_references_include_the_init_map() {
        let text = "#EXTM3U\n#EXT-X-MAP:URI=\"init-e3.mp4\"\n#EXTINF:4.0,\nseg00003.m4s\n";
        assert_eq!(
            playlist_references(text),
            vec!["init-e3.mp4".to_owned(), "seg00003.m4s".to_owned()]
        );
        assert_eq!(playlist_rank(text), (1, false));
    }

    /// The copy path's own FFmpeg muxer -- the legacy writer, a takeover,
    /// and the retry a segmenter session keeps in reserve -- writes fMP4 with
    /// an init segment the playlist names in `EXT-X-MAP`. Through the
    /// receiver it produces the same objects as it does to files.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_fmp4_copy_output_is_byte_identical_to_file_output() {
        let fixture = fixture(64 << 20, 64 << 20);
        let files = fixture._root.path().join("file");
        std::fs::create_dir_all(&files).expect("file dir");
        let source = plurx_core::testfixtures::source("h264");
        let remux = move |base: String, put: bool| {
            let mut args: Vec<String> = vec![
                "-hide_banner".into(),
                "-loglevel".into(),
                "error".into(),
                "-nostdin".into(),
                "-i".into(),
                source.to_string_lossy().into_owned(),
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                "0:a:0".into(),
                "-c".into(),
                "copy".into(),
                "-f".into(),
                "hls".into(),
                "-hls_time".into(),
                "4".into(),
                "-hls_playlist_type".into(),
                "event".into(),
            ];
            if put {
                args.extend(["-method", "PUT"].map(str::to_owned));
            } else {
                args.extend(["-hls_flags", "temp_file"].map(str::to_owned));
            }
            args.extend(
                [
                    "-hls_segment_type",
                    "fmp4",
                    "-hls_fmp4_init_filename",
                    "init-e3.mp4",
                ]
                .map(str::to_owned),
            );
            args.push("-hls_segment_filename".into());
            args.push(format!("{base}/seg%05d.m4s"));
            args.push(format!("{base}/index.m3u8"));
            let status = std::process::Command::new(plurx_core::testfixtures::ffmpeg())
                .args(&args)
                .status()
                .expect("ffmpeg runs");
            assert!(status.success(), "ffmpeg failed: {args:?}");
        };
        let base = fixture.sink.base_url(3);
        let file_base = files.to_string_lossy().into_owned();
        let put_remux = remux.clone();
        tokio::task::spawn_blocking(move || put_remux(base, true))
            .await
            .expect("put remux");
        fixture.sink.drain().await;
        tokio::task::spawn_blocking(move || remux(file_base, false))
            .await
            .expect("file remux");
        let names = |dir: &std::path::Path| {
            let mut names = std::fs::read_dir(dir)
                .expect("list")
                .map(|entry| {
                    entry
                        .expect("entry")
                        .file_name()
                        .into_string()
                        .expect("utf8")
                })
                .collect::<Vec<_>>();
            names.sort();
            names
        };
        let expected = names(&files);
        assert_eq!(names(&fixture.dir), expected);
        assert!(
            expected.iter().any(|name| name == "init-e3.mp4"),
            "{expected:?}"
        );
        for name in &expected {
            assert_eq!(
                std::fs::read(fixture.dir.join(name)).expect("put object"),
                std::fs::read(files.join(name)).expect("file object"),
                "{name} differs between file and PUT output"
            );
        }
        drop(fixture.permit);
    }

    /// A retry clears the directory the reaped attempt wrote. Uploads that
    /// attempt had already handed the kernel must be refused from that
    /// moment, not from when the retry's own first upload arrives.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_a_retired_lane_is_refused_before_its_successor_writes() {
        let fixture = fixture(64 << 20, 64 << 20);
        let old = fixture.sink.base_url(0);
        assert!(put(&old, "seg00000.ts", b"first")
            .await
            .starts_with("HTTP/1.1 201"));
        let mut late = open_put(&old, "seg00001.ts", None).await;
        chunk(&mut late, b"late").await;
        assert!(
            eventually(|| !fixture.ledger.writers_settled(fixture.permit.key())).await,
            "the late upload is under way"
        );
        tokio::time::timeout(Duration::from_secs(10), async {
            // Retiring does not wait for the late upload's producer to send
            // another byte: the upload stops the moment its lane is retired.
            fixture.sink.retire_writing_lane().await;
            let reply = finish(late).await;
            assert!(
                reply.is_empty() || reply.starts_with("HTTP/1.1 409"),
                "{reply}"
            );
        })
        .await
        .expect("retiring waits only for the refusals");
        assert!(put(&old, "seg00002.ts", b"old")
            .await
            .starts_with("HTTP/1.1 409"));
        assert!(!fixture.dir.join("seg00001.ts").exists());
        assert!(!fixture.dir.join("seg00002.ts").exists());
        let new = fixture.sink.base_url(1);
        assert!(put(&new, "seg00000.ts", b"retry")
            .await
            .starts_with("HTTP/1.1 201"));
        assert_eq!(
            std::fs::read(fixture.dir.join("seg00000.ts")).expect("landed"),
            b"retry"
        );
        drop(fixture.permit);
    }

    /// An exited producer's last uploads are bytes it already handed the
    /// kernel. `drain` admits them without waiting on the budget, charged,
    /// so a finished title is never classified as a failure because its
    /// final playlist was waiting on a grant.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_drain_admits_an_exited_producers_tail() {
        let fixture = fixture(MIB, MIB);
        let base = fixture.sink.base_url(0);
        let body = vec![5_u8; (2 * MIB) as usize];
        let sender = {
            let body = body.clone();
            tokio::spawn(async move {
                let mut stream = open_put(&base, "seg00009.ts", Some(body.len())).await;
                let _ = stream.write_all(&body).await;
                let mut reply = String::new();
                let _ = stream.read_to_string(&mut reply).await;
                reply
            })
        };
        assert!(
            eventually(|| fixture.ledger.starved(fixture.permit.key())).await,
            "the upload is waiting on the budget"
        );
        tokio::time::timeout(Duration::from_secs(10), fixture.sink.drain())
            .await
            .expect("drain completes without the budget growing");
        assert!(fixture.sink.committed("seg00009.ts"));
        assert!(sender.await.expect("sender").starts_with("HTTP/1.1 201"));
        assert!(
            fixture.ledger.charge_of(fixture.permit.key()) >= Some(2 * MIB),
            "the tail is charged, not hidden"
        );
        drop(fixture.permit);
    }

    /// FFmpeg never reads the reply, so a write the lane needed failing
    /// would otherwise leave it producing objects no playlist can name.
    /// The failure is recorded for the publication clock to act on.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_a_failed_write_is_reported_for_the_lane() {
        use std::os::unix::fs::PermissionsExt as _;
        let fixture = fixture(64 << 20, 64 << 20);
        let base = fixture.sink.base_url(0);
        assert!(fixture.sink.failure().is_none());
        std::fs::set_permissions(&fixture.dir, std::fs::Permissions::from_mode(0o500))
            .expect("read-only session dir");
        let reply = put(&base, "seg00000.ts", b"x").await;
        std::fs::set_permissions(&fixture.dir, std::fs::Permissions::from_mode(0o700))
            .expect("restore");
        if reply.starts_with("HTTP/1.1 201") {
            // Running with privileges that ignore directory permissions;
            // nothing failed, so there is nothing to report.
            return;
        }
        assert!(reply.starts_with("HTTP/1.1 500"), "{reply}");
        assert!(
            fixture.sink.failure().is_some(),
            "the failure is recorded for the publication clock"
        );
        // A replaced lane's failure is nobody's: the retry starts clean.
        fixture.sink.retire_writing_lane().await;
        assert!(fixture.sink.failure().is_none());
        drop(fixture.permit);
    }

    /// Lanes only move forward. A replaced attempt's first upload can reach
    /// the receiver after its successor's -- the connections race -- and it
    /// must be refused rather than take the endpoint back.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_put_an_older_lane_never_takes_the_endpoint_back() {
        let first = fixture(64 << 20, 64 << 20);
        let old = first.sink.base_url(0);
        let new = first.sink.base_url(1);
        assert!(put(&new, "seg00000.ts", b"new")
            .await
            .starts_with("HTTP/1.1 201"));
        assert!(put(&old, "seg00000.ts", b"old")
            .await
            .starts_with("HTTP/1.1 409"));
        assert!(put(&new, "seg00001.ts", b"new")
            .await
            .starts_with("HTTP/1.1 201"));
        assert_eq!(
            std::fs::read(first.dir.join("seg00000.ts")).expect("landed"),
            b"new"
        );

        // And a lane retired before any of its uploads arrived is still
        // retired: its stragglers must not claim the cleared directory.
        let fresh = fixture(64 << 20, 64 << 20);
        fresh.sink.retire_writing_lane().await;
        let straggler = fresh.sink.base_url(0);
        assert!(put(&straggler, "seg00000.ts", b"late")
            .await
            .starts_with("HTTP/1.1 409"));
        assert!(!fresh.dir.join("seg00000.ts").exists());
        assert!(put(&fresh.sink.base_url(1), "seg00000.ts", b"retry")
            .await
            .starts_with("HTTP/1.1 201"));
        drop(first.permit);
        drop(fresh.permit);
    }
}
