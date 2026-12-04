use anyhow::{ensure, Context, Result};
use bitvec_helpers::{
    bitstream_io_reader::BsIoSliceReader, bitstream_io_writer::BitstreamIoWriter,
};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

pub mod blocks;
pub mod cmv29;
pub mod cmv40;

pub mod primaries;
pub use primaries::*;

pub use cmv29::CmV29DmData;
pub use cmv40::CmV40DmData;

use blocks::ExtMetadataBlock;

/// The smallest encoding of one extension block: `ext_block_length` as ue(0)
/// (one bit) followed by the 8-bit `ext_block_level`. PLURX-PATCH 1.
const MIN_EXT_BLOCK_BITS: u64 = 9;

/// The largest extension-block pre-allocation a bitstream count may ask
/// for; a hint, so nothing parses differently. PLURX-PATCH 4.
pub(crate) const MAX_EXT_BLOCKS_PREALLOCATED: u64 = 64;

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Deserialize, Serialize))]
#[cfg_attr(feature = "serde", serde(untagged))]
pub enum DmData {
    V29(CmV29DmData),
    V40(CmV40DmData),
}

pub trait ExtMetadata {
    fn parse(&mut self, reader: &mut BsIoSliceReader) -> Result<()>;
    fn write(&self, writer: &mut BitstreamIoWriter);
}

pub trait WithExtMetadataBlocks {
    const VERSION: &'static str;
    const ALLOWED_BLOCK_LEVELS: &'static [u8];

    fn with_blocks_allocation(num_ext_blocks: u64) -> Self;

    fn set_num_ext_blocks(&mut self, num_ext_blocks: u64);
    fn num_ext_blocks(&self) -> u64;

    fn parse_block(&mut self, reader: &mut BsIoSliceReader) -> Result<()>;
    fn blocks_ref(&self) -> &Vec<ExtMetadataBlock>;
    fn blocks_mut(&mut self) -> &mut Vec<ExtMetadataBlock>;

    fn sort_blocks(&mut self) {
        let blocks = self.blocks_mut();
        blocks.sort_by_key(|ext| ext.sort_key());
    }

    fn update_extension_block_info(&mut self) {
        self.set_num_ext_blocks(self.blocks_ref().len() as u64);
        self.sort_blocks();
    }

    fn add_block(&mut self, meta: ExtMetadataBlock) -> Result<()> {
        let level = meta.level();

        // PLURX-PATCH 6: a verbatim block may be added to either DM version.
        ensure!(
            matches!(meta, ExtMetadataBlock::Reserved(_))
                || Self::ALLOWED_BLOCK_LEVELS.contains(&level),
            "Metadata block level {level} is not allowed"
        );

        let blocks = self.blocks_mut();
        blocks.push(meta);

        self.update_extension_block_info();

        Ok(())
    }

    fn remove_level(&mut self, level: u8) {
        let blocks = self.blocks_mut();
        // PLURX-PATCH 6: removing or replacing a level is about its typed
        // block. A block kept verbatim under that level number (an L5 or L11
        // in a shape this crate cannot type) is data the source carried that
        // nothing here can rewrite, so it stays.
        blocks.retain(|b| matches!(b, ExtMetadataBlock::Reserved(_)) || b.level() != level);

        self.update_extension_block_info();
    }

    fn write(&self, writer: &mut BitstreamIoWriter) -> Result<()> {
        let num_ext_blocks = self.num_ext_blocks();

        writer.write_ue(num_ext_blocks)?;

        // dm_alignment_zero_bit
        writer.byte_align()?;

        let ext_metadata_blocks = self.blocks_ref();

        for ext_metadata_block in ext_metadata_blocks {
            let level = ext_metadata_block.level();
            let remaining_bits =
                (ext_metadata_block.length_bits() - ext_metadata_block.required_bits()) as u32;

            writer.write_ue(ext_metadata_block.length_bytes())?;
            writer.write::<8, u8>(level)?;

            ext_metadata_block
                .write(writer)
                .with_context(|| format!("Level {level}"))?;

            // ext_dm_alignment_zero_bit
            writer.pad(remaining_bits)?;
        }

        Ok(())
    }
}

/// PLURX-PATCH 6: reads one extension block under a single rule. The block's
/// `ext_block_length` payload bytes are read whole; a level this DM version
/// has a type for is kept typed only when the typed reading accounts for
/// every payload bit and writes the payload back byte for byte. The write
/// checks values, so a known level with an out-of-range value (an L6 above
/// 10000 nits) is kept verbatim too: every RPU this parser reads, it can
/// write. Its level number is still the level it carries. Anything
/// else — an unknown level (CM4+ L15–L18 or later), a known level in a
/// longer or otherwise new shape (an extended L11, an L8 of a new length),
/// a level that belongs to the other DM version — is kept verbatim as a
/// `Reserved` block with its level number and payload. Upstream refuses the
/// whole RPU in each of those cases.
///
/// `typed` parses the payload for one level, or answers `None` for a level
/// this DM version has no type for.
pub(crate) fn parse_ext_block<T: WithExtMetadataBlocks>(
    reader: &mut BsIoSliceReader,
    typed: impl FnOnce(u8, u64, &mut BsIoSliceReader) -> Result<Option<ExtMetadataBlock>>,
) -> Result<ExtMetadataBlock> {
    let ext_block_length = reader.read_ue()?;
    let ext_block_level: u8 = reader.read::<8, u8>()?;

    // Bounded before allocating, as in patch 1.
    let available_bytes = reader.available()? / 8;
    ensure!(
        ext_block_length <= available_bytes,
        "level {} block length {} exceeds the {} bytes left in the RPU",
        ext_block_level,
        ext_block_length,
        available_bytes
    );
    let mut payload = vec![0u8; ext_block_length as usize];
    reader.read_bytes(&mut payload)?;

    if T::ALLOWED_BLOCK_LEVELS.contains(&ext_block_level) {
        let mut sub = BsIoSliceReader::from_slice(&payload);
        let exact = typed(ext_block_level, ext_block_length, &mut sub)
            .ok()
            .flatten()
            .filter(|block| {
                block
                    .validate_and_read_remaining::<T>(&mut sub, ext_block_length)
                    .is_ok()
                    && sub.available().is_ok_and(|bits| bits == 0)
                    && block.payload_bytes().is_ok_and(|bytes| bytes == payload)
            });
        if let Some(block) = exact {
            return Ok(block);
        }
    }

    Ok(ExtMetadataBlock::Reserved(
        blocks::ReservedExtMetadataBlock {
            ext_block_length,
            ext_block_level,
            data: payload,
        },
    ))
}

impl DmData {
    pub(crate) fn parse<T: WithExtMetadataBlocks + Default>(
        reader: &mut BsIoSliceReader,
    ) -> Result<Option<T>> {
        let num_ext_blocks = reader.read_ue()?;

        // PLURX-PATCH 1: `num_ext_blocks` is an unbounded ue(v) read from the
        // bitstream and was used as a `Vec::with_capacity` argument, so a
        // corrupted or hostile RPU could ask for tens of gigabytes and abort
        // the process. Every block costs at least ue(0) for its length plus
        // an 8-bit level, so a count larger than the bits left divided by 9
        // cannot be parsed and is refused before anything is allocated.
        let available_bits = reader.available()?;
        ensure!(
            num_ext_blocks <= available_bits / MIN_EXT_BLOCK_BITS,
            "num_ext_blocks {} cannot fit in the {} bits left in the RPU",
            num_ext_blocks,
            available_bits
        );

        let mut meta = T::with_blocks_allocation(num_ext_blocks);

        meta.set_num_ext_blocks(num_ext_blocks);

        while !reader.byte_aligned() {
            ensure!(!reader.read_bit()?, "dm_alignment_zero_bit != 0");
        }

        for _ in 0..num_ext_blocks {
            meta.parse_block(reader)?;
        }

        Ok(Some(meta))
    }

    pub fn write(&self, writer: &mut BitstreamIoWriter) -> Result<()> {
        match self {
            DmData::V29(m) => m.write(writer),
            DmData::V40(m) => m.write(writer),
        }
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            DmData::V29(m) => m.validate(),
            DmData::V40(m) => m.validate(),
        }
    }
}
