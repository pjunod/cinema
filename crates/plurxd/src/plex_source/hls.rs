//! HLS for a Plex transcode, in Cinema's shared-playlist grammar
//! (docs/features/PLEX-SOURCE-CONNECTOR-PLAYBACK.md §4, T0 F2, F3).
//!
//! The master is generated from the accepted decision rather than relayed.
//! Plex's index is read once, before Start is answered, and rewritten:
//! `NNNNN.ts` becomes `seg<n>.ts`, the tags Cinema does not carry are
//! stripped, and anything else refuses the session. The segment count it
//! lists is the only range of segment numbers B will ask Plex for, so a
//! client cannot drive the transcoder to arbitrary positions.

use plurx_core::sharing_resources::{
    validate_sharing_playlist, SharingHlsResource, SharingHlsResourceKind,
    MAX_SHARING_PLAYLIST_BYTES,
};

/// A Plex playlist Cinema refuses to serve.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unexpected Plex playlist: {0}")]
pub(crate) struct PlaylistRefused(&'static str);

/// A normalised index: the whole title from zero (F2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlexIndex {
    body: String,
    segments: u32,
    duration_ms: i64,
    /// Where each segment starts on the title, from its `EXTINF`s.
    starts_ms: Vec<i64>,
}

impl PlexIndex {
    pub(crate) fn body(&self) -> &str {
        &self.body
    }

    pub(crate) fn segments(&self) -> u32 {
        self.segments
    }

    pub(crate) fn duration_ms(&self) -> i64 {
        self.duration_ms
    }

    /// Where segment `n` starts on the title, if this index lists it.
    pub(crate) fn segment_start_ms(&self, n: u32) -> Option<i64> {
        self.starts_ms.get(usize::try_from(n).ok()?).copied()
    }

    /// The Plex segment a `seg<n>.ts` request names, if this index lists it.
    pub(crate) fn segment(&self, resource: &SharingHlsResource) -> Option<u32> {
        if resource.kind() != SharingHlsResourceKind::MediaSegment {
            return None;
        }
        let digits = resource.as_str().strip_prefix("seg")?.strip_suffix(".ts")?;
        if digits.len() > 1 && digits.starts_with('0') {
            return None;
        }
        let n: u32 = digits.parse().ok()?;
        (n < self.segments).then_some(n)
    }
}

/// Rewrite a Plex transcode index into Cinema's grammar.
pub(crate) fn normalise_index(raw: &str) -> Result<PlexIndex, PlaylistRefused> {
    if raw.len() > MAX_SHARING_PLAYLIST_BYTES {
        return Err(PlaylistRefused("index too large"));
    }
    let mut lines = raw.lines().map(str::trim_end).filter(|l| !l.is_empty());
    if lines.next() != Some("#EXTM3U") {
        return Err(PlaylistRefused("no #EXTM3U"));
    }
    let mut out = String::from("#EXTM3U\n");
    let mut segments: u32 = 0;
    let mut total_ms: i64 = 0;
    let mut starts_ms = Vec::new();
    let mut pending: Option<i64> = None;
    let mut ended = false;
    for line in lines {
        if ended {
            return Err(PlaylistRefused("content after ENDLIST"));
        }
        if let Some(value) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            let secs: u32 = value
                .parse()
                .map_err(|_| PlaylistRefused("target duration"))?;
            if !(1..=60).contains(&secs) {
                return Err(PlaylistRefused("target duration"));
            }
            out.push_str(&format!("#EXT-X-TARGETDURATION:{secs}\n"));
        } else if line == "#EXT-X-MEDIA-SEQUENCE:0" {
            out.push_str("#EXT-X-MEDIA-SEQUENCE:0\n");
        } else if line.starts_with("#EXT-X-ALLOW-CACHE:") || line.starts_with("#EXT-X-START:") {
            // Caching is B's decision, and the resume point is the client's
            // own seek (`start_seconds` 0).
        } else if let Some(value) = line.strip_prefix("#EXTINF:") {
            if pending.is_some() {
                return Err(PlaylistRefused("EXTINF without a segment"));
            }
            let secs = value.split(',').next().unwrap_or_default();
            let secs: f64 = secs.trim().parse().map_err(|_| PlaylistRefused("EXTINF"))?;
            if !(secs > 0.0 && secs <= 60.0) {
                return Err(PlaylistRefused("EXTINF"));
            }
            pending = Some((secs * 1000.0).round() as i64);
        } else if line == "#EXT-X-ENDLIST" {
            if pending.is_some() {
                return Err(PlaylistRefused("EXTINF without a segment"));
            }
            ended = true;
        } else if line.starts_with('#') {
            return Err(PlaylistRefused("unknown tag"));
        } else {
            let ms = pending
                .take()
                .ok_or(PlaylistRefused("segment without EXTINF"))?;
            let number = line
                .strip_suffix(".ts")
                .filter(|d| d.len() >= 5 && d.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|d| d.parse::<u32>().ok())
                .ok_or(PlaylistRefused("segment name"))?;
            if number != segments {
                return Err(PlaylistRefused("segments out of order"));
            }
            out.push_str(&format!(
                "#EXTINF:{:.3},\nseg{number}.ts\n",
                ms as f64 / 1000.0
            ));
            starts_ms.push(total_ms);
            segments = segments
                .checked_add(1)
                .ok_or(PlaylistRefused("too many segments"))?;
            total_ms = total_ms.saturating_add(ms);
        }
    }
    if !ended || segments == 0 {
        return Err(PlaylistRefused("not a finished VOD index"));
    }
    out.push_str("#EXT-X-ENDLIST\n");
    let resource =
        SharingHlsResource::parse("index.m3u8").map_err(|_| PlaylistRefused("resource"))?;
    validate_sharing_playlist(&resource, out.as_bytes())
        .map_err(|_| PlaylistRefused("Cinema's playlist grammar"))?;
    Ok(PlexIndex {
        body: out,
        segments,
        duration_ms: total_ms,
        starts_ms,
    })
}

/// The master for an accepted transcode: one variant, this session's index.
pub(crate) fn master(
    bandwidth_bps: u64,
    width: Option<i64>,
    height: Option<i64>,
) -> Result<String, PlaylistRefused> {
    let mut inf = format!("#EXT-X-STREAM-INF:BANDWIDTH={}", bandwidth_bps.max(1));
    if let (Some(w), Some(h)) = (width, height) {
        if (1..=16384).contains(&w) && (1..=16384).contains(&h) {
            inf.push_str(&format!(",RESOLUTION={w}x{h}"));
        }
    }
    let body = format!("#EXTM3U\n{inf}\nindex.m3u8\n");
    let resource =
        SharingHlsResource::parse("master.m3u8").map_err(|_| PlaylistRefused("resource"))?;
    validate_sharing_playlist(&resource, body.as_bytes())
        .map_err(|_| PlaylistRefused("Cinema's playlist grammar"))?;
    Ok(body)
}

/// A Plex transcode's subtitle rendition (playback §5.4, T3b-3b):
/// `subs/{n}/index.m3u8` mirrors the normalised index's `EXTINF`s, and each
/// `subs/{n}/seg{k}.vtt` is the whole WebVTT track's window for video
/// segment `k`, generated by B rather than relayed from Plex. A segment's
/// `X-TIMESTAMP-MAP` maps its local zero to the video's PTS at the segment
/// start: `pts_origin` is the PTS of the title's zero in Plex's TS output,
/// a named input that capture T0-S2 measures and nothing here assumes.
///
/// Nothing serves these yet: the whole track they are cut from is fetched
/// only once T0-S1 says which Plex route returns it, and until then a Plex
/// Start that selects a sidecar track is refused
/// (`sharing_plex_subtitle_unsupported`). Tests hold the generator to
/// Cinema's playlist grammar and B's subtitle body check.
#[cfg(test)]
pub(crate) mod renditions {
    use super::PlexIndex;

    /// The rendition playlist, its segments one-for-one with the video's.
    pub(crate) fn playlist(index: &PlexIndex) -> Vec<u8> {
        crate::http::hls::source_native_playlist(index.body().as_bytes())
    }

    /// Video segment `sequence`'s window of the whole WebVTT `track`.
    pub(crate) fn segment(
        index: &PlexIndex,
        sequence: u64,
        track: &str,
        pts_origin: u64,
    ) -> Option<Vec<u8>> {
        let video = index.body().as_bytes();
        let (start, end) = crate::http::hls::source_native_segment_window(video, sequence)?;
        let sliced = crate::http::hls::source_native_slice(track.as_bytes(), 0.0, start, end)?;
        let text = String::from_utf8(sliced).ok()?;
        let ticks = (start.max(0.0) * 90_000.0).round() as u64;
        let mpegts = pts_origin.wrapping_add(ticks) % (1_u64 << 33);
        let mut out = String::with_capacity(text.len() + 16);
        // Only the header block (up to the first blank line) holds the map;
        // a cue's text that happens to read like one is left alone.
        let mut header = true;
        for line in text.split_inclusive('\n') {
            if line.trim_end().is_empty() {
                header = false;
            }
            if header && line.starts_with("X-TIMESTAMP-MAP=") {
                out.push_str(&format!(
                    "X-TIMESTAMP-MAP=MPEGTS:{mpegts},LOCAL:00:00:00.000\n"
                ));
            } else {
                out.push_str(line);
            }
        }
        Some(out.into_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = format!(
            "{}/../plurx-plex/tests/fixtures/pms-playback/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    #[test]
    fn plex_indexes_become_cinema_playlists() {
        for name in ["index.m3u8", "index-offset.m3u8"] {
            let index = normalise_index(&fixture(name)).expect(name);
            assert_eq!(index.segments(), 46, "{name}");
            assert!(index.body().contains("seg0.ts\n") && index.body().contains("seg45.ts\n"));
            assert!(!index.body().contains("ALLOW-CACHE") && !index.body().contains("EXT-X-START"));
            assert!(!index.body().contains("nodesc"));
            assert!((359_000..=361_000).contains(&index.duration_ms()), "{name}");
        }
    }

    #[test]
    fn only_listed_segments_are_served() {
        let index = normalise_index(&fixture("index.m3u8")).expect("index");
        let seg = |s: &str| SharingHlsResource::parse(s).expect(s);
        assert_eq!(index.segment(&seg("seg0.ts")), Some(0));
        assert_eq!(index.segment(&seg("seg45.ts")), Some(45));
        assert_eq!(index.segment(&seg("seg46.ts")), None);
        assert_eq!(index.segment(&seg("seg9223372036854775807.ts")), None);
        assert_eq!(index.segment(&seg("seg01.ts")), None);
        assert_eq!(index.segment(&seg("index.m3u8")), None);
    }

    #[test]
    fn anything_unexpected_refuses_the_session() {
        let good = fixture("index.m3u8");
        for bad in [
            good.replace("#EXT-X-ENDLIST", ""),
            good.replace("00003.ts", "00004.ts"),
            good.replace("00003.ts", "../00003.ts"),
            good.replace(
                "#EXT-X-TARGETDURATION:8",
                "#EXT-X-KEY:METHOD=AES-128,URI=\"k\"",
            ),
            good.replace("#EXT-X-MEDIA-SEQUENCE:0", "#EXT-X-MEDIA-SEQUENCE:5"),
            good.replacen("#EXTM3U", "", 1),
            format!("{good}00046.ts\n"),
        ] {
            assert!(normalise_index(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_master_names_only_this_sessions_index() {
        let body = master(2_153_000, Some(718), Some(404)).expect("master");
        assert_eq!(
            body,
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2153000,RESOLUTION=718x404\nindex.m3u8\n"
        );
        assert!(master(1, None, None).is_ok());
    }

    #[test]
    fn subtitle_renditions_follow_the_video_and_pass_b_checks() {
        use plurx_core::sharing_resources::{validate_sharing_playlist, SharingHlsResource};
        let index = normalise_index(&fixture("index.m3u8")).expect("index");
        let playlist = renditions::playlist(&index);
        let resource = SharingHlsResource::parse("subs/2/index.m3u8").expect("resource");
        validate_sharing_playlist(&resource, &playlist).expect("Cinema's grammar");
        let text = std::str::from_utf8(&playlist).expect("UTF-8");
        let extinf = |body: &str| {
            body.lines()
                .filter(|l| l.starts_with("#EXTINF:"))
                .map(|l| {
                    l.trim_start_matches("#EXTINF:")
                        .trim_end_matches(',')
                        .parse::<f64>()
                        .expect("duration")
                })
                .collect::<Vec<_>>()
        };
        let (video, subs) = (extinf(index.body()), extinf(text));
        assert_eq!(video.len(), 46);
        assert_eq!(video.len(), subs.len());
        for (v, s) in video.iter().zip(&subs) {
            assert!((v - s).abs() < 1e-6, "{v} vs {s}");
        }
        assert!(text.contains("seg00000.vtt\n") && text.contains("seg00045.vtt\n"));

        // A cue window per segment, mapped to the PTS at the segment start.
        let srt = "1\n00:00:01,000 --> 00:00:02,500\nfirst\n\n\
                   2\n00:01:00,000 --> 00:01:03,000\nlater\n";
        let track = plurx_plex::subtitles::srt_to_webvtt(srt.as_bytes()).expect("WebVTT");
        assert!(crate::sharing_client::receiver_accepts_subtitle(
            track.as_bytes()
        ));
        let origin = 126_000; // 1.4 s, as Plex's TS output commonly starts.
        let first = renditions::segment(&index, 0, &track, origin).expect("segment 0");
        let first = String::from_utf8(first).expect("UTF-8");
        assert!(crate::sharing_client::receiver_accepts_subtitle(
            first.as_bytes()
        ));
        assert!(first.contains("X-TIMESTAMP-MAP=MPEGTS:126000,LOCAL:00:00:00.000"));
        assert!(first.contains("first") && !first.contains("later"));
        let (start, end) =
            crate::http::hls::source_native_segment_window(index.body().as_bytes(), 1)
                .expect("window 1");
        let second =
            String::from_utf8(renditions::segment(&index, 1, &track, origin).expect("segment 1"))
                .expect("UTF-8");
        let mapped = origin + (start * 90_000.0).round() as u64;
        assert!(second.contains(&format!("X-TIMESTAMP-MAP=MPEGTS:{mapped},")));
        assert!(end > start);
        // The minute-in cue lands in the segment that covers 60 s, only.
        let holding = (0..46)
            .filter(|k| {
                renditions::segment(&index, *k, &track, origin)
                    .is_some_and(|b| String::from_utf8_lossy(&b).contains("later"))
            })
            .collect::<Vec<_>>();
        assert!(!holding.is_empty());
        for k in &holding {
            let (s, e) =
                crate::http::hls::source_native_segment_window(index.body().as_bytes(), *k)
                    .expect("window");
            assert!(s < 63.0 && e > 60.0, "segment {k}: {s}..{e}");
        }
        // Wraps at 2^33 like the PTS it maps to.
        let wrapped = String::from_utf8(
            renditions::segment(&index, 0, &track, (1_u64 << 33) - 1).expect("wrap"),
        )
        .expect("UTF-8");
        assert!(wrapped.contains(&format!(
            "MPEGTS:{},",
            ((1_u64 << 33) - 1
                + (crate::http::hls::source_native_segment_window(index.body().as_bytes(), 0)
                    .expect("window")
                    .0
                    * 90_000.0)
                    .round() as u64)
                % (1_u64 << 33)
        )));
        assert!(renditions::segment(&index, 46, &track, origin).is_none());
    }
}
