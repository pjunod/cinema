/// Which read of an incumbent's recovery memory missed, and how. Each exit of
/// the bind has its own reason, and a deadline names the read it was waiting
/// on, so a refused upgrade says what to fix instead of one generic wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecoveryUnavailable {
    /// The deadline passed during the playback's route read.
    DeadlineRouteRead,
    /// The deadline passed while fencing the source for the link identity.
    DeadlineSourceIdentity,
    /// The deadline passed during the route re-read after the source fence.
    DeadlineRouteReread,
    /// The deadline passed during the recovery-memory read.
    DeadlineMemoryRead,
    /// The viewer's network identity names no local user.
    NoNetworkUser,
    /// The store answered the route read with an error.
    RouteStoreError,
    /// The playback has no route.
    NoRoute,
    /// The route is owned by another node.
    RouteOwnedElsewhere,
    /// The route is not active.
    RouteNotActive,
    /// The route is still publishing.
    RoutePublishing,
    /// The route's owner lease has expired.
    RouteLeaseExpired,
    /// The route belongs to another session than the one planned against.
    RouteOtherSession,
    /// The route's recipe or response exceeds its bound.
    RouteOversized,
    /// The route's recipe does not decode or does not describe this playback.
    RecipeMismatch,
    /// The route's response does not decode or does not match its recipe.
    ResponseMismatch,
    /// The response lists no single selected candidate within its bound.
    CandidateMismatch,
    /// The selected candidate's id is not the one its recipe digest names.
    CandidateIdentity,
    /// The network identity carries no credential generation.
    NoCredentialGeneration,
    /// The source could not be opened or stat'ed for its fence.
    SourceFenceOpen,
    /// The source changed while it was fenced.
    SourceChanged,
    /// The store answered the route re-read after the source fence with an
    /// error.
    RouteRereadStoreError,
    /// The playback had no route at the re-read after the source fence.
    RouteRereadMissing,
    /// The route re-read after the source fence no longer matches the bound
    /// route (another incarnation, owner, epoch or recipe, or no longer
    /// active).
    RouteMoved,
    /// The bound scope is not a valid recovery scope.
    ScopeInvalid,
    /// The store answered the recovery-memory read with an error.
    MemoryStoreError,
}

impl RecoveryUnavailable {
    pub(crate) const ALL: [Self; 25] = [
        Self::DeadlineRouteRead,
        Self::DeadlineSourceIdentity,
        Self::DeadlineRouteReread,
        Self::DeadlineMemoryRead,
        Self::NoNetworkUser,
        Self::RouteStoreError,
        Self::NoRoute,
        Self::RouteOwnedElsewhere,
        Self::RouteNotActive,
        Self::RoutePublishing,
        Self::RouteLeaseExpired,
        Self::RouteOtherSession,
        Self::RouteOversized,
        Self::RecipeMismatch,
        Self::ResponseMismatch,
        Self::CandidateMismatch,
        Self::CandidateIdentity,
        Self::NoCredentialGeneration,
        Self::SourceFenceOpen,
        Self::SourceChanged,
        Self::RouteRereadStoreError,
        Self::RouteRereadMissing,
        Self::RouteMoved,
        Self::ScopeInvalid,
        Self::MemoryStoreError,
    ];

    /// This reason's position in [`Self::ALL`]. Exhaustive, so a new variant
    /// does not compile until it has a slot (a test pins `ALL[index] == self`).
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::DeadlineRouteRead => 0,
            Self::DeadlineSourceIdentity => 1,
            Self::DeadlineRouteReread => 2,
            Self::DeadlineMemoryRead => 3,
            Self::NoNetworkUser => 4,
            Self::RouteStoreError => 5,
            Self::NoRoute => 6,
            Self::RouteOwnedElsewhere => 7,
            Self::RouteNotActive => 8,
            Self::RoutePublishing => 9,
            Self::RouteLeaseExpired => 10,
            Self::RouteOtherSession => 11,
            Self::RouteOversized => 12,
            Self::RecipeMismatch => 13,
            Self::ResponseMismatch => 14,
            Self::CandidateMismatch => 15,
            Self::CandidateIdentity => 16,
            Self::NoCredentialGeneration => 17,
            Self::SourceFenceOpen => 18,
            Self::SourceChanged => 19,
            Self::RouteRereadStoreError => 20,
            Self::RouteRereadMissing => 21,
            Self::RouteMoved => 22,
            Self::ScopeInvalid => 23,
            Self::MemoryStoreError => 24,
        }
    }

    /// The metric label and the reason's name in a refusal.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::DeadlineRouteRead => "deadline_route_read",
            Self::DeadlineSourceIdentity => "deadline_source_identity",
            Self::DeadlineRouteReread => "deadline_route_reread",
            Self::DeadlineMemoryRead => "deadline_memory_read",
            Self::NoNetworkUser => "no_network_user",
            Self::RouteStoreError => "route_store_error",
            Self::NoRoute => "no_route",
            Self::RouteOwnedElsewhere => "route_owned_elsewhere",
            Self::RouteNotActive => "route_not_active",
            Self::RoutePublishing => "route_publishing",
            Self::RouteLeaseExpired => "route_lease_expired",
            Self::RouteOtherSession => "route_other_session",
            Self::RouteOversized => "route_oversized",
            Self::RecipeMismatch => "recipe_mismatch",
            Self::ResponseMismatch => "response_mismatch",
            Self::CandidateMismatch => "candidate_mismatch",
            Self::CandidateIdentity => "candidate_identity",
            Self::NoCredentialGeneration => "no_credential_generation",
            Self::SourceFenceOpen => "source_fence_open",
            Self::SourceChanged => "source_changed",
            Self::RouteRereadStoreError => "route_reread_store_error",
            Self::RouteRereadMissing => "route_reread_missing",
            Self::RouteMoved => "route_moved",
            Self::ScopeInvalid => "scope_invalid",
            Self::MemoryStoreError => "memory_store_error",
        }
    }

    /// Whether the read ran out of time rather than answering.
    pub(crate) const fn is_deadline(self) -> bool {
        matches!(
            self,
            Self::DeadlineRouteRead
                | Self::DeadlineSourceIdentity
                | Self::DeadlineRouteReread
                | Self::DeadlineMemoryRead
        )
    }
}
