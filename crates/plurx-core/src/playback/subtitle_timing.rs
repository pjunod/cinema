//! Match external subtitle cues to independent speech intervals in media time.
//! This is a whole-track analysis, off the playback path. The caller supplies
//! speech activity from the same edition and selected audio, never subtitle text.
//! A different edit needs its own analysis, not a piecewise automatic repair.

use std::ops::Range;

const MAX_OFFSET_MS: i64 = 15_000;
const MAX_DRIFT: f64 = 0.05;
const MIN_PAUSE_MS: i64 = 1_000;
const TOLERANCE_MS: i64 = 350;
const MIN_ONSETS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechSource {
    OriginalDialogue,
    Dubbed,
    Commentary,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    UnsuitableAudio,
    InvalidTimeline,
    InsufficientSpeech,
    WeakMatch,
    Ambiguous,
}

/// media_ms = cue_ms * rate + offset_ms. Positive offsets delay subtitles.
/// Confidence is the fraction of distinct onsets supported on *both* tracks
/// (the smaller of precision and recall), not a probability.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    pub rate: f64,
    pub offset_ms: i64,
    pub confidence: f64,
}

/// A non-destructive timing view. Each projection reads the original cues,
/// including those temporarily outside the visible timeline.
#[derive(Debug)]
pub struct SubtitleTiming<'a> {
    original: &'a [Range<i64>],
    automatic: Option<Estimate>,
    manual_ms: i64,
}

impl<'a> SubtitleTiming<'a> {
    pub fn new(original: &'a [Range<i64>]) -> Result<Self, Refusal> {
        validate(original)?;
        Ok(Self {
            original,
            automatic: None,
            manual_ms: 0,
        })
    }

    /// A refused match leaves the previous selection and manual trim intact.
    /// Call on a fresh view when switching source tracks or editions.
    pub fn synchronize(
        &mut self,
        source: SpeechSource,
        speech: &[Range<i64>],
    ) -> Result<Estimate, Refusal> {
        if source != SpeechSource::OriginalDialogue {
            return Err(Refusal::UnsuitableAudio);
        }
        validate(speech)?;
        let estimate = estimate(&onsets(self.original), &onsets(speech))?;
        self.automatic = Some(estimate);
        Ok(estimate)
    }

    /// Absolute additional delay, independent of any automatic correction.
    pub fn set_manual_ms(&mut self, delay: i64) -> Result<(), Refusal> {
        if !(-MAX_OFFSET_MS..=MAX_OFFSET_MS).contains(&delay) {
            return Err(Refusal::InvalidTimeline);
        }
        self.manual_ms = delay;
        Ok(())
    }

    pub fn undo_sync(&mut self) {
        self.automatic = None;
    }

    /// One entry per original cue so text, identifiers and settings stay
    /// attached by index. None means the cue is wholly before time zero.
    pub fn projected(&self) -> impl Iterator<Item = Option<Range<i64>>> + '_ {
        let time = |ms: i64| {
            let aligned = self.automatic.map_or(ms, |fit| {
                (ms as f64 * fit.rate).round() as i64 + fit.offset_ms
            });
            (aligned + self.manual_ms).max(0)
        };
        self.original.iter().map(move |cue| {
            let visible = time(cue.start)..time(cue.end);
            (!visible.is_empty()).then_some(visible)
        })
    }
}

fn validate(spans: &[Range<i64>]) -> Result<(), Refusal> {
    // Bound both analysis work and timestamp arithmetic. Overlap is legal.
    if spans.len() > 100_000
        || spans
            .iter()
            .any(|s| s.start < 0 || s.is_empty() || s.end > 6 * 3_600_000)
        || spans.windows(2).any(|pair| pair[0].start > pair[1].start)
    {
        return Err(Refusal::InvalidTimeline);
    }
    Ok(())
}

// A fresh start after a pause is more transferable than a cue end. Readers
// need extra time and speech detectors split a sentence differently.
fn onsets(spans: &[Range<i64>]) -> Vec<i64> {
    let mut starts = Vec::new();
    let mut end = -MIN_PAUSE_MS;
    for span in spans {
        if span.start - end >= MIN_PAUSE_MS {
            starts.push(span.start);
        }
        end = end.max(span.end);
    }
    starts
}

#[derive(Clone, Copy)]
struct Peak {
    rate: f64,
    offset: i64,
    votes: usize,
    distance: usize,
}

// Sample across the track, voting for the offset at each trial rate. Step
// rates by 200 ms at the last onset, so the nearest trial misses by at most
// 100 ms anywhere. A pause exceeds two matching windows, hence an onset
// cannot vote twice for one candidate or be reused by two subtitle starts.
fn search(cues: &[i64], speech: &[i64]) -> Result<Peak, Refusal> {
    const BIN: i64 = 100;
    const WIDTH: usize = (2 * TOLERANCE_MS / BIN) as usize;
    const BINS: usize = (2 * MAX_OFFSET_MS / BIN + 1) as usize;
    let count = cues.len().min(64);
    let sample: Vec<_> = (0..count)
        .map(|i| cues[i * (cues.len() - 1) / (count - 1)])
        .collect();
    let last = cues[cues.len() - 1];
    let steps = (MAX_DRIFT * last as f64 / 200.0).ceil() as i64;
    let mut peaks = Vec::new();
    for step in -steps..=steps {
        let rate = 1.0 + MAX_DRIFT * step as f64 / steps as f64;
        let mut bins = [0usize; BINS + WIDTH - 1];
        for &cue in &sample {
            let predicted = (cue as f64 * rate).round() as i64;
            let low = predicted - MAX_OFFSET_MS - TOLERANCE_MS;
            let start = speech.partition_point(|&t| t < low);
            for &time in &speech[start..] {
                let index = ((time - low) / BIN) as usize;
                if index >= bins.len() {
                    break;
                }
                bins[index] += 1;
            }
        }
        let mut votes = bins[..WIDTH - 1].iter().sum::<usize>();
        for i in 0..BINS {
            votes += bins[i + WIDTH - 1];
            if votes * 10 >= count * 7 {
                peaks.push(Peak {
                    rate,
                    offset: i as i64 * BIN - MAX_OFFSET_MS,
                    votes,
                    // Among equal counts prefer the center of a peak. Its
                    // outer cells can look like rival rates on a long track.
                    distance: bins[i..i + WIDTH]
                        .iter()
                        .enumerate()
                        .map(|(j, hits)| j.abs_diff(WIDTH / 2) * hits)
                        .sum(),
                });
            }
            votes -= bins[i];
        }
    }
    let best = *peaks
        .iter()
        .max_by_key(|p| (p.votes, std::cmp::Reverse(p.distance)))
        .ok_or(Refusal::WeakMatch)?;
    // Neighboring grid cells describe the same alignment. A near tie that
    // moves either end materially is a competing alignment (e.g. repetition).
    if peaks.iter().any(|p| {
        let delta = (p.offset - best.offset) as f64;
        p.votes * 10 >= best.votes * 9
            && [cues[0], last].iter().any(|&t| {
                (delta + (p.rate - best.rate) * t as f64).abs() > 2.0 * TOLERANCE_MS as f64
            })
    }) {
        return Err(Refusal::Ambiguous);
    }
    Ok(best)
}

fn matching_start(speech: &[i64], predicted: i64) -> Option<i64> {
    let i = speech.partition_point(|&t| t < predicted - TOLERANCE_MS);
    speech
        .get(i)
        .copied()
        .filter(|&t| t <= predicted + TOLERANCE_MS)
}

fn estimate(cues: &[i64], speech: &[i64]) -> Result<Estimate, Refusal> {
    if cues.len().min(speech.len()) < MIN_ONSETS || cues[cues.len() - 1] - cues[0] < 60_000 {
        return Err(Refusal::InsufficientSpeech);
    }
    let total = cues.len().max(speech.len());
    if cues.len().min(speech.len()) * 5 < total * 4 {
        return Err(Refusal::WeakMatch);
    }
    let peak = search(cues, speech)?;

    // Fit the line only to inliers, centered to avoid losing precision on
    // tracks with a long opening silence. Do not extrapolate tiny apparent
    // drift from subtitle lead/lag jitter.
    let pairs: Vec<_> = cues
        .iter()
        .filter_map(|&cue| {
            let predicted = (cue as f64 * peak.rate).round() as i64 + peak.offset;
            matching_start(speech, predicted).map(|t| (cue as f64, t as f64))
        })
        .collect();
    if pairs.len() * 10 < total * 7 {
        return Err(Refusal::WeakMatch);
    }
    let x = pairs.iter().map(|p| p.0).sum::<f64>() / pairs.len() as f64;
    let y = pairs.iter().map(|p| p.1).sum::<f64>() / pairs.len() as f64;
    let variance = pairs.iter().map(|p| (p.0 - x).powi(2)).sum::<f64>();
    let covariance = pairs.iter().map(|p| (p.0 - x) * (p.1 - y)).sum::<f64>();
    let mut rate = covariance / variance;
    if (rate - 1.0).abs() * ((cues[cues.len() - 1] - cues[0]) as f64) < 100.0 {
        rate = 1.0;
    }
    let offset_ms = (y - rate * x).round() as i64;
    if !(1.0 - MAX_DRIFT..=1.0 + MAX_DRIFT).contains(&rate) || offset_ms.abs() > MAX_OFFSET_MS {
        return Err(Refusal::WeakMatch);
    }

    // Require support throughout the track, including both ends. A high
    // overall score can hide an inserted scene or different closing edit.
    let mut matched = 0;
    for quarter in 0..4 {
        let section = &cues[quarter * cues.len() / 4..(quarter + 1) * cues.len() / 4];
        let hits = section
            .iter()
            .filter(|&&cue| {
                matching_start(speech, (cue as f64 * rate).round() as i64 + offset_ms).is_some()
            })
            .count();
        if hits * 3 < section.len() * 2 {
            return Err(Refusal::WeakMatch);
        }
        matched += hits;
    }
    let confidence = matched as f64 / total as f64;
    if confidence < 0.8 {
        return Err(Refusal::WeakMatch);
    }
    Ok(Estimate {
        rate,
        offset_ms,
        confidence,
    })
}

#[cfg(test)]
mod tests;
