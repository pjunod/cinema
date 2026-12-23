//! Shared source object identity and scanner metadata checks.

use std::fs::Metadata;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

/// Stat-backed identity used by the existing `s1` source attestation namespace.
/// This is metadata, not evidence that a particular descriptor was retained.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceIdentity {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime: i64,
    pub mtime_nsec: i64,
    pub ctime: i64,
    pub ctime_nsec: i64,
}

impl SourceIdentity {
    pub const fn from_fields(
        dev: u64,
        ino: u64,
        size: u64,
        mtime: i64,
        mtime_nsec: i64,
        ctime: i64,
        ctime_nsec: i64,
    ) -> Self {
        Self {
            dev,
            ino,
            size,
            mtime,
            mtime_nsec,
            ctime,
            ctime_nsec,
        }
    }

    #[cfg(unix)]
    pub fn from_metadata(metadata: &Metadata) -> Self {
        Self::from_fields(
            metadata.dev(),
            metadata.ino(),
            metadata.size(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
    }

    /// Preserve the existing source-attestation field order and `s1` prefix.
    pub fn render_s1(self) -> String {
        format!(
            "s1:{}:{}:{}:{}:{}:{}:{}",
            self.dev, self.ino, self.size, self.mtime, self.mtime_nsec, self.ctime, self.ctime_nsec
        )
    }

    /// The strict inverse of [`Self::render_s1`]: exactly the text
    /// `render_s1` produces for the parsed identity. A non-canonical spelling
    /// of the same numbers (`+1`, `007`, `-0`) is `None`, so a parsed version
    /// always renders back to the exact frozen string core compares.
    pub fn parse_s1(text: &str) -> Option<Self> {
        Self::parse_fields(text.strip_prefix("s1:")?).filter(|parsed| parsed.render_s1() == text)
    }

    /// The seven colon-separated fields of [`Self::render_s1`] without its
    /// prefix: the bare object version an engine or executable is pinned by.
    /// Seven bounded decimal fields fit in at most 146 bytes, including the
    /// separators and the sign of the two signed timestamps.
    pub fn parse_fields(text: &str) -> Option<Self> {
        if text.len() > 146 {
            return None;
        }
        let mut fields = text.split(':');
        let mut unsigned = || fields.next()?.parse::<u64>().ok();
        let (dev, ino, size) = (unsigned()?, unsigned()?, unsigned()?);
        let mut signed = || fields.next()?.parse::<i64>().ok();
        let (mtime, mtime_nsec, ctime, ctime_nsec) = (signed()?, signed()?, signed()?, signed()?);
        if fields.next().is_some() {
            return None;
        }
        Some(Self::from_fields(
            dev, ino, size, mtime, mtime_nsec, ctime, ctime_nsec,
        ))
    }

    /// Match the scanner's size and whole-second modified-time semantics.
    pub fn scanner_matches(metadata: &Metadata, expected_size: i64, expected_mtime: i64) -> bool {
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
            .unwrap_or(0);
        metadata.len() == expected_size.max(0) as u64 && modified == expected_mtime
    }
}

#[cfg(test)]
mod tests {
    use super::SourceIdentity;

    #[test]
    fn parse_s1_is_the_exact_inverse_of_render_s1() {
        let identity = SourceIdentity::from_fields(
            u64::MAX,
            42,
            7_340_032,
            -1_700_000_000,
            999_999_999,
            i64::MAX,
            0,
        );
        let rendered = identity.render_s1();
        assert_eq!(SourceIdentity::parse_s1(&rendered), Some(identity));
        let bare = rendered.strip_prefix("s1:").expect("rendered s1 prefix");
        assert_eq!(SourceIdentity::parse_fields(bare), Some(identity));
        for malformed in [
            "",
            "s1:",
            "1:2:3:4:5:6:7",
            "s2:1:2:3:4:5:6:7",
            "s1:1:2:3:4:5:6",
            "s1:1:2:3:4:5:6:7:8",
            "s1:-1:2:3:4:5:6:7",
            "s1:1:2:3:4:5:6:x",
            "s1:1:2:3:4:5::7",
        ] {
            assert_eq!(SourceIdentity::parse_s1(malformed), None, "{malformed:?}");
        }
        let oversized = format!("s1:{}", "0".repeat(147));
        assert_eq!(SourceIdentity::parse_s1(&oversized), None);
    }

    #[test]
    fn parse_s1_refuses_non_canonical_numbers_that_parse_fields_accepts() {
        for spelled in [
            "s1:+1:2:3:4:5:6:7",
            "s1:007:2:3:4:5:6:7",
            "s1:1:2:3:+4:5:6:7",
            "s1:1:2:3:-0:5:6:7",
            "s1:1:2:3:04:5:6:7",
        ] {
            assert_eq!(SourceIdentity::parse_s1(spelled), None, "{spelled:?}");
            // The bare engine/executable pin keeps its lenient field parse.
            let bare = spelled.strip_prefix("s1:").expect("s1 prefix");
            assert!(SourceIdentity::parse_fields(bare).is_some(), "{bare:?}");
        }
        assert!(SourceIdentity::parse_s1("s1:0:0:0:0:0:0:0").is_some());
    }
}
