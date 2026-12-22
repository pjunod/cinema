use crate::telemetry::NetworkIdentity;
use plurx_core::domain::{CandidateLinkBinding, MediaFile};
use plurx_core::playback::candidate::CandidateRoute;
use std::sync::Mutex;

/// The request-scoped half of a [`CandidateLinkBinding`]: who is asking and
/// which exact source object they are asking about. The source object version
/// costs an `open` and an `fstat`, and it is a property of the request, not
/// of a candidate, so it is fenced once and every candidate binding of the
/// same request is derived from it.
// No Debug: the credential generation is never exposed through logs.
#[derive(Clone, PartialEq, Eq)]
pub struct SourceLinkIdentity {
    user_id: i64,
    credential_generation: String,
    client_class: String,
    network_fingerprint: String,
    file_id: i64,
    source_size: i64,
    source_mtime: i64,
    source_object_version: String,
}

/// Why [`SourceLinkIdentity::capture`] captured no identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceIdentityMiss {
    /// The network identity names no local user.
    NoUser,
    /// The network identity carries no credential generation.
    NoCredentialGeneration,
    /// The source could not be opened or stat'ed for its fence.
    FenceOpen,
    /// The source changed while it was fenced.
    Changed,
}

impl SourceLinkIdentity {
    /// Fences the source once. It carries no timer of its own: the caller's
    /// advisory deadline bounds it, and a miss is Unknown, never a refusal.
    pub async fn capture(network: &NetworkIdentity, file: &MediaFile) -> Option<Self> {
        Self::capture_classified(network, file).await.ok()
    }

    /// [`Self::capture`], naming why no identity was captured.
    pub(crate) async fn capture_classified(
        network: &NetworkIdentity,
        file: &MediaFile,
    ) -> Result<Self, SourceIdentityMiss> {
        let user_id = network.user_id.ok_or(SourceIdentityMiss::NoUser)?;
        let credential_generation = network
            .credential_generation
            .as_ref()
            .ok_or(SourceIdentityMiss::NoCredentialGeneration)?
            .as_str()
            .to_owned();
        let fence = crate::fragment_index_cluster::open_source_fence(file, None)
            .await
            .map_err(|_| SourceIdentityMiss::FenceOpen)?;
        if !fence.unchanged().await {
            return Err(SourceIdentityMiss::Changed);
        }
        Ok(Self {
            user_id,
            credential_generation,
            client_class: network.client_class.clone(),
            network_fingerprint: network.network_fingerprint.clone(),
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            source_object_version: fence.object_version().to_owned(),
        })
    }

    /// The request's identity: inside a create — or a Decision run under
    /// [`with_decision_source_link`] — the source is fenced once and every
    /// later read of the same request reuses that fence; outside both (or for
    /// another requester or file) this is [`Self::capture`].
    ///
    /// A check that must observe a source replaced DURING the create — the
    /// post-acceptance comparison, the staged registration — uses
    /// [`Self::capture`] via the link receipt binding so it fences again.
    pub async fn for_request(network: &NetworkIdentity, file: &MediaFile) -> Option<Self> {
        Self::for_request_classified(network, file).await.ok()
    }

    /// [`Self::for_request`], naming why no identity was captured.
    pub async fn for_request_classified(
        network: &NetworkIdentity,
        file: &MediaFile,
    ) -> Result<Self, SourceIdentityMiss> {
        if let Some(identity) =
            crate::media_pool::create_source_link(|identity| identity.describes(network, file))
        {
            return Ok(identity);
        }
        if let Some(identity) = DECISION_SOURCE_LINK
            .try_with(|cell| {
                cell.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .filter(|identity| identity.describes(network, file))
                    .cloned()
            })
            .ok()
            .flatten()
        {
            return Ok(identity);
        }
        let identity = Self::capture_classified(network, file).await?;
        crate::media_pool::remember_create_source_link(&identity);
        let _ = DECISION_SOURCE_LINK.try_with(|cell| {
            *cell
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(identity.clone());
        });
        Ok(identity)
    }

    /// The exact source object version this request fenced.
    pub fn source_object_version(&self) -> &str {
        &self.source_object_version
    }

    fn describes(&self, network: &NetworkIdentity, file: &MediaFile) -> bool {
        Some(self.user_id) == network.user_id
            && network
                .credential_generation
                .as_ref()
                .is_some_and(|generation| generation.as_str() == self.credential_generation)
            && self.client_class == network.client_class
            && self.network_fingerprint == network.network_fingerprint
            && self.file_id == file.id
            && self.source_size == file.size
            && self.source_mtime == file.mtime
    }

    pub fn recovery_scope(
        self,
        playback_id: &str,
        recovery_epoch: &str,
    ) -> plurx_core::store::CandidateRecoveryScope {
        plurx_core::store::CandidateRecoveryScope {
            user_id: self.user_id,
            playback_id: playback_id.to_owned(),
            recovery_epoch: recovery_epoch.to_owned(),
            file_id: self.file_id,
            source_size: self.source_size,
            source_mtime: self.source_mtime,
            source_object_version: self.source_object_version,
            credential_generation: self.credential_generation,
            client_class: self.client_class,
        }
    }

    pub fn candidate(
        &self,
        recipe_digest: [u8; 32],
        route: CandidateRoute,
    ) -> CandidateLinkBinding {
        CandidateLinkBinding {
            user_id: self.user_id,
            credential_generation: self.credential_generation.clone(),
            client_class: self.client_class.clone(),
            network_fingerprint: self.network_fingerprint.clone(),
            file_id: self.file_id,
            source_size: self.source_size,
            source_mtime: self.source_mtime,
            source_object_version: self.source_object_version.clone(),
            recipe_digest,
            route,
        }
    }
}

tokio::task_local! {
    /// A Decision's [`SourceLinkIdentity`], fenced once — the same reuse a
    /// create gets from its startup budget (`media_pool::create_source_link`).
    static DECISION_SOURCE_LINK: Mutex<Option<SourceLinkIdentity>>;
}

/// Run one Decision's advisory reads with ONE source fence between them:
/// inside `work`, [`SourceLinkIdentity::for_request`] fences the source on its
/// first call and every later call for the same requester and file reuses
/// that identity, exactly as inside a create. Without it each live-proof,
/// recovery-memory and negative-filter read of one Decision opened and
/// `fstat`ed the source again.
pub async fn with_decision_source_link<T>(work: impl std::future::Future<Output = T>) -> T {
    DECISION_SOURCE_LINK.scope(Mutex::new(None), work).await
}

impl From<SourceIdentityMiss>
    for crate::playback_control::recovery_unavailable::RecoveryUnavailable
{
    fn from(miss: SourceIdentityMiss) -> Self {
        use SourceIdentityMiss as Miss;
        match miss {
            Miss::NoUser => Self::NoNetworkUser,
            Miss::NoCredentialGeneration => Self::NoCredentialGeneration,
            Miss::FenceOpen => Self::SourceFenceOpen,
            Miss::Changed => Self::SourceChanged,
        }
    }
}
