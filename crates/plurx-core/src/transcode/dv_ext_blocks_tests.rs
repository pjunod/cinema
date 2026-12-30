//! Round trips of extension blocks plurx has no typed reading for.
//!
//! The oracle is not the crate: [`bits_contain`] looks for each block's
//! `ext_block_level` byte followed by its payload in the RPU's own bits, so a
//! parser and writer that agreed with each other on the wrong bytes would
//! still fail here.

use dolby_vision::rpu::dovi_rpu::DoviRpu;
use dolby_vision::rpu::extension_metadata::blocks::{ExtMetadataBlock, ReservedExtMetadataBlock};
use dolby_vision::rpu::extension_metadata::{DmData, WithExtMetadataBlocks};

use super::synthetic::{self, BLOCKS, UNKNOWN_LEVEL};
use super::*;

const P8_PIECEWISE: &[u8] = include_bytes!("../../tests/fixtures/dv-runtime/p8-piecewise.nal");

/// The first RPU of the owned P7 FEL clip the P7 vector is made from: real
/// CM v2.9 and CM v4.0 display metadata. (`testfixtures::p7_rpu` carries CM
/// v2.9 only, so nothing could be added to its CM v4.0 data.)
fn p7() -> Vec<u8> {
    let clip = include_bytes!("../../tests/fixtures/dv-synthetic/source-p7-fel.mp4");
    let mut reader = crate::fmp4::FragmentReader::new();
    reader.push(clip);
    let mut init = None;
    while let Some(unit) = reader.next_unit().expect("clip parses") {
        match unit {
            crate::fmp4::Unit::Init(i) => init = Some(i),
            crate::fmp4::Unit::Fragment(fragment) => {
                let init = init.as_ref().expect("init first");
                let video = init.video().expect("video");
                let width = usize::from(video.nal_length_size);
                let mut first = None;
                let mut copy = fragment.clone();
                crate::fmp4::rewrite_video_samples(&mut copy, &init.tracks, video.id, |sample| {
                    let mut at = 0;
                    while first.is_none() && at + width <= sample.len() {
                        let len = sample[at..at + width]
                            .iter()
                            .fold(0usize, |n, b| n << 8 | usize::from(*b));
                        let nal = &sample[at + width..at + width + len];
                        if (nal[0] >> 1) & 0x3f == 62 {
                            first = Some(nal.to_vec());
                        }
                        at += width + len;
                    }
                    Ok(sample.to_vec())
                })
                .expect("samples");
                if let Some(rpu) = first {
                    return rpu;
                }
            }
            crate::fmp4::Unit::Trailer => {}
        }
    }
    panic!("the clip carries an RPU")
}

/// The RPU payload's bits, emulation prevention removed, NAL header skipped.
fn rbsp_bits(nal: &[u8]) -> Vec<bool> {
    let mut rbsp = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &byte in &nal[2..] {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        rbsp.push(byte);
    }
    rbsp.iter()
        .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1))
        .collect()
}

fn bits_of(bytes: &[u8]) -> Vec<bool> {
    bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1))
        .collect()
}

/// Whether `level` then `payload` sits anywhere in the RPU's bits, behind
/// the ue(v) `ext_block_length` the syntax puts before them.
fn bits_contain(nal: &[u8], level: u8, payload: &[u8]) -> bool {
    let mut needle = ue_bits(payload.len() as u64);
    needle.extend(bits_of(&[level]));
    needle.extend(bits_of(payload));
    rbsp_bits(nal).windows(needle.len()).any(|w| w == needle)
}

fn ue_bits(value: u64) -> Vec<bool> {
    let coded = value + 1;
    let width = 64 - coded.leading_zeros() as usize;
    let mut out = vec![false; width - 1];
    out.extend((0..width).rev().map(|bit| coded >> bit & 1 == 1));
    out
}

fn untyped_by_level(blocks: &[ExtBlock]) -> Vec<(u8, Vec<u8>)> {
    let mut out: Vec<_> = untyped(blocks)
        .into_iter()
        .map(|b| (b.level, b.payload.clone()))
        .collect();
    out.sort();
    out
}

fn expected(frame: u32) -> Vec<(u8, Vec<u8>)> {
    let mut out: Vec<_> = BLOCKS
        .iter()
        .map(|&(level, length)| (level, synthetic::payload(level, length, frame)))
        .collect();
    out.sort();
    out
}

/// Synthetic L15, L18, an extended L11 and level 200 survive parse → write →
/// parse with their level numbers and byte-identical payloads, on a Profile 7
/// FEL RPU and a Profile 8.1 one.
///
/// Upstream `dolby_vision` 3.4.0 (and dovi_tool 2.3.4, which builds it)
/// refuses the RPU at the first unknown level — `parse_block` reaches its
/// `Reserved` arm only through an `ensure!(false)` — and could not write a
/// reserved block or report its level if it did. PLURX-PATCH 6.
#[test]
fn unknown_extension_levels_round_trip_with_their_level_and_bytes() {
    for (name, source) in [("p7", p7()), ("p8.1", P8_PIECEWISE.to_vec())] {
        for frame in [0u32, 1, 4097] {
            let injected = synthetic::inject_nal(&source, frame)
                .unwrap_or_else(|error| panic!("{name} frame {frame}: {error}"));

            // Independent of the crate: the bytes are in the bitstream.
            for &(level, length) in &BLOCKS {
                let payload = synthetic::payload(level, length, frame);
                assert!(
                    bits_contain(&injected, level, &payload),
                    "{name} frame {frame}: level {level} not in the written bits"
                );
            }

            // The parser reads them back by level, verbatim and untyped.
            let blocks = ext_blocks_of_nal(&injected).expect("parse injected");
            assert_eq!(untyped_by_level(&blocks), expected(frame), "{name}");

            // A parse and an unmodified write is the identity, byte for byte
            // (the crate checks the CRC32 it recomputes against the parsed one).
            let reparsed = DoviRpu::parse_unspec62_nalu(&injected).expect("reparse");
            assert!(!reparsed.modified);
            let rewritten = reparsed.write_hevc_unspec62_nalu().expect("rewrite");
            assert_eq!(rewritten, injected, "{name}: the round trip moved a byte");
        }
    }
}

/// Every level the source already had is still there, typed, with the bytes
/// it had: injection adds blocks, it does not disturb the ones plurx reads.
#[test]
fn injection_keeps_the_sources_own_blocks() {
    for source in [p7(), P8_PIECEWISE.to_vec()] {
        let before = ext_blocks_of_nal(&source).expect("source");
        assert!(
            before.iter().all(|b| b.typed),
            "fixture has no untyped block"
        );
        let after = ext_blocks_of_nal(&synthetic::inject_nal(&source, 7).expect("fixture"))
            .expect("fixture");
        for block in before.iter().filter(|b| b.level != 11) {
            assert!(after.contains(block), "lost {block:?}");
        }
    }
}

/// The Profile 7 → 8.1 rewrite (`convert_with_mode(To81)`, what `dvconvert`
/// and the disk refit run on every frame) keeps every untyped block.
#[test]
fn profile_81_conversion_keeps_unknown_levels() {
    let injected = synthetic::inject_nal(&p7(), 3).expect("fixture");
    let mut rpu = DoviRpu::parse_unspec62_nalu(&injected).expect("fixture");
    rpu.convert_with_mode(2).expect("to 8.1");
    let converted = rpu.write_hevc_unspec62_nalu().expect("write 8.1");
    let blocks = ext_blocks_of_nal(&converted).expect("fixture");
    assert_eq!(untyped_by_level(&blocks), expected(3));
    for &(level, length) in &BLOCKS {
        assert!(bits_contain(
            &converted,
            level,
            &synthetic::payload(level, length, 3)
        ));
    }
}

/// A four-byte L11 is typed only when its typed fields can write back every
/// bit it carried. One using byte 1's top bits or byte 3 — what an extended
/// L11 may do — is kept verbatim instead of being silently normalised.
#[test]
fn an_l11_the_typed_block_cannot_carry_is_kept_verbatim() {
    let cases: [(&[u8; 4], bool); 4] = [
        (&[1, 0x10, 0, 0], true),        // cinema, reference mode: typed
        (&[1, 0x00, 0x7f, 0], true),     // byte 2 is a field the type keeps
        (&[1, 0xe0, 0, 0], false),       // byte 1's top three bits
        (&[0x21, 0x00, 0, 0x5a], false), // content type > 15, byte 3 set
    ];
    for (bytes, typed) in cases {
        let mut rpu = DoviRpu::parse_unspec62_nalu(&p7()).expect("fixture");
        let Some(DmData::V40(cm)) = rpu
            .vdr_dm_data
            .as_mut()
            .expect("fixture")
            .cmv40_metadata
            .as_mut()
        else {
            panic!("fixture has CM v4.0")
        };
        cm.blocks_mut().retain(|b| b.level() != 11);
        cm.blocks_mut()
            .push(ExtMetadataBlock::Reserved(ReservedExtMetadataBlock {
                ext_block_length: 4,
                ext_block_level: 11,
                data: bytes.to_vec(),
            }));
        cm.update_extension_block_info();
        rpu.modified = true;
        let nal = rpu.write_hevc_unspec62_nalu().expect("fixture");

        let blocks = ext_blocks_of_nal(&nal).expect("fixture");
        let l11 = blocks.iter().find(|b| b.level == 11).expect("L11");
        assert_eq!(l11.typed, typed, "{bytes:02x?}");
        assert_eq!(l11.payload, bytes.to_vec(), "{bytes:02x?}");
        let again = DoviRpu::parse_unspec62_nalu(&nal).expect("fixture");
        assert_eq!(again.write_hevc_unspec62_nalu().expect("fixture"), nal);
    }
}

/// An unknown level in CM v2.9 data is kept the same way.
#[test]
fn an_unknown_level_in_cm_v29_data_round_trips() {
    let mut rpu = DoviRpu::parse_unspec62_nalu(&p7()).expect("fixture");
    let Some(DmData::V29(cm)) = rpu
        .vdr_dm_data
        .as_mut()
        .expect("fixture")
        .cmv29_metadata
        .as_mut()
    else {
        panic!("fixture has CM v2.9")
    };
    let payload = synthetic::payload(UNKNOWN_LEVEL, 6, 0);
    cm.blocks_mut()
        .push(ExtMetadataBlock::Reserved(ReservedExtMetadataBlock {
            ext_block_length: 6,
            ext_block_level: UNKNOWN_LEVEL,
            data: payload.clone(),
        }));
    cm.update_extension_block_info();
    rpu.modified = true;
    let nal = rpu.write_hevc_unspec62_nalu().expect("fixture");
    assert!(bits_contain(&nal, UNKNOWN_LEVEL, &payload));
    let blocks = ext_blocks_of_nal(&nal).expect("fixture");
    assert!(blocks.contains(&ExtBlock {
        dm: DmVersion::CmV29,
        level: UNKNOWN_LEVEL,
        payload,
        typed: false,
    }));
}

/// A reserved block whose payload does not match its declared length is a
/// refusal on write, not a malformed RPU.
#[test]
fn a_reserved_block_with_the_wrong_byte_count_will_not_write() {
    let mut rpu = DoviRpu::parse_unspec62_nalu(&p7()).expect("fixture");
    let Some(DmData::V40(cm)) = rpu
        .vdr_dm_data
        .as_mut()
        .expect("fixture")
        .cmv40_metadata
        .as_mut()
    else {
        panic!()
    };
    cm.blocks_mut()
        .push(ExtMetadataBlock::Reserved(ReservedExtMetadataBlock {
            ext_block_length: 5,
            ext_block_level: 15,
            data: vec![1, 2, 3],
        }));
    cm.update_extension_block_info();
    rpu.modified = true;
    assert!(rpu.write_hevc_unspec62_nalu().is_err());
}

/// The synthetic payloads say what they are.
#[test]
fn the_p7_fixture_carries_what_these_tests_need() {
    let rpu = DoviRpu::parse_unspec62_nalu(&p7()).expect("fixture");
    assert_eq!(rpu.dovi_profile, 7);
    let blocks = ext_blocks(&rpu).expect("fixture");
    let has = |dm, level| {
        blocks
            .iter()
            .any(|b| b.dm == dm && b.level == level && b.typed)
    };
    assert!(has(DmVersion::CmV29, 1), "CM v2.9 data");
    assert!(has(DmVersion::CmV40, 11), "CM v4.0 data with a typed L11");
    assert!(has(DmVersion::CmV40, 254));
}

#[test]
fn synthetic_payloads_are_tagged_and_deterministic() {
    for &(level, length) in &BLOCKS {
        let p = synthetic::payload(level, length, 9);
        assert_eq!(p.len() as u64, length);
        assert_eq!(&p[..3], synthetic::TAG);
        assert_eq!(p[3], level);
        assert_eq!(p, synthetic::payload(level, length, 9));
        if length >= 8 {
            // Long enough for the whole frame index.
            assert_ne!(p, synthetic::payload(level, length, 10));
        }
    }
    assert_eq!(
        level_numbers(
            &ext_blocks_of_nal(&synthetic::inject_nal(&p7(), 0).expect("fixture"))
                .expect("fixture")
        )
        .iter()
        .filter(|l| [15u8, 18, UNKNOWN_LEVEL].contains(l))
        .count(),
        3
    );
}

/// Writes `extra` verbatim blocks into a copy of the P7 fixture's CM v2.9 or
/// v4.0 data, without sorting, and returns the NAL.
fn with_verbatim(v40: bool, extra: &[(u8, Vec<u8>)], sort: bool) -> Vec<u8> {
    let mut rpu = DoviRpu::parse_unspec62_nalu(&p7()).expect("fixture");
    let dm = rpu.vdr_dm_data.as_mut().expect("fixture");
    let data = if v40 {
        dm.cmv40_metadata.as_mut()
    } else {
        dm.cmv29_metadata.as_mut()
    };
    let push = |blocks: &mut Vec<ExtMetadataBlock>| {
        for (level, payload) in extra {
            blocks.push(ExtMetadataBlock::Reserved(ReservedExtMetadataBlock {
                ext_block_length: payload.len() as u64,
                ext_block_level: *level,
                data: payload.clone(),
            }));
        }
    };
    match data.expect("fixture has both DM versions") {
        DmData::V29(cm) => {
            push(cm.blocks_mut());
            if sort {
                cm.update_extension_block_info();
            } else {
                let n = cm.blocks_ref().len() as u64;
                cm.set_num_ext_blocks(n);
            }
        }
        DmData::V40(cm) => {
            push(cm.blocks_mut());
            if sort {
                cm.update_extension_block_info();
            } else {
                let n = cm.blocks_ref().len() as u64;
                cm.set_num_ext_blocks(n);
            }
        }
    }
    rpu.modified = true;
    rpu.write_hevc_unspec62_nalu().expect("write")
}

/// A level plurx knows, in a shape its typed reading cannot carry exactly —
/// an L8 of a length no published layout has, an L1 grown past five bytes,
/// a CM v4.0-only level inside CM v2.9 data — no longer makes the whole RPU
/// unreadable. Dolby has grown levels before (L8 10 → 25 bytes, L9 1 → 17);
/// each is kept verbatim instead.
#[test]
fn a_known_level_in_a_new_shape_is_kept_verbatim() {
    let cases: [(bool, u8, usize); 4] =
        [(true, 8, 30), (true, 10, 40), (false, 1, 9), (false, 3, 2)];
    for (v40, level, length) in cases {
        let payload = synthetic::payload(level, length as u64, 1);
        let nal = with_verbatim(v40, &[(level, payload.clone())], true);
        let blocks = ext_blocks_of_nal(&nal).unwrap_or_else(|e| panic!("L{level}x{length}: {e}"));
        assert!(
            blocks
                .iter()
                .any(|b| b.level == level && !b.typed && b.payload == payload),
            "L{level}x{length}"
        );
        assert!(bits_contain(&nal, level, &payload));
        let again = DoviRpu::parse_unspec62_nalu(&nal).expect("fixture");
        assert_eq!(again.write_hevc_unspec62_nalu().expect("fixture"), nal);
    }
}

/// A known level whose values are out of range (an L6 with MaxCLL 10001
/// nits) is kept verbatim rather than as a typed block that would refuse to
/// be written: the RPU still writes back byte for byte, so a rewrite route
/// can carry it. Its level number is still the level it carries.
#[test]
fn a_known_level_with_out_of_range_values_is_kept_and_writable() {
    // MDL 1000/1, MaxCLL 10001 (above the 10000-nit range), MaxFALL 400.
    let l6 = vec![0x03, 0xe8, 0x00, 0x01, 0x27, 0x11, 0x01, 0x90];
    let mut rpu = DoviRpu::parse_unspec62_nalu(&p7()).expect("fixture");
    let dm = rpu.vdr_dm_data.as_mut().expect("fixture");
    let Some(DmData::V29(cm)) = dm.cmv29_metadata.as_mut() else {
        panic!("fixture has CM v2.9 data");
    };
    cm.blocks_mut().retain(|b| b.level() != 6);
    cm.blocks_mut()
        .push(ExtMetadataBlock::Reserved(ReservedExtMetadataBlock {
            ext_block_length: 8,
            ext_block_level: 6,
            data: l6.clone(),
        }));
    cm.update_extension_block_info();
    rpu.modified = true;
    let nal = rpu.write_hevc_unspec62_nalu().expect("write");

    let blocks = ext_blocks_of_nal(&nal).expect("an out-of-range L6 parses");
    let six: Vec<_> = blocks.iter().filter(|b| b.level == 6).collect();
    assert_eq!(six.len(), 1);
    assert!(!six[0].typed);
    assert_eq!(six[0].payload, l6);
    assert!(bits_contain(&nal, 6, &l6));
    let parsed = DoviRpu::parse_unspec62_nalu(&nal).expect("fixture");
    assert_eq!(parsed.write_hevc_unspec62_nalu().expect("writes"), nal);
}

/// The per-level count rules (one L11, at most five L8, …) are about typed
/// blocks: a typed L11 beside an extended one is a readable RPU.
#[test]
fn a_typed_and_an_extended_l11_may_share_an_rpu() {
    let before = ext_blocks_of_nal(&p7()).expect("fixture");
    assert!(
        before.iter().any(|b| b.level == 11 && b.typed),
        "fixture has a typed L11"
    );
    let extended = synthetic::payload(11, 8, 2);
    let nal = with_verbatim(true, &[(11, extended.clone())], true);
    let blocks = ext_blocks_of_nal(&nal).expect("fixture");
    assert_eq!(blocks.iter().filter(|b| b.level == 11).count(), 2);
    assert!(blocks
        .iter()
        .any(|b| b.level == 11 && !b.typed && b.payload == extended));
}

/// Removing or replacing a level is the caller naming that level: every
/// block of it goes, a verbatim one (an extended L11) included, as upstream
/// does. Otherwise a replaced L5 would leave the old active area on the wire
/// ahead of the new one. Patch 6 keeps unread blocks through parsing,
/// writing and conversion, not through an explicit removal.
#[test]
fn removing_or_replacing_a_level_removes_its_verbatim_block_too() {
    let extended = synthetic::payload(11, 8, 3);
    let nal = with_verbatim(true, &[(11, extended.clone())], true);
    let mut rpu = DoviRpu::parse_unspec62_nalu(&nal).expect("fixture");
    let dm = rpu.vdr_dm_data.as_mut().expect("fixture");
    dm.replace_metadata_block(ExtMetadataBlock::Level11(Default::default()))
        .expect("replace L11");
    rpu.modified = true;
    let written = rpu.write_hevc_unspec62_nalu().expect("write");
    let blocks = ext_blocks_of_nal(&written).expect("fixture");
    let elevens: Vec<_> = blocks.iter().filter(|b| b.level == 11).collect();
    assert_eq!(elevens.len(), 1, "only the replacement L11 is left");
    assert!(elevens[0].typed);
    assert!(!bits_contain(&written, 11, &extended));

    let mut rpu = DoviRpu::parse_unspec62_nalu(&nal).expect("fixture");
    rpu.vdr_dm_data
        .as_mut()
        .expect("fixture")
        .remove_metadata_level(11);
    rpu.modified = true;
    let written = rpu.write_hevc_unspec62_nalu().expect("write");
    let blocks = ext_blocks_of_nal(&written).expect("fixture");
    assert!(blocks.iter().all(|b| b.level != 11), "{blocks:?}");
}

/// An RPU whose blocks are not in level order parses and writes back
/// unchanged: nothing sorts an unmodified RPU.
#[test]
fn unsorted_blocks_round_trip_in_their_order() {
    let extra = [
        (UNKNOWN_LEVEL, synthetic::payload(UNKNOWN_LEVEL, 5, 0)),
        (15, synthetic::payload(15, 11, 0)),
    ];
    let nal = with_verbatim(true, &extra, false);
    let blocks = ext_blocks_of_nal(&nal).expect("fixture");
    let order: Vec<u8> = blocks
        .iter()
        .filter(|b| b.dm == DmVersion::CmV40)
        .map(|b| b.level)
        .collect();
    assert_eq!(&order[order.len() - 2..], &[UNKNOWN_LEVEL, 15]);
    let again = DoviRpu::parse_unspec62_nalu(&nal).expect("fixture");
    assert_eq!(again.write_hevc_unspec62_nalu().expect("fixture"), nal);
}

/// The checked-in SYNTHETIC vectors read back, frame by frame, exactly as
/// their manifests say, and every frame carries the injected blocks for its
/// own index. `scripts/generate-dv-synthetic-vectors` makes them.
pub(crate) fn synthetic_vector(name: &str) -> (Vec<u8>, serde_json::Value) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/dv-synthetic");
    let bytes = std::fs::read(format!("{dir}/SYNTHETIC-cm4plus-{name}.mp4")).expect("vector");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(format!("{dir}/SYNTHETIC-cm4plus-{name}.manifest.json")).expect("manifest"),
    )
    .expect("manifest json");
    (bytes, manifest)
}

#[test]
fn the_synthetic_vectors_read_back_as_their_manifests_say() {
    for name in ["p81", "p7-fel"] {
        let (bytes, manifest) = synthetic_vector(name);
        assert_eq!(manifest["synthetic"], true, "{name}");
        assert!(manifest["label"]
            .as_str()
            .expect("fixture")
            .starts_with("SYNTHETIC"));
        let frames = fmp4_frame_blocks(&bytes).expect("read vector");
        let expected_frames = manifest["frames"].as_array().expect("frames");
        assert_eq!(frames.len(), expected_frames.len(), "{name}");
        assert!(!frames.is_empty());
        for (i, (frame, want)) in frames.iter().zip(expected_frames).enumerate() {
            let want_blocks: Vec<ExtBlock> =
                serde_json::from_value(want["blocks"].clone()).expect("blocks");
            assert_eq!(frame.blocks, want_blocks, "{name} frame {i}");
            assert_eq!(
                untyped_by_level(&frame.blocks),
                expected(i as u32),
                "{name} frame {i}"
            );
            assert_eq!(
                want["presentation_time"].as_str().expect("fixture"),
                frame.presentation.to_string()
            );
        }
    }
}

/// The RPU endings `tests/operations/dovi_rpu_samples.py` writes from the
/// published syntax. The strict FFmpeg decoder runs the same file in
/// `tests/operations/test_dovi_rpu_padding.py`; `ffmpeg_accepts` records where
/// the two are meant to differ.
#[test]
fn rpu_padding_samples_parse_as_recorded() {
    let document: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../tests/playback/dv-rpu-padding.json"
    ))
    .expect("samples are JSON");
    let samples = document["samples"].as_array().expect("samples");
    assert!(!samples.is_empty());
    let mut wrong = Vec::new();
    for sample in samples {
        let name = sample["name"].as_str().expect("name");
        let nal = hex::decode(sample["nal"].as_str().expect("nal")).expect("hex");
        let parsed = DoviRpu::parse_unspec62_nalu(&nal);
        if parsed.is_ok() != sample["rust_accepts"].as_bool().expect("rust_accepts") {
            wrong.push(format!("{name}: {:?}", parsed.err()));
        } else if let Ok(rpu) = parsed {
            assert_eq!(rpu.dovi_profile, 5, "{name}");
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
