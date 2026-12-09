use super::*;

use axum::http::Method;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// The prepared speaker render's only accepted shape: 48 kHz, two channels,
/// 32-bit IEEE float, one 8-byte frame per sample.
const SPEAKER_RATE: u64 = 48_000;
const SPEAKER_FRAME_BYTES: u64 = 8;
/// How much of a prepared WAVE its header chunks may occupy before `data`.
const SPEAKER_WAVE_SCAN_BYTES: u64 = 64 * 1024;
/// The synthesized response header: canonical 44-byte RIFF/WAVE with a
/// 16-byte `fmt ` chunk (format tag 3, IEEE float) followed directly by
/// `data`. No `fact` chunk: decoders read float PCM from the `fmt ` tag alone,
/// and a fixed size keeps every byte offset a constant away from the source.
pub(crate) const SPEAKER_WAVE_HEADER_BYTES: u64 = 44;
/// KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, as stored in WAVE_FORMAT_EXTENSIBLE.
const IEEE_FLOAT_SUBFORMAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

/// GET /api/v1/hls/{session}/speaker-atmos/{track} — the speaker render bound
/// to this session's pinned source and achieved media origin, as
/// `{"version": <64 hex>}`.
///
/// Capability auth like its per-session siblings: the session id is the
/// credential. `track` is the session's selected source soundtrack (0-based
/// among the file's audio streams); any other track, a split or unpinned
/// session, a replaced source or a missing render is a 404, and the player
/// keeps its ordinary audio.
pub async fn speaker_atmos(
    State(state): State<AppState>,
    AxPath((session, track)): AxPath<(String, u32)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let request_deadline = response_publication_deadline();
    let relay_headers = RelayHeaders::from_http(&headers);
    if let Some(response) = relay_if_remote(
        &state,
        &session,
        RelayResource::SpeakerAtmos {
            track,
            version: None,
            head: false,
        },
        relay_headers.clone(),
        request_deadline,
    )
    .await?
    {
        return Ok(response);
    }
    speaker_atmos_local(&state, &session, track, None, false, &relay_headers).await
}

/// GET, HEAD /api/v1/hls/{session}/speaker-atmos/{track}/{version} — the
/// render rebased to the session origin: a synthesized 44-byte float WAVE
/// header followed by the prepared samples from the session's first sample.
/// Every request re-derives the version; a stale one is a 404.
pub async fn speaker_atmos_media(
    State(state): State<AppState>,
    AxPath((session, track, version)): AxPath<(String, u32, String)>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let request_deadline = response_publication_deadline();
    let relay_headers = RelayHeaders::from_http(&headers);
    let head = method == Method::HEAD;
    let resource = RelayResource::SpeakerAtmos {
        track,
        version: Some(version.clone()),
        head,
    };
    if !resource.is_valid() {
        return Err(ApiError::NotFound("speaker Atmos render"));
    }
    if let Some(response) = relay_if_remote(
        &state,
        &session,
        resource,
        relay_headers.clone(),
        request_deadline,
    )
    .await?
    {
        return Ok(response);
    }
    speaker_atmos_local(
        &state,
        &session,
        track,
        Some(&version),
        head,
        &relay_headers,
    )
    .await
}

/// The owner's answer for both routes.
pub(super) async fn speaker_atmos_local(
    state: &AppState,
    session: &str,
    track: u32,
    version: Option<&str>,
    head: bool,
    headers: &RelayHeaders,
) -> Result<Response, ApiError> {
    let missing = || ApiError::NotFound("speaker Atmos render");
    let facts = state
        .transcode
        .speaker_atmos_facts(session)
        .await
        .ok_or_else(missing)?;
    let file = crate::http::stream::load_file(state, facts.file_id).await?;
    let track = usize::try_from(track).map_err(|_| missing())?;
    if !speaker_track_is_selected(&file.audio_streams, facts.audio_index, track) {
        return Err(missing());
    }
    let (source_key, wave) = crate::http::playback_handoffs::speaker_atmos_asset(
        state,
        facts.file_id,
        track,
        Some(&facts.source_version),
    )
    .await?;
    let origin_samples = speaker_origin_samples(facts.media_origin_seconds);
    let current = rebased_speaker_version(&source_key, origin_samples);
    let Some(requested) = version else {
        return Ok(Json(serde_json::json!({ "version": current })).into_response());
    };
    if requested != current {
        return Err(missing());
    }
    serve_rebased_wave(&wave, origin_samples, head, headers).await
}

/// The session's selected soundtrack, resolved as its producer resolved it
/// (`None` is the first stream), must be exactly the asked-for track.
pub(crate) fn speaker_track_is_selected(
    streams: &[plurx_core::domain::AudioStream],
    selected: Option<i64>,
    track: usize,
) -> bool {
    let Some(selected) = selected.or_else(|| streams.first().map(|audio| audio.index)) else {
        return false;
    };
    usize::try_from(selected).ok() == Some(track)
        && streams
            .get(track)
            .is_some_and(|audio| audio.index == selected)
}

/// The session's achieved media origin in 48 kHz samples.
pub(crate) fn speaker_origin_samples(media_origin_seconds: f64) -> u64 {
    let samples = (media_origin_seconds * SPEAKER_RATE as f64).round();
    if samples.is_finite() && samples > 0.0 {
        samples as u64
    } else {
        0
    }
}

/// Binds the render's source generation and the session origin: a successor
/// at another origin, or a replaced source, can never reuse an old version.
pub(crate) fn rebased_speaker_version(source_key: &str, origin_samples: u64) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "{:x}",
        Sha256::digest(format!("{source_key}:{origin_samples}").as_bytes())
    )
}

/// Where a prepared render's float samples lie in its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SpeakerWave {
    pub(crate) data_offset: u64,
    /// Whole frames only, clamped to the bytes the file actually holds.
    pub(crate) data_len: u64,
}

impl SpeakerWave {
    /// Parse the RIFF header in `prefix` (the file's first bytes) of a file
    /// `file_len` bytes long. Only 48 kHz stereo 32-bit float is accepted,
    /// as plain IEEE float or WAVE_FORMAT_EXTENSIBLE float.
    pub(crate) fn parse(prefix: &[u8], file_len: u64) -> Option<Self> {
        if prefix.len() < 12
            || !matches!(&prefix[0..4], b"RIFF" | b"RF64")
            || &prefix[8..12] != b"WAVE"
        {
            return None;
        }
        let u16_at = |at: usize| Some(u16::from_le_bytes(prefix.get(at..at + 2)?.try_into().ok()?));
        let u32_at = |at: usize| Some(u32::from_le_bytes(prefix.get(at..at + 4)?.try_into().ok()?));
        let mut format = false;
        let mut at = 12usize;
        while at.checked_add(8)? <= prefix.len() {
            let size = u32_at(at + 4)?;
            let body = at + 8;
            match &prefix[at..at + 4] {
                b"fmt " => {
                    if size < 16 || body.checked_add(16)? > prefix.len() {
                        return None;
                    }
                    let tag = u16_at(body)?;
                    let float = tag == 3
                        || (tag == 0xfffe
                            && size >= 40
                            && prefix.get(body + 24..body + 40) == Some(&IEEE_FLOAT_SUBFORMAT[..]));
                    format = float
                        && u16_at(body + 2)? == 2
                        && u64::from(u32_at(body + 4)?) == SPEAKER_RATE
                        && u64::from(u16_at(body + 12)?) == SPEAKER_FRAME_BYTES
                        && u16_at(body + 14)? == 32;
                }
                b"data" => {
                    if !format {
                        return None;
                    }
                    let data_offset = u64::try_from(body).ok()?;
                    let available = file_len.checked_sub(data_offset)?;
                    // RF64 and streamed writers leave the 32-bit size at its
                    // maximum; the file's own length is the truth then.
                    let declared = if size == u32::MAX {
                        available
                    } else {
                        u64::from(size).min(available)
                    };
                    return Some(Self {
                        data_offset,
                        data_len: declared - declared % SPEAKER_FRAME_BYTES,
                    });
                }
                _ => {}
            }
            let padded = usize::try_from(size).ok()?.checked_add(size as usize & 1)?;
            at = body.checked_add(padded)?;
        }
        None
    }

    /// The representation served for a session whose first sample is source
    /// sample `origin_samples`: frame-aligned, clamped at the render's end.
    pub(crate) fn rebase(&self, origin_samples: u64) -> RebasedWave {
        let skip = origin_samples
            .saturating_mul(SPEAKER_FRAME_BYTES)
            .min(self.data_len);
        let source_len = self.data_len - skip;
        RebasedWave {
            header: speaker_wave_header(source_len),
            source_start: self.data_offset + skip,
            source_len,
        }
    }
}

/// The 44-byte header for `data_len` bytes of 48 kHz stereo float. A length
/// past the 32-bit RIFF field (over ~3.1 hours) writes the field's maximum,
/// which demuxers read as "to the end of the stream".
pub(crate) fn speaker_wave_header(data_len: u64) -> [u8; 44] {
    let riff = u32::try_from(data_len.saturating_add(36)).unwrap_or(u32::MAX);
    let data = u32::try_from(data_len)
        .ok()
        .filter(|_| riff != u32::MAX)
        .unwrap_or(u32::MAX);
    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&riff.to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&3u16.to_le_bytes());
    header[22..24].copy_from_slice(&2u16.to_le_bytes());
    header[24..28].copy_from_slice(&(SPEAKER_RATE as u32).to_le_bytes());
    header[28..32].copy_from_slice(&((SPEAKER_RATE * SPEAKER_FRAME_BYTES) as u32).to_le_bytes());
    header[32..34].copy_from_slice(&(SPEAKER_FRAME_BYTES as u16).to_le_bytes());
    header[34..36].copy_from_slice(&32u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data.to_le_bytes());
    header
}

/// A synthesized header followed by one contiguous region of the prepared
/// file. Nothing is re-encoded or copied to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RebasedWave {
    pub(crate) header: [u8; 44],
    pub(crate) source_start: u64,
    pub(crate) source_len: u64,
}

impl RebasedWave {
    pub(crate) fn len(&self) -> u64 {
        SPEAKER_WAVE_HEADER_BYTES + self.source_len
    }

    /// The representation bytes `[start, end)` as a header slice and a
    /// `(file offset, length)` region of the prepared file.
    pub(crate) fn slices(
        &self,
        start: u64,
        end: u64,
    ) -> (std::ops::Range<usize>, Option<(u64, u64)>) {
        let end = end.min(self.len());
        let start = start.min(end);
        let header = start.min(SPEAKER_WAVE_HEADER_BYTES) as usize
            ..end.min(SPEAKER_WAVE_HEADER_BYTES) as usize;
        let from = start.max(SPEAKER_WAVE_HEADER_BYTES) - SPEAKER_WAVE_HEADER_BYTES;
        let to = end.max(SPEAKER_WAVE_HEADER_BYTES) - SPEAKER_WAVE_HEADER_BYTES;
        let region = (to > from).then(|| (self.source_start + from, to - from));
        (header, region)
    }
}

async fn serve_rebased_wave(
    path: &Path,
    origin_samples: u64,
    head: bool,
    relay_headers: &RelayHeaders,
) -> Result<Response, ApiError> {
    let missing = || ApiError::NotFound("speaker Atmos render");
    let mut file = plurx_core::fs_secure::open_read_nofollow(path)
        .await
        .map_err(|_| missing())?;
    let file_len = file
        .metadata()
        .await
        .map_err(|error| ApiError::Internal(error.to_string()))?
        .len();
    let mut prefix = Vec::new();
    (&mut file)
        .take(file_len.min(SPEAKER_WAVE_SCAN_BYTES))
        .read_to_end(&mut prefix)
        .await
        .map_err(|error| ApiError::Internal(error.to_string()))?;
    let rebased = SpeakerWave::parse(&prefix, file_len)
        .ok_or_else(missing)?
        .rebase(origin_samples);
    let mut headers = HeaderMap::new();
    for (name, value) in [
        (header::RANGE, relay_headers.range.as_deref()),
        (header::IF_RANGE, relay_headers.if_range.as_deref()),
    ] {
        if let Some(value) = value.and_then(|value| value.parse().ok()) {
            headers.insert(name, value);
        }
    }
    let method = if head { Method::HEAD } else { Method::GET };
    let total = rebased.len();
    let plan = crate::http::stream::plan_file_range(&headers, &method, total);
    let span = match plan {
        _ if head => None,
        crate::http::stream::FileRangePlan::Unsatisfiable => None,
        crate::http::stream::FileRangePlan::Partial { start, end } => Some((start, end + 1)),
        crate::http::stream::FileRangePlan::Full => Some((0, total)),
    };
    let body = match span {
        None => Body::empty(),
        Some((start, end)) => {
            let (header_range, region) = rebased.slices(start, end);
            let head_bytes = Bytes::copy_from_slice(&rebased.header[header_range]);
            let first =
                futures_util::stream::once(async move { Ok::<_, std::io::Error>(head_bytes) });
            match region {
                None => Body::from_stream(first),
                Some((offset, len)) => {
                    file.seek(std::io::SeekFrom::Start(offset))
                        .await
                        .map_err(|error| ApiError::Internal(error.to_string()))?;
                    Body::from_stream(first.chain(tokio_util::io::ReaderStream::with_capacity(
                        file.take(len),
                        crate::media_sessions::MEDIA_BODY_READ_BUFFER,
                    )))
                }
            }
        }
    };
    let (status, response_headers) = crate::http::stream::file_range_head(
        plan,
        total,
        crate::http::stream::file_content_type(path),
    );
    let mut response = (status, body).into_response();
    for (name, value) in response_headers {
        response.headers_mut().insert(
            name,
            header::HeaderValue::from_str(&value)
                .map_err(|error| ApiError::Internal(error.to_string()))?,
        );
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn float_wave(fmt: &[u8], frames: u64, trailing: u64) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WAVE".to_vec();
        bytes.extend_from_slice(b"LIST");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(b"abc\0");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
        bytes.extend_from_slice(fmt);
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&((frames * 8) as u32).to_le_bytes());
        bytes.extend((0..frames * 8 + trailing).map(|byte| byte as u8));
        bytes
    }

    fn float_fmt(tag: u16) -> Vec<u8> {
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&tag.to_le_bytes());
        fmt.extend_from_slice(&2u16.to_le_bytes());
        fmt.extend_from_slice(&48_000u32.to_le_bytes());
        fmt.extend_from_slice(&384_000u32.to_le_bytes());
        fmt.extend_from_slice(&8u16.to_le_bytes());
        fmt.extend_from_slice(&32u16.to_le_bytes());
        if tag == 0xfffe {
            fmt.extend_from_slice(&22u16.to_le_bytes());
            fmt.extend_from_slice(&32u16.to_le_bytes());
            fmt.extend_from_slice(&3u32.to_le_bytes());
            fmt.extend_from_slice(&IEEE_FLOAT_SUBFORMAT);
        }
        fmt
    }

    #[test]
    fn speaker_wave_parses_float_and_extensible_and_refuses_other_shapes() {
        let plain = float_wave(&float_fmt(3), 10, 0);
        let parsed = SpeakerWave::parse(&plain, plain.len() as u64).expect("float wave");
        // RIFF(12) + LIST(8+4, odd size padded) + fmt(8+16) + data(8).
        assert_eq!(
            parsed,
            SpeakerWave {
                data_offset: 56,
                data_len: 80
            }
        );
        let extensible = float_wave(&float_fmt(0xfffe), 10, 0);
        let parsed = SpeakerWave::parse(&extensible, extensible.len() as u64).expect("extensible");
        assert_eq!(parsed.data_len, 80);

        // A truncated file clamps to whole frames it actually holds.
        let truncated = &plain[..plain.len() - 5];
        assert_eq!(
            SpeakerWave::parse(truncated, truncated.len() as u64)
                .expect("truncated")
                .data_len,
            72
        );
        // Integer PCM, mono and 44.1 kHz renders are not this sidecar.
        assert!(SpeakerWave::parse(&float_wave(&float_fmt(1), 10, 0), 200).is_none());
        let mut mono = float_fmt(3);
        mono[2] = 1;
        assert!(SpeakerWave::parse(&float_wave(&mono, 10, 0), 200).is_none());
        let mut rate = float_fmt(3);
        rate[4..8].copy_from_slice(&44_100u32.to_le_bytes());
        assert!(SpeakerWave::parse(&float_wave(&rate, 10, 0), 200).is_none());
        assert!(SpeakerWave::parse(b"RIFF\0\0\0\0AVI ", 12).is_none());
    }

    #[test]
    fn speaker_wave_rebase_is_frame_aligned_and_clamped_at_the_end() {
        let wave = SpeakerWave {
            data_offset: 56,
            data_len: 80,
        };
        let rebased = wave.rebase(3);
        assert_eq!(rebased.source_start, 56 + 24);
        assert_eq!(rebased.source_len, 56);
        assert_eq!(rebased.len(), 44 + 56);
        assert_eq!(&rebased.header[40..44], &56u32.to_le_bytes());
        assert_eq!(&rebased.header[4..8], &(56u32 + 36).to_le_bytes());
        assert_eq!(&rebased.header[20..22], &3u16.to_le_bytes());

        let past = wave.rebase(1_000);
        assert_eq!((past.source_start, past.source_len), (136, 0));
        assert_eq!(past.len(), 44);

        // A body past the 32-bit RIFF field reads to the end of the stream.
        let long = speaker_wave_header(u64::from(u32::MAX));
        assert_eq!(&long[4..8], &u32::MAX.to_le_bytes());
        assert_eq!(&long[40..44], &u32::MAX.to_le_bytes());

        // Ranges straddle the synthesized header and the file region.
        assert_eq!(rebased.slices(0, 44), (0..44, None));
        assert_eq!(rebased.slices(40, 52), (40..44, Some((80, 8))));
        assert_eq!(rebased.slices(60, 1_000), (44..44, Some((96, 40))));
    }

    #[test]
    fn speaker_version_binds_source_and_origin() {
        let source = crate::http::playback_handoffs::speaker_atmos_source_key("dev:ino:1");
        let replaced = crate::http::playback_handoffs::speaker_atmos_source_key("dev:ino:2");
        assert_eq!(speaker_origin_samples(12.5), 600_000);
        assert_eq!(speaker_origin_samples(-1.0), 0);
        assert_eq!(speaker_origin_samples(f64::NAN), 0);
        let at_zero = rebased_speaker_version(&source, 0);
        assert_eq!(at_zero.len(), 64);
        assert_ne!(at_zero, rebased_speaker_version(&source, 600_000));
        assert_ne!(at_zero, rebased_speaker_version(&replaced, 0));
        assert_eq!(at_zero, rebased_speaker_version(&source, 0));
    }

    #[test]
    fn speaker_track_must_be_the_sessions_selected_soundtrack() {
        let file: Vec<_> = ["truehd", "eac3"]
            .into_iter()
            .enumerate()
            .map(|(index, codec)| plurx_core::domain::AudioStream {
                index: index as i64,
                codec: codec.into(),
                ..Default::default()
            })
            .collect();
        assert!(speaker_track_is_selected(&file, None, 0));
        assert!(!speaker_track_is_selected(&file, None, 1));
        assert!(speaker_track_is_selected(&file, Some(1), 1));
        assert!(!speaker_track_is_selected(&file, Some(1), 0));
        assert!(!speaker_track_is_selected(&file, Some(2), 2));
    }

    #[test]
    fn speaker_relay_resource_validates_track_and_version() {
        let valid = RelayResource::SpeakerAtmos {
            track: 1,
            version: Some("a".repeat(64)),
            head: true,
        };
        assert!(valid.is_valid());
        assert!(valid.is_read());
        let wire = serde_json::to_value(&valid).expect("wire");
        let decoded: RelayResource = serde_json::from_value(wire).expect("round trip");
        assert!(matches!(
            decoded,
            RelayResource::SpeakerAtmos {
                track: 1,
                head: true,
                ..
            }
        ));
        for version in ["A".repeat(64), "a".repeat(63), "../etc".into()] {
            assert!(!RelayResource::SpeakerAtmos {
                track: 0,
                version: Some(version),
                head: false,
            }
            .is_valid());
        }
        assert!(!RelayResource::SpeakerAtmos {
            track: 5_000,
            version: None,
            head: false,
        }
        .is_valid());
    }
}
