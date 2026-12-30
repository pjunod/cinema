//! A recognizer may split continuous dialogue into adjacent cues, leaving
//! few pauses. Bind starts by unique opening words before fitting a clock.
use super::{fit_line, Estimate, Refusal, SpeechSource, MIN_ONSETS};
use std::collections::HashMap;

fn openings(lines: &[(i64, &str)]) -> HashMap<String, Option<i64>> {
    let mut index = HashMap::new();
    for &(start, text) in lines {
        let words: Vec<_> = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .take(3)
            .collect();
        if words.len() == 3 {
            index
                .entry(words.join(" ").to_lowercase())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(start));
        }
    }
    index
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    (values[(values.len() - 1) / 2] + values[values.len() / 2]) / 2.0
}

/// Match independent, same-language cue and speech starts (milliseconds,
/// visible text) and the latest external cue end. Ignore duplicates on
/// either side. A caller with reliable
/// pause evidence can use interval matching when too few phrases correspond.
pub fn match_transcript(
    source: SpeechSource,
    external: &[(i64, &str)],
    end_ms: i64,
    speech: &[(i64, &str)],
) -> Result<Estimate, Refusal> {
    if source != SpeechSource::OriginalDialogue {
        return Err(Refusal::UnsuitableAudio);
    }
    for lines in [external, speech] {
        if lines.len() > 100_000
            || lines.iter().any(|l| !(0..=6 * 3_600_000).contains(&l.0))
            || lines.windows(2).any(|w| w[0].0 > w[1].0)
        {
            return Err(Refusal::InvalidTimeline);
        }
    }
    if end_ms > 6 * 3_600_000 || external.last().is_some_and(|p| p.0 >= end_ms) {
        return Err(Refusal::InvalidTimeline);
    }
    let spoken = openings(speech);
    let mut pairs: Vec<_> = openings(external)
        .into_iter()
        .filter_map(|(words, start)| Some((start?, (*spoken.get(&words)?)?)))
        .collect();
    pairs.sort_unstable();
    // Several captions over the same instant are only one observation.
    pairs.dedup_by_key(|p| p.0);
    if pairs.len() < MIN_ONSETS {
        return Err(Refusal::InsufficientSpeech);
    }
    let span = pairs[pairs.len() - 1].0 - pairs[0].0;
    if span < 60_000
        || pairs.len() * 4 < external.len()
        || pairs.len() * 8 < speech.len()
        || pairs[0].0 - external[0].0 > span / 4
        || external[external.len() - 1].0 - pairs[pairs.len() - 1].0 > span / 4
    {
        return Err(Refusal::WeakMatch);
    }

    // Estimate a slope from widely separated phrases. Limit pairwise work
    // independently of movie length. The median tolerates a misheard line.
    let n = pairs.len().min(64);
    let sample: Vec<_> = (0..n)
        .map(|i| pairs[i * (pairs.len() - 1) / (n - 1)])
        .collect();
    let mut slopes = Vec::new();
    for (i, &(x, y)) in sample.iter().enumerate() {
        for &(u, v) in &sample[i + 1..] {
            if u - x >= span / 3 {
                slopes.push((v - y) as f64 / (u - x) as f64);
            }
        }
    }
    let rate = median(&mut slopes);
    let mut offsets: Vec<_> = pairs
        .iter()
        .map(|&(x, y)| y as f64 - x as f64 * rate)
        .collect();
    let offset = median(&mut offsets);
    // Recognition timestamps can be quantized to whole seconds. Fit to
    // consistent phrases, then independently check the final residuals.
    let inliers: Vec<_> = pairs
        .iter()
        .map(|&(x, y)| (x as f64, y as f64))
        .filter(|&(x, y)| (y - x * rate - offset).abs() <= 1_100.0)
        .collect();
    if inliers.len() * 5 < pairs.len() * 4 {
        return Err(Refusal::WeakMatch);
    }
    let (rate, offset_ms) = fit_line(&inliers, span)?;
    let residuals: Vec<_> = pairs
        .iter()
        .map(|&(x, y)| y as f64 - x as f64 * rate - offset_ms as f64)
        .collect();
    if residuals.windows(3).any(|window| {
        window
            .iter()
            .all(|r| r.abs() > 750.0 && (r - window[0]).abs() <= 750.0)
    }) {
        return Err(Refusal::WeakMatch);
    }
    let mut support = pairs
        .iter()
        .zip(&residuals)
        .filter_map(|(&(cue, _), &r)| (r.abs() <= 750.0).then_some(cue));
    let first = support.next().ok_or(Refusal::WeakMatch)?;
    let last = support.next_back().ok_or(Refusal::WeakMatch)?;
    super::check_extent(rate, external[0].0..end_ms, first, last)?;
    let mut hits = 0;
    for quarter in 0..4 {
        let section = &residuals[quarter * pairs.len() / 4..(quarter + 1) * pairs.len() / 4];
        let count = section.iter().filter(|r| r.abs() <= 750.0).count();
        if count * 3 < section.len() * 2 {
            return Err(Refusal::WeakMatch);
        }
        hits += count;
    }
    if hits < MIN_ONSETS || hits * 5 < pairs.len() * 4 {
        return Err(Refusal::WeakMatch);
    }
    Ok(Estimate {
        rate,
        offset_ms,
        confidence: hits as f64 / pairs.len() as f64,
    })
}
