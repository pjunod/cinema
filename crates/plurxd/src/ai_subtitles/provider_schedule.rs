//! Shared cooldown for the download-only and translation sweeps.
use crate::api_error::ApiError;

pub(crate) const NEXT_RUN: &str = "subtitles.auto_next_run";

pub(crate) fn next_provider_attempt(now: i64, failure: Option<&ApiError>) -> i64 {
    let seconds = match failure {
        Some(ApiError::TypedRetry {
            retry_after_seconds,
            ..
        }) => (*retry_after_seconds).max(180),
        Some(_) => 3600,
        None => 180,
    };
    now.saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX))
}
