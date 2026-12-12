//! Revision-bound reading state wire types and Readium locator normalization.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct RevisionDto {
    pub size: i64,
    pub mtime: i64,
}

const MAX_LOCATOR_BYTES: usize = 32 * 1024;
const MAX_HREF_BYTES: usize = 2 * 1024;

#[derive(Deserialize)]
pub struct ReadingQuery {
    pub file_id: i64,
}

#[derive(Deserialize)]
pub struct PutReadingRequest {
    #[serde(deserialize_with = "deserialize_i64_number_or_text")]
    pub file_id: i64,
    pub revision: RevisionDto,
    pub locator: Value,
    pub progression: f64,
    pub completed: bool,
    #[serde(default)]
    pub recorded_at: Option<i64>,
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

/// Validation failures are mapped to HTTP responses by the route handler.
#[derive(Debug)]
pub enum LocatorError {
    Invalid(String),
    TooLarge(String),
    Json(serde_json::Error),
}

fn validate_href(href: &str) -> Result<(), LocatorError> {
    if href.is_empty() || href.len() > MAX_HREF_BYTES || href.trim() != href {
        return Err(LocatorError::Invalid(
            "locator href must be a non-empty relative publication path".to_owned(),
        ));
    }
    if href.chars().any(char::is_control) || href.contains('\\') || href.starts_with('/') {
        return Err(LocatorError::Invalid(
            "locator href must be a normalized relative publication path".to_owned(),
        ));
    }
    let path = href.split(['?', '#']).next().unwrap_or_default();
    let lowercase = path.to_ascii_lowercase();
    if path.is_empty()
        || path.contains(':')
        || lowercase.contains("%2e")
        || lowercase.contains("%2f")
        || lowercase.contains("%5c")
        || path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(LocatorError::Invalid(
            "locator href must be a normalized relative publication path".to_owned(),
        ));
    }
    Ok(())
}

pub fn validate_locator(locator: &Value) -> Result<String, LocatorError> {
    let mut locator = locator.clone();
    let object = locator
        .as_object_mut()
        .ok_or_else(|| LocatorError::Invalid("locator must be a JSON object".to_owned()))?;
    if object.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(LocatorError::Invalid(
            "locator.version must be 1".to_owned(),
        ));
    }
    let href = object
        .get("href")
        .and_then(Value::as_str)
        .ok_or_else(|| LocatorError::Invalid("locator.href must be a string".to_owned()))?;
    validate_href(href)?;

    if let Some(locations) = object.get("locations") {
        let locations = locations.as_object().ok_or_else(|| {
            LocatorError::Invalid("locator.locations must be a JSON object".to_owned())
        })?;
        if locations.contains_key("totalProgression") && locations.contains_key("total_progression")
        {
            return Err(LocatorError::Invalid(
                "locator.locations must not contain both totalProgression and total_progression"
                    .to_owned(),
            ));
        }
        for key in ["progression", "totalProgression"] {
            let value = locations.get(key).or_else(|| {
                (key == "totalProgression")
                    .then(|| locations.get("total_progression"))
                    .flatten()
            });
            if let Some(value) = value {
                let value = value
                    .as_f64()
                    .filter(|value| value.is_finite())
                    .ok_or_else(|| {
                        LocatorError::Invalid(format!("locator.locations.{key} must be a number"))
                    })?;
                if !(0.0..=1.0).contains(&value) {
                    return Err(LocatorError::Invalid(format!(
                        "locator.locations.{key} must be between 0 and 1"
                    )));
                }
            }
        }
    }

    // Apple requests use the API-wide snake-case encoder. Accept that wire
    // spelling, then persist the Readium locator's canonical camel-case key.
    if let Some(locations) = object.get_mut("locations").and_then(Value::as_object_mut) {
        if let Some(total_progression) = locations.remove("total_progression") {
            locations.insert("totalProgression".to_owned(), total_progression);
        }
    }

    let json = serde_json::to_string(&locator).map_err(LocatorError::Json)?;
    if json.len() > MAX_LOCATOR_BYTES {
        return Err(LocatorError::TooLarge(format!(
            "locator exceeds the {MAX_LOCATOR_BYTES}-byte limit"
        )));
    }
    Ok(json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn href_must_stay_inside_the_publication() {
        for valid in ["chapter.xhtml", "Text/chapter-2.xhtml#section"] {
            validate_href(valid).unwrap_or_else(|error| panic!("{valid}: {error:?}"));
        }
        for invalid in [
            "../secret",
            "/absolute",
            "https://example.com/chapter",
            "Text//chapter.xhtml",
            "Text/%2e%2e/secret",
            "Text\\chapter.xhtml",
        ] {
            assert!(validate_href(invalid).is_err(), "accepted {invalid}");
        }
    }

    #[test]
    fn apple_snake_case_total_progression_is_stored_canonically() {
        let locator = serde_json::json!({
            "version": 1,
            "href": "chapter.xhtml",
            "locations": {"progression": 0.25, "total_progression": 0.5}
        });
        let canonical = validate_locator(&locator).expect("snake-case locator should be accepted");
        let stored: Value =
            serde_json::from_str(&canonical).expect("validated locator should remain JSON");
        assert_eq!(stored["locations"]["totalProgression"], 0.5);
        assert!(stored["locations"].get("total_progression").is_none());
    }

    #[test]
    fn reading_writes_accept_lossless_decimal_file_ids() {
        let request: PutReadingRequest = serde_json::from_value(serde_json::json!({
            "file_id": "9223372036854775807",
            "revision": {"size": 10, "mtime": 20},
            "locator": {"version": 1, "href": "chapter.xhtml"},
            "progression": 0.5,
            "completed": false
        }))
        .expect("decimal file id");
        assert_eq!(request.file_id, i64::MAX);

        let numeric: PutReadingRequest = serde_json::from_value(serde_json::json!({
            "file_id": 42,
            "revision": {"size": 10, "mtime": 20},
            "locator": {"version": 1, "href": "chapter.xhtml"},
            "progression": 0.5,
            "completed": false
        }))
        .expect("legacy numeric file id");
        assert_eq!(numeric.file_id, 42);
    }
}
