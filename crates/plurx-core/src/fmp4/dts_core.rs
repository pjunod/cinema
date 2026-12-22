//! Offline DTS-HD extraction qualification. This deliberately accepts only
//! the measured 48 kHz / 512-sample subset. It is not a decoder, a DTS-HD
//! profile detector or a playback capability claim.
use super::{
    audio_sample_entry, malformed, only_audio_box, read_audio_descriptor,
    track_projection::CopyTrackProjection, Fmp4Error, FragmentReader, Unit,
};

fn take_core(input: &mut &[u8]) -> Result<(u16, usize), Fmp4Error> {
    let b = *input;
    // 16-bit big endian, normal frame, no CRC, 16 PCM blocks, no
    // embedded extension audio. Reject ambiguous or unsupported layouts.
    if b.len() < 12
        || b[..5] != [0x7f, 0xfe, 0x80, 1, 0xfc]
        || b[5] >> 2 != 15
        || (b[8] >> 2) & 15 != 13
        || b[9] & 16 != 0
        || b[10] & 16 != 0
    {
        return malformed("unsupported DTS core framing");
    }
    let channels = match (((b[7] & 15) << 2) | (b[8] >> 6), (b[10] >> 1) & 3) {
        (9, 2) => 6,
        (2, 0) => 2,
        _ => return malformed("unqualified DTS core layout"),
    };
    let size = 1 + (usize::from(b[5] & 3) << 12 | usize::from(b[6]) << 4 | usize::from(b[7] >> 4));
    let Some(e) = b.get(size..) else {
        return malformed("short DTS core");
    };
    // A single ExSS at index zero must immediately follow the core.
    // Read both declared lengths, never search the payload for sync.
    if size < 96 || e.len() < 10 || e[..4] != [0x64, 0x58, 0x20, 0x25] || e[5] >> 6 != 0 {
        return malformed("missing DTS-HD extension");
    }
    let bits = u32::from_be_bytes([e[6], e[7], e[8], e[9]]);
    let (header, frame) = if e[5] & 32 != 0 {
        (
            u32::from(e[5] & 31) << 7 | bits >> 25,
            (bits >> 5) & 0xfffff,
        )
    } else {
        (
            u32::from(e[5] & 31) << 3 | bits >> 29,
            (bits >> 13) & 0xffff,
        )
    };
    if header < 9 || header > frame || e.len() <= frame as usize {
        return malformed("invalid DTS-HD extension length");
    }
    *input = &e[frame as usize + 1..];
    Ok((channels, size))
}

fn check_descriptor(record: &[u8]) -> Result<(), Fmp4Error> {
    let Some(mut root) = record.strip_prefix(&[0; 4]) else {
        return malformed("invalid DTS esds");
    };
    let (tag, es) = read_audio_descriptor(&mut root)?;
    if tag != 3 || !root.is_empty() || es.len() < 3 || es[2] & 0xe0 != 0 {
        return malformed("invalid DTS ES descriptor");
    }
    let mut configs = &es[3..];
    let (tag, decoder) = read_audio_descriptor(&mut configs)?;
    if tag != 4 || decoder.len() != 13 || decoder[..2] != [0xa9, 0x15] {
        return malformed("expected mp4a.A9 core");
    }
    let (tag, sl) = read_audio_descriptor(&mut configs)?;
    if tag != 6 || sl != [2] || !configs.is_empty() {
        return malformed("invalid DTS synchronization descriptor");
    }
    Ok(())
}

/// Check the original demuxer's packet boundaries, clock and SHA-256
/// before trusting a raw extraction. Only zero-origin lab excerpts are
/// supported. Callers must also establish the video origin independently.
pub fn verify_source(
    source: &[u8],
    packet_json: &[u8],
    stream_index: u32,
    time_base: &str,
) -> Result<u16, Fmp4Error> {
    use sha2::{Digest, Sha256};
    let Some(evidence) = crate::transcode::audio_packets::source_audio_packet_evidence(
        packet_json,
        stream_index,
        time_base,
        0,
        512,
        48000,
    ) else {
        return malformed("source packet census failed (clock, edits, flags or identity)");
    };
    let mut remaining = source;
    let mut channels = None;
    for (hash, size) in evidence.packets {
        let Some((packet, rest)) = remaining.split_at_checked(size as usize) else {
            return malformed("short DTS source");
        };
        if <[u8; 32]>::from(Sha256::digest(packet)) != hash {
            return malformed("DTS source packet hash mismatch");
        }
        let mut input = packet;
        let (layout, _) = take_core(&mut input)?;
        if !input.is_empty()
            || channels
                .replace(layout)
                .is_some_and(|prior| prior != layout)
        {
            return malformed("DTS source boundaries or layout changed");
        }
        remaining = rest;
    }
    match channels {
        Some(count) if remaining.is_empty() => Ok(count),
        _ => malformed("DTS source packet count mismatch"),
    }
}

/// Extract a raw core stream for a separate mux pass. Direct stream copy
/// with dca_core can leave the HD channel count in the MP4 sample entry.
/// Validate the complete clip before exposing any output.
pub fn extract(mut source: &[u8]) -> Result<(u16, Vec<u8>), Fmp4Error> {
    let mut channels = None;
    let mut core = Vec::new();
    while !source.is_empty() {
        let before = source;
        let (layout, size) = take_core(&mut source)?;
        if channels
            .replace(layout)
            .is_some_and(|prior| prior != layout)
        {
            return malformed("DTS core layout changed");
        }
        core.extend_from_slice(&before[..size]);
    }
    match channels {
        Some(count) => Ok((count, core)),
        None => malformed("empty DTS source"),
    }
}

/// Compare a bounded raw DTS-HD clip against a finished two-track FFmpeg
/// fragmented MP4 from time zero. Return (core channels, matched packets).
/// Require a terminal mfra box as a completion marker. Its index is not validated.
pub fn verify(mut source: &[u8], mux: &[u8]) -> Result<(u16, u64), Fmp4Error> {
    let mut reader = FragmentReader::default();
    reader.reject_reinitialization();
    reader.push(mux);
    let Some(Unit::Init(init)) = reader.next_unit()? else {
        return malformed("missing mux init");
    };
    let projection = CopyTrackProjection::project(init)?;
    let audio = projection.audio_init();
    let track = &audio.tracks[0];
    let (kind, rate, config) = audio_sample_entry(audio)?;
    if &kind != b"mp4a" || rate != 48000 << 16 || track.timescale != 48000 {
        return malformed("expected 48 kHz DTS sample entry and clock");
    }
    let channels = u16::from_be_bytes([
        audio.bytes[config.start - 12],
        audio.bytes[config.start - 11],
    ]);
    let esds = only_audio_box(&audio.bytes, config, b"esds")?;
    check_descriptor(&audio.bytes[esds])?;
    let mut packets = 0;
    while let Some(unit) = reader.next_unit()? {
        match unit {
            Unit::Fragment(fragment) => {
                let Some(tf) = fragment.track(track.id) else {
                    continue;
                };
                if tf.base_decode_time != packets * 512
                    || fragment
                        .tracks
                        .iter()
                        .filter(|t| t.track_id == track.id)
                        .count()
                        != 1
                {
                    return malformed("discontinuous DTS fragment");
                }
                for (sample, data) in fragment.samples_with_bytes(track.id) {
                    let before = source;
                    let (layout, size) = take_core(&mut source)?;
                    if channels != layout {
                        return malformed("DTS sample entry disagrees with core channels");
                    }
                    if sample.duration != 512 || sample.cto != 0 || data != Some(&before[..size]) {
                        return malformed("DTS timestamps or bytes differ from source core");
                    }
                    packets += 1;
                }
            }
            Unit::Trailer if reader.buffered() == 0 && packets > 0 && source.is_empty() => {
                return Ok((channels, packets));
            }
            _ => return malformed("unexpected unit or unmatched DTS source"),
        }
    }
    malformed("incomplete DTS mux")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Vec<u8> {
        let mut f = vec![
            0x7f, 0xfe, 0x80, 1, 0xfc, 0x3c, 0x7d, 0xb2, 0x77, 0, 0x0d, 0x3b,
        ];
        f.resize(2012, 0);
        f.extend([0x64, 0x58, 0x20, 0x25, 0, 3, 0xe1, 0xe1, 0x78, 0]);
        f.resize(5864, 0);
        f
    }

    #[test]
    fn core_uses_embedded_layout_and_consumes_exact_extension() {
        let mut f = frame();
        f.push(42);
        let mut input = &f[..];
        assert_eq!(take_core(&mut input).unwrap(), (6, 2012));
        assert_eq!(input, [42]);
        f[7] = 0xb0;
        f[8] = 0xb7;
        f[10] = 9;
        assert_eq!(take_core(&mut &f[..]).unwrap(), (2, 2012));
    }

    #[test]
    fn refuses_missing_truncated_and_ambiguous_extensions() {
        let f = frame();
        for n in 0..f.len() {
            assert!(take_core(&mut &f[..n]).is_err());
        }
        for (idx, mask) in [
            (0, 1),
            (4, 1),
            (5, 4),
            (8, 4),
            (10, 16),
            (10, 2),
            (2012, 1),
            (2017, 64),
            (2018, 16),
        ] {
            let mut bad = f.clone();
            bad[idx] ^= mask;
            assert!(take_core(&mut &bad[..]).is_err(), "{idx}");
        }
    }
    fn mux_fixture(core: &[u8]) -> Vec<u8> {
        fn bx(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
            super::super::mp4_box(tag, body).unwrap()
        }
        fn words(values: &[u32]) -> Vec<u8> {
            values.iter().flat_map(|x| x.to_be_bytes()).collect()
        }
        let mut audio = vec![0; 28];
        audio[16..18].copy_from_slice(&6u16.to_be_bytes());
        audio[24..28].copy_from_slice(&(48000u32 << 16).to_be_bytes());
        let mut descriptor = vec![0, 0, 0, 0, 3, 21, 0, 2, 0, 4, 13, 0xa9, 0x15];
        descriptor.extend([0; 11]);
        descriptor.extend([6, 1, 2]);
        audio.extend(bx(b"esds", &descriptor));
        let mut stsd = words(&[0, 1]);
        stsd.extend(bx(b"mp4a", &audio));
        let mut movie = vec![];
        for (id, kind) in [(1, b"vide"), (2, b"soun")] {
            let mut track = bx(b"tkhd", &words(&[0, 0, 0, id]));
            let mut mdia = bx(b"mdhd", &words(&[0, 0, 0, 48000]));
            mdia.extend(bx(b"hdlr", &words(&[0, 0, u32::from_be_bytes(*kind)])));
            if id == 2 {
                mdia.extend(bx(b"minf", &bx(b"stbl", &bx(b"stsd", &stsd))))
            }
            track.extend(bx(b"mdia", &mdia));
            movie.extend(bx(b"trak", &track));
        }
        let mut mux = bx(b"ftyp", b"isom0000");
        mux.extend(bx(b"moov", &movie));
        let moof = |offset| {
            let mut traf = bx(b"tfhd", &words(&[0x20018, 2, 512, 2012]));
            traf.extend(bx(b"tfdt", &words(&[0, 0])));
            traf.extend(bx(b"trun", &words(&[1, 20, offset])));
            bx(b"moof", &bx(b"traf", &traf))
        };
        mux.extend(moof(moof(0).len() as u32 + 8));
        mux.extend(bx(b"mdat", core));
        mux.extend(bx(b"mfra", &[]));
        mux
    }

    #[test]
    fn core_first_mux_matches_every_packet_and_rejects_hd_channel_count() {
        // Synthetic frame headers with zero-filled payloads exercise packet
        // framing and stream copy only. The fixture is not decoded.
        let source = frame().repeat(20);
        let (channels, core) = extract(&source).unwrap();
        assert_eq!(channels, 6);
        assert_eq!(core, frame()[..2012].repeat(20));
        let mut mux = mux_fixture(&core);
        assert_eq!(verify(&source, &mux).unwrap(), (6, 20));
        assert!(verify(&source, &mux[..mux.len() - 1]).is_err());
        assert!(verify(&source[5864..], &mux).is_err());
        let mut changed = source.clone();
        changed[19 * 5864 + 100] ^= 1;
        assert!(verify(&changed, &mux).is_err());
        changed[5864 + 7] = 0xb0;
        changed[5864 + 8] = 0xb7;
        changed[5864 + 10] = 9;
        assert!(extract(&changed).is_err());
        let entry = mux.windows(4).position(|tag| tag == b"mp4a").unwrap();
        mux[entry + 21] = 8;
        assert!(verify(&source, &mux)
            .unwrap_err()
            .to_string()
            .contains("core channels"));
    }
    #[test]
    fn source_clock_and_hash_must_match_one_hd_frame_per_packet() {
        use sha2::{Digest, Sha256};
        let b = frame();
        let source = b.repeat(2);
        let doc = |second: i64, frame: &[u8]| {
            let packet = |t: i64| {
                serde_json::json!({"stream_index":2,"pts":t,"dts":t,"duration":11,
                "data_hash":format!("SHA256:{}",hex::encode(Sha256::digest(frame))),"size":frame.len().to_string(),"flags":"K__"})
            };
            serde_json::to_vec(&serde_json::json!({"packets":[packet(0),packet(second)]})).unwrap()
        };
        let valid = doc(11, &b);
        let check = |raw: &[u8], json: &[u8]| verify_source(raw, json, 2, "1/1000");
        assert_eq!(check(&source, &valid).unwrap(), 6);
        assert!(check(&source, &doc(12, &b)).is_err());
        assert!(check(&source, &doc(11, &frame()[..2012])).is_err());
        assert!(check(&source.repeat(2), &doc(11, &source)).is_err());
        assert!(check(&source.repeat(2), &valid).is_err());
        let mut bad = source.clone();
        bad[2222] ^= 1;
        assert!(check(&bad, &valid).is_err());
    }
}
