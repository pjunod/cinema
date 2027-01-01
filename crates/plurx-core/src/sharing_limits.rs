//! Shared playback policy. Inheritance within one server is distinct from
//! negotiation across servers: Rob's share can allow more than the default.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SharedPlaybackLimits {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "height")]
    pub max_height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_bitrate_kbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_hdr: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_dolby_vision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_dv_processing: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when_over_limit: Option<WhenOverLimit>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "streams")]
    pub max_streams: Option<u8>,
}

fn height<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    match Option::deserialize(d)? {
        v @ (None | Some(480 | 720 | 1080 | 1440 | 2160)) => Ok(v),
        _ => Err(serde::de::Error::custom(
            "unsupported shared playback height",
        )),
    }
}

fn streams<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u8>, D::Error> {
    match Option::deserialize(d)? {
        v @ (None | Some(1..=4)) => Ok(v),
        _ => Err(serde::de::Error::custom(
            "shared stream count outside 1..=4",
        )),
    }
}

impl SharedPlaybackLimits {
    pub fn receiver_valid(self) -> bool {
        self.when_over_limit.is_none() && self.max_streams.is_none()
    }

    pub fn inherit(self, default: Self) -> Self {
        Self {
            max_height: self.max_height.or(default.max_height),
            max_bitrate_kbps: self.max_bitrate_kbps.or(default.max_bitrate_kbps),
            allow_hdr: self.allow_hdr.or(default.allow_hdr),
            allow_dolby_vision: self.allow_dolby_vision.or(default.allow_dolby_vision),
            allow_dv_processing: self.allow_dv_processing.or(default.allow_dv_processing),
            when_over_limit: self.when_over_limit.or(default.when_over_limit),
            max_streams: self.max_streams.or(default.max_streams),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WhenOverLimit {
    Convert,
    DontOffer,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitParty {
    Source,
    Receiver,
    Device,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reduction {
    Resolution,
    Bitrate,
    Hdr,
    DolbyVision,
    DvProcessing,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BoundBy {
    pub max_height: Option<LimitParty>,
    pub max_bitrate_kbps: Option<LimitParty>,
    pub allow_hdr: Option<LimitParty>,
    pub allow_dolby_vision: Option<LimitParty>,
    pub allow_dv_processing: Option<LimitParty>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsBlock {
    pub effective: SharedPlaybackLimits,
    pub bound_by: BoundBy,
    pub reduced: Vec<Reduction>,
}

/// Attribute ties to the Source first, then the Receiver. A permission of
/// true never binds. The planner fills reduced from the actual delivered plan.
pub fn merge_limits(
    source: SharedPlaybackLimits,
    receiver: SharedPlaybackLimits,
    device: SharedPlaybackLimits,
) -> LimitsBlock {
    use LimitParty::*;
    let mut result = LimitsBlock::default();
    let effective = &mut result.effective;
    effective.when_over_limit = source.when_over_limit;
    effective.max_streams = source.max_streams;
    for (party, limits) in [(Source, source), (Receiver, receiver), (Device, device)] {
        macro_rules! minimum {
            ($field:ident, $binds:expr) => {
                if let Some(value) = limits
                    .$field
                    .filter(|v| effective.$field.is_none_or(|previous| *v < previous))
                {
                    effective.$field = Some(value);
                    result.bound_by.$field = ($binds)(value).then_some(party);
                }
            };
        }
        minimum!(max_height, |_| true);
        minimum!(max_bitrate_kbps, |_| true);
        minimum!(allow_hdr, |v: bool| !v);
        minimum!(allow_dolby_vision, |v: bool| !v);
        minimum!(allow_dv_processing, |v: bool| !v);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, Value};

    fn limits(v: Value) -> SharedPlaybackLimits {
        from_value(v).unwrap()
    }

    #[test]
    fn limits_inherit_within_party_and_intersect_across_parties() {
        use LimitParty::*;
        let empty = limits(json!({}));
        assert_eq!(merge_limits(empty, empty, empty), LimitsBlock::default());
        let defaults = limits(json!({"max_height":1080, "max_streams":2, "allow_hdr":false}));
        let source = limits(json!({"max_height":2160, "max_streams":null, "allow_hdr":true}))
            .inherit(defaults);
        assert_eq!(source.max_height, Some(2160));
        assert!(!source.receiver_valid());
        let receiver = limits(
            json!({"max_height":1440, "max_bitrate_kbps":12000, "allow_dolby_vision":false}),
        );
        let device = limits(
            json!({"max_height":1440, "max_bitrate_kbps":8000, "allow_dv_processing":false}),
        );
        let result = merge_limits(source, receiver, device);
        assert_eq!(
            result.bound_by,
            BoundBy {
                max_height: Some(Receiver),
                max_bitrate_kbps: Some(Device),
                allow_hdr: None,
                allow_dolby_vision: Some(Receiver),
                allow_dv_processing: Some(Device)
            }
        );
        assert_eq!(
            result.effective,
            limits(
                json!({"max_height":1440,"max_bitrate_kbps":8000,"max_streams":2,"allow_hdr":true,"allow_dolby_vision":false,"allow_dv_processing":false})
            )
        );
        let deny = limits(json!({"allow_hdr":false}));
        assert_eq!(
            merge_limits(deny, source, deny).bound_by.allow_hdr,
            Some(Source)
        );
    }

    #[test]
    fn limits_wire_is_closed_and_bounded() {
        for bad in [
            json!({"max_height":540}),
            json!({"max_streams":0}),
            json!({"max_streams":5}),
            json!({"max_bitrate_kbps":-1}),
            json!({"when_over_limit":"deny"}),
            json!({"allow_dv":true}),
        ] {
            assert!(from_value::<SharedPlaybackLimits>(bad).is_err());
        }
    }

    #[test]
    fn limits_mockups_match_the_wire() {
        let examples: Value =
            serde_json::from_str(include_str!("../../../tests/sharing/limits-fixtures.json"))
                .unwrap();
        for side in ["exports", "imports"] {
            let default = limits(
                examples["defaults"][if side == "exports" {
                    "source_default"
                } else {
                    "receiver_default"
                }]
                .clone(),
            );
            for row in examples[side].as_object().unwrap().values() {
                let custom: Option<SharedPlaybackLimits> =
                    from_value(row["limits"].clone()).unwrap();
                let resolved = custom.unwrap_or_default().inherit(default);
                assert_eq!(resolved, limits(row["effective"].clone()));
                if side == "imports" {
                    assert!(resolved.receiver_valid());
                }
            }
        }
        for row in examples["decisions"].as_object().unwrap().values() {
            if let Some(block) = row.get("limits") {
                let decoded: LimitsBlock = from_value(block.clone()).unwrap();
                assert_eq!(json!(decoded), *block);
            }
        }
    }
}
