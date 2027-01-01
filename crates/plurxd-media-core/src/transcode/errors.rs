use super::*;

// Daemon tests exercise these existing implementations across the crate
// boundary. Keep their ordinary visibility crate-local.
macro_rules! export_for_test_support {
    ($(#[$attribute:meta])* pub(crate) $($item:tt)+) => {
        #[cfg(feature = "test-support")]
        $(#[$attribute])*
        pub $($item)+

        #[cfg(not(feature = "test-support"))]
        $(#[$attribute])*
        pub(crate) $($item)+
    };
}
pub(super) use export_for_test_support;

const INITIAL_HARDWARE_CAPACITY_PREFIX: &str =
    "transcode capacity is temporarily unavailable: initial hardware VOD admission: ";

/// Emitted only by the exact rendition builder before it can open its
/// producer source or publish an attachment.
pub(crate) fn initial_hardware_capacity_error() -> String {
    format!("{INITIAL_HARDWARE_CAPACITY_PREFIX}the selected hardware recipe is busy")
}

pub fn is_initial_hardware_capacity_error(error: &str) -> bool {
    error.starts_with(INITIAL_HARDWARE_CAPACITY_PREFIX)
}

/// A capacity refusal a retry of the same request can outlive: a hardware
/// slot, a CPU share, a queue position or a gate that frees on its own.
pub(super) fn capacity_error(message: impl AsRef<str>) -> String {
    format!("{RETRYABLE_CAPACITY_PREFIX}{}", message.as_ref())
}

/// A capacity refusal no retry of the same request can outlive. It stays in
/// the capacity class, so every server-side consumer of that class (yield,
/// placement, peer status) is unchanged; only the viewer's answer differs.
pub(super) fn terminal_capacity_error(code: &'static str, message: impl AsRef<str>) -> String {
    debug_assert!(
        TERMINAL_CAPACITY_CODES.contains(&code),
        "a terminal capacity code must be one the start contract names: {code}"
    );
    format!("{RETRYABLE_CAPACITY_PREFIX}[{code}] {}", message.as_ref())
}

/// [`terminal_capacity_error`] for the HTTP mapping's tests.
#[cfg(any(test, feature = "test-support"))]
pub fn terminal_capacity_error_for_test(code: &'static str, message: &str) -> String {
    terminal_capacity_error(code, message)
}

pub fn replacement_deadline_error() -> String {
    terminal_capacity_error(
        REPLACEMENT_EXPIRED,
        "the replacement start expired before it could finish provisional work",
    )
}

export_for_test_support! {
    /// The start asked for a height this worker cannot encode right now; the
    /// request has to change (a smaller height), so re-posting it cannot help.
    pub(crate) const TRANSCODE_HEIGHT_UNAVAILABLE: &str = "transcode_height_unavailable";
}
export_for_test_support! {
    /// The start's own scratch grant is larger than the configured ceiling: no
    /// amount of other sessions ending makes room for it.
    pub(crate) const TRANSCODE_SCRATCH_EXHAUSTED: &str = "transcode_scratch_exhausted";
}
export_for_test_support! {
    /// The replacement start spent its own deadline before provisional work
    /// finished.
    pub(crate) const REPLACEMENT_EXPIRED: &str = "replacement_expired";
}
const TERMINAL_CAPACITY_CODES: [&str; 3] = [
    TRANSCODE_HEIGHT_UNAVAILABLE,
    TRANSCODE_SCRATCH_EXHAUSTED,
    REPLACEMENT_EXPIRED,
];
/// What a waitable refusal tells a client to wait before re-posting the same
/// request. Admission keeps no estimate of when a slot frees; this is eight
/// admission polls, long enough for a just-ended session to hand its slot back.
pub const CAPACITY_RETRY_AFTER_MS: u64 = 2_000;

/// The terminal capacity code `code` names, if it names one. A worker's
/// refusal crosses to the ingress as this code alone.
pub(crate) fn terminal_capacity_code(code: &str) -> Option<&'static str> {
    TERMINAL_CAPACITY_CODES
        .iter()
        .copied()
        .find(|known| *known == code)
}

/// What a capacity refusal tells the viewer's client to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapacityRefusal {
    /// Re-posting the same request after `retry_after_ms` can succeed.
    Waitable { retry_after_ms: u64 },
    /// No retry of the same request can succeed; the code says why.
    Terminal(&'static str),
}

/// Classify a refusal of the capacity class, with the sentence the viewer
/// should read. `None` for every other error.
pub fn capacity_refusal(error: &str) -> Option<(CapacityRefusal, &str)> {
    if is_replacement_wait_error(error) {
        return Some((
            CapacityRefusal::Waitable {
                retry_after_ms: REPLACEMENT_WAIT_RETRY_AFTER_SECS * 1_000,
            },
            error,
        ));
    }
    let rest = error.strip_prefix(RETRYABLE_CAPACITY_PREFIX)?;
    let terminal = rest
        .strip_prefix('[')
        .and_then(|tagged| tagged.split_once("] "))
        .and_then(|(code, message)| {
            terminal_capacity_code(code).map(|code| (CapacityRefusal::Terminal(code), message))
        });
    Some(terminal.unwrap_or((
        CapacityRefusal::Waitable {
            retry_after_ms: CAPACITY_RETRY_AFTER_MS,
        },
        error,
    )))
}

pub fn is_retryable_capacity_error(error: &str) -> bool {
    error.starts_with(RETRYABLE_CAPACITY_PREFIX)
}

pub(super) fn replacement_wait_error(message: impl AsRef<str>) -> String {
    format!("{REPLACEMENT_WAIT_PREFIX}{}", message.as_ref())
}

/// A subset of [`is_retryable_capacity_error`], so every existing server-side
/// consumer of the capacity class keeps seeing these unchanged.
pub(crate) fn is_replacement_wait_error(error: &str) -> bool {
    error.starts_with(REPLACEMENT_WAIT_PREFIX)
}

pub fn serving_fence_error(message: impl AsRef<str>) -> String {
    format!("{SERVING_FENCE_PREFIX}{}", message.as_ref())
}

pub fn is_serving_fence_error(error: &str) -> bool {
    error.starts_with(SERVING_FENCE_PREFIX)
}

pub fn start_infrastructure_error(message: impl AsRef<str>) -> String {
    format!("{START_INFRASTRUCTURE_PREFIX}{}", message.as_ref())
}

pub fn is_start_infrastructure_error(error: &str) -> bool {
    error.starts_with(START_INFRASTRUCTURE_PREFIX)
}

export_for_test_support! {
    pub(crate) fn source_proof_pending_error(message: impl AsRef<str>) -> String {
        format!("{SOURCE_PROOF_PENDING_PREFIX}{}", message.as_ref())
    }
}

/// Why a held source could not be checked against its scan. Running out of
/// time says nothing about the source, so only that is a "try again"; every
/// other failure keeps asking for a rescan. FFprobe's own stderr, which a
/// damaged file fills, is kept apart as the tool's log.
pub(super) fn held_source_unverified(error: &crate::decode_facts::DecodeFactError) -> String {
    use crate::decode_facts::DecodeFactError;
    let what = "the held source could not be verified against its scan";
    let message = match error {
        DecodeFactError::Failed(code, log) => with_helper_log(
            &format!("{what}: bound FFprobe failed ({code:?})"),
            Some(log),
        ),
        error => format!("{what}: {error}"),
    };
    match error {
        DecodeFactError::Deadline => source_proof_pending_error(message),
        _ => vod_refusal_error("vod_source_rescan_required", message),
    }
}

/// A subset of [`is_start_infrastructure_error`], so every consumer of that
/// class keeps treating an unfinished proof as transient.
pub fn is_source_proof_pending_error(error: &str) -> bool {
    error.starts_with(SOURCE_PROOF_PENDING_PREFIX)
}

pub(super) fn unsupported_build_error(message: impl AsRef<str>) -> String {
    format!("{UNSUPPORTED_BUILD_PREFIX}{}", message.as_ref())
}

/// Strip the classification, leaving the sentence a viewer should read.
pub fn unsupported_build_reason(error: &str) -> Option<&str> {
    error.strip_prefix(UNSUPPORTED_BUILD_PREFIX)
}

pub(super) fn invalid_reopen_error(reason: &str) -> String {
    format!("{INVALID_REOPEN_PREFIX}{reason}")
}

pub fn invalid_reopen_reason(error: &str) -> Option<&str> {
    error.strip_prefix(INVALID_REOPEN_PREFIX)
}

export_for_test_support! {
    pub(crate) fn vod_refusal_error(code: &'static str, message: impl AsRef<str>) -> String {
        format!("{VOD_REFUSAL_PREFIX}{code}: {}", message.as_ref())
    }
}

/// A complete scan ruled out full-layer reconstruction. This also covers
/// inconsistent layers, so clients cannot infer MEL from this code.
pub const NO_FEL_CODE: &str = "dv_no_full_layer";

pub fn vod_refusal(error: &str) -> Option<(&str, &str)> {
    let classified = error.strip_prefix(VOD_REFUSAL_PREFIX)?;
    let (code, message) = classified.split_once(": ")?;
    if code.is_empty() || message.is_empty() {
        return None;
    }
    Some((code, message))
}

/// Separates what a media tool's failure says from the tool's own log.
const HELPER_LOG: &str = "; helper log: ";

/// A media tool's failure with its own stderr. Those lines can name the
/// server's executables, libraries and devices, so they are for the log;
/// [`without_helper_log`] is what a viewer may read.
pub fn with_helper_log(what: &str, log: Option<&str>) -> String {
    match log {
        Some(log) => format!("{what}{HELPER_LOG}{log}"),
        None => what.to_owned(),
    }
}

/// `reason` up to the tool log [`with_helper_log`] added, if any.
pub fn without_helper_log(reason: &str) -> &str {
    reason
        .split_once(HELPER_LOG)
        .map_or(reason, |(what, _)| what)
}

/// Process-private continuation data for a missing exact FEL quality receipt.
/// The tagged error crosses existing String-returning preparation seams; only
/// this validated payload, never explanatory text, can arm a later retry.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingFelQualification {
    pub file_id: i64,
    pub settings_generation: i64,
    pub source_object_version: String,
    pub request: plurx_core::transcode::dv_fel_qualification::FelRecipeRequest,
}

impl PendingFelQualification {
    pub fn valid(&self) -> bool {
        self.file_id > 0
            && self.settings_generation >= 0
            && self.request.valid()
            && !self.source_object_version.is_empty()
            && self.source_object_version.len() <= 1024
            && !self.source_object_version.chars().any(char::is_control)
    }
    export_for_test_support! {
        #[cfg(any(target_os = "linux", feature = "test-support"))]
        pub(crate) fn matches(
            &self,
            file_id: i64,
            settings_generation: i64,
            source_object_version: &str,
            request: &plurx_core::transcode::dv_fel_qualification::FelRecipeRequest,
        ) -> bool {
            self.valid()
                && self.file_id == file_id
                && self.settings_generation == settings_generation
                && self.source_object_version == source_object_version
                && &self.request == request
        }
    }
    pub fn reason(&self) -> &'static str {
        "waiting for this title and reconstruction recipe's quality measurement (queued or running)"
    }
}

export_for_test_support! {
    #[cfg(any(target_os = "linux", feature = "test-support"))]
    pub(crate) fn pending_fel_qualification_error(wait: PendingFelQualification) -> String {
        debug_assert!(wait.valid());
        vod_refusal_error(
            "fel_qualification_pending",
            serde_json::to_string(&wait).expect("bounded FEL request"),
        )
    }
}

pub fn pending_fel_qualification(error: &str) -> Option<PendingFelQualification> {
    if error.len() > 8192 {
        return None;
    }
    let (code, body) = vod_refusal(error)?;
    if code != "fel_qualification_pending" {
        return None;
    }
    let wait: PendingFelQualification = serde_json::from_str(body).ok()?;
    wait.valid().then_some(wait)
}

export_for_test_support! {
    /// Catalog evidence became unavailable before dispatch; the existing create
    /// owner may retry discovery, while request identity and selection remain.
    pub(crate) fn catalog_input_error(message: impl AsRef<str>) -> String {
        format!("catalog_input_unavailable: {}", message.as_ref())
    }
}

pub fn is_catalog_input_error(error: &str) -> bool {
    error.starts_with("catalog_input_unavailable: ")
}

const PLANNING_STORE_DEADLINE: &str = "planning store did not answer before its deadline";

export_for_test_support! {
    /// The store did not answer a planning revalidation before its deadline.
    /// Unlike a changed binding, a missing source or a failed read, this is no
    /// verdict on the source or its settings, so the owner asks again later.
    pub(crate) fn planning_store_deadline_error() -> String {
        catalog_input_error(PLANNING_STORE_DEADLINE)
    }
}

pub fn is_planning_store_deadline(error: &str) -> bool {
    error.strip_prefix("catalog_input_unavailable: ") == Some(PLANNING_STORE_DEADLINE)
}
