//! The live object render beside a muxed copy producer.
//!
//! A delivery that is the object render (`AudioDelivery::is_object_render`)
//! asks the producer for raw 7.1.4 PCM on
//! [`plurx_core::transcode::OBJECT_RENDER_INPUT_FD`]. This stage makes that
//! PCM: a second FFmpeg demuxes the selected TrueHD track as raw access
//! units, [`plurx_object_render::Renderer`] renders its objects, and a
//! dedicated thread writes the result into the producer's input pipe.
//! Nothing is stored; the render costs about a fortieth of one core.
//!
//! Timing. The producer seeks its input to `T` with `-ss T`, so FFmpeg maps
//! source instant `T` to output time zero for every input, and the raw PCM
//! input starts at zero: the PCM's first frame must be source instant `T`.
//! The demuxer seeks to `S = T - preroll` and drops, with an output `-ss 0`,
//! every copied access unit before `S`. A copy starts on a major sync, so its
//! first unit lands up to a major-sync interval (tens of milliseconds) after
//! `S`; a second `framecrc` output of the same packets reports that first
//! unit's time on stderr, and the unit clock starts there. Later units
//! follow at their fixed 40 samples. The renderer decodes from the first
//! major sync, lets object metadata settle over the preroll, and emits from
//! `T` (shifted by the file's A/V offset, which the producer does not apply
//! to this input).
//!
//! Failure. The upstream decoder is experimental, so any refusal or error,
//! a demuxer that exits unsuccessfully, and a demux that carries no access
//! unit end the producer's process group rather than letting it finish a
//! film with no audio: the session's ordinary producer failure path then
//! takes over. A panic in the renderer is caught on its thread and treated
//! the same. Dropping the stage (a seek, an ended session) is a normal stop.
#![cfg_attr(not(unix), allow(dead_code))]

use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

/// Seconds of TrueHD decoded before the session start so a major sync and
/// the first object metadata arrive before the first output frame.
const PREROLL_SECONDS: f64 = 2.0;
/// TrueHD at 48 kHz carries 40 samples per access unit.
const SAMPLES_PER_UNIT: i64 = 40;
/// The access-unit read buffer: TrueHD units are at most a few kilobytes.
const READ_CHUNK: usize = 64 * 1024;
/// How long the render waits, after the demux ends, for the demuxer's exit.
const EXIT_WAIT: Duration = Duration::from_secs(5);

/// Where the demuxing FFmpeg reads the source: the same way the producer
/// does, so the stage never widens the source's access.
pub(crate) enum RenderSource<'a> {
    /// An ordinary local path.
    Path(&'a Path),
    /// The held source input's loopback URL.
    Url(&'a str),
    /// The attested source description, installed as fd 3.
    #[cfg(unix)]
    Descriptor(&'a std::fs::File),
}

/// A running object render. Dropping it stops the demuxer; the writer
/// thread then sees end of input and closes the producer's PCM pipe.
pub(crate) struct ObjectRenderStage {
    demuxer: Arc<Mutex<tokio::process::Child>>,
    _demuxer_job: crate::process_control::ChildJob,
    producer: Arc<RenderProducer>,
    stopping: Arc<AtomicBool>,
}

impl ObjectRenderStage {
    /// The producer a render failure ends, to bind once it is spawned.
    pub(crate) fn producer(&self) -> Arc<RenderProducer> {
        Arc::clone(&self.producer)
    }
}

impl Drop for ObjectRenderStage {
    fn drop(&mut self) {
        // Mark the stop first, so the render thread reads the demuxer's
        // end as a stop and not as a failure.
        self.stopping.store(true, Ordering::SeqCst);
        if let Ok(mut demuxer) = self.demuxer.lock() {
            let _ = demuxer.start_kill();
        }
    }
}

/// The producer a render failure ends. A failure before the producer is
/// bound is remembered, and binding then ends it at once.
#[derive(Default)]
pub(crate) struct RenderProducer {
    pid: AtomicU32,
    failed: AtomicBool,
}

impl RenderProducer {
    /// Name the spawned producer's process group.
    pub(crate) fn bind(&self, pid: u32) {
        self.pid.store(pid, Ordering::SeqCst);
        if self.failed.load(Ordering::SeqCst) {
            end_producer(pid);
        }
    }

    fn fail(&self) {
        self.failed.store(true, Ordering::SeqCst);
        end_producer(self.pid.load(Ordering::SeqCst));
    }
}

/// The demuxer's argv: the selected track's access units from `seek`
/// onward, raw, on stdout.
fn demux_args(input: &str, audio_index: i64, seek: f64) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-nostdin".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    if seek > 0.0 {
        args.extend(["-ss".into(), format!("{seek:.3}")]);
    }
    args.extend([
        "-threads".into(),
        "1".into(),
        "-i".into(),
        input.to_owned(),
        "-map".into(),
        format!("0:a:{audio_index}"),
        "-c:a".into(),
        "copy".into(),
    ]);
    if seek > 0.0 {
        // Drop the copied units the input seek landed before `seek`.
        args.extend(["-ss".into(), "0".into()]);
    }
    args.extend(["-f".into(), "truehd".into(), "pipe:1".into()]);
    // The same first packet again, as a framecrc line on stderr: its time is
    // where the raw units start.
    args.extend([
        "-map".into(),
        format!("0:a:{audio_index}"),
        "-c:a".into(),
        "copy".into(),
    ]);
    if seek > 0.0 {
        args.extend(["-ss".into(), "0".into()]);
    }
    args.extend(
        [
            "-frames:a",
            "1",
            "-flush_packets",
            "1",
            "-f",
            "framecrc",
            "pipe:2",
        ]
        .map(String::from),
    );
    args
}

/// The session start and the demuxer's seek: (seek, origin sample on the
/// demuxer's timeline, where its first unit is sample zero).
fn timeline(start_seconds: f64, audio_offset_ms: i64) -> (f64, i64) {
    let offset = audio_offset_ms as f64 / 1000.0;
    let preroll = PREROLL_SECONDS + offset.abs();
    // The demuxer is told whole milliseconds; count from exactly there.
    let seek = ((start_seconds - preroll) * 1000.0).floor().max(0.0) / 1000.0;
    let rate = f64::from(plurx_object_render::SAMPLE_RATE);
    // Positive offset = audio later: output instant T plays source T - offset.
    let origin = ((start_seconds - seek - offset) * rate).round() as i64;
    (seek, origin)
}

/// Start the render for the producer about to spawn. Returns the pipe's
/// read end, for the caller to install as the producer's
/// [`plurx_core::transcode::OBJECT_RENDER_INPUT_FD`] and drop after the
/// spawn, and the stage the producer's resources must keep alive.
#[cfg(not(unix))]
pub(crate) fn start(
    _source: RenderSource<'_>,
    _audio_index: i64,
    _start_seconds: f64,
    _audio_offset_ms: i64,
    _runtime_cache: &Path,
) -> Result<(std::io::PipeReader, ObjectRenderStage), String> {
    // `carries_object_render` never plans the render off Unix.
    Err("the object render needs a Unix host".into())
}

/// Start the render (Unix: the PCM reaches the producer as an inherited fd).
#[cfg(unix)]
pub(crate) fn start(
    source: RenderSource<'_>,
    audio_index: i64,
    start_seconds: f64,
    audio_offset_ms: i64,
    runtime_cache: &Path,
) -> Result<(std::io::PipeReader, ObjectRenderStage), String> {
    let (seek, origin) = timeline(start_seconds, audio_offset_ms);
    #[cfg(target_os = "macos")]
    let reopened;
    let (input, descriptors) = match source {
        RenderSource::Path(path) => (
            path.to_string_lossy().into_owned(),
            crate::producer_spawn::Descriptors::default(),
        ),
        RenderSource::Url(url) => (
            url.to_owned(),
            crate::producer_spawn::Descriptors::default(),
        ),
        #[cfg(unix)]
        RenderSource::Descriptor(file) => {
            #[cfg(target_os = "macos")]
            let file = {
                reopened = independent_open(file)?;
                &reopened
            };
            (
                "/dev/fd/3".to_owned(),
                crate::producer_spawn::Descriptors::from_files(Some(file), None, None, false),
            )
        }
    };
    let (reader, writer) =
        std::io::pipe().map_err(|error| format!("object render pipe: {error}"))?;
    let crate::producer_spawn::Spawned {
        child,
        child_job,
        stdout,
        stderr,
    } = crate::producer_spawn::spawn(
        Path::new(&crate::ffmpeg::ffmpeg_bin()),
        &demux_args(&input, audio_index, seek),
        crate::producer_spawn::SpawnOptions {
            runtime_cache,
            progress: crate::producer_spawn::Progress::None,
            descriptors,
            env: &[],
            work: crate::process_control::ChildWork::realtime("Object render demux"),
        },
    )
    .map_err(|error| format!("spawning the object render demuxer: {error}"))?;
    let units = owned_file(stdout.into_owned_fd(), "stdout")?;
    let diagnostics = owned_file(stderr.into_owned_fd(), "stderr")?;
    let (first_tx, first_rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("object-render-log".into())
        .spawn(move || drain_diagnostics(diagnostics, first_tx))
        .map_err(|error| format!("starting the object render log thread: {error}"))?;
    let demuxer = Arc::new(Mutex::new(child));
    let producer = Arc::new(RenderProducer::default());
    let stopping = Arc::new(AtomicBool::new(false));
    let thread = RenderThread {
        demuxer: Arc::clone(&demuxer),
        producer: Arc::clone(&producer),
        stopping: Arc::clone(&stopping),
    };
    std::thread::Builder::new()
        .name("object-render".into())
        .spawn(move || thread.run(units, writer, origin, first_rx))
        .map_err(|error| format!("starting the object render thread: {error}"))?;
    Ok((
        reader,
        ObjectRenderStage {
            demuxer,
            _demuxer_job: child_job,
            producer,
            stopping,
        },
    ))
}

/// The render thread's share of the stage.
struct RenderThread {
    demuxer: Arc<Mutex<tokio::process::Child>>,
    producer: Arc<RenderProducer>,
    stopping: Arc<AtomicBool>,
}

impl RenderThread {
    fn run(
        self,
        units: std::fs::File,
        pcm: std::io::PipeWriter,
        origin: i64,
        first: mpsc::Receiver<i64>,
    ) {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // No first packet: the demuxer ended (or failed) before any unit.
            let first_unit = first.recv().unwrap_or(0);
            render(units, pcm, origin, first_unit)?;
            self.demuxer_succeeded()
        }))
        .unwrap_or_else(|_| Err("the object renderer panicked".to_owned()));
        if let Err(cause) = outcome {
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            tracing::warn!(%cause, "object render failed; ending its producer");
            self.producer.fail();
        }
    }

    /// After the demux ends: the demuxer must have exited successfully, or
    /// the end was a failure (a read error, a refused source, a kill).
    fn demuxer_succeeded(&self) -> Result<(), String> {
        let deadline = std::time::Instant::now() + EXIT_WAIT;
        loop {
            if self.stopping.load(Ordering::SeqCst) {
                return Ok(());
            }
            let status = self
                .demuxer
                .lock()
                .map_err(|_| "the object render demuxer lock is poisoned".to_owned())?
                .try_wait()
                .map_err(|error| format!("waiting for the object render demuxer: {error}"))?;
            match status {
                Some(status) if status.success() => return Ok(()),
                Some(status) => return Err(format!("the TrueHD demuxer exited with {status}")),
                None if std::time::Instant::now() >= deadline => {
                    return Err("the TrueHD demuxer did not exit after its output ended".into())
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

/// A second open of the attested source with its own file offset. macOS
/// opens `/dev/fd/N` as a duplicate, so the demuxer and the producer would
/// otherwise move one shared offset under each other. The path is checked
/// to name the attested file (same device and inode).
#[cfg(target_os = "macos")]
fn independent_open(file: &std::fs::File) -> Result<std::fs::File, String> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::MetadataExt as _;
    let mut path = vec![0_u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH writes at most PATH_MAX bytes, NUL-terminated, into
    // the buffer, which is PATH_MAX long and outlives the call.
    let got = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) };
    if got == -1 {
        return Err(format!(
            "naming the attested source: {}",
            io::Error::last_os_error()
        ));
    }
    let len = path
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(path.len());
    let path = Path::new(std::ffi::OsStr::from_bytes(&path[..len]));
    let reopened = std::fs::File::open(path)
        .map_err(|error| format!("reopening the attested source: {error}"))?;
    let (held, opened) = (
        file.metadata().map_err(|error| error.to_string())?,
        reopened.metadata().map_err(|error| error.to_string())?,
    );
    if (held.dev(), held.ino()) != (opened.dev(), opened.ino()) {
        return Err("the attested source's path names another file".into());
    }
    Ok(reopened)
}

#[cfg(unix)]
fn owned_file(fd: io::Result<std::os::fd::OwnedFd>, which: &str) -> Result<std::fs::File, String> {
    fd.map(std::fs::File::from)
        .map_err(|error| format!("object render demuxer {which}: {error}"))
}

/// Drain the demuxer's diagnostics until it exits, logging the first few
/// and sending the first unit's time (48 kHz samples after the demuxer's
/// zero) from the framecrc line. Matroska's millisecond clock makes FFmpeg
/// warn about repeated TrueHD timestamps, so the pipe must be read to the
/// end or the demuxer would block on a full stderr.
fn drain_diagnostics(stderr: impl Read, first: mpsc::SyncSender<i64>) {
    use std::io::BufRead as _;
    let mut time_base = None;
    let mut first = Some(first);
    let mut logged = 0;
    for line in io::BufReader::new(stderr).lines().map_while(Result::ok) {
        let line = after_log_prefix(&line);
        if let Some(base) = framecrc_time_base(line) {
            time_base = Some(base);
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let (Some(base), Some(pts)) = (time_base, framecrc_pts(line)) {
            if let Some(first) = first.take() {
                let _ = first.send(samples(pts, base));
            }
            continue;
        }
        if logged < 8 {
            logged += 1;
            let line: String = line.chars().take(512).collect();
            tracing::debug!(diagnostic = %line, "object render demuxer");
        }
    }
}

/// The line without FFmpeg's `[muxer @ 0x…] ` log prefixes. FFmpeg writes a
/// message's prefix and its text separately, so a framecrc line from another
/// thread can land right behind a prefix.
fn after_log_prefix(mut line: &str) -> &str {
    while let Some((_, rest)) = line
        .strip_prefix('[')
        .and_then(|prefixed| prefixed.split_once("] "))
    {
        line = rest;
    }
    line
}

/// `#tb 0: 1/1000` → (1, 1000).
fn framecrc_time_base(line: &str) -> Option<(i64, i64)> {
    let (num, den) = line.strip_prefix("#tb 0:")?.trim().split_once('/')?;
    let (num, den) = (num.trim().parse().ok()?, den.trim().parse().ok()?);
    (num > 0 && den > 0).then_some((num, den))
}

/// The pts of a framecrc packet line, `0, dts, pts, duration, size, crc`.
fn framecrc_pts(line: &str) -> Option<i64> {
    let mut fields = line.split(',').map(str::trim);
    (fields.next()? == "0").then_some(())?;
    fields.nth(1)?.parse().ok()
}

/// A time in `(num, den)` units as 48 kHz samples, rounded.
fn samples(pts: i64, (num, den): (i64, i64)) -> i64 {
    let rate = i128::from(plurx_object_render::SAMPLE_RATE);
    let scaled = i128::from(pts) * i128::from(num) * rate;
    let den = i128::from(den);
    i64::try_from((scaled + scaled.signum() * den / 2) / den).unwrap_or(0)
}

/// Read access units, render, and write PCM until the demuxer ends. The
/// first unit is `first_unit` samples after the demuxer's zero. The
/// producer closing its input (a seek, the end of a window, an ended
/// session) is a normal stop, not a failure; a demux with no unit is one.
fn render(
    mut units: impl Read,
    mut pcm: impl Write,
    origin: i64,
    first_unit: i64,
) -> Result<(), String> {
    let mut renderer = plurx_object_render::Renderer::new(origin);
    let mut buf: Vec<u8> = Vec::with_capacity(READ_CHUNK * 2);
    let mut out = Vec::new();
    let mut pts = first_unit;
    let mut chunk = vec![0_u8; READ_CHUNK];
    loop {
        let read = units
            .read(&mut chunk)
            .map_err(|error| format!("reading the TrueHD demux: {error}"))?;
        if read == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..read]);
        let mut at = 0;
        while let Some(len) = unit_len(&buf[at..])? {
            if buf.len() - at < len {
                break;
            }
            renderer
                .push(&buf[at..at + len], pts, &mut out)
                .map_err(|error| format!("object render: {error}"))?;
            pts += SAMPLES_PER_UNIT;
            at += len;
        }
        buf.drain(..at);
        if !deliver(&mut pcm, &mut out)? {
            return Ok(());
        }
    }
    if !buf.is_empty() {
        return Err("the TrueHD demux ended inside an access unit".into());
    }
    if pts == first_unit {
        return Err("the TrueHD demux carried no access unit".into());
    }
    renderer
        .finish(&mut out)
        .map_err(|error| format!("object render: {error}"))?;
    deliver(&mut pcm, &mut out)?;
    Ok(())
}

/// Write rendered PCM to the producer. `false` when the producer closed it.
fn deliver(pcm: &mut impl Write, out: &mut Vec<u8>) -> Result<bool, String> {
    if out.is_empty() {
        return Ok(true);
    }
    match pcm.write_all(out) {
        Ok(()) => {
            out.clear();
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(false),
        Err(error) => Err(format!("writing object render PCM: {error}")),
    }
}

/// The byte length of the TrueHD access unit at the front of `bytes`: the
/// low 12 bits of its first 16-bit word count 16-bit words. `None` until
/// the word has arrived; an error for a length no unit can have.
fn unit_len(bytes: &[u8]) -> Result<Option<usize>, String> {
    let [high, low, ..] = bytes else {
        return Ok(None);
    };
    let words = (usize::from(*high & 0x0f) << 8) | usize::from(*low);
    if words < 2 {
        return Err(format!("a TrueHD access unit claims {words} words"));
    }
    Ok(Some(words * 2))
}

/// End the producer's process group after a render failure.
fn end_producer(pid: u32) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(pid) {
        if pid > 0 {
            // SAFETY: signals the producer's own process group, which the
            // producer launcher created; no memory is shared.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_frame_is_the_session_start_after_the_preroll() {
        assert_eq!(timeline(0.0, 0), (0.0, 0));
        assert_eq!(timeline(1.0, 0), (0.0, 48_000));
        assert_eq!(timeline(600.0, 0), (598.0, 96_000));
        // Audio later by 250 ms: the session start plays source T - 0.25 s.
        assert_eq!(timeline(600.0, 250), (597.75, 96_000));
        assert_eq!(timeline(600.0, -250), (597.75, 120_000));
        // A start between milliseconds keeps its own sample.
        assert_eq!(timeline(600.000_5, 0), (598.0, 96_024));
        // The first picture of a film can decode before its zero.
        assert_eq!(timeline(-0.083, 0), (0.0, -3_984));
    }

    #[test]
    fn the_demuxer_drops_units_before_its_seek() {
        let args = demux_args("/m/film.mkv", 1, 598.0);
        let joined = args.join(" ");
        assert!(joined.contains(
            "-ss 598.000 -threads 1 -i /m/film.mkv -map 0:a:1 -c:a copy -ss 0 -f truehd pipe:1"
        ));
        assert!(joined.ends_with(
            "-map 0:a:1 -c:a copy -ss 0 -frames:a 1 -flush_packets 1 -f framecrc pipe:2"
        ));
        assert!(!demux_args("/m/film.mkv", 0, 0.0).contains(&"-ss".to_owned()));
    }

    #[test]
    fn access_units_are_split_by_their_length_word() {
        assert_eq!(unit_len(&[0x10, 0x05, 0, 0]), Ok(Some(10)));
        assert_eq!(unit_len(&[0x00]), Ok(None));
        assert!(unit_len(&[0xf0, 0x01]).is_err());
    }

    #[test]
    fn the_unit_clock_starts_at_the_first_copied_unit() {
        let lines = "#tb 0: 1/1000\n#media_type 0: audio\n\
            [in#0/matroska] File is broken, keyframes not correctly marked!\n\
            0,        100,        100,        1,     1328, 0xa86768a3\n";
        let (tx, rx) = mpsc::sync_channel(1);
        drain_diagnostics(lines.as_bytes(), tx);
        assert_eq!(rx.recv(), Ok(4_800));
        assert_eq!(samples(1, (1, 1200)), 40);
        assert_eq!(samples(-1, (1, 1000)), -48);
    }

    /// FFmpeg writes a log message's prefix and text separately, so the
    /// packet line the other muxer thread writes can land between them. The
    /// render waits for that line before it reads any unit.
    #[test]
    fn the_unit_clock_starts_behind_an_interrupted_log_message() {
        let lines = "[truehd @ 0x7c7482c780] #tb 0: 1/1000\n#media_type 0: audio\n\
            [truehd @ 0x7c7482c780] 0,        100,        100,        1,     1328, 0xa86768a3\n\
            Application provided invalid, non monotonically increasing dts to muxer\n";
        let (tx, rx) = mpsc::sync_channel(1);
        drain_diagnostics(lines.as_bytes(), tx);
        assert_eq!(rx.recv(), Ok(4_800));
    }

    #[test]
    fn a_demux_without_access_units_is_a_failure_not_silence() {
        let mut pcm = Vec::new();
        assert_eq!(
            render(io::empty(), &mut pcm, 0, 0),
            Err("the TrueHD demux carried no access unit".to_owned())
        );
        assert!(pcm.is_empty());
        assert!(render(&[0x10_u8, 0x05, 0][..], &mut pcm, 0, 0).is_err());
        assert!(render(&[0x00_u8, 0x01, 0, 0][..], &mut pcm, 0, 0).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_demuxer_gets_its_own_file_offset() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Seek as _;
        let dir = std::env::temp_dir().join(format!("render-reopen-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("source");
        std::fs::write(&path, b"0123456789")?;
        let mut held = std::fs::File::open(&path)?;
        held.seek(io::SeekFrom::Start(4))?;
        let mut reopened = independent_open(&held)?;
        assert_eq!(reopened.stream_position()?, 0);
        let mut byte = [0_u8; 1];
        held.read_exact(&mut byte)?;
        assert_eq!(&byte, b"4");
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn a_failure_before_the_producer_is_bound_ends_it_on_binding() {
        let producer = RenderProducer::default();
        producer.fail();
        assert!(producer.failed.load(Ordering::SeqCst));
        // Binding pid 0 (no process) must not signal anything.
        producer.bind(0);
    }
}
