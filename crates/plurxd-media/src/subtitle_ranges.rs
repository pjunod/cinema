//! Indexed text range eligibility and absolute WebVTT window processing.

use plurx_core::domain::MediaFile;

pub const MAX_VTT_BYTES: u64 = 8 * 1024 * 1024;

/// Only the indexed container/text combination exercised by the seek proof.
/// Other containers, downloaded tracks and bitmap streams keep their producer.
pub fn indexed_text(file: &MediaFile, ordinal: i64) -> bool {
    matches!(file.container.as_deref(), Some("mkv" | "matroska"))
        && file.subtitle_streams.iter().any(|track| {
            track.index == ordinal
                && matches!(
                    track.codec.as_str(),
                    "subrip" | "srt" | "ass" | "ssa" | "webvtt" | "text"
                )
        })
}

/// Input seeking plus copyts/start_at_zero, without output -ss, produces the
/// same absolute cue times as a full extraction on FFmpeg 5.1.9 and 8.1.2.
/// Filter preroll explicitly, retaining cues still visible at the anchor.
pub fn filter_absolute_window(bytes: &[u8], anchor: i64, end: i64) -> Result<Vec<u8>, String> {
    let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
    if !text.starts_with("WEBVTT\n") {
        return Err("invalid window header".to_owned());
    }
    let mut result = String::from("WEBVTT\n\n");
    for block in text
        .split("\n\n")
        .skip(1)
        .filter(|block| !block.trim().is_empty())
    {
        let timing = block
            .lines()
            .find(|line| line.contains(" --> "))
            .ok_or("missing cue timing")?;
        let (start, stop) = timing.split_once(" --> ").ok_or("invalid cue timing")?;
        let start = cue_timestamp(start).ok_or("invalid cue start")?;
        let stop = stop
            .split_whitespace()
            .next()
            .and_then(cue_timestamp)
            .ok_or("invalid cue end")?;
        if stop < start {
            return Err("negative cue duration".to_owned());
        }
        if stop > anchor as f64 && start < end as f64 {
            result.push_str(block.trim_end_matches('\n'));
            result.push_str("\n\n");
        }
    }
    Ok(result.into_bytes())
}

/// Reject malformed cue timestamps and responses outside the requested range.
/// `anchor` and `end` are absolute seconds and `end` includes caller slack.
/// Cues may span the anchor or extend past the end. Empty windows are valid.
pub fn valid_vtt(text: &str, anchor: i64, end: i64) -> bool {
    if text.len() as u64 > MAX_VTT_BYTES || !text.starts_with("WEBVTT\n") {
        return false;
    }
    let end = end as f64;
    for block in text
        .split("\n\n")
        .skip(1)
        .filter(|block| !block.trim().is_empty())
    {
        let mut lines = block.lines();
        let Some(first) = lines.next() else {
            return false;
        };
        let timing = if first.contains("-->") {
            first
        } else {
            let Some(line) = lines.next() else {
                return false;
            };
            line
        };
        let Some((start, stop)) = timing.split_once(" --> ") else {
            return false;
        };
        let Some(start) = cue_timestamp(start) else {
            return false;
        };
        let Some(stop) = stop.split_whitespace().next().and_then(cue_timestamp) else {
            return false;
        };
        if !start.is_finite()
            || !stop.is_finite()
            || start < 0.0
            || stop <= anchor as f64
            || start >= end
            || stop < start
        {
            return false;
        }
        if lines.next().is_none() {
            return false;
        }
    }
    true
}

fn cue_timestamp(raw: &str) -> Option<f64> {
    let fields: Vec<_> = raw.trim().split(':').collect();
    let (hours, minutes, seconds) = match fields.as_slice() {
        [minutes, seconds] => (0, *minutes, *seconds),
        [hours, minutes, seconds] => (hours.parse::<u64>().ok()?, *minutes, *seconds),
        _ => return None,
    };
    let minutes = minutes.parse::<u64>().ok()?;
    let seconds = seconds.parse::<f64>().ok()?;
    if minutes >= 60 || !seconds.is_finite() || !(0.0..60.0).contains(&seconds) {
        return None;
    }
    Some(hours as f64 * 3600.0 + minutes as f64 * 60.0 + seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_range_rejects_malformed_nonfinite_and_wrong_timeline() {
        assert!(valid_vtt(
            "WEBVTT\n\n06:40.000 --> 06:44.000\nhello\n",
            400,
            660
        ));
        assert!(valid_vtt("WEBVTT\n\n", 400, 660));
        for text in [
            "WEBVTT\n\n00:00.000 --> 00:04.000\nwrong origin\n",
            "WEBVTT\n\n06:NaN --> 06:44.000\nnonfinite\n",
            "WEBVTT\n\n00:400.000 --> 06:44.000\ninvalid seconds field\n",
            "WEBVTT\n\n06:44.000 --> 06:40.000\nnegative duration\n",
            "WEBVTT\n\nnot a cue\n",
        ] {
            assert!(!valid_vtt(text, 400, 660), "{text}");
        }
    }

    #[test]
    fn absolute_window_keeps_spanning_cue_and_sparse_first_cue() {
        let bytes = b"WEBVTT\n\n03:00.000 --> 03:40.000\nspanning\n\n07:00.000 --> 07:04.000\nsparse\n\n02:00.000 --> 02:04.000\nexpired\n\n08:00.000 --> 08:04.000\nafter\n";
        let result = filter_absolute_window(bytes, 200, 460).expect("absolute filter");
        let text = String::from_utf8(result).expect("VTT");
        assert!(text.contains("03:00.000 --> 03:40.000"));
        assert!(text.contains("07:00.000 --> 07:04.000"));
        assert!(!text.contains("expired"));
        assert!(!text.contains("after"));
        assert!(valid_vtt(&text, 200, 460));
    }
}
