//! The prepared per-unit evidence a [`super::CopiedAudioClock`] verifies
//! copied audio against, kept on disk and read range by range.
//!
//! A fixed header, then one record per source unit in source order: the
//! unit's size and the first [`HASH_BYTES`] bytes of its SHA-256, and, for a
//! stream whose units differ in duration, the unit's start on the source
//! clock. The record detects a lost, repeated or changed unit, which is
//! accidental damage rather than an adversary, so 64 bits leave a false
//! match at 2^-64 per comparison. Repeated content (silence) is not a hash
//! question: it is why a clock needs [`super::MIN_LOCATE_RUN`] units and a
//! unique match.
//!
//! Where every unit lasts the same number of samples the evidence says so
//! once, and a unit's start is `ordinal * width`, exact even when the
//! source's container clock is coarser than one unit (TrueHD units last
//! 0.83 ms on Matroska's millisecond clock). Otherwise a unit starts where
//! the source clock puts it, relative to unit 0, in samples.

use sha2::{Digest, Sha256};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

/// Bumped whenever the header or record layout changes. A file of another
/// version is [`EvidenceError::Stale`]: prepared again, never read.
pub const EVIDENCE_VERSION: u16 = 2;
pub const HASH_BYTES: usize = 8;
pub const HEADER_BYTES: u64 = 96;
const IDENTITY_BYTES: u64 = 2 + HASH_BYTES as u64;
const START_BYTES: u64 = 8;
const MAGIC: [u8; 8] = *b"PLXCAEV\0";

/// How a copied codec's units carry their sample flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopiedAudioCodec {
    /// Only an access unit with a major sync is a sync sample.
    TrueHd,
    /// Every unit is a sync sample.
    Other,
}

impl CopiedAudioCodec {
    pub fn from_source(codec: &str) -> Self {
        match codec {
            "truehd" => Self::TrueHd,
            _ => Self::Other,
        }
    }

    /// A verified unit's sample flags, a function of its bytes alone.
    pub fn sample_flags(self, unit: &[u8]) -> u32 {
        match self {
            Self::TrueHd => crate::transcode::truehd::access_unit_sample_flags(unit),
            Self::Other => 0x0200_0000,
        }
    }

    fn code(self) -> u8 {
        match self {
            Self::TrueHd => 1,
            Self::Other => 2,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::TrueHd,
            2 => Self::Other,
            _ => return None,
        })
    }
}

/// One source unit's identity as the evidence records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitRecord {
    pub size: u16,
    pub hash: [u8; HASH_BYTES],
}

impl UnitRecord {
    /// The record of `unit`, or `None` for a size the format cannot hold.
    pub fn of(unit: &[u8]) -> Option<Self> {
        let size = u16::try_from(unit.len()).ok().filter(|size| *size > 0)?;
        let digest = Sha256::digest(unit);
        Some(Self {
            size,
            hash: digest[..HASH_BYTES].try_into().expect("prefix"),
        })
    }

    /// The record of a unit of `size` bytes whose SHA-256 is `sha256_hex`.
    pub fn from_hex(size: u64, sha256_hex: &str) -> Option<Self> {
        let size = u16::try_from(size).ok().filter(|size| *size > 0)?;
        let mut hash = [0; HASH_BYTES];
        hex::decode_to_slice(sha256_hex.get(..2 * HASH_BYTES)?, &mut hash).ok()?;
        (sha256_hex.len() == 64 && sha256_hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then_some(Self { size, hash })
    }

    pub fn matches(&self, unit: &[u8]) -> bool {
        Self::of(unit).is_some_and(|record| record == *self)
    }
}

/// A unit read back: where it starts, in samples after unit 0, and what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceUnit {
    pub start: u64,
    pub record: UnitRecord,
}

/// The source stream evidence is prepared from. `source` binds the file to
/// it; the caller derives it and checks it on every open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceStream {
    pub codec: CopiedAudioCodec,
    pub rate: u32,
    /// The source clock: a tick is `num / den` seconds.
    pub time_base: (u32, u32),
    pub source: [u8; 32],
}

impl EvidenceStream {
    /// Samples from unit 0 to a unit `ticks` source ticks later, rounded.
    fn samples(&self, ticks: i64) -> Option<u64> {
        let (num, den) = (i128::from(self.time_base.0), i128::from(self.time_base.1));
        let scaled = i128::from(ticks) * num * i128::from(self.rate);
        u64::try_from((2 * scaled + den).div_euclid(2 * den)).ok()
    }

    /// How far a time the source clock rounds can be from the unit's exact
    /// start, in samples: one source tick, at least one sample.
    pub fn clock_tolerance(&self) -> u64 {
        let (num, den) = (u64::from(self.time_base.0), u64::from(self.time_base.1));
        (num * u64::from(self.rate)).div_ceil(den).max(1)
    }
}

/// What the evidence describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceHeader {
    pub stream: EvidenceStream,
    pub units: u64,
    /// The first unit's source presentation time, in source ticks.
    pub first_pts: i64,
    /// Samples per unit when every unit lasts the same; 0 when each record
    /// carries its unit's start.
    pub width: u64,
    /// Where the last unit ends, in samples after unit 0.
    pub end: u64,
}

impl EvidenceHeader {
    fn record_bytes(&self) -> u64 {
        record_bytes(self.width)
    }

    fn encode(&self) -> [u8; HEADER_BYTES as usize] {
        let stream = &self.stream;
        let mut bytes = [0; HEADER_BYTES as usize];
        bytes[..8].copy_from_slice(&MAGIC);
        bytes[8..10].copy_from_slice(&EVIDENCE_VERSION.to_le_bytes());
        bytes[10] = stream.codec.code();
        bytes[12..16].copy_from_slice(&stream.rate.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.units.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.first_pts.to_le_bytes());
        bytes[32..36].copy_from_slice(&stream.time_base.0.to_le_bytes());
        bytes[36..40].copy_from_slice(&stream.time_base.1.to_le_bytes());
        bytes[40..48].copy_from_slice(&self.width.to_le_bytes());
        bytes[48..56].copy_from_slice(&self.end.to_le_bytes());
        bytes[56..88].copy_from_slice(&stream.source);
        let check = Sha256::digest(&bytes[..88]);
        bytes[88..].copy_from_slice(&check[..8]);
        bytes
    }

    fn decode(bytes: &[u8; HEADER_BYTES as usize]) -> Result<Self, EvidenceError> {
        if bytes[..8] != MAGIC {
            return Err(EvidenceError::Invalid("not copied-audio evidence".into()));
        }
        let version = u16::from_le_bytes([bytes[8], bytes[9]]);
        if version != EVIDENCE_VERSION {
            return Err(EvidenceError::Stale { version });
        }
        if Sha256::digest(&bytes[..88])[..8] != bytes[88..] {
            return Err(EvidenceError::Invalid("its header is damaged".into()));
        }
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("word"));
        let long = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("long"));
        let header = Self {
            stream: EvidenceStream {
                codec: CopiedAudioCodec::from_code(bytes[10])
                    .ok_or_else(|| EvidenceError::Invalid("unknown codec".into()))?,
                rate: word(12),
                time_base: (word(32), word(36)),
                source: bytes[56..88].try_into().expect("source"),
            },
            units: long(16),
            first_pts: long(24) as i64,
            width: long(40),
            end: long(48),
        };
        if header.stream.rate == 0
            || header.units == 0
            || header.end == 0
            || header.stream.time_base.0 == 0
            || header.stream.time_base.1 == 0
            || (header.width > 0 && header.units.checked_mul(header.width) != Some(header.end))
        {
            return Err(EvidenceError::Invalid("its header is impossible".into()));
        }
        Ok(header)
    }

    pub fn clock_tolerance(&self) -> u64 {
        self.stream.clock_tolerance()
    }
}

fn record_bytes(width: u64) -> u64 {
    if width > 0 {
        IDENTITY_BYTES
    } else {
        START_BYTES + IDENTITY_BYTES
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EvidenceError {
    /// Written by another format version: prepare it again.
    #[error("copied-audio evidence version {version} is not version {EVIDENCE_VERSION}")]
    Stale { version: u16 },
    /// Damaged, truncated or describing another source: prepare it again.
    #[error("copied-audio evidence is unusable: {0}")]
    Invalid(String),
    #[error("reading copied-audio evidence: {0}")]
    Io(#[from] io::Error),
}

/// Streams units into a new evidence file; [`Self::finish`] seals the
/// header, so an unfinished file never opens.
pub struct EvidenceWriter {
    out: BufWriter<std::fs::File>,
    stream: EvidenceStream,
    units: u64,
    first_pts: Option<i64>,
    /// The last unit's start and duration, and the start before it.
    last: (u64, u64),
    previous: u64,
    /// Whether two units share a source time.
    coincident: bool,
}

impl EvidenceWriter {
    /// `out` must be open for reading as well as writing.
    pub fn new(out: std::fs::File, stream: EvidenceStream) -> io::Result<Self> {
        if stream.rate == 0 || stream.time_base.0 == 0 || stream.time_base.1 == 0 {
            return Err(invalid(
                "copied-audio evidence needs a rate and a time base",
            ));
        }
        let mut out = BufWriter::new(out);
        // Zero bytes are no header: a crash before `finish` leaves a file
        // that fails the magic check.
        out.write_all(&[0; HEADER_BYTES as usize])?;
        Ok(Self {
            out,
            stream,
            units: 0,
            first_pts: None,
            last: (0, 0),
            previous: 0,
            coincident: false,
        })
    }

    /// The next unit in source order, at source time `pts` for `duration`
    /// source ticks; 0 when the source does not say.
    pub fn push(&mut self, pts: i64, duration: i64, record: UnitRecord) -> io::Result<()> {
        let first = *self.first_pts.get_or_insert(pts);
        let start = pts
            .checked_sub(first)
            .and_then(|ticks| self.stream.samples(ticks))
            .ok_or_else(|| invalid("a copied-audio unit starts before the stream's first"))?;
        if self.units > 0 {
            match start.cmp(&self.last.0) {
                std::cmp::Ordering::Less => {
                    return Err(invalid("copied-audio units go back on the source clock"))
                }
                std::cmp::Ordering::Equal => self.coincident = true,
                std::cmp::Ordering::Greater => {}
            }
        }
        let duration = self.stream.samples(duration.max(0)).unwrap_or(0);
        self.out.write_all(&start.to_le_bytes())?;
        self.out.write_all(&record.size.to_le_bytes())?;
        self.out.write_all(&record.hash)?;
        self.units += 1;
        self.previous = self.last.0;
        self.last = (start, duration);
        Ok(())
    }

    pub fn units(&self) -> u64 {
        self.units
    }

    /// Seal the evidence. A fixed unit width is recognised from the starts,
    /// and then each record keeps only the unit's identity.
    pub fn finish(self) -> io::Result<std::fs::File> {
        let Self {
            out,
            stream,
            units,
            first_pts,
            last,
            previous,
            coincident,
        } = self;
        let mut file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
        let first_pts = first_pts.ok_or_else(|| invalid("copied-audio evidence has no units"))?;
        let width = fixed_width(&mut file, &stream, units, last.0)?;
        let end = match width {
            Some(width) => {
                compact(&mut file, units)?;
                units * width
            }
            None if coincident => {
                return Err(invalid(
                    "copied-audio units share a source time and differ in duration, so the \
                     source clock cannot place them",
                ))
            }
            // An unknown last duration repeats the one before it.
            None if last.1 == 0 => last.0 + (last.0 - previous).max(1),
            None => last.0 + last.1,
        };
        let header = EvidenceHeader {
            stream,
            units,
            first_pts,
            width: width.unwrap_or(0),
            end,
        };
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&header.encode())?;
        file.flush()?;
        Ok(file)
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

/// Units per pass over a staged file.
const CHUNK_UNITS: u64 = 4096;

/// The one width every staged start is within the source clock's rounding
/// of, if there is one.
fn fixed_width(
    file: &mut std::fs::File,
    stream: &EvidenceStream,
    units: u64,
    last_start: u64,
) -> io::Result<Option<u64>> {
    if units < 2 {
        return Ok(None);
    }
    let width = (last_start + (units - 1) / 2) / (units - 1);
    if width == 0 {
        return Ok(None);
    }
    let tolerance = stream.clock_tolerance() + 1;
    let record = START_BYTES + IDENTITY_BYTES;
    let mut bytes = Vec::new();
    let mut ordinal = 0;
    while ordinal < units {
        let count = CHUNK_UNITS.min(units - ordinal);
        bytes.resize((count * record) as usize, 0);
        file.seek(SeekFrom::Start(HEADER_BYTES + ordinal * record))?;
        file.read_exact(&mut bytes)?;
        for staged in bytes.chunks_exact(record as usize) {
            let start = u64::from_le_bytes(staged[..8].try_into().expect("start"));
            if start.abs_diff(ordinal * width) > tolerance {
                return Ok(None);
            }
            ordinal += 1;
        }
    }
    Ok(Some(width))
}

/// Drop the staged starts in place: each record moves to an earlier offset.
fn compact(file: &mut std::fs::File, units: u64) -> io::Result<()> {
    let staged = START_BYTES + IDENTITY_BYTES;
    let mut bytes = Vec::new();
    let mut identities = Vec::new();
    let mut ordinal = 0;
    while ordinal < units {
        let count = CHUNK_UNITS.min(units - ordinal);
        bytes.resize((count * staged) as usize, 0);
        file.seek(SeekFrom::Start(HEADER_BYTES + ordinal * staged))?;
        file.read_exact(&mut bytes)?;
        identities.clear();
        for record in bytes.chunks_exact(staged as usize) {
            identities.extend_from_slice(&record[START_BYTES as usize..]);
        }
        file.seek(SeekFrom::Start(HEADER_BYTES + ordinal * IDENTITY_BYTES))?;
        file.write_all(&identities)?;
        ordinal += count;
    }
    file.set_len(HEADER_BYTES + units * IDENTITY_BYTES)
}

/// An open evidence file. Records are read on demand, never all at once.
#[derive(Debug)]
pub struct CopiedAudioEvidence {
    file: Mutex<std::fs::File>,
    header: EvidenceHeader,
}

impl CopiedAudioEvidence {
    /// Open the evidence at `path` for the stream `source` names.
    pub fn open(path: &Path, source: &[u8; 32]) -> Result<Self, EvidenceError> {
        Self::from_file(std::fs::File::open(path)?, source)
    }

    pub fn from_file(mut file: std::fs::File, source: &[u8; 32]) -> Result<Self, EvidenceError> {
        file.seek(SeekFrom::Start(0))?;
        let mut bytes = [0; HEADER_BYTES as usize];
        match file.read_exact(&mut bytes) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(EvidenceError::Invalid("its header is truncated".into()))
            }
            other => other?,
        }
        let header = EvidenceHeader::decode(&bytes)?;
        if header.stream.source != *source {
            return Err(EvidenceError::Invalid("it describes another source".into()));
        }
        let length = header
            .units
            .checked_mul(header.record_bytes())
            .and_then(|records| records.checked_add(HEADER_BYTES));
        if length != Some(file.metadata()?.len()) {
            return Err(EvidenceError::Invalid(
                "its length differs from its unit count".into(),
            ));
        }
        Ok(Self {
            file: Mutex::new(file),
            header,
        })
    }

    pub fn header(&self) -> &EvidenceHeader {
        &self.header
    }

    /// Replace `units` with units `first..first + count`, cut at the last.
    pub fn read(&self, first: u64, count: u64, units: &mut Vec<EvidenceUnit>) -> io::Result<()> {
        units.clear();
        let end = first.saturating_add(count).min(self.header.units);
        if first >= end {
            return Ok(());
        }
        let record = self.header.record_bytes();
        let mut bytes = vec![0; ((end - first) * record) as usize];
        {
            let mut file = self.file.lock().unwrap_or_else(|error| error.into_inner());
            file.seek(SeekFrom::Start(HEADER_BYTES + first * record))?;
            file.read_exact(&mut bytes)?;
        }
        let width = self.header.width;
        units.extend(
            bytes
                .chunks_exact(record as usize)
                .zip(first..)
                .map(|(bytes, ordinal)| {
                    let (start, identity) = if width > 0 {
                        (ordinal * width, bytes)
                    } else {
                        let (start, identity) = bytes.split_at(START_BYTES as usize);
                        (
                            u64::from_le_bytes(start.try_into().expect("start")),
                            identity,
                        )
                    };
                    EvidenceUnit {
                        start,
                        record: UnitRecord {
                            size: u16::from_le_bytes([identity[0], identity[1]]),
                            hash: identity[2..].try_into().expect("hash"),
                        },
                    }
                }),
        );
        Ok(())
    }

    /// Where unit `ordinal` starts, or the end after the last unit.
    pub fn start(&self, ordinal: u64) -> io::Result<u64> {
        if ordinal >= self.header.units {
            return Ok(self.header.end);
        }
        if self.header.width > 0 {
            return Ok(ordinal * self.header.width);
        }
        let mut unit = Vec::with_capacity(1);
        self.read(ordinal, 1, &mut unit)?;
        Ok(unit[0].start)
    }

    /// The first unit starting at or after `start`; `units` when none does.
    pub fn first_at_or_after(&self, start: u64) -> io::Result<u64> {
        if self.header.width > 0 {
            return Ok(start.div_ceil(self.header.width).min(self.header.units));
        }
        let (mut low, mut high) = (0, self.header.units);
        while low < high {
            let middle = low + (high - low) / 2;
            if self.start(middle)? < start {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        Ok(low)
    }
}
