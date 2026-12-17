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

/// Compare a bounded raw DTS-HD clip against a finished two-track FFmpeg
/// fragmented MP4 from time zero. Return (core channels, matched packets).
/// Input must include the muxer's final index to rule out a partial pipe.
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
}
