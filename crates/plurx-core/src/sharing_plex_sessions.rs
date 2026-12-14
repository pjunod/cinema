//! Plex playback sessions on the receiving side (Plex plan §3.3, playback
//! design §3). A separate producer from Cinema's `RemoteSource`: its own
//! recipe, authority and adjunct row. These handles never authorize Cinema
//! or Source work.
use crate::{
    sharing::SourceId, sharing_catalogue::SharedReference, sharing_catalogue_details::FileRevision,
    store::sharing_catalogue::ReceiverCatalogueScope,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlexProducerKind {
    PlexSource,
}

/// Complete persisted Plex playback identity. It holds no delivery: Plex
/// chooses that after the session row is written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlexSourceRecipe {
    pub kind: PlexProducerKind,
    pub version: u8,
    pub reference: SharedReference,
    pub lifecycle_generation: i64,
    pub file_id: SourceId,
    pub file_revision: FileRevision,
    /// Fresh v4 UUID: Plex's `session` and the route's incarnation id.
    pub plex_session: Uuid,
    /// Original login; another login for the same user cannot adopt it.
    pub parent_login_hash: String,
    /// Canonical bounded playback request, including capability/selection.
    pub request_json: String,
}

impl PlexSourceRecipe {
    /// Request identity excludes the per-attempt Plex session, so exact
    /// request replay can recover the previously persisted session.
    pub fn request_fingerprint(&self) -> Result<String, crate::error::StoreError> {
        use sha2::{Digest, Sha256};
        let mut value = serde_json::to_value(self).map_err(|_| crate::sharing::invalid())?;
        value
            .as_object_mut()
            .ok_or_else(crate::sharing::invalid)?
            .remove("plex_session");
        let mut hash = Sha256::new();
        hash.update(b"plurx.receiver.plex-source-request.v1\0");
        hash.update(serde_json::to_vec(&value).map_err(|_| crate::sharing::invalid())?);
        Ok(format!("{:x}", hash.finalize()))
    }
}

#[derive(Clone)]
pub struct PlexSessionIntent {
    pub scope: ReceiverCatalogueScope,
    pub user_id: i64,
    pub login_hash: String,
    pub recipe: PlexSourceRecipe,
}

/// Constructed only from a current Store login/policy/scope/switch snapshot.
/// Every committing writer repeats the guard inside its transaction.
#[derive(Clone)]
pub struct PlexSessionWriteAuthority {
    pub(crate) intent: PlexSessionIntent,
    pub(crate) policy_json: String,
    pub(crate) last_seen: i64,
    pub(crate) login_expires_at_s: Option<i64>,
    pub(crate) observed_at_ms: i64,
}

impl PlexSessionWriteAuthority {
    #[must_use]
    pub fn intent(&self) -> &PlexSessionIntent {
        &self.intent
    }

    /// The original login's expiry, in seconds, if its policy sets one.
    #[must_use]
    pub fn login_expires_at_s(&self) -> Option<i64> {
        self.login_expires_at_s
    }

    /// Finite delivery deadline from this Store observation, as Cinema's.
    #[must_use]
    pub fn plex_delivery_deadline(&self, owner_lease_ms: i64) -> Option<i64> {
        crate::sharing_receiver_sessions::delivery_deadline(
            self.observed_at_ms,
            owner_lease_ms,
            self.login_expires_at_s,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlexDelivery {
    Transcode,
    Direct,
}

impl PlexDelivery {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transcode => "transcode",
            Self::Direct => "direct",
        }
    }
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "transcode" => Some(Self::Transcode),
            "direct" => Some(Self::Direct),
            _ => None,
        }
    }
}

/// The `sharing_plex_sessions` row written in the activation transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlexSessionRow {
    /// Whose token plays (T4b): `user:{id}` the importing account's own
    /// link with the import token, `viewer:{id}` a viewer's own link with
    /// their own server token, `admin:{id}` the importing administrator's
    /// link for a viewer Plex does not know.
    pub playing_account: String,
    /// The user whose own link plays (`user:` and `viewer:`); `None` under
    /// `admin:`.
    pub playing_user_id: Option<i64>,
    /// That link's Plex `account_uuid` when it was chosen (v169). Set
    /// exactly when `playing_user_id` is: renewal and activation require
    /// the link to still be that account.
    pub playing_account_uuid: Option<String>,
    pub connection: String,
    pub rating_key: String,
    pub part_key: String,
    /// Delivery proposed before Plex decides; `active` records the choice.
    pub proposal: PlexDelivery,
    pub viewer_address: Option<String>,
    /// The viewer's player, `hash(user, playback_id)`: 64 lowercase hex.
    pub player_key: String,
    /// The route incarnation a make-before-break successor replaces once the
    /// client commits; `None` for every ordinary Start. The activation
    /// budget admits a successor beside its predecessor (playback §5.1).
    pub predecessor: Option<Uuid>,
}

impl PlexSessionRow {
    #[must_use]
    pub fn valid(&self) -> bool {
        let text = |s: &str, max: usize| {
            !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control)
        };
        text(&self.playing_account, 128)
            && self.playing_user_id.is_none_or(|id| id > 0)
            // A playing user always names the account it plays as, and only
            // a playing user names one.
            && self.playing_user_id.is_some() == self.playing_account_uuid.is_some()
            && self
                .playing_account_uuid
                .as_deref()
                .is_none_or(|uuid| text(uuid, 128))
            && text(&self.connection, 512)
            && self.rating_key.len() <= 32
            && !self.rating_key.is_empty()
            && self.rating_key.bytes().all(|b| b.is_ascii_digit())
            && text(&self.part_key, 512)
            && self
                .viewer_address
                .as_deref()
                .is_none_or(|address| text(address, 64))
            && self.player_key.len() == 64
            && self
                .player_key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && self
                .predecessor
                .is_none_or(|predecessor| predecessor.get_version_num() == 4)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlexSessionState {
    Starting,
    Active,
    /// Ended locally; Plex is still owed a stop.
    Ending,
    Ended,
}

impl PlexSessionState {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "starting" => Some(Self::Starting),
            "active" => Some(Self::Active),
            "ending" => Some(Self::Ending),
            "ended" => Some(Self::Ended),
            _ => None,
        }
    }
}

/// How a Plex End was confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlexEndSettled {
    /// Plex answered the stop (2xx or 404) or no longer lists the session.
    Stopped,
    /// Plex never held a session (refused decision, nothing started).
    Absent,
    /// The playing token was refused (401/403): it can hold no session.
    TokenRefused,
    /// Plex's idle expiry has passed.
    Expired,
}

impl PlexEndSettled {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Absent => "absent",
            Self::TokenRefused => "token_refused",
            Self::Expired => "expired",
        }
    }
}

/// The exact route owner a Plex session write acts for.
#[derive(Clone, Debug)]
pub struct PlexSessionOwner {
    pub incarnation_id: Uuid,
    pub owner_node_id: String,
    pub owner_epoch: i64,
    pub now_ms: i64,
}

/// One progress beat on a live Plex session (plan §8, playback §6 "T4a"):
/// ordered into Cinema's per-viewer `sharing_watch` by the writer Cinema's
/// receiver sessions use, under the Plex session's own authority.
#[derive(Clone, Debug)]
pub struct PlexProgress {
    /// The exact route owner the beat reached.
    pub owner: PlexSessionOwner,
    /// The bearer session id the route serves.
    pub session_id: Uuid,
    /// What Plex chose and the published Start answer: the beat lands only
    /// on that published, `active` session.
    pub delivery: PlexDelivery,
    pub response_json: String,
    /// The Plex item the session plays.
    pub rating_key: String,
    pub sequence: i64,
    pub position_ms: i64,
    pub duration_ms: Option<i64>,
    pub watched: bool,
}

#[derive(Clone, Debug)]
pub struct PlexSessionRenewal {
    pub owner: PlexSessionOwner,
    /// At most 30 s after the actual clock.
    pub lease_expires_at_ms: i64,
}

/// Outcome of a Plex session write. Replay of the same write is `Written`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlexSessionWrite {
    Written,
    /// The guard refused: authority, owner, state or floor no longer hold.
    Refused,
    /// A cluster write without the `plex_source_v1` member witness.
    Unsupported,
}

/// How long a settled (`ended`) Plex row is kept after its last write
/// before the prune may delete it: a day, for diagnosis.
pub const PLEX_ENDED_RETENTION_MS: i64 = 24 * 60 * 60 * 1000;
/// Settled Plex rows one prune transaction deletes at most.
pub const PLEX_PRUNE_BATCH: usize = 256;

/// Outcome of one bounded prune of settled Plex rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlexSessionPrune {
    /// The rows deleted, at most [`PLEX_PRUNE_BATCH`].
    Pruned(usize),
    /// The clock read was stale or the floor no longer holds.
    Refused,
    /// A cluster write without the `plex_source_v1` member witness.
    Unsupported,
}

/// A Plex session that still owes, or may owe, a Plex End.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsettledPlexSession {
    pub incarnation_id: Uuid,
    pub import_id: Uuid,
    pub plex_session: Uuid,
    pub playing_account: String,
    pub playing_user_id: Option<i64>,
    /// The Plex account the row plays as; `None` under `admin:` and on
    /// rows written before v169.
    pub playing_account_uuid: Option<String>,
    pub connection: String,
    pub rating_key: String,
    pub part_key: String,
    pub delivery: PlexDelivery,
    pub viewer_address: Option<String>,
    /// The viewer's player; `None` on rows written before v167.
    pub player_key: Option<String>,
    /// The predecessor a successor names; `None` for an ordinary Start and
    /// on rows written before v168.
    pub predecessor: Option<Uuid>,
    pub state: PlexSessionState,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// The `media_sessions` route, when it still exists.
    pub owner_node_id: Option<String>,
    pub owner_epoch: Option<i64>,
    pub lease_expires_at_ms: Option<i64>,
}
