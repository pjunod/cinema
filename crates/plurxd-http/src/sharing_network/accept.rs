//! Accepting another Cinema's Tailscale device shares with the saved API key.
//!
//! Tailscale gives an accepted share to the user who owns the API key, and to
//! nobody else in the tailnet. So the key acts only when that user also owns
//! the device this server connects with; the device listing alone shows the
//! tailnet, not the user. Whatever stops it becomes one fixed [`Outcome`] per
//! share, and the invitation's link remains the way to accept it by hand.
//! Links are never logged: whoever holds one could accept it.
use super::*;
use std::net::Ipv4Addr;
use tokio::time::{timeout_at, Instant};

/// Checking the account and accepting every share, in all.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(22);
/// Settling which node holds the key.
const HOLDER_TIMEOUT: Duration = Duration::from_secs(10);
/// Then finding out what a refusal or a lost answer left behind.
const RECHECK_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Accepted,
    /// The device is already shared into this tailnet.
    AlreadyShared,
    /// No API key is saved.
    NoKey,
    /// Tailscale refused the saved key itself.
    KeyRefused,
    /// The key's user does not own this server's Tailscale device.
    DifferentAccount,
    /// Who owns the key or the device could not be established.
    AccountUnconfirmed,
    /// This server has no Tailscale device to connect with.
    NotConnected,
    /// Tailscale refused this share: expired, used, or not for this user.
    Refused,
    /// Tailscale accepted the link, but for another device than the invitation
    /// said.
    UnexpectedDevice,
    HolderUnreachable,
    /// The node holding the key runs a release that cannot accept shares.
    HolderOutdated,
    RateLimited,
    Unavailable,
    /// Tailscale may or may not have accepted it.
    #[serde(rename = "outcome_unknown")]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ShareOutcome {
    pub ts_fqdn: String,
    pub outcome: Outcome,
}

/// The Tailscale device the shares are accepted for.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recipient {
    pub ts_fqdn: String,
    pub ipv4: Ipv4Addr,
}

fn every(shares: &[NetworkShare], outcome: Outcome) -> Vec<ShareOutcome> {
    let each = shares.iter().map(|share| ShareOutcome {
        ts_fqdn: share.ts_fqdn.clone(),
        outcome,
    });
    each.collect()
}

/// Accept an invitation's shares for this server, here or through the node
/// that holds the key.
pub(crate) async fn accept(
    state: &AppState,
    invitation: Uuid,
    shares: &[NetworkShare],
) -> Vec<ShareOutcome> {
    let outcomes = match state.sharing.status().host_setup.tailscale {
        None => Err(Outcome::NotConnected),
        Some(own) => {
            let recipient = Recipient {
                ts_fqdn: own.dns_name,
                ipv4: own.ipv4,
            };
            let limit = Instant::now() + HOLDER_TIMEOUT;
            let holder = timeout_at(limit, settled_holder(state)).await;
            match holder.unwrap_or(Err(UNAVAILABLE)) {
                Err(_) => Err(Outcome::Unavailable),
                Ok(None) => Err(Outcome::NoKey),
                Ok(Some(holder)) if holder != state.node_id => {
                    crate::sharing_handoff::accept(state, &holder, invitation, recipient, shares)
                        .await
                }
                Ok(Some(_)) => Ok(accept_here(state, invitation, &recipient, shares).await),
            }
        }
    };
    outcomes.unwrap_or_else(|outcome| {
        tracing::warn!(%invitation, ?outcome, "an invitation's Tailscale device shares were not accepted; its links remain");
        every(shares, outcome)
    })
}

/// Accept the shares with this node's own key.
pub(crate) async fn accept_here(
    state: &AppState,
    invitation: Uuid,
    recipient: &Recipient,
    shares: &[NetworkShare],
) -> Vec<ShareOutcome> {
    let deadline = Instant::now() + ACCEPT_TIMEOUT;
    let checked = timeout_at(deadline, authorized(state, recipient)).await;
    let (account, login) = match checked.unwrap_or(Err(Outcome::Unavailable)) {
        Ok(checked) => checked,
        Err(outcome) => {
            tracing::warn!(%invitation, ?outcome, "the saved Tailscale key did not accept an invitation's device shares");
            return every(shares, outcome);
        }
    };
    let mut outcomes = every(shares, Outcome::Unavailable);
    for (share, result) in shares.iter().zip(&mut outcomes) {
        if Instant::now() >= deadline {
            break;
        }
        let accepted = timeout_at(deadline, accept_one(&account, &login, share)).await;
        result.outcome = accepted.unwrap_or(Outcome::Unknown);
    }
    // An attempt whose answer was lost leaves a used link: the share itself
    // shows that it was accepted, whatever Tailscale says about the link.
    let unsettled = |o: Outcome| matches!(o, Outcome::Refused | Outcome::Unknown);
    if outcomes.iter().any(|share| unsettled(share.outcome)) {
        let recheck = Instant::now() + RECHECK_TIMEOUT;
        if let Ok(Ok(rows)) = timeout_at(recheck, devices(&account)).await {
            for share in outcomes.iter_mut().filter(|s| unsettled(s.outcome)) {
                if rows
                    .iter()
                    .any(|d| d.is_external && d.name == share.ts_fqdn)
                {
                    share.outcome = Outcome::AlreadyShared;
                }
            }
        }
    }
    for share in &outcomes {
        tracing::info!(%invitation, outcome = ?share.outcome, "Tailscale device share acceptance");
    }
    outcomes
}

/// This node's key and its user's login, once that user is shown to own the
/// recipient's device.
async fn authorized(
    state: &AppState,
    recipient: &Recipient,
) -> std::result::Result<(Account, String), Outcome> {
    let account = account(state).await.map_err(|code| match code {
        UNAUTHORIZED => Outcome::NoKey,
        _ => Outcome::Unavailable,
    })?;
    let rows = devices(&account)
        .await
        .map_err(|_| read_failure(&account))?;
    let address = recipient.ipv4.to_string();
    let own = rows
        .iter()
        .find(|d| !d.is_external && d.name == recipient.ts_fqdn && d.addresses.contains(&address))
        .ok_or(Outcome::DifferentAccount)?;
    let tagged = own.tags.as_ref().is_some_and(|tags| !tags.is_empty());
    let user = own.user.as_deref().filter(|user| !user.is_empty());
    let user = user
        .filter(|_| !tagged)
        .ok_or(Outcome::AccountUnconfirmed)?;
    let login = key_login(&account).await?;
    if !login.eq_ignore_ascii_case(user) {
        return Err(Outcome::DifferentAccount);
    }
    Ok((account, login))
}

/// The public ID inside an API key: `tskey-api-<id>-<secret>`.
fn key_id(token: &str) -> Option<&str> {
    let (id, secret) = token.strip_prefix("tskey-api-")?.split_once('-')?;
    let plain = !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric());
    (plain && !secret.is_empty()).then_some(id)
}

/// The login of the user who owns the key, from Tailscale.
pub(super) async fn key_login(account: &Account) -> std::result::Result<String, Outcome> {
    let unconfirmed = |_| match read_failure(account) {
        Outcome::RateLimited => Outcome::RateLimited,
        _ => Outcome::AccountUnconfirmed,
    };
    let id = key_id(account.token.expose()).ok_or(Outcome::AccountUnconfirmed)?;
    let get = reqwest::Method::GET;
    let key = request(account, get.clone(), &format!("tailnet/-/keys/{id}"), None)
        .await
        .map_err(unconfirmed)?;
    let user = key["userId"]
        .as_str()
        .filter(|user| good_id(user))
        .ok_or(Outcome::AccountUnconfirmed)?;
    let user = request(account, get, &format!("users/{user}"), None)
        .await
        .map_err(unconfirmed)?;
    user["loginName"]
        .as_str()
        .filter(|login| !login.is_empty())
        .map(str::to_owned)
        .ok_or(Outcome::AccountUnconfirmed)
}

async fn accept_one(account: &Account, login: &str, share: &NetworkShare) -> Outcome {
    let body = json!({"invite": share.invite_url});
    let post = reqwest::Method::POST;
    let Ok(reply) = request(account, post, "device-invites/-/accept", Some(body)).await else {
        return match last_status(account) {
            Some(401) => Outcome::KeyRefused,
            Some(429) => Outcome::RateLimited,
            Some(400..=499) => Outcome::Refused,
            _ => Outcome::Unknown,
        };
    };
    if accepted_login(&reply).is_some_and(|by| !by.eq_ignore_ascii_case(login)) {
        return Outcome::DifferentAccount;
    }
    let device = reply["device"]["fqdn"].as_str();
    if device.is_some_and(|name| name.trim_end_matches('.') != share.ts_fqdn) {
        return Outcome::UnexpectedDevice;
    }
    Outcome::Accepted
}

fn last_status(account: &Account) -> Option<u16> {
    let refused = account.refused.lock().expect("refusal");
    refused.as_ref().and_then(|refused| refused.status)
}

/// Why a call that changes nothing failed.
fn read_failure(account: &Account) -> Outcome {
    match last_status(account) {
        Some(401 | 403) => Outcome::KeyRefused,
        Some(429) => Outcome::RateLimited,
        _ => Outcome::Unavailable,
    }
}

#[cfg(test)]
mod tests;
