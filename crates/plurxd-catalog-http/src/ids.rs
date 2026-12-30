//! Lossless catalog identifiers at the JSON boundary.

use serde::Deserialize;

const JS_SAFE_INTEGER_MAX: i64 = 9_007_199_254_740_991;

/// Skip the decimal companion field when the numeric ID is safe in JavaScript.
pub fn js_id_text_is_redundant(value: &str) -> bool {
    value.parse::<i64>().is_ok_and(js_id_is_exact)
}

/// Whether JavaScript reads this numeric ID back unchanged.
#[must_use]
pub fn js_id_is_exact(id: i64) -> bool {
    (-JS_SAFE_INTEGER_MAX..=JS_SAFE_INTEGER_MAX).contains(&id)
}

/// Existing native clients send JSON numbers; the web reader sends the exact
/// decimal route spelling because JavaScript numbers cannot represent the
/// full signed 64-bit identifier range.
pub fn deserialize_i64_number_or_text<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum WireI64 {
        Number(i64),
        Text(String),
    }

    match WireI64::deserialize(deserializer)? {
        WireI64::Number(value) => Ok(value),
        WireI64::Text(value) => value.parse().map_err(serde::de::Error::custom),
    }
}

/// [`deserialize_i64_number_or_text`] for a list; the two spellings may mix.
pub fn deserialize_i64_list_number_or_text<'de, D>(deserializer: D) -> Result<Vec<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct Wire(#[serde(deserialize_with = "deserialize_i64_number_or_text")] i64);

    Ok(Vec::<Wire>::deserialize(deserializer)?
        .into_iter()
        .map(|id| id.0)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_companion_is_omitted_only_inside_the_safe_integer_range() {
        assert!(js_id_text_is_redundant(&JS_SAFE_INTEGER_MAX.to_string()));
        assert!(js_id_text_is_redundant(&(-JS_SAFE_INTEGER_MAX).to_string()));
        assert!(!js_id_text_is_redundant(
            &(JS_SAFE_INTEGER_MAX + 1).to_string()
        ));
        assert!(!js_id_text_is_redundant(
            &(-JS_SAFE_INTEGER_MAX - 1).to_string()
        ));
    }

    #[test]
    fn id_lists_accept_numbers_and_exact_text() {
        #[derive(Deserialize)]
        struct Body {
            #[serde(default, deserialize_with = "deserialize_i64_list_number_or_text")]
            add: Vec<i64>,
        }
        let body: Body =
            serde_json::from_str(r#"{"add":["3709357290608609363",7]}"#).expect("mixed ids");
        assert_eq!(body.add, vec![3_709_357_290_608_609_363, 7]);
        assert!(serde_json::from_str::<Body>("{}")
            .expect("no ids")
            .add
            .is_empty());
        assert!(serde_json::from_str::<Body>(r#"{"add":["tag"]}"#).is_err());
    }
}
