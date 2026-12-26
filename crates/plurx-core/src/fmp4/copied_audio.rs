//! Copied audio muxed beside copied video, placed on its source's own clock.
//!
//! A restarted copy generation cannot reproduce where an earlier one put an
//! audio unit. The source's container clock can be coarser than one unit —
//! TrueHD units last 0.83 ms on Matroska's millisecond clock — so the new
//! seek's skip and the old muxer's fragment flush disagree by whole units,
//! and a whole-fragment cut serves a gap or a repeat at the join. Instead,
//! each unit is identified by its ordinal in the prepared source evidence,
//! verified byte for byte, and placed at `origin + start(ordinal)`, its
//! start in the evidence (see [`evidence`] for fixed and variable unit
//! durations). Audio that starts before the film's first picture has no film
//! time to start at: by one rule in every generation, units that end by film
//! zero are dropped and the unit spanning it starts at zero, shortened. A plan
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
    CopiedAudioCodec, CopiedAudioEvidence, EvidenceError, EvidenceHeader, EvidenceStream,
    EvidenceUnit, EvidenceWriter, UnitRecord, EVIDENCE_VERSION,
    HEADER_BYTES as EVIDENCE_HEADER_BYTES,
};

/// Consecutive verified units required before an ordinal is trusted. Silence
/// can repeat a unit's bytes, so a short run can match at several ordinals.
pub const MIN_LOCATE_RUN: usize = 16;

/// Begins every error that says a generation's copied audio disagrees with
/// its evidence: a unit lost, repeated or changed, or none found where one
/// belongs. Either side may be wrong, so the evidence is prepared again.
pub const COPIED_AUDIO_MISMATCH: &str = "copied audio disagrees with its source evidence";

/// Records a clock keeps read ahead: at most 72 KiB, whatever the film's
/// length.
const WINDOW_UNITS: u64 = 4096;

/// The prepared source evidence and where its first unit sits on the film.
#[derive(Debug)]
pub struct CopiedAudioClock {
    evidence: Arc<CopiedAudioEvidence>,
    origin: i64,
    window: Mutex<Window>,
}

#[derive(Debug, Default)]
struct Window {
    first: u64,
    units: Vec<EvidenceUnit>,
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
    /// Negative when the audio starts before the first picture.
    pub fn new(evidence: Arc<CopiedAudioEvidence>, origin: i64) -> Self {
        Self {
            evidence,
            origin,
            window: Mutex::default(),
        }
    }

    pub fn timescale(&self) -> u32 {
        self.evidence.header().stream.rate
    }

    fn units(&self) -> u64 {
        self.evidence.header().units
    }

    /// Source unit `ordinal`, or `None` past the last. Only the records
    /// around the units being verified are ever read.
    fn unit(&self, ordinal: u64) -> Result<Option<EvidenceUnit>, Fmp4Error> {
        if ordinal >= self.units() {
            return Ok(None);
        }
        let mut window = self
            .window
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if ordinal < window.first || ordinal - window.first >= window.units.len() as u64 {
            let Window { first, units } = &mut *window;
            self.evidence
                .read(ordinal, WINDOW_UNITS, units)
                .map_err(evidence_error)?;
            *first = ordinal;
        }
        Ok(Some(window.units[(ordinal - window.first) as usize]))
    }

    /// Whether `bytes` are exactly source unit `ordinal`.
    fn matches(&self, ordinal: u64, bytes: &[u8]) -> Result<bool, Fmp4Error> {
        Ok(self
            .unit(ordinal)?
            .is_some_and(|unit| unit.record.matches(bytes)))
    }

    /// Where unit `ordinal` starts on the film, before film zero when
    /// negative; past the last unit, where the last ends.
    fn film_start(&self, ordinal: u64) -> Result<i128, Fmp4Error> {
        let start = match self.unit(ordinal)? {
            Some(unit) => unit.start,
            None => self.evidence.header().end,
        };
        Ok(i128::from(start) + i128::from(self.origin))
    }

    /// Where unit `ordinal` is placed: its film start, or zero for the unit
    /// spanning film zero.
    pub(crate) fn tick(&self, ordinal: u64) -> Result<u64, Fmp4Error> {
        u64::try_from(self.film_start(ordinal)?.max(0))
            .map_err(|_| Fmp4Error::Malformed("copied audio clock overflows".into()))
    }

    /// Whether unit `ordinal` ends by film zero, so no generation serves it.
    fn before_film(&self, ordinal: u64) -> Result<bool, Fmp4Error> {
        Ok(self.film_start(ordinal + 1)? <= 0)
    }

    /// Find the ordinal of `units[0]`. `second` is the observed film time of
    /// `units[1]`, before film zero when negative: with `-use_editlist 0` the
    /// muxer stretches a track's first sample back to zero, so the first
    /// unit's own time is not evidence.
    ///
    /// Candidates are the ordinals within the observed clock's error of that
    /// time — the source tick rounding on both the observation and the
    /// origin — and every observed unit must match the source at each.
    pub(crate) fn locate(&self, second: i64, units: &[&[u8]]) -> Result<Located, Fmp4Error> {
        if units.len() < 2 {
            return Ok(Located::Undecided);
        }
        let error = 2 * self.evidence.header().clock_tolerance() + 2;
        let low = u64::try_from(
            (i128::from(second) - i128::from(self.origin) - i128::from(error)).max(0),
        )
        .unwrap_or(u64::MAX);
        let high = i128::from(second) + i128::from(error);
        let mut found = None;
        let mut ordinal = self
            .evidence
            .first_at_or_after(low)
            .map_err(evidence_error)?
            .max(1);
        while ordinal < self.units() && self.film_start(ordinal)? <= high {
            let first = ordinal - 1;
            ordinal += 1;
            let mut all = true;
            for (unit, at) in units.iter().zip(first..) {
                if !self.matches(at, unit)? {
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
            None => malformed(format!(
                "{COPIED_AUDIO_MISMATCH}: no source unit matches near its observed time"
            )),
            Some(first) if units.len() >= MIN_LOCATE_RUN => Ok(Located::First(first)),
            Some(_) => Ok(Located::Undecided),
        }
    }

    /// Verify one fragment's units from `next` onward and restamp them on
    /// the canonical clock. Durations follow from the evidence and flags
    /// from the verified bytes, so every generation writes the same sample
    /// table.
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
        let mut dropped = 0;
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
                        "{COPIED_AUDIO_MISMATCH}: unit {next} differs: a unit was lost, \
                         repeated or changed"
                    ));
                }
                if sample.cto != 0 {
                    return malformed("copied audio carries a composition offset");
                }
                if self.before_film(*next)? {
                    // Ordinals only grow, so these lead the generation.
                    dropped += 1;
                    *next += 1;
                    offset += unit.len();
                    continue;
                }
                let start = self.tick(*next)?;
                sample.duration = u32::try_from(self.tick(*next + 1)? - start).map_err(|_| {
                    Fmp4Error::Malformed("a copied audio unit outlasts a sample duration".into())
                })?;
                sample.flags = self.evidence.header().stream.codec.sample_flags(unit);
                first.get_or_insert(*next);
                *next += 1;
                offset += unit.len();
            }
        }
        drop_leading_samples(track, dropped);
        if let Some(first) = first {
            track.base_decode_time = self.tick(first)?;
        }
        tracks.retain(|track| track.sample_count() > 0);
        Ok(())
    }
}

/// Remove `count` samples from the start of `track`; their bytes stay in
/// the fragment's payload, unreferenced.
fn drop_leading_samples(track: &mut TrackFragment, mut count: usize) {
    for run in &mut track.runs {
        if count == 0 {
            break;
        }
        let taken = count.min(run.samples.len());
        let bytes: usize = run
            .samples
            .drain(..taken)
            .map(|sample| sample.size as usize)
            .sum();
        run.data_offset += bytes;
        run.data_offset_at = None;
        count -= taken;
    }
    track.runs.retain(|run| !run.samples.is_empty());
}

fn evidence_error(error: std::io::Error) -> Fmp4Error {
    Fmp4Error::Unsupported(format!("reading copied-audio evidence: {error}"))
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
    /// When the generation's first picture is shown on the film. No decode
    /// time ffmpeg guessed is later than this.
    first_shown: Option<u64>,
    /// The film anchor came from a fragment that ends before `first_shown`,
    /// so its end may be displaced too and a later one decides. Nothing is
    /// located until then.
    provisional: bool,
}

/// What the index says of one video-carrying fragment, in video ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedFragment {
    /// Its first picture's decode time on the film.
    pub dts: u64,
    /// Its video samples' durations, summed.
    pub duration: u64,
    /// Its first picture's composition offset, when the index recorded it.
    pub first_cto: Option<i64>,
}

impl From<&crate::segplan::IndexRow> for IndexedFragment {
    fn from(row: &crate::segplan::IndexRow) -> Self {
        Self {
            dts: row.dts,
            duration: row.duration,
            first_cto: row.first_cto,
        }
    }
}

impl CopiedAudio {
    pub(super) fn track_id(&self) -> u32 {
        self.track_id
    }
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
            first_shown: None,
            provisional: false,
        });
        Ok(segmenter)
    }

    pub fn copies_audio(&self) -> bool {
        self.copied_audio.is_some()
    }

    /// [`Segmenter::push`] for a fragment the generation matched to `row` of
    /// the index.
    pub fn push_indexed(
        &mut self,
        mut fragment: Fragment,
        row: IndexedFragment,
    ) -> Result<Option<super::Published>, Fmp4Error> {
        let first_planned = self
            .media_time
            .is_some_and(|media| media.delta.is_none() || media.check_start);
        if !self.place_by_index(&mut fragment, row)? {
            return self.push(fragment);
        }
        if let Some(media) = self.media_time.as_mut().filter(|_| first_planned) {
            media.check_start = false;
            if media.start_ticks != row.dts {
                return Err(Fmp4Error::Unsupported(format!(
                    "the first planned picture is indexed at {} and planned at {}",
                    row.dts, media.start_ticks
                )));
            }
        }
        self.push_with(fragment, true)
    }

    /// Learn the film anchor of a copied-audio generation from its first
    /// fragments, and put this one's video where the index has it. `false`
    /// when there is nothing to learn: the fragment is then placed as any
    /// other.
    ///
    /// The start of a generation's first fragment is not its picture's time;
    /// its end is. Two things move the start:
    ///
    /// - When audio leads, `-avoid_negative_ts make_zero` delays the video
    ///   and `-use_editlist 0` stretches its first sample back to zero.
    /// - Matroska stores no decode times. After a seek ffmpeg guesses the
    ///   first one from the decoder's reorder depth, which is late for a
    ///   keyframe with leading pictures, and pushes the pictures after it
    ///   later too until the source's own order catches up.
    ///
    /// So the anchor aligns the fragment's end with the end of its index row,
    /// and the row supplies the first picture's time and offset. A first GOP
    /// shorter than the reorder depth can end before the guess is caught up,
    /// and then even lasts as long as its row while sitting late. The guess is
    /// never later than the first picture's presentation time, so an anchor is
    /// provisional until a fragment ends after that.
    pub(super) fn place_by_index(
        &mut self,
        fragment: &mut Fragment,
        row: IndexedFragment,
    ) -> Result<bool, Fmp4Error> {
        let (Some(state), Some(media)) = (self.copied_audio.as_mut(), self.media_time.as_mut())
        else {
            return Ok(false);
        };
        if media.delta.is_some() && !state.provisional {
            return Ok(false);
        }
        let Some(track) = self.init.video().and_then(|video| {
            fragment
                .tracks
                .iter_mut()
                .find(|track| track.track_id == video.id)
        }) else {
            return Ok(false);
        };
        let observed: i128 = track
            .samples()
            .map(|sample| i128::from(sample.duration))
            .sum();
        let missing = i128::from(row.duration) - observed;
        let delta = i128::from(row.dts) + missing - i128::from(track.base_decode_time);
        let delta = i64::try_from(delta).map_err(|_| {
            Fmp4Error::Unsupported(format!("{delta} ticks is too far to place a generation"))
        })?;
        let run = track
            .runs
            .iter_mut()
            .find(|run| !run.samples.is_empty())
            .ok_or_else(|| Fmp4Error::Malformed("a video fragment without samples".into()))?;
        let first = &mut run.samples[0];
        first.duration = u32::try_from(i128::from(first.duration) + missing)
            .ok()
            .filter(|duration| *duration > 0)
            .ok_or_else(|| {
                Fmp4Error::Unsupported(format!(
                    "the first picture lasts {} ticks and its fragment differs from its index \
                     row by {missing}",
                    first.duration
                ))
            })?;
        if let Some(cto) = row.first_cto.filter(|_| run.composition_offsets_present) {
            first.cto = cto;
        }
        track.base_decode_time = row.dts;
        let end = row.dts.saturating_add(row.duration);
        let shown = *state.first_shown.get_or_insert(
            row.first_cto
                .map_or(end, |cto| row.dts.saturating_add_signed(cto)),
        );
        state.provisional = end <= shown;
        media.delta = Some(delta);
        Ok(true)
    }

    /// Whether the audio still waits for a fragment that decides its anchor.
    #[cfg(test)]
    pub(super) fn copied_audio_waits(&self) -> bool {
        self.copied_audio
            .as_ref()
            .is_some_and(|state| state.provisional)
    }

    /// At the end of the stream no later fragment can correct a provisional
    /// anchor: place the audio still waiting for one.
    pub(super) fn settle_copied_audio(&mut self) -> Result<(), Fmp4Error> {
        let Some(state) = self.copied_audio.as_mut().filter(|state| state.provisional) else {
            return Ok(());
        };
        state.provisional = false;
        if let Some(mut last) = self.pending.pop() {
            self.place_copied_audio(&mut last)?;
            if !last.tracks.is_empty() {
                self.pending.push(last);
            }
            self.pending_bytes = self.pending.iter().map(Fragment::len).sum();
        }
        Ok(())
    }

    /// A fragment the landing discards ahead of the first planned boundary.
    /// Its video is dropped; its audio is kept and placed, because units the
    /// muxer interleaved before that boundary's picture can belong after it.
    /// `row` is what the index says of the fragment's video.
    pub fn lead_in(
        &mut self,
        mut fragment: Fragment,
        row: Option<IndexedFragment>,
    ) -> Result<(), Fmp4Error> {
        if self.copied_audio.is_none() {
            return Err(Fmp4Error::Unsupported(
                "only a copied-audio generation keeps lead-in audio".into(),
            ));
        }
        let row = match self.film_time_of(&fragment) {
            Some(_) => Some(row.ok_or_else(|| {
                Fmp4Error::Unsupported("a lead-in picture has no indexed decode time".into())
            })?),
            None => None,
        };
        let placed = match row {
            Some(row) => self.place_by_index(&mut fragment, row)?,
            None => false,
        };
        if placed {
            // The first planned picture must still be where the plan has it.
            self.media_time.as_mut().expect("placed").check_start = true;
        } else {
            self.on_film_time_at(&mut fragment, row.map(|row| row.dts))?;
        }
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
        if state.provisional || self.media_time.and_then(|media| media.delta).is_none() {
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
                // The muxer's time, moved onto the film without clamping.
                let delta = self
                    .media_time
                    .and_then(|media| media.delta)
                    .expect("checked above");
                let shift =
                    super::scale_signed(delta, self.video_timescale, state.clock.timescale());
                let second = i64::try_from(second)
                    .ok()
                    .and_then(|second| second.checked_add(shift))
                    .ok_or_else(|| Fmp4Error::Malformed("copied audio time overflows".into()))?;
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
