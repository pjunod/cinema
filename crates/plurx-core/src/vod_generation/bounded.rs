//! Explicit parser and retained-fragment partition for a finite producer.
//! This is not a whole-process quota or a replacement for the outer R demand.
use super::*;
use crate::fmp4::{BoundedFragmentReader, Fmp4Error, FragmentReaderBounds};
#[derive(Clone, Copy, Debug)]
pub struct GenerationMemoryLimits {
    pub reader: FragmentReaderBounds,
    pub read_chunk_bytes: usize,
    pub retained_fragment_memory_bytes: usize,
    pub retained_fragments: usize,
    pub init_memory_bytes: usize,
    pub segmenter: crate::fmp4::FiniteSegmenterLimits,
}
impl GenerationMemoryLimits {
    pub fn validate(&self) -> Result<(), Fmp4Error> {
        self.reader.validate()?;
        self.segmenter.validate()?;
        if self.segmenter.retained_fragments != self.retained_fragments
            || self.init_memory_bytes == 0
        {
            return Err(Fmp4Error::Unsupported(
                "inconsistent finite AVC partitions".into(),
            ));
        }
        if self.read_chunk_bytes == 0
            || self.read_chunk_bytes > self.reader.buffer_bytes
            || self.retained_fragments == 0
            || self.retained_fragment_memory_bytes == 0
        {
            return Err(Fmp4Error::Unsupported(
                "invalid finite generation memory partition".into(),
            ));
        }
        self.retained_fragments
            .checked_mul(std::mem::size_of::<Fragment>())
            .and_then(|n| n.checked_mul(2))
            .and_then(|n| {
                n.checked_add(
                    self.retained_fragments
                        .checked_mul(std::mem::size_of::<u64>())?,
                )
            })
            .filter(|n| *n <= self.retained_fragment_memory_bytes)
            .ok_or_else(|| {
                Fmp4Error::Unsupported("finite fragment inventory exceeds memory partition".into())
            })?;
        Ok(())
    }
}
/// The ordinary reader is bounded by its generation's derived parser input
/// ([`super::parser_input`]). Owned fragments, serialized output and other
/// producer state have separate lifetimes.
pub(super) enum Reader {
    Legacy {
        reader: FragmentReader,
        input_bytes: usize,
    },
    Bounded(BoundedFragmentReader),
}
impl Reader {
    pub(super) fn new(
        limits: Option<GenerationMemoryLimits>,
        legacy_input_bytes: usize,
    ) -> Result<Self, Fmp4Error> {
        match limits {
            Some(limits) => {
                limits.validate()?;
                Ok(Self::Bounded(BoundedFragmentReader::new(limits.reader)?))
            }
            None if legacy_input_bytes == 0 => Err(Fmp4Error::Unsupported(
                "ordinary generation has no parser input bound".into(),
            )),
            None => Ok(Self::Legacy {
                reader: FragmentReader::new(),
                input_bytes: legacy_input_bytes,
            }),
        }
    }
    pub(super) fn read_capacity(&self, buffer: usize) -> usize {
        match self {
            Self::Legacy {
                reader,
                input_bytes,
            } => buffer.min(reader.remaining_input_capacity(*input_bytes)),
            Self::Bounded(r) => buffer.min(r.remaining_capacity()),
        }
    }
    pub(super) fn push(&mut self, data: &[u8]) -> Result<(), Fmp4Error> {
        match self {
            Self::Legacy {
                reader,
                input_bytes,
            } => reader.try_push_with_input_limit(data, *input_bytes),
            Self::Bounded(r) => r.try_push(data),
        }
    }
    pub(super) fn next_unit(&mut self) -> Result<Option<Unit>, Fmp4Error> {
        match self {
            Self::Legacy {
                reader,
                input_bytes,
            } => reader.next_unit_with_input_limit(*input_bytes),
            Self::Bounded(r) => r.next_unit(),
        }
    }
    pub(super) fn buffered(&self) -> usize {
        match self {
            Self::Legacy { reader: r, .. } => r.buffered(),
            Self::Bounded(r) => r.buffered(),
        }
    }
    pub(super) fn saw_trailer(&self) -> bool {
        match self {
            Self::Legacy { reader: r, .. } => r.saw_trailer(),
            Self::Bounded(r) => r.saw_trailer(),
        }
    }
}
fn refusal(error: impl std::fmt::Display) -> Outcome {
    Outcome::Failed(Failure::Stream(format!(
        "finite generation memory: {error}"
    )))
}
impl<S: Sink> GenerationRun<'_, S> {
    pub(super) fn check_fragment_retention(&self, incoming: &Fragment) -> Result<(), Outcome> {
        let Some(limits) = self.memory_limits else {
            return Ok(());
        };
        let mut count = self
            .landing
            .len()
            .checked_add(self.transferring_fragments)
            .ok_or_else(|| refusal("transferring fragment count overflow"))?;
        let mut bytes = self
            .landing
            .capacity()
            .checked_mul(std::mem::size_of::<Fragment>())
            .and_then(|n| {
                n.checked_add(
                    self.observed
                        .capacity()
                        .checked_mul(std::mem::size_of::<u64>())?,
                )
            })
            .ok_or_else(|| refusal("inventory capacity overflow"))?;
        bytes = bytes
            .checked_add(self.transferring_fragment_memory_bytes)
            .ok_or_else(|| refusal("transferring fragment memory overflow"))?;
        for fragment in &self.landing {
            let heap = fragment
                .resident_memory_bytes()
                .map_err(refusal)?
                .checked_sub(std::mem::size_of::<Fragment>())
                .ok_or_else(|| refusal("fragment size mismatch"))?;
            bytes = bytes
                .checked_add(heap)
                .ok_or_else(|| refusal("fragment memory overflow"))?;
        }
        if let Some(segmenter) = &self.segmenter {
            count = count
                .checked_add(segmenter.pending_fragments())
                .ok_or_else(|| refusal("fragment count overflow"))?;
            bytes = bytes
                .checked_add(segmenter.resident_memory_bytes().map_err(refusal)?)
                .ok_or_else(|| refusal("segment memory overflow"))?;
        }
        bytes = bytes
            .checked_add(incoming.resident_memory_bytes().map_err(refusal)?)
            .ok_or_else(|| refusal("incoming fragment memory overflow"))?;
        if count
            .checked_add(1)
            .is_none_or(|n| n > limits.retained_fragments)
            || bytes > limits.retained_fragment_memory_bytes
        {
            return Err(refusal("retained fragment partition exhausted"));
        }
        Ok(())
    }
}

pub(super) fn fixed_vec<T>(count: usize) -> Result<Vec<T>, Outcome> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(count)
        .map_err(|_| refusal("fixed generation allocation failed"))?;
    if bytes.capacity() > count {
        return Err(refusal("fixed generation allocation exceeded partition"));
    }
    Ok(bytes)
}
