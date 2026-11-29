//! Which HEVC parameter sets a title defines more than once, and where.
//!
//! The parameter-set census (`plurx_core::transcode::hevc_census`) answers
//! one question per title: does any in-band VPS, SPS or PPS disagree with the
//! sample entry? That is all a copy needs to decide its recipe. Whoever has
//! to judge what the engine could do with such a title needs more: which
//! parameter-set id has how many definitions, and between which samples each
//! one changes. File 7018 (A Family Affair) is "varying" and has one VPS, one
//! SPS and exactly two definitions of PPS 0, the opening keyframe's and every
//! later sample's, which is a different problem from a film that redefines
//! PPS 0 at every shot.
//!
//! This reads the same keyframe copies the census reads, as the census reads
//! them, and keeps the definitions instead of one verdict. It is a sample of
//! seven keyframes, not the whole film: a definition that appears only
//! between two samples is not seen, and a change is located to the gap
//! before the sample that first shows it.
use plurx_core::fmp4::{FragmentReader, Init, Unit, VideoCodec};
use std::collections::BTreeMap;

const VPS: u8 = 32;
const SPS: u8 = 33;
const PPS: u8 = 34;

#[derive(Default)]
struct SetHistory {
    /// Each distinct definition, in the order first seen. The sample entry's
    /// come first.
    definitions: Vec<Vec<u8>>,
    /// The definition the sample entry holds for this id.
    sample_entry: Option<usize>,
    /// The definition each sampled keyframe carried, by sample position.
    samples: Vec<(f64, usize)>,
}

impl SetHistory {
    fn definition(&mut self, nal: &[u8]) -> usize {
        let nal = without_trailing_zero_bytes(nal);
        match self.definitions.iter().position(|known| known == nal) {
            Some(known) => known,
            None => {
                self.definitions.push(nal.to_vec());
                self.definitions.len() - 1
            }
        }
    }
}

/// The definitions seen for each parameter-set id over one title's samples.
#[derive(Default)]
pub(crate) struct ParameterSetSurvey {
    sets: BTreeMap<(u8, u32), SetHistory>,
}

impl ParameterSetSurvey {
    /// Take one census sample: the fragmented copy of the keyframe at
    /// `at_seconds`. A sample this cannot read adds nothing.
    pub(crate) fn observe(&mut self, at_seconds: f64, output: &[u8]) {
        let mut reader = FragmentReader::new();
        reader.push(output);
        let mut init: Option<Init> = None;
        while let Ok(Some(unit)) = reader.next_unit() {
            match unit {
                Unit::Init(parsed) => {
                    for nal in hvcc_parameter_sets(&parsed.bytes) {
                        if let Some(key) = parameter_set_key(nal) {
                            let set = self.sets.entry(key).or_default();
                            let definition = set.definition(nal);
                            set.sample_entry.get_or_insert(definition);
                        }
                    }
                    init = Some(parsed);
                }
                Unit::Fragment(fragment) => {
                    let Some(video) = init.as_ref().and_then(Init::video) else {
                        return;
                    };
                    if video.codec != Some(VideoCodec::Hevc) {
                        return;
                    }
                    let Some(track) = fragment.track(video.id) else {
                        continue;
                    };
                    if track.sample_count() == 0 {
                        continue;
                    }
                    for run in &track.runs {
                        let mut start = run.data_offset;
                        for sample in &run.samples {
                            let Some(bytes) = start
                                .checked_add(sample.size as usize)
                                .and_then(|end| fragment.bytes.get(start..end))
                            else {
                                return;
                            };
                            for nal in length_prefixed_nals(bytes, video.nal_length_size) {
                                let Some(key) = parameter_set_key(nal) else {
                                    continue;
                                };
                                let set = self.sets.entry(key).or_default();
                                let definition = set.definition(nal);
                                match set.samples.last_mut() {
                                    Some(last) if last.0 == at_seconds => last.1 = definition,
                                    _ => set.samples.push((at_seconds, definition)),
                                }
                            }
                            start += sample.size as usize;
                        }
                    }
                    // The keyframe's fragment is the observation.
                    return;
                }
                Unit::Trailer => {}
            }
        }
    }

    /// Whether any id was seen with more than one definition.
    pub(crate) fn varies(&self) -> bool {
        self.sets.values().any(|set| set.definitions.len() > 1)
    }

    /// One entry per parameter-set id, VPS then SPS then PPS: how many
    /// definitions it has, which one the sample entry holds, which one each
    /// sampled keyframe carried (`[seconds, definition]`), and the samples at
    /// which the definition differs from the sample before.
    pub(crate) fn report(&self) -> serde_json::Value {
        self.sets
            .iter()
            .map(|(&(kind, id), set)| {
                let mut samples = set.samples.clone();
                samples.sort_by(|a, b| a.0.total_cmp(&b.0));
                let changes: Vec<f64> = samples
                    .windows(2)
                    .filter(|pair| pair[0].1 != pair[1].1)
                    .map(|pair| pair[1].0)
                    .collect();
                serde_json::json!({
                    "type": match kind { VPS => "vps", SPS => "sps", _ => "pps" },
                    "id": id,
                    "definitions": set.definitions.len(),
                    "sample_entry": set.sample_entry,
                    "samples": samples,
                    "changes_at_s": changes,
                })
            })
            .collect()
    }
}

fn without_trailing_zero_bytes(nal: &[u8]) -> &[u8] {
    let end = nal
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |at| at + 1);
    &nal[..end]
}

fn length_prefixed_nals(sample: &[u8], length_size: u8) -> Vec<&[u8]> {
    let width = length_size as usize;
    let mut found = Vec::new();
    let mut at = 0usize;
    while width > 0 && at + width <= sample.len() {
        let length = sample[at..at + width]
            .iter()
            .fold(0usize, |length, byte| (length << 8) | *byte as usize);
        let start = at + width;
        let Some(nal) = start
            .checked_add(length)
            .and_then(|end| sample.get(start..end))
        else {
            break;
        };
        found.push(nal);
        at = start + length;
    }
    found
}

/// The NAL units of the first `hvcC` record in a sample's `moov`. A census
/// sample is FFmpeg's own single-entry output, so the first is the only one.
fn hvcc_parameter_sets(init: &[u8]) -> Vec<&[u8]> {
    let mut found = Vec::new();
    let Some(tag) = init.windows(4).position(|tag| tag == b"hvcC") else {
        return found;
    };
    let Some(size) = tag
        .checked_sub(4)
        .and_then(|at| init.get(at..at + 4))
        .map(|size| u32::from_be_bytes([size[0], size[1], size[2], size[3]]) as usize)
    else {
        return found;
    };
    let Some(record) = init.get(tag + 4..(tag - 4).saturating_add(size)) else {
        return found;
    };
    if record.len() < 23 {
        return found;
    }
    let mut at = 23usize;
    for _ in 0..record[22] {
        let Some(header) = record.get(at..at + 3) else {
            return found;
        };
        at += 3;
        for _ in 0..u16::from_be_bytes([header[1], header[2]]) {
            let Some(length) = record.get(at..at + 2) else {
                return found;
            };
            let length = u16::from_be_bytes([length[0], length[1]]) as usize;
            at += 2;
            let Some(nal) = record.get(at..at + length) else {
                return found;
            };
            found.push(nal);
            at += length;
        }
    }
    found
}

/// `(nal_unit_type, id)` of a VPS, SPS or PPS, or `None` for any other unit
/// and for one too short or malformed to carry its id.
fn parameter_set_key(nal: &[u8]) -> Option<(u8, u32)> {
    let kind = (nal.first()? >> 1) & 0x3f;
    let mut bits = Bits::new(nal.get(2..)?);
    let id = match kind {
        VPS => bits.read(4)?,
        SPS => {
            bits.read(4)?;
            let sub_layers = bits.read(3)?;
            bits.read(1)?;
            // profile_tier_level(1, sps_max_sub_layers_minus1), H.265 7.3.3.
            bits.skip(96)?;
            let mut present = Vec::new();
            for _ in 0..sub_layers {
                present.push((bits.read(1)? == 1, bits.read(1)? == 1));
            }
            if sub_layers > 0 {
                bits.skip(2 * (8 - sub_layers as usize))?;
            }
            for (profile, level) in present {
                bits.skip(usize::from(profile) * 88 + usize::from(level) * 8)?;
            }
            bits.exp_golomb()?
        }
        PPS => bits.exp_golomb()?,
        _ => return None,
    };
    Some((kind, id))
}

/// A bit reader over the start of a NAL unit's payload, with the emulation
/// prevention bytes (`00 00 03`) removed.
struct Bits {
    rbsp: Vec<u8>,
    at: usize,
}

impl Bits {
    fn new(payload: &[u8]) -> Self {
        // An SPS id sits within 96 + 16 + 7 × 96 bits of its start.
        let mut rbsp = Vec::with_capacity(128);
        let mut zeros = 0;
        for &byte in payload.iter().take(192) {
            if zeros >= 2 && byte == 3 {
                zeros = 0;
                continue;
            }
            zeros = if byte == 0 { zeros + 1 } else { 0 };
            rbsp.push(byte);
        }
        Self { rbsp, at: 0 }
    }

    fn read(&mut self, count: usize) -> Option<u32> {
        let mut value = 0u32;
        for _ in 0..count {
            let byte = *self.rbsp.get(self.at / 8)?;
            value = (value << 1) | u32::from((byte >> (7 - self.at % 8)) & 1);
            self.at += 1;
        }
        Some(value)
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        self.at = self.at.checked_add(count)?;
        (self.at <= self.rbsp.len() * 8).then_some(())
    }

    fn exp_golomb(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.read(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.read(zeros)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A NAL unit: the two-byte header for `kind`, then `payload`.
    fn nal(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut unit = vec![kind << 1, 1];
        unit.extend_from_slice(payload);
        unit
    }

    /// An SPS for `sub_layers` extra sub-layers whose id is `id` (below 3).
    fn sps(sub_layers: u8, id: u8) -> Vec<u8> {
        let mut payload = vec![(sub_layers << 1) | 1];
        payload.extend_from_slice(&[0x55; 12]);
        if sub_layers > 0 {
            // No sub-layer carries a profile or a level.
            payload.extend_from_slice(&[0, 0]);
        }
        // ue(v): 0 is `1`, 1 is `010`, 2 is `011`.
        payload.push(match id {
            0 => 0b1000_0000,
            1 => 0b0100_0000,
            _ => 0b0110_0000,
        });
        nal(SPS, &payload)
    }

    #[test]
    fn each_parameter_set_names_its_own_id() {
        assert_eq!(parameter_set_key(&nal(VPS, &[0x3f, 0xff])), Some((VPS, 3)));
        assert_eq!(parameter_set_key(&sps(0, 0)), Some((SPS, 0)));
        assert_eq!(parameter_set_key(&sps(0, 2)), Some((SPS, 2)));
        assert_eq!(parameter_set_key(&sps(2, 1)), Some((SPS, 1)));
        // pps_pic_parameter_set_id 0 and 5 (`00110`).
        assert_eq!(parameter_set_key(&nal(PPS, &[0xc0])), Some((PPS, 0)));
        assert_eq!(
            parameter_set_key(&nal(PPS, &[0b0011_0100])),
            Some((PPS, 5))
        );
        // A slice, and a set cut off before its id.
        assert_eq!(parameter_set_key(&nal(19, &[0xff])), None);
        assert_eq!(parameter_set_key(&nal(SPS, &[0x01, 0x55])), None);
    }

    #[test]
    fn emulation_prevention_bytes_are_not_part_of_an_id() {
        // Twelve zero profile bytes carry an emulation prevention byte after
        // every second one; the id that follows is still 1.
        let mut payload = vec![0x01];
        for _ in 0..6 {
            payload.extend_from_slice(&[0, 0, 3]);
        }
        payload.push(0b0100_0000);
        assert_eq!(parameter_set_key(&nal(SPS, &payload)), Some((SPS, 1)));
    }

    /// File 7018 (A Family Affair), 2026-11-28: one VPS, one SPS and two
    /// definitions of PPS 0, the opening keyframe's and every later
    /// sample's.
    #[test]
    fn a_title_with_two_definitions_of_one_pps_says_which_and_where() {
        let vps = nal(VPS, &[0x0f, 0xff]);
        let sps = sps(0, 0);
        let opening = nal(PPS, &[0xc0, 0x11]);
        let later = nal(PPS, &[0xc0, 0x22, 0, 0]);
        let mut survey = ParameterSetSurvey::default();
        for (key, entry) in [(&vps, true), (&sps, true), (&opening, true)] {
            let set = survey
                .sets
                .entry(parameter_set_key(key).expect("a parameter set"))
                .or_default();
            let definition = set.definition(key);
            if entry {
                set.sample_entry = Some(definition);
            }
        }
        for (at, pps) in [(0.0, &opening), (600.0, &later), (1500.0, &later)] {
            for unit in [&vps, &sps, pps] {
                let set = survey
                    .sets
                    .entry(parameter_set_key(unit).expect("a parameter set"))
                    .or_default();
                let definition = set.definition(unit);
                set.samples.push((at, definition));
            }
        }
        assert!(survey.varies());
        assert_eq!(
            survey.report(),
            serde_json::json!([
                {"type": "vps", "id": 0, "definitions": 1, "sample_entry": 0,
                 "samples": [[0.0, 0], [600.0, 0], [1500.0, 0]], "changes_at_s": []},
                {"type": "sps", "id": 0, "definitions": 1, "sample_entry": 0,
                 "samples": [[0.0, 0], [600.0, 0], [1500.0, 0]], "changes_at_s": []},
                {"type": "pps", "id": 0, "definitions": 2, "sample_entry": 0,
                 "samples": [[0.0, 0], [600.0, 1], [1500.0, 1]], "changes_at_s": [600.0]},
            ])
        );
    }

    #[test]
    fn length_prefixed_units_and_an_hvcc_record_are_walked() {
        let pps = nal(PPS, &[0xc0]);
        let mut sample = Vec::new();
        for unit in [&nal(19, &[1, 2, 3]), &pps] {
            sample.extend_from_slice(&(unit.len() as u32).to_be_bytes());
            sample.extend_from_slice(unit);
        }
        assert_eq!(length_prefixed_nals(&sample, 4)[1], pps.as_slice());
        // A length that runs past the sample ends the walk.
        sample.extend_from_slice(&[0, 0, 0, 9, 1]);
        assert_eq!(length_prefixed_nals(&sample, 4).len(), 2);

        let mut record = vec![0u8; 22];
        record.push(1);
        record.extend_from_slice(&[PPS, 0, 1]);
        record.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        record.extend_from_slice(&pps);
        let mut init = b"....".to_vec();
        init.extend_from_slice(&(record.len() as u32 + 8).to_be_bytes());
        init.extend_from_slice(b"hvcC");
        init.extend_from_slice(&record);
        assert_eq!(hvcc_parameter_sets(&init), vec![pps.as_slice()]);
        assert!(hvcc_parameter_sets(b"no record here").is_empty());
    }
}
