//! Audio delivery negotiation, independent of the video rung.
//!
//! A codec name says what a client can decode. An [`AudioSink`] says what the
//! route attached to that client can reproduce. Keeping those facts separate
//! prevents a video-only quality change from silently deciding that every
//! receiver is stereo.

use crate::scan::audio_equivalence::AudioEquivalence;
use serde::Serialize;

use crate::domain::{AudioStream, ObjectAudio};

use super::carrier::{carriage, Carriage, Packager};
use super::DeviceProfile;

pub mod paths;
use paths::{AudioLimits, PathKind, SourceFormat};

pub const AUDIO_SAMPLE_RATE: u32 = 48_000;

/// Only the client's audio authority needed to re-resolve a selected track.
/// Persisted independently of a server-authored output decision so a retry's
/// intent cannot change merely because the source or server was refreshed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct AudioClaim {
    pub decoders: Vec<String>,
    pub sinks: Vec<AudioSink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muxed_copy: Option<MuxedFmp4CopyClaim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hls_truehd_sample_entry: Option<String>,
}

impl AudioClaim {
    /// Requested capacities retained by the claim's nested collections.
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self
            .hls_truehd_sample_entry
            .as_ref()
            .map_or(0, String::capacity)
            .checked_add(
                self.decoders
                    .capacity()
                    .checked_mul(std::mem::size_of::<String>())?
                    .checked_add(
                        self.sinks
                            .capacity()
                            .checked_mul(std::mem::size_of::<AudioSink>())?,
                    )?,
            )?;
        for decoder in &self.decoders {
            bytes = bytes.checked_add(decoder.capacity())?;
        }
        for sink in &self.sinks {
            bytes = bytes.checked_add(sink.limits_heap_bytes()?)?;
            bytes = bytes.checked_add(sink.codec.capacity())?.checked_add(
                sink.sample_rates_hz
                    .capacity()
                    .checked_mul(std::mem::size_of::<u32>())?,
            )?;
        }
        Some(bytes)
    }
}

impl AudioClaim {
    pub fn from_caps(caps: &super::DeviceCaps) -> Result<Option<Self>, &'static str> {
        if caps.v != super::DeviceCaps::VERSION || caps.audio_sinks.is_empty() {
            return Ok(None);
        }
        caps.validate_audio_sinks()?;
        let mut decoders: Vec<_> = caps
            .audio_decoders()
            .into_iter()
            .filter(|codec| {
                matches!(
                    codec.as_str(),
                    "aac" | "ac3" | "eac3" | "mp3" | "flac" | "alac"
                )
            })
            .collect();
        decoders.sort();
        let mut sinks = caps.audio_sinks.clone();
        for sink in &mut sinks {
            sink.codec = sink.codec.trim().to_ascii_lowercase();
            sink.sample_rates_hz.sort_unstable();
            if let Some(l) = &mut sink.limits {
                l.paths.sort_unstable();
            }
        }
        sinks.sort_by(|a, b| a.codec.cmp(&b.codec));
        Ok(Some(Self {
            decoders,
            sinks,
            hls_truehd_sample_entry: caps.hls_truehd_sample_entry.clone().filter(|_| {
                caps.audio
                    .iter()
                    .any(|codec| codec.trim().eq_ignore_ascii_case("truehd"))
                    || caps.audio_sinks.iter().any(|sink| {
                        sink.evidence.is_some() && sink.codec.trim().eq_ignore_ascii_case("truehd")
                    })
            }),
            muxed_copy: None,
        }))
    }

    /// Freeze authority for this selected track only. Split and progressive
    /// callers keep the ordinary claim, whose durable representation is unchanged.
    pub fn for_muxed_copy(
        caps: &super::DeviceCaps,
        source: Option<&AudioStream>,
        offset_ms: i64,
    ) -> Result<Option<Self>, &'static str> {
        let mut claim = Self::from_caps(caps)?;
        caps.validate_hls_audio()?;
        if let Some(codec) =
            source.and_then(|stream| MuxedFmp4CopyClaim::admit(caps, stream, offset_ms))
        {
            claim
                .get_or_insert_with(|| Self {
                    decoders: Vec::new(),
                    sinks: Vec::new(),
                    hls_truehd_sample_entry: None,
                    muxed_copy: None,
                })
                .muxed_copy = Some(codec);
        }
        Ok(claim)
    }

    /// Whether a prepared TrueHD rendition may carry `source` to this client
    /// beside split video: its player names the split carrier's sample entry
    /// and either its receiver takes the 48 kHz bitstream at the source's
    /// channel count, or the client states that its own decoder takes that
    /// count (`decode_max_channels`), whatever its output then reproduces.
    /// Other receiver codecs matter when ranking encodes if copy is
    /// unavailable. A claim without a decode ceiling uses the receiver
    /// rule alone. A sync offset always encodes.
    pub fn admits_split_truehd(&self, source: &AudioStream, offset_ms: i64) -> bool {
        let Carriage::WithSampleEntryClaim(entry) =
            carriage(Packager::SplitAudioRendition, &source.codec)
        else {
            return false;
        };
        offset_ms == 0
            && source.codec == "truehd"
            && source.sample_rate == Some(i64::from(AUDIO_SAMPLE_RATE))
            && self.hls_truehd_sample_entry.as_deref() == Some(entry)
            && source.channels.is_some_and(|channels| {
                self.sinks.iter().any(|sink| {
                    if sink.limits.is_some() {
                        return sink.codec == "truehd" && sink.source_path(source).is_some();
                    }
                    let fits = |ceiling: u8| (1..=i64::from(ceiling)).contains(&channels);
                    let decoded = sink
                        .evidence
                        .filter(|evidence| evidence.decode || evidence.offload)
                        .and_then(|evidence| evidence.decode_max_channels)
                        .is_some_and(fits);
                    sink.codec == "truehd"
                        && sink.sample_rates_hz.contains(&AUDIO_SAMPLE_RATE)
                        && ((sink.passthrough && fits(sink.max_channels)) || decoded)
                })
            })
    }

    pub fn muxed_copy_route(&self) -> AudioRoute {
        self.muxed_copy
            .map_or(AudioRoute::Progressive, AudioRoute::MuxedFmp4Copy)
    }

    /// Project a muxed source claim back to the ordinary audio contract.
    pub fn without_muxed_copy(mut self) -> Option<Self> {
        let was_muxed_only = self.muxed_copy.take().is_some() && self.sinks.is_empty();
        (!was_muxed_only).then_some(self)
    }

    /// The claim never stores `audio_sink_version`: `from_caps` admitted it
    /// only after the all-or-nothing evidence check, so evidence on its sinks
    /// is the version. Rebuilding caps without it would make every versioned
    /// claim fail its own validation.
    fn sink_version(&self) -> Option<u8> {
        self.sinks
            .iter()
            .any(|sink| sink.evidence.is_some())
            .then_some(super::DeviceCaps::AUDIO_SINK_EVIDENCE_VERSION)
    }

    pub fn profile(&self) -> DeviceProfile {
        DeviceProfile::from_caps_v2(&super::DeviceCaps {
            v: super::DeviceCaps::VERSION,
            audio: self.decoders.clone(),
            audio_sinks: self.sinks.clone(),
            audio_sink_version: self.sink_version(),
            ..super::DeviceCaps::default()
        })
    }

    /// The profile for an output that cannot carry the object render: a
    /// STORED output (a 12-channel PCM film is about 12 GB, so the render is
    /// live only) and a producer with no render stage (the rolling copy a
    /// VOD refusal falls back to). It withholds the player's object render
    /// declaration, so the same claim resolves the lossless bed or whatever
    /// ranks below it.
    pub fn profile_without_object_render(&self) -> DeviceProfile {
        let mut stored = self.clone();
        for evidence in stored
            .sinks
            .iter_mut()
            .filter_map(|sink| sink.evidence.as_mut())
        {
            evidence.object_render_layouts = ObjectRenderLayouts::default();
        }
        stored.profile()
    }

    pub fn valid_snapshot(&self) -> bool {
        self.muxed_copy.is_none_or(|claim| {
            let detailed = self
                .sinks
                .iter()
                .find(|s| s.codec == claim.codec.codec() && s.limits.is_some());
            claim.index >= 0
                && match (claim.format, detailed) {
                    (None, None) => true,
                    (Some(f), Some(sink)) => {
                        f.profile.codec() == claim.codec.codec()
                            && Some(i64::from(f.layout.channels())) == claim.channels
                            && claim
                                .sample_rate
                                .and_then(|r| u32::try_from(r).ok())
                                .is_some_and(|rate| sink.format_path(f, rate).is_some())
                    }
                    _ => false,
                }
        }) && self.decoders.len() <= 6
            && self.decoders.iter().all(|codec| {
                matches!(
                    codec.as_str(),
                    "aac" | "ac3" | "eac3" | "mp3" | "flac" | "alac"
                )
            })
            && super::DeviceCaps {
                audio_sinks: self.sinks.clone(),
                audio_sink_version: self.sink_version(),
                hls_truehd_sample_entry: self.hls_truehd_sample_entry.clone(),
                ..super::DeviceCaps::default()
            }
            .validate_audio_sinks()
            .is_ok()
    }
}

/// A codec family whose fMP4 representation needs explicit client authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum MuxedFmp4Audio {
    Truehd,
    Dts,
}

impl MuxedFmp4Audio {
    fn codec(self) -> &'static str {
        match self {
            Self::Truehd => "truehd",
            Self::Dts => "dts",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct MuxedFmp4CopyClaim {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    format: Option<SourceFormat>,
    codec: MuxedFmp4Audio,
    index: i64,
    channels: Option<i64>,
    sample_rate: Option<i64>,
}

impl MuxedFmp4CopyClaim {
    fn matches(self, source: &AudioStream) -> bool {
        self.format
            .is_none_or(|f| Some(f) == SourceFormat::from_stream(source))
            && self.codec.codec() == source.codec
            && self.index == source.index
            && self.channels == source.channels
            && self.sample_rate == source.sample_rate
    }

    fn admit(caps: &super::DeviceCaps, source: &AudioStream, offset_ms: i64) -> Option<Self> {
        if caps.v != super::DeviceCaps::VERSION || offset_ms != 0 {
            return None;
        }
        let has_entry = |entry: &str| {
            caps.hls_audio_sample_entries
                .iter()
                .any(|claim| claim == entry)
        };
        let codec = match source.codec.as_str() {
            "truehd" => MuxedFmp4Audio::Truehd,
            "dts" => MuxedFmp4Audio::Dts,
            _ => return None,
        };
        match carriage(Packager::MuxedRemux, codec.codec()) {
            Carriage::WithSampleEntryClaim(entry) if has_entry(entry) => {}
            _ => return None,
        }
        if let Some(sink) = caps
            .audio_sinks
            .iter()
            .find(|s| s.codec.trim().eq_ignore_ascii_case(codec.codec()) && s.limits.is_some())
        {
            sink.source_path(source)?;
            return Some(Self {
                format: Some(SourceFormat::from_stream(source)?),
                codec,
                index: source.index,
                channels: source.channels,
                sample_rate: source.sample_rate,
            });
        }
        let decodes = caps.audio_decoders().contains(codec.codec())
            && caps
                .audio_sinks
                .iter()
                .filter(|sink| sink.codec.trim().eq_ignore_ascii_case(codec.codec()))
                .all(|sink| sink.decoder_takes(channels(source)));
        let passthrough = |name: &str| {
            let channels = source.channels.and_then(|value| u8::try_from(value).ok());
            let rate = source
                .sample_rate
                .and_then(|value| u32::try_from(value).ok());
            caps.hls_audio_sinks.iter().any(|sink| {
                sink.codec == name
                    && sink.passthrough
                    && channels.is_some_and(|channels| (1..=sink.max_channels).contains(&channels))
                    && rate.is_some_and(|rate| sink.sample_rates_hz.contains(&rate))
            })
        };
        // Unclassified DTS also covers profiles outside the two qualified
        // samples. Its generic decoder may handle the family, but receiver
        // passthrough needs a known source profile.
        let receiver_admits = codec == MuxedFmp4Audio::Truehd && passthrough(codec.codec());
        (decodes || receiver_admits).then_some(Self {
            format: None,
            codec,
            index: source.index,
            channels: source.channels,
            sample_rate: source.sample_rate,
        })
    }
}

/// One codec/layout claim for the client's current output route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct AudioSink {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<AudioLimits>,
    pub codec: String,
    /// Channels the current output route reproduces, and the most a receiver
    /// on it takes when `codec` is passed through. It is not what the
    /// client's own decoder takes: see [`AudioSink::decode_channels`].
    pub max_channels: u8,
    #[serde(default)]
    pub passthrough: bool,
    /// Sample rates this current route proved it can reproduce for `codec`.
    /// Empty is no claim, never an all-rates wildcard.
    #[serde(default)]
    pub sample_rates_hz: Vec<u32>,
    /// What the current route proved for `codec`, kept apart. Absent is the
    /// legacy claim, read through `passthrough` alone. A document that sets
    /// `DeviceCaps::audio_sink_version` carries this on every sink.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<AudioSinkEvidence>,
}

impl AudioSink {
    /// The most channels the client's own decoder takes for `codec`, or
    /// `None` when the versioned claim does not say the client decodes it. A
    /// decoding client folds the decoded layout to its output itself, so
    /// this, not `max_channels`, bounds what the server may send it to
    /// decode. A claim that does not state the ceiling keeps `max_channels`.
    pub fn decode_channels(&self) -> Option<u8> {
        let evidence = self.evidence?;
        (evidence.decode || evidence.offload)
            .then(|| evidence.decode_max_channels.unwrap_or(self.max_channels))
    }

    /// The most channels the server may encode to in `codec` for this
    /// client: its decoder's ceiling where it decodes, the route's where the
    /// bitstream is passed through, the larger where both hold.
    pub fn channel_ceiling(&self) -> u8 {
        match self.decode_channels() {
            Some(decoded) if self.passthrough => decoded.max(self.max_channels),
            Some(decoded) => decoded,
            None => self.max_channels,
        }
    }

    /// Whether a stated decode ceiling admits `channels`. A decoder that
    /// states none keeps the rule every direct play has always had: it takes
    /// any layout of a codec it decodes.
    pub fn decoder_takes(&self, channels: u8) -> bool {
        self.evidence.is_none_or(|evidence| {
            (evidence.decode || evidence.offload)
                && evidence
                    .decode_max_channels
                    .is_none_or(|ceiling| channels <= ceiling)
        })
    }
}

/// Whether a receiver on the client's route reproduces more channels, from
/// some passed-through codec, than `output_channels` of decoded PCM. A
/// decoder folding to that output must not then displace it.
fn receiver_outreaches<'a>(
    mut sinks: impl Iterator<Item = &'a AudioSink>,
    output_channels: u8,
) -> bool {
    sinks.any(|sink| sink.passthrough && sink.max_channels > output_channels)
}

/// The separate kinds of evidence a client has for one codec on its current
/// output route. Decoding locally, offloading to qualified hardware and
/// passing the bitstream through to a receiver are different facts: only the
/// last can carry a format the client itself cannot decode, and only a
/// renderer that says so keeps object audio.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct AudioSinkEvidence {
    /// The client decodes `codec` itself to PCM for this route.
    #[serde(default)]
    pub decode: bool,
    /// A qualified hardware decoder on the client decodes `codec`.
    #[serde(default)]
    pub offload: bool,
    /// The route passes the `codec` bitstream to a receiver that decodes it.
    #[serde(default)]
    pub passthrough: bool,
    /// The renderer at the end of this route renders the object audio that
    /// `codec` can carry (Atmos for TrueHD or E-AC-3 JOC, DTS:X for DTS).
    #[serde(default)]
    pub objects: bool,
    /// The most channels the client's decoder (`decode` or `offload`) takes
    /// for `codec`, independent of the output route's `max_channels`: a
    /// laptop on stereo speakers still decodes 7.1 and folds it itself.
    /// Absent is the sink's `max_channels` for an encode, no ceiling for a
    /// copy and no decoded split TrueHD rendition: the answers a claim
    /// without it has always had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode_max_channels: Option<u8>,
    /// Speaker layouts at which this player build was qualified to play the
    /// server's own lossless re-encode in `codec` (FLAC or ALAC at the
    /// source layout), muxed in fragmented MP4. It is the per-player half of
    /// the lossless rank's qualification; `carrier::LOSSLESS_ENCODE_CELLS` is
    /// the server's half, and the rank needs both
    /// (docs/streaming/AUDIO-CARRIER-QUALIFICATION.md). Absent declares
    /// none, so a player without a receipt keeps the lossy ladder.
    #[serde(default, skip_serializing_if = "LosslessLayouts::is_empty")]
    pub lossless_encode_layouts: LosslessLayouts,
    /// Speaker layouts at which this player build was qualified to play the
    /// server's object render (`plurx-object-render`: TrueHD Atmos objects
    /// rendered to channel PCM) in `codec`, muxed in fragmented MP4. Only a
    /// decoded `pcm_s24le` sink declares it. It is the per-player half of
    /// the object-render rank; `carrier::OBJECT_RENDER_CELLS` is the
    /// server's half (docs/streaming/AUDIO-CARRIER-QUALIFICATION.md).
    #[serde(default, skip_serializing_if = "ObjectRenderLayouts::is_empty")]
    pub object_render_layouts: ObjectRenderLayouts,
}

impl AudioSinkEvidence {
    /// At least one way to reproduce the codec on this route.
    pub fn any(self) -> bool {
        self.decode || self.offload || self.passthrough
    }
}

/// A set of the speaker layouts the lossless rank can write
/// (`lossless_layout`), spelled on the wire as a list of FFmpeg layout names.
/// Fixed and small so the evidence stays `Copy`; an unknown name is refused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct LosslessLayouts(u8);

impl LosslessLayouts {
    /// Every layout the lossless rank writes, in wire order.
    pub const NAMES: [&'static str; 5] = ["mono", "stereo", "5.1", "5.1(side)", "7.1"];

    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }

    pub fn contains(self, layout: &str) -> bool {
        Self::bit(layout).is_some_and(|bit| self.0 & bit != 0)
    }

    fn bit(layout: &str) -> Option<u8> {
        Self::NAMES
            .iter()
            .position(|name| *name == layout)
            .map(|index| 1 << index)
    }

    pub fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let mut set = 0;
        for name in names {
            let bit = Self::bit(name)?;
            if set & bit != 0 {
                return None;
            }
            set |= bit;
        }
        Some(Self(set))
    }

    /// The channel count each layout name stands for.
    pub fn channels(layout: &str) -> Option<u8> {
        match layout {
            "mono" => Some(1),
            "stereo" => Some(2),
            "5.1" | "5.1(side)" => Some(6),
            "7.1" => Some(8),
            _ => None,
        }
    }

    pub fn names(self) -> impl Iterator<Item = &'static str> {
        Self::NAMES
            .into_iter()
            .enumerate()
            .filter(move |(index, _)| self.0 & (1 << index) != 0)
            .map(|(_, name)| name)
    }
}

impl Serialize for LosslessLayouts {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.names())
    }
}

impl<'de> serde::Deserialize<'de> for LosslessLayouts {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // An explicit null declares nothing, like an absent field.
        let names = Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default();
        if names.len() > Self::NAMES.len() {
            return Err(serde::de::Error::custom("too many lossless_encode_layouts"));
        }
        Self::from_names(names.iter().map(String::as_str)).ok_or_else(|| {
            serde::de::Error::custom("lossless_encode_layouts names an unknown or repeated layout")
        })
    }
}

/// The speaker layouts the object render writes, spelled on the wire as a
/// list of FFmpeg layout names. Fixed and small so the evidence stays `Copy`;
/// an unknown or repeated name is refused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ObjectRenderLayouts(u8);

impl ObjectRenderLayouts {
    /// Every layout the object render writes, in wire order.
    pub const NAMES: [&'static str; 1] = [OBJECT_RENDER_LAYOUT];

    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }

    pub fn contains(self, layout: &str) -> bool {
        Self::bit(layout).is_some_and(|bit| self.0 & bit != 0)
    }

    fn bit(layout: &str) -> Option<u8> {
        Self::NAMES
            .iter()
            .position(|name| *name == layout)
            .map(|index| 1 << index)
    }

    pub fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let mut set = 0;
        for name in names {
            let bit = Self::bit(name)?;
            if set & bit != 0 {
                return None;
            }
            set |= bit;
        }
        Some(Self(set))
    }

    pub fn names(self) -> impl Iterator<Item = &'static str> {
        Self::NAMES
            .into_iter()
            .enumerate()
            .filter(move |(index, _)| self.0 & (1 << index) != 0)
            .map(|(_, name)| name)
    }
}

impl Serialize for ObjectRenderLayouts {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.names())
    }
}

impl<'de> serde::Deserialize<'de> for ObjectRenderLayouts {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // An explicit null declares nothing, like an absent field.
        let names = Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default();
        if names.len() > Self::NAMES.len() {
            return Err(serde::de::Error::custom("too many object_render_layouts"));
        }
        Self::from_names(names.iter().map(String::as_str)).ok_or_else(|| {
            serde::de::Error::custom("object_render_layouts names an unknown or repeated layout")
        })
    }
}

/// The one audio claim every server-side producer that writes a shared cache
/// entry plans under: the pre-transcode pass and the content-aware measured
/// producer. Live lookups are typed whenever a client sends `audio_sinks`
/// (web, Apple and Android all do), and the recipe digest feeds the typed
/// delivery, so a producer that planned untyped audio wrote keys no current
/// client computes.
///
/// One artifact per rung cannot serve every client. This claim is a stereo
/// AAC route that decodes only AAC, so it is reached by:
///
/// | Source audio | Artifact carries | Hit by |
/// |---|---|---|
/// | AAC (any channels) | the AAC track, copied | every client |
/// | DTS, TrueHD, FLAC, Opus, PCM | stereo AAC, measured fold | clients on a stereo route with no 6-channel sink |
/// | AC-3, E-AC-3 | stereo AAC | only clients that cannot decode Dolby (Chrome, Firefox, Android without Dolby decoders); Apple copies, so never |
/// | MP3 | AAC | nobody: every client copies MP3 |
/// | any, client sends no sinks | — | nobody; claimless clients keep the untyped key |
///
/// Changing it changes every producer key, so it also feeds the speculative
/// policy generation, which cancels and rediscovers queued producer rows.
pub fn canonical_producer_claim() -> AudioClaim {
    AudioClaim {
        hls_truehd_sample_entry: None,
        decoders: vec!["aac".to_owned()],
        muxed_copy: None,
        sinks: vec![AudioSink {
            limits: None,
            evidence: None,
            codec: "aac".to_owned(),
            max_channels: 2,
            passthrough: false,
            sample_rates_hz: vec![AUDIO_SAMPLE_RATE],
        }],
    }
}

/// The delivery envelope whose mux rules constrain audio copying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioRoute {
    Progressive,
    MuxedFmp4Copy(MuxedFmp4CopyClaim),
    RollingHls,
    /// One soundtrack's audio-only rendition beside shared split video.
    SplitAudio,
    EncodedVod,
}

impl AudioRoute {
    /// The packager that writes this route's audio bytes.
    pub fn packager(self) -> Packager {
        match self {
            Self::Progressive | Self::MuxedFmp4Copy(_) => Packager::MuxedRemux,
            Self::RollingHls => Packager::RollingCopyPipe,
            Self::SplitAudio => Packager::SplitAudioRendition,
            Self::EncodedVod => Packager::EncodedVod,
        }
    }
}

/// How a multichannel source is folded to fewer channels.
///
/// The stereo rows were chosen by the real-content measurement recorded in
/// `docs/streaming/AUDIO-DOWNMIX-REAL-CONTENT-QUALIFICATION.md`: the
/// incumbent `-ac 2` fold matches the ITU-R BS.775 Lo/Ro centre gain on most
/// sources, but it is unlimited, so loud film scenes decode with samples at or
/// above full scale after AAC, and AC-3/E-AC-3 sources silently apply their
/// stored centre/surround levels instead. Every stereo row therefore converts
/// to float first (TrueHD and DTS-HD MA decode to 32-bit integers, and `pan`
/// mixes in the decoder's format), applies a named matrix where the source
/// layout is known, and ends in one look-ahead limiter at −4 dBFS — the
/// ceiling that kept every measured window below −2 dBFS after AAC overshoot.
///
/// A row is selected only from the source's own layout spelling with a
/// matching channel count; an absent or unrecognised spelling takes the
/// limited default fold, never a matrix guessed from the channel count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DownmixMatrix {
    /// The incumbent unlimited fold. Retained for durable snapshots and for
    /// non-stereo targets (7.1 → 5.1), which this measurement did not cover.
    RequiresLayoutMeasurement { source_channels: u8 },
    /// `5.1` or `5.1(side)` → Lo/Ro, limited. One row names both surround
    /// pairs, so it folds the same whichever pair the decoder actually emits
    /// (an absent channel contributes nothing): a stored spelling that
    /// disagrees with the decoded layout cannot silently drop the surrounds.
    #[serde(rename = "lo_ro_5_1")]
    LoRo51,
    /// `7.1` → Lo/Ro with both surround pairs at −6 dB, limited.
    #[serde(rename = "lo_ro_7_1")]
    LoRo71,
    /// Any other layout: FFmpeg's float default fold to stereo, limited.
    LimitedDefault { source_channels: u8 },
}

/// −4 dBFS as linear amplitude: the ceiling the real-content receipt chose.
const DOWNMIX_LIMIT: &str = "alimiter=limit=0.6309573444801932:level=0:latency=1";

impl DownmixMatrix {
    /// The stereo fold for a source with `source_channels` channels and the
    /// probe's opaque `layout` spelling.
    pub fn stereo_for(source_channels: u8, layout: Option<&str>) -> Self {
        match (layout, source_channels) {
            (Some("5.1" | "5.1(side)"), 6) => Self::LoRo51,
            (Some("7.1"), 8) => Self::LoRo71,
            _ => Self::LimitedDefault { source_channels },
        }
    }

    /// The filter chain this matrix contributes to the audio `-af`, or
    /// `None` for the incumbent fold, which `-ac` alone performs.
    pub fn filter(&self) -> Option<String> {
        let pan = match self {
            Self::RequiresLayoutMeasurement { .. } => return None,
            Self::LoRo51 => {
                "pan=stereo|FL=FL+0.707*FC+0.707*SL+0.707*BL|FR=FR+0.707*FC+0.707*SR+0.707*BR"
            }
            Self::LoRo71 => "pan=stereo|FL=FL+0.707*FC+0.5*SL+0.5*BL|FR=FR+0.707*FC+0.5*SR+0.5*BR",
            Self::LimitedDefault { .. } => {
                return Some(format!(
                    "aformat=sample_fmts=fltp:channel_layouts=stereo,{DOWNMIX_LIMIT}"
                ))
            }
        };
        Some(format!("aformat=sample_fmts=fltp,{pan},{DOWNMIX_LIMIT}"))
    }

    fn valid(&self) -> bool {
        match self {
            Self::RequiresLayoutMeasurement { source_channels }
            | Self::LimitedDefault { source_channels } => *source_channels > 0,
            Self::LoRo51 | Self::LoRo71 => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AudioAction {
    None,
    Copy {
        codec: String,
        channels: u8,
    },
    Encode {
        codec: String,
        channels: u8,
        #[serde(skip_serializing_if = "Option::is_none")]
        layout: Option<String>,
        bitrate_kbps: u32,
        sample_rate: u32,
    },
}

/// The audio bytes a playback decision intends to deliver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct AudioDelivery {
    pub action: AudioAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downmix: Option<DownmixMatrix>,
    pub reason: String,
    /// The audio stream (ffmpeg `a:N` index) whose bytes this delivery
    /// carries when it is not the selected one: a companion proven to be the
    /// same program (brief 3.2), such as the AC-3 an HDMV TrueHD stream
    /// interleaves. Absent means the selected stream, which keeps every
    /// delivery made before the field existed byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_index: Option<i64>,
}

impl AudioDelivery {
    /// Shared by the reserved response and the verified split attachment.
    /// The worker must check the latter before publishing the former.
    pub fn encoded_companion(stream: &AudioStream, selected: i64) -> Option<Self> {
        let sibling = stream.index != selected;
        Some(AudioDelivery {
            source_index: sibling.then_some(stream.index),
            action: AudioAction::Copy {
                codec: stream.codec.clone(),
                channels: u8::try_from(stream.channels?).ok()?,
            },
            downmix: None,
            reason: if sibling {
                "verified same-program companion copied on the encoded video timeline"
            } else {
                "verified source packets on the encoded video timeline"
            }
            .into(),
        })
    }

    /// At a discontinuity the encoder and bitrate may change. Keep the
    /// decoder clock and source profile in addition to the master contract.
    pub fn splice_compatible(
        incumbent: Option<&Self>,
        current: Option<i64>,
        successor: Option<&Self>,
        next: Option<i64>,
        streams: &[AudioStream],
    ) -> bool {
        let identity = |delivery: Option<&Self>, selected| {
            let audio = delivery?;
            let (codec, count, objects) = audio.presentation_identity_in(streams, selected)?;
            let (rate, profile, unclassified) = match &audio.action {
                AudioAction::None => return None,
                AudioAction::Encode { sample_rate, .. } => {
                    (Some(i64::from(*sample_rate)), String::new(), None)
                }
                AudioAction::Copy { .. } => {
                    let track = match audio.delivered_index(selected) {
                        Some(index) => streams.iter().find(|t| t.index == index),
                        None => streams.first(),
                    };
                    let profile = track
                        .and_then(|t| t.profile.as_deref())
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase();
                    // Missing AAC profile is not evidence of LC. It can
                    // match another copy of this exact stream only.
                    let unclassified = (codec == "aac" && profile.is_empty())
                        .then(|| track.map(|stream| stream.index));
                    let profile = match (codec, profile.as_str()) {
                        ("aac", "lc" | "aac lc")
                        | ("ac3", "ac-3" | "dolby digital")
                        | ("eac3", "e-ac-3" | "dolby digital plus") => String::new(),
                        _ => profile,
                    };
                    (track.and_then(|t| t.sample_rate), profile, unclassified)
                }
            };
            Some((
                codec.to_owned(),
                count,
                objects,
                rate,
                profile,
                unclassified,
            ))
        };
        identity(incumbent, current) == identity(successor, next)
    }

    /// Requested capacities retained by this delivery's variable fields.
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self.reason.capacity();
        match &self.action {
            AudioAction::None => {}
            AudioAction::Copy { codec, .. } => {
                bytes = bytes.checked_add(codec.capacity())?;
            }
            AudioAction::Encode { codec, layout, .. } => {
                bytes = bytes.checked_add(codec.capacity())?;
                if let Some(layout) = layout {
                    bytes = bytes.checked_add(layout.capacity())?;
                }
            }
        }
        Some(bytes)
    }

    pub fn parse_encoded_snapshot(snapshot: &str) -> Option<Self> {
        let audio: Self = serde_json::from_str(snapshot).ok()?;
        audio.is_encoded_vod_compatible().then_some(audio)
    }

    pub fn is_encoded_vod_compatible(&self) -> bool {
        self.valid_snapshot()
            && (matches!(&self.action, AudioAction::None)
                || matches!(&self.action, AudioAction::Encode { codec, .. } if codec == "aac"))
    }
    pub fn transcodes(&self) -> bool {
        matches!(self.action, AudioAction::Encode { .. })
    }

    /// Whether this delivery encodes to a lossy codec (the ranks below a
    /// same-program companion copy).
    pub fn is_lossy_encode(&self) -> bool {
        matches!(&self.action, AudioAction::Encode { codec, .. }
            if !is_lossless_codec(codec) && codec != OBJECT_RENDER_CODEC)
    }

    /// Whether this delivery is the object render: its PCM is produced by
    /// `plurx-object-render` from the source's objects, not by FFmpeg from
    /// the source's decoded bed, so the producer feeds it as its own input.
    pub fn is_object_render(&self) -> bool {
        matches!(&self.action, AudioAction::Encode { codec, layout, .. }
            if codec == OBJECT_RENDER_CODEC && layout.as_deref() == Some(OBJECT_RENDER_LAYOUT))
    }

    /// Canonical byte semantics, excluding the explanatory reason. This is
    /// shared by cache identity, durable snapshots and handoff comparison.
    pub fn byte_identity(&self) -> String {
        match self.source_index {
            None => serde_json::to_string(&(&self.action, self.downmix)),
            Some(index) => serde_json::to_string(&(&self.action, self.downmix, index)),
        }
        .expect("audio delivery contains only serializable values")
    }

    /// The `a:N` index whose bytes are delivered: the proven companion this
    /// delivery names, else the selected stream.
    pub fn delivered_index(&self, selected: Option<i64>) -> Option<i64> {
        self.source_index.or(selected)
    }

    /// Whether two deliveries write the same bytes. The reason explains a
    /// decision and may be reworded between releases; it never decides
    /// whether a stored delivery still matches a fresh one.
    pub fn same_bytes(&self, other: &Self) -> bool {
        self.action == other.action
            && self.downmix == other.downmix
            && self.source_index == other.source_index
    }

    /// [`Self::same_bytes`] for optional deliveries: both absent, or both
    /// present and byte-identical.
    pub fn same_bytes_opt(a: Option<&Self>, b: Option<&Self>) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same_bytes(b),
            _ => false,
        }
    }

    /// Codec whose muxed copy has an explicit fMP4 sample-entry contract.
    pub fn muxed_fmp4_copy_codec(&self) -> Option<&str> {
        match &self.action {
            AudioAction::Copy { codec, .. } if matches!(codec.as_str(), "truehd" | "dts") => {
                Some(codec)
            }
            _ => None,
        }
    }

    /// What a client's audio decoder is configured for: codec and channel
    /// count. A prepared quality handoff splices at a discontinuity, so the
    /// encoder's bitrate, copy-versus-encode and sample rate may change there,
    /// but the decoder configuration the incumbent's playlist advertised must
    /// not. `None` is a silent delivery.
    pub fn presentation_identity(&self) -> Option<(&str, u8)> {
        match &self.action {
            AudioAction::None => None,
            AudioAction::Copy { codec, channels }
            | AudioAction::Encode {
                codec, channels, ..
            } => Some((codec.as_str(), *channels)),
        }
    }

    /// Whether this delivery carries object audio (Dolby Atmos, DTS:X),
    /// derived from the delivered stream's probe facts like
    /// [`AudioStream::object_audio`] (brief 3.3, F-8): a copy keeps its
    /// stream's objects and an encode never has any. An unknown profile
    /// counts as none, which keeps every catalog row that predates the fact
    /// on its earlier answer.
    pub fn carries_objects(&self, streams: &[AudioStream], selected: Option<i64>) -> bool {
        if !matches!(self.action, AudioAction::Copy { .. }) {
            return false;
        }
        // The same selection the resolver makes: the named stream, else the
        // first one.
        let delivered = self
            .delivered_index(selected)
            .and_then(|index| streams.iter().find(|stream| stream.index == index))
            .or_else(|| streams.first());
        delivered
            .and_then(AudioStream::object_audio)
            .is_some_and(|objects| objects != crate::domain::ObjectAudio::None)
    }

    /// [`Self::presentation_identity`] plus the object contract. E-AC-3 JOC
    /// and a plain E-AC-3 encode share a codec and a bed channel count, but a
    /// prepared successor that switches between them at a splice would drop
    /// (or invent) the Atmos objects the incumbent's master advertised.
    pub fn presentation_identity_in(
        &self,
        streams: &[AudioStream],
        selected: Option<i64>,
    ) -> Option<(&str, u8, bool)> {
        self.presentation_identity()
            .map(|(codec, channels)| (codec, channels, self.carries_objects(streams, selected)))
    }

    pub fn bitrate_kbps(&self) -> Option<u32> {
        match self.action {
            AudioAction::None => Some(0),
            AudioAction::Encode { bitrate_kbps, .. } => Some(bitrate_kbps),
            AudioAction::Copy { .. } => None,
        }
    }

    /// Copied source bitrate is not probed per track. Use the established
    /// copy-plan headroom estimate, never label it a measured source bitrate.
    pub fn budget_kbps(&self) -> u32 {
        self.bitrate_kbps().unwrap_or(640)
    }

    /// The measured downmix's filter chain, if this delivery folds channels
    /// with one. Callers join it into the single audio `-af` they emit.
    pub fn downmix_filter(&self) -> Option<String> {
        self.downmix.as_ref().and_then(DownmixMatrix::filter)
    }

    pub fn codec(&self) -> Option<&str> {
        match &self.action {
            AudioAction::None => None,
            AudioAction::Copy { codec, .. } | AudioAction::Encode { codec, .. } => Some(codec),
        }
    }

    /// A durable snapshot is server-authored, but storage corruption must not
    /// become arbitrary FFmpeg argv on a later owner. Unmeasured matrices
    /// deliberately remain a requirement; they supply no filter expression.
    pub fn valid_snapshot(&self) -> bool {
        let valid = match &self.action {
            AudioAction::None => self.downmix.is_none(),
            AudioAction::Copy { codec, channels } => {
                !codec.is_empty()
                    && codec.len() <= 64
                    && !codec.chars().any(char::is_control)
                    && *channels > 0
                    && self.downmix.is_none()
            }
            AudioAction::Encode {
                codec,
                channels,
                layout,
                bitrate_kbps,
                sample_rate,
            } if codec == OBJECT_RENDER_CODEC => {
                *channels == OBJECT_RENDER_CHANNELS
                    && *sample_rate == OBJECT_RENDER_SAMPLE_RATE
                    && *bitrate_kbps
                        == lossless_budget_kbps(OBJECT_RENDER_CHANNELS, OBJECT_RENDER_SAMPLE_RATE)
                    && layout.as_deref() == Some(OBJECT_RENDER_LAYOUT)
                    && self.downmix.is_none()
            }
            AudioAction::Encode {
                codec,
                channels,
                layout,
                bitrate_kbps,
                sample_rate,
            } if is_lossless_codec(codec) => {
                (1..=8).contains(channels)
                    && LOSSLESS_SAMPLE_RATES.contains(sample_rate)
                    && *bitrate_kbps == lossless_budget_kbps(*channels, *sample_rate)
                    && layout
                        .as_deref()
                        .is_some_and(|l| lossless_layout(codec, *channels, l))
                    && self.downmix.is_none()
            }
            AudioAction::Encode {
                codec,
                channels,
                layout,
                bitrate_kbps,
                sample_rate,
            } => {
                matches!(codec.as_str(), "aac" | "ac3" | "eac3")
                    && *channels > 0
                    && (1..=1536).contains(bitrate_kbps)
                    && *sample_rate == AUDIO_SAMPLE_RATE
                    && (layout.is_none() || (*channels == 6 && layout.as_deref() == Some("5.1")))
            }
        };
        valid
            && self.reason.len() <= 256
            // A companion is delivered only as a copy of its own bytes. A
            // stored companion is re-proven by comparing it with a fresh
            // decision over the current probe, never trusted on its own.
            && self.source_index.is_none_or(|index| {
                index >= 0 && matches!(&self.action, AudioAction::Copy { .. })
            })
            && self.downmix.is_none_or(|matrix| {
                matrix.valid()
                    && match matrix {
                        // A measured matrix is a stereo fold, never a label
                        // on some other output shape.
                        DownmixMatrix::RequiresLayoutMeasurement { .. } => true,
                        _ => matches!(&self.action, AudioAction::Encode { channels: 2, .. }),
                    }
            })
    }
}

/// The program-level audio decision (brief 3.2): the selected stream as
/// [`resolve_audio`] decides it, unless a proven companion
/// can preserve Atmos across an encode or avoid a lossy encode.
///
/// A companion is proven one of two ways: it shares the selected stream's
/// container stream id, which a demuxer gives two streams only when it split
/// one elementary stream (an HDMV TrueHD stream and its interleaved AC-3), or
/// a recorded equivalence measured the two tracks' centre channels as one
/// program within a lag a copy can carry
/// ([`crate::scan::audio_equivalence`]). Same language, role or duration
/// never proves the same program, and a track marked as commentary or audio
/// description never is a companion. Clients without the versioned claim
/// keep the selected stream's answer exactly.
///
/// `source` is the selected stream as the caller looked it up in `streams`
/// (the file's audio streams), exactly as it would pass it to
/// [`resolve_audio`]; `equivalence` is the file's
/// [`crate::domain::MediaFile::audio_equivalence`].
pub fn resolve_program_audio(
    streams: &[AudioStream],
    equivalence: &[AudioEquivalence],
    source: Option<&AudioStream>,
    profile: &DeviceProfile,
    route: AudioRoute,
    audio_offset_ms: i64,
) -> AudioDelivery {
    let delivery = resolve_audio(source, profile, route, audio_offset_ms);
    let Some(source) = source else {
        return delivery;
    };
    if matches!(route, AudioRoute::SplitAudio | AudioRoute::EncodedVod) {
        return delivery;
    }
    rank_program_audio(
        delivery,
        same_program_companions(streams, equivalence, source),
        source,
        profile,
        route,
        audio_offset_ms,
    )
}

/// The encoded video keeps its selected AAC fallback. Only the independent
/// split child can seal a different source index after packet verification.
pub fn encoded_copy_index(
    file: &crate::domain::MediaFile,
    selected: i64,
    profile: &DeviceProfile,
    offset_ms: i64,
) -> Option<i64> {
    let stream = file.audio_streams.iter().find(|s| s.index == selected)?;
    // A decoder may accept more clocks than the indexed writer. An
    // unwritable first choice must not hide a proven, writable sibling.
    let companions = same_program_companions(&file.audio_streams, &file.audio_equivalence, stream)
        .filter(|candidate| encoded_copy_format(candidate));
    let selected_route = if encoded_copy_format(stream) {
        AudioRoute::SplitAudio
    } else {
        AudioRoute::EncodedVod
    };
    let delivery = rank_program_audio(
        resolve_audio(Some(stream), profile, selected_route, offset_ms),
        companions,
        stream,
        profile,
        AudioRoute::SplitAudio,
        offset_ms,
    );
    matches!(delivery.action, AudioAction::Copy { .. })
        .then_some(delivery.source_index.unwrap_or(selected))
}

fn encoded_copy_format(stream: &AudioStream) -> bool {
    let Some(channels) = stream.channels.and_then(|n| u16::try_from(n).ok()) else {
        return false;
    };
    let Some(rate) = stream.sample_rate.and_then(|n| u32::try_from(n).ok()) else {
        return false;
    };
    crate::transcode::VodSourceAudio::supports_format(&stream.codec, channels, rate)
}

fn rank_program_audio<'a>(
    delivery: AudioDelivery,
    companions: impl Iterator<Item = &'a AudioStream>,
    source: &AudioStream,
    profile: &DeviceProfile,
    route: AudioRoute,
    audio_offset_ms: i64,
) -> AudioDelivery {
    if !profile.audio_sink_version_claimed() || !delivery.transcodes() || audio_offset_ms != 0 {
        return delivery;
    }
    rank_companions(companions, source, profile, route, delivery)
}

fn rank_companions<'a>(
    companions: impl Iterator<Item = &'a AudioStream>,
    source: &AudioStream,
    profile: &DeviceProfile,
    route: AudioRoute,
    delivery: AudioDelivery,
) -> AudioDelivery {
    // Only a known Atmos source and a renderer for JOC can outrank a
    // lossless bed. The ordinary copy check still has to admit the exact
    // companion on this carrier (including a matching detailed path).
    let prefer_joc = source.object_audio() == Some(ObjectAudio::TruehdAtmos)
        && profile
            .audio_sink_claims
            .get("eac3")
            .and_then(|sink| sink.evidence)
            .is_some_and(|evidence| evidence.objects);
    let mut fallback = None;
    for companion in companions {
        let preserves_atmos = prefer_joc && companion.object_audio() == Some(ObjectAudio::Eac3Joc);
        if !preserves_atmos && (fallback.is_some() || !delivery.is_lossy_encode()) {
            continue;
        }
        let copied = resolve_audio(Some(companion), profile, route, 0);
        if !matches!(copied.action, AudioAction::Copy { .. }) {
            continue;
        }
        let proof = if preserves_atmos {
            "its same-program E-AC-3 JOC copy preserves Atmos"
        } else if companion.stream_id.is_some() && companion.stream_id == source.stream_id {
            "its same-program companion is copied"
        } else {
            "its measured same-program track is copied"
        };
        let candidate = AudioDelivery {
            reason: format!(
                "{} (the selected {} would encode: {})",
                proof,
                source.codec.trim().to_ascii_lowercase(),
                delivery.reason
            )
            .chars()
            .take(256)
            .collect(),
            source_index: Some(companion.index),
            ..copied
        };
        if preserves_atmos || !prefer_joc {
            return candidate;
        }
        fallback = Some(candidate);
    }
    fallback.unwrap_or(delivery)
}

/// Streams proven to carry the same program as `selected`, in source order.
fn same_program_companions<'a>(
    streams: &'a [AudioStream],
    equivalence: &'a [AudioEquivalence],
    selected: &'a AudioStream,
) -> impl Iterator<Item = &'a AudioStream> + 'a {
    let id = selected.stream_id.as_deref();
    let measured = move |stream: &AudioStream| {
        equivalence
            .iter()
            .any(|pair| pair.copy_for(selected.index) == Some(stream.index))
    };
    streams.iter().filter(move |stream| {
        stream.index != selected.index
            && ((id.is_some() && stream.stream_id.as_deref() == id) || measured(stream))
            && !stream.commentary
            && !stream.descriptions
            && !selected.commentary
            && !selected.descriptions
    })
}

fn channels(stream: &AudioStream) -> u8 {
    stream
        .channels
        .and_then(|channels| u8::try_from(channels).ok())
        .filter(|channels| *channels > 0)
        .unwrap_or(2)
}

/// Whether the copy pipe can carry this audio codec unchanged in fMP4: the
/// rolling route's own table. A recipe built without a playback decision
/// (a recovered copy-index demand) encodes anything this refuses, as
/// playback's default does, rather than ask the muxer for a copy it cannot
/// write.
pub fn copy_pipe_admits_audio(codec: &str) -> bool {
    route_admits_copy(AudioRoute::RollingHls, codec)
}

/// Whether the route's packager carries `codec` for every client that can
/// reproduce it. Sample-entry cells need the client's own claim and are
/// admitted by the muxed and split claims, never here.
fn route_admits_copy(route: AudioRoute, codec: &str) -> bool {
    carriage(route.packager(), codec) == Carriage::Carried
}

fn encoded(
    codec: &'static str,
    channels: u8,
    bitrate_kbps: u32,
    source: &AudioStream,
    reason: &'static str,
) -> AudioDelivery {
    let source_channels = self::channels(source);
    AudioDelivery {
        source_index: None,
        action: AudioAction::Encode {
            codec: codec.to_owned(),
            channels,
            layout: (channels == 6).then(|| "5.1".to_owned()),
            bitrate_kbps,
            sample_rate: AUDIO_SAMPLE_RATE,
        },
        downmix: (channels < source_channels).then(|| {
            if channels == 2 {
                DownmixMatrix::stereo_for(source_channels, source.channel_layout.as_deref())
            } else {
                DownmixMatrix::RequiresLayoutMeasurement { source_channels }
            }
        }),
        reason: reason.to_owned(),
    }
}

/// Resolve audio without consulting the video rung.
///
/// An empty sink map is the legacy contract: compatible copy/remux audio is
/// preserved, while a full video transcode remains stereo AAC at 160 kbit/s.
/// That distinction is intentional. Treating an absent sink claim as a new
/// two-channel refusal would downmix existing direct plays before any client
/// had learned to report its route.
/// A direct play serves the source file byte for byte, so the selected
/// stream reaches the client untouched whatever a remux route would admit.
pub fn direct_play_audio(source: Option<&AudioStream>) -> AudioDelivery {
    let Some(source) = source else {
        return AudioDelivery {
            source_index: None,
            action: AudioAction::None,
            downmix: None,
            reason: "source has no audio stream".to_owned(),
        };
    };
    AudioDelivery {
        source_index: None,
        action: AudioAction::Copy {
            codec: source.codec.trim().to_ascii_lowercase(),
            channels: channels(source),
        },
        downmix: None,
        reason: "direct play serves the source file unchanged".to_owned(),
    }
}

pub fn resolve_audio(
    source: Option<&AudioStream>,
    profile: &DeviceProfile,
    route: AudioRoute,
    audio_offset_ms: i64,
) -> AudioDelivery {
    let Some(source) = source else {
        return AudioDelivery {
            source_index: None,
            action: AudioAction::None,
            downmix: None,
            reason: "source has no audio stream".to_owned(),
        };
    };
    let codec = source.codec.trim().to_ascii_lowercase();
    let source_channels = channels(source);
    let explicit_sink = profile.audio_sink_claims.get(&codec);
    let legacy_claim = profile.max_audio_channels.is_empty();
    let codec_allowed = profile
        .audio_codecs
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(&codec));
    // A sink's `max_channels` describes what the client's route reproduces. A
    // client that decodes the codec itself mixes any decodable layout down
    // and resamples any rate for its own output — exactly what it does with
    // a direct play — so the route's channel count and rate only have to fit
    // when the bitstream is passed through undecoded to a receiver. A
    // decoder is bound only by the decode ceiling it states, if any. A codec
    // the claim does not mention keeps the legacy answer.
    let decodes = profile.claimed_audio_decoders.contains(&codec);
    // A sink that lists no rates is only a channel ceiling (the flat
    // `achannels` form): it carries no route evidence and authorizes no copy.
    let detailed = explicit_sink.filter(|s| s.limits.is_some());
    let path = detailed.and_then(|s| s.source_path(source));
    let sink_admits = explicit_sink.is_some_and(|sink| {
        if detailed.is_some() {
            return path.is_some();
        }
        ((sink.evidence.is_some() || !sink.sample_rates_hz.is_empty())
            && decodes
            && sink.decoder_takes(source_channels))
            || (sink.passthrough
                && sink.generic_receiver_accepts(source)
                && source_channels <= sink.max_channels
                && source.sample_rate.is_some_and(|rate| {
                    u32::try_from(rate)
                        .ok()
                        .is_some_and(|rate| sink.sample_rates_hz.contains(&rate))
                }))
    });
    let legacy_codec = legacy_claim || explicit_sink.is_none();
    let qualified_muxed_copy = matches!(route, AudioRoute::MuxedFmp4Copy(claim) if claim.matches(source) && (if detailed.is_some() { path.is_some() && claim.format.is_some() } else { claim.format.is_none() }));
    let normal_copy = route_admits_copy(route, &codec)
        && (sink_admits
            || (legacy_codec
                && codec_allowed
                && matches!(
                    route,
                    AudioRoute::Progressive | AudioRoute::MuxedFmp4Copy(_)
                )));
    let copy_admitted = audio_offset_ms == 0 && (qualified_muxed_copy || normal_copy);
    if copy_admitted {
        return AudioDelivery {
            source_index: None,
            action: AudioAction::Copy {
                codec,
                channels: source_channels,
            },
            downmix: None,
            reason: match path {
                Some(PathKind::Passthrough) => {
                    "receiver passthrough accepts the selected profile, layout and rate"
                }
                Some(PathKind::Offload) => {
                    "hardware offload accepts the selected profile, layout and rate"
                }
                Some(PathKind::Decode) => {
                    "local decode accepts the selected profile, layout and rate"
                }
                None => "selected audio is compatible with the current sink and route",
            }
            .to_owned(),
        };
    }
    // The client could take the source as it is, but this delivery cannot
    // carry it: say which constraint excluded the copy.
    let reproducible = sink_admits || (legacy_codec && codec_allowed);
    let excluded_by = if qualified_muxed_copy {
        None
    } else if !reproducible {
        explicit_sink
            .and_then(|sink| sink.rejection(source))
            .map(str::to_owned)
    } else if audio_offset_ms != 0 {
        Some("the sync offset is applied by encoding".to_owned())
    } else {
        super::carrier::refusal_reason(route.packager(), &codec)
    };
    let mut delivery = encoded_fallback(source, profile, route, source_channels, legacy_claim);
    if let Some(excluded_by) = excluded_by {
        delivery.reason = format!("{excluded_by}; {}", delivery.reason);
    }
    delivery
}

/// The encode chosen once the source cannot be copied.
fn encoded_fallback(
    source: &AudioStream,
    profile: &DeviceProfile,
    route: AudioRoute,
    source_channels: u8,
    legacy_claim: bool,
) -> AudioDelivery {
    // Until a client supplies a sink claim, reproduce the two existing encode
    // paths exactly: full video transcodes use stereo AAC 160 kbit/s; a
    // copy-video remux converts six channels to AAC 5.1 at 320 kbit/s and
    // otherwise retains the source channel count at 256 kbit/s.
    if legacy_claim {
        return match route {
            AudioRoute::Progressive | AudioRoute::MuxedFmp4Copy(_) if source_channels == 6 => {
                encoded("aac", 6, 320, source, "legacy copy-video audio conversion")
            }
            AudioRoute::Progressive | AudioRoute::MuxedFmp4Copy(_) => encoded(
                "aac",
                source_channels,
                256,
                source,
                "legacy copy-video audio conversion",
            ),
            AudioRoute::RollingHls | AudioRoute::SplitAudio | AudioRoute::EncodedVod => {
                encoded("aac", 2, 160, source, "legacy transcode audio default")
            }
        };
    }

    // Ranked fallback (brief 3.2), for versioned claims only. An object
    // program the client cannot take as it is keeps its heights as a 7.1.4
    // render before it is folded to its bed.
    if let Some(render) = object_render(
        source,
        profile,
        route,
        super::carrier::carries_object_render,
    ) {
        return render;
    }

    // A lossless
    // source the client cannot take as it is keeps every sample as FLAC or
    // ALAC at its own layout before any lossy encode is considered.
    if let Some(lossless) = lossless_at_layout(
        source,
        profile,
        route,
        source_channels,
        super::carrier::carries_lossless_encode,
    ) {
        return lossless;
    }

    if route != AudioRoute::EncodedVod {
        // What the route itself reproduces as 5.1 comes first; a decoder
        // that folds 5.1 to a smaller output takes these only when nothing
        // on the route plays them as surround.
        for by_route in [true, false] {
            if output_admitted(profile, "eac3", 6, source_channels.min(6), by_route) {
                return encoded(
                    "eac3",
                    source_channels.min(6),
                    if source_channels.min(6) == 6 {
                        640
                    } else {
                        384
                    },
                    source,
                    "current sink admits E-AC-3",
                );
            }
            if output_admitted(profile, "ac3", 6, source_channels.min(6), by_route) {
                return encoded(
                    "ac3",
                    source_channels.min(6),
                    640,
                    source,
                    "current sink admits AC-3",
                );
            }
        }
    }

    let sink_channels = if let Some(sink) = profile
        .audio_sink_claims
        .get("aac")
        .filter(|s| s.limits.is_some())
    {
        (1..=source_channels.min(6))
            .rev()
            .find(|n| sink.admits_encoded(*n, AUDIO_SAMPLE_RATE))
            .unwrap_or(2)
    } else if output_admitted(profile, "aac", 1, 1, false) {
        profile
            .audio_sink_claims
            .get("aac")
            .map_or(2, AudioSink::channel_ceiling)
            .min(6)
    } else {
        2
    };
    let output_channels = source_channels.min(sink_channels).max(1);
    encoded(
        "aac",
        output_channels,
        if output_channels == 6 { 320 } else { 160 },
        source,
        if route == AudioRoute::EncodedVod {
            "encoded VOD keeps the film-global AAC lattice"
        } else {
            "AAC fallback for the current sink"
        },
    )
}

/// The object render's output (`plurx-object-render`): 24-bit PCM at 7.1.4,
/// 48 kHz, in FFmpeg's channel order. A delivery is an object render exactly
/// when it encodes to this codec at this layout ([`AudioDelivery::is_object_render`]).
pub const OBJECT_RENDER_CODEC: &str = "pcm_s24le";
pub const OBJECT_RENDER_LAYOUT: &str = "7.1.4";
pub const OBJECT_RENDER_CHANNELS: u8 = 12;
pub const OBJECT_RENDER_SAMPLE_RATE: u32 = 48_000;

/// Rank 2b of the ranked fallback (docs/streaming/AUDIO-TRANSPORT-PARITY-PLAN.md
/// §3.2): a TrueHD Atmos program rendered from its objects to 7.1.4 channel
/// PCM. It sits below every form that keeps the objects themselves (copy, a
/// JOC companion) and above the lossless bed, because heights outrank the
/// folded 7.1 bed. The output is channels, not objects, so the delivery never
/// claims to carry objects and is never labelled Atmos.
///
/// It needs, like the lossless rank, both halves of its qualification: the
/// player's declared `object_render_layouts` on a decoded `pcm_s24le` sink,
/// and the server's `qualified` carrier cell. The sink must also decode 12
/// channels and its route must take at least 12: a route that folds to 7.1 or
/// fewer would lose the heights the render exists for, so it keeps the
/// lossless bed instead. Safari on macOS claims 12 on any output of 8 or more:
/// it cannot tell a display with heights from a plain 7.1 output, where macOS
/// folds them (`browserHeightSinks`).
fn object_render(
    source: &AudioStream,
    profile: &DeviceProfile,
    route: AudioRoute,
    qualified: impl Fn(Packager, &str, &str, u32) -> bool,
) -> Option<AudioDelivery> {
    if source.codec != "truehd"
        || source.object_audio() != Some(ObjectAudio::TruehdAtmos)
        || source.sample_rate != Some(i64::from(OBJECT_RENDER_SAMPLE_RATE))
    {
        return None;
    }
    let sink = profile.audio_sink_claims.get(OBJECT_RENDER_CODEC)?;
    let evidence = sink.evidence?;
    (evidence
        .object_render_layouts
        .contains(OBJECT_RENDER_LAYOUT)
        && sink
            .decode_channels()
            .is_some_and(|ceiling| ceiling >= OBJECT_RENDER_CHANNELS)
        && sink.max_channels >= OBJECT_RENDER_CHANNELS
        && sink.sample_rates_hz.contains(&OBJECT_RENDER_SAMPLE_RATE)
        && qualified(
            route.packager(),
            OBJECT_RENDER_CODEC,
            OBJECT_RENDER_LAYOUT,
            OBJECT_RENDER_SAMPLE_RATE,
        ))
    .then(|| AudioDelivery {
        source_index: None,
        action: AudioAction::Encode {
            codec: OBJECT_RENDER_CODEC.to_owned(),
            channels: OBJECT_RENDER_CHANNELS,
            layout: Some(OBJECT_RENDER_LAYOUT.to_owned()),
            bitrate_kbps: lossless_budget_kbps(OBJECT_RENDER_CHANNELS, OBJECT_RENDER_SAMPLE_RATE),
            sample_rate: OBJECT_RENDER_SAMPLE_RATE,
        },
        downmix: None,
        reason: "7.1.4 PCM (object render) places the source's objects, heights included"
            .to_owned(),
    })
}

/// Lossless re-encode targets, in preference order.
const LOSSLESS_CODECS: [&str; 2] = ["flac", "alac"];

/// Sample rates a lossless re-encode may keep from its source.
const LOSSLESS_SAMPLE_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];

fn is_lossless_codec(codec: &str) -> bool {
    LOSSLESS_CODECS.contains(&codec)
}

/// The writer uses 24-bit integer samples. Until the probe supplies
/// precision, omit codecs that can carry wider or floating point samples.
/// Source copy is independent of this restriction.
fn is_lossless_source(source: &AudioStream) -> bool {
    match source.codec.as_str() {
        "truehd" | "mlp" | "pcm_s16le" | "pcm_s16be" | "pcm_s24le" | "pcm_s24be" => true,
        "dts" => matches!(
            paths::SourceProfile::classify(source),
            Some((paths::SourceProfile::DtsHdMa, _))
        ),
        _ => false,
    }
}

/// FFmpeg can silently substitute 7.1(wide) for ALAC 7.1 when only
/// given a channel count. FLAC in MP4 also maps back 5.1 to side 5.1.
/// Allow only explicit speaker maps the writer can preserve.
pub(super) fn lossless_layout(codec: &str, channels: u8, layout: &str) -> bool {
    matches!(
        (codec, channels, layout),
        ("flac" | "alac", 1, "mono")
            | ("flac" | "alac", 2, "stereo")
            | ("alac", 6, "5.1")
            | ("flac", 6, "5.1(side)")
            | ("flac", 8, "7.1")
    )
}

/// Planning budget based on the uncompressed 24-bit rate.
fn lossless_budget_kbps(channels: u8, sample_rate: u32) -> u32 {
    u32::from(channels) * sample_rate * 24 / 1000
}

/// Rank 3 of the ranked fallback: FLAC or ALAC at the source's own channel
/// count and rate, for a client whose versioned claim says it decodes that
/// codec at that channel count (its decode ceiling, not its output's) and
/// rate, on a packager `qualified` to carry the encoded stream. The
/// qualification is its own receipt (`carrier::LOSSLESS_ENCODE_CELLS`), not
/// the copy table: carrying a FLAC *source* unchanged and carrying the
/// server's own FLAC encode are separate claims about separate bytes, and
/// qualifying one must not admit the other.
fn lossless_at_layout(
    source: &AudioStream,
    profile: &DeviceProfile,
    route: AudioRoute,
    source_channels: u8,
    qualified: impl Fn(Packager, &str, &str, u32) -> bool,
) -> Option<AudioDelivery> {
    let layout = source.channel_layout.as_deref()?;
    if !is_lossless_source(source) || source.channels != Some(i64::from(source_channels)) {
        return None;
    }
    let rate = source
        .sample_rate
        .and_then(|rate| u32::try_from(rate).ok())
        .filter(|rate| LOSSLESS_SAMPLE_RATES.contains(rate))?;
    LOSSLESS_CODECS.iter().find_map(|codec| {
        let sink = profile.audio_sink_claims.get(*codec)?;
        let input = if sink.limits.is_some() {
            sink.lossless_path(source, rate)
        } else {
            sink.decode_channels()
                .is_some_and(|ceiling| ceiling >= source_channels)
                && sink.sample_rates_hz.contains(&rate)
        };
        (input
            && (sink.max_channels >= source_channels
                || !receiver_outreaches(profile.audio_sink_claims.values(), sink.max_channels))
            && lossless_layout(codec, source_channels, layout)
            && sink
                .evidence
                .is_some_and(|evidence| evidence.lossless_encode_layouts.contains(layout))
            && qualified(route.packager(), codec, layout, rate))
        .then(|| AudioDelivery {
            source_index: None,
            action: AudioAction::Encode {
                codec: (*codec).to_owned(),
                channels: source_channels,
                layout: Some(layout.to_owned()),
                bitrate_kbps: lossless_budget_kbps(source_channels, rate),
                sample_rate: rate,
            },
            downmix: None,
            reason: if source.object_audio().is_some_and(|o| o != ObjectAudio::None) {
                format!(
                    "lossless {codec} keeps the source's {source_channels}-channel bed at {rate} Hz; \
                     its objects are not carried"
                )
            } else {
                format!("lossless {codec} keeps the source's {source_channels} channels at {rate} Hz")
            },
        })
    })
}

/// Whether the server may encode to `codec` at `minimum_channels` for this
/// client. `by_route` asks whether the output route reproduces that many
/// channels (`max_channels`); otherwise the decoder's ceiling also counts,
/// for a client that decodes the layout and folds it to its output.
fn output_admitted(
    profile: &DeviceProfile,
    codec: &str,
    minimum_channels: u8,
    encoded_channels: u8,
    by_route: bool,
) -> bool {
    profile.audio_sink_claims.get(codec).is_some_and(|sink| {
        if sink.limits.is_some() {
            return (!by_route || sink.max_channels >= minimum_channels)
                && sink.admits_encoded(encoded_channels, AUDIO_SAMPLE_RATE);
        }
        let ceiling = if by_route {
            sink.max_channels
        } else {
            sink.channel_ceiling()
        };
        ceiling >= minimum_channels
            && sink.sample_rates_hz.contains(&AUDIO_SAMPLE_RATE)
            && (sink.passthrough || profile.claimed_audio_decoders.contains(codec))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::{default_profile, DeviceCaps};

    #[test]
    fn the_canonical_producer_claim_is_a_valid_canonical_snapshot() {
        let claim = canonical_producer_claim();
        assert!(claim.valid_snapshot());
        let caps = DeviceCaps {
            v: DeviceCaps::VERSION,
            audio: claim.decoders.clone(),
            audio_sinks: claim.sinks.clone(),
            ..DeviceCaps::default()
        };
        assert_eq!(
            AudioClaim::from_caps(&caps).expect("valid caps"),
            Some(claim),
            "the producer claim is already in the form a client's caps canonicalize to"
        );
    }

    #[test]
    fn audio_claim_canonicalizes_order_without_inventing_sink_authority() {
        let mut caps = DeviceCaps {
            v: DeviceCaps::VERSION,
            audio: vec!["EAC3".into(), "aac".into(), "AAC".into()],
            audio_sinks: vec![
                AudioSink {
                    limits: None,
                    evidence: None,
                    codec: "EAC3".into(),
                    max_channels: 6,
                    passthrough: true,
                    sample_rates_hz: vec![48_000, 44_100],
                },
                AudioSink {
                    limits: None,
                    evidence: None,
                    codec: "aac".into(),
                    max_channels: 2,
                    passthrough: false,
                    sample_rates_hz: vec![48_000],
                },
            ],
            ..DeviceCaps::default()
        };
        let claim = AudioClaim::from_caps(&caps)
            .expect("valid sinks")
            .expect("explicit claim");
        caps.audio.reverse();
        caps.audio_sinks.reverse();
        caps.audio_sinks[1].sample_rates_hz.reverse();
        assert_eq!(
            AudioClaim::from_caps(&caps).expect("valid reordered sinks"),
            Some(claim.clone())
        );
        assert!(claim.valid_snapshot());
        caps.audio_sinks.clear();
        assert_eq!(
            AudioClaim::from_caps(&caps).expect("empty sinks"),
            None,
            "decoder names alone do not prove a sink"
        );
    }

    #[test]
    fn split_truehd_carriage_requires_an_opt_in_without_changing_legacy_claims() {
        let mut caps = DeviceCaps {
            v: DeviceCaps::VERSION,
            audio: vec!["aac".into(), "truehd".into()],
            audio_sinks: vec![AudioSink {
                limits: None,
                evidence: None,
                codec: "truehd".into(),
                max_channels: 8,
                passthrough: false,
                sample_rates_hz: vec![48_000],
            }],
            ..DeviceCaps::default()
        };
        let legacy = AudioClaim::from_caps(&caps)
            .expect("valid legacy capability")
            .expect("legacy audio claim");
        assert_eq!(legacy.decoders, ["aac"]);
        assert!(serde_json::to_value(&legacy)
            .expect("serialize the legacy claim")
            .get("hls_truehd_sample_entry")
            .is_none());
        caps.hls_truehd_sample_entry = Some("mlpa".into());
        let claimed = AudioClaim::from_caps(&caps)
            .expect("valid split capability")
            .expect("split audio claim");
        assert_eq!(claimed.decoders, legacy.decoders);
        assert_eq!(claimed.hls_truehd_sample_entry.as_deref(), Some("mlpa"));
        caps.hls_audio_sample_entries = vec!["mlpa".into()];
        let muxed = AudioClaim::for_muxed_copy(&caps, Some(&source("truehd", 8)), 0)
            .expect("valid combined capabilities")
            .expect("muxed audio claim");
        assert!(muxed.muxed_copy.is_some());
        assert_eq!(muxed.without_muxed_copy(), Some(claimed));
    }

    #[test]
    fn audio_snapshot_preserves_semantics_without_trusting_filter_text() {
        let mut audio = resolve_audio(
            Some(&source("dts", 6)),
            &claimed(&[("aac", 6)]),
            AudioRoute::EncodedVod,
            0,
        );
        let identity = audio.byte_identity();
        let value = serde_json::to_string(&audio).expect("snapshot");
        assert_eq!(
            AudioDelivery::parse_encoded_snapshot(&value),
            Some(audio.clone())
        );
        audio.reason = "a different explanation".to_owned();
        assert_eq!(identity, audio.byte_identity());
        if let AudioAction::Encode { codec, .. } = &mut audio.action {
            *codec = "eac3".to_owned();
        }
        assert_ne!(identity, audio.byte_identity());
        assert!(
            AudioDelivery::parse_encoded_snapshot(
                &serde_json::to_string(&audio).expect("snapshot")
            )
            .is_none(),
            "encoded VOD retains the AAC lattice"
        );
        if let AudioAction::Encode { layout, .. } = &mut audio.action {
            *layout = Some("5.1,volume=100".to_owned());
        }
        assert!(!audio.valid_snapshot());
    }

    fn source(codec: &str, channels: i64) -> AudioStream {
        AudioStream {
            codec: codec.to_owned(),
            channels: Some(channels),
            sample_rate: Some(i64::from(AUDIO_SAMPLE_RATE)),
            ..AudioStream::default()
        }
    }

    fn claimed(sinks: &[(&str, u8)]) -> DeviceProfile {
        let mut profile = default_profile().clone();
        profile.audio_codecs = sinks.iter().map(|(codec, _)| (*codec).to_owned()).collect();
        profile.max_audio_channels = sinks
            .iter()
            .map(|(codec, channels)| ((*codec).to_owned(), *channels))
            .collect();
        profile.claimed_audio_decoders =
            sinks.iter().map(|(codec, _)| (*codec).to_owned()).collect();
        profile.audio_sink_claims = sinks
            .iter()
            .map(|(codec, channels)| {
                (
                    (*codec).to_owned(),
                    AudioSink {
                        limits: None,
                        evidence: None,
                        codec: (*codec).to_owned(),
                        max_channels: *channels,
                        passthrough: false,
                        sample_rates_hz: vec![AUDIO_SAMPLE_RATE],
                    },
                )
            })
            .collect();
        profile
    }

    #[test]
    fn truehd_five_one_prefers_eac3_on_the_rolling_route() {
        let delivery = resolve_audio(
            Some(&source("truehd", 6)),
            &claimed(&[("eac3", 6), ("aac", 6)]),
            AudioRoute::RollingHls,
            0,
        );
        assert!(matches!(
            delivery.action,
            AudioAction::Encode {
                ref codec,
                channels: 6,
                bitrate_kbps: 640,
                ..
            } if codec == "eac3"
        ));
    }

    #[test]
    fn encoded_vod_keeps_aac_and_the_film_global_sample_rate() {
        let delivery = resolve_audio(
            Some(&source("truehd", 6)),
            &claimed(&[("eac3", 6), ("aac", 6)]),
            AudioRoute::EncodedVod,
            0,
        );
        assert!(matches!(
            delivery.action,
            AudioAction::Encode {
                ref codec,
                channels: 6,
                bitrate_kbps: 320,
                sample_rate: AUDIO_SAMPLE_RATE,
                ref layout,
            } if codec == "aac" && layout.as_deref() == Some("5.1")
        ));
    }

    #[test]
    fn a_decoding_client_copies_five_one_whatever_its_route_and_a_bitstream_must_fit() {
        let source = source("aac", 6);
        let six = resolve_audio(
            Some(&source),
            &claimed(&[("aac", 6)]),
            AudioRoute::RollingHls,
            0,
        );
        assert!(matches!(six.action, AudioAction::Copy { channels: 6, .. }));

        let stereo = resolve_audio(
            Some(&source),
            &claimed(&[("aac", 2)]),
            AudioRoute::RollingHls,
            0,
        );
        // The client decodes AAC itself and mixes it down for its stereo
        // route, as it does on a direct play: copy, no server fold.
        assert!(matches!(
            stereo.action,
            AudioAction::Copy { channels: 6, .. }
        ));

        // A passthrough-only sink (no decoder) must fit the receiver.
        let mut receiver = claimed(&[("eac3", 2)]);
        receiver.claimed_audio_decoders.clear();
        if let Some(sink) = receiver.audio_sink_claims.get_mut("eac3") {
            sink.passthrough = true;
        }
        let bitstream = resolve_audio(
            Some(&super::tests::source("eac3", 6)),
            &receiver,
            AudioRoute::RollingHls,
            0,
        );
        assert!(bitstream.transcodes(), "{bitstream:?}");

        // A codec the client cannot decode is folded by the server. No layout
        // spelling in the facts: the limited default fold, never a matrix
        // guessed from the channel count.
        let dts = resolve_audio(
            Some(&super::tests::source("dts", 6)),
            &claimed(&[("aac", 2)]),
            AudioRoute::RollingHls,
            0,
        );
        assert_eq!(
            dts.downmix,
            Some(DownmixMatrix::LimitedDefault { source_channels: 6 })
        );
    }

    fn laid_out(codec: &str, channels: i64, layout: &str) -> AudioStream {
        AudioStream {
            channel_layout: Some(layout.to_owned()),
            ..source(codec, channels)
        }
    }

    #[test]
    fn stereo_fold_takes_the_named_matrix_only_from_a_matching_layout() {
        let stereo = claimed(&[("aac", 2)]);
        let fold = |stream: AudioStream| {
            resolve_audio(Some(&stream), &stereo, AudioRoute::RollingHls, 0).downmix
        };
        assert_eq!(
            fold(laid_out("dts", 6, "5.1(side)")),
            Some(DownmixMatrix::LoRo51)
        );
        assert_eq!(fold(laid_out("dts", 6, "5.1")), Some(DownmixMatrix::LoRo51));
        assert_eq!(
            fold(laid_out("truehd", 8, "7.1")),
            Some(DownmixMatrix::LoRo71)
        );
        // A spelling whose channel count disagrees is not trusted.
        assert_eq!(
            fold(laid_out("dts", 8, "5.1")),
            Some(DownmixMatrix::LimitedDefault { source_channels: 8 })
        );
        assert_eq!(
            fold(laid_out("ac3", 5, "5.0(side)")),
            Some(DownmixMatrix::LimitedDefault { source_channels: 5 })
        );
        // Stereo sources fold nothing.
        assert_eq!(fold(laid_out("dts", 2, "stereo")), None);
        // The legacy (absent-claim) transcode default folds the same way: it
        // is the path every multichannel title takes today.
        let legacy = resolve_audio(
            Some(&laid_out("truehd", 8, "7.1")),
            default_profile(),
            AudioRoute::EncodedVod,
            0,
        );
        assert_eq!(legacy.downmix, Some(DownmixMatrix::LoRo71));
    }

    #[test]
    fn non_stereo_targets_keep_the_incumbent_fold() {
        let delivery = resolve_audio(
            Some(&laid_out("truehd", 8, "7.1")),
            &claimed(&[("eac3", 6)]),
            AudioRoute::RollingHls,
            0,
        );
        assert_eq!(
            delivery.downmix,
            Some(DownmixMatrix::RequiresLayoutMeasurement { source_channels: 8 })
        );
        assert_eq!(delivery.downmix_filter(), None);
    }

    #[test]
    fn downmix_filters_are_float_matrix_then_minus_four_dbfs_limiter() {
        let limit = "alimiter=limit=0.6309573444801932:level=0:latency=1";
        assert_eq!(
            DownmixMatrix::LoRo51.filter().expect("measured fold"),
            format!("aformat=sample_fmts=fltp,pan=stereo|FL=FL+0.707*FC+0.707*SL+0.707*BL|FR=FR+0.707*FC+0.707*SR+0.707*BR,{limit}")
        );
        assert_eq!(
            DownmixMatrix::LoRo71.filter().expect("measured fold"),
            format!("aformat=sample_fmts=fltp,pan=stereo|FL=FL+0.707*FC+0.5*SL+0.5*BL|FR=FR+0.707*FC+0.5*SR+0.5*BR,{limit}")
        );
        assert_eq!(
            DownmixMatrix::LimitedDefault { source_channels: 6 }
                .filter()
                .expect("measured fold"),
            format!("aformat=sample_fmts=fltp:channel_layouts=stereo,{limit}")
        );
        assert_eq!(
            DownmixMatrix::RequiresLayoutMeasurement { source_channels: 6 }.filter(),
            None
        );
    }

    #[test]
    fn a_measured_matrix_on_a_non_stereo_snapshot_is_refused() {
        let mut delivery = resolve_audio(
            Some(&laid_out("dts", 6, "5.1(side)")),
            &claimed(&[("aac", 2)]),
            AudioRoute::EncodedVod,
            0,
        );
        assert!(delivery.valid_snapshot());
        let snapshot = delivery.byte_identity();
        assert!(snapshot.contains("lo_ro_5_1"), "{snapshot}");
        if let AudioAction::Encode { channels, .. } = &mut delivery.action {
            *channels = 6;
        }
        assert!(!delivery.valid_snapshot());
    }

    #[test]
    fn a_decoding_client_copies_any_rate_and_unmentioned_codecs_keep_the_legacy_copy() {
        let stereo = claimed(&[("aac", 2)]);
        for rate in [Some(22_050), Some(96_000), None] {
            let stream = AudioStream {
                sample_rate: rate,
                ..super::tests::source("aac", 2)
            };
            let delivery = resolve_audio(Some(&stream), &stereo, AudioRoute::RollingHls, 0);
            assert!(
                matches!(delivery.action, AudioAction::Copy { .. }),
                "{rate:?}: {delivery:?}"
            );
        }
        // FLAC is copyable only on the progressive route; with a claim that
        // does not mention it, the legacy codec-list rule still applies.
        let mut flac_listed = claimed(&[("aac", 2)]);
        flac_listed.audio_codecs.push("flac".into());
        let flac = resolve_audio(
            Some(&super::tests::source("flac", 2)),
            &flac_listed,
            AudioRoute::Progressive,
            0,
        );
        assert!(matches!(flac.action, AudioAction::Copy { .. }), "{flac:?}");
        // A passthrough-only sink still needs the exact rate.
        let mut receiver = claimed(&[("eac3", 6)]);
        receiver.claimed_audio_decoders.clear();
        if let Some(sink) = receiver.audio_sink_claims.get_mut("eac3") {
            sink.passthrough = true;
        }
        let stream = AudioStream {
            sample_rate: Some(44_100),
            ..super::tests::source("eac3", 6)
        };
        assert!(resolve_audio(Some(&stream), &receiver, AudioRoute::RollingHls, 0).transcodes());
    }

    #[test]
    fn audio_offset_forces_an_encode() {
        let delivery = resolve_audio(
            Some(&source("aac", 6)),
            &claimed(&[("aac", 6)]),
            AudioRoute::RollingHls,
            25,
        );
        assert!(delivery.transcodes());
    }

    #[test]
    fn absent_sink_claim_preserves_legacy_copy_and_transcode_answers() {
        let profile = default_profile();
        let source = source("aac", 6);
        assert!(matches!(
            resolve_audio(Some(&source), profile, AudioRoute::Progressive, 0).action,
            AudioAction::Copy { channels: 6, .. }
        ));
        assert!(matches!(
            resolve_audio(Some(&source), profile, AudioRoute::RollingHls, 0).action,
            AudioAction::Encode {
                channels: 2,
                bitrate_kbps: 160,
                ..
            }
        ));
    }

    /// Parity (AC-1): for one soundtrack and one claim, every route whose
    /// packager carries the codec delivers the same copy, and every route that
    /// refuses it has a carrier-table reason. The routes differ only where the
    /// table says their packagers differ.
    #[test]
    fn routes_deliver_the_same_copy_wherever_their_packagers_carry_the_codec() {
        use crate::playback::carrier::{carriage, refusal_reason, Carriage};
        let codecs = [
            "aac",
            "ac3",
            "eac3",
            "mp3",
            "flac",
            "alac",
            "truehd",
            "dts",
            "opus",
            "pcm_s24le",
        ];
        let profile = claimed(&codecs.map(|codec| (codec, 8)));
        let routes = [
            AudioRoute::Progressive,
            AudioRoute::RollingHls,
            AudioRoute::SplitAudio,
            AudioRoute::EncodedVod,
        ];
        for codec in codecs {
            let stream = source(codec, 6);
            let mut copied = None;
            for route in routes {
                let delivery = resolve_audio(Some(&stream), &profile, route, 0);
                let carried = carriage(route.packager(), codec) == Carriage::Carried;
                assert_eq!(
                    matches!(delivery.action, AudioAction::Copy { .. }),
                    carried,
                    "{codec} on {route:?}: {delivery:?}"
                );
                if carried {
                    assert_eq!(
                        copied.get_or_insert_with(|| delivery.clone()),
                        &delivery,
                        "{codec} copies identically on every carrying route"
                    );
                } else {
                    let excluded = refusal_reason(route.packager(), codec)
                        .expect("a refused carrier has a reason");
                    assert!(
                        delivery.reason.starts_with(&excluded),
                        "{codec} on {route:?} names what excluded the copy: {}",
                        delivery.reason
                    );
                    assert!(delivery.valid_snapshot());
                }
            }
        }
        // Without a claim the split rendition keeps the rolling answer.
        let legacy = default_profile();
        for codec in codecs {
            let stream = source(codec, 6);
            assert!(
                resolve_audio(Some(&stream), legacy, AudioRoute::SplitAudio, 0).same_bytes(
                    &resolve_audio(Some(&stream), legacy, AudioRoute::RollingHls, 0)
                )
            );
        }
    }

    /// The lossless rank needs the player's own receipt as well as the
    /// server's cell: a client that decodes FLAC but declares no tested
    /// layout (Android, web, iOS and Linux today) keeps the lossy ladder, and
    /// a declaration covers only the layouts it names.
    #[test]
    fn a_player_without_a_lossless_receipt_keeps_the_lossy_ladder() {
        let mut truehd = source("truehd", 8);
        truehd.channel_layout = Some("7.1".into());
        let undeclared = versioned(&[("aac", 8), ("eac3", 8), ("flac", 8)]);
        assert_eq!(
            resolve_audio(Some(&truehd), &undeclared, AudioRoute::Progressive, 0).codec(),
            Some("eac3")
        );
        let mut side_only = undeclared.clone();
        side_only
            .audio_sink_claims
            .get_mut("flac")
            .and_then(|sink| sink.evidence.as_mut())
            .expect("flac evidence")
            .lossless_encode_layouts = LosslessLayouts::from_names(["5.1(side)"]).expect("layout");
        assert_eq!(
            resolve_audio(Some(&truehd), &side_only, AudioRoute::Progressive, 0).codec(),
            Some("eac3")
        );
        let tested = tested_lossless(undeclared);
        assert_eq!(
            resolve_audio(Some(&truehd), &tested, AudioRoute::Progressive, 0)
                .presentation_identity(),
            Some(("flac", 8))
        );

        // The wire spelling is a list of layout names; anything else is refused.
        let evidence: AudioSinkEvidence = serde_json::from_str(
            r#"{"decode":true,"lossless_encode_layouts":["7.1","5.1(side)"]}"#,
        )
        .expect("declared layouts");
        assert!(evidence.lossless_encode_layouts.contains("7.1"));
        assert!(!evidence.lossless_encode_layouts.contains("5.1"));
        assert_eq!(
            serde_json::to_value(evidence).expect("evidence")["lossless_encode_layouts"],
            serde_json::json!(["5.1(side)", "7.1"])
        );
        for bad in [r#"["7.1","7.1"]"#, r#"["7.1.4"]"#] {
            assert!(serde_json::from_str::<AudioSinkEvidence>(&format!(
                r#"{{"decode":true,"lossless_encode_layouts":{bad}}}"#
            ))
            .is_err());
        }
        assert!(!serde_json::to_string(&AudioSinkEvidence::default())
            .expect("evidence")
            .contains("lossless_encode_layouts"));
        // Only a decoded FLAC or ALAC sink may declare.
        let caps = |codec: &str| -> super::super::DeviceCaps {
            serde_json::from_value(serde_json::json!({
                "v": 2, "audio": [codec], "audio_sink_version": 2,
                "audio_sinks": [{"codec": codec, "max_channels": 8, "sample_rates_hz": [48000],
                    "evidence": {"decode": true, "lossless_encode_layouts": ["7.1"]}}]
            }))
            .expect("caps")
        };
        assert!(caps("flac").validate_audio_sinks().is_ok());
        assert!(caps("eac3").validate_audio_sinks().is_err());
        // ALAC is never written at 7.1 (it would come out wide), so it may
        // not declare it; an explicit null declares nothing.
        assert!(caps("alac").validate_audio_sinks().is_err());
        let null: AudioSinkEvidence =
            serde_json::from_str(r#"{"decode":true,"lossless_encode_layouts":null}"#)
                .expect("null declares nothing");
        assert!(null.lossless_encode_layouts.is_empty());
    }

    #[test]
    fn a_tested_height_route_gets_the_object_render_before_the_lossless_bed() {
        let mut atmos = source("truehd", 8);
        atmos.channel_layout = Some("7.1".into());
        atmos.profile = Some("Dolby TrueHD + Dolby Atmos".into());
        let render_sink = |profile: &mut DeviceProfile, route_channels: u8, declared: bool| {
            let sink = profile
                .audio_sink_claims
                .get_mut(OBJECT_RENDER_CODEC)
                .expect("pcm sink");
            sink.max_channels = route_channels;
            let evidence = sink.evidence.as_mut().expect("pcm evidence");
            evidence.decode_max_channels = Some(16);
            if declared {
                evidence.object_render_layouts =
                    ObjectRenderLayouts::from_names([OBJECT_RENDER_LAYOUT]).expect("layout");
            }
        };
        let base = tested_lossless(versioned(&[
            ("aac", 8),
            ("eac3", 8),
            ("flac", 8),
            (OBJECT_RENDER_CODEC, 16),
        ]));
        let route = AudioRoute::Progressive;

        let mut declared = base.clone();
        render_sink(&mut declared, 16, true);
        let render = resolve_audio(Some(&atmos), &declared, route, 0);
        assert!(render.is_object_render(), "{render:?}");
        assert_eq!(
            render.presentation_identity(),
            Some((OBJECT_RENDER_CODEC, 12))
        );
        assert!(render.valid_snapshot());
        assert!(!render.is_lossy_encode());
        assert!(!render.carries_objects(std::slice::from_ref(&atmos), Some(0)));
        assert!(!render.reason.contains("Atmos"));

        // Without the player's declaration, on a route that folds to 7.1, for
        // a bed-only TrueHD or at another rate, the lossless bed stays.
        let mut undeclared = base.clone();
        render_sink(&mut undeclared, 16, false);
        let mut folded = base.clone();
        render_sink(&mut folded, 8, true);
        let mut bed = atmos.clone();
        bed.profile = Some("Dolby TrueHD".into());
        let mut hi_rate = atmos.clone();
        hi_rate.sample_rate = Some(96_000);
        for (stream, profile) in [
            (&atmos, &undeclared),
            (&atmos, &folded),
            (&bed, &declared),
            (&hi_rate, &declared),
        ] {
            let delivery = resolve_audio(Some(stream), profile, route, 0);
            assert!(!delivery.is_object_render(), "{delivery:?}");
        }
        assert_eq!(
            resolve_audio(Some(&atmos), &folded, route, 0).presentation_identity(),
            Some(("flac", 8))
        );

        // A copy the client can take still wins, and a stored render that
        // is not exactly the render shape is refused.
        let mut tampered = render.clone();
        if let AudioAction::Encode { channels, .. } = &mut tampered.action {
            *channels = 10;
        }
        assert!(!tampered.valid_snapshot());

        // Wire spelling and caps validation of the player's declaration.
        let evidence: AudioSinkEvidence = serde_json::from_str(
            r#"{"decode":true,"decode_max_channels":16,"object_render_layouts":["7.1.4"]}"#,
        )
        .expect("declared render layout");
        assert!(evidence
            .object_render_layouts
            .contains(OBJECT_RENDER_LAYOUT));
        assert!(serde_json::from_str::<AudioSinkEvidence>(
            r#"{"decode":true,"object_render_layouts":["7.1"]}"#
        )
        .is_err());
        assert!(!serde_json::to_string(&AudioSinkEvidence::default())
            .expect("evidence")
            .contains("object_render_layouts"));
        let caps = |codec: &str, ceiling: u8| -> super::super::DeviceCaps {
            serde_json::from_value(serde_json::json!({
                "v": 2, "audio": ["aac"], "audio_sink_version": 2,
                "audio_sinks": [{"codec": codec, "max_channels": 16, "sample_rates_hz": [48000],
                    "evidence": {"decode": true, "decode_max_channels": ceiling,
                        "object_render_layouts": ["7.1.4"]}}]
            }))
            .expect("caps")
        };
        assert!(caps(OBJECT_RENDER_CODEC, 16).validate_audio_sinks().is_ok());
        assert!(caps(OBJECT_RENDER_CODEC, 8).validate_audio_sinks().is_err());
        assert!(caps("flac", 16).validate_audio_sinks().is_err());
    }

    /// A player whose FLAC and ALAC sinks declare a receipt for every layout
    /// the lossless rank writes.
    fn tested_lossless(mut profile: DeviceProfile) -> DeviceProfile {
        let all = LosslessLayouts::from_names(LosslessLayouts::NAMES).expect("all layouts");
        for sink in profile.audio_sink_claims.values_mut() {
            if let (Some(evidence), "flac" | "alac") = (&mut sink.evidence, sink.codec.as_str()) {
                evidence.lossless_encode_layouts = all;
            }
        }
        profile
    }

    fn versioned(sinks: &[(&str, u8)]) -> DeviceProfile {
        let mut profile = claimed(sinks);
        for sink in profile.audio_sink_claims.values_mut() {
            sink.evidence = Some(AudioSinkEvidence {
                decode: true,
                ..AudioSinkEvidence::default()
            });
        }
        profile
    }

    fn atmos_program() -> (crate::domain::MediaFile, DeviceProfile) {
        let mut selected = source("truehd", 8);
        selected.index = 0;
        selected.channel_layout = Some("7.1".into());
        selected.profile = Some("Dolby TrueHD + Dolby Atmos".into());
        selected.stream_id = Some("0x1100".into());
        let mut bed = source("ac3", 6);
        bed.index = 1;
        bed.stream_id = selected.stream_id.clone();
        let mut joc = source("eac3", 6);
        joc.index = 2;
        joc.channel_layout = Some("5.1".into());
        joc.profile = Some("Dolby Digital Plus + Dolby Atmos".into());
        let file = crate::domain::MediaFile {
            audio_streams: vec![selected, bed, joc],
            audio_equivalence: vec![AudioEquivalence {
                a: 0,
                b: 2,
                lag_us: 2_000,
            }],
            id: 1,
            item_id: 1,
            path: "/movie.mkv".into(),
            size: 1,
            mtime: 1,
            duration_ms: None,
            container: Some("mkv".into()),
            video_codec: None,
            video_codec_tag: None,
            field_order: None,
            video_profile: None,
            width: None,
            height: None,
            bit_depth: None,
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            bitrate: None,
            subtitle_streams: vec![],
            downloaded_subtitles: vec![],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        };
        let mut tv = versioned(&[("aac", 2), ("ac3", 6), ("eac3", 6), ("flac", 8)]);
        tv.audio_sink_claims
            .get_mut("eac3")
            .expect("E-AC-3 sink")
            .evidence = Some(AudioSinkEvidence {
            objects: true,
            decode: true,
            ..AudioSinkEvidence::default()
        });
        (file, tv)
    }

    #[test]
    fn measured_joc_precedes_a_plain_companion_and_lossless_bed_on_object_renderers() {
        let (mut file, tv) = atmos_program();
        let tv = tested_lossless(tv);
        let selected = &file.audio_streams[0];
        let resolve = |route| {
            resolve_program_audio(
                &file.audio_streams,
                &file.audio_equivalence,
                Some(selected),
                &tv,
                route,
                0,
            )
        };
        for route in [AudioRoute::Progressive, AudioRoute::RollingHls] {
            let delivery = resolve(route);
            assert_eq!(delivery.source_index, Some(2));
            assert!(delivery.carries_objects(&file.audio_streams, Some(0)));
            assert!(delivery.valid_snapshot());
        }
        let muxed = AudioRoute::MuxedFmp4Copy(MuxedFmp4CopyClaim {
            format: None,
            codec: MuxedFmp4Audio::Truehd,
            index: selected.index,
            channels: selected.channels,
            sample_rate: selected.sample_rate,
        });
        assert_eq!(resolve(muxed), resolve_audio(Some(selected), &tv, muxed, 0));
        for route in [AudioRoute::SplitAudio, AudioRoute::EncodedVod] {
            assert_eq!(resolve(route), resolve_audio(Some(selected), &tv, route, 0));
        }

        // Simulate a qualified lossless encode without changing the carrier table.
        let route = AudioRoute::Progressive;
        let lossless = lossless_at_layout(selected, &tv, route, 8, |_, _, _, _| true)
            .expect("qualified lossless bed");
        let rank = |profile| {
            rank_companions(
                same_program_companions(&file.audio_streams, &file.audio_equivalence, selected),
                selected,
                profile,
                route,
                lossless.clone(),
            )
        };
        assert_eq!(rank(&tv).source_index, Some(2));
        let plain = tested_lossless(versioned(&[("ac3", 6), ("eac3", 6), ("flac", 8)]));
        assert_eq!(rank(&plain), lossless);
        assert_eq!(encoded_copy_index(&file, 0, &plain, 0), Some(1));
        assert_eq!(encoded_copy_index(&file, 0, &tv, 0), Some(2));
        file.audio_streams.swap(1, 2);
        assert_eq!(encoded_copy_index(&file, 0, &tv, 0), Some(2));
    }

    #[test]
    fn encoded_ranking_skips_unwritable_clocks_before_selecting_a_companion() {
        let (mut file, tv) = atmos_program();
        file.audio_streams[2].sample_rate = Some(44100);
        assert!(matches!(
            resolve_audio(Some(&file.audio_streams[2]), &tv, AudioRoute::SplitAudio, 0).action,
            AudioAction::Copy { .. }
        ));
        assert_eq!(encoded_copy_index(&file, 0, &tv, 0), Some(1));
        file.audio_streams[1].sample_rate = Some(32000);
        assert_eq!(encoded_copy_index(&file, 0, &tv, 0), None);
        file.audio_streams[2].sample_rate = Some(48000);
        file.audio_equivalence.push(AudioEquivalence {
            a: 1,
            b: 2,
            lag_us: 0,
        });
        assert_eq!(encoded_copy_index(&file, 1, &tv, 0), Some(2));
        assert_eq!(encoded_copy_index(&file, 1, &tv, 1), None);
        file.audio_equivalence.clear();
        assert_eq!(encoded_copy_index(&file, 1, &tv, 0), None);
    }

    #[test]
    fn joc_priority_requires_objects_proof_and_an_admitted_copy() {
        let (mut file, mut tv) = atmos_program();
        let legacy = claimed(&[("ac3", 6), ("eac3", 6)]);
        assert_eq!(encoded_copy_index(&file, 0, &legacy, 0), None);
        assert_eq!(encoded_copy_index(&file, 0, &tv, 100), None);
        for i in [0, 2] {
            let profile = file.audio_streams[i].profile.take();
            assert_eq!(encoded_copy_index(&file, 0, &tv, 0), Some(1));
            file.audio_streams[i].profile = profile;
        }
        file.audio_streams[2].commentary = true;
        assert_eq!(encoded_copy_index(&file, 0, &tv, 0), Some(1));
        file.audio_streams[2].commentary = false;
        tv.audio_sink_claims
            .get_mut("eac3")
            .expect("E-AC-3 sink")
            .limits = Some(AudioLimits {
            version: 1,
            paths: vec![paths::AudioPath {
                path: PathKind::Decode,
                profile: paths::SourceProfile::Eac3,
                layout: paths::Layout::Surround,
                sample_rate_hz: AUDIO_SAMPLE_RATE,
                objects: false,
            }],
        });
        assert_eq!(encoded_copy_index(&file, 0, &tv, 0), Some(1));
        tv.audio_sink_claims
            .get_mut("eac3")
            .expect("E-AC-3 sink")
            .limits = None;
        file.audio_equivalence.clear();
        assert_eq!(encoded_copy_index(&file, 0, &tv, 0), Some(1));
    }

    /// Parity (AC-1) of the whole program decision. Every route takes its
    /// claim from one capability document, as a session create does. A row
    /// names what each delivery sends: the source track it copies, or the
    /// codec it encodes. A route may differ from its neighbours only where the
    /// carrier table gives its packager a different cell. A direct play has no
    /// column: it serves the file, so every row must copy its own track there.
    ///
    /// The split column is one rendition per soundtrack, so it never names a
    /// sibling. The split route decides only whether that rendition copies,
    /// or a prepared TrueHD rendition does (`admits_split_truehd`);
    /// one that does not is encoded on the lattice, as the media owner does.
    /// The owner keeps the muxed copy when that would replace a copy.
    #[test]
    fn every_route_makes_the_same_program_decision_its_packager_can_carry() {
        let caps: super::super::DeviceCaps = {
            let sink = |codec: &str, channels: u8| {
                serde_json::json!({"codec": codec, "max_channels": channels,
                    "sample_rates_hz": [48000], "passthrough": false,
                    "evidence": {"decode": true, "objects": codec == "eac3"}})
            };
            serde_json::from_value(serde_json::json!({
                "v": 2, "audio": ["aac", "ac3", "eac3", "mp3", "flac", "truehd", "dts"],
                "audio_sink_version": 2,
                "audio_sinks": [sink("aac", 6), sink("ac3", 6), sink("eac3", 6), sink("mp3", 2),
                    sink("flac", 8), sink("truehd", 8), sink("dts", 8)],
                "hls_audio_sample_entries": ["mlpa", "mp4a.A9"],
            }))
            .expect("capability document")
        };
        // A client without a TrueHD or DTS decoder.
        let mut lossy = caps.clone();
        lossy.audio.retain(|c| c != "truehd" && c != "dts");
        lossy
            .audio_sinks
            .retain(|s| s.codec != "truehd" && s.codec != "dts");
        // A receiver that takes the TrueHD and DTS-HD bitstreams.
        let mut receiver = caps.clone();
        receiver.hls_truehd_sample_entry = Some("mlpa".into());
        for sink in &mut receiver.audio_sinks {
            if sink.codec == "truehd" || sink.codec == "dts" {
                sink.passthrough = true;
                let evidence = sink.evidence.as_mut().expect("versioned evidence");
                evidence.passthrough = true;
            }
        }
        // A client that decodes ALAC.
        let mut alac = caps.clone();
        alac.audio.push("alac".into());
        let mut sink = alac.audio_sinks[0].clone();
        sink.codec = "alac".into();
        alac.audio_sinks.push(sink);

        let track = |index, codec: &str, channels| AudioStream {
            index,
            ..source(codec, channels)
        };
        let alone = |codec: &str, channels| vec![track(0, codec, channels)];
        let profiled = |codec: &str, channels, profile: &str| {
            vec![AudioStream {
                profile: Some(profile.to_owned()),
                ..track(0, codec, channels)
            }]
        };
        let atmos = profiled("truehd", 8, "Dolby TrueHD + Dolby Atmos");
        let joc = profiled("eac3", 6, "Dolby Digital Plus + Dolby Atmos");
        assert!(atmos[0].object_audio().is_some() && joc[0].object_audio().is_some());
        let paired = |codec: &str| vec![track(0, codec, 8), track(1, "eac3", 6)];
        let same_program = [AudioEquivalence {
            a: 0,
            b: 1,
            lag_us: 2_000,
        }];

        // Columns: progressive, muxed HLS, rolling HLS, split HLS, encoded VOD.
        const OWN: &str = "copy 0";
        const SIBLING: &str = "copy 1";
        const ENCODE: &str = "encode eac3";
        const LATTICE: &str = "encode aac";
        let rows = [
            ("AAC", &caps, alone("aac", 6), [OWN; 5]),
            ("AC-3", &caps, alone("ac3", 6), [OWN; 5]),
            ("E-AC-3", &caps, alone("eac3", 6), [OWN; 5]),
            (
                "MP3",
                &caps,
                alone("mp3", 2),
                [OWN, OWN, OWN, LATTICE, LATTICE],
            ),
            (
                "FLAC",
                &caps,
                alone("flac", 6),
                [OWN, OWN, ENCODE, LATTICE, LATTICE],
            ),
            (
                "TrueHD the client decodes",
                &caps,
                alone("truehd", 8),
                [ENCODE, OWN, ENCODE, LATTICE, LATTICE],
            ),
            (
                "DTS the client decodes",
                &caps,
                alone("dts", 6),
                [ENCODE, OWN, ENCODE, LATTICE, LATTICE],
            ),
            (
                "TrueHD it decodes, with a sibling",
                &caps,
                paired("truehd"),
                [SIBLING, OWN, SIBLING, LATTICE, SIBLING],
            ),
            (
                "TrueHD it cannot take, with a sibling",
                &lossy,
                paired("truehd"),
                [SIBLING, SIBLING, SIBLING, LATTICE, SIBLING],
            ),
            (
                "DTS it cannot take, with a sibling",
                &lossy,
                paired("dts"),
                [SIBLING, SIBLING, SIBLING, LATTICE, SIBLING],
            ),
            (
                "TrueHD it cannot take, alone",
                &lossy,
                alone("truehd", 8),
                [ENCODE, ENCODE, ENCODE, LATTICE, LATTICE],
            ),
            (
                "ALAC the client decodes",
                &alac,
                alone("alac", 6),
                [OWN, OWN, ENCODE, LATTICE, LATTICE],
            ),
            ("E-AC-3 Atmos", &caps, joc, [OWN; 5]),
            (
                "TrueHD Atmos 7.1 its decoder takes",
                &caps,
                atmos.clone(),
                [ENCODE, OWN, ENCODE, LATTICE, LATTICE],
            ),
            (
                "TrueHD Atmos 7.1 its receiver takes",
                &receiver,
                atmos,
                [ENCODE, OWN, ENCODE, OWN, LATTICE],
            ),
            (
                "DTS-HD MA 7.1 its receiver takes",
                &receiver,
                profiled("dts", 8, "DTS-HD MA"),
                [ENCODE, OWN, ENCODE, LATTICE, LATTICE],
            ),
            (
                "TrueHD its receiver takes, with a sibling",
                &receiver,
                paired("truehd"),
                [SIBLING, OWN, SIBLING, OWN, SIBLING],
            ),
        ];
        for (name, caps, streams, expected) in rows {
            let selected = &streams[0];
            let direct = direct_play_audio(Some(selected));
            assert!(
                matches!(&direct.action, AudioAction::Copy { codec, channels }
                    if *codec == selected.codec && Some(i64::from(*channels)) == selected.channels),
                "{name} on direct play: {direct:?}"
            );
            let equivalence = if streams.len() > 1 {
                &same_program[..]
            } else {
                &[]
            };
            let claim = AudioClaim::for_muxed_copy(caps, Some(selected), 0)
                .expect("valid claim")
                .expect("a versioned claim");
            let resolve = |route, offset| {
                resolve_program_audio(
                    &streams,
                    equivalence,
                    Some(selected),
                    &claim.profile(),
                    route,
                    offset,
                )
            };
            let routes = [
                AudioRoute::Progressive,
                claim.muxed_copy_route(),
                AudioRoute::RollingHls,
                AudioRoute::SplitAudio,
                AudioRoute::EncodedVod,
            ];
            let mut encoded = None;
            for (column, route) in routes.into_iter().enumerate() {
                let mut delivery = resolve(route, 0);
                if route == AudioRoute::SplitAudio && claim.admits_split_truehd(selected, 0) {
                    assert!(
                        !claim.admits_split_truehd(selected, 40),
                        "{name}: an offset encodes"
                    );
                    delivery = direct.clone();
                } else if route == AudioRoute::SplitAudio && delivery.transcodes() {
                    delivery =
                        resolve_audio(Some(selected), &claim.profile(), AudioRoute::EncodedVod, 0);
                }
                assert!(delivery.valid_snapshot(), "{name} on {route:?}");
                let sent = match &delivery.action {
                    AudioAction::Copy { codec, channels } => {
                        let index = delivery.delivered_index(Some(0)).expect("a copied track");
                        let copied = streams.iter().find(|s| s.index == index).expect("a track");
                        assert_eq!(
                            (codec, i64::from(*channels)),
                            (&copied.codec, copied.channels.expect("channels")),
                            "{name} on {route:?}"
                        );
                        format!("copy {index}")
                    }
                    AudioAction::Encode { codec, .. } => format!("encode {codec}"),
                    AudioAction::None => "nothing".to_owned(),
                };
                if route == AudioRoute::EncodedVod {
                    // The encoded picture's own soundtrack is always the
                    // lattice. Its independent child carries the copy.
                    assert_eq!(sent, LATTICE, "{name}");
                    let file = crate::domain::MediaFile {
                        audio_streams: streams.clone(),
                        audio_equivalence: equivalence.to_vec(),
                        ..atmos_program().0
                    };
                    let child = encoded_copy_index(&file, 0, &claim.profile(), 0)
                        .map_or(LATTICE.to_owned(), |index| format!("copy {index}"));
                    assert_eq!(child, expected[column], "{name} beside an encoded picture");
                } else {
                    assert_eq!(sent, expected[column], "{name} on {route:?}: {delivery:?}");
                    // A route that encodes what the client could take says
                    // that its own packager is what refuses the copy.
                    let takes = caps.audio.contains(&selected.codec);
                    if route != AudioRoute::SplitAudio && takes && delivery.transcodes() {
                        let refusal = super::super::carrier::refusal_reason(
                            route.packager(),
                            &selected.codec,
                        )
                        .expect("only a refused carrier may differ");
                        assert!(
                            delivery.reason.starts_with(&refusal),
                            "{name} on {route:?}: {delivery:?}"
                        );
                    }
                    // Where the other routes encode, they encode one recipe.
                    if delivery.transcodes() && route != AudioRoute::SplitAudio {
                        assert!(
                            encoded
                                .get_or_insert_with(|| delivery.clone())
                                .same_bytes(&delivery),
                            "{name} on {route:?}: {delivery:?} vs {encoded:?}"
                        );
                    }
                }
                // A sync offset is applied by encoding, on every route.
                assert!(resolve(route, 40).transcodes(), "{name} on {route:?}");
            }
        }
    }

    /// Even without profile facts a measured sibling can avoid a lossy
    /// encode. Only a recorded equivalence for exactly that pair proves it.
    #[test]
    fn a_measured_same_program_track_is_copied_before_a_lossy_encode() {
        let mut truehd = source("truehd", 8);
        truehd.index = 0;
        let mut eac3 = source("eac3", 6);
        eac3.index = 1;
        let streams = vec![truehd, eac3];
        let tv = versioned(&[("aac", 2), ("ac3", 6), ("eac3", 6)]);
        let measured = [AudioEquivalence {
            a: 0,
            b: 1,
            lag_us: 2_000,
        }];
        let alone = resolve_audio(Some(&streams[0]), &tv, AudioRoute::RollingHls, 0);
        assert!(alone.is_lossy_encode());
        for route in [AudioRoute::Progressive, AudioRoute::RollingHls] {
            let delivery =
                resolve_program_audio(&streams, &measured, Some(&streams[0]), &tv, route, 0);
            assert_eq!(
                delivery.action,
                AudioAction::Copy {
                    codec: "eac3".into(),
                    channels: 6
                },
                "{route:?}"
            );
            assert_eq!(delivery.source_index, Some(1));
            assert!(delivery.valid_snapshot());
            assert!(delivery
                .reason
                .starts_with("its measured same-program track is copied"));
        }
        // The largest lag in the library is still a copy. The same lag the
        // other way round is early sound, and is not.
        let lagged = |lag_us| [AudioEquivalence { a: 0, b: 1, lag_us }];
        let copied = |equivalence: &[AudioEquivalence]| {
            let route = AudioRoute::RollingHls;
            resolve_program_audio(&streams, equivalence, Some(&streams[0]), &tv, route, 0)
                .source_index
        };
        assert_eq!(copied(&lagged(38_125)), Some(1));
        assert_eq!(copied(&lagged(-38_125)), None);
        // No record, a record for another pair, a sibling marked as
        // commentary, or a route that seals the selected index: unchanged.
        let mut commentary = streams.clone();
        commentary[1].commentary = true;
        let other = [AudioEquivalence {
            a: 1,
            b: 2,
            lag_us: 0,
        }];
        for (streams, equivalence, route) in [
            (streams.clone(), &[][..], AudioRoute::RollingHls),
            (streams.clone(), &other[..], AudioRoute::RollingHls),
            (commentary, &measured[..], AudioRoute::RollingHls),
            (streams.clone(), &measured[..], AudioRoute::SplitAudio),
            (streams.clone(), &measured[..], AudioRoute::EncodedVod),
        ] {
            let delivery =
                resolve_program_audio(&streams, equivalence, Some(&streams[0]), &tv, route, 0);
            assert_eq!(
                delivery,
                resolve_audio(Some(&streams[0]), &tv, route, 0),
                "{route:?}"
            );
        }
    }

    #[test]
    fn a_prepared_switch_sees_atmos_objects_that_codec_and_channels_hide() {
        let mut joc = source("eac3", 6);
        joc.index = 1;
        joc.profile = Some("Dolby Digital Plus + Dolby Atmos".into());
        let mut plain = source("eac3", 6);
        plain.index = 2;
        plain.profile = Some("Dolby Digital Plus".into());
        let mut legacy = source("eac3", 6);
        legacy.index = 3;
        let streams = vec![joc, plain, legacy];
        let copy = AudioDelivery {
            action: AudioAction::Copy {
                codec: "eac3".into(),
                channels: 6,
            },
            downmix: None,
            reason: "copied".into(),
            source_index: None,
        };
        let encode = AudioDelivery {
            action: AudioAction::Encode {
                codec: "eac3".into(),
                channels: 6,
                layout: None,
                bitrate_kbps: 640,
                sample_rate: 48_000,
            },
            downmix: None,
            reason: "encoded".into(),
            source_index: None,
        };
        // Codec and bed channel count alone call these the same decoder.
        assert_eq!(copy.presentation_identity(), encode.presentation_identity());
        // The Atmos copy carries objects; an encode of it never does.
        assert!(copy.carries_objects(&streams, Some(1)));
        assert!(!encode.carries_objects(&streams, Some(1)));
        assert_ne!(
            copy.presentation_identity_in(&streams, Some(1)),
            encode.presentation_identity_in(&streams, Some(1)),
        );
        // A plain E-AC-3 copy, or a catalog row without the profile fact,
        // keeps the earlier answer: a splice to the encode stays allowed.
        for plain_or_unknown in [Some(2), Some(3)] {
            assert!(!copy.carries_objects(&streams, plain_or_unknown));
            assert_eq!(
                copy.presentation_identity_in(&streams, plain_or_unknown),
                encode.presentation_identity_in(&streams, plain_or_unknown),
            );
        }
        // A companion copy is judged by the stream it delivers.
        let companion = AudioDelivery {
            source_index: Some(1),
            ..copy.clone()
        };
        assert!(companion.carries_objects(&streams, Some(2)));
        // The common switch still splices: the same Atmos track copied on
        // both sides, named or chosen as the first stream.
        assert_eq!(
            copy.presentation_identity_in(&streams, Some(1)),
            copy.presentation_identity_in(&streams, None),
        );
        assert!(copy.carries_objects(&streams, None));
        // TrueHD Atmos is object audio too; a silent delivery has neither an
        // identity nor objects.
        let mut truehd = source("truehd", 8);
        truehd.profile = Some("Dolby TrueHD + Dolby Atmos".into());
        let truehd_copy = AudioDelivery {
            action: AudioAction::Copy {
                codec: "truehd".into(),
                channels: 8,
            },
            ..copy.clone()
        };
        assert!(truehd_copy.carries_objects(std::slice::from_ref(&truehd), None));
        let silent = AudioDelivery {
            action: AudioAction::None,
            ..copy.clone()
        };
        assert!(!silent.carries_objects(&streams, Some(1)));
        assert_eq!(silent.presentation_identity_in(&streams, Some(1)), None);
    }

    /// Ranked fallback, rank 4: an HDMV TrueHD stream's interleaved AC-3,
    /// proven the same program by its shared container stream id, is copied
    /// instead of encoding the TrueHD lossily, and the delivery names it.
    /// Nothing else proves a companion, and legacy clients never get one.
    #[test]
    fn a_same_program_companion_is_copied_before_a_lossy_encode() {
        let hdmv = |id: Option<&str>| {
            let mut truehd = source("truehd", 8);
            truehd.index = 0;
            truehd.stream_id = id.map(str::to_owned);
            let mut ac3 = source("ac3", 6);
            ac3.index = 1;
            ac3.stream_id = id.map(str::to_owned);
            vec![truehd, ac3]
        };
        let streams = hdmv(Some("0x1100"));
        let tv = versioned(&[("aac", 2), ("ac3", 6), ("eac3", 6)]);
        for route in [AudioRoute::Progressive, AudioRoute::RollingHls] {
            let delivery = resolve_program_audio(&streams, &[], Some(&streams[0]), &tv, route, 0);
            assert_eq!(
                delivery.action,
                AudioAction::Copy {
                    codec: "ac3".into(),
                    channels: 6
                },
                "{route:?}"
            );
            assert_eq!(delivery.source_index, Some(1));
            assert_eq!(delivery.delivered_index(Some(0)), Some(1));
            assert!(delivery.valid_snapshot());
            assert!(delivery
                .reason
                .starts_with("its same-program companion is copied"));
            let alone = resolve_audio(Some(&streams[0]), &tv, route, 0);
            assert!(alone.is_lossy_encode());
            assert!(!delivery.same_bytes(&alone));
            assert_ne!(delivery.byte_identity(), alone.byte_identity());
        }

        // The selected stream wins whenever it is not a lossy encode: the
        // AC-3 selected on its own copies as itself.
        let copied = resolve_program_audio(
            &streams,
            &[],
            Some(&streams[1]),
            &tv,
            AudioRoute::Progressive,
            0,
        );
        assert_eq!(copied.source_index, None);
        assert_eq!(
            copied,
            resolve_audio(Some(&streams[1]), &tv, AudioRoute::Progressive, 0)
        );

        // No proof, a role that is another program, a sync offset, a route
        // that seals the selected index, or a legacy client: the selected
        // stream's own answer, unchanged.
        let mut commentary = hdmv(Some("0x1100"));
        commentary[1].commentary = true;
        let mut described = hdmv(Some("0x1100"));
        described[1].descriptions = true;
        for (streams, profile, route, offset) in [
            (hdmv(None), tv.clone(), AudioRoute::Progressive, 0),
            (commentary, tv.clone(), AudioRoute::Progressive, 0),
            (described, tv.clone(), AudioRoute::Progressive, 0),
            (
                hdmv(Some("0x1100")),
                tv.clone(),
                AudioRoute::Progressive,
                40,
            ),
            (hdmv(Some("0x1100")), tv.clone(), AudioRoute::SplitAudio, 0),
            (hdmv(Some("0x1100")), tv.clone(), AudioRoute::EncodedVod, 0),
            (
                hdmv(Some("0x1100")),
                claimed(&[("aac", 2), ("ac3", 6)]),
                AudioRoute::Progressive,
                0,
            ),
        ] {
            let expected = resolve_audio(Some(&streams[0]), &profile, route, offset);
            let delivery =
                resolve_program_audio(&streams, &[], Some(&streams[0]), &profile, route, offset);
            assert_eq!(delivery, expected, "{route:?} offset {offset}");
            assert_eq!(delivery.source_index, None);
        }

        // A stored delivery without the field reads back as the selected
        // stream and writes back byte-identical; a companion is only ever a
        // copy.
        let legacy: AudioDelivery = serde_json::from_str(
            r#"{"action":{"kind":"copy","codec":"ac3","channels":6},"reason":"r"}"#,
        )
        .expect("legacy delivery");
        assert_eq!(legacy.source_index, None);
        assert!(!serde_json::to_string(&legacy)
            .expect("serialize legacy delivery")
            .contains("source_index"));
        let mut encoded_companion =
            resolve_audio(Some(&streams[0]), &tv, AudioRoute::Progressive, 0);
        encoded_companion.source_index = Some(1);
        assert!(!encoded_companion.valid_snapshot());
    }

    #[test]
    fn lossless_requires_exact_writer_and_receipt_including_layout_and_rate() {
        let device = tested_lossless(versioned(&[("aac", 2), ("flac", 8), ("alac", 8)]));
        let resolve = |input: &AudioStream| {
            lossless_at_layout(
                input,
                &device,
                AudioRoute::Progressive,
                6,
                |_, codec, layout, rate| (codec, layout, rate) == ("flac", "5.1(side)", 48000),
            )
        };
        let mut input = source("truehd", 6);
        assert!(resolve(&input).is_none());
        input.channel_layout = Some("5.1".into());
        assert!(resolve(&input).is_none());
        input.channel_layout = Some("5.1(side)".into());
        let mut delivery = resolve(&input).expect("side FLAC cell");
        assert!(delivery.valid_snapshot());
        let mut args = Vec::new();
        crate::transcode::push_audio_delivery_args(&mut args, &delivery, true);
        assert_eq!(
            args,
            [
                "-c:a",
                "flac",
                "-ac",
                "6",
                "-channel_layout:a",
                "5.1(side)",
                "-bits_per_raw_sample:a",
                "24",
                "-frame_size:a",
                "4096",
                "-ar",
                "48000"
            ]
        );
        if let AudioAction::Encode { layout, .. } = &mut delivery.action {
            *layout = Some("5.1".into());
        }
        assert!(!delivery.valid_snapshot());
        input.channels = None;
        assert!(resolve(&input).is_none());
        input.channels = Some(6);
        input.codec = "pcm_f32le".into();
        assert!(resolve(&input).is_none());
        input.codec = "pcm_s24le".into();
        assert!(resolve(&input).is_some());
        input.sample_rate = Some(44100);
        let mut rates = device.clone();
        rates
            .audio_sink_claims
            .get_mut("flac")
            .expect("sink")
            .sample_rates_hz
            .push(44100);
        assert!(lossless_at_layout(
            &input,
            &rates,
            AudioRoute::Progressive,
            6,
            |_, _, _, rate| rate == 48000
        )
        .is_none());
        assert!(lossless_at_layout(
            &input,
            &rates,
            AudioRoute::Progressive,
            6,
            |_, _, _, rate| rate == 44100
        )
        .is_some());
    }

    /// The encoded-lossless receipt is the only gate on rank 3: a packager
    /// that has no copy cell for FLAC still carries the server's own FLAC
    /// encode once that encode is qualified, and qualifying the encode admits
    /// no FLAC source copy.
    #[test]
    fn a_qualified_lossless_encode_does_not_need_or_grant_a_copy_cell() {
        assert_eq!(
            carriage(Packager::SplitAudioRendition, "flac"),
            Carriage::Refused
        );
        let apple = tested_lossless(versioned(&[("aac", 8), ("eac3", 8), ("flac", 8)]));
        let mut truehd = source("truehd", 8);
        truehd.channel_layout = Some("7.1".into());
        let split_flac = |packager, codec: &str, layout: &str, rate| {
            (packager, codec, layout, rate) == (Packager::SplitAudioRendition, "flac", "7.1", 48000)
        };
        let delivery = lossless_at_layout(&truehd, &apple, AudioRoute::SplitAudio, 8, split_flac)
            .expect("FLAC 7.1");
        assert_eq!(delivery.codec(), Some("flac"));
        assert!(delivery.valid_snapshot());
        assert!(
            delivery.reason.contains("8 channels"),
            "{}",
            delivery.reason
        );
        // Unqualified elsewhere: the rolling pipe keeps the lossy ladder.
        assert!(
            lossless_at_layout(&truehd, &apple, AudioRoute::RollingHls, 8, split_flac).is_none()
        );
        // A FLAC source on the split rendition is still not copied.
        let mut flac = source("flac", 8);
        flac.channel_layout = Some("7.1".into());
        assert_ne!(
            resolve_audio(Some(&flac), &apple, AudioRoute::SplitAudio, 0).action,
            AudioAction::Copy {
                codec: "flac".into(),
                channels: 8
            }
        );
        // An Atmos source delivers its lossless bed and says so.
        truehd.profile = Some("Dolby TrueHD + Dolby Atmos".into());
        assert_eq!(truehd.object_audio(), Some(ObjectAudio::TruehdAtmos));
        let bed = lossless_at_layout(&truehd, &apple, AudioRoute::SplitAudio, 8, split_flac)
            .expect("FLAC bed");
        assert!(
            bed.reason.contains("objects are not carried"),
            "{}",
            bed.reason
        );
        assert!(bed.valid_snapshot());
    }

    /// Ranked fallback, rank 3: a lossless source the route cannot copy keeps
    /// every sample as FLAC or ALAC at its own layout, only for a versioned
    /// claim that decodes it there, and only where the packager carries it.
    #[test]
    fn a_lossless_source_stays_lossless_at_its_layout_where_the_claim_and_carrier_allow() {
        // Rank 3 as it will run once a packager is qualified for the encoded
        // stream: every packager that copies the codec stands in as qualified
        // to carry its encode here.
        let lossless = |input: &AudioStream, profile: &DeviceProfile, route: AudioRoute| {
            let channels = super::channels(input);
            let copies =
                |packager, codec: &str, _: &str, _| carriage(packager, codec) == Carriage::Carried;
            lossless_at_layout(input, profile, route, channels, copies)
                .unwrap_or_else(|| resolve_audio(Some(input), profile, route, 0))
        };
        let apple = tested_lossless(versioned(&[("aac", 8), ("eac3", 8), ("alac", 8)]));
        let mut truehd = source("truehd", 8);
        truehd.channel_layout = Some("7.1".into());
        assert_ne!(
            lossless(&truehd, &apple, AudioRoute::Progressive).codec(),
            Some("alac")
        );
        let mut back = source("truehd", 6);
        back.channel_layout = Some("5.1".into());
        let delivery = lossless(&back, &apple, AudioRoute::Progressive);
        assert_eq!(
            delivery.action,
            AudioAction::Encode {
                codec: "alac".into(),
                channels: 6,
                layout: Some("5.1".into()),
                bitrate_kbps: 6912,
                sample_rate: 48_000,
            }
        );
        assert!(delivery.downmix.is_none());
        assert!(delivery.valid_snapshot());
        let mut args = Vec::new();
        crate::transcode::push_audio_delivery_args(&mut args, &delivery, false);
        assert_eq!(
            args,
            [
                "-c:a",
                "alac",
                "-ac",
                "6",
                "-channel_layout:a",
                "5.1",
                "-bits_per_raw_sample:a",
                "24",
                "-ar",
                "48000"
            ]
        );

        // FLAC is preferred when both are claimed.
        let both = tested_lossless(versioned(&[("aac", 8), ("flac", 8), ("alac", 8)]));
        assert_eq!(
            lossless(&truehd, &both, AudioRoute::Progressive).codec(),
            Some("flac")
        );
        // The rolling copy pipe carries neither, so the lossy ladder applies.
        let rolling = lossless(&back, &apple, AudioRoute::RollingHls);
        assert_eq!(rolling.codec(), Some("eac3"));
        // Too few channels on the sink: not this rank.
        let stereo = tested_lossless(versioned(&[("aac", 6), ("eac3", 6), ("alac", 2)]));
        assert_ne!(
            lossless(&back, &stereo, AudioRoute::Progressive).codec(),
            Some("alac")
        );
        // An unversioned claim keeps its existing answer.
        let legacy = claimed(&[("aac", 6), ("eac3", 6), ("alac", 6)]);
        assert_eq!(
            lossless(&back, &legacy, AudioRoute::Progressive).codec(),
            Some("eac3")
        );
        // DTS is lossless only with a probed DTS-HD MA profile.
        let mut dts = source("dts", 6);
        dts.channel_layout = Some("5.1".into());
        dts.profile = Some("DTS".into());
        assert_ne!(
            lossless(&dts, &apple, AudioRoute::Progressive).codec(),
            Some("alac")
        );
        dts.profile = Some("DTS-HD MA unknown".into());
        assert_ne!(
            lossless(&dts, &apple, AudioRoute::Progressive).codec(),
            Some("alac")
        );
        dts.profile = Some("DTS-HD MA + DTS:X".into());
        assert_eq!(
            lossless(&dts, &apple, AudioRoute::Progressive).codec(),
            Some("alac")
        );
        // A lossy source is never inflated into a lossless one.
        assert_ne!(
            lossless(
                &AudioStream {
                    channel_layout: Some("5.1".into()),
                    ..source("ac3", 6)
                },
                &apple,
                AudioRoute::RollingHls
            )
            .codec(),
            Some("alac")
        );
        // A tampered lossless snapshot is refused.
        let mut tampered = delivery.clone();
        if let AudioAction::Encode { bitrate_kbps, .. } = &mut tampered.action {
            *bitrate_kbps = 640;
        }
        assert!(!tampered.valid_snapshot());
        // Production qualifies FLAC beds on the muxed remux only: a client
        // claiming ALAC alone keeps the lossy answer, one claiming FLAC gets
        // the lossless bed, and the rolling pipe carries neither.
        assert!(crate::playback::carrier::LOSSLESS_ENCODE_CELLS
            .iter()
            .all(|(packager, codec, ..)| *packager == Packager::MuxedRemux && *codec == "flac"));
        assert_eq!(
            resolve_audio(Some(&truehd), &apple, AudioRoute::Progressive, 0).codec(),
            Some("eac3")
        );
        let apple_flac = tested_lossless(versioned(&[
            ("aac", 8),
            ("eac3", 8),
            ("alac", 8),
            ("flac", 8),
        ]));
        let bed = resolve_audio(Some(&truehd), &apple_flac, AudioRoute::Progressive, 0);
        assert_eq!(bed.codec(), Some("flac"));
        assert!(matches!(
            bed.action,
            AudioAction::Encode {
                channels: 8,
                sample_rate: 48_000,
                ..
            }
        ));
        assert_eq!(
            resolve_audio(Some(&truehd), &apple_flac, AudioRoute::RollingHls, 0).codec(),
            Some("eac3")
        );
    }

    /// The web player's HLS claim in Safari on macOS (`browserAudioSinks`): an
    /// 8-channel output gets the TrueHD bed as FLAC on the muxed copy. Without
    /// the declared layouts, or on a stereo output, it keeps the lossy ladder.
    #[test]
    fn safari_takes_a_truehd_bed_as_flac_on_the_muxed_copy() {
        let claim = |channels: u8, declared: bool| {
            let sink = |codec: &str| {
                let mut evidence = serde_json::json!({"decode": true, "offload": false,
                    "passthrough": false, "objects": false});
                if codec == "flac" && declared {
                    evidence["lossless_encode_layouts"] = serde_json::json!(["5.1(side)", "7.1"]);
                }
                serde_json::json!({"codec": codec, "max_channels": channels,
                    "passthrough": false, "sample_rates_hz": [44100, 48000], "evidence": evidence})
            };
            let caps: DeviceCaps = serde_json::from_value(serde_json::json!({
                "v": 2, "audio": ["aac", "flac", "eac3"], "audio_sink_version": 2,
                "audio_sinks": [sink("aac"), sink("flac"), sink("eac3")],
            }))
            .expect("capability document");
            AudioClaim::from_caps(&caps)
                .expect("valid caps")
                .expect("a claim")
        };
        let mut truehd = source("truehd", 8);
        truehd.channel_layout = Some("7.1".into());
        truehd.sample_rate = Some(48_000);
        let codec = |claim: &AudioClaim| {
            resolve_audio(Some(&truehd), &claim.profile(), claim.muxed_copy_route(), 0)
                .codec()
                .map(str::to_owned)
        };
        assert_eq!(codec(&claim(8, true)).as_deref(), Some("flac"));
        assert_eq!(codec(&claim(8, false)).as_deref(), Some("eac3"));
        assert_ne!(codec(&claim(2, true)).as_deref(), Some("flac"));
    }

    /// Safari on macOS claims a 12-channel PCM sink for the object render
    /// alone (`browserHeightSinks`): an Atmos TrueHD gets the render, and a
    /// PCM or bed-only source keeps the FLAC it had.
    #[test]
    fn safari_takes_an_atmos_truehd_as_the_height_render() {
        let caps: DeviceCaps = serde_json::from_value(serde_json::json!({
            "v": 2, "audio": ["aac", "flac", "eac3"], "audio_sink_version": 2,
            "audio_sinks": [
                {"codec": "flac", "max_channels": 8, "passthrough": false,
                 "sample_rates_hz": [44100, 48000],
                 "evidence": {"decode": true, "offload": false, "passthrough": false,
                    "objects": false, "lossless_encode_layouts": ["5.1(side)", "7.1"]}},
                {"codec": "pcm_s24le", "max_channels": 12, "passthrough": false,
                 "sample_rates_hz": [48000],
                 "evidence": {"decode": true, "offload": false, "passthrough": false,
                    "objects": false, "decode_max_channels": 12,
                    "object_render_layouts": ["7.1.4"]}},
            ],
        }))
        .expect("capability document");
        let claim = AudioClaim::from_caps(&caps)
            .expect("valid caps")
            .expect("a claim");
        let resolve = |codec: &str, profile: Option<&str>, stored: bool| {
            let mut stream = source(codec, 8);
            stream.channel_layout = Some("7.1".into());
            stream.sample_rate = Some(48_000);
            stream.profile = profile.map(str::to_owned);
            let device = if stored {
                claim.profile_without_object_render()
            } else {
                claim.profile()
            };
            resolve_audio(Some(&stream), &device, claim.muxed_copy_route(), 0)
        };
        let atmos = Some("Dolby TrueHD + Dolby Atmos");
        assert!(resolve("truehd", atmos, false).is_object_render());
        for delivery in [
            resolve("truehd", atmos, true),
            resolve("truehd", Some("Dolby TrueHD"), false),
            resolve("pcm_s24le", None, false),
        ] {
            assert_eq!(
                delivery.presentation_identity(),
                Some(("flac", 8)),
                "{delivery:?}"
            );
        }
    }

    /// A reworded reason must not orphan a prepared intent or a retained
    /// output: stored and fresh deliveries match on their bytes alone.
    #[test]
    fn deliveries_match_on_bytes_whatever_their_reason_says() {
        let profile = claimed(&[("aac", 2)]);
        let fresh = resolve_audio(
            Some(&source("flac", 6)),
            &profile,
            AudioRoute::RollingHls,
            0,
        );
        let mut stored = fresh.clone();
        stored.reason = "an older release's wording".into();
        assert!(fresh.same_bytes(&stored));
        assert!(AudioDelivery::same_bytes_opt(Some(&fresh), Some(&stored)));
        assert!(AudioDelivery::same_bytes_opt(None, None));
        assert!(!AudioDelivery::same_bytes_opt(Some(&fresh), None));
        let copy = resolve_audio(Some(&source("aac", 2)), &profile, AudioRoute::RollingHls, 0);
        assert!(!fresh.same_bytes(&copy));
    }

    #[test]
    fn split_truehd_needs_the_sample_entry_and_a_receiver_or_decoder_that_takes_its_channels() {
        let sink = |max_channels, passthrough| AudioSink {
            limits: None,
            evidence: None,
            codec: "truehd".into(),
            max_channels,
            passthrough,
            sample_rates_hz: vec![AUDIO_SAMPLE_RATE],
        };
        let mut claim = AudioClaim {
            decoders: vec!["aac".into()],
            sinks: vec![sink(8, true)],
            muxed_copy: None,
            hls_truehd_sample_entry: Some("mlpa".into()),
        };
        let truehd = source("truehd", 8);
        assert!(claim.admits_split_truehd(&truehd, 0));
        assert!(!claim.admits_split_truehd(&truehd, 40), "an offset encodes");
        assert!(!claim.admits_split_truehd(&source("dts", 8), 0));
        let mut rate = truehd.clone();
        rate.sample_rate = Some(96_000);
        assert!(!claim.admits_split_truehd(&rate, 0));
        claim.sinks = vec![sink(6, true)];
        assert!(
            !claim.admits_split_truehd(&truehd, 0),
            "8 channels exceed the sink"
        );
        claim.sinks = vec![sink(8, false)];
        assert!(
            !claim.admits_split_truehd(&truehd, 0),
            "decoding is not passthrough"
        );
        // A client that decodes TrueHD itself takes the rendition whatever
        // its output reproduces: the decode ceiling, not the route, is judged.
        let decoder = |max_channels, decode_max_channels| AudioSink {
            limits: None,
            evidence: Some(AudioSinkEvidence {
                decode: true,
                decode_max_channels,
                ..AudioSinkEvidence::default()
            }),
            ..sink(max_channels, false)
        };
        claim.sinks = vec![decoder(2, Some(8))];
        assert!(
            claim.admits_split_truehd(&truehd, 0),
            "a 7.1 decoder on a stereo output"
        );
        assert!(!claim.admits_split_truehd(&truehd, 40), "an offset encodes");
        assert!(!claim.admits_split_truehd(&rate, 0));
        claim.sinks = vec![decoder(2, Some(6))];
        assert!(
            !claim.admits_split_truehd(&truehd, 0),
            "8 channels exceed the decoder"
        );
        claim.sinks = vec![decoder(2, None)];
        assert!(
            !claim.admits_split_truehd(&truehd, 0),
            "an unstated decode ceiling is the output's channel count"
        );
        claim.sinks = vec![decoder(8, None)];
        assert!(
            !claim.admits_split_truehd(&truehd, 0),
            "a claim that states no decode ceiling keeps the receiver rule"
        );
        // Other codecs' receiver capabilities cannot veto copying TrueHD
        // to a client whose own decoder takes it.
        for codec in ["ac3", "dts"] {
            let mut receiver = sink(6, true);
            receiver.codec = codec.into();
            receiver.evidence = Some(AudioSinkEvidence {
                passthrough: true,
                ..AudioSinkEvidence::default()
            });
            claim.sinks = vec![decoder(2, Some(8)), receiver];
            assert!(claim.valid_snapshot());
            assert!(claim.admits_split_truehd(&truehd, 0), "{codec} receiver");
        }
        claim.sinks = vec![decoder(2, Some(8))];
        claim.hls_truehd_sample_entry = None;
        assert!(!claim.admits_split_truehd(&truehd, 0));
        claim.sinks = vec![sink(8, true)];
        assert!(!claim.admits_split_truehd(&truehd, 0));
    }

    /// A client that decodes to a stereo output (a laptop on its speakers)
    /// states what its decoder takes apart from what the output reproduces.
    fn stereo_output_decoder(codecs: &[&str], decode_max_channels: Option<u8>) -> DeviceProfile {
        let sinks: Vec<_> = codecs.iter().map(|codec| (*codec, 2)).collect();
        let mut profile = versioned(&sinks);
        for sink in profile.audio_sink_claims.values_mut() {
            if let Some(evidence) = &mut sink.evidence {
                evidence.decode_max_channels = decode_max_channels;
            }
        }
        profile
    }

    #[test]
    fn mixed_apple_decoder_ceilings_keep_paired_vod_stereo() {
        let mut apple = stereo_output_decoder(&["aac", "ac3", "eac3", "alac", "mp3"], None);
        for (codec, ceiling) in [("ac3", 6), ("mp3", 2)] {
            apple
                .audio_sink_claims
                .get_mut(codec)
                .expect("Apple codec fixture")
                .evidence
                .as_mut()
                .expect("versioned sink evidence")
                .decode_max_channels = Some(ceiling);
        }
        let input = source("truehd", 8);
        for route in [
            AudioRoute::Progressive,
            AudioRoute::RollingHls,
            AudioRoute::SplitAudio,
        ] {
            let delivery = resolve_audio(Some(&input), &apple, route, 0);
            assert_eq!(
                delivery.presentation_identity(),
                Some(("ac3", 6)),
                "{route:?}"
            );
        }
        let paired = resolve_audio(Some(&input), &apple, AudioRoute::EncodedVod, 0);
        assert_eq!(paired.presentation_identity(), Some(("aac", 2)));
    }

    /// The fallback ranks encode to what the client's decoder takes, not to
    /// what its output reproduces: a decoder on a stereo output is sent the
    /// source's surround layout and folds it itself. The muxed, split and
    /// rolling packagers agree when the source needs the same fallback; the
    /// muxed remux alone is qualified for a FLAC bed and keeps it.
    /// A claim that states no decode ceiling, and a
    /// receiver that only passes the bitstream through, keep their answers.
    #[test]
    fn a_decoder_is_encoded_for_at_its_decode_ceiling_not_its_output_channels() {
        let codecs = ["aac", "ac3", "eac3", "flac", "truehd", "dts"];
        let laptop = tested_lossless(stereo_output_decoder(&codecs, Some(8)));
        let mut dts_ma = source("dts", 8);
        dts_ma.profile = Some("DTS-HD MA".into());
        let mut truehd = source("truehd", 8);
        dts_ma.channel_layout = Some("7.1".into());
        truehd.channel_layout = Some("7.1".into());
        let routes = [
            AudioRoute::Progressive,
            AudioRoute::SplitAudio,
            AudioRoute::RollingHls,
        ];
        for input in [&dts_ma, &truehd] {
            let split = resolve_audio(Some(input), &laptop, AudioRoute::SplitAudio, 0);
            // The muxed remux is qualified for a FLAC bed, so it keeps the
            // source's eight channels for the decoder to fold.
            assert_eq!(
                resolve_audio(Some(input), &laptop, AudioRoute::Progressive, 0)
                    .presentation_identity(),
                Some(("flac", 8)),
                "{}",
                input.codec
            );
            for route in [AudioRoute::SplitAudio, AudioRoute::RollingHls] {
                let delivery = resolve_audio(Some(input), &laptop, route, 0);
                assert_eq!(
                    delivery.action,
                    AudioAction::Encode {
                        codec: "eac3".into(),
                        channels: 6,
                        layout: Some("5.1".into()),
                        bitrate_kbps: 640,
                        sample_rate: AUDIO_SAMPLE_RATE,
                    },
                    "{} on {route:?}",
                    input.codec
                );
                assert!(delivery.valid_snapshot());
                assert!(delivery.same_bytes(&split), "{route:?} matches split");
            }
            // Once a packager is qualified for the encoded stream, the
            // lossless rank keeps all eight channels.
            let lossless =
                lossless_at_layout(input, &laptop, AudioRoute::Progressive, 8, |_, _, _, _| {
                    true
                })
                .expect("lossless at the source layout");
            assert_eq!(lossless.codec(), Some("flac"));
            assert_eq!(lossless.presentation_identity(), Some(("flac", 8)));
        }
        // Codecs carried by all three packagers stay at their source layout.
        for input in [source("eac3", 6), source("ac3", 6), source("aac", 6)] {
            for route in routes {
                assert_eq!(
                    resolve_audio(Some(&input), &laptop, route, 0).action,
                    AudioAction::Copy {
                        codec: input.codec.clone(),
                        channels: 6
                    },
                    "{} on {route:?}",
                    input.codec
                );
            }
        }
        // Without E-AC-3 or AC-3 the AAC tail takes the decoder's layout too.
        let aac_only = stereo_output_decoder(&["aac"], Some(8));
        assert!(matches!(
            resolve_audio(Some(&dts_ma), &aac_only, AudioRoute::RollingHls, 0).action,
            AudioAction::Encode { ref codec, channels: 6, bitrate_kbps: 320, .. } if codec == "aac"
        ));

        // A claim that states no decode ceiling is encoded for at its
        // output's channel count, as before.
        let unstated = stereo_output_decoder(&codecs, None);
        for route in routes {
            let delivery = resolve_audio(Some(&dts_ma), &unstated, route, 0);
            assert!(
                matches!(
                    delivery.action,
                    AudioAction::Encode { ref codec, channels: 2, bitrate_kbps: 160, .. }
                        if codec == "aac"
                ),
                "{route:?}: {delivery:?}"
            );
            assert!(
                lossless_at_layout(&dts_ma, &unstated, route, 8, |_, _, _, _| true).is_none(),
                "{route:?}"
            );
        }

        // A stated ceiling also bounds a copy; an unstated one never did.
        let eight = source("aac", 8);
        let six = stereo_output_decoder(&["aac"], Some(6));
        assert!(resolve_audio(Some(&eight), &six, AudioRoute::RollingHls, 0).transcodes());
        assert!(!six.allows_audio_stream(&eight));
        assert!(matches!(
            resolve_audio(Some(&eight), &unstated, AudioRoute::RollingHls, 0).action,
            AudioAction::Copy { channels: 8, .. }
        ));
        assert!(unstated.allows_audio_stream(&eight));
        assert!(laptop.allows_audio_stream(&eight));

        // A route that passes AC-3 through to a receiver as 5.1 keeps it:
        // the E-AC-3 decoder would only fold the same 5.1 to stereo.
        let mut soundbar = laptop.clone();
        if let Some(sink) = soundbar.audio_sink_claims.get_mut("ac3") {
            sink.max_channels = 8;
            sink.passthrough = true;
            if let Some(evidence) = &mut sink.evidence {
                evidence.passthrough = true;
            }
        }
        for route in routes {
            assert!(
                matches!(
                    resolve_audio(Some(&dts_ma), &soundbar, route, 0).action,
                    AudioAction::Encode { ref codec, channels: 6, .. } if codec == "ac3"
                ),
                "{route:?}"
            );
            assert!(
                lossless_at_layout(
                    &dts_ma,
                    &soundbar,
                    AudioRoute::Progressive,
                    8,
                    |_, _, _, _| true
                )
                .is_none(),
                "a stereo fold of FLAC does not displace the receiver's surround"
            );
        }

        // A receiver that only passes E-AC-3 through at two channels is not
        // a decoder: the route still bounds the encode.
        let mut receiver = stereo_output_decoder(&["aac", "eac3"], None);
        receiver.claimed_audio_decoders.remove("eac3");
        if let Some(sink) = receiver.audio_sink_claims.get_mut("eac3") {
            sink.passthrough = true;
            sink.evidence = Some(AudioSinkEvidence {
                passthrough: true,
                ..AudioSinkEvidence::default()
            });
        }
        assert!(matches!(
            resolve_audio(Some(&dts_ma), &receiver, AudioRoute::RollingHls, 0).action,
            AudioAction::Encode { ref codec, channels: 2, .. } if codec == "aac"
        ));
    }

    /// Every server gate re-checks a stored claim with `valid_snapshot`; a
    /// versioned claim must pass it and keep its evidence in the profile, and
    /// a claim with evidence on only some sinks must still be refused.
    #[test]
    fn a_versioned_claim_survives_its_own_snapshot_check() {
        let sink = |codec: &str, evidence: Option<AudioSinkEvidence>| AudioSink {
            limits: None,
            codec: codec.into(),
            max_channels: 8,
            passthrough: evidence.is_some_and(|e| e.passthrough),
            sample_rates_hz: vec![48_000],
            evidence,
        };
        let passthrough = AudioSinkEvidence {
            passthrough: true,
            objects: true,
            ..AudioSinkEvidence::default()
        };
        let decode = AudioSinkEvidence {
            decode: true,
            ..AudioSinkEvidence::default()
        };
        let caps = DeviceCaps {
            v: DeviceCaps::VERSION,
            audio: vec!["aac".into(), "eac3".into()],
            audio_sinks: vec![sink("eac3", Some(passthrough)), sink("aac", Some(decode))],
            audio_sink_version: Some(DeviceCaps::AUDIO_SINK_EVIDENCE_VERSION),
            ..DeviceCaps::default()
        };
        let claim = AudioClaim::from_caps(&caps)
            .expect("versioned caps validate")
            .expect("a claim");
        assert!(
            claim.valid_snapshot(),
            "a versioned claim must pass its snapshot check"
        );
        assert!(claim.profile().audio_sink_version_claimed());
        assert!(!serde_json::to_string(&claim)
            .expect("serialize claim")
            .contains("decode_max_channels"));

        // A stated decode ceiling survives the stored claim and reaches the
        // profile apart from the output's channel count.
        let mut stereo_output = caps.clone();
        stereo_output.audio_sinks[1].max_channels = 2;
        stereo_output.audio_sinks[1].evidence = Some(AudioSinkEvidence {
            decode_max_channels: Some(8),
            ..decode
        });
        let stated = AudioClaim::from_caps(&stereo_output)
            .expect("a stated decode ceiling validates")
            .expect("a claim");
        assert!(stated.valid_snapshot());
        let restored: AudioClaim =
            serde_json::from_str(&serde_json::to_string(&stated).expect("serialize claim"))
                .expect("restore claim");
        assert_eq!(restored, stated);
        assert!(restored.valid_snapshot());
        let profile = restored.profile();
        let aac = &profile.audio_sink_claims["aac"];
        assert_eq!((aac.max_channels, aac.decode_channels()), (2, Some(8)));
        assert_eq!(aac.channel_ceiling(), 8);

        let mut half = claim.clone();
        half.sinks[1].evidence = None;
        assert!(!half.valid_snapshot(), "evidence stays all-or-nothing");

        let legacy = AudioClaim::from_caps(&DeviceCaps {
            v: DeviceCaps::VERSION,
            audio_sinks: vec![sink("eac3", None)],
            ..DeviceCaps::default()
        })
        .expect("legacy caps validate")
        .expect("a claim");
        assert!(legacy.valid_snapshot());
        assert!(!legacy.profile().audio_sink_version_claimed());
    }

    #[test]
    fn versioned_sink_evidence_is_all_or_nothing_and_leaves_legacy_bytes_alone() {
        let sink =
            |codec: &str, passthrough: bool, evidence: Option<AudioSinkEvidence>| AudioSink {
                limits: None,
                codec: codec.into(),
                max_channels: 8,
                passthrough,
                sample_rates_hz: vec![48_000],
                evidence,
            };
        let receiver = AudioSinkEvidence {
            passthrough: true,
            objects: true,
            ..AudioSinkEvidence::default()
        };
        let decoder = AudioSinkEvidence {
            decode: true,
            ..AudioSinkEvidence::default()
        };

        // The legacy claim is untouched: no evidence, no version, and no new
        // keys on the wire, so stored and replayed documents keep their bytes.
        let mut caps = DeviceCaps {
            audio_sinks: vec![sink("eac3", true, None)],
            ..DeviceCaps::default()
        };
        assert_eq!(caps.validate_audio_sinks(), Ok(()));
        let wire = serde_json::to_value(&caps).expect("serialize legacy caps");
        assert!(wire.get("audio_sink_version").is_none());
        assert!(wire["audio_sinks"][0].get("evidence").is_none());
        let legacy: AudioSink = serde_json::from_value(serde_json::json!({
            "codec": "eac3", "max_channels": 6, "passthrough": true
        }))
        .expect("legacy sink");
        assert_eq!(legacy.evidence, None);

        // A versioned claim carries evidence on every sink.
        caps.audio_sink_version = Some(DeviceCaps::AUDIO_SINK_EVIDENCE_VERSION);
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sinks entries require evidence under audio_sink_version")
        );
        caps.audio_sinks = vec![
            sink("truehd", true, Some(receiver)),
            sink("aac", false, Some(decoder)),
        ];
        assert_eq!(caps.validate_audio_sinks(), Ok(()));
        let round_trip: DeviceCaps =
            serde_json::from_value(serde_json::to_value(&caps).expect("serialize"))
                .expect("deserialize");
        assert_eq!(round_trip.audio_sink_version, Some(2));
        assert_eq!(round_trip.audio_sinks[0].evidence, Some(receiver));

        // The legacy flag must agree with the evidence it summarises.
        caps.audio_sinks[0].passthrough = false;
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sinks passthrough must match its evidence")
        );
        caps.audio_sinks[0].passthrough = true;

        // Evidence names a way to reproduce the codec.
        caps.audio_sinks[1].evidence = Some(AudioSinkEvidence::default());
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sinks evidence must name decode, offload or passthrough")
        );

        // Objects only for codecs that carry them.
        caps.audio_sinks[1].evidence = Some(AudioSinkEvidence {
            objects: true,
            ..decoder
        });
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sinks objects require a codec that carries object audio")
        );
        caps.audio_sinks[1].evidence = Some(decoder);

        // A decode ceiling belongs to a decoder and is a channel count.
        caps.audio_sinks[1].evidence = Some(AudioSinkEvidence {
            decode_max_channels: Some(8),
            ..decoder
        });
        assert_eq!(caps.validate_audio_sinks(), Ok(()));
        for ceiling in [0, 17] {
            caps.audio_sinks[1].evidence = Some(AudioSinkEvidence {
                decode_max_channels: Some(ceiling),
                ..decoder
            });
            assert_eq!(
                caps.validate_audio_sinks(),
                Err("audio_sinks decode_max_channels must be between 1 and 16")
            );
        }
        caps.audio_sinks[1].evidence = Some(decoder);
        caps.audio_sinks[0].evidence = Some(AudioSinkEvidence {
            decode_max_channels: Some(8),
            ..receiver
        });
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sinks decode_max_channels requires decode or offload")
        );
        caps.audio_sinks[0].evidence = Some(receiver);

        // Unknown versions and evidence without a version are refused.
        caps.audio_sink_version = Some(3);
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sink_version is not supported")
        );
        caps.audio_sink_version = None;
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sinks evidence requires audio_sink_version")
        );

        // The muxed HLS receiver claim stays on its own legacy shape.
        let hls = DeviceCaps {
            hls_audio_sinks: vec![sink("truehd", true, Some(receiver))],
            ..DeviceCaps::default()
        };
        assert!(hls.validate_hls_audio().is_err());
    }

    #[test]
    fn sink_claims_are_bounded_and_unambiguous() {
        let mut caps = DeviceCaps {
            audio_sinks: vec![
                AudioSink {
                    limits: None,
                    evidence: None,
                    codec: "eac3".into(),
                    max_channels: 6,
                    passthrough: true,
                    sample_rates_hz: vec![48_000],
                },
                AudioSink {
                    limits: None,
                    evidence: None,
                    codec: "EAC3".into(),
                    max_channels: 2,
                    passthrough: false,
                    sample_rates_hz: vec![48_000],
                },
            ],
            ..DeviceCaps::default()
        };
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sinks contains a duplicate codec")
        );
        caps.audio_sinks[1].codec = "bad codec".into();
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sinks contains an invalid codec")
        );
        caps.audio_sinks[1].codec = "aac".into();
        caps.audio_sinks[1].max_channels = 0;
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sinks max_channels must be between 1 and 16")
        );
        caps.audio_sinks[1].max_channels = 2;
        caps.audio_sinks[1].sample_rates_hz = vec![48_000, 48_000];
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sinks contains a duplicate sample rate")
        );
        caps.audio_sinks[1].sample_rates_hz = vec![1];
        assert_eq!(
            caps.validate_audio_sinks(),
            Err("audio_sinks contains an invalid sample rate")
        );
    }

    #[test]
    fn v2_sink_claims_feed_the_one_profile_translation() {
        let caps = DeviceCaps {
            audio_sinks: vec![AudioSink {
                limits: None,
                evidence: None,
                codec: "EAC3".into(),
                max_channels: 6,
                passthrough: true,
                sample_rates_hz: vec![48_000],
            }],
            ..DeviceCaps::default()
        };
        let profile = DeviceProfile::from_caps_v2(&caps);
        assert_eq!(profile.max_audio_channels.get("eac3"), Some(&6));
        assert!(!profile.audio_codecs.iter().any(|codec| codec == "eac3"));
        assert!(profile.audio_sink_claims["eac3"].passthrough);
    }

    #[test]
    fn sink_only_and_false_passthrough_do_not_authorize_copy() {
        for passthrough in [false, true] {
            let caps = DeviceCaps {
                audio_sinks: vec![AudioSink {
                    limits: None,
                    evidence: None,
                    codec: "eac3".into(),
                    max_channels: 6,
                    passthrough,
                    sample_rates_hz: vec![48_000],
                }],
                ..DeviceCaps::default()
            };
            let profile = DeviceProfile::from_caps_v2(&caps);
            let delivery = resolve_audio(
                Some(&source("eac3", 6)),
                &profile,
                AudioRoute::RollingHls,
                0,
            );
            assert_eq!(
                matches!(delivery.action, AudioAction::Copy { .. }),
                passthrough,
                "only a true passthrough claim can replace decoder evidence"
            );
        }
    }

    #[test]
    fn versioned_audio_evidence_overrides_legacy_decoder_names() {
        let mut caps = DeviceCaps {
            v: DeviceCaps::VERSION,
            audio: vec!["EAC3".into()],
            audio_sink_version: Some(DeviceCaps::AUDIO_SINK_EVIDENCE_VERSION),
            audio_sinks: vec![AudioSink {
                codec: "eac3".into(),
                limits: None,
                max_channels: 6,
                sample_rates_hz: vec![48_000],
                passthrough: true,
                evidence: Some(AudioSinkEvidence {
                    passthrough: true,
                    ..AudioSinkEvidence::default()
                }),
            }],
            ..DeviceCaps::default()
        };
        let check = |caps: &DeviceCaps, rate, admitted| {
            let mut track = source("eac3", 6);
            track.sample_rate = Some(rate);
            let claim = AudioClaim::from_caps(caps)
                .expect("valid route")
                .expect("explicit sink");
            for profile in [DeviceProfile::from_caps_v2(caps), claim.profile()] {
                assert_eq!(profile.allows_audio_stream(&track), admitted);
                for route in [AudioRoute::Progressive, AudioRoute::RollingHls] {
                    let delivery = resolve_audio(Some(&track), &profile, route, 0);
                    assert_eq!(!delivery.transcodes(), admitted, "{delivery:?}");
                }
            }
        };
        check(&caps, 48_000, true);
        check(&caps, 96_000, false);
        let profile = DeviceProfile::from_caps_v2(&caps);
        for count in [None, Some(0), Some(256)] {
            let mut input = source("eac3", 6);
            input.channels = count;
            assert!(!profile.allows_audio_stream(&input));
            let rejected = resolve_audio(Some(&input), &profile, AudioRoute::Progressive, 0);
            assert!(
                rejected.transcodes() && rejected.reason.contains("channel count"),
                "{rejected:?}"
            );
        }
        let mut high = source("eac3", 6);
        high.sample_rate = Some(96_000);
        assert!(
            resolve_audio(Some(&high), &profile, AudioRoute::Progressive, 0)
                .reason
                .contains("sample rate")
        );
        caps.audio_sinks[0].sample_rates_hz.clear();
        check(&caps, 48_000, false);
        caps.audio_sinks[0].sample_rates_hz.push(48_000);
        caps.audio_sink_version = None;
        caps.audio_sinks[0].evidence = None;
        check(&caps, 96_000, true);

        caps.audio.clear();
        caps.audio_sink_version = Some(DeviceCaps::AUDIO_SINK_EVIDENCE_VERSION);
        caps.audio_sinks[0].passthrough = false;
        for decode in [true, false] {
            caps.audio_sinks[0].evidence = Some(AudioSinkEvidence {
                decode,
                offload: !decode,
                ..AudioSinkEvidence::default()
            });
            check(&caps, 96_000, true);
        }
    }

    #[test]
    fn muxed_fmp4_audio_requires_container_and_decoder_or_receiver_evidence() {
        let mut caps = DeviceCaps {
            v: DeviceCaps::VERSION,
            audio: vec!["truehd".into(), "dts".into(), "mlp".into()],
            hls_audio_sample_entries: vec!["mlpa".into()],
            ..DeviceCaps::default()
        };
        let truehd = source("truehd", 8);
        let dts = source("dts", 6);
        let claim = |caps: &DeviceCaps, input: &AudioStream, offset_ms| {
            AudioClaim::for_muxed_copy(caps, Some(input), offset_ms)
                .expect("valid audio capabilities")
        };
        let truehd_claim = claim(&caps, &truehd, 0).expect("qualified TrueHD claim");
        assert!(claim(&caps, &dts, 0).is_none());
        assert!(claim(&caps, &source("mlp", 6), 0).is_none());
        assert!(claim(&caps, &truehd, 20).is_none());
        caps.hls_audio_sample_entries.push("mp4a.A9".into());
        assert!(claim(&caps, &dts, 0).is_some());

        let profile = truehd_claim.profile();
        let resolve = |input: &AudioStream, route| resolve_audio(Some(input), &profile, route, 0);
        assert_eq!(
            resolve(&truehd, truehd_claim.muxed_copy_route()).muxed_fmp4_copy_codec(),
            Some("truehd")
        );
        assert!(resolve(&truehd, AudioRoute::Progressive).transcodes());
        assert!(resolve(&truehd, AudioRoute::RollingHls).transcodes());
        assert!(resolve(&truehd, AudioRoute::EncodedVod).transcodes());
        let mut other_track = truehd.clone();
        other_track.index += 1;
        assert!(resolve(&other_track, truehd_claim.muxed_copy_route()).transcodes());

        // A decoder that states a ceiling under the source's channels does
        // not take the muxed copy; one that covers them does.
        let decoder = |decode_max_channels| AudioSink {
            limits: None,
            evidence: Some(AudioSinkEvidence {
                decode: true,
                decode_max_channels: Some(decode_max_channels),
                ..AudioSinkEvidence::default()
            }),
            codec: "truehd".into(),
            max_channels: 2,
            passthrough: false,
            sample_rates_hz: vec![48_000],
        };
        caps.audio_sink_version = Some(DeviceCaps::AUDIO_SINK_EVIDENCE_VERSION);
        caps.audio_sinks = vec![decoder(6)];
        assert!(claim(&caps, &truehd, 0).is_none_or(|claim| claim.muxed_copy.is_none()));
        caps.audio_sinks = vec![decoder(8)];
        assert!(claim(&caps, &truehd, 0).is_some_and(|claim| claim.muxed_copy.is_some()));
        caps.audio_sinks.clear();
        caps.audio_sink_version = None;

        caps.audio.clear();
        assert!(claim(&caps, &truehd, 0).is_none());
        caps.hls_audio_sinks = vec![AudioSink {
            limits: None,
            evidence: None,
            codec: "truehd".into(),
            max_channels: 8,
            passthrough: true,
            sample_rates_hz: vec![48_000],
        }];
        assert!(claim(&caps, &truehd, 0).is_some());
        let mut unsupported_rate = truehd.clone();
        unsupported_rate.sample_rate = Some(44_100);
        assert!(claim(&caps, &unsupported_rate, 0).is_none());
        for codec in ["dts", "dts-hd-ma"] {
            caps.hls_audio_sinks.push(AudioSink {
                limits: None,
                evidence: None,
                codec: codec.into(),
                max_channels: 8,
                passthrough: true,
                sample_rates_hz: vec![48_000],
            });
        }
        assert!(claim(&caps, &dts, 0).is_none());
        caps.hls_audio_sample_entries.clear();
        assert!(claim(&caps, &truehd, 0).is_none());

        let serialized = serde_json::to_string(&truehd_claim).expect("serialize TrueHD claim");
        let restored: AudioClaim = serde_json::from_str(&serialized).expect("restore TrueHD claim");
        assert_eq!(restored, truehd_claim);
        assert!(restored.without_muxed_copy().is_none());
        assert_eq!(
            canonical_producer_claim().without_muxed_copy(),
            Some(canonical_producer_claim()),
        );
        assert!(!serde_json::to_string(&canonical_producer_claim())
            .expect("serialize canonical producer claim")
            .contains("muxed_copy"));
    }

    #[test]
    fn a_passthrough_copy_requires_known_compatible_source_and_sink_sample_rates() {
        // A client that decodes resamples (decision 6); an undecoded
        // bitstream reaches the receiver at its own rate, so it must match.
        let mut profile = claimed(&[("aac", 6)]);
        profile.claimed_audio_decoders.clear();
        if let Some(sink) = profile.audio_sink_claims.get_mut("aac") {
            sink.passthrough = true;
        }
        let mut input = source("aac", 6);
        input.sample_rate = None;
        assert!(resolve_audio(Some(&input), &profile, AudioRoute::RollingHls, 0).transcodes());

        input.sample_rate = Some(44_100);
        assert!(resolve_audio(Some(&input), &profile, AudioRoute::RollingHls, 0).transcodes());

        input.sample_rate = Some(48_000);
        assert!(matches!(
            resolve_audio(Some(&input), &profile, AudioRoute::RollingHls, 0).action,
            AudioAction::Copy { .. }
        ));
    }
}
