//! Fetch the title logos TMDB publishes into the artwork cache.
//!
//! A pass of its own, never part of a scan or of enrichment: a title's text,
//! poster and ids are already stored when its logo is asked for, so a slow or
//! failing logo costs that title its logo and nothing else. The answer is
//! recorded either way ([`crate::store::title_logos`]), which is what keeps a
//! title without a logo from being asked about on every pass.
use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::tmdb::LogoChoice;
use super::TmdbClient;
use crate::error::MetadataError;
use crate::store::title_logos::{TitleLogoCandidate, TitleLogoOutcome};
use crate::store::PublicationStore;

/// TMDB's own upload, like backdrops. The logo is drawn up to about 250 px
/// tall on a 4K television, and a w500 file of a typical wordmark is half that.
const LOGO_SIZE: &str = "original";
/// Everything one title's logo may cost. A pass ends when it is reached, so
/// this is also the most a provider that stopped answering can hold one up.
const TITLE_LOGO_DEADLINE: Duration = Duration::from_secs(30);

/// Fetch and record each title's logo. Returns how many were stored.
///
/// The pass ends when TMDB cannot be asked (a refused key, a rate limit or
/// cooldown, a host that takes no connections) and marks nothing: that says
/// nothing about the title at hand or the ones behind it. It also ends when a
/// title gets no answer in time, a server error or a broken transfer, but that
/// one title then waits its day: such a failure may be its own, and must not
/// lead every pass from then on.
pub async fn fetch_title_logos(
    store: &PublicationStore<'_>,
    tmdb: &TmdbClient,
    artwork_dir: &Path,
    titles: &[TitleLogoCandidate],
) -> usize {
    fetch_within(store, tmdb, artwork_dir, titles, TITLE_LOGO_DEADLINE).await
}

async fn fetch_within(
    store: &PublicationStore<'_>,
    tmdb: &TmdbClient,
    artwork_dir: &Path,
    titles: &[TitleLogoCandidate],
    deadline: Duration,
) -> usize {
    let mut stored = 0;
    for title in titles {
        if crate::process::bounded::check_cancellation().is_err() {
            break;
        }
        let fetched = tokio::time::timeout(deadline, fetch(tmdb, artwork_dir, title)).await;
        if crate::process::bounded::check_cancellation().is_err() {
            break;
        }
        let (outcome, stop) = match fetched {
            Ok(Ok(outcome)) => (outcome, false),
            Ok(Err(error)) => {
                tracing::warn!(item_id = title.item_id, %error, "title logo not fetched");
                if tmdb.held_back() || provider_refused(tmdb, &error) {
                    break;
                }
                let stop = matches!(
                    error,
                    MetadataError::Http(_)
                        | MetadataError::Timeout(_)
                        | MetadataError::Status(500..=599)
                );
                (TitleLogoOutcome::Failed, stop)
            }
            Err(_) if tmdb.held_back() => {
                tracing::warn!("TMDB is rate limited; the title logo pass ends here");
                break;
            }
            Err(_) => {
                tracing::warn!(item_id = title.item_id, "title logo deadline exceeded");
                (TitleLogoOutcome::Failed, true)
            }
        };
        match store.put_title_logo(title, &outcome, unix_now()).await {
            Ok(true) => stored += usize::from(matches!(outcome, TitleLogoOutcome::Stored(_))),
            // Rematched or removed meanwhile: the new match asks for itself.
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(item_id = title.item_id, %error, "recording a title logo failed");
            }
        }
        if stop {
            break;
        }
    }
    stored
}

/// Whether an error is about TMDB as a whole rather than one title. Only the
/// API's answer reaches here as a refused key: the image host takes no key,
/// so its refusals are settled in [`fetch`].
fn provider_refused(tmdb: &TmdbClient, error: &MetadataError) -> bool {
    match error {
        MetadataError::Unavailable
        | MetadataError::NotConfigured
        | MetadataError::Status(401 | 403) => true,
        MetadataError::Http(_) => {
            tmdb.unreachable().is_some() || tmdb.images_unreachable().is_some()
        }
        _ => false,
    }
}

async fn fetch(
    tmdb: &TmdbClient,
    artwork_dir: &Path,
    title: &TitleLogoCandidate,
) -> Result<TitleLogoOutcome, MetadataError> {
    let LogoChoice::Png(path) = tmdb.title_logo(title.kind, title.tmdb_id).await? else {
        return Ok(TitleLogoOutcome::Absent);
    };
    let bytes = match tmdb.download_image(&path, LOGO_SIZE).await {
        // Refused for this file, whatever the key: the next title may be fine.
        Err(MetadataError::Status(status @ (401 | 403))) => {
            tracing::warn!(item_id = title.item_id, status, "title logo refused");
            return Ok(TitleLogoOutcome::Failed);
        }
        result => result?,
    };
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(MetadataError::Parse("title logo is not a PNG".to_owned()));
    }
    // Named by its content, fenced publication or not: a changed logo is a new
    // URL, and any node can check a copy it pulls from another.
    let digest = hex::encode(Sha256::digest(&bytes));
    let filename = format!("{}-logo-c{}.png", title.item_id, &digest[..16]);
    crate::fs_secure::atomic_write_child(artwork_dir, &filename, &bytes)
        .await
        .map_err(|error| MetadataError::Http(format!("writing title logo: {error}")))?;
    Ok(TitleLogoOutcome::Stored(filename))
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

#[cfg(test)]
#[path = "title_logo_tests.rs"]
mod tests;
