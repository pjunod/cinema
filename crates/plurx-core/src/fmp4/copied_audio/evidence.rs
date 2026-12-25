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
//! Where units last the same number of samples the evidence says so once
//! per run of them, and a unit's start is `run start + k * width`, exact
//! even when the source's container clock is coarser than one unit (TrueHD
//! units last 0.83 ms on Matroska's millisecond clock). A gap in the source
//! clock starts a new run. Otherwise a unit starts where the source clock
//! puts it, relative to unit 0, in samples.

use sha2::{Digest, Sha256};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

/// Bumped whenever the header or record layout changes. A file of another
/// version is [`EvidenceError::Stale`]: prepared again, never read.
pub const EVIDENCE_VERSION: u16 = 3;
pub const HASH_BYTES: usize = 8;
pub const HEADER_BYTES: u64 = 96;
const IDENTITY_BYTES: u64 = 2 + HASH_BYTES as u64;
const START_BYTES: u64 = 8;
const RUN_BYTES: u64 = 24;
/// Runs a file may describe; more means units of varying duration, whose
/// starts are recorded one by one. 96 KiB kept open per evidence.
const MAX_RUNS: u64 = 4096;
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
    /// Runs of equal-width units after the records; 0 when each record
    /// carries its unit's start.
    pub runs: u64,
    /// Where the last unit ends, in samples after unit 0.
    pub end: u64,
}

impl EvidenceHeader {
    fn record_bytes(&self) -> u64 {
        if self.runs > 0 {
            IDENTITY_BYTES
        } else {
            START_BYTES + IDENTITY_BYTES
        }
    }

    fn length(&self) -> Option<u64> {
        self.units
            .checked_mul(self.record_bytes())?
            .checked_add(self.runs.checked_mul(RUN_BYTES)?)?
            .checked_add(HEADER_BYTES)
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
        bytes[40..48].copy_from_slice(&self.runs.to_le_bytes());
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
            runs: long(40),
            end: long(48),
        };
        if header.stream.rate == 0
            || header.units == 0
            || header.end == 0
            || header.stream.time_base.0 == 0
            || header.stream.time_base.1 == 0
            || header.runs > header.units.min(MAX_RUNS)
        {
            return Err(EvidenceError::Invalid("its header is impossible".into()));
        }
        Ok(header)
    }

    pub fn clock_tolerance(&self) -> u64 {
        self.stream.clock_tolerance()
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

    /// Seal the evidence. Runs of equal-width units are recognised from the
    /// starts, and then each record keeps only the unit's identity.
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
        let runs = equal_width_runs(&mut file, &stream, units)?;
        let end = match &runs {
            Some(runs) => {
                let last = runs.last().expect("at least one run");
                compact(&mut file, units)?;
                file.seek(SeekFrom::Start(HEADER_BYTES + units * IDENTITY_BYTES))?;
                for run in runs {
                    file.write_all(&run.encode())?;
                }
                last.start + (units - last.first) * last.width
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
            runs: runs.map_or(0, |runs| runs.len() as u64),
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

/// Units each width estimate spans.
const ESTIMATE_UNITS: u64 = 128;

/// Units from `first` on, while they keep `width`, start at `start + k *
/// width`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    first: u64,
    start: u64,
    width: u64,
}

impl Run {
    fn encode(&self) -> [u8; RUN_BYTES as usize] {
        let mut bytes = [0; RUN_BYTES as usize];
        bytes[..8].copy_from_slice(&self.first.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.start.to_le_bytes());
        bytes[16..].copy_from_slice(&self.width.to_le_bytes());
        bytes
    }

    fn decode(bytes: &[u8]) -> Self {
        let long = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("long"));
        Self {
            first: long(0),
            start: long(8),
            width: long(16),
        }
    }

    fn start_of(&self, ordinal: u64) -> u64 {
        self.start + (ordinal - self.first) * self.width
    }
}

/// Call `each` with every staged unit's start, in order.
fn staged_starts(
    file: &mut std::fs::File,
    units: u64,
    mut each: impl FnMut(u64, u64) -> bool,
) -> io::Result<()> {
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
            if !each(ordinal, start) {
                return Ok(());
            }
            ordinal += 1;
        }
    }
    Ok(())
}

/// The runs of equal-width units the staged starts fall into, each start
/// within the source clock's rounding of its run, if there are few enough.
///
/// The width is the median of estimates over [`ESTIMATE_UNITS`] units, so a
/// gap in the source clock spoils one estimate, not the width. A unit off
/// its run starts the next run at its own start, never before the unit
/// ahead of it.
fn equal_width_runs(
    file: &mut std::fs::File,
    stream: &EvidenceStream,
    units: u64,
) -> io::Result<Option<Vec<Run>>> {
    if units < 2 {
        return Ok(None);
    }
    let span = ESTIMATE_UNITS.min(units - 1);
    let mut marks = Vec::new();
    staged_starts(file, units, |ordinal, start| {
        if ordinal % span == 0 || ordinal == units - 1 {
            marks.push((ordinal, start));
        }
        true
    })?;
    let mut estimates: Vec<u64> = marks
        .windows(2)
        .map(|pair| {
            let ((a, from), (b, to)) = (pair[0], pair[1]);
            let count = b - a;
            (to.saturating_sub(from) + count / 2) / count
        })
        .collect();
    estimates.sort_unstable();
    let width = estimates[(estimates.len() - 1) / 2];
    if width == 0 {
        return Ok(None);
    }
    let tolerance = stream.clock_tolerance() + 1;
    let limit = MAX_RUNS.min((units / 64).max(1));
    let mut runs: Vec<Run> = Vec::new();
    let mut fits = true;
    staged_starts(file, units, |ordinal, start| {
        let placed = runs.last().map(|run| run.start_of(ordinal));
        if placed.is_some_and(|placed| placed.abs_diff(start) <= tolerance) {
            return true;
        }
        if runs.len() as u64 == limit {
            fits = false;
            return false;
        }
        // A unit at or before its predecessor's start follows it by one
        // sample, as the muxer makes non-increasing times increase.
        let start = match placed {
            Some(placed) => start.max(placed - width + 1),
            None => start,
        };
        runs.push(Run {
            first: ordinal,
            start,
            width,
        });
        true
    })?;
    Ok(fits.then_some(runs))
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
    /// At most [`MAX_RUNS`], in unit order.
    runs: Vec<Run>,
    /// A generation's copied audio disagreed with these records.
    disagreed: std::sync::atomic::AtomicBool,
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
        if header.length() != Some(file.metadata()?.len()) {
            return Err(EvidenceError::Invalid(
                "its length differs from its unit count".into(),
            ));
        }
        let mut bytes = vec![0; (header.runs * RUN_BYTES) as usize];
        file.seek(SeekFrom::Start(
            HEADER_BYTES + header.units * IDENTITY_BYTES,
        ))?;
        file.read_exact(&mut bytes)?;
        let runs: Vec<Run> = bytes
            .chunks_exact(RUN_BYTES as usize)
            .map(Run::decode)
            .collect();
        let ordered = runs
            .first()
            .is_none_or(|run| run.first == 0 && run.width > 0)
            && runs.windows(2).all(|pair| {
                pair[0].first < pair[1].first
                    && pair[1].width > 0
                    && pair[0].start_of(pair[1].first - 1) < pair[1].start
            })
            && runs.last().is_none_or(|run| {
                run.first < header.units && run.start_of(header.units) == header.end
            });
        if !ordered {
            return Err(EvidenceError::Invalid("its runs are impossible".into()));
        }
        Ok(Self {
            file: Mutex::new(file),
            header,
            runs,
            disagreed: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub fn header(&self) -> &EvidenceHeader {
        &self.header
    }

    /// Record that a generation's copied audio disagreed with this evidence.
    pub fn mark_disagreed(&self) {
        self.disagreed
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn disagreed(&self) -> bool {
        self.disagreed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether `path` names the file this evidence was read from, not a
    /// later preparation installed in its place.
    pub fn is_file_at(&self, path: &Path) -> io::Result<bool> {
        let theirs = std::fs::metadata(path)?;
        let ours = self
            .file
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .metadata()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            Ok(ours.dev() == theirs.dev() && ours.ino() == theirs.ino())
        }
        #[cfg(not(unix))]
        {
            Ok(ours.len() == theirs.len()
                && ours.created().ok() == theirs.created().ok()
                && ours.modified().ok() == theirs.modified().ok())
        }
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
        let runs = !self.runs.is_empty();
        units.extend(
            bytes
                .chunks_exact(record as usize)
                .zip(first..)
                .map(|(bytes, ordinal)| {
                    let (start, identity) = if runs {
                        (self.run_start(ordinal), bytes)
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
        if !self.runs.is_empty() {
            return Ok(self.run_start(ordinal));
        }
        let mut unit = Vec::with_capacity(1);
        self.read(ordinal, 1, &mut unit)?;
        Ok(unit[0].start)
    }

    /// The first unit starting at or after `start`; `units` when none does.
    pub fn first_at_or_after(&self, start: u64) -> io::Result<u64> {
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

    /// Unit `ordinal`'s start, from the run it falls in.
    fn run_start(&self, ordinal: u64) -> u64 {
        let run = self.runs.partition_point(|run| run.first <= ordinal) - 1;
        self.runs[run].start_of(ordinal)
    }

    /// The samples every unit lasts, when one width holds the whole stream.
    pub fn width(&self) -> Option<u64> {
        match self.runs[..] {
            [run] => Some(run.width),
            _ => None,
        }
    }
}
