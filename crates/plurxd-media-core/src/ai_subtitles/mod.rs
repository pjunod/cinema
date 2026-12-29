//! AI subtitles: one settings document and the authorization every start
//! route shares. The queue SQL enforces the same `who` rule at claim time.
pub mod preferences;
pub mod provider_schedule;
pub mod readiness;
pub mod selection;
pub mod settings;
pub mod timing;

use crate::api_error::ApiError;
use axum::http::StatusCode;
use plurx_core::{domain::User, store::Store};

/// The speech models the audio route needs at a quality tier; every node
/// that can run them installs them by itself
/// ([`crate::subtitle_models::self_install`]).
pub(crate) fn required_speech_models(quality: settings::Quality) -> &'static [&'static str] {
    match quality {
        settings::Quality::Fast | settings::Quality::Balanced => &["small"],
        settings::Quality::Best => &["small", "large-v3-q5_0"],
    }
}

/// Active AI subtitle operations and jobs a non-admin may hold at once.
pub const MAX_ACTIVE_PER_USER: i64 = 2;

/// Whether this user may start or steer AI subtitle work: an admin, or
/// anyone while Settings says everyone.
pub async fn allowed(store: &dyn Store, user: &User) -> Result<bool, ApiError> {
    Ok(user.is_admin || settings::read_store(store).await?.settings.who == settings::Who::Everyone)
}

/// Refuse a start unless the user is an admin or Settings allows everyone.
pub async fn may_start(store: &dyn Store, user: &User) -> Result<(), ApiError> {
    if allowed(store, user).await? {
        return Ok(());
    }
    Err(ApiError::typed(
        StatusCode::FORBIDDEN,
        "ai_subtitles_admins_only",
        "An administrator has limited AI subtitles to admins",
    ))
}

/// [`may_start`] plus the per-user bound for a request that adds new work.
/// `joining` names a progressive operation the request would join rather than
/// start, which is not counted against the user.
pub async fn may_start_new(
    store: &dyn Store,
    user: &User,
    joining: Option<&str>,
) -> Result<(), ApiError> {
    may_start(store, user).await?;
    if user.is_admin {
        return Ok(());
    }
    let active = store
        .ai_subtitle_active_work(
            user.id,
            joining.map(plurx_core::store::ai_subtitles::JoiningWork::Audio),
            crate::clock::clock_ms(),
        )
        .await?;
    if active >= MAX_ACTIVE_PER_USER {
        return Err(busy());
    }
    Ok(())
}

/// The refusal of a request past [`MAX_ACTIVE_PER_USER`].
#[must_use]
pub fn busy() -> ApiError {
    ApiError::typed(
        StatusCode::TOO_MANY_REQUESTS,
        "ai_subtitles_busy",
        format!(
            "You already have {MAX_ACTIVE_PER_USER} AI subtitle jobs in progress; \
             wait for one to finish before starting another"
        ),
    )
}
