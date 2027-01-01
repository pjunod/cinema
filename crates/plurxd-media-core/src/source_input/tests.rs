use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

#[tokio::test]
async fn source_socket_slots_follow_accepted_socket_lifetime() {
    let mut listener = BoundedSourceListener::bind(2).expect("Source listener");
    let address = listener.local_addr().expect("Source address");

    let _first = TcpStream::connect(address).await.expect("first peer");
    let (first, _) = listener.accept().await;
    let _second = TcpStream::connect(address).await.expect("second peer");
    let (second, _) = listener.accept().await;
    let queued = TcpStream::connect(address).await.expect("queued peer");

    assert_eq!(listener.sockets.available_permits(), 0);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), listener.accept())
            .await
            .is_err(),
        "idle sockets retain their connection slots"
    );

    drop(first);
    let (accepted, peer) =
        tokio::time::timeout(std::time::Duration::from_secs(2), listener.accept())
            .await
            .expect("one released socket admits one queued peer");
    assert_eq!(peer, queued.local_addr().expect("queued peer address"));
    assert_eq!(listener.sockets.available_permits(), 0);
    drop((second, accepted));
    assert_eq!(listener.sockets.available_permits(), 2);
}

#[tokio::test]
async fn source_socket_saturation_resumes_a_range_and_joins_on_close() {
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    async fn read_status(socket: &mut BufReader<TcpStream>) -> String {
        let mut status = String::new();
        socket
            .read_line(&mut status)
            .await
            .expect("response status");
        loop {
            let mut line = String::new();
            assert_ne!(socket.read_line(&mut line).await.expect("header"), 0);
            if line == "\r\n" {
                return status;
            }
        }
    }

    let (source, _file, _) = input(b"source socket fixture", SOURCE_HTTP_CHUNK, None).await;
    let url = reqwest::Url::parse(source.url()).expect("Source URL");
    let host = url.authority();
    let head = format!("HEAD {} HTTP/1.1\r\nHost: {host}\r\n\r\n", url.path());
    let range = format!(
        "GET {} HTTP/1.1\r\nHost: {host}\r\nRange: bytes=0-0\r\n\r\n",
        url.path()
    );
    let deadline = Duration::from_secs(5);
    let mut peers = Vec::new();
    tokio::time::timeout(deadline, async {
        for _ in 0..SOURCE_HTTP_CONNECTIONS {
            let socket = TcpStream::connect(host).await.expect("idle peer");
            let mut peer = BufReader::new(socket);
            peer.get_mut()
                .write_all(head.as_bytes())
                .await
                .expect("HEAD");
            assert!(read_status(&mut peer).await.starts_with("HTTP/1.1 200"));
            peers.push(peer);
        }
    })
    .await
    .expect("accept all budgeted connections");

    let mut queued = BufReader::new(TcpStream::connect(host).await.expect("queued peer"));
    queued
        .get_mut()
        .write_all(range.as_bytes())
        .await
        .expect("range");
    assert!(
        tokio::time::timeout(Duration::from_millis(50), queued.fill_buf())
            .await
            .is_err()
    );
    drop(peers.pop().expect("release one peer"));
    tokio::time::timeout(deadline, async {
        assert!(read_status(&mut queued).await.starts_with("HTTP/1.1 206"));
        assert_eq!(queued.read_u8().await.expect("one source byte"), b's');
    })
    .await
    .expect("range proceeds when one slot opens");

    peers[0]
        .get_mut()
        .write_all(b"GET /")
        .await
        .expect("partial header");
    let mut pending = BufReader::new(TcpStream::connect(host).await.expect("pending peer"));
    pending
        .get_mut()
        .write_all(range.as_bytes())
        .await
        .expect("pending range");
    assert!(
        tokio::time::timeout(Duration::from_millis(50), pending.fill_buf())
            .await
            .is_err()
    );
    tokio::time::timeout(deadline, source.close_and_wait())
        .await
        .expect("join listener with idle, partial and queued peers")
        .expect("release held Source");
    for mut peer in peers.into_iter().chain([queued, pending]) {
        let closed = tokio::time::timeout(deadline, peer.read_u8())
            .await
            .expect("retired broker no longer holds peer");
        assert!(closed.is_err());
    }
}

#[derive(Default)]
pub(super) struct UnlimitedBudget(AtomicU64);
#[async_trait::async_trait]
impl SourceBudget for UnlimitedBudget {
    async fn allowance(&self, max: usize) -> Result<usize, String> {
        self.0.fetch_add(max as u64, Ordering::SeqCst);
        Ok(max)
    }
}
pub(crate) struct ReadGate {
    reached: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    released: std::sync::Mutex<bool>,
    changed: std::sync::Condvar,
}
impl ReadGate {
    pub(super) fn park(&self) -> std::io::Result<()> {
        if let Some(reached) = self.reached.lock().expect("read gate").take() {
            let _ = reached.send(());
        }
        let released = self.released.lock().expect("read gate");
        let (released, _) = self
            .changed
            .wait_timeout_while(released, std::time::Duration::from_secs(10), |released| {
                !*released
            })
            .expect("read gate wait");
        if !*released {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "test source read gate",
            ));
        }
        Ok(())
    }
    pub(crate) fn release(&self) {
        *self.released.lock().expect("read gate") = true;
        self.changed.notify_all();
    }
}
struct ReleaseOnDrop(Arc<ReadGate>);
impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

pub(super) async fn input(
    bytes: &[u8],
    window: usize,
    read_gate: Option<Arc<ReadGate>>,
) -> (SourceInput, std::fs::File, Arc<UnlimitedBudget>) {
    input_with_observer(bytes, window, read_gate, None).await
}
async fn input_with_observer(
    bytes: &[u8],
    window: usize,
    read_gate: Option<Arc<ReadGate>>,
    observer: Option<SourceObserver>,
) -> (SourceInput, std::fs::File, Arc<UnlimitedBudget>) {
    use std::io::Write;
    let mut file = tempfile::tempfile().expect("source file");
    file.write_all(bytes).expect("source bytes");
    file.sync_all().expect("source sync");
    let source = SourceFence::clone_current_held(&file).expect("held source");
    let allocator = Arc::new(UnlimitedBudget(AtomicU64::new(0)));
    let state = Arc::new(InputState {
        source: std::sync::Mutex::new(Some(source)),
        custody: std::sync::Mutex::new(None),
        observer,
        purpose_budget: None,
        background_budget: Some(allocator.clone()),
        pause: plurx_core::process::bounded::source_pause_controller(),
        budget: tokio::sync::Mutex::new(ByteBudget::default()),
        close: tokio_util::sync::CancellationToken::new(),
        read_slot: Arc::new(tokio::sync::Semaphore::new(1)),
        len: bytes.len() as u64,
        mime: "application/octet-stream",
        window_bytes: std::sync::atomic::AtomicUsize::new(window),
        reader_windows: std::sync::atomic::AtomicBool::new(false),
        read_ceiling: AtomicU64::new(u64::MAX),
        seek_bootstrap: std::sync::OnceLock::new(),
        source_bytes: AtomicU64::new(0),
        cache_hits: AtomicU64::new(0),
        read_failed: Arc::default(),
        physical_read_failed: std::sync::atomic::AtomicBool::new(false),
        read_ceiling_exhausted: Arc::default(),
        cached_bytes: std::sync::atomic::AtomicUsize::new(0),
        read_gate,
    });
    (
        SourceInput::launch(state).expect("input bridge"),
        file,
        allocator,
    )
}

struct SwitchingPurposeBudget {
    required: std::sync::atomic::AtomicBool,
    claimed: AtomicU64,
}
impl SourceInputByteBudget for SwitchingPurposeBudget {
    fn allowance(
        &self,
        max: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<usize>> + Send + '_>>
    {
        let count = if self.required.load(Ordering::SeqCst) {
            max
        } else {
            max.min(SOURCE_WINDOW_CONTROL)
        };
        self.claimed.fetch_add(count as u64, Ordering::SeqCst);
        Box::pin(async move { Ok(count) })
    }
    fn revalidate_read(
        &self,
        size: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<usize>> + Send + '_>>
    {
        let count = if self.required.load(Ordering::SeqCst) {
            size
        } else {
            size.min(SOURCE_WINDOW_CONTROL)
        };
        Box::pin(async move { Ok(count) })
    }
}

#[tokio::test]
async fn current_held_input_uses_the_scoped_byte_allocator() {
    use std::io::Write;

    let mut file = tempfile::tempfile().expect("source file");
    let bytes = b"scoped source";
    let len = bytes.len() as u64;
    file.write_all(bytes).expect("source bytes");
    let budget = Arc::new(UnlimitedBudget::default());
    assert!(SourceInput::open_current_held(&file, "unscoped")
        .await
        .expect("open without an ambient budget")
        .is_none());

    let input = source_budget::scope(budget.clone(), async {
        SourceInput::open_current_held(&file, "scoped")
            .await
            .expect("open with an ambient budget")
            .expect("held input")
    })
    .await;
    #[cfg(unix)]
    assert!(input.has_background_budget(budget.clone()));
    assert_eq!(
        read_source(&input.state, 0, len)
            .await
            .expect("source read")
            .as_slice(),
        bytes
    );
    assert_eq!(budget.0.load(Ordering::SeqCst), len);
    input.close_and_wait().await.expect("close the held input");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn companion_read_window_tracks_selected_purpose_at_physical_read() {
    use std::io::Write;
    let bytes = vec![7; 8 * 1024 * 1024];
    let mut file = tempfile::tempfile().expect("source file");
    file.write_all(&bytes).expect("source bytes");
    let source = SourceFence::clone_current_held(&file).expect("held source");
    let budget = Arc::new(SwitchingPurposeBudget {
        required: std::sync::atomic::AtomicBool::new(false),
        claimed: AtomicU64::new(0),
    });
    let (reached, parked) = tokio::sync::oneshot::channel();
    let gate = Arc::new(ReadGate {
        reached: std::sync::Mutex::new(Some(reached)),
        released: std::sync::Mutex::new(false),
        changed: std::sync::Condvar::new(),
    });
    let state = Arc::new(InputState {
        source: std::sync::Mutex::new(Some(source)),
        custody: std::sync::Mutex::new(None),
        observer: None,
        purpose_budget: Some(budget.clone()),
        background_budget: None,
        pause: None,
        budget: tokio::sync::Mutex::new(ByteBudget::default()),
        close: tokio_util::sync::CancellationToken::new(),
        read_slot: Arc::new(tokio::sync::Semaphore::new(1)),
        len: bytes.len() as u64,
        mime: "application/octet-stream",
        window_bytes: std::sync::atomic::AtomicUsize::new(SOURCE_WINDOW_MAX),
        reader_windows: std::sync::atomic::AtomicBool::new(false),
        read_ceiling: AtomicU64::new(u64::MAX),
        seek_bootstrap: std::sync::OnceLock::new(),
        source_bytes: AtomicU64::new(0),
        cache_hits: AtomicU64::new(0),
        read_failed: Arc::default(),
        physical_read_failed: std::sync::atomic::AtomicBool::new(false),
        read_ceiling_exhausted: Arc::default(),
        cached_bytes: std::sync::atomic::AtomicUsize::new(0),
        read_gate: Some(Arc::clone(&gate)),
    });
    let first_state = Arc::clone(&state);
    let first = tokio::spawn(async move { read_source(&first_state, 0, 8 * 1024 * 1024).await });
    parked.await.expect("worker parked before physical read");
    budget.required.store(true, Ordering::SeqCst);
    gate.release();
    first.await.expect("read task").expect("optional read");
    assert_eq!(
        state.source_bytes.load(Ordering::SeqCst),
        SOURCE_WINDOW_CONTROL as u64
    );
    let selected = read_source(&state, 4 * 1024 * 1024, 4 * 1024 * 1024)
        .await
        .expect("selected read");
    assert_eq!(selected.len(), SOURCE_HTTP_CHUNK);
    assert_eq!(
        state.source_bytes.load(Ordering::SeqCst),
        (SOURCE_WINDOW_CONTROL + SOURCE_WINDOW_MAX) as u64
    );
    assert_eq!(
        budget.claimed.load(Ordering::SeqCst),
        (SOURCE_WINDOW_CONTROL + SOURCE_WINDOW_MAX) as u64
    );
}

#[test]
fn rewrites_only_proven_original_inputs_and_preserves_prepared_fd4() {
    let args = [
        "-i",
        "/media/movie.mkv",
        "-i",
        "/dev/fd/3",
        "-i",
        "/dev/fd/4",
        "-i",
        "/cache/prepared.mks",
        "-i",
        "/dev/fd/5",
        "/cache/output.mp4",
    ]
    .map(str::to_owned);
    let output = source_args(
        &args,
        std::path::Path::new("/media/movie.mkv"),
        &[3],
        Some("http://127.0.0.1:9/capability"),
    );
    assert_eq!(output[1], "http://127.0.0.1:9/capability");
    assert_eq!(output[3], output[1]);
    assert_eq!(output[5], "/dev/fd/4");
    assert_eq!(output[7], "/cache/prepared.mks");
    assert_eq!(output[9], "/dev/fd/5");
    assert_eq!(output[10], "/cache/output.mp4");
    let audio = source_args(
        &args,
        std::path::Path::new("/media/movie.mkv"),
        &[3, 4],
        Some("http://127.0.0.1:9/capability"),
    );
    assert_eq!(audio[5], audio[1]);
}

#[tokio::test]
async fn bounded_sequential_window_charges_once_and_seek_replaces_it() {
    let bytes = (0..8 * 1024 * 1024)
        .map(|index| (index % 251) as u8)
        .collect::<Vec<_>>();
    let (input, _file, allocator) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    let first = read_source(&input.state, 0, bytes.len() as u64)
        .await
        .expect("first read");
    assert_eq!(first, &bytes[..SOURCE_HTTP_CHUNK]);
    assert_eq!(input.observation().source_bytes, SOURCE_WINDOW_MAX as u64);
    let second = read_source(
        &input.state,
        SOURCE_HTTP_CHUNK as u64,
        (bytes.len() - SOURCE_HTTP_CHUNK) as u64,
    )
    .await
    .expect("cached read");
    assert_eq!(second, &bytes[SOURCE_HTTP_CHUNK..2 * SOURCE_HTTP_CHUNK]);
    assert_eq!(input.observation().source_bytes, SOURCE_WINDOW_MAX as u64);
    assert_eq!(input.observation().cache_hits, 1);
    let offset = 6 * 1024 * 1024;
    let seek = read_source(&input.state, offset as u64, (bytes.len() - offset) as u64)
        .await
        .expect("seek read");
    assert_eq!(seek, &bytes[offset..offset + SOURCE_HTTP_CHUNK]);
    assert_eq!(input.observation().cached_bytes, 2 * 1024 * 1024);
    assert_eq!(allocator.0.load(Ordering::SeqCst), 6 * 1024 * 1024);
    input.close_and_wait().await.expect("close source");
}

#[tokio::test]
async fn vod_inputs_sharing_an_avi_source_do_not_spend_the_burst_on_read_ahead() {
    let length = 4 * SOURCE_WINDOW_MAX;
    let bytes = (0..length)
        .map(|offset| (offset % 251) as u8)
        .collect::<Vec<_>>();
    let burst = 3 * SOURCE_WINDOW_MAX;
    let (observer, owner) = SourceObserver::transfer_fixture(burst as u64);
    let (input, _file, _budget) =
        input_with_observer(&bytes, SOURCE_WINDOW_MAX, None, Some(observer)).await;
    let projections = owner.accept_projections();
    let path = std::path::Path::new("/media/episode.avi");
    let single_input = ["-i", "/dev/fd/3", "-i", "/media/subtitles.mks"].map(str::to_owned);
    let single_args = input.vod_producer_args(&single_input, path, &[3, 4]);
    assert_eq!(single_args[1], input.url());
    assert_eq!(single_args[3], "/media/subtitles.mks");
    assert_eq!(input.observation().window_bytes, SOURCE_WINDOW_MAX);

    let video_and_audio = ["-i", "/dev/fd/3", "-i", "/dev/fd/4"].map(str::to_owned);
    let args = input.vod_producer_args(&video_and_audio, path, &[3, 4]);
    assert_eq!(args[1], input.url());
    assert_eq!(args[3], input.url());

    // Each AVI demuxer probes the header, seeks to the index, and then
    // returns to the first packets. Exercise the range starts seen in that
    // order, including the index probe's second offset.
    let index = length - 1_516_052;
    let offsets = [
        0,
        index,
        10_252,
        index + 8,
        10_252,
        0,
        index,
        10_252,
        index + 8,
        10_252,
    ];
    for offset in offsets {
        let chunk = read_source(&input.state, offset as u64, (length - offset) as u64)
            .await
            .expect("AVI startup range");
        assert_eq!(chunk, &bytes[offset..offset + SOURCE_HTTP_CHUNK]);
    }

    assert_eq!(
        input.observation().source_bytes,
        (offsets.len() * SOURCE_HTTP_CHUNK) as u64,
        "the independent opens share one budget without charging a speculative window per seek"
    );
    input.close_and_wait().await.expect("close source");
    projections.abort();
}

/// Serve one transport chunk to each reader in turn, as a processed window's
/// helper and encoder take them, and return the reads issued to storage.
async fn alternate_readers(
    input: &SourceInput,
    bytes: &[u8],
    starts: &[usize],
    chunks: usize,
) -> u64 {
    let hits = input.observation().cache_hits;
    for chunk in 0..chunks {
        for start in starts {
            let offset = start + chunk * SOURCE_HTTP_CHUNK;
            let served = read_source(&input.state, offset as u64, (bytes.len() - offset) as u64)
                .await
                .expect("alternating read");
            assert_eq!(served, &bytes[offset..offset + SOURCE_HTTP_CHUNK]);
            assert!(input.observation().cached_bytes <= SOURCE_WINDOW_MAX);
        }
    }
    (chunks * starts.len()) as u64 - (input.observation().cache_hits - hits)
}

/// The processed helper and its encoder read one film at different offsets.
/// Read a transport chunk at a time, each waits a storage round trip per
/// 256 KiB and misses the window's deadline once the film is uncached.
#[tokio::test]
async fn alternating_sequential_readers_each_keep_a_window() {
    let bytes = (0..12 * 1024 * 1024)
        .map(|index| (index / 4096 % 251) as u8)
        .collect::<Vec<_>>();
    let (input, _file, budget) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    let input = input.share_between_sequential_readers();
    // 256 KiB, 512 KiB, 1 MiB, then 2 MiB at a time.
    let chunks = 1 + 2 + 4 + 2 * SOURCE_READER_WINDOW / SOURCE_HTTP_CHUNK;

    let reads = alternate_readers(&input, &bytes, &[0, 6 * 1024 * 1024], chunks).await;

    assert_eq!(reads, 2 * 5, "each reader's reads grow to its full window");
    let served = (2 * chunks * SOURCE_HTTP_CHUNK) as u64;
    assert_eq!(input.observation().source_bytes, served);
    assert_eq!(
        budget.0.load(Ordering::SeqCst),
        served,
        "neither reader pays for bytes the other discarded"
    );
    input.close_and_wait().await.expect("close source");
}

/// Opening a container is a run of seeks. Each costs one transport chunk, and
/// a reader that keeps reading between them keeps its window.
#[tokio::test]
async fn a_seeking_reader_costs_one_chunk_and_leaves_the_other_window() {
    let bytes = vec![5; 12 * 1024 * 1024];
    let (input, _file, _) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    let input = input.share_between_sequential_readers();
    let chunk = SOURCE_HTTP_CHUNK;
    let read = async |offset: usize| {
        read_source(&input.state, offset as u64, (bytes.len() - offset) as u64)
            .await
            .expect("reader chunk")
    };
    // One reader seeks; the other continues between its seeks.
    let other = 8 * 1024 * 1024;
    for step in 0..4 {
        read(other + step * chunk).await;
    }
    let settled = input.observation();
    for (step, seek) in [0, 4 * 1024 * 1024, 2 * 1024 * 1024]
        .into_iter()
        .enumerate()
    {
        read(seek).await;
        read(other + (4 + step) * chunk).await;
    }
    let observed = input.observation();
    assert_eq!(
        observed.source_bytes - settled.source_bytes,
        3 * chunk as u64
    );
    assert_eq!(observed.cache_hits - settled.cache_hits, 3);
    input.close_and_wait().await.expect("close source");
}

/// The processed helper asks for consecutive finite ranges. A range's end is
/// not a seek: the next one continues the same window.
#[tokio::test]
async fn consecutive_ranges_keep_a_readers_window_growth() {
    const RANGE: usize = 1024 * 1024;
    let bytes = vec![9; 8 * RANGE];
    let (input, _file, _) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    let input = input.share_between_sequential_readers();
    let client = reqwest::Client::new();
    for range in 0..4 {
        let start = range * RANGE;
        let response = client
            .get(input.url())
            .header("range", format!("bytes={start}-{}", start + RANGE - 1))
            .send()
            .await
            .expect("helper range");
        assert_eq!(response.bytes().await.expect("range body").len(), RANGE);
    }
    let observed = input.observation();
    assert_eq!(observed.source_bytes, 4 * RANGE as u64);
    let frames = (4 * RANGE / SOURCE_HTTP_CHUNK) as u64;
    assert_eq!(
        frames - observed.cache_hits,
        3 + 3,
        "three reads while the window grows, then one per range"
    );
    input.close_and_wait().await.expect("close source");
}

/// More readers than windows still get the right bytes within the same
/// buffer, a transport chunk at a time.
#[tokio::test]
async fn a_third_reader_stays_within_the_input_buffer() {
    let bytes = (0..12 * 1024 * 1024)
        .map(|index| (index / 4096 % 251) as u8)
        .collect::<Vec<_>>();
    let (input, _file, budget) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    let input = input.share_between_sequential_readers();
    let starts = [0, 4 * 1024 * 1024, 8 * 1024 * 1024];
    let reads = alternate_readers(&input, &bytes, &starts, 8).await;
    assert_eq!(reads, 24);
    assert_eq!(
        budget.0.load(Ordering::SeqCst),
        (24 * SOURCE_HTTP_CHUNK) as u64
    );
    input.close_and_wait().await.expect("close source");
}

#[tokio::test]
async fn closing_source_cancels_a_cached_read_waiting_for_its_original_slot() {
    let bytes = vec![7; 2 * SOURCE_HTTP_CHUNK];
    let (input, _file, _) = input(&bytes, bytes.len(), None).await;
    let chunk = SOURCE_HTTP_CHUNK as u64;
    let first = read_source(&input.state, 0, 2 * chunk)
        .await
        .expect("fill read window");
    assert_eq!(first.len() as u64, chunk);
    let slot = Arc::clone(&input.state.read_slot)
        .acquire_owned()
        .await
        .expect("hold read slot");
    let mut pending = Box::pin(read_source(&input.state, chunk, chunk));
    assert!(futures_util::poll!(pending.as_mut()).is_pending());
    input.close.cancel();
    let error = tokio::time::timeout(std::time::Duration::from_secs(1), pending)
        .await
        .expect("cached read should cancel despite the held slot")
        .expect_err("closed Source must not expose cached bytes");
    assert_eq!(error.to_string(), "source input closed");
    assert_eq!(input.observation().cache_hits, 0);
    drop(slot);
    input.close_and_wait().await.expect("join original source");
}

#[tokio::test]
async fn qualification_control_caps_window_and_cache_refuses_source_change() {
    let bytes = vec![7; 2 * 1024 * 1024];
    let (input, file, _) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    #[cfg(unix)]
    assert!(input.source_object_version().is_some());
    let input = input
        .with_read_window(SOURCE_WINDOW_CONTROL)
        .expect("control window");
    let _ = read_source(&input.state, 0, bytes.len() as u64)
        .await
        .expect("first read");
    assert_eq!(
        input.observation().source_bytes,
        SOURCE_WINDOW_CONTROL as u64
    );
    assert_eq!(input.observation().window_bytes, SOURCE_WINDOW_CONTROL);
    file.set_len((bytes.len() + 1) as u64)
        .expect("source replacement mutation");
    #[cfg(unix)]
    assert!(input.source_object_version().is_none());
    assert!(read_source(
        &input.state,
        SOURCE_HTTP_CHUNK as u64,
        (bytes.len() - SOURCE_HTTP_CHUNK) as u64
    )
    .await
    .is_err());
    input.close_and_wait().await.expect("close source");
}

/// A read the bridge fails to serve is recorded, so a consumer that saw the
/// truncated body is not mistaken for one that judged the whole file.
#[tokio::test]
async fn a_failed_served_read_is_recorded_for_the_consumer() {
    let bytes = vec![3; 2 * 1024 * 1024];
    let (input, file, _) = input(&bytes, SOURCE_WINDOW_CONTROL, None).await;
    let reads = input.served_reads();
    let client = reqwest::Client::new();
    let whole = client
        .get(input.url())
        .header("range", "bytes=0-15")
        .send()
        .await
        .expect("first range");
    assert_eq!(whole.bytes().await.expect("first body").len(), 16);
    assert!(
        !input.source_read_failed(),
        "a served read is not a failure"
    );
    file.set_len((bytes.len() + 1) as u64)
        .expect("source replacement mutation");
    // Hyper may observe the failing first body chunk before it delivers the
    // response headers. Both phases must fail the same consumer operation.
    let changed = async {
        let response = client
            .get(input.url())
            .header("range", format!("bytes={}-", SOURCE_HTTP_CHUNK))
            .send()
            .await?;
        response.bytes().await
    }
    .await;
    assert!(changed.is_err(), "the changed source cannot be served");
    assert!(
        input.source_read_failed(),
        "the actual served read must record the source failure"
    );
    input.close_and_wait().await.expect("close source");
    assert!(reads.failed(), "the answer outlives the input");
}

#[tokio::test]
async fn source_response_slots_follow_retained_frames_across_bodies() {
    use futures_util::StreamExt;

    let (input, _file, _) = input(b"0123456789abcdef", SOURCE_WINDOW_CONTROL, None).await;
    let slots = Arc::new(tokio::sync::Semaphore::new(1));
    let http = SourceHttpState {
        source: Arc::clone(&input.state),
        response_frames: Arc::clone(&slots),
    };
    let mut first = input_body(http.clone(), 0, 4).into_data_stream();
    let frame = first
        .next()
        .await
        .expect("first frame")
        .expect("media bytes");
    assert_eq!(frame.as_ref(), b"0123");
    let retained = frame.clone();
    drop(frame);
    drop(first);
    assert_eq!(slots.available_permits(), 0);

    let mut second = input_body(http.clone(), 4, 4).into_data_stream();
    let next = second.next();
    tokio::pin!(next);
    assert!(futures_util::poll!(&mut next).is_pending());
    drop(retained);
    let frame = tokio::time::timeout(std::time::Duration::from_secs(5), &mut next)
        .await
        .expect("original frame release wakes the next source response")
        .expect("second frame")
        .expect("media bytes");
    assert_eq!(frame.as_ref(), b"4567");

    let mut third = input_body(http, 8, 4).into_data_stream();
    let next = third.next();
    tokio::pin!(next);
    assert!(futures_util::poll!(&mut next).is_pending());
    input.close.cancel();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), &mut next)
        .await
        .expect("source cancellation wakes the blocked response")
        .expect("body error")
        .expect_err("closed source cannot read another frame");
    assert!(error.to_string().contains("source input closed"));
    assert_eq!(slots.available_permits(), 0);
    drop(frame);
    assert_eq!(slots.available_permits(), 1);
    input.close_and_wait().await.expect("close original source");
}

#[tokio::test]
async fn loopback_capability_preserves_ranges_head_and_refuses_other_path() {
    let bytes = b"0123456789abcdef";
    let (input, _file, _) = input(bytes, SOURCE_WINDOW_CONTROL, None).await;
    let client = reqwest::Client::new();
    let response = client
        .get(input.url())
        .header("range", "bytes=-4")
        .send()
        .await
        .expect("suffix range");
    assert_eq!(response.status(), reqwest::StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()["content-range"], "bytes 12-15/16");
    assert_eq!(
        response.bytes().await.expect("range body").as_ref(),
        b"cdef"
    );
    let head = client.head(input.url()).send().await.expect("HEAD");
    assert_eq!(head.status(), reqwest::StatusCode::OK);
    assert_eq!(head.headers()["content-length"], "16");
    assert!(head.bytes().await.expect("HEAD body").is_empty());
    let invalid = client
        .get(input.url())
        .header("range", "bytes=99-")
        .send()
        .await
        .expect("invalid range");
    assert_eq!(invalid.status(), reqwest::StatusCode::RANGE_NOT_SATISFIABLE);
    let wrong = format!("{}/wrong", input.url());
    assert_eq!(
        client
            .get(wrong)
            .send()
            .await
            .expect("wrong capability")
            .status(),
        reqwest::StatusCode::NOT_FOUND
    );
    input.close_and_wait().await.expect("close source");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_waiter_cannot_release_read_slot_or_close_source_before_worker_settles() {
    let (reached, observed) = tokio::sync::oneshot::channel();
    let gate = Arc::new(ReadGate {
        reached: std::sync::Mutex::new(Some(reached)),
        released: std::sync::Mutex::new(false),
        changed: std::sync::Condvar::new(),
    });
    let _release = ReleaseOnDrop(Arc::clone(&gate));
    let (input, _file, _) = input(
        &vec![9; 1024 * 1024],
        SOURCE_WINDOW_MAX,
        Some(Arc::clone(&gate)),
    )
    .await;
    let state = Arc::clone(&input.state);
    let read = tokio::spawn(async move { read_source(&state, 0, 1024 * 1024).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), observed)
        .await
        .expect("read reached")
        .expect("read observer");
    read.abort();
    let _ = read.await;
    let state = Arc::clone(&input.state);
    let close = tokio::spawn(input.close_and_wait());
    tokio::task::yield_now().await;
    assert!(!close.is_finished());
    assert!(state.source.lock().expect("source state").is_some());
    assert_eq!(state.read_slot.available_permits(), 0);
    gate.release();
    tokio::time::timeout(std::time::Duration::from_secs(5), close)
        .await
        .expect("close joined")
        .expect("close owner")
        .expect("physical close");
    assert!(state.source.lock().expect("source state").is_none());
}

#[tokio::test]
async fn renderer_exact_range_does_not_read_ahead_or_share_the_audio_cap() {
    let bytes = vec![3; 2 * 1024 * 1024];
    let (input, _file, _) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    let input = input.without_prefetch();
    let client = reqwest::Client::new();
    for offset in [0, 1024 * 1024] {
        let response = client
            .get(input.url())
            .header("range", format!("bytes={offset}-{}", offset + 32767))
            .send()
            .await
            .expect("finite renderer range");
        assert_eq!(
            response.bytes().await.expect("finite range bytes").len(),
            32768
        );
    }
    assert_eq!(input.observation().source_bytes, 65536);
    input.close_and_wait().await.expect("finite source close");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strict_host_range_reader_is_positioned_bounded_and_revoked_on_close() {
    let bytes = (0..1024 * 1024)
        .map(|index| (index % 251) as u8)
        .collect::<Vec<_>>();
    let (input, _file, budget) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    let input = input.without_prefetch();
    let reader = input.range_reader();
    let worker = reader.clone();
    let actual = tokio::task::spawn_blocking(move || {
        let mut bytes = vec![0; 512 * 1024];
        let count = worker
            .read_at(
                &mut bytes,
                12345,
                &tokio_util::sync::CancellationToken::new(),
            )
            .expect("bounded range");
        bytes.truncate(count);
        bytes
    })
    .await
    .expect("range worker");
    assert_eq!(actual, &bytes[12345..12345 + 256 * 1024]);
    assert_eq!(input.observation().source_bytes, 256 * 1024);
    assert_eq!(budget.0.load(Ordering::SeqCst), 256 * 1024);
    input.close_and_wait().await.expect("source close");
    let error = tokio::task::spawn_blocking(move || {
        reader.read_at(&mut [0; 16], 0, &tokio_util::sync::CancellationToken::new())
    })
    .await
    .expect("revoked reader")
    .expect_err("closed capability");
    assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn processed_input_close_waits_for_actual_registered_child_reap() {
    let (input, _file, _budget) = input(b"owned original bytes", SOURCE_WINDOW_MAX, None).await;
    let state = Arc::clone(&input.state);
    let url = input.url().to_owned();
    let lease = crate::dv_segment::SourceInputLease::new(input.without_prefetch());
    let physical_owner = lease.physical_owner();
    let mut command = tokio::process::Command::new("/bin/sleep");
    command
        .arg("30")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let (child, job) = crate::process_control::spawn_job_owned(
        &mut command,
        crate::process_control::ChildWork::background(
            "processed original input ownership regression",
        ),
    )
    .expect("real owned child");
    let slot = Arc::new(crate::prodrun::ProducerSlot::new());
    let (registration, writers) = slot
        .attach_registered_job_owned(child, job, 0, Some(Box::new(physical_owner)))
        .await;
    writers.settled();
    let closing_lease = Arc::clone(&lease);
    let closing = tokio::spawn(async move { closing_lease.close_and_wait().await });
    tokio::task::yield_now().await;
    assert!(
        !closing.is_finished(),
        "returning an error cannot close a still-owned original input"
    );
    let response = reqwest::Client::new()
        .get(&url)
        .send()
        .await
        .expect("capability remains live until reap");
    assert_eq!(
        response.bytes().await.expect("owned source body").as_ref(),
        b"owned original bytes"
    );
    assert!(state.source.lock().expect("source state").is_some());
    assert!(slot
        .request_registered_retirement(&registration)
        .await
        .expect("exact child retirement"));
    registration.wait_confirmed_reap().await;
    tokio::time::timeout(std::time::Duration::from_secs(2), closing)
        .await
        .expect("physical input join")
        .expect("close owner")
        .expect("joined input close");
    assert!(state.source.lock().expect("source state").is_none());
}

#[tokio::test]
async fn census_input_ceiling_is_immutable_and_cannot_borrow_a_later_inputs_budget() {
    let bytes = vec![7u8; 1024 * 1024];
    let (census, _file, _budget) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    let ceiling = census
        .seal_read_ceiling(SOURCE_HTTP_CHUNK as u64)
        .expect("seal operation");
    assert!(
        census.seal_read_ceiling(u64::MAX).is_err(),
        "no reset/remove API"
    );
    let first = read_source(&census.state, 0, bytes.len() as u64)
        .await
        .expect("bounded source read");
    assert_eq!(first.len(), SOURCE_HTTP_CHUNK);
    assert_eq!(census.observation().source_bytes, SOURCE_HTTP_CHUNK as u64);
    assert!(!census.source_read_ceiling_exhausted());
    assert!(!ceiling.refused_read());
    assert!(
        read_source(&census.state, SOURCE_HTTP_CHUNK as u64, bytes.len() as u64)
            .await
            .is_err()
    );
    // The census tells a spent ceiling (the same reads spend it again) from
    // a read the moment stopped.
    assert!(census.source_read_ceiling_exhausted());
    assert!(ceiling.refused_read());
    assert!(!census.source_physical_read_failed());
    let (primary, _primary_file, _primary_budget) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    assert_ne!(primary.url(), census.url());
    assert_eq!(
        read_source(&primary.state, 0, bytes.len() as u64)
            .await
            .expect("independent operation")
            .len(),
        SOURCE_HTTP_CHUNK
    );
    assert!(
        read_source(&census.state, 0, bytes.len() as u64)
            .await
            .is_err(),
        "late census URL never sees primary allowance"
    );
    assert!(!primary.source_read_ceiling_exhausted());
    census.close_and_wait().await.expect("join census input");
    primary.close_and_wait().await.expect("join primary input");
}

/// Without this a loopback socket grows its send buffer to megabytes, which
/// small windows alone then fill (1 of 150 heads still failed).
#[tokio::test]
async fn bounded_read_ahead_bounds_the_send_buffer_of_later_connections() {
    fn send_buffer(socket: &TcpStream) -> usize {
        socket2::SockRef::from(socket)
            .send_buffer_size()
            .expect("send buffer size")
    }

    let mut listener = BoundedSourceListener::bind(2).expect("Source listener");
    let address = listener.local_addr().expect("Source address");
    let _first = TcpStream::connect(address).await.expect("first peer");
    let (unbounded, _) = listener.accept().await;
    listener.bounded_read_ahead.store(true, Ordering::SeqCst);
    let _second = TcpStream::connect(address).await.expect("second peer");
    let (bounded, _) = listener.accept().await;

    // Linux reports twice what was asked, for its own bookkeeping.
    assert!(send_buffer(&bounded.socket) <= 2 * SOURCE_BOUNDED_SEND_BUFFER);
    assert_ne!(send_buffer(&bounded.socket), send_buffer(&unbounded.socket));
}

/// Shared-library file 2606 (2026-12-22): ffmpeg reads the front of an MP4,
/// then seeks. What the socket had taken past that point was charged too, and
/// at random spent the head census's ceiling before the first packet.
#[tokio::test]
async fn bounded_read_ahead_charges_little_that_a_stalled_child_never_reads() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let bytes = vec![7u8; 24 * 1024 * 1024];
    let (census, _file, _budget) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    let ceiling = census
        .seal_read_ceiling(16 * 1024 * 1024)
        .expect("seal operation");
    census.bound_read_ahead();
    let url = reqwest::Url::parse(census.url()).expect("Source URL");
    // The child's own receive buffer is the kernel's to size, so hold it
    // still: this measures the server's half.
    let socket = TcpSocket::new_v4().expect("child socket");
    socket
        .set_recv_buffer_size(256 * 1024)
        .expect("child receive buffer");
    let address = url.authority().parse().expect("Source address");
    let mut child = socket.connect(address).await.expect("child connection");
    child
        .write_all(
            format!(
                "GET {} HTTP/1.1\r\nHost: {}\r\n\r\n",
                url.path(),
                url.authority()
            )
            .as_bytes(),
        )
        .await
        .expect("child request");
    let mut head = vec![0u8; 64 * 1024];
    child.read_exact(&mut head).await.expect("first bytes");

    let mut charged = 0;
    let mut quiet = 0;
    while quiet < 10 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let now = census.observation().source_bytes;
        quiet = if now == charged { quiet + 1 } else { 0 };
        charged = now;
    }
    assert!(charged >= SOURCE_HTTP_CHUNK as u64);
    assert!(
        charged <= 2 * 1024 * 1024,
        "{charged} bytes charged for a child that read 64 KiB"
    );
    assert!(!ceiling.refused_read());
    drop(child);
    census.close_and_wait().await.expect("join census input");
}

/// The other half, which no server setting reaches: a real child that stops
/// reading, as one on a busy host does before it seeks. Without its own
/// bound, Linux let its receive buffer take 2.4 to 6.4 MB per connection.
#[tokio::test]
async fn bounded_read_ahead_bounds_what_a_stalled_ffmpeg_has_received() {
    plurx_core::testfixtures::require_ffmpeg();
    let bytes = vec![7u8; 24 * 1024 * 1024];
    let (census, _file, _budget) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    census.bound_read_ahead();
    let mut args: Vec<String> = ["-v", "error", "-nostdin", "-f", "s16le", "-i"]
        .map(str::to_owned)
        .to_vec();
    args.push(census.url().to_owned());
    args.extend(["-c", "copy", "-f", "s16le", "pipe:1"].map(str::to_owned));
    bound_child_read_ahead(&mut args);
    // Nothing drains the child's output, so it stops reading at once and
    // stays stopped, whatever else the host is doing.
    let mut child = tokio::process::Command::new(plurx_core::testfixtures::ffmpeg())
        .args(&args)
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("stalled child");

    let mut charged = 0;
    let settled = async {
        let mut quiet = 0;
        while charged == 0 || quiet < 10 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            assert!(child.try_wait().expect("child status").is_none());
            let now = census.observation().source_bytes;
            quiet = if now == charged { quiet + 1 } else { 0 };
            charged = now;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(60), settled)
        .await
        .expect("the child connects and stops reading");
    assert!(
        charged <= 2 * 1024 * 1024,
        "{charged} bytes charged for a child that stopped reading"
    );
    child.kill().await.expect("stop child");
    census.close_and_wait().await.expect("join census input");
}

#[tokio::test]
async fn verified_seek_bootstrap_unlocks_only_its_fresh_primary_input() {
    let bytes = vec![9u8; 1024 * 1024];
    let (primary, _file, _budget) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    let token = primary
        .seal_seek_bootstrap_limit(SOURCE_HTTP_CHUNK as u64)
        .expect("source input fixture");
    assert!(!token.is_verified());
    assert!(primary.seal_seek_bootstrap_limit(u64::MAX).is_err());
    assert!(!token.refused_read());
    assert_eq!(
        read_source(&primary.state, 0, bytes.len() as u64)
            .await
            .expect("source input fixture")
            .len(),
        SOURCE_HTTP_CHUNK
    );
    assert!(
        read_source(&primary.state, SOURCE_HTTP_CHUNK as u64, bytes.len() as u64)
            .await
            .is_err()
    );
    assert!(token.refused_read());
    let (other, _other_file, _other_budget) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    let other_token = other
        .seal_seek_bootstrap_limit(SOURCE_HTTP_CHUNK as u64)
        .expect("source input fixture");
    token.verified_landing();
    assert!(token.is_verified());
    assert!(!token.refused_read());
    assert!(!other_token.refused_read());
    assert!(!other_token.is_verified());
    assert_eq!(
        read_source(&primary.state, SOURCE_HTTP_CHUNK as u64, bytes.len() as u64)
            .await
            .expect("source input fixture")
            .len(),
        SOURCE_HTTP_CHUNK
    );
    assert_eq!(
        read_source(&other.state, 0, bytes.len() as u64)
            .await
            .expect("source input fixture")
            .len(),
        SOURCE_HTTP_CHUNK
    );
    assert!(
        read_source(&other.state, SOURCE_HTTP_CHUNK as u64, bytes.len() as u64)
            .await
            .is_err()
    );
    let (census, _census_file, _census_budget) = input(&bytes, SOURCE_WINDOW_MAX, None).await;
    census
        .seal_read_ceiling(SOURCE_HTTP_CHUNK as u64)
        .expect("source input fixture");
    assert!(census
        .seal_seek_bootstrap_limit(SOURCE_HTTP_CHUNK as u64)
        .is_err());
    primary.close_and_wait().await.expect("reader closes");
    other.close_and_wait().await.expect("reader closes");
    census.close_and_wait().await.expect("reader closes");
}

#[tokio::test]
async fn broker_verification_is_revoked_on_join_cleanup_and_drop() {
    use plurx_core::process::source_lifetime::is_registered_broker;
    let (input, _source, _budget) = input(b"broker lifetime", 16, None).await;
    let url = input.url().to_owned();
    assert!(is_registered_broker(&url));
    input.close_and_wait().await.expect("joined input");
    assert!(
        !is_registered_broker(&url),
        "joined listener cannot verify a later launch"
    );

    let (input, _source, _budget) = self::input(b"pending cleanup", 16, None).await;
    let url = input.url().to_owned();
    assert!(is_registered_broker(&url));
    input.cleanup_pending();
    assert!(
        !is_registered_broker(&url),
        "pending cleanup revokes before cancellation"
    );

    let (input, _source, _budget) = self::input(b"dropped input", 16, None).await;
    let url = input.url().to_owned();
    assert!(is_registered_broker(&url));
    drop(input);
    assert!(
        !is_registered_broker(&url),
        "Drop cannot leave a verifying bearer behind"
    );
}

#[tokio::test]
async fn source_input_close_revokes_publication_before_joining_physical_source() {
    let owners = crate::source_generation::SourceRenditionOwners::default();
    let (observer, mut owner) = SourceObserver::policy_fixture();
    let (mut input, _file, _budget) =
        input_with_observer(b"source", SOURCE_HTTP_CHUNK, None, Some(observer)).await;
    input
        .publish_source_observer(&owners, 12)
        .await
        .expect("publish live input");
    let state = Arc::clone(&input.state);
    let read = Arc::clone(&state.read_slot)
        .acquire_owned()
        .await
        .expect("hold physical reader");
    let close = tokio::spawn(input.close_and_wait());
    owner.cleanup_pending().await;
    assert!(owners.source_observer(12).is_none());
    assert!(state.source.lock().expect("physical source").is_some());
    assert!(
        !close.is_finished(),
        "physical source still waits for reader join"
    );
    owners
        .declare_source_telemetry()
        .await
        .expect("retired observer stays pending");
    drop(read);
    close
        .await
        .expect("close task")
        .expect("joined source input");
    assert!(state.source.lock().expect("physical source").is_none());
}

#[tokio::test]
async fn source_input_drop_and_cleanup_revoke_their_publication() {
    let owners = crate::source_generation::SourceRenditionOwners::default();
    for cleanup in [false, true] {
        let (observer, _owner) = SourceObserver::policy_fixture();
        let (mut input, _file, _budget) =
            input_with_observer(b"source", SOURCE_HTTP_CHUNK, None, Some(observer)).await;
        input
            .publish_source_observer(&owners, 13)
            .await
            .expect("publish live input");
        assert!(owners.source_observer(13).is_some());
        if cleanup {
            input.cleanup_pending();
        } else {
            drop(input);
        }
        assert!(owners.source_observer(13).is_none());
    }
}

/// A VOD start must build a buffer: a transfer input reads its startup burst
/// in full source windows before the five-second epoch grant paces it. With
/// a 1 KiB epoch, a paced read can issue at most 1 KiB (or the control window
/// before its first grant), so two full 4 MiB windows prove the burst served
/// A seek-bootstrapped Copy range start proves its landing inside a small
/// bounded allowance. The startup burst must not spend that allowance on a
/// full window the seek then discards; it starts once the landing is verified.
#[tokio::test]
async fn transfer_startup_burst_waits_for_a_verified_seek_landing() {
    let window = SOURCE_WINDOW_MAX;
    let bytes = (0..3 * window)
        .map(|index| (index % 251) as u8)
        .collect::<Vec<_>>();
    let (observer, owner) = SourceObserver::transfer_fixture(2 * window as u64);
    let (input, _file, _budget) = input_with_observer(&bytes, window, None, Some(observer)).await;
    let bootstrap = input
        .seal_seek_bootstrap_limit(2 * window as u64)
        .expect("fresh primary operation");
    let projections = owner.accept_projections();
    read_source(&input.state, 0, bytes.len() as u64)
        .await
        .expect("landing read");
    assert_eq!(
        input.observation().source_bytes,
        SOURCE_WINDOW_CONTROL as u64,
        "an unverified landing reads a control window, not a burst window"
    );
    bootstrap.verified_landing();
    read_source(&input.state, window as u64, (bytes.len() - window) as u64)
        .await
        .expect("burst read after the verified landing");
    assert_eq!(
        input.observation().source_bytes,
        SOURCE_WINDOW_CONTROL as u64 + window as u64,
        "the burst issues a full window once the landing is verified"
    );
    input.close_and_wait().await.expect("close source");
    projections.abort();
}

/// them and the capped third read proves pacing resumed after it.
#[tokio::test]
async fn transfer_startup_burst_reads_full_windows_before_epoch_pacing() {
    let window = SOURCE_WINDOW_MAX;
    let bytes = (0..3 * window)
        .map(|index| (index % 251) as u8)
        .collect::<Vec<_>>();
    let (observer, owner) = SourceObserver::transfer_fixture(2 * window as u64);
    let (input, _file, _budget) = input_with_observer(&bytes, window, None, Some(observer)).await;
    let projections = owner.accept_projections();
    let first = read_source(&input.state, 0, bytes.len() as u64).await;
    assert_eq!(
        first.expect("first burst read"),
        &bytes[..SOURCE_HTTP_CHUNK]
    );
    assert_eq!(input.observation().source_bytes, window as u64);
    let second = read_source(&input.state, window as u64, (bytes.len() - window) as u64)
        .await
        .expect("second burst read");
    assert_eq!(second, &bytes[window..window + SOURCE_HTTP_CHUNK]);
    assert_eq!(
        input.observation().source_bytes,
        2 * window as u64,
        "the burst issues a full window although the epoch grant is 1 KiB"
    );
    let third = read_source(
        &input.state,
        2 * window as u64,
        (bytes.len() - 2 * window) as u64,
    )
    .await
    .expect("paced read");
    assert_eq!(third, &bytes[2 * window..2 * window + 1024]);
    assert_eq!(
        input.observation().source_bytes,
        2 * window as u64 + 1024,
        "after the burst the epoch grant caps the issued window"
    );
    input.close_and_wait().await.expect("close source");
    projections.abort();
}

/// Background work shares a source only while its foreground reader publishes
/// a current grant, so a burst that outlives its epoch must renew it.
#[tokio::test]
async fn a_startup_burst_renews_the_grant_it_outlives() {
    let window = SOURCE_WINDOW_CONTROL;
    let bytes = vec![7; 3 * window];
    let (observer, owner) = SourceObserver::transfer_fixture(bytes.len() as u64);
    let (input, _file, _budget) = input_with_observer(&bytes, window, None, Some(observer)).await;
    let projections = owner.accept_projections();
    read_source(&input.state, 0, bytes.len() as u64)
        .await
        .expect("first burst read");
    let expired = {
        let mut budget = input.state.budget.lock().await;
        let grant = budget.grant.as_mut().expect("published grant");
        grant.epoch_id -= 2;
        grant.expires_at_ms -= 2 * crate::source_custody::SERVICE_EPOCH_MS;
        grant.epoch_id
    };
    read_source(&input.state, window as u64, 2 * window as u64)
        .await
        .expect("burst read in a later epoch");
    let budget = input.state.budget.lock().await;
    let renewed = budget.grant.as_ref().expect("renewed grant");
    assert!(
        renewed.epoch_id > expired,
        "the burst left an expired grant"
    );
    assert_eq!(budget.used, 0, "the burst was charged to the epoch grant");
    drop(budget);
    input.close_and_wait().await.expect("close source");
    projections.abort();
}

/// Bytes of index in an hour of 24 fps MP4. A probe reads it once, and a
/// producer with a video and an audio demuxer reads it twice.
const HOUR_OF_MP4_INDEX: u64 = 5 * 1024 * 1024 / 2;

/// A real, registered transfer request for an hour-long title whose bitrate
/// earns only the smallest epoch grant.
async fn low_bitrate_transfer_request() -> (
    tempfile::NamedTempFile,
    crate::source_custody::SourceRequest,
) {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    use plurx_core::store::{SqliteStore, Store};
    let mut media = tempfile::NamedTempFile::new().expect("title");
    std::io::Write::write_all(
        &mut media,
        &vec![7; HOUR_OF_MP4_INDEX as usize + 1024 * 1024],
    )
    .expect("title bytes");
    let size = media.as_file().metadata().expect("title facts").len() as i64;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Quiet hour".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let probe = ProbeResult {
        duration_ms: Some(3_600_000),
        ..ProbeResult::default()
    };
    let path = media.path().to_str().expect("title path");
    let id = store
        .upsert_file(item, path, size, 1, &probe)
        .await
        .expect("file");
    let file = store.get_file(id).await.expect("read").expect("file");
    let request = crate::source_custody::SourceIdentity {
        node_id: "container-open".into(),
        boot_id: uuid::Uuid::new_v4(),
    }
    .request(
        store,
        &file,
        "container-open",
        uuid::Uuid::new_v4(),
        plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Transfer,
    );
    (media, request)
}

/// Any byte charged to the epoch grant is a byte that can wait out the rest
/// of a five-second epoch, so opening a title must charge it none. Sized from
/// the bitrate alone, the grant ran out inside this index and a session
/// create slept up to five seconds per open.
#[tokio::test]
async fn opening_a_low_bitrate_title_never_waits_for_the_next_epoch() {
    let (media, request) = low_bitrate_transfer_request().await;
    let source = SourceFence::clone_current_held(media.as_file()).expect("held title");
    let input = SourceInput::open_foreground_held(request, source, "container-open")
        .await
        .expect("registered input")
        .without_prefetch();
    for _demuxer in 0..2 {
        let mut offset = 0;
        while offset < HOUR_OF_MP4_INDEX {
            offset += read_source(&input.state, offset, HOUR_OF_MP4_INDEX - offset)
                .await
                .expect("index read")
                .len() as u64;
        }
    }
    let budget = input.state.budget.lock().await;
    assert_eq!(budget.operation_used, 2 * HOUR_OF_MP4_INDEX);
    assert_eq!(budget.used, 0, "the index was charged to the epoch grant");
    drop(budget);
    input.close_and_wait().await.expect("close source");
}

/// The Linux probe reserves its own reads instead of using the bridge.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_strict_child_opens_a_low_bitrate_title_within_its_burst() {
    let (media, request) = low_bitrate_transfer_request().await;
    let reads = request
        .register_child_reads(media.as_file(), "container-open")
        .await
        .expect("registered child");
    let cancel = tokio_util::sync::CancellationToken::new();
    for _ in 0..HOUR_OF_MP4_INDEX / 65_536 {
        reads
            .reserve_bytes(65_536, &cancel)
            .await
            .expect("index read");
    }
    assert_eq!(
        reads.epoch_bytes_used().await,
        0,
        "the index was charged to the epoch grant"
    );
}
