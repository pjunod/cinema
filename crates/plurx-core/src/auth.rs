//! Password hashing and login tokens.
//!
//! Passwords are hashed with Argon2id (REQ-USER-1). Login tokens are random
//! 256-bit values; only their SHA-256 hash is persisted, so a database leak
//! never exposes a usable token (defense in depth alongside the plurx "no
//! cloud, no shared secret" posture).

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use sha2::{Digest, Sha256};

use crate::error::AuthError;

/// Hash a password for storage. Returns a PHC string (algorithm + params +
/// salt + hash) suitable for [`verify_password`].
pub fn hash_password(password: &str) -> Result<String, AuthError> {
    let mut salt_bytes = [0u8; 16];
    getrandom::getrandom(&mut salt_bytes).map_err(|e| AuthError::Rng(e.to_string()))?;
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|e| AuthError::Hash(e.to_string()))?;
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| AuthError::Hash(e.to_string()))?;
    Ok(hash.to_string())
}

/// Verify a password against a stored PHC hash. Returns false on any parse or
/// mismatch — callers get a plain yes/no and cannot distinguish the reason.
pub fn verify_password(password: &str, phc: &str) -> bool {
    match PasswordHash::new(phc) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

/// Length of a playback handoff code: 32 random bytes as unpadded base64url.
pub const HANDOFF_CODE_LEN: usize = 43;

/// Generate a one-time playback handoff code: 32 random bytes, unpadded
/// base64url, so it travels in a URL query without escaping. Store only
/// [`hash_token`] of it.
pub fn generate_handoff_code() -> Result<String, AuthError> {
    use base64::Engine as _;
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| AuthError::Rng(e.to_string()))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// Whether `code` has the exact shape [`generate_handoff_code`] produces.
pub fn is_handoff_code(code: &str) -> bool {
    code.len() == HANDOFF_CODE_LEN
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Characters of a device sign-in code. No `0`, `1`, `I` or `O`, which people
/// misread off a television.
pub const SIGN_IN_CODE_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
/// Length of a device sign-in code, without the dash it is shown with.
pub const SIGN_IN_CODE_LEN: usize = 8;
// What makes a random byte modulo the alphabet's length uniform.
const _: () = assert!(256 % SIGN_IN_CODE_ALPHABET.len() == 0);

/// Generate a device sign-in code: eight uniformly random characters, 40
/// bits. Store only [`hash_token`] of it.
pub fn generate_sign_in_code() -> Result<String, AuthError> {
    let mut bytes = [0u8; SIGN_IN_CODE_LEN];
    getrandom::getrandom(&mut bytes).map_err(|e| AuthError::Rng(e.to_string()))?;
    Ok(bytes
        .into_iter()
        .map(|byte| {
            char::from(SIGN_IN_CODE_ALPHABET[usize::from(byte) % SIGN_IN_CODE_ALPHABET.len()])
        })
        .collect())
}

/// The code a person typed or scanned, as [`generate_sign_in_code`] made it:
/// case, dashes and spaces do not matter, anything else is `None`.
pub fn normalize_sign_in_code(input: &str) -> Option<String> {
    let mut code = String::with_capacity(SIGN_IN_CODE_LEN);
    for character in input.chars().filter(|c| !matches!(c, '-' | ' ')) {
        let byte = u8::try_from(character).ok()?.to_ascii_uppercase();
        if code.len() == SIGN_IN_CODE_LEN || !SIGN_IN_CODE_ALPHABET.contains(&byte) {
            return None;
        }
        code.push(char::from(byte));
    }
    (code.len() == SIGN_IN_CODE_LEN).then_some(code)
}

/// Generate a fresh opaque login token (hex-encoded 256-bit random value).
/// Hand this to the client; store only [`hash_token`] of it.
pub fn generate_token() -> Result<String, AuthError> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| AuthError::Rng(e.to_string()))?;
    Ok(hex::encode(bytes))
}

/// Prefix that marks a secret as an API key rather than a login token. The
/// extractor routes on it, so a key and a token can share one header without
/// either being tried against the other's table.
pub const API_KEY_PREFIX: &str = "plx_";

/// Prefix of a personal access token: a named, absolutely-expiring login
/// credential an account mints for itself (development sessions, scripts,
/// the `plurxd` command line). It is a login-token kind, not a key: it acts
/// as the account, on every route a sign-in opens. The prefix lets a person
/// recognise one in a shell history, and lets the minting route refuse a
/// caller that is itself presenting one.
pub const PERSONAL_ACCESS_TOKEN_PREFIX: &str = "plt_";

/// Generate a personal access token: `plt_` + 64 hex (256 random bits, the
/// same strength as a sign-in token). Store only [`hash_token`] of it.
pub fn generate_personal_access_token() -> Result<String, AuthError> {
    Ok(format!(
        "{PERSONAL_ACCESS_TOKEN_PREFIX}{}",
        generate_token()?
    ))
}

/// Whether a presented secret is shaped like a personal access token. Prefix
/// only: it never says whether the credential is valid.
pub fn is_personal_access_token(secret: &str) -> bool {
    secret.starts_with(PERSONAL_ACCESS_TOKEN_PREFIX)
}

/// Minimum age of an authentication activity timestamp before it is refreshed.
///
/// Authentication still performs an authority-consistent credential lookup on
/// every request. This window only coalesces the best-effort activity write so
/// repeated requests do not each append a Raft log entry.
pub const ACTIVITY_REFRESH_SECS: i64 = 60;

/// Whether an authentication activity timestamp is old enough to refresh.
pub fn activity_refresh_due(last_activity_at: Option<i64>, now: i64) -> bool {
    last_activity_at.is_none_or(|last| last < now.saturating_sub(ACTIVITY_REFRESH_SECS))
}

/// Default idle lifetime of a login token while "Sign-ins expire" is on.
pub const TOKEN_IDLE_DAYS_DEFAULT: i64 = 90;
/// The shortest window an administrator may choose. One day keeps the
/// sliding window far wider than both the 60-second activity coalescing
/// ([`ACTIVITY_REFRESH_SECS`]) and the five-minute cache-only admin proof, so
/// a token that just authenticated can never expire while a proof it
/// published is still live.
pub const TOKEN_IDLE_DAYS_MIN: i64 = 1;
/// Ten years: long enough to mean "practically never" without overflowing.
pub const TOKEN_IDLE_DAYS_MAX: i64 = 3_650;
const SECONDS_PER_DAY: i64 = 86_400;

/// Parse a stored idle-window setting. Absent, unparseable or out-of-range
/// values fall back to the default rather than to a surprise.
pub fn token_idle_days(stored: Option<&str>) -> i64 {
    stored
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|days| (TOKEN_IDLE_DAYS_MIN..=TOKEN_IDLE_DAYS_MAX).contains(days))
        .unwrap_or(TOKEN_IDLE_DAYS_DEFAULT)
}

/// The server-wide sign-in expiry policy while it is in force.
///
/// Expiry is a sliding window measured from the token's `last_seen_at` — the
/// same coalesced activity timestamp authentication already maintains, so the
/// policy adds no replicated write of its own. `since` is when expiry last
/// took effect (first start of a binary with the default on, or the moment an
/// administrator switched it back on); every token's clock starts no earlier
/// than that, so enabling expiry never signs a device out on the spot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenIdlePolicy {
    pub idle_days: i64,
    pub since: i64,
}

impl TokenIdlePolicy {
    /// Resolve the policy from its three stored settings. `None` means no
    /// token can expire: either an administrator turned expiry off (the
    /// switch defaults to on), or the start of its clock has not been
    /// recorded yet — and a clock that never started cannot run out.
    pub fn from_settings(
        enabled: Option<&str>,
        idle_days: Option<&str>,
        since: Option<&str>,
    ) -> Option<Self> {
        if !crate::store::stored_switch(enabled, true) {
            return None;
        }
        let since = since?.trim().parse::<i64>().ok()?;
        Some(Self {
            idle_days: token_idle_days(idle_days),
            since,
        })
    }

    /// When a token last seen at `last_seen_at` stops authenticating.
    pub fn expires_at(&self, last_seen_at: i64) -> i64 {
        last_seen_at
            .max(self.since)
            .saturating_add(self.idle_days.saturating_mul(SECONDS_PER_DAY))
    }

    /// Whether the token has been idle for the whole window at `now`.
    pub fn is_expired(&self, last_seen_at: i64, now: i64) -> bool {
        now >= self.expires_at(last_seen_at)
    }
}

/// Generate a fresh API key secret: `plx_` + 32 hex (16 random bytes).
///
/// Shorter than a login token by design — it is pasted between machines by a
/// human, and 128 bits is far past any brute-force concern for a credential
/// that only exists on a home network. Store only [`hash_token`] of it.
pub fn generate_api_key() -> Result<String, AuthError> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|e| AuthError::Rng(e.to_string()))?;
    Ok(format!("{API_KEY_PREFIX}{}", hex::encode(bytes)))
}

/// Whether a presented secret looks like an API key rather than a login
/// token. Prefix only — it says which table to look in, never whether the
/// credential is valid.
pub fn is_api_key(secret: &str) -> bool {
    secret.starts_with(API_KEY_PREFIX)
}

/// SHA-256 of a token, hex-encoded — the form stored in the database and
/// looked up on each request.
pub fn hash_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_codes_are_32_random_bytes_in_base64url() {
        use base64::Engine as _;
        let code = generate_handoff_code().expect("code");
        assert!(is_handoff_code(&code), "{code}");
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&code)
            .expect("base64url");
        assert_eq!(bytes.len(), 32);
        assert_ne!(code, generate_handoff_code().expect("second code"));
        assert!(!is_handoff_code(&code[1..]));
        assert!(!is_handoff_code(&format!("{}=", &code[1..])));
        assert!(!is_handoff_code(&generate_token().expect("login token")));
    }

    #[test]
    fn sign_in_codes_use_the_whole_alphabet_evenly() {
        let mut seen = std::collections::BTreeMap::new();
        for _ in 0..4_000 {
            let code = generate_sign_in_code().expect("code");
            assert_eq!(code.len(), SIGN_IN_CODE_LEN);
            assert_eq!(
                normalize_sign_in_code(&code).as_deref(),
                Some(code.as_str())
            );
            for byte in code.bytes() {
                *seen.entry(byte).or_insert(0_u32) += 1;
            }
        }
        // 32,000 draws: 1,000 expected of each character, and 300 away is
        // more than nine standard deviations.
        assert_eq!(seen.len(), SIGN_IN_CODE_ALPHABET.len());
        assert!(
            seen.values().all(|count| (700..1_300).contains(count)),
            "{seen:?}"
        );
    }

    #[test]
    fn sign_in_codes_normalize_what_people_type() {
        for typed in ["K7QM-2XRD", "k7qm2xrd", " k7qm 2xrd ", "K-7-Q-M-2-X-R-D"] {
            assert_eq!(
                normalize_sign_in_code(typed).as_deref(),
                Some("K7QM2XRD"),
                "{typed}"
            );
        }
        for wrong in [
            "",
            "K7QM-2XR",
            "K7QM-2XRDD",
            "K7QM-2XR0",
            "K7QM-2XRI",
            "K7QM_2XRD",
            "K7QM-2XR\u{e9}",
            "K7QM-2XR\u{212a}",
        ] {
            assert_eq!(normalize_sign_in_code(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn personal_access_tokens_carry_their_prefix_and_full_strength() {
        let token = generate_personal_access_token().expect("token");
        assert!(is_personal_access_token(&token), "{token}");
        assert_eq!(token.len(), PERSONAL_ACCESS_TOKEN_PREFIX.len() + 64);
        assert_ne!(token, generate_personal_access_token().expect("second"));
        // Neither of the other kinds is mistaken for one, and it is not a key.
        assert!(!is_personal_access_token(&generate_token().expect("login")));
        assert!(!is_personal_access_token(&generate_api_key().expect("key")));
        assert!(!is_api_key(&token));
    }

    #[test]
    fn password_roundtrip() {
        let hash = hash_password("hunter2").expect("hash");
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password("hunter2", &hash));
        assert!(!verify_password("hunter3", &hash));
        assert!(!verify_password("hunter2", "not a real hash"));
    }

    #[test]
    fn salts_differ_between_hashes() {
        let a = hash_password("same").expect("a");
        let b = hash_password("same").expect("b");
        assert_ne!(a, b, "each hash must use a fresh salt");
    }

    #[test]
    fn tokens_are_unique_and_hash_stably() {
        let t1 = generate_token().expect("t1");
        let t2 = generate_token().expect("t2");
        assert_ne!(t1, t2);
        assert_eq!(t1.len(), 64); // 32 bytes hex
        assert_eq!(hash_token(&t1), hash_token(&t1));
        assert_ne!(hash_token(&t1), hash_token(&t2));
        // Known-answer: SHA-256("") — guards against accidental algo change.
        assert_eq!(
            hash_token(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn activity_refresh_is_due_only_after_the_window() {
        assert!(activity_refresh_due(None, 1_000));
        assert!(!activity_refresh_due(Some(941), 1_000));
        assert!(!activity_refresh_due(Some(940), 1_000));
        assert!(activity_refresh_due(Some(939), 1_000));
        assert!(!activity_refresh_due(Some(1_001), 1_000));
    }

    const DAY: i64 = 86_400;

    #[test]
    fn expiry_switch_defaults_on_and_off_means_no_policy() {
        let since = Some("1000");
        assert_eq!(
            TokenIdlePolicy::from_settings(None, None, since),
            Some(TokenIdlePolicy {
                idle_days: TOKEN_IDLE_DAYS_DEFAULT,
                since: 1_000
            }),
            "an absent switch is the default: on, 90 days"
        );
        for off in ["0", "false", "off", " OFF "] {
            assert_eq!(
                TokenIdlePolicy::from_settings(Some(off), Some("5"), since),
                None
            );
        }
        assert_eq!(
            TokenIdlePolicy::from_settings(Some("1"), Some("30"), since).map(|p| p.idle_days),
            Some(30)
        );
    }

    #[test]
    fn a_clock_that_never_started_cannot_run_out() {
        assert_eq!(TokenIdlePolicy::from_settings(Some("1"), None, None), None);
        assert_eq!(
            TokenIdlePolicy::from_settings(Some("1"), None, Some("x")),
            None
        );
    }

    #[test]
    fn idle_days_outside_the_bounds_fall_back_to_the_default() {
        assert_eq!(token_idle_days(Some("0")), TOKEN_IDLE_DAYS_DEFAULT);
        assert_eq!(token_idle_days(Some("-3")), TOKEN_IDLE_DAYS_DEFAULT);
        assert_eq!(token_idle_days(Some("3651")), TOKEN_IDLE_DAYS_DEFAULT);
        assert_eq!(token_idle_days(Some("nope")), TOKEN_IDLE_DAYS_DEFAULT);
        assert_eq!(token_idle_days(Some(" 1 ")), 1);
        assert_eq!(token_idle_days(Some("3650")), 3_650);
    }

    #[test]
    fn the_window_slides_from_last_use_and_starts_no_earlier_than_since() {
        let policy = TokenIdlePolicy {
            idle_days: 90,
            since: 1_000 * DAY,
        };
        // Seen long before expiry took effect: the clock starts at `since`,
        // so enabling expiry does not sign this device out on the spot.
        assert_eq!(policy.expires_at(3), 1_090 * DAY);
        assert!(!policy.is_expired(3, 1_000 * DAY + 1));
        assert!(!policy.is_expired(3, 1_090 * DAY - 1));
        assert!(policy.is_expired(3, 1_090 * DAY));
        // Seen after `since`: the window slides from the last use.
        assert_eq!(policy.expires_at(1_050 * DAY), 1_140 * DAY);
        assert!(!policy.is_expired(1_050 * DAY, 1_139 * DAY));
        assert!(policy.is_expired(1_050 * DAY, 1_140 * DAY));
    }
}
