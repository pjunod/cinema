//! Closed owned decoder for the complete actual engine decision wire.
pub(crate) use crate::sharing::decision_wire::bounded_decision_value;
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<crate::sharing::decision_wire::LinkFit>,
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
            || decoded.prior_kbps.is_some_and(|rate| {
                decoded.fit.as_ref().and_then(|fit| fit.link_kbps) != Some(rate)
            })
            || decoded.fit.as_ref().is_some_and(|fit| {
                fit.measured != fit.link_kbps.is_some()
                    || fit.link_kbps == Some(0)
                    || (fit.original_fits.is_some()
                        && (!fit.measured || fit.original_kbps.is_none()))
            })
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

#[cfg(test)]
mod tests {
    use super::*;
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
