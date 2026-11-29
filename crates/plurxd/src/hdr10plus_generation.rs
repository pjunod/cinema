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
        .find(|stream| stream["codec_type"].as_str() == Some("video"))
        .and_then(|stream| stream["index"].as_u64())
        .map(|index| index as usize)
}

/// Scan one title: its shots in the source stream's time base.
pub(crate) async fn scan_title(
    program: &Path,
    file: &MediaFile,
    probe_json: &str,
    runtime_cache: &Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<((u32, u32), Vec<GeneratedShot>), String> {
    let stream = video_stream_index(probe_json).ok_or("the probe names no video stream")?;
    let (width, height) = (
        u32::try_from(file.width.unwrap_or(0)).unwrap_or(0),
        u32::try_from(file.height.unwrap_or(0)).unwrap_or(0),
    );
    let size = proxy_size(width, height).ok_or("the title has no picture size")?;
    let duration = file
        .duration_ms
        .filter(|ms| *ms > 0)
        .ok_or("the title has no duration")? as f64
        / 1_000.0;
    let input = file.path.to_string_lossy().into_owned();

    // 1. RPUs, span by span, merged by presentation time.
    let mut time_base = None;
    let mut pictures: BTreeMap<i64, Option<ShotMark>> = BTreeMap::new();
    let mut start = 0.0;
    while start < duration {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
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
        .await?;
        let payloads = read(
            program,
            &reads.payloads,
            runtime_cache,
            cancel,
            RPU_PAYLOAD_MAX_BYTES,
        )
        .await?;
        let listing = parse_rpu_listing(&String::from_utf8_lossy(&listing))?;
        match time_base {
            None => time_base = Some(listing.time_base),
            Some(base) if base != listing.time_base && !listing.pictures.is_empty() => {
                return Err("the RPU spans disagree on the time base".into());
            }
            Some(_) => {}
        }
        let (span_pictures, marks) = rpu_marks(&listing, &payloads)?;
        for (pts, mark) in span_pictures.into_iter().zip(marks) {
            let slot = pictures.entry(pts).or_insert(None);
            if slot.is_none() {
                *slot = mark;
            }
        }
        start += RPU_SPAN_SECONDS;
    }
    let time_base = time_base.ok_or("the title has no pictures")?;
    let (pictures, marks): (Vec<i64>, Vec<Option<ShotMark>>) = pictures.into_iter().unzip();
    if marks.iter().all(Option::is_none) {
        return Err("no picture carries a readable Dolby Vision RPU".into());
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
    )?;
    let crate::producer_spawn::Spawned {
        mut child,
        child_job,
        mut stdout,
        stderr,
    } = spawned;
    let diagnostics = tokio::spawn(crate::ffmpeg::drain_diagnostics(stderr));
    let frame_bytes = scan.frame_bytes();
    let mut frame = vec![0u8; frame_bytes];
    let outcome: Result<GenerationScan, String> = async move {
        loop {
            let mut filled = 0;
            while filled < frame_bytes {
                let read = tokio::select! {
                    read = stdout.read(&mut frame[filled..]) => read.map_err(|e| e.to_string())?,
                    _ = cancel.cancelled() => return Err("cancelled".to_owned()),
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
                return Err("the pixel read ended inside a frame".into());
            }
            let (returned_scan, returned_frame, pushed) = tokio::task::spawn_blocking(move || {
                let pushed = scan.push_frame(&frame);
                (scan, frame, pushed)
            })
            .await
            .map_err(|e| e.to_string())?;
            scan = returned_scan;
            frame = returned_frame;
            pushed?;
        }
    }
    .await;
    if outcome.is_err() {
        let _ = child.start_kill();
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    drop(child_job);
    let diagnostics = diagnostics.await.unwrap_or_default();
    let scan = outcome?;
    if !status.success() {
        return Err(format!("the pixel read exited {status}: {diagnostics}"));
    }
    let shots = tokio::task::spawn_blocking(move || scan.finish())
        .await
        .map_err(|e| e.to_string())??;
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

    #[test]
    fn the_video_stream_is_found_by_its_type() {
        let probe =
            r#"{"streams":[{"index":0,"codec_type":"audio"},{"index":1,"codec_type":"video"}]}"#;
        assert_eq!(video_stream_index(probe), Some(1));
        assert_eq!(video_stream_index(r#"{"streams":[]}"#), None);
        assert_eq!(video_stream_index("not json"), None);
    }
}
