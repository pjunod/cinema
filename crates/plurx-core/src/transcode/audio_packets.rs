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
    let packets = serde_json::from_slice::<Document>(bytes).ok()?.packets;
    let mut census = SourceAudioCensus::new(
        stream_index,
        time_base,
        origin_micros,
        packet_ticks,
        sample_rate,
    )?;
    for packet in packets {
        census = census.accept(packet)?;
    }
    census.finish()
}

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

/// The foreground and background readers use the same clock and payload checks.
/// Consuming the accumulator on each record prevents skipping a bad packet.
pub struct SourceAudioCensus {
    stream_index: u32,
    numerator: i128,
    denominator: i128,
    origin: i128,
    width: i128,
    rate: i128,
    offset_tolerance: i128,
    duration_tolerance: i128,
    source_tick: i128,
    evidence: SourceAudioPacketEvidence,
}

impl SourceAudioCensus {
    pub fn new(
        stream_index: u32,
        time_base: &str,
        origin_micros: i64,
        packet_ticks: u32,
        sample_rate: u32,
    ) -> Option<Self> {
        if packet_ticks == 0 || sample_rate == 0 {
            return None;
        }
        let (numerator, denominator) = time_base.split_once('/')?;
        let numerator = i128::from(numerator.parse::<u32>().ok()?);
        let denominator = i128::from(denominator.parse::<u32>().ok()?);
        if numerator == 0 || denominator == 0 {
            return None;
        }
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

        Some(Self {
            stream_index,
            numerator,
            denominator,
            origin,
            width,
            rate,
            offset_tolerance,
            duration_tolerance,
            source_tick,
            evidence: SourceAudioPacketEvidence {
                packets: Vec::new(),
                clock_tolerance,
            },
        })
    }
    pub fn push_json(self, record: &[u8]) -> Option<Self> {
        self.accept(serde_json::from_slice(record).ok()?)
    }
    fn accept(mut self, packet: Packet) -> Option<Self> {
        let Self {
            stream_index,
            numerator,
            denominator,
            origin,
            width,
            rate,
            offset_tolerance,
            duration_tolerance,
            source_tick,
            ..
        } = self;
        let index = self.evidence.packets.len();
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

        self.evidence.packets.push((sha, packet.size.parse().ok()?));
        Some(self)
    }
    pub fn finish(self) -> Option<SourceAudioPacketEvidence> {
        (!self.evidence.packets.is_empty()).then_some(self.evidence)
    }
}
