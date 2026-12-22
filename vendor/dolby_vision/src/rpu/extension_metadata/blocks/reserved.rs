use anyhow::{ensure, Result};

use bitvec_helpers::bitstream_io_writer::BitstreamIoWriter;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::ExtMetadataBlockInfo;

#[derive(Debug, Default, Clone)]
#[cfg_attr(feature = "serde", derive(Deserialize, Serialize))]
pub struct ReservedExtMetadataBlock {
    pub ext_block_length: u64,
    pub ext_block_level: u8,

    /// PLURX-PATCH 6: deserialised too, so a serde round trip keeps the
    /// payload a verbatim write needs.
    pub data: Vec<u8>,
}

impl ReservedExtMetadataBlock {
    // PLURX-PATCH 6: built by `extension_metadata::parse_ext_block`, which
    // reads the payload once (bounded by the bytes left, as patch 1 bounded
    // the upstream `parse` it replaces) for every level.

    /// PLURX-PATCH 6: a block this crate has no type for (a CM4+ level such
    /// as L15–L18, or an L11 whose payload the typed block cannot carry) is
    /// written back exactly as it was read: same level, same length, same
    /// payload bytes.
    pub fn write(&self, writer: &mut BitstreamIoWriter) -> Result<()> {
        ensure!(
            self.data.len() as u64 == self.ext_block_length,
            "reserved level {} block holds {} payload bytes for a length of {}",
            self.ext_block_level,
            self.data.len(),
            self.ext_block_length
        );
        for byte in &self.data {
            writer.write::<8, u8>(*byte)?;
        }
        Ok(())
    }
}

impl ExtMetadataBlockInfo for ReservedExtMetadataBlock {
    /// PLURX-PATCH 6: the level number read from the bitstream. Upstream
    /// answers 0, which loses the level on any rewrite or census.
    fn level(&self) -> u8 {
        self.ext_block_level
    }

    fn bytes_size(&self) -> u64 {
        self.ext_block_length
    }

    fn required_bits(&self) -> u64 {
        self.ext_block_length * 8
    }
}
