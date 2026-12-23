//! Stored subtitle source identities, manifest format, and artifact verification.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use plurx_core::store::SubtitleSourcePublication;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The store's home under `<cache>/runtime`. The version is in the name so a
/// future layout can live beside this one rather than having to read it.
pub const STORE_DIR: &str = "subtitle-source-v1";
/// The manifest format this build reads and would write.
pub const MANIFEST_VERSION: u32 = plurx_core::store::SUBTITLE_SOURCE_MANIFEST_VERSION;
pub const MANIFEST_NAME: &str = "manifest.json";
/// A manifest is a few hundred bytes per track; anything near this is not one.
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// The largest stored track a reader will open, matching the overlay's own
/// per-track cap. The producer refuses to keep anything larger.
pub const MAX_TRACK_BYTES: u64 = 256 * 1024 * 1024;
/// A `transient` track stops holding the latch open after this many passes.
pub const TRANSIENT_ATTEMPTS: u32 = 3;
/// Hex characters of the sha256 carried in a stored track's file name.
const SHA_PREFIX_CHARS: usize = 16;
/// The store root for a node's runtime cache — the same `<cache>/runtime` the
/// fragment-index blobs live under (`fragment_index_cluster::cache_root`).
pub fn store_root(runtime_cache: &Path) -> PathBuf {
    runtime_cache.join(STORE_DIR)
}

/// One file's directory. Node-local, keyed by the file row's id.
pub fn file_dir(root: &Path, file_id: i64) -> PathBuf {
    root.join(format!("f{file_id}"))
}

/// A fixed, bounded table of locks shared by producers, hydrators and the
/// sweeper. Hash collisions only serialize unrelated files; they cannot let
/// two writers of one file swap its manifest concurrently.
pub fn file_lock(root: &Path, file_id: i64) -> &'static tokio::sync::Mutex<()> {
    const LOCKS: usize = 256;
    static TABLE: std::sync::OnceLock<Vec<tokio::sync::Mutex<()>>> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| (0..LOCKS).map(|_| tokio::sync::Mutex::new(())).collect());
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut hash);
    file_id.hash(&mut hash);
    &table[(hash.finish() as usize) % LOCKS]
}

/// A source's identity as the subtitle-source store keys it: size and mtime
/// for every consumer, and `(dev, ino)` for the burn path.
///
/// This stamp omits ctime, which is part of the source fence’s object version.
/// A hardlink or `chmod` from an importer moves ctime without touching a
/// byte, and a store keyed on it would miss on that file for good while
/// nothing ever re-rode the pass that fills it. `(dev, ino)` is what rejects a
/// file replaced in place with a new inode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SourceStamp {
    pub size: u64,
    /// Whole seconds, as the scanner records `files.mtime`.
    pub mtime: i64,
    #[serde(default)]
    pub dev: Option<u64>,
    #[serde(default)]
    pub ino: Option<u64>,
}

#[cfg(unix)]
pub fn source_stamp(metadata: &std::fs::Metadata) -> SourceStamp {
    use std::os::unix::fs::MetadataExt;
    SourceStamp {
        size: metadata.size(),
        mtime: metadata.mtime(),
        dev: Some(metadata.dev()),
        ino: Some(metadata.ino()),
    }
}

/// The Windows port has no `(dev, ino)` in `std::fs::Metadata`, so the store
/// falls back to size + mtime there, the overlay's rule.
#[cfg(not(unix))]
pub fn source_stamp(metadata: &std::fs::Metadata) -> SourceStamp {
    SourceStamp {
        size: metadata.len(),
        mtime: metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
            .unwrap_or(0),
        dev: None,
        ino: None,
    }
}

/// Merge a pass or one hydrated representation into the manifest currently
/// on disk. Only incoming `(ordinal, format)` pairs replace old pairs.
/// Caller holds `file_lock`; a different local inode discards all old rows.
pub fn merge_manifest(mut incoming: Manifest, previous: Option<&Manifest>) -> Manifest {
    let Some(previous) = previous.filter(|old| {
        old.version == MANIFEST_VERSION
            && old.file_id == incoming.file_id
            && old.source == incoming.source
    }) else {
        return incoming;
    };
    for ordinal in &previous.ordinals {
        if !incoming.ordinals.contains(ordinal) {
            incoming.ordinals.push(*ordinal);
        }
    }
    for old_track in &previous.tracks {
        if let Some(new_track) = incoming
            .tracks
            .iter_mut()
            .find(|track| track.ordinal == old_track.ordinal)
        {
            let old_reps = if old_track.representations.is_empty() {
                old_track
                    .representation(RepresentationFormat::Sup)
                    .into_iter()
                    .collect::<Vec<_>>()
            } else {
                old_track.representations.clone()
            };
            for representation in old_reps {
                if !new_track
                    .representations
                    .iter()
                    .any(|new| new.format == representation.format)
                {
                    new_track.representations.push(representation);
                }
            }
            if let Some(primary) = new_track.representations.first() {
                new_track.verdict = primary.verdict;
                new_track.attempts = primary.attempts;
                new_track.file = primary.file.clone();
                new_track.sha256 = primary.sha256.clone();
            }
        } else {
            incoming.tracks.push(old_track.clone());
        }
    }
    incoming.ordinals.sort_unstable();
    incoming.ordinals.dedup();
    incoming.tracks.sort_by_key(|track| track.ordinal);
    incoming
}

/// Content-named artefact for one representation. The legacy `.sup` spelling
/// is deliberately retained so manifests written before text support remain
/// readable without moving their files.
pub fn representation_file_name(
    ordinal: i64,
    format: RepresentationFormat,
    sha256: &str,
) -> Option<String> {
    (ordinal >= 0 && is_sha256(sha256)).then(|| {
        format!(
            "s{ordinal}-{}.{}",
            &sha256[..SHA_PREFIX_CHARS],
            format.extension()
        )
    })
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// What one pass concluded about one track.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The track's `.sup` is complete and stored.
    Kept,
    /// A real track with no cues at all.
    Empty,
    /// The pass saw the track and it was not intact. Final for this source.
    Malformed,
    /// The pass could not tell — an OS error on a slave, or no evidence at
    /// all. Retried on a later pass until [`TRANSIENT_ATTEMPTS`].
    Transient,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    #[default]
    Pgs,
    Text,
    TextStyled,
}

impl TrackKind {
    pub fn representations(self) -> &'static [RepresentationFormat] {
        match self {
            Self::Pgs => &[RepresentationFormat::Sup],
            Self::Text => &[RepresentationFormat::Webvtt],
            Self::TextStyled => &[RepresentationFormat::Webvtt, RepresentationFormat::Matroska],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepresentationFormat {
    Sup,
    Webvtt,
    Matroska,
}

impl RepresentationFormat {
    pub fn publication_name(self) -> &'static str {
        match self {
            Self::Sup => "sup",
            Self::Webvtt => "webvtt",
            Self::Matroska => "matroska",
        }
    }

    pub fn from_publication_name(name: &str) -> Option<Self> {
        match name {
            "sup" => Some(Self::Sup),
            "webvtt" => Some(Self::Webvtt),
            "matroska" => Some(Self::Matroska),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepresentationOrigin {
    #[default]
    Extracted,
    Hydrated,
}

impl RepresentationFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Sup => "sup",
            Self::Webvtt => "vtt",
            Self::Matroska => "mks",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepresentationEntry {
    pub format: RepresentationFormat,
    #[serde(default)]
    pub origin: RepresentationOrigin,
    pub verdict: Verdict,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default)]
    pub bytes: u64,
}

impl RepresentationEntry {
    pub fn settled(&self) -> bool {
        settled_verdict(self.verdict, self.attempts)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackEntry {
    /// The track's subtitle ordinal — the `N` in `-map 0:s:N`, the same index
    /// both consumers are asked for.
    pub ordinal: i64,
    #[serde(default)]
    pub kind: TrackKind,
    #[serde(default)]
    pub representations: Vec<RepresentationEntry>,
    pub verdict: Verdict,
    /// Passes that have tried this track for this source identity.
    pub attempts: u32,
    /// The stored file's name, for a `kept` track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The stored file's full sha256, for a `kept` track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub file_id: i64,
    /// The source identity the pass read: size and mtime for everyone,
    /// `(dev, ino)` for the burn path.
    pub source: SourceStamp,
    /// The PGS subtitle ordinals the held-fd probe found on the file.
    pub ordinals: Vec<i64>,
    pub tracks: Vec<TrackEntry>,
}

/// Only the version, read first, so a manifest from a future layout is a miss
/// by its version rather than by whatever field it renamed.
#[derive(Deserialize)]
struct VersionOnly {
    version: u32,
}

/// Which identity a consumer holds the store to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consumer {
    /// `pgs_overlay::prepare_stage`: size + mtime, as its own generation key.
    Overlay,
    /// `subtitles::ensure_burn_file`: size + mtime + `(dev, ino)` of the file
    /// the session holds open. Never ctime.
    Burn,
    /// The VTT-keyed whole-track sidecar, with the overlay's live stamp rule.
    Vtt,
}

impl Consumer {
    pub const ALL: [Self; 3] = [Self::Overlay, Self::Burn, Self::Vtt];

    pub fn label(self) -> &'static str {
        match self {
            Self::Overlay => "overlay",
            Self::Burn => "burn",
            Self::Vtt => "vtt",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

impl TrackEntry {
    /// Nothing more to do for this track: `kept`, `empty` or `malformed`, or
    /// `transient` with its attempts used.
    pub fn settled(&self) -> bool {
        if self.representations.is_empty() {
            settled_verdict(self.verdict, self.attempts)
        } else {
            self.representations
                .iter()
                .all(RepresentationEntry::settled)
        }
    }

    pub fn representation(&self, format: RepresentationFormat) -> Option<RepresentationEntry> {
        if let Some(representation) = self
            .representations
            .iter()
            .find(|entry| entry.format == format)
        {
            return Some(representation.clone());
        }
        (self.kind == TrackKind::Pgs
            && self.representations.is_empty()
            && format == RepresentationFormat::Sup)
            .then(|| RepresentationEntry {
                format,
                origin: RepresentationOrigin::Extracted,
                verdict: self.verdict,
                attempts: self.attempts,
                file: self.file.clone(),
                sha256: self.sha256.clone(),
                bytes: 0,
            })
    }
}

fn settled_verdict(verdict: Verdict, attempts: u32) -> bool {
    match verdict {
        Verdict::Kept | Verdict::Empty | Verdict::Malformed => true,
        Verdict::Transient => attempts >= TRANSIENT_ATTEMPTS,
    }
}

/// Coverage is per eligible ordinal and comes only from a finished source
/// extraction. A hydrated row can serve peers but cannot suppress a missing
/// whole-track read for another ordinal.
pub fn extracted_ordinal_covered(rows: &[SubtitleSourcePublication], ordinal: i64) -> bool {
    rows.iter().any(|row| {
        row.ordinal == ordinal
            && row.origin == "extracted"
            && match row.verdict.as_str() {
                "kept" | "empty" | "malformed" => true,
                "transient" => row.attempts >= i64::from(TRANSIENT_ATTEMPTS),
                _ => false,
            }
    })
}

impl Manifest {
    pub fn track(&self, ordinal: i64) -> Option<&TrackEntry> {
        self.tracks.iter().find(|track| track.ordinal == ordinal)
    }

    /// Whether this manifest's source is the file `live` describes, by the
    /// rule `consumer` holds it to.
    pub fn source_matches(&self, live: &SourceStamp, consumer: Consumer) -> bool {
        if self.source.size != live.size || self.source.mtime != live.mtime {
            return false;
        }
        match consumer {
            Consumer::Overlay | Consumer::Vtt => true,
            // A platform with no `(dev, ino)` (the Windows port) falls back to
            // size + mtime. Where the live file has one, the manifest must
            // carry the same one: a manifest without it cannot vouch for the
            // inode, and the burn path does not guess.
            Consumer::Burn => match (live.dev, live.ino) {
                (Some(dev), Some(ino)) => {
                    self.source.dev == Some(dev) && self.source.ino == Some(ino)
                }
                _ => true,
            },
        }
    }

    /// Every probed track has a settled verdict: `kept`, `empty` or
    /// `malformed`, or `transient` that has used its attempts.
    #[cfg(any(test, feature = "test-support"))]
    pub fn latched(&self) -> bool {
        self.ordinals
            .iter()
            .all(|ordinal| self.track(*ordinal).is_some_and(TrackEntry::settled))
    }

    /// The design's *current*: this build's version, this file, a source
    /// that matches a live `fstat` by the consumer's rule, and a settled
    /// verdict for every probed track.
    #[cfg(test)]
    fn is_current(&self, file_id: i64, live: &SourceStamp, consumer: Consumer) -> bool {
        self.version == MANIFEST_VERSION
            && self.file_id == file_id
            && self.source_matches(live, consumer)
            && self.latched()
    }
}

/// Parse a manifest, or say why it is not one this build can use.
pub fn parse_manifest(bytes: &[u8]) -> Result<Manifest, MissReason> {
    let version: VersionOnly = serde_json::from_slice(bytes).map_err(|_| MissReason::Stale)?;
    if version.version != MANIFEST_VERSION {
        return Err(MissReason::Stale);
    }
    serde_json::from_slice(bytes).map_err(|_| MissReason::Stale)
}

/// Why a lookup fell through to today's extraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissReason {
    /// No directory, no manifest, no entry for this ordinal, or an entry
    /// whose verdict left nothing to use (`malformed`, `transient`), or a
    /// stored file that is gone by the time it is opened.
    Absent,
    /// A manifest exists and is not current: another source identity, another
    /// format version, an unreadable document, or a latch still open.
    Stale,
    /// The switch is off.
    Disabled,
    /// A burn of an MPEG-TS source: the ride-along has no `-copyts`, and a
    /// discontinuous transport stream was never shown to agree.
    Mpegts,
    /// The stored bytes do not hash to the manifest's sha256.
    HashMismatch,
    /// No directory, and this node holds no fragment index for the file's
    /// current source: the pass that fills the store has never run here.
    NeverIndexed,
    /// No directory, and every fragment index this node holds for the file's
    /// current source was built by another node — a location row for this
    /// node whose `built_by_node_id` is a peer. The node hydrated the index,
    /// so the pass that keeps PGS tracks never ran here (§6.6).
    HydratedOnly,
    /// The overlay asked about a track the store holds as `empty`. The burn
    /// path can answer "nothing to burn" from that; the overlay cannot, so it
    /// demuxes the source as before and the lookup is a fall-through.
    EmptyForOverlay,
}

impl MissReason {
    pub const ALL: [Self; 8] = [
        Self::Absent,
        Self::Stale,
        Self::Disabled,
        Self::Mpegts,
        Self::HashMismatch,
        Self::NeverIndexed,
        Self::HydratedOnly,
        Self::EmptyForOverlay,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Stale => "stale",
            Self::Disabled => "disabled",
            Self::Mpegts => "mpegts",
            Self::HashMismatch => "hash_mismatch",
            Self::NeverIndexed => "never_indexed",
            Self::HydratedOnly => "hydrated_only",
            Self::EmptyForOverlay => "empty_track",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

/// Result of checking an opened subtitle artifact against its expected digest.
pub enum Opened {
    Verified(std::fs::File),
    Miss(MissReason),
}

/// Hash the no-follow descriptor and return it rewound on success.
/// A copy destination must be new, and its caller removes partial copies on a miss.
pub fn open_and_hash(path: &Path, expected: &str, copy_to: Option<(&Path, u64)>) -> Opened {
    use std::io::{Read, Seek, Write};

    let mut file = match plurx_core::fs_secure::open_read_nofollow_blocking(path) {
        Ok(file) => file,
        // Swept or republished between the manifest read and this open, or
        // never there: a miss either way, never an error.
        Err(_) => return Opened::Miss(MissReason::Absent),
    };
    let Ok(metadata) = file.metadata() else {
        return Opened::Miss(MissReason::Absent);
    };
    // A stored track that is not a bounded, non-empty regular file cannot be
    // the bytes the manifest hashed.
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_TRACK_BYTES {
        return Opened::Miss(MissReason::HashMismatch);
    }
    let copy_limit = copy_to
        .map(|(_, limit)| limit)
        .unwrap_or(MAX_TRACK_BYTES)
        .min(MAX_TRACK_BYTES);
    if metadata.len() > copy_limit {
        return Opened::Miss(MissReason::HashMismatch);
    }
    let mut copy = match copy_to {
        Some((target, _)) => match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)
        {
            Ok(copy) => Some(copy),
            Err(_) => return Opened::Miss(MissReason::Absent),
        },
        None => None,
    };
    let mut hash = Sha256::new();
    let mut buffer = vec![0_u8; 256 * 1024];
    let mut total = 0_u64;
    loop {
        let read = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => return Opened::Miss(MissReason::Absent),
        };
        total = total.saturating_add(read as u64);
        if total > copy_limit {
            return Opened::Miss(MissReason::HashMismatch);
        }
        hash.update(&buffer[..read]);
        if let Some(copy) = copy.as_mut() {
            if copy.write_all(&buffer[..read]).is_err() {
                return Opened::Miss(MissReason::Absent);
            }
        }
    }
    if hex::encode(hash.finalize()) != expected {
        return Opened::Miss(MissReason::HashMismatch);
    }
    if let Some(copy) = copy.as_mut() {
        if copy.flush().is_err() {
            return Opened::Miss(MissReason::Absent);
        }
    }
    if file.rewind().is_err() {
        return Opened::Miss(MissReason::Absent);
    }
    Opened::Verified(file)
}

pub async fn read_manifest(dir: &Path) -> Option<Manifest> {
    let bytes =
        plurx_core::fs_secure::read_bounded_regular(&dir.join(MANIFEST_NAME), MAX_MANIFEST_BYTES)
            .await
            .ok()?;
    parse_manifest(&bytes).ok()
}

pub async fn write_manifest_atomic(dir: &Path, manifest: &Manifest) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;

    let bytes = serde_json::to_vec(manifest).map_err(std::io::Error::other)?;
    let temporary = dir.join(format!(
        ".{MANIFEST_NAME}.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    let result = async {
        let mut staged = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .await?;
        staged.write_all(&bytes).await?;
        staged.sync_all().await?;
        drop(staged);
        tokio::fs::rename(&temporary, dir.join(MANIFEST_NAME)).await
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(temporary).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publication(
        ordinal: i64,
        origin: &str,
        verdict: &str,
        attempts: i64,
    ) -> SubtitleSourcePublication {
        SubtitleSourcePublication {
            file_id: 7,
            source_size: 10,
            source_mtime: 20,
            source_attestation: "a".repeat(64),
            node_id: "lab4".into(),
            ordinal,
            kind: "text".into(),
            format: "webvtt".into(),
            verdict: verdict.into(),
            attempts,
            origin: origin.into(),
            sha256: if verdict == "kept" {
                "b".repeat(64)
            } else {
                String::new()
            },
            bytes: if verdict == "kept" { 12 } else { 0 },
            published_at_ms: 1,
        }
    }

    fn stamp(size: u64, mtime: i64, dev: Option<u64>, ino: Option<u64>) -> SourceStamp {
        SourceStamp {
            size,
            mtime,
            dev,
            ino,
        }
    }

    fn settled(ordinal: i64, verdict: Verdict) -> TrackEntry {
        TrackEntry {
            ordinal,
            kind: TrackKind::Pgs,
            representations: Vec::new(),
            verdict,
            attempts: 1,
            file: None,
            sha256: None,
        }
    }

    #[test]
    fn old_pgs_only_manifest_does_not_count_as_text_coverage() {
        let mut pgs = publication(0, "extracted", "kept", 1);
        pgs.kind = "pgs".into();
        pgs.format = "sup".into();
        assert!(extracted_ordinal_covered(&[pgs.clone()], 0));
        assert!(!extracted_ordinal_covered(&[pgs], 1));
        assert!(!extracted_ordinal_covered(
            &[publication(1, "hydrated", "kept", 1)],
            1
        ));
    }

    #[test]
    fn malformed_empty_and_exhausted_transient_verdicts_take_their_documented_paths() {
        for verdict in ["malformed", "empty"] {
            assert!(extracted_ordinal_covered(
                &[publication(2, "extracted", verdict, 1)],
                2
            ));
        }
        assert!(!extracted_ordinal_covered(
            &[publication(2, "extracted", "transient", 2)],
            2
        ));
        assert!(extracted_ordinal_covered(
            &[publication(2, "extracted", "transient", 3)],
            2
        ));
    }

    #[test]
    fn legacy_pgs_manifest_reads_unchanged() {
        let json = r#"{"version":1,"file_id":7,"source":{"size":10,"mtime":20,"dev":null,"ino":null},"ordinals":[0],"tracks":[{"ordinal":0,"verdict":"empty","attempts":1}]}"#;
        let manifest = parse_manifest(json.as_bytes()).expect("legacy manifest");
        let track = manifest.track(0).expect("PGS track");
        assert_eq!(track.kind, TrackKind::Pgs);
        assert!(track.representations.is_empty());
        assert_eq!(
            track
                .representation(RepresentationFormat::Sup)
                .expect("legacy sup")
                .verdict,
            Verdict::Empty
        );
    }

    #[test]
    fn text_entry_misses_for_legacy_reader() {
        // A pre-M1 reader ignores the new fields and can only open the
        // legacy `.sup` name. A text entry carries no such name.
        let entry = TrackEntry {
            ordinal: 1,
            kind: TrackKind::Text,
            representations: vec![RepresentationEntry {
                format: RepresentationFormat::Webvtt,
                origin: RepresentationOrigin::Extracted,
                verdict: Verdict::Kept,
                attempts: 1,
                file: Some("s1-0123456789abcdef.vtt".into()),
                sha256: Some("0".repeat(64)),
                bytes: 8,
            }],
            verdict: Verdict::Kept,
            attempts: 1,
            file: None,
            sha256: None,
        };
        let legacy: serde_json::Value = serde_json::to_value(&entry).expect("serialize");
        assert!(legacy.get("file").is_none());
        assert!(entry.representation(RepresentationFormat::Sup).is_none());
    }

    #[test]
    fn a_manifest_round_trips_and_an_unknown_version_is_a_miss() {
        let manifest = Manifest {
            version: MANIFEST_VERSION,
            file_id: 42,
            source: stamp(10, 20, Some(1), Some(2)),
            ordinals: vec![0, 3],
            tracks: vec![
                TrackEntry {
                    ordinal: 0,
                    kind: TrackKind::Pgs,
                    representations: Vec::new(),
                    verdict: Verdict::Kept,
                    attempts: 1,
                    file: Some(
                        representation_file_name(0, RepresentationFormat::Sup, &"a".repeat(64))
                            .expect("name"),
                    ),
                    sha256: Some("a".repeat(64)),
                },
                settled(3, Verdict::Empty),
            ],
        };
        let bytes = serde_json::to_vec(&manifest).expect("encode");
        assert_eq!(parse_manifest(&bytes), Ok(manifest.clone()));
        let text = String::from_utf8(bytes).expect("utf8");
        assert!(text.contains("\"verdict\":\"kept\""), "{text}");
        assert!(
            text.contains("\"file\":\"s0-aaaaaaaaaaaaaaaa.sup\""),
            "{text}"
        );

        // A future layout is a miss by its version, whatever else it changed.
        let future = serde_json::json!({"version": MANIFEST_VERSION + 1, "entirely": "different"});
        assert_eq!(
            parse_manifest(future.to_string().as_bytes()),
            Err(MissReason::Stale)
        );
        let mut older = serde_json::to_value(&manifest).expect("value");
        older["version"] = serde_json::json!(0);
        assert_eq!(
            parse_manifest(older.to_string().as_bytes()),
            Err(MissReason::Stale)
        );
        assert_eq!(parse_manifest(b"{"), Err(MissReason::Stale));
        assert_eq!(parse_manifest(b""), Err(MissReason::Stale));
    }

    #[test]
    fn current_needs_the_source_and_a_settled_verdict_for_every_probed_track() {
        let live = stamp(10, 20, Some(1), Some(2));
        let mut manifest = Manifest {
            version: MANIFEST_VERSION,
            file_id: 42,
            source: live,
            ordinals: vec![0, 1, 2],
            tracks: vec![
                settled(0, Verdict::Empty),
                settled(1, Verdict::Malformed),
                TrackEntry {
                    attempts: TRANSIENT_ATTEMPTS - 1,
                    ..settled(2, Verdict::Transient)
                },
            ],
        };
        assert!(
            !manifest.is_current(42, &live, Consumer::Overlay),
            "a transient track with attempts left holds the latch open"
        );
        manifest.tracks[2].attempts = TRANSIENT_ATTEMPTS;
        assert!(manifest.is_current(42, &live, Consumer::Overlay));
        assert!(manifest.is_current(42, &live, Consumer::Burn));

        assert!(
            !manifest.is_current(43, &live, Consumer::Overlay),
            "another file"
        );
        let mut missing = manifest.clone();
        missing.tracks.pop();
        assert!(
            !missing.is_current(42, &live, Consumer::Overlay),
            "a probed track with no verdict is not settled"
        );
        let mut versioned = manifest.clone();
        versioned.version += 1;
        assert!(!versioned.is_current(42, &live, Consumer::Overlay));

        for moved in [
            stamp(11, 20, Some(1), Some(2)),
            stamp(10, 21, Some(1), Some(2)),
        ] {
            assert!(!manifest.is_current(42, &moved, Consumer::Overlay));
            assert!(!manifest.is_current(42, &moved, Consumer::Burn));
        }
    }

    /// The burn path holds the inode, the overlay does not — and neither
    /// looks at ctime, which a hardlink or `chmod` moves without touching a
    /// byte.
    #[test]
    fn an_inode_change_is_stale_for_burn_but_current_for_the_overlay() {
        let manifest = Manifest {
            version: MANIFEST_VERSION,
            file_id: 42,
            source: stamp(10, 20, Some(1), Some(2)),
            ordinals: vec![0],
            tracks: vec![settled(0, Verdict::Empty)],
        };
        for replaced in [
            stamp(10, 20, Some(1), Some(3)),
            stamp(10, 20, Some(9), Some(2)),
        ] {
            assert!(manifest.is_current(42, &replaced, Consumer::Overlay));
            assert!(!manifest.is_current(42, &replaced, Consumer::Burn));
        }
        // A platform with no inode identity falls back to size + mtime.
        assert!(manifest.is_current(42, &stamp(10, 20, None, None), Consumer::Burn));
        // A manifest that cannot vouch for the inode is not taken on trust
        // by the burn path where the live file has one.
        let unvouched = Manifest {
            source: stamp(10, 20, None, None),
            ..manifest.clone()
        };
        assert!(!unvouched.is_current(42, &stamp(10, 20, Some(1), Some(2)), Consumer::Burn));
        assert!(unvouched.is_current(42, &stamp(10, 20, Some(1), Some(2)), Consumer::Overlay));
    }
}
