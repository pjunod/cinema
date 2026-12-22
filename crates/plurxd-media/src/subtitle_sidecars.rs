//! Sidecar identity, window timing, and commands for subtitle extraction.

use std::path::{Path, PathBuf};

use plurx_core::domain::MediaFile;

use crate::media_tools::ffmpeg_bin;

pub mod flights;

/// The stable path for one source fingerprint and subtitle stream.
pub fn vtt_path(dir: &Path, file: &MediaFile, index: i64) -> PathBuf {
    dir.join(vtt_filename(file, index))
}

pub fn vtt_filename(file: &MediaFile, index: i64) -> String {
    if let Some(track) = file.downloaded_subtitle(index) {
        return stored_vtt_name(
            file.id,
            file.size,
            file.mtime,
            &stored_subtitle_digest(track),
        );
    }
    vtt_name(file.id, index, file.size, file.mtime)
}

pub fn stored_subtitle_digest(track: &plurx_core::domain::DownloadedSubtitle) -> String {
    use sha2::{Digest, Sha256};

    let mut hash = Sha256::new();
    hash.update(track.stable_id().as_bytes());
    hash.update([0]);
    if let Some((asset, generated_at_ms)) = track.transcription.as_ref().and_then(|origin| {
        Some((
            origin.progressive_asset_id.as_deref()?,
            origin.generated_at_ms,
        ))
    }) {
        hash.update(asset.as_bytes());
        hash.update(generated_at_ms.to_be_bytes());
    }
    hash.update([0]);
    hash.update(track.vtt.as_bytes());
    hex::encode(hash.finalize())
}

pub fn stored_vtt_path(
    dir: &Path,
    file_id: i64,
    size: i64,
    mtime: i64,
    digest: &str,
) -> Option<PathBuf> {
    plurx_core::store::subtitle_translation::valid_digest(digest)
        .then(|| dir.join(stored_vtt_name(file_id, size, mtime, digest)))
}

fn stored_vtt_name(file_id: i64, size: i64, mtime: i64, digest: &str) -> String {
    format!("f{file_id}-stored-{size}-{mtime}-{digest}.vtt")
}

/// Resolve a published sidecar after the source file row has been replaced by
/// a rescan. Offline packages snapshot this exact identity at request time.
pub fn vtt_path_for_identity(
    dir: &Path,
    file_id: i64,
    index: i64,
    size: i64,
    mtime: i64,
) -> PathBuf {
    dir.join(vtt_name(file_id, index, size, mtime))
}

/// The file id a sidecar in the subtitle cache belongs to, from its name:
/// embedded sidecars carry a stream ordinal, while stored VTTs carry a digest.
pub fn sidecar_file_id(name: &str) -> Option<i64> {
    let (id, rest) = name.strip_prefix('f')?.split_once('-')?;
    let track = rest.strip_prefix('s')?.bytes().next()?;
    if id.is_empty()
        || !id.bytes().all(|byte| byte.is_ascii_digit())
        || !(track.is_ascii_digit() || rest.starts_with("stored-"))
    {
        return None;
    }
    id.parse().ok()
}

pub fn vtt_name(file_id: i64, index: i64, size: i64, mtime: i64) -> String {
    format!("f{file_id}-s{index}-{size}-{mtime}.vtt")
}

/// How long one window sidecar covers, in seconds.
///
/// The size barely moves the cost — see [`windowing_is_worthwhile`] for what
/// does — so this is chosen to outlive several segment requests without being
/// so long that a viewer seeks out of it immediately.
#[cfg(test)]
pub const WINDOW_SECONDS_DEFAULT: i64 = plurx_core::store::DEFAULT_SUBTITLE_WINDOW_SECS;
/// Below this a window dies inside one AVPlayer retry cycle; above it the
/// extraction stops beating the whole-track warm on a slow source and the
/// bridge loses its point.
pub const WINDOW_SECONDS_MIN: i64 = plurx_core::store::MIN_SUBTITLE_WINDOW_SECS;
pub const WINDOW_SECONDS_MAX: i64 = plurx_core::store::MAX_SUBTITLE_WINDOW_SECS;

pub fn bounded_window_seconds(configured: i64) -> i64 {
    configured.clamp(WINDOW_SECONDS_MIN, WINDOW_SECONDS_MAX)
}

/// Extra span extracted past the window's nominal end.
///
/// A segment is served from the window its *start* lands in, but a segment
/// straddles the grid boundary whenever `demand % window` is within a segment
/// of the end — with 6-second segments and a 200-second window that is about
/// 3% of them. Without slack the tail of such a segment is outside the
/// extracted span and its cues are silently missing, and the short window
/// publishes successfully because it is not empty.
///
/// One minute covers any segment duration this server produces with room to
/// spare, and costs nothing measurable: the extraction reads from the start of
/// the container either way.
pub const WINDOW_SLACK_SECONDS: i64 = 60;

/// Rewrite window cue times to absolute source time.
///
/// **This is a no-op on every build this server ships against, and that is the
/// point.** Measured on `-i src -ss A -to B`: ffmpeg 7.0.2 and 6.1.1 both
/// return absolute cue times, and 4.4.2 returns them rebased to zero. The
/// Dockerfile installs `jellyfin-ffmpeg7` and fails the build unless it
/// carries `dovi_rpu`, which needs 7.1+, so a running fleet is always on a
/// build where the times are already absolute and this function returns its
/// input untouched.
///
/// It exists because that install is deliberately unpinned — the Dockerfile's
/// own note says "WHICH ffmpeg lands here depends on the day the image was
/// built" — and a base change would otherwise be silent and selective:
/// windows at the head of a file work under either base, so a smoke test
/// passes while every later window serves a cue-less segment logged as a
/// success. One scan of the cue lines buys immunity from that.
///
/// Detection is exact rather than heuristic. A rebased window's cues lie in
/// `[0, span)`; an absolute window's lie in `[anchor, anchor + span)`. Anchors
/// are grid multiples, so a non-zero anchor is at least one window long and
/// the two ranges cannot overlap. At anchor zero the two bases are the same
/// answer and there is nothing to decide.
///
/// `slice_webvtt` and the `media_origin_seconds` shift both work in absolute
/// source time, so this is what lets a window feed the same reader as the
/// whole-track sidecar.
pub fn normalize_window_cues(bytes: &[u8], anchor_seconds: i64) -> Vec<u8> {
    if anchor_seconds <= 0 {
        return bytes.to_vec();
    }
    let text = String::from_utf8_lossy(bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let anchor = anchor_seconds as f64;
    let already_absolute = text
        .lines()
        .filter_map(|line| line.split_once(" --> "))
        .filter_map(|(start, _)| parse_window_timestamp(start))
        .any(|start| start >= anchor);
    if already_absolute {
        return bytes.to_vec();
    }
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_end_matches('\n');
        let rewritten = trimmed.split_once(" --> ").and_then(|(start, rest)| {
            // Cue settings ride along after the end timestamp and must survive
            // untouched; only the two times move.
            let (end, settings) = match rest.split_once(' ') {
                Some((end, settings)) => (end, Some(settings)),
                None => (rest, None),
            };
            let start = parse_window_timestamp(start)? + anchor;
            let end = parse_window_timestamp(end)? + anchor;
            Some(match settings {
                Some(settings) => format!(
                    "{} --> {} {settings}",
                    format_window_timestamp(start),
                    format_window_timestamp(end)
                ),
                None => format!(
                    "{} --> {}",
                    format_window_timestamp(start),
                    format_window_timestamp(end)
                ),
            })
        });
        match rewritten {
            Some(rewritten) => {
                out.push_str(&rewritten);
                if line.ends_with('\n') {
                    out.push('\n');
                }
            }
            None => out.push_str(line),
        }
    }
    out.into_bytes()
}

fn parse_window_timestamp(raw: &str) -> Option<f64> {
    let fields: Vec<&str> = raw.trim().split(':').collect();
    let (hours, minutes, seconds) = match fields.as_slice() {
        [minutes, seconds] => (
            0.0,
            minutes.parse::<f64>().ok()?,
            seconds.parse::<f64>().ok()?,
        ),
        [hours, minutes, seconds] => (
            hours.parse::<f64>().ok()?,
            minutes.parse::<f64>().ok()?,
            seconds.parse::<f64>().ok()?,
        ),
        _ => return None,
    };
    Some(hours * 3600.0 + minutes * 60.0 + seconds)
}

fn format_window_timestamp(seconds: f64) -> String {
    let millis = (seconds.max(0.0) * 1000.0).round() as u64;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        millis / 3_600_000,
        millis / 60_000 % 60,
        millis / 1000 % 60,
        millis % 1000
    )
}

/// Snap a demand position down onto the window grid.
///
/// Requests inside one window must share a cache key or every segment starts
/// its own extraction — the grid is what makes the dedup registry able to see
/// that two requests want the same bytes.
pub fn window_anchor_seconds(position_seconds: i64, window_seconds: i64) -> i64 {
    let window = bounded_window_seconds(window_seconds);
    (position_seconds.max(0) / window) * window
}

/// Whether the whole-track extraction is going to answer this playback.
///
/// The midpoint rule below exists because a window past the midpoint reads
/// the same bytes the whole-track warm is reading, and publishes a disposable
/// result for them. That reasoning holds exactly as long as the whole-track
/// warm is alive and making progress. When it has failed, or has been running
/// longer than the window it is being compared against, "the whole track will
/// answer instead" stops being true — and then declining the window means the
/// second half of the file has no subtitles at all, for good.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WholeTrackProgress {
    /// Ready, absent, or warming. The midpoint rule's reason still holds, so
    /// past-midpoint windows stay declined.
    Healthy,
    /// The last attempt failed and its memo still stands. There is nothing
    /// left for a past-midpoint window to be redundant with.
    Stalled,
}

/// Whether extracting a window is cheaper than extracting the whole track.
///
/// Measured, not assumed. A subtitle-only extraction reads the container from
/// its start to the end of the requested span, so the cost is set by *where*
/// the window sits and barely at all by how long it is. On a one-hour MKV, a
/// 200-second window costs 7% of the file at the head, 57% at the midpoint,
/// and 101% — the whole thing — near the end.
///
/// So past the midpoint a window is strictly worse than the whole-track warm:
/// the same bytes are read and what comes back is disposable rather than
/// authoritative. Declining is not a fallback here, it is the better answer.
///
/// This is also why the bridge is at its best exactly where it is needed: the
/// defect it exists to fix is that the *first* minutes of a large file play
/// with no subtitles, and that is the 7% case.
///
/// `whole_track` is what makes the midpoint rule conditional rather than
/// absolute — see [`WholeTrackProgress`].
pub fn windowing_is_worthwhile(
    anchor_seconds: i64,
    duration_seconds: i64,
    window_seconds: i64,
    whole_track: WholeTrackProgress,
) -> bool {
    let window = bounded_window_seconds(window_seconds);
    // A file barely longer than one window has no head to bridge: the window
    // would extract effectively the whole track, concurrently with the
    // whole-track warm doing the identical scan, and publish the loser under a
    // disposable key. Require enough runtime that a window is a fraction of it.
    //
    // This first clause is unconditional. It is about the window being
    // pointless in itself, not about the whole track being better.
    if duration_seconds <= window.saturating_mul(2) {
        return false;
    }
    anchor_seconds.max(0).saturating_mul(2) < duration_seconds
        || whole_track == WholeTrackProgress::Stalled
}

pub fn vtt_window_name(
    file_id: i64,
    index: i64,
    size: i64,
    mtime: i64,
    anchor_seconds: i64,
    window_seconds: i64,
) -> String {
    // The span is in the name because a window sidecar is only valid for the
    // span it covers, and the configured length can change under a running
    // server. Two different spans are two different answers, not one answer to
    // overwrite.
    format!("f{file_id}-s{index}-{size}-{mtime}-w{anchor_seconds}-{window_seconds}.vtt")
}

pub fn vtt_window_path(
    dir: &Path,
    file: &MediaFile,
    index: i64,
    anchor_seconds: i64,
    window_seconds: i64,
) -> PathBuf {
    dir.join(vtt_window_name(
        file.id,
        index,
        file.size,
        file.mtime,
        anchor_seconds,
        bounded_window_seconds(window_seconds),
    ))
}

/// Whether a cache entry is a window sidecar rather than a whole-track one.
///
/// Keyed on the shape [`vtt_window_name`] writes — `-w{anchor}-{span}.vtt` —
/// which a whole-track name cannot produce: its own trailing field is the
/// source mtime, with no `w` prefix and one fewer separator.
pub fn is_window_name(name: &str) -> bool {
    name.strip_suffix(".vtt")
        .and_then(|stem| stem.rsplit_once('-'))
        .and_then(|(head, span)| {
            span.parse::<i64>().ok()?;
            head.rsplit_once('-')
        })
        .and_then(|(_, anchor)| anchor.strip_prefix('w'))
        .is_some_and(|anchor| anchor.parse::<i64>().is_ok())
}

pub fn whole_name_for_window(name: &str) -> Option<String> {
    if !is_window_name(name) {
        return None;
    }
    let stem = name.strip_suffix(".vtt")?;
    let (head, _) = stem.rsplit_once('-')?;
    let (whole, anchor) = head.rsplit_once('-')?;
    anchor.strip_prefix('w')?.parse::<i64>().ok()?;
    Some(format!("{whole}.vtt"))
}

/// Parse the finite source start time reported by FFprobe.
pub fn parse_source_start_seconds(text: &str) -> Option<f64> {
    Some(match text.trim() {
        "" | "N/A" => 0.0,
        value => value
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())?,
    })
}

/// The derivation's argv, apart from its input and output. Named so a test can
/// run exactly this and the `-start_at_zero` variant it must not become.
pub fn burn_derivation_args(input: &Path) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-y",
        "-copyts",
        "-f",
        "sup",
        "-i",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    args.push(input.as_os_str().to_owned());
    args.extend(
        [
            "-map",
            "0:s:0",
            "-c",
            "copy",
            "-avoid_negative_ts",
            "disabled",
            // The encoded rendition hashes the entire burn sidecar. Random
            // Matroska UIDs would invalidate a seek after cache eviction.
            "-fflags",
            "+bitexact",
            "-f",
            "matroska",
            "pipe:1",
        ]
        .into_iter()
        .map(Into::into),
    );
    args
}

/// Extract a playback text window. Indexed Matroska seeks skip preceding
/// clusters. Copy timestamps without output -ss keeps one absolute timeline
/// on both old and new FFmpeg; Rust filters preroll without rebasing cues.
/// Shared window argv; the caller supplies its held input and owns the child.
pub fn window_command(
    input: &Path,
    index: i64,
    anchor_seconds: i64,
    end: i64,
    indexed: bool,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(ffmpeg_bin());
    command.args(["-hide_banner", "-loglevel", "error"]);
    if indexed {
        command.args([
            "-copyts",
            "-start_at_zero",
            "-ss",
            &anchor_seconds.saturating_sub(60).max(0).to_string(),
        ]);
    }
    command.arg("-i").arg(input);
    // Output -ss rebases subtitles on FFmpeg 5 but not 8. With copyts and
    // no output seek both emit the full-extraction timeline, even when the
    // first cue is sparse or the container starts at a nonzero timestamp.
    if !indexed {
        command.args(["-ss", &anchor_seconds.to_string()]);
    }
    command
        .args([
            "-to",
            &end.to_string(),
            "-map",
            &format!("0:s:{index}"),
            "-f",
            "webvtt",
        ])
        .arg("pipe:1")
        .stdin(std::process::Stdio::null())
        // Same reason as the whole-track extractor: the bound is a kill, not
        // merely a stopped wait, or a wedged ffmpeg keeps the stalled mount
        // open after the future is dropped.
        .kill_on_drop(true);
    command
}

/// Conversion argv for a cue-index subset, shared by Local and Source owners.
pub fn sparse_window_command(
    input: &Path,
    input_args: &[String],
    index: i64,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(ffmpeg_bin());
    command
        .args(["-hide_banner", "-loglevel", "error"])
        .args(input_args)
        .arg("-i")
        .arg(input)
        .args(["-map", &format!("0:s:{index}"), "-f", "webvtt"])
        .arg("pipe:1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    command
}

#[cfg(test)]
mod tests {
    /// The measurement this rule exists for, kept where it can be checked.
    ///
    /// A subtitle-only extraction reads the container from its start to the
    /// end of the requested span, so cost tracks the window's *position*, not
    /// its length. Measured on a one-hour MKV with a 200-second window:
    /// 7% of the file at the head, 23% at ten minutes, 57% at the midpoint,
    /// 90% at fifty minutes, and 101% — the whole file, the same as extracting
    /// the whole track — near the end.
    ///
    /// Half is therefore where a window stops paying for itself, and past it
    /// the whole-track warm is strictly better: same bytes, authoritative
    /// result instead of a disposable one.
    #[test]
    fn a_window_is_declined_once_it_costs_what_the_whole_track_costs() {
        const HEALTHY: super::WholeTrackProgress = super::WholeTrackProgress::Healthy;
        let hour = 3_600;
        let w = super::WINDOW_SECONDS_DEFAULT;
        assert!(super::windowing_is_worthwhile(0, hour, w, HEALTHY));
        assert!(super::windowing_is_worthwhile(600, hour, w, HEALTHY));
        assert!(super::windowing_is_worthwhile(1_799, hour, w, HEALTHY));
        // The midpoint is where the measured cost reaches the whole track's
        // neighbourhood; at and past it, decline.
        assert!(!super::windowing_is_worthwhile(1_800, hour, w, HEALTHY));
        assert!(!super::windowing_is_worthwhile(3_000, hour, w, HEALTHY));
        assert!(!super::windowing_is_worthwhile(3_600, hour, w, HEALTHY));
        // A duration we do not know is not a duration of zero: there is no
        // midpoint to compare against, so there is no saving to claim.
        assert!(!super::windowing_is_worthwhile(0, 0, w, HEALTHY));
        assert!(!super::windowing_is_worthwhile(10, -1, w, HEALTHY));
        // A file barely longer than one window has no head to bridge — the
        // window would extract the whole track alongside the warm doing the
        // same scan, and publish the loser under a disposable key.
        assert!(!super::windowing_is_worthwhile(0, w, w, HEALTHY));
        assert!(!super::windowing_is_worthwhile(0, w * 2, w, HEALTHY));
        assert!(super::windowing_is_worthwhile(0, w * 2 + 1, w, HEALTHY));
        // A position before the file is a client bug. It is clamped rather
        // than trusted, in both the grid and the warmer, so neither a negative
        // filename nor a negative `-ss` can be produced.
        assert_eq!(super::window_anchor_seconds(-500, w), 0);

        // The midpoint rule's reason is that the whole-track warm reads the
        // same bytes and publishes the authoritative answer. When that warm
        // has failed, or has been grinding for longer than the window it is
        // being compared against, there is nothing left to be redundant with
        // — and declining means the back half of the film never gets
        // subtitles at all.
        let stalled = super::WholeTrackProgress::Stalled;
        assert!(super::windowing_is_worthwhile(1_800, hour, w, stalled));
        assert!(super::windowing_is_worthwhile(3_000, hour, w, stalled));
        // The other clause is not about the whole track and stays absolute: a
        // file barely longer than one window has no head to bridge however
        // the whole-track warm is doing.
        assert!(!super::windowing_is_worthwhile(0, w * 2, w, stalled));
        assert!(!super::windowing_is_worthwhile(0, 0, w, stalled));
    }

    /// The base of a windowed extraction depends on the ffmpeg build, and the
    /// build is deliberately unpinned.
    ///
    /// Measured on `-i src -ss A -to B`: ffmpeg 7.0.2 and 6.1.1 return
    /// absolute cue times, 4.4.2 returns them rebased to zero. The fleet runs
    /// 7.1+ — the Dockerfile fails the build without `dovi_rpu` — so the
    /// shipped path is the absolute one and normalization is a no-op there.
    /// Two reviewers measuring on different builds reached opposite
    /// conclusions, which is why the code no longer depends on either.
    ///
    /// Detection is exact rather than heuristic: anchors are grid multiples,
    /// so a non-zero anchor is at least one window long, and a rebased
    /// window's cues in `[0, span)` cannot overlap an absolute window's in
    /// `[anchor, anchor + span)`.
    #[test]
    fn a_window_is_normalized_to_absolute_time_whatever_ffmpeg_emitted() {
        let rebased = b"WEBVTT\n\n00:00:10.000 --> 00:00:12.000\nfirst\n\n00:00:50.000 --> 00:00:52.000\nsecond\n";
        let absolute = b"WEBVTT\n\n00:03:30.000 --> 00:03:32.000\nfirst\n\n00:04:10.000 --> 00:04:12.000\nsecond\n";

        // A rebased window at anchor 200 is shifted onto the source clock.
        assert_eq!(
            super::normalize_window_cues(rebased, 200),
            absolute.to_vec(),
            "a rebased window must be shifted by its anchor"
        );
        // An absolute window is already right and must not be shifted twice —
        // the failure that would produce is invisible, because the result is
        // still well-formed WebVTT.
        assert_eq!(
            super::normalize_window_cues(absolute, 200),
            absolute.to_vec(),
            "an absolute window must be left alone"
        );
        // At anchor zero the two bases are the same answer.
        assert_eq!(super::normalize_window_cues(rebased, 0), rebased.to_vec());

        // Cue settings ride after the end timestamp and must survive.
        let styled = b"WEBVTT\n\n00:00:10.000 --> 00:00:12.000 line:90% align:center\nx\n";
        let shifted = super::normalize_window_cues(styled, 200);
        let shifted = String::from_utf8(shifted).expect("utf8");
        assert!(
            shifted.contains("00:03:30.000 --> 00:03:32.000 line:90% align:center"),
            "settings must survive the shift: {shifted}"
        );

        // A window with no cues at all is not evidence of either base, and
        // must not be corrupted on the way through.
        assert_eq!(
            super::normalize_window_cues(b"WEBVTT\n\n", 200),
            b"WEBVTT\n\n".to_vec()
        );
    }

    /// Requests inside one window must share a cache key, or every segment
    /// request starts its own extraction and the dedup registry never sees
    /// that two of them want the same bytes.
    #[test]
    fn demand_positions_inside_one_window_share_an_anchor() {
        assert_eq!(super::window_anchor_seconds(0, 200), 0);
        assert_eq!(super::window_anchor_seconds(199, 200), 0);
        assert_eq!(super::window_anchor_seconds(200, 200), 200);
        assert_eq!(super::window_anchor_seconds(399, 200), 200);
        assert_eq!(super::window_anchor_seconds(1_000, 200), 1_000);
        // The configured length is clamped before it is used as a grid, so a
        // nonsense setting cannot produce a nonsense anchor or a divide by
        // zero.
        assert_eq!(super::bounded_window_seconds(0), super::WINDOW_SECONDS_MIN);
        assert_eq!(
            super::bounded_window_seconds(100_000),
            super::WINDOW_SECONDS_MAX
        );
        assert_eq!(super::window_anchor_seconds(100, 0), 90);
        assert_eq!(super::bounded_window_seconds(200), 200);
    }

    #[test]
    fn cache_key_changes_with_source_identity_and_track() {
        use super::vtt_name;

        let first = vtt_name(42, 2, 1_000, 200);
        assert_eq!(first, "f42-s2-1000-200.vtt");
        assert_ne!(first, vtt_name(42, 3, 1_000, 200));
        assert_ne!(first, vtt_name(42, 2, 1_000, 201));
    }
}
