//! The quick F+ fit: a whole title's curves from its random-access pictures
//! (`docs/streaming/FEL-RPU-REFIT-QUICK.md`).
//!
//! `segment_decode_render --refit-stats … --sparse` reads every coded
//! picture's scene flag, so the scenes are the full fit's, but decodes only
//! the pictures that need no other picture (the *sampled* pictures) and every
//! picture of a few *validation intervals* between them. [`fit`] solves each
//! scene from its sampled pictures and decides the title from the validation
//! intervals, which no curve was fitted to.
//!
//! A quick table is an ordinary table of its own [`QUICK_FIT_VERSION`]. The
//! full fit still runs and replaces it. It is stricter than the full fit
//! where it sees less:
//! - a scene serves curves only when every guard of the full fit passes, and
//!   each sampled picture passes the held-out rule alone;
//! - the title serves curves only when the 95% lower bound of its gain on
//!   the validation intervals reaches [`MIN_TITLE_GAIN`], no validated scene
//!   does worse than identity, and hardly any fails the held-out rule.
//!
//! Otherwise the table says why and serves identity, and the title waits for
//! its full fit, whose own verdict it never takes.
use super::dv_refit::{
    held_out_verdict, helper_line, time_base_valid, RefitCurves, RefitStats, FIT_VERSION,
    MIN_SCENE_FRAMES,
};
use super::dv_refit_title::{
    bounded_reason, curve_digest, empty_digest, quantised, DigestScene, RefitSource, MIN_TITLE_GAIN,
};
use crate::store::dv_refit_jobs::{RefitSceneRow, RefitTitle, RefitVerdict, MAX_SCENES};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, VecDeque},
    io::BufRead,
};

/// The quick fit's method: what is sampled, how a scene is judged and how
/// the title is. The curves have the full method's form, so serving applies
/// them the same way.
pub const QUICK_FIT_VERSION: &str = "dv-refit-quick-v1-mmr12";

/// The fit version whose table this method's never replaces, if any.
pub fn outranked_by(fit_version: &str) -> Option<&'static str> {
    (fit_version == QUICK_FIT_VERSION).then_some(FIT_VERSION)
}

/// Fewer validation intervals than this measure no title.
pub const MIN_VALIDATED_INTERVALS: usize = 40;
/// The intervals must weigh like at least this many equal ones ((Σe)²/Σe²
/// over their identity error): a gain that rests on a few is not the title's.
pub const MIN_EFFECTIVE_INTERVALS: f64 = 20.0;
/// Far past any title, so frame sums cannot overflow.
const MAX_FRAMES: u64 = 1 << 32;
/// One-sided 95% normal quantile.
const LOWER_BOUND_Z: f64 = 1.645;
/// At most this share of the validated scenes may fail the held-out rule.
/// Each that does keeps identity; more says the unvalidated ones may too.
pub const MAX_FAILED_SCENES: f64 = 0.02;
/// Statistics of one scene's sampled pictures, and of its validation pieces,
/// held at a time: 58 KB each. Scenes with more, which a real cut list never
/// has, keep identity.
const MAX_HELD: usize = 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Picture {
    #[serde(rename = "kind")]
    _kind: String,
    frame: u64,
    held_out: RefitStats,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Validation {
    #[serde(rename = "kind")]
    _kind: String,
    interval: u64,
    first_frame: u64,
    pictures: u64,
    held_out: RefitStats,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scene {
    #[serde(rename = "kind")]
    _kind: String,
    first_frame: u64,
    frames: u64,
    first_pts: i64,
    end_pts: i64,
    time_base: String,
    rpu_scene_frames: Vec<u64>,
    fit: RefitStats,
    held_out: RefitStats,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Summary {
    #[serde(rename = "kind")]
    _kind: String,
    frames: u64,
    scenes: u64,
    rpu_scenes: u64,
    median_scene_frames: f64,
    degenerate: bool,
    sampled: u64,
    intervals: u64,
    stride: u64,
    validated_intervals: u64,
    first_pts: i64,
    end_pts: i64,
    time_base: String,
}

/// One validation interval's held-out error: identity's, and the curves'.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct IntervalError {
    identity: f64,
    served: f64,
}

/// The title's gain on its validation intervals and that gain's lower bound,
/// or why they cannot give one. The gain is one ratio of sums over intervals
/// whose pictures resemble each other, so its spread is taken by leaving out
/// one interval at a time (the jackknife), not from pictures or samples.
fn gain_bound(intervals: &[IntervalError]) -> Result<(f64, f64), String> {
    let n = intervals.len();
    if n < MIN_VALIDATED_INTERVALS {
        return Err(format!(
            "{n} validation intervals, under the {MIN_VALIDATED_INTERVALS} a title needs"
        ));
    }
    let identity: f64 = intervals.iter().map(|e| e.identity).sum();
    let served: f64 = intervals.iter().map(|e| e.served).sum();
    let squares: f64 = intervals.iter().map(|e| e.identity * e.identity).sum();
    if !(identity > 0.0 && squares > 0.0) {
        return Err("identity curves already serve the validation intervals exactly".into());
    }
    let effective = identity * identity / squares;
    if effective < MIN_EFFECTIVE_INTERVALS {
        return Err(format!(
            "the validation intervals weigh like {effective:.0}, under the {MIN_EFFECTIVE_INTERVALS:.0} a title needs"
        ));
    }
    let gain = 1.0 - served / identity;
    // `effective` ≥ 20 means no interval holds the whole identity error.
    let without: Vec<f64> = intervals
        .iter()
        .map(|e| 1.0 - (served - e.served) / (identity - e.identity))
        .collect();
    let mean = without.iter().sum::<f64>() / n as f64;
    let spread: f64 = without.iter().map(|g| (g - mean) * (g - mean)).sum();
    let error = ((n - 1) as f64 / n as f64 * spread).sqrt();
    let bound = gain - LOWER_BOUND_Z * error;
    if !bound.is_finite() {
        return Err("the validation intervals give no finite gain".into());
    }
    Ok((gain, bound))
}

fn total(stats: &RefitStats, curves: &RefitCurves) -> Result<f64, String> {
    stats
        .squared_error(curves)
        .map(|error| error.total())
        .ok_or_else(|| "statistics without second moments".to_owned())
}

#[derive(Default)]
struct Title {
    rows: Vec<RefitSceneRow>,
    rpu_lengths: Vec<u64>,
    pictures: VecDeque<Picture>,
    validations: VecDeque<Validation>,
    /// The next picture or piece may not start before these frames.
    next_picture: u64,
    next_validation: u64,
    /// The last frame let go of because more were waiting than may be held.
    /// The scenes up to it keep identity.
    let_go: Option<u64>,
    intervals: BTreeMap<u64, IntervalError>,
    sampled: u64,
    validated_scenes: usize,
    failed_scenes: usize,
    harmed_scenes: usize,
}

/// The queue's front entries that start before frame `end`.
fn before<T>(queue: &mut VecDeque<T>, end: u64, frame: impl Fn(&T) -> u64) -> Vec<T> {
    let count = queue.iter().take_while(|entry| frame(entry) < end).count();
    queue.drain(..count).collect()
}

impl Title {
    fn picture(&mut self, picture: Picture) -> Result<(), String> {
        if picture.frame < self.next_picture || picture.frame >= MAX_FRAMES {
            return Err("sampled pictures do not rise".into());
        }
        self.next_picture = picture.frame + 1;
        self.sampled += 1;
        self.pictures.push_back(picture);
        self.bound()
    }

    fn validation(&mut self, validation: Validation) -> Result<(), String> {
        if validation.pictures == 0
            || validation.pictures > MAX_FRAMES
            || validation.first_frame < self.next_validation
            || validation.first_frame >= MAX_FRAMES
        {
            return Err("validation intervals do not rise".into());
        }
        self.next_validation = validation.first_frame + validation.pictures;
        self.intervals.entry(validation.interval).or_default();
        self.validations.push_back(validation);
        self.bound()
    }

    /// Lets go of what waits for its scene when it is too much to hold. Its
    /// scenes serve identity, so its error counts as identity's.
    fn bound(&mut self) -> Result<(), String> {
        if self.pictures.len() <= MAX_HELD && self.validations.len() <= MAX_HELD {
            return Ok(());
        }
        let last = self.pictures.back().map(|p| p.frame);
        let last = last.max(self.validations.back().map(|v| v.first_frame));
        self.let_go = self.let_go.max(last);
        self.pictures.clear();
        for validation in std::mem::take(&mut self.validations) {
            let was = total(&validation.held_out, &RefitCurves::identity())?;
            let entry = self.intervals.entry(validation.interval).or_default();
            entry.identity += was;
            entry.served += was;
        }
        Ok(())
    }

    /// Solves and judges one scene from the pictures printed before it.
    fn scene(&mut self, scene: Scene) -> Result<(), String> {
        let previous = self.rows.last();
        if !(1..=MAX_FRAMES).contains(&scene.frames)
            || scene.end_pts <= scene.first_pts
            || !time_base_valid(&scene.time_base)
            || scene.rpu_scene_frames.contains(&0)
            || scene.rpu_scene_frames.iter().sum::<u64>() != scene.frames
            || scene.first_frame != previous.map_or(0, |p| (p.first_frame + p.frames) as u64)
            || previous
                .is_some_and(|p| scene.first_pts <= p.first_pts || scene.time_base != p.time_base)
            || self.rows.len() >= MAX_SCENES
        {
            return Err("scene bounds".into());
        }
        // By frame: a scene's last picture may end after the next one starts.
        let end = scene.first_frame + scene.frames;
        let overfull = self.let_go.is_some_and(|frame| scene.first_frame <= frame);
        let pictures = before(&mut self.pictures, end, |p| p.frame);
        let validations = before(&mut self.validations, end, |v| v.first_frame);
        if pictures.iter().any(|p| p.frame < scene.first_frame)
            || validations
                .iter()
                .any(|v| v.first_frame < scene.first_frame || v.first_frame + v.pictures > end)
        {
            return Err("a picture outside its scene".into());
        }
        let samples: f64 = pictures.iter().map(|p| p.held_out.samples()).sum();
        if !overfull && samples != scene.held_out.samples() {
            return Err("a scene's statistics are not its sampled pictures'".into());
        }
        self.rpu_lengths.extend(&scene.rpu_scene_frames);

        let identity = RefitCurves::identity();
        let identity_error = if scene.held_out.samples() == 0.0 {
            0.0
        } else {
            total(&scene.held_out, &identity)?
        };
        let solved = if overfull {
            Err(format!(
                "over {MAX_HELD} sampled pictures or validation pieces at once"
            ))
        } else if pictures.is_empty() {
            Err("no picture of the scene was sampled".to_owned())
        } else {
            scene
                .fit
                .solve()
                .map_err(|error| format!("no fit: {error}"))
                .and_then(|curves| {
                    let written = quantised(&curves)?;
                    let verdict = held_out_verdict(&curves, &scene.held_out)
                        .map_err(|error| error.to_string())?;
                    for picture in &pictures {
                        held_out_verdict(&curves, &picture.held_out)
                            .map_err(|error| format!("one sampled picture: {error}"))?;
                    }
                    Ok((curves, written, verdict))
                })
        };
        // The gain measures the curves as sampling chose them, also where
        // validation then takes them back: the unvalidated scenes keep theirs.
        let mut validated: Option<RefitStats> = None;
        for validation in &validations {
            let was = total(&validation.held_out, &identity)?;
            let is = match &solved {
                Ok((curves, ..)) => total(&validation.held_out, curves)?,
                Err(_) => was,
            };
            let entry = self.intervals.entry(validation.interval).or_default();
            entry.identity += was;
            entry.served += is;
            match &mut validated {
                Some(all) => all.merge(&validation.held_out),
                None => validated = Some(validation.held_out.clone()),
            }
        }
        let solved = match (solved, validated) {
            (Ok((curves, written, verdict)), Some(seen)) => {
                self.validated_scenes += 1;
                if total(&seen, &curves)? > total(&seen, &identity)? {
                    self.harmed_scenes += 1;
                }
                match held_out_verdict(&curves, &seen) {
                    Ok(_) => Ok((written, verdict)),
                    Err(error) => {
                        self.failed_scenes += 1;
                        Err(format!("validation pictures: {error}"))
                    }
                }
            }
            (Ok((_, written, verdict)), None) => Ok((written, verdict)),
            (Err(reason), _) => Err(reason),
        };
        let (coefficients, fitted_error, gain, reason) = match solved {
            Ok((written, verdict)) => (
                Some(written),
                Some(verdict.fitted.total()),
                Some(verdict.gain),
                None,
            ),
            Err(reason) => (None, None, None, Some(bounded_reason(&reason))),
        };
        self.rows.push(RefitSceneRow {
            first_frame: scene.first_frame as i64,
            frames: scene.frames as i64,
            first_pts: scene.first_pts,
            end_pts: scene.end_pts,
            time_base: scene.time_base,
            coefficients,
            reason,
            identity_error,
            fitted_error,
            gain,
        });
        Ok(())
    }

    /// The summary must describe exactly the lines before it.
    fn check(&mut self, summary: &Summary) -> Result<(), String> {
        let (Some(first), Some(last)) = (self.rows.first(), self.rows.last()) else {
            return Err("helper output has no scenes".into());
        };
        self.rpu_lengths.sort_unstable();
        let n = self.rpu_lengths.len();
        let median = if n % 2 == 1 {
            self.rpu_lengths[n / 2] as f64
        } else {
            (self.rpu_lengths[n / 2 - 1] as f64 + self.rpu_lengths[n / 2] as f64) / 2.0
        };
        if !self.pictures.is_empty()
            || !self.validations.is_empty()
            || summary.scenes != self.rows.len() as u64
            || summary.rpu_scenes != n as u64
            || summary.frames != self.rpu_lengths.iter().sum::<u64>()
            || summary.median_scene_frames != median
            || summary.degenerate != (median < MIN_SCENE_FRAMES as f64)
            || summary.sampled != self.sampled
            || summary.intervals != summary.sampled
            || summary.stride == 0
            || summary.validated_intervals != self.intervals.len() as u64
            || summary.first_pts != first.first_pts
            || summary.end_pts != last.end_pts
            || summary.time_base != first.time_base
            || (self.rows.len() > 1
                && self
                    .rows
                    .iter()
                    .any(|row| row.frames < MIN_SCENE_FRAMES as i64))
        {
            return Err("summary disagrees with the scenes".into());
        }
        Ok(())
    }

    /// The title's gain, or why it waits for its full fit.
    fn verdict(&self, summary: &Summary) -> (Option<f64>, Result<(), String>) {
        let intervals: Vec<IntervalError> = self.intervals.values().copied().collect();
        let bound = gain_bound(&intervals);
        let gain = bound.as_ref().ok().map(|(gain, _)| *gain);
        let verdict = if summary.degenerate {
            Err(format!(
                "the RPU's scenes are a median {:.0} frames: its scene_refresh_flag does not mark cuts",
                summary.median_scene_frames
            ))
        } else if self.rows.iter().all(|row| row.coefficients.is_none()) {
            Err(format!(
                "none of the title's {} scenes passed the guards",
                self.rows.len()
            ))
        } else if self.harmed_scenes > 0 {
            Err(format!(
                "{} of {} validated scenes do worse than identity",
                self.harmed_scenes, self.validated_scenes
            ))
        } else if self.failed_scenes as f64 > MAX_FAILED_SCENES * self.validated_scenes as f64 {
            Err(format!(
                "{} of {} validated scenes fail the held-out rule",
                self.failed_scenes, self.validated_scenes
            ))
        } else {
            bound.and_then(|(gain, bound)| {
                if bound >= MIN_TITLE_GAIN {
                    Ok(())
                } else {
                    Err(format!(
                        "the sampled curves remove {:.1}% of the identity curves' held-out error, at least {:.1}% with 95% confidence, under the {:.0}% floor",
                        gain * 100.0,
                        bound * 100.0,
                        MIN_TITLE_GAIN * 100.0
                    ))
                }
            })
        };
        (gain, verdict)
    }
}

/// Reads a complete sparse run and solves it a scene at a time, so only the
/// pictures of the scenes still open are held. An error means the output
/// breaks the helper's contract.
pub fn fit(
    output: impl BufRead,
    source: &RefitSource,
) -> Result<(RefitTitle, Vec<RefitSceneRow>), String> {
    let mut title = Title::default();
    let mut summary: Option<Summary> = None;
    for (index, line) in output.lines().enumerate() {
        let line = line.map_err(|error| format!("reading helper output: {error}"))?;
        let at = |error: String| format!("helper line {}: {error}", index + 1);
        if summary.is_some() {
            return Err(at("a line after the summary".into()));
        }
        // The helper writes `kind` first on every line.
        let kind = line
            .strip_prefix("{\"kind\":\"")
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_default();
        let refused = |error: super::dv_refit::RefitError| error.to_string();
        match kind {
            "sparse_picture" => helper_line(&line, kind)
                .map_err(refused)
                .and_then(|picture| title.picture(picture)),
            "sparse_validation" => helper_line(&line, kind)
                .map_err(refused)
                .and_then(|validation| title.validation(validation)),
            "sparse_scene" => helper_line(&line, kind)
                .map_err(refused)
                .and_then(|scene| title.scene(scene)),
            "sparse_summary" => helper_line(&line, kind)
                .map_err(refused)
                .map(|line| summary = Some(line)),
            _ => Err("unexpected line kind".into()),
        }
        .map_err(at)?;
    }
    let summary = summary.ok_or("helper output has no summary: it is truncated")?;
    title.check(&summary)?;
    let (gain, verdict) = title.verdict(&summary);
    let mut rows = title.rows;
    if verdict.is_err() {
        for row in &mut rows {
            row.coefficients = None;
        }
    }
    let digest = curve_digest(rows.iter().map(|row| DigestScene {
        first_frame: row.first_frame as u64,
        frames: row.frames as u64,
        first_pts: row.first_pts,
        end_pts: row.end_pts,
        time_base: &row.time_base,
        coefficients: row.coefficients.as_ref(),
    }));
    let title = RefitTitle {
        gain,
        curve_digest: digest,
        scene_count: rows.len() as i64,
        frames: summary.frames as i64,
        ..row(source, verdict.err())
    };
    Ok((title, rows))
}

fn row(source: &RefitSource, waits: Option<String>) -> RefitTitle {
    RefitTitle {
        file_id: source.file_id,
        source_size: source.source_size,
        source_mtime: source.source_mtime,
        video_index: source.video_index,
        probe_revision: source.probe_revision,
        helper_identity: source.helper_identity.clone(),
        fit_version: source.fit_version.clone(),
        curve_digest: empty_digest(),
        verdict: if waits.is_some() {
            RefitVerdict::Identity
        } else {
            RefitVerdict::Fitted
        },
        reason: waits.map(|reason| bounded_reason(&reason)),
        gain: None,
        scene_count: 0,
        frames: 0,
    }
}

/// The table of a title the sparse pass refused. It is never the content
/// refusal a full fit records: only that lets a disk conversion discard an
/// enhancement layer, and only a run that read every picture may say it.
pub fn declined(source: &RefitSource, reason: &str) -> RefitTitle {
    row(source, Some(format!("the sparse pass stopped: {reason}")))
}

#[cfg(test)]
#[path = "dv_refit_quick_tests.rs"]
mod tests;
