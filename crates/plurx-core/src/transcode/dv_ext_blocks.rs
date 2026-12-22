//! Dolby Vision extension-metadata blocks, by raw level number and payload.
//!
//! An RPU's display-management data carries a list of extension blocks, each
//! an `ext_block_length`, an 8-bit `ext_block_level` and that many payload
//! bytes. Plurx understands some levels (L1–L11, L254, L255) and not others:
//! the CM4+ levels a Dolby Vision 2 encoder writes (L15 Consumer Look, L16,
//! L17, L18 Creative Environment, an extended L11) and anything later. This
//! module is the one place that lists every block an RPU holds — known or
//! not — as `(DM version, level, payload bytes)`, so the scanner can record
//! level numbers it has no name for and every delivery route can be checked
//! block by block for keeping them.
//!
//! It relies on the vendored `dolby_vision` keeping an unknown block verbatim
//! (`vendor/dolby_vision/PLURX-PATCH.md`, patch 6). Upstream 3.4.0 refuses the
//! whole RPU instead, which is what made every rewriting route fail on such a
//! stream.
//!
//! Nothing here says "DV2". A level number is a level number until a real
//! source shows what it means.
//!
//! [`synthetic`] writes stand-in CM4+ blocks into an RPU for test vectors.
//! Its payloads are invented, start with the ASCII tag `SYN`, and must never
//! be presented as real Dolby Vision 2 metadata.

use dolby_vision::rpu::dovi_rpu::DoviRpu;
use dolby_vision::rpu::extension_metadata::blocks::ExtMetadataBlock;
use dolby_vision::rpu::extension_metadata::{DmData, WithExtMetadataBlocks};
use serde::{Deserialize, Serialize};

/// Which display-management data a block sat in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DmVersion {
    #[serde(rename = "cm_v29")]
    CmV29,
    #[serde(rename = "cm_v40")]
    CmV40,
}

/// One extension block as the bitstream carries it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ExtBlock {
    pub dm: DmVersion,
    pub level: u8,
    /// Exactly `ext_block_length` bytes: the block's payload, alignment
    /// padding included.
    #[serde(with = "hex_bytes")]
    pub payload: Vec<u8>,
    /// Whether plurx's parser has a typed reading of this block. `false`
    /// for a level it does not know, or a known level in a shape its typed
    /// reading cannot carry exactly (an extended L11, an L8 of a new
    /// length): those are kept verbatim.
    pub typed: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ExtBlockError {
    #[error("RPU unreadable: {0}")]
    Unreadable(String),
    #[error("RPU has no CM v4.0 display-management data to carry the block")]
    NoCmV40,
    #[error("RPU could not be written back: {0}")]
    Unwritable(String),
}

/// Every extension block in one parsed RPU, in bitstream order: CM v2.9
/// blocks first, then CM v4.0, as the RPU lays them out.
pub fn ext_blocks(rpu: &DoviRpu) -> Result<Vec<ExtBlock>, ExtBlockError> {
    let mut out = Vec::new();
    let Some(dm) = rpu.vdr_dm_data.as_ref() else {
        return Ok(out);
    };
    let sets = [
        (DmVersion::CmV29, dm.cmv29_metadata.as_ref()),
        (DmVersion::CmV40, dm.cmv40_metadata.as_ref()),
    ];
    for (version, data) in sets {
        let blocks = match data {
            Some(DmData::V29(m)) => m.blocks_ref(),
            Some(DmData::V40(m)) => m.blocks_ref(),
            None => continue,
        };
        for block in blocks {
            out.push(ExtBlock {
                dm: version,
                level: block.level(),
                payload: payload_bytes(block)?,
                typed: !matches!(block, ExtMetadataBlock::Reserved(_)),
            });
        }
    }
    Ok(out)
}

/// [`ext_blocks`] of an HEVC unspecified-62 RPU NAL unit (header and
/// emulation prevention included, as a sample carries it).
pub fn ext_blocks_of_nal(nal: &[u8]) -> Result<Vec<ExtBlock>, ExtBlockError> {
    let rpu = DoviRpu::parse_unspec62_nalu(nal)
        .map_err(|error| ExtBlockError::Unreadable(format!("{error:#}")))?;
    ext_blocks(&rpu)
}

fn payload_bytes(block: &ExtMetadataBlock) -> Result<Vec<u8>, ExtBlockError> {
    block
        .payload_bytes()
        .map_err(|error| ExtBlockError::Unwritable(format!("level {}: {error:#}", block.level())))
}

/// One video sample's RPU blocks, in decode order, with its presentation
/// time in the video track's timescale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameBlocks {
    pub presentation: i128,
    /// Ticks per second of `presentation`: a remux may change it.
    pub timescale: u32,
    pub blocks: Vec<ExtBlock>,
}

/// Every video sample's extension blocks in a fragmented MP4 (`ftyp`/`moov`
/// then `moof`/`mdat` pairs), decode order. A sample with no RPU has no
/// blocks; a sample with more than one is refused, as is an unreadable RPU —
/// a route check must not pass on bytes it could not read.
pub fn fmp4_frame_blocks(bytes: &[u8]) -> Result<Vec<FrameBlocks>, ExtBlockError> {
    use crate::fmp4::{FragmentReader, Unit};
    let bad = |e: crate::fmp4::Fmp4Error| ExtBlockError::Unreadable(e.to_string());
    let mut reader = FragmentReader::new();
    reader.push(bytes);
    let mut init = None;
    let mut frames = Vec::new();
    while let Some(unit) = reader.next_unit().map_err(bad)? {
        match unit {
            Unit::Init(i) => init = Some(i),
            Unit::Fragment(fragment) => {
                let init = init
                    .as_ref()
                    .ok_or_else(|| ExtBlockError::Unreadable("fragment before init".into()))?;
                let video = init
                    .video()
                    .ok_or_else(|| ExtBlockError::Unreadable("no video track".into()))?;
                let width = usize::from(video.nal_length_size);
                let timescale = init
                    .tracks
                    .iter()
                    .find(|t| t.id == video.id)
                    .map(|t| t.timescale)
                    .ok_or_else(|| ExtBlockError::Unreadable("no video timescale".into()))?;
                let mut failure = None;
                // Read-only: the closure hands every sample back unchanged.
                let mut copy = fragment.clone();
                crate::fmp4::rewrite_timed_video_samples(
                    &mut copy,
                    &init.tracks,
                    video.id,
                    |sample, time| {
                        match sample_blocks(sample, width) {
                            Ok(blocks) => frames.push(FrameBlocks {
                                presentation: time.presentation(),
                                timescale,
                                blocks,
                            }),
                            Err(e) => {
                                failure.get_or_insert(e);
                            }
                        }
                        Ok(sample.to_vec())
                    },
                )
                .map_err(bad)?;
                if let Some(e) = failure {
                    return Err(e);
                }
            }
            Unit::Trailer => {}
        }
    }
    Ok(frames)
}

/// The extension blocks of the one RPU in a length-prefixed sample.
pub fn sample_blocks(sample: &[u8], width: usize) -> Result<Vec<ExtBlock>, ExtBlockError> {
    if !matches!(width, 1 | 2 | 4) {
        return Err(ExtBlockError::Unreadable(format!(
            "NAL length width {width}"
        )));
    }
    let mut at = 0;
    let mut found = None;
    while at < sample.len() {
        let len = sample
            .get(at..at + width)
            .ok_or_else(|| ExtBlockError::Unreadable("length prefix past the sample".into()))?
            .iter()
            .fold(0usize, |n, b| n << 8 | usize::from(*b));
        at += width;
        let nal = sample
            .get(at..at.saturating_add(len))
            .ok_or_else(|| ExtBlockError::Unreadable("NAL past the sample".into()))?;
        at += len;
        if nal.len() >= 2 && (nal[0] >> 1) & 0x3f == 62 {
            if found.is_some() {
                return Err(ExtBlockError::Unreadable("two RPUs in one sample".into()));
            }
            found = Some(ext_blocks_of_nal(nal)?);
        }
    }
    Ok(found.unwrap_or_default())
}

/// The levels present, ascending and deduplicated — the census the scanner
/// stores.
pub fn level_numbers(blocks: &[ExtBlock]) -> Vec<u8> {
    let mut levels: Vec<u8> = blocks.iter().map(|b| b.level).collect();
    levels.sort_unstable();
    levels.dedup();
    levels
}

/// The blocks a route must keep: everything plurx has no typed reading for.
/// Typed blocks are plurx's to rewrite (a conversion may legitimately edit
/// L8 trims or drop the mapping); an untyped block plurx cannot have meant
/// to change, so any difference in one is a defect.
pub fn untyped(blocks: &[ExtBlock]) -> Vec<&ExtBlock> {
    blocks.iter().filter(|b| !b.typed).collect()
}

/// Stand-in CM4+ blocks for test vectors. **SYNTHETIC**: invented payloads,
/// laid out at the lengths dovi_tool's draft PR #362 gives L15 (11 bytes) and
/// L18 (7 bytes), plus an L11 longer than the four bytes CM v4.0 defines and
/// a level no published reading names. They prove plumbing — that a block
/// arrives with its level and bytes — and say nothing about how a display
/// would render real values.
pub mod synthetic {
    use dolby_vision::rpu::dovi_rpu::DoviRpu;
    use dolby_vision::rpu::extension_metadata::blocks::{
        ExtMetadataBlock, ReservedExtMetadataBlock,
    };
    use dolby_vision::rpu::extension_metadata::{DmData, WithExtMetadataBlocks};

    use super::ExtBlockError;

    /// Every payload opens with this tag so a dump shows what it is.
    pub const TAG: &[u8; 3] = b"SYN";
    /// The level number no published reading names, used as "unknown".
    pub const UNKNOWN_LEVEL: u8 = 200;
    /// `(level, ext_block_length)` of each injected block. L11 replaces any
    /// L11 the RPU carried (CM v4.0 allows one).
    pub const BLOCKS: [(u8, u64); 4] = [(11, 8), (15, 11), (18, 7), (UNKNOWN_LEVEL, 12)];

    /// The payload injected at `frame` for `level`: the tag, the level, the
    /// frame index as a big-endian u32, then a fill that varies with both.
    /// Deterministic, so a manifest can be regenerated and compared.
    pub fn payload(level: u8, length: u64, frame: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(length as usize);
        out.extend_from_slice(TAG);
        out.push(level);
        out.extend_from_slice(&frame.to_be_bytes());
        let mut fill = (u32::from(level) << 8) ^ frame.wrapping_mul(2_654_435_761);
        while (out.len() as u64) < length {
            fill = fill.rotate_left(5) ^ 0x9e37_79b9;
            out.push((fill >> 24) as u8);
        }
        out.truncate(length as usize);
        out
    }

    /// Add the synthetic blocks to one parsed RPU's CM v4.0 data, replacing
    /// any L11 and any earlier synthetic block of the same level.
    pub fn inject(rpu: &mut DoviRpu, frame: u32) -> Result<(), ExtBlockError> {
        let Some(DmData::V40(cmv40)) = rpu
            .vdr_dm_data
            .as_mut()
            .and_then(|dm| dm.cmv40_metadata.as_mut())
        else {
            return Err(ExtBlockError::NoCmV40);
        };
        let blocks = cmv40.blocks_mut();
        blocks.retain(|b| !BLOCKS.iter().any(|(level, _)| b.level() == *level));
        for (level, length) in BLOCKS {
            blocks.push(ExtMetadataBlock::Reserved(ReservedExtMetadataBlock {
                ext_block_length: length,
                ext_block_level: level,
                data: payload(level, length, frame),
            }));
        }
        cmv40.update_extension_block_info();
        rpu.modified = true;
        Ok(())
    }

    /// [`inject`] on an RPU NAL unit, returning the rewritten NAL unit.
    pub fn inject_nal(nal: &[u8], frame: u32) -> Result<Vec<u8>, ExtBlockError> {
        let mut rpu = DoviRpu::parse_unspec62_nalu(nal)
            .map_err(|error| ExtBlockError::Unreadable(format!("{error:#}")))?;
        inject(&mut rpu, frame)?;
        rpu.write_hevc_unspec62_nalu()
            .map_err(|error| ExtBlockError::Unwritable(format!("{error:#}")))
    }
}

mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        serializer.serialize_str(&hex)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let hex = String::deserialize(deserializer)?;
        if !hex.len().is_multiple_of(2) {
            return Err(serde::de::Error::custom("odd hex length"));
        }
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).map_err(serde::de::Error::custom))
            .collect()
    }
}

#[cfg(test)]
#[path = "dv_ext_blocks_tests.rs"]
mod tests;
