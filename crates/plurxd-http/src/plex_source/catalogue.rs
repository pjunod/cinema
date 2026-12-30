//! Plex wire items → Shared Libraries catalogue types (plan §6).
//!
//! Pure mapping, no I/O. Identity is Plex's own: library id = section key,
//! item id = `ratingKey`, file id = `Part.id`. Anything that is not a
//! canonical non-negative integer, or not a movie/show/season/episode, is
//! skipped rather than invented. Text is clamped to the catalogue's limits.

use crate::sharing::series_titles::{SeriesTitle, SeriesTitles};
use plurx_core::sharing::SourceId;
use plurx_core::sharing_catalogue::{SourceCatalogueItem, SourceItemKind, MAX_BATCH_ITEMS};
use plurx_core::sharing_catalogue_details::{
    FileRevision, SourceAudioTrack, SourceChapter, SourceDolbyVision, SourceItemDetails,
    SourceItemPresentation, SourcePlayableFile, SourceSkipRegion, SourceSubtitleTrack,
};
use plurx_core::store::sharing_catalogue_source::SourceLibrary;
use plurx_plex::pms::{Metadata, Part, Section, Stream};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

fn clamp(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn id(key: &str) -> Option<SourceId> {
    SourceId::parse(key).ok()
}

/// A movie or show section as a shared library; other section types are not
/// shareable.
pub(crate) fn library(section: &Section) -> Option<SourceLibrary> {
    let kind = match section.kind.as_str() {
        "movie" => "movies",
        "show" => "shows",
        _ => return None,
    };
    Some(SourceLibrary {
        library_id: id(&section.key)?,
        name: clamp(&section.title, 256),
        kind: kind.to_owned(),
        anime: false,
    })
}

fn kind(value: &str) -> Option<SourceItemKind> {
    Some(match value {
        "movie" => SourceItemKind::Movie,
        "show" => SourceItemKind::Show,
        "season" => SourceItemKind::Season,
        "episode" => SourceItemKind::Episode,
        _ => return None,
    })
}

/// The series of each episode in one reply, as Plex names it on the episode.
/// One scope proof covers the reply's items and the shows named with them, so
/// a full reply leaves the shows it has no room for unnamed.
pub(crate) fn series_titles<'a>(
    reply: impl Iterator<Item = (&'a Metadata, &'a SourceId)>,
) -> SeriesTitles {
    let reply = reply.collect::<Vec<_>>();
    let room = MAX_BATCH_ITEMS.saturating_sub(reply.len());
    let mut shows = BTreeSet::new();
    let mut titles = SeriesTitles::new();
    for (m, library) in reply {
        let Some((episode, series)) = series(m, library) else {
            continue;
        };
        if !shows.contains(&series.show_id) {
            if shows.len() == room {
                continue;
            }
            shows.insert(series.show_id.clone());
        }
        titles.insert(episode, series);
    }
    titles
}

fn series(m: &Metadata, library: &SourceId) -> Option<(SourceId, SeriesTitle)> {
    if !matches!(kind(&m.kind)?, SourceItemKind::Episode) {
        return None;
    }
    let title = m.grandparent_title.as_deref().filter(|t| !t.is_empty())?;
    Some((
        id(&m.rating_key)?,
        SeriesTitle {
            library_id: library.clone(),
            show_id: id(m.grandparent_rating_key.as_deref()?)?,
            title: clamp(title, 512),
        },
    ))
}

/// A list or detail entry. `library` is the section the read was for; an
/// item that names a different section is refused.
pub(crate) fn item(m: &Metadata, library: &SourceId) -> Option<SourceCatalogueItem> {
    if m.library_section_id
        .is_some_and(|section| section.to_string() != library.as_str())
    {
        return None;
    }
    let kind = kind(&m.kind)?;
    let parent_id = match kind {
        SourceItemKind::Season | SourceItemKind::Episode => {
            Some(id(m.parent_rating_key.as_deref()?)?)
        }
        SourceItemKind::Movie | SourceItemKind::Show => None,
    };
    let (season_number, episode_number) = match kind {
        SourceItemKind::Season => (m.index, None),
        SourceItemKind::Episode => (m.parent_index, m.index),
        SourceItemKind::Movie | SourceItemKind::Show => (None, None),
    };
    let resolution = match kind {
        SourceItemKind::Movie | SourceItemKind::Episode => m
            .media
            .iter()
            .filter_map(|media| media.height)
            .max()
            .and_then(|h| i32::try_from(h).ok())
            .filter(|h| (1..=65535).contains(h)),
        SourceItemKind::Show | SourceItemKind::Season => None,
    };
    let title = clamp(&m.title, 512);
    Some(SourceCatalogueItem {
        art: Vec::new(),
        poster_revision: None,
        item_id: id(&m.rating_key)?,
        library_id: library.clone(),
        parent_id,
        kind,
        sort_title: clamp(m.title_sort.as_deref().unwrap_or(&title), 512),
        title,
        year: m.year,
        overview: m
            .summary
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| clamp(s, 8192)),
        genres: m
            .genres
            .iter()
            .take(64)
            .map(|g| clamp(&g.tag, 128))
            .collect(),
        season_number,
        episode_number,
        resolution,
    })
}

/// ffprobe's codec names, which the rest of Cinema keys on.
fn codec(plex: &str) -> String {
    match plex {
        "srt" => "subrip",
        "pgs" => "hdmv_pgs_subtitle",
        "vobsub" => "dvd_subtitle",
        "dca" => "dts",
        other => other,
    }
    .to_owned()
}

pub(super) fn dynamic_range(video: Option<&Stream>) -> (Option<String>, Option<String>) {
    let Some(v) = video else {
        return (None, None);
    };
    if v.dovi_present == Some(true) {
        let label = match v.dovi_profile {
            Some(p) => format!("Dolby Vision · Profile {p}"),
            None => "Dolby Vision".to_owned(),
        };
        return (Some("dolby_vision".into()), Some(label));
    }
    match v.color_trc.as_deref() {
        Some("smpte2084") => (Some("hdr10".into()), Some("HDR10".into())),
        Some("arib-std-b67") => (Some("hlg".into()), Some("HLG".into())),
        _ => (None, None),
    }
}

/// Plex's own file identity: changes whenever the server re-reads the file.
pub(crate) fn revision(m: &Metadata, media_id: i64, part: &Part) -> Option<FileRevision> {
    let mut hash = Sha256::new();
    for field in [
        m.rating_key.clone(),
        media_id.to_string(),
        part.id.to_string(),
        part.key.clone(),
        part.size.unwrap_or(-1).to_string(),
        m.updated_at.unwrap_or(-1).to_string(),
    ] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field.as_bytes());
    }
    FileRevision::parse(&hex::encode(hash.finalize())).ok()
}

fn audio(s: &Stream) -> Option<SourceAudioTrack> {
    Some(SourceAudioTrack {
        index: s.index?,
        codec: codec(s.codec.as_deref()?),
        channels: s.channels,
        sample_rate: None,
        language: s.language_code.as_deref().map(|v| clamp(v, 32)),
        title: s.title.as_deref().map(|v| clamp(v, 256)),
        default: s.default.unwrap_or(false),
    })
}

fn subtitle(s: &Stream) -> Option<SourceSubtitleTrack> {
    // A sidecar file has no index in the container; Plex serves it on its
    // own, so it is not a stream of this file.
    if s.key.is_some() {
        return None;
    }
    let title = s.title.as_deref().map(|v| clamp(v, 256));
    let hearing_impaired = title
        .as_deref()
        .is_some_and(|t| t.to_ascii_lowercase().contains("sdh"));
    Some(SourceSubtitleTrack {
        index: s.index?,
        codec: codec(s.codec.as_deref()?),
        language: s.language_code.as_deref().map(|v| clamp(v, 32)),
        title,
        default: s.default.unwrap_or(false),
        forced: s.forced.unwrap_or(false),
        hearing_impaired,
    })
}

fn chapters(m: &Metadata) -> Vec<SourceChapter> {
    m.chapters
        .iter()
        .take(1024)
        .enumerate()
        .filter_map(|(n, c)| {
            let (start, end) = (c.start_time_offset?, c.end_time_offset?);
            (0 <= start && start <= end).then(|| SourceChapter {
                index: c.index.unwrap_or(n as i64 + 1),
                title: clamp(c.tag.as_deref().unwrap_or(""), 256),
                start_ms: start,
                end_ms: end,
            })
        })
        .collect()
}

fn skips(m: &Metadata) -> Vec<SourceSkipRegion> {
    use plurx_core::segplan::AnnotationKind;
    m.markers
        .iter()
        .filter_map(|marker| {
            let kind = match marker.kind.as_deref()? {
                "intro" => AnnotationKind::Intro,
                "credits" => AnnotationKind::Credits,
                _ => return None,
            };
            let (start, end) = (marker.start_time_offset?, marker.end_time_offset?);
            (0 <= start && start < end).then_some(SourceSkipRegion {
                kind,
                start_ms: start,
                end_ms: end,
            })
        })
        .take(32)
        .collect()
}

fn files(m: &Metadata) -> Vec<SourcePlayableFile> {
    let mut out = Vec::new();
    for media in &m.media {
        for part in &media.parts {
            let Some(file_id) = id(&part.id.to_string()) else {
                continue;
            };
            let Some(revision) = revision(m, media.id, part) else {
                continue;
            };
            let video = part.streams.iter().find(|s| s.stream_type == 1);
            let (hdr, hdr_format) = dynamic_range(video);
            let mut audio_streams: Vec<_> = part
                .streams
                .iter()
                .filter(|s| s.stream_type == 2)
                .filter_map(audio)
                .take(64)
                .collect();
            audio_streams.dedup_by_key(|t| t.index);
            let mut subtitle_streams: Vec<_> = part
                .streams
                .iter()
                .filter(|s| s.stream_type == 3)
                .filter_map(subtitle)
                .take(128)
                .collect();
            subtitle_streams.dedup_by_key(|t| t.index);
            let file = SourcePlayableFile {
                file_id,
                revision,
                size: part.size.filter(|n| *n >= 0).unwrap_or(0).to_string(),
                duration_ms: part.duration.or(media.duration).filter(|d| *d >= 0),
                container: part
                    .container
                    .as_deref()
                    .or(media.container.as_deref())
                    .map(|v| clamp(v, 128)),
                video_codec: video
                    .and_then(|v| v.codec.as_deref())
                    .or(media.video_codec.as_deref())
                    .map(|v| clamp(&codec(v), 128)),
                video_codec_tag: None,
                video_profile: video
                    .and_then(|v| v.profile.as_deref())
                    .or(media.video_profile.as_deref())
                    .map(|v| clamp(v, 128)),
                field_order: video
                    .and_then(|v| v.scan_type.as_deref())
                    .map(|v| clamp(v, 128)),
                width: video
                    .and_then(|v| v.width)
                    .or(media.width)
                    .filter(|v| (0..=65535).contains(v)),
                height: video
                    .and_then(|v| v.height)
                    .or(media.height)
                    .filter(|v| (0..=65535).contains(v)),
                bit_depth: video
                    .and_then(|v| v.bit_depth)
                    .filter(|v| (0..=64).contains(v)),
                hdr,
                hdr_format,
                // Plex reports kbit/s; Cinema carries bit/s.
                bitrate: media
                    .bitrate
                    .filter(|b| *b >= 0)
                    .map(|b| b.saturating_mul(1000)),
                max_cll: None,
                max_fall: None,
                mastering_max_luminance: None,
                luminance_source: None,
                dolby_vision: SourceDolbyVision {
                    profile: video
                        .and_then(|v| v.dovi_profile)
                        .filter(|v| (0..=255).contains(v)),
                    level: video
                        .and_then(|v| v.dovi_level)
                        .filter(|v| (0..=255).contains(v)),
                    bl_compat_id: video
                        .and_then(|v| v.dovi_bl_compat_id)
                        .filter(|v| (0..=255).contains(v)),
                    el_present: video.and_then(|v| v.dovi_el_present),
                    rpu_present: video.and_then(|v| v.dovi_rpu_present),
                },
                audio_offset_ms: 0,
                probed: !part.streams.is_empty(),
                audio_streams,
                subtitle_streams,
                chapters: chapters(m),
                skip_regions: skips(m),
            };
            if file.validate().is_ok() {
                out.push(file);
            }
        }
    }
    out
}

fn presentation(m: &Metadata) -> SourceItemPresentation {
    let guid = |scheme: &str| {
        m.guids
            .iter()
            .find_map(|g| g.id.strip_prefix(scheme).map(str::to_owned))
    };
    SourceItemPresentation {
        runtime_ms: m.duration.filter(|d| *d >= 0),
        air_date: m
            .originally_available_at
            .as_deref()
            .filter(|d| d.len() <= 32)
            .map(str::to_owned),
        tmdb_id: guid("tmdb://").and_then(|v| id(&v)),
        imdb_id: guid("imdb://").filter(|v| v.len() <= 128),
        ratings: Vec::new(),
    }
}

/// A detail read: the item, its playable parts, and presentation.
pub(crate) fn details(m: &Metadata, library: &SourceId) -> Option<SourceItemDetails> {
    let item = item(m, library)?;
    let files = match item.kind {
        SourceItemKind::Movie | SourceItemKind::Episode => files(m),
        SourceItemKind::Show | SourceItemKind::Season => Vec::new(),
    };
    let presentation = presentation(m);
    Some(SourceItemDetails {
        item,
        files,
        presentation: presentation
            .validate()
            .is_ok()
            .then(|| Box::new(presentation)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> serde_json::Value {
        let path = format!(
            "{}/../plurx-plex/tests/fixtures/pms/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(&path).expect("fixture")).expect("json")
    }

    fn metadata(name: &str) -> Vec<Metadata> {
        serde_json::from_value(fixture(name)["MediaContainer"]["Metadata"].clone())
            .expect("metadata")
    }

    fn library_id(key: &str) -> SourceId {
        SourceId::parse(key).expect("id")
    }

    #[test]
    fn movie_and_show_sections_become_libraries() {
        let sections: Vec<Section> =
            serde_json::from_value(fixture("sections-A")["MediaContainer"]["Directory"].clone())
                .expect("sections");
        let libraries: Vec<_> = sections.iter().filter_map(library).collect();
        assert_eq!(
            libraries
                .iter()
                .map(|l| (l.library_id.as_str(), l.kind.as_str()))
                .collect::<Vec<_>>(),
            [("1", "movies"), ("2", "shows")]
        );
        let mut music = sections[0].clone();
        music.kind = "artist".into();
        assert!(library(&music).is_none());
        music.kind = "movie".into();
        music.key = "abc".into();
        assert!(library(&music).is_none(), "non-integer keys are skipped");
    }

    #[test]
    fn list_items_keep_plex_identity_and_hierarchy() {
        let movies = metadata("section-movie-all");
        let m = item(&movies[0], &library_id("1")).expect("movie");
        assert_eq!(m.item_id.as_str(), movies[0].rating_key);
        assert!(matches!(m.kind, SourceItemKind::Movie));
        assert_eq!(m.resolution, Some(2160));
        assert!(m.validate().is_ok());

        let seasons = metadata("children-show");
        let season = item(&seasons[0], &library_id("2")).expect("season");
        assert_eq!(season.parent_id.as_ref().map(SourceId::as_str), Some("3"));
        assert_eq!(season.season_number, Some(1));

        let episodes = metadata("children-season");
        let episode = item(&episodes[0], &library_id("2")).expect("episode");
        assert_eq!(episode.parent_id.as_ref().map(SourceId::as_str), Some("4"));
        assert_eq!(
            (episode.season_number, episode.episode_number),
            (Some(1), Some(1))
        );
    }

    #[test]
    fn an_episode_names_its_series_and_a_full_reply_names_none() {
        let shows = library_id("2");
        let mut episode = metadata("children-season")[0].clone();
        let of = |items: &[Metadata]| series_titles(items.iter().map(|m| (m, &shows)));
        let named = of(std::slice::from_ref(&episode));
        assert_eq!(
            named.get(&library_id(&episode.rating_key)),
            Some(&SeriesTitle {
                library_id: shows.clone(),
                show_id: library_id("3"),
                title: "Spike".into(),
            })
        );
        assert!(of(&metadata("children-show")).is_empty(), "a season");

        // The scope proof holds a batch: the reply's items, then their shows.
        let full = vec![episode.clone(); MAX_BATCH_ITEMS];
        assert!(of(&full).is_empty());
        assert_eq!(of(&full[1..]).len(), 1);

        episode.grandparent_title = None;
        assert!(of(&[episode]).is_empty(), "an episode without a series");
    }

    #[test]
    fn an_item_of_another_section_is_refused() {
        let batch = metadata("metadata-batch");
        assert!(item(&batch[0], &library_id("1")).is_some());
        assert!(item(&batch[0], &library_id("2")).is_none());
    }

    #[test]
    fn details_carry_streams_chapters_and_dynamic_range() {
        let hdr = &metadata("metadata-movie-1")[0];
        let d = details(hdr, &library_id("1")).expect("details");
        let f = &d.files[0];
        assert_eq!(f.hdr.as_deref(), Some("hdr10"));
        assert_eq!(f.bit_depth, Some(10));
        assert_eq!(f.video_codec.as_deref(), Some("hevc"));
        assert_eq!(f.audio_streams[0].codec, "eac3");
        assert_eq!(f.bitrate, Some(12_528_000));
        assert!(f.validate().is_ok());

        let sdr = &metadata("metadata-movie-2")[0];
        let d = details(sdr, &library_id("1")).expect("details");
        let f = &d.files[0];
        assert_eq!(f.hdr, None);
        assert_eq!(f.subtitle_streams[0].codec, "subrip");
        assert_eq!(f.subtitle_streams[0].index, 2);
        assert_eq!(f.chapters.len(), 2);
        assert_eq!(f.chapters[1].start_ms, 180_000);
        assert_eq!(f.file_id.as_str(), sdr.media[0].parts[0].id.to_string());

        // The revision moves when Plex re-reads the file.
        let mut changed = sdr.clone();
        changed.updated_at = changed.updated_at.map(|t| t + 1);
        let again = details(&changed, &library_id("1")).expect("details");
        assert_ne!(again.files[0].revision.as_str(), f.revision.as_str());
    }

    #[test]
    fn long_text_is_clamped_on_a_character_boundary() {
        let mut m = metadata("metadata-movie-2")[0].clone();
        m.title = "é".repeat(400);
        let i = item(&m, &library_id("1")).expect("item");
        assert!(i.title.len() <= 512 && i.title.chars().all(|c| c == 'é'));
        assert!(i.validate().is_ok());
    }
}
