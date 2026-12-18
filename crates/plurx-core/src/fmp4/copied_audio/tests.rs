use super::*;
use crate::fmp4::Sample;
use sha2::Digest;
use std::io::{Seek, Write};

const ORIGIN: u64 = 3_984;
const SOURCE: [u8; 32] = [7; 32];

fn header(units: u64) -> EvidenceHeader {
    EvidenceHeader {
        codec: CopiedAudioCodec::TrueHd,
        rate: 48_000,
        units,
        first_pts: 0,
        time_base: (1, 1000),
        source: SOURCE,
    }
}

/// Evidence for `units`, written as production writes it.
pub(crate) fn evidence_file(units: &[Vec<u8>], header: EvidenceHeader) -> std::fs::File {
    let mut writer =
        EvidenceWriter::new(tempfile::tempfile().expect("temp"), header).expect("writer");
    for unit in units {
        writer
            .push(UnitRecord::of(unit).expect("record"))
            .expect("push");
    }
    let mut file = writer.finish().expect("finish");
    file.seek(std::io::SeekFrom::Start(0)).expect("rewind");
    file
}

fn evidence(units: &[Vec<u8>]) -> Arc<CopiedAudioEvidence> {
    let file = evidence_file(units, header(0));
    Arc::new(CopiedAudioEvidence::from_file(file, &SOURCE).expect("evidence"))
}

/// A TrueHD-shaped stream: every unit is the same silence except a major
/// sync every `period` units.
fn silence(count: usize, period: usize) -> Vec<Vec<u8>> {
    (0..count)
        .map(|ordinal| {
            if ordinal % period == 0 {
                vec![0, 0, 0, 0, 0xf8, 0x72, 0x6f, 0xba, 1]
            } else {
                vec![0, 0, 0, 0, 1, 2, 3, 4]
            }
        })
        .collect()
}

fn located(
    clock: &CopiedAudioClock,
    units: &[Vec<u8>],
    first: usize,
    count: usize,
    jitter: i64,
) -> Located {
    let observed: Vec<&[u8]> = units[first..first + count]
        .iter()
        .map(Vec::as_slice)
        .collect();
    let second = (clock.tick(first as u64 + 1).expect("tick") as i64 + jitter) as u64;
    clock.locate(second, &observed).expect("no mismatch")
}

#[test]
fn distinct_units_locate_within_the_clock_error() {
    let units: Vec<Vec<u8>> = (0..400u32).map(|n| n.to_be_bytes().to_vec()).collect();
    let clock = CopiedAudioClock::new(evidence(&units), ORIGIN);
    for jitter in [-98, -48, 0, 30, 98] {
        assert_eq!(
            located(&clock, &units, 100, 16, jitter),
            Located::First(100)
        );
    }
    // A unique match on fewer than sixteen units is not yet trusted.
    assert_eq!(located(&clock, &units, 100, 15, 0), Located::Undecided);
}

#[test]
fn repeated_units_stay_undecided_until_a_distinct_unit_settles_them() {
    let units = silence(400, 32);
    let clock = CopiedAudioClock::new(evidence(&units), ORIGIN);
    // Units 97..=124 are bytewise identical: shifting by a unit still matches.
    assert_eq!(located(&clock, &units, 101, 20, 0), Located::Undecided);
    // Through the major sync at 128, only one shift agrees.
    assert_eq!(located(&clock, &units, 101, 30, 0), Located::First(101));
    assert_eq!(located(&clock, &units, 101, 30, -90), Located::First(101));
}

#[test]
fn a_run_the_source_never_had_is_refused() {
    let units: Vec<Vec<u8>> = (0..400u32).map(|n| n.to_be_bytes().to_vec()).collect();
    let clock = CopiedAudioClock::new(evidence(&units), ORIGIN);
    // Unit 102 missing: a gap is not a placement.
    let observed: Vec<&[u8]> = [100, 101, 103, 104]
        .iter()
        .map(|&n| units[n].as_slice())
        .collect();
    assert!(clock
        .locate(clock.tick(101).expect("tick"), &observed)
        .is_err());
    // Correct bytes far from their time are not evidence either.
    let observed: Vec<&[u8]> = units[100..120].iter().map(Vec::as_slice).collect();
    assert!(clock
        .locate(clock.tick(150).expect("tick"), &observed)
        .is_err());
}

#[test]
fn a_unit_belongs_to_the_entry_its_canonical_start_falls_in() {
    // 1 s boundaries on a 16 kHz video clock.
    assert!(!at_or_after(47_999, 48_000, 16_000, 16_000));
    assert!(at_or_after(48_000, 48_000, 16_000, 16_000));
    // A boundary that is not a whole audio tick: 1001/24000 s = 2002 ticks.
    assert!(!at_or_after(2_001, 48_000, 1_001, 24_000));
    assert!(at_or_after(2_002, 48_000, 1_001, 24_000));
    // 1/90000 s is 0.53 audio ticks: unit 0 starts before it, unit 1 after.
    assert!(!at_or_after(0, 48_000, 1, 90_000));
    assert!(at_or_after(1, 48_000, 1, 90_000));
}

#[test]
fn restamping_follows_the_source_ordinal_and_its_major_syncs() {
    let units = silence(64, 16);
    let clock = CopiedAudioClock::new(evidence(&units), ORIGIN);
    let mut fragment = audio_fragment(&units[14..20], 7, 0, 24);
    let mut next = 14;
    clock
        .restamp(&mut fragment, 7, &mut next)
        .expect("verified");
    assert_eq!(next, 20);
    let track = &fragment.tracks[0];
    assert_eq!(track.base_decode_time, ORIGIN + 14 * 40);
    let flags: Vec<_> = track
        .samples()
        .map(|sample| (sample.duration, sample.flags))
        .collect();
    assert_eq!(
        flags,
        [
            (40, 0x0101_0000),
            (40, 0x0101_0000),
            (40, 0x0200_0000),
            (40, 0x0101_0000),
            (40, 0x0101_0000),
            (40, 0x0101_0000),
        ]
    );
    // Unit 16 again where 17 belongs: a duplicate is refused.
    let mut repeat = audio_fragment(&units[16..18], 7, 0, 40);
    let mut next = 17;
    assert!(clock.restamp(&mut repeat, 7, &mut next).is_err());
}

#[test]
fn units_at_or_after_a_boundary_move_out_with_their_bytes() {
    let units: Vec<Vec<u8>> = (0..10u8).map(|n| vec![n; 3 + usize::from(n)]).collect();
    // Units start at film tick 47_800; the 1 s boundary is at 48_000.
    let mut fragment = audio_fragment(&units, 2, 47_800, 40);
    let moved = take_audio_from(&mut fragment, 2, 48_000, 16_000, 16_000).expect("units after");
    let kept: Vec<_> = fragment
        .samples_with_bytes(2)
        .into_iter()
        .map(|(_, b)| b.expect("bytes").to_vec())
        .collect();
    let taken: Vec<_> = moved
        .samples_with_bytes(2)
        .into_iter()
        .map(|(_, b)| b.expect("bytes").to_vec())
        .collect();
    assert_eq!(kept, units[..5]);
    assert_eq!(taken, units[5..]);
    assert_eq!(moved.tracks[0].base_decode_time, 48_000);
    // Nothing after the boundary: nothing moves and the fragment is intact.
    assert!(take_audio_from(&mut fragment, 2, 48_000, 16_000, 16_000).is_none());
    assert_eq!(fragment.tracks[0].sample_count(), 5);
}

#[test]
fn evidence_reads_back_any_range_of_its_records() {
    let units: Vec<Vec<u8>> = (0..10_000u32).map(|n| n.to_be_bytes().to_vec()).collect();
    let evidence = evidence(&units);
    assert_eq!(evidence.header().units, 10_000);
    assert_eq!(evidence.header().unit_ticks(), 40);
    let mut records = Vec::new();
    evidence.read(9_990, 100, &mut records).expect("read");
    assert_eq!(records.len(), 10);
    for (record, unit) in records.iter().zip(&units[9_990..]) {
        assert!(record.matches(unit));
    }
    // A clock reads past its window and back again.
    let clock = CopiedAudioClock::new(evidence, ORIGIN);
    for ordinal in [0, 9_999, 4_096, 5] {
        assert!(clock
            .matches(ordinal, &units[ordinal as usize])
            .expect("read"));
    }
    assert!(!clock.matches(10_000, &units[0]).expect("past the end"));
}

#[test]
fn evidence_of_another_version_is_stale() {
    let mut file = evidence_file(&[vec![1, 2, 3]], header(0));
    file.seek(std::io::SeekFrom::Start(8)).expect("seek");
    file.write_all(&(EVIDENCE_VERSION + 1).to_le_bytes())
        .expect("write");
    file.seek(std::io::SeekFrom::Start(0)).expect("rewind");
    assert!(matches!(
        CopiedAudioEvidence::from_file(file, &SOURCE),
        Err(EvidenceError::Stale { version }) if version == EVIDENCE_VERSION + 1
    ));
}

#[test]
fn truncated_unfinished_or_foreign_evidence_is_refused() {
    let units = silence(64, 16);
    let file = evidence_file(&units, header(0));
    file.set_len(evidence::HEADER_BYTES + 63 * evidence::RECORD_BYTES)
        .expect("truncate");
    assert!(matches!(
        CopiedAudioEvidence::from_file(file, &SOURCE),
        Err(EvidenceError::Invalid(_))
    ));
    let file = evidence_file(&units, header(0));
    file.set_len(40).expect("truncate");
    assert!(matches!(
        CopiedAudioEvidence::from_file(file, &SOURCE),
        Err(EvidenceError::Invalid(_))
    ));
    // A writer that never finished left its header zeroed.
    let mut unfinished = tempfile::tempfile().expect("temp");
    unfinished
        .write_all(&[0; (evidence::HEADER_BYTES + evidence::RECORD_BYTES) as usize])
        .expect("write");
    unfinished
        .seek(std::io::SeekFrom::Start(0))
        .expect("rewind");
    assert!(matches!(
        CopiedAudioEvidence::from_file(unfinished, &SOURCE),
        Err(EvidenceError::Invalid(_))
    ));
    let file = evidence_file(&units, header(0));
    assert!(matches!(
        CopiedAudioEvidence::from_file(file, &[8; 32]),
        Err(EvidenceError::Invalid(_))
    ));
}

#[test]
fn a_record_reads_from_its_framehash_line() {
    let unit = b"truehd access unit";
    let hex = hex::encode(sha2::Sha256::digest(unit));
    assert_eq!(
        UnitRecord::from_hex(unit.len() as u64, &hex),
        UnitRecord::of(unit)
    );
    assert_eq!(UnitRecord::from_hex(0, &hex), None);
    assert_eq!(UnitRecord::from_hex(70_000, &hex), None);
    assert_eq!(UnitRecord::from_hex(18, &hex[..60]), None);
}

fn audio_fragment(units: &[Vec<u8>], track_id: u32, tfdt: u64, duration: u32) -> Fragment {
    let bytes: Vec<u8> = units.concat();
    let samples = units
        .iter()
        .map(|unit| Sample {
            duration,
            size: unit.len() as u32,
            size_at: None,
            flags: 0,
            cto: 0,
        })
        .collect();
    Fragment {
        mdat_payload: 0..bytes.len(),
        bytes,
        tracks: vec![TrackFragment {
            track_id,
            base_decode_time: tfdt,
            runs: vec![Run {
                version: 0,
                composition_offsets_present: false,
                data_offset: 0,
                data_offset_at: None,
                samples,
            }],
        }],
    }
}
