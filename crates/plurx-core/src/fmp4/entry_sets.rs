//! Parameter sets for the random access samples that lack them.
//!
//! A copy keeps its in-band VPS, SPS and PPS when a film redefines them
//! partway through. Played through, that decodes. A seek enters at a random
//! access sample, and one that does not repeat the set in force there decodes
//! with the sample entry's definition, or with whichever the decoder met last.
//! [`HevcActiveSets`] follows the definitions in decode order, and the copy
//! writes the ones in force into those samples.
//!
//! Only a fragment's first sample is written: the muxer starts a fragment at
//! every keyframe, and a segment starts at a fragment.
//!
//! The rule that keeps constant films byte-identical: a set is written only
//! where some definition of it, or of a set it is read against, differs from
//! the sample entry's. Everywhere else the sample entry already says what the
//! bare sample needs.

use super::hdr10_index::append_framed_nal;
use super::*;
use crate::hevc_configuration::parameter_set_id;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const VPS: u8 = 32;
const SPS: u8 = 33;
const PPS: u8 = 34;
const AUD: u8 = 35;

/// NAL type and the set's own id. Ordered as a decoder needs them: VPS, SPS,
/// then PPS.
type Key = (u8, u32);

/// The parameter sets in force at each point of a copied stream.
#[derive(Debug, Clone)]
pub struct HevcActiveSets {
    /// What a decoder holding the served init starts from.
    configured: BTreeMap<Key, Vec<u8>>,
    /// Types the sample entry leaves to the stream. The first fragment's sets
    /// are promoted into the served init, so they count as configured.
    unconfigured: BTreeSet<u8>,
    /// What is in force now. A set is missing until it is known.
    active: BTreeMap<Key, Vec<u8>>,
    /// Sets some definition of which differs from the sample entry's.
    varying: BTreeSet<Key>,
    fragments: u64,
}

impl HevcActiveSets {
    /// `from_film_start`: the stream begins with the film's first picture, so
    /// the sample entry's sets are in force until one is redefined. A stream
    /// that begins later may follow a redefinition it never carries; there a
    /// set is known only once the stream itself defines it.
    pub fn new(init: &Init, from_film_start: bool) -> Result<Self, Fmp4Error> {
        let mut configured = BTreeMap::new();
        if let Some(location) = locate_configuring_hvcc(&init.bytes)? {
            for nal in hvcc_parameter_set_nals(&init.bytes[location.payload])? {
                if let (Some(key), nal) = identified(nal) {
                    configured.insert(key, nal.to_vec());
                }
            }
        }
        Ok(Self {
            unconfigured: (VPS..=PPS)
                .filter(|kind| !configured.keys().any(|key| key.0 == *kind))
                .collect(),
            active: if from_film_start {
                configured.clone()
            } else {
                BTreeMap::new()
            },
            configured,
            varying: BTreeSet::new(),
            fragments: 0,
        })
    }

    /// Follow one fragment, whole, in decode order.
    fn observe(&mut self, video: &Track, fragment: &Fragment) -> Result<(), Fmp4Error> {
        let opening = self.fragments == 0;
        self.fragments += 1;
        for (_, sample) in fragment.samples_with_bytes(video.id) {
            let sample = sample.ok_or_else(|| {
                Fmp4Error::Malformed("a sample points past the end of its fragment".into())
            })?;
            for nal in hevc_parameter_set_nals(sample, video.nal_length_size) {
                if !base_layer(nal) {
                    continue;
                }
                let (Some(key), nal) = identified(nal) else {
                    // Which set this redefines is unknown, so none of its type
                    // is known any more.
                    let kind = hevc_nal_type(nal);
                    self.active.retain(|key, _| Some(key.0) != kind);
                    continue;
                };
                if opening && self.unconfigured.contains(&key.0) {
                    self.configured.entry(key).or_insert_with(|| nal.to_vec());
                }
                if self.configured.get(&key).map(Vec::as_slice) != Some(nal) {
                    self.varying.insert(key);
                }
                if self.active.get(&key).map(Vec::as_slice) != Some(nal) {
                    self.active.insert(key, nal.to_vec());
                }
            }
        }
        Ok(())
    }

    /// Whether a bare sample needs this set written. A PPS is read against its
    /// SPS and an SPS against its VPS, and a decoder that meets a redefined one
    /// drops the sets read against the old one.
    fn needed(&self, key: Key) -> bool {
        self.varying.contains(&key) || self.varying.iter().any(|varying| varying.0 < key.0)
    }

    /// A rolling copy: write the sets in force into this fragment's first
    /// sample if it is a random access sample that lacks them, and follow the
    /// fragment. `film_varies` is the source's census saying that the film
    /// redefines a set. Without it, sets are written once the stream has shown
    /// a redefinition. Answers whether the fragment changed.
    pub fn fill(
        &mut self,
        init: &Init,
        fragment: &mut Fragment,
        film_varies: bool,
    ) -> Result<bool, Fmp4Error> {
        let Some(video) = hevc_video(init) else {
            return Ok(false);
        };
        let missing: Vec<(Key, Vec<u8>)> = match entry_sample(fragment, video) {
            Some(sample) => {
                let defined = defined_sets(sample, video.nal_length_size);
                self.active
                    .iter()
                    .filter(|(key, _)| !defined.contains(key))
                    .map(|(key, nal)| (*key, nal.clone()))
                    .collect()
            }
            None => Vec::new(),
        };
        self.observe(video, fragment)?;
        let sets: Vec<&[u8]> = missing
            .iter()
            .filter(|(key, _)| film_varies || self.needed(*key))
            .map(|(_, nal)| nal.as_slice())
            .collect();
        write_sets(fragment, init, video, &sets)
    }
}

/// The HEVC video track whose samples can carry parameter sets.
fn hevc_video(init: &Init) -> Option<&Track> {
    init.video()
        .filter(|video| video.codec == Some(VideoCodec::Hevc) && video.nal_length_size != 0)
}

fn base_layer(nal: &[u8]) -> bool {
    nal.len() >= 2 && (u32::from(nal[0] & 1) << 5 | u32::from(nal[1] >> 3)) == 0
}

fn identified(nal: &[u8]) -> (Option<Key>, &[u8]) {
    let nal = without_trailing_zero_bytes(nal);
    let key = hevc_nal_type(nal).and_then(|kind| Some((kind, parameter_set_id(nal)?)));
    (key, nal)
}

fn defined_sets(sample: &[u8], length_size: u8) -> BTreeSet<Key> {
    hevc_parameter_set_nals(sample, length_size)
        .into_iter()
        .filter(|nal| base_layer(nal))
        .filter_map(|nal| identified(nal).0)
        .collect()
}

/// The fragment's first video sample, if a decoder can start there. A sample
/// whose units do not fill it exactly has no place to write a set, so it is
/// served as it was read.
fn entry_sample<'a>(fragment: &'a Fragment, video: &Track) -> Option<&'a [u8]> {
    first_video_sample(fragment, video).filter(|sample| {
        if visit_length_prefixed_hevc_nals(sample, video.nal_length_size, |_, _| {}).is_err() {
            return false;
        }
        length_prefixed_nals(sample, video.nal_length_size)
            .into_iter()
            .filter_map(hevc_nal_type)
            .find(|kind| *kind < 32)
            .is_some_and(|kind| (16..=21).contains(&kind))
    })
}

/// Write `sets`, in VPS, SPS, PPS order, into the fragment's first video
/// sample. The sample's own sets stay where they are.
fn write_sets(
    fragment: &mut Fragment,
    init: &Init,
    video: &Track,
    sets: &[&[u8]],
) -> Result<bool, Fmp4Error> {
    if sets.is_empty() {
        return Ok(false);
    }
    let mut first = true;
    rewrite_video_samples(fragment, &init.tracks, video.id, |sample| {
        if !std::mem::take(&mut first) {
            return Ok(sample.to_vec());
        }
        sample_with_sets(sample, video.nal_length_size, sets)
    })
}

fn sample_with_sets(sample: &[u8], length_size: u8, sets: &[&[u8]]) -> Result<Vec<u8>, Fmp4Error> {
    // After the access unit delimiter, which must come first. An SPS also
    // follows a VPS the sample carries itself, and a PPS an SPS, which they are
    // read against.
    let mut start = 0;
    let mut after_own_vps = 0;
    let mut after_own_sps = 0;
    let mut at = 0;
    let mut slice = false;
    visit_length_prefixed_hevc_nals(sample, length_size, |framed, kind| {
        at += framed.len();
        match kind {
            Some(AUD) if !slice => start = at,
            Some(VPS) if !slice => after_own_vps = at,
            Some(SPS) if !slice => after_own_sps = at,
            Some(0..=31) => slice = true,
            _ => {}
        }
    })?;
    let sps_at = start.max(after_own_vps);
    let pps_at = sps_at.max(after_own_sps);
    let grown: usize = sets.iter().map(|nal| nal.len() + 4).sum();
    let mut out = Vec::with_capacity(sample.len() + grown);
    let mut copied = 0;
    for (kind, at) in [(VPS, start), (SPS, sps_at), (PPS, pps_at)] {
        out.extend_from_slice(&sample[copied..at]);
        copied = at;
        for nal in sets.iter().filter(|nal| hevc_nal_type(nal) == Some(kind)) {
            append_framed_nal(&mut out, nal, length_size)?;
        }
    }
    out.extend_from_slice(&sample[copied..]);
    Ok(out)
}

/// The sets in force along a whole film, for the VOD copy that starts anywhere
/// in it. The index pass reads the film once ([`HevcEntrySetsScan`]); each
/// generation writes from this record by index row, so every generation serves
/// the same bytes for the same row.
///
/// Empty for a film whose random access samples all carry what they need.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HevcEntrySets {
    /// Distinct set definitions.
    sets: Vec<Vec<u8>>,
    /// From this row on, these definitions are in force, until the next entry.
    from_row: Vec<(u32, Vec<u32>)>,
}

impl HevcEntrySets {
    pub fn is_empty(&self) -> bool {
        self.from_row.is_empty()
    }

    pub(super) fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = vec_storage::<Vec<u8>>(self.sets.capacity())?
            .checked_add(vec_storage::<(u32, Vec<u32>)>(self.from_row.capacity())?)?;
        for set in &self.sets {
            bytes = bytes.checked_add(set.capacity())?;
        }
        for (_, sets) in &self.from_row {
            bytes = bytes.checked_add(vec_storage::<u32>(sets.capacity())?)?;
        }
        Some(bytes)
    }

    /// Write the sets in force at index row `row` into that row's fragment,
    /// if it starts with a random access sample that lacks them. Answers
    /// whether the fragment changed.
    pub fn fill(
        &self,
        init: &Init,
        fragment: &mut Fragment,
        row: usize,
    ) -> Result<bool, Fmp4Error> {
        let next = self
            .from_row
            .partition_point(|(first, _)| *first as usize <= row);
        let (Some((_, in_force)), Some(video)) = (
            next.checked_sub(1).map(|at| &self.from_row[at]),
            hevc_video(init),
        ) else {
            return Ok(false);
        };
        let Some(sample) = entry_sample(fragment, video) else {
            return Ok(false);
        };
        let defined = defined_sets(sample, video.nal_length_size);
        let mut missing = Vec::new();
        for index in in_force {
            let nal = self.sets.get(*index as usize).ok_or_else(|| {
                Fmp4Error::Malformed("an index row names a parameter set it does not hold".into())
            })?;
            if identified(nal).0.is_none_or(|key| !defined.contains(&key)) {
                missing.push(nal.as_slice());
            }
        }
        write_sets(fragment, init, video, &missing)
    }
}

// Bound retained scan data before the final index is sized. Charge each
// distinct definition once and each change by its compact references.
const SCAN_BUDGET: usize = 32 * 1024 * 1024;
type Snapshot = Vec<(Key, Arc<[u8]>)>;

/// Builds [`HevcEntrySets`] from a film read from its first picture.
#[derive(Debug)]
pub struct HevcEntrySetsScan {
    state: HevcActiveSets,
    rows: u32,
    /// The state at a row's start, recorded where it changed.
    states: Vec<(u32, Snapshot)>,
    definitions: BTreeSet<Arc<[u8]>>,
    remaining: usize,
    /// Every set some random access sample lacked.
    lacked: BTreeSet<Key>,
}

impl HevcEntrySetsScan {
    pub fn new(init: &Init) -> Result<Self, Fmp4Error> {
        Ok(Self {
            state: HevcActiveSets::new(init, true)?,
            rows: 0,
            states: Vec::new(),
            definitions: BTreeSet::new(),
            remaining: SCAN_BUDGET,
            lacked: BTreeSet::new(),
        })
    }

    /// The next index row's fragment.
    pub fn row(&mut self, init: &Init, fragment: &Fragment) -> Result<(), Fmp4Error> {
        let Some(video) = hevc_video(init) else {
            return Ok(());
        };
        if let Some(sample) = entry_sample(fragment, video) {
            let defined = defined_sets(sample, video.nal_length_size);
            self.lacked.extend(
                self.state
                    .active
                    .keys()
                    .filter(|key| !defined.contains(key)),
            );
        }
        self.record_state()?;
        self.state.observe(video, fragment)?;
        self.rows = self
            .rows
            .checked_add(1)
            .ok_or_else(|| Fmp4Error::Unsupported("too many index rows".into()))?;
        Ok(())
    }

    fn record_state(&mut self) -> Result<(), Fmp4Error> {
        let active = &self.state.active;
        if self.states.last().is_some_and(|(_, previous)| {
            previous
                .iter()
                .map(|(key, nal)| (key, nal.as_ref()))
                .eq(active.iter().map(|(key, nal)| (key, nal.as_slice())))
        }) {
            return Ok(());
        }

        let exhausted = || Fmp4Error::Unsupported("HEVC parameter set history too large".into());
        let bytes = size_of::<(u32, Snapshot)>() + active.len() * size_of::<(Key, Arc<[u8]>)>();
        self.remaining = self.remaining.checked_sub(bytes).ok_or_else(exhausted)?;
        let mut snapshot = Vec::with_capacity(active.len());
        for (&key, nal) in active {
            let shared = match self.definitions.get(nal.as_slice()) {
                Some(existing) => Arc::clone(existing),
                None => {
                    // Include the allocation header and the dictionary entry.
                    self.remaining = self
                        .remaining
                        .checked_sub(64)
                        .and_then(|left| left.checked_sub(nal.len()))
                        .ok_or_else(exhausted)?;
                    let shared: Arc<[u8]> = Arc::from(nal.as_slice());
                    self.definitions.insert(Arc::clone(&shared));
                    shared
                }
            };
            snapshot.push((key, shared));
        }
        self.states.push((self.rows, snapshot));
        Ok(())
    }

    pub fn finish(self) -> HevcEntrySets {
        if !self.lacked.iter().any(|key| self.state.needed(*key)) {
            return HevcEntrySets::default();
        }
        let mut known: BTreeMap<&[u8], u32> = BTreeMap::new();
        let mut table = HevcEntrySets::default();
        for (row, state) in &self.states {
            let mut in_force = Vec::new();
            for (_, nal) in state.iter().filter(|(key, _)| self.state.needed(*key)) {
                let index = *known.entry(nal.as_ref()).or_insert_with(|| {
                    table.sets.push(nal.to_vec());
                    table.sets.len() as u32 - 1
                });
                in_force.push(index);
            }
            if table
                .from_row
                .last()
                .is_none_or(|(_, last)| *last != in_force)
            {
                table.from_row.push((*row, in_force));
            }
        }
        table
    }
}

#[cfg(test)]
#[path = "entry_sets_tests.rs"]
mod tests;
