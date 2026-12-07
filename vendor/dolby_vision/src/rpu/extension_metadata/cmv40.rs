use anyhow::{ensure, Result};
use bitvec_helpers::bitstream_io_reader::BsIoSliceReader;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::WithExtMetadataBlocks;
use crate::rpu::extension_metadata::blocks::*;

#[derive(Debug, Default, Clone)]
#[cfg_attr(feature = "serde", derive(Deserialize, Serialize))]
pub struct CmV40DmData {
    num_ext_blocks: u64,
    ext_metadata_blocks: Vec<ExtMetadataBlock>,
}

impl WithExtMetadataBlocks for CmV40DmData {
    const VERSION: &'static str = "CM v4.0";
    const ALLOWED_BLOCK_LEVELS: &'static [u8] = &[3, 8, 9, 10, 11, 254];

    fn with_blocks_allocation(num_ext_blocks: u64) -> Self {
        // PLURX-PATCH 4: a capacity hint, capped. Patch 1 already refuses a
        // count that cannot fit in the bits left, but that bound scales with
        // the input; the cap keeps a large-but-parseable count from
        // reserving ~48 bytes per block up front. `validate` allows at most
        // a handful of blocks per level, so no real RPU reaches the cap.
        let capacity = num_ext_blocks.min(super::MAX_EXT_BLOCKS_PREALLOCATED) as usize;
        Self {
            ext_metadata_blocks: Vec::with_capacity(capacity),
            ..Default::default()
        }
    }

    fn set_num_ext_blocks(&mut self, num_ext_blocks: u64) {
        self.num_ext_blocks = num_ext_blocks;
    }

    fn num_ext_blocks(&self) -> u64 {
        self.num_ext_blocks
    }

    fn blocks_ref(&self) -> &Vec<ExtMetadataBlock> {
        self.ext_metadata_blocks.as_ref()
    }

    fn blocks_mut(&mut self) -> &mut Vec<ExtMetadataBlock> {
        self.ext_metadata_blocks.as_mut()
    }

    fn parse_block(&mut self, reader: &mut BsIoSliceReader) -> Result<()> {
        // PLURX-PATCH 6: one rule for every block — see `parse_ext_block`.
        let ext_metadata_block = super::parse_ext_block::<Self>(reader, |level, length, r| {
            Ok(Some(match level {
                3 => level3::ExtMetadataBlockLevel3::parse(r)?,
                8 => level8::ExtMetadataBlockLevel8::parse(r, length)?,
                9 => level9::ExtMetadataBlockLevel9::parse(r, length)?,
                10 => level10::ExtMetadataBlockLevel10::parse(r, length)?,
                11 => level11::ExtMetadataBlockLevel11::parse(r)?,
                254 => level254::ExtMetadataBlockLevel254::parse(r)?,
                _ => return Ok(None),
            }))
        })?;

        self.ext_metadata_blocks.push(ext_metadata_block);

        Ok(())
    }
}

impl CmV40DmData {
    pub fn replace_level8_block(&mut self, block: &ExtMetadataBlockLevel8) {
        let blocks = self.blocks_mut();

        let existing_idx = blocks.iter().position(|b| match b {
            ExtMetadataBlock::Level8(b) => b.target_display_index == block.target_display_index,
            _ => false,
        });

        // Replace or add level 8 block
        if let Some(i) = existing_idx {
            blocks[i] = ExtMetadataBlock::Level8(block.clone());
        } else {
            blocks.push(ExtMetadataBlock::Level8(block.clone()));
        }

        self.update_extension_block_info();
    }

    pub fn replace_level10_block(&mut self, block: &ExtMetadataBlockLevel10) {
        let blocks = self.blocks_mut();

        let existing_idx = blocks.iter().position(|b| match b {
            ExtMetadataBlock::Level10(b) => b.target_display_index == block.target_display_index,
            _ => false,
        });

        // Replace or add level 10 block
        if let Some(i) = existing_idx {
            blocks[i] = ExtMetadataBlock::Level10(block.clone());
        } else {
            blocks.push(ExtMetadataBlock::Level10(block.clone()));
        }

        self.update_extension_block_info();
    }

    /// Validates different level block counts.
    /// The specification requires one block of L254 metadata
    pub fn validate(&self) -> Result<()> {
        let blocks = self.blocks_ref();

        // PLURX-PATCH 6: the level and count rules are rules about typed
        // blocks. A block kept verbatim (`Reserved`) carries a level this DM
        // version has no reading for, or a known level in a shape the typed
        // reading cannot carry exactly; it is neither a wrong-version block
        // nor a second instance of the typed one.
        let typed: Vec<&ExtMetadataBlock> = blocks
            .iter()
            .filter(|b| !matches!(b, ExtMetadataBlock::Reserved(_)))
            .collect();

        let invalid_blocks_count = typed
            .iter()
            .filter(|b| !Self::ALLOWED_BLOCK_LEVELS.contains(&b.level()))
            .count();

        let level254_count = blocks.iter().filter(|b| b.level() == 254).count();

        let level3_count = typed.iter().filter(|b| b.level() == 3).count();

        let level8_count = typed.iter().filter(|b| b.level() == 8).count();

        let level9_count = typed.iter().filter(|b| b.level() == 9).count();

        let level10_count = typed.iter().filter(|b| b.level() == 10).count();

        let level11_count = typed.iter().filter(|b| b.level() == 11).count();

        ensure!(
            invalid_blocks_count == 0,
            "Only allowed blocks level 3, 8, 9, 10, 11 and 254"
        );

        // PLURX-PATCH 6: one typed L254, or — if its shape is new — the
        // verbatim one; never none.
        let typed_level254_count = typed.iter().filter(|b| b.level() == 254).count();
        ensure!(
            level254_count >= 1 && typed_level254_count <= 1,
            "There must be one L254 metadata block"
        );

        ensure!(
            level3_count <= 1,
            "There must be at most one L3 metadata block"
        );
        ensure!(
            level8_count <= 5,
            "There must be at most 5 L8 metadata blocks"
        );
        ensure!(
            level9_count <= 1,
            "There must be at most one L9 metadata block"
        );
        ensure!(
            level10_count <= 4,
            "There must be at most 4 L10 metadata blocks"
        );
        ensure!(
            level11_count <= 1,
            "There must be at most one L11 metadata block"
        );

        Ok(())
    }

    pub fn new_with_l254_402() -> Self {
        Self {
            num_ext_blocks: 1,
            ext_metadata_blocks: vec![ExtMetadataBlock::Level254(
                ExtMetadataBlockLevel254::cmv402_default(),
            )],
        }
    }

    /// Creates CMv4.0 DM data with default static blocks: L3, L9, L11, L254.
    pub fn default_safe() -> Self {
        let ext_metadata_blocks = vec![
            ExtMetadataBlock::Level3(ExtMetadataBlockLevel3::default()),
            ExtMetadataBlock::Level9(ExtMetadataBlockLevel9::default_dci_p3()),
            ExtMetadataBlock::Level254(ExtMetadataBlockLevel254::cmv402_default()),
            ExtMetadataBlock::Level11(ExtMetadataBlockLevel11::default_cinema()),
        ];

        Self {
            num_ext_blocks: ext_metadata_blocks.len() as u64,
            ext_metadata_blocks,
        }
    }

    pub fn new_with_custom_l254(level254: &ExtMetadataBlockLevel254) -> Self {
        Self {
            num_ext_blocks: 1,
            ext_metadata_blocks: vec![ExtMetadataBlock::Level254(level254.clone())],
        }
    }
}
