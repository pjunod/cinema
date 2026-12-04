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
}
