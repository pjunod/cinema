//! Replicated media catalogue implementation.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use async_trait::async_trait;
use hiqlite::macros::params;
use hiqlite::Row;

use super::hiqlite::{
    database_error, trace_statement, validate_sql, HiqliteAuthStore, TimedClient,
};
use super::offload::MARK_KEPT_PREDICATE;
use super::title_logos::{TitleLogoCandidate, TitleLogoOutcome};
use super::{
    directory_family_identity, directory_family_path_bounds, directory_matches_movie_path,
    directory_matches_show_path, item_sort_order_by, normalized_directory, ArtworkInventoryItem,
    ArtworkRepairFence, BoundedPlaybackPlanningSnapshot, DvPacketSampleCandidate,
    IdentityRepairBlocker, IdentityRepairFile, IdentityRepairItem, IdentityRepairSnapshot,
    IdentityRepairWatch, MediaStore, MissingFieldOrder, MissingVideoCodecTag, ProgressRails,
    ReconcileOutcome, RootFingerprintStatus, RootRemovalOutcome, SeriesHintOutcome, ShowFile,
    ShowIdentity, ShowIdentityEvidence, StoredAudioStreams, WatchStore, WatchSummary,
    IDENTITY_REPAIR_EPISODES_MAX, IDENTITY_REPAIR_FILES_MAX, IDENTITY_REPAIR_SEASONS_MAX,
    IDENTITY_REPAIR_SHOWS_MAX, IDENTITY_REPAIR_SHOWS_MIN, IDENTITY_REPAIR_WATCHES_MAX,
    TOP_LEVEL_ITEM_PREDICATE,
};
use crate::domain::DolbyVisionFacts;
use crate::domain::{
    sort_title_for, ArtworkAttempt, BookMetadataPatch, HomePreviewPage, InProgressItem, Item,
    ItemEdit, ItemKind, ItemPage, ItemSort, MediaFile, MediaShape, MetadataPatch, NewItem,
    ProbeResult, RecentItem, WatchRollup, WatchState,
};
use crate::error::StoreError;
use crate::mediafacts::{best_file_order_sql, standard_height_sql};
use crate::mediafacts::{FactsRow, MediaFacts};

// Named so each statement below stays one literal, which the placeholder census
// (`placeholder_census.rs`) judges whole; `concat!` would hide it in pieces.
const STANDARD_HEIGHT: &str = standard_height_sql!("");
const BEST_FILE_ORDER: &str = best_file_order_sql!();

const ITEM_COLS: &str = "id, library_id, kind, parent_id, title, sort_title, year, overview, \
     tmdb_id, imdb_id, season_number, episode_number, air_date, runtime_ms, \
     poster_path, backdrop_path, added_at, updated_at, recorded_at, tags, nfo_seeded_at, \
     artwork_attempted_at, artwork_error, genres, author, book_work_id, book_edition_id, \
     book_metadata_source, offloaded_at";

pub(super) const IDENTITY_REPAIR_ITEM_COLS: &str = "id, library_id, kind, parent_id, title, sort_title, year, overview, tmdb_id, imdb_id, season_number, episode_number, air_date, runtime_ms, poster_path, backdrop_path, added_at, updated_at, recorded_at, tags, nfo_seeded_at, metadata_at, artwork_attempted_at, artwork_error, genres, author, book_work_id, book_edition_id, book_metadata_source";
pub(super) const IDENTITY_REPAIR_FILE_COLS: &str = "id, item_id, path, size, mtime, duration_ms, container, video_codec, video_profile, width, height, bit_depth, hdr, bitrate, audio_streams, subtitle_streams, probe_json, scanned_at, hdr_format, audio_offset_ms, dv_profile, dv_level, dv_bl_compat_id, dv_el_present, dv_rpu_present, video_codec_tag, field_order, max_cll, max_fall, mastering_max_luminance, luminance_source, downloaded_subtitles";

fn item_cols(alias: &str) -> String {
    ITEM_COLS
        .split(", ")
        .map(|column| format!("{alias}.{}", column.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug)]
struct ItemRow {
    id: i64,
    library_id: i64,
    kind: String,
    parent_id: Option<i64>,
    title: String,
    sort_title: String,
    year: Option<i64>,
    overview: Option<String>,
    tmdb_id: Option<i64>,
    imdb_id: Option<String>,
    season_number: Option<i64>,
    episode_number: Option<i64>,
    air_date: Option<String>,
    runtime_ms: Option<i64>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    added_at: i64,
    updated_at: i64,
    recorded_at: Option<String>,
    tags: String,
    nfo_seeded_at: Option<i64>,
    artwork_attempted_at: Option<i64>,
    artwork_error: Option<String>,
    genres: String,
    author: Option<String>,
    book_work_id: Option<String>,
    book_edition_id: Option<String>,
    book_metadata_source: Option<String>,
    offloaded_at: Option<i64>,
}

struct ItemTitleRow {
    item_id: i64,
    title: String,
}

struct DirectoryItemRow {
    evidence_path: String,
    owns_season: bool,
    item: ItemRow,
}

struct SeriesHintRow {
    tmdb_id: Option<i64>,
}

struct IdentityRepairLibraryRow {
    kind: String,
    paths: String,
    anime: i64,
}

impl From<&mut Row<'_>> for IdentityRepairLibraryRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            kind: row.get("kind"),
            paths: row.get("paths"),
            anime: row.get("anime"),
        }
    }
}

struct IdentityRepairItemRow {
    id: i64,
    library_id: i64,
    kind: String,
    parent_id: Option<i64>,
    imdb_id: Option<String>,
    year: Option<i64>,
    tmdb_id: Option<i64>,
    season_number: Option<i64>,
    episode_number: Option<i64>,
    added_at: i64,
    row_json: String,
}

impl From<&mut Row<'_>> for IdentityRepairItemRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            id: row.get("id"),
            library_id: row.get("library_id"),
            kind: row.get("kind"),
            parent_id: row.get("parent_id"),
            imdb_id: row.get("imdb_id"),
            year: row.get("year"),
            tmdb_id: row.get("tmdb_id"),
            season_number: row.get("season_number"),
            episode_number: row.get("episode_number"),
            added_at: row.get("added_at"),
            row_json: row.get("row_json"),
        }
    }
}

struct IdentityRepairFileRow {
    id: i64,
    item_id: i64,
    path: String,
    size: i64,
    mtime: i64,
    row_json: String,
}

impl From<&mut Row<'_>> for IdentityRepairFileRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            id: row.get("id"),
            item_id: row.get("item_id"),
            path: row.get("path"),
            size: row.get("size"),
            mtime: row.get("mtime"),
            row_json: row.get("row_json"),
        }
    }
}

struct IdentityRepairWatchRow {
    user_id: i64,
    item_id: i64,
    position_ms: i64,
    duration_ms: Option<i64>,
    watched: i64,
    updated_at: i64,
    signal_phase: i64,
    signal_watched: i64,
}

impl From<&mut Row<'_>> for IdentityRepairWatchRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            user_id: row.get("user_id"),
            item_id: row.get("item_id"),
            position_ms: row.get("position_ms"),
            duration_ms: row.get("duration_ms"),
            watched: row.get("watched"),
            updated_at: row.get("updated_at"),
            signal_phase: row.get("signal_phase"),
            signal_watched: row.get("signal_watched"),
        }
    }
}

struct ShowIdentityRow(ShowIdentity);

impl From<&mut Row<'_>> for ShowIdentityRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(ShowIdentity {
            id: row.get("id"),
            title: row.get("title"),
            year: row.get("year"),
            tmdb_id: row.get("tmdb_id"),
            imdb_id: row.get("imdb_id"),
        })
    }
}

struct ShowFileRow(ShowFile);

impl From<&mut Row<'_>> for ShowFileRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(ShowFile {
            show_id: row.get("show_id"),
            episode_id: row.get("episode_id"),
            path: row.get("path"),
        })
    }
}

struct IdentityRepairOwnerRow {
    evidence_path: String,
    show_id: i64,
}

impl From<&mut Row<'_>> for IdentityRepairOwnerRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            evidence_path: row.get("evidence_path"),
            show_id: row.get("show_id"),
        }
    }
}

struct IdentityRepairCoherenceRow {
    kind: String,
    paths: String,
    anime: i64,
    items_json: String,
    files_json: String,
    watches_json: String,
}

impl From<&mut Row<'_>> for IdentityRepairCoherenceRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            kind: row.get("kind"),
            paths: row.get("paths"),
            anime: row.get("anime"),
            items_json: row.get("items_json"),
            files_json: row.get("files_json"),
            watches_json: row.get("watches_json"),
        }
    }
}

impl From<&mut Row<'_>> for SeriesHintRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            tmdb_id: row.get("tmdb_id"),
        }
    }
}

impl From<&mut Row<'_>> for DirectoryItemRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            evidence_path: row.get("evidence_path"),
            owns_season: row.get::<i64>("owns_season") != 0,
            item: ItemRow::from(&mut *row),
        }
    }
}

impl From<&mut Row<'_>> for ItemTitleRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            item_id: row.get("item_id"),
            title: row.get("title"),
        }
    }
}

impl HiqliteAuthStore {
    pub(super) async fn current_series_hint_outcome(
        &self,
        method: &'static str,
        library_id: i64,
        show_id: i64,
        tmdb_id: i64,
    ) -> Result<SeriesHintOutcome, StoreError> {
        let rows = self
            .client()
            .query_consistent_map::<SeriesHintRow, _>(
                method,
                "SELECT tmdb_id FROM items
                 WHERE id = $1 AND library_id = $2 AND kind = 'show'",
                params!(show_id, library_id),
            )
            .await
            .map_err(database_error)?;
        Ok(match rows.first().and_then(|row| row.tmdb_id) {
            Some(current_tmdb_id) if current_tmdb_id == tmdb_id => SeriesHintOutcome::AlreadyEqual,
            Some(current_tmdb_id) => SeriesHintOutcome::Conflict { current_tmdb_id },
            None => SeriesHintOutcome::MissingOrWrongKind,
        })
    }
}

impl From<&mut Row<'_>> for ArtworkInventoryItem {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            id: row.get("id"),
            poster_path: row.get("poster_path"),
            backdrop_path: row.get("backdrop_path"),
            logo_path: row.get("logo_path"),
        }
    }
}

impl From<&mut Row<'_>> for ItemRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            id: row.get("id"),
            library_id: row.get("library_id"),
            kind: row.get("kind"),
            parent_id: row.get("parent_id"),
            title: row.get("title"),
            sort_title: row.get("sort_title"),
            year: row.get("year"),
            overview: row.get("overview"),
            tmdb_id: row.get("tmdb_id"),
            imdb_id: row.get("imdb_id"),
            season_number: row.get("season_number"),
            episode_number: row.get("episode_number"),
            air_date: row.get("air_date"),
            runtime_ms: row.get("runtime_ms"),
            poster_path: row.get("poster_path"),
            backdrop_path: row.get("backdrop_path"),
            added_at: row.get("added_at"),
            updated_at: row.get("updated_at"),
            recorded_at: row.get("recorded_at"),
            tags: row.get("tags"),
            nfo_seeded_at: row.get("nfo_seeded_at"),
            artwork_attempted_at: row.get("artwork_attempted_at"),
            artwork_error: row.get("artwork_error"),
            genres: row.get("genres"),
            author: row.get("author"),
            book_work_id: row.get("book_work_id"),
            book_edition_id: row.get("book_edition_id"),
            book_metadata_source: row.get("book_metadata_source"),
            offloaded_at: row.get("offloaded_at"),
        }
    }
}

impl TryFrom<ItemRow> for Item {
    type Error = StoreError;

    fn try_from(row: ItemRow) -> Result<Self, Self::Error> {
        let kind = ItemKind::parse(&row.kind)
            .ok_or_else(|| StoreError::Database(format!("unknown item kind `{}`", row.kind)))?;
        let tags = serde_json::from_str(&row.tags)
            .map_err(|error| StoreError::Database(format!("tags: {error}")))?;
        let genres = serde_json::from_str(&row.genres)
            .map_err(|error| StoreError::Database(format!("genres: {error}")))?;
        let year = optional_i32(row.year, "year")?;
        let season_number = optional_i32(row.season_number, "season_number")?;
        let episode_number = optional_i32(row.episode_number, "episode_number")?;
        Ok(Self {
            id: row.id,
            library_id: row.library_id,
            kind,
            parent_id: row.parent_id,
            title: row.title,
            sort_title: row.sort_title,
            year,
            overview: row.overview,
            tmdb_id: row.tmdb_id,
            imdb_id: row.imdb_id,
            season_number,
            episode_number,
            air_date: row.air_date,
            runtime_ms: row.runtime_ms,
            poster_path: row.poster_path,
            backdrop_path: row.backdrop_path,
            added_at: row.added_at,
            updated_at: row.updated_at,
            recorded_at: row.recorded_at,
            tags,
            nfo_seeded_at: row.nfo_seeded_at,
            artwork_attempted_at: row.artwork_attempted_at,
            artwork_error: row.artwork_error,
            genres,
            author: row.author,
            book_work_id: row.book_work_id,
            book_edition_id: row.book_edition_id,
            book_metadata_source: row.book_metadata_source,
            offloaded_at: row.offloaded_at,
        })
    }
}

fn optional_i32(value: Option<i64>, field: &str) -> Result<Option<i32>, StoreError> {
    value
        .map(|value| {
            i32::try_from(value).map_err(|_| {
                StoreError::Database(format!("{field} value {value} exceeds the i32 range"))
            })
        })
        .transpose()
}

struct RecentItemRow {
    item: ItemRow,
    show_title: Option<String>,
    season_poster: Option<String>,
    show_backdrop: Option<String>,
}

struct HomePreviewRow {
    item: ItemRow,
    library_total: i64,
}

impl From<&mut Row<'_>> for HomePreviewRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            item: ItemRow::from(&mut *row),
            library_total: row.get("library_total"),
        }
    }
}

impl From<&mut Row<'_>> for RecentItemRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            item: ItemRow::from(&mut *row),
            show_title: row.get("rail_show_title"),
            season_poster: row.get("rail_season_poster"),
            show_backdrop: row.get("rail_show_backdrop"),
        }
    }
}

/// A `recently_added` row with the window flag `sql_source::recently_added`
/// appends to each card.
struct RecentWindowRow {
    recent: RecentItemRow,
    cut: bool,
}

impl From<&mut Row<'_>> for RecentWindowRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            recent: RecentItemRow::from(&mut *row),
            cut: row.get::<i64>("rail_window_cut") != 0,
        }
    }
}

impl TryFrom<RecentItemRow> for RecentItem {
    type Error = StoreError;

    fn try_from(row: RecentItemRow) -> Result<Self, Self::Error> {
        Ok(Self {
            item: row.item.try_into()?,
            show_title: row.show_title,
            season_poster: row.season_poster,
            show_backdrop: row.show_backdrop,
        })
    }
}

struct CountRow {
    count: i64,
}

struct ArtworkFilenameRow {
    filename: String,
}

struct TitleLogoRow {
    item_id: i64,
    filename: String,
}

impl From<&mut Row<'_>> for TitleLogoRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            item_id: row.get("item_id"),
            filename: row.get("filename"),
        }
    }
}

impl From<&mut Row<'_>> for ArtworkFilenameRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            filename: row.get("filename"),
        }
    }
}

impl From<&mut Row<'_>> for CountRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            count: row.get("count"),
        }
    }
}

struct IdRow {
    id: i64,
}

const FILE_COLS: &str = concat!(
    "id, item_id, path, size, mtime, duration_ms, container, video_codec, \
     video_profile, width, height, bit_depth, hdr, bitrate, audio_streams, \
     subtitle_streams, scanned_at, hdr_format, audio_offset_ms, \
     dv_profile, dv_level, dv_bl_compat_id, dv_el_present, dv_rpu_present, \
     (probe_json IS NOT NULL) AS probed, video_codec_tag, field_order, \
     max_cll, max_fall, mastering_max_luminance, luminance_source, ",
    crate::scan::audio_equivalence::file_graft_projection!(),
    ", ",
    super::downloaded_subtitles::file_track_projection!(),
    ", ",
    crate::scan::probe::file_in_band_projection!(),
    ", ",
    super::hdr10plus_authored::hdr10plus_authored_projection!()
);

fn planning_snapshot_from_rows(
    rows: Vec<PlanningSnapshotRow>,
) -> Result<BoundedPlaybackPlanningSnapshot, StoreError> {
    let row = match rows.into_iter().next() {
        Some(PlanningSnapshotRow(Some(row))) => row,
        Some(PlanningSnapshotRow(None)) => {
            return Ok(BoundedPlaybackPlanningSnapshot::CapacityExceeded)
        }
        None => return Ok(BoundedPlaybackPlanningSnapshot::Missing),
    };
    let settings = serde_json::from_str(&row.settings)
        .map_err(|error| StoreError::Database(error.to_string()))?;
    let capacity = super::PlanningCapacity::from_statement(
        &settings,
        &row.capacity_catalog,
        row.capacity_marker.as_deref(),
    );
    Ok(BoundedPlaybackPlanningSnapshot::Found(Box::new(
        super::PlaybackPlanningSnapshot {
            file: row.file.try_into()?,
            probe_json: row.probe_json,
            generation: row.generation,
            settings,
            capacity,
            item_title: row.item_title,
        },
    )))
}

struct PlanningSnapshotFields {
    file: FileRow,
    probe_json: Option<String>,
    generation: i64,
    settings: String,
    item_title: Option<String>,
    capacity_catalog: String,
    capacity_marker: Option<String>,
}

struct PlanningSnapshotRow(Option<PlanningSnapshotFields>);

impl From<&mut Row<'_>> for PlanningSnapshotRow {
    fn from(row: &mut Row<'_>) -> Self {
        if row.get::<i64>("planning_capacity_ok") == 0 {
            return Self(None);
        }
        Self(Some(PlanningSnapshotFields {
            file: FileRow::from(&mut *row),
            probe_json: row.get("planning_probe"),
            generation: row.get("planning_generation"),
            settings: row.get("planning_settings"),
            item_title: row.get("planning_item_title"),
            capacity_catalog: row.get("planning_capacity_catalog"),
            capacity_marker: row.get("planning_capacity_marker"),
        }))
    }
}

struct FileRow {
    id: i64,
    item_id: i64,
    path: String,
    size: i64,
    mtime: i64,
    duration_ms: Option<i64>,
    container: Option<String>,
    video_codec: Option<String>,
    video_profile: Option<String>,
    width: Option<i64>,
    height: Option<i64>,
    bit_depth: Option<i64>,
    hdr: Option<String>,
    bitrate: Option<i64>,
    audio_streams: String,
    subtitle_streams: String,
    downloaded_subtitles: String,
    scanned_at: i64,
    hdr_format: Option<String>,
    audio_offset_ms: i64,
    dv_profile: Option<i64>,
    dv_level: Option<i64>,
    dv_bl_compat_id: Option<i64>,
    dv_el_present: Option<i64>,
    dv_rpu_present: Option<i64>,
    probed: i64,
    video_codec_tag: Option<String>,
    field_order: Option<String>,
    max_cll: Option<i64>,
    max_fall: Option<i64>,
    mastering_max_luminance: Option<i64>,
    luminance_source: Option<String>,
    audio_equivalence: Option<String>,
    dv_in_band_only: Option<i64>,
    hdr10plus_authored: Option<i64>,
}

impl From<&mut Row<'_>> for FileRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            id: row.get("id"),
            item_id: row.get("item_id"),
            path: row.get("path"),
            size: row.get("size"),
            mtime: row.get("mtime"),
            duration_ms: row.get("duration_ms"),
            container: row.get("container"),
            video_codec: row.get("video_codec"),
            video_profile: row.get("video_profile"),
            width: row.get("width"),
            height: row.get("height"),
            bit_depth: row.get("bit_depth"),
            hdr: row.get("hdr"),
            bitrate: row.get("bitrate"),
            audio_streams: row.get("audio_streams"),
            subtitle_streams: row.get("subtitle_streams"),
            downloaded_subtitles: row.get("downloaded_subtitles"),
            scanned_at: row.get("scanned_at"),
            hdr_format: row.get("hdr_format"),
            audio_offset_ms: row.get("audio_offset_ms"),
            dv_profile: row.get("dv_profile"),
            dv_level: row.get("dv_level"),
            dv_bl_compat_id: row.get("dv_bl_compat_id"),
            dv_el_present: row.get("dv_el_present"),
            dv_rpu_present: row.get("dv_rpu_present"),
            probed: row.get("probed"),
            video_codec_tag: row.get("video_codec_tag"),
            field_order: row.get("field_order"),
            max_cll: row.get("max_cll"),
            max_fall: row.get("max_fall"),
            mastering_max_luminance: row.get("mastering_max_luminance"),
            luminance_source: row.get("luminance_source"),
            audio_equivalence: row.get("audio_equivalence"),
            dv_in_band_only: row.get("dv_in_band_only"),
            hdr10plus_authored: row.get("hdr10plus_authored"),
        }
    }
}

impl TryFrom<FileRow> for MediaFile {
    type Error = StoreError;

    fn try_from(row: FileRow) -> Result<Self, Self::Error> {
        Self {
            downloaded_subtitles: Vec::new(),
            id: row.id,
            item_id: row.item_id,
            path: row.path.into(),
            size: row.size,
            mtime: row.mtime,
            duration_ms: row.duration_ms,
            container: row.container,
            video_codec: row.video_codec,
            video_codec_tag: row.video_codec_tag,
            field_order: row.field_order,
            video_profile: row.video_profile,
            width: row.width,
            height: row.height,
            bit_depth: row.bit_depth,
            hdr: row.hdr,
            hdr_format: row.hdr_format,
            bitrate: row.bitrate,
            audio_streams: serde_json::from_str(&row.audio_streams)
                .map_err(|error| StoreError::Database(format!("audio_streams: {error}")))?,
            subtitle_streams: serde_json::from_str(&row.subtitle_streams)
                .map_err(|error| StoreError::Database(format!("subtitle_streams: {error}")))?,
            scanned_at: row.scanned_at,
            audio_offset_ms: row.audio_offset_ms,
            probed: row.probed != 0,
            dolby_vision: DolbyVisionFacts {
                profile: row.dv_profile,
                level: row.dv_level,
                bl_compat_id: row.dv_bl_compat_id,
                el_present: row.dv_el_present.map(|value| value != 0),
                rpu_present: row.dv_rpu_present.map(|value| value != 0),
                in_band_only: row.dv_in_band_only.unwrap_or(0) != 0,
            },
            max_cll: row.max_cll,
            max_fall: row.max_fall,
            mastering_max_luminance: row.mastering_max_luminance,
            luminance_source: row.luminance_source,
            hdr10plus_authored: row.hdr10plus_authored.map(|value| value != 0),
            audio_equivalence: Vec::new(),
        }
        .with_audio_equivalence(row.audio_equivalence.as_deref())
        .with_downloaded_subtitles(&row.downloaded_subtitles)
        .map_err(database_error)
    }
}

struct ScalarRow {
    value: i64,
}

impl From<&mut Row<'_>> for ScalarRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            value: row.get("value"),
        }
    }
}

struct OptionalScalarRow {
    value: Option<i64>,
}

impl From<&mut Row<'_>> for OptionalScalarRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            value: row.get("value"),
        }
    }
}

struct PairRow {
    label: String,
    count: i64,
}

impl From<&mut Row<'_>> for PairRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            label: row.get("label"),
            count: row.get("count"),
        }
    }
}

struct ItemValueRow {
    item_id: i64,
    value: i64,
}

impl From<&mut Row<'_>> for ItemValueRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            item_id: row.get("item_id"),
            value: row.get("value"),
        }
    }
}

struct FactsSqlRow {
    item_id: i64,
    files: i64,
    bytes: i64,
    container: Option<String>,
    video_codec: Option<String>,
    height: Option<i64>,
    hdr: Option<String>,
    hdr_format: Option<String>,
    audio_streams: String,
}

impl From<&mut Row<'_>> for FactsSqlRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            item_id: row.get("item_id"),
            files: row.get("files"),
            bytes: row.get("bytes"),
            container: row.get("container"),
            video_codec: row.get("video_codec"),
            height: row.get("height"),
            hdr: row.get("hdr"),
            hdr_format: row.get("hdr_format"),
            audio_streams: row.get("audio_streams"),
        }
    }
}

struct PathRow {
    id: i64,
    path: String,
}

impl From<&mut Row<'_>> for PathRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            id: row.get("id"),
            path: row.get("path"),
        }
    }
}

struct ProbeJsonRow {
    probe_json: Option<String>,
}

struct RootFingerprintRow {
    fingerprint: String,
}

impl From<&mut Row<'_>> for RootFingerprintRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            fingerprint: row.get("fingerprint"),
        }
    }
}

#[derive(Clone, Copy)]
struct WatchRow {
    position_ms: i64,
    duration_ms: Option<i64>,
    watched: i64,
    updated_at: i64,
}

impl From<&mut Row<'_>> for WatchRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            position_ms: row.get("position_ms"),
            duration_ms: row.get("duration_ms"),
            watched: row.get("watched"),
            updated_at: row.get("updated_at"),
        }
    }
}

impl From<WatchRow> for WatchState {
    fn from(row: WatchRow) -> Self {
        Self {
            position_ms: row.position_ms,
            duration_ms: row.duration_ms,
            watched: row.watched != 0,
            updated_at: row.updated_at,
        }
    }
}

struct WatchMapRow {
    item_id: i64,
    state: WatchRow,
}

impl From<&mut Row<'_>> for WatchMapRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            item_id: row.get("item_id"),
            state: WatchRow::from(&mut *row),
        }
    }
}

/// How many offloaded leaves sit under each of `$1`'s items (JSON ids).
const OFFLOADED_COUNTS_SQL: &str = "WITH RECURSIVE tree(root, id) AS ( \
         SELECT id, id FROM items WHERE id IN (SELECT value FROM json_each($1)) \
         UNION \
         SELECT t.root, i.id FROM items i JOIN tree t ON i.parent_id = t.id \
     ) \
     SELECT t.root AS root, SUM(i.offloaded_at IS NOT NULL) AS offloaded, COUNT(*) AS leaves \
     FROM tree t JOIN items i ON i.id = t.id \
     WHERE i.kind IN ('movie', 'episode') \
     GROUP BY t.root HAVING SUM(i.offloaded_at IS NOT NULL) > 0";

struct OffloadedCountRow {
    root: i64,
    offloaded: i64,
    leaves: i64,
}

impl From<&mut Row<'_>> for OffloadedCountRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            root: row.get("root"),
            offloaded: row.get("offloaded"),
            leaves: row.get("leaves"),
        }
    }
}

struct RollupRow {
    root: i64,
    leaves: i64,
    watched: i64,
}

impl From<&mut Row<'_>> for RollupRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            root: row.get("root"),
            leaves: row.get("leaves"),
            watched: row.get("watched"),
        }
    }
}

struct InProgressRow {
    item: ItemRow,
    show_title: Option<String>,
    season_poster: Option<String>,
    show_backdrop: Option<String>,
    state: WatchRow,
}

impl From<&mut Row<'_>> for InProgressRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            item: ItemRow::from(&mut *row),
            show_title: row.get("rail_show_title"),
            season_poster: row.get("rail_season_poster"),
            show_backdrop: row.get("rail_show_backdrop"),
            state: WatchRow {
                position_ms: row.get("watch_position_ms"),
                duration_ms: row.get("watch_duration_ms"),
                watched: row.get("watch_watched"),
                updated_at: row.get("watch_updated_at"),
            },
        }
    }
}

impl TryFrom<InProgressRow> for InProgressItem {
    type Error = StoreError;

    fn try_from(row: InProgressRow) -> Result<Self, Self::Error> {
        Ok(Self {
            item: row.item.try_into()?,
            show_title: row.show_title,
            season_poster: row.season_poster,
            show_backdrop: row.show_backdrop,
            state: row.state.into(),
        })
    }
}

impl From<&mut Row<'_>> for ProbeJsonRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            probe_json: row.get("probe_json"),
        }
    }
}

impl From<&mut Row<'_>> for IdRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self { id: row.get("id") }
    }
}

fn items(rows: Vec<ItemRow>) -> Result<Vec<Item>, StoreError> {
    rows.into_iter().map(TryInto::try_into).collect()
}

fn one_item(rows: Vec<ItemRow>) -> Result<Option<Item>, StoreError> {
    rows.into_iter().next().map(TryInto::try_into).transpose()
}

fn files(rows: Vec<FileRow>) -> Result<Vec<MediaFile>, StoreError> {
    rows.into_iter().map(TryInto::try_into).collect()
}

fn one_file(rows: Vec<FileRow>) -> Result<Option<MediaFile>, StoreError> {
    rows.into_iter().next().map(TryInto::try_into).transpose()
}

fn recent_items(rows: Vec<RecentItemRow>) -> Result<Vec<RecentItem>, StoreError> {
    rows.into_iter().map(TryInto::try_into).collect()
}

fn fts_query(input: &str) -> Option<String> {
    crate::metadata::classification::fts_query(input)
}

fn ids_json(ids: &[i64]) -> Result<String, StoreError> {
    serde_json::to_string(ids).map_err(database_error)
}

fn reconcile_refusal(
    expected_fingerprint: Option<&str>,
    observed_fingerprint: &str,
    requested: u64,
    prune_limit: u64,
) -> Option<ReconcileOutcome> {
    if expected_fingerprint != Some(observed_fingerprint) {
        Some(ReconcileOutcome::RefusedRoot {
            expected: expected_fingerprint.unwrap_or("<unregistered>").to_owned(),
        })
    } else if requested > prune_limit {
        Some(ReconcileOutcome::RefusedPrune {
            requested,
            limit: prune_limit,
        })
    } else {
        None
    }
}

async fn scalar(
    method: &'static str,
    client: &TimedClient,
    sql: &'static str,
) -> Result<i64, StoreError> {
    scalar_with(method, client, sql.to_owned(), params!()).await
}

/// Whether library `library_id`'s configured paths are exactly the JSON set
/// `configured_paths` — the consistent read behind `ConfigurationChanged`.
pub(super) async fn library_paths_are(
    method: &'static str,
    client: &TimedClient,
    library_id: i64,
    configured_paths: &str,
) -> Result<bool, StoreError> {
    let sql = format!(
        "SELECT {} AS value",
        super::library_paths_are_sql("$1", "$2")
    );
    validate_sql(&sql)?;
    Ok(scalar_with(method, client, sql, params!(library_id, configured_paths)).await? != 0)
}

/// The replicated removal of a library's files `file_ids` (a JSON array),
/// taken only while its configured paths are still `configured_paths`: the
/// first statement takes the library's reconcile guard row under that
/// condition and every later one runs only under the guard. `lease` (the
/// five job-lease values) adds the publication fence to every statement.
/// Results: [0] guard taken, [1] files deleted, [2..=5] items pruned (the
/// folder staging INSERT counts folders), then folder delete, staging clear
/// and guard release.
pub(super) fn root_removal_statements(
    library_id: i64,
    configured_paths: &str,
    file_ids: &str,
    lease: Option<&hiqlite::Params>,
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    const GUARD: &str = "EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $1)";
    let paths_are = super::library_paths_are_sql("$1", "$2");
    let templates: Vec<(String, hiqlite::Params)> = vec![
        (
            format!(
                "INSERT INTO scan_reconcile_guards (library_id) SELECT $1 \
                 WHERE {paths_are} {{LEASE}} ON CONFLICT(library_id) DO NOTHING"
            ),
            params!(library_id, configured_paths),
        ),
        (
            format!(
                "DELETE FROM files WHERE item_id IN (SELECT id FROM items WHERE library_id = $1) \
                 AND id IN (SELECT value FROM json_each($2)) \
                 AND NOT EXISTS (SELECT 1 FROM dv_conversions d \
                                 WHERE d.file_id = files.id \
                                   AND d.state IN ('running', 'verified')) \
                 AND {GUARD} {{LEASE}}"
            ),
            params!(library_id, file_ids),
        ),
        (
            format!(
                "DELETE FROM items WHERE library_id = $1 AND {GUARD} \
                 AND {LEAF} {{LEASE}}",
                LEAF = crate::store::offload::fileless_prunable_leaf!()
            ),
            params!(library_id),
        ),
        (
            format!(
                "DELETE FROM items WHERE library_id = $1 AND {GUARD} AND kind = 'season' \
                 AND NOT EXISTS (SELECT 1 FROM items child \
                                WHERE child.parent_id = items.id AND child.kind = 'episode') {{LEASE}}"
            ),
            params!(library_id),
        ),
        (
            format!(
                "DELETE FROM items WHERE library_id = $1 AND {GUARD} AND kind = 'show' \
                 AND NOT EXISTS (SELECT 1 FROM items child \
                                WHERE child.parent_id = items.id AND child.kind = 'season') {{LEASE}}"
            ),
            params!(library_id),
        ),
        (
            format!(
                "WITH RECURSIVE descendants(root_id, id, kind) AS ( \
                     SELECT root.id, child.id, child.kind FROM items root \
                     LEFT JOIN items child ON child.parent_id = root.id \
                     WHERE root.library_id = $1 AND root.kind = 'folder' \
                     UNION SELECT descendants.root_id, child.id, child.kind \
                     FROM descendants JOIN items child ON child.parent_id = descendants.id \
                 ) INSERT INTO scan_reconcile_items (library_id, item_id) \
                   SELECT $1, items.id FROM items \
                   WHERE items.library_id = $1 AND items.kind = 'folder' AND {GUARD} \
                     AND NOT EXISTS (SELECT 1 FROM descendants \
                                     WHERE root_id = items.id AND kind != 'folder') {{LEASE}} \
                   ON CONFLICT(library_id, item_id) DO NOTHING"
            ),
            params!(library_id),
        ),
        (
            "DELETE FROM items WHERE library_id = $1 AND id IN \
                (SELECT item_id FROM scan_reconcile_items WHERE library_id = $1) {LEASE}"
                .to_owned(),
            params!(library_id),
        ),
        (
            "DELETE FROM scan_reconcile_items WHERE library_id = $1 {LEASE}".to_owned(),
            params!(library_id),
        ),
        (
            "DELETE FROM scan_reconcile_guards WHERE library_id = $1 {LEASE}".to_owned(),
            params!(library_id),
        ),
    ];
    templates
        .into_iter()
        .map(|(sql, mut bound)| {
            let fence = match lease {
                None => String::new(),
                Some(lease) => {
                    let first = bound.len() + 1;
                    bound.extend(lease.iter().cloned());
                    format!(
                        "AND EXISTS (SELECT 1 FROM job_leases WHERE resource = ${} \
                         AND owner_node_id = ${} AND fence = ${} AND revision = ${} \
                         AND expires_at_ms = ${})",
                        first,
                        first + 1,
                        first + 2,
                        first + 3,
                        first + 4
                    )
                }
            };
            let sql = sql.replace("{LEASE}", &fence);
            validate_sql(&sql)?;
            Ok((sql, bound))
        })
        .collect()
}

/// Read [`root_removal_statements`]' results. A guard that was not taken
/// means the paths changed — or, if they did not, another operation holds
/// the library's guard, which is an error like reconcile's.
pub(super) async fn root_removal_outcome(
    method: &'static str,
    client: &TimedClient,
    library_id: i64,
    configured_paths: &str,
    results: &[usize],
) -> Result<RootRemovalOutcome, StoreError> {
    if results.first().copied() != Some(1) {
        if !library_paths_are(method, client, library_id, configured_paths).await? {
            return Ok(RootRemovalOutcome::ConfigurationChanged);
        }
        return Err(StoreError::Database(
            "scan reconciliation guard was already held by another operation".to_owned(),
        ));
    }
    Ok(RootRemovalOutcome::Applied {
        deleted_files: results[1] as u64,
        pruned_items: results[2..=5].iter().map(|rows| *rows as u64).sum(),
    })
}

async fn scalar_with(
    method: &'static str,
    client: &TimedClient,
    sql: String,
    params: hiqlite::Params,
) -> Result<i64, StoreError> {
    client
        .query_consistent_map::<ScalarRow, _>(method, sql, params)
        .await
        .map_err(database_error)?
        .into_iter()
        .next()
        .map(|row| row.value)
        .ok_or_else(|| StoreError::Database("aggregate query returned no row".to_owned()))
}

async fn pairs(
    method: &'static str,
    client: &TimedClient,
    sql: &'static str,
) -> Result<Vec<(String, i64)>, StoreError> {
    let mut values: Vec<_> = client
        .query_consistent_map::<PairRow, _>(method, sql, params!())
        .await
        .map_err(database_error)?
        .into_iter()
        .map(|row| (row.label, row.count))
        .collect();
    values.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    Ok(values)
}

async fn local_scalar(
    method: &'static str,
    client: &TimedClient,
    sql: &'static str,
) -> Result<i64, StoreError> {
    client
        .query_map::<ScalarRow, _>(method, sql, params!())
        .await
        .map_err(database_error)?
        .into_iter()
        .next()
        .map(|row| row.value)
        .ok_or_else(|| StoreError::Database("aggregate query returned no row".to_owned()))
}

async fn local_pairs(
    method: &'static str,
    client: &TimedClient,
    sql: &'static str,
) -> Result<Vec<(String, i64)>, StoreError> {
    let mut values: Vec<_> = client
        .query_map::<PairRow, _>(method, sql, params!())
        .await
        .map_err(database_error)?
        .into_iter()
        .map(|row| (row.label, row.count))
        .collect();
    values.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    Ok(values)
}

#[cfg(test)]
mod query_helper_tests;

impl HiqliteAuthStore {
    pub(super) async fn local_get_item(&self, id: i64) -> Result<Option<Item>, StoreError> {
        one_item(
            self.client()
                .query_map::<ItemRow, _>(
                    "local_get_item",
                    format!("SELECT {ITEM_COLS} FROM items WHERE id = $1"),
                    params!(id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    pub(super) async fn local_offloaded_leaf_counts(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, crate::domain::LeafOffload>, StoreError> {
        if ids.is_empty() {
            return Ok(Default::default());
        }
        Ok(self
            .client()
            .query_map::<OffloadedCountRow, _>(
                "local_offloaded_leaf_counts",
                OFFLOADED_COUNTS_SQL,
                params!(ids_json(ids)?),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| {
                (
                    row.root,
                    crate::domain::LeafOffload {
                        offloaded: row.offloaded,
                        leaves: row.leaves,
                    },
                )
            })
            .collect())
    }

    pub(super) async fn local_title_logo(
        &self,
        item_id: i64,
    ) -> Result<Option<String>, StoreError> {
        Ok(self
            .client()
            .query_map::<ArtworkFilenameRow, _>(
                "local_title_logo",
                crate::store::title_logos::CURRENT,
                params!(item_id),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .map(|row| row.filename))
    }

    pub(super) async fn local_title_logos(
        &self,
        ids: &[i64],
    ) -> Result<HashMap<i64, String>, StoreError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids = ids_json(ids)?;
        Ok(self
            .client()
            .query_map::<TitleLogoRow, _>(
                "local_title_logos",
                crate::store::title_logos::CURRENT_FOR_ITEMS,
                params!(ids),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| (row.item_id, row.filename))
            .collect())
    }

    pub(super) async fn local_get_item_children(
        &self,
        parent_id: i64,
    ) -> Result<Vec<Item>, StoreError> {
        items(
            self.client()
                .query_map::<ItemRow, _>(
                    "local_get_item_children",
                    format!(
                        "SELECT {ITEM_COLS} FROM items WHERE parent_id = $1 \
                         ORDER BY (kind = 'folder') DESC, season_number, episode_number, \
                         (recorded_at IS NULL), recorded_at, sort_title"
                    ),
                    params!(parent_id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    pub(super) async fn local_list_top_items_in_genre(
        &self,
        library_id: i64,
        sort: ItemSort,
        offset: i64,
        limit: i64,
        genre: Option<&str>,
        presence: crate::domain::ItemPresence,
    ) -> Result<ItemPage, StoreError> {
        let presence = presence.sql();
        let order = item_sort_order_by(sort);
        const GENRE: &str = "($2 IS NULL OR EXISTS (SELECT 1 FROM json_each(items.genres) \
             WHERE value = $2 COLLATE NOCASE))";
        let count = self
            .client()
            .query_map::<CountRow, _>(
                "local_list_top_items_filtered",
                format!(
                    "SELECT COUNT(*) AS count FROM items \
                     WHERE library_id = $1 AND {TOP_LEVEL_ITEM_PREDICATE} AND {GENRE} \
                     AND {presence}"
                ),
                params!(library_id, genre),
            )
            .await
            .map_err(database_error)?;
        let total = count
            .first()
            .ok_or_else(|| StoreError::Database("item count returned no row".to_owned()))?
            .count;
        let page_sql = format!(
            "SELECT {ITEM_COLS} FROM items WHERE library_id = $1 \
             AND {TOP_LEVEL_ITEM_PREDICATE} AND {GENRE} AND {presence} \
             ORDER BY {order} LIMIT $3 OFFSET $4"
        );
        validate_sql(&page_sql)?;
        trace_statement("list_top_items_filtered.page", &page_sql);
        let page = items(
            self.client()
                .query_map::<ItemRow, _>(
                    "local_list_top_items_filtered",
                    page_sql,
                    params!(library_id, genre, limit, offset),
                )
                .await
                .map_err(database_error)?,
        )?;
        Ok(ItemPage { items: page, total })
    }

    pub(super) async fn local_home_preview_pages(
        &self,
        limit_per_library: i64,
    ) -> Result<Vec<HomePreviewPage>, StoreError> {
        let limit_per_library = limit_per_library.clamp(1, 24);
        let sql = crate::store::home_preview_sql(&item_cols("i"), "$1");
        validate_sql(&sql)?;
        trace_statement("home_preview_pages", &sql);
        let rows = self
            .client()
            .query_map::<HomePreviewRow, _>(
                "local_home_preview_pages",
                sql,
                params!(limit_per_library),
            )
            .await
            .map_err(database_error)?;
        let mut pages: Vec<HomePreviewPage> = Vec::new();
        for row in rows {
            let item: Item = row.item.try_into()?;
            match pages.last_mut() {
                Some(page) if page.library_id == item.library_id => page.items.push(item),
                _ => pages.push(HomePreviewPage {
                    library_id: item.library_id,
                    items: vec![item],
                    total: row.library_total,
                }),
            }
        }
        Ok(pages)
    }

    pub(super) async fn local_recently_added(
        &self,
        library_id: Option<i64>,
        limit: i64,
    ) -> Result<Vec<RecentItem>, StoreError> {
        self.recently_added_window("local_recently_added", library_id, limit, true)
            .await
    }

    /// `recently_added` from a widening window of the newest rows (K-05
    /// section 3.5; `sql_source::recently_added` states why it is exact).
    /// Each pass is complete for the state it read, so the passes need no
    /// shared snapshot. `local` reads this voter's state machine; otherwise
    /// the read is consistent (the Authority).
    async fn recently_added_window(
        &self,
        method: &'static str,
        library_id: Option<i64>,
        limit: i64,
        local: bool,
    ) -> Result<Vec<RecentItem>, StoreError> {
        let sql = super::sql_source::recently_added(&item_cols("i"), &item_cols("r")).hiqlite();
        validate_sql(&sql)?;
        let mut window_offset = super::sql_source::recently_added_first_window_offset(limit);
        loop {
            // Once per pass, as on the standalone store.
            trace_statement("recently_added", &sql);
            let rows = if local {
                self.client()
                    .query_map::<RecentWindowRow, _>(
                        method,
                        sql.clone(),
                        params!(library_id, window_offset, limit),
                    )
                    .await
            } else {
                self.client()
                    .query_consistent_map::<RecentWindowRow, _>(
                        method,
                        sql.clone(),
                        params!(library_id, window_offset, limit),
                    )
                    .await
            }
            .map_err(database_error)?;
            let cut = rows.first().is_some_and(|row| row.cut);
            let cards = i64::try_from(rows.len()).unwrap_or(i64::MAX);
            let items = recent_items(rows.into_iter().map(|row| row.recent).collect())?;
            if !cut || cards >= limit {
                return Ok(items);
            }
            window_offset = super::sql_source::recently_added_wider_window_offset(window_offset);
        }
    }

    pub(super) async fn local_get_file(&self, id: i64) -> Result<Option<MediaFile>, StoreError> {
        one_file(
            self.client()
                .query_map::<FileRow, _>(
                    "local_get_file",
                    format!("SELECT {FILE_COLS} FROM files WHERE id = $1"),
                    params!(id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    pub(super) async fn local_files_for_item(
        &self,
        item_id: i64,
    ) -> Result<Vec<MediaFile>, StoreError> {
        files(
            self.client()
                .query_map::<FileRow, _>(
                    "local_files_for_item",
                    format!(
                        "SELECT {FILE_COLS} FROM files WHERE item_id = $1 \
                         ORDER BY {BEST_FILE_ORDER}"
                    ),
                    params!(item_id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    pub(super) async fn local_child_counts(
        &self,
        ids: &[i64],
    ) -> Result<HashMap<i64, i64>, StoreError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids = ids_json(ids)?;
        Ok(self
            .client()
            .query_map::<ItemValueRow, _>(
                "local_child_counts",
                "SELECT parent_id AS item_id, COUNT(*) AS value FROM items \
                 WHERE parent_id IN (SELECT value FROM json_each($1)) GROUP BY parent_id",
                params!(ids),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| (row.item_id, row.value))
            .collect())
    }

    pub(super) async fn local_item_max_heights(
        &self,
        ids: &[i64],
    ) -> Result<HashMap<i64, i64>, StoreError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids = ids_json(ids)?;
        Ok(self
            .client()
            .query_map::<ItemValueRow, _>(
                "local_item_max_heights",
                format!(
                    "SELECT item_id, MAX({STANDARD_HEIGHT}) AS value FROM files \
                     WHERE height > 0 \
                       AND item_id IN (SELECT value FROM json_each($1)) GROUP BY item_id"
                ),
                params!(ids),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| (row.item_id, row.value))
            .collect())
    }

    pub(super) async fn local_item_media_facts(
        &self,
        ids: &[i64],
    ) -> Result<HashMap<i64, MediaFacts>, StoreError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids = ids_json(ids)?;
        Ok(self
            .client()
            .query_map::<FactsSqlRow, _>(
                "local_item_media_facts",
                format!(
                    "WITH ranked AS ( \
                         SELECT item_id, \
                                COUNT(*) OVER (PARTITION BY item_id) AS files, \
                                SUM(size) OVER (PARTITION BY item_id) AS bytes, \
                                ROW_NUMBER() OVER (PARTITION BY item_id \
                                    ORDER BY {BEST_FILE_ORDER}) AS pick, \
                                container, video_codec, {STANDARD_HEIGHT} AS standard_height, \
                                hdr, hdr_format, audio_streams \
                         FROM files WHERE item_id IN (SELECT value FROM json_each($1)) \
                     ) \
                     SELECT item_id, files, bytes, container, video_codec, \
                            standard_height AS height, hdr, \
                            hdr_format, audio_streams FROM ranked WHERE pick = 1"
                ),
                params!(ids),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| {
                let facts = FactsRow {
                    files: row.files,
                    bytes: row.bytes,
                    container: row.container,
                    video_codec: row.video_codec,
                    height: row.height,
                    hdr: row.hdr,
                    hdr_format: row.hdr_format,
                    audio: serde_json::from_str(&row.audio_streams).unwrap_or_default(),
                };
                (row.item_id, MediaFacts::from(facts))
            })
            .collect())
    }

    async fn read_playback_planning_snapshot(
        &self,
        file_id: i64,
        keys: &[&str],
        bounded: bool,
    ) -> Result<BoundedPlaybackPlanningSnapshot, StoreError> {
        use super::planning_capacity as capacity;
        if bounded && !capacity::bounded_key_sizes_fit(keys) {
            return Ok(BoundedPlaybackPlanningSnapshot::CapacityExceeded);
        }
        let keys = capacity::selected_keys(keys)?;
        let method = if bounded {
            "bounded_playback_planning_snapshot"
        } else {
            "playback_planning_snapshot"
        };
        let statement = if bounded {
            capacity::bounded_statement
        } else {
            capacity::statement
        };
        let rows = match self
            .client()
            .query_planning_map::<PlanningSnapshotRow>(
                method,
                statement(FILE_COLS, false),
                params!(file_id, keys.clone()),
            )
            .await?
        {
            Some(rows) => rows,
            // Discard the entire failed optional-schema read. Never combine
            // any setting or source data with the baseline statement.
            None => {
                self.client()
                    // authority: make one fresh baseline snapshot after the optional shape was unavailable.
                    .query_consistent_map::<PlanningSnapshotRow, _>(
                        method,
                        statement(FILE_COLS, true),
                        params!(file_id, keys),
                    )
                    .await?
            }
        };
        planning_snapshot_from_rows(rows)
    }

    /// [`super::MediaStore::playback_planning_snapshot`] from this node's
    /// replica, under the applied view's proof and floors.
    pub(super) async fn local_playback_planning_snapshot(
        &self,
        file_id: i64,
        keys: &[&str],
    ) -> Result<Option<super::PlaybackPlanningSnapshot>, StoreError> {
        self.read_local_playback_planning_snapshot(file_id, keys, false)
            .await?
            .into_unbounded()
    }

    /// The same replica read with the adaptive planning projection limits.
    pub(super) async fn local_bounded_playback_planning_snapshot(
        &self,
        file_id: i64,
        keys: &[&str],
    ) -> Result<BoundedPlaybackPlanningSnapshot, StoreError> {
        self.read_local_playback_planning_snapshot(file_id, keys, true)
            .await
    }

    async fn read_local_playback_planning_snapshot(
        &self,
        file_id: i64,
        keys: &[&str],
        bounded: bool,
    ) -> Result<BoundedPlaybackPlanningSnapshot, StoreError> {
        use super::planning_capacity as capacity;
        if bounded && !capacity::bounded_key_sizes_fit(keys) {
            return Ok(BoundedPlaybackPlanningSnapshot::CapacityExceeded);
        }
        let keys = capacity::selected_keys(keys)?;
        let (method, statement): (&str, fn(&str, bool) -> String) = if bounded {
            (
                "local_bounded_playback_planning_snapshot",
                capacity::bounded_statement,
            )
        } else {
            ("local_playback_planning_snapshot", capacity::statement)
        };
        let rows = self
            .client()
            .query_local_planning_map::<PlanningSnapshotRow>(
                method,
                statement(FILE_COLS, false),
                statement(FILE_COLS, true),
                params!(file_id, keys),
            )
            .await?;
        planning_snapshot_from_rows(rows)
    }

    pub(super) async fn local_get_file_probe_json(
        &self,
        file_id: i64,
    ) -> Result<Option<String>, StoreError> {
        Ok(self
            .client()
            .query_map::<ProbeJsonRow, _>(
                "local_get_file_probe_json",
                "SELECT probe_json FROM files WHERE id = $1",
                params!(file_id),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .and_then(|row| row.probe_json))
    }

    pub(super) async fn local_media_shape(
        &self,
        method: &'static str,
    ) -> Result<MediaShape, StoreError> {
        let probed = local_scalar(
            method,
            self.client(),
            "SELECT COUNT(*) AS value FROM files WHERE video_codec IS NOT NULL",
        )
        .await?;
        let unprobed = local_scalar(
            method,
            self.client(),
            "SELECT COUNT(*) AS value FROM files WHERE video_codec IS NULL",
        )
        .await?;
        let hdr = local_pairs(
            method,
            self.client(),
            "SELECT COALESCE(NULLIF(hdr,''),'sdr') AS label, COUNT(*) AS count \
             FROM files WHERE video_codec IS NOT NULL GROUP BY 1",
        )
        .await?;
        let hdr_4k = local_pairs(
            method,
            self.client(),
            "SELECT COALESCE(NULLIF(hdr,''),'sdr') AS label, COUNT(*) AS count \
             FROM files WHERE video_codec IS NOT NULL AND height >= 1600 GROUP BY 1",
        )
        .await?;
        let codecs = local_pairs(
            method,
            self.client(),
            "SELECT LOWER(video_codec) AS label, COUNT(*) AS count \
             FROM files WHERE video_codec IS NOT NULL GROUP BY 1",
        )
        .await?;
        let over_segmented_floor = local_scalar(
            method,
            self.client(),
            "SELECT COUNT(*) AS value FROM files WHERE bitrate >= 40000000",
        )
        .await?;
        let max_bitrate = self
            .client()
            .query_map::<OptionalScalarRow, _>(
                method,
                "SELECT MAX(bitrate) AS value FROM files",
                params!(),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .and_then(|row| row.value);
        Ok(MediaShape {
            probed,
            unprobed,
            hdr,
            hdr_4k,
            codecs,
            over_segmented_floor,
            max_bitrate,
        })
    }
}

/// The packet-sample walk's candidate page (`files_awaiting_dv_packet_sample`):
/// `$1` is the strictly-after id, `$2` the limit.
/// `instr` skips the documents that already hold the graft without parsing
/// any document.
const DV_PACKET_SAMPLE_CANDIDATES: &str =
    "SELECT id, path, size, mtime, scanned_at, probe_json FROM files \
      WHERE video_codec = 'hevc' AND (bit_depth IS NULL OR bit_depth >= 10) \
        AND dv_profile IS NULL AND (hdr IS NULL OR hdr <> 'dolby_vision') \
        AND probe_json IS NOT NULL \
        AND instr(probe_json, 'plurx_dv_packet_sample_v1') = 0 \
        AND id > $1 \
      ORDER BY id LIMIT $2";

/// The packet-sample promotion (`set_file_packet_sample_dolby_vision`): the
/// graft's field (`$1`) and value (`$2`), the Dolby Vision and frame columns
/// (`$3`..`$12`) and `scanned_at` (`$13`), fenced to the source identity and
/// probe publication (`$14`..`$18`), to a document with neither graft and to a
/// row with no Dolby Vision.
const DV_PACKET_SAMPLE_PROMOTION: &str = "UPDATE files SET probe_json = CASE $1 WHEN 'plurx_dv_layers_v1' THEN json_set(probe_json, '$.plurx_dv_layers_v1', json($2)) ELSE json_set(probe_json, '$.plurx_dv_packet_sample_v1', json($2)) END, hdr = 'dolby_vision', hdr_format = $3, dv_profile = $4, dv_level = $5, dv_bl_compat_id = $6, dv_el_present = $7, dv_rpu_present = $8, max_cll = $9, max_fall = $10, mastering_max_luminance = $11, luminance_source = $12, scanned_at = $13 WHERE id = $14 AND path = $15 AND size = $16 AND mtime = $17 AND scanned_at = $18 AND json_valid(probe_json) AND instr(probe_json, 'plurx_dv_packet_sample_v1') = 0 AND instr(probe_json, 'plurx_dv_layers_v1') = 0 AND dv_profile IS NULL AND (hdr IS NULL OR hdr <> 'dolby_vision')";

#[async_trait]
impl MediaStore for HiqliteAuthStore {
    async fn show_identity_evidence(
        &self,
        library_id: i64,
    ) -> Result<ShowIdentityEvidence, StoreError> {
        let shows = self
            .client()
            .query_map::<ShowIdentityRow, _>(
                "show_identity_evidence",
                "SELECT id, title, year, tmdb_id, imdb_id FROM items WHERE library_id = $1 AND kind = 'show' ORDER BY id",
                params!(library_id),
            )
            .await
            .map_err(database_error)?;
        let files = self
            .client()
            .query_map::<ShowFileRow, _>(
                "show_identity_evidence",
                "SELECT season.parent_id AS show_id, episode.id AS episode_id, f.path AS path \
                 FROM files f JOIN items episode ON episode.id = f.item_id AND episode.kind = 'episode' \
                 JOIN items season ON season.id = episode.parent_id AND season.kind = 'season' \
                 WHERE episode.library_id = $1 AND season.parent_id IS NOT NULL ORDER BY f.id",
                params!(library_id),
            )
            .await
            .map_err(database_error)?;
        Ok(ShowIdentityEvidence {
            shows: shows.into_iter().map(|row| row.0).collect(),
            files: files.into_iter().map(|row| row.0).collect(),
        })
    }

    async fn identity_repair_snapshot(
        &self,
        library_id: i64,
        show_ids: &[i64],
    ) -> Result<IdentityRepairSnapshot, StoreError> {
        if !(IDENTITY_REPAIR_SHOWS_MIN..=IDENTITY_REPAIR_SHOWS_MAX).contains(&show_ids.len())
            || show_ids.iter().any(|id| *id <= 0)
        {
            return Err(StoreError::Task(
                "invalid identity repair show IDs".to_owned(),
            ));
        }
        let mut sorted_ids = show_ids.to_vec();
        sorted_ids.sort_unstable();
        if sorted_ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(StoreError::Task(
                "duplicate identity repair show ID".to_owned(),
            ));
        }
        let ids_json = serde_json::to_string(&sorted_ids).map_err(database_error)?;
        let library = self
            .client()
            .query_consistent_map::<IdentityRepairLibraryRow, _>(
                "identity_repair_snapshot",
                "SELECT kind, paths, anime FROM libraries WHERE id = $1",
                params!(library_id),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .ok_or_else(|| StoreError::Task("identity repair library not found".to_owned()))?;
        let item_rows = self
            .client()
            .query_consistent_map::<IdentityRepairItemRow, _>("identity_repair_snapshot", 
                format!(
                    "WITH requested(id) AS (SELECT value FROM json_each($1)), \
                          selected(id) AS ( \
                            SELECT id FROM requested \
                            UNION SELECT i.id FROM items i JOIN requested r ON i.parent_id = r.id \
                            UNION SELECT e.id FROM items e JOIN items s ON s.id = e.parent_id \
                                 JOIN requested r ON s.parent_id = r.id) \
                     SELECT id, library_id, kind, parent_id, tmdb_id, imdb_id, year, season_number, \
                            episode_number, added_at, json_array({IDENTITY_REPAIR_ITEM_COLS}) AS row_json \
                       FROM items WHERE id IN (SELECT id FROM selected) ORDER BY id"
                ),
                params!(ids_json.as_str()),
            )
            .await
            .map_err(database_error)?;
        let items = item_rows
            .into_iter()
            .map(|row| IdentityRepairItem {
                id: row.id,
                library_id: row.library_id,
                kind: row.kind,
                parent_id: row.parent_id,
                imdb_id: row.imdb_id,
                year: row.year,
                tmdb_id: row.tmdb_id,
                season_number: row.season_number,
                episode_number: row.episode_number,
                added_at: row.added_at,
                row: row.row_json,
            })
            .collect::<Vec<_>>();
        if items.iter().filter(|item| item.kind == "season").count() > IDENTITY_REPAIR_SEASONS_MAX
            || items.iter().filter(|item| item.kind == "episode").count()
                > IDENTITY_REPAIR_EPISODES_MAX
        {
            return Err(StoreError::Task("repair_too_large".to_owned()));
        }
        let item_ids = items.iter().map(|item| item.id).collect::<Vec<_>>();
        let item_ids_json = serde_json::to_string(&item_ids).map_err(database_error)?;
        let file_rows = self
            .client()
            .query_consistent_map::<IdentityRepairFileRow, _>("identity_repair_snapshot", 
                format!(
                    "SELECT id, item_id, path, size, mtime, json_array({IDENTITY_REPAIR_FILE_COLS}) AS row_json \
                       FROM files WHERE item_id IN (SELECT value FROM json_each($1)) ORDER BY id"
                ),
                params!(item_ids_json.as_str()),
            )
            .await
            .map_err(database_error)?;
        let files = file_rows
            .into_iter()
            .map(|row| IdentityRepairFile {
                id: row.id,
                item_id: row.item_id,
                path: row.path,
                size: row.size,
                mtime: row.mtime,
                row: row.row_json,
            })
            .collect::<Vec<_>>();
        if files.len() > IDENTITY_REPAIR_FILES_MAX {
            return Err(StoreError::Task("repair_too_large".to_owned()));
        }
        let watches = self
            .client()
            .query_consistent_map::<IdentityRepairWatchRow, _>(
                "identity_repair_snapshot",
                "SELECT user_id, item_id, position_ms, duration_ms, watched, updated_at, signal_phase, signal_watched \
                   FROM watch_state WHERE item_id IN (SELECT value FROM json_each($1)) \
                  ORDER BY item_id, user_id",
                params!(item_ids_json.as_str()),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| IdentityRepairWatch {
                user_id: row.user_id,
                item_id: row.item_id,
                position_ms: row.position_ms,
                duration_ms: row.duration_ms,
                watched: row.watched != 0,
                updated_at: row.updated_at,
                signal_phase: row.signal_phase,
                signal_watched: row.signal_watched,
            })
            .collect::<Vec<_>>();
        if watches.len() > IDENTITY_REPAIR_WATCHES_MAX {
            return Err(StoreError::Task("repair_too_large".to_owned()));
        }
        let mut directories = files
            .iter()
            .filter_map(|file| super::repair_show_directory(&file.path))
            .collect::<Vec<_>>();
        directories.sort();
        directories.dedup();
        let mut directory_owner_ids = Vec::new();
        let mut directory_guard_rows = Vec::new();
        for directory in &directories {
            let (lower, upper) = directory_family_path_bounds(directory)?;
            let owners = self
                .client()
                .query_consistent_map::<IdentityRepairOwnerRow, _>("identity_repair_snapshot", 
                    "SELECT f.path AS evidence_path, show.id AS show_id \
                       FROM files f INDEXED BY sqlite_autoindex_files_1 \
                       JOIN items episode ON episode.id = f.item_id AND episode.kind = 'episode' \
                       JOIN items season ON season.id = episode.parent_id AND season.kind = 'season' \
                       JOIN items show ON show.id = season.parent_id AND show.kind = 'show' \
                      WHERE f.path >= $1 AND f.path < $2 AND show.library_id = $3 \
                        AND season.library_id = $3 AND episode.library_id = $3",
                    params!(lower, upper, library_id),
                )
                .await
                .map_err(database_error)?;
            for owner in owners {
                directory_guard_rows.push(
                    serde_json::to_string(&(&owner.evidence_path, owner.show_id))
                        .map_err(database_error)?,
                );
                if crate::store::repair_directory_owner(&owner.evidence_path, directory) {
                    directory_owner_ids.push(owner.show_id);
                }
            }
        }
        directory_owner_ids.sort_unstable();
        directory_owner_ids.dedup();
        directory_guard_rows.sort_unstable();
        directory_guard_rows.dedup();

        let retiring_ids = super::plan_identity_repair(IdentityRepairSnapshot {
            library_id,
            library_anime: library.anime != 0,
            library_kind: library.kind.clone(),
            library_paths: library.paths.clone(),
            input_show_ids: sorted_ids.clone(),
            items: items.clone(),
            files: files.clone(),
            watches: watches.clone(),
            directory_owner_ids: directory_owner_ids.clone(),
            directory_guard_rows: directory_guard_rows.clone(),
            dependency_rows: Vec::new(),
            blockers: Vec::new(),
        })?
        .retired_item_ids;
        let retiring_ids_json = serde_json::to_string(&retiring_ids).map_err(database_error)?;

        let mut blockers = Vec::new();
        for (code, sql, detail) in [
            (
                "reading_state",
                "SELECT COUNT(*) AS count FROM reading_state WHERE item_id IN (SELECT value FROM json_each($1))",
                "reading-state rows reference selected items",
            ),
            (
                "scan_reconcile_items",
                "SELECT COUNT(*) AS count FROM scan_reconcile_items WHERE item_id IN (SELECT value FROM json_each($1))",
                "reconciliation rows reference selected items",
            ),
            (
                "classification_overrides",
                "SELECT COUNT(*) AS count FROM media_classifications WHERE item_id IN (SELECT value FROM json_each($1)) AND (json_array_length(overrides, '$.include') > 0 OR json_array_length(overrides, '$.exclude') > 0)",
                "selected items have manual classification overrides",
            ),
            (
                "library_channel_entries",
                "SELECT COUNT(*) AS count FROM library_channel_entries WHERE item_id IN (SELECT value FROM json_each($1)) OR show_id IN (SELECT value FROM json_each($1))",
                "channel entries reference selected items",
            ),
            (
                "active_media_session",
                "SELECT COUNT(*) AS count FROM media_sessions s WHERE s.state IN ('starting','active') AND (EXISTS (SELECT 1 FROM json_tree(s.recipe_json) j JOIN json_each($1) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id')) OR EXISTS (SELECT 1 FROM json_tree(s.response_json) j JOIN json_each($1) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id')))",
                "active media sessions reference selected items",
            ),
            (
                "channel_session_recipe",
                "SELECT COUNT(*) AS count FROM library_channel_session_recipes r WHERE EXISTS (SELECT 1 FROM json_tree(r.recipe_json) j JOIN json_each($1) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id'))",
                "channel session recipes reference selected items",
            ),
            (
                "watched_outbox",
                "SELECT COUNT(*) AS count FROM watched_outbox o WHERE EXISTS (SELECT 1 FROM json_tree(o.payload) j JOIN json_each($1) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id'))",
                "watched outbox payloads reference selected items",
            ),
            (
                "dvr_recording",
                "SELECT COUNT(*) AS count FROM dvr_recordings WHERE item_id IN (SELECT value FROM json_each($1))",
                "DVR recordings reference selected items",
            ),
        ] {
            let count = self
                .client()
                .query_consistent_map::<CountRow, _>("identity_repair_snapshot", sql, params!(retiring_ids_json.as_str()))
                .await
                .map_err(database_error)?
                .first()
                .map(|row| row.count)
                .unwrap_or_default();
            if count != 0 {
                blockers.push(IdentityRepairBlocker {
                    code: code.to_owned(),
                    detail: format!("{count} {detail}"),
                });
            }
        }
        let artwork_table_exists = self
            .client()
            .query_consistent_map::<CountRow, _>("identity_repair_snapshot", 
                "SELECT COUNT(*) AS count FROM sqlite_master WHERE type='table' AND name='cluster_artwork_repairs'",
                params!(),
            )
            .await
            .map_err(database_error)?
            .first()
            .is_some_and(|row| row.count == 1);
        if artwork_table_exists {
            let count = self
                .client()
                .query_consistent_map::<CountRow, _>("identity_repair_snapshot", 
                    "SELECT COUNT(*) AS count FROM cluster_artwork_repairs WHERE item_id IN (SELECT value FROM json_each($1))",
                    params!(retiring_ids_json.as_str()),
                )
                .await
                .map_err(database_error)?
                .first()
                .map(|row| row.count)
                .unwrap_or_default();
            if count != 0 {
                blockers.push(IdentityRepairBlocker {
                    code: "artwork_repair".to_owned(),
                    detail: format!("{count} artwork repairs reference selected items"),
                });
            }
        }
        let recipe_count = self
            .client()
            .query_consistent_map::<CountRow, _>("identity_repair_snapshot", 
                "SELECT COUNT(*) AS count FROM library_channels c WHERE EXISTS ( \
                    SELECT 1 FROM json_each($1) ids WHERE \
                       EXISTS (SELECT 1 FROM json_each(c.recipe_json, '$.include_item_ids') WHERE value = ids.value) \
                    OR EXISTS (SELECT 1 FROM json_each(c.recipe_json, '$.exclude_item_ids') WHERE value = ids.value) \
                    OR EXISTS (SELECT 1 FROM json_each(c.recipe_json, '$.include_show_ids') WHERE value = ids.value) \
                    OR EXISTS (SELECT 1 FROM json_each(c.recipe_json, '$.exclude_show_ids') WHERE value = ids.value))",
                params!(retiring_ids_json.as_str()),
            )
            .await
            .map_err(database_error)?
            .first()
            .map(|row| row.count)
            .unwrap_or_default();
        if recipe_count != 0 {
            blockers.push(IdentityRepairBlocker {
                code: "library_channel_recipe".to_owned(),
                detail: format!("{recipe_count} channel recipes reference selected items"),
            });
        }
        // The planner must not fingerprint a hybrid assembled across Raft
        // commits. Re-read every mutable core row in one leader query and
        // accept the assembled preview only when it equals that single SQL
        // snapshot. Apply independently revalidates dependencies and owners
        // inside its atomic guard.
        let expected_items = serde_json::to_string(
            &items
                .iter()
                .map(|item| item.row.clone())
                .collect::<Vec<_>>(),
        )
        .map_err(database_error)?;
        let expected_files = serde_json::to_string(
            &files
                .iter()
                .map(|file| file.row.clone())
                .collect::<Vec<_>>(),
        )
        .map_err(database_error)?;
        let expected_watch_rows = watches
            .iter()
            .map(|watch| {
                serde_json::to_string(&(
                    watch.user_id,
                    watch.item_id,
                    watch.position_ms,
                    watch.duration_ms,
                    i64::from(watch.watched),
                    watch.updated_at,
                    watch.signal_phase,
                    watch.signal_watched,
                ))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        let expected_watches =
            serde_json::to_string(&expected_watch_rows).map_err(database_error)?;
        let coherent = self
            .client()
            .query_consistent_map::<IdentityRepairCoherenceRow, _>("identity_repair_snapshot", 
                format!(
                    "SELECT $1 AS requested_library_id,l.kind,l.paths,l.anime, \
                       COALESCE((WITH requested(id) AS (SELECT value FROM json_each($2)), selected(id) AS ( \
                         SELECT id FROM requested UNION SELECT i.id FROM items i JOIN requested r ON i.parent_id=r.id \
                         UNION SELECT e.id FROM items e JOIN items s ON s.id=e.parent_id JOIN requested r ON s.parent_id=r.id) \
                         SELECT json_group_array(row_json) FROM (SELECT json_array({IDENTITY_REPAIR_ITEM_COLS}) AS row_json \
                         FROM items WHERE id IN (SELECT id FROM selected) ORDER BY id)), '[]') AS items_json, \
                       COALESCE((SELECT json_group_array(row_json) FROM (SELECT json_array({IDENTITY_REPAIR_FILE_COLS}) AS row_json \
                         FROM files WHERE item_id IN (SELECT value FROM json_each($3)) ORDER BY id)), '[]') AS files_json, \
                       COALESCE((SELECT json_group_array(row_json) FROM (SELECT json_array(user_id,item_id,position_ms,duration_ms,watched,updated_at,signal_phase,signal_watched) AS row_json \
                         FROM watch_state WHERE item_id IN (SELECT value FROM json_each($3)) ORDER BY item_id,user_id)), '[]') AS watches_json \
                     FROM libraries l WHERE l.id=$1"
                ),
                params!(library_id, ids_json.as_str(), item_ids_json.as_str()),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .ok_or_else(|| StoreError::Task("identity repair library not found".to_owned()))?;
        if coherent.kind != library.kind
            || coherent.paths != library.paths
            || coherent.anime != library.anime
            || coherent.items_json != expected_items
            || coherent.files_json != expected_files
            || coherent.watches_json != expected_watches
        {
            return Err(StoreError::Task(
                "identity repair snapshot changed during preview; retry".to_owned(),
            ));
        }
        Ok(IdentityRepairSnapshot {
            library_id,
            library_anime: library.anime != 0,
            library_kind: library.kind,
            library_paths: library.paths,
            input_show_ids: sorted_ids,
            items,
            files,
            watches,
            directory_owner_ids,
            directory_guard_rows,
            dependency_rows: artwork_table_exists
                .then(|| "artwork_table_present".to_owned())
                .into_iter()
                .collect(),
            blockers,
        })
    }

    async fn item_by_external_id(
        &self,
        kind: ItemKind,
        tmdb_id: Option<i64>,
        imdb_id: Option<&str>,
    ) -> Result<Option<Item>, StoreError> {
        let imdb_id = imdb_id.filter(|value| !value.is_empty());
        if tmdb_id.is_none() && imdb_id.is_none() {
            return Ok(None);
        }
        let sql = super::sql_source::item_by_external_id(ITEM_COLS).hiqlite();
        trace_statement("item_by_external_id", &sql);
        one_item(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "item_by_external_id",
                    sql,
                    params!(kind.as_str(), tmdb_id, imdb_id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn find_movie(
        &self,
        library_id: i64,
        title: &str,
        year: Option<i32>,
    ) -> Result<Option<Item>, StoreError> {
        one_item(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "find_movie",
                    format!(
                        "SELECT {ITEM_COLS} FROM items WHERE library_id = $1 \
                         AND kind = 'movie' AND title = $2 COLLATE NOCASE AND year IS $3"
                    ),
                    params!(library_id, title, year),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn find_offloaded_movie(
        &self,
        library_id: i64,
        tmdb_id: Option<i64>,
        imdb_id: Option<&str>,
    ) -> Result<Option<Item>, StoreError> {
        one_item(
            self.client()
                // authority: the returning file must attach to the committed offloaded identity.
                .query_consistent_map::<ItemRow, _>(
                    "find_offloaded_movie",
                    format!(
                        "SELECT {ITEM_COLS} FROM items WHERE library_id = $1 \
                         AND kind = 'movie' AND offloaded_at IS NOT NULL \
                         AND (($2 IS NOT NULL AND tmdb_id = $2) OR ($3 IS NOT NULL AND imdb_id = $3)) \
                         ORDER BY id LIMIT 1"
                    ),
                    params!(library_id, tmdb_id, imdb_id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn find_offloaded_episode(
        &self,
        library_id: i64,
        series_tmdb_id: i64,
        season_number: i32,
        episode_number: i32,
    ) -> Result<Option<Item>, StoreError> {
        one_item(
            self.client()
                // authority: the returning episode must attach to the committed offloaded identity.
                .query_consistent_map::<ItemRow, _>(
                    "find_offloaded_episode",
                    format!(
                        "SELECT {} FROM items e \
                         JOIN items s ON s.id = e.parent_id AND s.kind = 'season' \
                         JOIN items sh ON sh.id = s.parent_id AND sh.kind = 'show' \
                         WHERE e.library_id = $1 AND e.kind = 'episode' \
                           AND e.offloaded_at IS NOT NULL \
                           AND sh.tmdb_id = $2 AND s.season_number = $3 AND e.episode_number = $4 \
                         ORDER BY e.id LIMIT 1",
                        item_cols("e")
                    ),
                    params!(library_id, series_tmdb_id, season_number, episode_number),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn offloaded_leaf_counts(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, crate::domain::LeafOffload>, StoreError> {
        if ids.is_empty() {
            return Ok(Default::default());
        }
        let rows = self
            .client()
            // authority: authoritative callers need the committed offload state for these roots.
            .query_consistent_map::<OffloadedCountRow, _>(
                "offloaded_leaf_counts",
                OFFLOADED_COUNTS_SQL,
                params!(ids_json(ids)?),
            )
            .await
            .map_err(database_error)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                (
                    row.root,
                    crate::domain::LeafOffload {
                        offloaded: row.offloaded,
                        leaves: row.leaves,
                    },
                )
            })
            .collect())
    }

    async fn find_movies_by_directory(
        &self,
        library_id: i64,
        directory: &str,
    ) -> Result<Vec<Item>, StoreError> {
        let directory = directory_family_identity(normalized_directory(directory)?);
        let directory = directory.as_str();
        let (lower, upper) = directory_family_path_bounds(directory)?;
        let item_columns = item_cols("movie");
        let rows = self
            .client()
            .query_consistent_map::<DirectoryItemRow, _>(
                "find_movies_by_directory",
                format!(
                    "SELECT f.path AS evidence_path, 0 AS owns_season, {item_columns} \
                     FROM files f INDEXED BY sqlite_autoindex_files_1 \
                     JOIN items movie ON movie.id = f.item_id AND movie.kind = 'movie' \
                     WHERE f.path >= $1 AND f.path < $2 AND movie.library_id = $3"
                ),
                params!(lower, upper, library_id),
            )
            .await
            .map_err(database_error)?;
        let mut candidates = HashMap::<i64, Item>::new();
        for row in rows {
            if directory_matches_movie_path(&row.evidence_path, directory) {
                let item = Item::try_from(row.item)?;
                candidates.entry(item.id).or_insert(item);
            }
        }
        let mut candidates = candidates.into_values().collect::<Vec<_>>();
        candidates.sort_by_key(|item| (item.added_at, item.id));
        Ok(candidates)
    }

    async fn find_book(
        &self,
        library_id: i64,
        kind: ItemKind,
        title: &str,
        year: Option<i32>,
        identity_path: Option<&str>,
    ) -> Result<Option<Item>, StoreError> {
        debug_assert!(matches!(kind, ItemKind::Book | ItemKind::Audiobook));
        one_item(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "find_book",
                    format!(
                        "SELECT {ITEM_COLS} FROM items WHERE library_id = $1 \
                         AND kind = $2 AND (($3 IS NOT NULL AND EXISTS (SELECT 1 FROM files f \
                           WHERE f.item_id = items.id AND (f.path = $3 OR ( \
                             substr(f.path, 1, length($3)) = $3 AND \
                             substr(f.path, length($3) + 1, 1) = '/')))) \
                         OR ($3 IS NULL AND title = $4 COLLATE NOCASE AND year IS $5))"
                    ),
                    params!(library_id, kind.as_str(), identity_path, title, year),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn find_show(
        &self,
        library_id: i64,
        title: &str,
        year: Option<i32>,
    ) -> Result<Option<Item>, StoreError> {
        one_item(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "find_show",
                    format!(
                        "SELECT {ITEM_COLS} FROM items WHERE library_id = $1 \
                         AND kind = 'show' AND title = $2 COLLATE NOCASE \
                         AND ($3 IS NULL OR year IS NULL OR year = $3) \
                         ORDER BY (year = $3) DESC"
                    ),
                    params!(library_id, title, year),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn scan_show_candidates(
        &self,
        library_id: i64,
        title: &str,
        year: Option<i32>,
        series_tmdb: Option<i64>,
    ) -> Result<Vec<Item>, StoreError> {
        items(
            self.client()
                // authority: a scan must see the show a peer or its previous file just committed; a lagging replica would split the series again.
                .query_consistent_map::<ItemRow, _>(
                    "scan_show_candidates",
                    format!(
                        "SELECT {ITEM_COLS} FROM items WHERE library_id = $1 AND kind = 'show'
                     AND (($2 IS NOT NULL AND tmdb_id = $2)
                       OR ($2 IS NULL AND title = $3 COLLATE NOCASE
                       AND ($4 IS NULL OR year IS NULL OR year = $4)))
                     ORDER BY (year = $4) DESC, id LIMIT 2"
                    ),
                    params!(library_id, series_tmdb, title, year),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn find_shows_by_directory(
        &self,
        library_id: i64,
        directory: &str,
        season_number: i32,
        declared_flat: bool,
    ) -> Result<Vec<Item>, StoreError> {
        let directory = normalized_directory(directory)?;
        let (lower, upper) = directory_family_path_bounds(directory)?;
        let item_columns = item_cols("show");
        let rows = self
            .client()
            .query_consistent_map::<DirectoryItemRow, _>(
                "find_shows_by_directory",
                format!(
                    "WITH bounds AS (SELECT $1 AS lower_path, $2 AS upper_path, \
                                            $3 AS library_id, $4 AS season_number) \
                     SELECT f.path AS evidence_path, \
                            CASE WHEN EXISTS(SELECT 1 FROM items owned \
                                             WHERE owned.parent_id = show.id \
                                               AND owned.kind = 'season' \
                                               AND owned.library_id = bounds.library_id \
                                               AND owned.season_number = bounds.season_number) \
                                 THEN 1 ELSE 0 END AS owns_season, \
                            {item_columns} \
                     FROM bounds \
                     JOIN files f INDEXED BY sqlite_autoindex_files_1 \
                       ON f.path >= bounds.lower_path AND f.path < bounds.upper_path \
                     JOIN items episode ON episode.id = f.item_id AND episode.kind = 'episode' \
                     JOIN items season ON season.id = episode.parent_id AND season.kind = 'season' \
                     JOIN items show ON show.id = season.parent_id AND show.kind = 'show' \
                     WHERE episode.library_id = bounds.library_id \
                       AND season.library_id = bounds.library_id \
                       AND show.library_id = bounds.library_id"
                ),
                params!(lower, upper, library_id, season_number),
            )
            .await
            .map_err(database_error)?;
        let mut candidates = HashMap::<i64, (Item, bool)>::new();
        for row in rows {
            if directory_matches_show_path(&row.evidence_path, directory)
                || (declared_flat
                    && crate::store::repair_directory_owner(&row.evidence_path, directory))
            {
                let item = Item::try_from(row.item)?;
                candidates
                    .entry(item.id)
                    .and_modify(|(_, owns)| *owns |= row.owns_season)
                    .or_insert((item, row.owns_season));
            }
        }
        let mut candidates = candidates.into_values().collect::<Vec<_>>();
        candidates.sort_by_key(|(item, owns)| (!*owns, item.added_at, item.id));
        Ok(candidates.into_iter().map(|(item, _)| item).collect())
    }

    async fn find_season(
        &self,
        show_id: i64,
        season_number: i32,
    ) -> Result<Option<Item>, StoreError> {
        one_item(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "find_season",
                    format!(
                        "SELECT {ITEM_COLS} FROM items WHERE parent_id = $1 \
                         AND kind = 'season' AND season_number = $2"
                    ),
                    params!(show_id, season_number),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn find_episode(
        &self,
        season_id: i64,
        episode_number: i32,
    ) -> Result<Option<Item>, StoreError> {
        one_item(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "find_episode",
                    format!(
                        "SELECT {ITEM_COLS} FROM items WHERE parent_id = $1 \
                         AND kind = 'episode' AND episode_number = $2"
                    ),
                    params!(season_id, episode_number),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn find_child_item(
        &self,
        library_id: i64,
        parent_id: Option<i64>,
        kind: ItemKind,
        title: &str,
    ) -> Result<Option<Item>, StoreError> {
        one_item(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "find_child_item",
                    format!(
                        "SELECT {ITEM_COLS} FROM items WHERE library_id = $1 \
                         AND parent_id IS $2 AND kind = $3 AND title = $4 COLLATE NOCASE"
                    ),
                    params!(library_id, parent_id, kind.as_str(), title),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn insert_item(&self, item: &NewItem) -> Result<i64, StoreError> {
        let sort_title = if item.kind == ItemKind::Folder {
            item.title.to_lowercase()
        } else {
            sort_title_for(&item.title)
        };
        let now = self.now()?;
        // authority: current allocator installation selects the identity-fenced write path.
        let allocated = self.client().query_consistent_map::<CountRow,_>("insert_item", "SELECT count(*) AS count FROM sqlite_master WHERE type='table' AND name='item_identity_watermark'",params!()).await.map_err(database_error)?.first().is_some_and(|r|r.count==1);
        let sql = if allocated {
            "INSERT INTO items(id,library_id,kind,parent_id,title,sort_title,year,season_number,episode_number,added_at,updated_at) SELECT high_water+1,$1,$2,$3,$4,$5,$6,$7,$8,$9,$9 FROM item_identity_watermark WHERE singleton=1 AND importing=0 AND high_water<9223372036854775807 RETURNING id"
        } else {
            "INSERT INTO items \
                   (library_id, kind, parent_id, title, sort_title, year, \
                    season_number, episode_number, added_at, updated_at) \
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9) RETURNING id"
        };
        validate_sql(sql)?;
        let row = self
            .client()
            .execute_returning_map_one::<_, IdRow>(
                "insert_item",
                sql,
                params!(
                    item.library_id,
                    item.kind.as_str(),
                    item.parent_id,
                    item.title.as_str(),
                    sort_title,
                    item.year,
                    item.season_number,
                    item.episode_number,
                    now
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(row.id)
    }

    async fn get_item(&self, id: i64) -> Result<Option<Item>, StoreError> {
        one_item(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "get_item",
                    format!("SELECT {ITEM_COLS} FROM items WHERE id = $1"),
                    params!(id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn item_titles(&self, ids: &[i64]) -> Result<BTreeMap<i64, String>, StoreError> {
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let ids = serde_json::to_string(ids)
            .map_err(|error| StoreError::Task(format!("encode item title ids: {error}")))?;
        Ok(self
            .client()
            .query_consistent_map::<ItemTitleRow, _>(
                "item_titles",
                "SELECT id AS item_id, title FROM items \
                 WHERE id IN (SELECT value FROM json_each($1)) ORDER BY id",
                params!(ids),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| (row.item_id, row.title))
            .collect())
    }

    async fn get_item_children(&self, parent_id: i64) -> Result<Vec<Item>, StoreError> {
        items(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "get_item_children",
                    format!(
                        "SELECT {ITEM_COLS} FROM items WHERE parent_id = $1 \
                         ORDER BY (kind = 'folder') DESC, season_number, episode_number, \
                         (recorded_at IS NULL), recorded_at, sort_title"
                    ),
                    params!(parent_id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn items_with_artwork(&self) -> Result<Vec<ArtworkInventoryItem>, StoreError> {
        self.client()
            .query_map::<ArtworkInventoryItem, _>(
                "items_with_artwork",
                "SELECT i.id, i.poster_path, i.backdrop_path, logo.filename AS logo_path \
                 FROM items i \
                 LEFT JOIN title_logos_r1 logo \
                   ON logo.item_id = i.id AND logo.tmdb_id = i.tmdb_id \
                 WHERE i.poster_path IS NOT NULL OR i.backdrop_path IS NOT NULL \
                    OR logo.filename IS NOT NULL \
                 ORDER BY i.id",
                params!(),
            )
            .await
            .map_err(database_error)
    }

    async fn items_with_artwork_page(
        &self,
        after_item_id: i64,
        limit: i64,
    ) -> Result<Vec<ArtworkInventoryItem>, StoreError> {
        if after_item_id < 0 || !(1..=256).contains(&limit) {
            return Err(StoreError::Task(
                "invalid artwork inventory page".to_owned(),
            ));
        }
        self.client()
            .query_consistent_map::<ArtworkInventoryItem, _>(
                "items_with_artwork_page",
                "SELECT i.id, i.poster_path, i.backdrop_path, logo.filename AS logo_path \
                 FROM items i \
                 LEFT JOIN title_logos_r1 logo \
                   ON logo.item_id = i.id AND logo.tmdb_id = i.tmdb_id \
                 WHERE i.id > $1 \
                   AND (i.poster_path IS NOT NULL OR i.backdrop_path IS NOT NULL \
                        OR logo.filename IS NOT NULL) \
                 ORDER BY i.id LIMIT $2",
                params!(after_item_id, limit),
            )
            .await
            .map_err(database_error)
    }

    async fn title_logo(&self, item_id: i64) -> Result<Option<String>, StoreError> {
        Ok(self
            .client()
            // authority: the fallback when the bounded replica is not proven fresh.
            .query_consistent_map::<ArtworkFilenameRow, _>(
                "title_logo",
                crate::store::title_logos::CURRENT,
                params!(item_id),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .map(|row| row.filename))
    }

    async fn title_logos(&self, ids: &[i64]) -> Result<HashMap<i64, String>, StoreError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids = ids_json(ids)?;
        Ok(self
            .client()
            // authority: the fallback when the bounded replica is not proven fresh.
            .query_consistent_map::<TitleLogoRow, _>(
                "title_logos",
                crate::store::title_logos::CURRENT_FOR_ITEMS,
                params!(ids),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| (row.item_id, row.filename))
            .collect())
    }

    async fn title_logo_candidates(
        &self,
        now: i64,
        limit: i64,
    ) -> Result<Vec<TitleLogoCandidate>, StoreError> {
        #[derive(Debug)]
        struct CandidateRow {
            item_id: i64,
            kind: String,
            tmdb_id: i64,
        }
        impl From<&mut Row<'_>> for CandidateRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    item_id: row.get("id"),
                    kind: row.get("kind"),
                    tmdb_id: row.get("tmdb_id"),
                }
            }
        }
        Ok(self
            .client()
            // authority: a stale page would ask TMDB again for titles just recorded.
            .query_consistent_map::<CandidateRow, _>(
                "title_logo_candidates",
                crate::store::title_logos::CANDIDATES,
                params!(now, limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .filter_map(|row| {
                Some(TitleLogoCandidate {
                    item_id: row.item_id,
                    kind: ItemKind::parse(&row.kind)?,
                    tmdb_id: row.tmdb_id,
                })
            })
            .collect())
    }

    async fn put_title_logo(
        &self,
        candidate: &TitleLogoCandidate,
        outcome: &TitleLogoOutcome,
        now: i64,
    ) -> Result<bool, StoreError> {
        let (filename, retry_at, keep) = crate::store::title_logos::upsert_values(outcome, now);
        let changed = self
            .client()
            .execute(
                "put_title_logo",
                crate::store::title_logos::UPSERT,
                params!(
                    filename,
                    now,
                    retry_at,
                    candidate.item_id,
                    candidate.tmdb_id,
                    keep
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn forget_title_logo(&self, item_id: i64, filename: &str) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "forget_title_logo",
                crate::store::title_logos::FORGET,
                params!(item_id, filename),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn artwork_filename_is_referenced(&self, filename: &str) -> Result<bool, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<CountRow, _>(
                "artwork_filename_is_referenced",
                "SELECT 1 AS count FROM items
                  WHERE poster_path = $1 OR backdrop_path = $1
                 UNION ALL
                 SELECT 1 AS count FROM title_logos_r1 logo
                  JOIN items i ON i.id = logo.item_id AND i.tmdb_id = logo.tmdb_id
                  WHERE logo.filename = $1
                 LIMIT 1",
                params!(filename),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .is_some())
    }

    async fn referenced_artwork_filenames(
        &self,
        filenames: &[String],
    ) -> Result<Vec<String>, StoreError> {
        if filenames.len() > 256
            || filenames
                .iter()
                .any(|name| name.is_empty() || name.len() > 512)
        {
            return Err(StoreError::Task(
                "invalid artwork reference batch".to_owned(),
            ));
        }
        if filenames.is_empty() {
            return Ok(Vec::new());
        }
        let encoded = serde_json::to_string(filenames).map_err(database_error)?;
        Ok(self
            .client()
            .query_consistent_map::<ArtworkFilenameRow, _>(
                "referenced_artwork_filenames",
                "SELECT poster_path AS filename FROM items
                  WHERE poster_path IN (SELECT value FROM json_each($1))
                 UNION
                 SELECT backdrop_path AS filename FROM items
                  WHERE backdrop_path IN (SELECT value FROM json_each($1))
                 UNION
                 SELECT logo.filename AS filename FROM title_logos_r1 logo
                  JOIN items i ON i.id = logo.item_id AND i.tmdb_id = logo.tmdb_id
                  WHERE logo.filename IN (SELECT value FROM json_each($1))",
                params!(encoded),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| row.filename)
            .collect())
    }

    async fn list_top_items_filtered(
        &self,
        library_id: i64,
        sort: ItemSort,
        offset: i64,
        limit: i64,
        genre: Option<&str>,
        presence: crate::domain::ItemPresence,
    ) -> Result<ItemPage, StoreError> {
        let presence = presence.sql();
        let order = item_sort_order_by(sort);
        const GENRE: &str = "($2 IS NULL OR EXISTS (SELECT 1 FROM json_each(items.genres) \
             WHERE value = $2 COLLATE NOCASE))";
        let count_sql = format!(
            "SELECT COUNT(*) AS count FROM items \
             WHERE library_id = $1 AND {TOP_LEVEL_ITEM_PREDICATE} AND {GENRE} AND {presence}"
        );
        trace_statement("list_top_items_filtered.count", &count_sql);
        let count = self
            .client()
            .query_consistent_map::<CountRow, _>(
                "list_top_items_filtered",
                count_sql,
                params!(library_id, genre),
            )
            .await
            .map_err(database_error)?;
        let total = count
            .first()
            .ok_or_else(|| StoreError::Database("item count returned no row".to_owned()))?
            .count;
        let page_sql = format!(
            "SELECT {ITEM_COLS} FROM items WHERE library_id = $1 \
             AND {TOP_LEVEL_ITEM_PREDICATE} AND {GENRE} AND {presence} \
             ORDER BY {order} LIMIT $3 OFFSET $4"
        );
        validate_sql(&page_sql)?;
        trace_statement("list_top_items_filtered.page", &page_sql);
        let page = items(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "list_top_items_filtered",
                    page_sql,
                    params!(library_id, genre, limit, offset),
                )
                .await
                .map_err(database_error)?,
        )?;
        Ok(ItemPage { items: page, total })
    }

    async fn home_preview_pages(
        &self,
        limit_per_library: i64,
    ) -> Result<Vec<HomePreviewPage>, StoreError> {
        let limit_per_library = limit_per_library.clamp(1, 24);
        let sql = crate::store::home_preview_sql(&item_cols("i"), "$1");
        validate_sql(&sql)?;
        trace_statement("home_preview_pages", &sql);
        let rows = self
            .client()
            .query_consistent_map::<HomePreviewRow, _>(
                "home_preview_pages",
                sql,
                params!(limit_per_library),
            )
            .await
            .map_err(database_error)?;
        let mut pages: Vec<HomePreviewPage> = Vec::new();
        for row in rows {
            let item: Item = row.item.try_into()?;
            match pages.last_mut() {
                Some(page) if page.library_id == item.library_id => page.items.push(item),
                _ => pages.push(HomePreviewPage {
                    library_id: item.library_id,
                    items: vec![item],
                    total: row.library_total,
                }),
            }
        }
        Ok(pages)
    }

    async fn recently_added(
        &self,
        library_id: Option<i64>,
        limit: i64,
    ) -> Result<Vec<RecentItem>, StoreError> {
        self.recently_added_window("recently_added", library_id, limit, false)
            .await
    }

    async fn search_items(&self, query: &str, limit: i64) -> Result<Vec<RecentItem>, StoreError> {
        let Some(match_expression) = fts_query(query) else {
            return Ok(Vec::new());
        };
        // An `items_fts` hit is dropped only while the item has a *current*
        // classification index entry: membership of `classification_fts`,
        // looked up per hit by rowid (K-05 section 3.6). A rename deletes
        // that row (`classification_source_changed`) and keeps the
        // `media_classifications` row for regeneration, so the renamed
        // title is found through `items_fts`; testing the classification
        // table instead would hide it from both branches.
        let sql = format!(
            "WITH hits AS MATERIALIZED (SELECT rowid,rank AS score FROM items_fts WHERE items_fts MATCH $1 AND NOT EXISTS (SELECT 1 FROM classification_fts c WHERE c.rowid = items_fts.rowid) UNION ALL SELECT rowid,rank AS score FROM classification_fts WHERE classification_fts MATCH $1) SELECT {i}, show.title AS rail_show_title, \
                    season.poster_path AS rail_season_poster, \
                    show.backdrop_path AS rail_show_backdrop \
             FROM (SELECT rowid,min(score) AS score FROM hits GROUP BY rowid) f JOIN items i ON i.id = f.rowid \
             LEFT JOIN items season ON season.id = i.parent_id AND i.kind = 'episode' \
             LEFT JOIN items show ON show.id = season.parent_id \
             WHERE i.kind IN ('movie','show','episode','folder','video','photo','book','audiobook') \
             ORDER BY f.score, i.id LIMIT $2",
            i = item_cols("i")
        );
        trace_statement("search_items", &sql);
        // Search is deliberately local derived-state I/O, unlike authoritative
        // catalogue reads. The three-node gate proves parity and one-node rebuild.
        recent_items(
            self.client()
                .query_map::<RecentItemRow, _>(
                    "search_items",
                    sql,
                    params!(match_expression, limit),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn apply_series_tmdb_hint(
        &self,
        library_id: i64,
        show_id: i64,
        tmdb_id: i64,
    ) -> Result<SeriesHintOutcome, StoreError> {
        if tmdb_id <= 0 {
            return Err(StoreError::Task(
                "series TMDB hint must be a positive integer".to_owned(),
            ));
        }
        let now = self.now()?;
        let rows = self
            .client()
            .execute_returning_map::<_, SeriesHintRow>(
                "apply_series_tmdb_hint",
                "UPDATE items SET tmdb_id = $1, updated_at = $2
                 WHERE id = $3 AND library_id = $4 AND kind = 'show'
                   AND tmdb_id IS NULL
                 RETURNING tmdb_id",
                params!(tmdb_id, now, show_id, library_id),
            )
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        if !rows.is_empty() {
            return Ok(SeriesHintOutcome::Applied);
        }
        self.current_series_hint_outcome("apply_series_tmdb_hint", library_id, show_id, tmdb_id)
            .await
    }

    async fn apply_metadata(&self, item_id: i64, patch: &MetadataPatch) -> Result<(), StoreError> {
        let sort_title = patch.title.as_deref().map(sort_title_for);
        let tags = patch
            .tags
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(database_error)?;
        let genres = patch
            .genres
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(database_error)?;
        let artwork_error = match &patch.artwork {
            Some(ArtworkAttempt::Failed(reason)) => Some(reason.as_str()),
            _ => None,
        };
        let now = self.now()?;
        self.execute(
            "apply_metadata",
            "UPDATE items SET \
                 title = COALESCE($1, title), \
                 sort_title = COALESCE($2, sort_title), \
                 year = COALESCE($3, year), \
                 overview = COALESCE($4, overview), \
                 tmdb_id = COALESCE($5, tmdb_id), \
                 imdb_id = COALESCE($6, imdb_id), \
                 air_date = COALESCE($7, air_date), \
                 runtime_ms = COALESCE($8, runtime_ms), \
                 poster_path = COALESCE($9, poster_path), \
                 backdrop_path = COALESCE($10, backdrop_path), \
                 recorded_at = COALESCE($11, recorded_at), \
                 tags = COALESCE($12, tags), \
                 genres = COALESCE($13, genres), \
                 artwork_error = CASE WHEN $14 = 1 THEN $15 ELSE artwork_error END, \
                 metadata_at = CASE WHEN $16 = 1 THEN $17 ELSE metadata_at END, \
                 artwork_attempted_at = CASE WHEN $14 = 1 THEN $17 ELSE artwork_attempted_at END, \
                 updated_at = $17 \
             WHERE id = $18",
            params!(
                patch.title.as_deref(),
                sort_title,
                patch.year,
                patch.overview.as_deref(),
                patch.tmdb_id,
                patch.imdb_id.as_deref(),
                patch.air_date.as_deref(),
                patch.runtime_ms,
                patch.poster_path.as_deref(),
                patch.backdrop_path.as_deref(),
                patch.recorded_at.as_deref(),
                tags,
                genres,
                patch.artwork.is_some(),
                artwork_error,
                patch.enriched,
                now,
                item_id
            ),
        )
        .await?;
        Ok(())
    }

    async fn apply_metadata_if_artwork_repair_current(
        &self,
        item_id: i64,
        patch: &MetadataPatch,
        fence: &ArtworkRepairFence,
    ) -> Result<bool, StoreError> {
        let sort_title = patch.title.as_deref().map(sort_title_for);
        let tags = patch
            .tags
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(database_error)?;
        let genres = patch
            .genres
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(database_error)?;
        let artwork_error = match &patch.artwork {
            Some(ArtworkAttempt::Failed(reason)) => Some(reason.as_str()),
            _ => None,
        };
        let now = self.now()?;
        let changed = self
            .execute("apply_metadata_if_artwork_repair_current", 
                "UPDATE items SET \
                     title = COALESCE($1, title), \
                     sort_title = COALESCE($2, sort_title), \
                     year = COALESCE($3, year), \
                     overview = COALESCE($4, overview), \
                     tmdb_id = COALESCE($5, tmdb_id), \
                     imdb_id = COALESCE($6, imdb_id), \
                     air_date = COALESCE($7, air_date), \
                     runtime_ms = COALESCE($8, runtime_ms), \
                     poster_path = COALESCE($9, poster_path), \
                     backdrop_path = COALESCE($10, backdrop_path), \
                     recorded_at = COALESCE($11, recorded_at), \
                     tags = COALESCE($12, tags), \
                     genres = COALESCE($13, genres), \
                     artwork_error = CASE WHEN $14 = 1 THEN $15 ELSE artwork_error END, \
                     metadata_at = CASE WHEN $16 = 1 THEN $17 ELSE metadata_at END, \
                     artwork_attempted_at = CASE WHEN $14 = 1 THEN $17 ELSE artwork_attempted_at END, \
                     updated_at = $17 \
                 WHERE id = $18 AND $19 = $18 AND EXISTS (\
                   SELECT 1 FROM cluster_artwork_repairs \
                   WHERE item_id = $19 AND owner_node_id = $20 AND leader_term = $21 \
                     AND generation = $22)",
                params!(
                    patch.title.as_deref(),
                    sort_title,
                    patch.year,
                    patch.overview.as_deref(),
                    patch.tmdb_id,
                    patch.imdb_id.as_deref(),
                    patch.air_date.as_deref(),
                    patch.runtime_ms,
                    patch.poster_path.as_deref(),
                    patch.backdrop_path.as_deref(),
                    patch.recorded_at.as_deref(),
                    tags,
                    genres,
                    patch.artwork.is_some(),
                    artwork_error,
                    patch.enriched,
                    now,
                    item_id,
                    fence.item_id,
                    fence.owner_node_id.as_str(),
                    fence.leader_term,
                    fence.generation
                ),
            )
            .await?;
        Ok(changed == 1)
    }

    async fn apply_book_metadata(
        &self,
        item_id: i64,
        patch: &BookMetadataPatch,
    ) -> Result<(), StoreError> {
        let sort_title = patch.title.as_deref().map(sort_title_for);
        let source = patch.source.as_str();
        let now = self.now()?;
        self.execute("apply_book_metadata", 
            "UPDATE items SET \
                 title = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL \
                                          OR book_metadata_source = 'epub') \
                                   THEN COALESCE($2, title) ELSE title END, \
                 sort_title = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL \
                                               OR book_metadata_source = 'epub') \
                                        THEN COALESCE($3, sort_title) ELSE sort_title END, \
                 author = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL \
                                           OR book_metadata_source = 'epub') \
                                    THEN COALESCE($4, author) ELSE author END, \
                 book_work_id = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL \
                                                 OR book_metadata_source = 'epub') \
                                          THEN COALESCE($5, book_work_id) ELSE book_work_id END, \
                 book_edition_id = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL \
                                                    OR book_metadata_source = 'epub') \
                                             THEN COALESCE($6, book_edition_id) ELSE book_edition_id END, \
                 poster_path = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL \
                                                OR book_metadata_source = 'epub') \
                                         THEN COALESCE($7, poster_path) ELSE poster_path END, \
                 book_metadata_source = CASE \
                     WHEN ($1 = 'curator' OR book_metadata_source IS NULL \
                                           OR book_metadata_source = 'epub') THEN $1 \
                     ELSE book_metadata_source END, \
                 updated_at = CASE \
                     WHEN ($1 = 'curator' OR book_metadata_source IS NULL \
                                           OR book_metadata_source = 'epub') THEN $8 \
                     ELSE updated_at END \
             WHERE id = $9 AND kind IN ('book', 'audiobook')",
            params!(
                source,
                patch.title.as_deref(),
                sort_title,
                patch.author.as_deref(),
                patch.work_id.as_deref(),
                patch.edition_id.as_deref(),
                patch.poster_path.as_deref(),
                now,
                item_id
            ),
        )
        .await?;
        Ok(())
    }

    async fn apply_book_metadata_if_current(
        &self,
        expected: &Item,
        patch: &BookMetadataPatch,
        repair_fence: Option<&ArtworkRepairFence>,
    ) -> Result<bool, StoreError> {
        let sort_title = patch.title.as_deref().map(sort_title_for);
        let source = patch.source.as_str();
        let now = self.now()?;
        let base_sql = "UPDATE items SET \
                     title = COALESCE($1, title), \
                     sort_title = COALESCE($2, sort_title), \
                     author = COALESCE($3, author), \
                     book_work_id = COALESCE($4, book_work_id), \
                     book_edition_id = COALESCE($5, book_edition_id), \
                     poster_path = COALESCE($6, poster_path), \
                     book_metadata_source = $7, \
                     updated_at = $8 \
                 WHERE id = $9 AND kind IN ('book', 'audiobook') \
                   AND title = $10 \
                   AND author IS $11 \
                   AND book_work_id IS $12 \
                   AND book_metadata_source IS $13 \
                   AND book_edition_id IS $14 \
                   AND poster_path IS $15 \
                   AND ($16 IS NULL OR EXISTS (\
                     SELECT 1 FROM settings WHERE key = $16 AND value = $17))";
        let (origin_key, origin_value) = patch
            .required_origin
            .as_ref()
            .map_or((None, None), |(key, value)| {
                (Some(key.as_str()), Some(value.as_str()))
            });
        let changed = if let Some(fence) = repair_fence {
            self.execute(
                "apply_book_metadata_if_current",
                "UPDATE items SET \
                     title = COALESCE($1, title), \
                     sort_title = COALESCE($2, sort_title), \
                     author = COALESCE($3, author), \
                     book_work_id = COALESCE($4, book_work_id), \
                     book_edition_id = COALESCE($5, book_edition_id), \
                     poster_path = COALESCE($6, poster_path), \
                     book_metadata_source = $7, \
                     updated_at = $8 \
                 WHERE id = $9 AND kind IN ('book', 'audiobook') \
                   AND title = $10 \
                   AND author IS $11 \
                   AND book_work_id IS $12 \
                   AND book_metadata_source IS $13 \
                   AND book_edition_id IS $14 \
                   AND poster_path IS $15 \
                   AND ($16 IS NULL OR EXISTS (\
                     SELECT 1 FROM settings WHERE key = $16 AND value = $17)) \
                   AND $18 = $9 \
                   AND EXISTS (SELECT 1 FROM cluster_artwork_repairs \
                     WHERE item_id = $18 AND owner_node_id = $19 AND leader_term = $20 \
                       AND generation = $21)",
                params!(
                    patch.title.as_deref(),
                    sort_title,
                    patch.author.as_deref(),
                    patch.work_id.as_deref(),
                    patch.edition_id.as_deref(),
                    patch.poster_path.as_deref(),
                    source,
                    now,
                    expected.id,
                    expected.title.as_str(),
                    expected.author.as_deref(),
                    expected.book_work_id.as_deref(),
                    expected.book_metadata_source.as_deref(),
                    expected.book_edition_id.as_deref(),
                    expected.poster_path.as_deref(),
                    origin_key,
                    origin_value,
                    fence.item_id,
                    fence.owner_node_id.as_str(),
                    fence.leader_term,
                    fence.generation
                ),
            )
            .await?
        } else {
            self.execute(
                "apply_book_metadata_if_current",
                base_sql,
                params!(
                    patch.title.as_deref(),
                    sort_title,
                    patch.author.as_deref(),
                    patch.work_id.as_deref(),
                    patch.edition_id.as_deref(),
                    patch.poster_path.as_deref(),
                    source,
                    now,
                    expected.id,
                    expected.title.as_str(),
                    expected.author.as_deref(),
                    expected.book_work_id.as_deref(),
                    expected.book_metadata_source.as_deref(),
                    expected.book_edition_id.as_deref(),
                    expected.poster_path.as_deref(),
                    origin_key,
                    origin_value
                ),
            )
            .await?
        };
        Ok(changed == 1)
    }

    async fn book_items(
        &self,
        library_id: i64,
        only: Option<&[i64]>,
    ) -> Result<Vec<Item>, StoreError> {
        if only == Some(&[]) {
            return Ok(Vec::new());
        }
        let only = only.map(ids_json).transpose()?;
        items(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "book_items",
                    format!(
                        "SELECT {ITEM_COLS} FROM items \
                         WHERE library_id = $1 AND kind IN ('book','audiobook') \
                           AND ($2 IS NULL OR id IN (SELECT value FROM json_each($2))) \
                         ORDER BY id"
                    ),
                    params!(library_id, only),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn related_book_editions(
        &self,
        item_id: i64,
        work_id: &str,
    ) -> Result<Vec<Item>, StoreError> {
        items(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "related_book_editions",
                    format!(
                        "SELECT {ITEM_COLS} FROM items \
                         WHERE id != $1 AND book_work_id = $2 \
                           AND kind IN ('book','audiobook') ORDER BY kind, id"
                    ),
                    params!(item_id, work_id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn items_needing_metadata(
        &self,
        library_id: Option<i64>,
        force: bool,
        only: Option<&[i64]>,
    ) -> Result<Vec<Item>, StoreError> {
        if only == Some(&[]) {
            return Ok(Vec::new());
        }
        let only = only.map(ids_json).transpose()?;
        items(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "items_needing_metadata",
                    format!(
                        "SELECT {i} FROM items i \
                         JOIN libraries l ON l.id = i.library_id AND l.kind != 'home' \
                         WHERE i.kind IN ('movie','show') \
                           AND i.offloaded_at IS NULL \
                           AND ($1 = 1 OR i.metadata_at IS NULL) \
                           AND ($2 IS NULL OR i.library_id = $2) \
                           AND ($3 IS NULL OR i.id IN (SELECT value FROM json_each($3))) \
                         ORDER BY i.id",
                        i = item_cols("i")
                    ),
                    params!(force, library_id, only),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn episodes_for_show(&self, show_id: i64) -> Result<Vec<Item>, StoreError> {
        items(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "episodes_for_show",
                    format!(
                        "SELECT {e} FROM items e JOIN items season ON e.parent_id = season.id \
                         WHERE season.parent_id = $1 AND e.kind = 'episode' \
                         ORDER BY season.season_number, e.episode_number",
                        e = item_cols("e")
                    ),
                    params!(show_id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn items_needing_artwork(
        &self,
        library_id: i64,
        force: bool,
        only: Option<&[i64]>,
    ) -> Result<Vec<Item>, StoreError> {
        if only == Some(&[]) {
            return Ok(Vec::new());
        }
        let only = only.map(ids_json).transpose()?;
        items(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "items_needing_artwork",
                    format!(
                        "SELECT {ITEM_COLS} FROM items \
                         WHERE library_id = $1 AND kind IN ('folder','video','photo') \
                           AND ($2 = 1 OR poster_path IS NULL) \
                           AND ($3 IS NULL OR id IN (SELECT value FROM json_each($3))) \
                         ORDER BY (kind = 'folder'), id"
                    ),
                    params!(library_id, force, only),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn items_missing_artwork(
        &self,
        library_id: Option<i64>,
        retry_after_secs: i64,
        limit: i64,
    ) -> Result<Vec<Item>, StoreError> {
        if limit <= 0 {
            return Ok(Vec::new());
        }
        let cutoff = self.now()?.saturating_sub(retry_after_secs.max(0));
        items(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "items_missing_artwork",
                    format!(
                        "SELECT {i} FROM items i \
                         JOIN libraries l ON l.id = i.library_id AND l.kind != 'home' \
                         LEFT JOIN items parent ON parent.id = i.parent_id \
                         LEFT JOIN items grandparent ON grandparent.id = parent.parent_id \
                         WHERE (i.poster_path IS NULL OR \
                                (i.kind IN ('movie','show') AND i.backdrop_path IS NULL)) \
                           AND ((i.kind IN ('movie','show') AND i.metadata_at IS NOT NULL) \
                             OR (i.kind = 'season' AND l.anime = 0 \
                                 AND i.season_number IS NOT NULL \
                                 AND parent.kind = 'show' AND parent.metadata_at IS NOT NULL) \
                             OR (i.kind = 'episode' AND l.anime = 0 \
                                 AND i.season_number IS NOT NULL AND parent.kind = 'season' \
                                 AND grandparent.kind = 'show' \
                                 AND grandparent.metadata_at IS NOT NULL)) \
                           AND (i.artwork_attempted_at IS NULL OR i.artwork_attempted_at <= $1) \
                           AND i.offloaded_at IS NULL \
                           AND ($2 IS NULL OR i.library_id = $2) \
                         ORDER BY i.artwork_attempted_at, i.id LIMIT $3",
                        i = item_cols("i")
                    ),
                    params!(cutoff, library_id, limit),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn items_missing_genres(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<Item>, StoreError> {
        items(
            self.client()
                .query_consistent_map::<ItemRow, _>(
                    "items_missing_genres",
                    format!(
                        "SELECT {i} FROM items i \
                         JOIN libraries l ON l.id = i.library_id AND l.kind != 'home' \
                         WHERE i.kind IN ('movie','show') AND i.genres = '[]' \
                           AND i.metadata_at IS NOT NULL AND i.id > $1 \
                         ORDER BY i.id LIMIT $2",
                        i = item_cols("i")
                    ),
                    params!(after_id, limit.max(0)),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn update_item_fields(
        &self,
        item_id: i64,
        edit: &ItemEdit,
    ) -> Result<Option<Item>, StoreError> {
        let sort_title = edit.title.as_deref().map(sort_title_for);
        let tags = edit
            .tags
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(database_error)?;
        let now = self.now()?;
        let sql = format!(
            "UPDATE items SET \
                 title = CASE WHEN $1 THEN $2 ELSE title END, \
                 sort_title = CASE WHEN $1 THEN $3 ELSE sort_title END, \
                 overview = CASE WHEN $4 THEN $5 ELSE overview END, \
                 recorded_at = CASE WHEN $6 THEN $7 ELSE recorded_at END, \
                 year = CASE WHEN $8 THEN $9 ELSE year END, \
                 tags = CASE WHEN $10 THEN $11 ELSE tags END, \
                 updated_at = $12 WHERE id = $13 RETURNING {ITEM_COLS}"
        );
        validate_sql(&sql)?;
        one_item(
            self.client()
                .execute_returning_map::<_, ItemRow>(
                    "update_item_fields",
                    sql,
                    params!(
                        edit.title.is_some(),
                        edit.title.as_deref(),
                        sort_title,
                        edit.overview.is_some(),
                        edit.overview.as_ref().and_then(|value| value.as_deref()),
                        edit.recorded_at.is_some(),
                        edit.recorded_at.as_ref().and_then(|value| value.as_deref()),
                        edit.year.is_some(),
                        edit.year.flatten(),
                        tags.is_some(),
                        tags,
                        now,
                        item_id
                    ),
                )
                .await
                .map_err(database_error)?
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .map_err(database_error)?,
        )
    }

    async fn set_nfo_seeded(&self, item_id: i64) -> Result<(), StoreError> {
        let now = self.now()?;
        self.execute(
            "set_nfo_seeded",
            "UPDATE items SET nfo_seeded_at = $1 WHERE id = $2",
            params!(now, item_id),
        )
        .await?;
        Ok(())
    }

    async fn get_file_by_path(&self, path: &str) -> Result<Option<MediaFile>, StoreError> {
        one_file(
            self.client()
                .query_consistent_map::<FileRow, _>(
                    "get_file_by_path",
                    format!("SELECT {FILE_COLS} FROM files WHERE path = $1"),
                    params!(path),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn upsert_file(
        &self,
        item_id: i64,
        path: &str,
        size: i64,
        mtime: i64,
        probe: &ProbeResult,
    ) -> Result<i64, StoreError> {
        let audio = serde_json::to_string(&probe.audio_streams).map_err(database_error)?;
        let subtitles = serde_json::to_string(&probe.subtitle_streams).map_err(database_error)?;
        let now = self.now()?;
        let sql = "INSERT INTO files \
                   (item_id, path, size, mtime, duration_ms, container, video_codec, \
                    video_profile, width, height, bit_depth, hdr, bitrate, \
                    audio_streams, subtitle_streams, probe_json, hdr_format, scanned_at, \
                    dv_profile, dv_level, dv_bl_compat_id, dv_el_present, dv_rpu_present, \
                    video_codec_tag, field_order, max_cll, max_fall, \
                    mastering_max_luminance, luminance_source) \
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, \
                           $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, \
                           $25, $26, $27, $28, $29) \
                   ON CONFLICT(path) DO UPDATE SET \
                     item_id = excluded.item_id, size = excluded.size, mtime = excluded.mtime, \
                     duration_ms = excluded.duration_ms, container = excluded.container, \
                     video_codec = excluded.video_codec, video_profile = excluded.video_profile, \
                     width = excluded.width, height = excluded.height, bit_depth = excluded.bit_depth, \
                     hdr = excluded.hdr, bitrate = excluded.bitrate, \
                     audio_streams = excluded.audio_streams, \
                     subtitle_streams = excluded.subtitle_streams, \
                     probe_json = excluded.probe_json, hdr_format = excluded.hdr_format, \
                     dv_profile = excluded.dv_profile, dv_level = excluded.dv_level, \
                     dv_bl_compat_id = excluded.dv_bl_compat_id, \
                     dv_el_present = excluded.dv_el_present, \
                     dv_rpu_present = excluded.dv_rpu_present, \
                     video_codec_tag = excluded.video_codec_tag, \
                     field_order = excluded.field_order, \
                     max_cll = excluded.max_cll, max_fall = excluded.max_fall, \
                     mastering_max_luminance = excluded.mastering_max_luminance, \
                     luminance_source = excluded.luminance_source, \
                     scanned_at = excluded.scanned_at RETURNING id";
        validate_sql(sql)?;
        let row = self
            .client()
            .execute_returning_map_one::<_, IdRow>(
                "upsert_file",
                sql,
                params!(
                    item_id,
                    path,
                    size,
                    mtime,
                    probe.duration_ms,
                    probe.container.as_deref(),
                    probe.video_codec.as_deref(),
                    probe.video_profile.as_deref(),
                    probe.width,
                    probe.height,
                    probe.bit_depth,
                    probe.hdr.as_deref(),
                    probe.bitrate,
                    audio,
                    subtitles,
                    probe.raw_json.as_deref(),
                    probe.hdr_format.as_deref(),
                    now,
                    probe.dolby_vision.profile,
                    probe.dolby_vision.level,
                    probe.dolby_vision.bl_compat_id,
                    probe.dolby_vision.el_present.map(i64::from),
                    probe.dolby_vision.rpu_present.map(i64::from),
                    probe.video_codec_tag.as_deref(),
                    probe.stored_field_order(),
                    probe.max_cll,
                    probe.max_fall,
                    probe.mastering_max_luminance,
                    probe.luminance_source.as_deref()
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(row.id)
    }

    async fn add_downloaded_subtitle(
        &self,
        file_id: i64,
        track: &crate::domain::DownloadedSubtitle,
    ) -> Result<bool, StoreError> {
        let raw = super::downloaded_subtitles::encode(track)?;
        let changed = self
            .client()
            .execute(
                "add_downloaded_subtitle",
                super::downloaded_subtitles::ADD_DOWNLOADED_SUBTITLE,
                params!(
                    file_id,
                    track.source_size,
                    track.source_mtime,
                    raw,
                    track.provider_file_id
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn subtitle_candidate_file_ids(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<i64>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<IdRow, _>(
                "subtitle_candidate_file_ids",
                super::downloaded_subtitles::CANDIDATES,
                params!(after_id, limit.clamp(1, 16)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| row.id)
            .collect())
    }

    async fn playback_planning_snapshot(
        &self,
        file_id: i64,
        keys: &[&str],
    ) -> Result<Option<super::PlaybackPlanningSnapshot>, StoreError> {
        self.read_playback_planning_snapshot(file_id, keys, false)
            .await?
            .into_unbounded()
    }

    async fn bounded_playback_planning_snapshot(
        &self,
        file_id: i64,
        keys: &[&str],
    ) -> Result<BoundedPlaybackPlanningSnapshot, StoreError> {
        self.read_playback_planning_snapshot(file_id, keys, true)
            .await
    }

    async fn get_file(&self, id: i64) -> Result<Option<MediaFile>, StoreError> {
        one_file(
            self.client()
                .query_consistent_map::<FileRow, _>(
                    "get_file",
                    format!("SELECT {FILE_COLS} FROM files WHERE id = $1"),
                    params!(id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn media_shape(&self) -> Result<MediaShape, StoreError> {
        let probed = scalar(
            "media_shape",
            self.client(),
            "SELECT COUNT(*) AS value FROM files WHERE video_codec IS NOT NULL",
        )
        .await?;
        let unprobed = scalar(
            "media_shape",
            self.client(),
            "SELECT COUNT(*) AS value FROM files WHERE video_codec IS NULL",
        )
        .await?;
        let hdr = pairs(
            "media_shape",
            self.client(),
            "SELECT COALESCE(NULLIF(hdr,''),'sdr') AS label, COUNT(*) AS count \
             FROM files WHERE video_codec IS NOT NULL GROUP BY 1",
        )
        .await?;
        let hdr_4k = pairs(
            "media_shape",
            self.client(),
            "SELECT COALESCE(NULLIF(hdr,''),'sdr') AS label, COUNT(*) AS count \
             FROM files WHERE video_codec IS NOT NULL AND height >= 1600 GROUP BY 1",
        )
        .await?;
        let codecs = pairs(
            "media_shape",
            self.client(),
            "SELECT LOWER(video_codec) AS label, COUNT(*) AS count \
             FROM files WHERE video_codec IS NOT NULL GROUP BY 1",
        )
        .await?;
        let over_segmented_floor = scalar(
            "media_shape",
            self.client(),
            "SELECT COUNT(*) AS value FROM files WHERE bitrate >= 40000000",
        )
        .await?;
        let max_bitrate = self
            .client()
            .query_consistent_map::<OptionalScalarRow, _>(
                "media_shape",
                "SELECT MAX(bitrate) AS value FROM files",
                params!(),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .and_then(|row| row.value);
        Ok(MediaShape {
            probed,
            unprobed,
            hdr,
            hdr_4k,
            codecs,
            over_segmented_floor,
            max_bitrate,
        })
    }

    async fn files_for_item(&self, item_id: i64) -> Result<Vec<MediaFile>, StoreError> {
        let sql = format!(
            "SELECT {FILE_COLS} FROM files WHERE item_id = $1 \
             ORDER BY {BEST_FILE_ORDER}"
        );
        trace_statement("files_for_item", &sql);
        files(
            self.client()
                .query_consistent_map::<FileRow, _>("files_for_item", sql, params!(item_id))
                .await
                .map_err(database_error)?,
        )
    }

    async fn child_counts(&self, ids: &[i64]) -> Result<HashMap<i64, i64>, StoreError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids = ids_json(ids)?;
        Ok(self
            .client()
            .query_consistent_map::<ItemValueRow, _>(
                "child_counts",
                "SELECT parent_id AS item_id, COUNT(*) AS value FROM items \
                 WHERE parent_id IN (SELECT value FROM json_each($1)) GROUP BY parent_id",
                params!(ids),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| (row.item_id, row.value))
            .collect())
    }

    async fn item_max_heights(&self, ids: &[i64]) -> Result<HashMap<i64, i64>, StoreError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids = ids_json(ids)?;
        Ok(self
            .client()
            .query_consistent_map::<ItemValueRow, _>(
                "item_max_heights",
                format!(
                    "SELECT item_id, MAX({STANDARD_HEIGHT}) AS value FROM files \
                     WHERE height > 0 \
                       AND item_id IN (SELECT value FROM json_each($1)) GROUP BY item_id"
                ),
                params!(ids),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| (row.item_id, row.value))
            .collect())
    }

    async fn item_media_facts(&self, ids: &[i64]) -> Result<HashMap<i64, MediaFacts>, StoreError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids = ids_json(ids)?;
        let facts_sql = format!(
            "WITH ranked AS ( \
                         SELECT item_id, \
                                COUNT(*) OVER (PARTITION BY item_id) AS files, \
                                SUM(size) OVER (PARTITION BY item_id) AS bytes, \
                                ROW_NUMBER() OVER (PARTITION BY item_id \
                                    ORDER BY {BEST_FILE_ORDER}) AS pick, \
                                container, video_codec, {STANDARD_HEIGHT} AS standard_height, \
                                hdr, hdr_format, audio_streams \
                         FROM files WHERE item_id IN (SELECT value FROM json_each($1)) \
                     ) \
                     SELECT item_id, files, bytes, container, video_codec, \
                            standard_height AS height, hdr, \
                            hdr_format, audio_streams FROM ranked WHERE pick = 1"
        );
        trace_statement("item_media_facts", &facts_sql);
        Ok(self
            .client()
            .query_consistent_map::<FactsSqlRow, _>("item_media_facts", facts_sql, params!(ids))
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| {
                let facts = FactsRow {
                    files: row.files,
                    bytes: row.bytes,
                    container: row.container,
                    video_codec: row.video_codec,
                    height: row.height,
                    hdr: row.hdr,
                    hdr_format: row.hdr_format,
                    audio: serde_json::from_str(&row.audio_streams).unwrap_or_default(),
                };
                (row.item_id, MediaFacts::from(facts))
            })
            .collect())
    }

    async fn set_file_audio_offset(&self, file_id: i64, offset_ms: i64) -> Result<(), StoreError> {
        self.execute(
            "set_file_audio_offset",
            "UPDATE files SET audio_offset_ms = $1 WHERE id = $2",
            params!(offset_ms, file_id),
        )
        .await?;
        Ok(())
    }

    async fn files_missing_dolby_vision(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<(i64, String, Option<String>)>, StoreError> {
        #[derive(Debug)]
        struct MissingRow {
            id: i64,
            probe_json: String,
            hdr_format: Option<String>,
        }
        impl From<&mut Row<'_>> for MissingRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    id: row.get("id"),
                    probe_json: row.get("probe_json"),
                    hdr_format: row.get("hdr_format"),
                }
            }
        }
        Ok(self
            .client()
            .query_consistent_map::<MissingRow, _>(
                "files_missing_dolby_vision",
                "SELECT id, probe_json, hdr_format FROM files \
                  WHERE hdr = 'dolby_vision' AND dv_profile IS NULL \
                    AND probe_json IS NOT NULL AND id > $1 \
                  ORDER BY id LIMIT $2",
                params!(after_id, limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| (row.id, row.probe_json, row.hdr_format))
            .collect())
    }

    async fn files_missing_video_codec_tag(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError> {
        #[derive(Debug)]
        struct MissingRow {
            id: i64,
            path: String,
            size: i64,
            mtime: i64,
            probe_json: String,
        }
        impl From<&mut Row<'_>> for MissingRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    id: row.get("id"),
                    path: row.get("path"),
                    size: row.get("size"),
                    mtime: row.get("mtime"),
                    probe_json: row.get("probe_json"),
                }
            }
        }
        Ok(self
            .client()
            .query_consistent_map::<MissingRow, _>(
                "files_missing_video_codec_tag",
                "SELECT id, path, size, mtime, probe_json FROM files \
                  WHERE video_codec_tag IS NULL AND probe_json IS NOT NULL AND id > $1 \
                  ORDER BY id LIMIT $2",
                params!(after_id, limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| MissingVideoCodecTag {
                id: row.id,
                path: row.path,
                size: row.size,
                mtime: row.mtime,
                probe_json: row.probe_json,
            })
            .collect())
    }

    async fn set_file_video_codec_tag(
        &self,
        candidate: &MissingVideoCodecTag,
        video_codec_tag: &str,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "set_file_video_codec_tag",
                "UPDATE files SET video_codec_tag = $1 \
                  WHERE id = $2 AND path = $3 AND size = $4 AND mtime = $5 \
                    AND probe_json = $6 AND video_codec_tag IS NULL",
                params!(
                    video_codec_tag,
                    candidate.id,
                    candidate.path.as_str(),
                    candidate.size,
                    candidate.mtime,
                    candidate.probe_json.as_str()
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn files_missing_field_order(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingFieldOrder>, StoreError> {
        #[derive(Debug)]
        struct MissingRow {
            id: i64,
            path: String,
            size: i64,
            mtime: i64,
            probe_json: String,
        }
        impl From<&mut Row<'_>> for MissingRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    id: row.get("id"),
                    path: row.get("path"),
                    size: row.get("size"),
                    mtime: row.get("mtime"),
                    probe_json: row.get("probe_json"),
                }
            }
        }
        Ok(self
            .client()
            .query_consistent_map::<MissingRow, _>(
                "files_missing_field_order",
                "SELECT id, path, size, mtime, probe_json FROM files \
                  WHERE field_order IS NULL AND probe_json IS NOT NULL AND id > $1 \
                  ORDER BY id LIMIT $2",
                params!(after_id, limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| MissingFieldOrder {
                id: row.id,
                path: row.path,
                size: row.size,
                mtime: row.mtime,
                probe_json: row.probe_json,
            })
            .collect())
    }

    async fn files_with_stored_audio_streams(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<StoredAudioStreams>, StoreError> {
        #[derive(Debug)]
        struct StoredRow(StoredAudioStreams);
        impl From<&mut Row<'_>> for StoredRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self(StoredAudioStreams {
                    id: row.get("id"),
                    path: row.get("path"),
                    size: row.get("size"),
                    mtime: row.get("mtime"),
                    probe_json: row.get("probe_json"),
                    audio_streams: row.get("audio_streams"),
                })
            }
        }
        // An empty page stamps the backfill done for good, and the cursor
        // passes ids without revisiting them in a pass, so a lagging replica
        // could leave a committed mislabelled row on direct play.
        Ok(self
            .client()
            // authority: an empty page stamps the backfill done for good.
            .query_consistent_map::<StoredRow, _>(
                "files_with_stored_audio_streams",
                "SELECT id, path, size, mtime, probe_json, audio_streams FROM files \
                  WHERE probe_json IS NOT NULL \
                    AND audio_streams IS NOT NULL AND audio_streams != '[]' \
                    AND instr(audio_streams, '\"sample_entry\":') = 0 \
                    AND EXISTS ( \
                          SELECT 1 FROM ( \
                            SELECT ',' || CASE WHEN json_valid(files.probe_json) \
                                THEN json_extract(files.probe_json, '$.format.format_name') \
                                END || ',' AS names) \
                           WHERE instr(names, ',mp4,') > 0 OR instr(names, ',mov,') > 0) \
                    AND id > $1 \
                  ORDER BY id LIMIT $2",
                params!(after_id, limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn set_file_audio_streams(
        &self,
        candidate: &StoredAudioStreams,
        audio_streams: &str,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "set_file_audio_streams",
                "UPDATE files SET audio_streams = $1 \
                  WHERE id = $2 AND path = $3 AND size = $4 AND mtime = $5 \
                    AND probe_json = $6 AND audio_streams = $7",
                params!(
                    audio_streams,
                    candidate.id,
                    candidate.path.as_str(),
                    candidate.size,
                    candidate.mtime,
                    candidate.probe_json.as_str(),
                    candidate.audio_streams.as_str()
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn files_missing_luminance(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError> {
        #[derive(Debug)]
        struct MissingRow {
            id: i64,
            path: String,
            size: i64,
            mtime: i64,
            probe_json: String,
        }
        impl From<&mut Row<'_>> for MissingRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    id: row.get("id"),
                    path: row.get("path"),
                    size: row.get("size"),
                    mtime: row.get("mtime"),
                    probe_json: row.get("probe_json"),
                }
            }
        }
        Ok(self
            .client()
            .query_consistent_map::<MissingRow, _>(
                "files_missing_luminance",
                "SELECT id, path, size, mtime, probe_json FROM files \
             WHERE hdr IS NOT NULL AND luminance_source IS NULL \
               AND probe_json IS NOT NULL AND id > $1 ORDER BY id LIMIT $2",
                params!(after_id, limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| MissingVideoCodecTag {
                id: row.id,
                path: row.path,
                size: row.size,
                mtime: row.mtime,
                probe_json: row.probe_json,
            })
            .collect())
    }

    async fn set_file_field_order(
        &self,
        candidate: &MissingFieldOrder,
        field_order: &str,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "set_file_field_order",
                "UPDATE files SET field_order = $1 \
                  WHERE id = $2 AND path = $3 AND size = $4 AND mtime = $5 \
                    AND probe_json = $6 AND field_order IS NULL",
                params!(
                    field_order,
                    candidate.id,
                    candidate.path.as_str(),
                    candidate.size,
                    candidate.mtime,
                    candidate.probe_json.as_str()
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn set_file_luminance(
        &self,
        candidate: &MissingVideoCodecTag,
        max_cll: Option<i64>,
        max_fall: Option<i64>,
        mastering_max_luminance: Option<i64>,
        source: &str,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "set_file_luminance",
                "UPDATE files SET max_cll = $1, max_fall = $2, \
             mastering_max_luminance = $3, luminance_source = $4 \
             WHERE id = $5 AND path = $6 AND size = $7 AND mtime = $8 \
               AND probe_json = $9 AND luminance_source IS NULL",
                params!(
                    max_cll,
                    max_fall,
                    mastering_max_luminance,
                    source,
                    candidate.id,
                    candidate.path.as_str(),
                    candidate.size,
                    candidate.mtime,
                    candidate.probe_json.as_str()
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn files_without_luminance_facts(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError> {
        #[derive(Debug)]
        struct UnobservedRow {
            id: i64,
            path: String,
            size: i64,
            mtime: i64,
            probe_json: String,
        }
        impl From<&mut Row<'_>> for UnobservedRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    id: row.get("id"),
                    path: row.get("path"),
                    size: row.get("size"),
                    mtime: row.get("mtime"),
                    probe_json: row.get("probe_json"),
                }
            }
        }
        // The frame walk's cursor passes ids for good, so a page read from a
        // lagging replica could skip a committed `none` row forever.
        Ok(self
            .client()
            // authority: the cursor never revisits an id it has passed.
            .query_consistent_map::<UnobservedRow, _>(
                "files_without_luminance_facts",
                "SELECT id, path, size, mtime, probe_json FROM files \
                  WHERE hdr IS NOT NULL AND luminance_source = 'none' \
                    AND probe_json IS NOT NULL AND id > $1 ORDER BY id LIMIT $2",
                params!(after_id, limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| MissingVideoCodecTag {
                id: row.id,
                path: row.path,
                size: row.size,
                mtime: row.mtime,
                probe_json: row.probe_json,
            })
            .collect())
    }

    async fn files_with_unsignalled_transfer(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError> {
        #[derive(Debug)]
        struct CandidateRow {
            id: i64,
            path: String,
            size: i64,
            mtime: i64,
            probe_json: String,
        }
        impl From<&mut Row<'_>> for CandidateRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    id: row.get("id"),
                    path: row.get("path"),
                    size: row.get("size"),
                    mtime: row.get("mtime"),
                    probe_json: row.get("probe_json"),
                }
            }
        }
        // The walk's cursor passes ids for good, so a page read from a
        // lagging replica could skip a committed SDR row forever.
        Ok(self
            .client()
            // authority: the cursor never revisits an id it has passed.
            .query_consistent_map::<CandidateRow, _>(
                "files_with_unsignalled_transfer",
                "SELECT id, path, size, mtime, probe_json FROM files \
                  WHERE hdr IS NULL AND probe_json IS NOT NULL AND id > $1 \
                    AND (bit_depth >= 10 OR instr(probe_json, '\"bt2020\"') > 0) \
                  ORDER BY id LIMIT $2",
                params!(after_id, limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| MissingVideoCodecTag {
                id: row.id,
                path: row.path,
                size: row.size,
                mtime: row.mtime,
                probe_json: row.probe_json,
            })
            .collect())
    }

    async fn set_file_frame_dynamic_range(
        &self,
        candidate: &MissingVideoCodecTag,
        observed: &crate::scan::probe::FrameDynamicRange,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "set_file_frame_dynamic_range",
                "UPDATE files SET hdr = $1, hdr_format = $2, max_cll = $3, max_fall = $4, \
                  mastering_max_luminance = $5, luminance_source = $6 \
                  WHERE id = $7 AND path = $8 AND size = $9 AND mtime = $10 \
                    AND probe_json = $11 AND hdr IS NULL",
                params!(
                    observed.hdr.as_str(),
                    observed.hdr_format.as_deref(),
                    observed.max_cll,
                    observed.max_fall,
                    observed.mastering_max_luminance,
                    observed.luminance_source.as_str(),
                    candidate.id,
                    candidate.path.as_str(),
                    candidate.size,
                    candidate.mtime,
                    candidate.probe_json.as_str()
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn files_with_plain_hdr10(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError> {
        #[derive(Debug)]
        struct CandidateRow {
            id: i64,
            path: String,
            size: i64,
            mtime: i64,
            probe_json: String,
        }
        impl From<&mut Row<'_>> for CandidateRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    id: row.get("id"),
                    path: row.get("path"),
                    size: row.get("size"),
                    mtime: row.get("mtime"),
                    probe_json: row.get("probe_json"),
                }
            }
        }
        // The walk's cursor passes ids for good, so a page read from a
        // lagging replica could skip a committed HDR10 row forever.
        Ok(self
            .client()
            // authority: the cursor never revisits an id it has passed.
            .query_consistent_map::<CandidateRow, _>(
                "files_with_plain_hdr10",
                "SELECT id, path, size, mtime, probe_json FROM files \
                  WHERE hdr = 'hdr10' AND hdr_format = 'HDR10' \
                    AND video_codec IN ('hevc', 'av1') \
                    AND probe_json IS NOT NULL AND id > $1 \
                  ORDER BY id LIMIT $2",
                params!(after_id, limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| MissingVideoCodecTag {
                id: row.id,
                path: row.path,
                size: row.size,
                mtime: row.mtime,
                probe_json: row.probe_json,
            })
            .collect())
    }

    async fn set_file_hdr10plus(
        &self,
        candidate: &MissingVideoCodecTag,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "set_file_hdr10plus",
                "UPDATE files SET hdr_format = 'HDR10+' \
                  WHERE id = $1 AND path = $2 AND size = $3 AND mtime = $4 \
                    AND probe_json = $5 AND hdr = 'hdr10' AND hdr_format = 'HDR10'",
                params!(
                    candidate.id,
                    candidate.path.as_str(),
                    candidate.size,
                    candidate.mtime,
                    candidate.probe_json.as_str()
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn hdr10plus_authored_candidates(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError> {
        #[derive(Debug)]
        struct CandidateRow {
            id: i64,
            path: String,
            size: i64,
            mtime: i64,
            probe_json: String,
        }
        impl From<&mut Row<'_>> for CandidateRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    id: row.get("id"),
                    path: row.get("path"),
                    size: row.get("size"),
                    mtime: row.get("mtime"),
                    probe_json: row.get("probe_json"),
                }
            }
        }
        Ok(self
            .client()
            // authority: the cursor never revisits an id it has passed.
            .query_consistent_map::<CandidateRow, _>(
                "hdr10plus_authored_candidates",
                crate::store::hdr10plus_authored::CANDIDATES,
                params!(after_id, limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| MissingVideoCodecTag {
                id: row.id,
                path: row.path,
                size: row.size,
                mtime: row.mtime,
                probe_json: row.probe_json,
            })
            .collect())
    }

    async fn put_hdr10plus_authored(
        &self,
        candidate: &MissingVideoCodecTag,
        authored: bool,
        now: i64,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "put_hdr10plus_authored",
                crate::store::hdr10plus_authored::UPSERT,
                params!(
                    i64::from(authored),
                    now,
                    candidate.id,
                    candidate.path.as_str(),
                    candidate.size,
                    candidate.mtime,
                    candidate.probe_json.as_str()
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn files_awaiting_dv_packet_sample(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<DvPacketSampleCandidate>, StoreError> {
        #[derive(Debug)]
        struct CandidateRow {
            id: i64,
            path: String,
            size: i64,
            mtime: i64,
            scanned_at: i64,
            probe_json: String,
        }
        impl From<&mut Row<'_>> for CandidateRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    id: row.get("id"),
                    path: row.get("path"),
                    size: row.get("size"),
                    mtime: row.get("mtime"),
                    scanned_at: row.get("scanned_at"),
                    probe_json: row.get("probe_json"),
                }
            }
        }
        // The walk's cursor passes ids for good, so a page read from a
        // lagging replica could skip a committed candidate forever.
        Ok(self
            .client()
            // authority: the cursor never revisits an id it has passed.
            .query_consistent_map::<CandidateRow, _>(
                "files_awaiting_dv_packet_sample",
                DV_PACKET_SAMPLE_CANDIDATES,
                params!(after_id, limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| DvPacketSampleCandidate {
                id: row.id,
                path: row.path,
                size: row.size,
                mtime: row.mtime,
                scanned_at: row.scanned_at,
                probe_json: row.probe_json,
            })
            .collect())
    }

    async fn set_file_packet_sample_dolby_vision(
        &self,
        candidate: &DvPacketSampleCandidate,
        promotion: &crate::scan::probe::PacketSamplePromotion,
        scanned_at: i64,
    ) -> Result<bool, StoreError> {
        let facts = promotion.dolby_vision;
        let changed = self
            .client()
            .execute(
                "set_file_packet_sample_dolby_vision",
                DV_PACKET_SAMPLE_PROMOTION,
                params!(
                    promotion.field,
                    promotion.graft.as_str(),
                    promotion.hdr_format.as_str(),
                    facts.profile,
                    facts.level,
                    facts.bl_compat_id,
                    facts.el_present.map(i64::from),
                    facts.rpu_present.map(i64::from),
                    promotion.max_cll,
                    promotion.max_fall,
                    promotion.mastering_max_luminance,
                    promotion.luminance_source.as_deref(),
                    scanned_at,
                    candidate.id,
                    candidate.path.as_str(),
                    candidate.size,
                    candidate.mtime,
                    candidate.scanned_at,
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn hdr10plus_generation_candidates(
        &self,
        after_id: i64,
        version: &str,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError> {
        #[derive(Debug)]
        struct CandidateRow {
            id: i64,
            path: String,
            size: i64,
            mtime: i64,
            probe_json: String,
        }
        impl From<&mut Row<'_>> for CandidateRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    id: row.get("id"),
                    path: row.get("path"),
                    size: row.get("size"),
                    mtime: row.get("mtime"),
                    probe_json: row.get("probe_json"),
                }
            }
        }
        Ok(self
            .client()
            // authority: the cursor never revisits an id it has passed.
            .query_consistent_map::<CandidateRow, _>(
                "hdr10plus_generation_candidates",
                crate::store::hdr10plus_generated::CANDIDATES,
                params!(after_id, version.to_owned(), limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| MissingVideoCodecTag {
                id: row.id,
                path: row.path,
                size: row.size,
                mtime: row.mtime,
                probe_json: row.probe_json,
            })
            .collect())
    }

    async fn put_hdr10plus_generation(
        &self,
        generation: &crate::store::hdr10plus_generated::Hdr10PlusGeneration,
        now: i64,
    ) -> Result<bool, StoreError> {
        let shots = generation.shots_text()?;
        let changed = self
            .client()
            .execute(
                "put_hdr10plus_generation",
                crate::store::hdr10plus_generated::UPSERT,
                params!(
                    generation.version.clone(),
                    generation.digest.clone(),
                    generation.time_base_text(),
                    shots,
                    generation.failure.clone(),
                    now,
                    generation.file_id,
                    generation.size,
                    generation.mtime
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn hdr10plus_generation(
        &self,
        file_id: i64,
        version: &str,
    ) -> Result<Option<crate::store::hdr10plus_generated::Hdr10PlusGeneration>, StoreError> {
        #[derive(Debug)]
        struct GenerationRow {
            file_id: i64,
            size: i64,
            mtime: i64,
            version: String,
            digest: String,
            time_base: String,
            shots: String,
            failure: Option<String>,
        }
        impl From<&mut Row<'_>> for GenerationRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    file_id: row.get("file_id"),
                    size: row.get("size"),
                    mtime: row.get("mtime"),
                    version: row.get("version"),
                    digest: row.get("digest"),
                    time_base: row.get("time_base"),
                    shots: row.get("shots"),
                    failure: row.get("failure"),
                }
            }
        }
        let rows = self
            .client()
            // authority: a session pins the scan it starts with, so it reads the committed row.
            .query_consistent_map::<GenerationRow, _>(
                "hdr10plus_generation",
                crate::store::hdr10plus_generated::CURRENT,
                params!(file_id, version.to_owned()),
            )
            .await
            .map_err(database_error)?;
        rows.into_iter()
            .next()
            .map(|row| {
                crate::store::hdr10plus_generated::Hdr10PlusGeneration::from_row(
                    row.file_id,
                    row.size,
                    row.mtime,
                    row.version,
                    row.digest,
                    &row.time_base,
                    &row.shots,
                    row.failure,
                )
            })
            .transpose()
    }

    async fn fragment_index_fresh(
        &self,
        limit: i64,
    ) -> Result<Vec<crate::store::fragment_index_fresh::FreshIndexFile>, StoreError> {
        struct FreshRow {
            file_id: i64,
            revision: i64,
        }
        impl From<&mut Row<'_>> for FreshRow {
            fn from(row: &mut Row<'_>) -> Self {
                Self {
                    file_id: row.get("file_id"),
                    revision: row.get("revision"),
                }
            }
        }
        Ok(self
            .client()
            // authority: discovery orders by the committed fresh list; a lagging replica would re-walk files a peer has just settled.
            .query_consistent_map::<FreshRow, _>(
                "fragment_index_fresh",
                crate::store::fragment_index_fresh::OLDEST,
                params!(limit.max(0)),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| crate::store::fragment_index_fresh::FreshIndexFile {
                file_id: row.file_id,
                revision: row.revision,
            })
            .collect())
    }

    async fn settle_fragment_index_fresh(
        &self,
        fresh: crate::store::fragment_index_fresh::FreshIndexFile,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "settle_fragment_index_fresh",
                crate::store::fragment_index_fresh::SETTLE,
                params!(fresh.file_id, fresh.revision),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn set_file_frame_luminance(
        &self,
        candidate: &MissingVideoCodecTag,
        max_cll: Option<i64>,
        max_fall: Option<i64>,
        mastering_max_luminance: Option<i64>,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "set_file_frame_luminance",
                "UPDATE files SET max_cll = $1, max_fall = $2, \
                  mastering_max_luminance = $3, luminance_source = 'frame' \
                  WHERE id = $4 AND path = $5 AND size = $6 AND mtime = $7 \
                    AND probe_json = $8 AND luminance_source = 'none'",
                params!(
                    max_cll,
                    max_fall,
                    mastering_max_luminance,
                    candidate.id,
                    candidate.path.as_str(),
                    candidate.size,
                    candidate.mtime,
                    candidate.probe_json.as_str()
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn set_file_dolby_vision(
        &self,
        file_id: i64,
        facts: crate::domain::DolbyVisionFacts,
        hdr_format: Option<&str>,
    ) -> Result<(), StoreError> {
        self.client()
            .execute(
                "set_file_dolby_vision",
                // Placeholders have to appear in order, so the id is last:
                // the transport rejects a statement whose first `$n` is not
                // `$1`.
                "UPDATE files SET dv_profile = $1, dv_level = $2, dv_bl_compat_id = $3, \
                                  dv_el_present = $4, dv_rpu_present = $5, \
                                  hdr_format = COALESCE($6, hdr_format) \
                  WHERE id = $7",
                params!(
                    facts.profile,
                    facts.level,
                    facts.bl_compat_id,
                    facts.el_present.map(i64::from),
                    facts.rpu_present.map(i64::from),
                    hdr_format,
                    file_id
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(())
    }

    async fn get_file_probe_json(&self, file_id: i64) -> Result<Option<String>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<ProbeJsonRow, _>(
                "get_file_probe_json",
                "SELECT probe_json FROM files WHERE id = $1",
                params!(file_id),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .and_then(|row| row.probe_json))
    }

    async fn get_file_probe_chapters_json(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
    ) -> Result<Option<String>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<ProbeJsonRow, _>(
                "get_file_probe_chapters_json",
                "SELECT CASE
                   WHEN probe_json IS NOT NULL AND json_valid(probe_json)
                    AND json_type(probe_json, '$.chapters') = 'array'
                   THEN json_extract(probe_json, '$.chapters') END AS probe_json
                   FROM files WHERE id = $1 AND size = $2 AND mtime = $3",
                params!(file_id, size, mtime),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .and_then(|row| row.probe_json))
    }

    async fn merge_file_probe_chapters(
        &self,
        file_id: i64,
        chapters_json: &str,
    ) -> Result<(), StoreError> {
        self.execute(
            "merge_file_probe_chapters",
            "UPDATE files SET probe_json = json_set(probe_json, '$.chapters', json($1)) \
             WHERE id = $2 AND probe_json IS NOT NULL",
            params!(chapters_json, file_id),
        )
        .await?;
        Ok(())
    }

    async fn merge_file_probe_chapters_if_missing(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
        chapters_json: &str,
    ) -> Result<(), StoreError> {
        self.execute(
            "merge_file_probe_chapters",
            "UPDATE files SET probe_json = json_set(probe_json, '$.chapters', json($1)) \
             WHERE id = $2 AND size = $3 AND mtime = $4
               AND CASE WHEN json_valid(probe_json)
                        THEN json_type(probe_json, '$.chapters') IS NOT 'array'
                        ELSE 0 END",
            params!(chapters_json, file_id, size, mtime),
        )
        .await?;
        Ok(())
    }

    async fn merge_file_probe_hevc_parameter_sets(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
        census_json: &str,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "merge_file_probe_hevc_parameter_sets",
                "UPDATE files \
                    SET probe_json = json_set(probe_json, '$.plurx_hevc_parameter_sets', json($1)) \
                  WHERE id = $2 AND size = $3 AND mtime = $4 AND probe_json IS NOT NULL \
                    AND NOT ( \
                        json_extract($1, '$.verdict') IS 'inconclusive' \
                        AND json_extract(probe_json, '$.plurx_hevc_parameter_sets.revision') IS json_extract($1, '$.revision') \
                        AND json_extract(probe_json, '$.plurx_hevc_parameter_sets.size') IS json_extract($1, '$.size') \
                        AND json_extract(probe_json, '$.plurx_hevc_parameter_sets.mtime') IS json_extract($1, '$.mtime') \
                        AND (COALESCE(json_extract(probe_json, '$.plurx_hevc_parameter_sets.verdict'), '') IN ('constant', 'varying') \
                             OR (COALESCE(json_extract(probe_json, '$.plurx_hevc_parameter_sets.verdict'), '') = 'inconclusive' \
                                 AND (COALESCE(json_extract(probe_json, '$.plurx_hevc_parameter_sets.reader'), 0) > COALESCE(json_extract($1, '$.reader'), 0) \
                                      OR (COALESCE(json_extract(probe_json, '$.plurx_hevc_parameter_sets.reader'), 0) = COALESCE(json_extract($1, '$.reader'), 0) \
                                          AND COALESCE(json_extract(probe_json, '$.plurx_hevc_parameter_sets.index_attempts'), 0) \
                                             >= COALESCE(json_extract($1, '$.index_attempts'), 0))))))",
                params!(census_json, file_id, size, mtime),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn merge_file_probe_hevc_scan(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
        scan_json: &str,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "merge_file_probe_hevc_scan",
                "UPDATE files \
                    SET probe_json = json_set(probe_json, '$.plurx_hevc_scan_v1', json($1)) \
                  WHERE id = $2 AND size = $3 AND mtime = $4 AND probe_json IS NOT NULL",
                params!(scan_json, file_id, size, mtime),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn merge_file_probe_content_encoding(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
        report_json: &str,
    ) -> Result<bool, StoreError> {
        let changed = self
            .client()
            .execute(
                "merge_file_probe_content_encoding",
                "UPDATE files \
                    SET probe_json = json_set(probe_json, '$.plurx_content_encoding', json($1)) \
                  WHERE id = $2 AND size = $3 AND mtime = $4 AND probe_json IS NOT NULL",
                params!(report_json, file_id, size, mtime),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn merge_file_probe_dv_levels(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
        record: &crate::scan::dv_levels::DvLevelsRecord,
    ) -> Result<bool, StoreError> {
        let record = serde_json::to_string(record)
            .map_err(|error| StoreError::Task(format!("encode DV levels record: {error}")))?;
        let changed = self
            .client()
            .execute(
                "merge_file_probe_dv_levels",
                "UPDATE files \
                    SET probe_json = json_set(probe_json, '$.plurx_dv_levels_v1', json($1)) \
                  WHERE id = $2 AND size = $3 AND mtime = $4 AND probe_json IS NOT NULL",
                params!(record, file_id, size, mtime),
            )
            .await
            .map_err(database_error)?;
        Ok(changed == 1)
    }

    async fn files_missing_audio_equivalence(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MediaFile>, StoreError> {
        // A local replica read: it only picks candidates. The publication is
        // fenced on the source and on the record still being needed.
        files(
            self.client()
                .query_map::<FileRow, _>(
                    "files_missing_audio_equivalence",
                    format!(
                        "SELECT {FILE_COLS} FROM files \
                          WHERE probe_json IS NOT NULL AND {needs} \
                            AND id > $1 \
                          ORDER BY id LIMIT $2",
                        needs = crate::scan::audio_equivalence::needs_measure_sql!(
                            "probe_json",
                            "audio_streams"
                        ),
                    ),
                    params!(after_id, limit.max(0)),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn video_files_before(
        &self,
        before_id: i64,
        limit: i64,
    ) -> Result<Vec<MediaFile>, StoreError> {
        // A local replica read: it only picks candidates, and the source is
        // checked again before anything is read or published.
        files(
            self.client()
                .query_map::<FileRow, _>(
                    "video_files_before",
                    format!(
                        "SELECT {FILE_COLS} FROM files \
                          WHERE video_codec IS NOT NULL AND duration_ms > 0 AND id < $1 \
                          ORDER BY id DESC LIMIT $2"
                    ),
                    params!(before_id, limit.max(0)),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn files_missing_dv_levels(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MediaFile>, StoreError> {
        // A local replica read (`query_map`): this only picks candidates. The
        // graft that follows is fenced on size and mtime and fills the field (or replaces a stale one, `needs_read_sql`)
        // only while it is absent, so a lagging page costs nothing.
        files(
            self.client()
                .query_map::<FileRow, _>(
                    "files_missing_dv_levels",
                    format!(
                        "SELECT {FILE_COLS} FROM files \
                          WHERE video_codec = 'hevc' AND dv_profile IN (5,7,8) \
                            AND dv_rpu_present = 1 \
                            AND probe_json IS NOT NULL \
                            AND {needs_read} \
                            AND id > $1 \
                          ORDER BY id LIMIT $2",
                        needs_read = crate::scan::dv_levels::needs_read_sql!("probe_json"),
                    ),
                    params!(after_id, limit.max(0)),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn files_missing_probe(
        &self,
        library_id: Option<i64>,
    ) -> Result<Vec<MediaFile>, StoreError> {
        files(
            self.client()
                .query_consistent_map::<FileRow, _>(
                    "files_missing_probe",
                    format!(
                        "SELECT {FILE_COLS} FROM files WHERE probe_json IS NULL \
                           AND ($1 IS NULL OR item_id IN \
                               (SELECT id FROM items WHERE library_id = $1)) \
                         ORDER BY scanned_at ASC, id ASC"
                    ),
                    params!(library_id),
                )
                .await
                .map_err(database_error)?,
        )
    }

    async fn library_file_paths(&self, library_id: i64) -> Result<Vec<(i64, PathBuf)>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<PathRow, _>(
                "library_file_paths",
                "SELECT f.id AS id, f.path AS path FROM files f \
                 JOIN items i ON i.id = f.item_id WHERE i.library_id = $1",
                params!(library_id),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| (row.id, PathBuf::from(row.path)))
            .collect())
    }

    async fn library_file_paths_under(
        &self,
        library_id: i64,
        folder: &std::path::Path,
    ) -> Result<Vec<(i64, PathBuf)>, StoreError> {
        let folder = folder.to_string_lossy().trim_end_matches('/').to_owned();
        Ok(self
            .client()
            // authority: a removal sweep must see every committed file under the folder.
            .query_consistent_map::<PathRow, _>(
                "library_file_paths_under",
                "SELECT f.id AS id, f.path AS path FROM files f \
                 JOIN items i ON i.id = f.item_id WHERE i.library_id = $1 \
                 AND (f.path = $2 OR substr(f.path, 1, length($2) + 1) = $2 || '/')",
                params!(library_id, folder),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(|row| (row.id, PathBuf::from(row.path)))
            .collect())
    }

    async fn ensure_library_root_fingerprint(
        &self,
        library_id: i64,
        configured_paths: &[PathBuf],
        fingerprint: &str,
        allow_establish: bool,
    ) -> Result<RootFingerprintStatus, StoreError> {
        let configured_paths = super::library_paths_json(configured_paths)?;
        let sql = format!(
            "INSERT INTO library_roots (library_id, fingerprint) \
             SELECT $1, $2 WHERE $3 AND {} \
             ON CONFLICT(library_id) DO NOTHING",
            super::library_paths_are_sql("$1", "$4")
        );
        let inserted = self
            .client()
            .execute(
                "ensure_library_root_fingerprint",
                sql,
                params!(
                    library_id,
                    fingerprint,
                    allow_establish,
                    configured_paths.as_str()
                ),
            )
            .await?;
        if inserted == 1 {
            return Ok(RootFingerprintStatus::Established);
        }
        if !library_paths_are(
            "ensure_library_root_fingerprint",
            self.client(),
            library_id,
            &configured_paths,
        )
        .await?
        {
            return Ok(RootFingerprintStatus::ConfigurationChanged);
        }
        let expected = self
            .client()
            .query_consistent_map::<RootFingerprintRow, _>(
                "ensure_library_root_fingerprint",
                "SELECT fingerprint FROM library_roots WHERE library_id = $1",
                params!(library_id),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .map(|row| row.fingerprint);
        let Some(expected) = expected else {
            return Ok(RootFingerprintStatus::Unestablished);
        };
        if expected == fingerprint {
            Ok(RootFingerprintStatus::Matched)
        } else {
            Ok(RootFingerprintStatus::Mismatch { expected })
        }
    }

    async fn reconcile_library(
        &self,
        library_id: i64,
        root_fingerprint: &str,
        gone_file_ids: &[i64],
        prune_limit: u64,
        offload_keep: &[i64],
        offloaded_at: i64,
    ) -> Result<ReconcileOutcome, StoreError> {
        if let Some(refusal) = super::reconcile_payload_refusal(gone_file_ids, prune_limit) {
            return Ok(refusal);
        }
        let keep_json = ids_json(offload_keep)?;
        let expected = self
            .client()
            .query_consistent_map::<RootFingerprintRow, _>(
                "reconcile_library",
                "SELECT fingerprint FROM library_roots WHERE library_id = $1",
                params!(library_id),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .map(|row| row.fingerprint);
        if let Some(refusal) =
            reconcile_refusal(expected.as_deref(), root_fingerprint, 0, prune_limit)
        {
            return Ok(refusal);
        }

        let gone_file_ids = ids_json(gone_file_ids)?;
        let requested = scalar_with(
            "reconcile_library",
            self.client(),
            "SELECT COUNT(*) AS value FROM files f JOIN items i ON i.id = f.item_id \
             WHERE i.library_id = $1 \
               AND f.id IN (SELECT value FROM json_each($2))"
                .to_owned(),
            params!(library_id, &gone_file_ids),
        )
        .await?
        .max(0) as u64;
        if let Some(refusal) = reconcile_refusal(
            expected.as_deref(),
            root_fingerprint,
            requested,
            prune_limit,
        ) {
            return Ok(refusal);
        }

        let limit = i64::try_from(prune_limit).unwrap_or(i64::MAX);
        let statements: Vec<(String, hiqlite::Params)> = vec![
            (
                "INSERT INTO scan_reconcile_guards (library_id) \
                     SELECT $1 WHERE EXISTS (SELECT 1 FROM library_roots \
                         WHERE library_id = $1 AND fingerprint = $2) \
                     AND (SELECT COUNT(*) FROM files f JOIN items i ON i.id = f.item_id \
                          WHERE i.library_id = $1 \
                            AND f.id IN (SELECT value FROM json_each($3))) <= $4 \
                     ON CONFLICT(library_id) DO NOTHING"
                    .to_owned(),
                params!(library_id, root_fingerprint, &gone_file_ids, limit),
            ),
            (
                "DELETE FROM files \
                 WHERE item_id IN (SELECT id FROM items WHERE library_id = $1) \
                   AND id IN (SELECT value FROM json_each($2)) \
                   AND NOT EXISTS (SELECT 1 FROM dv_conversions d \
                                   WHERE d.file_id = files.id \
                                     AND d.state IN ('running', 'verified')) \
                   AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $1)"
                    .to_owned(),
                params!(library_id, &gone_file_ids),
            ),
            (
                // Inside the same transaction as the delete above and the
                // prune below: an offloaded leaf is marked before the prune
                // can see it fileless, and a failed reconcile marks nothing.
                format!(
                    // Placeholders must first appear in order: the mark ($1) and
                    // the keep list ($2, in the shared predicate) come first.
                    "UPDATE items SET offloaded_at = COALESCE(offloaded_at, $1) \
                     WHERE {MARK_KEPT_PREDICATE} \
                       AND library_id = $3 \
                       AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $3)"
                ),
                params!(offloaded_at, &keep_json, library_id),
            ),
            (
                concat!(
                    "DELETE FROM items WHERE library_id = $1 \
                 AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $1) \
                 AND ",
                    crate::store::offload::fileless_prunable_leaf!()
                )
                .to_owned(),
                params!(library_id),
            ),
            (
                "DELETE FROM items WHERE library_id = $1 \
                 AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $1) \
                 AND kind = 'season' AND NOT EXISTS (SELECT 1 FROM items child \
                     WHERE child.parent_id = items.id AND child.kind = 'episode')"
                    .to_owned(),
                params!(library_id),
            ),
            (
                "DELETE FROM items WHERE library_id = $1 \
                 AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $1) \
                 AND kind = 'show' AND NOT EXISTS (SELECT 1 FROM items child \
                     WHERE child.parent_id = items.id AND child.kind = 'season')"
                    .to_owned(),
                params!(library_id),
            ),
            (
                "WITH RECURSIVE descendants(root_id, id, kind) AS ( \
                     SELECT root.id, child.id, child.kind FROM items root \
                     LEFT JOIN items child ON child.parent_id = root.id \
                     WHERE root.library_id = $1 AND root.kind = 'folder' \
                     UNION SELECT descendants.root_id, child.id, child.kind \
                     FROM descendants JOIN items child ON child.parent_id = descendants.id \
                 ) INSERT INTO scan_reconcile_items (library_id, item_id) \
                   SELECT $1, items.id FROM items \
                   WHERE items.library_id = $1 AND items.kind = 'folder' \
                     AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $1) \
                     AND NOT EXISTS (SELECT 1 FROM descendants \
                                     WHERE root_id = items.id AND kind != 'folder') \
                   ON CONFLICT(library_id, item_id) DO NOTHING"
                    .to_owned(),
                params!(library_id),
            ),
            (
                "DELETE FROM items WHERE library_id = $1 AND id IN \
                    (SELECT item_id FROM scan_reconcile_items WHERE library_id = $1)"
                    .to_owned(),
                params!(library_id),
            ),
            (
                "DELETE FROM scan_reconcile_items WHERE library_id = $1".to_owned(),
                params!(library_id),
            ),
            (
                "DELETE FROM scan_reconcile_guards WHERE library_id = $1".to_owned(),
                params!(library_id),
            ),
        ];
        for (sql, _) in &statements {
            validate_sql(sql)?;
        }
        let results = self
            .client()
            .txn("reconcile_library", statements)
            .await
            .map_err(database_error)?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        if results.first().copied() != Some(1) {
            let expected = self
                .client()
                .query_consistent_map::<RootFingerprintRow, _>(
                    "reconcile_library",
                    "SELECT fingerprint FROM library_roots WHERE library_id = $1",
                    params!(library_id),
                )
                .await
                .map_err(database_error)?
                .into_iter()
                .next()
                .map(|row| row.fingerprint);
            let requested = scalar_with(
                "reconcile_library",
                self.client(),
                "SELECT COUNT(*) AS value FROM files f JOIN items i ON i.id = f.item_id \
                 WHERE i.library_id = $1 \
                   AND f.id IN (SELECT value FROM json_each($2))"
                    .to_owned(),
                params!(library_id, &gone_file_ids),
            )
            .await?
            .max(0) as u64;
            if let Some(refusal) = reconcile_refusal(
                expected.as_deref(),
                root_fingerprint,
                requested,
                prune_limit,
            ) {
                return Ok(refusal);
            }
            return Err(StoreError::Database(
                "scan reconciliation guard was already held by another operation".to_owned(),
            ));
        }
        Ok(ReconcileOutcome::Applied {
            deleted_files: results[1] as u64,
            pruned_items: results[2..=5].iter().map(|rows| *rows as u64).sum(),
        })
    }

    async fn remove_files_outside_library_roots(
        &self,
        library_id: i64,
        configured_paths: &[PathBuf],
        file_ids: &[i64],
    ) -> Result<RootRemovalOutcome, StoreError> {
        super::root_removal_payload(file_ids)?;
        let configured_paths = super::library_paths_json(configured_paths)?;
        let ids = serde_json::to_string(file_ids).map_err(database_error)?;
        let statements = root_removal_statements(library_id, &configured_paths, &ids, None)?;
        let results = self
            .client()
            .txn("remove_files_outside_library_roots", statements)
            .await
            .map_err(database_error)?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        root_removal_outcome(
            "remove_files_outside_library_roots",
            self.client(),
            library_id,
            &configured_paths,
            &results,
        )
        .await
    }

    async fn reset_library_root_fingerprint(&self, library_id: i64) -> Result<bool, StoreError> {
        Ok(self
            .execute(
                "reset_library_root_fingerprint",
                "DELETE FROM library_roots WHERE library_id = $1",
                params!(library_id),
            )
            .await?
            == 1)
    }

    async fn rebuild_search_index(&self) -> Result<u64, StoreError> {
        let statements = vec![
            ("DELETE FROM classification_fts".to_string(), params!()),
            (crate::store::classification::rebuild_sql(), params!()),
            ("DELETE FROM items_fts".to_string(), params!()),
            (
                "INSERT INTO items_fts(rowid, title, overview, tags) \
                 SELECT id, title, overview, tags FROM items"
                    .to_string(),
                params!(),
            ),
        ];
        for (sql, _) in &statements {
            validate_sql(sql)?;
        }
        let results = self
            .client()
            .txn("rebuild_search_index", statements)
            .await
            .map_err(database_error)?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(results.get(3).copied().unwrap_or(0) as u64)
    }

    async fn delete_files(&self, ids: &[i64]) -> Result<u64, StoreError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let sql = "DELETE FROM files WHERE id = $1";
        validate_sql(sql)?;
        let results = self
            .client()
            .txn("delete_files", ids.iter().map(|id| (sql, params!(*id))))
            .await
            .map_err(database_error)?;
        results.into_iter().try_fold(0_u64, |deleted, result| {
            result
                .map(|rows| deleted + rows as u64)
                .map_err(database_error)
        })
    }

    async fn prune_empty_items(&self, library_id: i64) -> Result<u64, StoreError> {
        let statements = PRUNE_EMPTY_ITEMS_SQL;
        for sql in statements {
            validate_sql(sql)?;
        }
        let results = self
            .client()
            .txn(
                "prune_empty_items",
                statements.map(|sql| (sql, params!(library_id))),
            )
            .await
            .map_err(database_error)?;
        let results = results
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        // The staging INSERT count is the exact number of folders selected;
        // CTE DELETE row counts vary across SQLite wrappers.
        Ok(results[1..=4].iter().map(|rows| *rows as u64).sum())
    }
}

/// The replicated prune of a library's items left without files, bottom-up.
/// Bound `$1` = library id. Rows removed are the counts of statements 1..=4
/// (the folder staging INSERT counts the folders; CTE DELETE counts vary
/// across SQLite wrappers).
const PRUNE_EMPTY_ITEMS_SQL: [&str; 7] = [
    "DELETE FROM scan_reconcile_items WHERE library_id = $1",
    concat!(
        "DELETE FROM items WHERE library_id = $1 AND ",
        crate::store::offload::fileless_prunable_leaf!()
    ),
    "DELETE FROM items WHERE library_id = $1 AND kind = 'season' \
     AND NOT EXISTS (SELECT 1 FROM items child \
                    WHERE child.parent_id = items.id AND child.kind = 'episode')",
    "DELETE FROM items WHERE library_id = $1 AND kind = 'show' \
     AND NOT EXISTS (SELECT 1 FROM items child \
                    WHERE child.parent_id = items.id AND child.kind = 'season')",
    "WITH RECURSIVE descendants(root_id, id, kind) AS ( \
         SELECT root.id, child.id, child.kind FROM items root \
         LEFT JOIN items child ON child.parent_id = root.id \
         WHERE root.library_id = $1 AND root.kind = 'folder' \
         UNION \
         SELECT descendants.root_id, child.id, child.kind \
         FROM descendants JOIN items child ON child.parent_id = descendants.id \
     ) \
     INSERT INTO scan_reconcile_items (library_id, item_id) \
       SELECT $1, items.id FROM items \
       WHERE items.library_id = $1 AND items.kind = 'folder' \
         AND NOT EXISTS (SELECT 1 FROM descendants \
                         WHERE root_id = items.id AND kind != 'folder') \
       ON CONFLICT(library_id, item_id) DO NOTHING",
    "DELETE FROM items WHERE library_id = $1 AND id IN \
        (SELECT item_id FROM scan_reconcile_items WHERE library_id = $1)",
    "DELETE FROM scan_reconcile_items WHERE library_id = $1",
];

const PLAYABLE_KINDS: &str = "'movie','episode','video','audiobook'";

/// The replicated watch-rollup statements, with the plan pins (`NOT INDEXED`
/// seed and leaf join, `INDEXED BY idx_items_parent` recursion, `CROSS JOIN`
/// tree-first order) that `sqlite/watch.rs`'s `watch_rollups_sql` explains:
/// the vendored state machine runs `PRAGMA optimize`, so every voter has
/// `sqlite_stat1`, and with it the unpinned statement skip-scanned every item
/// through `idx_items_library_kind` (K-05: 2.6 → 7.9 ms on the fixture).
/// `watch_rollup_plans_do_not_depend_on_statistics` pins these too.
pub(super) fn watch_rollups_sql() -> String {
    format!(
        "WITH RECURSIVE tree(root, id) AS ( \
             SELECT id, id FROM items NOT INDEXED \
             WHERE id IN (SELECT value FROM json_each($1)) \
             UNION SELECT t.root, i.id FROM items i INDEXED BY idx_items_parent \
             JOIN tree t ON i.parent_id = t.id \
         ) \
         SELECT t.root AS root, COUNT(*) AS leaves, \
                COALESCE(SUM(w.watched), 0) AS watched \
         FROM tree t CROSS JOIN items i NOT INDEXED ON i.id = t.id \
         LEFT JOIN watch_state w ON w.item_id = i.id AND w.user_id = $2 \
         WHERE i.kind IN ({PLAYABLE_KINDS}) GROUP BY t.root"
    )
}

/// [`watch_rollups_sql`] for one container.
pub(super) fn watch_rollup_sql() -> String {
    format!(
        "WITH RECURSIVE tree(id) AS ( \
             SELECT id FROM items NOT INDEXED WHERE id = $1 \
             UNION SELECT i.id FROM items i INDEXED BY idx_items_parent \
             JOIN tree t ON i.parent_id = t.id \
         ) \
         SELECT $1 AS root, COUNT(*) AS leaves, \
                COALESCE(SUM(w.watched), 0) AS watched \
         FROM tree t CROSS JOIN items i NOT INDEXED ON i.id = t.id \
         LEFT JOIN watch_state w ON w.item_id = i.id AND w.user_id = $2 \
         WHERE i.kind IN ({PLAYABLE_KINDS})"
    )
}

/// Both halves of `watch_summary` in one statement; its rollup half is
/// [`watch_rollups_sql`]'s, pins included, and its watch-map half is
/// `read_watch_map`'s id-driven `CROSS JOIN` (one `(user_id, item_id)` key
/// lookup per requested id). Before K-05 pinned it, that half was still the
/// `watch_state`-first join K-05 M4 replaced in `watch_map`: without
/// statistics it walked every watch row the user has through
/// `idx_watch_updated`, so it also changed plan with `sqlite_stat1`.
pub(super) fn watch_summary_sql() -> String {
    format!(
        "WITH RECURSIVE tree(root, id) AS ( \
             SELECT id, id FROM items NOT INDEXED \
             WHERE id IN (SELECT value FROM json_each($1)) \
             UNION SELECT t.root, i.id FROM items i INDEXED BY idx_items_parent \
             JOIN tree t ON i.parent_id = t.id \
         ) \
         SELECT 0 AS part, w.item_id AS item_id, w.position_ms AS position_ms, \
                w.duration_ms AS duration_ms, w.watched AS watched, \
                w.updated_at AS updated_at, NULL AS leaves \
         FROM json_each($2) j \
         CROSS JOIN watch_state w ON w.user_id = $3 AND w.item_id = j.value \
         UNION ALL \
         SELECT 1, t.root, NULL, NULL, COALESCE(SUM(w.watched), 0), NULL, COUNT(*) \
         FROM tree t CROSS JOIN items i NOT INDEXED ON i.id = t.id \
         LEFT JOIN watch_state w ON w.item_id = i.id AND w.user_id = $3 \
         WHERE i.kind IN ({PLAYABLE_KINDS}) GROUP BY t.root"
    )
}

#[async_trait]
impl WatchStore for HiqliteAuthStore {
    async fn watch_state(
        &self,
        user_id: i64,
        item_id: i64,
    ) -> Result<Option<WatchState>, StoreError> {
        Ok(self
            .watch_query::<WatchRow>(
                "watch_state",
                WatchRead::Authority,
                "SELECT position_ms, duration_ms, watched, updated_at \
                 FROM watch_state WHERE user_id = $1 AND item_id = $2",
                params!(user_id, item_id),
            )
            .await?
            .into_iter()
            .next()
            .map(Into::into))
    }

    async fn watch_map(
        &self,
        user_id: i64,
        item_ids: &[i64],
    ) -> Result<Vec<(i64, WatchState)>, StoreError> {
        self.read_watch_map("watch_map", WatchRead::Authority, user_id, item_ids)
            .await
    }

    async fn put_progress_at(
        &self,
        user_id: i64,
        item_id: i64,
        position_ms: i64,
        duration_ms: Option<i64>,
        recorded_at: Option<i64>,
    ) -> Result<WatchState, StoreError> {
        let now = self.now()?;
        let at = recorded_at.unwrap_or(now).clamp(0, now);
        let sql = "WITH input(duration_ms) AS ( \
                       SELECT COALESCE( \
                           (SELECT CASE WHEN i.kind = 'audiobook' \
                                        THEN SUM(f.duration_ms) ELSE MAX(f.duration_ms) END \
                            FROM items i JOIN files f ON f.item_id = i.id \
                            WHERE i.id = $1 AND f.duration_ms > 0 GROUP BY i.kind), \
                           CASE WHEN $2 > 0 THEN $2 END) \
                   ), normalized(position_ms, duration_ms) AS ( \
                       SELECT CASE WHEN duration_ms IS NULL THEN MAX($3, 0) \
                                   ELSE MIN(MAX($3, 0), duration_ms) END, duration_ms \
                       FROM input \
                   ) \
                   INSERT INTO watch_state \
                       (user_id, item_id, position_ms, duration_ms, watched, updated_at, \
                        signal_source) \
                   SELECT $4, $1, position_ms, duration_ms, \
                          CASE WHEN duration_ms IS NOT NULL \
                                    AND (position_ms * 1.0 / duration_ms) >= 0.95 \
                               THEN 1 ELSE 0 END, $5, 'playback' \
                   FROM normalized WHERE true \
                   ON CONFLICT(user_id, item_id) DO UPDATE SET \
                       position_ms = excluded.position_ms, \
                       duration_ms = COALESCE(excluded.duration_ms, watch_state.duration_ms), \
                       watched = watch_state.watched OR excluded.watched, \
                       updated_at = excluded.updated_at, \
                       signal_source = 'playback' \
                   WHERE $6 = 1 OR excluded.updated_at >= watch_state.updated_at \
                   RETURNING position_ms, duration_ms, watched, updated_at";
        validate_sql(sql)?;
        let returned = self
            .watch_write_returning::<WatchRow>(
                "put_progress_at",
                user_id,
                sql,
                params!(
                    item_id,
                    duration_ms,
                    position_ms,
                    user_id,
                    at,
                    recorded_at.is_none()
                ),
            )
            .await?;
        if let Some(row) = returned.into_iter().next() {
            return Ok(row.into());
        }
        self.watch_state(user_id, item_id).await?.ok_or_else(|| {
            StoreError::Database("stale progress replay found no current watch row".to_owned())
        })
    }

    async fn put_progress_if_current(
        &self,
        user_id: i64,
        item_id: i64,
        expected: &WatchState,
        position_ms: i64,
        duration_ms: Option<i64>,
    ) -> Result<Option<WatchState>, StoreError> {
        let sql = "WITH input(duration_ms) AS ( \
                       SELECT COALESCE( \
                           (SELECT CASE WHEN i.kind = 'audiobook' \
                                        THEN SUM(f.duration_ms) ELSE MAX(f.duration_ms) END \
                            FROM items i JOIN files f ON f.item_id = i.id \
                            WHERE i.id = $1 AND f.duration_ms > 0 GROUP BY i.kind), \
                           CASE WHEN $2 > 0 THEN $2 END) \
                   ), normalized(position_ms, duration_ms) AS ( \
                       SELECT CASE WHEN duration_ms IS NULL THEN MAX($3, 0) \
                                   ELSE MIN(MAX($3, 0), duration_ms) END, duration_ms \
                       FROM input \
                   ) \
                   UPDATE watch_state SET \
                       position_ms = (SELECT position_ms FROM normalized), \
                       duration_ms = COALESCE((SELECT duration_ms FROM normalized), duration_ms), \
                       watched = watched OR CASE \
                           WHEN (SELECT duration_ms FROM normalized) IS NOT NULL \
                            AND ((SELECT position_ms FROM normalized) * 1.0 / \
                                 (SELECT duration_ms FROM normalized)) >= 0.95 \
                           THEN 1 ELSE 0 END, \
                       updated_at = $4, \
                       signal_source = 'playback' \
                   WHERE user_id = $5 AND item_id = $1 \
                     AND position_ms = $6 AND duration_ms IS $7 \
                     AND watched = $8 AND updated_at = $9 \
                   RETURNING position_ms, duration_ms, watched, updated_at";
        validate_sql(sql)?;
        let rows = self
            .watch_write_returning::<WatchRow>(
                "put_progress_if_current",
                user_id,
                sql,
                params!(
                    item_id,
                    duration_ms,
                    position_ms,
                    self.now()?,
                    user_id,
                    expected.position_ms,
                    expected.duration_ms,
                    expected.watched,
                    expected.updated_at
                ),
            )
            .await?;
        Ok(rows.into_iter().next().map(Into::into))
    }

    async fn jellyfin_progress_is_current(
        &self,
        write: &super::JellyfinProgressWrite,
    ) -> Result<bool, StoreError> {
        let p = &write.provenance;
        super::jellyfin_play::validate_key(&p.play_id, &p.scope)?;
        let rows = self
            .client()
            // authority: queued compatibility admission observes the exact live play and manual-edit revision.
            .query_consistent_map::<super::jellyfin_watch::CurrentRow, _>(
                "jellyfin_progress_is_current",
                super::jellyfin_watch::CURRENT,
                params!(
                    p.play_id.clone(),
                    p.scope.user_id,
                    p.scope.token_digest.clone(),
                    p.scope.device_digest.clone(),
                    p.scope.client_family.as_str(),
                    p.manual_revision,
                    write.item_id,
                    self.now()?
                ),
            )
            .await?;
        Ok(rows.into_iter().next().is_some_and(|row| row.current))
    }
    async fn put_jellyfin_progress(
        &self,
        write: super::JellyfinProgressWrite,
        expected: Option<&WatchState>,
    ) -> Result<Option<WatchState>, StoreError> {
        let now = self.now()?;
        let (expected, context) = super::jellyfin_watch::progress_context(&write, now, expected)?;
        let p = &write.provenance;
        let rows = self
            .watch_write_returning::<WatchRow>(
                "put_jellyfin_progress",
                p.scope.user_id,
                super::jellyfin_watch::PROGRESS,
                params!(
                    write.item_id,
                    write.duration_ms,
                    write.position_ms,
                    p.scope.user_id,
                    now,
                    p.play_id.clone(),
                    p.scope.token_digest.clone(),
                    p.scope.device_digest.clone(),
                    p.scope.client_family.as_str(),
                    p.manual_revision,
                    expected,
                    context
                ),
            )
            .await?;
        Ok(rows.into_iter().next().map(Into::into))
    }
    async fn set_watched(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
    ) -> Result<(), StoreError> {
        let now = self.now()?;
        let sql = super::jellyfin_watch::manual_sql(false, watched);
        validate_sql(&sql)?;
        self.watch_write_returning::<super::jellyfin_watch::EditRow>(
            "set_watched",
            user_id,
            sql,
            params!(item_id, user_id, now, Option::<String>::None),
        )
        .await?;
        Ok(())
    }
    async fn set_watched_tree(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
    ) -> Result<Vec<i64>, StoreError> {
        self.set_watched_tree_with_origin(user_id, item_id, watched, None)
            .await
    }
    async fn set_watched_tree_with_origin(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
        origin: Option<&super::JellyfinPlayScope>,
    ) -> Result<Vec<i64>, StoreError> {
        let now = self.now()?;
        let origin = super::jellyfin_watch::origin_json(user_id, origin, now)?;
        let sql = super::jellyfin_watch::manual_sql(true, watched);
        validate_sql(&sql)?;
        let mut changed = self
            .watch_write_returning::<super::jellyfin_watch::EditRow>(
                "set_watched_tree_with_origin",
                user_id,
                sql,
                params!(item_id, user_id, now, origin),
            )
            .await?
            .into_iter()
            .filter_map(|row| row.changed.then_some(row.id))
            .collect::<Vec<_>>();
        changed.sort_unstable();
        Ok(changed)
    }

    async fn watch_rollup(&self, user_id: i64, item_id: i64) -> Result<WatchRollup, StoreError> {
        self.read_watch_rollup("watch_rollup", WatchRead::Authority, user_id, item_id)
            .await
    }

    async fn watch_rollups(
        &self,
        user_id: i64,
        ids: &[i64],
    ) -> Result<HashMap<i64, WatchRollup>, StoreError> {
        self.read_watch_rollups("watch_rollups", WatchRead::Authority, user_id, ids)
            .await
    }

    async fn continue_watching(
        &self,
        user_id: i64,
        limit: i64,
    ) -> Result<Vec<InProgressItem>, StoreError> {
        self.read_continue_watching("continue_watching", WatchRead::Authority, user_id, limit)
            .await
    }

    async fn next_up(&self, user_id: i64, limit: i64) -> Result<Vec<RecentItem>, StoreError> {
        self.read_next_up("next_up", WatchRead::Authority, user_id, limit)
            .await
    }

    async fn watch_summary(
        &self,
        user_id: i64,
        item_ids: &[i64],
        container_ids: &[i64],
    ) -> Result<WatchSummary, StoreError> {
        self.read_watch_summary(
            "watch_summary",
            WatchRead::Authority,
            user_id,
            item_ids,
            container_ids,
        )
        .await
    }

    async fn progress_rails(&self, user_id: i64, limit: i64) -> Result<ProgressRails, StoreError> {
        self.read_progress_rails("progress_rails", WatchRead::Authority, user_id, limit)
            .await
    }

    async fn apply_remote_watch(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
        position_ms: i64,
        duration_ms: Option<i64>,
        updated_at: i64,
    ) -> Result<(), StoreError> {
        let at = updated_at.clamp(0, self.now()?);
        self.watch_write(
            "apply_remote_watch",
            user_id,
            "INSERT INTO watch_state \
                 (user_id, item_id, position_ms, duration_ms, watched, updated_at, signal_source) \
             VALUES ($1, $2, $3, $4, $5, $6, 'absorb') \
             ON CONFLICT(user_id, item_id) DO UPDATE SET \
                 position_ms = excluded.position_ms, \
                 duration_ms = COALESCE(excluded.duration_ms, watch_state.duration_ms), \
                 watched = excluded.watched, updated_at = excluded.updated_at, \
                 signal_source = 'absorb'",
            params!(user_id, item_id, position_ms, duration_ms, watched, at),
        )
        .await?;
        Ok(())
    }
}

/// Which read path a watch-state query takes. Authority is the Store
/// contract; `Local` is only ever chosen by `CatalogueReader` behind the
/// bounded permit and the read-your-write fence (K-04 M2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WatchRead {
    Authority,
    Local,
}

impl HiqliteAuthStore {
    async fn watch_query<T>(
        &self,
        method: &'static str,
        read: WatchRead,
        sql: impl Into<std::borrow::Cow<'static, str>>,
        params: hiqlite::Params,
    ) -> Result<Vec<T>, StoreError>
    where
        T: for<'a, 'r> From<&'a mut Row<'r>> + Send + 'static,
    {
        // Every watch-state read on this backend is one statement through
        // here, so this is where a request's watch reads are counted.
        super::record_http_watch_read();
        match read {
            WatchRead::Authority => {
                self.client()
                    .query_consistent_map(method, sql, params)
                    .await
            }
            WatchRead::Local => self.client().query_map(method, sql, params).await,
        }
        .map_err(database_error)
    }

    /// One watch mutation, fenced: its acknowledged log index raises this
    /// user's read-your-write fence. A failed or timed-out write may still
    /// commit, so it marks the user unprovable rather than recording nothing.
    async fn watch_write(
        &self,
        method: &'static str,
        user_id: i64,
        sql: &'static str,
        params: hiqlite::Params,
    ) -> Result<usize, StoreError> {
        match self.client().execute_acked(method, sql, params).await {
            Ok(ack) => {
                self.record_watch_write(user_id, ack.log_index);
                Ok(ack.result)
            }
            Err(error) => {
                self.record_watch_write(user_id, None);
                Err(error)
            }
        }
    }

    /// [`Self::watch_write`] for a statement with a `RETURNING` clause.
    async fn watch_write_returning<T>(
        &self,
        method: &'static str,
        user_id: i64,
        sql: impl Into<std::borrow::Cow<'static, str>>,
        params: hiqlite::Params,
    ) -> Result<Vec<T>, StoreError>
    where
        T: for<'a, 'r> From<&'a mut Row<'r>> + Send + 'static,
    {
        match self
            .client()
            .execute_returning_map_acked::<_, T>(method, sql, params)
            .await
        {
            Ok(ack) => {
                self.record_watch_write(user_id, ack.log_index);
                ack.result
                    .into_iter()
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(database_error)
            }
            Err(error) => {
                self.record_watch_write(user_id, None);
                Err(error)
            }
        }
    }

    pub(super) async fn local_watch_map(
        &self,
        user_id: i64,
        item_ids: &[i64],
    ) -> Result<Vec<(i64, WatchState)>, StoreError> {
        self.read_watch_map("local_watch_map", WatchRead::Local, user_id, item_ids)
            .await
    }

    pub(super) async fn local_watch_rollup(
        &self,
        user_id: i64,
        item_id: i64,
    ) -> Result<WatchRollup, StoreError> {
        self.read_watch_rollup("local_watch_rollup", WatchRead::Local, user_id, item_id)
            .await
    }

    pub(super) async fn local_watch_summary(
        &self,
        user_id: i64,
        item_ids: &[i64],
        container_ids: &[i64],
    ) -> Result<WatchSummary, StoreError> {
        self.read_watch_summary(
            "local_watch_summary",
            WatchRead::Local,
            user_id,
            item_ids,
            container_ids,
        )
        .await
    }

    pub(super) async fn local_progress_rails(
        &self,
        user_id: i64,
        limit: i64,
    ) -> Result<ProgressRails, StoreError> {
        self.read_progress_rails("local_progress_rails", WatchRead::Local, user_id, limit)
            .await
    }

    async fn read_watch_map(
        &self,
        method: &'static str,
        read: WatchRead,
        user_id: i64,
        item_ids: &[i64],
    ) -> Result<Vec<(i64, WatchState)>, StoreError> {
        if item_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids_json = serde_json::to_string(item_ids).map_err(database_error)?;
        // One (user_id, item_id) key lookup per requested id; see the
        // standalone twin for the plan this replaces (K-05 M0).
        const SQL: &str =
            "SELECT w.item_id, w.position_ms, w.duration_ms, w.watched, w.updated_at \
                 FROM json_each($1) j \
                 CROSS JOIN watch_state w ON w.user_id = $2 AND w.item_id = j.value";
        trace_statement("watch_map", SQL);
        Ok(self
            .watch_query::<WatchMapRow>(method, read, SQL, params!(ids_json, user_id))
            .await?
            .into_iter()
            .map(|row| (row.item_id, row.state.into()))
            .collect())
    }

    /// Both halves of `watch_summary` in one statement: `part` 0 rows are
    /// `watch_map`'s, `part` 1 rows are `watch_rollups`' (root in `item_id`,
    /// leaf count in `leaves`, watched leaves in `watched`).
    async fn read_watch_summary(
        &self,
        method: &'static str,
        read: WatchRead,
        user_id: i64,
        item_ids: &[i64],
        container_ids: &[i64],
    ) -> Result<WatchSummary, StoreError> {
        let mut summary = WatchSummary {
            watch: Vec::new(),
            rollups: container_ids
                .iter()
                .copied()
                .map(|id| (id, WatchRollup::default()))
                .collect(),
        };
        if item_ids.is_empty() && container_ids.is_empty() {
            return Ok(summary);
        }
        let rows = self
            .watch_query::<WatchSummaryRow>(
                method,
                read,
                watch_summary_sql(),
                params!(ids_json(container_ids)?, ids_json(item_ids)?, user_id),
            )
            .await?;
        for row in rows {
            match row {
                WatchSummaryRow::Watch(row) => summary.watch.push((row.item_id, row.state.into())),
                WatchSummaryRow::Rollup(row) => {
                    summary.rollups.insert(
                        row.root,
                        WatchRollup {
                            leaves: row.leaves,
                            watched: row.watched,
                        },
                    );
                }
            }
        }
        Ok(summary)
    }

    async fn read_progress_rails(
        &self,
        method: &'static str,
        read: WatchRead,
        user_id: i64,
        limit: i64,
    ) -> Result<ProgressRails, StoreError> {
        let sql = super::sql_source::progress_rails(&item_cols("i"), &item_cols("e")).hiqlite();
        let rows = self
            .watch_query::<ProgressRailRow>(method, read, sql, params!(user_id, limit))
            .await?;
        let mut rails = ProgressRails::default();
        for row in rows {
            match row {
                ProgressRailRow::ContinueWatching(row) => {
                    rails.continue_watching.push(row.try_into()?);
                }
                ProgressRailRow::NextUp(row) => rails.next_up.push(row.try_into()?),
            }
        }
        Ok(rails)
    }

    async fn read_watch_rollup(
        &self,
        method: &'static str,
        read: WatchRead,
        user_id: i64,
        item_id: i64,
    ) -> Result<WatchRollup, StoreError> {
        let rows = self
            .watch_query::<RollupRow>(method, read, watch_rollup_sql(), params!(item_id, user_id))
            .await?;
        let row = rows
            .into_iter()
            .next()
            .ok_or_else(|| StoreError::Database("watch rollup returned no row".to_owned()))?;
        Ok(WatchRollup {
            leaves: row.leaves,
            watched: row.watched,
        })
    }

    async fn read_watch_rollups(
        &self,
        method: &'static str,
        read: WatchRead,
        user_id: i64,
        ids: &[i64],
    ) -> Result<HashMap<i64, WatchRollup>, StoreError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids_json = ids_json(ids)?;
        let sql = watch_rollups_sql();
        trace_statement("watch_rollups", &sql);
        let rows = self
            .watch_query::<RollupRow>(method, read, sql, params!(ids_json, user_id))
            .await?;
        let mut rollups: HashMap<_, _> = ids
            .iter()
            .copied()
            .map(|id| (id, WatchRollup::default()))
            .collect();
        rollups.extend(rows.into_iter().map(|row| {
            (
                row.root,
                WatchRollup {
                    leaves: row.leaves,
                    watched: row.watched,
                },
            )
        }));
        Ok(rollups)
    }

    async fn read_continue_watching(
        &self,
        method: &'static str,
        read: WatchRead,
        user_id: i64,
        limit: i64,
    ) -> Result<Vec<InProgressItem>, StoreError> {
        let sql = format!(
            "SELECT {i}, show.title AS rail_show_title, \
                    season.poster_path AS rail_season_poster, \
                    show.backdrop_path AS rail_show_backdrop, \
                    w.position_ms AS watch_position_ms, \
                    w.duration_ms AS watch_duration_ms, \
                    w.watched AS watch_watched, w.updated_at AS watch_updated_at \
             FROM watch_state w JOIN items i ON i.id = w.item_id \
             LEFT JOIN items season ON season.id = i.parent_id AND i.kind = 'episode' \
             LEFT JOIN items show ON show.id = season.parent_id \
             WHERE w.user_id = $1 AND w.watched = 0 AND w.position_ms > 0 \
               AND i.kind IN ('movie','episode','video','audiobook') \
               AND i.offloaded_at IS NULL \
             ORDER BY w.updated_at DESC LIMIT $2",
            i = item_cols("i")
        );
        trace_statement("continue_watching", &sql);
        self.watch_query::<InProgressRow>(method, read, sql, params!(user_id, limit))
            .await?
            .into_iter()
            .map(TryInto::try_into)
            .collect()
    }

    async fn read_next_up(
        &self,
        method: &'static str,
        read: WatchRead,
        user_id: i64,
        limit: i64,
    ) -> Result<Vec<RecentItem>, StoreError> {
        let sql = super::sql_source::next_up(&item_cols("e")).hiqlite();
        trace_statement("next_up", &sql);
        recent_items(
            self.watch_query::<RecentItemRow>(method, read, sql, params!(user_id, limit))
                .await?,
        )
    }
}

/// One row of `read_watch_summary`'s two-part statement.
enum WatchSummaryRow {
    Watch(WatchMapRow),
    Rollup(RollupRow),
}

impl From<&mut Row<'_>> for WatchSummaryRow {
    fn from(row: &mut Row<'_>) -> Self {
        let part: i64 = row.get("part");
        if part == 0 {
            Self::Watch(WatchMapRow::from(&mut *row))
        } else {
            Self::Rollup(RollupRow {
                root: row.get("item_id"),
                leaves: row.get("leaves"),
                watched: row.get("watched"),
            })
        }
    }
}

/// One row of `sql_source::progress_rails`.
enum ProgressRailRow {
    ContinueWatching(InProgressRow),
    NextUp(RecentItemRow),
}

impl From<&mut Row<'_>> for ProgressRailRow {
    fn from(row: &mut Row<'_>) -> Self {
        let rail: i64 = row.get("rail");
        if rail == 0 {
            Self::ContinueWatching(InProgressRow::from(&mut *row))
        } else {
            Self::NextUp(RecentItemRow::from(&mut *row))
        }
    }
}

#[cfg(test)]
mod tests;
