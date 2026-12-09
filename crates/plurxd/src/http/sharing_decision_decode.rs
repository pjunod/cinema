//! Closed owned decoder for the complete actual engine decision wire.
use plurx_core::sharing_resources::SharingResourceUnsupported;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AudioTrackDto {
    pub index: i64,
    pub codec: String,
    pub channels: Option<i64>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SubtitleTrackSource {
    Embedded,
    Downloaded,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SubTrackDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<SubtitleTrackSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    downloaded_subtitle_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    ai: bool,
    pub index: i64,
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    pub forced: bool,
    pub text: bool,
    pub native: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceSummary {
    pub container: Option<String>,
    pub video_codec: Option<String>,
    pub video_profile: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub bit_depth: Option<i64>,
    pub hdr: Option<String>,
    pub hdr_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_profile: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_el_present: Option<bool>,
    pub bitrate: Option<i64>,
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    pub kind: String,
    pub label: String,
    pub start_ms: i64,
    pub end_ms: i64,

    pub chapter: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detector_version: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DecisionSelection {
    pub audio_index: Option<i64>,
    pub subtitle_index: Option<i64>,
    pub subtitle_requires_burn_in: bool,
    pub subtitle_burn_in_blocked_by_hdr: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_route: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum DownmixMatrix {
    RequiresLayoutMeasurement {
        source_channels: u8,
    },
    #[serde(rename = "lo_ro_5_1")]
    LoRo51,
    #[serde(rename = "lo_ro_7_1")]
    LoRo71,
    LimitedDefault {
        source_channels: u8,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum AudioAction {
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AudioDelivery {
    pub action: AudioAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downmix: Option<DownmixMatrix>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_index: Option<i64>,
    pub reason: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PlaybackMethod {
    DirectPlay,
    Remux,
    Transcode,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum DeliveryPlan {
    Direct {
        url: String,
    },
    Remux {
        url: String,
        sessions_url: String,
        aac: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        requires_hls: bool,
        preserve_dolby_vision: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        audio: Option<i64>,
    },
    Transcode {
        sessions_url: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        audio: Option<i64>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineDecision {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_aware_auto_protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_candidate_id: Option<plurx_core::playback::candidate::CandidateId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_candidates: Option<Vec<plurx_core::playback::candidate::QualityCandidate>>,
    pub file_id: i64,
    pub vod_indexed: bool,

    pub method: PlaybackMethod,
    pub reasons: Vec<String>,
    pub transcode_audio: bool,
    pub delivered_audio: AudioDelivery,
    pub preserve_dolby_vision: bool,
    #[serde(default)]
    pub convert_dolby_vision: bool,
    pub container: String,
    pub delivered_dynamic_range: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_dolby_vision_profile: Option<u8>,

    pub play_url: String,
    pub delivery: DeliveryPlan,
    pub source: SourceSummary,
    pub audio: Vec<AudioTrackDto>,
    pub subtitles: Vec<SubTrackDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<DecisionSelection>,
    pub markers: Vec<Marker>,
    pub audio_offset_ms: i64,
    pub declared_offset_ms: Option<i64>,
    pub ladder: Vec<Rung>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prior_kbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefer_segmented: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rung {
    height: i64,
    total_kbps: u32,
    peak_kbps: u32,
}

/// Retains the whole validated payload. Deserialization is private so raw
/// peer JSON never becomes an accepted decision without these checks.
pub(super) struct DecodedDecision(Value);
impl DecodedDecision {
    pub(super) fn parse(payload: Value, file_id: i64) -> Result<Self, SharingResourceUnsupported> {
        let decoded: EngineDecision =
            serde_json::from_value(payload.clone()).map_err(|_| SharingResourceUnsupported)?;
        if file_id < 0
            || decoded.file_id != file_id
            || decoded.prior_kbps.is_some()
            || !matches!(
                (&decoded.method, &decoded.delivery),
                (PlaybackMethod::DirectPlay, DeliveryPlan::Direct { .. })
                    | (PlaybackMethod::Remux, DeliveryPlan::Remux { .. })
                    | (PlaybackMethod::Transcode, DeliveryPlan::Transcode { .. })
            )
            || decoded.reasons.len() > 64
            || decoded.audio.len() > 64
            || decoded.subtitles.len() > 64
            || decoded.markers.len() > 512
            || decoded.ladder.len() > 64
            || decoded
                .quality_candidates
                .as_ref()
                .is_some_and(|values| values.len() > 64)
            || serde_json::to_value(&decoded).map_err(|_| SharingResourceUnsupported)? != payload
        {
            return Err(SharingResourceUnsupported);
        }
        Ok(Self(payload))
    }
    pub(super) fn into_payload(self) -> Value {
        self.0
    }
}

/// What a Plex pre-session decision is built from: catalogue facts and the
/// viewer's selection, never a transcoder (playback §4 "Decision").
pub(crate) struct PlexTranscodeFacts {
    /// Plex's part id, the file's canonical id.
    pub(crate) file_id: i64,
    pub(crate) file: plurx_core::sharing_catalogue_details::SourcePlayableFile,
    /// The audio track the viewer asked for, which the Start will ask for.
    pub(crate) requested_audio: Option<i64>,
    /// The audio track that plays: the request's, or the file's default.
    pub(crate) audio_index: Option<i64>,
    /// The subtitle that plays, burned in.
    pub(crate) subtitle_index: Option<i64>,
    /// The rungs the Plex Start accepts as heights.
    pub(crate) ladder: Vec<crate::transcode::Rung>,
    /// The viewer asked for the original (`force=original`), which Plex
    /// does not offer yet: the same transcode answers it.
    pub(crate) original_requested: bool,
}

/// ASS/SSA and `mov_text` carry text, but Plex can only burn them; every
/// other text codec is text a client can be handed.
fn plex_text_subtitle(codec: &str) -> bool {
    plurx_core::tracks::is_text_subtitle(codec)
        && !matches!(
            codec.to_ascii_lowercase().as_str(),
            "ass" | "ssa" | "mov_text"
        )
}

impl DecodedDecision {
    /// The Plex decision, built as the closed engine decision and checked
    /// exactly as a Source's is, so its shape cannot drift from Cinema's.
    /// Plex transcodes to H.264 and AAC in MPEG-TS, SDR, with every
    /// selected subtitle burned in: never `remux` (Apple and Android derive
    /// a copy from any other method), never a native subtitle rendition.
    pub(super) fn plex_transcode(
        facts: &PlexTranscodeFacts,
    ) -> Result<Self, SharingResourceUnsupported> {
        use plurx_plex::playback::{
            TRANSCODE_AUDIO_BITRATE_KBPS, TRANSCODE_AUDIO_CHANNELS, TRANSCODE_AUDIO_CODEC,
            TRANSCODE_AUDIO_SAMPLE_RATE,
        };
        let file = &facts.file;
        let sessions_url = format!("/api/v1/files/{}/hls/sessions", facts.file_id);
        let decision = EngineDecision {
            display_aware_auto_protocol: None,
            quality_candidate_id: None,
            // The Plex Start takes a height, never a candidate id: it
            // accepts no candidate, so none is offered.
            quality_candidates: None,
            file_id: facts.file_id,
            vod_indexed: false,
            method: PlaybackMethod::Transcode,
            reasons: std::iter::once(
                "Plex transcodes this title to H.264 and AAC in MPEG-TS; direct play from Plex is not offered yet".to_owned(),
            )
            .chain(facts.original_requested.then(|| {
                "The original is not offered from Plex yet: this plays at the source's height, and Plex copies H.264 video".to_owned()
            }))
            .collect(),
            transcode_audio: true,
            delivered_audio: AudioDelivery {
                action: AudioAction::Encode {
                    codec: TRANSCODE_AUDIO_CODEC.into(),
                    channels: TRANSCODE_AUDIO_CHANNELS,
                    layout: None,
                    bitrate_kbps: TRANSCODE_AUDIO_BITRATE_KBPS,
                    sample_rate: TRANSCODE_AUDIO_SAMPLE_RATE,
                },
                downmix: None,
                source_index: None,
                reason: format!(
                    "Every Plex Start asks Plex to encode the audio as {TRANSCODE_AUDIO_CODEC}, at most {TRANSCODE_AUDIO_CHANNELS} channels, {TRANSCODE_AUDIO_SAMPLE_RATE} Hz and {TRANSCODE_AUDIO_BITRATE_KBPS} kb/s; Plex chooses the exact encoding within those limits"
                ),
            },
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            container: "mpegts".into(),
            delivered_dynamic_range: "sdr".into(),
            delivered_dolby_vision_profile: None,
            play_url: sessions_url.clone(),
            delivery: DeliveryPlan::Transcode {
                sessions_url,
                audio: facts.requested_audio,
            },
            source: SourceSummary {
                container: file.container.clone(),
                video_codec: file.video_codec.clone(),
                video_profile: file.video_profile.clone(),
                width: file.width,
                height: file.height,
                bit_depth: file.bit_depth,
                hdr: file.hdr.clone(),
                hdr_format: file.hdr_format.clone(),
                dv_profile: file.dolby_vision.profile,
                dv_el_present: file.dolby_vision.el_present,
                bitrate: file.bitrate,
                duration_ms: file.duration_ms,
                frame_rate: None,
            },
            audio: file
                .audio_streams
                .iter()
                .map(|track| AudioTrackDto {
                    index: track.index,
                    codec: track.codec.clone(),
                    channels: track.channels,
                    language: track.language.clone(),
                    title: track.title.clone(),
                    default: track.default,
                })
                .collect(),
            subtitles: file
                .subtitle_streams
                .iter()
                .map(|track| SubTrackDto {
                    source: None,
                    downloaded_subtitle_id: None,
                    ai: false,
                    index: track.index,
                    codec: track.codec.clone(),
                    language: track.language.clone(),
                    title: track.title.clone(),
                    default: track.default,
                    forced: track.forced,
                    text: plex_text_subtitle(&track.codec),
                    native: false,
                    overlay: None,
                })
                .collect(),
            selection: Some(DecisionSelection {
                audio_index: facts.audio_index,
                subtitle_index: facts.subtitle_index,
                subtitle_requires_burn_in: facts.subtitle_index.is_some(),
                subtitle_burn_in_blocked_by_hdr: false,
                subtitle_route: None,
            }),
            markers: Vec::new(),
            // The Plex Start applies no audio offset.
            audio_offset_ms: 0,
            declared_offset_ms: None,
            ladder: facts
                .ladder
                .iter()
                .map(|rung| Rung {
                    height: rung.height,
                    total_kbps: rung.total_kbps,
                    peak_kbps: rung.peak_kbps,
                })
                .collect(),
            prior_kbps: None,
            prefer_segmented: None,
        };
        let payload = serde_json::to_value(&decision).map_err(|_| SharingResourceUnsupported)?;
        Self::parse(payload, facts.file_id)
    }
}

/// Bound JSON heap shape while parsing the peer body, before a generic Value
/// or the typed mirror can allocate an attacker-sized tree. Duplicate keys
/// cannot change the accepted engine object through last-key-wins behavior.
pub(crate) fn bounded_decision_value<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Value, D::Error> {
    use serde::de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor};
    struct Seed<'a> {
        left: &'a mut usize,
        depth: usize,
    }
    impl<'de> DeserializeSeed<'de> for Seed<'_> {
        type Value = Value;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
            if self.depth > 32 || *self.left == 0 {
                return Err(D::Error::custom("decision JSON shape exceeds bound"));
            }
            *self.left -= 1;
            d.deserialize_any(self)
        }
    }
    impl<'de> Visitor<'de> for Seed<'_> {
        type Value = Value;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("bounded engine JSON")
        }
        fn visit_bool<E: Error>(self, v: bool) -> Result<Value, E> {
            Ok(Value::Bool(v))
        }
        fn visit_i64<E: Error>(self, v: i64) -> Result<Value, E> {
            Ok(Value::Number(v.into()))
        }
        fn visit_u64<E: Error>(self, v: u64) -> Result<Value, E> {
            Ok(Value::Number(v.into()))
        }
        fn visit_f64<E: Error>(self, v: f64) -> Result<Value, E> {
            serde_json::Number::from_f64(v)
                .map(Value::Number)
                .ok_or_else(|| E::custom("invalid engine number"))
        }
        fn visit_str<E: Error>(self, v: &str) -> Result<Value, E> {
            Ok(Value::String(v.to_owned()))
        }
        fn visit_string<E: Error>(self, v: String) -> Result<Value, E> {
            Ok(Value::String(v))
        }
        fn visit_unit<E: Error>(self) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_none<E: Error>(self) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
            let mut values = Vec::new();
            while let Some(value) = seq.next_element_seed(Seed {
                left: self.left,
                depth: self.depth + 1,
            })? {
                values.push(value);
            }
            Ok(Value::Array(values))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
            let mut values = serde_json::Map::new();
            while let Some(key) = map.next_key::<String>()? {
                if key.len() > 128 || values.contains_key(&key) || *self.left == 0 {
                    return Err(A::Error::custom("invalid engine object shape"));
                }
                *self.left -= 1;
                let value = map.next_value_seed(Seed {
                    left: self.left,
                    depth: self.depth + 1,
                })?;
                values.insert(key, value);
            }
            Ok(Value::Object(values))
        }
    }
    Seed {
        left: &mut 16_384,
        depth: 0,
    }
    .deserialize(deserializer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plex_decision_is_a_closed_transcode_with_every_subtitle_burned() {
        use plurx_core::sharing_catalogue_details::{
            SourceAudioTrack, SourcePlayableFile, SourceSubtitleTrack,
        };
        let subtitle = |index, codec: &str| SourceSubtitleTrack {
            index,
            codec: codec.into(),
            language: None,
            title: None,
            default: false,
            forced: false,
            hearing_impaired: false,
        };
        let mut file = SourcePlayableFile {
            file_id: plurx_core::sharing::SourceId::parse("7").expect("id"),
            revision: plurx_core::sharing_catalogue_details::FileRevision::parse(&"a".repeat(64))
                .expect("revision"),
            size: "1".into(),
            duration_ms: Some(1000),
            container: Some("mkv".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: None,
            video_profile: None,
            field_order: None,
            width: Some(1920),
            height: Some(1080),
            bit_depth: Some(10),
            hdr: Some("hdr10".into()),
            hdr_format: Some("HDR10".into()),
            bitrate: Some(1000),
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            dolby_vision: plurx_core::sharing_catalogue_details::SourceDolbyVision {
                profile: None,
                level: None,
                bl_compat_id: None,
                el_present: None,
                rpu_present: None,
            },
            audio_offset_ms: 0,
            probed: true,
            audio_streams: Vec::new(),
            subtitle_streams: Vec::new(),
            chapters: Vec::new(),
            skip_regions: Vec::new(),
        };
        file.audio_streams = vec![SourceAudioTrack {
            index: 1,
            codec: "eac3".into(),
            channels: Some(6),
            sample_rate: None,
            language: None,
            title: None,
            default: true,
        }];
        file.subtitle_streams = vec![
            subtitle(2, "subrip"),
            subtitle(3, "ass"),
            subtitle(4, "mov_text"),
            subtitle(5, "hdmv_pgs_subtitle"),
        ];
        let facts = PlexTranscodeFacts {
            file_id: 7,
            file,
            requested_audio: None,
            audio_index: Some(1),
            subtitle_index: Some(3),
            ladder: crate::transcode::ladder(Some(1080)),
            original_requested: false,
        };
        let decision = DecodedDecision::plex_transcode(&facts)
            .expect("closed")
            .into_payload();
        assert_eq!(decision["method"], "transcode");
        assert_eq!(decision["play_url"], "/api/v1/files/7/hls/sessions");
        assert_eq!(decision["delivery"]["sessions_url"], decision["play_url"]);
        assert!(decision.get("quality_candidates").is_none());
        let text: Vec<_> = decision["subtitles"]
            .as_array()
            .expect("subtitles")
            .iter()
            .map(|t| (t["text"].as_bool(), t["native"].as_bool()))
            .collect();
        assert_eq!(
            text,
            [
                (Some(true), Some(false)),
                (Some(false), Some(false)),
                (Some(false), Some(false)),
                (Some(false), Some(false)),
            ]
        );
        assert_eq!(decision["selection"]["subtitle_requires_burn_in"], true);
        assert_eq!(decision["ladder"][0]["height"], 1080);
        // The file id is the decoder's: another one is refused.
        let mut other = DecodedDecision::plex_transcode(&facts)
            .expect("closed")
            .into_payload();
        other["file_id"] = serde_json::json!(8);
        assert!(DecodedDecision::parse(other, 7).is_err());
    }
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(deserialize_with = "bounded_decision_value")]
        decision: Value,
    }
    #[test]
    fn a_companion_audio_delivery_survives_the_closed_peer_decoder() {
        use plurx_core::playback::audio as core;
        for source_index in [None, Some(2)] {
            let delivery = core::AudioDelivery {
                action: core::AudioAction::Copy {
                    codec: "ac3".to_owned(),
                    channels: 6,
                },
                downmix: None,
                source_index,
                reason: "same-program companion".to_owned(),
            };
            let wire = serde_json::to_value(&delivery).expect("core delivery serializes");
            let mirrored: AudioDelivery =
                serde_json::from_value(wire.clone()).expect("the peer mirror accepts every field");
            assert_eq!(
                serde_json::to_value(&mirrored).expect("mirror serializes"),
                wire,
                "the mirror must reproduce the core delivery byte for byte"
            );
        }
    }
    #[test]
    fn sharing_decision_json_budget_refuses_duplicate_keys_depth_and_heap_amplification() {
        let good = serde_json::json!({"decision":[true]});
        let parsed: Envelope = serde_json::from_value(good).expect("small bounded value");
        assert_eq!(parsed.decision, serde_json::json!([true]));
        assert!(
            serde_json::from_str::<Envelope>(r#"{"decision":{"file_id":1,"file_id":2}}"#).is_err()
        );
        let accepted = serde_json::json!({"decision":vec![true;16_382]});
        assert!(serde_json::from_value::<Envelope>(accepted).is_ok());
        let amplified = serde_json::json!({"decision":vec![true;16_384]});
        assert!(serde_json::from_value::<Envelope>(amplified).is_err());
        let mut deep = Value::Bool(true);
        for _ in 0..33 {
            deep = Value::Array(vec![deep]);
        }
        assert!(serde_json::from_value::<Envelope>(serde_json::json!({"decision":deep})).is_err());
        assert!(serde_json::from_value::<Envelope>(
            serde_json::json!({"decision":{"x".repeat(129):true}})
        )
        .is_err());
    }
}
