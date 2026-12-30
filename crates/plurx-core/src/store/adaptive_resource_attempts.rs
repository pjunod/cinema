//! Durable adaptive request coordination, never physical-resource authority.
//!
//! A committed provisional route precedes worker acquisition. Expiration, a
//! lost reply, a losing result and an ended route all retain cleanup debt.
//! There is intentionally no public transition to `Closed`.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    domain::{MediaSessionActivation, MediaSessionActivationOutcome, MediaSessionPreparation},
    error::StoreError,
    playback_principal::PlaybackPrincipal,
};

mod codec;
pub(crate) mod dvr_capture_custody;
pub(crate) mod owner_retirement;
pub mod schema;
pub(crate) mod source_scope;
pub(crate) mod transactions;
pub(crate) mod trial_domain;
pub use codec::selected_recipe_digest;
pub use transactions::assertion_failed;
pub const MAX_HELD_SOURCE_VERSION_BYTES: usize = 192;

#[cfg(feature = "hiqlite-contract-tests")]
pub mod validation;

/// The owner key is derived from the separately supplied typed principal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestKey {
    pub request_id: String,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub request_incarnation_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestBinding {
    pub version: u32,
    pub key: RequestKey,
    pub principal: PlaybackPrincipal,
    pub request_fingerprint: String,
    pub playback_id: String,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub recovery_epoch: Uuid,
    pub planning_generation: i64,
    pub planning_source_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_scope: Option<AdaptiveSourceScope>,
    pub settings_digest: String,
    /// Digest of the immutable root-scoped worker wire envelope, before its
    /// route/request IDs are rewritten for a particular physical attempt.
    /// The original worker rederives this value; it grants no native closure.
    pub intent_digest: String,
    pub original_deadline_ms: i64,
    #[serde(default, deserialize_with = "optional_canonical_uuid")]
    pub expected_predecessor_incarnation_id: Option<Uuid>,
    pub expected_predecessor_owner_epoch: Option<i64>,
    pub expected_desired_revision: Option<i64>,
}

/// Immutable scanner and applied source-domain projection of an ordinary
/// finite attempt. The original attempt controls the lifetime of the hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveSourceScope {
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    pub source_path: String,
    pub library_id: i64,
    pub mapping_revision: i64,
    pub resource_keys: Vec<String>,
}

impl AdaptiveSourceScope {
    /// Whether source authority explicitly names a shared storage domain.
    pub fn has_shared_trial_domain(&self) -> bool {
        trial_domain::named_keys(self).next().is_some()
    }

    pub fn attempt_domains(&self, worker_node_id: &str) -> Vec<String> {
        let mut domains = self.resource_keys.clone();
        domains.push(worker_node_id.to_owned());
        domains.sort();
        domains.dedup();
        domains
    }

    pub fn requested_heap_bytes(&self) -> Option<usize> {
        self.resource_keys.iter().try_fold(
            self.resource_keys
                .capacity()
                .checked_mul(std::mem::size_of::<String>())?
                .checked_add(self.source_path.capacity())?,
            |bytes, key| bytes.checked_add(key.capacity()),
        )
    }

    fn validate(&self) -> Result<(), StoreError> {
        validate_domains(&self.resource_keys, true)?;
        if self.file_id <= 0
            || self.source_size < 0
            || self.source_mtime < 0
            || !text(&self.source_path, 4096)
            || self.library_id <= 0
            || self.mapping_revision < 0
            || self.resource_keys.len() >= 32
            || !source_scope::valid_resource_keys(self)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptKey {
    pub request: RequestKey,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub attempt_id: Uuid,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub route_incarnation_id: Uuid,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub session_id: Uuid,
    pub worker_node_id: String,
    pub owner_epoch: i64,
    pub ordinal: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerBinding {
    pub node_id: String,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub worker_instance_id: Uuid,
    pub serving_generation: u64,
    pub planning_generation: i64,
    pub planning_source_digest: String,
    pub selected_recipe_digest: String,
    pub prepared_handle_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_source_version: Option<String>,
    pub output_digest: String,
    pub prepared_expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MutationContext {
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub operation_id: Uuid,
    pub expected_request_sequence: i64,
    pub expected_attempt_sequence: i64,
    pub now_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptClaim {
    pub context: MutationContext,
    pub binding: RequestBinding,
    pub key: AttemptKey,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub worker_instance_id: Uuid,
    pub serving_generation: u64,
    pub domains: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreparedAttempt {
    pub context: MutationContext,
    pub binding: RequestBinding,
    pub key: AttemptKey,
    pub worker: WorkerBinding,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WinnerSelection {
    pub context: MutationContext,
    pub binding: RequestBinding,
    pub key: AttemptKey,
    pub worker: WorkerBinding,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveAdoption {
    pub context: MutationContext,
    pub binding: RequestBinding,
    pub key: AttemptKey,
    pub worker: WorkerBinding,
    pub activation: MediaSessionActivation,
}

/// Transfer the exact winner into the existing pending successor slot.
/// The active predecessor and its viewer commit authority stay in place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveStagedAdoption {
    pub context: MutationContext,
    pub binding: RequestBinding,
    pub key: AttemptKey,
    pub worker: WorkerBinding,
    pub preparation: MediaSessionPreparation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptFence {
    pub context: MutationContext,
    pub binding: RequestBinding,
    pub key: AttemptKey,
    pub cancel_request: bool,
}

/// Logical Store closure after the original worker has positively finished its
/// native and application-owned cleanup. This record cannot refund a resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptClose {
    pub context: MutationContext,
    pub binding: RequestBinding,
    pub key: AttemptKey,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub worker_instance_id: Uuid,
    pub serving_generation: u64,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub cleanup_operation_id: Uuid,
}

/// An exact worker-local terminal settlement for a previously adopted winner.
/// Created by the original physical/application owner or, once that owner's
/// whole process is proven gone and its custody settled, by its node from the
/// durable row. The Store checks the same exact binding and ended route for
/// both, never the caller's proof. There is no wire decoder or resource refund
/// capability in this Store input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdoptedAttemptClose {
    pub context: MutationContext,
    pub binding: RequestBinding,
    pub key: AttemptKey,
    pub worker: WorkerBinding,
    pub adoption_operation_id: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptPhase {
    Provisional,
    Prepared,
    Winner,
    Losing,
    Cleanup,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestDisposition {
    Open,
    Cancelled,
    Adopted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptRecord {
    pub key: AttemptKey,
    pub sequence: i64,
    pub phase: AttemptPhase,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub worker_instance_id: Uuid,
    pub serving_generation: u64,
    pub domains: Vec<String>,
    pub worker: Option<WorkerBinding>,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub last_operation_id: Uuid,
    pub last_payload_digest: String,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestStatus {
    pub binding: RequestBinding,
    pub sequence: i64,
    pub next_ordinal: u8,
    #[serde(default, deserialize_with = "optional_canonical_uuid")]
    pub winner_attempt_id: Option<Uuid>,
    pub disposition: RequestDisposition,
    #[serde(deserialize_with = "crate::sharing::canonical_uuid")]
    pub last_operation_id: Uuid,
    pub last_payload_digest: String,
    pub attempts: Vec<AttemptRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptSchemaReadiness {
    Ready,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptRefusal {
    Conflict,
    Expired,
    Bound,
    UnsupportedSchema,
    UnsupportedPrincipal,
    StaleBinding,
    WinnerLost,
    /// The named worker holds a durable maintenance or restart fence. Nothing
    /// was claimed for it; another worker may still take the request.
    WorkerFenced,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptMutation {
    Applied(RequestStatus),
    Replay(RequestStatus),
    Refused(AttemptRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptAdoption {
    Applied(MediaSessionActivationOutcome),
    Replay(MediaSessionActivationOutcome),
    Refused(AttemptRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptInventoryQuery {
    pub worker_node_id: String,
    pub after_attempt_id: Option<Uuid>,
    pub limit: u16,
}

/// Every row carries its immutable request binding, not merely its route ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptInventoryEntry {
    pub binding: RequestBinding,
    pub attempt: AttemptRecord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptInventoryPage {
    pub entries: Vec<AttemptInventoryEntry>,
    pub next_cursor: Option<Uuid>,
}

#[async_trait]
pub trait AdaptiveResourceAttemptStore: Send + Sync {
    async fn adaptive_attempt_schema(&self) -> Result<AttemptSchemaReadiness, StoreError>;
    async fn adaptive_source_scope(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        planning_generation: i64,
    ) -> Result<Option<AdaptiveSourceScope>, StoreError>;
    async fn claim_adaptive_attempt(
        &self,
        claim: &AttemptClaim,
    ) -> Result<AttemptMutation, StoreError>;
    /// Confirm exclusive ownership for this exact provisional claim before native entry.
    /// A storage error leaves the acquisition outcome unknown.
    async fn hold_adaptive_trial_domain(
        &self,
        claim: &AttemptClaim,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// Acquire the global DVR trial slot and any named source domains atomically.
    /// A storage error leaves the acquisition outcome unknown.
    async fn hold_adaptive_dvr_trial(
        &self,
        claim: &AttemptClaim,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn record_adaptive_prepared(
        &self,
        prepared: &PreparedAttempt,
    ) -> Result<AttemptMutation, StoreError>;
    async fn select_adaptive_winner(
        &self,
        selection: &WinnerSelection,
    ) -> Result<AttemptMutation, StoreError>;
    async fn adopt_adaptive_winner(
        &self,
        adoption: &AdaptiveAdoption,
    ) -> Result<AttemptAdoption, StoreError>;
    /// Stage a winner without advancing the active playback pointer. The
    /// prepared successor is governed by the existing actor commit/abort CAS.
    async fn stage_adaptive_winner(
        &self,
        adoption: &AdaptiveStagedAdoption,
    ) -> Result<AttemptAdoption, StoreError>;
    /// The original worker publishes its own committed Adopt (BLOCKED -> 0)
    /// after attaching the Rendition, replaying the SAME retained DTO. `None`
    /// is a definite refusal; a database error is unknown and replayable.
    async fn publish_adaptive_adoption(
        &self,
        adoption: &AdaptiveAdoption,
        now_ms: i64,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError>;
    async fn fence_adaptive_attempt(
        &self,
        fence: &AttemptFence,
    ) -> Result<AttemptMutation, StoreError>;
    async fn close_adaptive_attempt(
        &self,
        close: &AttemptClose,
    ) -> Result<AttemptMutation, StoreError>;
    async fn close_adopted_adaptive_attempt(
        &self,
        close: &AdoptedAttemptClose,
    ) -> Result<AttemptMutation, StoreError>;
    async fn adaptive_request_status(
        &self,
        key: &RequestKey,
        principal: &PlaybackPrincipal,
    ) -> Result<Option<RequestStatus>, StoreError>;
    /// One consistent page while the original replicated outage row still
    /// matches exactly. Missing/unsupported/released authority is an error,
    /// never an empty page. The caller must retain/recheck its original local
    /// drain token and expiry; this is no native-close or restart authority.
    async fn unclosed_adaptive_attempts_under_outage(
        &self,
        _outage: &crate::cluster::membership_types::ClusterOperationLease,
        _query: &AttemptInventoryQuery,
    ) -> Result<AttemptInventoryPage, StoreError> {
        Err(StoreError::Migration(
            "replicated adaptive outage inventory is unsupported".to_owned(),
        ))
    }
    async fn unclosed_adaptive_attempts(
        &self,
        query: &AttemptInventoryQuery,
    ) -> Result<AttemptInventoryPage, StoreError>;
}

fn invalid() -> StoreError {
    StoreError::Task("invalid adaptive resource coordination record".into())
}

fn optional_canonical_uuid<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Uuid>, D::Error> {
    let value = Option::<String>::deserialize(deserializer)?;
    value
        .map(|text| {
            let id = Uuid::parse_str(&text).map_err(serde::de::Error::custom)?;
            if id.to_string() != text {
                return Err(serde::de::Error::custom("noncanonical UUID"));
            }
            Ok(id)
        })
        .transpose()
}

fn text(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && !value.bytes().any(|b| matches!(b, 0 | b'\r' | b'\n'))
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl RequestKey {
    pub fn validate(&self) -> Result<(), StoreError> {
        if !text(&self.request_id, 128) || self.request_incarnation_id.is_nil() {
            return Err(invalid());
        }
        Ok(())
    }
}

impl RequestBinding {
    pub fn validate(&self) -> Result<(), StoreError> {
        self.key.validate()?;
        if let Some(scope) = &self.source_scope {
            scope.validate()?;
        }
        if self.version != 1
            || !self.principal.valid_admission_shape()
            || !digest(&self.request_fingerprint)
            || !text(&self.playback_id, 128)
            || self.recovery_epoch.is_nil()
            || self.planning_generation < 0
            || !digest(&self.planning_source_digest)
            || !digest(&self.settings_digest)
            || !digest(&self.intent_digest)
            || self.original_deadline_ms <= 0
            || self.expected_predecessor_incarnation_id.is_some()
                != self.expected_predecessor_owner_epoch.is_some()
            || self
                .expected_predecessor_incarnation_id
                .is_some_and(|id| id.is_nil())
            || self
                .expected_predecessor_owner_epoch
                .is_some_and(|epoch| epoch <= 0)
            || self
                .expected_desired_revision
                .is_some_and(|revision| revision <= 0)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

impl AttemptKey {
    pub fn validate(&self, binding: &RequestBinding) -> Result<(), StoreError> {
        binding.validate()?;
        if self.request != binding.key
            || self.attempt_id.is_nil()
            || self.route_incarnation_id.is_nil()
            || self.session_id.is_nil()
            || self.attempt_id == self.route_incarnation_id
            || self.attempt_id == self.session_id
            || self.route_incarnation_id == self.session_id
            || [self.attempt_id, self.route_incarnation_id, self.session_id]
                .contains(&self.request.request_incarnation_id)
            || !text(&self.worker_node_id, 256)
            || !(1..=3).contains(&self.ordinal)
            || self.owner_epoch != i64::from(self.ordinal)
            || serde_json::to_string(self).map_err(|_| invalid())?.len() > 2048
        {
            return Err(invalid());
        }
        Ok(())
    }
}

impl MutationContext {
    pub fn validate(&self) -> Result<(), StoreError> {
        if self.operation_id.is_nil()
            || !(0..i64::MAX).contains(&self.expected_request_sequence)
            || !(0..i64::MAX).contains(&self.expected_attempt_sequence)
            || self.now_ms <= 0
        {
            return Err(invalid());
        }
        Ok(())
    }
}

impl WorkerBinding {
    pub fn validate(&self, binding: &RequestBinding, key: &AttemptKey) -> Result<(), StoreError> {
        key.validate(binding)?;
        if self.node_id != key.worker_node_id
            || self.worker_instance_id.is_nil()
            || self.planning_generation != binding.planning_generation
            || self.planning_source_digest != binding.planning_source_digest
            || !digest(&self.selected_recipe_digest)
            || !digest(&self.prepared_handle_digest)
            || !source_scope::held_source_matches(
                binding.source_scope.as_ref(),
                self.held_source_version.as_deref(),
            )
            || !digest(&self.output_digest)
            || self.prepared_expires_at_ms <= 0
            || self.prepared_expires_at_ms > binding.original_deadline_ms
        {
            return Err(invalid());
        }
        Ok(())
    }
}

fn validate_domains(domains: &[String], scoped: bool) -> Result<(), StoreError> {
    if domains.is_empty()
        || domains.len() > 32
        || domains.iter().any(|domain| {
            !text(domain, 256) && !(scoped && source_scope::root_key(domain).is_some())
        })
        || domains.windows(2).any(|pair| pair[0] >= pair[1])
        || serde_json::to_string(domains).map_err(|_| invalid())?.len() > 16 * 1024
    {
        return Err(invalid());
    }
    Ok(())
}

impl AttemptClaim {
    pub fn validate(&self) -> Result<(), StoreError> {
        self.context.validate()?;
        self.key.validate(&self.binding)?;
        validate_domains(&self.domains, self.binding.source_scope.is_some())?;
        if self.worker_instance_id.is_nil()
            || self.context.expected_attempt_sequence != 0
            || self.binding.source_scope.as_ref().is_some_and(|scope| {
                self.domains != scope.attempt_domains(&self.key.worker_node_id)
            })
        {
            return Err(invalid());
        }
        Ok(())
    }
}

impl AttemptClose {
    pub fn validate(&self) -> Result<(), StoreError> {
        self.context.validate()?;
        self.key.validate(&self.binding)?;
        if self.worker_instance_id.is_nil() || self.cleanup_operation_id.is_nil() {
            return Err(invalid());
        }
        Ok(())
    }
}

impl AdoptedAttemptClose {
    fn validate(&self) -> Result<(), StoreError> {
        self.context.validate()?;
        self.key.validate(&self.binding)?;
        self.worker.validate(&self.binding, &self.key)?;
        if self.adoption_operation_id.is_nil()
            || self.adoption_operation_id == self.context.operation_id
        {
            return Err(invalid());
        }
        Ok(())
    }
}

impl RequestStatus {
    /// Decode failures and incomplete inventories are unavailable authority,
    /// never an empty set of held resources.
    pub fn validate(&self) -> Result<(), StoreError> {
        self.binding.validate()?;
        if !self
            .binding
            .principal
            .local_user_id()
            .is_some_and(|id| id > 0)
            || self.sequence <= 0
            || !(2..=4).contains(&self.next_ordinal)
            || self.attempts.len() != usize::from(self.next_ordinal - 1)
            || self.last_operation_id.is_nil()
            || !digest(&self.last_payload_digest)
        {
            return Err(invalid());
        }
        for (index, record) in self.attempts.iter().enumerate() {
            record.key.validate(&self.binding)?;
            validate_domains(&record.domains, self.binding.source_scope.is_some())?;
            if self.binding.source_scope.as_ref().is_some_and(|scope| {
                record.domains != scope.attempt_domains(&record.key.worker_node_id)
            }) || usize::from(record.key.ordinal) != index + 1
                || record.sequence <= 0
                || record.worker_instance_id.is_nil()
                || record.last_operation_id.is_nil()
                || !digest(&record.last_payload_digest)
                || record.updated_at_ms <= 0
                || self.attempts[..index].iter().any(|previous| {
                    previous.key.worker_node_id == record.key.worker_node_id
                        || previous.key.attempt_id == record.key.attempt_id
                        || previous.key.session_id == record.key.session_id
                        || previous.key.route_incarnation_id == record.key.route_incarnation_id
                })
            {
                return Err(invalid());
            }
            if let Some(worker) = &record.worker {
                worker.validate(&self.binding, &record.key)?;
                if worker.worker_instance_id != record.worker_instance_id
                    || worker.serving_generation != record.serving_generation
                {
                    return Err(invalid());
                }
            } else if matches!(record.phase, AttemptPhase::Prepared | AttemptPhase::Winner) {
                return Err(invalid());
            }
            if (record.phase == AttemptPhase::Winner
                && self.winner_attempt_id != Some(record.key.attempt_id))
                || (self.winner_attempt_id == Some(record.key.attempt_id)
                    && !matches!(
                        record.phase,
                        AttemptPhase::Winner | AttemptPhase::Cleanup | AttemptPhase::Closed
                    ))
            {
                return Err(invalid());
            }
        }
        if self.winner_attempt_id.is_some_and(|winner| {
            !self
                .attempts
                .iter()
                .any(|record| record.key.attempt_id == winner)
        }) || (self.disposition == RequestDisposition::Adopted
            && self.winner_attempt_id.is_none())
        {
            return Err(invalid());
        }
        Ok(())
    }
}
