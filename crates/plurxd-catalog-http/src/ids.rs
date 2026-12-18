//! Lossless catalog identifiers at the JSON boundary.

use serde::Deserialize;

const JS_SAFE_INTEGER_MAX: i64 = 9_007_199_254_740_991;

/// Skip the decimal companion field when the numeric ID is safe in JavaScript.
pub fn js_id_text_is_redundant(value: &str) -> bool {
    value
        .parse::<i64>()
        .is_ok_and(|id| (-JS_SAFE_INTEGER_MAX..=JS_SAFE_INTEGER_MAX).contains(&id))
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
}
