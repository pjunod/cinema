//! The detailed claim refines one v2 sink. Each row describes one tested
//! input on one path. In particular a PCM output ceiling is not a decoder
//! input ceiling, and two partial matches are never a match.
use super::{AudioSink, AudioStream};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioLimits {
    pub version: u8,
    pub paths: Vec<AudioPath>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    Passthrough,
    Offload,
    Decode,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceProfile {
    DtsCore,
    DtsHdMa,
    Truehd,
    Eac3,
    Ac3,
    AacLc,
    Flac,
    Alac,
    Mp3,
}

impl SourceProfile {
    pub(in crate::playback) fn codec(self) -> &'static str {
        match self {
            Self::DtsCore | Self::DtsHdMa => "dts",
            Self::Truehd => "truehd",
            Self::Eac3 => "eac3",
            Self::Ac3 => "ac3",
            Self::AacLc => "aac",
            Self::Flac => "flac",
            Self::Alac => "alac",
            Self::Mp3 => "mp3",
        }
    }
    pub(super) fn classify(stream: &AudioStream) -> Option<(Self, bool)> {
        let profile = stream
            .profile
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        Some(match (stream.codec.as_str(), profile.as_str()) {
            ("dts", "dts" | "dts core") => (Self::DtsCore, false),
            ("dts", "dts-hd ma") => (Self::DtsHdMa, false),
            ("dts", "dts-hd ma + dts:x" | "dts-hd ma + dts:x imax") => (Self::DtsHdMa, true),
            ("truehd", "dolby truehd" | "truehd") => (Self::Truehd, false),
            ("truehd", "dolby truehd + dolby atmos") => (Self::Truehd, true),
            ("eac3", "dolby digital plus" | "e-ac-3") => (Self::Eac3, false),
            ("eac3", "dolby digital plus + dolby atmos") => (Self::Eac3, true),
            ("aac", "lc" | "aac lc") => (Self::AacLc, false),
            ("ac3", "" | "dolby digital" | "ac-3") => (Self::Ac3, false),
            ("flac", "" | "flac") => (Self::Flac, false),
            ("alac", "" | "alac") => (Self::Alac, false),
            ("mp3", "" | "mp3") => (Self::Mp3, false),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Layout {
    #[serde(rename = "mono")]
    Mono,
    #[serde(rename = "stereo")]
    Stereo,
    #[serde(rename = "5.1")]
    Surround,
    #[serde(rename = "5.1(side)")]
    Side,
    #[serde(rename = "7.1")]
    Eight,
}
impl Layout {
    pub(in crate::playback) fn channels(self) -> u8 {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
            Self::Surround | Self::Side => 6,
            Self::Eight => 8,
        }
    }
    fn from_stream(s: &AudioStream) -> Option<Self> {
        let layout = match s.channel_layout.as_deref()? {
            "mono" => Self::Mono,
            "stereo" => Self::Stereo,
            "5.1" => Self::Surround,
            "5.1(side)" => Self::Side,
            "7.1" => Self::Eight,
            _ => return None,
        };
        (s.channels == Some(i64::from(layout.channels()))).then_some(layout)
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioPath {
    pub path: PathKind,
    pub profile: SourceProfile,
    pub layout: Layout,
    pub sample_rate_hz: u32,
    pub objects: bool,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct SourceFormat {
    pub profile: SourceProfile,
    pub layout: Layout,
    pub objects: bool,
}

impl SourceFormat {
    pub(in crate::playback) fn from_stream(s: &AudioStream) -> Option<Self> {
        let (profile, objects) = SourceProfile::classify(s)?;
        Some(Self {
            profile,
            layout: Layout::from_stream(s)?,
            objects,
        })
    }
}

impl AudioSink {
    pub(in crate::playback) fn generic_receiver_accepts(&self, s: &AudioStream) -> bool {
        if self.evidence.is_some()
            && !s
                .channels
                .is_some_and(|n| (1..=i64::from(self.max_channels)).contains(&n))
        {
            return false;
        }
        !s.codec.eq_ignore_ascii_case("dts")
            || SourceProfile::classify(s) == Some((SourceProfile::DtsCore, false))
    }

    /// Explain a rejected versioned sink from the same evidence used to
    /// admit the source. Legacy decoder names cannot change this diagnosis.
    pub(in crate::playback) fn rejection(&self, source: &AudioStream) -> Option<&'static str> {
        let evidence = self.evidence?;
        if self.limits.is_some() {
            return Some(
                "no single audio path accepts the source profile, layout, rate and objects",
            );
        }
        if evidence.passthrough && !evidence.decode && !evidence.offload {
            if !source
                .channels
                .is_some_and(|n| (1..=i64::from(self.max_channels)).contains(&n))
            {
                return Some("source channel count is unknown or exceeds the receiver limit");
            }
            if !self.generic_receiver_accepts(source) {
                return Some("receiver did not claim the source audio profile");
            }
            return Some("receiver did not claim the source sample rate");
        }
        Some("source audio exceeds the current decode or output limits")
    }
    pub(in crate::playback) fn validate_limits(&self) -> Result<(), &'static str> {
        let Some(limits) = &self.limits else {
            return Ok(());
        };
        let evidence = self.evidence.ok_or("audio limits require v2 evidence")?;
        if limits.version != 1 || limits.paths.is_empty() || limits.paths.len() > 128 {
            return Err("unsupported or unbounded audio limits");
        }
        let mut seen = std::collections::BTreeSet::new();
        for row in &limits.paths {
            let channels = row.layout.channels();
            let authorized = match row.path {
                PathKind::Decode => evidence.decode,
                PathKind::Offload => evidence.offload,
                PathKind::Passthrough => {
                    evidence.passthrough
                        && channels <= self.max_channels
                        && self.sample_rates_hz.contains(&row.sample_rate_hz)
                }
            };
            if !authorized
                || !self.codec.trim().eq_ignore_ascii_case(row.profile.codec())
                || !(8000..=768000).contains(&row.sample_rate_hz)
                || (row.objects && (!evidence.objects || row.profile == SourceProfile::DtsCore))
                || (row.path != PathKind::Passthrough
                    && evidence.decode_max_channels.is_some_and(|n| channels > n))
                || !seen.insert((row.profile, row.path, row.layout, row.sample_rate_hz))
            {
                return Err("invalid or duplicate audio path");
            }
        }
        // The fallback encoder preserves mono and otherwise can always
        // reduce to stereo. Both outputs use the canonical 48 kHz clock.
        if self.codec.trim().eq_ignore_ascii_case("aac")
            && ![Layout::Mono, Layout::Stereo].iter().all(|layout| {
                limits
                    .paths
                    .iter()
                    .any(|p| p.layout == *layout && p.sample_rate_hz == super::AUDIO_SAMPLE_RATE)
            })
        {
            return Err("detailed AAC requires mono and stereo at 48 kHz");
        }
        Ok(())
    }

    pub fn limits_heap_bytes(&self) -> Option<usize> {
        self.limits
            .as_ref()
            .map_or(0, |l| l.paths.capacity())
            .checked_mul(std::mem::size_of::<AudioPath>())
    }

    pub(in crate::playback) fn source_path(&self, s: &AudioStream) -> Option<PathKind> {
        let f = SourceFormat::from_stream(s)?;
        let rate = u32::try_from(s.sample_rate?).ok()?;
        self.format_path(f, rate)
    }

    pub(super) fn format_path(&self, f: SourceFormat, rate: u32) -> Option<PathKind> {
        self.limits
            .as_ref()?
            .paths
            .iter()
            .filter(|p| {
                p.profile == f.profile
                    && p.layout == f.layout
                    && p.sample_rate_hz == rate
                    && (!f.objects || p.objects)
            })
            .map(|p| p.path)
            .min()
    }

    pub fn admits_encoded(&self, channels: u8, rate: u32) -> bool {
        self.limits.as_ref().is_some_and(|l| {
            l.paths.iter().any(|p| {
                p.profile.codec() == self.codec
                    && p.sample_rate_hz == rate
                    && p.layout.channels() == channels
                    && p.layout != Layout::Side
            })
        })
    }
    pub(in crate::playback) fn lossless_path(&self, source: &AudioStream, rate: u32) -> bool {
        self.limits.as_ref().is_some_and(|l| {
            l.paths.iter().any(|p| {
                p.profile.codec() == self.codec
                    && p.sample_rate_hz == rate
                    && Some(p.layout) == Layout::from_stream(source)
                    && p.path != PathKind::Passthrough
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::{audio::AudioClaim, resolve_audio, DeviceCaps, DeviceProfile};
    use serde_json::json;

    fn caps() -> DeviceCaps {
        serde_json::from_value(json!({
            "v":2,"audio":["aac","dts"],"audio_sink_version":2,
            "hls_audio_sample_entries":["mp4a.A9"],
            "audio_sinks":[{"codec":"dts","max_channels":6,"passthrough":true,"sample_rates_hz":[48000],
            "evidence":{"decode":true,"passthrough":true,"offload":true,"objects":true},
            "limits":{"version":1,"paths":[
                {"path":"passthrough","profile":"dts_core","layout":"5.1","sample_rate_hz":48000,"objects":false},
                {"path":"offload","profile":"dts_hd_ma","layout":"7.1","sample_rate_hz":48000,"objects":false},
                {"path":"decode","profile":"dts_hd_ma","layout":"7.1","sample_rate_hz":96000,"objects":true}
            ]}}]
        })).expect("deserialize route")
    }
    fn source(profile: &str, layout: &str, channels: i64, rate: i64) -> AudioStream {
        AudioStream {
            codec: "dts".into(),
            profile: Some(profile.into()),
            channel_layout: Some(layout.into()),
            channels: Some(channels),
            sample_rate: Some(rate),
            ..Default::default()
        }
    }
    fn check(c: &DeviceCaps, s: &AudioStream, reason: Option<&str>) {
        let profile = DeviceProfile::from_caps_v2(c);
        assert_eq!(profile.allows_audio_stream(s), reason.is_some());
        let claim = AudioClaim::for_muxed_copy(c, Some(s), 0)
            .expect("valid caps")
            .expect("muxed claim");
        assert!(claim.valid_snapshot());
        let bytes = serde_json::to_vec(&claim).expect("serialize claim");
        let replay: AudioClaim = serde_json::from_slice(&bytes).expect("read sealed claim");
        let delivery = resolve_audio(Some(s), &replay.profile(), replay.muxed_copy_route(), 0);
        assert_eq!(delivery.transcodes(), reason.is_none(), "{delivery:?}");
        assert!(
            delivery
                .reason
                .contains(reason.unwrap_or("no single audio path")),
            "{delivery:?}"
        );
    }

    /// ffprobe names ordinary DTS 5.1 `5.1(side)`. A client that proves a
    /// six-channel passthrough track claims it under both names; the single
    /// `5.1` row of [`caps`] still refuses the side layout.
    #[test]
    fn a_six_channel_passthrough_claimed_under_both_names_copies_side_surrounds() {
        let mut c = caps();
        let side = source("DTS", "5.1(side)", 6, 48000);
        check(&c, &side, None);
        c.audio_sinks[0]
            .limits
            .as_mut()
            .expect("DTS paths")
            .paths
            .push(AudioPath {
                path: PathKind::Passthrough,
                profile: SourceProfile::DtsCore,
                layout: Layout::Side,
                sample_rate_hz: 48000,
                objects: false,
            });
        check(&c, &side, Some("receiver"));
        check(&c, &source("DTS", "5.1", 6, 48000), Some("receiver"));
        check(&c, &source("DTS-HD MA", "5.1(side)", 6, 48000), None);
    }

    #[test]
    fn sealed_copy_requires_the_original_path_on_replay() {
        let s = source("DTS", "5.1", 6, 48000);
        let mut claim = AudioClaim::for_muxed_copy(&caps(), Some(&s), 0)
            .expect("valid route")
            .expect("sealed route");
        let route = claim.muxed_copy_route();
        assert!(claim.valid_snapshot());
        claim.sinks[0].limits = None;
        assert!(!claim.valid_snapshot());
        claim.sinks.clear();
        claim.decoders.clear();
        assert!(resolve_audio(Some(&s), &claim.profile(), route, 0).transcodes());
    }

    #[test]
    fn detailed_truehd_receiver_needs_no_local_decoder() {
        let mut c = caps();
        c.audio = vec!["aac".into()];
        c.hls_truehd_sample_entry = Some("mlpa".into());
        let sink = &mut c.audio_sinks[0];
        sink.codec = "truehd".into();
        let e = sink.evidence.as_mut().expect("v2 evidence");
        e.decode = false;
        e.offload = false;
        let paths = &mut sink.limits.as_mut().expect("receiver limits").paths;
        paths.truncate(1);
        paths[0].profile = SourceProfile::Truehd;
        let mut s = source("TrueHD", "5.1", 6, 48000);
        s.codec = "truehd".into();
        let claim = AudioClaim::from_caps(&c)
            .expect("valid receiver")
            .expect("TrueHD claim");
        assert!(claim.admits_split_truehd(&s, 0));
        s.profile = Some("Dolby TrueHD + Dolby Atmos".into());
        assert!(!claim.admits_split_truehd(&s, 0));
    }

    #[test]
    fn detailed_aac_cannot_exclude_the_fallback_clock_or_mono() {
        let mut c = caps();
        let sink = &mut c.audio_sinks[0];
        sink.codec = "aac".into();
        let paths = &mut sink.limits.as_mut().expect("AAC limits").paths;
        paths.truncate(1);
        paths[0].profile = SourceProfile::AacLc;
        paths[0].layout = Layout::Stereo;
        assert!(sink.validate_limits().is_err());
        let paths = &mut sink.limits.as_mut().expect("AAC limits").paths;
        paths.push(AudioPath {
            layout: Layout::Mono,
            ..paths[0]
        });
        assert!(sink.validate_limits().is_ok());
        sink.limits.as_mut().expect("AAC limits").paths[0].sample_rate_hz = 44100;
        assert!(sink.validate_limits().is_err());
    }

    #[test]
    fn dts_core_does_not_grant_ma_or_cross_path_combinations() {
        let mut c = caps();
        let core = source("DTS", "5.1", 6, 48000);
        let ma = source("DTS-HD MA", "5.1", 6, 48000);
        check(&c, &core, Some("receiver"));
        check(&c, &ma, None);
        check(&c, &source("unknown", "5.1", 6, 48000), None);
        check(&c, &source("DTS", "5.1(side)", 6, 48000), None);
        check(&c, &source("DTS-HD MA", "5.1", 6, 96000), None);
        let frozen = AudioClaim::for_muxed_copy(&c, Some(&core), 0)
            .expect("valid DTS route")
            .expect("DTS claim");
        c.audio_sinks[0].limits.as_mut().expect("DTS paths").paths[0].profile =
            SourceProfile::DtsHdMa;
        check(&c, &ma, Some("receiver"));
        assert!(resolve_audio(
            Some(&ma),
            &DeviceProfile::from_caps_v2(&c),
            frozen.muxed_copy_route(),
            0
        )
        .transcodes());
        check(&c, &source("DTS-HD MA + DTS:X", "5.1", 6, 48000), None);
    }

    #[test]
    fn route_changes_remove_the_exact_decode_offload_or_receiver_path() {
        let mut c = caps();
        let local = source("DTS-HD MA", "7.1", 8, 96000);
        let offload = source("DTS-HD MA", "7.1", 8, 48000);
        let core = source("DTS", "5.1", 6, 48000);
        check(&c, &local, Some("local decode"));
        check(&c, &offload, Some("offload"));
        check(
            &c,
            &source("DTS-HD MA + DTS:X", "7.1", 8, 96000),
            Some("local decode"),
        );
        for (i, s) in [&core, &offload, &local].into_iter().enumerate() {
            let mut removed = c.clone();
            removed.audio_sinks[0]
                .limits
                .as_mut()
                .expect("route limits")
                .paths
                .remove(i);
            check(&removed, s, None);
        }
        c.audio_sinks[0]
            .limits
            .as_mut()
            .expect("route limits")
            .paths
            .remove(0);
        c.audio_sinks[0].max_channels = 2;
        c.audio_sinks[0].passthrough = false;
        c.audio_sinks[0]
            .evidence
            .as_mut()
            .expect("route evidence")
            .passthrough = false;
        check(&c, &local, Some("local decode"));
    }

    #[test]
    fn path_claims_are_bounded_canonical_and_absent_on_legacy_wire() {
        let mut c = caps();
        let claim = AudioClaim::from_caps(&c).expect("valid claim");
        c.audio_sinks[0]
            .limits
            .as_mut()
            .expect("route limits")
            .paths
            .reverse();
        assert_eq!(claim, AudioClaim::from_caps(&c).expect("reordered claim"));
        let l = c.audio_sinks[0].limits.as_mut().expect("route limits");
        l.paths.push(l.paths[0]);
        assert!(c.validate_audio_sinks().is_err());
        let mut c = caps();
        c.audio_sinks[0]
            .limits
            .as_mut()
            .expect("route limits")
            .version = 2;
        assert!(c.validate_audio_sinks().is_err());
        c.audio_sinks[0].limits = None;
        assert!(!serde_json::to_string(&c.audio_sinks[0])
            .expect("serialize legacy sink")
            .contains("limits"));
    }

    #[test]
    fn generic_dts_receiver_cannot_authorize_ma_through_legacy_audio() {
        let mut c = caps();
        let sink = &mut c.audio_sinks[0];
        sink.limits = None;
        let evidence = sink.evidence.as_mut().expect("receiver evidence");
        evidence.decode = false;
        evidence.offload = false;
        let ma = source("DTS-HD MA", "5.1", 6, 48000);
        let admits = |c: &DeviceCaps| {
            AudioClaim::for_muxed_copy(c, Some(&ma), 0)
                .expect("valid route")
                .expect("explicit sink")
                .muxed_copy
                .is_some()
        };
        assert!(!DeviceProfile::from_caps_v2(&c).allows_audio_stream(&ma));
        assert!(!admits(&c));
        c.audio.clear();
        c.audio_sinks[0].evidence.as_mut().expect("decoder").decode = true;
        assert!(DeviceProfile::from_caps_v2(&c).allows_audio_stream(&ma));
        assert!(admits(&c));
    }
}
