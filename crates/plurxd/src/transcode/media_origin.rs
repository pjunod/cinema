use super::*;
use crate::m7_copy::MEDIA_ORIGIN_PROBE_TIMEOUT;

/// Where a copy session's media actually begins in the source.
///
/// See [`plurx_core::transcode::keyframe_probe_args`] for why the requested
/// start is not the answer. Every failure path returns `start_seconds`, which
/// is both the old behaviour and the correct answer whenever the requested
/// offset happens to land on a keyframe.
pub(crate) async fn probe_media_origin(source_path: &std::path::Path, start_seconds: f64) -> f64 {
    probe_media_origin_measured(source_path, start_seconds)
        .await
        .seconds
}

/// A copy session's media origin and whether it was actually established.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MediaOrigin {
    pub(crate) seconds: f64,
    /// `true` only when the origin is known exactly: a zero start, or a
    /// keyframe the probe read. A fallback to the requested start is a guess
    /// that is right only when the start happens to land on a keyframe;
    /// playback tolerates it, a sample-exact consumer (the speaker sidecar)
    /// must not.
    pub(crate) exact: bool,
}

impl MediaOrigin {
    pub(crate) fn exact(seconds: f64) -> Self {
        Self {
            seconds,
            exact: true,
        }
    }

    fn fallback(seconds: f64) -> Self {
        Self {
            seconds,
            exact: false,
        }
    }

    /// The probe's stdout, read as [`probe_media_origin`] reads it: a
    /// keyframe at or before the requested start is exact; anything else
    /// falls back to the requested start.
    pub(crate) fn from_probe_stdout(stdout: &str, start_seconds: f64) -> Self {
        // The parser falls back to the first packet when no row is flagged a
        // keyframe; playback keeps using that, but it is not a measured origin.
        let keyframe_row = stdout.lines().any(|line| {
            line.trim()
                .split(',')
                .nth(2)
                .is_some_and(|flags| flags.contains('K'))
        });
        match plurx_core::transcode::parse_keyframe_origin(stdout)
            // A keyframe *after* the requested start would mean the demuxer
            // seeked forward, which `-noaccurate_seek` does not do. Treat it as
            // a probe that misread rather than moving cues the wrong way.
            .filter(|origin| *origin <= start_seconds + 0.001)
        {
            Some(origin) if keyframe_row => Self::exact(origin),
            Some(origin) => Self::fallback(origin),
            None => Self::fallback(start_seconds),
        }
    }
}

/// [`probe_media_origin`], saying whether the origin was measured.
pub(crate) async fn probe_media_origin_measured(
    source_path: &std::path::Path,
    start_seconds: f64,
) -> MediaOrigin {
    if start_seconds <= 0.0 {
        return MediaOrigin::exact(0.0);
    }
    #[cfg(windows)]
    let source = {
        let path = source_path.to_owned();
        let opened = tokio::task::spawn_blocking(move || {
            plurx_core::fs_secure::open_read_nofollow_blocking(&path)
        })
        .await;
        let Ok(Ok(source)) = opened else {
            tracing::warn!(
                target: "plurxd::transcode",
                start_seconds, "media-origin source could not be held"
            );
            return MediaOrigin::fallback(start_seconds);
        };
        source
    };
    #[cfg(windows)]
    let input = match crate::ffmpeg::windows_source_path(&source) {
        Ok(path) => path,
        Err(error) => {
            tracing::warn!(
                target: "plurxd::transcode",
                start_seconds, %error, "media-origin source path could not be resolved"
            );
            return MediaOrigin::fallback(start_seconds);
        }
    };
    #[cfg(not(windows))]
    let input = source_path.to_owned();
    let args = plurx_core::transcode::keyframe_probe_args(&input.to_string_lossy(), start_seconds);
    let mut command = tokio::process::Command::new(crate::ffmpeg::ffprobe_bin());
    command
        .args(&args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    if let Err(error) = crate::ffmpeg::verify_windows_source_path(&source, &input) {
        tracing::warn!(
            target: "plurxd::transcode",
            start_seconds, %error, "media-origin source changed before probe"
        );
        return MediaOrigin::fallback(start_seconds);
    }
    let out = capture_media_origin(&mut command).await;
    let Ok(out) = out else {
        tracing::warn!(
            target: "plurxd::transcode",
            start_seconds,
            "media-origin probe did not answer; subtitle cues fall back to the requested start"
        );
        return MediaOrigin::fallback(start_seconds);
    };
    if !out.status.success() {
        tracing::warn!(
            target: "plurxd::transcode",
            start_seconds,
            "media-origin probe failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        return MediaOrigin::fallback(start_seconds);
    }
    let measured =
        MediaOrigin::from_probe_stdout(&String::from_utf8_lossy(&out.stdout), start_seconds);
    let origin = measured.seconds;
    if (origin - start_seconds).abs() > 0.05 {
        tracing::info!(
            target: "plurxd::transcode",
            start_seconds,
            origin,
            lead_seconds = start_seconds - origin,
            "copy session begins at the preceding keyframe; subtitle cues shift by the origin"
        );
    }
    measured
}

/// A copy session must use the preceding keyframe reported on stdout, not the
/// requested seek time. Generate exactly two keyframes so the expected origin
/// is a property of this fixture rather than of an installed media file.
async fn capture_media_origin(
    command: &mut tokio::process::Command,
) -> std::io::Result<std::process::Output> {
    let work = crate::process_control::ChildWork::realtime("playback start media probe");
    #[cfg(target_os = "linux")]
    if plurx_core::process::bounded::original_keeper().is_some() {
        // This exact command emits at most four compact packet rows. Keep
        // bounded diagnostics with the original group and pipe reaper.
        const ORIGIN_PROBE_BYTES: usize = 64 * 1024;
        let out = plurx_core::process::bounded::output_command(
            command,
            MEDIA_ORIGIN_PROBE_TIMEOUT,
            ORIGIN_PROBE_BYTES,
            work,
        )
        .await?;
        return Ok(std::process::Output {
            status: out.status,
            stdout: out.stdout,
            stderr: out.stderr,
        });
    }
    tokio::time::timeout(
        MEDIA_ORIGIN_PROBE_TIMEOUT,
        crate::process_control::output_job_owned(command, work),
    )
    .await
    .map_err(std::io::Error::other)?
}

#[cfg(test)]
#[tokio::test]
#[ignore = "needs ffmpeg"]
pub(super) async fn probe_media_origin_reads_the_preceding_keyframe() {
    plurx_core::testfixtures::require_ffmpeg();
    let directory = crate::test_tempdir().expect("media-origin fixture");
    let source = directory.path().join("two-keyframes.mp4");
    let output = std::process::Command::new(plurx_core::testfixtures::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=160x120:rate=15:duration=2",
        ])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "15",
            "-keyint_min",
            "15",
            "-sc_threshold",
            "0",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&source)
        .output()
        .expect("generate media-origin fixture");
    assert!(
        output.status.success(),
        "fixture encode failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let requested = 1.5;
    let origin = probe_media_origin(&source, requested).await;
    assert!(
        (origin - 1.0).abs() < 0.05,
        "expected the preceding 1.0 s keyframe, got {origin}"
    );
    assert_ne!(origin, requested, "probe fell back to the requested seek");
}

#[cfg(test)]
#[test]
fn media_origin_is_exact_only_when_measured() {
    assert_eq!(
        MediaOrigin::exact(0.0),
        MediaOrigin {
            seconds: 0.0,
            exact: true
        }
    );
    // A misread (no row, or a keyframe after the start) keeps playback's
    // requested-start fallback but is not exact.
    for stdout in ["", "not a packet row\n", "13.0,13.0,K_\n"] {
        let origin = MediaOrigin::from_probe_stdout(stdout, 12.5);
        assert_eq!((origin.seconds, origin.exact), (12.5, false), "{stdout:?}");
    }
    // The preceding keyframe is measured; an unflagged first packet is used
    // for playback as before but is not exact.
    let keyframe = MediaOrigin::from_probe_stdout("11.0,11.0,K_\n", 12.5);
    assert_eq!((keyframe.seconds, keyframe.exact), (11.0, true));
    let unflagged = MediaOrigin::from_probe_stdout("11.5,11.5,__\n", 12.5);
    assert_eq!((unflagged.seconds, unflagged.exact), (11.5, false));
}
