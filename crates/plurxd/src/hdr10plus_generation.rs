//! Scanning a Dolby Vision title into generated HDR10+ (E-3EDECE2CA6 AC-4).
//!
//! The scan's two reads are `plurx_core::transcode::hdr10plus_scan`'s: RPUs
//! by stream copy, in bounded spans merged by presentation time, then one
//! streamed decode of the base-layer picture folded frame by frame into
//! per-shot statistics. The result is recorded per file by the catalogue walk
//! in `state.rs`, fenced to the file identity it read.
use std::collections::BTreeMap;
use std::path::Path;

use plurx_core::domain::MediaFile;
use plurx_core::hdr10plus_gen::ShotMark;
use plurx_core::transcode::hdr10plus_scan::{
    parse_rpu_listing, proxy_decode_args, proxy_size, rpu_marks, GeneratedShot, GenerationScan,
};
use plurx_core::transcode::vod_hdr10plus::metadata_span_reads;
use plurx_core::transcode::VodSourceClock;
use tokio::io::AsyncReadExt;

/// What the Activity page calls the scan's children.
pub(crate) const ACTIVITY: &str = "HDR10+ generation scan of a Dolby Vision title";

/// Film seconds one RPU read covers.
const RPU_SPAN_SECONDS: f64 = 600.0;
/// One span's listing: two short lines per picture.
const RPU_LISTING_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// One span's RPUs: well under 2 KiB a picture.
const RPU_PAYLOAD_MAX_BYTES: u64 = 64 * 1024 * 1024;
const RPU_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// The absolute index of the file's first video stream, from its probe.
pub(crate) fn video_stream_index(probe_json: &str) -> Option<usize> {
    let document: serde_json::Value = serde_json::from_str(probe_json).ok()?;
    document["streams"]
        .as_array()?
        .iter()
        .find(|stream| {
            stream["codec_type"].as_str() == Some("video")
                && stream["disposition"]["attached_pic"].as_i64() != Some(1)
        })
        .and_then(|stream| stream["index"].as_u64())
        .map(|index| index as usize)
}

/// Why a scan produced no shots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScanError {
    /// A verdict about the file itself: recorded, and not retried until the
    /// file or the generation version changes.
    Title(String),
    /// A fault of this attempt (a timeout, an I/O or process failure, a
    /// cancellation): nothing is recorded, and a later walk tries again.
    Transient(String),
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Title(why) | Self::Transient(why) => f.write_str(why),
        }
    }
}

fn verdict(why: impl Into<String>) -> ScanError {
    ScanError::Title(why.into())
}

fn transient(why: impl Into<String>) -> ScanError {
    ScanError::Transient(why.into())
}

/// How long a title whose scan was interrupted waits before another try.
const TRANSIENT_BACK_OFF: std::time::Duration = std::time::Duration::from_secs(3600);

fn back_offs() -> &'static std::sync::Mutex<std::collections::HashMap<i64, std::time::Instant>> {
    static BACK_OFFS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<i64, std::time::Instant>>,
    > = std::sync::OnceLock::new();
    BACK_OFFS.get_or_init(Default::default)
}

/// Hold a title back after a transient fault, on this node.
pub(crate) fn back_off(file_id: i64) {
    let mut held = back_offs().lock().expect("HDR10+ back-offs");
    let now = std::time::Instant::now();
    held.retain(|_, until| *until > now);
    held.insert(file_id, now + TRANSIENT_BACK_OFF);
}

/// Whether a title is still held back.
pub(crate) fn backing_off(file_id: i64) -> bool {
    back_offs()
        .lock()
        .expect("HDR10+ back-offs")
        .get(&file_id)
        .is_some_and(|until| *until > std::time::Instant::now())
}

/// A decode that delivers no frame for this long has stalled.
const PIXEL_READ_STALL: std::time::Duration = std::time::Duration::from_secs(120);

/// The facts of the title a scan reads.
pub(crate) struct ScanTitle<'a> {
    pub(crate) path: &'a Path,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) duration_ms: i64,
    pub(crate) probe_json: &'a str,
}

impl<'a> ScanTitle<'a> {
    pub(crate) fn of(file: &'a MediaFile, probe_json: &'a str) -> Self {
        Self {
            path: &file.path,
            width: u32::try_from(file.width.unwrap_or(0)).unwrap_or(0),
            height: u32::try_from(file.height.unwrap_or(0)).unwrap_or(0),
            duration_ms: file.duration_ms.unwrap_or(0),
            probe_json,
        }
    }
}

/// Scan one title: its shots in the source stream's time base.
pub(crate) async fn scan_title(
    program: &Path,
    title: ScanTitle<'_>,
    runtime_cache: &Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<((u32, u32), Vec<GeneratedShot>), ScanError> {
    let stream = video_stream_index(title.probe_json)
        .ok_or_else(|| verdict("the probe names no video stream"))?;
    let size = proxy_size(title.width, title.height)
        .ok_or_else(|| verdict("the title has no picture size"))?;
    if title.duration_ms <= 0 {
        return Err(verdict("the title has no duration"));
    }
    let duration = title.duration_ms as f64 / 1_000.0;
    let input = title.path.to_string_lossy().into_owned();

    // 0. A title with HDR10+ of its own carries that, never a generated
    // message: the scan labels a Dolby Vision title by its Dolby Vision
    // profile, so its own HDR10+ is looked for here.
    let own = plurx_core::transcode::vod_hdr10plus::hdr10plus_span_reads(
        &input,
        plurx_core::transcode::vod_hdr10plus::Hdr10PlusCodec::Hevc,
        VodSourceClock::ReportedOrigin(0),
        stream,
        0.0,
        plurx_core::transcode::vod_hdr10plus::HDR10PLUS_SPAN_SECONDS,
    );
    let own_listing = read(
        program,
        &own.listing,
        runtime_cache,
        cancel,
        RPU_LISTING_MAX_BYTES,
    )
    .await
    .map_err(transient)?;
    let own_payloads = read(
        program,
        &own.payloads,
        runtime_cache,
        cancel,
        RPU_PAYLOAD_MAX_BYTES,
    )
    .await
    .map_err(transient)?;
    let carries_own = tokio::task::spawn_blocking(move || {
        let listing = plurx_core::transcode::vod_hdr10plus::parse_hdr10plus_listing(
            &String::from_utf8_lossy(&own_listing),
        )?;
        plurx_core::transcode::vod_hdr10plus::assemble_hdr10plus_span(
            plurx_core::transcode::vod_hdr10plus::Hdr10PlusCodec::Hevc,
            &listing,
            &own_payloads,
        )
        .map(|timeline| timeline.frozen().carrying() > 0)
    })
    .await
    .map_err(|error| transient(error.to_string()))?
    .map_err(verdict)?;
    if carries_own {
        return Err(verdict("the title carries HDR10+ of its own"));
    }

    // 1. RPUs, span by span, merged by presentation time.
    let mut time_base = None;
    let mut pictures: BTreeMap<i64, Option<ShotMark>> = BTreeMap::new();
    let mut start = 0.0;
    while start < duration {
        if cancel.is_cancelled() {
            return Err(transient("cancelled"));
        }
        let reads = metadata_span_reads(
            &input,
            "hevc_mp4toannexb,filter_units=pass_types=62",
            VodSourceClock::ReportedOrigin(0),
            stream,
            start,
            RPU_SPAN_SECONDS,
        );
        let listing = read(
            program,
            &reads.listing,
            runtime_cache,
            cancel,
            RPU_LISTING_MAX_BYTES,
        )
        .await
        .map_err(transient)?;
        let payloads = read(
            program,
            &reads.payloads,
            runtime_cache,
            cancel,
            RPU_PAYLOAD_MAX_BYTES,
        )
        .await
        .map_err(transient)?;
        // Parsing a span's listing and RPUs is CPU work: off the runtime.
        let (listing, span_pictures, marks) = tokio::task::spawn_blocking(move || {
            let listing = parse_rpu_listing(&String::from_utf8_lossy(&listing))?;
            let (pictures, marks) = rpu_marks(&listing, &payloads)?;
            Ok::<_, String>((listing, pictures, marks))
        })
        .await
        .map_err(|error| transient(error.to_string()))?
        .map_err(verdict)?;
        match time_base {
            None => time_base = Some(listing.time_base),
            Some(base) if base != listing.time_base && !listing.pictures.is_empty() => {
                return Err(verdict("the RPU spans disagree on the time base"));
            }
            Some(_) => {}
        }
        for (pts, mark) in span_pictures.into_iter().zip(marks) {
            let slot = pictures.entry(pts).or_insert(None);
            if slot.is_none() {
                *slot = mark;
            }
        }
        start += RPU_SPAN_SECONDS;
    }
    let time_base = time_base.ok_or_else(|| verdict("the title has no pictures"))?;
    let (pictures, marks): (Vec<i64>, Vec<Option<ShotMark>>) = pictures.into_iter().unzip();
    if marks.iter().all(Option::is_none) {
        return Err(verdict("no picture carries a readable Dolby Vision RPU"));
    }

    // 2. Pixels, streamed and folded into shots.
    let mut scan = GenerationScan::new(pictures, &marks, size);
    let spawned = crate::producer_spawn::spawn(
        program,
        &proxy_decode_args(&input, stream, size),
        crate::producer_spawn::SpawnOptions {
            runtime_cache,
            progress: crate::producer_spawn::Progress::None,
            descriptors: crate::producer_spawn::Descriptors::default(),
            env: &[],
            work: crate::process_control::ChildWork::background(ACTIVITY),
        },
    )
    .map_err(transient)?;
    let crate::producer_spawn::Spawned {
        mut child,
        child_job,
        mut stdout,
        stderr,
    } = spawned;
    let diagnostics = tokio::spawn(crate::ffmpeg::drain_diagnostics(stderr));
    let frame_bytes = scan.frame_bytes();
    let mut frame = vec![0u8; frame_bytes];
    let outcome: Result<GenerationScan, ScanError> = async move {
        loop {
            let mut filled = 0;
            while filled < frame_bytes {
                let read = tokio::select! {
                    read = tokio::time::timeout(PIXEL_READ_STALL, stdout.read(&mut frame[filled..])) => match read {
                        Ok(read) => read.map_err(|e| transient(e.to_string()))?,
                        Err(_) => return Err(transient("the pixel read stalled")),
                    },
                    _ = cancel.cancelled() => return Err(transient("cancelled")),
                };
                if read == 0 {
                    break;
                }
                filled += read;
            }
            if filled == 0 {
                return Ok(scan);
            }
            if filled < frame_bytes {
                return Err(transient("the pixel read ended inside a frame"));
            }
            let (returned_scan, returned_frame, pushed) = tokio::task::spawn_blocking(move || {
                let pushed = scan.push_frame(&frame);
                (scan, frame, pushed)
            })
            .await
            .map_err(|e| transient(e.to_string()))?;
            scan = returned_scan;
            frame = returned_frame;
            pushed.map_err(verdict)?;
        }
    }
    .await;
    if outcome.is_err() {
        let _ = child.start_kill();
    }
    let status = child.wait().await.map_err(|e| transient(e.to_string()))?;
    drop(child_job);
    let diagnostics = diagnostics.await.unwrap_or_default();
    let scan = outcome?;
    if !status.success() {
        return Err(transient(format!(
            "the pixel read exited {status}: {diagnostics}"
        )));
    }
    let shots = tokio::task::spawn_blocking(move || scan.finish())
        .await
        .map_err(|e| transient(e.to_string()))?
        .map_err(verdict)?;
    Ok((time_base, shots))
}

async fn read(
    program: &Path,
    args: &[String],
    runtime_cache: &Path,
    cancel: &tokio_util::sync::CancellationToken,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let mut command = tokio::process::Command::new(program);
    command.args(args);
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, runtime_cache);
    Ok(crate::ffmpeg::bounded_command_output_cancellable(
        command,
        RPU_READ_TIMEOUT,
        max_bytes,
        "HDR10+ generation RPU read",
        Some(cancel),
        crate::process_control::ChildWork::background(ACTIVITY),
    )
    .await?
    .stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real title with real Dolby Vision RPUs on every picture, through
    /// both reads: every shot's message is valid ST 2094-40, the shots tile
    /// the title, and the pictures' statistics are real (not empty).
    #[tokio::test]
    async fn a_dolby_vision_title_scans_into_valid_per_shot_messages() {
        use plurx_core::testfixtures;
        testfixtures::require_ffmpeg();
        let stream = testfixtures::with_dolby_vision_rpus(&testfixtures::pipe("open-gop"));
        let path = testfixtures::fixture_dir()
            .join(format!("hdr10plus-gen-dv-{}.mp4", std::process::id()));
        std::fs::write(&path, &stream).expect("fixture");
        let probe = testfixtures::run(
            std::process::Command::new(testfixtures::ffprobe())
                .args(["-v", "error", "-show_streams", "-of", "json"])
                .arg(&path),
        );
        let probe = String::from_utf8(probe).expect("utf-8 probe");
        let program = std::path::PathBuf::from(testfixtures::ffmpeg());
        let scanned = scan_title(
            &program,
            ScanTitle {
                path: &path,
                width: 640,
                height: 360,
                duration_ms: 12_000,
                probe_json: &probe,
            },
            &std::env::temp_dir(),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
        std::fs::remove_file(&path).ok();
        let (time_base, shots) = scanned.expect("the title scans");
        assert!(time_base.1 > 0);
        assert!(!shots.is_empty());
        for shot in &shots {
            assert!(plurx_core::fmp4::is_st2094_40(&shot.payload));
            assert!(shot.end_pts > shot.first_pts);
            // average_maxrgb (17 bits after 89 bits of header and MaxSCL) is
            // not zero for a lit picture: the decode reached the statistics.
            assert!(shot.payload.iter().skip(8).any(|byte| *byte != 0));
        }
        for pair in shots.windows(2) {
            assert_eq!(pair[0].end_pts, pair[1].first_pts);
        }
    }

    /// A Dolby Vision title that carries HDR10+ of its own (a hybrid) is
    /// never scanned: its own messages are what a stripped copy passes on.
    #[tokio::test]
    async fn a_title_with_hdr10plus_of_its_own_is_never_generated() {
        use plurx_core::testfixtures;
        testfixtures::require_ffmpeg();
        let own = std::fs::read(testfixtures::hdr10plus_source()).expect("HDR10+ fixture");
        let stream = testfixtures::with_dolby_vision_rpus(&own);
        let path = testfixtures::fixture_dir()
            .join(format!("hdr10plus-gen-hybrid-{}.mp4", std::process::id()));
        std::fs::write(&path, &stream).expect("fixture");
        let probe = testfixtures::run(
            std::process::Command::new(testfixtures::ffprobe())
                .args(["-v", "error", "-show_streams", "-of", "json"])
                .arg(&path),
        );
        let probe = String::from_utf8(probe).expect("utf-8 probe");
        let scanned = scan_title(
            &std::path::PathBuf::from(testfixtures::ffmpeg()),
            ScanTitle {
                path: &path,
                width: 640,
                height: 360,
                duration_ms: 12_000,
                probe_json: &probe,
            },
            &std::env::temp_dir(),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
        std::fs::remove_file(&path).ok();
        assert_eq!(
            scanned.map(|_| ()),
            Err(ScanError::Title(
                "the title carries HDR10+ of its own".into()
            ))
        );
    }

    #[test]
    fn the_video_stream_is_found_by_its_type() {
        let probe =
            r#"{"streams":[{"index":0,"codec_type":"audio"},{"index":1,"codec_type":"video"}]}"#;
        assert_eq!(video_stream_index(probe), Some(1));
        // Cover art is a video stream too, and never the title's picture.
        let cover = r#"{"streams":[{"index":0,"codec_type":"video","disposition":{"attached_pic":1}},{"index":1,"codec_type":"video","disposition":{"attached_pic":0}}]}"#;
        assert_eq!(video_stream_index(cover), Some(1));
        assert_eq!(video_stream_index(r#"{"streams":[]}"#), None);
        assert_eq!(video_stream_index("not json"), None);
    }
}
