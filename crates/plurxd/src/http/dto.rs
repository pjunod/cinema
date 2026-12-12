//! API data-transfer objects. Domain types map to these so the wire format is
//! stable independent of storage shape, and so image paths become URLs and
//! watch state can be attached per user.

use plurx_core::domain::{
    AudioStream, InProgressItem, Item, ItemKind, LeafOffload, Library, MediaFile, ReadingState,
    RecentItem, SubtitleStream, User, WatchRollup, WatchState,
};
use plurx_core::mediafacts::MediaFacts;
use plurx_core::tracks::{
    deliverable_as_default, lang_matches, prefers_original_audio, select_tracks_with, LangPrefs,
    TrackSelection,
};
use serde::{Deserialize, Serialize};

/// Build the API URL for a cached artwork filename.
///
/// Artwork filenames historically contain only the item id, so importing a
/// catalog or refreshing a poster can put different bytes behind the same
/// path. Native image loaders and browsers are then entitled to keep the old
/// response for its full cache lifetime. The replicated item revision changes
/// with every metadata/artwork patch and makes that mutable filename a new
/// cache identity without exposing node-local filesystem state in the API.
fn image_url(filename: &Option<String>, revision: i64) -> Option<String> {
    filename
        .as_ref()
        .map(|f| format!("/api/v1/images/{f}?v={revision}"))
}

fn poster_sizes(filename: &Option<String>) -> Option<[&'static str; 3]> {
    filename.as_ref().map(|_| ["w300", "w500", "w780"])
}

const JS_SAFE_INTEGER_MAX: i64 = 9_007_199_254_740_991;

fn js_id_text_is_redundant(value: &str) -> bool {
    value
        .parse::<i64>()
        .is_ok_and(|id| (-JS_SAFE_INTEGER_MAX..=JS_SAFE_INTEGER_MAX).contains(&id))
}

#[derive(Serialize)]
pub struct WatchDto {
    pub position_ms: i64,
    pub duration_ms: Option<i64>,
    pub watched: bool,
    pub updated_at: i64,
}

impl From<WatchState> for WatchDto {
    fn from(w: WatchState) -> Self {
        WatchDto {
            position_ms: w.position_ms,
            duration_ms: w.duration_ms,
            watched: w.watched,
            updated_at: w.updated_at,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct RevisionDto {
    pub size: i64,
    pub mtime: i64,
}

#[derive(Serialize)]
pub struct ReadingDto {
    pub file_id: i64,
    /// Lossless decimal spelling for JavaScript clients. Keep the numeric
    /// field for wire compatibility with native clients, and omit this
    /// additive spelling when that number is already exact in JavaScript.
    #[serde(skip_serializing_if = "js_id_text_is_redundant")]
    pub file_id_text: String,
    pub revision: RevisionDto,
    pub locator: serde_json::Value,
    pub progression: f64,
    pub completed: bool,
    pub updated_at: i64,
}

impl TryFrom<ReadingState> for ReadingDto {
    type Error = serde_json::Error;

    fn try_from(state: ReadingState) -> Result<Self, Self::Error> {
        Ok(Self {
            file_id: state.file_id,
            file_id_text: state.file_id.to_string(),
            revision: RevisionDto {
                size: state.file_size,
                mtime: state.file_mtime,
            },
            locator: serde_json::from_str(&state.locator_json)?,
            progression: state.progression_millis as f64 / 1_000_000.0,
            completed: state.completed,
            updated_at: state.updated_at,
        })
    }
}

#[derive(Serialize)]
pub struct ItemDto {
    pub id: i64,
    /// Lossless decimal spelling for route construction in JavaScript. Safe
    /// integer ids preserve the established byte-for-byte response shape.
    #[serde(skip_serializing_if = "js_id_text_is_redundant")]
    pub id_text: String,
    pub library_id: i64,
    pub kind: ItemKind,
    pub parent_id: Option<i64>,
    pub title: String,
    /// The server's own sort key: `domain::sort_title_for` applied at write
    /// time and stored beside the title, which is what every library
    /// `ORDER BY` sorts on.
    ///
    /// It is exposed because the native clients merge several library cursors
    /// into one grid, and a merge is only the server's order if it uses the
    /// server's key. Re-deriving it on each client means three lowercasing
    /// rules in three languages having to agree forever, on accented and
    /// non-Latin titles included; shipping the key costs a short string per
    /// row and removes the question. Compare it as UTF-8 bytes — SQLite's
    /// BINARY collation — not with a locale-aware compare.
    pub sort_title: String,
    pub year: Option<i32>,
    pub overview: Option<String>,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub air_date: Option<String>,
    pub runtime_ms: Option<i64>,
    /// Stable ordering fields for native clients that merge several library
    /// shares into one Movies / TV category. Without these, each share is
    /// sorted correctly but the combined grid cannot be.
    pub added_at: i64,
    pub updated_at: i64,
    /// When the footage/photo was captured (home libraries). ISO-8601 date or
    /// datetime; sorts lexicographically.
    pub recorded_at: Option<String>,
    /// Free-form labels (home libraries).
    pub tags: Vec<String>,
    /// Provider genres ("Action", "Science Fiction"). Always present, empty
    /// when unknown — a client that predates this field ignores it, and one
    /// that knows about it never has to distinguish "absent" from "none".
    pub genres: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub book_work_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub book_edition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub book_metadata_source: Option<String>,
    pub tmdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub poster: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster_sizes: Option<[&'static str; 3]>,
    pub backdrop: Option<String>,
    /// Best (max) file height for the item, e.g. 2160 / 1080 / 720. Populated
    /// on library grids and playable season children so compact cards can show
    /// a resolution badge. `None` for shows and where unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<i64>,
    /// Aggregated facts about the files behind this item — codec, dynamic
    /// range, audio, size on disk. Populated on the library list when the
    /// caller asks (`?facts=1`) and on playable children in item detail, where
    /// a season needs to describe its episode rows without an N+1 of episode
    /// detail requests. Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaDto>,
    /// How many items a folder holds — the "12 items" line on a folder card.
    /// Only populated on grids, and only for folders.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<WatchDto>,
    /// How many playable things sit under this item and how many are watched.
    /// Only populated on the detail response, and only for containers — a
    /// show has no `watch` of its own, so this is the only thing a client can
    /// label a "mark watched / unwatched" control from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollup: Option<RollupDto>,
    /// Curator offloaded this title: its files were deleted to free disk, the
    /// item and its watch history stay. Not playable; an admin can Get it
    /// back. For a show or season, true only when every leaf is offloaded
    /// (`rollup.offloaded` counts a partial offload). Absent when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub offloaded: bool,
}

/// The `media` block: what a list row can say about an item's files without
/// asking for them one item at a time.
///
/// `files`/`bytes` cover every file; the rest describe the item's *best* file
/// and only that file — the rule, and the reason a union would be a lie, is
/// on [`plurx_core::mediafacts::MediaFacts`]. Null fields are dropped rather
/// than serialized: this is badge material, absent means "no badge", and a
/// grid of 200 items should not carry 200 rows of nulls.
#[derive(Serialize)]
pub struct MediaDto {
    pub files: i64,
    pub bytes: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    /// Source dynamic range, spelled as `FileDto.hdr` spells it:
    /// `dolby_vision` | `hdr10` | `hlg`, absent for SDR. What is on disk,
    /// never a promise about what will be delivered — the play path decides
    /// that per client, per display, and reports it as
    /// `delivered_dynamic_range`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr: Option<String>,
    /// The rich label for the same file, verbatim from the probe. Paired with
    /// the token exactly as `FileDto` pairs them: code compares the token,
    /// each client words the label however that platform words it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
}

impl From<MediaFacts> for MediaDto {
    fn from(f: MediaFacts) -> Self {
        MediaDto {
            files: f.files,
            bytes: f.bytes,
            video: f.video,
            height: f.height,
            hdr: f.hdr,
            hdr_format: f.hdr_format,
            audio: f.audio,
            container: f.container,
        }
    }
}

#[derive(Serialize)]
pub struct RollupDto {
    pub leaves: i64,
    pub watched: i64,
    /// Offloaded leaves among `leaves`. Absent when none.
    #[serde(skip_serializing_if = "is_zero")]
    pub offloaded: i64,
}

impl From<WatchRollup> for RollupDto {
    fn from(r: WatchRollup) -> Self {
        RollupDto {
            leaves: r.leaves,
            watched: r.watched,
            offloaded: 0,
        }
    }
}

impl From<Item> for ItemDto {
    fn from(item: Item) -> Self {
        let poster_sizes = poster_sizes(&item.poster_path);
        ItemDto {
            id: item.id,
            id_text: item.id.to_string(),
            library_id: item.library_id,
            kind: item.kind,
            parent_id: item.parent_id,
            title: item.title,
            sort_title: item.sort_title,
            year: item.year,
            overview: item.overview,
            season_number: item.season_number,
            episode_number: item.episode_number,
            air_date: item.air_date,
            runtime_ms: item.runtime_ms,
            added_at: item.added_at,
            updated_at: item.updated_at,
            recorded_at: item.recorded_at,
            tags: item.tags,
            genres: item.genres,
            author: item.author,
            book_work_id: item.book_work_id,
            book_edition_id: item.book_edition_id,
            book_metadata_source: item.book_metadata_source,
            offloaded: item.offloaded_at.is_some(),
            tmdb_id: item.tmdb_id,
            imdb_id: item.imdb_id,
            poster: image_url(&item.poster_path, item.updated_at),
            poster_sizes,
            backdrop: image_url(&item.backdrop_path, item.updated_at),
            resolution: None,
            media: None,
            child_count: None,
            show_title: None,
            watch: None,
            rollup: None,
        }
    }
}

impl ItemDto {
    pub fn with_watch(mut self, watch: Option<WatchState>) -> Self {
        self.watch = watch.map(Into::into);
        self
    }

    pub fn with_show_title(mut self, show_title: Option<String>) -> Self {
        self.show_title = show_title;
        self
    }

    /// On rail cards, an episode should wear its season's poster rather than a
    /// per-episode still (which is often an arbitrary frame). Only overrides
    /// when a season poster exists; the per-episode still stays the fallback
    /// and is still used on the season page (which builds DTOs without this).
    pub fn with_season_poster(mut self, season_poster: Option<String>) -> Self {
        if season_poster.is_some() {
            self.poster = image_url(&season_poster, self.updated_at);
        }
        self
    }

    pub fn with_resolution(mut self, resolution: Option<i64>) -> Self {
        self.resolution = resolution;
        self
    }

    /// List decoration, like `with_resolution`: callers opt into the one
    /// page-wide query when they are rendering playable rows or cards.
    pub fn with_media(mut self, facts: Option<MediaFacts>) -> Self {
        self.media = facts.map(Into::into);
        self
    }

    pub fn with_child_count(mut self, count: Option<i64>) -> Self {
        self.child_count = count;
        self
    }

    pub fn with_rollup(mut self, rollup: Option<WatchRollup>) -> Self {
        self.rollup = rollup.map(Into::into);
        self
    }

    /// Fold in how many of a container's leaves are offloaded: the rollup
    /// carries the count, and the container itself reads as offloaded only
    /// when every leaf is.
    pub fn with_offloaded_leaves(mut self, count: Option<LeafOffload>) -> Self {
        if let Some(count) = count.filter(|count| count.offloaded > 0) {
            if let Some(rollup) = self.rollup.as_mut() {
                rollup.offloaded = count.offloaded;
            }
            if count.offloaded >= count.leaves {
                self.offloaded = true;
            }
        }
        self
    }
}

pub fn recent_dto(recent: RecentItem, watch: Option<WatchState>) -> ItemDto {
    ItemDto::from(recent.item)
        .with_show_title(recent.show_title)
        .with_season_poster(recent.season_poster)
        .with_watch(watch)
}

pub fn in_progress_dto(item: InProgressItem) -> ItemDto {
    ItemDto::from(item.item)
        .with_show_title(item.show_title)
        .with_season_poster(item.season_poster)
        .with_watch(Some(item.state))
}

#[derive(Serialize)]
pub struct FileSubtitleDto {
    #[serde(flatten)]
    pub stream: SubtitleStream,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ai: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
}

#[derive(Serialize)]
pub struct FileDto {
    pub id: i64,
    /// Lossless decimal spelling for route construction in JavaScript. Safe
    /// integer ids preserve the established byte-for-byte response shape.
    #[serde(skip_serializing_if = "js_id_text_is_redundant")]
    pub id_text: String,
    pub filename: String,
    pub size: i64,
    pub duration_ms: Option<i64>,
    pub container: Option<String>,
    pub video_codec: Option<String>,
    /// FFprobe field-order token for the selected video stream. Read-only;
    /// clients must not infer that every non-progressive token is trustworthy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field_order: Option<String>,
    pub video_profile: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub bit_depth: Option<i64>,
    pub hdr: Option<String>,
    /// Rich HDR label for display ("Dolby Vision · Profile 7 (HDR10-compatible)").
    pub hdr_format: Option<String>,
    /// Source luminance facts in cd/m². `luminance_source = "none"` means a
    /// completed probe found no authored value and the server will use its
    /// documented policy default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_cll: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_fall: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mastering_max_luminance: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub luminance_source: Option<String>,
    /// The Dolby Vision profile as a number, from the configuration record
    /// rather than parsed back out of the label above. Absent for a non-DV
    /// file, and for a row the backfill has not reached — which is the state
    /// the label cannot express, since a scan that saw no record writes the
    /// bare string "Dolby Vision" and no profile at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_profile: Option<i64>,
    /// The rest of the Dolby Vision configuration record: level, what a
    /// non-DV player sees of the base layer (1/6 HDR10, 4 HLG, 2 SDR, 0
    /// none), and whether a second (enhancement) layer exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_level: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_bl_compat_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_el_present: Option<bool>,
    /// `fel` or `mel`, once the complete-title Dolby Vision scan found the
    /// enhancement layer consistently one or the other.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_el_kind: Option<&'static str>,
    /// The fields above as the one line every client shows ("Profile 7 ·
    /// FEL · full enhancement layer · level 6 · HDR10 base"), so the web
    /// page and the native version pickers never word it differently.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_facts: Option<String>,
    /// The Dolby Vision extension-metadata levels the levels pass recorded
    /// for the title (`plurx_dv_levels_v1`), by raw level number. Absent until
    /// the pass has read the title, or when it could not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_levels: Option<DvLevelsDto>,
    pub bitrate: Option<i64>,
    pub audio_streams: Vec<AudioStream>,
    pub subtitle_streams: Vec<FileSubtitleDto>,
    /// The server's cold-start track outcome for this file. This is computed
    /// from stored stream facts and the same pure policy playback uses; clients
    /// do not need the underlying admin preference values to reproduce it.
    pub playback_defaults: PlaybackDefaultsDto,
    /// Current node-local immutable-VOD index state for video files.
    /// `indexed` means the stored row matches this file's current identity;
    /// `pending` means the background builder still owes it; `refused` means
    /// it tried and this source cannot be indexed by that pipeline;
    /// `unsupported` means this codec cannot use the copy-video indexer at
    /// all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vod_index_status: Option<&'static str>,
    /// Why the missing pipelines are missing, when the indexer has already
    /// found out: `refused` carries the builder's own reason, and a truncated
    /// attempt carries how far it got and how many times it has been tried.
    /// Absent when nothing has been attempted yet — which is what `pending`
    /// honestly means, and what it used to mean for all three cases at once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vod_index_refusal: Option<String>,
    /// Start of this file within a multi-file audiobook. Zero for ordinary
    /// media and for the first part. Clients add this to local player time
    /// before posting item progress, so resume remains one continuous book.
    #[serde(skip_serializing_if = "is_zero")]
    pub part_offset_ms: i64,
    /// Chapter table embedded in the container, captured by ffprobe at scan
    /// time. Empty for containers with no authored chapters.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chapters: Vec<ChapterDto>,
    /// Legacy playback hint. False only after an observed unavailable path;
    /// unknown stays true so the authoritative source open may still succeed.
    pub available: bool,
    /// Bounded node-local observation; `unknown` does not refuse playback.
    pub availability: &'static str,
    /// Unix milliseconds of the observation, absent only if none is usable.
    pub availability_observed_at_ms: Option<i64>,
    /// Server-owned reader actions for this exact detected format.  Clients
    /// consume the surface entry instead of inferring Read from an extension.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reader: Option<crate::reader_formats::ReaderCapability>,
    /// Exact file identity a native document reader must echo when it saves a
    /// locator.  It is present only for recognized ebook formats, alongside
    /// `reader`, so clients never have to infer a revision from HTTP dates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reader_revision: Option<RevisionDto>,
    /// Did ffprobe ever succeed on this file? `false` means every media field
    /// above is empty because nothing was ever read — not because the file has
    /// no video. The item page says so and offers a re-analyze, since the usual
    /// cause (permissions) is fixed outside plurx and leaves no other trace.
    pub probed: bool,
    /// Full server-side path, shown to admins when a file is missing so they
    /// can fix the mount. Only populated for missing files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_path: Option<String>,
}

/// How the configured preferred language relates to one file's tracks and the
/// policy-selected track.
///
/// `available` is intentionally distinct from `selected`: the dual-audio anime
/// rule can select Japanese original audio even when the configured audio
/// language is also present. `missing` means every track is tagged and none
/// matches; `unknown` means an untagged track prevents that claim; `no_tracks`
/// lets a detail screen say "no subtitles" instead.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PreferredLanguageStatus {
    Selected,
    Available,
    Missing,
    Unknown,
    NoTracks,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct PlaybackTrackDefaultDto {
    pub selected_index: Option<i64>,
    pub preferred_language: String,
    pub preferred_language_status: PreferredLanguageStatus,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct PlaybackDefaultsDto {
    pub audio: PlaybackTrackDefaultDto,
    pub subtitle: PlaybackTrackDefaultDto,
}

fn preference_status(
    tracks_present: bool,
    preferred_present: bool,
    selected_matches_preference: bool,
    unknown_language_present: bool,
) -> PreferredLanguageStatus {
    if !tracks_present {
        PreferredLanguageStatus::NoTracks
    } else if selected_matches_preference {
        PreferredLanguageStatus::Selected
    } else if preferred_present {
        PreferredLanguageStatus::Available
    } else if unknown_language_present {
        PreferredLanguageStatus::Unknown
    } else {
        PreferredLanguageStatus::Missing
    }
}

pub(super) fn playback_defaults(
    audio: &[AudioStream],
    subtitles: &[SubtitleStream],
    prefs: &LangPrefs,
) -> PlaybackDefaultsDto {
    // Item detail has no plan to judge against — nobody has asked how this
    // file would be delivered yet — so the HDR term is omitted and a forced
    // bitmap track stays eligible. `/decision` is what the clients act on,
    // and it refines this with the base grade it actually computed.
    //
    // The overlay term is `false` here, and it has to stay that way.
    //
    // A previous revision threaded this server's switch in, on the theory that
    // each client narrows it locally. That is not true of the web player *for
    // the default*: nothing under `web/detail/` narrows the default by a
    // renderer, `track-facts.js` stamps the chip "plays by default" straight
    // from `selected_index`, and the one renderer check there —
    // `prePlayBurnNeeded` — is reached solely for an explicit viewer pick.
    // With the switch on, that surface would promise a browser a PGS track it
    // will never draw, on the exact chip where a viewer takes the server at
    // its word. Old native builds would read it the same way.
    //
    // Since the default became per-client (`/decision` ANDs the switch with
    // the caller's `subtitle_overlays` claim), the honest answer needs a
    // capabilities document, and item detail has none. Too narrow for a
    // capable client is a missing convenience; confidently wrong is a lie.
    let selected = select_tracks_with(
        audio,
        subtitles,
        prefers_original_audio(audio),
        prefs,
        |track| deliverable_as_default(&track.codec, track.forced, false, false),
    );
    defaults_from_selection(audio, subtitles, prefs, selected)
}

fn defaults_from_selection(
    audio: &[AudioStream],
    subtitles: &[SubtitleStream],
    prefs: &LangPrefs,
    selected: TrackSelection,
) -> PlaybackDefaultsDto {
    let audio_preferred = audio
        .iter()
        .any(|track| lang_matches(&track.language, &prefs.audio_lang));
    let audio_unknown = audio.iter().any(|track| {
        track
            .language
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
    });
    let audio_selected_preferred = selected
        .audio_index
        .and_then(|index| audio.iter().find(|track| track.index == index))
        .is_some_and(|track| lang_matches(&track.language, &prefs.audio_lang));
    let subtitle_preferred = subtitles
        .iter()
        .any(|track| lang_matches(&track.language, &prefs.sub_lang));
    let subtitle_unknown = subtitles.iter().any(|track| {
        track
            .language
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
    });
    let subtitle_selected_preferred = selected
        .subtitle_index
        .and_then(|index| subtitles.iter().find(|track| track.index == index))
        .is_some_and(|track| lang_matches(&track.language, &prefs.sub_lang));

    PlaybackDefaultsDto {
        audio: PlaybackTrackDefaultDto {
            selected_index: selected.audio_index,
            preferred_language: prefs.audio_lang.clone(),
            preferred_language_status: preference_status(
                !audio.is_empty(),
                audio_preferred,
                audio_selected_preferred,
                audio_unknown,
            ),
        },
        subtitle: PlaybackTrackDefaultDto {
            selected_index: selected.subtitle_index,
            preferred_language: prefs.sub_lang.clone(),
            preferred_language_status: preference_status(
                !subtitles.is_empty(),
                subtitle_preferred,
                subtitle_selected_preferred,
                subtitle_unknown,
            ),
        },
    }
}

impl FileDto {
    pub fn from_media_file(f: MediaFile, prefs: &LangPrefs) -> Self {
        let playback_defaults = playback_defaults(&f.audio_streams, &f.subtitle_streams, prefs);
        let subtitle_streams = f
            .subtitle_streams
            .iter()
            .cloned()
            .map(|mut stream| {
                let saved = f.downloaded_subtitle(stream.index);
                let ai = saved.is_some_and(|caption| caption.is_ai());
                if ai {
                    stream.title = Some(
                        super::hls::subtitle_names::language_name(stream.language.as_deref())
                            .to_owned(),
                    );
                }
                FileSubtitleDto {
                    stream,
                    ai,
                    track_id: saved.map(|caption| caption.stable_id()),
                }
            })
            .collect();
        let reader = crate::reader_formats::capability(&f.path, f.container.as_deref());
        let reader_revision = reader.map(|_| RevisionDto {
            size: f.size,
            mtime: f.mtime,
        });
        let filename = f
            .path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        FileDto {
            id: f.id,
            id_text: f.id.to_string(),
            filename,
            size: f.size,
            duration_ms: f.duration_ms,
            container: f.container,
            video_codec: f.video_codec,
            field_order: f.field_order,
            video_profile: f.video_profile,
            width: f.width,
            height: f.height,
            bit_depth: f.bit_depth,
            hdr: f.hdr,
            hdr_format: f.hdr_format,
            max_cll: f.max_cll,
            max_fall: f.max_fall,
            mastering_max_luminance: f.mastering_max_luminance,
            luminance_source: f.luminance_source,
            dv_profile: f.dolby_vision.profile,
            dv_level: f.dolby_vision.level,
            dv_bl_compat_id: f.dolby_vision.bl_compat_id,
            dv_el_present: f.dolby_vision.el_present,
            dv_el_kind: None,
            dv_facts: plurx_core::playback::hdr_devices::dv_facts_line(&f.dolby_vision, None),
            dv_levels: None,
            bitrate: f.bitrate,
            audio_streams: f.audio_streams,
            subtitle_streams,
            playback_defaults,
            vod_index_status: None,
            vod_index_refusal: None,
            part_offset_ms: 0,
            chapters: Vec::new(),
            available: true,
            availability: "unknown",
            availability_observed_at_ms: None,
            reader,
            reader_revision,
            probed: f.probed,
            missing_path: None,
        }
    }
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ChapterDto {
    pub index: i64,
    pub title: String,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Read the general chapter table out of stored ffprobe JSON. Playback's
/// marker classifier consumes the same source but intentionally returns only
/// intro/credits; audiobook detail needs every authored chapter.
pub fn chapters_from_probe_json(raw: Option<&str>) -> Vec<ChapterDto> {
    let Some(probe) = raw.and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
    else {
        return Vec::new();
    };
    let Some(chapters) = probe.get("chapters").and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    let mut out: Vec<ChapterDto> = chapters
        .iter()
        .enumerate()
        .filter_map(|(position, chapter)| {
            let seconds = |key: &str| {
                chapter
                    .get(key)
                    .and_then(|value| value.as_str())
                    .and_then(|value| value.parse::<f64>().ok())
                    .map(|value| (value * 1000.0).round() as i64)
            };
            let start_ms = seconds("start_time")?;
            let end_ms = seconds("end_time")?;
            if end_ms <= start_ms {
                return None;
            }
            let index = chapter
                .get("id")
                .and_then(|value| value.as_i64())
                .unwrap_or(position as i64);
            let title = chapter
                .get("tags")
                .and_then(|tags| tags.get("title"))
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Chapter {}", position + 1));
            Some(ChapterDto {
                index,
                title,
                start_ms,
                end_ms,
            })
        })
        .collect();
    out.sort_by_key(|chapter| chapter.start_ms);
    out
}

#[cfg(test)]
mod audiobook_tests {
    use super::*;

    #[test]
    fn artwork_urls_change_with_the_replicated_item_revision() {
        let filename = Some("287-poster.jpg".to_owned());
        let before = image_url(&filename, 1_785_733_260);
        let after = image_url(&filename, 1_785_733_261);

        assert_eq!(
            before.as_deref(),
            Some("/api/v1/images/287-poster.jpg?v=1785733260")
        );
        assert_eq!(
            after.as_deref(),
            Some("/api/v1/images/287-poster.jpg?v=1785733261")
        );
        assert_ne!(before, after, "changed artwork must get a fresh cache key");
        assert_eq!(image_url(&None, 1_785_733_260), None);
        assert_eq!(poster_sizes(&filename), Some(["w300", "w500", "w780"]));
        assert_eq!(poster_sizes(&None), None);
    }

    #[test]
    fn chapter_table_is_named_sorted_and_converted_to_milliseconds() {
        let raw = r#"{"chapters":[
            {"id":8,"start_time":"12.500","end_time":"20.000","tags":{"title":"Second"}},
            {"id":7,"start_time":"0.000","end_time":"12.500","tags":{}},
            {"id":9,"start_time":"30.000","end_time":"29.000","tags":{"title":"invalid"}}
        ]}"#;
        let chapters = chapters_from_probe_json(Some(raw));
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].title, "Chapter 2");
        assert_eq!((chapters[0].start_ms, chapters[0].end_ms), (0, 12_500));
        assert_eq!(chapters[1].title, "Second");
        assert_eq!(chapters[1].index, 8);
    }

    #[test]
    fn malformed_probe_has_no_chapters() {
        assert!(chapters_from_probe_json(Some("not json")).is_empty());
        assert!(chapters_from_probe_json(None).is_empty());
    }
}

/// A title's recorded Dolby Vision extension-metadata levels. Numbers only:
/// a level Cinema has no reading for is listed by its number in `levels` and
/// again in `unknown`, and is never named or interpreted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DvLevelsDto {
    /// Every level number seen in at least one RPU, ascending.
    pub levels: Vec<u8>,
    /// The levels seen in a block Cinema keeps verbatim because it has no
    /// reading for it: an unknown level number, or a known level in a shape
    /// its reading cannot carry (an extended L11). Ascending; usually empty.
    pub unknown: Vec<u8>,
    /// `"4.0"` when some RPU carries CM v4.0 display metadata, else `"2.9"`.
    pub cm_version: &'static str,
}

impl DvLevelsDto {
    pub fn from_probe(probe: &serde_json::Value) -> Option<Self> {
        let levels =
            plurx_core::scan::dv_levels::DvLevelsRecord::from_probe_value(probe)?.title_levels()?;
        Some(Self {
            levels: levels.levels.into_iter().collect(),
            unknown: levels.untyped.into_iter().collect(),
            cm_version: if levels.cm_v40 { "4.0" } else { "2.9" },
        })
    }
}

/// What the complete-title Dolby Vision scan found about the enhancement
/// layer: `fel` or `mel` when consistent across the title.
pub fn dv_el_kind(probe: &serde_json::Value) -> Option<plurx_core::scan::dv_title::TitleElKind> {
    plurx_core::scan::dv_title::DvTitleStats::from_probe_value(probe)?.consistent_el_kind()
}

pub fn el_kind_str(kind: plurx_core::scan::dv_title::TitleElKind) -> &'static str {
    match kind {
        plurx_core::scan::dv_title::TitleElKind::Fel => "fel",
        plurx_core::scan::dv_title::TitleElKind::Mel => "mel",
    }
}

#[derive(Serialize)]
pub struct LibraryDto {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub paths: Vec<String>,
    pub anime: bool,
    pub created_at: i64,
    /// Automatic job intervals in minutes; `0` is off, which is the default.
    pub scan_interval_mins: i64,
    pub refresh_interval_mins: i64,
    /// When each last finished (unix seconds), so the UI can say "last scanned
    /// 40 minutes ago" rather than only promising a future.
    pub last_scan_at: Option<i64>,
    pub last_refresh_at: Option<i64>,
}

impl From<Library> for LibraryDto {
    fn from(l: Library) -> Self {
        LibraryDto {
            id: l.id,
            name: l.name,
            kind: l.kind.as_str().to_owned(),
            paths: l
                .paths
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            anime: l.anime,
            created_at: l.created_at,
            scan_interval_mins: l.scan_interval_mins,
            refresh_interval_mins: l.refresh_interval_mins,
            last_scan_at: l.last_scan_at,
            last_refresh_at: l.last_refresh_at,
        }
    }
}

#[derive(Serialize)]
pub struct UserDto {
    pub id: i64,
    pub username: String,
    pub is_admin: bool,
    pub created_at: i64,
}

impl From<User> for UserDto {
    fn from(u: User) -> Self {
        UserDto {
            id: u.id,
            username: u.username,
            is_admin: u.is_admin,
            created_at: u.created_at,
        }
    }
}
