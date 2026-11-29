use super::*;

/// Candidate master-playlist changes from the §5.4 ladder, each off by
/// default and enabled one at a time for one deploy.
///
/// Every master regression in this arc passed unit tests and failed on the
/// physical device, so the device is the only oracle and the ladder exists to
/// keep exactly one variable moving per deploy. These are compiled in but
/// inert until an operator sets the variable, which is what lets a rung be
/// tried, observed on Bedroom, and either kept or dropped without another
/// build. Once a rung is accepted, delete the flag and make it unconditional.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct MasterRungs {
    /// `AUTOSELECT=YES` on forced renditions, which Apple's authoring rules
    /// require and this master currently withholds when two forced tracks
    /// share a language.
    pub(super) forced_autoselect: bool,
}

impl MasterRungs {
    fn enabled(name: &str) -> bool {
        std::env::var(name).is_ok_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
    }

    /// Read once: an operator sets these before plurxd starts, and a master
    /// that could change shape between two fetches of the same session is a
    /// worse problem than any rung solves.
    fn active() -> Self {
        static ACTIVE: std::sync::OnceLock<MasterRungs> = std::sync::OnceLock::new();
        *ACTIVE.get_or_init(|| MasterRungs {
            forced_autoselect: Self::enabled("PLURX_HLS_FORCED_AUTOSELECT"),
        })
    }
}

pub(super) fn master_playlist(
    file: &MediaFile,
    selected: Option<i64>,
    context: &crate::transcode::HlsContext,
) -> String {
    master_playlist_with_shape(
        file,
        selected,
        context,
        MasterRungs::active(),
        MasterShape::default(),
        None,
    )
}

/// The prepared attachment supplies the frame rate bound and the child
/// keeps the scalar media playlist's absolute VOD timeline.
pub(super) fn prepared_single_variant_master(
    file: &MediaFile,
    context: &crate::transcode::HlsContext,
    prepared_frame_rate: Option<f64>,
) -> String {
    let peak = context
        .bandwidth
        .map(|budget| budget.peak_bps)
        .unwrap_or_else(|| file.bitrate.unwrap_or(25_000_000).max(128_000) as u64);
    let mut playlist = format!("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-STREAM-INF:BANDWIDTH={peak}");
    if let Some(rate) = prepared_frame_rate.filter(|rate| rate.is_finite() && *rate > 0.0) {
        playlist.push_str(&format!(",FRAME-RATE={rate:.3}"));
    }
    playlist.push_str("\nindex.m3u8\n");
    playlist
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MasterShape {
    subtitles: bool,
    codecs: bool,
    video_range: bool,
}

impl Default for MasterShape {
    fn default() -> Self {
        Self {
            subtitles: true,
            codecs: true,
            video_range: true,
        }
    }
}

pub(super) fn master_playlist_diagnostic(
    file: &MediaFile,
    selected: Option<i64>,
    context: &crate::transcode::HlsContext,
    diagnostic: Option<&str>,
) -> String {
    let shape = match diagnostic {
        Some("video-only") => MasterShape {
            subtitles: false,
            codecs: false,
            video_range: false,
        },
        Some("video-only-codecs") => MasterShape {
            subtitles: false,
            codecs: true,
            video_range: false,
        },
        Some("video-only-range") => MasterShape {
            subtitles: false,
            codecs: false,
            video_range: true,
        },
        Some("video-only-hdr") => MasterShape {
            subtitles: false,
            codecs: true,
            video_range: true,
        },
        _ => MasterShape::default(),
    };
    master_playlist_with_shape(file, selected, context, MasterRungs::active(), shape, None)
}

#[cfg(test)]
pub(super) fn master_playlist_with(
    file: &MediaFile,
    selected: Option<i64>,
    context: &crate::transcode::HlsContext,
    rungs: MasterRungs,
) -> String {
    master_playlist_with_shape(file, selected, context, rungs, MasterShape::default(), None)
}

fn native_subtitle_media(
    file: &MediaFile,
    selected: Option<i64>,
    rungs: MasterRungs,
    admitted: Option<&std::collections::BTreeSet<u16>>,
) -> String {
    let native = native_subtitle_tracks(file);
    let names = unique_subtitle_names(file, &native);
    let admitted_tracks: Vec<_> = native
        .into_iter()
        .zip(names)
        .filter(|((index, _), _)| {
            admitted.is_none_or(|set| u16::try_from(*index).is_ok_and(|index| set.contains(&index)))
        })
        .map(|((slot, track), name)| SubtitleRendition {
            slot,
            track,
            name,
            // Sharing masters use their own allowlisted URI format.
            stored_id: if admitted.is_none() {
                file.downloaded_subtitle(slot as i64)
                    .map(|saved| saved.stable_id())
            } else {
                None
            },
        })
        .collect();
    subtitle_media_lines(&admitted_tracks, selected, rungs, "index.m3u8")
}

fn native_subtitle_tracks(file: &MediaFile) -> Vec<(usize, &SubtitleStream)> {
    file.subtitle_streams
        .iter()
        .enumerate()
        .filter(|(_, track)| is_native_text_subtitle(&track.codec))
        .collect()
}

/// AVFoundation keeps the predecessor's selected rendition by name. Preserve its
/// authored names and order across a prepare while binding each URI to the
/// exact successor attachment's stored track (whose file ordinal may move).
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct PreparedSubtitleCatalog {
    file_id: i64,
    size: i64,
    mtime: i64,
    tracks: Vec<(PreparedSubtitleTrack, String)>,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum PreparedSubtitleTrack {
    Embedded(usize),
    Stored(String),
}

impl PreparedSubtitleCatalog {
    pub(super) fn capture(file: &MediaFile) -> Option<Self> {
        let tracks = native_subtitle_tracks(file);
        if tracks.is_empty() {
            return None;
        }
        let names = unique_subtitle_names(file, &tracks);
        let tracks = tracks
            .into_iter()
            .zip(names)
            .map(|((index, _), name)| {
                let identity = file
                    .downloaded_subtitle(index as i64)
                    .map_or(PreparedSubtitleTrack::Embedded(index), |track| {
                        PreparedSubtitleTrack::Stored(track.stable_id())
                    });
                (identity, name)
            })
            .collect();
        Some(Self {
            file_id: file.id,
            size: file.size,
            mtime: file.mtime,
            tracks,
        })
    }

    pub(super) fn matches_file(&self, file: &MediaFile) -> bool {
        (self.file_id, self.size, self.mtime) == (file.id, file.size, file.mtime)
    }

    fn file_indexes(
        &self,
        file: &MediaFile,
        tracks: &[(PreparedSubtitleTrack, String)],
    ) -> Option<Vec<usize>> {
        if !self.matches_file(file) {
            return None;
        }
        let embedded = file
            .subtitle_streams
            .len()
            .checked_sub(file.downloaded_subtitles.len())?;
        let stored: std::collections::HashMap<_, _> = file
            .downloaded_subtitles
            .iter()
            .enumerate()
            .map(|(offset, track)| (track.stable_id(), embedded + offset))
            .collect();
        if stored.len() != file.downloaded_subtitles.len() {
            return None;
        }
        let mut resolved = Vec::with_capacity(tracks.len());
        for (identity, _) in tracks {
            let index = match identity {
                PreparedSubtitleTrack::Embedded(index) if *index < embedded => *index,
                PreparedSubtitleTrack::Embedded(_) => return None,
                PreparedSubtitleTrack::Stored(id) => *stored.get(id)?,
            };
            let track = file.subtitle_streams.get(index)?;
            if !is_native_text_subtitle(&track.codec) {
                return None;
            }
            resolved.push(index);
        }
        Some(resolved)
    }

    pub(super) fn file_index(&self, file: &MediaFile, slot: i64) -> Option<i64> {
        let track = self.tracks.get(usize::try_from(slot).ok()?)?;
        let index = self
            .file_indexes(file, std::slice::from_ref(track))?
            .pop()?;
        i64::try_from(index).ok()
    }

    pub(super) fn stored_slot_for_source(&self, file: &MediaFile, slot: i64) -> bool {
        self.matches_file(file)
            && usize::try_from(slot).ok().is_some_and(|index| {
                matches!(
                    self.tracks.get(index),
                    Some((PreparedSubtitleTrack::Stored(_), _))
                )
            })
    }

    pub(super) fn media(&self, file: &MediaFile) -> Option<String> {
        // The public URI carries the immutable catalog slot. Only the exact
        // attachment reading the playlist or segment may resolve its file index.
        let resolved = self
            .file_indexes(file, &self.tracks)?
            .into_iter()
            .zip(&self.tracks)
            .enumerate()
            .map(|(slot, (index, (identity, name)))| SubtitleRendition {
                slot,
                track: &file.subtitle_streams[index],
                name: name.clone(),
                stored_id: match identity {
                    PreparedSubtitleTrack::Stored(id) => Some(id.clone()),
                    PreparedSubtitleTrack::Embedded(_) => None,
                },
            })
            .collect::<Vec<_>>();
        Some(subtitle_media_lines(
            &resolved,
            None,
            MasterRungs::active(),
            "prepared.m3u8",
        ))
    }
}

struct SubtitleRendition<'a> {
    slot: usize,
    track: &'a SubtitleStream,
    name: String,
    stored_id: Option<String>,
}

fn subtitle_media_lines(
    admitted_tracks: &[SubtitleRendition<'_>],
    selected: Option<i64>,
    rungs: MasterRungs,
    playlist_name: &str,
) -> String {
    let mut out = String::new();
    for rendition in admitted_tracks {
        let SubtitleRendition {
            slot,
            track,
            name,
            stored_id,
        } = rendition;
        // The query describes this player's selection. No selected index is
        // an explicit Off, not permission to resurrect a foreign-language
        // container default behind the client's back.
        let forced = track_is_forced(track);
        // A forced rendition is a narrow set of cues the player may use when
        // its language matches the presentation. Apple's authoring examples
        // deliberately keep those renditions DEFAULT=NO: DEFAULT=YES means
        // "play this whole selection absent any user choice", which is not
        // the same thing as FORCED=YES and makes AVPlayer reject or repeatedly
        // reload some subtitle groups. The Apple client explicitly selects
        // its preferred media option once the item exposes the legible group.
        let default = !forced && selected.is_some_and(|pick| pick == *slot as i64);
        let characteristics = subtitle_characteristics(track);
        // RFC 8216 requires every AUTOSELECT=YES member of a rendition group
        // to have a unique LANGUAGE/ASSOC-LANGUAGE/FORCED/CHARACTERISTICS
        // combination. AVPlayer rejects the entire master when two ordinary
        // tracks share that tuple, so exact duplicates stay manually
        // selectable. DEFAULT=YES itself requires AUTOSELECT=YES.
        let tuple_copies = admitted_tracks
            .iter()
            .filter(|other| {
                let other = other.track;
                language_tag(other.language.as_deref()) == language_tag(track.language.as_deref())
                    && track_is_forced(other) == forced
                    && subtitle_characteristics(other) == characteristics
            })
            .count();
        // Ladder rung (P2-11): Apple's authoring rules say a forced rendition
        // is AUTOSELECT=YES — the player is meant to reach it on its own when
        // the presentation language matches. Today two forced tracks sharing
        // a language both come out AUTOSELECT=NO, because RFC 8216's
        // uniqueness rule is written in terms of AUTOSELECT=YES members and
        // AVPlayer has been observed rejecting a whole master over it. The
        // two rules genuinely conflict; only the device settles which one it
        // enforces, so this is a rung and not a fix.
        let autoselect = default || tuple_copies == 1 || (rungs.forced_autoselect && forced);
        let characteristics = characteristics
            .map(|value| format!(",CHARACTERISTICS=\"{value}\""))
            .unwrap_or_default();
        let mut uri = format!("subs/{slot}/{playlist_name}");
        if let Some(stored_id) = stored_id {
            let query = serde_urlencoded::to_string([("track_id", stored_id.as_str())])
                .expect("a stored subtitle ID is a string");
            uri.push('?');
            uri.push_str(&query);
        }
        out.push_str(&format!(
            "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"{}\",LANGUAGE=\"{}\",DEFAULT={},AUTOSELECT={},FORCED={}{},URI=\"{uri}\"\n",
            quoted(name),
            quoted(language_tag(track.language.as_deref())),
            if default { "YES" } else { "NO" },
            if autoselect { "YES" } else { "NO" },
            if forced { "YES" } else { "NO" },
            characteristics,
        ));
    }
    out
}

/// Build the rolling master from the codec, color and raster of the
/// committed projected inits. Both roles share one producer budget.
pub(super) fn native_split_presentation(
    file: &MediaFile,
    context: &crate::transcode::HlsContext,
    ids: &crate::copyseg::NativeSplitInitIds,
    audio_index: Option<i64>,
) -> plurx_core::transcode::split_master::SplitPresentation {
    use plurx_core::transcode::split_master::{
        SplitAudio, SplitBandwidth, SplitBudget, SplitPresentation, SplitVideo, VideoRange,
    };
    // Safari plays the copied HEVC only under its in-band parameter-set
    // sample entries, so the master names those.
    let codec = context
        .codecs
        .split(',')
        .next()
        .unwrap_or_default()
        .replacen("hvc1.", "hev1.", 1);
    let fallback = file.bitrate.unwrap_or(25_000_000).max(128_000) as u64;
    let (peak_bps, average_bps) = context.bandwidth.map_or((fallback, fallback), |budget| {
        (budget.peak_bps, budget.average_bps)
    });
    let stream = audio_index
        .and_then(|index| {
            file.audio_streams
                .iter()
                .find(|stream| stream.index == index)
        })
        .or_else(|| file.audio_streams.first());
    // RESOLUTION is written only as a proved pair.
    let raster = file
        .width
        .zip(file.height)
        .and_then(|(width, height)| Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?)))
        .filter(|(width, height)| *width > 0 && *height > 0);
    let (codec, supplemental_codecs, raster, video_range) = match &ids.video_facts {
        Some(facts) => (
            facts.codec.clone(),
            facts.supplemental_codecs.clone(),
            Some((u32::from(facts.width), u32::from(facts.height))),
            facts.range,
        ),
        None => (
            codec,
            context
                .supplemental_codecs
                .as_ref()
                .map(|codecs| codecs.replacen("dvh1.", "dvhe.", 1)),
            raster,
            VideoRange::Pq,
        ),
    };
    SplitPresentation {
        variants: vec![SplitVideo {
            rendition_id: ids.video.clone(),
            codec,
            supplemental_codecs,
            width: raster.map(|(width, _)| width),
            height: raster.map(|(_, height)| height),
            frame_rate: context
                .frame_rate
                .filter(|rate| rate.is_finite() && *rate > 0.0),
            video_range,
            budget: None,
        }],
        audio: vec![SplitAudio {
            rendition_id: ids.audio.clone(),
            source_index: stream.map_or(audio_index.unwrap_or(0), |stream| stream.index),
            title: stream.and_then(|stream| stream.title.clone()),
            language: stream.and_then(|stream| stream.language.clone()),
            default: true,
            channels: Some(ids.audio_channels),
            codec: ids.audio_codec.to_owned(),
            budget: None,
        }],
        bandwidth: SplitBandwidth::Combined(SplitBudget {
            peak_bps,
            average_bps: Some(average_bps),
        }),
        subtitles: String::new(),
        independent_segments: false,
    }
}

/// Render a split presentation with the native text group from the one
/// subtitle writer. Source bitrate/raster never replace family media facts.
pub(super) fn split_master_with_subtitles(
    presentation: plurx_core::transcode::split_master::SplitPresentation,
    file: &MediaFile,
    selected: Option<i64>,
    admitted: Option<&std::collections::BTreeSet<u16>>,
) -> Result<Vec<u8>, String> {
    render_split_master(
        presentation,
        native_subtitle_media(file, selected, MasterRungs::active(), admitted),
    )
}

pub(super) fn render_split_master(
    mut presentation: plurx_core::transcode::split_master::SplitPresentation,
    subtitles: String,
) -> Result<Vec<u8>, String> {
    presentation.subtitles = subtitles;
    presentation
        .master_text()
        .map(String::into_bytes)
        .map_err(|error| error.to_string())
}

fn master_playlist_with_shape(
    file: &MediaFile,
    selected: Option<i64>,
    context: &crate::transcode::HlsContext,
    rungs: MasterRungs,
    shape: MasterShape,
    admitted: Option<&std::collections::BTreeSet<u16>>,
) -> String {
    let subtitles = native_subtitle_media(file, selected, rungs, admitted);
    render_master(file, context, shape, &subtitles, "index.m3u8", None)
}

pub(super) fn prepared_subtitle_master(
    file: &MediaFile,
    context: &crate::transcode::HlsContext,
    subtitles: &str,
    acquisition_start_ms: Option<i64>,
) -> String {
    render_master(
        file,
        context,
        MasterShape::default(),
        subtitles,
        if acquisition_start_ms.is_some_and(|ms| ms >= 0) {
            "prepared-video.m3u8"
        } else {
            "video.m3u8"
        },
        acquisition_start_ms,
    )
}

fn render_master(
    file: &MediaFile,
    context: &crate::transcode::HlsContext,
    shape: MasterShape,
    subtitles: &str,
    child: &str,
    acquisition_start_ms: Option<i64>,
) -> String {
    // Copy/remux sessions can contain open GOPs, so the video rendition does
    // not promise independently decodable segments. The master must not make
    // that stronger claim on its behalf: AVPlayer acts on it at a resume
    // boundary and can reject an otherwise playable copied HEVC/DV stream.
    // SUPPLEMENTAL-CODECS was introduced at HLS compatibility version 10.
    // Advertising it from a version-7 master makes AVPlayer reject the
    // otherwise valid Profile 8.1/8.4 rendition during item preparation, and
    // the Apple client then takes its final H.264/SDR compatibility fallback.
    // Keep ordinary masters at version 7; only the enhanced-codec declaration
    // needs the newer contract.
    let compatibility_version = if shape.codecs && context.supplemental_codecs.is_some() {
        10
    } else {
        7
    };
    let mut out = format!("#EXTM3U\n#EXT-X-VERSION:{compatibility_version}\n");
    if shape.subtitles {
        out.push_str(subtitles);
    }
    let bandwidth = file.bitrate.unwrap_or(25_000_000).max(128_000);
    let (peak, average) = context
        .bandwidth
        .map_or((bandwidth as u64, bandwidth as u64), |budget| {
            (budget.peak_bps, budget.average_bps)
        });
    out.push_str(&format!(
        "#EXT-X-STREAM-INF:BANDWIDTH={peak},AVERAGE-BANDWIDTH={average}"
    ));
    if let (Some(width), Some(height)) = (file.width, file.height) {
        if width > 0 && height > 0 {
            out.push_str(&format!(",RESOLUTION={width}x{height}"));
        }
    }
    if let Some(frame_rate) = context
        .frame_rate
        .filter(|rate| rate.is_finite() && *rate > 0.0)
    {
        out.push_str(&format!(",FRAME-RATE={frame_rate:.3}"));
    }
    // HDR is not self-describing at HLS's variant-selection layer. Apple
    // requires VIDEO-RANGE before it opens the HEVC init segment, and CODECS
    // must name the exact Main10 profile/level carried by this session. The
    // source flag alone is not sufficient: an H.264 session from the same HDR
    // source has already been tone-mapped, so its master must remain SDR.
    let video_codec = context.codecs.split(',').next().unwrap_or_default();
    let hevc = ["hvc1", "hev1", "dvh1", "dvhe"]
        .iter()
        .any(|prefix| video_codec.starts_with(prefix));
    let video_range = if hevc {
        match file.hdr.as_deref() {
            Some("dolby_vision" | "hdr10" | "hdr10_plus") => Some("PQ"),
            Some("hlg") => Some("HLG"),
            _ => None,
        }
    } else {
        None
    };
    if let Some(video_range) = video_range {
        if shape.video_range {
            out.push_str(&format!(",VIDEO-RANGE={video_range}"));
        }
        if shape.codecs {
            out.push_str(&format!(",CODECS=\"{}\"", quoted(&context.codecs)));
        }
        if shape.codecs {
            if let Some(supplemental) = context.supplemental_codecs.as_deref() {
                out.push_str(&format!(
                    ",SUPPLEMENTAL-CODECS=\"{}\"",
                    quoted(supplemental)
                ));
            }
        }
    }
    // Unconditional. None of these variants carries a caption track, and
    // Apple's authoring rules say a variant with no captions must say so.
    // Absent the attribute both AVFoundation and ExoPlayer are entitled to
    // synthesise a phantom CEA-608 option into the text group — which shifts
    // every option ordinal underneath it, so a client selecting "the first
    // subtitle rendition" by position gets whatever is now second. That is a
    // candidate cause of subtitles silently not enabling on both platforms,
    // and it is correct authoring either way, so it stops being a rung: an
    // experiment nobody can turn on is not evidence, and this one spent
    // weeks off.
    out.push_str(",CLOSED-CAPTIONS=NONE");
    if shape.subtitles && !subtitles.is_empty() {
        out.push_str(",SUBTITLES=\"subs\"");
    }
    out.push('\n');
    // Resolve to the historical media-playlist URL. The master itself lives
    // at `master.m3u8`, so this child path is unambiguous without relying on
    // query-string distinctions in AVPlayer's HLS resource cache.
    out.push_str(child);
    if let Some(ms) = acquisition_start_ms.filter(|ms| *ms >= 0) {
        out.push_str(&format!("?acquisition_start_ms={ms}"));
    }
    out.push('\n');
    out
}

#[derive(Debug, Clone, PartialEq)]
struct SubtitleWindow {
    sequence: u64,
    discontinuities: u64,
    start_seconds: f64,
    end_seconds: f64,
    duration: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct SubtitleTimeline {
    target_duration: u64,
    media_sequence: u64,
    discontinuity_sequence: Option<u64>,
    playlist_type: Option<String>,
    endlist: bool,
    segments: Vec<SubtitleWindow>,
}

fn subtitle_timeline(video_playlist: &[u8]) -> SubtitleTimeline {
    let text = String::from_utf8_lossy(video_playlist);
    let mut target_duration = 1;
    let mut media_sequence = 0;
    let mut discontinuity_sequence = None;
    let mut discontinuities = 0;
    let mut playlist_type = None;
    let mut pending_duration = None;
    let mut durations = Vec::new();
    let mut endlist = false;
    for line in text.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            target_duration = value.parse().unwrap_or(1).max(1);
        } else if let Some(value) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            media_sequence = value.parse().unwrap_or(0);
        } else if let Some(value) = line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
            discontinuity_sequence = value.parse().ok();
        } else if line == "#EXT-X-DISCONTINUITY" {
            discontinuities += 1;
        } else if let Some(value) = line.strip_prefix("#EXT-X-PLAYLIST-TYPE:") {
            playlist_type = Some(value.to_owned());
        } else if let Some(value) = line.strip_prefix("#EXTINF:") {
            pending_duration = value
                .split_once(',')
                .map_or(value, |(duration, _)| duration)
                .parse::<f64>()
                .ok();
        } else if line == "#EXT-X-ENDLIST" {
            endlist = true;
        } else if !line.is_empty() && !line.starts_with('#') {
            if let Some(duration) = pending_duration.take().filter(|value| *value > 0.0) {
                durations.push((duration, discontinuities));
                discontinuities = 0;
            }
        }
    }

    let mut start_seconds = 0.0;
    let segments = durations
        .into_iter()
        .enumerate()
        .map(|(ordinal, (duration, discontinuities))| {
            let end_seconds = start_seconds + duration;
            let window = SubtitleWindow {
                sequence: media_sequence + ordinal as u64,
                discontinuities,
                start_seconds,
                end_seconds,
                duration,
            };
            start_seconds = end_seconds;
            window
        })
        .collect();
    SubtitleTimeline {
        target_duration,
        media_sequence,
        discontinuity_sequence,
        playlist_type,
        endlist,
        segments,
    }
}

pub(super) fn subtitle_media_playlist(video_playlist: &[u8]) -> String {
    subtitle_media_playlist_with_prefix(video_playlist, "")
}

pub(super) fn subtitle_media_playlist_with_prefix(video_playlist: &[u8], prefix: &str) -> String {
    let timeline = subtitle_timeline(video_playlist);
    let mut out = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{}\n",
        timeline.target_duration, timeline.media_sequence
    );
    if let Some(sequence) = timeline.discontinuity_sequence {
        out.push_str(&format!("#EXT-X-DISCONTINUITY-SEQUENCE:{sequence}\n"));
    }
    if let Some(kind) = &timeline.playlist_type {
        out.push_str(&format!("#EXT-X-PLAYLIST-TYPE:{kind}\n"));
    }
    for window in &timeline.segments {
        // Renditions synchronize by discontinuity epoch as well as time. A
        // takeover or pruned boundary must remain identical to the video.
        for _ in 0..window.discontinuities {
            out.push_str("#EXT-X-DISCONTINUITY\n");
        }
        out.push_str(&format!(
            "#EXTINF:{:.6},\n{prefix}seg{:05}.vtt\n",
            window.duration, window.sequence
        ));
    }
    if timeline.endlist {
        out.push_str("#EXT-X-ENDLIST\n");
    }
    out
}

fn parse_vtt_timestamp(raw: &str) -> Option<f64> {
    let fields: Vec<&str> = raw.trim().split(':').collect();
    let (hours, minutes, seconds) = match fields.as_slice() {
        [minutes, seconds] => (
            0.0,
            minutes.parse::<f64>().ok()?,
            seconds.parse::<f64>().ok()?,
        ),
        [hours, minutes, seconds] => (
            hours.parse::<f64>().ok()?,
            minutes.parse::<f64>().ok()?,
            seconds.parse::<f64>().ok()?,
        ),
        _ => return None,
    };
    Some(hours * 3600.0 + minutes * 60.0 + seconds)
}

pub(super) fn format_vtt_timestamp(seconds: f64) -> String {
    let millis = (seconds.max(0.0) * 1000.0).round() as u64;
    let hours = millis / 3_600_000;
    let minutes = millis / 60_000 % 60;
    let seconds = millis / 1000 % 60;
    let millis = millis % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02}.{millis:03}")
}

/// `mpegts_zero` is the video's decode clock, in 90 kHz ticks, at the
/// playlist's start: a player shows a cue at its time plus the map's
/// `MPEGTS` minus that clock (hls.js `initPTS`), so the map is written in the
/// video's clock. A session whose output starts at zero passes 0; a growing
/// Source copy keeps the source's clock, so its zero is its landing.
pub(super) fn slice_webvtt(
    bytes: &[u8],
    offset_seconds: f64,
    segment_start: f64,
    segment_end: f64,
    mpegts_zero: u64,
) -> Vec<u8> {
    let normalized = String::from_utf8_lossy(bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut shifted = Vec::new();
    for block in normalized.split("\n\n") {
        let mut lines: Vec<String> = block.lines().map(str::to_owned).collect();
        let Some((line_index, start, end, settings)) =
            lines.iter().enumerate().find_map(|(line_index, line)| {
                let (left, right) = line.split_once("-->")?;
                let right = right.trim_start();
                let end_token = right.split_whitespace().next()?;
                let start = parse_vtt_timestamp(left)?;
                let end = parse_vtt_timestamp(end_token)?;
                let settings = right[end_token.len()..].trim_start().to_owned();
                Some((line_index, start, end, settings))
            })
        else {
            shifted.push(block.to_owned());
            continue;
        };
        let start = start - offset_seconds;
        let end = end - offset_seconds;
        if end <= segment_start || start >= segment_end {
            continue;
        }
        let settings = if settings.is_empty() {
            String::new()
        } else {
            format!(" {settings}")
        };
        // A cue that outlives this segment keeps its AUTHORED end time. It
        // used to be clipped to the segment boundary and re-emitted, clipped
        // again, into the next one — so a line of dialogue spanning a 6 s
        // boundary was torn in half and flickered at the seam, and its
        // authored duration was destroyed in both halves. The cue is now
        // emitted whole in every segment window it intersects; a player that
        // sees the same cue twice reconciles it by identity, and worst case
        // draws the same text over the same interval twice, which is
        // invisible. Only the leading edge is still clamped, and only because
        // it has to be: cue times in this scheme are segment-local and WebVTT
        // has no way to spell a negative one. (Carrying session-absolute cue
        // times with X-TIMESTAMP-MAP anchored at 0 would remove that last
        // clamp — it is a change to a wire shape the device has already
        // validated, so it belongs on the §5.4 ladder, not here.)
        lines[line_index] = format!(
            "{} --> {}{}",
            format_vtt_timestamp(start.max(segment_start) - segment_start),
            format_vtt_timestamp(end - segment_start),
            settings
        );
        shifted.push(lines.join("\n"));
    }
    if let Some(header) = shifted
        .first_mut()
        .filter(|header| header.starts_with("WEBVTT"))
    {
        let timestamp = mpegts_zero
            .wrapping_add((segment_start.max(0.0) * 90_000.0).round() as u64)
            % (1_u64 << 33);
        let mut lines: Vec<String> = header
            .lines()
            .filter(|line| !line.starts_with("X-TIMESTAMP-MAP="))
            .map(str::to_owned)
            .collect();
        lines.push(format!(
            "X-TIMESTAMP-MAP=MPEGTS:{timestamp},LOCAL:00:00:00.000"
        ));
        *header = lines.join("\n");
    }
    let mut out = shifted.join("\n\n");
    out.push_str("\n\n");
    out.into_bytes()
}

/// Pure projection for already admitted Source artifacts; no authority or
/// extraction is minted here. Local callers retain their original track set.
pub(crate) fn source_native_master(
    file: &MediaFile,
    selected: Option<i64>,
    context: &crate::transcode::HlsContext,
    admitted: &std::collections::BTreeSet<u16>,
) -> Vec<u8> {
    master_playlist_with_shape(
        file,
        selected,
        context,
        MasterRungs::active(),
        MasterShape::default(),
        Some(admitted),
    )
    .into_bytes()
}
pub(crate) fn source_split_master(
    presentation: plurx_core::transcode::split_master::SplitPresentation,
    file: &MediaFile,
    selected: Option<i64>,
    admitted: &std::collections::BTreeSet<u16>,
) -> Result<Vec<u8>, String> {
    split_master_with_subtitles(presentation, file, selected, Some(admitted))
}
pub(crate) fn source_native_playlist(video: &[u8]) -> Vec<u8> {
    subtitle_media_playlist(video).into_bytes()
}
/// Pure projection of the video segment's session-local subtitle window.
pub(crate) fn source_native_segment_window(video: &[u8], sequence: u64) -> Option<(f64, f64)> {
    let timeline = subtitle_timeline(video);
    let window = timeline
        .segments
        .iter()
        .find(|window| window.sequence == sequence)?;
    (window.start_seconds.is_finite()
        && window.end_seconds.is_finite()
        && window.end_seconds > window.start_seconds)
        .then_some((window.start_seconds, window.end_seconds))
}
/// `mpegts_zero`: the copy's decode clock at the playlist's start, in 90 kHz
/// ticks ([`slice_webvtt`]).
pub(crate) fn source_native_slice(
    track: &[u8],
    origin: f64,
    start: f64,
    end: f64,
    mpegts_zero: u64,
) -> Option<Vec<u8>> {
    // Native origins are signed: a film zero before the item's first
    // sample projects to a positive item cue. Only JS-safe values cross.
    if !origin.is_finite() || (origin * 1000.0).abs() > 9_007_199_254_740_991.0 {
        return None;
    }
    Some(slice_webvtt(track, origin, start, end, mpegts_zero))
}

#[cfg(test)]
mod signed_source_native_projection_tests {
    #[test]
    fn negative_source_origin_projects_film_zero_to_positive_item_cue() {
        let video=b"#EXTM3U\n#EXT-X-TARGETDURATION:16\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:6.0,\nseg00000.m4s\n";
        let track = b"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nfilm-zero\n";
        let (start, end) =
            super::source_native_segment_window(video, 0).expect("first segment window");
        let bytes = super::source_native_slice(track, -0.083, start, end, 0)
            .expect("signed-origin native slice");
        let text = std::str::from_utf8(&bytes).expect("UTF-8 WebVTT slice");
        assert!(text.contains("00:00:00.083 --> 00:00:01.083"));
        assert!(text.contains("X-TIMESTAMP-MAP=MPEGTS:0,LOCAL:00:00:00.000"));
        assert!(super::source_native_slice(track, f64::NAN, start, end, 0).is_none());
    }
    /// A seeked copy keeps the source's clock: its first fragment decodes at
    /// its landing (here 82 500 ticks, 0.917 s), so each segment's map is in
    /// that clock, not the playlist's.
    #[test]
    fn a_seeked_copys_map_is_in_its_video_clock() {
        let video=b"#EXTM3U\n#EXT-X-TARGETDURATION:16\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:6.0,\nseg00000.m4s\n#EXTINF:6.0,\nseg00001.m4s\n";
        let track = b"WEBVTT\n\n00:00:07.000 --> 00:00:08.000\nlater\n";
        let (start, end) =
            super::source_native_segment_window(video, 1).expect("second segment window");
        let bytes = super::source_native_slice(track, 0.917, start, end, 82_500)
            .expect("seeked native slice");
        let text = std::str::from_utf8(&bytes).expect("UTF-8 WebVTT slice");
        assert!(
            text.contains("X-TIMESTAMP-MAP=MPEGTS:622500,LOCAL:00:00:00.000"),
            "{text}"
        );
        assert!(text.contains("00:00:00.083 --> 00:00:01.083"), "{text}");
    }
    /// Local sessions and the full-film Source pass a zero clock, and get
    /// exactly the bytes the slicer wrote before the clock existed: the map
    /// is the segment's playlist start in 90 kHz ticks (here 6 s).
    #[test]
    fn a_zero_clock_slice_is_byte_identical_to_the_playlist_time_map() {
        let track = b"WEBVTT\n\n00:00:07.000 --> 00:00:08.000\nlater\n";
        assert_eq!(
            super::slice_webvtt(track, 0.0, 6.0, 12.0, 0),
            b"WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:540000,LOCAL:00:00:00.000\n\n\
              00:00:01.000 --> 00:00:02.000\nlater\n\n"
                .to_vec()
        );
        assert_eq!(
            super::slice_webvtt(track, 1.5, 0.0, 6.0, 0),
            b"WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:0,LOCAL:00:00:00.000\n\n\
              00:00:05.500 --> 00:00:06.500\nlater\n\n"
                .to_vec()
        );
    }
}
