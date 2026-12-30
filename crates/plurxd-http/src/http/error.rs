pub(crate) use crate::api_error::{ApiError, ApiErrorCode};

#[cfg(all(target_os = "linux", test))]
pub(crate) use crate::api_error::ADAPTIVE_ORIGIN_UNAVAILABLE_JSON;
