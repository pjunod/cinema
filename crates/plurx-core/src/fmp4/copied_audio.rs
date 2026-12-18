//! Copied audio muxed beside copied video, placed on its source's own clock.
//!
//! A restarted copy generation cannot reproduce where an earlier one put an
//! audio unit. The source's container clock can be coarser than one unit —
//! TrueHD units last 0.83 ms on Matroska's millisecond clock — so the new
//! seek's skip and the old muxer's fragment flush disagree by whole units,
//! and a whole-fragment cut serves a gap or a repeat at the join. Instead,
//! each unit is identified by its ordinal in the prepared source evidence,
//! verified byte for byte, and placed at `origin + ordinal * width`. A plan
//! entry owns exactly the units whose canonical start lies in its
//! `[start, end)`, so segment audio is a function of the plan and the source,
//! never of the generation that produced it.

use super::{
    malformed, take_encoded_audio_before_budgeted, Fmp4Error, Fragment, Init, Run, Segmenter,
    TrackFragment, TrackKind,
};
use std::sync::{Arc, Mutex};

mod evidence;
pub use evidence::{
    CopiedAudioCodec, CopiedAudioEvidence, EvidenceError, EvidenceHeader, EvidenceWriter,
    UnitRecord, EVIDENCE_VERSION,
};

/// Consecutive verified units required before an ordinal is trusted. Silence
/// can repeat a unit's bytes, so a short run can match at several ordinals.
pub const MIN_LOCATE_RUN: usize = 16;

/// Records a clock keeps read ahead: 40 KiB, whatever the film's length.
const WINDOW_UNITS: u64 = 4096;

/// The prepared source evidence and where its first unit sits on the film.
#[derive(Debug)]
pub struct CopiedAudioClock {
    evidence: Arc<CopiedAudioEvidence>,
    origin: u64,
    window: Mutex<Window>,
}

#[derive(Debug, Default)]
struct Window {
    first: u64,
    records: Vec<UnitRecord>,
}

impl Clone for CopiedAudioClock {
    fn clone(&self) -> Self {
        Self::new(Arc::clone(&self.evidence), self.origin)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Located {
    /// The ordinal of the first observed unit.
    First(u64),
    /// More units are needed to choose one candidate.
    Undecided,
}

impl CopiedAudioClock {
    /// `origin` is the film time of source unit 0, in the source sample
    /// clock: a prepared fact of the rendition, shared by every generation.
    pub fn new(evidence: Arc<CopiedAudioEvidence>, origin: u64) -> Self {
        Self {
            evidence,
            origin,
            window: Mutex::default(),
        }
    }

    pub fn timescale(&self) -> u32 {
        self.evidence.header().rate
    }

    fn width(&self) -> u64 {
        self.evidence.header().unit_ticks()
    }

    fn units(&self) -> u64 {
        self.evidence.header().units
    }

    /// Whether `bytes` are exactly source unit `ordinal`. Only the records
    /// around the units being verified are ever read.
    fn matches(&self, ordinal: u64, bytes: &[u8]) -> Result<bool, Fmp4Error> {
        if ordinal >= self.units() {
            return Ok(false);
        }
        let mut window = self
            .window
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if ordinal < window.first || ordinal - window.first >= window.records.len() as u64 {
            let Window { first, records } = &mut *window;
            self.evidence
                .read(ordinal, WINDOW_UNITS, records)
                .map_err(|error| {
                    Fmp4Error::Unsupported(format!("reading copied-audio evidence: {error}"))
                })?;
            *first = ordinal;
        }
        let record = window.records[(ordinal - window.first) as usize];
        Ok(record.matches(bytes))
    }

    pub(crate) fn tick(&self, ordinal: u64) -> Result<u64, Fmp4Error> {
        ordinal
            .checked_mul(self.width())
            .and_then(|offset| offset.checked_add(self.origin))
            .ok_or_else(|| Fmp4Error::Malformed("copied audio clock overflows".into()))
    }

    /// Find the ordinal of `units[0]`. `second` is the observed film time of
    /// `units[1]`: with `-use_editlist 0` the muxer stretches a track's first
    /// sample back to zero, so the first unit's own time is not evidence.
    ///
    /// Candidates are the ordinals within the observed clock's error of that
    /// time — the source tick rounding on both the observation and the
    /// origin — and every observed unit must match the source at each.
    pub(crate) fn locate(&self, second: u64, units: &[&[u8]]) -> Result<Located, Fmp4Error> {
        if units.len() < 2 {
            return Ok(Located::Undecided);
        }
        let width = i128::from(self.width());
        let error = 2 * i128::from(self.evidence.header().clock_tolerance()) + 2;
        let offset = i128::from(second) - i128::from(self.origin);
        let low = (offset - error).div_euclid(width)
            + i128::from((offset - error).rem_euclid(width) != 0);
        let high = (offset + error).div_euclid(width);
        let mut found = None;
        for ordinal in low.max(1)..=high {
            let first = u64::try_from(ordinal - 1).expect("at least one");
            let mut all = true;
            for (unit, ordinal) in units.iter().zip(first..) {
                if !self.matches(ordinal, unit)? {
                    all = false;
                    break;
                }
            }
            if all {
                if found.is_some() {
                    return Ok(Located::Undecided);
                }
                found = Some(first);
            }
        }
        match found {
            None => malformed("copied audio matches no source unit near its observed time"),
            Some(first) if units.len() >= MIN_LOCATE_RUN => Ok(Located::First(first)),
            Some(_) => Ok(Located::Undecided),
        }
    }

    /// Verify one fragment's units from `next` onward and restamp them on
    /// the canonical clock. Durations and flags follow from the verified
    /// bytes, so every generation writes the same sample table.
    fn restamp(
        &self,
        fragment: &mut Fragment,
        track_id: u32,
        next: &mut u64,
    ) -> Result<(), Fmp4Error> {
        let Fragment { bytes, tracks, .. } = fragment;
        let Some(track) = tracks.iter_mut().find(|track| track.track_id == track_id) else {
            return Ok(());
        };
        let mut first = None;
        for run in &mut track.runs {
            let mut offset = run.data_offset;
            for sample in &mut run.samples {
                let unit = offset
                    .checked_add(sample.size as usize)
                    .and_then(|end| bytes.get(offset..end))
                    .ok_or_else(|| {
                        Fmp4Error::Malformed("copied audio leaves its payload".into())
                    })?;
                if !self.matches(*next, unit)? {
                    return malformed(format!(
                        "copied audio unit {next} differs from its source: a unit was lost, \
                         repeated or changed"
                    ));
                }
                if sample.cto != 0 {
                    return malformed("copied audio carries a composition offset");
                }
                sample.duration = self.width() as u32;
                sample.flags = self.evidence.header().codec.sample_flags(unit);
                first.get_or_insert(*next);
                *next += 1;
                offset += unit.len();
            }
        }
        if let Some(first) = first {
            track.base_decode_time = self.tick(first)?;
        }
        Ok(())
    }
}

/// The one ownership rule: a unit starting at canonical `tick` (audio clock)
/// belongs to the entry at or after `boundary` (video clock). Integer ticks;
/// [`take_encoded_audio_before_budgeted`] compares the same way.
pub(crate) fn at_or_after(
    tick: u64,
    audio_timescale: u32,
    boundary: u64,
    video_timescale: u32,
) -> bool {
    u128::from(tick) * u128::from(video_timescale)
        >= u128::from(boundary) * u128::from(audio_timescale)
}

/// The generation's copied audio state inside its [`Segmenter`].
#[derive(Debug)]
pub(super) struct CopiedAudio {
    clock: CopiedAudioClock,
    track_id: u32,
    /// Ordinal of the next unit, once the generation is located. Until then
    /// every pending unit still carries the muxer's own time.
    next: Option<u64>,
}

/// Move the units starting at or after `boundary` out of `fragment`.
fn take_audio_from(
    fragment: &mut Fragment,
    track_id: u32,
    audio_timescale: u32,
    boundary: u64,
    video_timescale: u32,
) -> Option<Fragment> {
    let Fragment { bytes, tracks, .. } = fragment;
    let track = tracks.iter_mut().find(|track| track.track_id == track_id)?;
    let mut time = track.base_decode_time;
    let mut start = None;
    let mut taken = Vec::new();
    let mut runs = Vec::new();
    for run in &mut track.runs {
        let mut offset = run.data_offset;
        let mut split = start.map(|_| 0);
        if split.is_none() {
            for (index, sample) in run.samples.iter().enumerate() {
                if at_or_after(time, audio_timescale, boundary, video_timescale) {
                    split = Some(index);
                    break;
                }
                time += u64::from(sample.duration);
                offset += sample.size as usize;
            }
        }
        let Some(split) = split else { continue };
        start.get_or_insert(time);
        let samples: Vec<_> = run
            .samples
            .drain(split..)
            .map(|mut sample| {
                sample.size_at = None;
                sample
            })
            .collect();
        let length: usize = samples.iter().map(|sample| sample.size as usize).sum();
        let data_offset = taken.len();
        taken.extend_from_slice(&bytes[offset..offset + length]);
        runs.push(Run {
            version: run.version,
            composition_offsets_present: run.composition_offsets_present,
            data_offset_at: None,
            data_offset,
            samples,
        });
    }
    track.runs.retain(|run| !run.samples.is_empty());
    tracks.retain(|track| track.sample_count() > 0);
    Some(Fragment {
        mdat_payload: 0..taken.len(),
        bytes: taken,
        tracks: vec![TrackFragment {
            track_id,
            base_decode_time: start?,
            runs,
        }],
    })
}

impl Segmenter {
    /// [`Segmenter::following`] for a copy generation whose single audio
    /// track is copied from the source `clock` describes. Its units are
    /// verified against that evidence, placed on its canonical clock and
    /// divided between plan entries by [`at_or_after`], whichever ffmpeg
    /// fragment carried them.
    pub fn following_copied_audio(
        init: Init,
        policy: super::CutPolicy,
        start_index: u64,
        starts: Vec<u64>,
        clock: CopiedAudioClock,
    ) -> Result<Segmenter, Fmp4Error> {
        let mut audio = init
            .tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Audio);
        let (Some(track), None) = (audio.next(), audio.next()) else {
            return Err(Fmp4Error::Unsupported(
                "copied audio needs exactly one audio track".into(),
            ));
        };
        if track.timescale != clock.timescale() || init.tracks.len() != 2 {
            return Err(Fmp4Error::Unsupported(
                "the copied audio track differs from its source evidence".into(),
            ));
        }
        let track_id = track.id;
        let mut segmenter = Self::following(init, policy, start_index, starts)?;
        segmenter.copied_audio = Some(CopiedAudio {
            clock,
            track_id,
            next: None,
        });
        Ok(segmenter)
    }

    pub fn copies_audio(&self) -> bool {
        self.copied_audio.is_some()
    }

    /// A fragment the landing discards ahead of the first planned boundary.
    /// Its video is dropped; its audio is kept and placed, because units the
    /// muxer interleaved before that boundary's picture can belong after it.
    /// `film_dts` is the index's decode time for the fragment's video.
    pub fn lead_in(
        &mut self,
        mut fragment: Fragment,
        film_dts: Option<u64>,
    ) -> Result<(), Fmp4Error> {
        if self.copied_audio.is_none() {
            return Err(Fmp4Error::Unsupported(
                "only a copied-audio generation keeps lead-in audio".into(),
            ));
        }
        let anchor = match self.film_time_of(&fragment) {
            Some(_) => Some(film_dts.ok_or_else(|| {
                Fmp4Error::Unsupported("a lead-in picture has no indexed decode time".into())
            })?),
            None => None,
        };
        self.on_film_time_at(&mut fragment, anchor)?;
        let Some(mut audio) = take_encoded_audio_before_budgeted(
            &mut fragment,
            &self.init,
            u64::MAX,
            self.video_timescale,
            None,
        )?
        else {
            return Ok(());
        };
        drop(fragment);
        self.place_copied_audio(&mut audio)?;
        if !audio.tracks.is_empty() {
            self.pending_bytes += audio.len();
            self.pending.push(audio);
        }
        Ok(())
    }

    /// Locate, verify and restamp copied audio once the film anchor is
    /// known, and drop units the first boundary assigns to an earlier entry.
    pub(super) fn place_copied_audio(&mut self, fragment: &mut Fragment) -> Result<(), Fmp4Error> {
        let Some(state) = self.copied_audio.as_ref() else {
            return Ok(());
        };
        if self.media_time.and_then(|media| media.delta).is_none() {
            // Not yet on the film's clock; it waits in `pending` and is
            // shifted with everything else when the anchor arrives.
            return Ok(());
        }
        let track_id = state.track_id;
        let (first_index, first_start) = self
            .boundaries
            .as_ref()
            .map(|plan| (plan.first_index, plan.starts[0]))
            .expect("copied audio follows a plan");
        let mut next = match state.next {
            Some(next) => next,
            None => {
                let mut second = None;
                let mut units = Vec::new();
                for candidate in self.pending.iter().chain(std::iter::once(&*fragment)) {
                    for (time, unit) in units_of(candidate, track_id)? {
                        if units.len() == 1 {
                            second = Some(time);
                        }
                        units.push(unit);
                    }
                }
                let Some(second) = second else {
                    return Ok(());
                };
                let first = match state.clock.locate(second, &units)? {
                    Located::First(first) => first,
                    Located::Undecided => return Ok(()),
                };
                let covered = if first_index == 0 {
                    first == 0
                } else {
                    !at_or_after(
                        state.clock.tick(first)?,
                        state.clock.timescale(),
                        first_start,
                        self.video_timescale,
                    )
                };
                if !covered {
                    return Err(Fmp4Error::Unsupported(format!(
                        "copied audio begins at source unit {first}, after units its first \
                         planned entry owns; the generation must start before that boundary"
                    )));
                }
                let mut next = first;
                for pending in &mut self.pending {
                    state.clock.restamp(pending, track_id, &mut next)?;
                }
                next
            }
        };
        state.clock.restamp(fragment, track_id, &mut next)?;
        if first_index > 0 {
            // Units before the first boundary belong to an entry this
            // generation does not publish.
            for candidate in self
                .pending
                .iter_mut()
                .chain(std::iter::once(&mut *fragment))
            {
                take_encoded_audio_before_budgeted(
                    candidate,
                    &self.init,
                    first_start,
                    self.video_timescale,
                    None,
                )?;
            }
            self.pending.retain(|pending| !pending.tracks.is_empty());
            self.pending_bytes = self.pending.iter().map(Fragment::len).sum();
        }
        self.copied_audio.as_mut().expect("checked").next = Some(next);
        Ok(())
    }

    /// Before a cut at `boundary`: move pending units the next entry owns
    /// out of the run being published, and the incoming fragment's units the
    /// current entry owns into it. Returns the units for the next run.
    pub(super) fn split_copied_audio(
        &mut self,
        fragment: &mut Fragment,
        boundary: u64,
    ) -> Result<Vec<Fragment>, Fmp4Error> {
        let Some(state) = self.copied_audio.as_ref() else {
            return Ok(Vec::new());
        };
        if state.next.is_none() {
            return Err(Fmp4Error::Unsupported(
                "copied audio was not located against its source before its first boundary".into(),
            ));
        }
        let (track_id, timescale) = (state.track_id, state.clock.timescale());
        let carry: Vec<_> = self
            .pending
            .iter_mut()
            .filter_map(|pending| {
                take_audio_from(pending, track_id, timescale, boundary, self.video_timescale)
            })
            .collect();
        self.pending.retain(|pending| !pending.tracks.is_empty());
        if let Some(prefix) = take_encoded_audio_before_budgeted(
            fragment,
            &self.init,
            boundary,
            self.video_timescale,
            None,
        )? {
            self.pending.push(prefix);
        }
        self.pending_bytes = self.pending.iter().map(Fragment::len).sum();
        Ok(carry)
    }

    /// A complete generation published every unit of its source.
    pub(super) fn finish_copied_audio(&self) -> Result<(), Fmp4Error> {
        let Some(state) = self.copied_audio.as_ref() else {
            return Ok(());
        };
        if state.next != Some(state.clock.units()) {
            return Err(Fmp4Error::Unsupported(format!(
                "copied audio ended at source unit {:?} of {}",
                state.next,
                state.clock.units()
            )));
        }
        Ok(())
    }
}

/// One track's units in decode order: observed time and bytes.
fn units_of(fragment: &Fragment, track_id: u32) -> Result<Vec<(u64, &[u8])>, Fmp4Error> {
    let Some(track) = fragment.track(track_id) else {
        return Ok(Vec::new());
    };
    let mut time = track.base_decode_time;
    let mut units = Vec::with_capacity(track.sample_count());
    for run in &track.runs {
        let mut offset = run.data_offset;
        for sample in &run.samples {
            let unit = offset
                .checked_add(sample.size as usize)
                .and_then(|end| fragment.bytes.get(offset..end))
                .ok_or_else(|| Fmp4Error::Malformed("copied audio leaves its payload".into()))?;
            units.push((time, unit));
            time = time.saturating_add(u64::from(sample.duration));
            offset += unit.len();
        }
    }
    Ok(units)
}

#[cfg(test)]
mod tests;
