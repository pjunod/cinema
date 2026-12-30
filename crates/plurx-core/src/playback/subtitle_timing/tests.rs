#![allow(
    clippy::unwrap_used,
    reason = "Timing fixture assertions deliberately fail the test when an estimate is missing; production paths return errors."
)]
use super::*;
use SpeechSource::OriginalDialogue;

fn dialogue() -> Vec<Range<i64>> {
    let mut start = 3_000;
    (0..40)
        .map(|i| {
            start += 2_700 + (i * i * 137 + i * 971) % 6_700;
            start..start + 1_300
        })
        .collect()
}

fn spoken(cues: &[Range<i64>], rate: f64, offset: i64) -> Vec<Range<i64>> {
    cues.iter()
        .map(|cue| {
            let t = (cue.start as f64 * rate).round() as i64 + offset;
            t..t + 850
        })
        .collect()
}

#[test]
fn recovers_signed_offsets_without_inventing_drift() {
    let cues = dialogue();
    let mut timing = SubtitleTiming::new(&cues).unwrap();
    for offset in [-2_387, 0, 1_572] {
        let speech = spoken(&cues, 1.0, offset);
        let fit = timing.synchronize(OriginalDialogue, &speech).unwrap();
        assert_eq!(
            fit,
            Estimate {
                rate: 1.0,
                offset_ms: offset,
                confidence: 1.0
            }
        );
        assert_eq!(
            timing.projected().next().unwrap(),
            Some(cues[0].start + offset..cues[0].end + offset)
        );
    }
}

#[test]
fn recovers_pal_and_film_in_both_directions_with_missing_and_extra_speech() {
    let cues = dialogue();
    let mut timing = SubtitleTiming::new(&cues).unwrap();
    let film = 24_000.0 / 1_001.0;
    for rate in [25.0 / film, film / 25.0, 1.0037] {
        let mut speech = spoken(&cues, rate, 1_200);
        for (i, span) in speech.iter_mut().enumerate() {
            let jitter = [30, -65, 65, -30][i % 4];
            span.start += jitter;
        }
        speech.remove(31);
        speech.remove(8);
        speech.insert(0, 0..500);
        let fit = timing.synchronize(OriginalDialogue, &speech).unwrap();
        assert!((fit.rate - rate).abs() < 0.0003, "{fit:?}");
        assert!((fit.offset_ms - 1_200).abs() < 50, "{fit:?}");
        assert_eq!(fit.confidence, 38.0 / 40.0);
        let last = timing.projected().last().unwrap().unwrap();
        let expected = (cues.last().unwrap().end as f64 * rate).round() as i64 + 1_200;
        assert!((last.end - expected).abs() < 50);
    }
}

#[test]
fn refuses_even_a_perfect_timing_match_on_unsuitable_audio() {
    let cues = dialogue();
    let mut timing = SubtitleTiming::new(&cues).unwrap();
    for source in [
        SpeechSource::Dubbed,
        SpeechSource::Commentary,
        SpeechSource::Unknown,
    ] {
        assert_eq!(
            timing.synchronize(source, &cues),
            Err(Refusal::UnsuitableAudio)
        );
    }
    for speech in [&[][..], &[0..180_000, 180_000..360_000][..], &cues[..8]] {
        assert_eq!(
            timing.synchronize(OriginalDialogue, speech),
            Err(Refusal::InsufficientSpeech)
        );
    }
}

#[test]
fn repeated_onsets_and_different_edits_do_not_autocorrect() {
    let periodic: Vec<_> = (1..=40).map(|i| i * 4_000..i * 4_000 + 900).collect();
    let mut timing = SubtitleTiming::new(&periodic).unwrap();
    assert_eq!(
        timing.synchronize(OriginalDialogue, &periodic),
        Err(Refusal::Ambiguous)
    );

    let cues = dialogue();
    let mut timing = SubtitleTiming::new(&cues).unwrap();
    for cut in [20, 34, 37] {
        let mut speech = spoken(&cues, 1.0, 500);
        for span in &mut speech[cut..] {
            span.start += 1_800;
            span.end += 1_800;
        }
        assert_eq!(
            timing.synchronize(OriginalDialogue, &speech),
            Err(Refusal::WeakMatch)
        );
    }
    assert!(timing.synchronize(OriginalDialogue, &periodic).is_err());
}

#[test]
fn undo_recovers_clipped_cues_and_preserves_manual_trim() {
    let mut cues = dialogue();
    cues.splice(..0, [100..400, 1_500..3_500]);
    let speech = spoken(&cues[2..], 1.0, -2_000);
    let mut timing = SubtitleTiming::new(&cues).unwrap();
    timing.set_manual_ms(120).unwrap();
    timing.synchronize(OriginalDialogue, &speech).unwrap();
    timing.synchronize(OriginalDialogue, &speech).unwrap();
    assert!(timing.synchronize(OriginalDialogue, &[]).is_err());
    assert!(timing.set_manual_ms(i64::MAX).is_err());
    assert_eq!(
        timing.projected().take(2).collect::<Vec<_>>(),
        [None, Some(0..1_620)]
    );
    timing.undo_sync();
    assert_eq!(timing.projected().next(), Some(Some(220..520)));
    timing.set_manual_ms(0).unwrap();
    assert!(timing.projected().eq(cues.iter().cloned().map(Some)));
}

#[test]
fn rejects_invalid_times_and_counts_overlapping_speech_once() {
    for invalid in [0..0, -1..1, 0..i64::MAX] {
        assert!(SubtitleTiming::new(std::slice::from_ref(&invalid)).is_err());
    }
    assert!(SubtitleTiming::new(&[1..3, 0..2]).is_err());
    let cues = dialogue();
    let mut timing = SubtitleTiming::new(&cues).unwrap();
    let speech: Vec<_> = cues
        .iter()
        .flat_map(|c| [c.clone(), c.start + 100..c.start + 400])
        .collect();
    assert_eq!(
        timing
            .synchronize(OriginalDialogue, &speech)
            .unwrap()
            .confidence,
        1.0
    );
}

#[test]
fn transcript_anchors_must_cover_the_track_and_agree_across_edits() {
    let words: Vec<_> = (0..40).map(|i| format!("Scene {i} begins here")).collect();
    let cues: Vec<_> = words
        .iter()
        .enumerate()
        .map(|(i, w)| (10_000 * i as i64, w.as_str()))
        .collect();
    let repeated = vec![(0, "One more time"); 40];
    assert_eq!(
        match_transcript(OriginalDialogue, &cues, 392_000, &repeated),
        Err(Refusal::InsufficientSpeech)
    );
    assert_eq!(
        match_transcript(SpeechSource::Dubbed, &cues, 392_000, &cues),
        Err(Refusal::UnsuitableAudio)
    );
    assert_eq!(
        match_transcript(OriginalDialogue, &cues, 392_000, &cues[..16]),
        Err(Refusal::WeakMatch)
    );
    let stretch: Vec<_> = cues.iter().map(|&(t, w)| (t + t / 500, w)).collect();
    assert_eq!(
        match_transcript(OriginalDialogue, &cues, 3_600_000, &stretch),
        Err(Refusal::WeakMatch)
    );
    let mut speech = cues.clone();
    for pair in &mut speech[37..] {
        pair.0 += 3_500;
    }
    assert_eq!(
        match_transcript(OriginalDialogue, &cues, 392_000, &speech),
        Err(Refusal::WeakMatch)
    );
}

#[test]
fn precise_nonstandard_slope_is_not_rounded_to_a_film_rate() {
    let cues = dialogue();
    let speech = spoken(&cues, 1.042, -300);
    let fit = SubtitleTiming::new(&cues)
        .unwrap()
        .synchronize(OriginalDialogue, &speech)
        .unwrap();
    assert!((fit.rate - 1.042).abs() < 0.00001);
    assert_eq!(fit.offset_ms, -300);
}

#[test]
fn drift_needs_support_to_the_end_of_the_actual_cues() {
    let mut cues = dialogue();
    cues.truncate(15);
    let mut speech = spoken(&cues, 1.002, 500);
    for i in 0..=1750 {
        let start = 85_000 + 2_000 * i;
        cues.push(start..start + 1_500);
        speech.push(start + 500..start + 2_000);
    }
    let mut timing = SubtitleTiming::new(&cues).unwrap();
    assert_eq!(
        timing.synchronize(OriginalDialogue, &speech),
        Err(Refusal::WeakMatch)
    );
}

#[test]
fn distinguishes_shifted_runs_from_missing_speech_across_the_track() {
    let cues = dialogue();
    for start in [0, 19, 37] {
        let mut speech = spoken(&cues, 1.0, 500);
        for cue in &mut speech[start..start + 3] {
            cue.start += 1800;
            cue.end += 1800;
        }
        let mut timing = SubtitleTiming::new(&cues).unwrap();
        assert_eq!(
            timing.synchronize(OriginalDialogue, &speech),
            Err(Refusal::WeakMatch)
        );
        speech.drain(start..start + 3);
        let fit = timing
            .synchronize(OriginalDialogue, &speech)
            .expect("missing speech alone");
        assert_eq!(fit.offset_ms, 500);
    }
}
