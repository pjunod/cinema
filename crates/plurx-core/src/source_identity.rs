//! Shared source object identity and scanner metadata checks.

use std::collections::VecDeque;
use std::fs::Metadata;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long before hashing began a file's last change must lie before its
/// digest may be remembered. The kernel stamps mtime/ctime from a coarse
/// clock, so a same-size rewrite within one tick leaves the whole identity
/// unchanged; only a file that was already settled when hashing began can be
/// trusted to keep the bytes that were hashed under that identity.
const SETTLED_MARGIN: Duration = Duration::from_secs(1);

/// Enough for two engines at the largest dependency set a plan accepts.
const REMEMBERED_DIGESTS: usize = 512;

/// SHA-256 of installed programs and their libraries, by file identity.
///
/// Every admitted start on Linux binds FFmpeg's whole dependency set. Reading
/// those ~150 MB again costs over a second, and they change only on upgrade.
/// An upgrade replaces the file (new inode) and a write in place moves ctime,
/// so neither can match an entry. Process-lifetime, never persisted.
static DIGESTS: Mutex<VecDeque<(SourceIdentity, [u8; 32])>> = Mutex::new(VecDeque::new());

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

    /// Whether the file had settled before `hash_started`, by at least
    /// [`SETTLED_MARGIN`]. An unrepresentable ctime is never settled.
    pub fn settled_before(self, hash_started: SystemTime) -> bool {
        let (Ok(seconds), Ok(nanos)) = (u64::try_from(self.ctime), u32::try_from(self.ctime_nsec))
        else {
            return false;
        };
        if nanos >= 1_000_000_000 {
            return false;
        }
        let Some(changed) = UNIX_EPOCH.checked_add(Duration::new(seconds, nanos)) else {
            return false;
        };
        hash_started
            .checked_sub(SETTLED_MARGIN)
            .is_some_and(|cutoff| changed <= cutoff)
    }

    /// The digest this process already took of the file with this identity.
    /// The caller reads the identity from the file it holds.
    pub fn remembered_digest(self) -> Option<[u8; 32]> {
        DIGESTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(identity, _)| *identity == self)
            .map(|(_, digest)| *digest)
    }

    /// Remember a digest the caller read from a file that had this identity
    /// both before and after the read, unless it changed too recently.
    pub fn remember_digest(self, digest: [u8; 32], hash_started: SystemTime) {
        if !self.settled_before(hash_started) {
            return;
        }
        let mut digests = DIGESTS.lock().unwrap_or_else(PoisonError::into_inner);
        digests.retain(|(identity, _)| *identity != self);
        if digests.len() == REMEMBERED_DIGESTS {
            digests.pop_front();
        }
        digests.push_back((self, digest));
    }

    /// Drop a remembered digest that the file's bytes no longer match.
    pub fn forget_digest(self) {
        DIGESTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(identity, _)| *identity != self);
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
    fn a_digest_is_remembered_for_one_settled_identity_only() {
        let started = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        let at = |ino, ctime| SourceIdentity::from_fields(u64::MAX, ino, 9, 1, 0, ctime, 0);
        let settled = at(1, 1_700_000_000);
        settled.remember_digest([7; 32], started);
        assert_eq!(settled.remembered_digest(), Some([7; 32]));
        assert_eq!(
            at(2, 1_700_000_000).remembered_digest(),
            None,
            "a replacement"
        );
        assert_eq!(
            at(1, 1_700_000_001).remembered_digest(),
            None,
            "a write in place"
        );

        let fresh = at(3, 1_800_000_000);
        fresh.remember_digest([8; 32], started);
        assert_eq!(
            fresh.remembered_digest(),
            None,
            "changed within the clock tick"
        );

        settled.remember_digest([9; 32], started);
        assert_eq!(settled.remembered_digest(), Some([9; 32]));
        settled.forget_digest();
        assert_eq!(settled.remembered_digest(), None);
    }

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
