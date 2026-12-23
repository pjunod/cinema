//! One fragment per GOP, when the muxer's first fragment held several.
//!
//! `frag_keyframe` starts a fragment at every video keyframe, which is why a
//! fragment index has one row per GOP and why a repositioned generation can
//! be placed by weighing its fragments against those rows. The first fragment
//! of a pipe that also carries audio is the exception. With `delay_moov` the
//! muxer cannot write its `moov`, or anything after it, until every track has
//! a sample. A video keyframe that arrives while the audio track is still
//! empty therefore starts no fragment, and the GOP it ends is written
//! together with the next one. After a `-noaccurate_seek` the first audio
//! packet trails the landing keyframe by roughly a tenth of a second, so a
//! landing GOP shorter than that is always merged with its successor. The
//! video-only index pipe has no second track to wait for and never merges.
//!
//! [`split_merged_gops`] undoes exactly that merge. Every fragment the muxer
//! writes after its `moov` begins at a keyframe and holds no other, so a
//! video sync sample past a fragment's first sample can only be a keyframe
//! whose fragment start was skipped, and cutting there restores the
//! fragments the index describes. Every skipped start means some other track
//! was still empty when that keyframe arrived, so all of the other tracks'
//! samples were written during the last merged GOP and belong to the last
//! piece, with the timestamps the muxer gave them.
//!
//! The pieces are whole fragments, re-parsed from their own bytes, so a
//! sample rewrite, a coded-picture proof and the segmenter read them as they
//! read any other.

use super::{children, parse_moof, peek_box, Fmp4Error, Fragment, Sample, Track};

/// The samples one track contributes to one piece.
struct PieceTrack {
    id: u32,
    base_decode_time: u64,
    version: u8,
    /// Each sample with where its bytes sit in the merged fragment.
    samples: Vec<(usize, Sample)>,
}

/// Give back `fragment` as one fragment per video GOP.
///
/// A fragment whose video run holds a single GOP, or no video at all, is
/// returned as it was, untouched. Otherwise the video samples are cut in
/// front of every sync sample after the first and every other track's
/// samples go with the last piece (module header).
pub fn split_merged_gops(
    fragment: Fragment,
    tracks: &[Track],
    video_track: u32,
) -> Result<Vec<Fragment>, Fmp4Error> {
    let Some(video) = fragment.track(video_track) else {
        return Ok(vec![fragment]);
    };
    if !video.samples().skip(1).any(Sample::is_sync) {
        return Ok(vec![fragment]);
    }

    let mut laid_out: Vec<PieceTrack> = Vec::with_capacity(fragment.tracks.len());
    for track in &fragment.tracks {
        let mut samples = Vec::with_capacity(track.sample_count());
        for run in &track.runs {
            let mut at = run.data_offset;
            for sample in &run.samples {
                samples.push((at, *sample));
                at = at.checked_add(sample.size as usize).ok_or_else(|| {
                    Fmp4Error::Malformed("a sample offset overflows its fragment".into())
                })?;
            }
        }
        laid_out.push(PieceTrack {
            id: track.track_id,
            base_decode_time: track.base_decode_time,
            version: track.runs.first().map_or(0, |run| run.version),
            samples,
        });
    }
    let video_at = laid_out
        .iter()
        .position(|track| track.id == video_track)
        .expect("the video track was found above");
    let video = laid_out.swap_remove(video_at);
    let others = laid_out;

    let mfhd = movie_fragment_header(&fragment.bytes)?;
    let mut pieces = Vec::new();
    let mut start = 0usize;
    let mut decode = video.base_decode_time;
    while start < video.samples.len() {
        let end = video.samples[start + 1..]
            .iter()
            .position(|(_, sample)| sample.is_sync())
            .map_or(video.samples.len(), |next| start + 1 + next);
        let mut piece = vec![PieceTrack {
            id: video.id,
            base_decode_time: decode,
            version: video.version,
            samples: video.samples[start..end].to_vec(),
        }];
        for (_, sample) in &video.samples[start..end] {
            decode = decode
                .checked_add(u64::from(sample.duration))
                .ok_or_else(|| {
                    Fmp4Error::Unsupported("a video sample's decode time overflows".into())
                })?;
        }
        if end == video.samples.len() {
            for other in &others {
                if !other.samples.is_empty() {
                    piece.push(PieceTrack {
                        id: other.id,
                        base_decode_time: other.base_decode_time,
                        version: other.version,
                        samples: other.samples.clone(),
                    });
                }
            }
        }
        pieces.push(build(&fragment.bytes, &mfhd, &piece, tracks)?);
        start = end;
    }
    Ok(pieces)
}

/// The merged fragment's `mfhd`, copied into every piece. The sequence number
/// it carries is never read: a segment gets its own when it is merged.
fn movie_fragment_header(bytes: &[u8]) -> Result<Vec<u8>, Fmp4Error> {
    let moof = peek_box(bytes, 0)?
        .filter(|header| header.kind() == b"moof")
        .ok_or_else(|| Fmp4Error::Malformed("a fragment that does not begin with a moof".into()))?;
    let payload = bytes
        .get(moof.header_len..moof.size)
        .ok_or_else(|| Fmp4Error::Malformed("moof runs past its fragment".into()))?;
    for (header, start, end) in children(payload)? {
        if header.kind() == b"mfhd" {
            return Ok(payload[start - header.header_len..end].to_vec());
        }
    }
    let mut synthetic = Vec::with_capacity(16);
    synthetic.extend_from_slice(&16u32.to_be_bytes());
    synthetic.extend_from_slice(b"mfhd");
    synthetic.extend_from_slice(&[0; 8]);
    Ok(synthetic)
}

fn fits_u32(value: usize, what: &str) -> Result<u32, Fmp4Error> {
    u32::try_from(value).map_err(|_| Fmp4Error::Unsupported(format!("{what} does not fit")))
}

/// Write one piece as `moof` + `mdat` and parse it back. Every sample states
/// its own duration, size, flags and composition offset, as a merged segment
/// does, so the result depends on no `tfhd` or `trex` default.
fn build(
    source: &[u8],
    mfhd: &[u8],
    piece: &[PieceTrack],
    tracks: &[Track],
) -> Result<Fragment, Fmp4Error> {
    const TFHD: usize = 16;
    const TFDT: usize = 20;
    const TRUN_HEAD: usize = 20;
    const PER_SAMPLE: usize = 16;
    let overflow = || Fmp4Error::Unsupported("a split fragment is too large".into());

    let mut moof_len = 8 + mfhd.len();
    let mut payload_len = 0usize;
    for track in piece {
        let trun = track
            .samples
            .len()
            .checked_mul(PER_SAMPLE)
            .and_then(|samples| samples.checked_add(TRUN_HEAD))
            .ok_or_else(overflow)?;
        moof_len = moof_len
            .checked_add(8 + TFHD + TFDT + trun)
            .ok_or_else(overflow)?;
        for (_, sample) in &track.samples {
            payload_len = payload_len
                .checked_add(sample.size as usize)
                .ok_or_else(overflow)?;
        }
    }
    let total = moof_len
        .checked_add(8)
        .and_then(|len| len.checked_add(payload_len))
        .ok_or_else(overflow)?;

    let mut bytes = Vec::with_capacity(total);
    bytes.extend_from_slice(&fits_u32(moof_len, "a split moof")?.to_be_bytes());
    bytes.extend_from_slice(b"moof");
    bytes.extend_from_slice(mfhd);
    let mut data_offset = moof_len + 8;
    for track in piece {
        let trun = TRUN_HEAD + track.samples.len() * PER_SAMPLE;
        bytes.extend_from_slice(&fits_u32(8 + TFHD + TFDT + trun, "a split traf")?.to_be_bytes());
        bytes.extend_from_slice(b"traf");
        // default-base-is-moof, and nothing else left to a default.
        bytes.extend_from_slice(&(TFHD as u32).to_be_bytes());
        bytes.extend_from_slice(b"tfhd");
        bytes.extend_from_slice(&0x0002_0000u32.to_be_bytes());
        bytes.extend_from_slice(&track.id.to_be_bytes());
        bytes.extend_from_slice(&(TFDT as u32).to_be_bytes());
        bytes.extend_from_slice(b"tfdt");
        bytes.extend_from_slice(&0x0100_0000u32.to_be_bytes());
        bytes.extend_from_slice(&track.base_decode_time.to_be_bytes());
        bytes.extend_from_slice(&fits_u32(trun, "a split trun")?.to_be_bytes());
        bytes.extend_from_slice(b"trun");
        bytes.extend_from_slice(&((u32::from(track.version) << 24) | 0x00_0f01).to_be_bytes());
        bytes.extend_from_slice(
            &fits_u32(track.samples.len(), "a split sample count")?.to_be_bytes(),
        );
        let offset = i32::try_from(data_offset)
            .map_err(|_| Fmp4Error::Unsupported("a split trun data_offset does not fit".into()))?;
        bytes.extend_from_slice(&offset.to_be_bytes());
        for (_, sample) in &track.samples {
            let cto = if track.version == 0 {
                u32::try_from(sample.cto).map_err(|_| {
                    Fmp4Error::Unsupported(
                        "a version-0 trun cannot carry this composition offset".into(),
                    )
                })?
            } else {
                i32::try_from(sample.cto).map_err(|_| {
                    Fmp4Error::Unsupported("a composition offset does not fit its trun".into())
                })? as u32
            };
            bytes.extend_from_slice(&sample.duration.to_be_bytes());
            bytes.extend_from_slice(&sample.size.to_be_bytes());
            bytes.extend_from_slice(&sample.flags.to_be_bytes());
            bytes.extend_from_slice(&cto.to_be_bytes());
            data_offset += sample.size as usize;
        }
    }
    debug_assert_eq!(bytes.len(), moof_len);
    bytes.extend_from_slice(&fits_u32(8 + payload_len, "a split mdat")?.to_be_bytes());
    bytes.extend_from_slice(b"mdat");
    for track in piece {
        for (at, sample) in &track.samples {
            let data = at
                .checked_add(sample.size as usize)
                .and_then(|end| source.get(*at..end))
                .ok_or_else(|| {
                    Fmp4Error::Malformed("a sample runs past the end of its fragment".into())
                })?;
            bytes.extend_from_slice(data);
        }
    }

    let parsed = parse_moof(&bytes[..moof_len], 8, tracks)?;
    Ok(Fragment {
        mdat_payload: moof_len + 8..bytes.len(),
        bytes,
        tracks: parsed,
    })
}

/// Fixture support: one fragment holding the named tracks of each part, in
/// order, each track's samples run together from where its first part put
/// them.
///
/// It writes what the waiting muxer writes without needing a source whose
/// audio trails its seek: the video of a GOP that arrived while the audio
/// track was empty, then the next fragment whole, is that muxer's first
/// fragment.
#[cfg(any(test, feature = "fixtures"))]
pub fn regrouped_fragment(
    tracks: &[Track],
    parts: &[(&Fragment, &[u32])],
) -> Result<Fragment, Fmp4Error> {
    let mut source = Vec::new();
    let mut piece: Vec<PieceTrack> = Vec::new();
    let mut mfhd = None;
    for (fragment, wanted) in parts {
        if mfhd.is_none() {
            mfhd = Some(movie_fragment_header(&fragment.bytes)?);
        }
        let origin = source.len();
        source.extend_from_slice(&fragment.bytes);
        for track in fragment
            .tracks
            .iter()
            .filter(|track| wanted.contains(&track.track_id))
        {
            let at = match piece.iter().position(|held| held.id == track.track_id) {
                Some(at) => at,
                None => {
                    piece.push(PieceTrack {
                        id: track.track_id,
                        base_decode_time: track.base_decode_time,
                        version: track.runs.first().map_or(0, |run| run.version),
                        samples: Vec::new(),
                    });
                    piece.len() - 1
                }
            };
            for run in &track.runs {
                let mut offset = origin + run.data_offset;
                for sample in &run.samples {
                    piece[at].samples.push((offset, *sample));
                    offset += sample.size as usize;
                }
            }
        }
    }
    let mfhd = mfhd.ok_or_else(|| Fmp4Error::Malformed("no fragment to regroup".into()))?;
    build(&source, &mfhd, &piece, tracks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fmp4::TrackKind;

    const KEY: u32 = 0x0200_0000;
    const DELTA: u32 = 0x0101_0000;

    fn track(id: u32, kind: TrackKind, timescale: u32) -> Track {
        Track {
            id,
            kind,
            timescale,
            has_edit_list: false,
            codec: None,
            dolby_vision_config: false,
            nal_length_size: 0,
            default_sample_duration: 0,
            default_sample_size: 0,
            default_sample_flags: 0,
        }
    }

    fn tracks() -> Vec<Track> {
        vec![
            track(1, TrackKind::Video, 24_000),
            track(2, TrackKind::Audio, 48_000),
        ]
    }

    fn sample(duration: u32, size: u32, flags: u32, cto: i64) -> Sample {
        Sample {
            duration,
            size,
            size_at: None,
            flags,
            cto,
        }
    }

    /// A fragment as the muxer writes its first one when the audio track was
    /// still empty at the second, third and fourth keyframes: a one-picture
    /// GOP, a three-picture GOP, another one-picture GOP and a two-picture
    /// GOP, with all of the audio behind them.
    fn merged() -> (Fragment, Vec<u8>) {
        let video = [
            sample(672, 5, KEY, 2000),
            sample(1001, 3, KEY, 2000),
            sample(1001, 2, DELTA, 4002),
            sample(1001, 4, DELTA, 0),
            sample(656, 6, KEY, 2016),
            sample(1001, 7, KEY, 2000),
            sample(1001, 1, DELTA, 1001),
        ];
        let audio = [sample(6432, 3, KEY, 0), sample(1024, 2, KEY, 0)];
        let mut payload = Vec::new();
        let mut place = |samples: &[Sample]| -> Vec<(usize, Sample)> {
            samples
                .iter()
                .map(|sample| {
                    let at = payload.len();
                    payload
                        .extend((0..sample.size).map(|byte| (at as u8).wrapping_add(byte as u8)));
                    (at, *sample)
                })
                .collect()
        };
        let piece = [
            PieceTrack {
                id: 1,
                base_decode_time: 10_000,
                version: 0,
                samples: place(&video),
            },
            PieceTrack {
                id: 2,
                base_decode_time: 20_000,
                version: 0,
                samples: place(&audio),
            },
        ];
        let mfhd = movie_fragment_header(&[0, 0, 0, 8, b'm', b'o', b'o', b'f']).expect("mfhd");
        let fragment = build(&payload, &mfhd, &piece, &tracks()).expect("the merged fragment");
        (fragment, payload)
    }

    fn bytes_of(fragment: &Fragment, id: u32) -> Vec<u8> {
        let track = fragment.track(id).expect("the track");
        let mut out = Vec::new();
        for run in &track.runs {
            let mut at = run.data_offset;
            for sample in &run.samples {
                out.extend_from_slice(&fragment.bytes[at..at + sample.size as usize]);
                at += sample.size as usize;
            }
        }
        out
    }

    #[test]
    fn a_single_gop_fragment_is_returned_untouched() {
        let (merged, _) = merged();
        let pieces = split_merged_gops(merged, &tracks(), 1).expect("splitting");
        let last = pieces.last().expect("a last piece").clone();
        let again = split_merged_gops(last.clone(), &tracks(), 1).expect("splitting a single GOP");
        assert_eq!(again, vec![last]);
    }

    #[test]
    fn a_fragment_without_the_video_track_is_returned_untouched() {
        let (merged, _) = merged();
        let untouched = split_merged_gops(merged.clone(), &tracks(), 9).expect("no video");
        assert_eq!(untouched, vec![merged]);
    }

    #[test]
    fn a_merged_first_fragment_becomes_one_fragment_per_gop() {
        let (merged, payload) = merged();
        let pieces = split_merged_gops(merged, &tracks(), 1).expect("splitting");
        let shape: Vec<(u64, usize, usize)> = pieces
            .iter()
            .map(|piece| {
                let video = piece.track(1).expect("every piece carries video");
                (
                    video.base_decode_time,
                    video.sample_count(),
                    video.byte_len(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            vec![
                (10_000, 1, 5),
                (10_672, 3, 9),
                (13_675, 1, 6),
                (14_331, 2, 8)
            ],
            "each piece is one GOP, at the decode time the merged fragment gave it"
        );
        for piece in &pieces {
            let video = piece.track(1).expect("video");
            assert!(video.samples().next().expect("a first sample").is_sync());
            assert!(!video.samples().skip(1).any(Sample::is_sync));
            assert!(
                video.samples().all(|sample| sample.size_at.is_some()),
                "a rewrite must be able to resize every sample"
            );
        }
        // Nothing reordered, dropped or invented.
        let video: Vec<u8> = pieces.iter().flat_map(|piece| bytes_of(piece, 1)).collect();
        assert_eq!(video, payload[..28]);
        let ctos: Vec<i64> = pieces
            .iter()
            .flat_map(|piece| piece.track(1).expect("video").samples().map(|s| s.cto))
            .collect();
        assert_eq!(ctos, vec![2000, 2000, 4002, 0, 2016, 2000, 1001]);

        // The audio arrived during the last merged GOP and stays with it,
        // on the clock the muxer wrote.
        for piece in &pieces[..pieces.len() - 1] {
            assert!(piece.track(2).is_none());
        }
        let last = pieces.last().expect("a last piece");
        let audio = last.track(2).expect("the last piece carries the audio");
        assert_eq!(audio.base_decode_time, 20_000);
        assert_eq!(
            audio.samples().map(|s| s.duration).collect::<Vec<_>>(),
            vec![6432, 1024]
        );
        assert_eq!(bytes_of(last, 2), payload[28..]);
    }
}
