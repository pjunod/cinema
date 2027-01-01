//! The storage boundary.
//!
//! Everything that must survive a node (and later, replicate across the
//! cluster) goes through the [`Store`] trait family. Phase 0–2:
//! [`SqliteStore`] on local disk. Phase 3 spike / Phase 4: a raft-replicated
//! backend implements these same traits, and single-node mode becomes a
//! 1-voter cluster — same code path. See `docs/ARCHITECTURE.md` §2.
//!
//! The trait is split by domain area purely for readability; consumers hold
//! one `Arc<dyn Store>`. Contract notes for future backends:
//! - Operations are linearizable from the caller's perspective.
//! - A successful write method is durable (on a cluster: quorum-acked).
//!   The HTTP progress coalescer sits above this boundary: an intermediate
//!   active-playback beat may receive a soft acknowledgement while its newest
//!   value is pending, and the response exposes only the durable state.
//! - Implementations are shared via `Arc`, never cloned per-request.

pub mod adaptive_resource_attempts;
pub mod analysis_coordination;
mod analysis_source_scope;
mod copy_index_v3;
pub mod fragment_index_fresh;
pub mod hdr10plus_authored;
pub mod hdr10plus_generated;
pub mod playback_device_caps;
pub mod title_logos;
pub(crate) mod user_identity;
pub use playback_device_caps::PlaybackDeviceCaps;
pub mod playback_input_keys;
pub use copy_index_v3::{
    copy_index_v3_publish_payload, copy_index_v3_rebuild_generation, copy_index_v3_source_key,
    CopyIndexSourceAttestation, CopyIndexV3Artifact, CopyIndexV3Head, CopyIndexV3HeadState,
    CopyIndexV3Location, CopyIndexV3Quarantine, CopyIndexV3Variant,
    COPY_INDEX_V3_CONTRADICTION_CODE, COPY_INDEX_V3_NO_HOLDER_CODE, COPY_INDEX_V3_SEALED_INIT_CODE,
};
#[cfg(test)]
mod cinema_goldens;
pub mod sharing;
pub use sharing::SharingStore;
pub mod sharing_catalogue;
pub use sharing_catalogue::SharingCatalogueStore;
pub mod sharing_catalogue_artwork;
pub use sharing_catalogue_artwork::SharingSourceArtworkStore;
pub mod sharing_catalogue_source;
pub use sharing_catalogue_source::SharingSourceCatalogueStore;
pub mod sharing_catalogue_details;
pub use sharing_catalogue_details::SharingSourceDetailsStore;
pub mod sharing_file_locators;
pub mod sharing_purpose_keys;
pub use sharing_file_locators::SharingFileLocatorStore;
pub use sharing_purpose_keys::SharingPurposeKeyStore;
pub mod sharing_ingress_custody;
mod sharing_receiver_delivery;
pub use sharing_ingress_custody::SharingIngressCustodyStore;
pub use sharing_receiver_delivery::SharingReceiverDeliveryStore;
mod sharing_receiver_capsule_refresh;
pub use sharing_receiver_capsule_refresh::ReceiverCleanupCapsules;
mod sharing_receiver_ingress;
pub use sharing_receiver_ingress::SharingReceiverIngressStore;
pub mod sharing_receiver_orphans;
pub mod sharing_receiver_progress;
pub mod sharing_receiver_retirement;
pub use sharing_receiver_retirement::SharingReceiverRetirementStore;
pub mod sharing_plex_sessions;
pub use sharing_plex_sessions::PlexSessionStore;
pub mod sharing_receiver_sessions;
pub use sharing_receiver_progress::SharingReceiverProgressStore;
pub(crate) mod sharing_source_layout;
#[cfg(feature = "hiqlite-store")]
pub(crate) mod sharing_source_schema;
pub use sharing_receiver_sessions::SharingReceiverSessionStore;
pub mod sharing_source_ingress_custody;
pub mod sharing_source_sessions;
pub use sharing_source_ingress_custody::SharingSourceIngressCustodyStore;
pub use sharing_source_sessions::SharingSourceSessionStore;
/// Application-owned measurement metadata grafted onto a stored FFprobe report.
/// Source comparisons must omit this member; it is not emitted by FFprobe.
pub const CONTENT_ENCODING_PROBE_KEY: &str = "plurx_content_encoding";

pub mod classification;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_sharing;
pub use classification::ClassificationStore;
mod tmdb_match;
pub use tmdb_match::TmdbMatchChange;
mod audio_sample_entry_backfill;
mod downloaded_subtitles;
mod dv_conversion;
pub use audio_sample_entry_backfill::{
    audio_sample_entry_backfill_page, AudioSampleEntryBackfillCursor, AudioSampleEntryBackfillPage,
    AudioSampleEntryBackfillPort,
};
mod field_order_backfill;
pub use field_order_backfill::{
    field_order_backfill_page, FieldOrderBackfillPage, FieldOrderBackfillPort,
};
mod file_grants;
pub mod invitations;
pub use invitations::InvitationStore;
mod ai_subtitle_compat;
pub mod ai_subtitles;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_invitations;
pub mod remote;
pub mod shared_caption_read;
mod shared_caption_schema;
pub mod subtitle_translation;
pub mod subtitle_translation_mutation;
pub mod subtitle_translation_publication;
pub mod subtitle_translation_read;
pub mod subtitle_translation_settings;
pub use remote::RemoteStore;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_remote;
pub use downloaded_subtitles::{
    valid_downloaded_vtt, MAX_DOWNLOADED_SUBTITLES, MAX_DOWNLOADED_SUBTITLE_BYTES,
};
pub use file_grants::{FileGrant, FileGrantStore, NewFileGrant, FILE_GRANTS_SCHEMA};
pub mod access_tokens;
pub use access_tokens::AccessTokenStore;
pub mod binge;
pub use binge::BingeStore;
pub(crate) mod analysis_history_sweep;
mod analysis_ready_interest;
pub(crate) mod apply_indexes;
mod background_job_dispatch;
mod background_job_maintenance_indexes;
mod background_job_waiter_indexes;
mod background_queue_upkeep;
pub mod delegation;
pub mod device_sign_ins;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_device_sign_ins;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_playback_handoffs;
pub mod playback_handoffs;
pub use delegation::DelegationStore;
pub use device_sign_ins::{
    ClaimedDeviceSignIn, DeviceSignInDecision, DeviceSignInDecisionOutcome, DeviceSignInProgress,
    DeviceSignInRedemption, DeviceSignInStatus, DeviceSignInStore, NearbyDeviceSignIn,
    NewDeviceSignIn, DEVICE_SIGN_IN_MAX_LIVE, DEVICE_SIGN_IN_MAX_PER_ADDRESS,
    DEVICE_SIGN_IN_MAX_PER_PROXY, DEVICE_SIGN_IN_TTL_SECS,
};
pub use playback_handoffs::{
    NewPlaybackHandoff, PlaybackHandoff, PlaybackHandoffRedeemOutcome, PlaybackHandoffRedemption,
    PlaybackHandoffStore, PlaybackHandoffTokenScope, PLAYBACK_HANDOFF_CODE_TTL_SECS,
    PLAYBACK_HANDOFF_TOKEN_TTL_SECS,
};
mod candidate_link;
mod candidate_recovery;
pub use candidate_recovery::{
    CandidateRecoveryCause, CandidateRecoveryMemory, CandidateRecoveryObservation,
    CandidateRecoveryScope,
};
mod continuous_family;
mod prepared_output;
pub use prepared_output::PreparedOutputSeal;
mod fragindex;
mod fragment_index_cluster;
#[cfg(test)]
#[path = "../../tests/support/fragment_prune_budget.rs"]
mod fragment_prune_tests;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_classification;
pub(crate) mod plex_accounts;
/// The published Plex adjunct tables, for the contract fixture that tells
/// these always-present Local adjuncts apart from gated Sharing lineage.
#[cfg(feature = "hiqlite-contract-tests")]
#[doc(hidden)]
pub use plex_accounts::PLEX_ADJUNCT_TABLES as VALIDATION_PLEX_ADJUNCT_TABLES;
mod quality_cancellation;
mod quality_ledger;
pub use continuous_family::{
    ContinuousAudioDescription, ContinuousFamilyDescription, ContinuousVideoDescription,
};
pub use quality_cancellation::QualityCancellationReceipt;
pub use quality_ledger::QualityLedgerSnapshot;
mod jellyfin_catalog;
pub use jellyfin_catalog::{
    JellyfinCatalogArtwork, JellyfinCatalogIdentity, JellyfinCatalogLibrary,
    JellyfinCatalogMissing, JellyfinCatalogMode, JellyfinCatalogPage, JellyfinCatalogQuery,
    JellyfinCatalogSort, JellyfinCatalogStore,
};
#[cfg(feature = "hiqlite-store")]
mod hiqlite_jellyfin_catalog;
mod jellyfin_identity;
mod jellyfin_login;
mod jellyfin_play;
mod jellyfin_watch;
pub use jellyfin_play::{
    JellyfinPlay, JellyfinPlayActivation, JellyfinPlayScope, JellyfinPlayStore, NewJellyfinPlay,
    JELLYFIN_PENDING_PLAYS_PER_LOGIN, JELLYFIN_PENDING_PLAYS_SERVER, JELLYFIN_PENDING_PLAY_TTL_MS,
    JELLYFIN_TERMINAL_PLAY_TTL_MS, JELLYFIN_TOMBSTONES_PER_LOGIN,
};
pub use jellyfin_watch::{JellyfinProgressProvenance, JellyfinProgressWrite};
#[cfg(feature = "hiqlite-store")]
mod hiqlite_jellyfin_play;
pub use jellyfin_login::{
    JellyfinClientFamily, JellyfinCompatibilityState, JellyfinLoginStore, JellyfinLoginWrite,
};
#[cfg(feature = "hiqlite-store")]
mod hiqlite_jellyfin_login;
mod renditionplan;
pub use jellyfin_identity::{JellyfinEntityId, JellyfinEntityKind, JellyfinIdentityStore};
#[cfg(feature = "hiqlite-store")]
mod hiqlite_jellyfin_identity;
mod sqlite;
mod telemetry;
mod timeline_annotations;

pub(crate) mod catalog_guard;
// Only the replicated (hiqlite-store) install plans an object set.
mod duplicate_shows;
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) mod object_set;
pub(crate) mod offload;
mod publication;
mod scan_identity_repair;
mod schema_lineage;
#[cfg(feature = "hiqlite-contract-tests")]
#[doc(hidden)]
pub use schema_lineage::{validation_sqlite_bridge_rollback, validation_sqlite_union_fingerprint};
mod sql_source;
pub use duplicate_shows::{
    find_duplicate_shows, DuplicateShow, DuplicateShowGroup, DuplicateShowReason, ShowFile,
    ShowIdentity, ShowIdentityEvidence,
};
pub use scan_identity_repair::{
    plan_identity_repair, IdentityRepairBlocker, IdentityRepairCounts, IdentityRepairFile,
    IdentityRepairFileMove, IdentityRepairItem, IdentityRepairItemMove, IdentityRepairOutcome,
    IdentityRepairPlan, IdentityRepairSnapshot, IdentityRepairWatch, IdentityRepairWatchConflict,
    IdentityRepairWatchCopy, IDENTITY_REPAIR_EPISODES_MAX, IDENTITY_REPAIR_FILES_MAX,
    IDENTITY_REPAIR_PLAN_BYTES_MAX, IDENTITY_REPAIR_SEASONS_MAX, IDENTITY_REPAIR_SHOWS_MAX,
    IDENTITY_REPAIR_SHOWS_MIN, IDENTITY_REPAIR_WATCHES_MAX,
};

pub mod applied_view;
pub use applied_view::{
    applied_mark_tables, SharingWatch, TableWatch, APPLIED_MARK_DELETES_ONLY, SHARING_WATCH_TABLES,
};
pub use applied_view::{
    AppliedRoute, AppliedSettings, AppliedSnapshot, AppliedTable, AppliedView, AppliedViewMetrics,
    AppliedViewObservation, FactInstant, SettingsDigest, SettingsWriteFloor, StampCheck,
    ViewFallback, ViewSource, ViewStamp, APPLIED_VIEW_TABLES, LIBRARY_RECEIPT_WATCH_TABLE,
};
#[cfg(feature = "hiqlite-store")]
mod hiqlite;
/// The replicated auth schema (`settings`, `users`, `tokens`, ...) the cluster
/// bootstrap installs, for tests that run production SQL against the
/// production table definitions.
#[cfg(all(test, feature = "hiqlite-store"))]
pub(crate) fn replicated_auth_schema() -> &'static str {
    hiqlite::AUTH_SCHEMA
}
/// The replicated `media_sessions` declaration, for the same tests.
#[cfg(all(test, feature = "hiqlite-store"))]
pub(crate) fn replicated_media_sessions_schema() -> &'static str {
    hiqlite_sessions::MEDIA_SESSIONS_SCHEMA
}
#[cfg(feature = "hiqlite-store")]
#[doc(hidden)]
pub use hiqlite::validation_time_http_store_operation;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_annotations;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_background_jobs;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_catalog;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_coordination;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_curation;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_durable;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_dv_conversion;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_dvr;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_fragment_index_cluster;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_import;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_library_channels;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_live_tv_resource;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_media;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_pretranscode;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_publication;
/// Formal-verification conformance seam for the chosen replicated insertion;
/// compiled only for the three-voter Store contract suite.
#[cfg(feature = "hiqlite-contract-tests")]
#[doc(hidden)]
pub use hiqlite_publication::conformance as publication_conformance;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_plex_accounts;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_reading;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_sessions;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_shared_cache;
#[cfg(feature = "hiqlite-store")]
mod hiqlite_timeline_annotations;
#[cfg(feature = "hiqlite-store")]
mod watch_fence;

/// The placeholder-order census over every replicated slice above. It is a
/// test module rather than a lint because the rule it enforces is the one
/// `hiqlite::validate_sql` applies at runtime, and the two must not drift.
#[cfg(all(test, feature = "hiqlite-store"))]
mod placeholder_census;

/// K-04 M3: a source census of consistent reads per replicated slice. Not a
/// latency or request-rate measurement; see the module documentation.
#[cfg(all(test, feature = "hiqlite-store"))]
mod consistent_read_census;

#[macro_use]
pub mod background_jobs;
pub(crate) mod encoded_output_publications;
pub use background_jobs::{AnalysisViewerInterest, ArtifactViewerInterest, BackgroundJobStore};
mod audio_equivalence_jobs;
mod background_job_turns;
#[cfg(test)]
mod background_jobs_activity_tests;
pub mod background_jobs_artwork;
mod background_jobs_copy_output;
mod background_jobs_delivery;
pub mod background_jobs_domain;
pub mod background_jobs_embeddings;
mod background_jobs_fragment;
pub mod background_jobs_fragment_admission;
pub mod background_jobs_integrity;
pub mod background_jobs_library;
mod background_jobs_maintenance;
mod background_jobs_migration;
mod background_jobs_observation;
mod background_jobs_offline;
pub mod background_jobs_predictions;
pub mod background_jobs_preparation;
pub mod background_jobs_pretranscode;
pub mod background_jobs_probe;
pub mod background_jobs_provider;
mod background_jobs_publication;
pub mod background_jobs_resources;
pub mod background_jobs_subtitle;
#[cfg(test)]
mod background_jobs_tests;
pub mod background_jobs_transcode;
pub mod background_jobs_transcription;
pub mod classification_schedule;
#[cfg(test)]
mod copy_index_v3_tests;
pub(crate) mod curation_sql;
mod custody_retention;
pub mod dv_active_area;
mod dv_levels_jobs;
pub mod dv_lost_conversions;
pub mod dv_m7_attempts;
pub mod dv_m7_outcomes;
pub mod dv_m7_receipts;
pub mod dv_refit_jobs;
pub mod dv_title_jobs;
mod dv_title_jobs_schema;
mod fragment_publication;
mod hdr10plus_generation_jobs;
mod library_annotations_schema;
mod library_curation_schema;
pub mod offline_claim;
pub mod offline_expiry;
mod planning_capacity;
pub mod replicated;
mod resource_settings_schema;
pub use planning_capacity::{CapacityInstallation, PlanningCapacity};
pub mod reader_turns;
pub mod scan_request_v2;
mod source_leases;
#[cfg(all(test, feature = "hiqlite-store"))]
mod source_leases_tests;
mod storage_domain_pending;
pub(crate) mod storage_domain_pending_api;
mod subtitle_engine_receipts_schema;
mod subtitle_managed_schema;
pub mod subtitle_text_translation;
mod subtitle_text_translation_schema;
mod subtitle_translation_indexes;
mod subtitle_translation_schema;
mod subtitle_translation_tracks;
pub(crate) mod watch_signal;
pub mod watched_drain;

#[cfg(feature = "hiqlite-contract-tests")]
pub use dv_conversion::validation_pre_provenance_admission_trigger;

/// Canonical expanded generation and its generated contract for owned fixtures.
#[cfg(feature = "hiqlite-contract-tests")]
pub fn validation_expanded_source_lease_fixture(
    ai_authority: bool,
) -> Result<(rusqlite::Connection, Vec<String>), crate::error::StoreError> {
    let conn = sqlite::SqliteStore::open_migrated_through(source_leases::EXPANDED_VERSION)?;
    fragment_publication::install_sqlite(&conn)?;
    if ai_authority {
        // Keep the current non-lease triggers in the expanded catalogue oracle.
        conn.execute_batch(dv_m7_attempts::SQLITE_MIGRATION)?;
        conn.execute_batch(dv_m7_outcomes::SCHEMA)?;
        conn.execute_batch(dv_m7_attempts::SQLITE_SUPERSESSION_MIGRATION)?;
        conn.execute_batch(background_job_turns::AI_AUTHORITY_MIGRATION)?;
        conn.execute_batch(subtitle_translation_schema::AUTHORITY_MIGRATION)?;
        conn.execute_batch(subtitle_translation_schema::FINISH_MIGRATION)?;
        conn.execute_batch(subtitle_translation_schema::PROVISIONAL_MIGRATION)?;
        conn.execute_batch(subtitle_translation_schema::UNCONFIRMED_MIGRATION)?;
        conn.execute_batch(source_leases::EXPANDED_AI_AUTHORITY_MIGRATION)?;
        conn.execute_batch(source_leases::JOB_RESOURCES_MIGRATION)?;
    }
    Ok((conn, source_leases::statements(source_leases::CONTRACT)))
}

pub use dv_lost_conversions::{DvLostConversion, DV_LOST_CONVERSION_READ_MAX};

pub use dv_conversion::{
    DvCommittedCleanup, DvConversion, DvConversionCandidate, DvConversionMode,
    DvConversionProgress, DvConversionProgressSnapshot, DvConversionQueueBatch, DvConversionState,
    DvConversionStore, DvRecoveryGuard, DvRecoveryGuardSnapshot, DvRecoveryGuardState,
    DvRecoveryGuardSummary, QueueDvConversionOutcome, DV_CONVERSION_LEDGER_READ_MAX,
    DV_CONVERSION_MODE_DISABLED_REASON, DV_CONVERSION_QUEUE_BATCH_MAX, DV_ORIGINAL_KEPT_ANYWAY,
    DV_RECOVERY_GUARD_READ_MAX,
};

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Exact replicated exclusion claim required by clustered credential writes.
///
/// Only the membership coordinator can mint one. Store implementations use
/// the opaque value as a transaction predicate so a credential proposal that
/// arrives after cancellation cleanup cannot commit outside its membership
/// exclusion interval. Standalone SQLite passes no claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheAdminMutationClaim(String);

pub const TOKEN_SUMMARY_MAX: usize = 256;

/// Largest device label, in bytes, that a login may persist.
///
/// The label is the one field in `tokens` a caller both chooses and can
/// repeat: every successful login appends a row carrying whatever string the
/// client sent. `TOKEN_SUMMARY_MAX` bounds the device inventory to 256 rows
/// but says nothing about bytes, so without a byte bound one account can mint
/// hundreds of sessions whose labels are each as large as the login body
/// limit allows and turn a single `GET /api/v1/me/devices` into hundreds of
/// MiB of allocation and response — and, on a cluster, replicate each of
/// those labels to every member.
///
/// 256 bytes is the number because a device label is a short human display
/// string: "Paul's iPhone", "Chrome on Windows", "Apple TV (Living Room)", or
/// at the long end a model name derived from a user agent, which runs to
/// roughly 150 bytes. 256 leaves room above every real client while making
/// the worst case arithmetic rather than a hope: 256 rows x 256 bytes is a
/// 64 KiB ceiling on the labels in one inventory response, the same order as
/// the rest of that JSON body. A smaller bound would clip legitimate names in
/// non-Latin scripts, where one character costs three bytes; a larger one buys
/// nothing a client needs and multiplies by 256.
///
/// A label over the bound is **rejected at the write**, not dropped at the
/// read: `POST /api/v1/auth/login` answers `400` and mints no token, so the
/// caller learns immediately rather than discovering later that a device it
/// believes is named is anonymous. Rows an older build already stored are
/// capped by [`bounded_device_label`] where the inventory is projected, so a
/// database that predates this bound still serves a bounded response and
/// still shows every device the user can revoke.
pub const MAX_DEVICE_LABEL_BYTES: usize = 256;

/// Cap a stored label for projection at [`MAX_DEVICE_LABEL_BYTES`].
///
/// Truncation stops at the nearest character boundary at or below the bound,
/// so the result is always valid UTF-8 and never longer than the bound. This
/// runs on read for legacy rows only — new writes are refused above the bound
/// — and it truncates rather than omitting the row, because a device the user
/// cannot see is a device the user cannot revoke.
pub fn bounded_device_label(label: Option<String>) -> Option<String> {
    label.map(|mut label| {
        if label.len() <= MAX_DEVICE_LABEL_BYTES {
            return label;
        }
        let mut end = MAX_DEVICE_LABEL_BYTES;
        while end > 0 && !label.is_char_boundary(end) {
            end -= 1;
        }
        label.truncate(end);
        label
    })
}

/// Privacy-safe login-token metadata for account device management. The full
/// digest remains inside the Store; eight hex characters identify one row
/// only after the Store has proved the prefix is unique for that user.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct TokenSummary {
    pub token_hash_prefix: String,
    pub device: Option<String>,
    pub created_at: i64,
    pub last_seen_at: i64,
}

/// What a login-token lookup found. `Expired` is distinct from `Unknown` so
/// the HTTP layer can tell a client "you were signed out after N idle days"
/// instead of a bare 401; an expired token's activity is never refreshed, so
/// presenting it cannot slide it back to life.
/// Which surface a login token was issued for. A Jellyfin compatibility
/// login authenticates only the compatibility facade; native and Plex
/// surfaces refuse it, so a token pulled off a shared TV is not a native
/// account bearer. A playback handoff token (redeemed from a one-time code,
/// `playback_handoffs.rs`) is likewise refused by every native route; it
/// authenticates only while unexpired and while the token that minted it
/// still exists, and only the handoff routes accept it, for one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenAudience {
    Native,
    JellyfinCompatibility,
    PlaybackHandoff,
}
impl TokenAudience {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::JellyfinCompatibility => "jellyfin",
            Self::PlaybackHandoff => "playback_handoff",
        }
    }
}
#[derive(Clone, Debug)]
pub enum TokenAuthentication {
    Authenticated(User),
    Expired { idle_days: i64 },
    Unknown,
}

/// A reusable authentication answer from the same authoritative token/policy
/// read. Backends that cannot supply the exact boundary leave `lease` absent.
#[derive(Clone, Debug)]
pub struct TokenAuthenticationProof {
    pub authentication: TokenAuthentication,
    pub lease: Option<TokenAuthenticationLease>,
    /// The bearer is a personal access token, not a sign-in. It must never
    /// stand in as a cached proof of any kind: its end date, revocation and
    /// password check are read from the Store on every request.
    pub personal_access_token: bool,
}

#[derive(Clone, Debug)]
pub struct TokenAuthenticationLease {
    pub observed_at: i64,
    pub expires_at: i64,
    /// Embedded clients bind the same local SQLite image across the read and
    /// every reuse. Backends without a known local image return no lease.
    pub source_image: Option<TokenProofSource>,
}

/// An opaque local image witness; no database handle escapes to the daemon.
#[derive(Clone)]
pub struct TokenProofSource {
    #[cfg(feature = "hiqlite-store")]
    watch: std::sync::Arc<::hiqlite::AppliedWatch>,
    #[cfg(feature = "hiqlite-store")]
    local: ::hiqlite::LocalDbRaftMetrics,
}

impl std::fmt::Debug for TokenProofSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TokenProofSource")
            .finish_non_exhaustive()
    }
}

impl TokenProofSource {
    #[cfg(feature = "hiqlite-store")]
    pub(crate) fn local(
        mark: ::hiqlite::AppliedMarkHandle,
        local: ::hiqlite::LocalDbRaftMetrics,
    ) -> Self {
        Self {
            watch: std::sync::Arc::new(mark.watch(&[])),
            local,
        }
    }
    pub fn still_valid(&self) -> bool {
        #[cfg(feature = "hiqlite-store")]
        {
            let local = self.local.membership_snapshot();
            local.running
                && local.committed
                && local.members.contains(&local.node_id)
                && self.watch.trusted()
                && !self.watch.moved()
        }
        #[cfg(not(feature = "hiqlite-store"))]
        {
            false
        }
    }
}

impl TokenAuthenticationProof {
    pub fn uncached(authentication: TokenAuthentication) -> Self {
        Self {
            authentication,
            lease: None,
            personal_access_token: false,
        }
    }

    /// A native miss on `tokens`: a live personal access token's account, or
    /// unknown. Never cacheable (see [`Self::personal_access_token`]).
    pub fn personal_access_token(user: Option<User>) -> Self {
        match user {
            Some(user) => Self {
                authentication: TokenAuthentication::Authenticated(user),
                lease: None,
                personal_access_token: true,
            },
            None => Self::uncached(TokenAuthentication::Unknown),
        }
    }

    #[cfg(any(feature = "hiqlite-store", test))]
    pub(crate) fn authenticated(
        user: User,
        observed_at: i64,
        last_seen_at: i64,
        policy: Option<crate::auth::TokenIdlePolicy>,
    ) -> Self {
        // Re-read no later than the next activity refresh. Cache hits cannot
        // keep an idle stamp alive, and policy expiry is never rounded up.
        let expires_at = observed_at
            .saturating_add(crate::auth::ACTIVITY_REFRESH_SECS)
            .min(
                last_seen_at
                    .saturating_add(crate::auth::ACTIVITY_REFRESH_SECS)
                    .saturating_add(1),
            );
        let expires_at = policy.map_or(expires_at, |policy| {
            expires_at.min(policy.expires_at(last_seen_at))
        });
        Self {
            personal_access_token: false,
            authentication: TokenAuthentication::Authenticated(user),
            lease: (expires_at > observed_at).then_some(TokenAuthenticationLease {
                observed_at,
                expires_at,
                source_image: None,
            }),
        }
    }
}

#[cfg(test)]
mod token_authentication_proof_tests {
    use super::*;
    fn user() -> User {
        User {
            id: 1,
            username: "viewer".into(),
            password_hash: String::new(),
            is_admin: false,
            created_at: 0,
        }
    }
    #[test]
    fn reusable_authentication_never_postpones_an_activity_refresh() {
        let fresh = TokenAuthenticationProof::authenticated(user(), 100, 100, None);
        assert_eq!(
            fresh
                .lease
                .expect("fresh activity admits a bounded lease")
                .expires_at,
            160
        );
        let nearly_due = TokenAuthenticationProof::authenticated(user(), 159, 100, None);
        assert_eq!(
            nearly_due
                .lease
                .expect("activity before refresh deadline admits a short lease")
                .expires_at,
            161
        );
        let due = TokenAuthenticationProof::authenticated(user(), 161, 100, None);
        assert!(
            due.lease.is_none(),
            "the next read must see the refreshed activity stamp"
        );
    }
    #[test]
    fn reusable_authentication_is_capped_by_the_exact_policy_boundary() {
        let policy = crate::auth::TokenIdlePolicy {
            idle_days: 0,
            since: 120,
        };
        let proof = TokenAuthenticationProof::authenticated(user(), 100, 100, Some(policy));
        assert_eq!(
            proof
                .lease
                .expect("unexpired policy admits an exactly capped lease")
                .expires_at,
            120
        );
        let expired = TokenAuthenticationProof::authenticated(user(), 120, 100, Some(policy));
        assert!(expired.lease.is_none());
        assert!(
            TokenAuthenticationProof::uncached(TokenAuthentication::Unknown)
                .lease
                .is_none()
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteTokenByPrefixOutcome {
    Deleted,
    NotFound,
    Ambiguous,
    ClaimLost,
}

impl CacheAdminMutationClaim {
    pub(crate) fn new(claim_id: String) -> Self {
        Self(claim_id)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// Keeps the request claim and the route publication fence in one database
/// write. Hiqlite transactions do not expose an application-level rollback
/// after affected-row counts are returned, so this trigger is the common
/// SQLite/Hiqlite atomic boundary for BLOCKED -> finite/ready confirmation.
/// The Dolby Vision configuration record's own fields, as columns on `files`.
///
/// One constant, applied by both backends, so the single-node migration list
/// and the replicated migration chain cannot drift into different shapes.
///
/// Nullable with no default on purpose: a row that predates the backfill and a
/// record that genuinely reported zero have to stay distinguishable, or the
/// fallback to parsing the display label can never know when to stop.
#[cfg(any(test, feature = "hiqlite-store"))]
const FILES_DOLBY_VISION_COLUMNS: &[&str] = &[
    "ALTER TABLE files ADD COLUMN dv_profile INTEGER",
    "ALTER TABLE files ADD COLUMN dv_level INTEGER",
    "ALTER TABLE files ADD COLUMN dv_bl_compat_id INTEGER",
    "ALTER TABLE files ADD COLUMN dv_el_present INTEGER",
    "ALTER TABLE files ADD COLUMN dv_rpu_present INTEGER",
];

/// The same five columns as one batch, for the single-node migration list.
///
/// A list rather than a single string because the replicated backend runs one
/// statement per transaction entry and rusqlite refuses a multi-statement
/// `execute`; the batch spelling exists so the append-only SQLite list can
/// keep one element per schema version.
const FILES_DOLBY_VISION_COLUMNS_BATCH: &str = "
ALTER TABLE files ADD COLUMN dv_profile INTEGER;
ALTER TABLE files ADD COLUMN dv_level INTEGER;
ALTER TABLE files ADD COLUMN dv_bl_compat_id INTEGER;
ALTER TABLE files ADD COLUMN dv_el_present INTEGER;
ALTER TABLE files ADD COLUMN dv_rpu_present INTEGER;";

/// The original video's four-character sample-entry label.
///
/// Nullable with no default: rows scanned before this column existed remain
/// explicitly unknown until the bounded stored-probe backfill reaches them.
const FILES_VIDEO_CODEC_TAG_COLUMN: &str = "ALTER TABLE files ADD COLUMN video_codec_tag TEXT;";

/// The selected playable video's field-order token.
///
/// Nullable with no default so the bounded stored-probe backfill can
/// distinguish rows it has not considered from rows it resolved to the
/// explicit `unknown` token.
const FILES_FIELD_ORDER_COLUMN: &str = "ALTER TABLE files ADD COLUMN field_order TEXT;";
/// Source luminance facts used by the CPU tone-map recipe. Nullable values
/// distinguish unknown rows from a completed probe whose `luminance_source`
/// is `none`.
#[cfg(any(test, feature = "hiqlite-store"))]
pub(crate) const FILES_LUMINANCE_COLUMNS: &[&str] = &[
    "ALTER TABLE files ADD COLUMN max_cll INTEGER",
    "ALTER TABLE files ADD COLUMN max_fall INTEGER",
    "ALTER TABLE files ADD COLUMN mastering_max_luminance INTEGER",
    "ALTER TABLE files ADD COLUMN luminance_source TEXT CHECK (luminance_source IN ('stream','frame','none'))",
];

const FILES_LUMINANCE_COLUMNS_BATCH: &str = "
ALTER TABLE files ADD COLUMN max_cll INTEGER;
ALTER TABLE files ADD COLUMN max_fall INTEGER;
ALTER TABLE files ADD COLUMN mastering_max_luminance INTEGER;
ALTER TABLE files ADD COLUMN luminance_source TEXT CHECK (luminance_source IN ('stream','frame','none'));";

/// Refuse sharing before the ownership rebuild and its writer floor are installed.
/// This adapter is removed from common session SQL when those keys are switched.
pub(crate) fn local_media_principal_id(
    principal: &crate::playback_principal::PlaybackPrincipal,
) -> Result<i64, StoreError> {
    principal.local_user_id().ok_or_else(|| {
        StoreError::Task("sharing principal requires the ownership migration".to_owned())
    })
}

/// Frozen ownership rebuild; both backends must install the same statements.
/// Incompatible writers must be drained before applying this schema.
pub const MEDIA_SESSION_PRINCIPAL_REBUILD_SCHEMA: &str =
    include_str!("session_principal_rebuild.sql");

/// Triggers on other tables which reference session tables during replacement.
fn session_dependency_triggers() -> impl Iterator<Item = (&'static str, &'static str, &'static str)>
{
    let restore = background_jobs_resources::SOURCE_ARBITRATION_SCHEMA
        .split("-- next statement")
        .map(str::trim)
        .find(|sql| {
            sql.starts_with("CREATE TRIGGER IF NOT EXISTS playback_analysis_restore_effects\n")
        })
        .expect("closed source-interest restore trigger definition");
    jellyfin_watch::session_dependency_triggers()
        .map(|(name, sql)| (name, "watch_state", sql))
        .chain(std::iter::once((
            "playback_analysis_restore_effects",
            "background_job_commands",
            restore,
        )))
}

fn session_dependency_guard() -> String {
    session_dependency_triggers().map(|(name, table, sql)| {
        let declaration = sql.trim_end_matches(';').replacen("CREATE TRIGGER IF NOT EXISTS", "CREATE TRIGGER", 1).replace('\'', "''");
        format!("EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='{name}' AND tbl_name='{table}' AND sql='{declaration}')")
    }).collect::<Vec<_>>().join(" AND ")
}

/// Current-schema orchestration around the unchanged frozen ownership layout.
/// Execute every statement atomically; unrelated triggers stay installed.
pub fn media_session_principal_rebuild_schema() -> String {
    let separator = "\n-- next statement\n";
    let dependencies = session_dependency_triggers().collect::<Vec<_>>();
    let mut statements = dependencies
        .iter()
        .map(|(name, _, _)| format!("DROP TRIGGER {name};"))
        .collect::<Vec<_>>();
    statements.push(MEDIA_SESSION_PRINCIPAL_REBUILD_SCHEMA.to_owned());
    statements.extend(dependencies.into_iter().map(|(_, _, sql)| sql.to_owned()));
    statements.join(separator)
}

#[cfg(all(test, feature = "hiqlite-store"))]
mod session_principal_tests;

/// The staged-generation ledger, shared verbatim by both backends.
///
/// One statement, because SQLite's append-only migration list keeps one
/// element per schema version and Hiqlite's `install_schema` keeps one per
/// table. Both spellings have to stay identical or a replicated import will
/// disagree with the node it imported from.
///
/// There is no `state` column and no lifecycle here. A preparation row exists
/// while a staged successor exists; the successor's own `media_sessions` row
/// carries its state, its owner and its lease, exactly like any other. This
/// table answers only the three questions `media_sessions` cannot: which row
/// is staged, which predecessor it was staged against, and when it stops
/// being a candidate.
pub(crate) const MEDIA_SESSION_PREPARATIONS_SCHEMA: &str =
    "CREATE TABLE IF NOT EXISTS media_session_preparations (
        user_id                            INTEGER NOT NULL,
        playback_id                        TEXT NOT NULL
            CHECK (length(playback_id) BETWEEN 1 AND 128),
        staged_incarnation_id              TEXT NOT NULL UNIQUE,
        expected_predecessor_incarnation_id TEXT NOT NULL
            CHECK (length(expected_predecessor_incarnation_id) BETWEEN 1 AND 128),
        deadline_ms                        INTEGER NOT NULL,
        created_at_ms                      INTEGER NOT NULL,
        updated_at_ms                      INTEGER NOT NULL,
        PRIMARY KEY (user_id, playback_id)
    ) STRICT;";

// Common caps for ordinary and adaptive session preparation.
pub(crate) const MEDIA_SESSION_MAX_CURRENT_PER_USER: i64 = 64;
pub(crate) const MEDIA_SESSION_MAX_SESSION_ROWS_PER_USER: i64 = 4_096;
pub(crate) const MEDIA_SESSION_MAX_OWNED: i64 = 4_096;
pub(crate) const MEDIA_SESSION_MAX_MEDIA_MILLIS: i64 = 366 * 24 * 60 * 60 * 1_000;

/// The server-owned recovery epoch, on the session row that carries it.
///
/// `media_session_producer_recovery` is keyed by `(user_id, playback_id,
/// recovery_epoch)`, and until this column exists nothing can say what a given
/// session's epoch is — so the budget has a key nobody can present. This is
/// that key, written where a continuation can read it: the predecessor's own
/// row.
///
/// `NOT NULL DEFAULT ''` rather than nullable. Empty means what every row
/// written before this column meant: a session that predates the epoch and
/// therefore has none. It is not a valid epoch — `validated_epoch_key` refuses
/// an empty one — so an empty value cannot accidentally address a budget row.
///
/// One statement, spelled identically for both backends, for the same reason
/// as the two schemas below it.
pub(crate) const MEDIA_SESSION_RECOVERY_EPOCH_SCHEMA: &str = "ALTER TABLE media_sessions
        ADD COLUMN recovery_epoch TEXT NOT NULL DEFAULT '';";

/// Byte identity of the saved subtitle selected for an offline package.
pub(crate) const OFFLINE_STORED_SUBTITLE_COLUMN: &str =
    "ALTER TABLE offline_packages ADD COLUMN subtitle_cache_identity TEXT;";

/// Claim fencing and crash-durable one-shot recovery for offline packages.
///
/// `claim_generation` is incremented by the queue claim itself. Recovery is a
/// monotone budget: the terminal primary fault first commits
/// `recovery_pending`, then the current owner freezes its alternate. Re-homing
/// either consumed state moves to `rehome_pending` and clears both node-local
/// recipe references, but can never return the budget to `primary`.
#[cfg(feature = "hiqlite-store")]
pub(crate) const OFFLINE_CLAIM_GENERATION_SCHEMA: &str = "ALTER TABLE offline_packages
        ADD COLUMN claim_generation INTEGER NOT NULL DEFAULT 0
        CHECK (claim_generation >= 0)";
#[cfg(feature = "hiqlite-store")]
pub(crate) const OFFLINE_RECOVERY_STATE_SCHEMA: &str = "ALTER TABLE offline_packages
        ADD COLUMN decoder_recovery_state TEXT NOT NULL DEFAULT 'primary'
        CHECK (decoder_recovery_state IN
            ('primary', 'recovery_pending', 'rehome_pending', 'alternate'))";
#[cfg(feature = "hiqlite-store")]
pub(crate) const OFFLINE_ALTERNATE_RECIPE_SCHEMA: &str = "ALTER TABLE offline_packages
        ADD COLUMN alternate_recipe_hash TEXT";
#[cfg(feature = "hiqlite-store")]
pub(crate) const CACHE_PUBLICATION_GENERATION_SCHEMA: &str = "ALTER TABLE transcode_cache_locations
        ADD COLUMN publication_generation INTEGER NOT NULL DEFAULT 0
        CHECK (publication_generation >= 0)";
#[cfg(feature = "hiqlite-store")]
pub(crate) const CACHE_PUBLICATION_GENERATION_GUARD_SCHEMA: &str =
    "CREATE TRIGGER cache_publication_generation_guard
    BEFORE UPDATE OF complete, bytes, manifest_digest, relative_dir, storage_id,
                     generation_id, publication_generation
    ON transcode_cache_locations
    WHEN NEW.complete = 1
         AND (OLD.complete != 1 OR NEW.bytes != OLD.bytes
              OR NEW.manifest_digest IS NOT OLD.manifest_digest
              OR NEW.relative_dir != OLD.relative_dir
              OR NEW.storage_id != OLD.storage_id
              OR NEW.generation_id != OLD.generation_id)
         AND NEW.publication_generation != OLD.publication_generation + 1
    BEGIN
        SELECT RAISE(ABORT, 'cache publication requires a current-generation writer');
    END";
#[cfg(feature = "hiqlite-store")]
pub(crate) const OFFLINE_CLAIM_LIFECYCLE_GUARD_SCHEMA: &str =
    "CREATE TRIGGER offline_claim_lifecycle_guard
    BEFORE UPDATE OF state, claim_generation ON offline_packages
    WHEN (OLD.state = 'queued' AND NEW.state = 'preparing'
            AND (NEW.claim_generation != OLD.claim_generation + 1
                 OR COALESCE((SELECT value FROM settings
                              WHERE key = 'offline.enabled'), '1')
                    IN ('0', 'false', 'off', 'no')))
      OR (OLD.state = 'queued' AND NEW.state = 'ready')
      OR (OLD.state = 'preparing' AND NEW.state IN ('queued', 'ready', 'failed')
            AND NEW.claim_generation != OLD.claim_generation + 1)
      OR (OLD.state IN ('queued', 'preparing') AND NEW.node_id != OLD.node_id
            AND NEW.claim_generation != OLD.claim_generation + 1)
    BEGIN
        SELECT RAISE(ABORT, 'invalid offline claim lifecycle transition');
    END";
#[cfg(feature = "hiqlite-store")]
pub(crate) const OFFLINE_RECOVERY_GUARD_SCHEMA: &str = "CREATE TRIGGER offline_recovery_guard
    BEFORE UPDATE OF recipe_hash, decoder_recovery_state, alternate_recipe_hash
    ON offline_packages
    WHEN (OLD.decoder_recovery_state = 'primary'
            AND NEW.decoder_recovery_state NOT IN ('primary', 'recovery_pending'))
      OR (OLD.decoder_recovery_state = 'recovery_pending'
            AND NEW.decoder_recovery_state NOT IN
                ('recovery_pending', 'rehome_pending', 'alternate'))
      OR (OLD.decoder_recovery_state = 'alternate'
            AND NEW.decoder_recovery_state NOT IN ('alternate', 'rehome_pending'))
      OR (OLD.decoder_recovery_state = 'rehome_pending'
            AND NEW.decoder_recovery_state NOT IN ('rehome_pending', 'alternate'))
      OR (OLD.decoder_recovery_state IN ('recovery_pending', 'alternate')
            AND NEW.decoder_recovery_state = 'rehome_pending'
            AND (NEW.node_id = OLD.node_id OR NEW.state != 'queued'
                 OR NEW.recipe_hash IS NOT NULL
                 OR NEW.alternate_recipe_hash IS NOT NULL))
      OR (OLD.alternate_recipe_hash IS NOT NULL
            AND NEW.alternate_recipe_hash IS NOT OLD.alternate_recipe_hash
            AND NOT (OLD.decoder_recovery_state = 'alternate'
                     AND NEW.decoder_recovery_state = 'rehome_pending'
                     AND NEW.node_id != OLD.node_id
                     AND NEW.state = 'queued'
                     AND NEW.recipe_hash IS NULL
                     AND NEW.alternate_recipe_hash IS NULL))
      OR (NEW.decoder_recovery_state = 'primary'
            AND NEW.alternate_recipe_hash IS NOT NULL)
      OR (NEW.decoder_recovery_state IN ('recovery_pending', 'rehome_pending')
            AND (NEW.recipe_hash IS NOT NULL OR NEW.alternate_recipe_hash IS NOT NULL))
      OR (NEW.decoder_recovery_state = 'alternate'
            AND (NEW.alternate_recipe_hash IS NULL
                 OR (NEW.recipe_hash IS NOT NULL
                     AND NEW.recipe_hash != NEW.alternate_recipe_hash)))
    BEGIN
        SELECT RAISE(ABORT, 'invalid offline decoder recovery transition');
    END";

/// The decoder-recovery budget and decision ledger, shared verbatim by both
/// backends.
///
/// One statement, for the same reason [`MEDIA_SESSION_PREPARATIONS_SCHEMA`] is
/// one statement: SQLite's append-only migration list keeps one element per
/// schema version and Hiqlite's `install_schema` keeps one per table, and both
/// spellings have to stay identical or a replicated import will disagree with
/// the node it imported from.
///
/// The primary key is `(user_id, playback_id, recovery_epoch)` and that is the
/// budget: one row per logical playback per epoch, so a retry cannot be granted
/// twice by presenting a new request id, a new client session, or a different
/// node. The epoch is server-owned and inherited by reopen, seek, track change
/// and handoff precisely so that none of those mints a fresh allowance.
///
/// This is a ledger, not a second session lifecycle. `state` moves
/// `reserved -> installed | exhausted` and never back; the row is never
/// deleted while the epoch lives, because deleting it *is* refunding the
/// budget. A crash between reserving and spawning therefore costs the
/// playback its one automatic recovery, which is the correct direction to
/// fail: an unbounded retry loop against a decoder that cannot decode the
/// file is worse than one lost attempt.
pub(crate) const MEDIA_SESSION_PRODUCER_RECOVERY_SCHEMA: &str =
    "CREATE TABLE IF NOT EXISTS media_session_producer_recovery (
        user_id                 INTEGER NOT NULL,
        playback_id             TEXT NOT NULL
            CHECK (length(playback_id) BETWEEN 1 AND 128),
        recovery_epoch          TEXT NOT NULL
            CHECK (length(recovery_epoch) BETWEEN 1 AND 128),
        failed_incarnation_id   TEXT NOT NULL,
        failed_producer_attempt INTEGER NOT NULL CHECK (failed_producer_attempt > 0),
        decision_sequence       INTEGER NOT NULL CHECK (decision_sequence > 0),
        failed_plan_digest      TEXT NOT NULL CHECK (length(failed_plan_digest) = 64),
        alternate_plan_digest   TEXT NOT NULL CHECK (length(alternate_plan_digest) = 64),
        decode_restriction      TEXT
            CHECK (decode_restriction IS NULL OR
                   length(CAST(decode_restriction AS BLOB)) <= 4096),
        state                   TEXT NOT NULL
            CHECK (state IN ('reserved', 'installed', 'exhausted')),
        created_at_ms           INTEGER NOT NULL,
        updated_at_ms           INTEGER NOT NULL,
        PRIMARY KEY (user_id, playback_id, recovery_epoch)
    ) STRICT;";

/// Field bounds the schema also enforces, checked here so a caller gets a typed
/// refusal instead of a constraint violation from three layers down — and
/// checked *once*, in one place both backends call. Two hand-copied copies of
/// these rules agree on the day they are written and nothing keeps them
/// agreeing afterwards, which on a dual-backend store is the whole hazard.
pub(crate) fn validated_recovery_request(
    request: &crate::domain::ProducerRecoveryRequest,
) -> Result<crate::domain::ProducerRecoveryRequest, StoreError> {
    let (user_id, playback_id, recovery_epoch) = validated_epoch_key(
        local_media_principal_id(&request.principal)?,
        &request.playback_id,
        &request.recovery_epoch,
    )?;
    if request.failed_incarnation_id.is_empty() || request.failed_incarnation_id.len() > 128 {
        return Err(StoreError::Task("failed_incarnation_id".to_owned()));
    }
    // The actor counts attempts and sequences in `u64`; the column is a signed
    // integer. A silent wrap would put a later attempt behind an earlier one.
    let failed_producer_attempt = checked_recovery_counter(request.failed_producer_attempt)?;
    let decision_sequence = checked_recovery_counter(request.decision_sequence)?;
    if failed_producer_attempt <= 0 || decision_sequence <= 0 {
        return Err(StoreError::Task(
            "producer attempt and decision sequence are one-based".to_owned(),
        ));
    }
    for (name, digest) in [
        ("failed_plan_digest", &request.failed_plan_digest),
        ("alternate_plan_digest", &request.alternate_plan_digest),
    ] {
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(StoreError::Task(name.to_owned()));
        }
    }
    // An alternative that names the same plan is not an alternative.
    if request.failed_plan_digest == request.alternate_plan_digest {
        return Err(StoreError::Task(
            "the alternate plan is the failed plan".to_owned(),
        ));
    }
    Ok(crate::domain::ProducerRecoveryRequest {
        principal: crate::playback_principal::PlaybackPrincipal::LocalUser { user_id },
        playback_id,
        recovery_epoch,
        failed_incarnation_id: request.failed_incarnation_id.clone(),
        failed_producer_attempt: request.failed_producer_attempt,
        decision_sequence: request.decision_sequence,
        failed_plan_digest: request.failed_plan_digest.clone(),
        alternate_plan_digest: request.alternate_plan_digest.clone(),
        decode_restriction: request.decode_restriction.clone(),
    })
}

pub(crate) fn validated_epoch_key(
    user_id: i64,
    playback_id: &str,
    recovery_epoch: &str,
) -> Result<(i64, String, String), StoreError> {
    if user_id <= 0 {
        return Err(StoreError::Task("user_id".to_owned()));
    }
    if playback_id.is_empty() || playback_id.len() > 128 {
        return Err(StoreError::Task("playback_id".to_owned()));
    }
    if recovery_epoch.is_empty() || recovery_epoch.len() > 128 {
        return Err(StoreError::Task("recovery_epoch".to_owned()));
    }
    Ok((user_id, playback_id.to_owned(), recovery_epoch.to_owned()))
}

/// The actor counts in `u64`; the column is signed. Refuse rather than wrap.
pub(crate) fn checked_recovery_counter(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| StoreError::Task("recovery counter overflows".to_owned()))
}

pub(crate) fn encoded_recovery_restriction(
    request: &crate::domain::ProducerRecoveryRequest,
) -> Result<Option<String>, StoreError> {
    request
        .decode_restriction
        .as_ref()
        .map(|restriction| {
            restriction
                .encode()
                .map_err(|error| StoreError::Task(error.to_string()))
        })
        .transpose()
}

/// Turn one stored ledger row into a reservation, or refuse it.
///
/// Shared so that the two backends cannot answer differently for the same
/// bytes. A `decode_restriction` that will not parse is not an absent
/// restriction — treating it as absent restores automatic hardware selection
/// for a source that already failed on hardware — so it is a
/// [`StoreError::Task`] on both, not a `rusqlite` conversion failure on one and
/// a task error on the other.
#[allow(clippy::too_many_arguments)]
pub(crate) fn recovery_reservation_from_row(
    principal: crate::playback_principal::PlaybackPrincipal,
    playback_id: &str,
    recovery_epoch: &str,
    failed_incarnation_id: String,
    failed_producer_attempt: i64,
    decision_sequence: i64,
    failed_plan_digest: String,
    alternate_plan_digest: String,
    stored_restriction: Option<String>,
    state: &str,
    created_at_ms: i64,
    updated_at_ms: i64,
) -> Result<crate::domain::ProducerRecoveryReservation, StoreError> {
    if !principal.valid_admission_shape() {
        return Err(StoreError::Task(
            "stored recovery principal is invalid".to_owned(),
        ));
    }
    let decode_restriction = match stored_restriction {
        Some(stored) => Some(
            crate::domain::ContinuationDecodeRestriction::decode(&stored).map_err(|error| {
                StoreError::Task(format!("stored decode restriction is unreadable: {error}"))
            })?,
        ),
        None => None,
    };
    let state = crate::domain::ProducerRecoveryState::parse(state)
        .ok_or_else(|| StoreError::Task(format!("unknown recovery state {state}")))?;
    Ok(crate::domain::ProducerRecoveryReservation {
        principal,
        playback_id: playback_id.to_owned(),
        recovery_epoch: recovery_epoch.to_owned(),
        failed_incarnation_id,
        // A negative stored counter is a row this build did not write. The
        // write path refuses a silent wrap; the read path has to as well, or
        // the refusal is only half a rule.
        failed_producer_attempt: u64::try_from(failed_producer_attempt)
            .map_err(|_| StoreError::Task("stored producer attempt is negative".to_owned()))?,
        decision_sequence: u64::try_from(decision_sequence)
            .map_err(|_| StoreError::Task("stored decision sequence is negative".to_owned()))?,
        failed_plan_digest,
        alternate_plan_digest,
        decode_restriction,
        state,
        created_at_ms,
        updated_at_ms,
    })
}

/// What a viewer has asked for, per playback, shared verbatim by both backends.
///
/// Everything else about a playback records what *happened*: which incarnation
/// is current, what was built, how far it produced, what the response said.
/// This is the only row that records what was *wanted*, and the distinction is
/// the whole reason it exists. A resolved height cannot tell Original from a
/// manual pick at the source's own height; a session's recipe is desired-as-
/// built and is written once at activation; the durable intent fingerprint is
/// deliberately lossy so a retry recovers the first answer. None of the three
/// can answer "has the viewer asked for something else since", which is the
/// question every admission point has to ask before it publishes media.
///
/// Keyed by playback rather than by session, and kept out of
/// `media_playback_pointers` for the reason that matters here: a desired row
/// has to be able to exist *before* the session that satisfies it, and that
/// table's `current_incarnation_id` is `NOT NULL`. An ask that only becomes
/// durable once something has already been built for it cannot be the thing
/// that decides whether to build it.
///
/// `revision` advances only when `digest` changes, which is what makes it a
/// media-intent revision rather than a cadence counter — the four near misses
/// §1 names all move on heartbeats, reporter attachments or recovery. It is
/// monotone per playback so two asks are orderable, which a content hash alone
/// can never be.
///
/// `canonical_form` is stored beside the digest deliberately, at the cost of
/// about a hundred bytes. A digest whose input is not recoverable is a hash
/// nobody can check: an operator reading this row can see what the viewer
/// asked for, and a later binary can verify that its own canonical form still
/// produces the stored digest rather than discovering a silent mismatch when
/// every comparison starts failing.
pub(crate) const MEDIA_PLAYBACK_DESIRED_SCHEMA: &str =
    "CREATE TABLE IF NOT EXISTS media_playback_desired (
        user_id        INTEGER NOT NULL,
        playback_id    TEXT NOT NULL
            CHECK (length(playback_id) BETWEEN 1 AND 128),
        revision       INTEGER NOT NULL CHECK (revision > 0),
        digest         TEXT NOT NULL CHECK (length(digest) = 64),
        canonical_form TEXT NOT NULL
            CHECK (length(canonical_form) BETWEEN 1 AND 512),
        updated_at_ms  INTEGER NOT NULL,
        PRIMARY KEY (user_id, playback_id)
    ) STRICT;";

/// Fence a playback pointer written against an ask that is not the current one.
///
/// Every comparison of the desired revision up to now has been application SQL
/// — the predicate preparation admission, prepared commit and ordinary
/// activation each carry. That fences *this* binary against a stale ask and
/// does nothing at all about an older one, because an older binary simply does
/// not emit the predicate. Schema compatibility is checked when a database is
/// opened and never again, so a process that was already running when the
/// cluster migrated keeps writing this pointer with statements from before the
/// rule existed. A trigger is the only thing standing in the path of a
/// statement this binary did not write.
///
/// The column and both triggers are one step because they are one change. A
/// column nothing enforces is not a fence, and a trigger cannot be created on
/// a column that does not exist yet; a database holding one without the other
/// accepts exactly the writes this exists to refuse. The replicated chain has
/// already spent a whole extra version step recovering from a trigger that
/// shipped separately from the column it guards, which is the mistake being
/// avoided here rather than repeated.
///
/// `desired_revision` is nullable and the null carries meaning: it is what a
/// write leaves when the playback has no recorded ask. Every writer in this
/// binary fills it from `media_playback_desired` inside the same statement, so
/// a null on a playback that *does* have an ask can only have come from a
/// binary that predates the column — which is precisely the writer being
/// fenced. `IS NOT` rather than `!=` because a null compared with `!=` is
/// null, not true, and the old writer would sail through the one comparison
/// written for it.
///
/// Both operations, because an upsert reaches the pointer through both: a
/// first pointer inserts, a replacement updates. A fence on one of them is a
/// fence on nothing, since the case that matters — an old writer replacing a
/// live pointer — is the one that updates.
///
/// A playback with no ask row is untouched, deliberately. "No ask recorded" is
/// not "a different ask", the first play of every title looks like this, and
/// an import loads pointers before it loads asks. `RAISE(ABORT)` rather than a
/// silent no-op, because an old writer that believes it advanced the pointer
/// is the whole failure being prevented, and a refusal it cannot see is not a
/// fence.
macro_rules! pointer_desired_revision_column {
    () => {
        // No trailing semicolon. The replicated backend submits this as one
        // prepared statement and a trailing `;` makes it unpreparable — which
        // is exactly how the three-voter lane failed every migration test in
        // the chain while the SQLite batch, where the semicolon was needed,
        // passed. The batch below adds its own separator instead.
        "ALTER TABLE media_playback_pointers ADD COLUMN desired_revision INTEGER"
    };
}

macro_rules! pointer_desired_fence_insert_trigger {
    () => {
        "CREATE TRIGGER IF NOT EXISTS media_playback_pointers_desired_fence_ai
    BEFORE INSERT ON media_playback_pointers
    WHEN EXISTS (SELECT 1 FROM media_playback_desired
                  WHERE user_id = NEW.user_id AND playback_id = NEW.playback_id
                    AND revision IS NOT NEW.desired_revision)
    BEGIN
      SELECT RAISE(ABORT, 'playback pointer written against an ask that is not current');
    END;"
    };
}

macro_rules! pointer_desired_fence_update_trigger {
    () => {
        "CREATE TRIGGER IF NOT EXISTS media_playback_pointers_desired_fence_au
    BEFORE UPDATE ON media_playback_pointers
    WHEN EXISTS (SELECT 1 FROM media_playback_desired
                  WHERE user_id = NEW.user_id AND playback_id = NEW.playback_id
                    AND revision IS NOT NEW.desired_revision)
    BEGIN
      SELECT RAISE(ABORT, 'playback pointer written against an ask that is not current');
    END;"
    };
}

/// The three statements as one SQLite migration, applied in one transaction.
///
/// Written through macros rather than by hand twice because the replicated
/// backend needs them as separate transaction entries and this one needs them
/// as a batch — and the two backends holding different text for the same
/// guard is the failure every shared schema constant here exists to prevent.
pub(crate) const MEDIA_PLAYBACK_POINTER_DESIRED_FENCE_SCHEMA: &str = concat!(
    pointer_desired_revision_column!(),
    ";\n",
    pointer_desired_fence_insert_trigger!(),
    "\n",
    pointer_desired_fence_update_trigger!(),
);

/// The column on its own, for the replicated migration's first statement.
#[cfg(feature = "hiqlite-store")]
pub(crate) const MEDIA_PLAYBACK_POINTER_DESIRED_REVISION_COLUMN: &str =
    pointer_desired_revision_column!();

/// The insert-path trigger on its own.
#[cfg(feature = "hiqlite-store")]
pub(crate) const MEDIA_PLAYBACK_POINTER_DESIRED_FENCE_INSERT_TRIGGER: &str =
    pointer_desired_fence_insert_trigger!();

/// The update-path trigger on its own.
#[cfg(feature = "hiqlite-store")]
pub(crate) const MEDIA_PLAYBACK_POINTER_DESIRED_FENCE_UPDATE_TRIGGER: &str =
    pointer_desired_fence_update_trigger!();

/// When a predecessor kept alive on purpose stops being kept.
///
/// Null means "not draining", which is every row that exists today and every
/// row a session starts life as. A non-null value is a deadline in the same
/// milliseconds every other clock column here uses: past it, the session is
/// over regardless of what its lease says.
///
/// The column exists because three earlier attempts tried to *infer* "this
/// session is draining" — from the playback pointer, and through the session
/// lease — and each inference was already carrying a different meaning for
/// somebody else. The pointer is deleted by an ordinary viewer action, so a
/// drain keyed on it never ends; the lease is what the owner's renewal loop
/// reads as liveness, so a drain keyed on it kills the worker in one tick.
/// Neither is a fact about draining. This is, and it is durable, so it
/// survives the restart of the node that set it and is visible to the node
/// that inherits the work when that node does not come back.
///
/// Deliberately nullable rather than `NOT NULL DEFAULT 0`: a zero would be a
/// deadline in 1970, and every reader would have to spell out that zero is not
/// really a deadline. The null says it once, in the schema.
macro_rules! media_session_drain_deadline_column {
    () => {
        // No trailing semicolon. The replicated backend submits this as one
        // prepared statement and a trailing `;` makes it unpreparable — the
        // failure the pointer-fence step above documents at length.
        "ALTER TABLE media_sessions ADD COLUMN drain_deadline_ms INTEGER"
    };
}

/// Refuse to move a draining session's ownership.
///
/// Application SQL already excludes a non-null deadline from both halves of
/// takeover — the expired-route inventory and the CAS. That fences *this*
/// binary and does nothing at all about an older one, because an older binary
/// simply does not emit the predicate. Schema compatibility is checked when a
/// database is opened and never again, so during a rolling upgrade every node
/// still running the previous binary keeps issuing takeover SQL from before
/// this column existed, against a store that already has it.
///
/// What that costs without the trigger is the exact failure the whole drain
/// design was rewritten to avoid. A new-binary owner dies mid-drain, its lease
/// lapses, and an old-binary node adopts the predecessor — a stream the
/// pointer no longer names — starts an encoder for it, and then renews it
/// every three seconds for as long as that node lives. Nothing on the old node
/// ends it, because nothing on the old node knows it is draining. An immortal
/// predecessor holding an encoder, an admission permit and a shared-cache
/// generation, arriving through the upgrade door.
///
/// `RAISE(IGNORE)` rather than `RAISE(ABORT)`, which is the opposite of the
/// pointer fence above and for a reason. Takeover's CAS already checks that it
/// updated exactly one row and rolls the whole transaction back when it did
/// not — that is how it handles losing a race to another survivor. Making the
/// update affect no rows therefore lands the old binary in a path it already
/// implements correctly, and it lands there quietly, once per attempt, instead
/// of raising an error it would log and retry forever. The pointer fence
/// chose `ABORT` because its old writer had no such check and would have
/// believed it succeeded.
///
/// Guarded on the ownership columns only. The owner renews the lease on this
/// row every three seconds for the whole drain, deliberately, and the sweep
/// and the owner's own end both write `state` — none of those move ownership,
/// and none of them may be fenced.
macro_rules! media_session_drain_ownership_fence_trigger {
    () => {
        "CREATE TRIGGER IF NOT EXISTS media_sessions_drain_ownership_fence_au
    BEFORE UPDATE OF owner_node_id, owner_epoch ON media_sessions
    WHEN OLD.drain_deadline_ms IS NOT NULL
     AND (NEW.owner_node_id IS NOT OLD.owner_node_id
          OR NEW.owner_epoch IS NOT OLD.owner_epoch)
    BEGIN
      SELECT RAISE(IGNORE);
    END;"
    };
}

/// The drain deadline column, for the replicated migration's first statement.
#[cfg(feature = "hiqlite-store")]
pub(crate) const MEDIA_SESSION_DRAIN_DEADLINE_COLUMN: &str = media_session_drain_deadline_column!();

/// The ownership fence on its own, for the replicated migration and install.
#[cfg(feature = "hiqlite-store")]
pub(crate) const MEDIA_SESSION_DRAIN_OWNERSHIP_FENCE_TRIGGER: &str =
    media_session_drain_ownership_fence_trigger!();

/// Column and fence as one SQLite migration, applied in one transaction.
///
/// One step, for the reason the pointer fence above spells out: a database
/// holding the column without the trigger accepts exactly the writes the
/// trigger exists to refuse, and that database is the middle of every rolling
/// upgrade. The trigger cannot be created before the column exists, so they
/// cannot be two steps.
pub(crate) const MEDIA_SESSION_DRAIN_DEADLINE_SCHEMA: &str = concat!(
    media_session_drain_deadline_column!(),
    ";\n",
    media_session_drain_ownership_fence_trigger!(),
);

const MEDIA_SESSION_PUBLICATION_CLAIM_TRIGGER_SCHEMA: &str =
    "CREATE TRIGGER IF NOT EXISTS media_session_publication_claim_au
    AFTER UPDATE OF publication_ready_at_ms ON media_sessions
    WHEN NEW.state = 'active' AND (
      (OLD.publication_ready_at_ms = 9223372036854775807
        AND NEW.publication_ready_at_ms != 9223372036854775807)
      OR (OLD.publication_ready_at_ms > 0
        AND OLD.publication_ready_at_ms < 9223372036854775807
        AND NEW.publication_ready_at_ms = 0)
    ) BEGIN
      UPDATE media_session_requests
         SET claim_expires_at_ms = CASE
               WHEN OLD.publication_ready_at_ms = 9223372036854775807
                    AND NEW.publication_ready_at_ms = 0
                 THEN NEW.lease_expires_at_ms
               WHEN OLD.publication_ready_at_ms = 9223372036854775807
                 THEN MIN(9223372036854775806,
                   NEW.publication_ready_at_ms
                     + (NEW.lease_expires_at_ms - OLD.updated_at_ms) + 1)
               ELSE MIN(9223372036854775806, NEW.lease_expires_at_ms + 1)
             END,
             updated_at_ms = NEW.updated_at_ms
       WHERE incarnation_id = NEW.incarnation_id
         AND request_fingerprint = NEW.request_fingerprint
         AND playback_id = NEW.playback_id
         AND owner_node_id = NEW.owner_node_id
         AND state = 'starting';
    END;";

#[cfg(feature = "hiqlite-store")]
mod counted_client;
#[cfg(feature = "hiqlite-store")]
pub use self::counted_client::{CountedClient, DbRaftMetrics};
// Session routing and shared-cache identity are additive durable state and use
// the existing Hiqlite transport contract. Protocol 4 stays supported so a
// healthy v9/v10 cluster can authorize the daemon that advances its schema.
//
// P6 turns the single protocol number into a supported *range*. This binary
// implements every protocol in `AUTH_PROTOCOL_MIN..=AUTH_PROTOCOL_MAX`, while
// the cluster records the range its features actually depend on in
// `cluster_meta.protocol_min..=protocol_max`. Installing this binary therefore
// changes nothing by itself: the range widens on the binary side only, and
// only an explicit activation narrows a cluster onto protocol 5.
/// Oldest replicated protocol this binary can still participate in.
pub const AUTH_PROTOCOL_MIN: i64 = 4;
/// Newest replicated protocol this binary implements. Protocol 5 is the
/// non-voting learner admission protocol; it stays inert until activated.
pub const AUTH_PROTOCOL_MAX: i64 = 5;
/// The single protocol scalar this binary still puts on the v1 join wire.
///
/// A peer that predates the range compares this field for exact equality, so
/// it must keep naming the oldest protocol we support; otherwise every
/// mixed-version join breaks before either side reads a range field.
pub const AUTH_PROTOCOL_VERSION: i64 = AUTH_PROTOCOL_MIN;

/// Oldest deployed replicated schema with a complete forward migration chain.
pub const AUTH_SCHEMA_MIGRATION_SOURCE: i64 = 5;
/// Latest schema supported by the replicated store and its activation record.
pub const AUTH_SCHEMA_VERSION: i64 = 82;

/// Ordered evidence that one durable SQLite table exactly matches Hiqlite.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SqliteImportTableDigest {
    pub table: String,
    pub row_count: u64,
    pub sha256: String,
}

#[cfg(feature = "hiqlite-store")]
pub use self::hiqlite::{
    background_store_operations_by_method, cluster_membership_operations_by_method,
    prometheus_store_operations, ClusterCompatibility, HiqliteAuthStore, AUTH_LEARNER_PROTOCOL,
    AUTH_SCHEMA_BASELINE_VERSION,
};
#[cfg(feature = "cluster-read-cost-validation")]
pub use self::hiqlite::{
    validation_set_store_operation_instrumentation,
    validation_store_operation_instrumentation_enabled, validation_store_operation_metric_count,
    HiqliteOperationCounts,
};
#[cfg(feature = "hiqlite-store")]
pub use self::hiqlite_import::SqliteImportReport;
pub use fragment_index_cluster::{
    analysis_backoff_ms, bounded_analysis_backoff_base_secs, bounded_analysis_backoff_max_secs,
    bounded_analysis_lease_secs, bounded_analysis_max_attempts, bounded_subtitle_window_seconds,
    cluster_fragment_index_blob_sha256, cluster_fragment_index_generation_key,
    cluster_fragment_index_key, cluster_fragment_index_output_identity,
    cluster_fragment_index_pipeline_digest, cluster_fragment_index_v3_key,
    decode_cluster_fragment_index_blob, decode_cluster_fragment_index_blob_v3,
    decode_cluster_fragment_index_blob_with_provenance, encode_cluster_fragment_index_blob,
    encode_cluster_fragment_index_blob_v3, last_analysis_engine_key, stored_switch,
    subtitle_source_pipeline_version, AnalysisAttempt, AnalysisClaimMode, AnalysisFileLabel,
    AnalysisHistoryCursor, AnalysisHistoryFilter, AnalysisHistoryPage, AnalysisHistoryQuery,
    AnalysisHistoryRow, AnalysisIndexRepairCandidate, AnalysisIndexRepairResult, AnalysisRequest,
    AnalysisStatusSummary, ClusterFragmentIndexArtifact, ClusterFragmentIndexJob,
    ClusterFragmentIndexLocation, ClusterFragmentIndexStore, ClusterIndexAvailabilityProbe,
    DecodedFragmentIndex, FragmentIndexBlobExpectations, FragmentIndexEngineProvenance,
    FragmentIndexOutputIdentity, FragmentIndexProvenance, FragmentIndexSourceObservation,
    LiveAnalysisEngines, NewAnalysisRequest, NewClusterFragmentIndexJob, StrandedRemedy,
    SubtitleBackfillCandidate, SubtitleBackfillDiagnostics, SubtitleSourcePublication,
    SubtitleSourceStamp, ANALYSIS_PART_READ_HOLD_MS, ANALYSIS_PART_READ_MIN_BYTES,
    CONTENT_ANALYSIS_REPAIR_HEADROOM, CONTENT_ANALYSIS_REPAIR_MAX_CANDIDATES,
    CONTENT_ANALYSIS_REPAIR_REVISION, DEFAULT_ANALYSIS_BACKOFF_BASE_SECS,
    DEFAULT_ANALYSIS_BACKOFF_MAX_SECS, DEFAULT_ANALYSIS_LEASE_SECS, DEFAULT_ANALYSIS_MAX_ATTEMPTS,
    DEFAULT_SUBTITLE_WINDOW_SECS, FRAGMENT_DELIVERY_HOLD_MS, FRAGMENT_INDEX_CONTRACT,
    FRAGMENT_PRUNE_CANDIDATES, FRAGMENT_PRUNE_TERMINAL_JOBS, MAX_ACTIVE_ANALYSIS_REQUESTS,
    MAX_ANALYSIS_BACKOFF_BASE_SECS, MAX_ANALYSIS_BACKOFF_MAX_SECS,
    MAX_ANALYSIS_CLAIM_EXCLUDED_IDENTITIES, MAX_ANALYSIS_LEASE_SECS, MAX_ANALYSIS_MAX_ATTEMPTS,
    MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES, MAX_FILE_REQUEST_LOOKUP,
    MAX_STRANDED_SUBTITLE_RETIREMENTS, MAX_SUBTITLE_WINDOW_SECS, MIN_SUBTITLE_WINDOW_SECS,
    SUBTITLE_SOURCE_MANIFEST_VERSION, SUBTITLE_SOURCE_REPAIR_LIMIT,
    SUBTITLE_SOURCE_REPAIR_WINDOW_MS,
};
pub use publication::{PublicationFence, PublicationStore};
pub use sqlite::{prometheus_sqlite_health, SqliteStore, SQLITE_SCHEMA_VERSION};
pub(crate) use sqlite::{
    NATIVE_AUTHORITY_VERSION, PRE_PROMOTION_NATIVE_AUTHORITY_VERSION,
    PRE_PROMOTION_NATIVE_WITH_APPLY_INDEXES_VERSION, PRE_PROMOTION_NATIVE_WITH_DISPATCH_VERSION,
    PRE_PROMOTION_NATIVE_WITH_FINISH_VERSION, PRE_PROMOTION_NATIVE_WITH_JOB_RESOURCES_VERSION,
    PRE_PROMOTION_NATIVE_WITH_LATER_RUN_VERSION, PRE_PROMOTION_NATIVE_WITH_PROVISIONAL_VERSION,
    PRE_PROMOTION_NATIVE_WITH_TOKENS_VERSION,
};

use async_trait::async_trait;

use crate::cluster::coordination::{Lease, LeaseClaim};
use crate::domain::{
    BookMetadataPatch, CacheConsumerKind, CacheConsumerPin, CacheStorageMember, CachedTranscode,
    DolbyVisionFacts, HomePreviewPage, InProgressItem, Item, ItemEdit, ItemKind, ItemPage,
    ItemPresence, ItemSort, Library, MediaFile, MediaSessionActivation,
    MediaSessionActivationOutcome, MediaSessionActivationSettlement,
    MediaSessionProjectionCompletion, MediaSessionRenewal, MediaSessionRequestClaim,
    MediaSessionRoute, MediaSessionTakeover, MediaShape, MetadataPatch, NetworkPrior,
    NetworkPriorObservation, NewItem, NewLibrary, NewOfflinePackage, OfflineActivityPackage,
    OfflineCreateOutcome, OfflineLeaseOutcome, OfflinePackage, OfflinePackageStats,
    OfflineRemovalPlanEntry, OfflineRemovalReport, OwnedMediaSessionLease, PlaybackEvent,
    PlaybackEventQuery, PlexAccountLink, PretranscodeJob, ProbeResult, ReadingState,
    ReadingStateWrite, RecentItem, SharedCacheGeneration, TraktAuth, User, WatchRollup, WatchState,
};
// RecentItem is reused for next-up (episode + show title).
use crate::error::StoreError;
use crate::mediafacts::MediaFacts;
use crate::secrets::SealedSecret;

/// Narrow catalogue projection used to reconcile node-local artwork bytes.
/// Large overview and metadata fields never cross the local database boundary
/// for a pass that needs only ownership and filenames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtworkInventoryItem {
    pub id: i64,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    /// The title's artwork logo, from [`title_logos`].
    pub logo_path: Option<String>,
}

/// One stored-probe row eligible for the sample-entry backfill.
///
/// Every source identity field and the exact probe snapshot participate in
/// the guarded update, so a concurrent scan or replacement cannot be
/// overwritten by facts parsed from an older file revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingVideoCodecTag {
    pub id: i64,
    pub path: String,
    pub size: i64,
    pub mtime: i64,
    pub probe_json: String,
}

/// One row the Dolby Vision packet-sample walk may read, with the probe
/// publication (`scanned_at`) its promotion is fenced to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DvPacketSampleCandidate {
    pub id: i64,
    pub path: String,
    pub size: i64,
    pub mtime: i64,
    pub scanned_at: i64,
    pub probe_json: String,
}

/// One probed row as the audio sample-entry backfill reads it: the stored
/// probe document and the audio streams the scan that stored it wrote.
///
/// The source identity, the probe snapshot and the audio document itself all
/// fence the update, so a concurrent rescan, a replacement, or any other
/// writer of the audio column cannot be overwritten from an older read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredAudioStreams {
    pub id: i64,
    pub path: String,
    pub size: i64,
    pub mtime: i64,
    pub probe_json: String,
    pub audio_streams: String,
}

/// One exact stored-probe snapshot eligible for the field-order backfill.
///
/// The source identity fields fence the update against a concurrent rescan in
/// exactly the same way as [`MissingVideoCodecTag`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingFieldOrder {
    pub id: i64,
    pub path: String,
    pub size: i64,
    pub mtime: i64,
    pub probe_json: String,
}

/// Result of applying an externally supplied series identifier to one show.
/// The operation is deliberately narrower than general metadata updates: a
/// known, different provider ID is diagnostic evidence, never permission to
/// overwrite it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeriesHintOutcome {
    Applied,
    AlreadyEqual,
    Conflict { current_tmdb_id: i64 },
    MissingOrWrongKind,
}

/// Lexical file-path range for a canonical directory, using the separator
/// already present in the stored representation. The upper bound is the
/// successor of the trailing separator: `/` becomes `0`, while `\` becomes
/// `]`. This keeps the lookup indexable without treating SQL LIKE metacharacters
/// or path case as special.
pub(crate) fn directory_path_bounds(directory: &str) -> Result<(String, String), StoreError> {
    let trimmed = normalized_directory(directory)?;
    let separator = if trimmed.contains('/') { '/' } else { '\\' };
    let lower = format!("{trimmed}{separator}");
    let mut upper = trimmed.to_owned();
    upper.push(match separator {
        '/' => '0',
        '\\' => ']',
        _ => unreachable!("path separator is fixed above"),
    });
    Ok((lower, upper))
}

pub(crate) fn normalized_directory(directory: &str) -> Result<&str, StoreError> {
    let separator = if directory.contains('/') {
        '/'
    } else if directory.contains('\\') {
        '\\'
    } else {
        return Err(StoreError::Database(format!(
            "invalid canonical directory prefix `{directory}`"
        )));
    };
    // Trim only the stored path's separator. A backslash is a valid POSIX
    // filename character and must not be silently erased from that identity.
    let trimmed = directory.trim_end_matches(separator);
    if trimmed.is_empty() || (!trimmed.contains('/') && !trimmed.contains('\\')) {
        return Err(StoreError::Database(format!(
            "invalid canonical directory prefix `{directory}`"
        )));
    }
    Ok(trimmed)
}

/// Curator keeps additional physical copies in generated sibling folders.
/// Their exact reserved suffix identifies one logical show or movie
/// directory; it does not change file paths or make arbitrary editions
/// equivalent.
pub(crate) fn directory_family_identity(directory: &str) -> String {
    let separator = if directory.contains('/') { '/' } else { '\\' };
    let directory = directory.trim_end_matches(separator);
    let Some((parent, name)) = directory.rsplit_once(separator) else {
        return directory.to_owned();
    };
    match original_series_name(name) {
        Some(base) => format!("{parent}{separator}{base}"),
        None => directory.to_owned(),
    }
}

/// A release may have been named after a generated physical copy. Normalize
/// only that exact reserved spelling, never edition labels or nested copies.
pub(crate) fn original_series_name(name: &str) -> Option<&str> {
    static COPY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(.+) \(Manual copy [0-9a-f]{10}\)(?: \(([2-9]|[1-9][0-9]+)\))?$")
            .expect("valid manual copy suffix")
    });
    COPY.captures(name)
        .and_then(|caps| caps.get(1))
        .map(|base| base.as_str())
        .filter(|base| !COPY.is_match(base))
}

/// Indexable conservative range covering the physical base directory and
/// generated siblings. Callers must validate exact family membership in Rust.
/// Repair also snapshots every owner in this range for its atomic SQL guard:
/// a new neighboring owner can refuse a repair, never silently join it.
pub(crate) fn directory_family_path_bounds(
    directory: &str,
) -> Result<(String, String), StoreError> {
    let directory = directory_family_identity(normalized_directory(directory)?);
    let (_, upper) = directory_path_bounds(&directory)?;
    Ok((format!("{directory} "), upper))
}

pub(crate) fn directory_matches_show_path(path: &str, directory: &str) -> bool {
    crate::scan::parse::stored_episode(std::path::Path::new(path))
        .and_then(|candidate| candidate.source_directory)
        .is_some_and(|candidate| {
            directory_family_identity(&candidate.to_string_lossy())
                == directory_family_identity(directory)
        })
}

/// A shared folder is only a search bound for a preview, never sufficient
/// proof of a merge. Include unanchored flat files in the completeness guard
/// so an omitted third owner cannot be smuggled into a binding.
fn repair_show_directory(path: &str) -> Option<String> {
    show_directory_evidence(path).map(|(directory, _)| directory)
}

/// The folder a file's show would own, and whether the file itself names it.
/// `false` means the file is merely loose in that folder.
fn show_directory_evidence(path: &str) -> Option<(String, bool)> {
    let path = std::path::Path::new(path);
    let parsed = crate::scan::parse::stored_episode(path)?;
    let named = parsed.source_directory.is_some();
    let directory = parsed
        .source_directory
        .as_deref()
        .or_else(|| crate::scan::parse::flat_series_parent(path))?;
    Some((
        directory_family_identity(&directory.to_string_lossy()),
        named,
    ))
}

fn repair_directory_owner(path: &str, directory: &str) -> bool {
    repair_show_directory(path).is_some_and(|candidate| candidate == directory)
}

pub(crate) fn directory_matches_movie_path(path: &str, directory: &str) -> bool {
    crate::scan::parse::parse_movie(std::path::Path::new(path))
        .source_directory
        .is_some_and(|candidate| {
            directory_family_identity(&candidate.to_string_lossy())
                == directory_family_identity(directory)
        })
}

#[cfg(test)]
mod scan_identity_path_tests;

/// One bounded aggregate read for Store-backed Prometheus gauges.
///
/// Keeping this as one Store primitive lets a replicated backend pay for one
/// authority read per background sample instead of one read per metric family.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrometheusStoreSnapshot {
    pub libraries: i64,
    pub users: i64,
    pub offline: OfflinePackageStats,
    pub watched_outbox: (i64, i64, i64),
    pub analysis: AnalysisStoreMetrics,
    pub background_jobs: background_jobs::BackgroundJobMetrics,
}

pub const ANALYSIS_METRIC_COMPONENTS: [&str; 3] =
    ["fragment_index", "skip_markers", "subtitle_source"];
pub const ANALYSIS_METRIC_STATES: [&str; 8] = [
    "queued",
    "claimed",
    "retry_wait",
    "staged",
    "published",
    "failed",
    "canceled",
    "stale",
];
pub const ANALYSIS_METRIC_PRIORITIES: [&str; 3] = ["normal", "forced", "foreground"];
pub const ANALYSIS_METRIC_TRIGGERS: [&str; 4] = ["admin", "background", "foreground", "playback"];
pub const ANALYSIS_MARKER_KINDS: [&str; 4] = ["intro", "recap", "credits", "preview"];
pub const ANALYSIS_MARKER_PROVENANCE: [&str; 4] = ["estimated", "detected", "authored", "manual"];
pub const ANALYSIS_MARKER_CONFIDENCE: [&str; 3] = ["low", "medium", "high"];
/// Complete, bounded label universe for retained analysis lifecycle gauges.
/// Store error strings are classified into these slots before they reach
/// Prometheus, so paths or other unbounded values can never become labels.
pub const ANALYSIS_LIFECYCLE_METRICS: [(&str, &str); 27] = [
    ("claim", "all"),
    ("lease_loss", "lease_expired"),
    ("retry", "lease_expired"),
    ("retry", "source_catalog_read_failed"),
    ("retry", "source_probe_timeout"),
    ("retry", "source_unavailable"),
    ("retry", "source_attestation_failed"),
    ("retry", "foreground_preempted"),
    ("retry", "source_attestation_timeout"),
    ("retry", "source_record_failed"),
    ("retry", "queue_write_failed"),
    ("retry", "queue_full_or_busy"),
    ("retry", "pipeline_version_unavailable"),
    ("retry", "other"),
    ("cancel", "admin_cancelled"),
    ("cancel", "source_deleted"),
    ("cancel", "other"),
    ("stale", "source_identity_changed"),
    ("failure", "attempt_limit"),
    ("failure", "pipeline_version_unavailable"),
    ("failure", "stored_probe_invalid"),
    ("failure", "source_duration_missing"),
    ("failure", "invalid_cache_identity"),
    ("failure", "unsupported"),
    ("failure", "source_unavailable"),
    ("failure", "other"),
    ("publication", "validated"),
];
/// The bounded `code` label set of `plurx_analysis_queue_failed_by_code`:
/// the failure codes Activity → Analysis explains
/// (`crates/plurxd/src/web/pages/analysis.js`, `analysisErrorInfo`), with
/// every other code — including none — counted as the final `other`.
pub const ANALYSIS_FAILURE_CODES: [&str; 49] = [
    "foreground_preempted",
    "request_reconciled",
    "source_unavailable",
    "source_catalog_read_failed",
    "source_attestation_failed",
    "source_attestation_timeout",
    "source_record_failed",
    "source_superseded",
    "source_changed",
    "source_deleted",
    "pipeline_superseded",
    "publication_superseded",
    "invalid_cache_identity",
    "queue_write_failed",
    "queue_full_or_busy",
    "job_terminal",
    "lease_expired",
    "queue_expired",
    "node_local_refusal",
    "attempt_limit",
    "index_budget_exceeded",
    "index_probe_timeout",
    "index_source_io",
    "index_process_failed",
    "index_video_shortfall",
    "source_video_short",
    "source_video_damaged",
    "index_completion_unverified",
    "index_output_malformed",
    "index_retry_window_expired",
    "unsupported",
    "truncated",
    "encode_failed",
    "pipeline_version_unavailable",
    "local_publish_failed",
    "publication_refused",
    "hevc_census_pending",
    "hevc_census_source_unreadable",
    "hevc_census_interrupted",
    "hevc_census_inconclusive",
    "copy_index_busy",
    "copy_quarantine_retry",
    "copy_gap_fill_retry",
    "copy_publication_retry",
    "copy_observation_refused",
    "copy_target_exceeded",
    "copy_keyframes_too_far",
    "scratch_space_exhausted",
    "other",
];
pub const ANALYSIS_FAILURE_CODE_SLOTS: usize = ANALYSIS_FAILURE_CODES.len();
pub const ANALYSIS_QUEUE_METRIC_SLOTS: usize = ANALYSIS_METRIC_COMPONENTS.len()
    * ANALYSIS_METRIC_STATES.len()
    * ANALYSIS_METRIC_PRIORITIES.len()
    * ANALYSIS_METRIC_TRIGGERS.len();
pub const ANALYSIS_MARKER_METRIC_SLOTS: usize = ANALYSIS_MARKER_KINDS.len()
    * ANALYSIS_MARKER_PROVENANCE.len()
    * ANALYSIS_MARKER_CONFIDENCE.len();
pub const ANALYSIS_LIFECYCLE_METRIC_SLOTS: usize = ANALYSIS_LIFECYCLE_METRICS.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnalysisStoreMetrics {
    pub queue_depth: [i64; ANALYSIS_QUEUE_METRIC_SLOTS],
    pub queue_oldest_age_seconds: [i64; ANALYSIS_QUEUE_METRIC_SLOTS],
    pub lifecycle_counts: [i64; ANALYSIS_LIFECYCLE_METRIC_SLOTS],
    pub marker_counts: [i64; ANALYSIS_MARKER_METRIC_SLOTS],
    /// Failed analysis rows (requests without a job row, plus jobs) by
    /// `last_error_code`, slotted by [`ANALYSIS_FAILURE_CODES`].
    pub failed_by_code: [i64; ANALYSIS_FAILURE_CODE_SLOTS],
    pub health: AnalysisQueueHealth,
}

impl Default for AnalysisStoreMetrics {
    fn default() -> Self {
        Self {
            queue_depth: [0; ANALYSIS_QUEUE_METRIC_SLOTS],
            queue_oldest_age_seconds: [0; ANALYSIS_QUEUE_METRIC_SLOTS],
            lifecycle_counts: [0; ANALYSIS_LIFECYCLE_METRIC_SLOTS],
            marker_counts: [0; ANALYSIS_MARKER_METRIC_SLOTS],
            failed_by_code: [0; ANALYSIS_FAILURE_CODE_SLOTS],
            health: AnalysisQueueHealth::default(),
        }
    }
}

/// What the fragment-index queue has actually produced lately.
///
/// The jobs table cannot answer "how many claims in 24 hours": a row keeps
/// only its latest transition, so a row claimed five times is one row. These
/// are the questions it *can* answer cheaply, and the cumulative lifecycle
/// counters supply the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnalysisQueueHealth {
    /// Jobs that reached `ready` inside the window. `ready` rather than
    /// artifact rows, because a hydrated completion produces a job and a
    /// location but no new artifact, and a healthy hydrating fleet must not
    /// read as dead.
    pub ready_24h: i64,
    pub attempt_limit_24h: i64,
    /// Jobs the queue has actually picked up inside the window — `attempts`
    /// is charged on claim, so a row with any attempt was claimed at least
    /// once. This is the denominator the failure ratio needs: the cumulative
    /// `('claim','all')` lifecycle counter is shared with `skip_markers`,
    /// so a busy marker pipeline would otherwise vouch for a dead index.
    pub claimed_24h: i64,
    /// Fragment-index rows that are `queued` and past `not_before_ms`: work
    /// the queue could claim right now and has not. A standing backlog with
    /// no claims is the silent stall this verdict exists to name, and it is
    /// the one shape a claim-counting rule alone reads as `idle`.
    pub claimable: i64,
    /// Rows sitting `running` past a lease nobody renewed. One is a sweep
    /// that has not run yet; a standing count is the outage's own signature.
    pub running_past_lease: i64,
    pub last_ready_at_ms: i64,
    /// Fragment-index work inside a retry wait: pre-worker requests
    /// (`analysis_requests`, `queued`, no worker cache key yet) before their
    /// `not_before_ms`, plus queued worker jobs backing off after a failed
    /// attempt. `claimable` counts neither, so without this a queue whose
    /// whole backlog is backing off reads `idle`.
    pub waiting: i64,
    /// Due pre-worker requests whose `pipeline_version` no live engine runs —
    /// work that cannot be claimed by anyone until it is reconciled. Zero
    /// when the caller could not name the live engine set.
    pub incompatible: i64,
    /// Due work some live engine can claim: queued jobs past their retry
    /// wait plus due, compatible pre-worker requests. `claimable` is the
    /// same number under its historical name.
    pub eligible: i64,
    /// `created_at_ms` of the oldest queued pre-worker request, 0 when none.
    pub oldest_queued_at_ms: i64,
}

impl AnalysisQueueHealth {
    /// Assemble the health sample from the jobs-table half (`claimable_jobs`
    /// = queued jobs past their retry wait) and the pre-worker request half
    /// (`[waiting, incompatible, eligible_requests, oldest_queued_at_ms]`).
    #[must_use]
    pub fn with_requests(
        jobs: [i64; 6],
        [waiting, incompatible, eligible_requests, oldest_queued_at_ms]: [i64; 4],
    ) -> Self {
        let [ready_24h, attempt_limit_24h, claimed_24h, claimable_jobs, running_past_lease, last_ready_at_ms] =
            jobs;
        let eligible = claimable_jobs.saturating_add(eligible_requests);
        Self {
            ready_24h,
            attempt_limit_24h,
            claimed_24h,
            claimable: eligible,
            running_past_lease,
            last_ready_at_ms,
            waiting,
            incompatible,
            eligible,
            oldest_queued_at_ms,
        }
    }
}

/// The one-word answer an operator needs before reading anything else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalysisQueueVerdict {
    /// Nothing to judge: nothing has been claimed and nothing has finished.
    /// A fully indexed library and a paused one look the same from here, and
    /// neither is a fault.
    Idle,
    Healthy,
    Degraded,
    /// Claimed enough to be sure, produced nothing.
    Dead,
}

impl AnalysisQueueVerdict {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Dead => "dead",
        }
    }
}

pub const ANALYSIS_QUEUE_VERDICTS: [&str; 4] = ["idle", "healthy", "degraded", "dead"];

/// Twenty claims is enough that "no successes" is not a small sample. On the
/// fleet that produced this rule it was reached inside the first hour of a
/// seventy-two hour outage.
pub const ANALYSIS_DEAD_CLAIM_FLOOR: i64 = 20;

/// The same floor for the other shape of the same outage: work waiting and
/// nobody picking it up. Twenty claimable rows is past any rounding — the
/// stalled fleet stood at four figures.
pub const ANALYSIS_DEAD_BACKLOG_FLOOR: i64 = 20;

/// Minimum observed claims before the lease-loss *ratio* is allowed to speak.
/// That ratio's denominator is a per-process delta, so on a young daemon four
/// claims and one preemption would otherwise read as a quarter lost.
pub const ANALYSIS_RATIO_CLAIM_FLOOR: i64 = 8;

/// Read the queue's verdict.
///
/// Everything the verdict *rules on* comes from `health`, which is
/// fragment-index-scoped and window-scoped on both sides of every ratio. The
/// two `since_start` figures are per-process deltas over a counter shared with
/// `skip_markers`, so they only feed the lease-loss ratio — the one question
/// the jobs table cannot answer — and only once there are enough of them.
///
/// Every input is fleet-wide: `cluster_fragment_index_jobs` is replicated and
/// carries no "which node observed this" column, so two nodes reading the same
/// term return the same verdict. It says whether *the queue* is producing, not
/// whether this node is.
#[must_use]
pub fn analysis_queue_verdict(
    health: AnalysisQueueHealth,
    claims_since_start: i64,
    lease_losses_since_start: i64,
    running_past_lease_samples: u32,
) -> AnalysisQueueVerdict {
    let nothing_happening = health.ready_24h == 0
        && health.claimed_24h == 0
        && health.claimable == 0
        && health.running_past_lease == 0
        && health.waiting == 0
        && health.incompatible == 0;
    if nothing_happening {
        return AnalysisQueueVerdict::Idle;
    }
    if health.ready_24h == 0 {
        // Three ways to be sure, and a wedged queue only ever shows one of
        // them: it either claimed plenty and produced nothing, or it never
        // claimed at all while work piled up in front of it — claimable work,
        // or work under an engine digest no live node runs any more.
        let claimed_enough_to_be_sure = health.claimed_24h >= ANALYSIS_DEAD_CLAIM_FLOOR;
        let backlog_nobody_touched = health.claimed_24h == 0
            && (health.claimable >= ANALYSIS_DEAD_BACKLOG_FLOOR
                || health.incompatible >= ANALYSIS_DEAD_BACKLOG_FLOOR);
        return if claimed_enough_to_be_sure || backlog_nobody_touched {
            AnalysisQueueVerdict::Dead
        } else {
            // Something is in front of the queue and nothing has come out of
            // it, but not enough of either to call it. Not healthy, and not
            // yet provable.
            AnalysisQueueVerdict::Degraded
        };
    }
    // A quarter is generous on purpose: preemption by foreground playback is a
    // legitimate way to lose a lease.
    let losses_over_budget = lease_losses_since_start > 0
        && claims_since_start >= ANALYSIS_RATIO_CLAIM_FLOOR
        && lease_losses_since_start * 4 >= claims_since_start;
    // A tenth of what the queue picked up exhausting its retry budget. Both
    // sides are the same 24 hours over the same table, so a restart moves
    // neither and a quiet night shrinks both together.
    let failures_over_budget =
        health.attempt_limit_24h > 0 && health.attempt_limit_24h * 10 >= health.claimed_24h;
    // Producing, but a standing cohort under a retired engine digest is work
    // nobody will ever claim: not healthy, whatever the rest produces.
    let stranded_backlog = health.incompatible >= ANALYSIS_DEAD_BACKLOG_FLOOR;
    if losses_over_budget
        || failures_over_budget
        || stranded_backlog
        || running_past_lease_samples >= 2
    {
        return AnalysisQueueVerdict::Degraded;
    }
    AnalysisQueueVerdict::Healthy
}

#[derive(serde::Deserialize)]
struct AnalysisQueueMetricRow {
    component: String,
    state: String,
    priority: String,
    trigger: String,
    count: i64,
    oldest: i64,
}

#[derive(serde::Deserialize)]
struct AnalysisMarkerMetricRow {
    kind: String,
    provenance: String,
    confidence: String,
    count: i64,
}

#[derive(serde::Deserialize)]
struct AnalysisFailureCodeRow {
    code: String,
    count: i64,
}

#[derive(serde::Deserialize)]
struct AnalysisLifecycleMetricRow {
    event: String,
    reason: String,
    count: i64,
}

#[cfg(test)]
mod queue_verdict_tests;

pub(crate) fn analysis_store_metrics(
    queue_json: &str,
    marker_json: &str,
    lifecycle_json: &str,
    failed_code_json: &str,
    health: AnalysisQueueHealth,
) -> AnalysisStoreMetrics {
    let mut metrics = AnalysisStoreMetrics {
        health,
        ..AnalysisStoreMetrics::default()
    };
    for row in
        serde_json::from_str::<Vec<AnalysisFailureCodeRow>>(failed_code_json).unwrap_or_default()
    {
        let slot = ANALYSIS_FAILURE_CODES
            .iter()
            .position(|value| *value == row.code)
            .unwrap_or(ANALYSIS_FAILURE_CODE_SLOTS - 1);
        metrics.failed_by_code[slot] += row.count.max(0);
    }
    for row in serde_json::from_str::<Vec<AnalysisQueueMetricRow>>(queue_json).unwrap_or_default() {
        let Some(component) = ANALYSIS_METRIC_COMPONENTS
            .iter()
            .position(|value| *value == row.component)
        else {
            continue;
        };
        let Some(state) = ANALYSIS_METRIC_STATES
            .iter()
            .position(|value| *value == row.state)
        else {
            continue;
        };
        let Some(priority) = ANALYSIS_METRIC_PRIORITIES
            .iter()
            .position(|value| *value == row.priority)
        else {
            continue;
        };
        let Some(trigger) = ANALYSIS_METRIC_TRIGGERS
            .iter()
            .position(|value| *value == row.trigger)
        else {
            continue;
        };
        let slot = ((component * ANALYSIS_METRIC_STATES.len() + state)
            * ANALYSIS_METRIC_PRIORITIES.len()
            + priority)
            * ANALYSIS_METRIC_TRIGGERS.len()
            + trigger;
        metrics.queue_depth[slot] = row.count.max(0);
        metrics.queue_oldest_age_seconds[slot] = row.oldest.max(0);
    }
    for row in serde_json::from_str::<Vec<AnalysisMarkerMetricRow>>(marker_json).unwrap_or_default()
    {
        let Some(kind) = ANALYSIS_MARKER_KINDS
            .iter()
            .position(|value| *value == row.kind)
        else {
            continue;
        };
        let Some(provenance) = ANALYSIS_MARKER_PROVENANCE
            .iter()
            .position(|value| *value == row.provenance)
        else {
            continue;
        };
        let Some(confidence) = ANALYSIS_MARKER_CONFIDENCE
            .iter()
            .position(|value| *value == row.confidence)
        else {
            continue;
        };
        let slot = (kind * ANALYSIS_MARKER_PROVENANCE.len() + provenance)
            * ANALYSIS_MARKER_CONFIDENCE.len()
            + confidence;
        metrics.marker_counts[slot] = row.count.max(0);
    }
    for row in
        serde_json::from_str::<Vec<AnalysisLifecycleMetricRow>>(lifecycle_json).unwrap_or_default()
    {
        let Some(slot) = ANALYSIS_LIFECYCLE_METRICS
            .iter()
            .position(|(event, reason)| *event == row.event && *reason == row.reason)
        else {
            continue;
        };
        metrics.lifecycle_counts[slot] = row.count.max(0);
    }
    metrics
}

#[async_trait]
pub trait MetricsStore: Send + Sync + 'static {
    /// One complete Store-backed metrics sample. `now` is Unix seconds.
    ///
    /// `live_fragment_engines` is the last worker inventory (this node's
    /// engine plus each fresh peer's). It splits due pre-worker requests into
    /// `eligible` and `incompatible` by the stranded rule the reconciler and
    /// the enqueue cap share ([`LiveAnalysisEngines`]); `None` means the
    /// inventory is unknown, and every due request then counts as eligible
    /// rather than as stranded.
    async fn prometheus_store_snapshot_with(
        &self,
        node_id: &str,
        now: i64,
        live_fragment_engines: Option<&LiveAnalysisEngines>,
    ) -> Result<PrometheusStoreSnapshot, StoreError>;

    async fn prometheus_store_snapshot(
        &self,
        node_id: &str,
        now: i64,
    ) -> Result<PrometheusStoreSnapshot, StoreError> {
        self.prometheus_store_snapshot_with(node_id, now, None)
            .await
    }
}

/// The JSON-array parameter both backends bind for a live engine set: the
/// distinct digests, or NULL when the inventory is unknown.
pub(crate) fn live_engines_param(live: Option<&LiveAnalysisEngines>) -> Option<String> {
    live.map(|live| serde_json::to_string(&live.digests()).unwrap_or_else(|_| "[]".to_owned()))
}

/// The JSON-object parameter both backends bind where a rule asks what a
/// request's own target runs: node id to digest, or NULL when the inventory
/// is unknown.
pub(crate) fn live_engine_targets_param(live: Option<&LiveAnalysisEngines>) -> Option<String> {
    live.map(|live| serde_json::to_string(&live.engines).unwrap_or_else(|_| "{}".to_owned()))
}

/// Shared SQL for the pre-worker request half of [`AnalysisQueueHealth`] and
/// the failed-by-code breakdown. `{now}` is Unix seconds and `{live}` the
/// nullable JSON array of live engine digests; each backend substitutes its
/// own placeholders. Pre-worker means `queued` with no worker cache key: once
/// a worker claims a request it gains a `cluster_fragment_index_jobs` row and
/// the jobs-table inputs take over, so the two lifecycles never double count.
///
/// `waiting` is every fragment-index row inside a retry wait: pre-worker
/// requests not yet due, plus worker jobs (`cluster_fragment_index_jobs`)
/// backing off after a failed attempt. Without the jobs half, 3,000 jobs in
/// a job-level retry wait read `idle`. `incompatible` and `eligible` split
/// the due pre-worker requests by the one stranded rule
/// ([`fragment_index_cluster::analysis_request_stranded_sql`]).
pub(crate) fn analysis_request_health_sql(now: &str, live: &str) -> String {
    let pre_worker = "component = 'fragment_index' AND state = 'queued' \
        AND COALESCE(result_cache_key, '') = ''";
    let stranded = fragment_index_cluster::analysis_request_stranded_sql(live);
    format!(
        "((SELECT COUNT(*) FROM analysis_requests WHERE {pre_worker} \
            AND not_before_ms > {now} * 1000) \
          + (SELECT COUNT(*) FROM cluster_fragment_index_jobs WHERE state = 'queued' \
            AND not_before_ms > {now} * 1000)) AS analysis_waiting, \
         (SELECT COUNT(*) FROM analysis_requests WHERE {pre_worker} \
            AND not_before_ms <= {now} * 1000 AND {stranded}) AS analysis_incompatible, \
         (SELECT COUNT(*) FROM analysis_requests WHERE {pre_worker} \
            AND not_before_ms <= {now} * 1000 AND NOT {stranded}) AS analysis_eligible_requests, \
         (SELECT COALESCE(MIN(created_at_ms), 0) FROM analysis_requests WHERE {pre_worker}) \
            AS analysis_oldest_queued_at_ms, \
         (SELECT COALESCE(json_group_array(json_object('code', grouped.code, 'count', grouped.n)), '[]') \
            FROM (SELECT COALESCE(failed.last_error_code, '') AS code, COUNT(*) AS n FROM ( \
                SELECT last_error_code FROM analysis_requests WHERE state = 'failed' \
                   AND NOT EXISTS (SELECT 1 FROM cluster_fragment_index_jobs job \
                     WHERE job.cache_key = analysis_requests.result_cache_key \
                       AND job.target_node_id = analysis_requests.target_node_id) \
                UNION ALL \
                SELECT last_error_code FROM cluster_fragment_index_jobs WHERE state = 'failed' \
              ) failed GROUP BY code) grouped) AS analysis_failed_code_json"
    )
}

/// Replicated owner/term/generation proof attached to every provider artwork
/// mutation.
/// A timeout may drop a submitted client future without cancelling its Raft
/// command, so the database mutation itself must reject an obsolete claim.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArtworkRepairFence {
    pub item_id: i64,
    pub owner_node_id: String,
    pub leader_term: i64,
    /// Monotonic per-item attempt generation. This distinguishes sequential
    /// repairs by the same leader, so a timed-out command from an earlier
    /// attempt cannot become valid during a later retry in the same term.
    pub generation: i64,
}

/// The text a backend may write into a durable Trakt bearer column.
///
/// Every store implementation funnels its bearer writes through here, so the
/// promise in `CLUSTERING-PLAN.md` §3.2 — a durable, and once M2 activates a
/// replicated, row carries only wrapped material — is enforced at the write
/// rather than assumed of every caller. Refusing costs one linked account a
/// loud error; accepting would put a cleartext bearer token in every voter's
/// raft log, where deleting the row cannot reach it.
pub(crate) fn persistable_credential(value: &SealedSecret) -> Result<String, StoreError> {
    value.to_persist().map(str::to_owned).map_err(|error| {
        StoreError::Credential(format!(
            "refusing to persist a Trakt bearer credential that is not sealed: {error}"
        ))
    })
}

/// One consistent source/settings read, shared by both durable backends.
#[derive(Clone, Debug)]
pub struct PlaybackPlanningSnapshot {
    pub file: crate::domain::MediaFile,
    pub probe_json: Option<String>,
    pub settings: BTreeMap<String, String>,
    /// Saved intent and independently verified installation from this same
    /// statement. Raw numeric/companion bytes remain unchanged in settings.
    pub capacity: PlanningCapacity,
    pub generation: i64,
    /// The file's item title, sub-selected in the same statement, so a
    /// session start that names its item for attribution needs no
    /// `get_item` read. Not a planning input: `PlanningBinding` does not
    /// hash it. `None` when the item row is gone.
    pub item_title: Option<String>,
}

/// Result of the adaptive worker's bounded planning projection.
#[derive(Debug)]
pub enum BoundedPlaybackPlanningSnapshot {
    Found(Box<PlaybackPlanningSnapshot>),
    Missing,
    CapacityExceeded,
}

impl BoundedPlaybackPlanningSnapshot {
    fn into_unbounded(self) -> Result<Option<PlaybackPlanningSnapshot>, StoreError> {
        match self {
            Self::Found(snapshot) => Ok(Some(*snapshot)),
            Self::Missing => Ok(None),
            Self::CapacityExceeded => Err(StoreError::Task(
                "capacity refusal from an unbounded planning read".into(),
            )),
        }
    }
}

/// All playback/transcode keys invalidate planning. Triggers cover every write
/// path (including import SQL), deletions and same-timestamp changes. Job keys
/// deliberately do not invalidate playback. Overflow aborts the mutation.
pub(crate) const PLAYBACK_INPUT_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS playback_input_generation (
 singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
 generation INTEGER NOT NULL CHECK(typeof(generation) = 'integer' AND generation >= 0)
);
INSERT OR IGNORE INTO playback_input_generation(singleton, generation) VALUES(1, 0);
CREATE TRIGGER IF NOT EXISTS playback_settings_insert AFTER INSERT ON settings
WHEN NEW.key GLOB 'playback.*' OR NEW.key GLOB 'transcode.*'
BEGIN UPDATE playback_input_generation SET generation = generation + 1 WHERE singleton = 1; END;
CREATE TRIGGER IF NOT EXISTS playback_settings_update AFTER UPDATE ON settings
WHEN NEW.key GLOB 'playback.*' OR NEW.key GLOB 'transcode.*' OR OLD.key GLOB 'playback.*' OR OLD.key GLOB 'transcode.*'
BEGIN UPDATE playback_input_generation SET generation = generation + 1 WHERE singleton = 1; END;
CREATE TRIGGER IF NOT EXISTS playback_settings_delete AFTER DELETE ON settings
WHEN OLD.key GLOB 'playback.*' OR OLD.key GLOB 'transcode.*'
BEGIN UPDATE playback_input_generation SET generation = generation + 1 WHERE singleton = 1; END;
"#;

/// Well-known settings keys. Keys are dotted, lowercase, and owned by the
/// module that writes them.
pub mod keys {
    /// Existing absolute directory for portable cluster backup artefacts.
    /// Empty or absent means the schedule performs no work.
    pub const BACKUP_DESTINATION: &str = "backup.destination";
    /// One daily UTC wall-clock minute in `HH:MM` form.
    pub const BACKUP_SCHEDULE_UTC: &str = "backup.schedule_utc";
    /// Number of complete artefact directories retained at the destination.
    pub const BACKUP_KEEP: &str = "backup.keep";
    /// Lineage marker written only by offline restore.
    pub const CLUSTER_RESTORE_GENERATION: &str = "cluster.restore_generation";
    /// Runtime Library-channel playback switch. The feature is always compiled;
    /// absence is off so an upgrade never starts scheduled playback implicitly.
    pub const JELLYFIN_COMPATIBILITY_ENABLED: &str = "compat.jellyfin.enabled";
    pub const LIBRARY_CHANNELS_ENABLED: &str = "library_channels.enabled";
    /// Runtime-only HDHomeRun live-TV configuration. The values are read
    /// as one snapshot and written with a generation CAS; the enable bit is
    /// deliberately absent/off on upgrade.
    pub const LIVE_TV_ENABLED: &str = "live_tv.enabled";
    pub const LIVE_TV_DEVICE_IPV4: &str = "live_tv.device_ipv4";
    pub const LIVE_TV_OWNER_NODE_ID: &str = "live_tv.owner_node_id";
    pub const LIVE_TV_MAX_SESSIONS: &str = "live_tv.max_sessions";
    /// Source-preserving Live TV ceiling. Zero/absence means Original; the
    /// legacy output height remains separate for mixed-version sessions.
    pub const LIVE_TV_MAX_OUTPUT_HEIGHT: &str = "live_tv.max_output_height";
    pub const LIVE_TV_OUTPUT_HEIGHT: &str = "live_tv.output_height";
    /// Operator-selected deinterlace cadence. This is an advisory Developer
    /// choice, not part of the tuner ownership/generation tuple.
    pub const LIVE_TV_DEINTERLACE_OUTPUT: &str = "live_tv.deinterlace_output";
    pub const LIVE_TV_CONFIG_GENERATION: &str = "live_tv.config_generation";
    /// Persisted owner-handoff safety barrier. These are internal state, not
    /// operator-editable settings: a replacement owner admits only after the
    /// named prior owner proves a drain or an administrator attests physical fencing.
    pub const LIVE_TV_TRANSITION_FROM_OWNER_NODE_ID: &str = "live_tv.transition_from_owner_node_id";
    pub const LIVE_TV_TRANSITION_DRAIN_BEFORE: &str = "live_tv.transition_drain_before";
    /// Programme-guide feed. These three are *information* settings, not tuner
    /// settings: they select a read-only source the tuner contract never
    /// depends on, so unlike the tuple above they stay editable while Live TV
    /// is enabled. An operator must be able to turn a guide on without
    /// draining every viewer. Absent is `off` — the guide is the first
    /// outbound internet call the tuner owner makes on the operator's behalf,
    /// so it never starts itself.
    pub const LIVE_TV_GUIDE_SOURCE: &str = "live_tv.guide_source";
    pub const LIVE_TV_XMLTV_URL: &str = "live_tv.xmltv_url";
    pub const LIVE_TV_GUIDE_HOURS: &str = "live_tv.guide_hours";
    /// Recording. Plain settings, deliberately not part of the Live TV
    /// generation CAS: none of them changes a tuner tuple, and riding that CAS
    /// would force an operator to disable Live TV to change a padding default.
    /// Absent is off, so an upgrade never starts writing to a disk by itself.
    pub const DVR_ENABLED: &str = "dvr.enabled";
    pub const DVR_ROOT: &str = "dvr.root";
    pub const DVR_FREE_FLOOR_GB: &str = "dvr.free_floor_gb";
    pub const DVR_TUNER_RESERVE: &str = "dvr.tuner_reserve";
    pub const DVR_PAD_START_S: &str = "dvr.pad_start_s";
    pub const DVR_PAD_END_S: &str = "dvr.pad_end_s";
    pub const DVR_REMINDER_LEAD_S: &str = "dvr.reminder_lead_s";
    /// Where a reminder and a recording's start and finish are announced.
    /// Empty is off.
    pub const DVR_WEBHOOK_URL: &str = "dvr.webhook_url";
    /// Opt in to remote media-session placement only after every committed
    /// voter is publishing the current media protocol. Absent is deliberately
    /// off so rolling upgrades keep all starts local.
    pub const CLUSTER_MEDIA_POOL_ENABLED: &str = "cluster.media_pool_enabled";
    /// Opt in to automatic expired-session takeover after the web/proxy
    /// interruption corpus passes. Kept separate from new-session placement.
    pub const CLUSTER_SESSION_TAKEOVER_ENABLED: &str = "cluster.session_takeover_enabled";
    /// Operator switch for the cluster clock guard, read with
    /// `stored_switch(.., false)`, so missing is off: clock evidence is
    /// measured and reported (advisory refusals, Developer readiness) but
    /// never refuses takeover, expiry, membership changes or readiness.
    /// Startup is always advisory because this replicated key is unreadable
    /// until the store is open.
    pub const CLUSTER_CLOCK_GUARD_ENFORCED: &str = "cluster.clock_guard_enforced";
    /// Whether Plex-family clients see each cluster node instead of the one
    /// server they form. Read with `stored_switch(.., false)`, so missing is
    /// off: every member presents the cluster id. A server outside a cluster
    /// presents its own id either way.
    pub const CLUSTER_PRESENT_NODES: &str = "cluster.present_nodes";
    /// The one address people use for the web app, as a canonical http(s)
    /// origin. Missing or empty means there is none. It names an address; a
    /// shared name or a proxy makes it resolve.
    pub const CLUSTER_PUBLIC_URL: &str = "cluster.public_url";
    /// Stable unique id for this logical server. Generated on first startup,
    /// immutable thereafter; in a cluster it identifies the *cluster*, not a
    /// node (REQ-HA-5: one logical identity).
    pub const INSTANCE_ID: &str = "instance.id";
    /// Human-visible name of the logical server. Configuration supplies only
    /// the first value; thereafter this replicated key is authoritative.
    pub const SERVER_NAME: &str = "server.name";
    /// "Sign-ins expire": whether a login token that goes unused for
    /// `AUTH_TOKEN_IDLE_DAYS` stops authenticating. Absent is ON — the
    /// product default — and `0` restores non-expiring tokens.
    pub const AUTH_TOKEN_EXPIRY_ENABLED: &str = "auth.token_expiry_enabled";
    /// The sliding idle window in whole days (1..=3650). Absent is 90.
    pub const AUTH_TOKEN_IDLE_DAYS: &str = "auth.token_idle_days";
    /// Unix seconds at which expiry last took effect: seeded once at startup
    /// and rewritten whenever an administrator switches expiry back on. No
    /// token's idle clock starts before it, so turning expiry on — including
    /// the default taking effect on upgrade — never signs anyone out at once.
    /// Absent means the clock has not started and nothing can expire.
    pub const AUTH_TOKEN_EXPIRY_SINCE: &str = "auth.token_expiry_since";
    /// TMDB API key (set by the admin; empty/absent disables the agent).
    pub const TMDB_API_KEY: &str = "tmdb.api_key";
    /// OMDb API key — powers review-site ratings (Rotten Tomatoes / Metacritic /
    /// IMDb), which TMDB doesn't carry. Free key from omdbapi.com.
    pub const OMDB_API_KEY: &str = "omdb.api_key";
    /// Hardware-encoder preference for transcoding: "nvenc" | "qsv" | "vaapi"
    /// | "videotoolbox" | "software" | "" (automatic).
    pub const HWACCEL: &str = "transcode.hwaccel";
    /// Requested rate-control family. Missing/`bitrate` preserves the legacy
    /// VBR path exactly; `quality` is validated against every usable encoder
    /// before an effective snapshot is published.
    pub const VOD_REORDER_FRAMES: &str = "playback.vod_reorder_frames";
    pub const TRANSCODE_RATE_MODE: &str = "transcode.rate_mode";
    /// Optional integer quality override. Empty/absent means the calibrated
    /// per-family default; the value matters only when rate mode is quality.
    pub const TRANSCODE_QUALITY: &str = "transcode.quality";
    /// Trakt API application credentials (the admin creates the app at
    /// trakt.tv/oauth/applications; empty/absent disables the integration).
    pub const TRAKT_CLIENT_ID: &str = "trakt.client_id";
    pub const TRAKT_CLIENT_SECRET: &str = "trakt.client_secret";
    /// Where Curator lives, and the key to read its calendar with. Both are
    /// server-side only: plurxd proxies the call so the key never reaches a
    /// browser (plan §11.2). Unset = no coming-soon rail, which is the
    /// default and changes nothing.
    pub const MONARR_URL: &str = "monarr.url";
    pub const MONARR_API_KEY: &str = "monarr.api_key";
    /// Push watch state to Curator ("1" = on). Off by default and separate
    /// from the URL/key pair, because reading Curator's calendar and sending
    /// it your household's viewing history are very different consents.
    pub const MONARR_WATCHED_SYNC: &str = "monarr.watched_sync";
    /// Rises by one, in the same transaction, every time
    /// [`MONARR_WATCHED_SYNC`] changes value (absent is 0). It is part of
    /// every binge `holder_ref`, so a holder's ref rotates with the setting
    /// and cannot be tied to the same person's named events after it.
    pub const BINGE_WATCH_SYNC_EPOCH: &str = "binge.watch_sync_epoch";
    /// The binge `holder_ref` HMAC key: 32 random bytes, hex, generated once
    /// by whichever node needs it first and replicated. Never logged, never
    /// in SQL text, never sent.
    pub const BINGE_HOLDER_KEY: &str = "binge.holder_key";
    /// Preferred default audio language (ISO 639 code, e.g. "eng").
    pub const AUDIO_LANG: &str = "playback.audio_lang";
    /// Preferred default subtitle language (ISO 639 code, e.g. "eng").
    pub const SUB_LANG: &str = "playback.sub_lang";
    /// When subtitles auto-select: "auto" (only when the audio isn't the
    /// preferred language) | "always" | "off".
    pub const SUB_MODE: &str = "playback.sub_mode";
    /// Scheduled-job intervals, in minutes; "0" or absent means off, which is
    /// the default for every one of them — upgrading a server must not
    /// silently give it new nightly habits. Per-library scan and refresh
    /// intervals live on the library row instead, since they differ per
    /// library; only the server-wide jobs are settings.
    pub const JOB_PROBE_RETRY_MINS: &str = "jobs.probe_retry_mins";
    pub const JOB_TRANSCODE_CLEANUP_MINS: &str = "jobs.transcode_cleanup_mins";
    /// Re-fetch artwork for enriched items whose poster or hero art is still
    /// incomplete.
    ///
    /// The one job that is **on by default** ([`ARTWORK_RETRY_DEFAULT_MINS`]),
    /// against the rule above and deliberately. Every other job is optional
    /// housekeeping; this one repairs a hole the server itself left, and a
    /// default of 0 would ship the bug it exists to fix — the backlog would
    /// sit there until someone found a button, which is exactly the state
    /// that made this necessary. Set it to 0 to turn it off.
    pub const JOB_ARTWORK_RETRY_MINS: &str = "jobs.artwork_retry_mins";
    /// When those last ran, unix seconds. Persisted rather than kept in memory
    /// so restarting the server doesn't restart the clock.
    pub const JOB_LAST_PROBE_RETRY: &str = "jobs.last_probe_retry";
    pub const JOB_LAST_TRANSCODE_CLEANUP: &str = "jobs.last_transcode_cleanup";
    pub const JOB_LAST_ARTWORK_RETRY: &str = "jobs.last_artwork_retry";
    /// What each Maintenance job last did: a JSON run record (when it started
    /// and finished, which node ran it, what it found or why it failed) for
    /// Settings › Maintenance's Status column. The stamps above stay the
    /// scheduler's clock; these are the report. The transcode-cleanup record
    /// is node-local (suffixed `.node.<id>`) like its stamp.
    pub const JOB_RUN_PROBE_RETRY: &str = "jobs.run.probe_retry";
    pub const JOB_RUN_ARTWORK_RETRY: &str = "jobs.run.artwork_retry";
    pub const JOB_RUN_TRANSCODE_CLEANUP: &str = "jobs.run.transcode_cleanup";
    pub const JOB_RUN_SCAN_ON_STARTUP: &str = "jobs.run.scan_on_startup";
    pub const JOB_RUN_CACHE_PRODUCE: &str = "jobs.run.cache_produce";
    /// Node-local playback telemetry retention, in days. Missing means
    /// [`TELEMETRY_RETAIN_DEFAULT_DAYS`]; `0` disables both writes and pruning.
    /// This is deliberately on by default: it is bounded local bookkeeping and
    /// the measurement referee for every Performance II milestone.
    pub const TELEMETRY_RETAIN_DAYS: &str = "telemetry.retain_days";
    /// Opt-in Android TV refresh-rate matching. Missing and every value other
    /// than `"1"` are off; readiness observations are advisory only.
    pub const PLAYBACK_DISPLAY_MODE_MATCH: &str = "playback.display_mode_match";
    /// Last successful bounded telemetry-prune pass, in unix seconds.
    pub const JOB_LAST_TELEMETRY_PRUNE: &str = "jobs.last_telemetry_prune";
    pub const TELEMETRY_RETAIN_DEFAULT_DAYS: i64 = 30;
    /// Fixed retention for the aggregate network-prior rows. The feature is
    /// opt-in and cardinality-bounded as well; this age bound prevents old
    /// networks from surviving indefinitely while it remains enabled.
    pub const NETWORK_PRIOR_RETAIN_DAYS: i64 = 30;
    /// Default artwork-retry interval, in minutes. Half-hourly: often enough
    /// that a scan interrupted by a TMDB blip repairs itself while the user is
    /// still watching that evening, rare enough to be invisible to TMDB.
    pub const ARTWORK_RETRY_DEFAULT_MINS: i64 = 30;
    /// How long an item waits between artwork attempts, in seconds. Longer
    /// than the sweep interval on purpose: the sweep decides how often to
    /// *look*, this decides how often any one item is *tried*, and a
    /// permanently art-less item should cost one request a day, not 48.
    pub const ARTWORK_RETRY_BACKOFF_SECS: i64 = 24 * 60 * 60;
    /// Arm the one-off genre backfill: "1" runs it, "done" is what the pass
    /// writes when it finishes, anything else (including absent, the default)
    /// is off.
    ///
    /// Opt-in, unlike the artwork retry, and the difference is what the two
    /// jobs cost. The artwork sweep repairs a hole the server left, from data
    /// it already has. This one re-hits the provider once per title, because
    /// nothing is stored to recompute genres from — and v9 records what
    /// happens when an upgrade decides on its own to re-fetch every library
    /// in the world. So an operator arms it, sees it finish, and it disarms
    /// itself.
    pub const GENRE_BACKFILL: &str = "genres.backfill";
    /// The household default Home layout (JSON `HomeLayout`), set by an
    /// admin; empty or absent means the built-in Home.
    pub const HOME_DEFAULT_LAYOUT: &str = "home.default_layout";
    /// The highest item id the backfill has finished with, stamped after
    /// every single title.
    ///
    /// This IS the resumability. A crash, a restart or a 429 resumes at the
    /// next id instead of paying for the whole catalogue a second time, and
    /// the stamp is durable because the failure being designed against is the
    /// host rebooting mid-run — an in-memory cursor dies with the process
    /// that owns it, exactly as v10 says of retry backoff.
    pub const GENRE_BACKFILL_CURSOR: &str = "genres.backfill_cursor";
    /// Scan every library once, shortly after the server starts. "1" enables
    /// it; absent or anything else is off. For a server that was powered down
    /// while files landed — otherwise it waits out a whole interval (or, with
    /// no interval set, until someone presses a button) before noticing them.
    pub const JOB_SCAN_ON_STARTUP: &str = "jobs.scan_on_startup";
    /// How fast a remux may run, as a multiple of real time; "0" disables the
    /// limit. An unpaced remux delivers at line rate and can starve everything
    /// else sharing the link — including, over Wi-Fi, the client's own DHCP.
    /// Absent means the built-in default.
    pub const STREAM_READRATE: &str = "playback.stream_readrate";
    /// How fast an HLS session (transcode or copy-video) may read its input,
    /// as a multiple of real time; "0" disables pacing. Separate from
    /// [`STREAM_READRATE`] on purpose — the progressive remux is consumed by
    /// the browser's own back-pressure, while an HLS session writes to disk
    /// and needs its own answer.
    pub const HLS_READRATE: &str = "playback.hls_readrate";
    /// Seconds of content an HLS session may deliver flat-out before
    /// [`HLS_READRATE`] engages. This is the buffer the viewer starts with, so
    /// it is also what a marginal link gets to spend before it stalls.
    pub const HLS_BURST_SECS: &str = "playback.hls_burst_secs";
    /// Seconds of content an HLS session may write beyond the client's
    /// playhead before it is suspended; "0" lets it run unbounded. This is the
    /// disk bound that realtime pacing used to provide, minus the part where
    /// realtime pacing also prevented the viewer from ever building a buffer.
    pub const HLS_AHEAD_MAX_SECS: &str = "playback.hls_ahead_max_secs";
    /// The same window in bytes, per session. Time alone is not a disk
    /// contract: 180 seconds is a few hundred megabytes at a transcode rung
    /// and over a gigabyte of 4K copy, so a stream with an unexpectedly high
    /// bitrate would blow through any time-only limit.
    pub const HLS_AHEAD_MAX_BYTES: &str = "playback.hls_ahead_max_bytes";
    /// Ceiling on scratch across every live session. A per-session cap bounds
    /// one runaway session; it says nothing about several healthy ones filling
    /// the disk between them.
    pub const HLS_SCRATCH_MAX_BYTES: &str = "playback.hls_scratch_max_bytes";
    /// Legacy-peer playlist setting, retained for rolling upgrades. Current
    /// rolling sessions always serve a typeless sliding playlist from their
    /// first response; this value cannot change their presentation contract.
    pub const HLS_TYPELESS_SLIDING: &str = "playback.hls_typeless_sliding";
    /// How often, in minutes, to build fragment indexes for files that have
    /// none. Absent is every 15 minutes — the default the settings API
    /// reports — and `0` is an explicit pause.
    ///
    /// Nothing reads an index yet; a file without one keeps today's
    /// presentation, so this job is invisible to every client either way.
    pub const VOD_INDEX_MINS: &str = "playback.vod_index_mins";
    /// Replicated Developer-tab override for K-04 bounded local catalogue
    /// reads. Effective default is ON: a missing or unrecognised value falls
    /// back through `stored_switch(value, default)` to the node's
    /// `cluster.bounded_replica_reads` config seed (`true` unless
    /// `PLURX_CLUSTER_BOUNDED_REPLICA_READS` says otherwise); only an explicit
    /// "0"/"false"/"no"/"off" turns it off.
    pub const BOUNDED_REPLICA_READS: &str = "cluster.bounded_replica_reads";
    /// Durable analysis retry budget. The settings API constrains this to a
    /// small positive range so an operator can tune slow media without making
    /// a corrupt source retry forever.
    pub const ANALYSIS_MAX_ATTEMPTS: &str = "analysis.max_attempts";
    /// Claim lease and capped exponential retry policy, in seconds.
    pub const ANALYSIS_LEASE_SECS: &str = "analysis.lease_secs";
    pub const ANALYSIS_BACKOFF_BASE_SECS: &str = "analysis.backoff_base_secs";
    pub const ANALYSIS_BACKOFF_MAX_SECS: &str = "analysis.backoff_max_secs";
    /// Forward subtitle materialization span. The settings API constrains this
    /// to 30–900 seconds and absent means the 200-second default.
    pub const SUBTITLE_WINDOW_SECS: &str = "playback.subtitle_window_secs";
    /// Let the two PGS consumers — the overlay's stage and the burn sidecar —
    /// read a track the subtitle-source store kept, instead of demuxing the
    /// whole source. On when absent. Off makes both ignore the store entirely,
    /// so a wrong artifact a producer published is taken out of service with
    /// one switch and no redeploy.
    pub const SUBTITLE_STORED_SOURCES: &str = "subtitles.stored_sources";
    pub const SUBTITLE_CLUSTER_SOURCES: &str = "subtitles.cluster_sources";
    pub const SUBTITLE_BACKFILL: &str = "subtitles.backfill";
    /// Make a chapter thumbnail on request and keep it in the runtime
    /// cache. On by default; off answers the route 404 and extracts nothing.
    pub const CHAPTER_THUMBNAILS: &str = "playback.chapter_thumbnails";
    /// Make scrub preview sets while the node is idle and show them on seek
    /// bars. On by default; off makes none and the manifest says there are
    /// none.
    pub const SCRUB_PREVIEWS: &str = "playback.scrub_previews";
    /// VOD availability kill switch. Absent/on accepts immutable VOD session
    /// creation; `0` refuses it. It never selects the removed live HLS path.
    pub const VOD_PRESENTATION: &str = "playback.vod_presentation";
    /// Temporary availability guard while immutable-VOD prerequisites are
    /// backfilled. Absent/on lets a typed VOD prerequisite refusal use the
    /// retained growing-HLS engine; `0` makes the VOD refusal final again.
    pub const VOD_LIVE_RECOVERY: &str = "playback.vod_live_recovery";
    /// Advertise the additive v1 playback-control endpoint on newly created
    /// HLS sessions. Absent/on advertises it now that every client has a
    /// reporter and prepared-switch adapter; explicit `0` remains an operator
    /// override.
    pub const PLAYBACK_CONTROL_PROTOCOL_V1: &str = "playback.control_protocol_v1";
    /// Start and prime prepared quality successors. Absent/on enables the
    /// shipped transaction; explicit `0` is the live operator override.
    pub const PREPARED_QUALITY_HANDOFF: &str = "playback.prepared_quality_handoff";
    /// Permit automatic hardware-to-software decoder recovery for new
    /// producer attempts. This is an operator switch, not a qualification
    /// request: missing diagnostic contracts are reported as advisory facts
    /// and never override an explicit enable.
    pub const AUTOMATIC_DECODER_RECOVERY: &str = "playback.automatic_decoder_recovery";
    /// Use this worker's compatible Mac SDR/HDR10 processing for new plans.
    /// Missing is off. Runtime observations are advisory and never rewrite
    /// the saved choice; incompatible inputs retain their existing renderer.
    pub const MACOS_VIDEO_PROCESSING_ENABLED: &str = "playback.macos_video_processing_enabled";
    /// Separate opt-in for negotiated Mac HEVC output. Missing is off;
    /// runtime readiness never refuses or rewrites the saved choice.
    pub const MACOS_HEVC_OUTPUT_ENABLED: &str = "playback.macos_hevc_output_enabled";
    /// Operator override for HEVC copy without configuration/source proof.
    /// Off by default. Readiness is advisory and never prevents saving it.
    pub const HEVC_UNVERIFIED_COPY: &str = "playback.hevc_unverified_copy";
    /// Ask this node to plan into the health-qualified artifact identity, so a
    /// transcode may only be reused when its producer's own receipt says the
    /// decode was clean.
    ///
    /// A request, not a switch. It names a *different content-addressed key
    /// space*, so a node that turned it on without being able to honour it
    /// would rotate its whole transcode cache and then refuse every generation
    /// it produced. The node intersects this with what it has actually
    /// measured — a diagnostic contract covering its own FFmpeg build, and a
    /// decoder inventory that names implementations that contract was
    /// qualified against — and stays unqualified with a stated reason when it
    /// cannot honour the request. Absent or `0` is off.
    pub const DECODER_HEALTH_QUALIFIED_ARTIFACTS: &str =
        "playback.decoder_health_qualified_artifacts";
    /// Serve PGS subtitle tracks through the authenticated `pgs-v1` overlay
    /// API instead of hiding them.
    ///
    /// This was `PLURX_PGS_OVERLAY`, read once at boot. An environment
    /// variable is the wrong place for it twice over: it decides which
    /// subtitle tracks a client is even offered, which is a product question
    /// an operator should be able to see and answer, and it could only be
    /// changed by restarting the daemon with a different compose file. The
    /// setting is the switch now; the old variable is read once at startup to
    /// seed it, so a deployment that had turned it on keeps it on and can
    /// then find it in Settings.
    pub const PGS_OVERLAY: &str = "subtitles.pgs_overlay";
    pub const SHARING_ENABLED: &str = "sharing_enabled";
    /// Whether Plex imports serve (Plex source connector plan §11). An
    /// account link or a Plex import create sets it, the last unlink clears
    /// it, and a restore clears it. It is independent of `sharing_enabled`.
    pub const PLEX_SOURCE_ENABLED: &str = "plex_source_enabled";
    /// Convert a Dolby Vision Profile 7 title to Profile 8.1 so a Dolby Vision
    /// client sees Dolby Vision rather than HDR10.
    ///
    /// This was `PLURX_DV_CONVERT`, and unlike most switches it defaults *on*:
    /// the conversion is plurx's own code, and a Profile 7 title reaching a
    /// Dolby Vision client as HDR10 is the thing it exists to stop. Absent
    /// therefore means on. It is a setting rather than an environment variable
    /// for the same reason as the overlay above: an operator turning off work
    /// their GPU is doing should be able to find the switch, and see it is off.
    pub const DV_CONVERT: &str = "playback.dolby_vision_convert";
    /// Opt-in preference for qualified DV rendering to HDR output. Missing is
    /// off. Saving the preference does not establish a worker capability.
    pub const DV_DISPLAY_TARGET: &str = "playback.dolby_vision_display_target";
    pub const DV_HDR_PROCESSING: &str = "playback.dolby_vision_hdr_processing";
    /// Opt-in preference for qualified FEL reconstruction and P8.1 encoding.
    /// Missing is off; this never overrides the separate DV_CONVERT permission.
    pub const DV_FEL_REENCODE: &str = "playback.dolby_vision_fel_reencode";
    /// F+ curve fits for Profile 7 FEL titles (FEL-RPU-REFIT-BUILD.md), one
    /// switch per `playback_control::ClientPlatform`: whether copy playback
    /// to that platform serves the fitted 8.1 mapping. Missing is off. With
    /// any one on, idle nodes run the `dv_refit` job; copy-path serving
    /// (milestone 4) reads each.
    pub const DV_REFIT_WEB: &str = "playback.dolby_vision_refit_web";
    pub const DV_REFIT_APPLE: &str = "playback.dolby_vision_refit_apple";
    pub const DV_REFIT_ANDROID: &str = "playback.dolby_vision_refit_android";
    pub const DV_REFIT_LINUX: &str = "playback.dolby_vision_refit_linux";
    /// The four, in `ClientPlatform` order (web, apple, android, linux).
    pub const DV_REFIT_PLATFORMS: [&str; 4] = [
        DV_REFIT_WEB,
        DV_REFIT_APPLE,
        DV_REFIT_ANDROID,
        DV_REFIT_LINUX,
    ];
    /// Node-wide byte budget for un-admitted VOD rendition working sets.
    /// Absent takes the built-in default. A parsed zero is refused at the
    /// settings surface: "no working set" and "not configured" are opposite
    /// answers and only the caller knows which one was meant (M3 handoff §6).
    pub const VOD_WORKING_SET_BYTES: &str = "playback.vod_working_set_bytes";
    /// Server ceiling, in seconds, for one blocking VOD segment fetch. The
    /// per-request `block_budget_secs` is clamped to this.
    pub const VOD_BLOCK_BUDGET_SECS: &str = "playback.vod_block_budget_secs";
    /// Hard producer deadline from the first blocked request for a planned
    /// segment until bytes or a typed `producer_failed` answer. Distinct from
    /// the shorter per-request block deadline so clients can retry 503s while
    /// the same bounded production attempt continues.
    pub const VOD_MATERIALIZE_BUDGET_SECS: &str = "playback.vod_materialize_budget_secs";
    /// How many blocked VOD segment GETs this node will hold at once.
    ///
    /// A blocked GET is a parked request holding an admission slot and a
    /// retention pin until its segment lands, so the cap is what stops a seek
    /// storm turning into unbounded parked work. Promised as a setting by the
    /// VOD presentation plan §2.3 and hard-coded until now; the per-session
    /// cap stays fixed because it bounds one viewer rather than the node.
    ///
    /// The right number is a property of the deployment, not of the code: a
    /// node serving a handful of viewers wants far less parked work than one
    /// fronting a household, and an operator watching `pool_full` refusals is
    /// the only one who can tell which they have.
    pub const VOD_BLOCKED_GET_CAP: &str = "playback.vod_blocked_get_cap";
    /// How many transcodes may run on the hardware encoder at once.
    ///
    /// An iGPU has one video-processing block, and two 4K sessions on it do not
    /// run at half speed each — they contend, and both can fall under realtime.
    /// One person's stream becomes two people's stutter. Settable because the
    /// right number is a property of the silicon: a discrete card with two
    /// NVENC chips is not a NUC.
    pub const MAX_HW_SESSIONS: &str = "transcode.max_hw_sessions";
    /// Versioned operator provenance bound to the stored numeric bytes.
    pub const MAX_HW_SESSIONS_PROVENANCE: &str = "transcode.max_hw_sessions.provenance";
    /// Background readers per configured source root, default 2 (1-16).
    /// One additional slot is reserved for live demand. The replicated
    /// writer applies lower limits to new admissions without stopping readers.
    pub const JOB_SOURCE_READERS_PER_ROOT: &str = "jobs.source_readers_per_root";
    /// Per-root override, suffixed with library-id/uppercase-hex-root-path.
    /// An empty value restores the root default.
    pub const JOB_ROOT_SOURCE_READERS_PREFIX: &str = "jobs.root_source_readers.";
    /// Explicit optional aggregate-domain cap (1-16). Empty means unlimited.
    pub const JOB_DOMAIN_SOURCE_READERS_PREFIX: &str = "jobs.domain_source_readers.";
    /// Threads the software-encoder CPU pool may hand out at once. Defaults
    /// to every core but one (plurxd derives it from the machine); an admin
    /// sets it lower on a box whose CPU has other jobs, or higher at their
    /// own risk.
    ///
    /// A dropdown in Playback → Streaming, alongside [`MAX_HW_SESSIONS`]. Note
    /// what a stored `0` means here, because it is not what it looks like:
    /// `SwPool::try_take` grants unconditionally while the pool is empty, so a
    /// zero budget is not a ban but a degradation to one saturating session at
    /// a time. The default is per-node while this key is replicated, so a
    /// write pins one machine's core count on the whole cluster — which is why
    /// the page sends this field only when an operator actually moved it.
    pub const SW_POOL_THREADS: &str = "transcode.software_pool_threads";
    /// Absent legacy provenance never proves an intentional Automatic choice.
    pub const SW_POOL_THREADS_PROVENANCE: &str = "transcode.software_pool_threads.provenance";
    /// Disk the pre-transcode cache may occupy, in gigabytes. `0` turns the
    /// cache off: nothing is produced, and what is already there is evicted.
    ///
    /// A budget rather than a target. The cache is worth exactly what it
    /// saves, and a server that filled its disk to spare a few seconds has
    /// made the trade backwards. Eviction is LRU, so what survives is what
    /// people actually come back to.
    pub const CACHE_MAX_GB: &str = "cache.max_gb";
    /// Developer switch for complete-output preparation queued by a VOD start:
    /// `off` (absent), `copy`, or `copy_and_encoded`. Off is the default — a
    /// single play must not start a whole-title background encode unasked —
    /// and turning it off cancels rows already queued.
    pub const VOD_OUTPUT_PREPARATION: &str = "vod.output_preparation";
    /// Retired switch: rolling retention is always on and nothing reads this
    /// key. Kept only because the revision-1 playback-input triggers
    /// (`playback_input_keys`) name it and are never edited.
    pub const VOD_ROLLING_RETENTION: &str = "vod.rolling_retention";
    /// Last user id inspected by the bounded speculative-candidate fan-out.
    /// The singleton lease makes advancing this replicated cursor race-free.
    pub const CACHE_PRETRANSCODE_USER_CURSOR: &str = "cache.pretranscode_user_cursor";
    /// Master kill switch for app-managed offline packages. Missing means on;
    /// an operator can stop new admission without invalidating local copies.
    pub const OFFLINE_ENABLED: &str = "offline.enabled";
    /// Global and per-user reservations for pinned offline artifacts. These
    /// are separate from the playback cache so a flight queue cannot evict
    /// the bytes an active viewer is reading.
    pub const OFFLINE_MAX_GB: &str = "offline.max_gb";
    pub const OFFLINE_MAX_GB_PER_USER: &str = "offline.max_gb_per_user";
    /// Registry hygiene, not the primary quota (bytes are). Includes failed
    /// rows until their bounded diagnostic retention sweep removes them.
    pub const OFFLINE_MAX_ROWS_PER_USER: &str = "offline.max_rows_per_user";
    /// How often the producer looks for something worth pre-transcoding, in
    /// minutes; "0" is off, and off is the default like every other job — an
    /// upgraded server must not start encoding overnight on its own.
    pub const JOB_CACHE_PRODUCE_MINS: &str = "jobs.cache_produce_mins";
    pub const JOB_LAST_CACHE_PRODUCE: &str = "jobs.last_cache_produce";
    /// Node-local, like the transcode-cleanup stamp: an index lives on the
    /// node that built it, so when it last ran is a fact about that node.
    pub const JOB_LAST_VOD_INDEX: &str = "jobs.last_vod_index";
    /// Shared success stamp for catalog retention, independent of discovery.
    pub const JOB_LAST_FRAGMENT_INDEX_CLEANUP: &str = "jobs.last_fragment_index_cleanup";
    /// Last file examined by this node's bounded VOD index walk. Without a
    /// cursor, one slow or malformed title at the front of a library consumes
    /// every pass and later files can never become playable.
    pub const JOB_VOD_INDEX_CURSOR: &str = "jobs.vod_index_cursor";
    /// Set once the Dolby Vision columns have been filled in from stored probe
    /// JSON for every file that had any. The incremental scanner skips
    /// unchanged files, so without a backfill an existing library would never
    /// gain the columns short of a destructive re-add.
    pub const JOB_DV_BACKFILL_DONE: &str = "jobs.dv_facts_backfilled";
    /// How far this node's Dolby Vision backfill has walked. Node-local, and
    /// strictly-after: a row this pass cannot fix — a Dolby Vision codec tag
    /// whose stored probe has no configuration record — would otherwise sit at
    /// the front of every window forever, hiding every fixable row behind it.
    pub const JOB_DV_BACKFILL_CURSOR: &str = "jobs.dv_facts_backfill_cursor";
    /// Set after every stored probe row has been considered for the additive
    /// sample-entry column. Unknown or malformed labels remain null by design.
    pub const JOB_VIDEO_CODEC_TAG_BACKFILL_DONE: &str = "jobs.video_codec_tag_backfilled";
    /// Node-local strictly-after cursor for the bounded sample-entry walk.
    pub const JOB_VIDEO_CODEC_TAG_BACKFILL_CURSOR: &str = "jobs.video_codec_tag_backfill_cursor";
    /// Set after the bounded stored-probe walk has assigned every probed file
    /// with a `NULL` field order either its reporter token or the explicit
    /// `unknown` value.
    ///
    /// The second pass. The first (`jobs.field_order_backfilled`) stamped
    /// itself done while the scanner still wrote `NULL` for a probe without
    /// the key, so every row scanned after its stamp stayed `NULL`. The parsed
    /// probe now always carries a token, and this pass sweeps those rows. The
    /// first pass's stamp and cursors are left in place, as every superseded
    /// backfill's are: deleting them would only make a not-yet-upgraded node
    /// in a rolling deploy run the first pass again and re-create them.
    pub const JOB_FIELD_ORDER_BACKFILL_DONE: &str = "jobs.field_order_backfilled_v2";
    /// Node-local strictly-after cursor for the field-order backfill.
    pub const JOB_FIELD_ORDER_BACKFILL_CURSOR: &str = "jobs.field_order_backfill_v2_cursor";
    /// Set after the bounded stored-probe walk has given every probed
    /// ISO-BMFF audio stream the sample-entry label its retained document
    /// carries (`AudioStream::sample_entry`). The scanner writes the label
    /// for new and changed files; this covers an unchanged library.
    pub const JOB_AUDIO_SAMPLE_ENTRY_BACKFILL_DONE: &str = "jobs.audio_sample_entry_backfilled";
    /// Node-local strictly-after cursor for the audio sample-entry backfill.
    pub const JOB_AUDIO_SAMPLE_ENTRY_BACKFILL_CURSOR: &str =
        "jobs.audio_sample_entry_backfill_cursor";
    pub const JOB_LUMINANCE_BACKFILL_DONE: &str = "jobs.luminance_backfilled";
    pub const JOB_LUMINANCE_BACKFILL_CURSOR: &str = "jobs.luminance_backfill_cursor";
    /// Set after every HDR row the stored-document backfill left `none` has
    /// been considered for one bounded first-frame read. The walk starts only
    /// after [`JOB_LUMINANCE_BACKFILL_DONE`], so no row that walk classifies
    /// lands behind its cursor. A later rescan can still write `none` under a
    /// passed id, but only after attempting the same frame read itself; such
    /// a row waits for the file's next change.
    pub const JOB_LUMINANCE_FRAME_BACKFILL_DONE: &str = "jobs.luminance_frame_backfilled";
    /// Node-local strictly-after cursor for the first-frame luminance walk.
    pub const JOB_LUMINANCE_FRAME_BACKFILL_CURSOR: &str = "jobs.luminance_frame_backfill_cursor";
    /// The leaf probe pipeline digest (`scan::probe::pipeline_digest`) the
    /// unsignalled-transfer re-probe last completed for. A different digest —
    /// another classification version or another FFprobe build — reruns it.
    pub const JOB_UNSIGNALLED_TRANSFER_BACKFILL_DONE: &str = "jobs.unsignalled_transfer_backfilled";
    /// Node-local `<digest>:<id>` strictly-after cursor for that walk; a
    /// cursor written for another digest restarts at the beginning.
    pub const JOB_UNSIGNALLED_TRANSFER_BACKFILL_CURSOR: &str =
        "jobs.unsignalled_transfer_backfill_cursor";
    /// The leaf probe pipeline digest the HDR10+ first-frame walk last
    /// completed for; the same rerun rule as the unsignalled-transfer walk.
    pub const JOB_HDR10PLUS_FRAME_BACKFILL_DONE: &str = "jobs.hdr10plus_frame_backfilled";
    /// Node-local `<digest>:<id>` strictly-after cursor for that walk.
    pub const JOB_HDR10PLUS_FRAME_BACKFILL_CURSOR: &str = "jobs.hdr10plus_frame_backfill_cursor";
    /// The leaf probe pipeline digest the Dolby Vision packet-sample walk
    /// last completed for; the same rerun rule as the unsignalled-transfer walk.
    pub const JOB_DV_PACKET_SAMPLE_BACKFILL_DONE: &str = "jobs.dv_packet_sample_backfilled";
    /// Node-local `<digest>:<id>` strictly-after cursor for that walk.
    pub const JOB_DV_PACKET_SAMPLE_BACKFILL_CURSOR: &str = "jobs.dv_packet_sample_backfill_cursor";
    /// Per-library permanent Profile 7 conversion policy, encoded as a JSON
    /// object from decimal library id to `off`, `manual`, or `auto`. Missing
    /// libraries are always off: an upgrade must never rewrite media by
    /// surprise.
    pub const LIBRARY_DV_DISK_CONVERT: &str = "library.dv_disk_convert";
    /// Whether a verified source is retained as `<source>.p7.orig`. Missing is
    /// on, because the safe default preserves the operator's original bytes.
    pub const LIBRARY_DV_DISK_KEEP_ORIGINAL: &str = "library.dv_disk_keep_original";
    /// Cluster-wide conversion slots. Missing or invalid is one.
    pub const LIBRARY_DV_DISK_CONVERT_PARALLEL: &str = "library.dv_disk_convert_parallel";
    /// Highest file id examined by this node's bounded queue walk.
    pub const JOB_DV_DISK_CONVERT_CURSOR: &str = "jobs.dv_disk_convert_cursor";
    /// Last auto-enabled library examined by this node. Discovery itself is
    /// cluster-leased, but the cursor keeps a repeatedly busy library from
    /// hiding later libraries when each tick admits only one bounded batch.
    pub const JOB_DV_DISK_AUTO_LIBRARY_CURSOR: &str = "jobs.dv_disk_auto_library_cursor";
}

#[async_trait]
pub trait SettingsStore: Send + Sync + 'static {
    /// Cheap liveness probe of the backing storage (drives `/readyz`).
    async fn ping(&self) -> Result<(), StoreError>;
    async fn get_setting(&self, key: &str) -> Result<Option<String>, StoreError>;

    /// Atomically seed an absent setting and return the durable winner.
    async fn get_or_init_setting(&self, key: &str, seed: &str) -> Result<String, StoreError>;
    /// Read two related settings from one database snapshot.
    async fn get_setting_pair(
        &self,
        first: &str,
        second: &str,
    ) -> Result<(Option<String>, Option<String>), StoreError>;
    /// Read at most 32 named settings from one snapshot. Missing keys are absent.
    async fn get_settings(&self, keys: &[&str]) -> Result<BTreeMap<String, String>, StoreError>;
    /// Read the complete settings table from one database snapshot.
    ///
    /// Administrative views render many independent settings at once. A
    /// single snapshot keeps those values mutually consistent and, on a
    /// replicated backend, avoids paying one linearizable read per field.
    async fn settings_snapshot(&self) -> Result<BTreeMap<String, String>, StoreError>;
    /// Exact revision and four stored capacity keys from one snapshot. None
    /// means absent/partial/unknown schema: no adaptive typed write is allowed.
    async fn resource_capacity_snapshot(
        &self,
    ) -> Result<Option<crate::resource_settings::CapacitySnapshot>, StoreError>;
    /// Atomic operator mode/limit update. Every legacy numeric writer changes
    /// this revision too, including a same-value UPSERT. False is a stale form,
    /// not success; no key is written on that path.
    async fn put_resource_capacity(
        &self,
        update: &crate::resource_settings::CapacityUpdate,
    ) -> Result<bool, StoreError>;
    /// One setting as this node's own replica holds it, read without
    /// consensus and without a leader round trip.
    ///
    /// A hint and never an authorization: a follower may not have applied a
    /// recent save yet. It tells an idle reader whether a consistent read is
    /// owed at all; the consistent read stays the only thing that decides.
    async fn local_setting_hint(&self, key: &str) -> Result<Option<String>, StoreError>;
    /// Every setting whose key starts with `prefix`, from one snapshot: a
    /// family of records kept as settings, read without the whole table.
    async fn settings_with_prefix(
        &self,
        prefix: &str,
    ) -> Result<BTreeMap<String, String>, StoreError>;
    /// Remove at most 32 named settings in one statement. Absent keys are
    /// already removed.
    async fn delete_settings(&self, keys: &[&str]) -> Result<(), StoreError>;
    async fn put_setting(&self, key: &str, value: &str) -> Result<(), StoreError>;
    /// Insert an immutable setting value. Returns false when the key already
    /// exists and leaves the first committed value unchanged.
    async fn put_setting_if_absent(&self, key: &str, value: &str) -> Result<bool, StoreError>;
    /// Insert an immutable setting only while the named provider-repair claim
    /// is still current in the same replicated transaction.
    async fn put_setting_if_absent_if_artwork_repair_current(
        &self,
        key: &str,
        value: &str,
        expected_item_id: i64,
        fence: &ArtworkRepairFence,
    ) -> Result<bool, StoreError>;
    /// Remove immutable Curator origin records for one artwork generation,
    /// but only when no catalogue row references that filename in the same
    /// transaction. This bounds replicated history after orphan collection.
    async fn prune_unreferenced_book_cover_origins(
        &self,
        filename: &str,
    ) -> Result<usize, StoreError>;
    /// Atomically publish a related group of settings.
    ///
    /// Callers use this when one key activates the meaning of another. A
    /// partial write must never leave a durable configuration that no request
    /// actually submitted.
    async fn put_settings(&self, values: &[(&str, &str)]) -> Result<(), StoreError>;
    /// Change token expiry policy while the caller holds the exact
    /// all-member cache-revocation claim. Generic local backends have no peer
    /// writer; replicated backends must override and validate the live claim.
    async fn put_auth_token_policy(
        &self,
        values: &[(&str, &str)],
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError> {
        if values.iter().any(|(key, _)| {
            !matches!(
                *key,
                keys::AUTH_TOKEN_EXPIRY_ENABLED
                    | keys::AUTH_TOKEN_IDLE_DAYS
                    | keys::AUTH_TOKEN_EXPIRY_SINCE
            )
        }) {
            return Err(StoreError::Database("invalid token policy key".to_owned()));
        }
        if claim.is_some() {
            return Err(StoreError::Database(
                "backend cannot verify token policy claim".to_owned(),
            ));
        }
        self.put_settings(values).await?;
        Ok(true)
    }

    /// Atomically replace a related settings tuple only while its generation
    /// still equals `expected_generation`. `values` must include
    /// `generation_key` set to exactly expected + 1. A false result is a
    /// normal concurrent-writer conflict and leaves every value unchanged.
    async fn put_settings_if_generation(
        &self,
        generation_key: &str,
        expected_generation: i64,
        values: &[(&str, &str)],
    ) -> Result<bool, StoreError>;
    /// The stable unique id of this logical server.
    async fn instance_id(&self) -> Result<String, StoreError>;
}

pub(crate) fn selected_settings_json(keys: &[&str]) -> Result<String, StoreError> {
    if keys.len() > 32 || keys.iter().any(|key| key.is_empty() || key.len() > 256) {
        return Err(StoreError::Task(
            "settings read requires at most 32 nonempty bounded keys".into(),
        ));
    }
    serde_json::to_string(keys).map_err(|error| StoreError::Task(error.to_string()))
}

/// How many settings keys one planning snapshot may carry. The create reads
/// every planning input in that one statement (playback-start D3b), which
/// outgrew the keyed read's 32; the bound is still a bound.
pub const PLANNING_SNAPSHOT_KEYS_MAX: usize = 64;

/// [`selected_settings_json`] for the planning snapshot's own bound.
pub(crate) fn selected_planning_keys_json(keys: &[&str]) -> Result<String, StoreError> {
    if keys.len() > PLANNING_SNAPSHOT_KEYS_MAX
        || keys.iter().any(|key| key.is_empty() || key.len() > 256)
    {
        return Err(StoreError::Task(format!(
            "a planning snapshot requires at most {PLANNING_SNAPSHOT_KEYS_MAX} nonempty bounded keys"
        )));
    }
    serde_json::to_string(keys).map_err(|error| StoreError::Task(error.to_string()))
}

pub(crate) fn validate_generated_settings(
    generation_key: &str,
    expected_generation: i64,
    values: &[(&str, &str)],
) -> Result<(), StoreError> {
    crate::resource_settings::validate_legacy_keys(
        std::iter::once(generation_key).chain(values.iter().map(|(key, _)| *key)),
    )?;
    let next = expected_generation
        .checked_add(1)
        .ok_or_else(|| StoreError::Database("settings generation exhausted".to_owned()))?;
    let matches = values
        .iter()
        .filter(|(key, value)| *key == generation_key && value.parse::<i64>().ok() == Some(next))
        .count();
    let unique = values
        .iter()
        .map(|(key, _)| *key)
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        == values.len();
    if expected_generation < 0 || matches != 1 || !unique {
        return Err(StoreError::Database(
            "generated settings require unique keys and exactly the next generation".to_owned(),
        ));
    }
    Ok(())
}

#[async_trait]
pub trait UserStore: Send + Sync + 'static {
    async fn count_users(&self) -> Result<i64, StoreError>;
    async fn create_user(
        &self,
        username: &str,
        password_hash: &str,
        is_admin: bool,
    ) -> Result<User, StoreError>;
    async fn get_user(&self, id: i64) -> Result<Option<User>, StoreError>;
    /// Authority existence check without materializing the principal record.
    async fn user_exists(&self, id: i64) -> Result<bool, StoreError>;
    async fn get_user_by_username(&self, username: &str) -> Result<Option<User>, StoreError>;
    async fn list_users(&self) -> Result<Vec<User>, StoreError>;
    /// Deterministic bounded page for background fan-out. Interactive admin
    /// lists keep using `list_users`; schedulers must not allocate every user
    /// merely to inspect a small prediction rail.
    async fn list_users_page(&self, after_id: i64, limit: i64) -> Result<Vec<User>, StoreError>;
    async fn delete_user(&self, id: i64) -> Result<bool, StoreError>;
    /// Delete a user only when doing so leaves at least one administrator.
    /// The predicate and delete must be one Store mutation so concurrent admin
    /// requests cannot both pass a separate count preflight.
    async fn delete_user_preserving_admin(
        &self,
        id: i64,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError>;
    /// Whether a server still runs or has yet to release an adaptive playback
    /// of this account. Such an account is not deleted.
    async fn user_has_open_adaptive_playback(&self, id: i64) -> Result<bool, StoreError>;
    async fn count_admins(&self) -> Result<i64, StoreError>;
    /// Replace a user's password hash. Callers should also revoke the user's
    /// tokens so old sessions die with the old password.
    async fn set_password(&self, id: i64, password_hash: &str) -> Result<bool, StoreError>;
    /// Atomically replace a password and revoke every existing login token.
    async fn reset_password_and_revoke_tokens(
        &self,
        id: i64,
        password_hash: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError>;
    /// Atomically grant administrator status, replace the password, and revoke
    /// every existing token. A failed combined update must never leave an old
    /// session newly authorized as an administrator.
    async fn promote_user_and_reset_password(
        &self,
        id: i64,
        password_hash: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError>;
    async fn set_admin(&self, id: i64, is_admin: bool) -> Result<bool, StoreError>;
    /// Revoke admin status only when another administrator exists in the same
    /// Store mutation.
    async fn demote_user_preserving_admin(
        &self,
        id: i64,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError>;
    /// Revoke every login token for one user; returns how many were dropped.
    async fn delete_tokens_for_user(&self, user_id: i64) -> Result<u64, StoreError>;

    /// Register a login token. Only the SHA-256 hash of the token is stored.
    async fn create_token(
        &self,
        token_hash: &str,
        user_id: i64,
        device: Option<&str>,
    ) -> Result<(), StoreError>;
    /// Register a login token only if the user's password is still the exact
    /// version the caller authenticated. This closes the interval in which a
    /// concurrent reset could otherwise finish before token insertion.
    async fn create_token_if_password_matches(
        &self,
        token_hash: &str,
        user_id: i64,
        device: Option<&str>,
        expected_password_hash: &str,
    ) -> Result<bool, StoreError>;
    /// Resolve a token hash under the server's sign-in expiry policy, read in
    /// the same snapshot as the token row. A live token's coalesced
    /// `last_seen_at` is refreshed exactly as before; an expired one is
    /// reported and left untouched.
    async fn authenticate_token(
        &self,
        token_hash: &str,
    ) -> Result<TokenAuthentication, StoreError> {
        self.authenticate_token_for(token_hash, TokenAudience::Native)
            .await
    }
    /// As [`authenticate_token`](Self::authenticate_token), for one audience:
    /// a token of the other audience is `Unknown`.
    async fn authenticate_token_for(
        &self,
        token_hash: &str,
        audience: TokenAudience,
    ) -> Result<TokenAuthentication, StoreError>;
    /// An optional reusable witness from the same authoritative token/policy
    /// snapshot. A generic Store implementation remains correct and uncached.
    async fn authenticate_token_proof_for(
        &self,
        token_hash: &str,
        audience: TokenAudience,
    ) -> Result<TokenAuthenticationProof, StoreError> {
        Ok(TokenAuthenticationProof::uncached(
            self.authenticate_token_for(token_hash, audience).await?,
        ))
    }

    /// Resolve a token hash to its user (touching `last_seen_at`). An expired
    /// token resolves to nobody, so every caller that predates expiry — the
    /// Plex facade, recovery reads — honours the policy without knowing it.
    async fn user_for_token(&self, token_hash: &str) -> Result<Option<User>, StoreError> {
        Ok(match self.authenticate_token(token_hash).await? {
            TokenAuthentication::Authenticated(user) => Some(user),
            TokenAuthentication::Expired { .. } | TokenAuthentication::Unknown => None,
        })
    }
    async fn delete_token(&self, token_hash: &str) -> Result<bool, StoreError>;
    /// Delete a login token only while the exact clustered cache-revocation
    /// exclusion claim is still live. Standalone SQLite passes no claim.
    async fn delete_token_with_cache_admin_claim(
        &self,
        token_hash: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError>;
    /// List a bounded, oldest-first inventory without exposing full token
    /// digests to the HTTP layer.
    async fn list_tokens_for_user(&self, user_id: i64) -> Result<Vec<TokenSummary>, StoreError>;
    /// Keep the playback capability document a native login token's device
    /// just sent (Curator ADR 0031 §5), as that token's record. Compared
    /// against this node's copy first and written only when it differs, so an
    /// ordinary Play is not a replicated write. Returns whether it wrote. A
    /// token that is unknown or a Jellyfin compatibility login records
    /// nothing. The record is removed with its token
    /// ([`playback_device_caps`]).
    async fn put_device_caps(
        &self,
        token_hash: &str,
        caps: &str,
        now: i64,
    ) -> Result<bool, StoreError>;
    /// One account's recorded devices whose sign-in is still live (present
    /// and not idle-expired), most recently used first, at most
    /// [`TOKEN_SUMMARY_MAX`]. A local read: a presentation answer.
    async fn device_caps_for_user(
        &self,
        user_id: i64,
    ) -> Result<Vec<PlaybackDeviceCaps>, StoreError>;
    /// Every account's live recorded devices, most recently used first, at
    /// most [`playback_device_caps::DEVICE_CAPS_LIST_MAX`].
    async fn device_caps_for_all_users(&self) -> Result<Vec<PlaybackDeviceCaps>, StoreError>;
    /// Delete exactly one token selected by an eight-hex prefix. Ambiguous
    /// prefixes are never accepted, and clustered writes retain the exact
    /// cache-admin mutation claim.
    async fn delete_token_by_prefix_for_user(
        &self,
        user_id: i64,
        prefix: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<DeleteTokenByPrefixOutcome, StoreError>;
}

#[async_trait]
pub trait LibraryStore: Send + Sync + 'static {
    async fn create_library(&self, library: &NewLibrary) -> Result<Library, StoreError>;
    /// Create a library with its automatic scan interval (minutes; `0` = off)
    /// in the same write, so a new library can never be left at the column
    /// default by a failure between two writes. [`Self::create_library`]
    /// keeps the column default, `0`.
    async fn create_library_with_scan_interval(
        &self,
        library: &NewLibrary,
        scan_interval_mins: i64,
    ) -> Result<Library, StoreError>;
    async fn update_library(
        &self,
        id: i64,
        library: &NewLibrary,
    ) -> Result<Option<Library>, StoreError>;
    async fn delete_library(&self, id: i64) -> Result<bool, StoreError>;
    /// Set the automatic scan/refresh intervals (minutes; `0` = off). Separate
    /// from `update_library` because the schedule is not part of a library's
    /// identity — the settings UI edits one without touching the other, and a
    /// path edit must never silently reset a schedule.
    async fn set_library_schedule(
        &self,
        id: i64,
        scan_interval_mins: i64,
        refresh_interval_mins: i64,
    ) -> Result<Option<Library>, StoreError>;
    /// Stamp a completed run. `refreshed` also stamps the refresh clock, since
    /// a refresh does everything a scan does.
    async fn mark_library_scanned(&self, id: i64, refreshed: bool) -> Result<(), StoreError>;
    async fn get_library(&self, id: i64) -> Result<Option<Library>, StoreError>;
    async fn list_libraries(&self) -> Result<Vec<Library>, StoreError>;
}

#[async_trait]
pub trait LibraryChannelStore: Send + Sync + 'static {
    async fn subject_job(
        &self,
        query: crate::channel_subjects::JobQuery,
    ) -> Result<Option<crate::channel_subjects::SubjectJob>, StoreError>;
    async fn subject_write(
        &self,
        write: crate::channel_subjects::JobWrite,
    ) -> Result<bool, StoreError>;
    async fn subject_decisions(
        &self,
        owner: i64,
        subject: &str,
        profile: &str,
        ids: &[(i64, String)],
    ) -> Result<Vec<crate::channel_subjects::CachedDecision>, StoreError>;

    async fn list_library_channels(
        &self,
        actor_user_id: i64,
        actor_is_admin: bool,
        management: bool,
        after_id: Option<&str>,
        limit: i64,
    ) -> Result<Vec<crate::library_channels::LibraryChannel>, StoreError>;

    async fn get_library_channel(
        &self,
        actor_user_id: i64,
        actor_is_admin: bool,
        channel_id: &str,
    ) -> Result<Option<crate::library_channels::LibraryChannel>, StoreError>;

    async fn create_library_channel(
        &self,
        actor_is_admin: bool,
        channel: &crate::library_channels::NewLibraryChannel,
    ) -> Result<
        crate::library_channels::ChannelMutation<crate::library_channels::LibraryChannel>,
        StoreError,
    >;

    async fn update_library_channel(
        &self,
        update: &crate::library_channels::LibraryChannelUpdate,
    ) -> Result<
        crate::library_channels::ChannelMutation<crate::library_channels::LibraryChannel>,
        StoreError,
    >;

    async fn delete_library_channel(
        &self,
        deletion: &crate::library_channels::LibraryChannelDelete,
    ) -> Result<crate::library_channels::ChannelMutation<()>, StoreError>;

    async fn set_library_channel_favourite(
        &self,
        user_id: i64,
        channel_id: &str,
        favourite: bool,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    /// Read one bounded, coherent catalogue selection snapshot. Implementations
    /// execute the item/file/ancestry projection as a single database query so
    /// a channel build cannot combine pages from different catalogue states.
    async fn library_channel_catalog_snapshot(
        &self,
        limit: i64,
    ) -> Result<Vec<crate::library_channels::ChannelCandidate>, StoreError>;

    async fn list_library_channel_refresh_candidates(
        &self,
        after_id: Option<&str>,
        limit: i64,
        now_ms: i64,
    ) -> Result<Vec<crate::library_channels::LibraryChannel>, StoreError>;

    async fn prune_library_channel_state(&self, now_ms: i64, limit: i64)
        -> Result<i64, StoreError>;

    async fn claim_library_channel_build(
        &self,
        claim: &crate::library_channels::LibraryChannelBuildClaim,
    ) -> Result<crate::library_channels::ChannelBuildMutation, StoreError>;

    async fn renew_library_channel_build(
        &self,
        channel_id: &str,
        generation_id: &str,
        claim_id: &str,
        now_ms: i64,
        expires_at_ms: i64,
    ) -> Result<crate::library_channels::ChannelBuildMutation, StoreError>;

    async fn stage_library_channel_entries(
        &self,
        channel_id: &str,
        generation_id: &str,
        claim_id: &str,
        entries: &[crate::library_channels::ChannelGenerationEntry],
        now_ms: i64,
    ) -> Result<crate::library_channels::ChannelBuildMutation, StoreError>;

    async fn publish_library_channel_generation(
        &self,
        publication: &crate::library_channels::LibraryChannelPublication,
    ) -> Result<crate::library_channels::ChannelBuildMutation, StoreError>;

    async fn fail_library_channel_build(
        &self,
        failure: &crate::library_channels::LibraryChannelBuildFailure,
    ) -> Result<crate::library_channels::ChannelBuildMutation, StoreError>;

    async fn complete_library_channel_build_without_publication(
        &self,
        channel_id: &str,
        expected_revision: i64,
        candidate_count: i64,
        automatic: bool,
        now_ms: i64,
    ) -> Result<crate::library_channels::ChannelBuildMutation, StoreError>;

    async fn read_library_channel_generation(
        &self,
        actor_user_id: i64,
        actor_is_admin: bool,
        channel_id: &str,
        generation_id: &str,
    ) -> Result<Option<crate::library_channels::LibraryChannelGeneration>, StoreError>;
}

// Both backends inspect latent and active capture commitments in one snapshot.
// Unknown states and unknown rule enablement conservatively withhold a trial.
const DVR_TRIAL_OBLIGATIONS_CLEAR_SQL: &str = "SELECT NOT (
    EXISTS(SELECT 1 FROM dvr_recordings WHERE state IS NULL OR state NOT IN
        ('done','partial','failed','missed','cancelled','deleted'))
    OR EXISTS(SELECT 1 FROM dvr_rules WHERE enabled IS NULL OR enabled != 0)
) AS count";

/// Recording rules, the airings they and people schedule, and reminders.
///
/// Three habits run through every method here, and each one exists because of
/// a way the obvious alternative fails:
///
/// - **Inserting an airing never updates one.** `insert_dvr_airing_if_absent`
///   reports what it found instead, so a rule that keeps matching an airing
///   the viewer skipped cannot resurrect it fifteen seconds later.
/// - **Writes that the owner loop makes are conditional on the state they
///   expect and on the tuner generation they were planned under.** A settings
///   change mid-tick must land no rows from the configuration it replaced.
/// - **Column sets do not overlap.** Progress touches two columns, a stop
///   request touches two others, and a state transition touches neither set —
///   so a 30-second progress write racing a viewer's Stop cannot erase it.
#[async_trait]
pub trait DvrStore: Send + Sync + 'static {
    /// Local capture commits use the serving daemon's protected entry path.
    /// The backend must separately grant exclusive authority for a trial.
    #[cfg(target_os = "linux")]
    fn has_local_dvr_commit_authority(&self) -> bool {
        false
    }

    /// Prove the absence of capture obligations while owning the backend's
    /// relevant writer boundary. The caller retains this through trial close
    /// and rechecks its local capture epoch before entering physical work.
    #[cfg(target_os = "linux")]
    async fn local_dvr_trial_exclusion(
        &self,
        _deadline: tokio::time::Instant,
    ) -> Result<Option<DvrTrialExclusion>, StoreError> {
        Ok(None)
    }

    /// A local applied observer for a committed multi-voter deployment.
    /// The original attempt must also obtain the durable trial hold.
    #[cfg(target_os = "linux")]
    fn cluster_dvr_trial_observer(&self) -> Option<DvrTrialExclusion> {
        None
    }

    async fn list_dvr_rules(&self) -> Result<Vec<crate::dvr::DvrRule>, StoreError>;

    async fn get_dvr_rule(&self, id: &str) -> Result<Option<crate::dvr::DvrRule>, StoreError>;

    /// Upsert by id. Refuses past `DVR_RULES_MAX`, reported as `false`.
    async fn put_dvr_rule(&self, rule: &crate::dvr::DvrRule) -> Result<bool, StoreError>;

    async fn delete_dvr_rule(&self, id: &str) -> Result<bool, StoreError>;

    /// Renumber every rule into the given order. A total order is what makes
    /// the scheduler's tuner allocation deterministic across voters.
    async fn reorder_dvr_rules(
        &self,
        ids_in_priority_order: &[String],
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    /// Materialise one airing if `(channel_id, airing_start)` is not already
    /// spoken for. Never updates: the existing row's state comes back instead.
    async fn insert_dvr_airing_if_absent(
        &self,
        row: &crate::dvr::DvrRecording,
    ) -> Result<crate::dvr::DvrInsertOutcome, StoreError>;

    /// Event-aware form of [`Self::insert_dvr_airing_if_absent`]. The event is
    /// appended only when this transaction inserts the airing.
    async fn insert_dvr_airing_with_event(
        &self,
        row: &crate::dvr::DvrRecording,
        event: &crate::dvr::DvrEventInput,
    ) -> Result<crate::dvr::DvrInsertOutcome, StoreError>;

    async fn get_dvr_recording(
        &self,
        id: &str,
    ) -> Result<Option<crate::dvr::DvrRecording>, StoreError>;

    /// The row that owns this airing, by the identity the unique index keeps.
    ///
    /// Needed because "one airing is one row" is only useful if the row can be
    /// found that way. Scanning a page of the list instead would answer "no
    /// such airing" the moment a server holds more recordings than a page.
    async fn get_dvr_recording_for_airing(
        &self,
        channel_id: &str,
        airing_start: i64,
    ) -> Result<Option<crate::dvr::DvrRecording>, StoreError>;

    /// One page, newest airing first.
    ///
    /// `after` is the cursor a previous page's last row produced
    /// ([`crate::dvr::recording_cursor`]) — `(airing_start, id)`, not an id
    /// alone, because ordering by a v4 UUID would hand a viewer an arbitrary
    /// hundred of their recordings and call it their library.
    async fn list_dvr_recordings(
        &self,
        filter: &crate::dvr::DvrRecordingFilter,
        after: Option<&str>,
        limit: i64,
    ) -> Result<Vec<crate::dvr::DvrRecording>, StoreError>;

    /// Every row in one of these states, ordered by `capture_start`. What the
    /// owner loop reads at the top of a tick.
    async fn list_dvr_recordings_in(
        &self,
        states: &[crate::dvr::DvrState],
    ) -> Result<Vec<crate::dvr::DvrRecording>, StoreError>;

    /// The bounded durable half of the foreground overview: rows that should
    /// already be capturing, their exact total, and the next future start.
    async fn dvr_overview_rows(
        &self,
        now_s: i64,
        limit: i64,
    ) -> Result<(Vec<crate::dvr::DvrRecording>, i64, Option<i64>), StoreError>;

    /// One ascending, bounded schedule window plus its exact conflict total.
    async fn list_dvr_schedule_window(
        &self,
        states: &[crate::dvr::DvrState],
        from_s: i64,
        to_s: i64,
        channel_ids: &[String],
        after: Option<(i64, &str)>,
        limit: i64,
    ) -> Result<(Vec<crate::dvr::DvrRecording>, i64), StoreError>;

    /// Applies only when the row is in one of `from` and, when
    /// `fence_generation` is given, the tuner configuration is still at that
    /// generation. Returns `false` otherwise, having written nothing.
    async fn transition_dvr_recording(
        &self,
        transition: &crate::dvr::DvrTransition<'_>,
    ) -> Result<bool, StoreError>;

    /// After physical deletion succeeds, atomically remove this deleted
    /// recording's catalog file and empty item, then clear its catalog links.
    /// Also repairs older purged rows whose path is already NULL. This is an
    /// explicit DVR deletion, independent of the scanner's missing-file budget.
    async fn purge_dvr_recording_catalog(&self, id: &str) -> Result<(), StoreError>;

    /// Apply a conditional transition and allocate its event sequence in one
    /// transaction. A rejected transition writes no event.
    async fn transition_dvr_recording_with_event(
        &self,
        transition: &crate::dvr::DvrTransition<'_>,
        event: &crate::dvr::DvrEventInput,
    ) -> Result<bool, StoreError>;

    /// Writes `bytes` and `last_progress_ms`, and nothing else, ever.
    async fn progress_dvr_recording(
        &self,
        id: &str,
        bytes: i64,
        at_ms: i64,
    ) -> Result<(), StoreError>;

    /// Record a viewer's Stop. Succeeds once on a `recording` row and is
    /// idempotent thereafter; the owner's next tick consumes it. Returns the
    /// row as it now stands, or `None` when there is no such recording.
    async fn request_dvr_stop(
        &self,
        id: &str,
        at_ms: i64,
        by_user: i64,
    ) -> Result<Option<crate::dvr::DvrRecording>, StoreError>;

    async fn request_dvr_stop_with_event(
        &self,
        id: &str,
        at_ms: i64,
        by_user: i64,
        event: &crate::dvr::DvrEventInput,
    ) -> Result<Option<crate::dvr::DvrRecording>, StoreError>;

    /// Re-point pending rule rows at the rule that now owns them.
    async fn repoint_dvr_rule_rows(
        &self,
        changes: &[(String, Option<String>)],
        now_ms: i64,
    ) -> Result<(), StoreError>;

    /// What the scan writes back once a finished capture is in the library.
    async fn link_dvr_recording_media(
        &self,
        recording_id: &str,
        item_id: i64,
        file_id: i64,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    async fn link_dvr_recording_media_with_event(
        &self,
        recording_id: &str,
        item_id: i64,
        file_id: i64,
        now_ms: i64,
        event: &crate::dvr::DvrEventInput,
    ) -> Result<bool, StoreError>;

    /// Append an owner observation once. The attempt and current owner are
    /// checked in the same transaction so an abandoned worker cannot publish.
    async fn append_dvr_observation_event(
        &self,
        recording_id: &str,
        owner_node_id: &str,
        attempt: i64,
        event: &crate::dvr::DvrEventInput,
    ) -> Result<bool, StoreError>;

    /// Record that an owner recovered a capture without its prior worker.
    /// The owner/attempt predicate prevents a stale process from degrading a
    /// newer attempt's provenance.
    async fn mark_dvr_history_gap(
        &self,
        recording_id: &str,
        owner_node_id: &str,
        attempt: i64,
    ) -> Result<bool, StoreError>;

    async fn list_dvr_events(
        &self,
        recording_id: &str,
        before: Option<i64>,
        after: Option<i64>,
        limit: i64,
    ) -> Result<crate::dvr::DvrEventPage, StoreError>;

    /// Advance one user's review position. A zero sequence may create the
    /// supplied explicit legacy baseline for a pre-ledger terminal outcome.
    async fn acknowledge_dvr_attention(
        &self,
        recording_id: &str,
        user_id: i64,
        through_sequence: i64,
        acknowledged_at_ms: i64,
        legacy_baseline: &crate::dvr::DvrEventInput,
    ) -> Result<Option<i64>, StoreError>;

    async fn list_dvr_attention(
        &self,
        user_id: i64,
        section: crate::dvr::DvrAttentionSection,
        after: Option<(i64, &str)>,
        upper: Option<(i64, &str)>,
        limit: i64,
    ) -> Result<(Vec<crate::dvr::DvrAttentionRow>, i64), StoreError>;

    /// Delete at most `limit` oldest rows outside the age/server ceilings.
    async fn prune_dvr_events(&self, cutoff_ms: i64, limit: i64) -> Result<i64, StoreError>;

    async fn list_dvr_reminders(
        &self,
        user_id: i64,
        state: Option<crate::dvr::DvrReminderState>,
    ) -> Result<Vec<crate::dvr::DvrReminder>, StoreError>;

    /// Every reminder in this state across all users. The owner loop's read.
    async fn list_dvr_reminders_in(
        &self,
        state: crate::dvr::DvrReminderState,
    ) -> Result<Vec<crate::dvr::DvrReminder>, StoreError>;

    /// Upsert by id. Refuses past `DVR_REMINDERS_PER_USER_MAX`.
    async fn put_dvr_reminder(
        &self,
        reminder: &crate::dvr::DvrReminder,
    ) -> Result<bool, StoreError>;

    async fn delete_dvr_reminder(&self, user_id: i64, id: &str) -> Result<bool, StoreError>;

    /// Move `armed` reminders whose lead time has arrived to `fired`, and
    /// started ones to `expired`, returning the rows that fired.
    async fn transition_dvr_reminders(
        &self,
        now_seconds: i64,
        now_ms: i64,
    ) -> Result<Vec<crate::dvr::DvrReminder>, StoreError>;

    async fn set_dvr_reminder_state(
        &self,
        user_id: Option<i64>,
        id: &str,
        from: crate::dvr::DvrReminderState,
        to: crate::dvr::DvrReminderState,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait MediaStore: Send + Sync + 'static {
    /// One bounded catalogue snapshot for deterministic duplicate-show repair.
    /// Implementations must return complete rows or an explicit size error;
    /// they must never silently truncate.
    async fn identity_repair_snapshot(
        &self,
        library_id: i64,
        show_ids: &[i64],
    ) -> Result<IdentityRepairSnapshot, StoreError>;
    /// Every show in a library with its episode files, for
    /// [`find_duplicate_shows`]. Advisory: a repair preview re-reads the rows.
    async fn show_identity_evidence(
        &self,
        library_id: i64,
    ) -> Result<ShowIdentityEvidence, StoreError>;
    /// The item carrying these external ids, across every library.
    ///
    /// For resolving something another application named. Matching on ids and
    /// never on titles is the rule this whole integration is built on — an
    /// application guessing which item you meant is the failure it exists to
    /// remove, and a title match here would reintroduce it from the other
    /// side.
    ///
    /// `kind` is required rather than inferred: a film and a show can hold the
    /// same TMDB id, because the two id spaces are separate.
    async fn item_by_external_id(
        &self,
        kind: ItemKind,
        tmdb_id: Option<i64>,
        imdb_id: Option<&str>,
    ) -> Result<Option<Item>, StoreError>;

    // --- item placement (scanner) ---
    async fn find_movie(
        &self,
        library_id: i64,
        title: &str,
        year: Option<i32>,
    ) -> Result<Option<Item>, StoreError>;
    async fn find_movies_by_directory(
        &self,
        library_id: i64,
        directory: &str,
    ) -> Result<Vec<Item>, StoreError>;
    /// The offloaded movie of this library carrying these external ids, for
    /// placing files that come back after Get it back. Ids only, never a
    /// title: a re-acquired title must not become a duplicate when its
    /// release name differs from the library title (`Tar` / `Tár`).
    async fn find_offloaded_movie(
        &self,
        library_id: i64,
        tmdb_id: Option<i64>,
        imdb_id: Option<&str>,
    ) -> Result<Option<Item>, StoreError>;
    /// The offloaded episode of the show with this TMDB id, by season and
    /// episode number.
    async fn find_offloaded_episode(
        &self,
        library_id: i64,
        series_tmdb_id: i64,
        season_number: i32,
        episode_number: i32,
    ) -> Result<Option<Item>, StoreError>;
    /// How many offloaded leaves sit under each container, of how many in
    /// all (the item itself counts when it is a leaf). A container with none
    /// offloaded is absent.
    async fn offloaded_leaf_counts(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, crate::domain::LeafOffload>, StoreError>;
    async fn find_book(
        &self,
        library_id: i64,
        kind: ItemKind,
        title: &str,
        year: Option<i32>,
        identity_path: Option<&str>,
    ) -> Result<Option<Item>, StoreError>;
    async fn find_show(
        &self,
        library_id: i64,
        title: &str,
        year: Option<i32>,
    ) -> Result<Option<Item>, StoreError>;
    /// Resolve up to two owners in this library. Two mean the identity is
    /// ambiguous. A series ID takes precedence over display title and year.
    async fn scan_show_candidates(
        &self,
        library_id: i64,
        title: &str,
        year: Option<i32>,
        series_tmdb: Option<i64>,
    ) -> Result<Vec<Item>, StoreError>;
    /// Directory candidates ordered with an owner of `season_number` first,
    /// then by `(added_at, id)`. Carrying the incoming season into this query
    /// avoids one catalogue round trip per duplicate show.
    async fn find_shows_by_directory(
        &self,
        library_id: i64,
        directory: &str,
        season_number: i32,
        declared_flat: bool,
    ) -> Result<Vec<Item>, StoreError>;
    async fn find_season(
        &self,
        show_id: i64,
        season_number: i32,
    ) -> Result<Option<Item>, StoreError>;
    async fn find_episode(
        &self,
        season_id: i64,
        episode_number: i32,
    ) -> Result<Option<Item>, StoreError>;
    /// Find a child by (library, parent, kind, title) — how the home
    /// scanner's mirrored folder tree keeps its identity. `parent_id: None`
    /// matches items directly under a library root.
    async fn find_child_item(
        &self,
        library_id: i64,
        parent_id: Option<i64>,
        kind: ItemKind,
        title: &str,
    ) -> Result<Option<Item>, StoreError>;
    async fn insert_item(&self, item: &NewItem) -> Result<i64, StoreError>;

    // --- browse ---
    async fn get_item(&self, id: i64) -> Result<Option<Item>, StoreError>;
    /// Titles for a bounded set of item ids in one storage operation.
    /// Activity snapshots use this instead of issuing one authority read per
    /// viewer while building a response with a shorter transport deadline.
    async fn item_titles(&self, ids: &[i64]) -> Result<BTreeMap<i64, String>, StoreError>;
    async fn get_item_children(&self, parent_id: i64) -> Result<Vec<Item>, StoreError>;
    /// Every item that names at least one materialized artwork file.
    ///
    /// Cluster voters use this as a reconciliation inventory: item rows are
    /// replicated, while the bytes named by `poster_path`, `backdrop_path` and
    /// the title logo remain node-local. This intentionally returns a narrow local projection
    /// so a periodic node-local pass does not rendezvous at the leader or move
    /// complete catalogue rows.
    async fn items_with_artwork(&self) -> Result<Vec<ArtworkInventoryItem>, StoreError>;
    /// One deterministic, bounded reconciliation page after an item id.
    async fn items_with_artwork_page(
        &self,
        after_item_id: i64,
        limit: i64,
    ) -> Result<Vec<ArtworkInventoryItem>, StoreError>;
    /// Exact authority check immediately before orphan quarantine/removal.
    async fn artwork_filename_is_referenced(&self, filename: &str) -> Result<bool, StoreError>;
    /// Bounded batch authority snapshot for orphan prefiltering.
    async fn referenced_artwork_filenames(
        &self,
        filenames: &[String],
    ) -> Result<Vec<String>, StoreError>;
    /// The artwork file of a movie or show's own logo, for its current TMDB
    /// id. `None` when it has none or has not been asked about.
    async fn title_logo(&self, item_id: i64) -> Result<Option<String>, StoreError>;
    /// [`Self::title_logo`] for every given item in one statement. Items
    /// without a logo are absent from the map.
    async fn title_logos(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, String>, StoreError>;
    /// Matched titles whose logo TMDB has not been asked for, newest first,
    /// then those due to be asked again at `now`.
    async fn title_logo_candidates(
        &self,
        now: i64,
        limit: i64,
    ) -> Result<Vec<title_logos::TitleLogoCandidate>, StoreError>;
    /// Record what TMDB answered, only while the item still has the
    /// candidate's TMDB id. Answers whether it was written.
    async fn put_title_logo(
        &self,
        candidate: &title_logos::TitleLogoCandidate,
        outcome: &title_logos::TitleLogoOutcome,
        now: i64,
    ) -> Result<bool, StoreError>;
    /// Forget a logo whose file no node holds, so it is fetched again.
    async fn forget_title_logo(&self, item_id: i64, filename: &str) -> Result<bool, StoreError>;
    /// One page of a library's grid, optionally narrowed to a single genre.
    ///
    /// The genre is matched against the item's stored list (migration v13),
    /// case-insensitively; `None` is the unfiltered query verbatim. It is a
    /// WHERE clause rather than a second code path on purpose — a filtered
    /// page that sorted or counted differently from an unfiltered one is the
    /// bug this shape cannot have.
    async fn list_top_items_in_genre(
        &self,
        library_id: i64,
        sort: ItemSort,
        offset: i64,
        limit: i64,
        genre: Option<&str>,
    ) -> Result<ItemPage, StoreError> {
        self.list_top_items_filtered(
            library_id,
            sort,
            offset,
            limit,
            genre,
            ItemPresence::Everything,
        )
        .await
    }
    /// [`list_top_items_in_genre`](Self::list_top_items_in_genre) narrowed by
    /// whether the title is on disk or offloaded. One `WHERE` term shared by
    /// the count and the page, like the genre.
    async fn list_top_items_filtered(
        &self,
        library_id: i64,
        sort: ItemSort,
        offset: i64,
        limit: i64,
        genre: Option<&str>,
        presence: ItemPresence,
    ) -> Result<ItemPage, StoreError>;
    /// The unfiltered grid: every caller that had no opinion about genres
    /// before this existed and still has none. Provided rather than
    /// implemented so adding the parameter could not quietly change what any
    /// of them asks for.
    async fn list_top_items(
        &self,
        library_id: i64,
        sort: ItemSort,
        offset: i64,
        limit: i64,
    ) -> Result<ItemPage, StoreError> {
        self.list_top_items_in_genre(library_id, sort, offset, limit, None)
            .await
    }
    /// A recent-items preview for every library in one catalog query.
    ///
    /// This is the Store half of Home's constant-cardinality contract: the
    /// number of replicated authority reads must not grow with the library
    /// roster. Empty libraries are omitted and joined back in by the caller.
    async fn home_preview_pages(
        &self,
        limit_per_library: i64,
    ) -> Result<Vec<HomePreviewPage>, StoreError>;
    async fn recently_added(
        &self,
        library_id: Option<i64>,
        limit: i64,
    ) -> Result<Vec<RecentItem>, StoreError>;
    async fn search_items(&self, query: &str, limit: i64) -> Result<Vec<RecentItem>, StoreError>;

    // --- metadata enrichment ---
    async fn apply_series_tmdb_hint(
        &self,
        library_id: i64,
        show_id: i64,
        tmdb_id: i64,
    ) -> Result<SeriesHintOutcome, StoreError>;
    async fn apply_metadata(&self, item_id: i64, patch: &MetadataPatch) -> Result<(), StoreError>;
    /// Apply provider metadata only while the replicated
    /// owner/term/generation fence is still current. A stale submitted command
    /// succeeds as a no-op.
    async fn apply_metadata_if_artwork_repair_current(
        &self,
        item_id: i64,
        patch: &MetadataPatch,
        fence: &ArtworkRepairFence,
    ) -> Result<bool, StoreError>;
    /// Apply first-class facts for one book with source precedence enforced by
    /// the backend. A Curator handoff outranks EPUB package metadata; title +
    /// author alone never creates a work relation.
    async fn apply_book_metadata(
        &self,
        item_id: i64,
        patch: &BookMetadataPatch,
    ) -> Result<(), StoreError>;
    /// Apply Curator facts only while every book field this operation may
    /// overwrite is still the item snapshot the caller acted on. This is the
    /// store-level fence between slow provider work and a concurrent re-pair
    /// or edit on another voter.
    async fn apply_book_metadata_if_current(
        &self,
        expected: &Item,
        patch: &BookMetadataPatch,
        repair_fence: Option<&ArtworkRepairFence>,
    ) -> Result<bool, StoreError>;
    /// Book rows in one library, optionally narrowed to the exact ids a
    /// targeted scan placed. `Some(&[])` means no rows.
    async fn book_items(
        &self,
        library_id: i64,
        only: Option<&[i64]>,
    ) -> Result<Vec<Item>, StoreError>;
    /// Other text/audio editions carrying the same proven work id. The
    /// current row is excluded, and a missing work id is represented by the
    /// caller not asking at all—not by fuzzy title/author matching.
    async fn related_book_editions(
        &self,
        item_id: i64,
        work_id: &str,
    ) -> Result<Vec<Item>, StoreError>;
    /// Movies and shows to enrich: normally those no provider has answered
    /// for yet, which is *not* the same as "those with no TMDB id" — an item
    /// can arrive carrying an id from another application (a Curator scan
    /// request) and still need every other field. `force` includes
    /// already-enriched items too (a metadata refresh, e.g. to backfill
    /// season posters onto shows enriched before that existed).
    ///
    /// `only` narrows the result to specific item ids — what a targeted scan
    /// enriches, so that a request another application is *waiting on* costs
    /// the handful of items it just delivered rather than a whole library.
    /// `None` means "no id filter" and is the unnarrowed query verbatim;
    /// `Some(&[])` means "these zero items", i.e. nothing.
    async fn items_needing_metadata(
        &self,
        library_id: Option<i64>,
        force: bool,
        only: Option<&[i64]>,
    ) -> Result<Vec<Item>, StoreError>;
    /// All episodes of a show (across seasons), for bulk episode enrichment.
    async fn episodes_for_show(&self, show_id: i64) -> Result<Vec<Item>, StoreError>;
    /// Home-library items whose artwork the local enricher should generate:
    /// folders, videos, and photos with no poster yet (`force` = all of them).
    /// Folders come last so they can inherit a child's finished poster.
    /// `only` narrows to specific ids, as on
    /// [`items_needing_metadata`](Self::items_needing_metadata).
    async fn items_needing_artwork(
        &self,
        library_id: i64,
        force: bool,
        only: Option<&[i64]>,
    ) -> Result<Vec<Item>, StoreError>;
    /// Provider-enriched items still carrying incomplete artwork, oldest
    /// attempt first — the retry sweep's input, and the mirror of
    /// [`files_missing_probe`](Self::files_missing_probe).
    ///
    /// `retry_after_secs` is the backoff: an item attempted more recently than
    /// that is skipped. Without it an item TMDB genuinely has no art for would
    /// be re-fetched on every single cycle, forever, which is how a
    /// self-healing job turns into a rate-limit generator.
    /// `limit` bounds one pass so a large upgrade backlog cannot monopolize
    /// the scheduler or provider connection for hours. A non-positive limit
    /// requests no work; callers must opt into an explicit positive bound.
    async fn items_missing_artwork(
        &self,
        library_id: Option<i64>,
        retry_after_secs: i64,
        limit: i64,
    ) -> Result<Vec<Item>, StoreError>;
    /// Movies and shows with no genres yet, in ascending id order, starting
    /// strictly after `after_id` — the genre backfill's input.
    ///
    /// It cannot reuse [`items_needing_metadata`](Self::items_needing_metadata):
    /// every item this is for is already `metadata_at`-stamped and therefore
    /// invisible to that query, which is the whole reason a backfill exists.
    ///
    /// Ordered by id and cut at `after_id` because that pair IS the
    /// resumability: the caller stamps the last id it finished, and a crash,
    /// a restart or a 429 resumes from there instead of paying for the
    /// catalogue twice. A `LIMIT` rather than the whole list so one pass is
    /// bounded work against a rate-limited API.
    async fn items_missing_genres(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<Item>, StoreError>;
    /// Apply a hand edit — distinct from [`apply_metadata`](Self::apply_metadata)
    /// because an edit must be able to *clear* a field. Returns the updated
    /// item, or `None` if the id doesn't exist.
    async fn update_item_fields(
        &self,
        item_id: i64,
        edit: &ItemEdit,
    ) -> Result<Option<Item>, StoreError>;
    /// Record that an NFO sidecar has been consumed for this item. Seeding
    /// happens at most once, ever (docs/features/HOMEVIDEO-PLAN.md §4.3) — after this
    /// the sidecar is dead to plurx, so a user's edits can never be clobbered.
    async fn set_nfo_seeded(&self, item_id: i64) -> Result<(), StoreError>;

    // --- files ---
    async fn get_file_by_path(&self, path: &str) -> Result<Option<MediaFile>, StoreError>;
    async fn upsert_file(
        &self,
        item_id: i64,
        path: &str,
        size: i64,
        mtime: i64,
        probe: &ProbeResult,
    ) -> Result<i64, StoreError>;
    /// File/probe, selected settings and generation from exactly one statement.
    async fn playback_planning_snapshot(
        &self,
        file_id: i64,
        keys: &[&str],
    ) -> Result<Option<PlaybackPlanningSnapshot>, StoreError>;
    /// Read the same snapshot after checking the raw row and selected options
    /// before collection and decode. CapacityExceeded is distinct from Missing.
    /// These limits cover the snapshot projection, including its JSON aggregates.
    async fn bounded_playback_planning_snapshot(
        &self,
        file_id: i64,
        keys: &[&str],
    ) -> Result<BoundedPlaybackPlanningSnapshot, StoreError>;
    async fn get_file(&self, id: i64) -> Result<Option<MediaFile>, StoreError>;
    /// False means duplicate, full, or a source revision replaced during download.
    async fn add_downloaded_subtitle(
        &self,
        file_id: i64,
        track: &crate::domain::DownloadedSubtitle,
    ) -> Result<bool, StoreError>;
    /// Bounded, ordered catalog walk for optional subtitle acquisition.
    async fn subtitle_candidate_file_ids(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<i64>, StoreError>;
    /// A census of what the libraries actually hold, in transcoder terms.
    ///
    /// Aggregated in SQL rather than by walking files: a library of a few
    /// hundred thousand rows should cost one scan, not one round trip per
    /// title, or nobody will run it twice.
    async fn media_shape(&self) -> Result<MediaShape, StoreError>;
    async fn files_for_item(&self, item_id: i64) -> Result<Vec<MediaFile>, StoreError>;
    /// How many children each of the given items has. Folder cards say "12
    /// items"; doing that with one query per card would be an N+1 on every
    /// grid render.
    async fn child_counts(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, i64>, StoreError>;
    /// Best standard height per item (`mediafacts::standard_height_sql`: 2160 for
    /// a 3840x1600 film, not 1600), for the given item ids. Used to badge/section
    /// the library grid by resolution without loading every file.
    async fn item_max_heights(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, i64>, StoreError>;
    /// Aggregated media facts per item, for the given item ids — the `media`
    /// block on library and season listings.
    ///
    /// One statement for the whole page, exactly like `item_max_heights`: this
    /// feeds a list, so a per-item lookup is a 200-round-trip page render, and
    /// the obvious alternative (load every file of every item and reduce in
    /// Rust) is that same fan-out wearing a different hat. Items with no files
    /// are absent from the map rather than present-and-empty — the caller
    /// decorates what it got and leaves the rest bare.
    async fn item_media_facts(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, MediaFacts>, StoreError>;
    /// Persist a manual A/V sync correction for one file (0 clears it).
    async fn set_file_audio_offset(&self, file_id: i64, offset_ms: i64) -> Result<(), StoreError>;
    /// Dolby Vision files whose configuration columns are still empty, with
    /// the probe JSON to fill them from and the display label they currently
    /// carry — strictly after `after_id`, lowest first, bounded.
    ///
    /// The M2 backfill's input, and the cursor is what makes it terminate.
    /// Some of these rows can never be fixed — a Dolby Vision codec tag whose
    /// stored probe has no configuration record in it needs a real re-probe,
    /// not a re-read — and without a cursor they stay in the answer forever,
    /// re-read every tick, hiding every fixable row behind them.
    async fn files_missing_dolby_vision(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<(i64, String, Option<String>)>, StoreError>;
    /// Rows whose stored probe can supply the first playable video's sample
    /// entry, strictly after `after_id` and in ascending id order.
    async fn files_missing_video_codec_tag(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError>;
    /// Write a recovered tag only if the row is still the exact source and
    /// probe snapshot returned by `files_missing_video_codec_tag`.
    async fn set_file_video_codec_tag(
        &self,
        candidate: &MissingVideoCodecTag,
        video_codec_tag: &str,
    ) -> Result<bool, StoreError>;
    /// Rows whose retained probe document can populate the additive field
    /// order column, strictly after `after_id` and bounded.
    async fn files_missing_field_order(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingFieldOrder>, StoreError>;
    /// Write the recovered token only while every source and probe identity
    /// field still matches the snapshot returned above.
    async fn set_file_field_order(
        &self,
        candidate: &MissingFieldOrder,
        field_order: &str,
    ) -> Result<bool, StoreError>;
    /// Probed ISO-BMFF rows whose stored audio document carries no
    /// `sample_entry` yet, strictly after `after_id` in ascending id order,
    /// for the bounded audio sample-entry backfill. A labelled row leaves the
    /// list, so walking it again is cheap; a row whose saved probe has no
    /// usable tag stays in it, and the page steps over it by id.
    async fn files_with_stored_audio_streams(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<StoredAudioStreams>, StoreError>;
    /// Replace the audio stream document only while the row is still the
    /// exact source, probe snapshot and audio document returned above.
    async fn set_file_audio_streams(
        &self,
        candidate: &StoredAudioStreams,
        audio_streams: &str,
    ) -> Result<bool, StoreError>;
    /// HDR rows whose additive luminance columns have not been classified.
    /// The same identity projection as the codec-tag backfill keeps the
    /// subsequent write fenced to this exact stored probe snapshot.
    async fn files_missing_luminance(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError>;
    async fn set_file_luminance(
        &self,
        candidate: &MissingVideoCodecTag,
        max_cll: Option<i64>,
        max_fall: Option<i64>,
        mastering_max_luminance: Option<i64>,
        source: &str,
    ) -> Result<bool, StoreError>;
    /// HDR rows whose stored stream document carried no luminance record
    /// (`luminance_source = 'none'`), strictly after `after_id` in ascending
    /// id order: the candidates for the bounded first-frame read. Same
    /// identity projection, so the write below is fenced to this snapshot.
    async fn files_without_luminance_facts(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError>;
    /// Record what the first frame carried and classify the row `frame`,
    /// only while it is still `none` and still the exact source and probe
    /// snapshot `files_without_luminance_facts` returned.
    async fn set_file_frame_luminance(
        &self,
        candidate: &MissingVideoCodecTag,
        max_cll: Option<i64>,
        max_fall: Option<i64>,
        mastering_max_luminance: Option<i64>,
    ) -> Result<bool, StoreError>;
    /// Rows catalogued SDR that could be HDR signalled only in the bitstream
    /// (`hdr IS NULL`, a stored probe, and a 10-bit-or-deeper video or BT.2020
    /// in the document), strictly after `after_id` in ascending id order. A
    /// coarse superset: the caller applies
    /// `scan::probe::stored_document_leaves_transfer_to_bitstream`. Same
    /// identity projection, so the write below is fenced to this snapshot.
    async fn files_with_unsignalled_transfer(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError>;
    /// Record the first frame's HDR classification and luminance, only while
    /// the row is still SDR and still the exact source and probe snapshot
    /// `files_with_unsignalled_transfer` returned.
    async fn set_file_frame_dynamic_range(
        &self,
        candidate: &MissingVideoCodecTag,
        observed: &crate::scan::probe::FrameDynamicRange,
    ) -> Result<bool, StoreError>;
    /// Rows catalogued plain HDR10 (`hdr = 'hdr10'`, `hdr_format = 'HDR10'`)
    /// whose video is HEVC or AV1, with a stored probe, strictly after
    /// `after_id` in ascending id order: the rows whose HDR10+ only the first
    /// frame can show. A coarse superset: the caller applies
    /// `scan::probe::stored_document_may_carry_hdr10plus`. Same identity
    /// projection, so the write below is fenced to this snapshot.
    async fn files_with_plain_hdr10(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError>;
    /// Label the row HDR10+, only while it is still plain HDR10 and still the
    /// exact source and probe snapshot `files_with_plain_hdr10` returned.
    async fn set_file_hdr10plus(
        &self,
        candidate: &MissingVideoCodecTag,
    ) -> Result<bool, StoreError>;
    /// Dolby Vision titles with an HDR10 base (Profile 7, or 8 with
    /// compatibility 1 or 6), HEVC, with no authored-HDR10+
    /// observation for their current identity, strictly after `after_id` in
    /// ascending id order. The identity projection fences the write below.
    async fn hdr10plus_authored_candidates(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError>;
    /// Record whether the title's first frame carried authored HDR10+, only
    /// while the row is still the exact source and probe snapshot
    /// `hdr10plus_authored_candidates` returned. Answers whether it was
    /// written. File reads carry it as [`MediaFile::hdr10plus_authored`].
    async fn put_hdr10plus_authored(
        &self,
        candidate: &MissingVideoCodecTag,
        authored: bool,
        now: i64,
    ) -> Result<bool, StoreError>;
    /// Rows that may be record-less in-band Dolby Vision: HEVC, 10-bit or
    /// deeper (or of unknown depth), no Dolby Vision columns or label, a
    /// stored probe that holds no `plurx_dv_packet_sample_v1` graft, strictly
    /// after `after_id` in ascending id order. A coarse superset: the caller
    /// applies `scan::probe::stored_document_may_carry_in_band_dolby_vision`.
    async fn files_awaiting_dv_packet_sample(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<DvPacketSampleCandidate>, StoreError>;
    /// Store a verified packet sample's promotion: graft it beside the
    /// document's other grafts and write the Dolby Vision and frame columns.
    /// Fenced to the candidate's source identity and probe publication
    /// (`scanned_at`), to the document still holding no graft, and to the row
    /// still carrying no Dolby Vision. Grafts written since the page was read
    /// (levels, audio equivalence, encoding) do not fence it: they never
    /// change the stream facts the promotion was derived from, and fencing on
    /// them would let the walk's cursor pass the row for a whole digest.
    ///
    /// Writes `scanned_at` as an ordinary probe publication does: this is the
    /// one backfill that re-classifies a row, so the promoted row gets the
    /// title demand (`dv_title_jobs_probe_published`) a v3 rescan of the
    /// same bytes would create.
    async fn set_file_packet_sample_dolby_vision(
        &self,
        candidate: &DvPacketSampleCandidate,
        promotion: &crate::scan::probe::PacketSamplePromotion,
        scanned_at: i64,
    ) -> Result<bool, StoreError>;
    /// Dolby Vision titles with an HDR10 base, not already HDR10+, that have
    /// no generated-HDR10+ row for their current identity and `version`,
    /// strictly after `after_id` in ascending id order. The identity
    /// projection fences the write below.
    async fn hdr10plus_generation_candidates(
        &self,
        after_id: i64,
        version: &str,
        limit: i64,
    ) -> Result<Vec<MissingVideoCodecTag>, StoreError>;
    /// Record a title scan, only while the file is still the identity it
    /// scanned. Answers whether it was written.
    async fn put_hdr10plus_generation(
        &self,
        generation: &hdr10plus_generated::Hdr10PlusGeneration,
        now: i64,
    ) -> Result<bool, StoreError>;
    /// The file's current, successful scan at `version`.
    async fn hdr10plus_generation(
        &self,
        file_id: i64,
        version: &str,
    ) -> Result<Option<hdr10plus_generated::Hdr10PlusGeneration>, StoreError>;
    /// Up to `limit` files a scan added or changed that fragment-index
    /// discovery has not examined since, oldest publication first.
    async fn fragment_index_fresh(
        &self,
        limit: i64,
    ) -> Result<Vec<fragment_index_fresh::FreshIndexFile>, StoreError>;
    /// Discovery has examined `fresh`: it no longer goes ahead of the
    /// backlog, unless the file was published again since it was read.
    /// Answers whether the row was settled.
    async fn settle_fragment_index_fresh(
        &self,
        fresh: fragment_index_fresh::FreshIndexFile,
    ) -> Result<bool, StoreError>;
    /// Write one file's Dolby Vision columns, and the display label derived
    /// from them.
    ///
    /// The label moves with the columns because they are the same fact: a row
    /// whose scan produced the bare string "Dolby Vision" while its probe JSON
    /// carried a profile has a label that is wrong, not merely sparse, and
    /// leaving it would keep that file unclaimable by every client.
    async fn set_file_dolby_vision(
        &self,
        file_id: i64,
        facts: DolbyVisionFacts,
        hdr_format: Option<&str>,
    ) -> Result<(), StoreError>;
    /// The raw ffprobe JSON captured at scan time (for the declared per-stream
    /// start-time readout in the player's sync menu, and the chapter markers
    /// the player shows as Skip Intro / Skip Credits).
    async fn get_file_probe_json(&self, file_id: i64) -> Result<Option<String>, StoreError>;
    /// The stored `chapters` array projected in SQL, without materializing the
    /// unrelated (and potentially much larger) ffprobe document in the caller.
    async fn get_file_probe_chapters_json(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
    ) -> Result<Option<String>, StoreError>;
    /// Graft chapter data onto an existing probe document for a known file.
    async fn merge_file_probe_chapters(
        &self,
        file_id: i64,
        chapters_json: &str,
    ) -> Result<(), StoreError>;

    /// Backfill an already verified chapter array into the matching revision.
    /// Preserve newer chapter arrays and leave failed probes recognizable.
    async fn merge_file_probe_chapters_if_missing(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
        chapters_json: &str,
    ) -> Result<(), StoreError>;
    /// Graft the HEVC parameter-set census (`transcode::hevc_census`) onto a
    /// file's stored probe JSON, under its `PROBE_KEY`.
    ///
    /// Fenced to the source revision measured: the row must still have that
    /// size and mtime, and a probe to graft onto, or nothing is written and
    /// the answer is `false`. A rescan that replaced the file replaces the
    /// probe too, so a census can never outlive the bytes it described.
    ///
    /// Monotonic for one revision: an `inconclusive` record is refused (and
    /// the answer is `false`) over a record for the same revision, size and
    /// mtime that is conclusive, or inconclusive from a newer reader or from
    /// the same reader after at least as many index attempts. Census runs on two nodes are not serialised, so a
    /// start that stalled must not undo another node's verdict.
    async fn merge_file_probe_hevc_parameter_sets(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
        census_json: &str,
    ) -> Result<bool, StoreError>;
    /// Graft a probed HEVC scan verdict onto a file's stored probe JSON under
    /// `transcode::HEVC_SCAN_PROBE_KEY`, fenced to the measured size and mtime
    /// like the parameter-set census. Answers `false` when nothing was written.
    async fn merge_file_probe_hevc_scan(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
        scan_json: &str,
    ) -> Result<bool, StoreError>;
    /// Persist a bounded, measured encoding result only for the source revision
    /// that was analyzed. Reprobing replaces the containing JSON and invalidates it.
    async fn merge_file_probe_content_encoding(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
        report_json: &str,
    ) -> Result<bool, StoreError>;
    /// Graft the Dolby Vision levels record (`scan::dv_levels`) onto a file's
    /// stored probe JSON under `PROBE_FIELD`, fenced to the measured size and
    /// mtime like the other probe-document grafts. Writes nothing else and
    /// answers `false` when the fence or the probe is gone; a probe republish
    /// replaces the document and so drops the record.
    async fn merge_file_probe_dv_levels(
        &self,
        file_id: i64,
        size: i64,
        mtime: i64,
        record: &crate::scan::dv_levels::DvLevelsRecord,
    ) -> Result<bool, StoreError>;
    /// One page, by id, of sources with two or more soundtracks, one of them
    /// object audio, whose probe document carries no equivalence record from
    /// the current measurement (`scan::audio_equivalence::needs_measure_sql`).
    async fn files_missing_audio_equivalence(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MediaFile>, StoreError>;
    /// One page of probed video files with a known duration, newest id first:
    /// what the scrub preview sweep walks. `before_id` is exclusive.
    async fn video_files_before(
        &self,
        before_id: i64,
        limit: i64,
    ) -> Result<Vec<MediaFile>, StoreError>;
    /// One page, by id, of Dolby Vision HEVC sources (the title-scan
    /// eligibility predicate) whose probe document carries no levels record.
    async fn files_missing_dv_levels(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<MediaFile>, StoreError>;
    /// Files whose probe never succeeded (`probe_json IS NULL`), oldest scan
    /// first. `library_id` narrows to one library; `None` is server-wide. These
    /// are the records the retry job and the scan's repair pass exist for —
    /// nothing about them changes on disk when the reason they failed is fixed.
    async fn files_missing_probe(
        &self,
        library_id: Option<i64>,
    ) -> Result<Vec<MediaFile>, StoreError>;
    /// All known file paths in a library (for vanished-file detection).
    async fn library_file_paths(&self, library_id: i64) -> Result<Vec<(i64, PathBuf)>, StoreError>;
    /// The known files at `folder` or anywhere below it, matched by whole
    /// path component (`/m/Dune` does not match `/m/Dune (2021)/x.mkv`), so a
    /// folder removal reads only its own subtree instead of the library.
    async fn library_file_paths_under(
        &self,
        library_id: i64,
        folder: &std::path::Path,
    ) -> Result<Vec<(i64, PathBuf)>, StoreError>;
    /// Establish the stable identity of the mounted roots for this library,
    /// or compare a later scanner's observation with cluster truth.
    /// `configured_paths` is the path set the scan walked; when the library
    /// no longer has exactly that set the answer is `ConfigurationChanged`
    /// and nothing is established.
    async fn ensure_library_root_fingerprint(
        &self,
        library_id: i64,
        configured_paths: &[PathBuf],
        fingerprint: &str,
        allow_establish: bool,
    ) -> Result<RootFingerprintStatus, StoreError>;
    /// Forget a library's recorded root identity after an operator has
    /// verified a deliberate mount/path replacement.
    async fn reset_library_root_fingerprint(&self, library_id: i64) -> Result<bool, StoreError>;
    /// Recreate the derived full-text index from authoritative item rows.
    async fn rebuild_search_index(&self) -> Result<u64, StoreError>;
    /// Atomically remove vanished files and their empty item hierarchy only
    /// when the scanner sees the expected roots and stays within its deletion
    /// budget. This is the M1c publication boundary; M4 adds its lease fence.
    ///
    /// `offload_keep` names movie/episode items an offload wants kept: any
    /// of them left with no files by this very removal is marked offloaded
    /// (`offloaded_at`) between the file delete and the leaf prune, in the
    /// same transaction, so nothing can observe it fileless and unmarked.
    async fn reconcile_library(
        &self,
        library_id: i64,
        root_fingerprint: &str,
        gone_file_ids: &[i64],
        prune_limit: u64,
        offload_keep: &[i64],
        offloaded_at: i64,
    ) -> Result<ReconcileOutcome, StoreError>;
    /// Remove `file_ids` — files of the library that the caller found under
    /// none of `configured_paths`, which is what an operator removing a
    /// library path leaves behind — and the items that leaves empty, in one
    /// transaction, only while the library's paths are still exactly
    /// `configured_paths`. Unlike [`Self::reconcile_library`] this is not an
    /// observation of the disk, so neither the root identity nor the prune
    /// bound applies. At most `MAX_RECONCILE_FILE_IDS` ids per call.
    async fn remove_files_outside_library_roots(
        &self,
        library_id: i64,
        configured_paths: &[PathBuf],
        file_ids: &[i64],
    ) -> Result<RootRemovalOutcome, StoreError>;
    async fn delete_files(&self, ids: &[i64]) -> Result<u64, StoreError>;
    /// Remove items left childless/file-less after a scan. Returns rows removed.
    async fn prune_empty_items(&self, library_id: i64) -> Result<u64, StoreError>;
}

/// Exactly the items displayed by a top-level library grid.
///
/// Shared by ordinary library pages and the catalog-wide Home preview so the
/// two surfaces cannot silently acquire different membership rules.
pub(crate) const TOP_LEVEL_ITEM_PREDICATE: &str =
    "(kind IN ('movie','show','book','audiobook') OR \
     (kind IN ('folder','video','photo') AND parent_id IS NULL))";

/// Read each library's exact total and select only its first preview page.
/// The ordered library walk follows catalogue rows, including legacy IDs.
fn home_preview_sql(item_columns: &str, limit_parameter: &str) -> String {
    format!(
        "WITH RECURSIVE library_ids(id) AS (
             SELECT MIN(library_id) FROM items
             UNION ALL
             SELECT (SELECT MIN(library_id) FROM items WHERE library_id > library_ids.id)
               FROM library_ids WHERE id IS NOT NULL
         ), pages AS MATERIALIZED (
             SELECT library_ids.id AS library_id,
                    (SELECT COUNT(*) FROM items
                      WHERE library_id = library_ids.id AND {TOP_LEVEL_ITEM_PREDICATE}) AS library_total
               FROM library_ids WHERE id IS NOT NULL
         )
         SELECT {item_columns}, pages.library_total
           FROM pages
          CROSS JOIN items i
          WHERE i.id IN (
              SELECT id FROM items
               WHERE library_id = pages.library_id AND {TOP_LEVEL_ITEM_PREDICATE}
               ORDER BY added_at DESC, id DESC LIMIT {limit_parameter}
          )
          ORDER BY pages.library_id, i.added_at DESC, i.id DESC"
    )
}

/// The `ORDER BY` for a library grid page, for every backend and every sort.
///
/// **Every clause ends in `id`, and that is the point.** `sort_title` is not
/// unique — "Harbor Lights" the 1947 film and "Harbor Lights" the 1971 film
/// reduce to the same key — and neither are `year`, a resolution or a capture
/// date. Without a unique final key SQLite is free to return equal rows in
/// any order it likes, and it does not have to pick the same one twice. A
/// client paging by `offset` then asks for rows 0..199 and rows 200..399 of
/// two different orderings, so an item on the seam is shown twice and its
/// neighbour is never shown at all. That is invisible on a small library and
/// certain on a large one, and it is why a client cannot be asked to merge
/// several of these pages into one grid until the order is total.
///
/// `Added` already ended in `id DESC` and keeps it: giving it `id ASC` for
/// symmetry would reorder equal-`added_at` rows that viewers see today, for
/// nothing. The four that gain `id ASC` had no tie-break at all.
///
/// One function rather than one per backend because the SQLite and Hiqlite
/// media stores each spelled this out, three copies in total, and a merge
/// order that differs between backends is a bug no single-backend test can
/// see. Native clients merge library cursors against this exact order, so it
/// is also pinned from the outside by `tests/contracts/library-sort-cases.json`.
pub(crate) fn item_sort_order_by(sort: ItemSort) -> &'static str {
    match sort {
        ItemSort::Title => "sort_title ASC, id ASC",
        ItemSort::Added => "added_at DESC, id DESC",
        ItemSort::Year => "year IS NULL, year DESC, sort_title ASC, id ASC",
        // Best standard file height per item, highest first; no-height items
        // last. Only the kinds that carry a `resolution` on the DTO
        // (`ItemKind::carries_resolution`) are ranked by height: a root photo
        // has a real file height but no `resolution`, and ranking it by one
        // would hand a merging client a cursor that is not sorted under the
        // key it was given.
        ItemSort::Resolution => {
            concat!(
                "CASE WHEN kind IN ('movie','video') THEN COALESCE((SELECT MAX(",
                crate::mediafacts::standard_height_sql!("f."),
                ") FROM files f WHERE f.item_id = items.id), -1) \
                 ELSE -1 END DESC, \
                 sort_title ASC, id ASC"
            )
        }
        ItemSort::Recorded => "(recorded_at IS NULL), recorded_at DESC, sort_title ASC, id ASC",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RootFingerprintStatus {
    Established,
    Matched,
    Unestablished,
    Mismatch {
        expected: String,
    },
    /// The library's configured paths are no longer the set the scan walked:
    /// an operator edited them while it ran. Nothing was established or
    /// compared — an identity taken from the outdated set would refuse every
    /// later scan of the current one. The scan queued by the edit reconciles.
    ConfigurationChanged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconcileOutcome {
    Applied {
        deleted_files: u64,
        pruned_items: u64,
    },
    RefusedRoot {
        expected: String,
    },
    RefusedPrune {
        requested: u64,
        limit: u64,
    },
}

/// Hard ceiling for one atomic library-reconcile payload. At 4,096 signed
/// decimal i64 values, the JSON carried by the replicated backend stays below
/// 90 KiB even at worst-case width.
pub(crate) const MAX_RECONCILE_FILE_IDS: usize = 4_096;

pub(crate) fn reconcile_payload_refusal(
    gone_file_ids: &[i64],
    prune_limit: u64,
) -> Option<ReconcileOutcome> {
    (gone_file_ids.len() > MAX_RECONCILE_FILE_IDS).then(|| ReconcileOutcome::RefusedPrune {
        requested: gone_file_ids.len() as u64,
        limit: prune_limit.min(MAX_RECONCILE_FILE_IDS as u64),
    })
}

/// What [`MediaStore::remove_files_outside_library_roots`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RootRemovalOutcome {
    /// The given files were removed — except one a Dolby Vision conversion
    /// is rewriting, the same exclusion reconcile makes — and with them the
    /// items left empty.
    Applied {
        deleted_files: u64,
        pruned_items: u64,
    },
    /// The library's configured paths are no longer the set the caller
    /// classified against, or the library is gone. Nothing was removed.
    ConfigurationChanged,
}

/// One root removal carries at most as many file ids as one reconcile, for
/// the same reason: the replicated backend ships them as one JSON payload.
pub(crate) fn root_removal_payload(file_ids: &[i64]) -> Result<(), StoreError> {
    if file_ids.len() > MAX_RECONCILE_FILE_IDS {
        return Err(StoreError::Task(format!(
            "a root removal carries at most {MAX_RECONCILE_FILE_IDS} file ids, not {}",
            file_ids.len()
        )));
    }
    Ok(())
}

/// The JSON a library's `paths` column holds for `paths`.
pub(crate) fn library_paths_json(paths: &[PathBuf]) -> Result<String, StoreError> {
    serde_json::to_string(paths).map_err(|error| StoreError::Database(error.to_string()))
}

/// SQL predicate: library `library`'s configured paths are exactly the set in
/// the JSON array `paths`. Set equality over the decoded strings, so neither
/// order nor JSON spelling matters — the root fingerprint ignores order too.
/// Both arguments are placeholders, spelled for the backend.
pub(crate) fn library_paths_are_sql(library: &str, paths: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM libraries WHERE libraries.id = {library} \
           AND NOT EXISTS (SELECT value FROM json_each(libraries.paths) \
                           EXCEPT SELECT value FROM json_each({paths})) \
           AND NOT EXISTS (SELECT value FROM json_each({paths}) \
                           EXCEPT SELECT value FROM json_each(libraries.paths)))"
    )
}

#[async_trait]
pub trait WatchStore: Send + Sync + 'static {
    async fn watch_state(
        &self,
        user_id: i64,
        item_id: i64,
    ) -> Result<Option<WatchState>, StoreError>;
    /// Batch lookup for annotating item lists.
    async fn watch_map(
        &self,
        user_id: i64,
        item_ids: &[i64],
    ) -> Result<Vec<(i64, WatchState)>, StoreError>;
    /// Commit only the original play/revision provenance. Final commits also
    /// terminalize that exact active play atomically with the durable row.
    /// Admission check only; the eventual write repeats the atomic fence.
    async fn jellyfin_progress_is_current(
        &self,
        _write: &JellyfinProgressWrite,
    ) -> Result<bool, StoreError> {
        Err(StoreError::Identity(
            "compatibility progress unsupported by this Store".into(),
        ))
    }
    async fn put_jellyfin_progress(
        &self,
        _write: JellyfinProgressWrite,
        _expected: Option<&WatchState>,
    ) -> Result<Option<WatchState>, StoreError> {
        Err(StoreError::Identity(
            "compatibility progress unsupported by this Store".into(),
        ))
    }
    /// Record playback progress; crossing 95% marks watched automatically.
    async fn put_progress(
        &self,
        user_id: i64,
        item_id: i64,
        position_ms: i64,
        duration_ms: Option<i64>,
    ) -> Result<WatchState, StoreError> {
        self.put_progress_at(user_id, item_id, position_ms, duration_ms, None)
            .await
    }
    /// Commit a coalesced playback beat only if the durable row still matches
    /// the state observed by the coalescer's leading write.
    ///
    /// A manual watched/unwatched action, an offline replay, or a Trakt merge
    /// may update the same row while a trailing beat is waiting. Returning
    /// `None` tells the coalescer that another writer won; it must discard the
    /// stale beat rather than overwrite that newer intent.
    async fn put_progress_if_current(
        &self,
        user_id: i64,
        item_id: i64,
        expected: &WatchState,
        position_ms: i64,
        duration_ms: Option<i64>,
    ) -> Result<Option<WatchState>, StoreError>;
    /// Record playback progress with an optional client observation time.
    ///
    /// `recorded_at` is used by offline clients replaying their durable final
    /// state after reconnecting. A write older than the stored watch state is
    /// ignored, which prevents a late phone sync from rewinding playback that
    /// already continued on another device. Omitting it uses server time and
    /// preserves the ordinary online-heartbeat behavior.
    async fn put_progress_at(
        &self,
        user_id: i64,
        item_id: i64,
        position_ms: i64,
        duration_ms: Option<i64>,
        recorded_at: Option<i64>,
    ) -> Result<WatchState, StoreError>;
    /// Flip one item's flag and nothing else. Callers acting on something a
    /// person clicked want [`WatchStore::set_watched_tree`] instead — this is
    /// the single-row primitive it is built from.
    async fn set_watched(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
    ) -> Result<(), StoreError>;
    /// Mark everything playable under `item_id` — and the item itself when it
    /// is playable — watched or unwatched. Returns the ids that actually
    /// changed, so a caller can notify on those and stay quiet about the rest.
    ///
    /// Containers are the point. A show is not something you watch; its
    /// episodes are, and "I've seen this series" is a statement about all of
    /// them. Marking only the show row would leave every episode unwatched
    /// underneath it, which is worse than not offering the button: the badge
    /// would say watched while Next Up went on offering episode one.
    async fn set_watched_tree(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
    ) -> Result<Vec<i64>, StoreError>;
    /// Trusted compatibility context permits only an unambiguous own-edit advance.
    /// Native/Plex callers use `set_watched_tree`, whose origin is absent.
    async fn set_watched_tree_with_origin(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
        origin: Option<&JellyfinPlayScope>,
    ) -> Result<Vec<i64>, StoreError> {
        if origin.is_some() {
            return Err(StoreError::Identity(
                "manual origin unsupported by this Store".into(),
            ));
        }
        self.set_watched_tree(user_id, item_id, watched).await
    }
    /// Count the playable leaves under `item_id` and how many of them are
    /// watched. A playable item is its own leaf, so this answers for movies
    /// too — a movie is 1/1 or 0/1.
    async fn watch_rollup(&self, user_id: i64, item_id: i64) -> Result<WatchRollup, StoreError>;
    /// [`WatchStore::watch_rollup`] for a whole page of containers, in one
    /// query.
    ///
    /// A library grid needs this for every show and season it paints, and a
    /// rollup is a recursive walk: doing it per card is an N+1 that grows
    /// with the season count, not the page size. Same contract as the single
    /// version, including the answer for a container holding nothing playable
    /// — every requested id gets an entry, `0/0` if its subtree has no
    /// leaves, so a caller never has to guess whether a missing key means
    /// "empty" or "not asked".
    async fn watch_rollups(
        &self,
        user_id: i64,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, WatchRollup>, StoreError>;
    async fn continue_watching(
        &self,
        user_id: i64,
        limit: i64,
    ) -> Result<Vec<InProgressItem>, StoreError>;
    /// Next-up episodes: for each show the user has watched into, the first
    /// unwatched, not-in-progress episode after the last watched one. Pairs
    /// with continue-watching (resume) — this is "start the next episode".
    async fn next_up(&self, user_id: i64, limit: i64) -> Result<Vec<RecentItem>, StoreError>;
    /// [`WatchStore::watch_map`] over `item_ids` and
    /// [`WatchStore::watch_rollups`] over `container_ids`, answered from one
    /// read of the same state: one replicated statement, or one SQLite read
    /// transaction. Same per-half contracts as the two methods it replaces.
    async fn watch_summary(
        &self,
        user_id: i64,
        item_ids: &[i64],
        container_ids: &[i64],
    ) -> Result<WatchSummary, StoreError>;
    /// [`WatchStore::continue_watching`] and [`WatchStore::next_up`] from one
    /// read of the same progress state, each rail in its own established
    /// order and limit.
    async fn progress_rails(&self, user_id: i64, limit: i64) -> Result<ProgressRails, StoreError>;
    /// Write a watch fact that arrived from an external source (Trakt sync):
    /// unlike [`put_progress`] the caller controls `updated_at`, so remote
    /// timestamps land verbatim and later merges compare correctly.
    async fn apply_remote_watch(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
        position_ms: i64,
        duration_ms: Option<i64>,
        updated_at: i64,
    ) -> Result<(), StoreError>;
}

/// Review-site scores per item, and the lists (watchlist, favorites) each
/// person keeps. Neither is catalogue metadata: scores are a provider cache
/// refetched on their own clock, and lists belong to one person.
#[async_trait]
pub trait AnnotationStore: Send + Sync + 'static {
    /// The scores stored for an item, or `None` when none were ever fetched.
    async fn item_ratings(
        &self,
        item_id: i64,
    ) -> Result<Option<crate::annotations::ItemRatings>, StoreError>;
    /// Replace the scores and fetch status together if the item's rating
    /// provider identity still matches the one used for this fetch.
    /// Returns false if the item was deleted or its identity changed.
    async fn put_item_ratings(
        &self,
        item: &Item,
        ratings: &crate::annotations::ItemRatings,
    ) -> Result<bool, StoreError>;
    /// Put an item on, or take it off, one of a person's lists. Idempotent;
    /// putting it on again moves it to the front. Writes nothing for an item
    /// that does not exist.
    async fn set_item_listed(
        &self,
        user_id: i64,
        item_id: i64,
        list: crate::annotations::ItemList,
        listed: bool,
        at_ms: i64,
    ) -> Result<(), StoreError>;
    /// Which of a person's lists one item is on.
    async fn item_list_flags(
        &self,
        user_id: i64,
        item_id: i64,
    ) -> Result<crate::annotations::ItemListFlags, StoreError>;
    /// One of a person's lists, most recently added first.
    async fn listed_items(
        &self,
        user_id: i64,
        list: crate::annotations::ItemList,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<crate::annotations::ListedItem>, StoreError>;
    /// Which of `item_ids` are on a person's list, ascending.
    async fn items_on_list(
        &self,
        user_id: i64,
        list: crate::annotations::ItemList,
        item_ids: &[i64],
    ) -> Result<Vec<i64>, StoreError>;
}

/// Person-curated tags, saved rows, Home layouts and curation grants
/// (docs/features/CUSTOM-TAGS-PLAN.md). Visibility — household rows and
/// tags plus the viewer's own — is enforced in every query that takes a
/// `viewer`; the HTTP layer decides *who may change what*.
#[async_trait]
pub trait CurationStore: Send + Sync + 'static {
    /// The grants a user holds (admins hold every grant implicitly; that is
    /// decided above the store).
    async fn user_grants(&self, user_id: i64) -> Result<Vec<crate::curation::Grant>, StoreError>;
    /// Grant or revoke. Idempotent; writes nothing for a user who does not exist.
    async fn set_user_grant(
        &self,
        user_id: i64,
        grant: crate::curation::Grant,
        granted: bool,
        by: i64,
        at_ms: i64,
    ) -> Result<(), StoreError>;
    /// Household tags and the viewer's private ones, archived included, by name.
    async fn visible_tags(&self, viewer: i64) -> Result<Vec<crate::curation::Tag>, StoreError>;
    async fn curation_tag(&self, id: i64) -> Result<Option<crate::curation::Tag>, StoreError>;
    /// `None` when a tag with the same key already exists in that scope.
    async fn create_tag(
        &self,
        tag: &crate::curation::NewTag,
        at_ms: i64,
    ) -> Result<Option<crate::curation::Tag>, StoreError>;
    /// The tag after the edit, or `None` if it does not exist.
    async fn update_tag(
        &self,
        id: i64,
        edit: &crate::curation::TagEdit,
    ) -> Result<Option<crate::curation::Tag>, StoreError>;
    /// Deletes the tag with its memberships and rejections.
    async fn delete_tag(&self, id: i64) -> Result<bool, StoreError>;
    /// Applies `rows` (the rows that named `from`, rewritten by the caller),
    /// moves `from`'s memberships and rejections onto `into`, then deletes
    /// `from`, in one transaction.
    async fn merge_tags(
        &self,
        from: i64,
        into: i64,
        rows: &[crate::curation::RowRewrite],
        at_ms: i64,
    ) -> Result<bool, StoreError>;
    /// The viewer-visible tags on one item, ascending.
    async fn item_tag_ids(&self, viewer: i64, item_id: i64) -> Result<Vec<i64>, StoreError>;
    /// Remove then add memberships of one tag, in one transaction. Items that
    /// do not exist are skipped; existing memberships keep their time.
    async fn set_tag_members(
        &self,
        tag_id: i64,
        add: &[i64],
        remove: &[i64],
        by: i64,
        source: crate::curation::TagSource,
        at_ms: i64,
    ) -> Result<(), StoreError>;
    /// Take tags off one item and put others on it, in one transaction.
    async fn set_item_tags(
        &self,
        item_id: i64,
        add: &[i64],
        remove: &[i64],
        by: i64,
        source: crate::curation::TagSource,
        at_ms: i64,
    ) -> Result<(), StoreError>;
    /// The top-level titles a rule matches for its viewer, and their total.
    async fn rule_items(
        &self,
        query: &crate::curation::RuleQuery<'_>,
        offset: i64,
        limit: i64,
    ) -> Result<crate::curation::IdPage, StoreError>;
    /// Titles whose classifier terms match the tag's suggestion terms and
    /// that are neither tagged nor rejected, by title.
    async fn tag_suggestions(
        &self,
        tag_id: i64,
        offset: i64,
        limit: i64,
    ) -> Result<crate::curation::SuggestionPage, StoreError>;
    /// Reject suggestions (they never come back) and restore earlier
    /// rejections, in one transaction.
    async fn set_suggestion_rejections(
        &self,
        tag_id: i64,
        reject: &[i64],
        restore: &[i64],
        by: i64,
        at_ms: i64,
    ) -> Result<(), StoreError>;
    /// A tag's rejected titles, most recent first.
    async fn rejected_items(
        &self,
        tag_id: i64,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<i64>, StoreError>;
    /// Household rows, then the viewer's own, oldest first.
    async fn visible_rows(&self, viewer: i64)
        -> Result<Vec<crate::curation::SavedRow>, StoreError>;
    async fn curation_row(&self, id: i64) -> Result<Option<crate::curation::SavedRow>, StoreError>;
    /// Every row (anyone's) whose rule names the tag.
    async fn rows_naming_tag(
        &self,
        tag_id: i64,
    ) -> Result<Vec<crate::curation::SavedRow>, StoreError>;
    async fn create_row(
        &self,
        owner_user_id: Option<i64>,
        title: &str,
        spec: &crate::curation::RowSpec,
        by: i64,
        at_ms: i64,
    ) -> Result<crate::curation::SavedRow, StoreError>;
    async fn update_row(
        &self,
        id: i64,
        title: &str,
        spec: &crate::curation::RowSpec,
        at_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn delete_row(&self, id: i64) -> Result<bool, StoreError>;
    /// A user's stored Home layout; `None` means they never arranged it.
    async fn home_layout(
        &self,
        user_id: i64,
    ) -> Result<Option<crate::curation::HomeLayout>, StoreError>;
    /// Store a layout, or `None` to go back to the household default.
    async fn put_home_layout(
        &self,
        user_id: i64,
        layout: Option<&crate::curation::HomeLayout>,
        at_ms: i64,
    ) -> Result<(), StoreError>;
}

/// Per-user text-publication state. It is separate from [`WatchStore`]
/// because a reflowable locator is not timed playback and completion is an
/// explicit reader action rather than a 95% threshold.
#[async_trait]
pub trait ReadingStore: Send + Sync + 'static {
    /// Read the row for one edition, including a stale revision retained for
    /// diagnosis. The HTTP boundary compares its revision to the current
    /// file before offering a resume action.
    async fn reading_state(
        &self,
        user_id: i64,
        item_id: i64,
        file_id: i64,
    ) -> Result<Option<ReadingState>, StoreError>;
    /// Newest state whose snapshotted revision still matches the current file.
    /// Item detail uses this one query instead of looking up every edition.
    async fn current_reading_state(
        &self,
        user_id: i64,
        item_id: i64,
    ) -> Result<Option<ReadingState>, StoreError>;
    /// Persist a locator. A dated offline write older than the durable row
    /// returns the winner without rewinding it; an undated online write uses
    /// the server clock and is authoritative now. A different file revision
    /// begins a fresh ordering epoch because the previous locator is stale.
    async fn put_reading_state(
        &self,
        user_id: i64,
        item_id: i64,
        state: &ReadingStateWrite,
    ) -> Result<ReadingState, StoreError>;
    /// Clear one edition's progress. Idempotent so Start over can be retried.
    async fn delete_reading_state(
        &self,
        user_id: i64,
        item_id: i64,
        file_id: i64,
    ) -> Result<(), StoreError>;
}

/// Trakt account links and the identity join sync needs.
#[async_trait]
pub trait TraktStore: Send + Sync + 'static {
    async fn get_trakt_auth(&self, user_id: i64) -> Result<Option<TraktAuth>, StoreError>;
    async fn list_trakt_auth(&self) -> Result<Vec<TraktAuth>, StoreError>;
    async fn put_trakt_auth(&self, auth: &TraktAuth) -> Result<(), StoreError>;
    async fn delete_trakt_auth(&self, user_id: i64) -> Result<(), StoreError>;
    /// Delete a rejected OAuth link only if no other voter has already
    /// rotated the refresh token.
    ///
    /// The compare-and-set operand is the stored envelope, not the cleartext
    /// token: every voter sees the same ciphertext for a given row, so this
    /// stays an exact equality check without any node unwrapping anything.
    async fn delete_trakt_auth_if_current(
        &self,
        user_id: i64,
        expected_refresh_token: &SealedSecret,
    ) -> Result<bool, StoreError>;
    /// Refresh bookkeeping after a token rotation. The caller seals the new
    /// tokens; the store never sees a bearer credential in the clear.
    async fn update_trakt_tokens(
        &self,
        user_id: i64,
        expected_refresh_token: &SealedSecret,
        access_token: &SealedSecret,
        refresh_token: &SealedSecret,
        expires_at: i64,
    ) -> Result<bool, StoreError>;
    /// Stamp a completed sync run (and the last_activities gate JSON).
    async fn set_trakt_sync(
        &self,
        user_id: i64,
        last_sync_at: i64,
        last_activities: Option<&str>,
    ) -> Result<(), StoreError>;
    /// Every movie/episode with a Trakt-matchable identity, plus the user's
    /// watch row and a fallback duration — the sync planner's input.
    async fn trakt_sync_candidates(
        &self,
        user_id: i64,
    ) -> Result<Vec<crate::trakt::SyncCandidate>, StoreError>;
}

/// Linked Plex accounts (Plex source connector, plan §4.2). One per user; the
/// row goes with the user (`ON DELETE CASCADE`).
#[async_trait]
pub trait PlexAccountStore: Send + Sync + 'static {
    async fn get_plex_account(&self, user_id: i64) -> Result<Option<PlexAccountLink>, StoreError>;
    async fn list_plex_accounts(&self) -> Result<Vec<PlexAccountLink>, StoreError>;
    /// Link or re-link. Refuses a token that is not sealed.
    async fn put_plex_account(&self, link: &PlexAccountLink) -> Result<(), StoreError>;
    async fn delete_plex_account(&self, user_id: i64) -> Result<(), StoreError>;
    /// Unlink only if the stored token is still `expected_token`, so a check
    /// that found an old token revoked cannot remove a newer link.
    async fn delete_plex_account_if_current(
        &self,
        user_id: i64,
        expected_token: &SealedSecret,
    ) -> Result<bool, StoreError>;
    /// Record a token check, only against the link it checked.
    async fn set_plex_account_check(
        &self,
        user_id: i64,
        expected_token: &SealedSecret,
        checked_at_ms: i64,
        last_error: Option<&str>,
    ) -> Result<bool, StoreError>;
}

/// Scoped API keys — the machine credential, kept deliberately separate
/// from [`UserStore`] because a key is not a user and must never be able to
/// become one.
#[async_trait]
pub trait ApiKeyStore: Send + Sync + 'static {
    /// Store a key. Only the SHA-256 hash of the secret is persisted; the
    /// caller shows the plaintext once and then forgets it.
    async fn create_api_key(
        &self,
        name: &str,
        key_hash: &str,
        scopes: &[String],
    ) -> Result<crate::domain::ApiKey, StoreError>;
    async fn list_api_keys(&self) -> Result<Vec<crate::domain::ApiKey>, StoreError>;
    async fn api_key_for_hash(
        &self,
        key_hash: &str,
    ) -> Result<Option<crate::domain::ApiKey>, StoreError>;
    /// Record that a key was just used — the only way an operator can tell a
    /// forgotten key from a working one.
    async fn touch_api_key(&self, id: i64) -> Result<(), StoreError>;
    async fn delete_api_key(&self, id: i64) -> Result<bool, StoreError>;
    async fn set_api_key_disabled(&self, id: i64, disabled: bool) -> Result<bool, StoreError>;
}

/// One queued outbound notification.
#[derive(Clone, Debug)]
pub struct OutboxEntry {
    pub id: i64,
    pub payload: String,
    pub attempts: i64,
    pub last_error: String,
    /// pending | ok | failed
    pub status: String,
    pub next_at: i64,
    /// Lease deadline for the worker that fetched this row. A stale worker's
    /// settlement is ignored after another voter reclaims the delivery.
    pub claim_until: i64,
    /// The local user a watch signal is about (`None` for a row written
    /// before signals carried one, a `holder`, which keeps its person in a
    /// column only the claim and the user-delete cleanup read, or a
    /// detached `binge_leave`). The drain adds the user's wire id from it
    /// when the body has none yet.
    pub user_ref: Option<i64>,
    /// A row about a show with an open binge plan: a transport error or a
    /// 5xx never fails it (docs/features/PIPELINE-CONTRACT-BINGE.md).
    pub plan_show: bool,
    /// When the row was queued (Unix seconds). A normal row that Curator
    /// keeps answering busy is failed a day after this.
    pub created_at: i64,
    /// Why the row may be sent: `setting` ("Send watch state to Curator",
    /// re-checked at delivery), `member` (an active plan member's own show),
    /// `anonymous` (a `holder`, which names no one; the drain never adds a
    /// user id to it) or `action` (the person's own plan action).
    pub consent: String,
}

/// The outbox for watched notifications (master plan §11.1).
///
/// A table rather than a channel, because this is plurx's first *outbound*
/// push. Answering a request needs no durability — the caller is still there
/// to be told. Pushing is the opposite: the moment that matters is one where
/// the far side may be restarting, and nobody is waiting to retry for us.
#[async_trait]
pub trait WatchedOutboxStore: Send + Sync + 'static {
    async fn enqueue_watched(&self, payload: &str) -> Result<i64, StoreError>;
    async fn due_watched(&self, limit: i64) -> Result<Vec<OutboxEntry>, StoreError>;
    async fn settle_watched(&self, entry: &OutboxEntry) -> Result<(), StoreError>;
    /// `(pending, ok, failed)` — for the settings page and `/metrics`.
    async fn watched_outbox_counts(&self) -> Result<(i64, i64, i64), StoreError>;
    /// Whether any row *may* be due now, read from this node's local replica
    /// without consensus and without a Raft proposal.
    ///
    /// A hint in both directions and never an authorization: `false` can be
    /// a follower that has not applied a recent enqueue yet, `true` can be a
    /// row a peer has since settled. The drain uses it only to decide whether
    /// to ask the authority at all; [`due_watched`](Self::due_watched)'s
    /// replicated claim stays the only thing that selects a row
    /// (docs/cluster/REPLICATED-WRITE-RATE-HYGIENE.md §3.1).
    async fn watched_outbox_hint(&self) -> Result<bool, StoreError>;
}

/// The pre-transcode cache: what has been produced, and where a copy is.
///
/// Split into recipes and locations at the schema level because a cluster
/// needs to say "node A has this, node B had it and evicted it" (PERF-PLAN
/// §6.1). Nothing here exposes that split, because no caller has ever wanted
/// it: the question at every call site is "is there a usable copy" or "make a
/// note that there is one", and a two-table join is an implementation detail
/// of answering it.
#[async_trait]
pub trait TranscodeCacheStore: Send + Sync + 'static {
    /// A complete local copy of `recipe_hash`, if one exists. `None` covers
    /// both "never produced" and "produced but still being written", which are
    /// the same answer to the only question a player asks.
    async fn cache_hit(
        &self,
        recipe_hash: &str,
        node_id: &str,
    ) -> Result<Option<CachedTranscode>, StoreError>;

    /// Claim a directory for a recipe about to be produced.
    ///
    /// Returns whether THIS caller took the claim. `false` means somebody got
    /// there first and is either producing it now or has already finished, and
    /// the answer matters: without it a second producer cannot tell "I own
    /// this" from "somebody else does", so it either duplicates hours of encode
    /// or — worse — publishes over a directory another process is writing.
    /// Idempotent in the sense that matters: repeated claims never move the
    /// first one's directory.
    async fn claim_cache_entry(
        &self,
        recipe_hash: &str,
        file_id: i64,
        recipe_version: i64,
        node_id: &str,
        relative_dir: &str,
    ) -> Result<bool, StoreError>;

    /// Say that a claim is still being worked on.
    ///
    /// Distinct from [`TranscodeCacheStore::touch_cache_entry`], which records
    /// that somebody *watched* an entry and drives eviction. This records that
    /// a producer is still making one, and drives the opposite decision — the
    /// crash sweep. Sharing a timestamp would mean a producer's progress made
    /// its output look freshly watched, and eviction would start protecting
    /// something nobody has ever played.
    async fn touch_cache_claim(&self, recipe_hash: &str, node_id: &str) -> Result<(), StoreError>;

    /// Mark a claim finished and serveable, with its measured size. Until this
    /// runs the entry is invisible to [`TranscodeCacheStore::cache_hit`].
    ///
    /// `manifest_digest` is `None` for a generation published without one,
    /// which is every generation under the unqualified artifact identity.
    ///
    /// The two states are not interchangeable, so the parameter is not
    /// defaulted: a row that records a digest is offered to cluster placement,
    /// is enrolled in the integrity scrub, and serves offline segments fatally
    /// rather than leniently on pre-existing bit rot. It is not the reuse
    /// gate — whether a generation may be reused as a health-qualified
    /// artifact is read from the manifest file beside its bytes, never from
    /// this row, because a row can outlive the bytes it describes.
    ///
    /// An implementation must treat `None` as "this publication carries no
    /// digest", never as "clear the digest this row already has".
    async fn complete_cache_entry(
        &self,
        recipe_hash: &str,
        node_id: &str,
        bytes: i64,
        manifest_digest: Option<&str>,
    ) -> Result<(), StoreError>;

    /// Note that somebody watched it — the LRU clock.
    async fn touch_cache_entry(&self, recipe_hash: &str, node_id: &str) -> Result<(), StoreError>;

    /// Complete local entries, coldest first. What eviction walks.
    async fn cache_by_age(
        &self,
        node_id: &str,
        limit: i64,
    ) -> Result<Vec<CachedTranscode>, StoreError>;

    /// Claims older than `older_than_unix` that never completed — a producer
    /// that died. Their directories are garbage and their rows are lies.
    async fn stale_cache_claims(
        &self,
        node_id: &str,
        older_than_unix: i64,
    ) -> Result<Vec<CachedTranscode>, StoreError>;

    /// Every local cache row, complete or claimed, without eviction policy.
    /// The filesystem orphan pass needs storage ownership facts; filtered LRU
    /// and stale-candidate queries are deliberately the wrong truth for it.
    async fn all_cache_rows(&self, node_id: &str) -> Result<Vec<CachedTranscode>, StoreError>;

    /// At most 10,000 local ownership rows plus an explicit completeness bit.
    /// Orphan cleanup may delete only when this view is complete, including a
    /// successful complete view containing zero rows.
    async fn cache_ownership_inventory(
        &self,
        node_id: &str,
    ) -> Result<crate::domain::CacheOwnershipInventory, StoreError>;

    /// Exact ownership for one bounded orphan-deletion batch. This remains
    /// complete even when a node has more rows than the broad inventory's
    /// housekeeping ceiling, so a large healthy cache cannot permanently
    /// disable reclamation.
    async fn cache_candidate_owners(
        &self,
        node_id: &str,
        relative_dirs: &[String],
        incomplete_recipes: &[String],
    ) -> Result<Vec<CachedTranscode>, StoreError>;

    /// Remove only the location whose immutable publication identity still
    /// matches a failed integrity check and atomically fail ready offline
    /// packages bound to it. A stale reader can neither erase a newer
    /// replacement nor retire packages backed by that replacement.
    async fn invalidate_cache_entry(
        &self,
        recipe_hash: &str,
        node_id: &str,
        storage_class: &str,
        relative_dir: &str,
        manifest_digest: Option<&str>,
    ) -> Result<bool, StoreError>;

    /// Forget one storage copy. The recipe row goes too when its last copy
    /// does: a recipe nobody has is not a fact worth keeping on a single node,
    /// and on a cluster the other nodes' rows keep it alive.
    async fn forget_cache_entry(
        &self,
        recipe_hash: &str,
        node_id: &str,
        storage_class: &str,
    ) -> Result<(), StoreError>;

    /// Complete local bytes charged to the ordinary playback-cache budget.
    /// Offline-pinned recipes have their own admission budget and are excluded
    /// so a flight queue cannot evict the playback cache to make room.
    async fn cache_bytes(&self, node_id: &str) -> Result<i64, StoreError>;
}

/// Storage-keyed cache generations and their distributed reader pins.
///
/// The legacy TranscodeCacheStore remains the rolling-upgrade interface for
/// node-local roots. Shared roots use this boundary exclusively: callers must
/// name the immutable generation they validated, and GC must present the exact
/// live lease that authorized retirement.
#[async_trait]
pub trait SharedCacheStore: Send + Sync + 'static {
    async fn put_cache_storage_member(&self, member: &CacheStorageMember)
        -> Result<(), StoreError>;

    async fn cache_storage_member(
        &self,
        storage_id: &str,
        node_id: &str,
    ) -> Result<Option<CacheStorageMember>, StoreError>;

    async fn mark_cache_storage_suspect(
        &self,
        storage_id: &str,
        node_id: &str,
        observed_at_ms: i64,
    ) -> Result<bool, StoreError>;

    async fn shared_cache_hit(
        &self,
        recipe_hash: &str,
        storage_id: &str,
    ) -> Result<Option<SharedCacheGeneration>, StoreError>;

    async fn touch_shared_cache_entry(
        &self,
        recipe_hash: &str,
        storage_id: &str,
        generation_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    #[allow(clippy::too_many_arguments)]
    async fn claim_shared_cache_entry(
        &self,
        recipe_hash: &str,
        file_id: i64,
        recipe_version: i64,
        storage_id: &str,
        generation_id: &str,
        relative_dir: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    #[allow(clippy::too_many_arguments)]
    async fn complete_shared_cache_entry(
        &self,
        recipe_hash: &str,
        storage_id: &str,
        generation_id: &str,
        bytes: i64,
        manifest_digest: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    /// Fence only the exact still-incomplete publication claim into durable
    /// cleanup state. A stale or commit-uncertain publisher must never delete
    /// a completed replacement.
    async fn abandon_shared_cache_entry(
        &self,
        recipe_hash: &str,
        storage_id: &str,
        generation_id: &str,
        relative_dir: &str,
    ) -> Result<bool, StoreError>;

    /// Forget an exact abandoned claim only after its derived staging/final
    /// paths have been removed. A crash before this call remains discoverable.
    async fn finalize_abandoned_shared_cache_entry(
        &self,
        recipe_hash: &str,
        storage_id: &str,
        generation_id: &str,
        relative_dir: &str,
    ) -> Result<bool, StoreError>;

    /// Return a bounded oldest-first inventory of incomplete publication
    /// claims whose owner has exceeded the publication recovery window.
    async fn stale_shared_cache_claims(
        &self,
        storage_id: &str,
        before_ms: i64,
        limit: i64,
    ) -> Result<Vec<SharedCacheGeneration>, StoreError>;

    /// Insert or renew a pin only while the exact complete generation remains
    /// current. Validation and mutation are one database statement/transaction.
    async fn acquire_cache_consumer_pin(
        &self,
        pin: &CacheConsumerPin,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    /// Renew matching epochs in one bounded owner-liveness transaction.
    async fn renew_cache_consumer_pins(
        &self,
        pins: &[CacheConsumerPin],
        now_ms: i64,
    ) -> Result<usize, StoreError>;

    async fn release_cache_consumer_pin(
        &self,
        storage_id: &str,
        recipe_hash: &str,
        generation_id: &str,
        consumer_kind: CacheConsumerKind,
        consumer_id: &str,
        consumer_epoch: i64,
    ) -> Result<bool, StoreError>;

    /// Delete at most `limit` expired durable pins for one storage root,
    /// oldest first. Lookup-pin release is best effort, so crash recovery must
    /// not depend on the process that acquired a short-lived bridge pin
    /// surviving its expiry. The storage scope keeps each GC lease's database
    /// work bounded by the matching `(storage_id, expires_at_ms)` index.
    async fn prune_expired_cache_consumer_pins(
        &self,
        storage_id: &str,
        now_ms: i64,
        limit: i64,
    ) -> Result<usize, StoreError>;

    async fn shared_cache_gc_candidates(
        &self,
        storage_id: &str,
        now_ms: i64,
        limit: i64,
    ) -> Result<Vec<SharedCacheGeneration>, StoreError>;

    /// Retire the exact generation only when the supplied GC lease is still
    /// current and no live typed consumer pin exists. Filesystem deletion may
    /// happen only after this returns a fresh successor lease and the caller
    /// confirms that successor is still live.
    async fn retire_shared_cache_generation(
        &self,
        generation: &SharedCacheGeneration,
        now_ms: i64,
        lease: &Lease,
    ) -> Result<Option<Lease>, StoreError>;

    /// Remove an exact GC tombstone only after its deterministic final and
    /// quarantine paths have been removed under the same live GC lease.
    async fn finalize_retired_shared_cache_generation(
        &self,
        generation: &SharedCacheGeneration,
        now_ms: i64,
        lease: &Lease,
    ) -> Result<Option<Lease>, StoreError>;
}

/// Domain history and staging retention for whole-title preparation.
/// Execution ownership belongs exclusively to [`BackgroundJobStore`].
#[async_trait]
pub trait PretranscodeJobStore: Send + Sync + 'static {
    /// Common execution view, or sealed legacy history before import.
    async fn pretranscode_job(&self, id: &str) -> Result<Option<PretranscodeJob>, StoreError>;
    /// Legacy staging references retained until import and retirement.
    async fn pretranscode_staging_jobs(&self, node_id: &str) -> Result<Vec<String>, StoreError>;
}

/// Durable app-managed offline packages and their one renewable capability.
#[async_trait]
pub trait OfflinePackageStore: Send + Sync + 'static {
    /// Idempotency lookup, normalized-choice comparison, quota checks, and the
    /// insert happen under one transaction. Splitting them admits a tap-loop
    /// race even though SQLite access is mutexed per individual store call.
    async fn create_offline_package(
        &self,
        package: &NewOfflinePackage,
        max_rows_per_user: i64,
        max_bytes_per_user: i64,
        max_bytes_global: i64,
    ) -> Result<OfflineCreateOutcome, StoreError>;

    async fn offline_package_for_user(
        &self,
        package_id: &str,
        user_id: i64,
    ) -> Result<Option<OfflinePackage>, StoreError>;

    /// Authenticated status polling renews package interest and the same lease
    /// URL in place; it never rotates a platform downloader's cache identity.
    async fn renew_offline_package_for_user(
        &self,
        package_id: &str,
        user_id: i64,
        expires_at: i64,
    ) -> Result<Option<OfflinePackage>, StoreError>;

    /// Active preparation plus recently touched ready leases for the
    /// authenticated operator page. The limit is clamped by the store so an
    /// accidentally large caller value cannot turn polling into an unbounded
    /// read.
    async fn offline_activity_packages(
        &self,
        node_id: &str,
        now: i64,
        active_since: i64,
        limit: i64,
    ) -> Result<Vec<OfflineActivityPackage>, StoreError>;

    /// Current state and quota gauges. Aggregated in SQL so `/metrics` never
    /// has to load package rows or introduce labels from package data.
    async fn offline_package_stats(
        &self,
        node_id: &str,
        now: i64,
    ) -> Result<OfflinePackageStats, StoreError>;

    async fn reset_interrupted_offline_packages(&self, node_id: &str) -> Result<u64, StoreError>;

    /// Atomically turn offline production off and stale every cluster-wide
    /// preparation claim. Once this returns, no old generation may publish
    /// and no node may claim another package until the setting is enabled.
    async fn disable_offline_packages(&self) -> Result<u64, StoreError>;

    async fn claim_next_offline_package(
        &self,
        node_id: &str,
    ) -> Result<Option<OfflinePackage>, StoreError>;

    /// Whether any package *may* be queued for `node_id`, read from this
    /// node's local replica without consensus and without a Raft proposal.
    ///
    /// A hint in both directions and never an authorization: `false` can be
    /// a replica that has not applied a re-home or a re-enable yet, `true`
    /// can be a package this node has since claimed. The offline worker uses
    /// it only to decide whether to ask the authority at all;
    /// [`claim_next_offline_package`](Self::claim_next_offline_package)'s
    /// replicated claim stays the only thing that binds a package to a
    /// producer (docs/cluster/REPLICATED-WRITE-RATE-HYGIENE-II.md §3.1).
    async fn offline_queue_hint(&self, node_id: &str) -> Result<bool, StoreError>;

    /// Node and claim generation fence the yield to the exact current worker.
    /// A re-homed package, or one reclaimed by the same node, must not be
    /// knocked back to `queued` by an earlier producer finishing its last part.
    async fn requeue_offline_package(
        &self,
        package_id: &str,
        node_id: &str,
        claim_generation: i64,
    ) -> Result<bool, StoreError>;

    /// Bind the content-addressed recipe as soon as production starts. The
    /// completed cache entry must become offline-owned before subtitle
    /// extraction and final publication can leave a gap for budget eviction.
    async fn set_offline_package_recipe(
        &self,
        package_id: &str,
        node_id: &str,
        claim_generation: i64,
        recipe_hash: &str,
    ) -> Result<bool, StoreError>;

    /// Spend recovery before any fallible alternate planning. A committed
    /// pending state can be resumed, but can never return to the primary.
    async fn begin_offline_decode_recovery(
        &self,
        package_id: &str,
        node_id: &str,
        claim_generation: i64,
        failed_recipe_hash: &str,
    ) -> Result<bool, StoreError>;

    /// Freeze the sole alternate after a pending recovery has been planned.
    async fn install_offline_decode_alternate(
        &self,
        package_id: &str,
        node_id: &str,
        claim_generation: i64,
        alternate_recipe_hash: &str,
    ) -> Result<bool, StoreError>;

    /// Consistent claim check for a cache hit. Fresh cache publication uses
    /// [`Self::complete_offline_cache_entry`] so the same predicate and cache
    /// completion are one database mutation.
    async fn offline_package_claim_is_current(
        &self,
        package_id: &str,
        node_id: &str,
        claim_generation: i64,
        recipe_hash: &str,
    ) -> Result<bool, StoreError>;

    /// Publish a new local cache generation only while the exact offline
    /// package claim and bound recipe still own it.
    async fn complete_offline_cache_entry(
        &self,
        package_id: &str,
        node_id: &str,
        claim_generation: i64,
        recipe_hash: &str,
        bytes: i64,
        manifest_digest: Option<&str>,
    ) -> Result<bool, StoreError>;

    /// Node and claim generation fence progress to the current worker so a
    /// doomed producer cannot flap the phase and percentage a later claim is
    /// reporting for the same package.
    async fn update_offline_progress(
        &self,
        package_id: &str,
        node_id: &str,
        claim_generation: i64,
        phase: &str,
        progress_millis: i64,
    ) -> Result<bool, StoreError>;

    /// Node and claim generation fence the write to the current worker.
    /// Without both, a departed owner or an earlier same-node claim could
    /// terminate work a later producer has already taken over.
    async fn fail_offline_package(
        &self,
        package_id: &str,
        node_id: &str,
        claim_generation: i64,
        phase: &str,
        code: &str,
        message: &str,
    ) -> Result<bool, StoreError>;

    /// Mark only the still-ready package bound to this corrupt recipe as
    /// failed. Request-time integrity checks use a separate exact transition
    /// so a late producer error cannot demote an unrelated ready package.
    async fn invalidate_ready_offline_package(
        &self,
        package_id: &str,
        node_id: &str,
        recipe_hash: &str,
        code: &str,
        message: &str,
    ) -> Result<bool, StoreError>;

    async fn put_offline_lease(
        &self,
        package_id: &str,
        user_id: i64,
        token_hash: &str,
        expires_at: i64,
    ) -> Result<OfflineLeaseOutcome, StoreError>;

    /// A media read both authorizes and renews the stable URL. `None` covers
    /// wrong, revoked, expired, not-ready, and missing packages deliberately.
    async fn offline_package_for_lease(
        &self,
        token_hash: &str,
        now: i64,
        renewed_expires_at: i64,
    ) -> Result<Option<OfflinePackage>, StoreError>;

    /// Node, claim generation, and recipe fence publication for the same
    /// reason [`OfflinePackageStore::fail_offline_package`] is fenced. A stale
    /// producer must not advertise bytes from a departed or superseded claim.
    async fn mark_offline_package_ready(
        &self,
        package_id: &str,
        node_id: &str,
        claim_generation: i64,
        recipe_hash: &str,
        actual_bytes: i64,
        duration_ms: i64,
    ) -> Result<bool, StoreError>;

    async fn delete_offline_package(
        &self,
        package_id: &str,
        user_id: i64,
    ) -> Result<bool, StoreError>;

    async fn expire_offline_packages(&self, now: i64) -> Result<u64, StoreError>;

    /// Whether any package *may* have lapsed by `now` (`expires_at <= now`,
    /// the predicate of [`expire_offline_packages`](Self::expire_offline_packages)),
    /// read from this node's local replica without consensus and without a
    /// Raft proposal.
    ///
    /// A hint in both directions and never an authorization: `true` can be a
    /// replica that has not applied a renewal yet, `false` a replica that has
    /// not applied a package at all. The expiry sweep uses it only to decide
    /// whether to ask the authority, and the replicated sweep's own predicate
    /// stays the only thing that deletes a package
    /// (docs/cluster/REPLICATED-WRITE-RATE-HYGIENE-II.md §3.4).
    async fn offline_expiry_hint(&self, now: i64) -> Result<bool, StoreError>;

    // --- Node removal (`CLUSTERING-PLAN.md` §6.7) -------------------------
    //
    // Removing a node must resolve the offline work it owns before the
    // membership change commits. A package's `source_path` replicates, but a
    // mount does not, so re-homing is only allowed against a survivor that
    // answered a probe by actually reading the snapshotted source. Everything
    // below exists to make that proof durable rather than assumed.
    //
    // The single-node SQLite backend has no removal path at all. Its
    // implementations are deliberately inert, and no SQLite table backs them.

    /// Every package the node still owns that removal has to resolve —
    /// `queued`, `preparing`, and `ready`. `failed` rows are terminal, hold no
    /// reservation, and are left for the ordinary expiry sweep.
    async fn unresolved_offline_packages(
        &self,
        node_id: &str,
    ) -> Result<Vec<OfflinePackage>, StoreError>;

    /// How many of the node's `ready` packages a client is fetching right now,
    /// measured the way the activity surface measures it. Removal refuses
    /// while a transfer is in flight rather than cutting a download off.
    async fn offline_transfers_in_flight(
        &self,
        node_id: &str,
        now: i64,
        active_since: i64,
    ) -> Result<i64, StoreError>;

    /// Ask each candidate node to prove it can read each package's source.
    /// Re-asking resets any previous answer: a mount that worked last week is
    /// not evidence about this removal.
    async fn request_offline_source_probes(
        &self,
        package_ids: &[String],
        node_ids: &[String],
        now: i64,
    ) -> Result<u64, StoreError>;

    /// Packages this node has been asked about and has not answered yet. The
    /// full package row travels because the answer requires its snapshotted
    /// path, size, and mtime — the probe row itself stores no media path.
    async fn pending_offline_source_probes(
        &self,
        node_id: &str,
        requested_since: i64,
    ) -> Result<Vec<OfflinePackage>, StoreError>;

    /// [`pending_offline_source_probes`](Self::pending_offline_source_probes)
    /// as this node's own replica holds it, read without consensus and
    /// without a leader round trip.
    ///
    /// A hint and never an authorization: a replica that has not applied a
    /// new probe yet answers empty, and the probe is answered on the first
    /// pass after it applies. The probe loop uses it only to decide whether
    /// the authoritative read is owed; that read and the answer's write stay
    /// the only things that act.
    async fn local_pending_offline_source_probes(
        &self,
        node_id: &str,
        requested_since: i64,
    ) -> Result<Vec<OfflinePackage>, StoreError>;

    async fn answer_offline_source_probe(
        &self,
        package_id: &str,
        node_id: &str,
        readable: bool,
        now: i64,
    ) -> Result<bool, StoreError>;

    /// Probes asked at or after `requested_at` that nobody has answered yet.
    /// Removal waits on this reaching zero rather than on a particular node
    /// saying yes, so a unanimous "no" ends the wait immediately instead of
    /// burning the whole timeout on a package no survivor can take.
    async fn outstanding_offline_source_probes(&self, requested_at: i64)
        -> Result<i64, StoreError>;

    /// Nodes that answered "yes" to a probe asked at or after
    /// `requested_since`. Scoped by when the question was asked rather than
    /// when it was answered, because the asking node and the answering node
    /// keep different clocks and only the former's is consistent here.
    async fn verified_offline_source_nodes(
        &self,
        package_id: &str,
        requested_since: i64,
    ) -> Result<Vec<String>, StoreError>;

    /// Apply one whole removal plan in a single transaction, and report an
    /// error if any entry did not apply.
    ///
    /// The error is not a rollback, and this deliberately does not claim to be
    /// one: the transaction rolls back on a statement *error*, but an UPDATE
    /// that matches no row succeeds, so a package that moved underneath the
    /// plan leaves the rest of the plan applied. What keeps that safe is the
    /// caller, not the transaction — the membership change never commits on an
    /// error, the entries that did apply are individually correct resolutions
    /// (requeued work is claimable, failed work has released its reservation),
    /// and the operator's retry re-reads and finishes the job.
    ///
    /// Failing a package clears its reservation and completed size in the same
    /// statement: the bytes it accounted for lived on the departing node and
    /// reporting them as held would be a lie the operator cannot act on.
    async fn resolve_offline_packages_for_removal(
        &self,
        node_id: &str,
        plan: &[OfflineRemovalPlanEntry],
        now: i64,
    ) -> Result<OfflineRemovalReport, StoreError>;
}

/// Node-local playback telemetry.
///
/// Unlike catalogue and watch state, these rows describe what happened on one
/// machine and must never be submitted to Raft. The hiqlite implementation
/// therefore owns a separate versioned SQLite sidecar per voter.
#[async_trait]
pub trait PlaybackTelemetryStore: Send + Sync + 'static {
    async fn record_playback_event(&self, event: &PlaybackEvent) -> Result<i64, StoreError>;
    /// Persist retained events AND fold network-prior observations using one
    /// node-local connection lease and transaction.
    ///
    /// Both subjects live in the same node-local sidecar behind the same
    /// `Mutex<Connection>`, so a writer that batched its events and then
    /// called [`NetworkPriorStore::observe_network_prior`] once per event
    /// would take one lease for the batch and another for every event in it.
    /// The two opt-ins stay independent: retention off is an empty `events`,
    /// the prior opt-in off is an empty `observations`, and either alone
    /// still costs one lease. Returns the number of retained rows written,
    /// which is `events.len()` — folded observations update at most one prior
    /// row each and are not rows this count describes.
    async fn record_playback_batch(
        &self,
        events: &[PlaybackEvent],
        observations: &[NetworkPriorObservation],
    ) -> Result<u64, StoreError>;
    async fn prune_playback_events(&self, before_ms: i64, limit: i64) -> Result<u64, StoreError>;
    async fn playback_events(
        &self,
        query: &PlaybackEventQuery,
    ) -> Result<Vec<PlaybackEvent>, StoreError>;
}

/// Bounded node-local network history derived from playback telemetry.
///
/// Like [`PlaybackTelemetryStore`], this data must not pass through Raft: a
/// prior describes the network observed by one server node.
#[async_trait]
pub trait NetworkPriorStore: Send + Sync + 'static {
    async fn observe_candidate_link(
        &self,
        value: &crate::domain::CandidateLinkObservation,
        now_ms: i64,
    ) -> Result<(), StoreError>;
    async fn candidate_link_prior(
        &self,
        binding: &crate::domain::CandidateLinkBinding,
    ) -> Result<Option<crate::domain::CandidateLinkPrior>, StoreError>;
    async fn observe_network_prior(
        &self,
        observation: &NetworkPriorObservation,
    ) -> Result<NetworkPrior, StoreError>;
    async fn network_prior(
        &self,
        credential_generation: &str,
        client_class: &str,
        network_fingerprint: &str,
    ) -> Result<Option<NetworkPrior>, StoreError>;
    async fn prune_network_priors(&self, before_ms: i64, limit: i64) -> Result<u64, StoreError>;
}

/// Monotone, backend-neutral ownership leases for cluster work.
///
/// `now_unix_ms` is supplied by the coordinator so competing-node and clock
/// edge cases are reproducible in the backend contract. Callers must still
/// validate the returned fence in the same transaction as durable publication.
/// The monotone revision in a returned [`Lease`] is part of its compare-and-swap
/// identity: every successful renewal returns a replacement token, and delayed
/// operations using an older same-fence token fail rather than regressing or
/// resurrecting it.
#[async_trait]
pub trait CoordinationStore: Send + Sync + 'static {
    async fn acquire_lease(
        &self,
        resource: &str,
        owner_node_id: &str,
        now_unix_ms: i64,
        expires_at_unix_ms: i64,
    ) -> Result<LeaseClaim, StoreError>;

    async fn renew_lease(
        &self,
        lease: &Lease,
        now_unix_ms: i64,
        expires_at_unix_ms: i64,
    ) -> Result<Option<Lease>, StoreError>;

    async fn release_lease(&self, lease: &Lease, now_unix_ms: i64) -> Result<bool, StoreError>;

    /// This node's local, possibly stale view of `resource`'s lease expiry,
    /// or `None` when no row is visible. No consensus and no proposal.
    ///
    /// A hint only: a caller may use it to *skip* an acquire while a lease is
    /// visibly live, never to believe it holds one. A stale replica delays a
    /// successor by its lag; it cannot grant anything, because
    /// [`acquire_lease`](Self::acquire_lease) still decides on the authority.
    async fn lease_expiry_hint(&self, resource: &str) -> Result<Option<i64>, StoreError>;
}

/// Durable mutations performed by singleton cluster jobs. Implementations
/// must validate the exact lease token and its expiry in the same atomic
/// transaction as the mutation.
#[async_trait]
pub trait FencedPublicationStore: Send + Sync + 'static {
    async fn add_downloaded_subtitle_fenced(
        &self,
        file_id: i64,
        track: &crate::domain::DownloadedSubtitle,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    /// Apply exactly the server-generated repair plan while the library scan
    /// lease and the preview preimage are both current.
    async fn apply_identity_repair_fenced(
        &self,
        snapshot: &IdentityRepairSnapshot,
        plan: &IdentityRepairPlan,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<IdentityRepairOutcome, StoreError>;
    async fn put_setting_fenced(
        &self,
        key: &str,
        value: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError>;
    async fn put_setting_if_absent_fenced(
        &self,
        key: &str,
        value: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn put_setting_if_absent_if_artwork_repair_current_fenced(
        &self,
        key: &str,
        value: &str,
        expected_item_id: i64,
        repair_fence: &ArtworkRepairFence,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    async fn mark_library_scanned_fenced(
        &self,
        id: i64,
        refreshed: bool,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError>;
    async fn insert_item_fenced(
        &self,
        item: &NewItem,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<i64, StoreError>;
    async fn apply_metadata_fenced(
        &self,
        item_id: i64,
        patch: &MetadataPatch,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError>;
    async fn replace_tmdb_match_fenced(
        &self,
        change: &TmdbMatchChange,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    async fn apply_series_tmdb_hint_fenced(
        &self,
        library_id: i64,
        show_id: i64,
        tmdb_id: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<SeriesHintOutcome, StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn apply_metadata_if_artwork_repair_current_fenced(
        &self,
        item_id: i64,
        patch: &MetadataPatch,
        repair_fence: &ArtworkRepairFence,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    async fn apply_book_metadata_fenced(
        &self,
        item_id: i64,
        patch: &BookMetadataPatch,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn apply_book_metadata_if_current_fenced(
        &self,
        expected: &Item,
        patch: &BookMetadataPatch,
        repair_fence: Option<&ArtworkRepairFence>,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    async fn set_nfo_seeded_fenced(
        &self,
        item_id: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn upsert_file_fenced(
        &self,
        item_id: i64,
        path: &str,
        size: i64,
        mtime: i64,
        probe: &ProbeResult,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<i64, StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn ensure_library_root_fingerprint_fenced(
        &self,
        library_id: i64,
        configured_paths: &[PathBuf],
        fingerprint: &str,
        allow_establish: bool,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<RootFingerprintStatus, StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn reconcile_library_fenced(
        &self,
        library_id: i64,
        root_fingerprint: &str,
        gone_file_ids: &[i64],
        prune_limit: u64,
        offload_keep: &[i64],
        offloaded_at: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<ReconcileOutcome, StoreError>;
    async fn remove_files_outside_library_roots_fenced(
        &self,
        library_id: i64,
        configured_paths: &[PathBuf],
        file_ids: &[i64],
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<RootRemovalOutcome, StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn claim_cache_entry_fenced(
        &self,
        recipe_hash: &str,
        file_id: i64,
        recipe_version: i64,
        node_id: &str,
        relative_dir: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    async fn touch_cache_claim_fenced(
        &self,
        recipe_hash: &str,
        node_id: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn complete_cache_entry_fenced(
        &self,
        recipe_hash: &str,
        node_id: &str,
        relative_dir: &str,
        bytes: i64,
        manifest_digest: Option<&str>,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError>;
    async fn forget_cache_entry_fenced(
        &self,
        recipe_hash: &str,
        node_id: &str,
        storage_class: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError>;
    async fn mark_dv_conversion_running_fenced(
        &self,
        file_id: i64,
        bytes_before: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    async fn mark_dv_conversion_verified_fenced(
        &self,
        file_id: i64,
        el_type: Option<&str>,
        bytes_after: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn begin_dv_recovery_guard_fenced(
        &self,
        file_id: i64,
        guard_id: &str,
        recovery_path: &str,
        now_ms: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn mark_dv_conversion_committed_fenced(
        &self,
        file_id: i64,
        original_path: Option<&str>,
        bytes_after: i64,
        finished_at_ms: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn mark_dv_conversion_committed_with_guard_fenced(
        &self,
        file_id: i64,
        guard_id: &str,
        bytes_after: i64,
        finished_at_ms: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn advance_dv_recovery_guard_fenced(
        &self,
        guard_id: &str,
        expected: DvRecoveryGuardState,
        next: DvRecoveryGuardState,
        updated_at_ms: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    async fn delete_dv_recovery_guard_fenced(
        &self,
        guard_id: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    async fn retire_dv_recovery_guard_intent_fenced(
        &self,
        file_id: i64,
        guard_id: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    async fn settle_dv_lost_conversion_fenced(
        &self,
        file_id: i64,
        source_path: &str,
        problem: Option<&str>,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    async fn note_dv_conversion_held_fenced(
        &self,
        file_id: i64,
        reason: Option<&str>,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
    async fn mark_dv_conversion_failed_fenced(
        &self,
        file_id: i64,
        error: &str,
        finished_at_ms: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError>;
}

/// Durable idempotency and routing for cluster-owned live HLS sessions.
///
/// Capability bytes stay in `session_id`; every mutation additionally fences
/// on the never-reused incarnation plus owner epoch. Implementations bound
/// client-controlled rows before inserting them.
#[async_trait]
pub trait MediaSessionStore: Send + Sync + 'static {
    /// Optional failure attribution cannot create another recovery budget.
    async fn observe_candidate_recovery(
        &self,
        _observation: &CandidateRecoveryObservation,
        _now_ms: i64,
    ) -> Result<Option<CandidateRecoveryMemory>, StoreError> {
        Ok(None)
    }
    async fn candidate_recovery_memory(
        &self,
        _scope: &CandidateRecoveryScope,
    ) -> Result<CandidateRecoveryMemory, StoreError> {
        Ok(CandidateRecoveryMemory::default())
    }
    #[allow(clippy::too_many_arguments)]
    async fn claim_media_session_request(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
        request_fingerprint: &str,
        playback_id: &str,
        incarnation_id: &str,
        now_ms: i64,
        claim_expires_at_ms: i64,
    ) -> Result<MediaSessionRequestClaim, StoreError> {
        Ok(self
            .claim_media_session_request_recording(
                principal,
                request_id,
                request_fingerprint,
                playback_id,
                incarnation_id,
                now_ms,
                claim_expires_at_ms,
                None,
            )
            .await?
            .0)
    }

    /// [`claim_media_session_request`](Self::claim_media_session_request) that
    /// also records the viewer's ask (D3c). With `desired`, the claim that is
    /// `Acquired` (a new row or a re-acquired one) upserts the selection in the
    /// same transaction, under a predicate that matches only *this* claim
    /// (this `incarnation_id`, `starting`, unexpired), and the answer carries
    /// the recorded row. Every other answer (`InFlight`, `Resolved`,
    /// `Conflict`, `Overloaded`) records nothing and carries `None`. The
    /// upsert is [`record_desired_selection`](Self::record_desired_selection)'s
    /// statement, so a repeated digest does not move the revision. Without
    /// `desired` this is the plain claim.
    #[allow(clippy::too_many_arguments)]
    async fn claim_media_session_request_recording(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
        request_fingerprint: &str,
        playback_id: &str,
        incarnation_id: &str,
        now_ms: i64,
        claim_expires_at_ms: i64,
        desired: Option<&crate::domain::DesiredSelectionWrite<'_>>,
    ) -> Result<
        (
            MediaSessionRequestClaim,
            Option<crate::domain::DesiredOwnership>,
        ),
        StoreError,
    >;

    /// The claim row of `request_id`, read only. A retry waiting on an owner
    /// that is still starting reads this between ticks instead of re-running
    /// [`claim_media_session_request`](Self::claim_media_session_request),
    /// which can maintain the session tables and read the routes on the
    /// existing-claim path. It claims again once the row says the owner let
    /// go, resolved, or expired.
    async fn media_session_request_progress(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
    ) -> Result<Option<crate::domain::MediaSessionRequestProgress>, StoreError>;

    /// Bind a Library-channel start's canonical worker recipe to its claimed
    /// durable identity: once before producer placement, so the purpose is
    /// durable before anything can attach, and again with the sealed recipe
    /// the session activates with. Only the incarnation the claim currently
    /// names (state `starting`, unexpired) can write, so a retry that
    /// reacquired the request rebinds the row and a superseded attempt's late
    /// write changes nothing. `false` means no such claim.
    async fn record_library_channel_session_recipe(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
        incarnation_id: &str,
        recipe_json: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    async fn assign_media_session_request_owner(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
        incarnation_id: &str,
        owner_node_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    async fn activate_media_session(
        &self,
        activation: &MediaSessionActivation,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError>;

    /// Server-only, proof-bearing first Source activation. Backends without
    /// the candidate conditional writer remain unavailable.
    ///
    /// An exact-identity guarded write: an `Err` for which
    /// [`StoreError::is_commit_unknown`] holds may have committed. The caller
    /// resolves it by replaying the same incarnation, session, fingerprint,
    /// recipe and response under authority re-derived from a current member
    /// observation (its own new time and lease); the replay commits it or
    /// reads back the committed exact route, and every guard is re-evaluated.
    /// This is the second exact-state class beside the byte-for-byte
    /// idempotent writes: identical identity, re-derived authority.
    async fn activate_source_media_session(
        &self,
        _authority: &crate::sharing_source_sessions::SourceSessionWriteAuthority,
        _activation: &MediaSessionActivation,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
        Ok(None)
    }

    /// B-only remote activation: current Local login/import proof and remote
    /// side binding commit atomically with the ordinary blocked route.
    async fn activate_receiver_media_session(
        &self,
        _authority: &crate::sharing_receiver_sessions::ReceiverSessionWriteAuthority,
        _activation: &MediaSessionActivation,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
        Ok(None)
    }

    /// Plex activation: current login/import/Plex-switch proof and the
    /// `sharing_plex_sessions` row (state `starting`) commit atomically with
    /// the ordinary blocked route. `members` is the cluster's Plex floor
    /// witness; `None` on a single-node store.
    async fn activate_plex_media_session(
        &self,
        _authority: &crate::sharing_plex_sessions::PlexSessionWriteAuthority,
        _activation: &MediaSessionActivation,
        _row: &crate::sharing_plex_sessions::PlexSessionRow,
        _members: Option<&crate::plex_source::PlexSourceMembers>,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
        Ok(None)
    }

    /// Stage a successor that exists without being current.
    ///
    /// `Ok(None)` means the CAS lost, and there are exactly three ways to lose
    /// it: the playback pointer does not name
    /// `expected_predecessor_incarnation_id`, a staged successor already
    /// exists for this playback, or the user is at an admission bound. `Err`
    /// is malformed input and real database faults. Callers never see a bool.
    ///
    /// What it must not do, and what the acceptance tests assert it does not:
    /// run the supersession reap, and move
    /// `media_playback_pointers.updated_at_ms`. Both are things
    /// [`Self::activate_media_session`] does unconditionally, which is why a
    /// preparation cannot be built on it.
    ///
    /// A staged successor counts against the per-user admission cap, and —
    /// unlike an activation — nothing is discounted against it. Activation's
    /// counting queries exclude the incarnation the pointer names because that
    /// one is about to be reaped by the same transaction; a preparation reaps
    /// nothing, so discounting the predecessor would count a slot that is not
    /// being freed and admit one session past the cap. A prepared successor
    /// holds a real encoder slot for the whole preparation window; the price
    /// is that preparing costs a saturated user real headroom, which is the
    /// honest cost of the resource.
    ///
    /// A staged successor also takes its own `job_leases` row at prepare time,
    /// exactly as an activation does. Without one the row can never be renewed
    /// or taken over, so a committed successor would die at the preparation
    /// deadline with no recovery path — acceptance 7 has no answer for that
    /// phase otherwise.
    async fn prepare_media_session(
        &self,
        preparation: &crate::domain::MediaSessionPreparation,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    /// Seal only the first private output choice of an unpublished reserved successor.
    /// Backends without this conditional writer cannot publish first-capture preparations.
    async fn seal_prepared_output(&self, _seal: &PreparedOutputSeal) -> Result<bool, StoreError> {
        Ok(false)
    }

    /// Whether an already-complete seal still holds, by a consistent read of
    /// the same ownership predicate `seal_prepared_output` writes under.
    /// Replaces replaying the complete seal, which changes no column but still
    /// costs a replicated UPDATE. Backends without it report not sealed.
    async fn prepared_output_sealed(&self, _seal: &PreparedOutputSeal) -> Result<bool, StoreError> {
        Ok(false)
    }

    /// Record what a viewer is asking for, and return the ownership that
    /// results.
    ///
    /// Idempotent on the ask rather than on the call. Recording the same
    /// digest again returns the existing row unchanged — the revision does not
    /// move — because a viewer repeating themselves has not changed their
    /// mind, and a revision that advanced on repetition would be the cadence
    /// counter this exists to replace. Recording a different digest advances
    /// the revision by exactly one.
    ///
    /// Written before an intent-changing request is reported accepted, so
    /// there is no window in which a client has been told its new selection
    /// was taken and nothing durable says so.
    async fn record_desired_selection(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        digest: &str,
        canonical_form: &str,
        now_ms: i64,
    ) -> Result<crate::domain::DesiredOwnership, StoreError>;

    /// What this playback is currently asking for, if anything ever said.
    ///
    /// `None` for a playback that predates this row or has never sent an
    /// intent-changing request. Absent is not "unchanged" and not "default":
    /// it is no evidence, and every caller has to treat it that way or an
    /// upgraded node would fence every session that started before it.
    /// Write a playback pointer the way a binary from before `desired_revision`
    /// would: naming only the columns that existed then.
    ///
    /// A test-only shape on a production trait, which is a cost worth naming.
    /// It exists because there is no other way to produce that write from this
    /// binary — every real writer fills the column inside its own statement —
    /// and a fence proved only against writes this binary can make is not
    /// proved against the writer it was built for. The alternative was to test
    /// the trigger as SQL text on one backend and assert nothing at all about
    /// the replicated one, where the same guard has to hold and where a
    /// divergence would surface during a restore.
    ///
    /// It is deliberately not a bypass: it takes no revision, so it cannot be
    /// used to write a pointer *around* the fence, only to attempt the exact
    /// write the fence exists to refuse.
    /// The ask a playback's pointer was written against, as the fence reads it.
    ///
    /// A read rather than a shape: the column is not on `MediaSessionRoute`
    /// and has no business being there — nothing serving a stream needs it —
    /// but a proof that the write chain reaches it does.
    async fn validation_playback_pointer_desired_revision(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
    ) -> Result<Option<i64>, StoreError>;

    async fn validation_write_legacy_playback_pointer(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        incarnation_id: &str,
        now_ms: i64,
    ) -> Result<(), StoreError>;

    async fn desired_selection(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
    ) -> Result<Option<crate::domain::DesiredOwnership>, StoreError>;

    /// Replace one named staged successor with a merged preparation.
    ///
    /// The abort and replacement prepare are one durable mutation. They leave
    /// the playback pointer and its current generation untouched; only the
    /// ordinary preparation commit may advance that pointer. This is the
    /// occupied-slot operation used when subtitle burn work joins successor
    /// work that is already in flight.
    ///
    /// `Ok(Some(route))` means the merged preparation now owns the slot. That
    /// includes an exact retry after the first rejoin succeeded but its owner
    /// crashed before observing the response. `Ok(None)` means the named row
    /// is gone and the caller's own merged preparation is not the staged row;
    /// the caller must re-read the current generation before deriving another
    /// preparation. The merged preparation's expected predecessor must equal
    /// the predecessor recorded by the named ledger row: a pointer advance
    /// never retargets an occupied slot. If that identity differs, or the
    /// named row still owns the slot but the replacement no longer satisfies
    /// prepare admission, the transaction leaves the row intact and returns
    /// `Err`; silently dropping occupied work is not a CAS loss. Malformed
    /// identities and database faults are also `Err`.
    async fn rejoin_media_session_preparation(
        &self,
        staged_incarnation_id: &str,
        preparation: &crate::domain::MediaSessionPreparation,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    /// The staged successor for one playback, if there is one.
    async fn staged_media_session_for_playback(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
    ) -> Result<Option<crate::domain::MediaSessionStagedGeneration>, StoreError>;

    /// Make the staged successor current, in one durable mutation.
    ///
    /// Advances the pointer from the preparation's recorded predecessor to the
    /// staged incarnation, retires that exact predecessor, and clears the
    /// ledger row.
    ///
    /// `Ok(None)` when the pointer no longer names the recorded predecessor.
    /// That case is the whole reason the predecessor is recorded at
    /// preparation time rather than re-read here: a pointer that moved means a
    /// newer player generation exists, and the correct outcome is to **abort
    /// the staged generation, not reap the newer one**. A commit that read the
    /// pointer fresh would do the opposite and would look correct doing it.
    ///
    /// `lease_expires_at_ms` is the successor's boundary as a *serving*
    /// session, and commit is where it has to be supplied. Until now the row
    /// carried the preparation deadline, which is a much shorter clock chosen
    /// for a candidate nobody is watching; a successor promoted without a new
    /// boundary would be ended by maintenance at the moment the preparation
    /// would have expired, taking the playback's pointer with it.
    ///
    /// The request also fences the predecessor on the owner node/epoch the
    /// actor accepted and requires the ledger deadline to remain live in the
    /// pointer transaction. An optional control receipt is stored atomically
    /// with a successful advance for replay after the predecessor retires.
    async fn commit_media_session_preparation(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        request: &crate::domain::MediaSessionPreparationCommitRequest,
    ) -> Result<Option<crate::domain::MediaSessionPreparationCommit>, StoreError>;

    /// Discard the staged successor and leave the current stream authoritative.
    ///
    /// Ends the staged row as `replaced` and clears the ledger row. `replaced`
    /// rather than a new `terminal_reason` value: the CHECK constraint is an
    /// enum and widening it on SQLite is a table rebuild, and an abandoned
    /// successor really was replaced — by the predecessor it never displaced.
    ///
    /// The outcome is a re-read plus a predicate, never `rows_affected`: an
    /// owner retrying an abort after a crash reads back the same ended route
    /// rather than a spurious loss. `Ok(None)` means the named incarnation is
    /// not an aborted successor of this playback — it was never staged, or it
    /// committed and is now current.
    /// The predecessor owner tuple is part of the same mutation, so an old
    /// owner's timer cannot tear down a successor after takeover.
    async fn abort_media_session_preparation(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        request: &crate::domain::MediaSessionPreparationAbortRequest,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    /// Take this epoch's one automatic decoder recovery, if it has not been
    /// taken.
    ///
    /// `Ok(None)` means the budget is gone: either another identity reserved it
    /// first, or this playback already spent it. It is deliberately not
    /// distinguishable from "spent by me on a different failure" at this
    /// signature, because the caller's response is the same either way — do not
    /// install an alternative.
    ///
    /// An exact replay of the same request returns the existing reservation, so
    /// an executor that crashed between reserving and spawning can find out
    /// what it had already decided. A request naming a *different* failure —
    /// another attempt, another decision, another plan, or a different decode
    /// restriction — is not a replay and gets `Ok(None)`: that would be a
    /// second recovery wearing the first one's identity. The restriction is
    /// part of that comparison because the conditional insert does not update
    /// an existing row, so returning `Some` for a request whose restriction was
    /// never persisted would hand the caller a decision the store does not
    /// hold.
    ///
    /// The budget is consumed at reservation and never refunded. Not by
    /// timeout, not by cancellation, not by a crash, not by a failed spawn.
    /// That direction is chosen on purpose: an unbounded retry loop against a
    /// decoder that cannot decode the file is worse for the viewer than one
    /// lost attempt, and every refund path is a way for the loop to come back.
    ///
    /// Implementations must reserve with a single conditional insert. A read
    /// followed by an insert is a race that grants two nodes the same budget,
    /// and a Hiqlite affected-row result cannot be rolled back afterwards.
    async fn reserve_producer_recovery(
        &self,
        request: &crate::domain::ProducerRecoveryRequest,
        now_ms: i64,
    ) -> Result<Option<crate::domain::ProducerRecoveryReservation>, StoreError>;

    /// Record what became of a reserved recovery.
    ///
    /// `Installed` or `Exhausted` only, and only from `Reserved`: the states do
    /// not cycle, because a state that can return to `Reserved` is a refund
    /// with extra steps.
    ///
    /// Fenced on `failed_incarnation_id`, so only the identity that reserved
    /// can settle. Without it, anything holding the three key fields — a stale
    /// node that handled this playback before a handoff, say — could exhaust a
    /// live reservation, and the owner's own later settle would find nothing to
    /// update and read back somebody else's terminal state.
    ///
    /// Idempotent for the same terminal state: an owner that crashed after
    /// settling and settles again gets its reservation back rather than a
    /// silence it cannot tell from a loss. `Ok(None)` means this identity has
    /// no reservation in that state — never reserved, already settled the
    /// *other* way, or not the reserver.
    ///
    /// The restriction is retained through settlement in both directions. An
    /// exhausted recovery still knows which decoder failed, and every later
    /// continuation still has to avoid it.
    async fn settle_producer_recovery(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        recovery_epoch: &str,
        failed_incarnation_id: &str,
        state: crate::domain::ProducerRecoveryState,
        now_ms: i64,
    ) -> Result<Option<crate::domain::ProducerRecoveryReservation>, StoreError>;

    /// What this epoch has already decided, for the paths that must not
    /// re-plan onto a decoder that already failed.
    ///
    /// Read by every ordinary continuation — seek, track change, output
    /// change, automatic reopen, ownership handoff — before resolving a plan
    /// or looking up a cached one.
    async fn producer_recovery_for_epoch(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        recovery_epoch: &str,
    ) -> Result<Option<crate::domain::ProducerRecoveryReservation>, StoreError>;

    /// Validation only: replace one ledger row's stored restriction with an
    /// arbitrary string, bypassing every check this store makes on the way in.
    ///
    /// It is on the trait rather than on one backend because the property it
    /// exists to prove is a *dual-backend* property: a restriction that a later
    /// build wrote and this one cannot read must be a refusal on both stores
    /// and the same kind of refusal, and that state is unreachable through the
    /// ordinary API by construction — everything this build writes, it can read
    /// back. A rule only one backend enforces is precisely the failure this
    /// store's contract suite exists to catch.
    ///
    /// `Ok(false)` when there is no such row.
    async fn validation_corrupt_recovery_restriction(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        recovery_epoch: &str,
        stored: &str,
    ) -> Result<bool, StoreError>;

    async fn settle_media_session_activation(
        &self,
        activation: &MediaSessionActivation,
        settlement: MediaSessionActivationSettlement,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    /// Publish an exact prepared activation after its owner has observed the
    /// serving result. The request remains in-flight until this CAS; replaying
    /// the same resolved request returns its durable route.
    async fn publish_media_session_activation(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
        incarnation_id: &str,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    /// Replace the durable unobserved sentinel with one full, freshly minted
    /// not-before boundary. Exact ownership changes and terminal state fail
    /// closed. A starting request owns activation confirmation, so handoff
    /// recovery cannot arm it even when its claim deadline exceeds the lease.
    /// A concurrent acknowledgement may return an already-ready row.
    async fn arm_media_session_handoff(
        &self,
        incarnation_id: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        publication_ready_at_ms: i64,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    /// Clear one successor's durable publication fence with an exact
    /// acknowledgement or exact armed-boundary proof. Ownership changes,
    /// terminal state, and unrelated incarnations fail closed.
    async fn complete_media_session_handoff(
        &self,
        incarnation_id: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        proof: MediaSessionProjectionCompletion,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    /// Arm the replay-visible fallback for an exact terminal owner after a
    /// definitive post-End observation. Ended routes reuse the publication
    /// column as terminal-projection state because they can no longer serve.
    async fn arm_media_session_terminal_projection(
        &self,
        incarnation_id: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        projection_safe_at_ms: i64,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    /// Persist exact owner acknowledgement or an exact armed-boundary proof
    /// so a later idempotent release does not restart its safety interval.
    async fn complete_media_session_terminal_projection(
        &self,
        incarnation_id: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        proof: MediaSessionProjectionCompletion,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    async fn fail_media_session_request(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
        incarnation_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    async fn media_session_route(
        &self,
        session_id: &str,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    async fn media_session_route_by_incarnation(
        &self,
        incarnation_id: &str,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    /// Resolve the exact route currently named by one player's durable
    /// pointer. Activation uses this read as the predecessor half of its CAS
    /// so commit-unknown reconciliation retains the identity it must fence.
    async fn media_session_route_for_playback(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    /// Bind actual verified family media into the exact active parent recipe.
    /// Existing descriptions are immutable across restoration and owner epochs.
    async fn bind_continuous_family(
        &self,
        generation: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        description: &ContinuousFamilyDescription,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    /// Read the durable rendition transaction facts with their CAS revision.
    async fn quality_ledger(
        &self,
        generation: &str,
    ) -> Result<Option<QualityLedgerSnapshot>, StoreError>;

    /// Exact scheduled/appended dependencies, retained independently of live
    /// producer state. On lookup failure, callers must retain existing media.
    async fn quality_reserved_intervals(
        &self,
        rendition_id: &str,
    ) -> Result<Vec<crate::playback::continuous_quality::QualityInterval>, StoreError>;

    /// Publish only under the exact active parent owner and observed revision.
    /// Takeover may advance epoch, but may not replace the attachment identity.
    async fn write_quality_ledger(
        &self,
        ledger: &crate::playback::continuous_quality::QualityLedger,
        owner_node_id: &str,
        expected_revision: i64,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    /// Reduce late completed append/presentation/disposal facts after End.
    /// Cannot create a ledger, Prepare, schedule new media, or replace old pins.
    /// The exact old JSON/revision and terminal parent owner fence the write.
    async fn write_terminal_quality_transition(
        &self,
        expected: &QualityLedgerSnapshot,
        request: &crate::playback::continuous_quality::QualityTransitionRequest,
        owner_node_id: &str,
        now_ms: i64,
    ) -> Result<Option<crate::playback::continuous_quality::QualityTransitionReceipt>, StoreError>;

    /// Record independent target cancellation under the exact current owner.
    /// At most 128 receipts belong to a generation; settled receipts for an
    /// older recipe revision of the same client lifetime are pruned first.
    /// Replays preserve the first timestamps and outcome; no parent session
    /// or cache pin is changed.
    async fn request_quality_cancellation(
        &self,
        receipt: &QualityCancellationReceipt,
    ) -> Result<Option<QualityCancellationReceipt>, StoreError>;

    async fn quality_cancellation_receipt(
        &self,
        receipt_key: &str,
    ) -> Result<Option<QualityCancellationReceipt>, StoreError>;

    /// Mark cleanup proven for this exact receipt; cannot change its identity.
    /// Accepted from the receipt's owner, or from the parent's current live
    /// owner after a takeover.
    async fn settle_quality_cancellation(
        &self,
        receipt_key: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    /// A cancelled recipe intent may not be restaged by cadence or takeover.
    async fn quality_intent_cancelled(
        &self,
        generation: &str,
        client_instance_id: &str,
        lifetime_id: &str,
        recipe_revision: i64,
    ) -> Result<bool, StoreError>;

    /// Atomically store the first exact terminal-control acknowledgement and
    /// fence that exact owner route as ended. A conflicting identity/sequence
    /// cannot replace the winner or end the route; repeating the identical
    /// write is idempotent.
    async fn record_media_session_terminal_ack(
        &self,
        acknowledgement: &crate::domain::MediaSessionTerminalAck,
    ) -> Result<bool, StoreError>;

    /// Read an unexpired terminal acknowledgement for an exact capability.
    async fn media_session_terminal_ack(
        &self,
        session_id: &str,
        now_ms: i64,
    ) -> Result<Option<crate::domain::MediaSessionTerminalAck>, StoreError>;

    /// Exact current Source owner only. Does not publish or authorize takeover.
    async fn renew_source_media_session(
        &self,
        _authority: &crate::sharing_source_sessions::SourceOwnedRouteAuthority,
        _renewal: &MediaSessionRenewal,
        _now_ms: i64,
        _lease_expires_at_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        Ok(None)
    }

    async fn renew_media_sessions(
        &self,
        owner_node_id: &str,
        renewals: &[MediaSessionRenewal],
        now_ms: i64,
        lease_expires_at_ms: i64,
    ) -> Result<Vec<String>, StoreError>;

    /// Read a bounded, oldest-first inventory of expired active routes that a
    /// survivor may independently prove it can reproduce. `after` is an
    /// exclusive keyset cursor in `(lease_expires_at_ms, incarnation_id)`
    /// order, allowing a bounded caller to make progress past routes it must
    /// refuse without mutating those still-authoritative routes.
    ///
    /// The same statement reads both takeover switches and answers
    /// [`TakeoverInventory::Disabled`](crate::domain::TakeoverInventory) when
    /// either is off, so a caller whose own view of the switches is stale
    /// cannot start work the authority has switched off.
    async fn expired_media_sessions(
        &self,
        now_ms: i64,
        after: Option<crate::domain::MediaSessionTakeoverCursor>,
        limit: usize,
    ) -> Result<crate::domain::TakeoverInventory, StoreError>;

    /// Atomically transfer an exact expired owner epoch and its lease fence.
    /// A racing survivor, delete, renewal, or maintenance pass makes the CAS
    /// return `None` rather than publishing a second owner.
    async fn claim_media_session_takeover(
        &self,
        takeover: &MediaSessionTakeover,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    /// End only the exact incarnation/owner epoch/lease boundary named by
    /// `end`. A same-epoch renewal after the caller's read defeats the CAS.
    ///
    /// This is the lease-loss counterpart to takeover's CAS.  It is
    /// idempotent for an already-ended matching incarnation and returns
    /// `None` when ownership advanced before cleanup reached the Store.
    async fn end_media_session_if_owner(
        &self,
        end: &crate::domain::MediaSessionEnd,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    async fn end_media_session(
        &self,
        session_id: &str,
        terminal_reason: &str,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError>;

    async fn maintain_media_sessions(&self, now_ms: i64) -> Result<(), StoreError>;

    async fn owned_media_sessions(
        &self,
        owner_node_id: &str,
        now_ms: i64,
    ) -> Result<Vec<OwnedMediaSessionLease>, StoreError>;

    /// Whether this node's own replica holds an active session owned by
    /// `owner_node_id` whose lease outlives `now_ms`, read without consensus
    /// and without a leader round trip. Every row
    /// [`owned_media_sessions`](Self::owned_media_sessions) returns satisfies
    /// it, so `false` means the authoritative inventory would be empty on
    /// this replica.
    ///
    /// A hint in both directions and never an authorization: `false` can be
    /// a replica that has not applied a takeover yet, `true` a row the
    /// inventory's other predicates exclude. The lease loop uses it only to
    /// decide whether the inventory is owed on a tick when this process runs
    /// and remembers no session; the inventory and the renewals stay the only
    /// things that act.
    async fn owned_media_sessions_hint(
        &self,
        owner_node_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
}

/// Node-local fragment indexes.
///
/// Like [`PlaybackTelemetryStore`], these rows describe what one machine's
/// ffmpeg produced from one machine's copy of a file, and must never be
/// submitted to Raft: an index is a list of output byte counts, and
/// [`crate::segplan::match_landing`] compares exactly those numbers to decide
/// where a repositioned producer landed. One node's answer governing another
/// node's bytes would put a viewer in the wrong part of the film with nothing
/// to report it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FragmentIndexValidationBackfill {
    pub validated: u64,
    pub refused: u64,
    pub gone: u64,
    pub remaining: u64,
}

/// Bound one metadata projection's connection lease, including audiobook pages.
pub const FRAGMENT_INDEX_STATUS_CHUNK: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IndexPresence {
    Ready,
    Unverified,
    Absent,
}

#[derive(Clone, Debug)]
pub struct FragmentIndexStatus {
    pub file_id: i64,
    pub argv_fingerprint: String,
    pub presence: IndexPresence,
    /// Zero unless this revision's publication proof still matches.
    pub fragments: u32,
    pub outcome: Option<crate::segplan::FragmentIndexOutcome>,
}

/// Test-only decoder counter scoped to one owned file-backed database.
/// Its strong handle controls the registration lifetime; parallel tests on
/// other databases cannot affect its positive/negative control.
#[cfg(any(test, feature = "fixtures"))]
pub fn fragment_index_unpack_counter(
    database: &std::path::Path,
) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    fragindex::unpack_counter(database)
}

#[async_trait]
pub trait FragmentIndexStore: Send + Sync + 'static {
    /// Metadata-only badge answers in input order, including duplicates.
    /// The validation marker proves the payload; no packed rows leave SQLite.
    /// Callers chunk at [`FRAGMENT_INDEX_STATUS_CHUNK`].
    async fn fragment_index_status(
        &self,
        wanted: &[(i64, crate::segplan::SourceIdentity)],
    ) -> Result<Vec<FragmentIndexStatus>, StoreError>;

    /// Store or replace one file's index.
    async fn put_fragment_index(
        &self,
        file_id: i64,
        index: &crate::segplan::FragmentIndex,
    ) -> Result<(), StoreError>;

    /// The stored index, but only when it still describes this source.
    ///
    /// Invalidation is by mismatch rather than by deletion: a changed file or
    /// a changed video pipeline simply stops matching, so nothing has to
    /// notice the change and nothing can fail to.
    async fn fragment_index(
        &self,
        file_id: i64,
        identity: &crate::segplan::SourceIdentity,
    ) -> Result<Option<crate::segplan::FragmentIndex>, StoreError>;

    /// Validate one bounded page of legacy rows in this node's local store.
    /// The pass marks structural refusals but never deletes an index.
    async fn validate_fragment_index_page(
        &self,
        limit: u32,
    ) -> Result<FragmentIndexValidationBackfill, StoreError>;

    /// Drop one file's index. `true` when a row was there.
    async fn forget_fragment_index(&self, file_id: i64) -> Result<bool, StoreError>;

    /// Whether this node's own index table holds any index — for any video
    /// pipeline — for the file's source at `source_size`/`source_mtime`.
    ///
    /// Node-local, like every row here. The subtitle-source store reads it to
    /// say why a lookup found no directory: an index built on this node means
    /// the pass that keeps PGS tracks ran here.
    async fn holds_fragment_index_for_source(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
    ) -> Result<bool, StoreError>;

    /// Record that this identity could not be indexed, and answer when it may
    /// be attempted again.
    ///
    /// The counterpart of [`FragmentIndexStore::put_fragment_index`], and the
    /// reason it exists is that a refusal used to be a log line: the
    /// background pass logged "fragment index incomplete", moved its cursor
    /// on, and spent the same whole-file read again on the next wrap of the
    /// library — while every session for that title answered
    /// `vod_index_pending` with nothing anywhere saying why.
    async fn record_fragment_index_outcome(
        &self,
        file_id: i64,
        source: &crate::segplan::SourceIdentity,
        refusal: crate::segplan::IndexRefusal,
        reason: &str,
    ) -> Result<crate::segplan::FragmentIndexOutcome, StoreError>;

    #[allow(clippy::too_many_arguments)]
    async fn record_fragment_index_typed_outcome(
        &self,
        file_id: i64,
        source: &crate::segplan::SourceIdentity,
        code: crate::content_analysis::IndexFailureCode,
        transient_allowlisted: bool,
        reason: &str,
        rows: u32,
        diagnostic: &crate::content_analysis::IndexDiagnostic,
        max_attempts: u32,
    ) -> Result<crate::segplan::FragmentIndexOutcome, StoreError>;

    /// The recorded refusal for this identity, if it still describes this
    /// source. Invalidated by mismatch, exactly like the index itself.
    async fn fragment_index_outcome(
        &self,
        file_id: i64,
        identity: &crate::segplan::SourceIdentity,
    ) -> Result<Option<crate::segplan::FragmentIndexOutcome>, StoreError>;

    /// File ids this node holds node-local VOD rows for — indexes, plans, or
    /// both. Bounded, and ordered so a sweep makes progress across ticks.
    ///
    /// The sweep this feeds cannot be a hook inside `delete_files`. That is a
    /// *replicated* write, while these rows live in each node's own sidecar
    /// and share no transaction with it — so a hook there would only ever
    /// clean the node that happened to run the delete, and would miss every
    /// node that was down at the time. Asking each node what it holds and
    /// checking those ids against the replicated `files` table converges
    /// everywhere, on each node's own schedule.
    async fn vod_row_file_ids(&self, limit: i64) -> Result<Vec<i64>, StoreError>;

    /// Which of `file_ids` still exist in the replicated `files` table.
    async fn surviving_file_ids(&self, file_ids: &[i64]) -> Result<Vec<i64>, StoreError>;
}

/// Node-local rendition plans.
///
/// Node-local for [`FragmentIndexStore`]'s reason, and persisted for a
/// different one. An index is a measurement: lose it and it is rebuilt from
/// the file. A plan is a *decision* — ledger D10 makes it normative, and a
/// client holds a playlist naming its boundaries by index. Re-deriving one is
/// not a cheaper way to the same answer, because [`crate::fmp4::CutPolicy`] is
/// built from tuning constants a release may change while the file, the
/// pipeline and the index all stay identical. See
/// [`crate::store::renditionplan`].
#[async_trait]
pub trait RenditionPlanStore: Send + Sync + 'static {
    /// Store a plan unless the key already has one. `true` when this call is
    /// the one that stored it.
    ///
    /// Not an upsert, and that is the point: the first plan written under a
    /// key is the plan. A rendition whose boundaries must genuinely differ
    /// gets a different key.
    async fn put_rendition_plan(
        &self,
        rendition_key: &str,
        file_id: i64,
        plan: &crate::segplan::SegmentPlan,
        source: &crate::segplan::SourceIdentity,
    ) -> Result<bool, StoreError>;

    /// The stored plan, but only when it still describes this source.
    async fn rendition_plan(
        &self,
        rendition_key: &str,
        source: &crate::segplan::SourceIdentity,
    ) -> Result<Option<crate::segplan::SegmentPlan>, StoreError>;

    /// Drop exactly one rendition plan by its immutable rendition key.
    /// Answers whether a row existed. Process-generation cache reconciliation
    /// uses this instead of deleting every valid copy/current plan for a file.
    async fn forget_rendition_plan(&self, rendition_key: &str) -> Result<bool, StoreError>;

    /// Drop every rendition plan for a file. Answers how many went.
    async fn forget_rendition_plans(&self, file_id: i64) -> Result<usize, StoreError>;
}

/// Replicated semantic timeline annotations.
///
/// Unlike [`FragmentIndexStore`], these rows are small, correctable decisions
/// and therefore belong in the authority store rather than a node sidecar.
#[async_trait]
pub trait TimelineAnnotationStore: Send + Sync + 'static {
    /// Replace the automatic annotation set after validating its complete
    /// source identity and timeline bounds.
    async fn put_timeline_annotation_set(
        &self,
        file_id: i64,
        duration_ms: i64,
        set: &crate::segplan::TimelineAnnotationSet,
    ) -> Result<(), StoreError>;

    /// Publish a request-path fallback without overwriting a generation that
    /// another worker published for the same source while the probe ran. A
    /// stale row for a different physical or detector identity may be replaced.
    async fn put_timeline_annotation_set_if_missing(
        &self,
        file_id: i64,
        duration_ms: i64,
        set: &crate::segplan::TimelineAnnotationSet,
    ) -> Result<bool, StoreError>;

    /// Return the set only when it describes the caller's current source.
    async fn timeline_annotation_set(
        &self,
        file_id: i64,
        source: &crate::segplan::SourceIdentity,
    ) -> Result<Option<crate::segplan::TimelineAnnotationSet>, StoreError> {
        Ok(self
            .timeline_annotation_set_with_evidence(file_id, source)
            .await?
            .map(|(set, _)| set))
    }

    /// Compose manual corrections over the matching base set and report whether
    /// that base was published with chapter evidence.
    async fn timeline_annotation_set_with_evidence(
        &self,
        file_id: i64,
        source: &crate::segplan::SourceIdentity,
    ) -> Result<Option<(crate::segplan::TimelineAnnotationSet, bool)>, StoreError>;

    async fn forget_timeline_annotation_set(&self, file_id: i64) -> Result<bool, StoreError>;

    /// Set or correct one administrator-owned boundary. The store assigns the
    /// monotonic revision; the caller-supplied annotation is validated but its
    /// placeholder revision is not trusted.
    async fn set_manual_timeline_annotation(
        &self,
        file_id: i64,
        duration_ms: i64,
        source: &crate::segplan::SourceIdentity,
        annotation: &crate::segplan::TimelineAnnotation,
        generation_id: &str,
    ) -> Result<u64, StoreError>;

    /// Discard exactly the separately confirmed revision. A stale UI cannot
    /// delete a correction made after it loaded the item.
    async fn discard_manual_timeline_annotation(
        &self,
        file_id: i64,
        source: &crate::segplan::SourceIdentity,
        kind: crate::segplan::AnnotationKind,
        expected_revision: u64,
    ) -> Result<bool, StoreError>;
}

/// The full storage boundary — what plurxd holds as `Arc<dyn Store>`.
pub trait Store:
    crate::live_tv_resource::LiveTvResourceStore
    + adaptive_resource_attempts::AdaptiveResourceAttemptStore
    + SharingStore
    + SharingCatalogueStore
    + SharingFileLocatorStore
    + SharingPurposeKeyStore
    + SharingSourceArtworkStore
    + SharingSourceCatalogueStore
    + SharingSourceDetailsStore
    + SharingReceiverSessionStore
    + PlexSessionStore
    + SharingIngressCustodyStore
    + SharingReceiverDeliveryStore
    + SharingReceiverIngressStore
    + SharingReceiverProgressStore
    + SharingReceiverRetirementStore
    + SharingSourceSessionStore
    + SharingSourceIngressCustodyStore
    + SettingsStore
    + JellyfinCatalogStore
    + JellyfinIdentityStore
    + JellyfinLoginStore
    + JellyfinPlayStore
    + BackgroundJobStore
    + DvConversionStore
    + MetricsStore
    + UserStore
    + ApiKeyStore
    + LibraryStore
    + LibraryChannelStore
    + DvrStore
    + MediaStore
    + ClassificationStore
    + WatchStore
    + ReadingStore
    + AnnotationStore
    + CurationStore
    + TraktStore
    + PlexAccountStore
    + WatchedOutboxStore
    + TranscodeCacheStore
    + SharedCacheStore
    + PretranscodeJobStore
    + OfflinePackageStore
    + FileGrantStore
    + PlaybackHandoffStore
    + DeviceSignInStore
    + DelegationStore
    + AccessTokenStore
    + BingeStore
    + RemoteStore
    + InvitationStore
    + PlaybackTelemetryStore
    + NetworkPriorStore
    + FragmentIndexStore
    + ClusterFragmentIndexStore
    + RenditionPlanStore
    + TimelineAnnotationStore
    + CoordinationStore
    + FencedPublicationStore
    + MediaSessionStore
    + Send
    + Sync
    + 'static
{
}

impl<T> Store for T where
    T: crate::live_tv_resource::LiveTvResourceStore
        + adaptive_resource_attempts::AdaptiveResourceAttemptStore
        + SharingStore
        + SharingCatalogueStore
        + SharingFileLocatorStore
        + SharingPurposeKeyStore
        + SharingSourceArtworkStore
        + SharingSourceCatalogueStore
        + SharingSourceDetailsStore
        + SharingReceiverSessionStore
        + PlexSessionStore
        + SharingIngressCustodyStore
        + SharingReceiverDeliveryStore
        + SharingReceiverIngressStore
        + SharingReceiverProgressStore
        + SharingReceiverRetirementStore
        + SharingSourceSessionStore
        + SharingSourceIngressCustodyStore
        + SettingsStore
        + JellyfinCatalogStore
        + JellyfinIdentityStore
        + JellyfinLoginStore
        + JellyfinPlayStore
        + BackgroundJobStore
        + DvConversionStore
        + MetricsStore
        + UserStore
        + ApiKeyStore
        + LibraryStore
        + LibraryChannelStore
        + DvrStore
        + MediaStore
        + ClassificationStore
        + ClassificationStore
        + WatchStore
        + ReadingStore
        + AnnotationStore
        + CurationStore
        + TraktStore
        + PlexAccountStore
        + WatchedOutboxStore
        + TranscodeCacheStore
        + SharedCacheStore
        + PretranscodeJobStore
        + OfflinePackageStore
        + FileGrantStore
        + PlaybackHandoffStore
        + DeviceSignInStore
        + DelegationStore
        + AccessTokenStore
        + BingeStore
        + RemoteStore
        + InvitationStore
        + PlaybackTelemetryStore
        + NetworkPriorStore
        + FragmentIndexStore
        + ClusterFragmentIndexStore
        + RenditionPlanStore
        + TimelineAnnotationStore
        + CoordinationStore
        + FencedPublicationStore
        + MediaSessionStore
        + Send
        + Sync
        + 'static
{
}

/// Reopen the immutable fragment-index generation selected by the daemon
/// after every advertised holder failed to supply a valid blob.
///
/// This named boundary is the exact transition used by the VOD no-holder
/// arm. Keeping it in `plurx-core` lets the backend-neutral contract execute
/// that production transition against both SQLite and the three-voter store,
/// instead of testing only the lower-level primitive and assuming the daemon
/// calls it the same way.
pub async fn requeue_cluster_fragment_index_after_no_holder(
    store: &dyn Store,
    replacement: &NewClusterFragmentIndexJob,
) -> Result<bool, StoreError> {
    store.requeue_cluster_fragment_index(replacement).await
}

/// Per-request replicated Store operation counts populated by `TimedClient`.
///
/// The HTTP daemon installs one of these around a matched request. Background
/// work and SQLite requests have no scope, so recording remains a cheap no-op.
/// Keeping the scope here, at the Store boundary, prevents route handlers from
/// having to guess how many physical local, authority, or write operations a
/// high-level Store method performed.
#[derive(Clone)]
pub struct HttpStoreOperationCounts {
    counts: std::sync::Arc<[std::sync::atomic::AtomicU64; 3]>,
    watch_reads: std::sync::Arc<std::sync::atomic::AtomicU64>,
    index_status_calls: std::sync::Arc<std::sync::atomic::AtomicU64>,
    cluster_index_availability_calls: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Summed wall time of the counted operations, in nanoseconds. Operations
    /// a request runs concurrently each add their own time, so this can
    /// exceed the request's elapsed time; on the serial create path it is
    /// the share of the handler spent waiting on the Store.
    store_nanos: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// The same operations split by the Store method that issued them.
    methods: std::sync::Arc<std::sync::Mutex<MethodOperationCounts>>,
    /// Folds [`Self::methods`] into a process-wide by-method family once,
    /// when the last clone of these counts is dropped. See
    /// [`HttpStoreOperationCounts::fold_methods_into`].
    flush: std::sync::Arc<MethodFlush>,
}

impl Default for HttpStoreOperationCounts {
    fn default() -> Self {
        let methods = std::sync::Arc::<std::sync::Mutex<MethodOperationCounts>>::default();
        Self {
            counts: std::sync::Arc::default(),
            watch_reads: std::sync::Arc::default(),
            index_status_calls: std::sync::Arc::default(),
            cluster_index_availability_calls: std::sync::Arc::default(),
            store_nanos: std::sync::Arc::default(),
            flush: std::sync::Arc::new(MethodFlush {
                methods: std::sync::Arc::clone(&methods),
                sink: std::sync::Mutex::new(None),
            }),
            methods,
        }
    }
}

/// Where a scope's by-method counts go when its last holder is gone.
type MethodSink = Box<dyn FnOnce(&[(&'static str, [u64; 3])]) + Send>;

/// Folding at the last drop, not when the request's handler returns, is what
/// makes the by-method families add up: an operation a detached task makes
/// after the response, or one made by a request whose future was dropped
/// (the client went away), is still folded, exactly once. A scope nobody
/// gave a sink (one made outside any request, as
/// [`spawn_in_http_store_scope`] does when there is no request) folds into
/// the background table.
struct MethodFlush {
    methods: std::sync::Arc<std::sync::Mutex<MethodOperationCounts>>,
    sink: std::sync::Mutex<Option<MethodSink>>,
}

impl Drop for MethodFlush {
    fn drop(&mut self) {
        let methods: Vec<(&'static str, [u64; 3])> = self
            .methods
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_method
            .iter()
            .map(|(method, counts)| (*method, *counts))
            .collect();
        let sink = self
            .sink
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if methods.is_empty() {
            return;
        }
        match sink {
            Some(sink) => sink(&methods),
            #[cfg(feature = "hiqlite-store")]
            None => hiqlite::fold_into_background(&methods),
            // Without the replicated backend nothing is ever counted here.
            #[cfg(not(feature = "hiqlite-store"))]
            None => {}
        }
    }
}

/// The most distinct Store-method labels one request records. A request that
/// touches more folds the rest into [`METHOD_OVERFLOW_LABEL`], so a request's
/// map (and the `methods=` log line built from it) is bounded whatever the
/// call graph does. The widest request measured touches fewer than 40.
pub const MAX_METHODS_PER_REQUEST: usize = 128;

/// The label the operations of a request's 129th and later distinct methods
/// are counted under.
pub const METHOD_OVERFLOW_LABEL: &str = "other";

/// Operations by Store method for one request: (local, authority, write)
/// in [`HttpStoreOperationCounts::snapshot`]'s class order.
#[derive(Default)]
struct MethodOperationCounts {
    by_method: std::collections::BTreeMap<&'static str, [u64; 3]>,
}

#[cfg(any(test, feature = "hiqlite-store"))]
impl MethodOperationCounts {
    fn record(&mut self, method: &'static str, class_index: usize) {
        // A request keeps its first MAX_METHODS_PER_REQUEST methods and the
        // overflow label beside them.
        self.record_capped(method, class_index, MAX_METHODS_PER_REQUEST + 1);
    }

    /// Record under an exact bound: the map never holds more than `cap`
    /// keys, the overflow label included. A new method is admitted while a
    /// slot is left for [`METHOD_OVERFLOW_LABEL`]; past that it is counted
    /// under the overflow label, so the counts always sum to the operations
    /// recorded.
    fn record_capped(&mut self, method: &'static str, class_index: usize, cap: usize) {
        self.record_capped_n(method, class_index, 1, cap);
    }

    /// [`Self::record_capped`] for `count` operations at once.
    fn record_capped_n(
        &mut self,
        method: &'static str,
        class_index: usize,
        count: u64,
        cap: usize,
    ) {
        let key = if self.by_method.contains_key(method) || self.by_method.len() + 1 < cap {
            method
        } else {
            METHOD_OVERFLOW_LABEL
        };
        let cell = self.by_method.entry(key).or_default();
        cell[class_index] = cell[class_index].saturating_add(count);
    }
}

impl HttpStoreOperationCounts {
    /// Physical node-local projection leases inside this request, on either
    /// backend. This is not a SQL-statement or replicated-operation count.
    #[must_use]
    pub fn index_status_calls(&self) -> u64 {
        self.index_status_calls
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Batched cluster-artifact availability reads inside this request, on
    /// either backend: one per
    /// [`ClusterFragmentIndexStore::cluster_fragment_index_availability`]
    /// call, whatever the number of probes in it.
    #[must_use]
    pub fn cluster_index_availability_calls(&self) -> u64 {
        self.cluster_index_availability_calls
            .load(std::sync::atomic::Ordering::Relaxed)
    }
    #[must_use]
    pub fn snapshot(&self) -> [u64; 3] {
        use std::sync::atomic::Ordering;

        std::array::from_fn(|index| self.counts[index].load(Ordering::Relaxed))
    }

    /// Watch-state reads the Store performed inside this request (K-04 M3),
    /// on either backend: one per statement a [`WatchStore`] read method
    /// sends to the replicated store, Authority or local, and one per
    /// connection checkout on SQLite. Catalogue queries that merely filter by
    /// watch state are catalogue reads and are not counted here.
    #[must_use]
    pub fn watch_reads(&self) -> u64 {
        self.watch_reads.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// [`Self::snapshot`] split by the Store method that issued each
    /// operation, sorted by method name; each entry is `(method, [local,
    /// authority, write])`. The entries sum to [`Self::snapshot`]. A method
    /// beyond [`MAX_METHODS_PER_REQUEST`] distinct ones is counted under
    /// [`METHOD_OVERFLOW_LABEL`].
    #[must_use]
    pub fn method_snapshot(&self) -> Vec<(&'static str, [u64; 3])> {
        let methods = self
            .methods
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        methods
            .by_method
            .iter()
            .map(|(method, counts)| (*method, *counts))
            .collect()
    }

    /// What this request did since `before`, a snapshot taken earlier from
    /// [`Self::method_snapshot`], by Store method; only methods that did
    /// something. The create budget line and the owner's start line log
    /// this, so they describe their own window and not the whole request.
    #[must_use]
    pub fn method_snapshot_since(
        &self,
        before: &[(&'static str, [u64; 3])],
    ) -> Vec<(&'static str, [u64; 3])> {
        self.method_snapshot()
            .into_iter()
            .filter_map(|(method, now)| {
                let was = before
                    .iter()
                    .find(|(name, _)| *name == method)
                    .map_or([0; 3], |(_, counts)| *counts);
                let delta = std::array::from_fn(|class| now[class].saturating_sub(was[class]));
                (delta != [0; 3]).then_some((method, delta))
            })
            .collect()
    }

    /// Send these counts, split by method, to `sink` once, when the last
    /// clone of them is dropped — after the handler and after any task it
    /// spawned in this scope have finished. Without a sink they fold into
    /// the process-wide background table. Replaces any earlier sink.
    pub fn fold_methods_into(
        &self,
        sink: impl FnOnce(&[(&'static str, [u64; 3])]) + Send + 'static,
    ) {
        *self
            .flush
            .sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(sink));
    }

    /// Summed wall time of every operation counted in [`Self::snapshot`].
    #[must_use]
    pub fn store_time(&self) -> std::time::Duration {
        std::time::Duration::from_nanos(self.store_nanos.load(std::sync::atomic::Ordering::Relaxed))
    }

    #[cfg(any(test, feature = "hiqlite-store"))]
    fn record(&self, class_index: usize, method: &'static str, elapsed: std::time::Duration) {
        use std::sync::atomic::Ordering;

        self.methods
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(method, class_index);
        let _ =
            self.counts[class_index].try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                (current != u64::MAX).then(|| current.saturating_add(1))
            });
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        let _ = self
            .store_nanos
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                Some(current.saturating_add(nanos))
            });
    }
}

/// Render [`HttpStoreOperationCounts::method_snapshot`]-shaped counts as the
/// `method=authority/local/write` list a log line carries, in the order the
/// create budget line prints its totals.
#[must_use]
pub fn format_method_counts(methods: &[(&'static str, [u64; 3])]) -> String {
    methods
        .iter()
        .map(|(method, [local, authority, write])| format!("{method}={authority}/{local}/{write}"))
        .collect::<Vec<_>>()
        .join(",")
}

tokio::task_local! {
    static HTTP_STORE_OPERATION_COUNTS: HttpStoreOperationCounts;
}

/// Capture the active request accounting without replacing its attribution.
#[must_use]
pub fn current_http_store_operations() -> Option<HttpStoreOperationCounts> {
    HTTP_STORE_OPERATION_COUNTS.try_with(Clone::clone).ok()
}

/// Scope one HTTP request so replicated Store operations can be attributed
/// after its response is ready without putting route labels in `plurx-core`.
pub fn scope_http_store_operations<T>(
    counts: HttpStoreOperationCounts,
    future: impl std::future::Future<Output = T>,
) -> impl std::future::Future<Output = T> {
    // Keep task-local polling from placing the request state machine on the stack.
    HTTP_STORE_OPERATION_COUNTS.scope(counts, Box::pin(future))
}

/// Spawn a detached task that counts its Store operations into the request
/// that spawned it. A task-local scope is not inherited by `tokio::spawn`, so
/// a bare spawn makes every operation inside it count nowhere, and an absent
/// operation looks like a saved one. `make` gets the request's counts (a fresh
/// set outside any request) so the task can report its own window with
/// [`HttpStoreOperationCounts::method_snapshot_since`].
pub fn spawn_in_http_store_scope<F, Fut>(make: F) -> tokio::task::JoinHandle<Fut::Output>
where
    F: FnOnce(HttpStoreOperationCounts) -> Fut,
    Fut: std::future::Future + Send + 'static,
    Fut::Output: Send + 'static,
{
    let counts = current_http_store_operations().unwrap_or_default();
    tokio::spawn(scope_http_store_operations(counts.clone(), make(counts)))
}

/// Count one replicated operation into the current request. Returns whether
/// a request scope took it: an operation outside any scope is the caller's to
/// attribute as background work.
#[cfg(any(test, feature = "hiqlite-store"))]
pub(super) fn record_http_store_operation(
    class_index: usize,
    method: &'static str,
    elapsed: std::time::Duration,
) -> bool {
    HTTP_STORE_OPERATION_COUNTS
        .try_with(|counts| counts.record(class_index, method, elapsed))
        .is_ok()
}

/// Count one watch-state read into the current request, if any. Called by
/// both backends at the one place each issues a watch read.
pub(super) fn record_http_watch_read() {
    let _ = HTTP_STORE_OPERATION_COUNTS.try_with(|counts| {
        counts
            .watch_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    });
}

pub(super) fn record_http_index_status_call() {
    let _ = HTTP_STORE_OPERATION_COUNTS.try_with(|counts| {
        counts
            .index_status_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    });
}

pub(super) fn record_http_cluster_index_availability_call() {
    let _ = HTTP_STORE_OPERATION_COUNTS.try_with(|counts| {
        counts
            .cluster_index_availability_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    });
}

/// Both halves of [`WatchStore::watch_summary`].
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct WatchSummary {
    /// [`WatchStore::watch_map`]'s rows for the requested items.
    pub watch: Vec<(i64, WatchState)>,
    /// [`WatchStore::watch_rollups`]'s answer: every requested container,
    /// `0/0` when nothing playable sits under it.
    pub rollups: std::collections::HashMap<i64, WatchRollup>,
}

/// Both rails of [`WatchStore::progress_rails`].
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct ProgressRails {
    pub continue_watching: Vec<InProgressItem>,
    pub next_up: Vec<RecentItem>,
}

/// The watch-state commit position acknowledged inside one HTTP request
/// (K-04 M2), offered to the client as `X-Plurx-Commit-Index`.
///
/// Only a request whose every watch write reported its Raft log index has a
/// position to offer: echoing the index of one write while another in the
/// same request is unknown would let a peer serve a read that misses the
/// unknown one. Such a request says so instead ([`CommitIndexOffer::Unknown`]),
/// because silence would leave the client echoing the index of its previous
/// write, which is older than the one it was just told succeeded.
#[derive(Clone, Default)]
pub struct HttpWatchWriteAck {
    state: std::sync::Arc<HttpWatchWriteAckState>,
}

#[derive(Default)]
struct HttpWatchWriteAckState {
    max_index: std::sync::atomic::AtomicU64,
    unprovable: std::sync::atomic::AtomicBool,
}

/// What one response says about the watch writes its request made, as
/// `X-Plurx-Commit-Index` (K-04 M2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitIndexOffer {
    /// Every watch write in the request reported its Raft log index; this is
    /// the highest. The client echoes it as `X-Plurx-Read-After`.
    Index(u64),
    /// At least one watch write's index is unknown: an older leader or a
    /// proxy answered it, or it failed and may still commit. The client must
    /// drop the index it holds, so its next reads go to Authority.
    Unknown,
}

impl HttpWatchWriteAck {
    /// The index to offer, if every watch write in the request reported one.
    #[must_use]
    pub fn commit_index(&self) -> Option<u64> {
        match self.offer() {
            Some(CommitIndexOffer::Index(index)) => Some(index),
            Some(CommitIndexOffer::Unknown) | None => None,
        }
    }

    /// What the response says: nothing when the request made no watch
    /// write, the highest index when every one reported it, and
    /// [`CommitIndexOffer::Unknown`] otherwise.
    #[must_use]
    pub fn offer(&self) -> Option<CommitIndexOffer> {
        use std::sync::atomic::Ordering;

        if self.state.unprovable.load(Ordering::Acquire) {
            return Some(CommitIndexOffer::Unknown);
        }
        let index = self.state.max_index.load(Ordering::Acquire);
        (index > 0).then_some(CommitIndexOffer::Index(index))
    }

    /// Record one acknowledged watch write. Exposed so HTTP-layer tests can
    /// drive the response header without a replicated store.
    pub fn record(&self, log_index: Option<u64>) {
        use std::sync::atomic::Ordering;

        match log_index {
            Some(index) => {
                self.state.max_index.fetch_max(index, Ordering::AcqRel);
            }
            None => self.state.unprovable.store(true, Ordering::Release),
        }
    }
}

tokio::task_local! {
    static HTTP_WATCH_WRITE_ACK: HttpWatchWriteAck;
}

/// Scope one HTTP request so the watch writes it acknowledges can be offered
/// back to the client after its response is ready.
pub async fn scope_http_watch_write_ack<T>(
    ack: HttpWatchWriteAck,
    future: impl std::future::Future<Output = T>,
) -> T {
    HTTP_WATCH_WRITE_ACK.scope(ack, future).await
}

/// Record a watch write into the current request's acknowledgement, if the
/// write runs inside one. Background writers (the progress coalescer's
/// trailing flush, Trakt sync) have no request and record nothing here; the
/// per-process fence still covers them.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) fn record_http_watch_write(log_index: Option<u64>) {
    let _ = HTTP_WATCH_WRITE_ACK.try_with(|ack| ack.record(log_index));
}

/// Record a watch write into the current request exactly as the replicated
/// store does, for HTTP-layer contracts that run without one.
#[doc(hidden)]
pub fn validation_record_http_watch_write(log_index: Option<u64>) {
    record_http_watch_write(log_index);
}

/// The only application-facing boundary for catalogue consistency choices.
///
/// Ordinary [`Store`] methods remain Authority. This wrapper may run one
/// explicitly eligible Hiqlite catalogue operation locally, but only while a
/// fresh quorum watermark, matching local Raft generation, negotiated read
/// protocol, and configured apply-lag budget all remain valid. It revalidates
/// after the complete operation and discards the result before falling back to
/// Authority when the proof changes in flight.
#[derive(Clone)]
pub struct CatalogueReader {
    authority: Arc<dyn Store>,
    #[cfg(feature = "hiqlite-store")]
    bounded: Option<BoundedCatalogueReader>,
}

#[cfg(feature = "hiqlite-store")]
static BOUNDED_LOCAL_READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "hiqlite-store")]
static BOUNDED_LEADER_FALLBACKS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "hiqlite-store")]
#[derive(Clone)]
struct BoundedCatalogueReader {
    store: Arc<HiqliteAuthStore>,
    metrics: crate::cluster::migration::status::PassiveRaftMetrics,
    enabled: bool,
    max_apply_lag_entries: u64,
    #[cfg(feature = "cluster-read-cost-validation")]
    revoke_after_next_local: Arc<std::sync::atomic::AtomicBool>,
}

impl CatalogueReader {
    /// Preserve the existing Authority behavior for SQLite, recovery boots,
    /// tests, and callers that have not opted into bounded replica reads.
    #[must_use]
    pub fn authority(store: Arc<dyn Store>) -> Self {
        Self {
            authority: store,
            #[cfg(feature = "hiqlite-store")]
            bounded: None,
        }
    }

    #[cfg(feature = "hiqlite-store")]
    pub(crate) fn replicated(
        authority: Arc<dyn Store>,
        store: Arc<HiqliteAuthStore>,
        metrics: crate::cluster::migration::status::PassiveRaftMetrics,
        enabled: bool,
        max_apply_lag_entries: u64,
    ) -> Self {
        Self {
            authority,
            bounded: Some(BoundedCatalogueReader {
                store,
                metrics,
                enabled,
                max_apply_lag_entries,
                #[cfg(feature = "cluster-read-cost-validation")]
                revoke_after_next_local: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }),
        }
    }

    /// The initial preference before the operator saves a replicated override.
    #[must_use]
    pub fn bounded_reads_default(&self) -> bool {
        #[cfg(feature = "hiqlite-store")]
        if let Some(bounded) = &self.bounded {
            return bounded.enabled;
        }
        true
    }

    /// Bounded catalogue reads served from the local replica and those that
    /// fell back to the leader, since process start, while the operator's
    /// switch was on. `None` without a replicated reader (SQLite).
    #[must_use]
    pub fn bounded_read_counts(&self) -> Option<(u64, u64)> {
        #[cfg(feature = "hiqlite-store")]
        if self.bounded.is_some() {
            return Some((
                BOUNDED_LOCAL_READS.load(std::sync::atomic::Ordering::Relaxed),
                BOUNDED_LEADER_FALLBACKS.load(std::sync::atomic::Ordering::Relaxed),
            ));
        }
        None
    }

    /// Advisory observation only; every actual read obtains its own permit.
    /// `None` means this process has no replicated reader (for example SQLite).
    pub async fn bounded_read_observation(&self) -> Option<bool> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(bounded) = &self.bounded {
            return Some(
                bounded
                    .metrics
                    .run_bounded_replica_after(bounded.max_apply_lag_entries, 0, || async {})
                    .await
                    .is_some(),
            );
        }
        None
    }

    /// Construct the production bounded reader for real seeded-store
    /// contracts outside this module.
    #[cfg(all(feature = "hiqlite-store", feature = "cluster-read-cost-validation"))]
    #[doc(hidden)]
    #[must_use]
    pub fn validation_replicated(
        authority: Arc<dyn Store>,
        store: Arc<HiqliteAuthStore>,
        metrics: crate::cluster::migration::status::PassiveRaftMetrics,
        max_apply_lag_entries: u64,
    ) -> Self {
        Self::replicated(authority, store, metrics, true, max_apply_lag_entries)
    }

    /// Revoke the proof after exactly the next local query and before its
    /// post-query validation, forcing result discard and Authority fallback.
    #[cfg(all(feature = "hiqlite-store", feature = "cluster-read-cost-validation"))]
    #[doc(hidden)]
    pub fn validation_revoke_after_next_local(&self) {
        if let Some(bounded) = &self.bounded {
            bounded
                .revoke_after_next_local
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[cfg(feature = "hiqlite-store")]
    async fn bounded<T, F, Fut>(&self, local_read: F) -> Option<T>
    where
        F: FnOnce(Arc<HiqliteAuthStore>) -> Fut,
        Fut: std::future::Future<Output = Result<T, StoreError>>,
    {
        self.bounded_after(|_| Some(0), local_read).await
    }

    /// A bounded read of per-user watch state (K-04 M2). On top of the
    /// catalogue permit, the local replica must have applied the client's
    /// echoed `read_after`, raised to the latest watch write this process
    /// acknowledged for the user when that is newer. Without `read_after`
    /// Authority answers, whatever this process recorded: its own older
    /// write proves nothing about a later one through a peer. See
    /// [`watch_fence`].
    #[cfg(feature = "hiqlite-store")]
    async fn bounded_watch<T, F, Fut>(
        &self,
        user_id: i64,
        read_after: Option<u64>,
        local_read: F,
    ) -> Option<T>
    where
        F: FnOnce(Arc<HiqliteAuthStore>) -> Fut,
        Fut: std::future::Future<Output = Result<T, StoreError>>,
    {
        self.bounded_after(
            |store| store.watch_read_fence(user_id, read_after),
            local_read,
        )
        .await
    }

    #[cfg(feature = "hiqlite-store")]
    async fn bounded_after<T, R, F, Fut>(&self, min_applied_index: R, local_read: F) -> Option<T>
    where
        R: FnOnce(&HiqliteAuthStore) -> Option<u64>,
        F: FnOnce(Arc<HiqliteAuthStore>) -> Fut,
        Fut: std::future::Future<Output = Result<T, StoreError>>,
    {
        let bounded = self.bounded.as_ref()?;
        let switched_off = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let result = self
            .bounded_attempt(
                bounded,
                min_applied_index,
                local_read,
                Arc::clone(&switched_off),
            )
            .await;
        // The operator's switch being off is not a fallback; it is off.
        if !switched_off.load(std::sync::atomic::Ordering::Relaxed) {
            let counter = if result.is_some() {
                &BOUNDED_LOCAL_READS
            } else {
                &BOUNDED_LEADER_FALLBACKS
            };
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        result
    }

    #[cfg(feature = "hiqlite-store")]
    async fn bounded_attempt<T, R, F, Fut>(
        &self,
        bounded: &BoundedCatalogueReader,
        min_applied_index: R,
        local_read: F,
        switched_off: Arc<std::sync::atomic::AtomicBool>,
    ) -> Option<T>
    where
        R: FnOnce(&HiqliteAuthStore) -> Option<u64>,
        F: FnOnce(Arc<HiqliteAuthStore>) -> Fut,
        Fut: std::future::Future<Output = Result<T, StoreError>>,
    {
        let min_applied_index = min_applied_index(&bounded.store)?;
        let store = Arc::clone(&bounded.store);
        #[cfg(feature = "cluster-read-cost-validation")]
        let revoke_after_local = Arc::clone(&bounded.revoke_after_next_local);
        let metrics = bounded.metrics.clone();
        #[cfg(feature = "cluster-read-cost-validation")]
        let post_query_metrics = metrics.clone();
        // A bounded read is an optimization, never a new application-visible
        // failure mode. Proof loss is represented by `None`; treat a local
        // SQL/row-mapping failure the same way and retry the existing Authority
        // path below. The Authority result remains the caller's result.
        metrics
            .run_bounded_replica_after(
                bounded.max_apply_lag_entries,
                min_applied_index,
                move || async move {
                    // A stale preference only chooses between two safe read paths.
                    // Read it under the same proof, without contacting the leader.
                    let result = if store.local_bounded_reads_enabled(bounded.enabled).await? {
                        local_read(store).await.map(Some)
                    } else {
                        switched_off.store(true, std::sync::atomic::Ordering::Relaxed);
                        Ok(None)
                    };
                    #[cfg(feature = "cluster-read-cost-validation")]
                    if revoke_after_local.swap(false, std::sync::atomic::Ordering::Relaxed) {
                        post_query_metrics.validation_revoke_bounded_proof();
                    }
                    result
                },
            )
            .await?
            .ok()
            .flatten()
    }

    /// Per-user watch state for `item_ids`. Local only behind the
    /// read-your-write fence ([`Self::bounded_watch`]); Authority otherwise.
    pub async fn watch_map(
        &self,
        user_id: i64,
        item_ids: &[i64],
        read_after: Option<u64>,
    ) -> Result<Vec<(i64, WatchState)>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        {
            let ids = item_ids.to_vec();
            if let Some(result) = self
                .bounded_watch(user_id, read_after, move |store| async move {
                    store.local_watch_map(user_id, &ids).await
                })
                .await
            {
                return Ok(result);
            }
        }
        #[cfg(not(feature = "hiqlite-store"))]
        let _ = read_after;
        self.authority.watch_map(user_id, item_ids).await
    }

    /// One container's watched rollup, behind the same fence.
    pub async fn watch_rollup(
        &self,
        user_id: i64,
        item_id: i64,
        read_after: Option<u64>,
    ) -> Result<WatchRollup, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded_watch(user_id, read_after, move |store| async move {
                store.local_watch_rollup(user_id, item_id).await
            })
            .await
        {
            return Ok(result);
        }
        #[cfg(not(feature = "hiqlite-store"))]
        let _ = read_after;
        self.authority.watch_rollup(user_id, item_id).await
    }

    /// [`WatchStore::watch_summary`] behind the same fence.
    pub async fn watch_summary(
        &self,
        user_id: i64,
        item_ids: &[i64],
        container_ids: &[i64],
        read_after: Option<u64>,
    ) -> Result<WatchSummary, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        {
            let items = item_ids.to_vec();
            let containers = container_ids.to_vec();
            if let Some(result) = self
                .bounded_watch(user_id, read_after, move |store| async move {
                    store
                        .local_watch_summary(user_id, &items, &containers)
                        .await
                })
                .await
            {
                return Ok(result);
            }
        }
        #[cfg(not(feature = "hiqlite-store"))]
        let _ = read_after;
        self.authority
            .watch_summary(user_id, item_ids, container_ids)
            .await
    }

    /// [`WatchStore::progress_rails`] behind the same fence.
    pub async fn progress_rails(
        &self,
        user_id: i64,
        limit: i64,
        read_after: Option<u64>,
    ) -> Result<ProgressRails, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded_watch(user_id, read_after, move |store| async move {
                store.local_progress_rails(user_id, limit).await
            })
            .await
        {
            return Ok(result);
        }
        #[cfg(not(feature = "hiqlite-store"))]
        let _ = read_after;
        self.authority.progress_rails(user_id, limit).await
    }

    pub async fn get_library(&self, id: i64) -> Result<Option<Library>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded(move |store| async move { store.local_get_library(id).await })
            .await
        {
            return Ok(result);
        }
        self.authority.get_library(id).await
    }

    pub async fn list_libraries(&self) -> Result<Vec<Library>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded(|store| async move { store.local_list_libraries().await })
            .await
        {
            return Ok(result);
        }
        self.authority.list_libraries().await
    }

    pub async fn get_item(&self, id: i64) -> Result<Option<Item>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded(move |store| async move { store.local_get_item(id).await })
            .await
        {
            return Ok(result);
        }
        self.authority.get_item(id).await
    }

    /// Offloaded leaves under each container, from the bounded replica when
    /// it is proven fresh enough, like the item reads beside it.
    pub async fn offloaded_leaf_counts(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, crate::domain::LeafOffload>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        {
            let owned = ids.to_vec();
            if let Some(result) = self
                .bounded(
                    move |store| async move { store.local_offloaded_leaf_counts(&owned).await },
                )
                .await
            {
                return Ok(result);
            }
        }
        self.authority.offloaded_leaf_counts(ids).await
    }

    /// A title's logo, from the bounded replica when it is proven fresh
    /// enough, like the item read beside it.
    pub async fn title_logo(&self, item_id: i64) -> Result<Option<String>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded(move |store| async move { store.local_title_logo(item_id).await })
            .await
        {
            return Ok(result);
        }
        self.authority.title_logo(item_id).await
    }

    pub async fn title_logos(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, String>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        {
            let ids = ids.to_vec();
            if let Some(result) = self
                .bounded(move |store| async move { store.local_title_logos(&ids).await })
                .await
            {
                return Ok(result);
            }
        }
        self.authority.title_logos(ids).await
    }

    pub async fn get_item_children(&self, parent_id: i64) -> Result<Vec<Item>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded(move |store| async move { store.local_get_item_children(parent_id).await })
            .await
        {
            return Ok(result);
        }
        self.authority.get_item_children(parent_id).await
    }

    pub async fn list_top_items_in_genre(
        &self,
        library_id: i64,
        sort: ItemSort,
        offset: i64,
        limit: i64,
        genre: Option<&str>,
    ) -> Result<ItemPage, StoreError> {
        self.list_top_items_filtered(
            library_id,
            sort,
            offset,
            limit,
            genre,
            crate::domain::ItemPresence::Everything,
        )
        .await
    }

    pub async fn list_top_items_filtered(
        &self,
        library_id: i64,
        sort: ItemSort,
        offset: i64,
        limit: i64,
        genre: Option<&str>,
        presence: crate::domain::ItemPresence,
    ) -> Result<ItemPage, StoreError> {
        // Both the existing Authority implementation and this local variant
        // read the page and count in separate statements. The bounded permit
        // covers that whole operation but deliberately does not promise a
        // stronger cross-statement SQLite snapshot than Authority did.
        #[cfg(feature = "hiqlite-store")]
        {
            let genre = genre.map(str::to_owned);
            if let Some(result) = self
                .bounded(move |store| async move {
                    store
                        .local_list_top_items_in_genre(
                            library_id,
                            sort,
                            offset,
                            limit,
                            genre.as_deref(),
                            presence,
                        )
                        .await
                })
                .await
            {
                return Ok(result);
            }
        }
        self.authority
            .list_top_items_filtered(library_id, sort, offset, limit, genre, presence)
            .await
    }

    pub async fn home_preview_pages(
        &self,
        limit_per_library: i64,
    ) -> Result<Vec<HomePreviewPage>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded(
                move |store| async move { store.local_home_preview_pages(limit_per_library).await },
            )
            .await
        {
            return Ok(result);
        }
        self.authority.home_preview_pages(limit_per_library).await
    }

    pub async fn recently_added(
        &self,
        library_id: Option<i64>,
        limit: i64,
    ) -> Result<Vec<RecentItem>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded(
                move |store| async move { store.local_recently_added(library_id, limit).await },
            )
            .await
        {
            return Ok(result);
        }
        self.authority.recently_added(library_id, limit).await
    }

    /// Search is explicitly `NodeLocal`: Hiqlite's FTS tables are derived
    /// state and its Store implementation already uses `query_map`. Keeping
    /// the call on this named reader makes the classification visible to HTTP
    /// handlers without incorrectly applying the bounded-replica permit.
    pub async fn search_items(
        &self,
        query: &str,
        limit: i64,
    ) -> Result<Vec<RecentItem>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(bounded) = &self.bounded {
            return bounded.store.search_items(query, limit).await;
        }
        self.authority.search_items(query, limit).await
    }

    pub async fn get_file(&self, id: i64) -> Result<Option<MediaFile>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded(move |store| async move { store.local_get_file(id).await })
            .await
        {
            return Ok(result);
        }
        self.authority.get_file(id).await
    }

    pub async fn files_for_item(&self, item_id: i64) -> Result<Vec<MediaFile>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded(move |store| async move { store.local_files_for_item(item_id).await })
            .await
        {
            return Ok(result);
        }
        self.authority.files_for_item(item_id).await
    }

    pub async fn child_counts(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, i64>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        {
            let ids = ids.to_vec();
            if let Some(result) = self
                .bounded(move |store| async move { store.local_child_counts(&ids).await })
                .await
            {
                return Ok(result);
            }
        }
        self.authority.child_counts(ids).await
    }

    pub async fn item_max_heights(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, i64>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        {
            let ids = ids.to_vec();
            if let Some(result) = self
                .bounded(move |store| async move { store.local_item_max_heights(&ids).await })
                .await
            {
                return Ok(result);
            }
        }
        self.authority.item_max_heights(ids).await
    }

    pub async fn item_media_facts(
        &self,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, MediaFacts>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        {
            let ids = ids.to_vec();
            if let Some(result) = self
                .bounded(move |store| async move { store.local_item_media_facts(&ids).await })
                .await
            {
                return Ok(result);
            }
        }
        self.authority.item_media_facts(ids).await
    }

    pub async fn media_shape(&self) -> Result<MediaShape, StoreError> {
        // Preserve the existing Authority method's multi-statement aggregate
        // semantics. The permit prevents an expired/stale replica result; it
        // is not a new transaction spanning these independent aggregates.
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded(|store| async move { store.local_media_shape("media_shape").await })
            .await
        {
            return Ok(result);
        }
        self.authority.media_shape().await
    }

    pub async fn get_file_probe_json(&self, file_id: i64) -> Result<Option<String>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        if let Some(result) = self
            .bounded(move |store| async move { store.local_get_file_probe_json(file_id).await })
            .await
        {
            return Ok(result);
        }
        self.authority.get_file_probe_json(file_id).await
    }

    /// Settings that only choose how a page presents catalogue rows — the
    /// item page's track-language defaults and its Dolby Vision conversion
    /// badge — in one read behind the catalogue bound. Every setting that
    /// gates work, authentication or a mutation stays an Authority read on
    /// [`Store`] (BOUNDED-REPLICA-READS-ROLLOUT.md §4); the handler inventory
    /// pins which handlers call this.
    pub async fn display_settings(
        &self,
        keys: &[&str],
    ) -> Result<std::collections::BTreeMap<String, String>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        {
            let owned: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
            if let Some(result) = self
                .bounded(move |store| async move {
                    let keys: Vec<&str> = owned.iter().map(String::as_str).collect();
                    store.local_get_settings(&keys).await
                })
                .await
            {
                return Ok(result);
            }
        }
        self.authority.get_settings(keys).await
    }

    /// [`ClusterFragmentIndexStore::cluster_fragment_index_availability`]
    /// behind the catalogue bound. Item detail asks it for the identities its
    /// node-local index projection does not hold; the answer only chooses a
    /// badge, and playback's own source open stays authoritative, so a replica
    /// within the lag budget is as good an answer as the leader's.
    pub async fn cluster_fragment_index_availability(
        &self,
        node_id: &str,
        probes: &[ClusterIndexAvailabilityProbe],
    ) -> Result<Vec<bool>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        {
            let node = node_id.to_owned();
            let batch = probes.to_vec();
            if let Some(result) = self
                .bounded(move |store| async move {
                    store
                        .local_cluster_fragment_index_availability(&node, &batch)
                        .await
                })
                .await
            {
                return Ok(result);
            }
        }
        self.authority
            .cluster_fragment_index_availability(node_id, probes)
            .await
    }
}

// Compile-time proof that the composed trait remains object-safe and that the
// production ownership shape can be constructed. If a future method makes
// `Store` non-object-safe, this function stops compiling before runtime tests.
#[allow(dead_code)]
fn assert_arc_dyn_store(store: std::sync::Arc<SqliteStore>) -> std::sync::Arc<dyn Store> {
    store
}

#[cfg(test)]
mod producer_recovery_schema_tests;

#[cfg(test)]
mod item_sort_order_tests;

#[cfg(test)]
mod sharing_recovery_principal_tests;

#[cfg(test)]
mod http_operation_method_tests;

// The DVR trial exclusion handles sit after the `Store` composite: their
// private helpers are not trait methods, and the contract inventory reads
// every indented `async fn` above that boundary as one.
/// Original database authority retained with a finite trial through its close.
#[cfg(target_os = "linux")]
pub struct DvrTrialExclusion(DvrTrialExclusionKind);

#[cfg(target_os = "linux")]
enum DvrTrialExclusionKind {
    Sqlite,
    #[cfg(feature = "hiqlite-store")]
    Replicated {
        owner: ::hiqlite::LocalSingletonWriteAuthority,
        changes: Arc<::hiqlite::AppliedWatch>,
    },
    #[cfg(feature = "hiqlite-store")]
    Cluster(ClusterDvrTrialWatch),
}

#[cfg(all(target_os = "linux", feature = "hiqlite-store"))]
#[derive(Clone)]
struct ClusterDvrTrialWatch {
    membership: ::hiqlite::LocalDbRaftMetrics,
    membership_log: (u64, u64, u64),
    changes: Arc<::hiqlite::AppliedWatch>,
}

#[cfg(all(target_os = "linux", feature = "hiqlite-store"))]
impl ClusterDvrTrialWatch {
    fn is_current(&self) -> bool {
        self.membership.multi_voter_membership_log() == Some(self.membership_log)
            && !self.changes.moved()
    }

    async fn invalidated(&self) {
        let mut membership = self.membership.clone();
        while self.is_current() {
            tokio::select! {
                () = self.changes.changed() => return,
                advanced = membership.wait_for_change() => {
                    if !advanced {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl std::fmt::Debug for DvrTrialExclusion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DvrTrialExclusion").finish_non_exhaustive()
    }
}

#[cfg(target_os = "linux")]
impl DvrTrialExclusion {
    /// A distributed observer needs the exact original durable hold before
    /// native work may enter.
    pub fn is_distributed(&self) -> bool {
        #[cfg(feature = "hiqlite-store")]
        {
            matches!(self.0, DvrTrialExclusionKind::Cluster(_))
        }
        #[cfg(not(feature = "hiqlite-store"))]
        false
    }

    /// The same boot still owns the database mutation boundary.
    pub fn is_current(&self) -> bool {
        match &self.0 {
            DvrTrialExclusionKind::Sqlite => true,
            #[cfg(feature = "hiqlite-store")]
            DvrTrialExclusionKind::Replicated { owner, changes } => {
                owner.is_current() && !changes.moved()
            }
            #[cfg(feature = "hiqlite-store")]
            DvrTrialExclusionKind::Cluster(watch) => watch.is_current(),
        }
    }

    /// A non-owning observer for the original trial driver.
    #[must_use]
    pub fn invalidation(&self) -> DvrTrialInvalidation {
        match &self.0 {
            DvrTrialExclusionKind::Sqlite => DvrTrialInvalidation::default(),
            #[cfg(feature = "hiqlite-store")]
            DvrTrialExclusionKind::Replicated { owner, changes } => DvrTrialInvalidation(Some(
                DvrTrialWatchKind::Singleton(owner.watch(), Arc::clone(changes)),
            )),
            #[cfg(feature = "hiqlite-store")]
            DvrTrialExclusionKind::Cluster(watch) => {
                DvrTrialInvalidation(Some(DvrTrialWatchKind::Cluster(watch.clone())))
            }
        }
    }
}

/// Signals durable capture changes or loss of replicated database authority.
/// This observer retains no authority to hold or release the membership gate.
#[cfg(target_os = "linux")]
#[derive(Clone, Default)]
pub struct DvrTrialInvalidation(#[cfg(feature = "hiqlite-store")] Option<DvrTrialWatchKind>);

#[cfg(all(target_os = "linux", feature = "hiqlite-store"))]
#[derive(Clone)]
enum DvrTrialWatchKind {
    Singleton(
        ::hiqlite::LocalSingletonAuthorityWatch,
        Arc<::hiqlite::AppliedWatch>,
    ),
    Cluster(ClusterDvrTrialWatch),
}

#[cfg(target_os = "linux")]
impl std::fmt::Debug for DvrTrialInvalidation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DvrTrialInvalidation")
            .finish_non_exhaustive()
    }
}

#[cfg(target_os = "linux")]
impl DvrTrialInvalidation {
    #[must_use]
    pub fn moved(&self) -> bool {
        #[cfg(feature = "hiqlite-store")]
        match &self.0 {
            Some(DvrTrialWatchKind::Singleton(membership, changes)) => {
                return !membership.is_current() || changes.moved();
            }
            Some(DvrTrialWatchKind::Cluster(watch)) => return !watch.is_current(),
            None => {}
        }
        false
    }

    pub async fn changed(&self) {
        #[cfg(feature = "hiqlite-store")]
        match &self.0 {
            Some(DvrTrialWatchKind::Singleton(membership, changes)) => {
                tokio::select! {
                    () = membership.invalidated() => {},
                    () = changes.changed() => {},
                }
                return;
            }
            Some(DvrTrialWatchKind::Cluster(watch)) => return watch.invalidated().await,
            None => {}
        }
        std::future::pending::<()>().await;
    }

    /// The replicated watch's shared allocation and two subscribed revisions.
    /// The observer and the Arc handle are already in the charged signal.
    #[must_use]
    pub fn requested_heap_bytes() -> Option<usize> {
        #[cfg(feature = "hiqlite-store")]
        {
            let revisions = applied_view::DVR_TRIAL_WATCH_TABLES
                .len()
                .checked_mul(std::mem::size_of::<(::hiqlite::AppliedSlot, u64)>())?;
            std::mem::size_of::<::hiqlite::AppliedWatch>()
                .checked_add(2 * std::mem::size_of::<usize>())?
                .checked_add(revisions)
        }
        #[cfg(not(feature = "hiqlite-store"))]
        Some(0)
    }
}
