//! Read-only preview. The speech source is an existing transcription of
//! this file's selected audio. No generation, provider call or shared write.
use super::{timestamp, ApiError, MediaFile};
use plurx_core::playback::subtitle_timing::{
    match_transcript, Refusal, SpeechSource, SubtitleTiming,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::ops::Range;
use tokio::sync::Semaphore;

pub(super) async fn preview(
    file: MediaFile,
    index: i64,
    track: String,
    audio: i64,
) -> Result<Value, ApiError> {
    // Never queue an unbounded set of whole-track analyses on async workers.
    static SLOTS: Semaphore = Semaphore::const_new(2);
    let permit = SLOTS.try_acquire().map_err(|_| {
        ApiError::ServiceUnavailable("Subtitle timing is busy. Try again shortly.".into())
    })?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        analyze(&file, index, &track, audio)
    })
    .await
    .map_err(|_| ApiError::Internal("Subtitle timing worker failed".into()))?
}

struct Lines<'a> {
    spans: Vec<Range<i64>>,
    starts: Vec<(i64, &'a str)>,
}

fn lines(vtt: &str) -> Result<Lines<'_>, ApiError> {
    let invalid = || ApiError::BadRequest("No usable subtitle timing in this track".into());
    let mut spans = Vec::new();
    let mut starts = Vec::new();
    // Consecutive blank lines are legal between cues. A third newline
    // must not turn an optional cue ID into the timestamp line.
    for block in vtt.split("\n\n") {
        let block = block.trim_start_matches('\n');
        let mut rows = block.lines();
        let Some(first) = rows.next() else { continue };
        if first.starts_with("WEBVTT")
            || first.starts_with("NOTE")
            || matches!(first, "STYLE" | "REGION")
        {
            continue;
        }
        let times = if first.contains(" --> ") {
            first
        } else {
            rows.next().ok_or_else(invalid)?
        };
        let (start, rest) = times.split_once(" --> ").ok_or_else(invalid)?;
        let start = timestamp(start).ok_or_else(invalid)?;
        let end = rest
            .split_whitespace()
            .next()
            .and_then(timestamp)
            .ok_or_else(invalid)?;
        let (_, text) = block.split_once(times).ok_or_else(invalid)?;
        if text.trim().is_empty() || text.trim().eq_ignore_ascii_case("[BLANK_AUDIO]") {
            continue;
        }
        spans.push(start..end);
        starts.push((start, text.trim()));
    }
    SubtitleTiming::new(&spans).map_err(|_| invalid())?;
    Ok(Lines { spans, starts })
}

fn analyze(file: &MediaFile, index: i64, track: &str, audio: i64) -> Result<Value, ApiError> {
    let caption = file
        .downloaded_subtitle(index)
        .filter(|t| {
            !t.is_ai()
                && t.stable_id() == track
                && t.source_size == file.size
                && t.source_mtime == file.mtime
        })
        .ok_or_else(|| ApiError::Conflict("Reload the external subtitle track".into()))?;
    let stream = file
        .audio_streams
        .iter()
        .find(|s| s.index == audio)
        .ok_or(ApiError::NotFound("selected audio track"))?;
    let title = stream.title.as_deref().unwrap_or_default().to_lowercase();
    if caption.forced
        || stream.commentary
        || stream.descriptions
        || title.contains("commentary")
        || title.contains("audio description")
        || title
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| matches!(w, "dub" | "dubbed" | "dubbing"))
    {
        return Err(ApiError::BadRequest(
            "Choose full subtitles and original dialogue".into(),
        ));
    }
    let reference = file.downloaded_subtitles.iter()
        .filter(|t| t.source_size == file.size && t.source_mtime == file.mtime
            && !t.vtt.is_empty() && t.text_translation.is_none())
        .filter_map(|t| t.transcription.as_ref().filter(|origin| origin.audio_index == audio)
            .map(|origin| (origin.generated_at_ms, t)))
        .max_by_key(|(time, _)| *time)
        .map(|(_,t)| t)
        .ok_or_else(|| ApiError::BadRequest("No saved speech transcript for this audio. Generate captions from the audio first.".into()))?;
    let normalize = |text: &str| {
        text.contains('\r')
            .then(|| text.replace("\r\n", "\n").replace('\r', "\n"))
    };
    let provider_vtt = normalize(&caption.vtt);
    let speech_vtt = normalize(&reference.vtt);
    let cues = lines(provider_vtt.as_deref().unwrap_or(&caption.vtt))?;
    let speech = lines(speech_vtt.as_deref().unwrap_or(&reference.vtt))?;
    let source = SpeechSource::OriginalDialogue;
    let end = cues
        .spans
        .iter()
        .map(|span| span.end)
        .max()
        .unwrap_or_default();
    let fit = match match_transcript(source, &cues.starts, end, &speech.starts) {
        // Translated captions rarely share words. Only try independent pauses
        // when phrases are absent, never to override contradictory evidence.
        Err(Refusal::InsufficientSpeech) => SubtitleTiming::new(&cues.spans)
            .and_then(|mut timing| timing.synchronize(source, &speech.spans)),
        other => other,
    }
    .map_err(|_| {
        ApiError::BadRequest("No confident speech match. Use manual timing instead.".into())
    })?;
    Ok(
        json!({"track_id":track, "audio_index":audio, "offset_ms":fit.offset_ms,
        "vtt_sha256": hex::encode(Sha256::digest(caption.vtt.as_bytes())),
        "rate":fit.rate, "confidence":fit.confidence}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use plurx_core::domain::{DownloadedSubtitle, SubtitleStream, SubtitleTranscription};

    fn film() -> MediaFile {
        // Publisher subtitles and independent speech recognition of Tears of
        // Steel. Attribution and provenance in tests/fixtures/subtitle-recognition.
        let publisher = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/subtitle-recognition/TOS-en.srt"
        ));
        let raw = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/subtitle-recognition/base-film.raw.vtt"
        ));
        let mut file = plurx_core::testfixtures::hevc_media_file("film.mov".into());
        file.audio_streams[0].index = 0;
        file.duration_ms = Some(734_093);
        file.subtitle_streams = (0..2)
            .map(|index| SubtitleStream {
                index,
                ..Default::default()
            })
            .collect();
        let provider = DownloadedSubtitle {
            source_size: file.size,
            source_mtime: file.mtime,
            provider_file_id: 71,
            transcription: None,
            text_translation: None,
            language: "en".into(),
            title: "Publisher".into(),
            hearing_impaired: false,
            forced: false,
            vtt: format!(
                "WEBVTT\n\n{}",
                publisher
                    .lines()
                    .map(|line| if line.contains(" --> ") {
                        line.replace(',', ".")
                    } else {
                        line.to_string()
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        };
        let transcript = DownloadedSubtitle {
            provider_file_id: 0,
            vtt: raw.into(),
            transcription: Some(SubtitleTranscription {
                audio_index: 0,
                artifact_key: "original".into(),
                model_sha256: String::new(),
                pipeline_digest: String::new(),
                adapter: String::new(),
                generated_at_ms: 1,
                progressive_asset_id: None,
                execution: None,
            }),
            ..provider.clone()
        };
        file.downloaded_subtitles = vec![provider, transcript];
        file
    }

    #[tokio::test]
    async fn real_film_preview_matches_publisher_to_independent_speech() {
        let file = film();
        let result = preview(file.clone(), 0, "provider:71".into(), 0)
            .await
            .expect("real transcript and publisher track");
        assert_eq!(result["track_id"], "provider:71");
        assert_eq!(result["audio_index"], 0);
        assert_eq!(result["rate"], 1.0);
        assert_eq!(
            result["vtt_sha256"],
            hex::encode(Sha256::digest(file.downloaded_subtitles[0].vtt.as_bytes()))
        );
        assert!(
            result["offset_ms"].as_i64().expect("offset").abs() < 250,
            "{result}"
        );
        assert!(result["confidence"].as_f64().expect("confidence") > 0.9);
        let mut crlf = file.clone();
        for track in &mut crlf.downloaded_subtitles {
            track.vtt = track.vtt.replace('\n', "\r\n");
        }
        let windows = analyze(&crlf, 0, "provider:71", 0).expect("CRLF track");
        assert_eq!(windows["offset_ms"], result["offset_ms"]);
        assert_ne!(windows["vtt_sha256"], result["vtt_sha256"]);
        let cues = lines(&file.downloaded_subtitles[0].vtt).expect("fixture VTT");
        let speech = lines(&file.downloaded_subtitles[1].vtt).expect("fixture VTT");
        let pal_to_film = 25.0 * 1_001.0 / 24_000.0;
        for rate in [pal_to_film, 1.0 / pal_to_film] {
            let shifted: Vec<_> = cues
                .starts
                .iter()
                .map(|&(ms, text)| (((ms as f64 - 2_000.0) / rate).round() as i64, text))
                .collect();
            let fit = match_transcript(
                SpeechSource::OriginalDialogue,
                &shifted,
                (565_000.0 / rate).round() as i64,
                &speech.starts,
            )
            .expect("known rate conversion");
            assert!((fit.rate - rate).abs() < 0.00001, "{fit:?}");
            assert!((fit.offset_ms - 2_000).abs() < 200, "{fit:?}");
        }
    }

    #[test]
    fn preview_rejects_moved_or_stale_tracks_and_non_dialogue() {
        let mut file = film();
        let check = |file: &MediaFile| analyze(file, 0, "provider:71", 0);
        assert!(analyze(&file, 1, "provider:71", 0).is_err());
        assert!(analyze(&file, 0, "provider:77", 0).is_err());
        assert!(analyze(&file, 0, "provider:71", 1).is_err());
        file.audio_streams[0].commentary = true;
        assert!(check(&file).is_err());
        file.audio_streams[0].commentary = false;
        file.audio_streams[0].title = Some("Dubbed audio".into());
        assert!(check(&file).is_err());
        file.audio_streams[0].title = None;
        file.downloaded_subtitles[1]
            .transcription
            .as_mut()
            .expect("transcription")
            .audio_index = 1;
        assert!(check(&file).is_err());
        file.downloaded_subtitles[1]
            .transcription
            .as_mut()
            .expect("transcription")
            .audio_index = 0;
        file.downloaded_subtitles[1].source_mtime += 1;
        assert!(check(&file).is_err());
        file.downloaded_subtitles[1].source_mtime = file.mtime;
        file.downloaded_subtitles[0].source_size += 1;
        assert!(check(&file).is_err());
    }
}
