//! The prepared per-unit evidence a [`super::CopiedAudioClock`] verifies
//! copied audio against, kept on disk and read range by range.
//!
//! A fixed header, then one fixed-width record per source unit in source
//! order: the unit's size and the first [`HASH_BYTES`] bytes of its SHA-256.
//! The record detects a lost, repeated or changed unit, which is accidental
//! damage rather than an adversary, so 64 bits leave a false match at 2^-64
//! per comparison. Repeated content (silence) is not a hash question: it is
//! why a clock needs [`super::MIN_LOCATE_RUN`] units and a unique match.

use sha2::{Digest, Sha256};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

/// Bumped whenever the header or record layout changes. A file of another
/// version is [`EvidenceError::Stale`]: prepared again, never read.
pub const EVIDENCE_VERSION: u16 = 1;
pub const HASH_BYTES: usize = 8;
pub const HEADER_BYTES: u64 = 80;
pub const RECORD_BYTES: u64 = 2 + HASH_BYTES as u64;
const MAGIC: [u8; 8] = *b"PLXCAEV\0";

/// A copied codec whose units each last the same number of samples, so a
/// unit's place on the film follows from its ordinal alone. A stream whose
/// units differ from the table fails its first generation's locate, loudly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopiedAudioCodec {
    Aac,
    Ac3,
    Eac3,
    TrueHd,
    Dts,
}

impl CopiedAudioCodec {
    /// The codec of a source stream `codec` at `rate`, when its units have a
    /// fixed duration there.
    pub fn from_source(codec: &str, rate: u32) -> Option<Self> {
        let codec = match codec {
            "aac" => Self::Aac,
            "ac3" => Self::Ac3,
            "eac3" => Self::Eac3,
            "truehd" => Self::TrueHd,
            "dts" => Self::Dts,
            _ => return None,
        };
        codec.unit_ticks(rate).map(|_| codec)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Aac => "aac",
            Self::Ac3 => "ac3",
            Self::Eac3 => "eac3",
            Self::TrueHd => "truehd",
            Self::Dts => "dts",
        }
    }

    /// One unit's duration in samples at `rate`.
    pub fn unit_ticks(self, rate: u32) -> Option<u64> {
        match (self, rate) {
            (_, 0) => None,
            (Self::Aac, _) => Some(1024),
            (Self::Ac3 | Self::Eac3, 32_000 | 44_100 | 48_000) => Some(1536),
            // A TrueHD access unit is 1/1200 s on the 48 kHz family.
            (Self::TrueHd, 48_000 | 96_000 | 192_000) => Some(u64::from(rate / 1200)),
            // The DTS core frame a Blu-ray stream (and its HD extension) uses.
            (Self::Dts, 44_100 | 48_000) => Some(512),
            _ => None,
        }
    }

    /// A verified unit's sample flags, a function of its bytes alone.
    pub fn sample_flags(self, unit: &[u8]) -> u32 {
        match self {
            Self::TrueHd => crate::transcode::truehd::access_unit_sample_flags(unit),
            Self::Aac | Self::Ac3 | Self::Eac3 | Self::Dts => 0x0200_0000,
        }
    }

    fn code(self) -> u8 {
        match self {
            Self::Aac => 1,
            Self::Ac3 => 2,
            Self::Eac3 => 3,
            Self::TrueHd => 4,
            Self::Dts => 5,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::Aac,
            2 => Self::Ac3,
            3 => Self::Eac3,
            4 => Self::TrueHd,
            5 => Self::Dts,
            _ => return None,
        })
    }
}

/// One source unit as the evidence records it.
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

/// What the evidence describes. `source` binds it to one source stream;
/// the caller derives it and checks it on every open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceHeader {
    pub codec: CopiedAudioCodec,
    pub rate: u32,
    pub units: u64,
    /// The first unit's source presentation time, `first_pts * num / den`
    /// seconds on the source's own clock.
    pub first_pts: i64,
    pub time_base: (u32, u32),
    pub source: [u8; 32],
}

impl EvidenceHeader {
    fn encode(&self) -> [u8; HEADER_BYTES as usize] {
        let mut bytes = [0; HEADER_BYTES as usize];
        bytes[..8].copy_from_slice(&MAGIC);
        bytes[8..10].copy_from_slice(&EVIDENCE_VERSION.to_le_bytes());
        bytes[10] = self.codec.code();
        bytes[12..16].copy_from_slice(&self.rate.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.units.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.first_pts.to_le_bytes());
        bytes[32..36].copy_from_slice(&self.time_base.0.to_le_bytes());
        bytes[36..40].copy_from_slice(&self.time_base.1.to_le_bytes());
        bytes[40..72].copy_from_slice(&self.source);
        let check = Sha256::digest(&bytes[..72]);
        bytes[72..].copy_from_slice(&check[..8]);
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
        if Sha256::digest(&bytes[..72])[..8] != bytes[72..] {
            return Err(EvidenceError::Invalid("its header is damaged".into()));
        }
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("word"));
        let long = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("long"));
        let header = Self {
            codec: CopiedAudioCodec::from_code(bytes[10])
                .ok_or_else(|| EvidenceError::Invalid("unknown codec".into()))?,
            rate: word(12),
            units: long(16),
            first_pts: long(24) as i64,
            time_base: (word(32), word(36)),
            source: bytes[40..72].try_into().expect("source"),
        };
        if header.codec.unit_ticks(header.rate).is_none()
            || header.units == 0
            || header.time_base.0 == 0
            || header.time_base.1 == 0
        {
            return Err(EvidenceError::Invalid("its header is impossible".into()));
        }
        Ok(header)
    }

    pub fn unit_ticks(&self) -> u64 {
        self.codec.unit_ticks(self.rate).expect("validated")
    }

    /// The source container's clock rounds unit times to a millisecond at
    /// most; within that, an observed time cannot tell neighbours apart.
    pub fn clock_tolerance(&self) -> u64 {
        u64::from(self.rate.div_ceil(1000))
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

/// Streams records into a new evidence file; [`Self::finish`] seals the
/// header with the count, so an unfinished file never opens.
pub struct EvidenceWriter<W: Write + Seek> {
    out: io::BufWriter<W>,
    header: EvidenceHeader,
}

impl<W: Write + Seek> EvidenceWriter<W> {
    pub fn new(out: W, header: EvidenceHeader) -> io::Result<Self> {
        let mut out = io::BufWriter::new(out);
        // Zero bytes are no header: a crash before `finish` leaves a file
        // that fails the magic check.
        out.write_all(&[0; HEADER_BYTES as usize])?;
        Ok(Self {
            out,
            header: EvidenceHeader { units: 0, ..header },
        })
    }

    pub fn push(&mut self, record: UnitRecord) -> io::Result<()> {
        self.out.write_all(&record.size.to_le_bytes())?;
        self.out.write_all(&record.hash)?;
        self.header.units += 1;
        Ok(())
    }

    pub fn units(&self) -> u64 {
        self.header.units
    }

    pub fn finish(mut self) -> io::Result<W> {
        if self.header.units == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "copied-audio evidence has no units",
            ));
        }
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&self.header.encode())?;
        self.out
            .into_inner()
            .map_err(io::IntoInnerError::into_error)
    }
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
        let mut bytes = [0; HEADER_BYTES as usize];
        match file.read_exact(&mut bytes) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(EvidenceError::Invalid("its header is truncated".into()))
            }
            other => other?,
        }
        let header = EvidenceHeader::decode(&bytes)?;
        if header.source != *source {
            return Err(EvidenceError::Invalid("it describes another source".into()));
        }
        let length = header
            .units
            .checked_mul(RECORD_BYTES)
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

    /// Replace `records` with those of units `first..first + count`, cut at
    /// the last unit.
    pub fn read(&self, first: u64, count: u64, records: &mut Vec<UnitRecord>) -> io::Result<()> {
        records.clear();
        let end = first.saturating_add(count).min(self.header.units);
        if first >= end {
            return Ok(());
        }
        let mut bytes = vec![0; ((end - first) * RECORD_BYTES) as usize];
        {
            let mut file = self.file.lock().unwrap_or_else(|error| error.into_inner());
            file.seek(SeekFrom::Start(HEADER_BYTES + first * RECORD_BYTES))?;
            file.read_exact(&mut bytes)?;
        }
        records.extend(
            bytes
                .chunks_exact(RECORD_BYTES as usize)
                .map(|record| UnitRecord {
                    size: u16::from_le_bytes([record[0], record[1]]),
                    hash: record[2..].try_into().expect("hash"),
                }),
        );
        Ok(())
    }
}
