//! The decoder-configuration proof read from the source's own packets.
//!
//! The index pass gives the source's video one more output: a copy with no
//! bitstream filter, muxed as fragmented MP4 under the `hev1` tag (see
//! `docs/streaming/HEVC-PACKET-CONFIGURATION-PROOF.md`). Its `hvcC` is the
//! source's extradata verbatim and each sample is one demuxed source packet,
//! in-band parameter sets included. [`Scan`] reads those bytes. Nothing here
//! reads FFmpeg's log, so no other thread's output can change a verdict.
//!
//! The rules are the ones the retired `trace_headers` reader applied to
//! FFmpeg's printed fields, applied to bytes: one VPS, SPS and PPS, every
//! repetition byte-identical to the first, every slice on that PPS, the PPS
//! on that SPS, the SPS on that VPS, and no unit of another layer.

use super::{
    PacketInspection, Proof, RangeInspection, MISSING_EXTRADATA_CONFIGURATION,
    MULTILAYER_CONFIGURATION, PARAMETER_SETS_CHANGE, PARSER, REVISION,
    UNPROVED_SLICE_CONFIGURATION,
};

const VPS: u8 = 32;
const SPS: u8 = 33;
const PPS: u8 = 34;
/// Larger than any legal parameter set; a bound on retained bytes.
const MAX_PARAMETER_SET: usize = 65536;
/// `hvcC`'s fixed header, ISO/IEC 14496-15 8.3.3.1.
const HVCC_HEADER: usize = 23;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParameterSet {
    /// The NAL unit, header included, without trailing zero bytes.
    bytes: Vec<u8>,
    id: u32,
    /// The VPS an SPS names, or the SPS a PPS names.
    parent: Option<u32>,
}

/// Fail-closed reader of one source's HEVC packets.
#[derive(Debug, Default)]
pub struct Scan {
    /// A copy whose filter builds its decoder configuration from the first
    /// packet's in-band parameter sets (`hevc_mp4toannexb,extract_extradata`):
    /// the source's extradata may lack them, but they must precede the first
    /// slice. Any other copy ships the source's record, which must be whole.
    in_band_first: bool,
    length_size: Option<usize>,
    sets: [Option<ParameterSet>; 3],
    packets: u64,
    slices: u64,
    refusal: Option<String>,
    /// The digest of the one VPS, SPS and PPS, sealed by the first packet
    /// that has all three ([`Scan::inspect_packet`]).
    configuration_sha256: Option<String>,
    /// The copy keeps its in-band parameter sets ([`Scan::for_range_copy`]).
    retains: bool,
    /// The PPS was redefined: by a packet, or against the record.
    redefined: bool,
    /// A random access packet carried no PPS of its own.
    bare_entry: bool,
    /// What the packet being read has carried so far.
    packet_pps: bool,
    packet_slice: bool,
}

/// The domain of [`Scan`]'s configuration digest: the raw bytes of the VPS,
/// SPS and PPS it compares, in that order, each with a length prefix. The
/// retired trace reader's `v1` digest was over FFmpeg's printed fields, so a `v1` and a
/// `v2` digest of one source never agree.
const CONFIGURATION_DOMAIN: &[u8] = b"plurx.hevc-configuration.v2\0";
/// The domain of a retaining copy's digest: the VPS and SPS bytes and the
/// identity (id and SPS) of its one PPS, whose content may change. Ranges of
/// one film agree on it wherever they start.
const RETAINED_DOMAIN: &[u8] = b"plurx.hevc-configuration.retained.v1\0";

impl Scan {
    /// The scan for a copy recipe; `promotes_parameter_sets` is
    /// `CopyVideoOptions::promotes_parameter_sets` of the identity the pass
    /// proves.
    pub fn for_copy(promotes_parameter_sets: bool) -> Self {
        Self {
            in_band_first: promotes_parameter_sets,
            ..Self::default()
        }
    }

    /// The scan for one range of a live copy. `retains_parameter_sets` is
    /// `CopyVideoOptions::retains_hevc_parameter_sets`: such a copy ships
    /// every in-band set, so its PPS may be redefined under the same id and
    /// SPS, as chunk-encoded films do at their shot boundaries. It may not
    /// where a player could enter the film without the definition: once the
    /// PPS has two definitions, every random access packet must carry its own,
    /// or a seek there would decode with whichever came last. The VPS and SPS
    /// describe the stream the init promised and still may never change.
    pub fn for_range_copy(promotes_parameter_sets: bool, retains_parameter_sets: bool) -> Self {
        Self {
            retains: retains_parameter_sets,
            ..Self::for_copy(promotes_parameter_sets)
        }
    }

    /// The latched refusal, if any.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// Whether the latched refusal states a fact about the source's own
    /// configuration, which any other read would meet again. The caller still
    /// discards it when the read was damaged (`SourceFaults`).
    pub fn refused_configuration(&self) -> bool {
        self.refusal
            .as_deref()
            .is_some_and(|reason| super::CONFIGURATION_REFUSALS.contains(&reason))
    }

    fn reject(&mut self, reason: &str) {
        if self.refusal.is_none() {
            self.refusal = Some(reason.to_owned());
        }
    }

    /// The tap's decoder configuration record (`hvcC` payload, without its
    /// box header). Call once, before the first packet. A record without any
    /// parameter-set array is legal: a promoting copy's source may have one.
    pub fn configuration_record(&mut self, record: &[u8]) {
        if self.length_size.is_some() || self.packets > 0 {
            self.reject("decoder configuration record read twice");
            return;
        }
        if record.len() < HVCC_HEADER || record[0] != 1 {
            self.reject("malformed decoder configuration record");
            return;
        }
        self.length_size = Some(usize::from(record[21] & 3) + 1);
        let mut at = HVCC_HEADER;
        for _ in 0..record[22] {
            let Some(&[kind, high, low]) = record.get(at..at + 3) else {
                self.reject("malformed decoder configuration record");
                return;
            };
            at += 3;
            let nal_type = kind & 0x3f;
            for _ in 0..u16::from_be_bytes([high, low]) {
                let Some(&[high, low]) = record.get(at..at + 2) else {
                    self.reject("malformed decoder configuration record");
                    return;
                };
                let length = usize::from(u16::from_be_bytes([high, low]));
                let Some(unit) = record.get(at + 2..at + 2 + length) else {
                    self.reject("malformed decoder configuration record");
                    return;
                };
                at += 2 + length;
                if unit.first().map(|byte| (byte >> 1) & 0x3f) != Some(nal_type) {
                    self.reject("malformed decoder configuration record");
                    return;
                }
                match nal_type {
                    VPS | SPS | PPS => self.unit(unit),
                    // A record carries SEI and parameter sets only; a slice
                    // in it is not a configuration plurx can reason about.
                    0..=31 => self.reject("slice in decoder configuration record"),
                    _ => {}
                }
            }
        }
    }

    /// One source packet: a sample of the tap, NAL units with length prefixes.
    pub fn packet(&mut self, sample: &[u8]) {
        if self.refusal.is_some() {
            return;
        }
        let Some(length_size) = self.length_size else {
            self.reject("packet before the decoder configuration record");
            return;
        };
        if !self.in_band_first && self.sets.iter().any(Option::is_none) {
            self.reject(MISSING_EXTRADATA_CONFIGURATION);
            return;
        }
        self.packets += 1;
        self.packet_pps = false;
        self.packet_slice = false;
        let before = self.slices;
        let mut rest = sample;
        while !rest.is_empty() && self.refusal.is_none() {
            let Some(prefix) = rest.get(..length_size) else {
                self.reject("NAL unit length overruns its packet");
                return;
            };
            let length = prefix
                .iter()
                .fold(0usize, |value, &byte| (value << 8) | usize::from(byte));
            let Some(unit) = rest.get(length_size..length_size + length) else {
                self.reject("NAL unit length overruns its packet");
                return;
            };
            rest = &rest[length_size + length..];
            self.unit(unit);
        }
        if self.refusal.is_none() && self.slices == before {
            self.reject("video packet has no inspected slices");
        }
        // A promoting copy's record is the head's first packet, which a seeked
        // range never reads, so its range cannot tell a redefinition from the
        // record and always needs the entry's own PPS.
        if self.retains && self.bare_entry && (self.redefined || self.in_band_first) {
            self.reject(PARAMETER_SETS_CHANGE);
        }
    }

    fn unit(&mut self, unit: &[u8]) {
        let &[first, second, ..] = unit else {
            self.reject("malformed NAL unit header");
            return;
        };
        if first & 0x80 != 0 || second & 7 == 0 {
            self.reject("malformed NAL unit header");
            return;
        }
        let nal_type = (first >> 1) & 0x3f;
        let layer = ((first & 1) << 5) | (second >> 3);
        let slice = matches!(nal_type, 0..=9 | 16..=21);
        if matches!(nal_type, 10..=15 | 22..=31) {
            // Reserved picture types: a decoder that knows them would decode
            // pictures this reader cannot bind to a configuration.
            self.reject("reserved HEVC picture unit");
            return;
        }
        if !slice && !matches!(nal_type, VPS | SPS | PPS) {
            // AUD, SEI, end of sequence, filler, Dolby Vision's 62/63 and
            // reserved types carry no decoder configuration.
            return;
        }
        if layer != 0 {
            self.reject(MULTILAYER_CONFIGURATION);
            return;
        }
        if slice {
            self.slice(nal_type, &unit[2..]);
        } else {
            self.parameter_set(nal_type, unit);
        }
    }

    fn parameter_set(&mut self, nal_type: u8, unit: &[u8]) {
        let end = unit
            .iter()
            .rposition(|&byte| byte != 0)
            .map_or(0, |at| at + 1);
        let bytes = &unit[..end];
        if bytes.len() > MAX_PARAMETER_SET {
            self.reject("parameter set exceeds the parser limit");
            return;
        }
        let kind = usize::from(nal_type - VPS);
        self.packet_pps |= nal_type == PPS;
        let mut redefines = None;
        if let Some(previous) = &self.sets[kind] {
            if previous.bytes == bytes {
                return;
            }
            // Within one record (no packet read yet), or after a slice of the
            // picture it would apply to, a second definition is malformed.
            if !self.retains || nal_type != PPS || self.packets == 0 || self.packet_slice {
                self.reject(PARAMETER_SETS_CHANGE);
                return;
            }
            redefines = Some((previous.id, previous.parent));
        }
        let mut bits = Bits::new(bytes.get(2..).unwrap_or_default());
        let ids = match nal_type {
            VPS => bits.read(4).map(|id| (id, None)),
            SPS => sps_ids(&mut bits),
            _ => bits
                .ue()
                .filter(|&id| id <= 63)
                .and_then(|id| Some((id, Some(bits.ue().filter(|&sps| sps <= 15)?)))),
        };
        let Some((id, parent)) = ids else {
            self.reject("malformed parameter set");
            return;
        };
        if let Some(previous) = redefines {
            if previous != (id, parent) {
                self.reject(PARAMETER_SETS_CHANGE);
                return;
            }
            self.redefined = true;
        }
        self.sets[kind] = Some(ParameterSet {
            bytes: bytes.to_vec(),
            id,
            parent,
        });
    }

    fn slice(&mut self, nal_type: u8, payload: &[u8]) {
        let mut bits = Bits::new(payload);
        let pps = bits.read(1).and_then(|_first_slice_segment_in_pic| {
            if (16..=23).contains(&nal_type) {
                bits.read(1)?; // no_output_of_prior_pics_flag
            }
            bits.ue().filter(|&id| id <= 63)
        });
        let Some(pps) = pps else {
            self.reject("slice has no parsed PPS reference");
            return;
        };
        let [Some(vps), Some(sps), Some(pps_set)] = &self.sets else {
            self.reject(UNPROVED_SLICE_CONFIGURATION);
            return;
        };
        if pps_set.id != pps || pps_set.parent != Some(sps.id) || sps.parent != Some(vps.id) {
            self.reject(UNPROVED_SLICE_CONFIGURATION);
            return;
        }
        if !self.packet_slice {
            self.packet_slice = true;
            self.bare_entry |= (16..=21).contains(&nal_type) && !self.packet_pps;
        }
        self.slices += 1;
    }

    /// One source packet of a range, as [`Scan::packet`], with its evidence:
    /// `None` once the scan has refused, and for no packet after that. A
    /// reader that waits for the inspection of a packet must end on
    /// [`Scan::refusal`] instead.
    pub fn inspect_packet(&mut self, sample: &[u8]) -> Option<PacketInspection> {
        let before = self.slices;
        self.packet(sample);
        if self.refusal.is_some() {
            return None;
        }
        let configuration_sha256 = self.seal_configuration()?;
        Some(PacketInspection {
            sequence: self.packets - 1,
            slices: self.slices - before,
            configuration_sha256,
        })
    }

    /// The digest of the decoder configuration, once all of it is known: at
    /// the first packet for a complete record, or once the first packet's
    /// in-band sets were read for a promoting copy. A packet always has its
    /// sets by then: a slice on a missing set was refused.
    fn seal_configuration(&mut self) -> Option<String> {
        if self.configuration_sha256.is_none() {
            use sha2::{Digest, Sha256};
            let mut digest = Sha256::new();
            digest.update(if self.retains {
                RETAINED_DOMAIN
            } else {
                CONFIGURATION_DOMAIN
            });
            let constant = if self.retains { 2 } else { 3 };
            for set in &self.sets[..constant] {
                let bytes = &set.as_ref()?.bytes;
                digest.update((bytes.len() as u64).to_be_bytes());
                digest.update(bytes);
            }
            if self.retains {
                let pps = self.sets[2].as_ref()?;
                digest.update(pps.id.to_be_bytes());
                digest.update(pps.parent?.to_be_bytes());
            }
            self.configuration_sha256 = Some(format!("{:x}", digest.finalize()));
        }
        self.configuration_sha256.clone()
    }

    /// Close the packets drained from one range child. Range-local evidence
    /// only: a seeked range never read the packets before its first, so this
    /// can never become a whole-source [`Proof`]. The caller still checks the
    /// child's exit and matches every packet to its sample and clock.
    pub fn finish_range(mut self) -> Result<RangeInspection, String> {
        if self.slices == 0 || self.packets == 0 || self.sets.iter().any(Option::is_none) {
            self.reject("no complete pre-filter HEVC configuration scan");
        }
        if let Some(reason) = self.refusal.take() {
            return Err(reason);
        }
        let configuration_sha256 = self
            .seal_configuration()
            .ok_or_else(|| "missing inspected configuration".to_owned())?;
        Ok(RangeInspection {
            packets: self.packets,
            slices: self.slices,
            configuration_sha256,
        })
    }

    /// The whole-source proof. Call it only once the tap reached end of
    /// stream with its init and every fragment parsed, the child exited 0
    /// and the index was built. A tap that broke off is no evidence either
    /// way: the caller fails that pass as transient instead, so a short read
    /// never becomes a stored refusal.
    pub fn finish(mut self, source_object_version: String, stream_index: u32) -> Proof {
        if self.slices == 0 || self.packets == 0 || self.sets.iter().any(Option::is_none) {
            self.reject("no complete pre-filter HEVC configuration scan");
        }
        // The proof says the sets never change, whatever the copy may keep.
        if self.redefined {
            self.reject(PARAMETER_SETS_CHANGE);
        }
        let parser = if self.refusal.is_some() { PARSER } else { 0 };
        Proof {
            revision: REVISION,
            source_object_version,
            stream_index,
            source_node_id: String::new(),
            source_sha256: None,
            slices: self.slices,
            refusal: self.refusal,
            parser,
        }
    }
}

/// `sps_video_parameter_set_id`, then `sps_seq_parameter_set_id` after
/// `profile_tier_level(1, sps_max_sub_layers_minus1)` (H.265 7.3.2.2.1, 7.3.3).
fn sps_ids(bits: &mut Bits<'_>) -> Option<(u32, Option<u32>)> {
    let vps = bits.read(4)?;
    let max_sub_layers_minus1 = bits.read(3)?;
    if max_sub_layers_minus1 > 6 {
        return None;
    }
    bits.read(1)?; // sps_temporal_id_nesting_flag
    bits.skip(88 + 8)?; // general profile and general_level_idc
    let mut present = Vec::new();
    for _ in 0..max_sub_layers_minus1 {
        present.push((bits.read(1)? == 1, bits.read(1)? == 1));
    }
    if max_sub_layers_minus1 > 0 {
        bits.skip(2 * (8 - max_sub_layers_minus1))?; // reserved_zero_2bits
    }
    for (profile, level) in present {
        if profile {
            bits.skip(88)?;
        }
        if level {
            bits.skip(8)?;
        }
    }
    let id = bits.ue().filter(|&id| id <= 15)?;
    Some((id, Some(vps)))
}

/// Big-endian bits of an RBSP, emulation-prevention bytes removed.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
    zeros: u8,
    current: u8,
    remaining: u8,
}

impl<'a> Bits<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            at: 0,
            zeros: 0,
            current: 0,
            remaining: 0,
        }
    }

    fn byte(&mut self) -> Option<u8> {
        let mut byte = *self.bytes.get(self.at)?;
        self.at += 1;
        if self.zeros >= 2 && byte == 3 {
            byte = *self.bytes.get(self.at)?;
            self.at += 1;
            self.zeros = 0;
        }
        self.zeros = if byte == 0 { self.zeros + 1 } else { 0 };
        Some(byte)
    }

    fn read(&mut self, count: u32) -> Option<u32> {
        let mut value = 0u32;
        for _ in 0..count {
            if self.remaining == 0 {
                self.current = self.byte()?;
                self.remaining = 8;
            }
            self.remaining -= 1;
            value = (value << 1) | u32::from((self.current >> self.remaining) & 1);
        }
        Some(value)
    }

    fn skip(&mut self, count: u32) -> Option<()> {
        for _ in 0..count {
            self.read(1)?;
        }
        Some(())
    }

    fn ue(&mut self) -> Option<u32> {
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
    use super::super::CONFIGURATION_REFUSALS;
    use super::*;
    use crate::fmp4::{hevc_configuration_record, FragmentReader, Unit};

    /// x265, 64×64, one second, `repeat-headers=1`: every keyframe repeats
    /// the VPS, SPS and PPS of its `hvcC`. Each fixture is FFmpeg 9.1's
    /// output for the tap's own argv (`transcode::hevc_source_tap_args`).
    const REPEATED: &[u8] =
        include_bytes!("../../tests/fixtures/hevc-configuration/x265-repeated-headers.tap.mp4");
    /// The same stream followed by a 96×64 one through the concat demuxer: the
    /// record is the first stream's, and the second stream's keyframe carries
    /// a different SPS in band.
    const SPS_CHANGE: &[u8] =
        include_bytes!("../../tests/fixtures/hevc-configuration/x265-sps-change.tap.mp4");

    /// The same encode muxed to MPEG-TS first: Annex B extradata, which the
    /// tap's muxer rebuilds into an `hvcC` with the same NAL bytes, and
    /// Annex B packets it converts to length prefixes under `hev1` without
    /// dropping their parameter sets.
    const MPEGTS: &[u8] =
        include_bytes!("../../tests/fixtures/hevc-configuration/x265-mpegts-annexb.tap.mp4");

    /// An MP4 whose video track switches from a 64×64 to a 96×64 sample
    /// description mid-stream, with its sets only in the two `hvcC`s.
    /// FFmpeg hands the second record over as side data, which the MOV
    /// muxer drops; the tap's `hevc_mp4toannexb` writes its sets in band.
    const SAMPLE_DESCRIPTION_SWITCH: &[u8] = include_bytes!(
        "../../tests/fixtures/hevc-configuration/x265-sample-description-switch.tap.mp4"
    );

    /// The tap's record and its samples, read with the index pass's reader.
    fn tap(bytes: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut reader = FragmentReader::new();
        reader.push(bytes);
        let (mut record, mut track, mut samples) = (None, 0, Vec::new());
        while let Some(unit) = reader.next_unit().expect("tap parses") {
            match unit {
                Unit::Init(init) => {
                    track = init.video().expect("video track").id;
                    record = hevc_configuration_record(&init)
                        .expect("one hvcC")
                        .map(<[u8]>::to_vec);
                }
                Unit::Fragment(fragment) => samples.extend(
                    fragment
                        .samples_with_bytes(track)
                        .into_iter()
                        .map(|(_, bytes)| bytes.expect("sample inside mdat").to_vec()),
                ),
                Unit::Trailer => {}
            }
        }
        (record.expect("hvcC"), samples)
    }

    fn scan(mut scan: Scan, record: &[u8], samples: &[Vec<u8>]) -> Proof {
        scan.configuration_record(record);
        for sample in samples {
            scan.packet(sample);
        }
        scan.finish("source".into(), 0)
    }

    /// The record with its parameter-set arrays removed: the 23-byte `hvcC`
    /// of a WEB-DL whose sets live only in band.
    fn empty_record(record: &[u8]) -> Vec<u8> {
        let mut empty = record[..HVCC_HEADER].to_vec();
        empty[22] = 0;
        empty
    }

    fn length_prefixed(units: &[&[u8]]) -> Vec<u8> {
        units
            .iter()
            .flat_map(|unit| {
                let length = u32::try_from(unit.len()).expect("small unit");
                length.to_be_bytes().into_iter().chain(unit.iter().copied())
            })
            .collect()
    }

    fn units(sample: &[u8]) -> Vec<&[u8]> {
        let mut out = Vec::new();
        let mut rest = sample;
        while !rest.is_empty() {
            let length = u32::from_be_bytes(rest[..4].try_into().expect("prefix")) as usize;
            out.push(&rest[4..4 + length]);
            rest = &rest[4 + length..];
        }
        out
    }

    #[test]
    fn a_real_stream_that_repeats_its_record_in_band_is_proved() {
        let (record, samples) = tap(REPEATED);
        assert_eq!(samples.len(), 24);
        assert!(
            samples
                .iter()
                .filter(|sample| units(sample)
                    .iter()
                    .any(|unit| (unit[0] >> 1) & 0x3f == SPS))
                .count()
                >= 2,
            "the fixture repeats its SPS in band"
        );
        let proof = scan(Scan::for_copy(false), &record, &samples);
        assert_eq!(proof.refusal, None);
        assert_eq!(proof.slices, 24);
        assert_eq!(proof.revision, REVISION);
        assert!(proof.permits("source"));
    }

    #[test]
    fn an_annex_b_source_is_proved_from_its_rebuilt_record_and_in_band_sets() {
        let (record, samples) = tap(MPEGTS);
        assert_eq!(scan(Scan::for_copy(false), &record, &samples).refusal, None);
        let promoted = scan(Scan::for_copy(true), &empty_record(&record), &samples);
        assert!(promoted.permits("source"));
    }

    #[test]
    fn a_real_mid_stream_sps_change_is_a_configuration_refusal() {
        let (record, samples) = tap(SPS_CHANGE);
        let mut scanner = Scan::for_copy(false);
        scanner.configuration_record(&record);
        for sample in &samples {
            scanner.packet(sample);
        }
        assert_eq!(scanner.refusal(), Some(PARAMETER_SETS_CHANGE));
        assert!(scanner.refused_configuration());
        let proof = scanner.finish("source".into(), 0);
        assert!(!proof.permits("source"));
        assert_eq!(proof.parser, PARSER);
    }

    #[test]
    fn a_mid_stream_sample_description_switch_is_a_configuration_refusal() {
        let (record, samples) = tap(SAMPLE_DESCRIPTION_SWITCH);
        let in_band_sps: std::collections::BTreeSet<&[u8]> = samples
            .iter()
            .flat_map(|sample| units(sample))
            .filter(|unit| (unit[0] >> 1) & 0x3f == SPS)
            .collect();
        assert_eq!(in_band_sps.len(), 2, "both records' SPS reach the tap");
        let proof = scan(Scan::for_copy(false), &record, &samples);
        assert_eq!(proof.refusal.as_deref(), Some(PARAMETER_SETS_CHANGE));
        assert!(!proof.permits("source"));
    }

    /// The live copy's range reader: one inspection per packet, in order,
    /// all under one digest, closed by a range inspection that sums them.
    #[test]
    fn a_range_emits_one_inspection_per_packet_under_one_configuration() {
        let (record, samples) = tap(REPEATED);
        let mut scanner = Scan::for_copy(false);
        scanner.configuration_record(&record);
        let inspected: Vec<PacketInspection> = samples
            .iter()
            .map(|sample| scanner.inspect_packet(sample).expect("inspected"))
            .collect();
        let range = scanner.finish_range().expect("range closes");
        assert_eq!(range.packets, 24);
        assert_eq!(range.slices, 24);
        for (at, packet) in inspected.iter().enumerate() {
            assert_eq!(packet.sequence, at as u64);
            assert_eq!(packet.slices, 1);
            assert_eq!(packet.configuration_sha256, range.configuration_sha256);
        }
        // An Annex B source of the same encode has the same sets, so the
        // same digest; a promoting copy whose record lost them reads them
        // from the first packet and still agrees.
        let (annexb, annexb_samples) = tap(MPEGTS);
        for (record, promotes) in [(annexb.clone(), false), (empty_record(&annexb), true)] {
            let mut scanner = Scan::for_copy(promotes);
            scanner.configuration_record(&record);
            for sample in &annexb_samples {
                scanner.inspect_packet(sample).expect("inspected");
            }
            assert_eq!(
                scanner.finish_range().expect("closes").configuration_sha256,
                range.configuration_sha256
            );
        }
    }

    /// A refused range emits nothing from the refusing packet on, so a reader
    /// waiting on inspections ends on the refusal, and the range is no
    /// evidence either.
    #[test]
    fn a_refused_range_stops_emitting_and_closes_as_its_refusal() {
        let (record, samples) = tap(SPS_CHANGE);
        let mut scanner = Scan::for_copy(false);
        scanner.configuration_record(&record);
        let emitted = samples
            .iter()
            .map_while(|sample| scanner.inspect_packet(sample))
            .count();
        assert!(emitted > 0 && emitted < samples.len());
        assert_eq!(scanner.refusal(), Some(PARAMETER_SETS_CHANGE));
        for sample in &samples[emitted..] {
            assert_eq!(scanner.inspect_packet(sample), None);
        }
        assert_eq!(
            scanner.finish_range().err().as_deref(),
            Some(PARAMETER_SETS_CHANGE)
        );
        let mut empty = Scan::for_copy(false);
        empty.configuration_record(&record);
        assert!(empty.finish_range().is_err(), "a range of no packets");
    }

    /// `samples` with every random access packet's PPS replaced by `pps`, or
    /// dropped, and the packets from `from` on left out of the change before
    /// it: a film whose second chunk redefines its PPS.
    fn entries(samples: &[Vec<u8>], from: usize, pps: Option<&[u8]>) -> Vec<Vec<u8>> {
        let mut out = samples.to_vec();
        for sample in &mut out[from..] {
            let changed: Vec<Vec<u8>> = units(sample)
                .into_iter()
                .filter_map(|unit| {
                    if (unit[0] >> 1) & 0x3f != PPS {
                        return Some(unit.to_vec());
                    }
                    pps.map(<[u8]>::to_vec)
                })
                .collect();
            *sample = length_prefixed(&changed.iter().map(Vec::as_slice).collect::<Vec<_>>());
        }
        out
    }

    fn unit_of(sample: &[u8], kind: u8) -> Vec<u8> {
        units(sample)
            .into_iter()
            .find(|unit| (unit[0] >> 1) & 0x3f == kind)
            .expect("unit of that type")
            .to_vec()
    }

    fn range(
        mut scan: Scan,
        record: &[u8],
        samples: &[Vec<u8>],
    ) -> Result<RangeInspection, String> {
        scan.configuration_record(record);
        for sample in samples {
            if scan.inspect_packet(sample).is_none() {
                break;
            }
        }
        scan.finish_range()
    }

    /// The film A Family Affair: PPS 0 has two definitions, and every keyframe
    /// carries its own. A copy that keeps them decodes; one that deletes them,
    /// and the whole-source proof, still refuse.
    #[test]
    fn a_copy_that_keeps_its_sets_may_redefine_its_pps_at_every_entry() {
        let (record, samples) = tap(REPEATED);
        let second = samples
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, sample)| {
                units(sample)
                    .iter()
                    .any(|unit| (unit[0] >> 1) & 0x3f == PPS)
            })
            .map(|(at, _)| at)
            .expect("a second keyframe");
        let mut other = unit_of(&samples[second], PPS);
        *other.last_mut().expect("PPS payload") ^= 0x40;
        let film = entries(&samples, second, Some(&other));

        assert_eq!(
            range(Scan::for_range_copy(false, false), &record, &film)
                .err()
                .as_deref(),
            Some(PARAMETER_SETS_CHANGE),
            "a copy that deletes its sets is still refused"
        );
        let whole = range(Scan::for_range_copy(false, true), &record, &film).expect("kept");
        assert_eq!(whole.packets, film.len() as u64);
        // A seek into the second chunk meets its definition against the
        // record, and is the same film.
        let seeked =
            range(Scan::for_range_copy(false, true), &record, &film[second..]).expect("seeked");
        assert_eq!(seeked.configuration_sha256, whole.configuration_sha256);
        // A retained digest never passes for one of constant sets.
        let constant = range(Scan::for_range_copy(false, false), &record, &samples).expect("same");
        assert_ne!(constant.configuration_sha256, whole.configuration_sha256);
        // And a retaining scan is never a proof that they do not change.
        let proof = scan(Scan::for_range_copy(false, true), &record, &film);
        assert_eq!(proof.refusal.as_deref(), Some(PARAMETER_SETS_CHANGE));

        // An entry without its own PPS would decode with whichever came last:
        // refused whether the redefinition is before or after it.
        let mut after = film.clone();
        after.extend(entries(&samples[..second], 0, None));
        let mut before = entries(&samples[..second], 0, None);
        before.extend(film[second..].iter().cloned());
        for film in [after, before] {
            assert_eq!(
                range(Scan::for_range_copy(false, true), &record, &film)
                    .err()
                    .as_deref(),
                Some(PARAMETER_SETS_CHANGE)
            );
        }
        // Without a redefinition the record serves every entry, as before.
        let bare = entries(&samples, 0, None);
        assert!(range(Scan::for_range_copy(false, true), &record, &bare).is_ok());
    }

    #[test]
    fn a_copy_that_keeps_its_sets_still_refuses_another_stream_or_a_malformed_change() {
        let (record, samples) = tap(SPS_CHANGE);
        assert_eq!(
            range(Scan::for_range_copy(false, true), &record, &samples)
                .err()
                .as_deref(),
            Some(PARAMETER_SETS_CHANGE),
            "a new SPS is not the stream the init promised"
        );
        let (record, samples) = tap(REPEATED);
        let mut other = unit_of(&samples[0], PPS);
        *other.last_mut().expect("PPS payload") ^= 0x40;
        // The definition changes after the picture's first slice.
        let mut late = samples.clone();
        late[0].extend(length_prefixed(&[&other]));
        // A second PPS id: first_byte 0x44, then ue(1) ue(0).
        let renumbered = entries(&samples, 0, Some(&[0x44, 0x01, 0x58]));
        for film in [late, renumbered] {
            assert_eq!(
                range(Scan::for_range_copy(false, true), &record, &film)
                    .err()
                    .as_deref(),
                Some(PARAMETER_SETS_CHANGE)
            );
        }
    }

    #[test]
    fn an_incomplete_record_is_refused_unless_the_copy_promotes_in_band_sets() {
        let (record, samples) = tap(REPEATED);
        let empty = empty_record(&record);
        let refused = scan(Scan::for_copy(false), &empty, &samples);
        assert_eq!(
            refused.refusal.as_deref(),
            Some(MISSING_EXTRADATA_CONFIGURATION)
        );
        let promoted = scan(Scan::for_copy(true), &empty, &samples);
        assert_eq!(promoted.refusal, None);
        assert!(promoted.permits("source"));
    }

    #[test]
    fn a_promoting_copy_still_needs_its_sets_before_the_first_slice() {
        let (record, samples) = tap(REPEATED);
        let mut late = samples.clone();
        // The first packet loses its in-band sets: its slices name a PPS
        // nobody has defined yet.
        let first: Vec<&[u8]> = units(&samples[0])
            .into_iter()
            .filter(|unit| !matches!((unit[0] >> 1) & 0x3f, VPS | SPS | PPS))
            .collect();
        late[0] = length_prefixed(&first);
        let proof = scan(Scan::for_copy(true), &empty_record(&record), &late);
        assert_eq!(proof.refusal.as_deref(), Some(UNPROVED_SLICE_CONFIGURATION));
    }

    #[test]
    fn identical_repeats_with_trailing_zero_bytes_are_not_a_change() {
        let (record, samples) = tap(REPEATED);
        let padded: Vec<Vec<u8>> = samples
            .iter()
            .map(|sample| {
                let units: Vec<Vec<u8>> = units(sample)
                    .into_iter()
                    .map(|unit| {
                        let mut unit = unit.to_vec();
                        if matches!((unit[0] >> 1) & 0x3f, VPS | SPS | PPS) {
                            unit.extend([0, 0]);
                        }
                        unit
                    })
                    .collect();
                length_prefixed(&units.iter().map(Vec::as_slice).collect::<Vec<_>>())
            })
            .collect();
        assert_eq!(scan(Scan::for_copy(false), &record, &padded).refusal, None);
    }

    #[test]
    fn a_slice_of_another_layer_is_a_multilayer_refusal() {
        let (record, mut samples) = tap(REPEATED);
        let layered: Vec<Vec<u8>> = units(&samples[3])
            .into_iter()
            .map(|unit| {
                let mut unit = unit.to_vec();
                if matches!((unit[0] >> 1) & 0x3f, 0..=9 | 16..=21) {
                    unit[1] |= 1 << 3; // nuh_layer_id = 1
                }
                unit
            })
            .collect();
        samples[3] = length_prefixed(&layered.iter().map(Vec::as_slice).collect::<Vec<_>>());
        let mut scanner = Scan::for_copy(false);
        scanner.configuration_record(&record);
        samples.iter().for_each(|sample| scanner.packet(sample));
        assert_eq!(scanner.refusal(), Some(MULTILAYER_CONFIGURATION));
        assert!(scanner.refused_configuration());
    }

    #[test]
    fn a_slice_on_an_undefined_pps_is_refused() {
        let (record, mut samples) = tap(REPEATED);
        // TRAIL_R, first_slice_segment_in_pic_flag = 1, slice PPS id ue(1).
        let mut sample = samples[1].clone();
        sample.extend(length_prefixed(&[&[0x02, 0x01, 0xa0]]));
        samples[1] = sample;
        let proof = scan(Scan::for_copy(false), &record, &samples);
        assert_eq!(proof.refusal.as_deref(), Some(UNPROVED_SLICE_CONFIGURATION));
    }

    #[test]
    fn damaged_or_short_reads_are_inspection_refusals_not_facts_about_the_source() {
        let (record, samples) = tap(REPEATED);
        let mut truncated = samples.clone();
        let cut = truncated[2].len() - 1;
        truncated[2].truncate(cut);
        let mut aux_only = samples.clone();
        aux_only[2] = length_prefixed(&[&[0x46, 0x01, 0x50]]); // an AUD alone
        let mut reserved = samples.clone();
        reserved[2].extend(length_prefixed(&[&[0x14, 0x01, 0x80]])); // type 10
        for samples in [truncated, aux_only, reserved] {
            let mut scanner = Scan::for_copy(false);
            scanner.configuration_record(&record);
            samples.iter().for_each(|sample| scanner.packet(sample));
            assert!(!scanner.refused_configuration());
            let proof = scanner.finish("source".into(), 0);
            assert!(proof.refusal.is_some());
            assert!(!proof.permits("source"));
            assert!(!CONFIGURATION_REFUSALS.contains(&proof.refusal.as_deref().unwrap_or_default()));
        }
    }

    #[test]
    fn a_proof_needs_a_record_and_a_slice() {
        let (record, _) = tap(REPEATED);
        let proof = scan(Scan::for_copy(false), &record, &[]);
        assert!(proof.refusal.is_some());
        let mut scanner = Scan::for_copy(false);
        scanner.packet(&length_prefixed(&[&[0x02, 0x01, 0xc0]]));
        assert_eq!(
            scanner.refusal(),
            Some("packet before the decoder configuration record")
        );
    }

    #[test]
    fn rbsp_bits_skip_emulation_prevention_bytes() {
        let mut bits = Bits::new(&[0x00, 0x00, 0x03, 0x01, 0x80]);
        assert_eq!(bits.read(24), Some(1));
        assert_eq!(bits.ue(), Some(0));
        let mut bits = Bits::new(&[0b0010_1000]);
        assert_eq!(bits.ue(), Some(4));
    }
}
