use crate::m7_copy::MEDIA_ORIGIN_PROBE_TIMEOUT;

/// Where a copy session's media actually begins in the source.
///
/// See [`plurx_core::transcode::copy_origin_probe_args`] for why the requested
/// start is not the answer. The answer is on the source timeline (the
/// container's raw clock less its format start), the clock subtitle cues and
/// `media_origin_ms` use. Every failure path returns `start_seconds`, which is
/// both the old behaviour and the correct answer whenever the requested offset
/// happens to land on a keyframe.
pub async fn probe_media_origin(source_path: &std::path::Path, start_seconds: f64) -> f64 {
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

    /// The probe's stdout, read as [`probe_media_origin`] reads it: the
    /// keyframe the session's own seek emits first is exact; anything else
    /// falls back.
    ///
    /// The keyframe may lie *after* the requested start: an MPEG-TS seek lands
    /// mid-GOP and the copy drops packets up to the next keyframe. The probe
    /// ran the session's seek, so that is where the session begins.
    pub(crate) fn from_probe_stdout(stdout: &str, start_seconds: f64) -> Self {
        match plurx_core::transcode::parse_copy_origin(stdout, start_seconds) {
            Some((origin, true)) => Self::exact(origin),
            // A packet not flagged a keyframe is used for playback, but it is
            // not a measured origin.
            Some((origin, false)) => Self::fallback(origin),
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
    let args =
        plurx_core::transcode::copy_origin_probe_args(&input.to_string_lossy(), start_seconds);
    let mut command = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin());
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
            "copy session begins at a keyframe away from the request; subtitle cues shift by the origin"
        );
    }
    measured
}

/// Run the origin probe under the playback-start budget and its timeout.
async fn capture_media_origin(
    command: &mut tokio::process::Command,
) -> std::io::Result<std::process::Output> {
    let work = crate::process_control::ChildWork::realtime("playback start media probe");
    #[cfg(target_os = "linux")]
    if plurx_core::process::bounded::original_keeper().is_some() {
        // This exact command emits a short header and one packet row. Keep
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

/// A source whose container clock does not start at zero: an MPEG-TS
/// recording, an `.m2ts`, an MKV cut from a broadcast. FFmpeg reads a copy
/// session's `-ss` on the source timeline (raw clock less the format start),
/// and subtitle cues and `media_origin_ms` use that timeline too, so the
/// origin must be on it and must be where the session's own seek begins. The
/// ffprobe `-read_intervals` probe read the raw clock instead: on these
/// fixtures it never measured an origin and reported the request.
#[cfg(test)]
#[tokio::test]
async fn seeked_origin_is_on_the_source_timeline_when_the_container_starts_late() {
    plurx_core::testfixtures::require_ffmpeg();
    let directory = crate::test_tempdir().expect("media-origin fixture");
    for extension in ["ts", "mkv"] {
        let source = directory.path().join(format!("late-start.{extension}"));
        // 1 s GOPs at 15 fps, the container clock offset by 10 s (MPEG-TS adds
        // its own mux delay on top).
        let output = std::process::Command::new(plurx_core::testfixtures::ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=160x120:rate=15:duration=4",
            ])
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-g", "15"])
            .args([
                "-keyint_min",
                "15",
                "-sc_threshold",
                "0",
                "-pix_fmt",
                "yuv420p",
            ])
            .args(["-output_ts_offset", "10"])
            .arg(&source)
            .output()
            .expect("generate media-origin fixture");
        assert!(
            output.status.success(),
            "{extension} fixture encode failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let format_start = late_start_format_start(&source);
        assert!(
            format_start > 5.0,
            "{extension} fixture must start late, got {format_start}"
        );

        for requested in [1.5, 2.5] {
            let expected = first_emitted_source_time(&source, requested, format_start);
            let origin = probe_media_origin_measured(&source, requested).await;
            assert!(
                origin.exact,
                "{extension} at {requested}: the origin was not measured: {origin:?}"
            );
            assert!(
                (origin.seconds - expected).abs() < 0.002,
                "{extension} at {requested}: the session's first frame is at {expected} s on \
                 the source timeline, the probe said {} s",
                origin.seconds
            );
            // The fixture's keyframes sit on whole source seconds.
            assert!(
                (origin.seconds - origin.seconds.round()).abs() < 0.002,
                "{extension} at {requested}: {} s is not a keyframe of the fixture",
                origin.seconds
            );
        }
    }
}

#[cfg(test)]
fn late_start_format_start(source: &std::path::Path) -> f64 {
    let probe = std::process::Command::new(plurx_core::testfixtures::ffprobe())
        .args(["-v", "error", "-show_entries", "format=start_time"])
        .args(["-of", "csv=p=0"])
        .arg(source)
        .output()
        .expect("probe format start");
    String::from_utf8_lossy(&probe.stdout)
        .trim()
        .parse()
        .expect("format start")
}

/// Where the session's first video frame lies on the source timeline,
/// measured on the raw clock instead: the session's own input seek with
/// `-copyts`, less the format start.
#[cfg(test)]
fn first_emitted_source_time(source: &std::path::Path, requested: f64, format_start: f64) -> f64 {
    let output = std::process::Command::new(plurx_core::testfixtures::ffmpeg())
        .args(["-hide_banner", "-nostdin", "-v", "error"])
        .args(plurx_core::transcode::copy_input_seek_args(requested))
        .arg("-i")
        .arg(source)
        .args(["-map", "0:v:0", "-c", "copy", "-copyts", "-frames:v", "1"])
        .args(["-f", "framecrc", "-"])
        .output()
        .expect("copy the first frame");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (num, den) = stdout
        .lines()
        .find_map(|line| line.strip_prefix("#tb 0:"))
        .and_then(|tb| tb.trim().split_once('/'))
        .expect("framecrc time base");
    let num: f64 = num.parse().expect("framecrc time base numerator");
    let den: f64 = den.parse().expect("framecrc time base denominator");
    let dts: f64 = stdout
        .lines()
        .find(|line| !line.starts_with('#'))
        .and_then(|row| row.split(',').nth(1))
        .expect("a copied frame")
        .trim()
        .parse()
        .expect("framecrc decode timestamp");
    dts * num / den - format_start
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
    // Nothing usable keeps playback's requested-start fallback, not exact.
    for stdout in ["", "not a packet row\n", "#tb 0: 1/1000\n"] {
        let origin = MediaOrigin::from_probe_stdout(stdout, 12.5);
        assert_eq!((origin.seconds, origin.exact), (12.5, false), "{stdout:?}");
    }
    // The packet is relative to the seek: its time plus the seek is the
    // source-timeline origin, before or after the request.
    let before = MediaOrigin::from_probe_stdout(
        "#tb 0: 1/1000\n0,      -1500,      -1500,       42,     4636, 0x1c5e43bd\n",
        12.5,
    );
    assert_eq!((before.seconds, before.exact), (11.0, true));
    let after = MediaOrigin::from_probe_stdout(
        "#tb 0: 1/90000\n0,      45000,      45000,     6000,     4773, 0x16ad480f, S=1\n",
        12.5,
    );
    assert_eq!((after.seconds, after.exact), (13.0, true));
    // A packet not flagged a keyframe is used for playback but is not exact.
    let unflagged = MediaOrigin::from_probe_stdout(
        "#tb 0: 1/1000\n0,       -1000,      -1000,       42,     329, 0x76688a14, F=0x0\n",
        12.5,
    );
    assert_eq!((unflagged.seconds, unflagged.exact), (11.5, false));
}
