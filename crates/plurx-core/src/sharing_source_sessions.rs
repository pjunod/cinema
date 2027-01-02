//! Server-only Source identity and capacity handles. None is wire authority.
#[cfg(feature = "hiqlite-store")]
pub use crate::cluster::membership::{
    MembershipError as SourceAdmissionError, SourceAdmissionMembers,
};
#[cfg(not(feature = "hiqlite-store"))]
pub type SourceAdmissionError = crate::error::StoreError;
#[cfg(not(feature = "hiqlite-store"))]
#[derive(Clone)]
pub enum SourceAdmissionMembers {}

/// A Source write checks the authority of the Store that produced its proof.
#[derive(Clone)]
pub enum SourceAuthority {
    #[cfg(feature = "hiqlite-store")]
    Replicated(SourceAdmissionMembers),
    Local(LocalSourceAuthority),
}

/// Minted only by the native directory owner. This handle cannot be decoded
/// from a request, and every committing guard checks its persisted identity.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalSourceAuthority {
    pub(crate) node_id: String,
    pub(crate) boot_id: Uuid,
    pub(crate) master_fingerprint: String,
    pub(crate) generation: String,
}

impl LocalSourceAuthority {
    pub fn boot_id(&self) -> Uuid {
        self.boot_id
    }

    pub(crate) fn matches_master(&self, key: &crate::secrets::CredentialKey) -> bool {
        self.master_fingerprint == key.sharing_purpose_master_fingerprint()
    }

    fn encoded(&self) -> String {
        serde_json::json!([
            self.node_id,
            self.boot_id,
            self.master_fingerprint,
            self.generation
        ])
        .to_string()
    }

    pub(crate) fn predicate(encoded: &str) -> String {
        format!("EXISTS(SELECT 1 FROM sharing_source_local_authority a JOIN storage_identity s ON s.singleton=1 AND s.node_id=a.node_id AND s.generation=a.generation WHERE a.singleton=1 AND json_array(a.node_id,a.boot_id,a.master_fingerprint,a.generation)={encoded})")
    }

    pub(crate) fn literal_predicate(&self) -> String {
        // The transaction binder scans dollar parameters, including inside
        // strings. Hex encoding keeps opaque identity data out of that grammar.
        Self::predicate(&format!("CAST(X'{}' AS TEXT)", hex::encode(self.encoded())))
    }
}

impl SourceAuthority {
    fn requested_heap_bytes(&self) -> Option<usize> {
        match self {
            Self::Local(local) => local
                .node_id
                .capacity()
                .checked_add(local.master_fingerprint.capacity())?
                .checked_add(local.generation.capacity()),
            #[cfg(feature = "hiqlite-store")]
            Self::Replicated(members) => members.requested_heap_bytes(),
        }
    }

    pub(crate) fn local(&self) -> Option<&LocalSourceAuthority> {
        match self {
            Self::Local(local) => Some(local),
            #[cfg(feature = "hiqlite-store")]
            Self::Replicated(_) => None,
        }
    }

    pub(crate) fn write_guard(
        &self,
        now_ms: i64,
        authority: usize,
        cutoff: usize,
        observed: usize,
    ) -> Result<(String, String, i64, i64), SourceAdmissionError> {
        match self {
            Self::Local(local) => Ok((
                format!(
                    "({}) AND ${cutoff}=${observed} AND ${observed}>0",
                    LocalSourceAuthority::predicate(&format!("${authority}"))
                ),
                local.encoded(),
                now_ms,
                now_ms,
            )),
            #[cfg(feature = "hiqlite-store")]
            Self::Replicated(members) => members.write_guard(now_ms, authority, cutoff, observed),
        }
    }

    pub(crate) fn route_read_guard(
        &self,
        now_ms: i64,
    ) -> Result<(String, String, i64, i64), SourceAdmissionError> {
        match self {
            Self::Local(_) => self.write_guard(now_ms, 1, 2, 3),
            #[cfg(feature = "hiqlite-store")]
            Self::Replicated(members) => members.route_read_guard(now_ms),
        }
    }

    pub(crate) fn compatible_retained_authority(&self, fresh: &Self) -> bool {
        match (self.local(), fresh.local()) {
            (Some(old), Some(fresh)) => old == fresh,
            (None, None) => true,
            _ => false,
        }
    }

    pub(crate) fn same_preparation_floor(&self, fresh: &Self) -> bool {
        match (self, fresh) {
            (Self::Local(old), Self::Local(fresh)) => old == fresh,
            #[cfg(feature = "hiqlite-store")]
            (Self::Replicated(old), Self::Replicated(fresh)) => old.same_preparation_floor(fresh),
            #[cfg(feature = "hiqlite-store")]
            _ => false,
        }
    }

    pub(crate) fn refreshed_after_heartbeat(&self, fresh: &Self) -> bool {
        #[cfg(not(feature = "hiqlite-store"))]
        let _ = fresh;
        match (self, fresh) {
            #[cfg(feature = "hiqlite-store")]
            (Self::Replicated(old), Self::Replicated(fresh)) => {
                old.refreshed_after_heartbeat(fresh)
            }
            _ => false,
        }
    }
}

use crate::{
    error::StoreError,
    playback_principal::PlaybackPrincipal,
    secrets::SealedSecret,
    sharing::{invalid, is_hash, SourceId},
    sharing_catalogue_details::{CatalogueRevisionKey, FileRevision, SourceFileWitness},
};
use uuid::Uuid;

/// Untrusted identity inputs. The intent factory validates these and binds a
/// current server-produced witness; these fields are not themselves authority.
#[derive(Clone)]
pub struct SourceSessionRequest {
    pub principal: PlaybackPrincipal,
    pub request_id: String,
    pub request_fingerprint: String,
    pub playback_id: String,
    pub incarnation_id: Uuid,
    /// The actual worker registry boot supplied by the daemon boundary.
    pub ingress_registry_boot_id: Uuid,
    pub now_ms: i64,
    pub claim_expires_at_ms: i64,
    pub credential_hash: String,
    pub item_id: SourceId,
    pub file_id: SourceId,
    pub file_revision: FileRevision,
}

/// No Serialize/Deserialize/Debug: a wire revision cannot mint this witness.
#[derive(Clone)]
pub struct SourceSessionIntent {
    pub(crate) request: SourceSessionRequest,
    pub(crate) witness: SourceFileWitness,
    pub(crate) revision_key_envelope: SealedSecret,
}
impl SourceSessionIntent {
    /// Requires the result of the current authorized Store witness query and
    /// the Source-purpose key. The mutation must still recheck the snapshot.
    pub(crate) fn from_current_witness(
        request: SourceSessionRequest,
        witness: SourceFileWitness,
        revision_key: &CatalogueRevisionKey,
        revision_key_envelope: SealedSecret,
    ) -> Result<Self, StoreError> {
        Self::from_witness(request, witness, revision_key, revision_key_envelope, false)
    }
    pub(crate) fn from_current_owned_witness(
        request: SourceSessionRequest,
        witness: SourceFileWitness,
        revision_key: &CatalogueRevisionKey,
        revision_key_envelope: SealedSecret,
    ) -> Result<Self, StoreError> {
        Self::from_witness(request, witness, revision_key, revision_key_envelope, true)
    }
    fn from_witness(
        request: SourceSessionRequest,
        witness: SourceFileWitness,
        revision_key: &CatalogueRevisionKey,
        revision_key_envelope: SealedSecret,
        resolved: bool,
    ) -> Result<Self, StoreError> {
        if !matches!(request.principal, PlaybackPrincipal::Sharing { .. })
            || !request.principal.valid_admission_shape()
            || request.ingress_registry_boot_id.is_nil()
            || request.ingress_registry_boot_id.get_version_num() != 4
            || !is_hash(&request.credential_hash)
            || !is_hash(&request.request_fingerprint)
            || !(1..=128).contains(&request.request_id.len())
            || request.request_id.chars().any(char::is_control)
            || !(1..=128).contains(&request.playback_id.len())
            || request.playback_id.chars().any(char::is_control)
            || request.now_ms <= 0
            || request.claim_expires_at_ms <= 0
            || (!resolved && request.claim_expires_at_ms <= request.now_ms)
            || witness.item != request.item_id
            || witness.file != request.file_id
            || revision_key.file_revision(&witness)? != request.file_revision
        {
            return Err(invalid());
        }
        Ok(Self {
            request,
            witness,
            revision_key_envelope,
        })
    }
}

pub enum SourceIntentRead {
    Ready(Box<SourceSessionIntent>),
    Unavailable,
    Capacity,
}

/// Immutable persisted identity. This handle confers no current grant,
/// membership or producer authority and deliberately has no wire encoding.
#[derive(Clone)]
pub struct SourceBindingHandle {
    pub(crate) incarnation_id: Uuid,
    pub(crate) principal: PlaybackPrincipal,
    pub(crate) request_id: String,
    pub(crate) request_fingerprint: String,
    pub(crate) playback_id: String,
    pub(crate) source_server_id: Uuid,
    pub(crate) catalogue_epoch: Uuid,
    pub(crate) library_id: crate::sharing::SourceId,
    pub(crate) item_id: crate::sharing::SourceId,
    pub(crate) file_id: crate::sharing::SourceId,
    pub(crate) file_revision: FileRevision,
    pub(crate) released: bool,
}
impl SourceBindingHandle {
    fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self.principal.requested_heap_bytes()?;
        for capacity in [
            self.request_id.capacity(),
            self.request_fingerprint.capacity(),
            self.playback_id.capacity(),
            self.library_id.requested_heap_bytes()?,
            self.item_id.requested_heap_bytes()?,
            self.file_id.requested_heap_bytes()?,
            self.file_revision.requested_heap_bytes()?,
        ] {
            bytes = bytes.checked_add(capacity)?;
        }
        Some(bytes)
    }

    pub fn incarnation_id(&self) -> Uuid {
        self.incarnation_id
    }
    pub fn principal(&self) -> &PlaybackPrincipal {
        &self.principal
    }
    pub fn request_id(&self) -> &str {
        &self.request_id
    }
    pub fn is_released(&self) -> bool {
        self.released
    }

    /// Compare the complete immutable association, independent of retirement.
    /// Equality does not authorize a write or certify physical settlement.
    pub fn same_identity(&self, other: &Self) -> bool {
        self.incarnation_id == other.incarnation_id
            && self.principal == other.principal
            && self.request_id == other.request_id
            && self.request_fingerprint == other.request_fingerprint
            && self.playback_id == other.playback_id
            && self.source_server_id == other.source_server_id
            && self.catalogue_epoch == other.catalogue_epoch
            && self.library_id == other.library_id
            && self.item_id == other.item_id
            && self.file_id == other.file_id
            && self.file_revision == other.file_revision
    }
    pub fn playback_id(&self) -> &str {
        &self.playback_id
    }
    pub fn request_fingerprint(&self) -> &str {
        &self.request_fingerprint
    }
    pub fn source_server_id(&self) -> Uuid {
        self.source_server_id
    }
    pub fn catalogue_epoch(&self) -> Uuid {
        self.catalogue_epoch
    }
    pub fn library_id(&self) -> &SourceId {
        &self.library_id
    }
    pub fn item_id(&self) -> &SourceId {
        &self.item_id
    }
    pub fn file_id(&self) -> &SourceId {
        &self.file_id
    }
    pub fn file_revision(&self) -> &FileRevision {
        &self.file_revision
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceCapacity {
    SourceSlots,
    GrantSlots,
    PendingStarts,
    /// The grant resolved its whole allowance of Starts inside one day.
    GrantWindow,
}

/// Exact retries retain the original incarnation, including after retirement.
pub enum SourceClaimOutcome {
    Acquired(SourceBindingHandle),
    InFlight(SourceBindingHandle),
    Resolved {
        binding: SourceBindingHandle,
        response_json: String,
    },
    Retired(SourceBindingHandle),
    Conflict,
    Unavailable,
    Capacity(SourceCapacity),
    /// Atomic first-claim refusal: this exact request owns no Source binding,
    /// assignment or ingress custody; locate may select the designated owner.
    RetargetUnassigned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceReleaseOutcome {
    Released,
    ExactReplay,
    Refused,
}

/// The identity an End names when this Source holds nothing for it: no
/// binding, assignment, custody or retained entry. Untrusted wire fields; the
/// Store authenticates the credential and checks the absence itself.
#[derive(Clone)]
pub struct UnadmittedSourceRequest {
    pub credential_hash: String,
    pub viewer_key: String,
    pub request_id: String,
    pub request_fingerprint: String,
    pub playback_id: String,
    pub source_server_id: Uuid,
    pub catalogue_epoch: Uuid,
    pub library_id: SourceId,
    pub item_id: SourceId,
    pub file_id: SourceId,
    pub file_revision: FileRevision,
}

/// An actual local worker's committed assignment. A retained binding or a
/// caller-supplied node string cannot construct this handle. This is not an
/// encoder permit, an active route lease, or takeover authority.
#[derive(Clone)]
pub struct SourceDispatchAssignment {
    pub(crate) binding: SourceBindingHandle,
    pub(crate) owner_node_id: String,
    pub(crate) dispatch_generation: i64,
    pub(crate) members: SourceAuthority,
}
impl SourceDispatchAssignment {
    /// Dynamic heap capacities owned by this assignment and its nested
    /// membership snapshot. The caller counts inline layout and shared Arcs.
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        self.binding
            .requested_heap_bytes()?
            .checked_add(self.owner_node_id.capacity())?
            .checked_add(self.members.requested_heap_bytes()?)
    }

    pub fn binding(&self) -> &SourceBindingHandle {
        &self.binding
    }
    pub fn owner_node_id(&self) -> &str {
        &self.owner_node_id
    }
    pub fn dispatch_generation(&self) -> i64 {
        self.dispatch_generation
    }

    /// Canonical accounting identity for this exact dispatch. This hash carries
    /// no admission or physical closure authority, and survives grant rotation.
    pub fn custody_identity(&self) -> String {
        binding_custody_identity(&self.binding, &self.owner_node_id, self.dispatch_generation)
    }

    /// Membership observations may refresh without changing dispatch lineage.
    pub fn same_identity(&self, other: &Self) -> bool {
        self.binding.same_identity(&other.binding)
            && self.owner_node_id == other.owner_node_id
            && self.dispatch_generation == other.dispatch_generation
    }
    /// Check the original observation's clock before actual queue admission.
    /// Success is not a current grant/floor proof or a physical worker permit.
    pub fn validate_observation_freshness(&self, now_ms: i64) -> Result<(), SourceAdmissionError> {
        self.members.write_guard(now_ms, 1, 2, 3).map(|_| ())
    }
}

pub(crate) fn binding_custody_identity(
    binding: &SourceBindingHandle,
    owner: &str,
    generation: i64,
) -> String {
    let PlaybackPrincipal::Sharing {
        grant_id,
        viewer_key,
    } = &binding.principal
    else {
        unreachable!("Source binding factory accepts only sharing principals")
    };
    let values = [
        binding.principal.owner_key(),
        grant_id.to_string(),
        viewer_key.as_str().to_owned(),
        binding.request_id.clone(),
        binding.request_fingerprint.clone(),
        binding.playback_id.clone(),
        binding.incarnation_id.to_string(),
        owner.to_owned(),
        generation.to_string(),
        binding.source_server_id.to_string(),
        binding.catalogue_epoch.to_string(),
        binding.library_id.as_str().to_owned(),
        binding.item_id.as_str().to_owned(),
        binding.file_id.as_str().to_owned(),
        binding.file_revision.as_str().to_owned(),
    ];
    custody_identity_fields(values)
}
/// Fixed ordered metadata fields, not an opaque binding/assignment factory.
pub(crate) fn custody_identity_fields(values: [String; 15]) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(b"plurx.sharing-source-ingress-owner.v1\0");
    for value in values {
        digest.update((value.len() as u64).to_be_bytes());
        digest.update(value.as_bytes());
    }
    format!("{:x}", digest.finalize())
}

/// Additive ingress activation authority. It is neither driver closure nor
/// a negative-admission receipt; only a guarded Store factory constructs it.
#[derive(Clone)]
pub struct SourceIngressAdmissionPermission {
    pub(crate) assignment: SourceDispatchAssignment,
    pub(crate) registry_boot_id: Uuid,
    pub(crate) members: SourceAuthority,
}
impl SourceIngressAdmissionPermission {
    /// Dynamic heap capacities retained by this ingress capability, including
    /// its independently cloned membership snapshot. The caller counts inline
    /// layout and shared owners separately.
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        self.assignment
            .requested_heap_bytes()?
            .checked_add(self.members.requested_heap_bytes()?)
    }

    pub fn assignment(&self) -> &SourceDispatchAssignment {
        &self.assignment
    }
    pub fn registry_boot_id(&self) -> Uuid {
        self.registry_boot_id
    }
    pub fn validate_observation_freshness(&self, now_ms: i64) -> Result<(), SourceAdmissionError> {
        self.members.write_guard(now_ms, 1, 2, 3).map(|_| ())
    }
}

/// A dispatched Source incarnation this node owned under a driver registry
/// boot it has since superseded: the binding's request names this node, the
/// custody ledger routes to this node under `dead_boot`, and this node's live
/// membership now publishes a different boot. Only the Store constructs it.
/// It authorizes settling what that dead process left behind (seal, boot
/// supersession, the guarded release), never Start, media or Register.
#[derive(Clone)]
pub struct SupersededSourceIncarnation {
    pub(crate) assignment: SourceDispatchAssignment,
    pub(crate) dead_boot: Uuid,
    pub(crate) initial_credential_hash: String,
    pub(crate) grant_token_hash: Option<String>,
    pub(crate) published: Option<(Uuid, i64)>,
    pub(crate) lineage_lost: bool,
}
impl SupersededSourceIncarnation {
    /// Whether the Start resolved but no durable row still says with which
    /// session and control epoch, so `published` cannot disprove a claimed one.
    pub fn lineage_lost(&self) -> bool {
        self.lineage_lost
    }
    pub fn assignment(&self) -> &SourceDispatchAssignment {
        &self.assignment
    }
    /// The registry boot the dead process routed this incarnation under.
    pub fn dead_boot(&self) -> Uuid {
        self.dead_boot
    }
    /// Whether the binding was already released, by this path or another.
    pub fn released(&self) -> bool {
        self.assignment.binding.released
    }
    pub fn initial_credential_hash(&self) -> &str {
        &self.initial_credential_hash
    }
    /// The same credential test the ingress route lookup applies: the
    /// invocation's initial credential, or the grant's current one.
    pub fn credential_matches(&self, hash: &str) -> bool {
        is_hash(hash)
            && (self.initial_credential_hash == hash
                || self.grant_token_hash.as_deref() == Some(hash))
    }
    /// The session id and control epoch the dead process published, when
    /// its Start resolved.
    pub fn published(&self) -> Option<(Uuid, i64)> {
        self.published
    }
}

/// Fresh assignment-stage authority for a first blocked Source activation.
/// It is not renewable route, replacement, or takeover authority.
#[derive(Clone)]
pub struct SourceSessionWriteAuthority {
    pub(crate) assignment: SourceDispatchAssignment,
    pub(crate) intent: Box<SourceSessionIntent>,
}
impl SourceSessionWriteAuthority {
    pub fn assignment(&self) -> &SourceDispatchAssignment {
        &self.assignment
    }
    /// Immutable association for reobserving this assigned startup. It carries
    /// no permission to serve, spawn, assign, or extend the original claim.
    pub fn preparation_scope(&self) -> SourcePreparationScope {
        SourcePreparationScope {
            assignment: self.assignment.clone(),
            request: self.intent.request.clone(),
        }
    }
    /// Required again after commit and before actual queue admission. This
    /// checks the original snapshot clock, not current grant or physical work.
    pub fn validate_observation_freshness(&self, now_ms: i64) -> Result<(), SourceAdmissionError> {
        self.assignment.validate_observation_freshness(now_ms)
    }
}

/// Retained startup identity, never a serving or physical-admission capability.
#[derive(Clone)]
pub struct SourcePreparationScope {
    pub(crate) assignment: SourceDispatchAssignment,
    request: SourceSessionRequest,
}
impl SourcePreparationScope {
    pub fn refresh(&self) -> SourcePreparationRefresh {
        SourcePreparationRefresh {
            scope: self.clone(),
            previous: None,
            attempts: 0,
        }
    }
    pub fn matches_assignment(&self, assignment: &SourceDispatchAssignment) -> bool {
        self.assignment.same_identity(assignment)
    }
    pub(crate) fn matches(&self, authority: &SourceSessionWriteAuthority) -> bool {
        let request = &authority.intent.request;
        self.assignment.same_identity(&authority.assignment)
            && self
                .assignment
                .members
                .same_preparation_floor(&authority.assignment.members)
            && self.request.claim_expires_at_ms == request.claim_expires_at_ms
            && self.request.credential_hash == request.credential_hash
            && self.request.ingress_registry_boot_id == request.ingress_registry_boot_id
    }
}

/// Four bounded observations of one immutable startup. Another attempt is
/// possible only after an assertion admitted nothing and a benign heartbeat
/// advanced the same complete membership floor.
pub struct SourcePreparationRefresh {
    pub(crate) scope: SourcePreparationScope,
    previous: Option<SourceAuthority>,
    attempts: u8,
}
impl SourcePreparationRefresh {
    pub(crate) fn begin(&mut self, members: &SourceAuthority) -> bool {
        if self.attempts >= 4
            || !self
                .scope
                .assignment
                .members
                .same_preparation_floor(members)
            || (self.attempts > 0
                && !self
                    .previous
                    .as_ref()
                    .is_some_and(|old| old.refreshed_after_heartbeat(members)))
        {
            self.attempts = 4;
            self.previous = None;
            return false;
        }
        self.attempts += 1;
        self.previous = None;
        true
    }
    pub(crate) fn refused(&mut self, members: &SourceAuthority) {
        self.previous = Some(members.clone());
    }
}

/// Which assertion rejected this attempt without admitting new work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourcePreparationPhase {
    Activation,
    Preparation,
}

pub enum SourcePreparationAuthorityRead {
    Ready(Box<SourceSessionWriteAuthority>),
    /// This assertion admitted nothing. Refresh still requires an exact
    /// same-floor heartbeat; this variant alone never permits another attempt.
    NoAdmission(SourcePreparationPhase),
    Unavailable,
    Capacity,
}

pub enum SourceWriteAuthorityRead {
    Ready(Box<SourceSessionWriteAuthority>),
    Unavailable,
    Capacity,
}

/// Current resolved Source route and exact live lease, freshly authorized by
/// the actual local worker. This cannot publish, take over, or release work.
#[derive(Clone)]
pub struct SourceOwnedRouteAuthority {
    pub(crate) assignment: SourceDispatchAssignment,
    pub(crate) intent: Box<SourceSessionIntent>,
    pub(crate) session_id: String,
    pub(crate) lease_expires_at_ms: i64,
    pub(crate) lease_revision: i64,
    pub(crate) renewal: crate::domain::MediaSessionRenewal,
}
impl SourceOwnedRouteAuthority {
    /// Copy the observed renewal tuple only for this exact dispatch lineage.
    /// A snapshot does not refresh its authority; the Store still checks freshness.
    pub fn renewal_snapshot_for(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Option<crate::domain::MediaSessionRenewal> {
        if !self.assignment.same_identity(assignment) {
            return None;
        }
        let mut renewal = self.renewal.clone();
        // Preserve the caller-assignment boundary checked again by the Store.
        renewal.incarnation_id = assignment.binding.incarnation_id.to_string();
        Some(renewal)
    }

    pub fn validate_observation_freshness(&self, now_ms: i64) -> Result<(), SourceAdmissionError> {
        self.assignment.validate_observation_freshness(now_ms)
    }
    /// Whether `fresh` is this same owned route after another renewal by the
    /// same owner advanced its lease revision. The renewal guard pins the
    /// exact lease a proof observed, so two renewals by one owner race; the
    /// loser uses the lease `fresh` observed.
    pub fn renewed_by_same_owner(&self, fresh: &Self) -> bool {
        self.assignment.same_identity(&fresh.assignment)
            && self.session_id == fresh.session_id
            && fresh.lease_revision > self.lease_revision
    }

    /// Whether `route` is the live route and exact lease this proof observed:
    /// what the Store requires of the route its own renewal returns.
    pub fn observed_route(&self, route: &crate::domain::MediaSessionRoute) -> bool {
        route.incarnation_id == self.renewal.incarnation_id
            && route.principal == self.assignment.binding.principal
            && route.session_id == self.session_id
            && route.owner_node_id == self.assignment.owner_node_id
            && route.owner_epoch == self.renewal.owner_epoch
            && route.state == "active"
            && route.lease_expires_at_ms == self.lease_expires_at_ms
    }

    /// A heartbeat can commit after the old observation without changing this
    /// route or lease. Only a fresh proof of the same healthy floor can then
    /// authorize another guarded renewal.
    pub fn same_lease_after_heartbeat(&self, fresh: &Self) -> bool {
        self.assignment.same_identity(&fresh.assignment)
            && self.session_id == fresh.session_id
            && self.lease_revision == fresh.lease_revision
            && self.lease_expires_at_ms == fresh.lease_expires_at_ms
            && self.renewal.owner_epoch == fresh.renewal.owner_epoch
            && self
                .assignment
                .members
                .refreshed_after_heartbeat(&fresh.assignment.members)
    }
}
pub enum SourceOwnedRouteAuthorityRead {
    Ready(Box<SourceOwnedRouteAuthority>),
    Unavailable(SourceRouteUnavailable),
    Capacity,
}

/// Why a Source owned-route or publication authority could not be read now.
/// Decided where each refusal is, in the Store: a caller that answers a live
/// viewer retries the ones that pass and ends the session over the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceRouteUnavailable {
    /// The binding, route, lease, grant or intent does not authorize this
    /// owner: the session is over for it.
    Refused,
    /// This node's membership write guard is stale; the next observation
    /// refreshes it.
    MembershipStale,
    /// Every attempt lost the lease-revision race to this same owner's other
    /// renewals: contention, not a change of authority.
    RaceExhausted,
    /// The route exists and is this owner's but is not published yet.
    NotPublished,
}
impl SourceRouteUnavailable {
    /// Whether a caller may expect the same read to succeed shortly.
    #[must_use]
    pub fn passes(self) -> bool {
        !matches!(self, Self::Refused)
    }
}

#[cfg(all(test, feature = "hiqlite-store"))]
mod association_tests {
    use super::*;

    #[test]
    fn source_association_identity_never_collapses_grant_viewer_request_or_file() {
        let binding = SourceBindingHandle {
            incarnation_id: Uuid::new_v4(),
            principal: PlaybackPrincipal::sharing(Uuid::new_v4(), &"a".repeat(64))
                .expect("principal"),
            request_id: "request".into(),
            request_fingerprint: "b".repeat(64),
            playback_id: "playback".into(),
            source_server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            library_id: SourceId::parse("1").expect("library"),
            item_id: SourceId::parse("2").expect("item"),
            file_id: SourceId::parse("3").expect("file"),
            file_revision: FileRevision::parse(&"c".repeat(64)).expect("revision"),
            released: false,
        };
        let mut changed = binding.clone();
        changed.released = true;
        assert!(binding.same_identity(&changed), "retirement keeps identity");
        for dimension in 0..12 {
            let mut changed = binding.clone();
            match dimension {
                0 => changed.incarnation_id = Uuid::new_v4(),
                1 => {
                    changed.principal = PlaybackPrincipal::sharing(Uuid::new_v4(), &"a".repeat(64))
                        .expect("other grant")
                }
                2 => {
                    changed.principal = PlaybackPrincipal::sharing(
                        match &binding.principal {
                            PlaybackPrincipal::Sharing { grant_id, .. } => *grant_id,
                            _ => panic!("sharing fixture"),
                        },
                        &"d".repeat(64),
                    )
                    .expect("other viewer")
                }
                3 => changed.request_id.push('2'),
                4 => changed.request_fingerprint = "d".repeat(64),
                5 => changed.playback_id.push('2'),
                6 => changed.source_server_id = Uuid::new_v4(),
                7 => changed.catalogue_epoch = Uuid::new_v4(),
                8 => changed.library_id = SourceId::parse("4").expect("library"),
                9 => changed.item_id = SourceId::parse("4").expect("item"),
                10 => changed.file_id = SourceId::parse("4").expect("file"),
                11 => {
                    changed.file_revision = FileRevision::parse(&"d".repeat(64)).expect("revision")
                }
                _ => unreachable!(),
            }
            assert!(!binding.same_identity(&changed), "dimension {dimension}");
        }
        let members = crate::cluster::membership::source_admission_members_for_unit_test(
            1,
            &std::collections::BTreeSet::from([1]),
            1,
        )
        .expect("fixture observation");
        let assignment = SourceDispatchAssignment {
            binding,
            owner_node_id: "node".into(),
            dispatch_generation: 1,
            members: SourceAuthority::Replicated(members),
        };
        let mut other = assignment.clone();
        other.owner_node_id.push('2');
        assert!(!assignment.same_identity(&other));
        other = assignment.clone();
        other.dispatch_generation = 2;
        assert!(!assignment.same_identity(&other));
    }
}

/// Current blocked-or-exactly-published Source route permission. This has no
/// wire encoding and does not certify producer readiness. Only the actual
/// worker owner may invoke publication after its registered readiness barrier.
#[derive(Clone)]
pub struct SourcePublicationAuthority {
    pub(crate) owned: SourceOwnedRouteAuthority,
    pub(crate) phase: SourcePublicationPhase,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourcePublicationPhase {
    Pending,
    Published,
}
impl SourcePublicationAuthority {
    pub fn assignment(&self) -> &SourceDispatchAssignment {
        &self.owned.assignment
    }
    pub fn session_id(&self) -> &str {
        &self.owned.session_id
    }
    pub fn validate_observation_freshness(&self, now_ms: i64) -> Result<(), SourceAdmissionError> {
        self.owned.validate_observation_freshness(now_ms)
    }
}
pub enum SourcePublicationAuthorityRead {
    Ready(Box<SourcePublicationAuthority>),
    Unavailable(SourceRouteUnavailable),
    Capacity,
}
