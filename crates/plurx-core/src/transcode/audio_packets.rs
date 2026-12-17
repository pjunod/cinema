//! Shared held-source clock and payload evidence for independently indexed audio.

pub struct SourceAudioPacketEvidence {
    pub packets: Vec<([u8; 32], u32)>,
    pub clock_tolerance: u32,
}

/// Require contiguous whole packets within one container tick of the origin grid.
pub fn source_audio_packet_evidence(
    bytes: &[u8],
    stream_index: u32,
    time_base: &str,
    origin_micros: i64,
    packet_ticks: u32,
    sample_rate: u32,
) -> Option<SourceAudioPacketEvidence> {
    #[derive(serde::Deserialize)]
    struct Packet {
        stream_index: u32,
        pts: i64,
        dts: i64,
        duration: u32,
        data_hash: String,
        size: String,
        flags: String,
        #[serde(default)]
        side_data_list: Vec<serde::de::IgnoredAny>,
    }
    #[derive(serde::Deserialize)]
    struct Document {
        packets: Vec<Packet>,
    }
    let (numerator, denominator) = time_base.split_once('/')?;
    let numerator = i128::from(numerator.parse::<u32>().ok()?);
    let denominator = i128::from(denominator.parse::<u32>().ok()?);
    if numerator == 0 || denominator == 0 {
        return None;
    }
    let packets = serde_json::from_slice::<Document>(bytes).ok()?.packets;
    let rate = i128::from(sample_rate);
    let width = i128::from(packet_ticks);
    let source_tick = numerator * rate;
    let clock_tolerance = if source_tick > denominator {
        u32::try_from((source_tick + denominator - 1) / denominator).ok()?
    } else {
        0
    };
    if clock_tolerance > sample_rate.div_ceil(1000) {
        return None;
    }
    let offset_tolerance = denominator * rate
        + if clock_tolerance > 0 {
            source_tick * 1_000_000
        } else {
            0
        };
    let duration_tolerance = if clock_tolerance > 0 { source_tick } else { 0 };
    let origin = i128::from(origin_micros) * denominator;
    let mut hashes = Vec::with_capacity(packets.len());
    for (index, packet) in packets.into_iter().enumerate() {
        let elapsed = (i128::from(packet.dts) * numerator * 1_000_000 - origin) * rate;
        let expected = i128::try_from(index).ok()? * width * denominator * 1_000_000;
        // The held format clock is reported at microsecond precision. Refuse
        // any drift larger than its own rounding, and refuse edit side data.
        if packet.stream_index != stream_index
            || packet.pts != packet.dts
            || !packet.flags.starts_with('K')
            || !packet.flags.as_bytes()[1..]
                .iter()
                .all(|flag| *flag == b'_')
            || !packet.side_data_list.is_empty()
            || (elapsed - expected).abs() > offset_tolerance
            || (i128::from(packet.duration) * source_tick - width * denominator).abs()
                > duration_tolerance
        {
            return None;
        }
        let mut sha = [0; 32];
        hex::decode_to_slice(packet.data_hash.strip_prefix("SHA256:")?, &mut sha).ok()?;
        hashes.push((sha, packet.size.parse().ok()?));
    }
    (!hashes.is_empty()).then_some(SourceAudioPacketEvidence {
        packets: hashes,
        clock_tolerance,
    })
}
