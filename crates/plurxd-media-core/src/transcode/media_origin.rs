use crate::m7_copy::MEDIA_ORIGIN_PROBE_TIMEOUT;

/// What decides where a copy session begins: the inputs of its own command.
#[derive(Clone, Copy)]
pub struct CopyOriginRequest<'a> {
    pub file: &'a plurx_core::domain::MediaFile,
    pub start_seconds: f64,
    pub audio_index: Option<i64>,
    pub transcode_audio: bool,
    pub audio: Option<&'a plurx_core::playback::audio::AudioDelivery>,
    /// Whether the mux keeps each track's real start
    /// (`transcode::rolling_copy_pipe_args`). The rebased mux instead stretches
    /// the first picture back to output zero.
    pub keeps_track_starts: bool,
}

/// The source position of a progressive copy's player-local zero. A file with
/// edit lists plays from the output's own zero, its earliest packet. Every
/// failure answers `start_seconds`.
pub async fn probe_media_zero(request: CopyOriginRequest<'_>) -> f64 {
    if request.start_seconds <= 0.0 {
        return 0.0;
    }
    probe_media_origin(request).await.media_zero.max(0.0)
}

/// Where a copy session begins in the source, and whether that was measured.
///
/// Two source times, because two clocks are in use. Native HLS players call
/// the first picture zero, and clients are told its source time. The output's
/// own clock usually starts earlier, at audio kept from before that picture,
/// and subtitle cues are placed on it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MediaOrigin {
    /// The source time a native HLS player shows at its local zero.
    pub(crate) seconds: f64,
    /// The source time of the output's own zero. Negative at the start of a
    /// film whose first picture is decoded before it is shown.
    pub(crate) media_zero: f64,
    /// How long after the output's earliest packet that picture is shown.
    /// hls.js calls that packet zero wherever the output puts it.
    pub(crate) lead_seconds: f64,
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
            media_zero: seconds,
            lead_seconds: 0.0,
            exact: true,
        }
    }

    fn fallback(seconds: f64) -> Self {
        Self {
            seconds,
            media_zero: seconds,
            lead_seconds: 0.0,
            exact: false,
        }
    }

    /// The probe's stdout as the session's origin.
    ///
    /// The keyframe may lie *after* the requested start: an MPEG-TS seek lands
    /// mid-GOP and the copy drops packets up to the next keyframe. The probe
    /// ran the session's seek, so that is where the session begins.
    pub(crate) fn from_probe_stdout(
        stdout: &str,
        start_seconds: f64,
        keeps_track_starts: bool,
    ) -> Self {
        let Some(origin) = plurx_core::transcode::parse_copy_origin(stdout, start_seconds) else {
            return if start_seconds <= 0.0 {
                Self::exact(0.0)
            } else {
                Self::fallback(start_seconds)
            };
        };
        let (media_zero, lead_seconds) = if keeps_track_starts {
            // Only a track that starts before the seek moves the clock back.
            (
                origin.earliest.min(origin.seek),
                origin.first_picture - origin.earliest,
            )
        } else {
            // Both tracks are stretched to start together at zero.
            (origin.earliest, origin.first_picture - origin.first_decode)
        };
        let lead_seconds = lead_seconds.max(0.0);
        // A session from the start is the whole title, whose zero is zero.
        if start_seconds <= 0.0 {
            return Self {
                seconds: 0.0,
                media_zero,
                lead_seconds,
                exact: true,
            };
        }
        Self {
            seconds: if keeps_track_starts {
                origin.first_picture
            } else {
                media_zero + lead_seconds
            }
            .max(0.0),
            media_zero,
            lead_seconds,
            // A packet not flagged a keyframe is used for playback, but it is
            // not a measured origin.
            exact: origin.keyframe,
        }
    }
}

/// Measure a copy session's origin with its own input command.
///
/// See [`plurx_core::transcode::copy_origin_probe_args`] for why the requested
/// start is not the answer. Every failure answers `start_seconds`, the correct
/// answer whenever the requested offset happens to land on a keyframe.
pub(crate) async fn probe_media_origin(request: CopyOriginRequest<'_>) -> MediaOrigin {
    let start_seconds = request.start_seconds.max(0.0);
    let unmeasured = if start_seconds <= 0.0 {
        MediaOrigin::exact(0.0)
    } else {
        MediaOrigin::fallback(start_seconds)
    };
    #[cfg(windows)]
    let source_path = request.file.path.as_path();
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
            return unmeasured;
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
            return unmeasured;
        }
    };
    #[cfg(windows)]
    let file = &{
        let mut file = request.file.clone();
        file.path = input.clone();
        file
    };
    #[cfg(not(windows))]
    let file = request.file;
    let args = plurx_core::transcode::copy_origin_probe_args(
        file,
        start_seconds,
        request.audio_index,
        request.transcode_audio,
        request.audio,
    );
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
        return unmeasured;
    }
    let out = capture_media_origin(&mut command).await;
    let Ok(out) = out else {
        tracing::warn!(
            target: "plurxd::transcode",
            start_seconds,
            "media-origin probe did not answer; subtitle cues fall back to the requested start"
        );
        return unmeasured;
    };
    if !out.status.success() {
        tracing::warn!(
            target: "plurxd::transcode",
            start_seconds,
            "media-origin probe failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        return unmeasured;
    }
    let measured = MediaOrigin::from_probe_stdout(
        &String::from_utf8_lossy(&out.stdout),
        start_seconds,
        request.keeps_track_starts,
    );
    let origin = measured.seconds;
    if (origin - start_seconds).abs() > 0.05 {
        tracing::info!(
            target: "plurxd::transcode",
            start_seconds,
            origin,
            picture_lead_seconds = measured.lead_seconds,
            "copy session begins at a keyframe away from the request"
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
        // A short header, then one row of about 60 bytes per packet up to the
        // first picture. An MPEG-TS can carry a whole GOP of sound before it,
        // and TrueHD has 1200 packets a second. Keep bounded diagnostics with
        // the original group and pipe reaper.
        const ORIGIN_PROBE_BYTES: usize = 1024 * 1024;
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
    let origin = probe_media_origin(video_request(&video_file(&source), requested))
        .await
        .seconds;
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
            let origin = probe_media_origin(video_request(&video_file(&source), requested)).await;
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
    let pts: f64 = stdout
        .lines()
        .find(|line| !line.starts_with('#'))
        .and_then(|row| row.split(',').nth(2))
        .expect("a copied frame")
        .trim()
        .parse()
        .expect("framecrc presentation timestamp");
    pts * num / den - format_start
}

#[cfg(test)]
fn video_file(source: &std::path::Path) -> plurx_core::domain::MediaFile {
    let mut file = plurx_core::testfixtures::hevc_media_file(source.to_owned());
    file.video_codec = Some("h264".into());
    file.audio_streams.clear();
    file.hdr = None;
    file
}

#[cfg(test)]
fn video_request(
    file: &plurx_core::domain::MediaFile,
    start_seconds: f64,
) -> CopyOriginRequest<'_> {
    CopyOriginRequest {
        file,
        start_seconds,
        audio_index: None,
        transcode_audio: false,
        audio: None,
        keeps_track_starts: false,
    }
}

/// The probe describes a mux it never sees, so hold it to that mux's bytes:
/// the first picture must be shown where the caption clock says, and
/// `lead_seconds` after the earliest packet.
#[cfg(test)]
#[tokio::test]
async fn the_probed_origin_is_where_the_session_puts_its_first_picture() {
    use plurx_core::testfixtures::{ffmpeg, ffprobe, require_ffmpeg, run};
    use plurx_core::transcode::{
        copy_pipe_args_with_audio_delivery, rolling_copy_pipe_args, CopyVideoOptions, Pacing,
    };
    require_ffmpeg();
    let directory = crate::test_tempdir().expect("media-origin fixture");
    for extension in ["mkv", "ts"] {
        let source = directory.path().join(format!("lead.{extension}"));
        // 24 fps, 1.5 s GOPs with B-frames; the container clock starts at 10 s.
        run(std::process::Command::new(ffmpeg())
            .args(["-hide_banner", "-v", "error", "-y", "-f", "lavfi"])
            .args(["-i", "testsrc2=size=192x108:rate=24:duration=12"])
            .args(["-f", "lavfi", "-i", "sine=sample_rate=48000:duration=12"])
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-bf", "2"])
            .args(["-pix_fmt", "yuv420p", "-g", "36", "-keyint_min", "36"])
            .args(["-sc_threshold", "0", "-c:a", "ac3", "-b:a", "192k"])
            .args(["-output_ts_offset", "10"])
            .arg(&source));
        let format_start = late_start_format_start(&source);
        let silent = video_file(&source);
        let mut sounding = silent.clone();
        sounding.audio_streams = vec![plurx_core::domain::AudioStream {
            index: 0,
            codec: "ac3".into(),
            channels: Some(1),
            default: true,
            ..Default::default()
        }];
        for (file, transcode_audio, offset_ms) in [
            (&silent, false, 0),
            (&sounding, false, 0),
            (&sounding, true, 0),
            (&sounding, false, 400),
        ] {
            let mut file = file.clone();
            file.audio_offset_ms = offset_ms;
            for start in [0.0, 5.0] {
                for keeps_track_starts in [false, true] {
                    if keeps_track_starts && file.audio_streams.is_empty() {
                        continue;
                    }
                    let case = format!(
                        "{extension} at {start}, {} soundtracks, encoded {transcode_audio}, \
                         offset {offset_ms}, real starts {keeps_track_starts}",
                        file.audio_streams.len()
                    );
                    let origin = probe_media_origin(CopyOriginRequest {
                        file: &file,
                        start_seconds: start,
                        audio_index: None,
                        transcode_audio,
                        audio: None,
                        keeps_track_starts,
                    })
                    .await;
                    assert!(origin.exact, "{case}: {origin:?}");
                    let build = if keeps_track_starts {
                        rolling_copy_pipe_args
                    } else {
                        copy_pipe_args_with_audio_delivery
                    };
                    let served = directory.path().join("served.mp4");
                    let bytes = run(std::process::Command::new(ffmpeg()).args(build(
                        &file,
                        start,
                        None,
                        transcode_audio,
                        Pacing::unpaced(),
                        CopyVideoOptions::new(false, false),
                        None,
                    )));
                    std::fs::write(&served, bytes).expect("served copy");
                    let first = |entry: &str| -> Vec<f64> {
                        let rows = run(std::process::Command::new(ffprobe())
                            .args(["-v", "error", "-show_entries"])
                            .arg(format!("packet=stream_index,{entry}"))
                            .args(["-of", "csv=p=0"])
                            .arg(&served));
                        let rows = String::from_utf8_lossy(&rows).into_owned();
                        (0..=file.audio_streams.len())
                            .map(|stream| {
                                rows.lines()
                                    .find_map(|row| row.strip_prefix(&format!("{stream},")))
                                    .and_then(|row| row.trim_end_matches(',').parse().ok())
                                    .expect("a first packet")
                            })
                            .collect()
                    };
                    // Video is mapped first, and its first packet is the keyframe.
                    let shown_at = first("pts_time")[0];
                    let earliest = first("dts_time").into_iter().fold(f64::MAX, f64::min);
                    let near = |a: f64, b: f64| (a - b).abs() < 0.002;
                    // From the start the origin is the title's own zero. The
                    // first picture can be a few milliseconds after it, because
                    // FFmpeg counts an MPEG-TS from the first track it reads.
                    let within = if start > 0.0 { 0.002 } else { 0.01 };
                    assert!(
                        (shown_at - (origin.seconds - origin.media_zero)).abs() < within,
                        "{case}: the first picture is {shown_at} s into the output: {origin:?}"
                    );
                    assert!(
                        near(shown_at - earliest, origin.lead_seconds),
                        "{case}: the output starts at {earliest} s: {origin:?}"
                    );
                    if keeps_track_starts && start > 0.0 {
                        let picture = first_emitted_source_time(&source, start, format_start);
                        assert!(
                            (origin.seconds - picture).abs() < 0.002,
                            "{case}: the first picture is source {picture} s: {origin:?}"
                        );
                    }
                    if start == 0.0 {
                        assert_eq!(origin.seconds, 0.0, "{case}");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn media_origin_is_exact_only_when_measured() {
    let probe = |rows: &str| {
        format!("#tb 0: 1/1000\n#media_type 0: video\n#tb 1: 1/48000\n#media_type 1: audio\n{rows}")
    };
    let read = |rows: &str, real| MediaOrigin::from_probe_stdout(&probe(rows), 5.0, real);
    let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} is not {b}");

    // Nothing usable, or only sound: the request, and not a measurement.
    for rows in ["", "1, -32880, -32880, 1536, 768, 0x0\n"] {
        assert_eq!(read(rows, true), MediaOrigin::fallback(5.0));
    }
    // Sound from 4.315 s, a picture decoded at 4.417 s and shown at 4.500 s.
    let rows = "0, -583, -500, 42, 9000, 0x0\n1, -32880, -32880, 1536, 768, 0x0\n";
    let real = read(rows, true);
    near(real.seconds, 4.5);
    near(real.lead_seconds, 0.185);
    near(real.media_zero, 4.315);
    assert!(real.exact);
    // Both tracks after the seek: the output keeps the gap, hls.js does not.
    let after = read(
        "0, 1000, 1083, 42, 9000, 0x0\n1, 9600, 9600, 1536, 768, 0x0\n",
        true,
    );
    near(after.seconds, 6.083);
    near(after.media_zero, 5.0);
    near(after.lead_seconds, 0.883);
    // The rebased mux decodes that picture at zero, over the earlier sound.
    let rebased = read(rows, false);
    near(rebased.lead_seconds, 0.083);
    near(rebased.media_zero, 4.315);
    // No sound: the decode delay is all there is.
    near(read("0, -583, -500, 42, 9000, 0x0\n", false).seconds, 4.5);
    // A picture that is not a keyframe serves playback, not a measurement.
    assert!(!read("0, -583, -500, 42, 9000, 0x0, F=0x0\n", true).exact);

    // A film's start is zero even though its first picture decodes before it.
    let start = MediaOrigin::from_probe_stdout(
        &probe("0, -83, 0, 42, 9000, 0x0\n1, -240, -240, 1536, 768, 0x0\n"),
        0.0,
        true,
    );
    assert_eq!((start.seconds, start.exact), (0.0, true));
    near(start.lead_seconds, 0.083);
    assert_eq!(
        MediaOrigin::from_probe_stdout("", 0.0, true),
        MediaOrigin::exact(0.0)
    );
}
