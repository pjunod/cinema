//! A Plex token that cannot be printed by accident.

use std::fmt;

/// A plex.tv account token or a per-server access token.
///
/// `Debug` shows only that a token is present; there is no `Display` and no
/// `Serialize`, so a token cannot reach a log line, an error message or an
/// HTTP response body without an explicit [`PlexToken::expose`] call.
#[derive(Clone, PartialEq, Eq)]
pub struct PlexToken(String);

impl PlexToken {
    /// Wrap a token. Empty strings are refused: Plex never issues one, and an
    /// empty `X-Plex-Token` header would silently mean "anonymous".
    pub fn new(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        (!value.trim().is_empty()).then_some(Self(value))
    }

    /// The raw value, for the one place it is used: the outbound header, or
    /// the sealing call that stores it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for PlexToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PlexToken(<redacted>)")
    }
}

impl<'de> serde::Deserialize<'de> for PlexToken {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        PlexToken::new(raw).ok_or_else(|| serde::de::Error::custom("empty Plex token"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_the_value() {
        let t = PlexToken::new("secret-value-123").expect("token");
        assert_eq!(format!("{t:?}"), "PlexToken(<redacted>)");
        assert!(!format!("{:?}", Some(t)).contains("secret"));
    }

    #[test]
    fn empty_tokens_are_refused() {
        assert!(PlexToken::new("").is_none());
        assert!(PlexToken::new("  ").is_none());
        assert!(serde_json::from_str::<PlexToken>("\"\"").is_err());
    }
}
