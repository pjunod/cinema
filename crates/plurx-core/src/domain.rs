//! Shared domain types. These are the server's internal shapes — API DTOs in
//! plurxd map from them, and no HTTP/serde-facing concern leaks in here except
//! serde derives for convenience.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::secrets::{CredentialKey, SealedSecret, Secret, SecretError};

// ---------------------------------------------------------------------------
// Libraries
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryKind {
    Movies,
    Shows,
    /// Text books and audiobooks. The scanner classifies each file by format,
    /// so one shelf can hold both without forcing the user to maintain two
    /// copies of the same directory tree.
    Books,
    /// Home video & photos: a folder tree of camera files. No metadata
    /// provider — the source of truth is the disk (folder layout, optional
    /// Kodi-style `.nfo` sidecars, embedded dates). See docs/features/HOMEVIDEO-PLAN.md.
    Home,
    /// What the DVR recorded off the tuner. Disk is the truth here too, but
    /// plurx wrote these files itself, so beside each one is a sidecar
    /// carrying what the guide said — strictly better than re-deriving it
    /// from a filename, and the reason this is its own kind rather than a
    /// home library pointed at the DVR root. No provider is ever consulted:
    /// a local bulletin called *Eyewitness News* matches a dozen things in
    /// TMDB and is none of them.
    Recordings,
}

impl LibraryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LibraryKind::Movies => "movies",
            LibraryKind::Shows => "shows",
            LibraryKind::Books => "books",
            LibraryKind::Home => "home",
            LibraryKind::Recordings => "recordings",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "movies" => Some(LibraryKind::Movies),
            "shows" => Some(LibraryKind::Shows),
            "books" => Some(LibraryKind::Books),
            "home" => Some(LibraryKind::Home),
            "recordings" => Some(LibraryKind::Recordings),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Library {
    pub id: i64,
    pub name: String,
    pub kind: LibraryKind,
    pub paths: Vec<PathBuf>,
    /// A shows library flagged as anime: absolute episode numbering + AniList
    /// metadata (REQ-META-3). Always false for movie libraries.
    pub anime: bool,
    pub created_at: i64,
    /// Minutes between automatic scans; `0` is off, which is the default. Kept
    /// per library because a download folder and a finished archive deserve
    /// wildly different cadences.
    pub scan_interval_mins: i64,
    /// Minutes between automatic *full metadata refreshes* (the heavy job that
    /// re-fetches even matched items). `0` is off. Measured in the same unit as
    /// the scan interval, but sane values are days, not hours — it hits the
    /// provider for every item in the library.
    pub refresh_interval_mins: i64,
    /// When the last scan/refresh *finished*, unix seconds. Persisted rather
    /// than held in memory so a restart doesn't reset the schedule.
    pub last_scan_at: Option<i64>,
    pub last_refresh_at: Option<i64>,
}

/// The automatic scan interval a library created through the API starts
/// with: six hours, so a Curator notification that never arrived is found by
/// the next sweep (pipeline contract v2 §5.2). Existing libraries keep what
/// they have; the column default stays `0`.
pub const DEFAULT_SCAN_INTERVAL_MINS: i64 = 360;

#[derive(Debug, Clone)]
pub struct NewLibrary {
    pub name: String,
    pub kind: LibraryKind,
    pub paths: Vec<PathBuf>,
    pub anime: bool,
}

// ---------------------------------------------------------------------------
// Items (movie | show | season | episode | book | audiobook | folder | video | photo)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Movie,
    Show,
    Season,
    Episode,
    /// A readable text/illustrated book file (EPUB, PDF, MOBI, comic archive,
    /// and related formats). Served as the original file; it has no playback
    /// progress timeline.
    Book,
    /// One audiobook work. It may own one long file (commonly M4B) or several
    /// chapter/part files; every file uses the normal audio probe and playback
    /// pipeline.
    Audiobook,
    /// A mirrored directory in a `home` library ("2019", "Beach Trip").
    /// Folders have no files of their own — they group other items.
    Folder,
    /// A home-video clip: plays exactly like a movie, but is titled from the
    /// filename and never matched against a provider.
    Video,
    /// A still image in a `home` library. Served as bytes, never transcoded.
    Photo,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::Movie => "movie",
            ItemKind::Show => "show",
            ItemKind::Season => "season",
            ItemKind::Episode => "episode",
            ItemKind::Book => "book",
            ItemKind::Audiobook => "audiobook",
            ItemKind::Folder => "folder",
            ItemKind::Video => "video",
            ItemKind::Photo => "photo",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "movie" => Some(ItemKind::Movie),
            "show" => Some(ItemKind::Show),
            "season" => Some(ItemKind::Season),
            "episode" => Some(ItemKind::Episode),
            "book" => Some(ItemKind::Book),
            "audiobook" => Some(ItemKind::Audiobook),
            "folder" => Some(ItemKind::Folder),
            "video" => Some(ItemKind::Video),
            "photo" => Some(ItemKind::Photo),
            _ => None,
        }
    }

    /// Whether an item of this kind carries a `resolution` — the best
    /// standard file height, which the grid badges and the `resolution` sort ranks by.
    ///
    /// Movies and home videos only. A photo is probed and has a real height,
    /// but a pixel count on a still is not the playback resolution the badge
    /// and the sort are about, and no client badges one. The library
    /// `ORDER BY` (`store::item_sort_order_by`) ranks every other kind at -1,
    /// the same key a client merging on the DTO reads from an absent
    /// `resolution`; the two must name the same kinds, and a unit test beside
    /// the clause holds them together.
    pub fn carries_resolution(self) -> bool {
        matches!(self, ItemKind::Movie | ItemKind::Video)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub id: i64,
    pub library_id: i64,
    pub kind: ItemKind,
    pub parent_id: Option<i64>,
    pub title: String,
    pub sort_title: String,
    pub year: Option<i32>,
    pub overview: Option<String>,
    pub tmdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub air_date: Option<String>,
    pub runtime_ms: Option<i64>,
    /// Relative paths under the artwork cache dir (never absolute).
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub added_at: i64,
    pub updated_at: i64,
    /// ISO-8601 date or datetime ("2019-06-14" / "2019-06-14T18:22:03") of
    /// when the footage/photo was captured. TEXT so it sorts
    /// lexicographically; filled by the home scanner's precedence ladder
    /// (NFO date → container creation_time / EXIF → filename → mtime).
    pub recorded_at: Option<String>,
    /// Free-form labels ("beach", "kids"). JSON array in SQLite, like
    /// `audio_streams`. Seeded from NFO `<tag>`/`<genre>`, edited in the UI.
    pub tags: Vec<String>,
    /// Unix seconds when an NFO sidecar was consumed for this item.
    /// `None` = never seeded (and eligible for seeding if a sidecar appears).
    /// Once set, the sidecar is dead to plurx — see docs/features/HOMEVIDEO-PLAN.md §4.3.
    pub nfo_seeded_at: Option<i64>,
    /// Unix seconds of the last artwork *download attempt*, and why it failed
    /// if it did (`None` = it didn't, or none has been made).
    ///
    /// These exist because `poster_path IS NULL` alone cannot tell "TMDB has
    /// no poster for this" from "the download 429'd once and nobody ever
    /// looked again". Without them a transient blip is indistinguishable
    /// from never-tried, and the retry sweep has nothing to key on.
    pub artwork_attempted_at: Option<i64>,
    pub artwork_error: Option<String>,
    /// Provider genres ("Action", "Science Fiction"), in the provider's own
    /// order. A JSON array in SQLite, exactly like `tags` — migration v13
    /// records why this is a column and not a join table.
    ///
    /// Empty is not "unknown". An item nobody has enriched and a film the
    /// provider files under nothing both read as `[]`; `metadata_at` is what
    /// says whether a provider has answered at all.
    pub genres: Vec<String>,
    /// Human-readable book creator. `None` outside Books libraries and when
    /// neither a paired Curator handoff nor the publication package named one.
    pub author: Option<String>,
    /// Proven work identity used to relate text and audio editions. Cinema
    /// never synthesizes this from title + author: only an explicit Curator
    /// relation (or a future equally strong provider relation) may set it.
    pub book_work_id: Option<String>,
    /// Identity of this exact edition. Standalone EPUBs use the package's
    /// unique identifier; paired imports use Curator's medium-specific key.
    pub book_edition_id: Option<String>,
    /// Unix seconds when Curator offloaded this title: its files were deleted
    /// to free disk but the item (and its watch history) is kept, shown
    /// greyed out until Get it back brings files again. `None` = on disk (or
    /// never had files). Set only when the item is left with no files and
    /// cleared by the store whenever a file attaches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offloaded_at: Option<i64>,
    /// `epub` or `curator`. The source is durable so a later scheduled scan
    /// cannot replace explicit paired metadata with weaker package hints.
    pub book_metadata_source: Option<String>,
}

/// What the scanner knows when it first sees a file — enough to place the
/// item in the hierarchy. Metadata enrichment comes later.
#[derive(Debug, Clone)]
pub struct NewItem {
    pub library_id: i64,
    pub kind: ItemKind,
    pub parent_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
}

/// Metadata enrichment written by an agent (TMDB now; AniDB/AniList in
/// Phase 2). `None` means "leave as is"; `Some(None)` semantics are not
/// needed yet — agents only ever add or replace.
#[derive(Debug, Clone, Default)]
pub struct MetadataPatch {
    pub title: Option<String>,
    pub year: Option<i32>,
    pub overview: Option<String>,
    pub tmdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub air_date: Option<String>,
    pub runtime_ms: Option<i64>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    /// Capture date (home libraries). Same add-or-replace semantics as the
    /// rest: `None` leaves the stored value alone.
    pub recorded_at: Option<String>,
    /// Labels to set (home libraries). `None` leaves them alone; an empty
    /// vector is not a clear — use [`ItemEdit`] for that.
    pub tags: Option<Vec<String>>,
    /// Genres from the provider. `None` leaves the stored list alone, which
    /// is what every patch that is not an enrichment must do: a Trakt
    /// backfill or a caller-supplied id has no opinion about genres, and
    /// `Some(vec![])` from one of those would erase a good list.
    ///
    /// A provider that answers with no genres therefore sends `None`, not
    /// `Some(vec![])` — same rule `tags` follows, for the same reason.
    pub genres: Option<Vec<String>>,
    /// "A provider answered for this item" — stamps `metadata_at`, which is
    /// what takes the item out of the enrichment queue.
    ///
    /// Deliberately explicit rather than inferred from the patch's contents.
    /// A caller-supplied id (a Curator scan request) is a patch carrying only
    /// `tmdb_id`, and inferring "enriched" from that would mark the item done
    /// *because* it named an id — the exact opposite of what the id is for.
    pub enriched: bool,
    /// What happened when this patch's artwork was fetched, when the provider
    /// offered any. `None` = nothing was attempted, and the stored attempt
    /// columns are left alone.
    pub artwork: Option<ArtworkAttempt>,
}

/// Where first-class book facts came from. Ordering is intentional: an
/// explicit paired handoff outranks a package embedded in the imported file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookMetadataSource {
    Epub,
    Curator,
}

impl BookMetadataSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Epub => "epub",
            Self::Curator => "curator",
        }
    }
}

/// Add-or-replace facts for one book edition. This is deliberately separate
/// from movie/show `MetadataPatch`: its source precedence and work-linking
/// rules are part of the write contract, not conventions at individual call
/// sites.
#[derive(Debug, Clone)]
pub struct BookMetadataPatch {
    pub title: Option<String>,
    pub author: Option<String>,
    pub work_id: Option<String>,
    pub edition_id: Option<String>,
    pub poster_path: Option<String>,
    pub source: BookMetadataSource,
    /// Exact immutable Curator origin row that must still exist when a
    /// conditional item update commits. Orphan pruning may remove the row
    /// between origin publication and this CAS; requiring it here turns that
    /// interleaving into a retry instead of a cover with no repair authority.
    pub required_origin: Option<(String, String)>,
}

/// The outcome of one artwork download.
///
/// The distinction that matters is *offered and failed* versus *never
/// offered*: only the first is worth coming back for. `poster_path` cannot
/// carry it — both are `None` there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtworkAttempt {
    /// The provider offered an image and it is now in the artwork cache.
    Stored,
    /// The provider offered an image and it did not land. The string is why,
    /// kept for the operator: "the poster is missing" is a symptom, "429 from
    /// TMDB" is the cause.
    Failed(String),
}

impl MetadataPatch {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.year.is_none()
            && self.overview.is_none()
            && self.tmdb_id.is_none()
            && self.imdb_id.is_none()
            && self.air_date.is_none()
            && self.runtime_ms.is_none()
            && self.poster_path.is_none()
            && self.backdrop_path.is_none()
            && self.recorded_at.is_none()
            && self.tags.is_none()
            && self.genres.is_none()
            && !self.enriched
            && self.artwork.is_none()
    }
}

/// A hand edit of one item's metadata (home libraries only — see
/// docs/features/HOMEVIDEO-PLAN.md §2). Unlike [`MetadataPatch`], which agents use to
/// add or replace, an edit must be able to *clear* a field: the outer
/// `Option` is "present in the request", the inner one is the new value.
#[derive(Debug, Clone, Default)]
pub struct ItemEdit {
    /// Never empty when present — an empty title is rejected by the caller.
    pub title: Option<String>,
    pub overview: Option<Option<String>>,
    pub recorded_at: Option<Option<String>>,
    pub year: Option<Option<i32>>,
    pub tags: Option<Vec<String>>,
}

impl ItemEdit {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.overview.is_none()
            && self.recorded_at.is_none()
            && self.year.is_none()
            && self.tags.is_none()
    }
}

/// Compute the sort title: lowercase, leading articles stripped.
pub fn sort_title_for(title: &str) -> String {
    let lower = title.to_lowercase();
    for article in ["the ", "a ", "an "] {
        if let Some(rest) = lower.strip_prefix(article) {
            if !rest.is_empty() {
                return rest.to_owned();
            }
        }
    }
    lower
}

// ---------------------------------------------------------------------------
// Media files & streams
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AudioStream {
    /// Index among audio streams (ffmpeg `a:{n}` ordering), not global index.
    pub index: i64,
    pub codec: String,
    pub channels: Option<i64>,
    /// Source sample rate reported by ffprobe. Older catalog rows omit it;
    /// absence is not proof that a route can reproduce the stream unchanged.
    #[serde(default)]
    pub sample_rate: Option<i64>,
    /// Bounded, opaque ffprobe source spelling, not a supported speaker map.
    /// Never inferred from channel count; `5.1` and `5.1(side)` are distinct.
    #[serde(
        default,
        deserialize_with = "deserialize_source_spelling",
        skip_serializing_if = "Option::is_none"
    )]
    pub channel_layout: Option<String>,
    /// Bounded, opaque ffprobe `profile` spelling for this audio stream, such
    /// as `Dolby TrueHD + Dolby Atmos` or `DTS-HD MA + DTS:X`. It is a stream
    /// fact from the decoder's parse of the bitstream, never from the title.
    /// Older catalog rows and ffprobe builds that do not report it omit it;
    /// absence is unknown, not proof that the stream carries no objects.
    #[serde(
        default,
        deserialize_with = "deserialize_source_spelling",
        skip_serializing_if = "Option::is_none"
    )]
    pub profile: Option<String>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    /// The container's stream identifier as ffprobe reports it (`id`, such
    /// as a Blu-ray PID `0x1100`). Two audio streams share one only when the
    /// demuxer split one elementary stream in two, as it does with an HDMV
    /// TrueHD stream and the AC-3 interleaved with it: then they carry the
    /// same program with the same timing. Absent on containers without ids
    /// and on rows probed before the fact was kept.
    #[serde(
        default,
        deserialize_with = "deserialize_source_spelling",
        skip_serializing_if = "Option::is_none"
    )]
    pub stream_id: Option<String>,
    /// The ISO-BMFF sample-entry label this track is stored under, exactly as
    /// the container carries it (`ac-3`, `ec-3`, `mp4a`). It is the
    /// container's claim about the track, and `codec` is what the probe found
    /// in the samples; a player that reads the file as it sits configures its
    /// decoder or its passthrough from this label, so the two disagreeing is a
    /// delivery fact ([`AudioStream::sample_entry_contradiction`]). Absent for
    /// every other container and on rows probed before the fact was kept;
    /// absence is unknown, never agreement.
    #[serde(
        default,
        deserialize_with = "deserialize_audio_sample_entry",
        skip_serializing_if = "Option::is_none"
    )]
    pub sample_entry: Option<String>,
    /// The container's `comment` disposition: a commentary track, a different
    /// program from the film's soundtrack whatever its language.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub commentary: bool,
    /// The container's `visual_impaired` or `descriptions` disposition: an
    /// audio-description mix, a different program from the soundtrack.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub descriptions: bool,
}

/// A sample entry that names a different codec from the one its samples
/// carry: what the container says, and what the probe found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioSampleEntryContradiction {
    /// The codec the sample entry names, as a viewer would read it.
    pub labelled: &'static str,
    /// The codec the samples carry.
    pub carried: &'static str,
}

impl AudioStream {
    /// Whether this track's sample entry contradicts its essence.
    ///
    /// One pair is known, and only that pair answers: an `ac-3` entry over
    /// E-AC-3 samples. It is how a Blu-ray Dolby Digital Plus 7.1 track
    /// reaches MP4 from a muxer that labelled it by its AC-3 core. Each
    /// sample then holds the 5.1 core frame followed by an E-AC-3 dependent
    /// substream frame, and a player that trusts the entry opens AC-3 and
    /// meets frames no AC-3 decoder or receiver accepts. A missing label is
    /// unknown and contradicts nothing; no other pair is inferred.
    pub fn sample_entry_contradiction(&self) -> Option<AudioSampleEntryContradiction> {
        (self.sample_entry.as_deref() == Some("ac-3") && self.codec.eq_ignore_ascii_case("eac3"))
            .then_some(AudioSampleEntryContradiction {
                labelled: "AC-3",
                carried: "E-AC-3",
            })
    }
}

impl MediaFile {
    /// The first audio track whose sample entry contradicts its essence
    /// ([`AudioStream::sample_entry_contradiction`]). A direct play hands
    /// over every track, so one such track anywhere in the file is enough to
    /// refuse it, whichever track is selected.
    pub fn audio_sample_entry_contradiction(&self) -> Option<AudioSampleEntryContradiction> {
        self.audio_streams
            .iter()
            .find_map(AudioStream::sample_entry_contradiction)
    }
}

/// Object audio carried by a source stream, as its probed profile states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectAudio {
    /// The stream carries no object audio.
    None,
    /// Dolby Atmos in a TrueHD stream.
    TruehdAtmos,
    /// Dolby Atmos as E-AC-3 Joint Object Coding.
    Eac3Joc,
    /// DTS:X (including IMAX Enhanced) in a DTS-HD MA stream.
    DtsX,
}

impl AudioStream {
    /// Object audio as the probe reported it. `None` means unknown: the
    /// catalog row predates the fact, or the codec has a profile this
    /// classification does not know. Track titles are never consulted.
    pub fn object_audio(&self) -> Option<ObjectAudio> {
        let profile = self.profile.as_deref().map(str::to_ascii_lowercase);
        match self.codec.as_str() {
            "truehd" => Some(match profile?.contains("atmos") {
                true => ObjectAudio::TruehdAtmos,
                false => ObjectAudio::None,
            }),
            "eac3" => Some(match profile?.contains("atmos") {
                true => ObjectAudio::Eac3Joc,
                false => ObjectAudio::None,
            }),
            "dts" => Some(match profile?.contains("dts:x") {
                true => ObjectAudio::DtsX,
                false => ObjectAudio::None,
            }),
            "" => None,
            // No other codec in a Cinema source carries object audio.
            _ => Some(ObjectAudio::None),
        }
    }
}

/// Retain a source fact without interpreting positions or inventing support.
pub(crate) fn normalize_source_spelling(value: &str) -> Option<String> {
    if value.chars().any(char::is_control) {
        return None;
    }
    let value = value.trim();
    if value.is_empty()
        || value.len() > 256
        || value.eq_ignore_ascii_case("unknown")
        || value.eq_ignore_ascii_case("n/a")
    {
        None
    } else {
        Some(value.to_owned())
    }
}

/// Keep an audio sample-entry label only when it is one an ISO-BMFF box type
/// can be: exactly four printable ASCII bytes, in the container's own case
/// (`fLaC` and `Opus` are not `flac` and `opus`). ffprobe spells a tag with a
/// non-printable byte as `[0]`-style escapes, which is longer than four bytes,
/// and its all-zero sentinel means it has no tag; neither is a label.
pub(crate) fn normalize_audio_sample_entry(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    (bytes.len() == 4
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b' '))
        && bytes.iter().any(u8::is_ascii_alphabetic))
    .then(|| value.to_owned())
}

fn deserialize_audio_sample_entry<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_str().and_then(normalize_audio_sample_entry))
}

fn deserialize_source_spelling<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_str().and_then(normalize_source_spelling))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SubtitleStream {
    pub index: i64,
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    pub forced: bool,
    /// The container's `hearing_impaired` disposition — SDH / closed
    /// captions, the track that also transcribes the door slam.
    ///
    /// `#[serde(default)]` because probe JSON stored before this field
    /// existed has no key for it, and a library is not re-probed just
    /// because plurx learned to read one more flag: an old row deserializes
    /// as `false` and falls back to the title sniff it always used.
    #[serde(default)]
    pub hearing_impaired: bool,
}

/// The Dolby Vision configuration record's own facts, as columns.
///
/// The label in `hdr_format` was the only place these lived, and reading a
/// profile number back out of a display string is exactly as fragile as it
/// sounds: a record with no `dv_profile`, or a detection that only matched the
/// codec tag, produced the bare string "Dolby Vision", which no client can
/// claim and no server can reason about. Two facts the label never carried at
/// all — whether an enhancement layer is present, and whether an RPU is —
/// decide whether a Profile 7 disc can be converted to single-layer Profile
/// 8.1 (PLAYBACK-CAPS-V2-PLAN §4.3).
///
/// Every field is optional and `None` means "the record did not say", never a
/// default. A file scanned before these columns existed, or one whose ffprobe
/// emitted no DOVI record, has to be distinguishable from one that genuinely
/// reported zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DolbyVisionFacts {
    /// 4, 5, 7, 8, 9 or 10. The number a client's `dv_profiles` list is
    /// matched against.
    pub profile: Option<i64>,
    /// The DV level, which bounds resolution and frame rate.
    pub level: Option<i64>,
    /// What a non-DV client sees of the base layer: 1 and 6 are HDR10, 4 is
    /// HLG, 2 is SDR, 0 is none.
    pub bl_compat_id: Option<i64>,
    /// Is there an enhancement layer? True for the dual-layer profiles (4 and
    /// 7), which no consumer decoder takes.
    pub el_present: Option<bool>,
    /// Is there an RPU? Without one there is no Dolby Vision to preserve,
    /// whatever the container says.
    pub rpu_present: Option<bool>,
    /// Does a plain copy of the picture stream carry no Dolby Vision
    /// signalling, although the title has RPUs?
    ///
    /// True for two kinds of source, each named by a graft in its probe
    /// document that both stores project at load. One was promoted from a
    /// verified packet sample: the RPUs are in the pictures, with no
    /// configuration record beside them (`plurx_dv_packet_sample_v1`). The
    /// other keeps its enhancement layer and RPUs in a second video track
    /// (`plurx_dv_layers_v1`). Routing must not count on a copy of either to
    /// be Dolby Vision: a DV decoder would read the base layer, and a non-DV
    /// decoder has no configuration to reject. Not a column: the graft is the
    /// verified observation, and it travels with the probe document.
    #[serde(default)]
    pub in_band_only: bool,
}

impl DolbyVisionFacts {
    /// Nothing known. Distinct from a record that reported every field as
    /// zero, which is why every field is an `Option`.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The stored token for "probed, and the probe reported no field order".
///
/// [`crate::scan::probe::parse_probe_json`] is its single owner: every parsed
/// probe carries either FFprobe's token or this one, so a `NULL` field order
/// in the catalogue means only that the row has never been probed.
pub const FIELD_ORDER_UNKNOWN: &str = "unknown";

/// The ordering FFprobe reports for an interlaced video stream.
///
/// The spelling remains separate from [`MediaFile::field_order`]: storage
/// retains the reporter token verbatim, while consumers make decisions only
/// through [`ScanType::from_field_order`] so an unfamiliar future token is
/// never mistaken for proof of interlace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldOrder {
    Tff,
    Bff,
    TffCoded,
    BffCoded,
}

/// The typed scan decision shared by catalogue and live-input consumers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanType {
    Progressive,
    Interlaced(FieldOrder),
    #[default]
    Unknown,
}

impl ScanType {
    /// Interpret the finite FFprobe vocabulary conservatively.
    ///
    /// Missing, `unknown`, and unfamiliar values stay unknown. In particular,
    /// this is not a `field_order != progressive` predicate: future reporter
    /// output must not silently opt media into a destructive filter.
    pub fn from_field_order(field_order: Option<&str>) -> Self {
        match field_order {
            Some("progressive") => Self::Progressive,
            Some("tt") => Self::Interlaced(FieldOrder::Tff),
            Some("bb") => Self::Interlaced(FieldOrder::Bff),
            Some("tb") => Self::Interlaced(FieldOrder::TffCoded),
            Some("bt") => Self::Interlaced(FieldOrder::BffCoded),
            Some("unknown") | None | Some(_) => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MediaFile {
    pub id: i64,
    pub item_id: i64,
    pub path: PathBuf,
    pub size: i64,
    pub mtime: i64,
    pub duration_ms: Option<i64>,
    /// Container short name derived from the file extension ("mkv", "mp4").
    pub container: Option<String>,
    pub video_codec: Option<String>,
    /// Four-character sample-entry label reported by the first playable video
    /// stream (`hvc1`, `hev1`, `dvh1`, `dvhe`, `avc1`, …). This is packaging
    /// identity, not a second spelling of the codec family.
    pub video_codec_tag: Option<String>,
    /// FFprobe's field-order token for the selected playable video stream,
    /// [`FIELD_ORDER_UNKNOWN`] for a probed row that reported none, `None`
    /// only for a row never probed. Decisions must use
    /// [`ScanType::from_field_order`], not string inequality.
    pub field_order: Option<String>,
    pub video_profile: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub bit_depth: Option<i64>,
    /// "hdr10" | "hlg" | "dolby_vision" | None (SDR/unknown). Coarse type the
    /// decision engine keys on.
    pub hdr: Option<String>,
    /// Human HDR label with detail for display: "Dolby Vision · Profile 7
    /// (HDR10-compatible)", "HDR10+", "HLG". None when `hdr` is None.
    ///
    /// Since M2 this is DERIVED from [`MediaFile::dolby_vision`] at scan time
    /// rather than being the only place those facts live. It stays the display
    /// string, byte for byte what it was; nothing reads a profile number back
    /// out of it any more except as a fallback for rows the backfill has not
    /// reached.
    pub hdr_format: Option<String>,
    /// Source luminance in cd/m², retained independently of frame side data
    /// that the tone-map filter chain may discard while linearising.
    pub max_cll: Option<i64>,
    pub max_fall: Option<i64>,
    pub mastering_max_luminance: Option<i64>,
    /// `stream`, `frame`, or `none`; `none` is an observed absence, not a
    /// source-authored luminance value.
    pub luminance_source: Option<String>,
    /// Whether a Dolby Vision title's HDR10 base layer carries HDR10+
    /// (ST 2094-40) of its own, as its first frame showed for the file's
    /// current identity (`store::hdr10plus_authored`). `None` until observed,
    /// and for every title that is not Dolby Vision with an HDR10 base: a
    /// plain HDR10+ title says so in [`MediaFile::hdr_format`]. Read through
    /// [`crate::playback::is_hdr10plus`], never alone. Omitted when `None`,
    /// so an unobserved file serializes exactly as before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr10plus_authored: Option<bool>,
    /// The Dolby Vision configuration record's own facts, as columns. Empty
    /// for a non-DV file, and empty for a DV file whose row predates the
    /// backfill — `hdr_format` is the fallback for those.
    pub dolby_vision: DolbyVisionFacts,
    pub bitrate: Option<i64>,
    pub audio_streams: Vec<AudioStream>,
    pub subtitle_streams: Vec<SubtitleStream>,
    /// Durable acquired captions, appended after the embedded stream ordinals.
    /// Caption bodies are not part of public media metadata.
    #[serde(skip)]
    pub downloaded_subtitles: Vec<DownloadedSubtitle>,
    pub scanned_at: i64,
    /// Manual A/V sync correction, milliseconds; positive delays audio.
    /// Applied server-side at stream time (forces remux for direct-play
    /// sources). Persisted per file — a bad mux stays fixed. 0 = none.
    pub audio_offset_ms: i64,
    /// Did ffprobe ever succeed on this file? `false` means the record is a
    /// placeholder — no codec, no duration, no tracks — and playback decisions
    /// for it are guesses. It is also the retry signal: a file that failed on
    /// permissions keeps its size and mtime when the permissions are fixed, so
    /// nothing else would ever mark it as worth looking at again.
    pub probed: bool,
    /// Measured same-program siblings among `audio_streams`, from the probe
    /// document's equivalence graft, checked against these very streams
    /// when the row was read. Empty proves nothing. Not public metadata.
    #[serde(skip)]
    pub audio_equivalence: Vec<crate::scan::audio_equivalence::AudioEquivalence>,
}

/// A provider subtitle belongs to one exact catalog source revision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadedSubtitle {
    pub source_size: i64,
    pub source_mtime: i64,
    pub provider_file_id: i64,
    /// Local generation has no provider identity; zero is reserved for this provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcription: Option<SubtitleTranscription>,
    /// Existing-caption translation retains its own input/model provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_translation: Option<SubtitleTextTranslation>,
    pub language: String,
    pub title: String,
    pub hearing_impaired: bool,
    pub forced: bool,
    pub vtt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubtitleTextTranslation {
    pub artifact_key: String,
    pub subtitle_index: i64,
    pub input_sha256: String,
    pub source_language: String,
    pub target_language: String,
    pub model_id: String,
    pub model_sha256: String,
    pub adapter_contract: String,
    pub engine_sha256: String,
    pub generated_at_ms: i64,
}

impl DownloadedSubtitle {
    pub fn is_ai(&self) -> bool {
        self.transcription.is_some() || self.text_translation.is_some()
    }

    /// Stable within a source revision; unlike its current display ordinal,
    /// this identity survives other downloaded tracks being added or removed.
    pub fn stable_id(&self) -> String {
        if let Some(origin) = &self.text_translation {
            return origin.artifact_key.clone();
        }
        if let Some(origin) = &self.transcription {
            return origin.artifact_key.clone();
        }
        format!("provider:{}", self.provider_file_id)
    }
}

/// Offline machine-generated caption provenance, distinct from provider downloads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleTranscription {
    /// Audio ordinal, selected from matching spoken-language tracks.
    #[serde(default)]
    pub audio_index: i64,
    pub artifact_key: String,
    pub model_sha256: String,
    pub pipeline_digest: String,
    pub adapter: String,
    pub generated_at_ms: i64,
    /// Completed progressive assets can serve their segments as a stored
    /// track when the rendered WebVTT exceeds the replicated row's cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progressive_asset_id: Option<String>,
    /// Exact qualified engine used for this managed caption. Historical and
    /// Advanced captions retain their original JSON without this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<SubtitleExecution>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SubtitleExecution {
    pub engine_sha256: String,
    pub platform: String,
}

impl MediaFile {
    /// Requested heap capacity retained by this catalog row, excluding the
    /// inline `MediaFile` value. This is an allocation-accounting input, not
    /// a process-RSS estimate.
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self.path.capacity();
        for value in [
            self.container.as_ref(),
            self.video_codec.as_ref(),
            self.video_codec_tag.as_ref(),
            self.field_order.as_ref(),
            self.video_profile.as_ref(),
            self.hdr.as_ref(),
            self.hdr_format.as_ref(),
            self.luminance_source.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            bytes = bytes.checked_add(value.capacity())?;
        }
        bytes = bytes
            .checked_add(allocated_vec_bytes::<AudioStream>(
                self.audio_streams.capacity(),
            )?)?
            .checked_add(allocated_vec_bytes::<SubtitleStream>(
                self.subtitle_streams.capacity(),
            )?)?
            .checked_add(allocated_vec_bytes::<DownloadedSubtitle>(
                self.downloaded_subtitles.capacity(),
            )?)?;
        for stream in &self.audio_streams {
            bytes = bytes
                .checked_add(stream.codec.capacity())?
                .checked_add(option_string_capacity(stream.channel_layout.as_ref()))?
                .checked_add(option_string_capacity(stream.language.as_ref()))?
                .checked_add(option_string_capacity(stream.title.as_ref()))?
                .checked_add(option_string_capacity(stream.profile.as_ref()))?
                .checked_add(option_string_capacity(stream.stream_id.as_ref()))?;
        }
        for stream in &self.subtitle_streams {
            bytes = bytes
                .checked_add(stream.codec.capacity())?
                .checked_add(option_string_capacity(stream.language.as_ref()))?
                .checked_add(option_string_capacity(stream.title.as_ref()))?;
        }
        for subtitle in &self.downloaded_subtitles {
            bytes = bytes
                .checked_add(subtitle.language.capacity())?
                .checked_add(subtitle.title.capacity())?
                .checked_add(subtitle.vtt.capacity())?;
            if let Some(transcription) = &subtitle.transcription {
                bytes = bytes
                    .checked_add(transcription.artifact_key.capacity())?
                    .checked_add(transcription.model_sha256.capacity())?
                    .checked_add(transcription.pipeline_digest.capacity())?
                    .checked_add(transcription.adapter.capacity())?;
                if let Some(execution) = &transcription.execution {
                    bytes = bytes
                        .checked_add(execution.engine_sha256.capacity())?
                        .checked_add(execution.platform.capacity())?;
                }
            }
        }
        Some(bytes)
    }

    /// Called once by storage decoders. Embedded ordinals remain unchanged.
    /// Fills [`Self::audio_equivalence`] from the projected graft, against
    /// the streams already read. A malformed or stale graft proves nothing.
    pub(crate) fn with_audio_equivalence(mut self, graft: Option<&str>) -> Self {
        self.audio_equivalence =
            crate::scan::audio_equivalence::deliverable_from_graft(graft, &self.audio_streams);
        self
    }

    pub(crate) fn with_downloaded_subtitles(
        mut self,
        raw: &str,
    ) -> Result<Self, serde_json::Error> {
        let tracks: Vec<DownloadedSubtitle> = serde_json::from_str(raw)?;
        self.downloaded_subtitles = tracks
            .into_iter()
            .filter(|track| track.source_size == self.size && track.source_mtime == self.mtime)
            .collect();
        for track in &self.downloaded_subtitles {
            self.subtitle_streams.push(SubtitleStream {
                index: self.subtitle_streams.len() as i64,
                codec: "webvtt".into(),
                language: Some(track.language.clone()),
                title: Some(track.title.clone()),
                default: false,
                forced: track.forced,
                hearing_impaired: track.hearing_impaired,
            });
        }
        Ok(self)
    }

    pub fn downloaded_subtitle(&self, index: i64) -> Option<&DownloadedSubtitle> {
        let index = usize::try_from(index).ok()?;
        let embedded = self
            .subtitle_streams
            .len()
            .checked_sub(self.downloaded_subtitles.len())?;
        self.downloaded_subtitles.get(index.checked_sub(embedded)?)
    }
}

fn option_string_capacity(value: Option<&String>) -> usize {
    value.map_or(0, String::capacity)
}

fn allocated_vec_bytes<T>(capacity: usize) -> Option<usize> {
    capacity.checked_mul(std::mem::size_of::<T>())
}

/// Everything the prober learned about one file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProbeResult {
    pub duration_ms: Option<i64>,
    pub container: Option<String>,
    pub video_codec: Option<String>,
    pub video_codec_tag: Option<String>,
    /// FFprobe's token for the selected playable video stream, or
    /// [`FIELD_ORDER_UNKNOWN`] when the probe was parsed and reported none
    /// (including audio-only files). `None` only on a result that was never
    /// parsed from a probe document.
    pub field_order: Option<String>,
    pub video_profile: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub bit_depth: Option<i64>,
    pub hdr: Option<String>,
    pub hdr_format: Option<String>,
    pub max_cll: Option<i64>,
    pub max_fall: Option<i64>,
    pub mastering_max_luminance: Option<i64>,
    pub luminance_source: Option<String>,
    /// The Dolby Vision configuration record, parsed. `hdr_format` is built
    /// from this rather than the other way round.
    pub dolby_vision: DolbyVisionFacts,
    pub bitrate: Option<i64>,
    pub audio_streams: Vec<AudioStream>,
    pub subtitle_streams: Vec<SubtitleStream>,
    /// Raw ffprobe JSON, kept verbatim for future decision-engine needs.
    pub raw_json: Option<String>,
    /// Container capture time (`format.tags.creation_time`), normalized to a
    /// local-naive ISO-8601 string. Phones and camcorders set it, which makes
    /// it the best home-video date short of an NFO — see
    /// docs/features/HOMEVIDEO-PLAN.md §4.4.
    pub creation_time: Option<String>,
}

impl ProbeResult {
    /// The field-order value a catalogue write stores for this result.
    ///
    /// A parsed probe already carries a token ([`FIELD_ORDER_UNKNOWN`] when
    /// FFprobe reported none), but a result can reach a write boundary from a
    /// binary that predates that rule — an older probe worker's published
    /// facts during a rolling deploy. A result with a probe document is a
    /// probed row, so it is stored as `unknown` rather than stranded as
    /// `NULL`; only a result with no document (never probed, or a failed
    /// probe) stores `NULL`.
    pub fn stored_field_order(&self) -> Option<&str> {
        self.field_order
            .as_deref()
            .or_else(|| self.raw_json.is_some().then_some(FIELD_ORDER_UNKNOWN))
    }
}

// ---------------------------------------------------------------------------
// Users & auth
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct User {
    pub id: i64,
    pub username: String,
    #[serde(skip_serializing)]
    pub password_hash: String,
    pub is_admin: bool,
    pub created_at: i64,
}

/// A machine credential: scopes, no user, no admin flag.
///
/// Deliberately not a `User`. A login token IS a user and carries that
/// user's privileges wholesale — which is how "let Curator trigger scans"
/// would otherwise become "let Curator read every secret plurx holds". A key
/// can do exactly what its scopes say and cannot widen itself.
#[derive(Debug, Clone, Serialize)]
pub struct ApiKey {
    pub id: i64,
    pub name: String,
    /// SHA-256 of the secret. Never serialized: the plaintext is shown once,
    /// at creation, and the hash is not something an API should hand back.
    #[serde(skip_serializing)]
    pub key_hash: String,
    pub scopes: Vec<String>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub disabled: bool,
}

impl ApiKey {
    /// Whether this key may do `scope`. A disabled key may do nothing —
    /// checked here rather than at each call site, because a revocation that
    /// depends on every caller remembering to check is not a revocation.
    pub fn allows(&self, scope: &str) -> bool {
        !self.disabled && self.scopes.iter().any(|s| s == scope)
    }
}

/// Scopes a key can hold. Small and closed on purpose: every scope is a
/// promise about what a stolen key can do, so they are added one considered
/// grant at a time rather than invented at call sites.
pub mod scopes {
    /// Ask for a scan of a path. The whole point of the Curator integration.
    pub const SCAN_TRIGGER: &str = "scan:trigger";
    /// Read the progress/result of a scan this key asked for.
    pub const STATUS_READ: &str = "status:read";
    /// Read the signed-in playback devices and what each decodes
    /// (`GET /api/v1/playback/devices`), so Curator can rank releases by what
    /// the household's screens actually show. Read-only, and no secrets: a
    /// device label, a client family and a capability summary.
    pub const PLAYBACK_READ: &str = "playback:read";

    /// Every scope that exists, for validation at creation time — a key
    /// created with a typo'd scope would otherwise look fine and silently
    /// authorize nothing.
    pub const ALL: &[&str] = &[SCAN_TRIGGER, STATUS_READ, PLAYBACK_READ];
}

// ---------------------------------------------------------------------------
// Watch state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct WatchState {
    pub position_ms: i64,
    pub duration_ms: Option<i64>,
    pub watched: bool,
    pub updated_at: i64,
}

// ---------------------------------------------------------------------------
// Reading state
// ---------------------------------------------------------------------------

/// One durable, renderer-neutral place in a text publication.
///
/// Unlike watch progress this state is bound to an exact file revision. EPUB
/// spine locations survive typography and viewport changes; milliseconds do
/// not describe a place in reflowable text at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReadingState {
    pub file_id: i64,
    pub file_size: i64,
    pub file_mtime: i64,
    pub locator_json: String,
    pub progression_millis: i64,
    pub completed: bool,
    pub updated_at: i64,
}

/// A reading-state write before the store resolves its ordering clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadingStateWrite {
    pub file_id: i64,
    pub file_size: i64,
    pub file_mtime: i64,
    pub locator_json: String,
    pub progression_millis: i64,
    pub completed: bool,
    /// Unix seconds observed by an offline client. `None` means an online
    /// write whose server clock is authoritative now.
    pub recorded_at: Option<i64>,
}

/// How much of a container has been seen: how many playable leaves sit under
/// an item, and how many of those are watched.
///
/// A show has no watch state of its own — "I've seen this series" is a claim
/// about its episodes. A rollup is the only honest way to label a container,
/// and it is what lets a button read *Mark unwatched* on a series you have
/// finished instead of forever offering to mark it watched again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct WatchRollup {
    /// Playable descendants — movies, episodes, audiobooks, home videos.
    /// Text books, photos, and containers don't count; they have no timed
    /// playback progress.
    pub leaves: i64,
    pub watched: i64,
}

impl WatchRollup {
    /// Every leaf seen, and there is at least one. An empty container is not
    /// "fully watched"; it is nothing at all.
    pub fn complete(self) -> bool {
        self.leaves > 0 && self.watched == self.leaves
    }
}

/// A cached transcode, as the server needs to know it.
///
/// One row of `transcode_cache_locations` joined to the recipe it belongs to —
/// which is the only shape a caller ever wants. Identity and location are
/// separate *tables* because a cluster needs them to be (PERF-PLAN §6.1); they
/// are not separate *questions* at the point of use, where the question is
/// always "is there a usable copy of this, and where".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CachedTranscode {
    pub recipe_hash: String,
    pub file_id: i64,
    /// Which byte store owns this copy. Deletion is scoped to this value so a
    /// stale local claim cannot remove a future shared-storage location for
    /// the same recipe and node.
    pub storage_class: String,
    /// Under the configured cache root — never absolute, because an absolute
    /// path is a fact about one machine's mounts and this row is meant to
    /// travel between machines that do not share them.
    pub relative_dir: String,
    pub bytes: i64,
    /// A partial entry is a producer that died. Nothing may serve one.
    pub complete: bool,
    /// Fenced digest of the generation manifest. `None` is the explicit
    /// legacy path for cache entries produced before manifests existed.
    pub manifest_digest: Option<String>,
    /// Durable next object for the bounded background integrity scrub. Bound
    /// to this location generation and reset whenever publication replaces it.
    pub scrub_object_index: i64,
    pub last_used_at: i64,
}

/// One node's current proof that it can use a cache storage identity.
///
/// Paths deliberately do not cross this boundary. A shared path is node-local
/// configuration; replicated state records only the stable storage identity
/// and the result of a recent two-way mount proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CacheStorageMember {
    pub storage_id: String,
    pub node_id: String,
    /// `local` or `shared`.
    pub storage_class: String,
    pub verified_at_ms: i64,
    /// `verified`, `suspect`, or `unverified`.
    pub verification_state: String,
}

/// One immutable, storage-keyed cache generation.
///
/// `generation_id` is part of every reader pin and deletion decision. A stale
/// observation can therefore never pin or retire a replacement generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SharedCacheGeneration {
    pub recipe_hash: String,
    pub file_id: i64,
    pub storage_id: String,
    pub generation_id: String,
    pub relative_dir: String,
    pub bytes: i64,
    pub manifest_digest: Option<String>,
    pub last_used_at: i64,
    /// True after a fenced GC winner retired the readable pointer but before
    /// the derived filesystem paths and tombstone were durably finalized.
    pub cleanup_pending: bool,
}

/// Durable consumers that can keep one shared-cache generation alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheConsumerKind {
    MediaSession,
    OfflinePackage,
    OfflineDownload,
}

impl CacheConsumerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MediaSession => "media_session",
            Self::OfflinePackage => "offline_package",
            Self::OfflineDownload => "offline_download",
        }
    }
}

/// One exact distributed reader pin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CacheConsumerPin {
    pub storage_id: String,
    pub recipe_hash: String,
    pub generation_id: String,
    pub consumer_kind: CacheConsumerKind,
    pub consumer_id: String,
    pub consumer_epoch: i64,
    pub expires_at_ms: i64,
}

/// Bounded ownership facts for filesystem cleanup. `complete` is false when
/// the backend found more rows than the safety ceiling; callers must then
/// fail closed rather than treating an omitted owner as an orphan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheOwnershipInventory {
    pub rows: Vec<CachedTranscode>,
    pub complete: bool,
}

/// One immutable candidate inserted by the cluster-wide speculative scheduler.
///
/// The source snapshot is part of the row rather than looked up when a worker
/// finishes. A rescan may keep the same file id while replacing the bytes; the
/// completion CAS checks size and mtime so work from the old incarnation can
/// never become a cache hit for the new one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewPretranscodeJob {
    pub id: String,
    pub dedupe_key: String,
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    pub target_height: i64,
    pub policy_generation: String,
    pub requirements_json: String,
    /// `in_progress` | `next_up` | `recent`.
    pub reason: String,
    /// Larger values win. Stable creation/id ordering breaks ties.
    pub priority: i64,
    pub not_before_ms: i64,
    pub created_at_ms: i64,
}

/// Media-facing projection of a durable whole-title preparation job.
/// Ownership fields are observations; only the common queue's complete
/// JobToken can authorize renewal, settlement or publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PretranscodeJob {
    pub id: String,
    pub dedupe_key: String,
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    pub target_height: i64,
    pub policy_generation: String,
    pub requirements_json: String,
    pub reason: String,
    pub priority: i64,
    pub state: String,
    pub owner_node_id: String,
    pub fence: i64,
    pub lease_expires_ms: i64,
    pub attempts: i64,
    pub not_before_ms: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Durable owner route for one capability-authenticated HLS session.
///
/// The public `session_id` is random and never reused. `incarnation_id` is the
/// coordination identity minted before placement; playback ids group a
/// viewer's successive sessions but are never used as fences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct MediaSessionRoute {
    pub incarnation_id: String,
    pub session_id: String,
    pub principal: crate::playback_principal::PlaybackPrincipal,
    pub playback_id: String,
    /// The server-owned budget identity this session belongs to.
    ///
    /// Empty for a session that predates the column, which had no epoch and
    /// therefore no budget. Never a fence and never client-supplied: the
    /// point of it is that a new request id, a new client session id or a
    /// different node cannot present themselves as a fresh playback and be
    /// granted a second automatic recovery.
    #[serde(default)]
    pub recovery_epoch: String,
    pub request_fingerprint: String,
    pub owner_node_id: String,
    pub owner_epoch: i64,
    pub lease_expires_at_ms: i64,
    pub state: String,
    /// First durable terminal decision for this incarnation. `None` while
    /// live; immutable once `state` becomes `ended`.
    #[serde(default)]
    pub terminal_reason: Option<String>,
    /// Durable publication state. Zero is publishable. A finite positive value
    /// is an absolute unix-millisecond not-before boundary. [`i64::MAX`] is a
    /// committed replacement which has not yet been observed and armed with a
    /// fresh full response-lifetime boundary. All nonzero states fail closed.
    #[serde(default)]
    pub publication_ready_at_ms: i64,
    pub recipe_json: String,
    pub response_json: String,
    pub produced_playable_through_ms: i64,
    pub fetched_through_ms: i64,
    pub media_origin_ms: i64,
    pub media_sequence: i64,
    pub discontinuity_sequence: i64,
    pub updated_at_ms: i64,
    /// When this session stops being kept alive on purpose, or `None` when it
    /// is not draining — which is every ordinary session.
    ///
    /// On the route rather than only on the owner inventory because the
    /// control plane has to know: a terminal exchange that arrives on a
    /// draining predecessor ends the drain there and then, instead of asking
    /// for a durable receipt on a session whose one receipt slot the commit
    /// already used.
    #[serde(default)]
    pub drain_deadline_ms: Option<i64>,
}

/// Stable keyset position for scanning expired active media sessions.
///
/// Takeover eligibility is deliberately decided above the Store boundary, so
/// a caller must be able to advance past an expired route it cannot reproduce
/// without allowing that route to monopolize every bounded inventory page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSessionTakeoverCursor {
    pub lease_expires_at_ms: i64,
    pub incarnation_id: String,
}

impl From<&MediaSessionRoute> for MediaSessionTakeoverCursor {
    fn from(route: &MediaSessionRoute) -> Self {
        Self {
            lease_expires_at_ms: route.lease_expires_at_ms,
            incarnation_id: route.incarnation_id.clone(),
        }
    }
}

/// The takeover inventory as the authority answered it.
///
/// Both takeover switches (`cluster.media_pool_enabled` and
/// `cluster.session_takeover_enabled`) are read by the same statement that
/// lists the expired routes. A node's own view of the switches can lag a
/// disable saved on another node until its replica applies the save; this
/// answer cannot, so a node still holding an "on" is refused here, before it
/// spends an offer round trip or an ffmpeg spawn on any route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeoverInventory {
    /// At least one switch is off or absent at the authority.
    Disabled,
    /// Both switches are on: the bounded, oldest-first page.
    Expired(Vec<MediaSessionRoute>),
}

impl TakeoverInventory {
    /// The page, or `None` when the authority refused because a switch is off.
    pub fn into_expired(self) -> Option<Vec<MediaSessionRoute>> {
        match self {
            Self::Disabled => None,
            Self::Expired(routes) => Some(routes),
        }
    }
}

/// Bounded, immutable acknowledgement for one accepted terminal control.
///
/// The response body is retained independently of the process-local player so
/// an exact `demand=end` retry can recover after ordinary owner cleanup or
/// route settlement. `expires_at_ms` bounds that idempotency window; it is not
/// a playback or ownership lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSessionTerminalAck {
    pub incarnation_id: String,
    pub session_id: String,
    pub owner_node_id: String,
    pub owner_epoch: i64,
    pub client_instance_id: String,
    pub sequence: i64,
    pub request_fingerprint: String,
    pub response_json: String,
    pub expires_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Result of atomically claiming a user-scoped session-creation request id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaSessionRequestClaim {
    Acquired {
        incarnation_id: String,
    },
    InFlight {
        incarnation_id: String,
        owner_node_id: Option<String>,
        claim_expires_at_ms: i64,
    },
    Resolved(Box<MediaSessionRoute>),
    Conflict,
    Overloaded,
}

/// A request claim's row as it stands, read without maintenance or a write:
/// what a retry that joined a still-starting owner polls between claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSessionRequestProgress {
    /// `starting`, `resolved` or `failed`.
    pub state: String,
    pub incarnation_id: String,
    pub claim_expires_at_ms: i64,
}

/// Inputs committed when a selected worker has created the local session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct MediaSessionActivation {
    pub incarnation_id: String,
    pub session_id: String,
    pub principal: crate::playback_principal::PlaybackPrincipal,
    pub playback_id: String,
    /// The budget identity this activation belongs to.
    ///
    /// A deliberate new play mints one; every continuation carries its
    /// predecessor's. The caller decides which, because only the caller knows
    /// whether the playback pointer named a predecessor — and that decision is
    /// the entire difference between one automatic recovery per playback and
    /// one per attempt.
    #[serde(default)]
    pub recovery_epoch: String,
    /// Activation uses a predecessor CAS when `fence_predecessor` is true:
    /// `Some` requires the playback pointer to name this exact incarnation,
    /// while `None` requires the pointer to be absent. Ordinary starts and
    /// reopen/takeover activations use this same CAS contract; the explicit
    /// unfenced compatibility path is `None` with `fence_predecessor` false.
    pub expected_predecessor_incarnation_id: Option<String>,
    /// Enables the predecessor CAS described above. When false, activation is
    /// explicitly unfenced compatibility behavior and is valid only without
    /// an expected predecessor id.
    pub fence_predecessor: bool,
    pub request_id: Option<String>,
    pub request_fingerprint: String,
    pub owner_node_id: String,
    pub recipe_json: String,
    pub response_json: String,
    /// Durable prepublication fence. Every activation begins at
    /// [`MEDIA_SESSION_PUBLICATION_BLOCKED`]. Only an owner which observes the
    /// exact commit while retaining serving authority may clear a plain start
    /// or arm a replacement with a fresh finite boundary. An arbitrarily late
    /// replicated commit therefore remains unpublishable and non-renewable.
    pub publication_ready_at_ms: i64,
    /// Exact source position represented by session-relative zero.
    pub media_origin_ms: i64,
    pub now_ms: i64,
    pub lease_expires_at_ms: i64,
    /// The desired revision this activation was decided against, compared
    /// inside the committing statement.
    ///
    /// Preparation admission and prepared commit already carry this. Ordinary
    /// activation is the third door into the same pointer and had no such
    /// compare at all, which left the whole guard bypassable by the plainest
    /// path there is: a viewer who changes their selection while a create is
    /// in flight gets a pointer advanced to a session built for the selection
    /// they left.
    ///
    /// `None` means no expectation and admits anything — the shape every
    /// caller that predates this field keeps, and the shape a create that
    /// carried no ask still has. It is not "revision zero": a playback with no
    /// recorded ask must still activate, or the first play of every title
    /// would be refused.
    pub expected_desired_revision: Option<i64>,
}

/// Inputs for staging a successor that exists without being current.
///
/// Deliberately not a flag on [`MediaSessionActivation`]. Activation
/// unconditionally reaps whatever the playback pointer names and advances the
/// pointer to itself; a preparation does neither, and the two backends already
/// disagree about what that reap may touch (the replicated one refuses
/// anything but the named predecessor, SQLite does not). A flag would inherit
/// that disagreement under exactly the concurrency it exists to survive.
///
/// The staged row is an ordinary `active` `media_sessions` row in every
/// respect but two: it holds no pointer, which is what keeps it invisible to
/// the one query that decides what is current, and it stays at
/// [`MEDIA_SESSION_PUBLICATION_BLOCKED`], which is what keeps it invisible to
/// takeover inventory. Both are properties of the row, not of a mode flag —
/// the sentinel already means *not publishable*, and a staged successor wants
/// exactly that until it commits.
/// What a viewer has asked for, and how many times they have changed it.
///
/// The durable answer to "has the viewer asked for something else since", which
/// nothing else about a playback can give. A resolved height cannot tell
/// Original from a manual pick at the source's own height; a session's recipe
/// is desired-as-built and is written once at activation; the intent
/// fingerprint is deliberately lossy so a retry recovers the first answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesiredOwnership {
    pub principal: crate::playback_principal::PlaybackPrincipal,
    pub playback_id: String,
    /// Monotone per playback, and advanced only when `digest` changes.
    ///
    /// That is what separates it from the four near misses: a capture
    /// revision, an attachment generation, a generic intent generation and a
    /// control sequence all move on cadence, on reconnection or on recovery.
    /// This moves when, and only when, the viewer asks for something else — so
    /// two asks are orderable, which a content hash alone can never be.
    pub revision: i64,
    /// The normalized selection's digest.
    pub digest: String,
    /// The text that digest was taken over.
    ///
    /// Stored so the digest is checkable. A hash whose input is not recoverable
    /// is a value nobody can verify: an operator can read what the viewer asked
    /// for, and a later binary can confirm its own canonical form still
    /// produces this digest rather than discovering a silent mismatch when
    /// every comparison suddenly starts failing.
    pub canonical_form: String,
    pub updated_at_ms: i64,
}

/// A viewer's ask, recorded by the claim that starts the session built for it
/// (D3c) instead of by a write of its own before the claim.
///
/// The claim upserts it in its own transaction under a predicate that ties the
/// upsert to *this attempt's* claim row (this incarnation, still `starting`,
/// unexpired), so a refused, joined or overloaded claim records nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesiredSelectionWrite<'a> {
    pub digest: &'a str,
    pub canonical_form: &'a str,
    /// When the viewer's request arrived, not when its claim was made: the
    /// claim follows the plan and the catalog fan-out, so two creates for one
    /// playback can reach their claims in the opposite order to their
    /// arrival. The upsert never replaces an ask stamped later than this one
    /// (D3 review S2); equal stamps replace.
    pub arrived_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct MediaSessionPreparation {
    /// Independent cancellation is checked inside resource admission, so a
    /// late durable cancellation cannot race a detached candidate into priming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_cancellation_key: Option<String>,
    /// The successor being staged. Minted like any other incarnation.
    pub incarnation_id: String,
    pub session_id: String,
    pub principal: crate::playback_principal::PlaybackPrincipal,
    pub playback_id: String,
    /// The incarnation the playback pointer must name right now, and the one
    /// commit will advance away from. Never optional: a preparation with no
    /// predecessor is a start, and a start is an activation.
    pub expected_predecessor_incarnation_id: String,
    /// Exact predecessor authority that admitted this staging attempt. A
    /// takeover keeps the incarnation stable while advancing this tuple, so
    /// pointer identity alone cannot fence an old detached worker.
    pub expected_predecessor_owner_node_id: String,
    pub expected_predecessor_owner_epoch: i64,
    pub request_fingerprint: String,
    pub owner_node_id: String,
    pub recipe_json: String,
    pub response_json: String,
    /// Exact source position represented by session-relative zero.
    pub media_origin_ms: i64,
    pub now_ms: i64,
    /// The desired revision this successor is being built for.
    ///
    /// Compared inside the admission transaction, not before it: the source
    /// file read and the height resolution that precede staging are awaits,
    /// and an ask that changes across them is exactly the case a pre-await
    /// check cannot see. `None` where no durable ask exists — a playback that
    /// predates the row, or one whose viewer has never sent an
    /// intent-changing request — and absent is no evidence, so it admits
    /// rather than refuses. An upgraded node that fenced every session older
    /// than its own schema would be a worse failure than the one this closes.
    pub expected_desired_revision: Option<i64>,
    /// When the preparation stops being a candidate.
    ///
    /// One clock, deliberately. This is written to the staged row's
    /// `lease_expires_at_ms` as well as to the preparation ledger, so
    /// `maintain_media_sessions` is the backstop for an owner that died
    /// holding a staged successor rather than a second authority racing the
    /// first. Two clocks over one row is how a staged generation ends up half
    /// reaped.
    pub deadline_ms: i64,
}

/// One staged successor, as the ledger remembers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct MediaSessionStagedGeneration {
    pub principal: crate::playback_principal::PlaybackPrincipal,
    pub playback_id: String,
    pub staged_incarnation_id: String,
    pub expected_predecessor_incarnation_id: String,
    pub deadline_ms: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Actor-authorized inputs for publishing one prepared successor.
///
/// The predecessor owner tuple is part of the durable CAS. A preparation can
/// outlive an owner lease without changing incarnation, so fencing on the
/// pointer alone would let the old owner publish after takeover. The optional
/// control receipt is written in the same transaction as a successful commit
/// and makes a lost HTTP response replayable after the predecessor is retired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSessionPreparationCommitRequest {
    pub staged_incarnation_id: String,
    pub expected_predecessor_owner_node_id: String,
    pub expected_predecessor_owner_epoch: i64,
    pub now_ms: i64,
    pub lease_expires_at_ms: i64,
    pub control_receipt: Option<MediaSessionTerminalAck>,
    /// The desired revision this successor was admitted under.
    ///
    /// Re-compared at the commit, because the gap between admission and commit
    /// is a client round trip — the successor is announced, the client
    /// prepares it, and only then acknowledges — and a viewer can change their
    /// mind twice inside it. The actor-local check that precedes this is a
    /// pre-await check by construction: it cannot see an ask that lands while
    /// the Store call is in flight.
    ///
    /// `None` admits, for the same reason it does at staging.
    pub expected_desired_revision: Option<i64>,
}

/// Actor-authorized inputs for discarding one prepared successor.
///
/// The owner tuple prevents a deadline task from an old owner from destroying
/// a successor after the predecessor has been adopted by another node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSessionPreparationAbortRequest {
    pub staged_incarnation_id: String,
    pub expected_predecessor_owner_node_id: String,
    pub expected_predecessor_owner_epoch: i64,
    pub now_ms: i64,
}

/// What a committed preparation leaves behind.
///
/// The successor is now current and the predecessor is `ended` with
/// `terminal_reason = 'superseded'` — the same retirement an ordinary
/// activation performs, reached by a different route and against an exact
/// named predecessor rather than whatever the pointer happened to hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSessionPreparationCommit {
    pub route: MediaSessionRoute,
    pub predecessor: Option<MediaSessionRoute>,
    /// The one response receipt committed with the pointer. Replays return
    /// these exact bytes rather than minting a second response for the same
    /// client sequence.
    pub control_receipt: Option<MediaSessionTerminalAck>,
}

/// Persisted sentinel for a committed successor whose safety boundary has not
/// yet been based on replicated commit observation.
pub const MEDIA_SESSION_PUBLICATION_BLOCKED: i64 = i64::MAX;

/// How long a superseded predecessor is kept serving after the commit.
///
/// The window only has to outlast a client that is switching and has not yet
/// said so. A client that answers `Switched` ends the predecessor immediately
/// through the same call, so this is the bound for the client that is slow,
/// paused mid-request, or gone — not the ordinary case.
///
/// Ten seconds is a full control round trip plus one stalled segment fetch.
/// Longer buys nothing a `Switched` does not already buy, and costs real
/// hardware: an encoder and one of `DEFAULT_MAX_HW_SESSIONS` admission
/// permits are held for the whole window, per switching viewer.
///
/// Deliberately not coupled to the session lease. The predecessor keeps
/// renewing for the whole drain — its lease, its `job_leases` fence and its
/// `cache_consumer_pins` all ride the renewal it has always had — which is
/// what makes this a plain deadline rather than a second meaning layered onto
/// the lease. Three attempts at layering it are written up in
/// `docs/streaming/STREAMING-RELIABILITY-HANDOFF.md` §4.
pub const MEDIA_SESSION_DRAIN_MS: i64 = 10_000;
/// Minimum observation-to-publication interval accepted by the durable Store
/// contract: 62 seconds of pre-header work, 300 seconds of body lifetime, and
/// a 10-second scheduling margin.
pub const MEDIA_SESSION_HANDOFF_SAFETY_WINDOW_MS: i64 = 372_000;

/// Exact proof authorizing a successor's final blocked-to-ready transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaSessionProjectionCompletion {
    /// The exact predecessor owner accepted terminal control.
    PredecessorAcknowledged,
    /// No acknowledgement was available, but the complete safety interval
    /// armed after commit observation has elapsed.
    SafetyBoundaryElapsed { expected_not_before_ms: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSessionActivationOutcome {
    pub route: MediaSessionRoute,
    pub predecessor: Option<MediaSessionRoute>,
}

/// Exact second phase for a BLOCKED media-session activation. Confirmation
/// makes the route renewable and atomically advances its starting claim's
/// publication deadline; [`MediaSessionStore::publish_media_session_activation`](
/// crate::store::MediaSessionStore::publish_media_session_activation) resolves
/// the request only when the route is ready. Abandonment fails the request and
/// tombstones any exact provisional route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaSessionActivationSettlement {
    Confirm { publication_ready_at_ms: i64 },
    Abandon,
}

/// One exact owner/epoch tuple in the two-second session liveness batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSessionRenewal {
    pub incarnation_id: String,
    pub owner_epoch: i64,
    /// End of the newest complete object advertised by this owner.
    pub produced_playable_through_ms: i64,
    /// End of the furthest object the client has *asked for*.
    ///
    /// Not "delivered": it advances the moment a request arrives, so an owner
    /// that dies mid-response has already published a frontier past what the
    /// viewer holds. A successor must therefore overlap at least one whole
    /// segment behind this, never a fixed margin.
    pub fetched_through_ms: i64,
    /// Next immutable HLS object number available to a successor.
    pub media_sequence: i64,
}

/// Compare-and-swap input for transferring one expired media incarnation.
///
/// The existing public session id and recipe survive the handoff. Only the
/// owner capability and its monotone epoch change; the Store increments the
/// discontinuity sequence in the same transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSessionTakeover {
    pub incarnation_id: String,
    pub expected_owner_node_id: String,
    pub expected_owner_epoch: i64,
    pub next_owner_node_id: String,
    pub now_ms: i64,
    pub lease_expires_at_ms: i64,
}

/// Compare-and-swap input for terminalizing one exact ownership generation.
///
/// Public capability release deliberately ends whichever owner is current;
/// lease-loss and stale-owner cleanup must be narrower.  A delayed cleanup
/// from epoch N may never end a successor that has already claimed epoch
/// N+1 under the same stable session id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSessionEnd {
    pub incarnation_id: String,
    pub session_id: String,
    pub expected_owner_node_id: String,
    pub expected_owner_epoch: i64,
    /// Exact lease boundary observed with this ownership generation. A
    /// same-epoch renewal after the caller's read invalidates stale cleanup.
    pub expected_lease_expires_at_ms: i64,
    pub terminal_reason: String,
    pub now_ms: i64,
}

/// Stable storage vocabulary for the first terminal decision on a media
/// incarnation. Kept independent of daemon-local event wording so both Store
/// backends and mixed control paths apply the same validation.
#[must_use]
pub fn valid_media_session_terminal_reason(reason: &str) -> bool {
    matches!(
        reason,
        "deleted" | "superseded" | "admin_stop" | "revoked" | "replaced"
    )
}

/// Lean owner inventory used by the liveness loop and removal barrier.
/// Persisted recipes and responses are deliberately excluded from this hot
/// path so renewal cost is independent of user-shaped JSON sizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedMediaSessionLease {
    pub principal: crate::playback_principal::PlaybackPrincipal,
    pub incarnation_id: String,
    pub session_id: String,
    pub owner_epoch: i64,
    pub lease_expires_at_ms: i64,
    /// When this session stops being kept alive on purpose, or `None` when it
    /// is not draining — which is every ordinary session.
    ///
    /// Carried on the owner inventory rather than read separately because the
    /// owner is the one that has to act on it, on the tick it already runs,
    /// and a second read per tick per session is a cost the whole point of
    /// this inventory is to avoid.
    pub drain_deadline_ms: Option<i64>,
}

/// Versioned, bounded filter attached to a queue row.
///
/// This describes an output contract, not the candidate generator's own
/// hardware. Any listed encoder family may claim because the recipe hash still
/// records which family actually produced the bytes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, Serialize)]
pub struct PretranscodeRequirements {
    pub version: u16,
    pub decoder: String,
    pub acceptable_encoder_families: Vec<String>,
    pub output_contract: String,
    pub tone_map: bool,
    pub output_grade: String,
    pub scratch_bytes: i64,
}

/// What one worker can prove about the local producer it is about to run.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, Serialize)]
pub struct PretranscodeWorkerCapabilities {
    pub version: u16,
    pub decoders: Vec<String>,
    pub encoder_families: Vec<String>,
    /// Highest output geometry this node's proved encoder path may claim.
    pub max_target_height: i64,
    pub output_contracts: Vec<String>,
    pub tone_map: bool,
    pub output_grades: Vec<String>,
    pub scratch_bytes: i64,
}

impl PretranscodeRequirements {
    pub const VERSION: u16 = 1;
    const MAX_VALUES: usize = 16;
    const MAX_VALUE_BYTES: usize = 64;

    /// Reject rows that could turn a claim scan into unbounded JSON work.
    pub fn validate(&self) -> bool {
        self.version == Self::VERSION
            && self.scratch_bytes > 0
            && !self.decoder.is_empty()
            && self.decoder.len() <= Self::MAX_VALUE_BYTES
            && !self.acceptable_encoder_families.is_empty()
            && self.acceptable_encoder_families.len() <= Self::MAX_VALUES
            && self
                .acceptable_encoder_families
                .iter()
                .all(|value| !value.is_empty() && value.len() <= Self::MAX_VALUE_BYTES)
            && !self.output_contract.is_empty()
            && self.output_contract.len() <= Self::MAX_VALUE_BYTES
            && !self.output_grade.is_empty()
            && self.output_grade.len() <= Self::MAX_VALUE_BYTES
    }

    pub fn compatible_with(&self, worker: &PretranscodeWorkerCapabilities) -> bool {
        self.validate()
            && worker.validate()
            && worker.scratch_bytes >= self.scratch_bytes
            && (worker.decoders.iter().any(|value| value == "*")
                || worker.decoders.iter().any(|value| value == &self.decoder))
            && self.acceptable_encoder_families.iter().any(|required| {
                worker
                    .encoder_families
                    .iter()
                    .any(|value| value == required)
            })
            && worker
                .output_contracts
                .iter()
                .any(|value| value == &self.output_contract)
            && (!self.tone_map || worker.tone_map)
            && worker
                .output_grades
                .iter()
                .any(|value| value == &self.output_grade)
    }
}

impl PretranscodeWorkerCapabilities {
    /// Keep claim evaluation bounded even if a future caller builds
    /// capabilities from an external snapshot rather than local boot facts.
    pub fn validate(&self) -> bool {
        let valid_values = |values: &[String]| {
            !values.is_empty()
                && values.len() <= PretranscodeRequirements::MAX_VALUES
                && values.iter().all(|value| {
                    !value.is_empty() && value.len() <= PretranscodeRequirements::MAX_VALUE_BYTES
                })
        };
        self.version == PretranscodeRequirements::VERSION
            && self.scratch_bytes > 0
            && self.max_target_height > 0
            && valid_values(&self.decoders)
            && valid_values(&self.encoder_families)
            && valid_values(&self.output_contracts)
            && valid_values(&self.output_grades)
    }
}

pub const EMBEDDED_SUBTITLE_CACHE_IDENTITY: &str = "embedded";

/// A durable request for an app-managed offline HLS package.
///
/// This is storage-domain state, not an HTTP DTO. In particular, errors stay
/// as stable machine codes here and the API decides how much text to expose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfflinePackage {
    pub id: String,
    pub request_id: String,
    pub user_id: i64,
    pub file_id: i64,
    pub node_id: String,
    pub source_path: String,
    pub source_size: i64,
    pub source_mtime: i64,
    pub recipe_hash: Option<String>,
    /// Monotone token minted every time a queued package is claimed. Every
    /// worker mutation is fenced by this value so a prior daemon incarnation
    /// cannot publish after a reset, requeue, or owner handoff.
    pub claim_generation: i64,
    /// Owner-independent one-shot decoder recovery state. Unlike
    /// `recipe_hash`, this survives moving the package to another node.
    pub decoder_recovery_state: String,
    /// Current owner's frozen alternate identity once recovery planning
    /// succeeds. A recovery- or rehome-pending state deliberately has no hash:
    /// the budget is already spent, but a restart or re-homed owner may still
    /// finish planning its one permitted alternate.
    pub alternate_recipe_hash: Option<String>,
    /// Effective encoder rate control captured when the request was created.
    /// A queued package may yield and resume after the global setting changes,
    /// so its recipe must never be rebuilt from mutable policy.
    pub effective_rate_control: String,
    /// Canonical server-resolved audio snapshot; None preserves pre-S09 jobs.
    pub audio_recipe: Option<String>,
    pub target_height: i64,
    /// Exact even-sized output frame computed with the transcoder's scaler
    /// arithmetic. Optional only for legacy/unprobed sources.
    pub output_width: Option<i64>,
    pub output_height: Option<i64>,
    pub audio_index: Option<i64>,
    pub audio_offset_ms: i64,
    pub subtitle_index: Option<i64>,
    /// Snapshotted container language for the one native HLS rendition. The
    /// capability route cannot depend on a file row surviving a later rescan.
    pub subtitle_language: Option<String>,
    /// Identifies the downloaded bytes, or records that the selected stream is embedded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_cache_identity: Option<String>,
    pub subtitle_mode: String,
    pub state: String,
    pub phase: String,
    pub progress_millis: i64,
    pub estimated_bytes: i64,
    pub reserved_bytes: i64,
    pub actual_bytes: Option<i64>,
    pub duration_ms: Option<i64>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_access_at: i64,
    pub expires_at: i64,
}

/// One package that belongs on the operator activity surface.
///
/// `lease_active` is deliberately derived by the store from a recent,
/// unexpired lease touch. It is not persisted package state: a ready package
/// is only "sending" while a downloader is still fetching it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfflineActivityPackage {
    pub package: OfflinePackage,
    pub lease_active: bool,
    pub item_id: Option<i64>,
    pub title: String,
    pub user_name: String,
}

/// Fixed-cardinality offline gauges for one server node.
///
/// Bytes use the completed size when it exists and the conservative
/// reservation otherwise, matching quota accounting. Named fields keep the
/// only valid state vocabulary explicit all the way to Prometheus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OfflinePackageStats {
    pub queued: i64,
    pub preparing: i64,
    pub ready: i64,
    pub failed: i64,
    pub queued_bytes: i64,
    pub preparing_bytes: i64,
    pub ready_bytes: i64,
    pub failed_bytes: i64,
    pub active_leases: i64,
    pub pinned_bytes: i64,
}

/// The stable failure code a package carries when the node that owned it left
/// the cluster and no survivor could prove it reads the same source.
///
/// Clients treat this exactly like any other terminal failure: the package is
/// gone, its reservation is released, and creating a fresh request is the
/// retry. It is a distinct code so a client can say "the server that was
/// preparing this went away" rather than blaming the media.
pub const OFFLINE_NODE_REMOVED_CODE: &str = "node_removed";

/// What node removal decided about one package the departing node owned.
///
/// `CLUSTERING-PLAN.md` §6.7 allows exactly two outcomes, and this type makes
/// the caller name one of them. There is deliberately no "leave it alone"
/// variant: a package left owned by a node that no longer exists is the
/// stranded work the milestone exists to prevent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfflineRemovalPlanEntry {
    pub package_id: String,
    /// `Some(node)` requeues on a survivor that positively verified it can
    /// read this package's exact snapshotted source. `None` fails the package
    /// with [`OFFLINE_NODE_REMOVED_CODE`] and releases its reservation.
    ///
    /// A replicated `source_path` is not that proof, so this field may only be
    /// filled from an answered source probe.
    pub requeue_to: Option<String>,
}

/// What one removal actually did to the departing node's offline work.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OfflineRemovalReport {
    pub requeued: u64,
    pub failed: u64,
}

/// Validated values inserted as one transaction with idempotency and quota
/// checks. Source identity is copied so a rescan cannot silently retarget a
/// queued job at different bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOfflinePackage {
    pub id: String,
    pub request_id: String,
    pub user_id: i64,
    pub file_id: i64,
    pub node_id: String,
    pub source_path: String,
    pub source_size: i64,
    pub source_mtime: i64,
    /// Canonical [`crate::transcode::EffectiveRateControl::snapshot_value`].
    pub effective_rate_control: String,
    pub audio_recipe: Option<String>,
    pub target_height: i64,
    pub output_width: Option<i64>,
    pub output_height: Option<i64>,
    pub audio_index: Option<i64>,
    pub audio_offset_ms: i64,
    pub subtitle_index: Option<i64>,
    pub subtitle_language: Option<String>,
    pub subtitle_cache_identity: Option<String>,
    pub subtitle_mode: String,
    pub estimated_bytes: i64,
    pub reserved_bytes: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfflineCreateOutcome {
    Created(OfflinePackage),
    Existing(OfflinePackage),
    RequestConflict,
    RowLimit {
        limit: i64,
    },
    ByteLimit {
        used: i64,
        limit: i64,
    },
    GlobalByteLimit {
        used: i64,
        limit: i64,
    },
    /// The requesting node has been removed from the cluster; its `removed_at`
    /// tombstone is set in `cluster_nodes`. A removed-but-still-running node
    /// cannot create new offline packages. Single-node SQLite never returns
    /// this variant because it has no removal path and no `cluster_nodes`
    /// table.
    NodeIsTombstone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfflineLease {
    pub package_id: String,
    pub token_hash: String,
    pub created_at: i64,
    pub last_access_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfflineLeaseOutcome {
    Created(OfflineLease),
    Renewed(OfflineLease),
    PackageNotReady,
    TokenConflict,
}

/// An in-progress item for the continue-watching row.
#[derive(Debug, Clone, Serialize)]
pub struct InProgressItem {
    pub item: Item,
    /// For episodes: the show title, so clients can label the card.
    pub show_title: Option<String>,
    /// For episodes: the season's poster, so rail cards can show the season
    /// artwork instead of a (often arbitrary) per-episode still.
    pub season_poster: Option<String>,
    /// For episodes: the show's backdrop. An episode has no wide artwork of
    /// its own, so a layout that fronts the page with one draws the show's.
    pub show_backdrop: Option<String>,
    pub state: WatchState,
}

/// A recently added row entry (episodes carry their show title).
#[derive(Debug, Clone, Serialize)]
pub struct RecentItem {
    pub item: Item,
    pub show_title: Option<String>,
    /// For episodes: the season's poster (see [`InProgressItem::season_poster`]).
    pub season_poster: Option<String>,
    /// For episodes: the show's backdrop (see [`InProgressItem::show_backdrop`]).
    pub show_backdrop: Option<String>,
}

// ---------------------------------------------------------------------------
// Browse queries
// ---------------------------------------------------------------------------

/// How much of a container Curator offloaded: `offloaded` of its `leaves`
/// (movies and episodes) have no file. Only containers with some offloaded
/// leaves are ever reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeafOffload {
    pub offloaded: i64,
    pub leaves: i64,
}

/// Which titles a library grid lists with respect to offload: what plays
/// now, what Curator offloaded (greyed out, Get it back), or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ItemPresence {
    /// Playable now: not offloaded, and a show is hidden only when it has
    /// offloaded episodes and none on disk (an empty show stays).
    #[default]
    OnDisk,
    /// Offloaded, or a show with at least one offloaded episode.
    Offloaded,
    Everything,
}

impl ItemPresence {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "disk" => Some(Self::OnDisk),
            "offloaded" => Some(Self::Offloaded),
            "everything" => Some(Self::Everything),
            _ => None,
        }
    }

    /// A `WHERE` term over `items` (no placeholders, so it cannot disturb a
    /// statement's binding sequence); the grid's count and page both embed it.
    pub const fn sql(self) -> &'static str {
        match self {
            Self::OnDisk => {
                "(items.offloaded_at IS NULL AND (items.kind <> 'show' \
                 OR NOT EXISTS ( \
                   SELECT 1 FROM items s JOIN items e ON e.parent_id = s.id \
                   WHERE s.parent_id = items.id AND e.kind = 'episode' \
                     AND e.offloaded_at IS NOT NULL) \
                 OR EXISTS ( \
                   SELECT 1 FROM items s JOIN items e ON e.parent_id = s.id \
                   WHERE s.parent_id = items.id AND e.kind = 'episode' \
                     AND e.offloaded_at IS NULL)))"
            }
            Self::Offloaded => {
                "(items.offloaded_at IS NOT NULL OR (items.kind = 'show' AND EXISTS ( \
                 SELECT 1 FROM items s JOIN items e ON e.parent_id = s.id \
                 WHERE s.parent_id = items.id AND e.kind = 'episode' \
                   AND e.offloaded_at IS NOT NULL)))"
            }
            Self::Everything => "1",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ItemSort {
    #[default]
    Title,
    Added,
    Year,
    /// Highest video resolution first (by the item's best file); items with no
    /// probed height sort last.
    Resolution,
    /// Capture date, newest first; items with no `recorded_at` sort last.
    /// The natural default for home libraries.
    Recorded,
}

impl ItemSort {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "title" => Some(ItemSort::Title),
            "added" => Some(ItemSort::Added),
            "year" => Some(ItemSort::Year),
            "resolution" => Some(ItemSort::Resolution),
            "recorded" => Some(ItemSort::Recorded),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemPage {
    pub items: Vec<Item>,
    pub total: i64,
}

/// One library's Home preview from the catalog-wide bounded preview query.
///
/// Libraries with no top-level items are absent from the Store result; the
/// HTTP layer joins these pages to the authoritative library roster and emits
/// an empty page for them. Keeping only the id here avoids leaking HTTP DTOs
/// into the durable storage boundary.
#[derive(Debug, Clone, Serialize)]
pub struct HomePreviewPage {
    pub library_id: i64,
    pub items: Vec<Item>,
    pub total: i64,
}

/// What a library is actually made of, in the terms the transcoder cares about.
///
/// Exists to answer a question PERF-PLAN §5 could not. The GPU tone-map passed
/// its probe at ~5× the CPU chain, but it is declined for Dolby Vision with
/// no HDR10-compatible base layer — the vendor filter cannot read the dynamic
/// metadata, and only a compatible base gives it plain PQ it can map (see
/// `transcode::routing_hdr`). "The graph is accepted" and "the graph helps
/// *this* library" are different claims, and only a census of what is on disk
/// settles the second.
///
/// Counts, deliberately, not a list. Nobody needs to know which files; they
/// need to know whether the 4K HDR they own is mostly the kind the fast path
/// can reach.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MediaShape {
    /// Files with a successful probe. Everything below is a subset — an
    /// unprobed file has no codec, no height and no HDR flavour, and counting
    /// it in a denominator would understate every percentage.
    pub probed: i64,
    /// Files nothing has ever read. Reported because a large number here makes
    /// the rest of this a sample rather than a census.
    pub unprobed: i64,
    /// `sdr` | `hdr10` | `hlg` | `dolby_vision` → count, over probed files.
    pub hdr: Vec<(String, i64)>,
    /// The same split, restricted to 4K. This is the set M2's tone-map exists
    /// for: at 1080p the CPU chain is fast enough that the question does not
    /// arise.
    pub hdr_4k: Vec<(String, i64)>,
    /// Video codec → count.
    pub codecs: Vec<(String, i64)>,
    /// Files at or above the former 40 Mb/s progressive-remux floor
    /// (§4.3bis). This remains the high-bitrate stress population after the
    /// route widened to every probed remux.
    pub over_segmented_floor: i64,
    pub max_bitrate: Option<i64>,
}

/// One persisted playback observation, joined with node-local server truth at
/// ingest when the client names a live session.
///
/// `id = 0` means an unpersisted event; stores assign and return the durable
/// row id. Optional columns are intentional: client and server emitters know
/// different facts, and absence must remain distinguishable from zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PlaybackEvent {
    pub id: i64,
    pub at_unix_ms: i64,
    pub user_id: Option<i64>,
    pub session_id: Option<String>,
    pub file_id: Option<i64>,
    pub event: String,
    pub level: Option<String>,
    pub method: Option<String>,
    pub encoder: Option<String>,
    pub height: Option<i64>,
    pub ms: Option<i64>,
    pub runway_ds: Option<i64>,
    pub bandwidth_kbps: Option<i64>,
    pub speed_recent: Option<f64>,
    pub ahead_seconds: Option<i64>,
    pub suspended: Option<bool>,
    pub hold_reason: Option<String>,
    pub delivered_bps: Option<i64>,
    /// Effective ffmpeg input pace, as a multiple of realtime. `0` means the
    /// session is unpaced; a legacy `-re` session records `1`.
    pub readrate: Option<f64>,
    pub detail: Option<String>,
    pub attempt: Option<String>,
    pub reason: Option<String>,
    pub ua: Option<String>,
    pub extra: Option<String>,
}

/// Bounded query for the operator telemetry reader.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaybackEventQuery {
    pub since_ms: Option<i64>,
    /// Exclusive upper bound on `at_unix_ms`: the cursor of a newest-first
    /// page is the oldest time of the page before it.
    pub before_ms: Option<i64>,
    pub event: Option<String>,
    /// When non-empty, the row's event must be one of these (and `event`, if
    /// also set, must match as well).
    pub events: Vec<String>,
    pub limit: i64,
}

/// Node-local playback history for one coarse client/network tuple.
///
/// The fingerprint is deliberately opaque outside the storage boundary. It is
/// derived from a coarse client class and an IPv4 /24, never a full address,
/// and must not be returned by an API or written to application logs. The
/// credential generation is also opaque — it is the stable node-local prior
/// identity derived from the user's credential material and must never be
/// exposed through APIs, logs, or telemetry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkPrior {
    pub credential_generation: CredentialGeneration,
    pub client_class: String,
    pub network_fingerprint: String,
    /// Conservative sustained throughput estimate, in decimal kilobits/s.
    pub sustained_kbps: Option<u32>,
    /// Lowest ladder height at which a supply/network stall was observed,
    /// within the verdict's lifetime. Always written together with
    /// [`NetworkPrior::starved_at_ms`].
    pub worst_rung_height: Option<i64>,
    /// Separately attributed completed-transfer Link verdict. Legacy inferred
    /// supply negatives never populate or refresh this pair.
    pub link_worst_rung_height: Option<i64>,
    pub link_starved_at_ms: Option<i64>,
    /// When the most recent starvation was observed. The verdict ages out
    /// from this stamp, not from `updated_at_ms`, which every healthy
    /// observation refreshes.
    pub starved_at_ms: Option<i64>,
    pub sample_count: u32,
    pub updated_at_ms: i64,
}

/// Internal-only exact source/recipe and credential namespace. Never client wire.
#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CandidateLinkBinding {
    pub user_id: i64,
    pub credential_generation: String,
    pub client_class: String,
    pub network_fingerprint: String,
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    pub source_object_version: String,
    pub recipe_digest: [u8; 32],
    pub route: crate::playback::candidate::CandidateRoute,
}

#[derive(Clone)]
pub struct CandidateLinkObservation {
    pub binding: CandidateLinkBinding,
    pub body_bytes: u64,
    pub body_duration_ms: u32,
    pub completed_at_ms: i64,
    pub negative: bool,
}
impl CandidateLinkObservation {
    pub fn valid_at(&self, now: i64) -> bool {
        self.binding.user_id > 0
            && self.binding.file_id > 0
            && !self.binding.source_object_version.is_empty()
            && self.binding.source_object_version.len() <= 256
            && self.binding.credential_generation.len() == 64
            && !self.binding.client_class.is_empty()
            && self.binding.client_class.len() <= 16
            && !self.binding.network_fingerprint.is_empty()
            && self.binding.network_fingerprint.len() <= 64
            && self.body_bytes > 0
            && self.body_bytes <= 1_073_741_824
            && (1..=120_000).contains(&self.body_duration_ms)
            && now
                .checked_sub(self.completed_at_ms)
                .is_some_and(|age| (0..=15_000).contains(&age))
    }
}

#[derive(Clone)]
pub struct CandidateLinkPrior {
    pub binding: CandidateLinkBinding,
    pub body_bytes: u64,
    pub body_duration_ms: u32,
    pub completed_at_ms: i64,
    pub negative_at_ms: Option<i64>,
}
impl CandidateLinkPrior {
    pub fn negative_active(&self, now: i64) -> bool {
        self.negative_at_ms
            .and_then(|at| now.checked_sub(at))
            .is_some_and(|age| (0..=7 * 24 * 60 * 60 * 1000).contains(&age))
    }
}

/// How long a supply-starvation verdict is believed after the starvation that
/// produced it.
///
/// Without a horizon the verdict is a monotonic `min` that nothing can raise:
/// one transient stall — a roommate's download, a brief Wi-Fi dropout — caps
/// that tuple one rung down for as long as the row lives, and because every
/// observation refreshes `updated_at_ms`, an actively used row never reaches
/// retention either. A week of stall-free operation is enough evidence that
/// the network changed, so the verdict expires and the throughput estimate
/// decides alone. A link that is genuinely still starving re-arms it on the
/// next stall.
pub const NETWORK_PRIOR_STARVED_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1_000;

impl NetworkPrior {
    /// A measured Link verdict for a new-policy consumer. Existing consumers
    /// continue to use [`Self::active_starved_rung`].
    pub fn active_link_starved_rung(&self, now_ms: i64) -> Option<i64> {
        let height = self.link_worst_rung_height.filter(|height| *height > 0)?;
        let age = now_ms.checked_sub(self.link_starved_at_ms?)?;
        (0..=NETWORK_PRIOR_STARVED_TTL_MS)
            .contains(&age)
            .then_some(height)
    }

    /// The starvation verdict if it is still recent enough to believe.
    ///
    /// A verdict with no stamp is treated as expired: the two are written
    /// together, so the only way to see one is a row this build did not write,
    /// and "forget it" is the recovering answer rather than the permanent one.
    pub fn active_starved_rung(&self, now_ms: i64) -> Option<i64> {
        let height = self.worst_rung_height.filter(|height| *height > 0)?;
        let starved_at_ms = self.starved_at_ms?;
        (now_ms.saturating_sub(starved_at_ms) <= NETWORK_PRIOR_STARVED_TTL_MS).then_some(height)
    }
}

/// An opaque node-local credential-generation key for network priors.
///
/// Lowercase hex-encoded SHA-256, domain-separated and length-delimited with
/// domain `plurx/network-prior-user/v1`. Derived from the authenticated user's
/// id, created_at, and complete Argon2 PHC password_hash. Never exposed
/// through APIs, logs, metrics, telemetry payloads, or client-visible
/// diagnostics.
///
/// A delete/recreate, password reset, or password rehash produces a different
/// generation, so a prior bound to the old generation is unreachable through
/// the new one. An admin-role change preserves the generation because the
/// inputs do not change.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct CredentialGeneration(String);

impl CredentialGeneration {
    /// Domain-separated, length-delimited encoding domain.
    const DOMAIN: &'static [u8] = b"plurx/network-prior-user/v1";

    /// Derive a credential-generation key from the three stable inputs.
    ///
    /// Uses domain-separated, length-delimited encoding so that field
    /// boundaries are unambiguous even when one field's content could be
    /// confused with another's.
    pub fn derive(user_id: i64, created_at: i64, password_hash: &str) -> Self {
        use sha2::{Digest, Sha256};

        let mut hasher = Sha256::new();
        hasher.update(Self::DOMAIN);
        let id_bytes = user_id.to_be_bytes();
        hasher.update((id_bytes.len() as u64).to_be_bytes());
        hasher.update(id_bytes);
        let created_bytes = created_at.to_be_bytes();
        hasher.update((created_bytes.len() as u64).to_be_bytes());
        hasher.update(created_bytes);
        let pw_bytes = password_hash.as_bytes();
        hasher.update((pw_bytes.len() as u64).to_be_bytes());
        hasher.update(pw_bytes);
        Self(hex::encode(hasher.finalize()))
    }

    /// Borrow the inner hex string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume and return the inner hex string.
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for CredentialGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CredentialGeneration(<redacted>)")
    }
}

impl std::fmt::Display for CredentialGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<credential-generation>")
    }
}

impl From<String> for CredentialGeneration {
    fn from(inner: String) -> Self {
        Self(inner)
    }
}

impl AsRef<str> for CredentialGeneration {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for CredentialGeneration {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

/// One telemetry-derived update to a [`NetworkPrior`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkPriorObservation {
    /// Non-lookup ownership metadata used only to enforce the bounded number
    /// of retained priors across credential rotations.
    pub user_id: i64,
    pub credential_generation: CredentialGeneration,
    pub client_class: String,
    pub network_fingerprint: String,
    pub throughput_kbps: Option<u32>,
    pub starved_rung_height: Option<i64>,
    pub observed_at_ms: i64,
    /// Validated completed-body evidence, available only to an attributed
    /// Link producer. The legacy client telemetry converter has no such facts.
    pub measured_link: Option<MeasuredLinkObservation>,
}

/// Closed cause vocabulary for network-prior attribution, separate from the
/// legacy telemetry strings. Only Link can establish measured negative proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPriorCause {
    Link,
    Encode,
    Decode,
    Hold,
    Authority,
}

/// Evidence about one completed network body, not a smoothed bandwidth meter
/// or time spent waiting for a producer. Construction fails closed when any
/// provenance is unknown. Completion and receipt use the same server clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasuredLinkObservation {
    completed_at_ms: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct CompletedNetworkTransfer {
    pub body_bytes: u64,
    pub body_duration_ms: u64,
    pub completed_at_ms: i64,
    pub network_load: Option<bool>,
    pub from_local_cache: Option<bool>,
    pub producer_paced: Option<bool>,
}

impl MeasuredLinkObservation {
    pub fn from_completed_transfer(
        cause: NetworkPriorCause,
        transfer: CompletedNetworkTransfer,
        observed_at_ms: i64,
    ) -> Option<Self> {
        let evidence = Self {
            completed_at_ms: transfer.completed_at_ms,
        };
        (cause == NetworkPriorCause::Link
            && transfer.body_bytes > 0
            && transfer.body_duration_ms > 0
            && transfer.network_load == Some(true)
            && transfer.from_local_cache == Some(false)
            && transfer.producer_paced == Some(false)
            && evidence.fresh_at(observed_at_ms))
        .then_some(evidence)
    }

    pub(crate) fn fresh_at(&self, observed_at_ms: i64) -> bool {
        observed_at_ms
            .checked_sub(self.completed_at_ms)
            .is_some_and(|age| (0..=15_000).contains(&age))
    }

    pub(crate) fn completed_at_ms(&self) -> i64 {
        self.completed_at_ms
    }
}

/// The set of fields that must be supplied to build a
/// [`NetworkPriorObservation`].
///
/// At the HTTP boundary the authenticated user's credential generation is
/// captured once, during authentication, and threaded to the telemetry path
/// alongside the user_id used for other purposes. This struct bundles the
/// three prior-specific inputs so callers do not fetch the password hash
/// inside spawned work.
#[derive(Debug, Clone)]
pub struct PriorCredential {
    pub credential_generation: CredentialGeneration,
}

/// A user's linked Trakt account (tokens + sync bookkeeping).
///
/// The two bearer credentials are [`SealedSecret`]s, not strings, because this
/// struct is exactly what crosses the `Store` boundary into a durable — and,
/// once M2 activates, replicated — row. A store implementation therefore has
/// no cleartext to write even by accident; recovering one costs a call to
/// [`reveal_access_token`](TraktAuth::reveal_access_token) with the node-local
/// key. See `secrets` and CLUSTERING-PLAN.md §3.2.
#[derive(Debug, Clone)]
pub struct TraktAuth {
    pub user_id: i64,
    pub access_token: SealedSecret,
    pub refresh_token: SealedSecret,
    /// Unix seconds when the access token expires (refresh happens earlier).
    pub expires_at: i64,
    pub trakt_username: Option<String>,
    pub connected_at: i64,
    /// Unix seconds of the last completed sync run (0 = never).
    pub last_sync_at: i64,
    /// Raw `/sync/last_activities` JSON from the last run — an opaque change
    /// gate: identical JSON and nothing local to push means the pull can skip.
    pub last_activities: Option<String>,
}

impl TraktAuth {
    /// Recover the access token for an outbound Trakt call.
    ///
    /// The user id is authenticated with the ciphertext, so this cannot be
    /// tricked into opening another user's credential by rewriting a row's
    /// `user_id`.
    pub fn reveal_access_token(&self, key: &CredentialKey) -> Result<Secret, SecretError> {
        key.open_trakt(self.user_id, &self.access_token)
    }

    /// Recover the refresh token for an outbound rotation.
    pub fn reveal_refresh_token(&self, key: &CredentialKey) -> Result<Secret, SecretError> {
        key.open_trakt(self.user_id, &self.refresh_token)
    }

    /// True once both bearer columns are envelopes rather than cleartext.
    pub fn is_wrapped(&self) -> bool {
        self.access_token.is_wrapped() && self.refresh_token.is_wrapped()
    }
}

/// A Cinema user's linked Plex account (Plex source connector, plan §4.2).
///
/// The plex.tv account token is only ever held sealed to this user and this
/// Plex account; see [`crate::secrets::PlexSecret::Account`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlexAccountLink {
    pub user_id: i64,
    /// plex.tv's stable account uuid.
    pub account_uuid: String,
    pub username: String,
    pub token: SealedSecret,
    pub linked_at_ms: i64,
    /// Last time plex.tv confirmed the token (0 = never since linking).
    pub last_checked_at_ms: i64,
    /// Why the last check failed, if it did.
    pub last_error: Option<String>,
}

impl PlexAccountLink {
    /// Recover the account token for this user's own Plex requests.
    pub fn reveal_token(&self, key: &CredentialKey) -> Result<Secret, SecretError> {
        key.open_plex(
            crate::secrets::PlexSecret::Account {
                user_id: self.user_id,
                account_uuid: &self.account_uuid,
            },
            &self.token,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_title_strips_articles() {
        assert_eq!(sort_title_for("The Matrix"), "matrix");
        assert_eq!(sort_title_for("A Quiet Place"), "quiet place");
        assert_eq!(sort_title_for("An American Tail"), "american tail");
        assert_eq!(sort_title_for("Heat"), "heat");
        // Degenerate: the whole title is an article-ish word.
        assert_eq!(sort_title_for("The "), "the ");
    }

    /// Memory budgets size a file by its counted heap, so every probed audio
    /// string fact must be counted, including the profile and container id.
    #[test]
    fn audio_profile_and_stream_id_count_toward_the_file_heap() {
        let mut file = crate::testfixtures::hevc_media_file("/x.mkv".into());
        file.audio_streams = vec![AudioStream::default()];
        let base = file.requested_heap_bytes().expect("bounded");
        file.audio_streams[0].profile = Some(String::with_capacity(40));
        file.audio_streams[0].stream_id = Some(String::with_capacity(24));
        assert_eq!(file.requested_heap_bytes(), Some(base + 64));
    }
}

/// The most a serialized [`ContinuationDecodeRestriction`] may occupy.
///
/// Matches the ledger column's `CHECK`. Bounded because this string is read
/// back on every ordinary continuation — a seek, a track change, a reopen —
/// and an unbounded field on that path is an unbounded parse on that path.
pub const MAX_DECODE_RESTRICTION_BYTES: usize = 4_096;

/// What a playback may no longer do, because doing it once already failed.
///
/// After an automatic decode recovery installs software decode, every later
/// continuation of that playback has to keep it. Not because software is
/// better, but because the hardware decoder demonstrably could not decode this
/// source: a seek that silently re-planned onto it would reproduce the fault
/// the recovery just spent the playback's one attempt on, and the viewer would
/// watch it fail again with nothing left to try.
///
/// Bound to the source and the stream, not to the session. A different source
/// or a different selected video stream is different work and is entitled to
/// its own hardware attempt; the same bytes are not.
///
/// `deny_unknown_fields` is not tidiness. A later build that adds a field while
/// keeping `version = 1` would otherwise have it silently dropped here, and a
/// restriction read as a weaker restriction is the same failure the version
/// check exists to prevent, one level down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinuationDecodeRestriction {
    /// Serialization version. A restriction this build cannot parse is a
    /// refusal, never an absence — see [`Self::decode`].
    pub version: u32,
    /// Which bytes this is about.
    pub source_revision_digest: String,
    /// The absolute input stream index that failed, as the plan names it.
    pub input_video_stream: u32,
    pub input_codec: String,
    /// The backend that could not decode it.
    pub failed_backend: String,
    /// What every later continuation must use instead.
    pub required_backend: String,
    /// The policy snapshot the restriction was decided under, so a later
    /// policy change is visible rather than silently inherited.
    pub policy_revision: u32,
}

/// The only serialization version this build understands.
pub const CONTINUATION_DECODE_RESTRICTION_VERSION: u32 = 1;

/// The largest absolute input stream index a restriction may name. Generous
/// against any real container and finite, which is the property that matters
/// for a value parsed out of storage on a continuation path.
pub const MAX_INPUT_VIDEO_STREAM_INDEX: u32 = 4_095;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeRestrictionError {
    Malformed(String),
    UnsupportedVersion(u32),
    TooLarge(usize),
    InvalidField(&'static str),
    /// The record is well formed and this build does not know the decoder
    /// family it names.
    ///
    /// Distinct from [`Self::InvalidField`], which every other producer uses
    /// to mean *the stored record is malformed*. A record that reaches this
    /// has already passed [`ContinuationDecodeRestriction::decode`]: its
    /// fields are the right shape and the right length. What is unknown is the
    /// vocabulary, which is what [`Self::UnsupportedVersion`] says about the
    /// schema and nothing said about the names. An operator diagnosing a
    /// mixed-version fleet needs to be told "newer", not "invalid".
    UnknownBackend(String),
}

impl std::fmt::Display for DecodeRestrictionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(detail) => write!(formatter, "decode restriction is malformed: {detail}"),
            Self::UnsupportedVersion(version) => {
                write!(formatter, "decode restriction version {version} is unsupported")
            }
            Self::TooLarge(bytes) => write!(
                formatter,
                "decode restriction is {bytes} bytes, over the {MAX_DECODE_RESTRICTION_BYTES}-byte bound"
            ),
            Self::InvalidField(field) => write!(formatter, "decode restriction field {field} is invalid"),
            Self::UnknownBackend(name) => write!(
                formatter,
                "decode restriction names decoder backend {name}, which this build does not know"
            ),
        }
    }
}

impl std::error::Error for DecodeRestrictionError {}

impl ContinuationDecodeRestriction {
    pub fn encode(&self) -> Result<String, DecodeRestrictionError> {
        self.validate()?;
        let encoded = serde_json::to_string(self)
            .map_err(|error| DecodeRestrictionError::Malformed(error.to_string()))?;
        if encoded.len() > MAX_DECODE_RESTRICTION_BYTES {
            return Err(DecodeRestrictionError::TooLarge(encoded.len()));
        }
        Ok(encoded)
    }

    /// Parse a stored restriction, refusing anything it cannot fully validate.
    ///
    /// The failure mode this exists to prevent is quiet: a restriction that
    /// cannot be read is *not* an absent restriction. Treating it as absent
    /// restores automatic hardware selection for a source that already failed
    /// on hardware, which is precisely the outcome the row was written to
    /// prevent — and it would do it invisibly, because "no restriction" and
    /// "unreadable restriction" look identical to every caller downstream.
    pub fn decode(stored: &str) -> Result<Self, DecodeRestrictionError> {
        if stored.len() > MAX_DECODE_RESTRICTION_BYTES {
            return Err(DecodeRestrictionError::TooLarge(stored.len()));
        }
        let parsed: Self = serde_json::from_str(stored)
            .map_err(|error| DecodeRestrictionError::Malformed(error.to_string()))?;
        parsed.validate()?;
        Ok(parsed)
    }

    fn validate(&self) -> Result<(), DecodeRestrictionError> {
        if self.version != CONTINUATION_DECODE_RESTRICTION_VERSION {
            return Err(DecodeRestrictionError::UnsupportedVersion(self.version));
        }
        if self.source_revision_digest.len() != 64
            || !self
                .source_revision_digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(DecodeRestrictionError::InvalidField(
                "source_revision_digest",
            ));
        }
        if self.input_codec.is_empty() || self.input_codec.len() > 64 {
            return Err(DecodeRestrictionError::InvalidField("input_codec"));
        }
        // Bounded because this is read back from storage, and a value outside
        // the range this build could ever have written is evidence the row did
        // not come from this build.
        if self.input_video_stream > MAX_INPUT_VIDEO_STREAM_INDEX {
            return Err(DecodeRestrictionError::InvalidField("input_video_stream"));
        }
        // One-based, like every other counter this ledger stores. Zero means
        // "no policy snapshot", which is exactly what a restriction may not be
        // vague about.
        if self.policy_revision == 0 {
            return Err(DecodeRestrictionError::InvalidField("policy_revision"));
        }
        if self.failed_backend.is_empty() || self.failed_backend.len() > 64 {
            return Err(DecodeRestrictionError::InvalidField("failed_backend"));
        }
        // A restriction that requires the backend that just failed is not a
        // restriction; it is a loop.
        if self.required_backend.is_empty()
            || self.required_backend.len() > 64
            || self.required_backend == self.failed_backend
        {
            return Err(DecodeRestrictionError::InvalidField("required_backend"));
        }
        Ok(())
    }
}

/// Where one epoch's automatic recovery stands.
///
/// There is no state that returns to `Reserved`, and no state that releases
/// the budget. `Exhausted` is not "try again later" — it is this playback's
/// one automatic attempt, spent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProducerRecoveryState {
    /// The budget is spent and the successor has not yet been installed.
    Reserved,
    /// The alternative ran.
    Installed,
    /// The alternative could not be installed, and no second one follows.
    Exhausted,
}

impl ProducerRecoveryState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Installed => "installed",
            Self::Exhausted => "exhausted",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "reserved" => Some(Self::Reserved),
            "installed" => Some(Self::Installed),
            "exhausted" => Some(Self::Exhausted),
            _ => None,
        }
    }
}

/// One logical playback's automatic decoder recovery, as a durable fact.
///
/// The budget has to survive the thing it is recovering from. A producer dies,
/// a session ends, a node hands the playback to another node — an allowance
/// held in a process survives none of those, and a viewer whose file cannot be
/// decoded would get a fresh attempt after every one of them, forever. So the
/// ledger is keyed by `(user_id, playback_id, recovery_epoch)` and the epoch is
/// server-owned: a new request id, a new client session, or a different node
/// cannot present themselves as a new playback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProducerRecoveryReservation {
    pub principal: crate::playback_principal::PlaybackPrincipal,
    pub playback_id: String,
    pub recovery_epoch: String,
    pub failed_incarnation_id: String,
    pub failed_producer_attempt: u64,
    pub decision_sequence: u64,
    pub failed_plan_digest: String,
    pub alternate_plan_digest: String,
    pub decode_restriction: Option<ContinuationDecodeRestriction>,
    pub state: ProducerRecoveryState,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// What a caller asks for when it wants the epoch's one attempt.
///
/// Carries the exact failure it is recovering from. A replay of the same
/// request returns the same reservation; a request naming a *different*
/// failure cannot reuse the row, because that would be a second recovery
/// wearing the first one's identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProducerRecoveryRequest {
    pub principal: crate::playback_principal::PlaybackPrincipal,
    pub playback_id: String,
    pub recovery_epoch: String,
    pub failed_incarnation_id: String,
    pub failed_producer_attempt: u64,
    pub decision_sequence: u64,
    pub failed_plan_digest: String,
    pub alternate_plan_digest: String,
    pub decode_restriction: Option<ContinuationDecodeRestriction>,
}
