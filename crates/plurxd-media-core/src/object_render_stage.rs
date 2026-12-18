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
//! every copied access unit before `S`, so its first access unit starts at
//! `S` (to within one 40-sample unit and Matroska's millisecond clock). Later
//! units follow at their fixed 40 samples. The renderer decodes from the
//! first major sync, lets object metadata settle over the preroll, and emits
//! from `T` (shifted by the file's A/V offset, which the producer does not
//! apply to this input).
//!
//! Failure. The upstream decoder is experimental, so any refusal or error
//! ends the producer's process group rather than letting it finish a film
//! with no audio: the session's ordinary producer failure path then takes
//! over. A panic in the renderer is caught on its thread and treated the same.

use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

/// Seconds of TrueHD decoded before the session start so a major sync and
/// the first object metadata arrive before the first output frame.
const PREROLL_SECONDS: f64 = 2.0;
/// TrueHD at 48 kHz carries 40 samples per access unit.
const SAMPLES_PER_UNIT: i64 = 40;
/// The access-unit read buffer: TrueHD units are at most a few kilobytes.
const READ_CHUNK: usize = 64 * 1024;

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
    _demuxer: tokio::process::Child,
    _demuxer_job: crate::process_control::ChildJob,
    producer_pid: Arc<AtomicU32>,
}

impl ObjectRenderStage {
    /// Where to name the producer whose process group a render failure
    /// ends, once it is spawned. Until then a failure only closes the pipe,
    /// which a producer that never starts does not read.
    pub(crate) fn producer_pid(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.producer_pid)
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
    args
}

/// The session start and the demuxer's seek: (seek, origin sample on the
/// demuxer's timeline, where its first unit is sample zero).
fn timeline(start_seconds: f64, audio_offset_ms: i64) -> (f64, i64) {
    let offset = audio_offset_ms as f64 / 1000.0;
    let preroll = PREROLL_SECONDS + offset.abs();
    let seek = (start_seconds - preroll).max(0.0);
    let rate = f64::from(plurx_object_render::SAMPLE_RATE);
    // Positive offset = audio later: output instant T plays source T - offset.
    let origin = ((start_seconds - seek - offset) * rate).round() as i64;
    (seek, origin)
}

/// Start the render for the producer about to spawn. Returns the pipe's
/// read end, for the caller to install as the producer's
/// [`plurx_core::transcode::OBJECT_RENDER_INPUT_FD`] and drop after the
/// spawn, and the stage the producer's resources must keep alive.
pub(crate) fn start(
    source: RenderSource<'_>,
    audio_index: i64,
    start_seconds: f64,
    audio_offset_ms: i64,
    runtime_cache: &Path,
) -> Result<(std::io::PipeReader, ObjectRenderStage), String> {
    let (seek, origin) = timeline(start_seconds, audio_offset_ms);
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
        RenderSource::Descriptor(file) => (
            "/dev/fd/3".to_owned(),
            crate::producer_spawn::Descriptors::from_files(Some(file), None, None, false),
        ),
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
    std::thread::Builder::new()
        .name("object-render-log".into())
        .spawn(move || drain_diagnostics(diagnostics))
        .map_err(|error| format!("starting the object render log thread: {error}"))?;
    let producer_pid = Arc::new(AtomicU32::new(0));
    let pid = Arc::clone(&producer_pid);
    std::thread::Builder::new()
        .name("object-render".into())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                render(units, writer, origin)
            }))
            .unwrap_or_else(|_| Err("the object renderer panicked".to_owned()));
            if let Err(cause) = outcome {
                tracing::warn!(%cause, "object render failed; ending its producer");
                end_producer(pid.load(Ordering::Acquire));
            }
        })
        .map_err(|error| format!("starting the object render thread: {error}"))?;
    Ok((
        reader,
        ObjectRenderStage {
            _demuxer: child,
            _demuxer_job: child_job,
            producer_pid,
        },
    ))
}

fn owned_file(fd: io::Result<std::os::fd::OwnedFd>, which: &str) -> Result<std::fs::File, String> {
    fd.map(std::fs::File::from)
        .map_err(|error| format!("object render demuxer {which}: {error}"))
}

/// Drain the demuxer's diagnostics until it exits, logging the first few.
/// Matroska's millisecond clock makes FFmpeg warn about repeated TrueHD
/// timestamps on every few units (no unit is dropped), so the pipe must be
/// read to the end or the demuxer would block on a full stderr.
fn drain_diagnostics(stderr: std::fs::File) {
    use std::io::BufRead as _;
    for (n, line) in io::BufReader::new(stderr)
        .lines()
        .map_while(Result::ok)
        .enumerate()
    {
        if n < 8 {
            let line: String = line.chars().take(512).collect();
            tracing::debug!(diagnostic = %line, "object render demuxer");
        }
    }
}

/// Read access units, render, and write PCM until the demuxer ends. The
/// producer closing its input (a seek, the end of a window, an ended
/// session) is a normal stop, not a failure.
fn render(
    mut units: std::fs::File,
    mut pcm: std::io::PipeWriter,
    origin: i64,
) -> Result<(), String> {
    let mut renderer = plurx_object_render::Renderer::new(origin);
    let mut buf: Vec<u8> = Vec::with_capacity(READ_CHUNK * 2);
    let mut out = Vec::new();
    let mut pts = 0_i64;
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
        while let Some(len) = unit_len(&buf[at..]) {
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
    renderer
        .finish(&mut out)
        .map_err(|error| format!("object render: {error}"))?;
    deliver(&mut pcm, &mut out)?;
    Ok(())
}

/// Write rendered PCM to the producer. `false` when the producer closed it.
fn deliver(pcm: &mut std::io::PipeWriter, out: &mut Vec<u8>) -> Result<bool, String> {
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
/// low 12 bits of its first 16-bit word count 16-bit words.
fn unit_len(bytes: &[u8]) -> Option<usize> {
    let [high, low, ..] = bytes else {
        return None;
    };
    let words = (usize::from(*high & 0x0f) << 8) | usize::from(*low);
    (words >= 2).then_some(words * 2)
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
    }

    #[test]
    fn the_demuxer_drops_units_before_its_seek() {
        let args = demux_args("/m/film.mkv", 1, 598.0);
        let joined = args.join(" ");
        assert!(joined.contains(
            "-ss 598.000 -threads 1 -i /m/film.mkv -map 0:a:1 -c:a copy -ss 0 -f truehd pipe:1"
        ));
        assert!(!demux_args("/m/film.mkv", 0, 0.0).contains(&"-ss".to_owned()));
    }

    #[test]
    fn access_units_are_split_by_their_length_word() {
        assert_eq!(unit_len(&[0x10, 0x05, 0, 0]), Some(10));
        assert_eq!(unit_len(&[0xf0, 0x01]), None);
        assert_eq!(unit_len(&[0x00]), None);
    }
}
