//! Source decision request and reply wire types.
use plurxd_media_core::transcode::source_playback::SourcePlaybackTarget;
use serde::Deserialize;
use serde_json::Value;

/// Receiver-supplied end-to-end estimate. Never a Source-local network prior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkRate {
    pub down_kbps: u32,
    pub age_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkFit {
    pub measured: bool,
    pub link_kbps: Option<u32>,
    pub delivered_kbps: u32,
    pub original_kbps: Option<u32>,
    pub link_bound: bool,
    pub original_fits: Option<bool>,
}

#[derive(serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDecisionRequest {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_link"
    )]
    pub link: Option<LinkRate>,
    pub reference: SourcePlaybackTarget,
    pub caps: plurx_core::playback::DeviceCaps,
    pub audio: Option<i64>,
    pub subtitle: Option<i64>,
    pub audio_offset_ms: Option<i64>,
    pub force: Option<String>,
}

fn present_link<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<LinkRate>, D::Error> {
    LinkRate::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDecisionReply {
    pub protocol: u8,
    pub reference: SourcePlaybackTarget,
    #[serde(deserialize_with = "bounded_decision_value")]
    pub decision: serde_json::Value,
}

/// Bound JSON heap shape while parsing the peer body, before a generic Value
/// or the typed mirror can allocate an attacker-sized tree. Duplicate keys
/// cannot change the accepted engine object through last-key-wins behavior.
pub fn bounded_decision_value<'de, D: serde::Deserializer<'de>>(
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
    use serde_json::json;

    #[test]
    fn shared_link_rate_is_typed_on_decision_and_start() {
        let reference = json!({
            "server_id": uuid::Uuid::new_v4(), "catalogue_epoch": uuid::Uuid::new_v4(),
            "library_id":"1","item_id":"2","file_id":"3","revision":"d".repeat(64),
        });
        let target = serde_json::from_value(reference.clone()).unwrap();
        let mut decision = json!({"reference":reference,"caps":{"v":2}});
        let mut start =
            json!({"reference":reference,"session":{"request_id":uuid::Uuid::new_v4()}});
        let check = |decision: &Value, start: &Value, expected: bool| {
            assert_eq!(
                super::super::start_decode::validate_source_start_request(
                    &serde_json::to_vec(start).unwrap(),
                    &target
                )
                .is_ok(),
                expected,
                "{start}"
            );
            assert_eq!(
                serde_json::from_value::<SourceDecisionRequest>(decision.clone()).is_ok(),
                expected,
                "{decision}"
            );
        };
        check(&decision, &start, true);
        for (link, valid) in [
            (json!({"down_kbps":20000,"age_ms":100}), true),
            (json!({"down_kbps":20000}), false),
            (json!({"down_kbps":-1,"age_ms":100}), false),
            (json!({"down_kbps":1,"age_ms":100,"prior_kbps":1}), false),
        ] {
            decision["link"] = link.clone();
            start["link"] = link;
            check(&decision, &start, valid);
        }
    }
}
