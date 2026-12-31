//! Guardrails shared by every replicated-store slice.
//!
//! hiqlite replays SQL and bound parameters on each voter. Values that depend
//! on the executing connection, wall clock, or random generator therefore do
//! not belong in that dialect: the leader computes them once and binds them.

use std::fmt;

/// SQL whose replay cannot depend on a voter's clock, RNG, or connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplicatedSql<'a>(&'a str);

impl<'a> ReplicatedSql<'a> {
    /// Validate one statement before it can reach a replicated writer.
    pub fn new(sql: &'a str) -> Result<Self, ReplicatedSqlError> {
        if let Some(identifier) = first_forbidden_identifier(sql) {
            return Err(ReplicatedSqlError { identifier });
        }
        Ok(Self(sql))
    }

    pub fn as_str(self) -> &'a str {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplicatedSqlError {
    identifier: String,
}

impl ReplicatedSqlError {
    pub fn identifier(&self) -> &str {
        &self.identifier
    }
}

impl fmt::Display for ReplicatedSqlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "replicated SQL must bind leader-computed values; `{}` is forbidden",
            self.identifier
        )
    }
}

impl std::error::Error for ReplicatedSqlError {}

/// The only two valid outcomes of a single-row compare-and-swap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CasOutcome {
    Applied,
    Stale,
}

/// Interpret the affected-row count returned by the guarded write.
///
/// A stale expected value is not a transport error: hiqlite returns `Ok(0)`.
/// More than one changed row means the purported single-row fence is broken.
pub fn classify_cas(rows_affected: u64) -> Result<CasOutcome, CasCardinalityError> {
    match rows_affected {
        0 => Ok(CasOutcome::Stale),
        1 => Ok(CasOutcome::Applied),
        actual => Err(CasCardinalityError { actual }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CasCardinalityError {
    actual: u64,
}

impl CasCardinalityError {
    pub fn actual(self) -> u64 {
        self.actual
    }
}

impl fmt::Display for CasCardinalityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "single-row compare-and-swap changed {} rows",
            self.actual
        )
    }
}

impl std::error::Error for CasCardinalityError {}

/// Shape of one explicit production transaction boundary in the SQLite
/// backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionShape {
    BatchWrite,
    BranchOnRowsAffected,
    ReadBranchWrite,
    ReadExpandWrite,
    VerbatimBatch,
    /// A conditional write, then a read of the row it may or may not have
    /// written, returned to the caller — inside one transaction.
    ///
    /// Deliberately not [`Self::BranchOnRowsAffected`], and the difference is
    /// why these sites are written this way: the affected-row count says only
    /// whether *this* statement wrote. The row already there may belong to an
    /// earlier, different decision that the caller has to be told about rather
    /// than handed, so the count is discarded and the row is read.
    ///
    /// The replicated twin cannot hold this shape, and does not pretend to.
    /// `hiqlite_sessions.rs` says so at the site: `txn` cannot carry the read,
    /// because it returns affected rows — so the port issues the conditional
    /// write and the read-back as two independently committed operations. The
    /// race that opens is benign only because the write is a primary-key
    /// `ON CONFLICT DO NOTHING` and the read is of the winning row either way.
    /// That is a real difference in atomicity between the backends, recorded
    /// here rather than left to be rediscovered.
    WriteReadBack,
    WriteUntilStable,
    /// Reads only, held in one transaction so that several statements see
    /// one WAL snapshot (`with_read_txn`, K-05 section 3.1): a count and the
    /// page it describes cannot straddle a commit. It writes nothing, so it
    /// has no replicated write shape to port.
    ReadSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TransactionMechanism {
    RawBeginBatch,
    RusqliteImmediateTransaction,
    RusqliteTransaction,
}

impl TransactionMechanism {
    #[cfg(test)]
    fn source_marker(self) -> &'static str {
        match self {
            Self::RawBeginBatch => "BEGIN;",
            Self::RusqliteImmediateTransaction => "Transaction::new_unchecked",
            Self::RusqliteTransaction => "unchecked_transaction",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqliteTransactionSite {
    pub module: &'static str,
    pub method: &'static str,
    pub is_async: bool,
    pub mechanism: TransactionMechanism,
    pub shape: TransactionShape,
}

/// Exhaustive M1a inventory of explicit production SQLite transactions.
///
/// This is not the whole replicated-port work list. Untransacted
/// read-branch-write flows, `RETURNING`, connection-local generated ids, and
/// Rust-driven backfills remain separate audit populations. Keeping explicit
/// boundaries here makes their port shape reviewable beside the CAS primitive.
pub const SQLITE_TRANSACTION_SITES: &[SqliteTransactionSite] = &[
    // Replace the provider scores and their fetch marker in one boundary.
    SqliteTransactionSite {
        module: "annotations.rs",
        method: "put_item_ratings",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // Rows are rewritten, and memberships and rejections move, before the
    // merged tag goes.
    SqliteTransactionSite {
        module: "curation.rs",
        method: "merge_tags",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // A bulk tag edit removes and adds in one boundary.
    SqliteTransactionSite {
        module: "curation.rs",
        method: "set_tag_members",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // One title's checklist comes off and goes on in one boundary.
    SqliteTransactionSite {
        module: "curation.rs",
        method: "set_item_tags",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // Rejecting and restoring suggestions land together.
    SqliteTransactionSite {
        module: "curation.rs",
        method: "set_suggestion_rejections",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // Receiver and all grants revoke in the same boundary.
    SqliteTransactionSite {
        module: "remote.rs",
        method: "revoke_remote_receiver",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // Cleanup bounds and reference validity fence transport admission.
    SqliteTransactionSite {
        module: "invitations.rs",
        method: "start_invitation_transport",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    // Validate a retained reference before queueing and clearing it together.
    SqliteTransactionSite {
        module: "invitations.rs",
        method: "queue_invitation_reference",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    // Reject invalid references before queueing and clearing consent state.
    SqliteTransactionSite {
        module: "invitations.rs",
        method: "queue_invitation_cleanup",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    // Event and cooldown writes follow the conditional admission result.
    SqliteTransactionSite {
        module: "invitations.rs",
        method: "admit_invitation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    // A Plex account link and the Plex switch turn on together.
    SqliteTransactionSite {
        module: "plex_account.rs",
        method: "put_plex_account",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // An unlink and the switch-off when no link remains commit together.
    SqliteTransactionSite {
        module: "plex_account.rs",
        method: "delete_and_settle_switch",
        is_async: false,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // Capsule shape and rows must share one read snapshot; no authority is
    // inferred from missing optional objects.
    SqliteTransactionSite {
        module: "sharing.rs",
        method: "sharing_purpose_archive_rows",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadSnapshot,
    },
    SqliteTransactionSite {
        module: "sharing.rs",
        method: "sharing_revision_key_rows",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadSnapshot,
    },
    SqliteTransactionSite {
        module: "sharing.rs",
        method: "sharing_file_locator_key_rows",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadSnapshot,
    },
    // Exact guarded SQL is supplied by the sharing owner and executed as one
    // batch; returned counts never branch into a second authority write here.
    SqliteTransactionSite {
        module: "sharing.rs",
        method: "sharing_txn",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::VerbatimBatch,
    },
    // Explicit switch and fresh generation publish together; no observation
    // of readiness or caller data branches inside this fixed write batch.
    SqliteTransactionSite {
        module: "jellyfin_login.rs",
        method: "set_jellyfin_compatibility",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // Expired non-active rows and bounded conditional admission are fixed SQL.
    SqliteTransactionSite {
        module: "jellyfin_play.rs",
        method: "create_jellyfin_play",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // Activation binds the native reference only while the exact pending row
    // remains, and supersedes the scope's older rows only when that
    // conditional update wrote one; the supersede matches this activation's
    // nonce. The replicated twin runs both in one transaction.
    SqliteTransactionSite {
        module: "jellyfin_play.rs",
        method: "activate_jellyfin_play",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    // Handoff redemption: the claim and the token it mints, the insert
    // conditional on this batch's claim. The replicated twin sends the same
    // two statements as one transaction.
    SqliteTransactionSite {
        module: "playback_handoffs.rs",
        method: "redeem_playback_handoff",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // Device sign-in start: the request, and its opt-in to the nearby prompt
    // when it has one. The replicated twin sends the same statements as one
    // transaction.
    SqliteTransactionSite {
        module: "device_sign_ins.rs",
        method: "create_device_sign_in",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // Device sign-in redemption: the login token and the request it spends,
    // tied by the new token's digest. The replicated twin sends the same two
    // statements as one transaction.
    SqliteTransactionSite {
        module: "device_sign_ins.rs",
        method: "redeem_device_sign_in",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    // The password-matched mint admits both replacement writes; a collision
    // or later statement failure rolls the whole scoped replacement back.
    SqliteTransactionSite {
        module: "jellyfin_login.rs",
        method: "replace_jellyfin_login_inner",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    // One read expands the missing page IDs into conditional inserts; read-back
    // returns the durable winners. The replicated twin batches missing inserts
    // in one Raft entry and consistently reads the winning mappings afterward.
    SqliteTransactionSite {
        module: "jellyfin_identity.rs",
        method: "jellyfin_entity_ids",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadExpandWrite,
    },
    SqliteTransactionSite {
        module: "background_jobs.rs",
        method: "queue_transaction",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    SqliteTransactionSite {
        module: "native_source.rs",
        method: "publish_native_source_authority",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "background_jobs.rs",
        method: "install_enhancement_admin_priority_schema",
        is_async: false,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "live_tv_resource.rs",
        method: "commit_ledger",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "put_dvr_rule",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "reorder_dvr_rules",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadExpandWrite,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "insert_dvr_airing_if_absent",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "request_dvr_stop",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "repoint_dvr_rule_rows",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::VerbatimBatch,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "put_dvr_reminder",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "transition_dvr_reminders",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadExpandWrite,
    },
    SqliteTransactionSite {
        module: "library.rs",
        method: "delete_library",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::VerbatimBatch,
    },
    SqliteTransactionSite {
        module: "library_channels.rs",
        method: "create_library_channel",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "library_channels.rs",
        method: "update_library_channel",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "library_channels.rs",
        method: "delete_library_channel",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "library_channels.rs",
        method: "prune_library_channel_state",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::VerbatimBatch,
    },
    SqliteTransactionSite {
        module: "library_channels.rs",
        method: "claim_library_channel_build",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "library_channels.rs",
        method: "stage_library_channel_entries",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadExpandWrite,
    },
    SqliteTransactionSite {
        module: "library_channels.rs",
        method: "publish_library_channel_generation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "library_channels.rs",
        method: "fail_library_channel_build",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "mod.rs",
        method: "put_settings",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::VerbatimBatch,
    },
    SqliteTransactionSite {
        module: "mod.rs",
        method: "put_resource_capacity",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "mod.rs",
        method: "with_fenced_conn",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "mod.rs",
        method: "with_read_txn",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadSnapshot,
    },
    // The Live TV configuration is generation-fenced, so its write is a
    // compare-and-set: read the stored generation, branch on whether it still
    // matches the caller's, and write the batch only then. That is
    // ReadBranchWrite rather than the VerbatimBatch of plain `put_settings`,
    // and the branch is the entire reason the boundary exists -- two
    // administrators must not be able to half-apply two configurations.
    SqliteTransactionSite {
        module: "mod.rs",
        method: "put_settings_if_generation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    // Manual tree marks now use one shared atomic statement plus revision triggers.
    SqliteTransactionSite {
        module: "media.rs",
        method: "delete_files",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    SqliteTransactionSite {
        module: "media.rs",
        method: "reconcile_library",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    // Configuration check, file removal and item pruning share one snapshot
    // and commit, so changed roots cannot race a removal based on old roots.
    SqliteTransactionSite {
        module: "media.rs",
        method: "remove_files_outside_library_roots",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "media.rs",
        method: "prune_empty_items",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::WriteUntilStable,
    },
    SqliteTransactionSite {
        module: "cache.rs",
        method: "claim_cache_entry",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::VerbatimBatch,
    },
    SqliteTransactionSite {
        module: "cache.rs",
        method: "invalidate_cache_entry",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "cache.rs",
        method: "forget_cache_entry",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::VerbatimBatch,
    },
    SqliteTransactionSite {
        module: "offline.rs",
        method: "create_offline_package",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "offline.rs",
        method: "renew_offline_package_for_user",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "offline.rs",
        method: "disable_offline_packages",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::VerbatimBatch,
    },
    SqliteTransactionSite {
        module: "offline.rs",
        method: "claim_next_offline_package",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    // A password change and the revocation of that user's tokens are one
    // boundary because either half alone is a security hole in a different
    // direction. Commit only the password and the old tokens keep working
    // after a reset meant to end them; commit only the revocation and the
    // account is locked out with the old password still valid. Neither is a
    // state worth being able to crash into.
    //
    // `BranchOnRowsAffected` because the answer returned to the caller is
    // whether the update matched a row -- an id that names nobody reports
    // false rather than pretending to have reset a password.
    SqliteTransactionSite {
        module: "users.rs",
        method: "reset_password_and_revoke_tokens",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "users.rs",
        method: "promote_user_and_reset_password",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    // Deleting an account reads whether its adaptive playback history is
    // closed, and only then lifts the ledger's two fences around the delete.
    // The read, the delete and the fences' return are one boundary: a crash
    // or a new attempt in between must not leave the ledger unfenced.
    // Immediate, so no other writer can open work after the read.
    SqliteTransactionSite {
        module: "users.rs",
        method: "delete_user_row",
        is_async: false,
        mechanism: TransactionMechanism::RusqliteImmediateTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    // Counting the rows an eight-hex prefix matches and deleting the one it
    // matched are one boundary because the count is the authorization: a
    // prefix that matched two rows must delete neither, and a prefix that
    // matched one must delete exactly that one. Split them and a token minted
    // between the count and the delete can turn a unique prefix ambiguous
    // under a delete that has already been authorized -- which is revoking a
    // device the caller never saw.
    //
    // `ReadBranchWrite` because the caller is told which of the three
    // outcomes happened, and the write runs only on the middle one.
    SqliteTransactionSite {
        module: "users.rs",
        method: "delete_token_by_prefix_for_user",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "offline.rs",
        method: "invalidate_ready_offline_package",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "offline.rs",
        method: "put_offline_lease",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "offline.rs",
        method: "mark_offline_package_ready",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "offline.rs",
        method: "delete_offline_package",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "offline.rs",
        method: "expire_offline_packages",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::VerbatimBatch,
    },
    SqliteTransactionSite {
        module: "shared_cache.rs",
        method: "claim_shared_cache_entry",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "shared_cache.rs",
        method: "complete_shared_cache_entry",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "shared_cache.rs",
        method: "finalize_abandoned_shared_cache_entry",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "shared_cache.rs",
        method: "renew_cache_consumer_pins",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    SqliteTransactionSite {
        module: "shared_cache.rs",
        method: "retire_shared_cache_generation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "shared_cache.rs",
        method: "finalize_retired_shared_cache_generation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "offline.rs",
        method: "offline_package_for_lease",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "enqueue_or_promote_subtitle_source_with",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "enqueue_analysis_request_with",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "claim_analysis_request_for_capacity_in_mode",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "renew_analysis_request",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "retry_analysis_request_admin",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "retry_analysis_request",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "fail_analysis_request",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "publish_timeline_annotation_set_for_request",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "settle_analysis_requests",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "retire_analysis_requests_for_node",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "cancel_analysis_request_admin",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "complete_analysis_request",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "prune_cluster_fragment_indexes",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    // The adaptive attempt authority's two primitives: one route-projected
    // read snapshot, and one route-projected batch of guarded statements.
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "attempt_read",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadSnapshot,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "attempt_transaction",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::VerbatimBatch,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "reserve_producer_recovery",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::WriteReadBack,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "settle_producer_recovery",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::WriteReadBack,
    },
    // Prune, then the fenced attribution insert; a zero count means the
    // observation did not apply and nothing is returned. Only an applied
    // observation reads the scope's memory back. The replicated twin commits
    // the same two writes in one `txn`, branches on the insert's count, and
    // issues the read as a separate consistent read.
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "observe_candidate_recovery",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "claim_media_session_request_recording",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "record_desired_selection",
        is_async: true,
        // The write decides its own revision — the statement compares the
        // stored digest and either advances or does not — so the transaction
        // wraps a write and a read-back rather than a read that a branch then
        // acts on. Reading first and writing after would let two exchanges for
        // the same playback observe the same revision and both write its
        // successor, which is exactly the collision a monotone revision exists
        // to prevent.
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::WriteUntilStable,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "activate_with_authority",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "settle_media_session_activation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "publish_media_session_activation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "arm_media_session_handoff",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "prepare_media_session",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "rejoin_media_session_preparation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "commit_media_session_preparation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "abort_media_session_preparation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "arm_media_session_terminal_projection",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "complete_media_session_handoff",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "complete_media_session_terminal_projection",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "renew_with_authority",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "claim_media_session_takeover",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "end_media_session",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "end_media_session_if_owner",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "record_media_session_terminal_ack",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "maintain_media_sessions",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    // Continuous quality: prune superseded settled receipts, insert this one
    // `ON CONFLICT DO NOTHING`, then read the winning receipt back.
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "request_quality_cancellation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::WriteReadBack,
    },
    // Fenced settle, then read whether the receipt is settled for this owner.
    SqliteTransactionSite {
        module: "sessions.rs",
        method: "settle_quality_cancellation",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::WriteReadBack,
    },
    // One migration step: its DDL, the foreign-key integrity read that
    // decides whether it may commit, and the `user_version` stamp, in one
    // transaction. `migrate` itself no longer opens one; it calls this per
    // step, so the marker can never commit apart from the shape it names.
    SqliteTransactionSite {
        module: "mod.rs",
        method: "apply_migration_step",
        is_async: false,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "dv_conversion.rs",
        method: "queue_dv_conversion",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "dv_conversion.rs",
        method: "queue_library_dv_conversion_batch",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "dv_conversion.rs",
        method: "begin_dv_recovery_guard",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "dv_conversion.rs",
        method: "mark_dv_conversion_committed_with_guard",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    // Unlinks an unused guard from its row and deletes it. The predicates own
    // all branching, as in the replicated twin.
    SqliteTransactionSite {
        module: "dv_conversion.rs",
        method: "retire_dv_recovery_guard_intent",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::VerbatimBatch,
    },
    // The recording-event, subject-write and content-analysis-repair boundaries.
    // Each one pairs a durable write with the event or receipt that explains it,
    // which is the whole reason they are transactions rather than two writes.
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "insert_dvr_airing_with_event",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "transition_dvr_recording_with_event",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "request_dvr_stop_with_event",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "link_dvr_recording_media_with_event",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BranchOnRowsAffected,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "append_dvr_observation_event",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "acknowledge_dvr_attention",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "prune_dvr_events",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadExpandWrite,
    },
    SqliteTransactionSite {
        module: "dvr.rs",
        method: "purge_dvr_recording_catalog",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    SqliteTransactionSite {
        module: "library_channels.rs",
        method: "subject_write",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "apply_analysis_index_repair",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::ReadBranchWrite,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "reconcile_analysis_request",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        // Both conditional writes always run; SQL secures the successor before
        // retiring its predecessor. The final row count is returned after commit.
        shape: TransactionShape::BatchWrite,
    },
    SqliteTransactionSite {
        module: "fragment_index_cluster.rs",
        method: "retire_stranded_subtitle_requests",
        is_async: true,
        mechanism: TransactionMechanism::RusqliteTransaction,
        shape: TransactionShape::BatchWrite,
    },
];

/// hiqlite 0.14.0 `store/state_machine/sqlite/state_machine.rs:401-510`
/// registers a panicking scalar-function stub for each name on its writer.
#[cfg(test)]
const HIQLITE_GUARDED_IDENTIFIERS: &[&str] = &[
    "date",
    "datetime",
    "julianday",
    "now",
    "random",
    "randomblob",
    "strftime",
    "time",
    "timediff",
    "unixepoch",
];

const FORBIDDEN_IDENTIFIERS: &[&str] = &[
    "changes",
    "current_date",
    "current_time",
    "current_timestamp",
    "date",
    "datetime",
    "julianday",
    "last_insert_rowid",
    "now",
    "random",
    "randomblob",
    "sqlite_version",
    "strftime",
    "time",
    "timediff",
    "total_changes",
    "unixepoch",
];

fn first_forbidden_identifier(sql: &str) -> Option<String> {
    let bytes = sql.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' => index = skip_quoted(bytes, index + 1, b'\''),
            b'"' => index = skip_quoted(bytes, index + 1, b'"'),
            b'`' => index = skip_quoted(bytes, index + 1, b'`'),
            b'[' => index = skip_bracket_identifier(bytes, index + 1),
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                index = skip_line_comment(bytes, index + 2)
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index = skip_block_comment(bytes, index + 2)
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                index += 1;
                while bytes
                    .get(index)
                    .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                {
                    index += 1;
                }
                let identifier = sql[start..index].to_ascii_lowercase();
                if FORBIDDEN_IDENTIFIERS.contains(&identifier.as_str()) {
                    return Some(identifier);
                }
            }
            _ => index += 1,
        }
    }
    None
}

/// The next identifier of `sql` at or after `index`, which moves past it: a
/// bare word or a `"…"`, `` `…` `` or `[…]` quoted name, as the bytes it
/// spans and its name without quotes. String literals and comments are
/// skipped.
#[cfg(any(test, feature = "hiqlite-store"))]
fn next_identifier<'a>(
    sql: &'a str,
    index: &mut usize,
) -> Option<(std::ops::Range<usize>, &'a str)> {
    let bytes = sql.as_bytes();
    while *index < bytes.len() {
        let start = *index;
        let (from, to) = match bytes[start] {
            b'\'' => {
                *index = skip_quoted(bytes, start + 1, b'\'');
                continue;
            }
            b'-' if bytes.get(start + 1) == Some(&b'-') => {
                *index = skip_line_comment(bytes, start + 2);
                continue;
            }
            b'/' if bytes.get(start + 1) == Some(&b'*') => {
                *index = skip_block_comment(bytes, start + 2);
                continue;
            }
            quote @ (b'"' | b'`' | b'[') => {
                let from = start + 1;
                *index = if quote == b'[' {
                    skip_bracket_identifier(bytes, from)
                } else {
                    skip_quoted(bytes, from, quote)
                };
                let close = if quote == b'[' { b']' } else { quote };
                let to = if *index > from && bytes[*index - 1] == close {
                    *index - 1
                } else {
                    *index
                };
                (from, to)
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                *index += 1;
                while bytes
                    .get(*index)
                    .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                {
                    *index += 1;
                }
                (start, *index)
            }
            _ => {
                *index += 1;
                continue;
            }
        };
        return Some((start..*index, &sql[from..to]));
    }
    None
}

/// The identifiers of `sql` in order, lowercased, as `(start, end, name)`
/// byte ranges; see [`next_identifier`].
#[cfg(test)]
pub(crate) fn sql_identifiers(sql: &str) -> Vec<(usize, usize, String)> {
    let mut index = 0;
    std::iter::from_fn(|| next_identifier(sql, &mut index))
        .map(|(span, name)| (span.start, span.end, name.to_ascii_lowercase()))
        .collect()
}

/// A table a statement may write, as the statement spells it.
#[cfg(any(test, feature = "hiqlite-store"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WriteTarget<'a> {
    name: &'a str,
    /// The write may delete rows: a `DELETE FROM`, a `REPLACE INTO` /
    /// `INSERT OR REPLACE INTO`, or an `UPDATE OR REPLACE` (a replace deletes
    /// the row it conflicts with).
    pub(crate) deletes: bool,
}

#[cfg(any(test, feature = "hiqlite-store"))]
impl WriteTarget<'_> {
    pub(crate) fn is(&self, table: &str) -> bool {
        self.name.eq_ignore_ascii_case(table)
    }
}

/// Every table `sql` may write: each `INSERT … INTO`, `REPLACE INTO`,
/// `UPDATE [OR …]` or `DELETE FROM` target, anywhere in the text — a trigger
/// body or a CTE included. String literals and comments are skipped; quoted
/// identifiers count; a `schema.` qualifier (spaced or not) is ignored.
///
/// An over-approximation by design: its caller (the applied view's write
/// floors) only closes a node-local view for about one watermark period on a
/// false positive, while a false negative would let a lagging replica answer
/// a read this process's own write must already show.
///
/// Every replicated write is classified on its caller's task, so this reads
/// the statement once however many tables the caller asks about.
#[cfg(any(test, feature = "hiqlite-store"))]
pub(crate) fn write_targets(sql: &str) -> Vec<WriteTarget<'_>> {
    let mut targets = Vec::new();
    // The three identifiers before the current one, nearest first.
    let mut previous: [&str; 3] = [""; 3];
    let mut index = 0;
    while let Some((span, name)) = next_identifier(sql, &mut index) {
        if sql[span.end..].trim_start().starts_with('.') {
            // `main.settings`, `main . settings`: not a keyword.
            continue;
        }
        let was = |nth: usize, word: &str| previous[nth].eq_ignore_ascii_case(word);
        let update_or = was(1, "or") && was(2, "update");
        let delete_from = was(0, "from") && was(1, "delete");
        let into = was(0, "into");
        if into || update_or || delete_from || was(0, "update") {
            targets.push(WriteTarget {
                name,
                deletes: delete_from
                    || (into && was(1, "replace"))
                    || (update_or && was(0, "replace")),
            });
        }
        previous = [name, previous[0], previous[1]];
    }
    targets
}

/// Whether `sql` may write rows of `table`; see [`write_targets`].
#[cfg(test)]
pub(crate) fn writes_table(sql: &str, table: &str) -> bool {
    write_targets(sql).iter().any(|target| target.is(table))
}

/// Whether `sql` may delete rows of `table`; see [`WriteTarget::deletes`].
#[cfg(test)]
pub(crate) fn deletes_rows_of(sql: &str, table: &str) -> bool {
    write_targets(sql)
        .iter()
        .any(|target| target.deletes && target.is(table))
}

fn skip_quoted(bytes: &[u8], mut index: usize, quote: u8) -> usize {
    while index < bytes.len() {
        if bytes[index] == quote {
            if bytes.get(index + 1) == Some(&quote) {
                index += 2;
            } else {
                return index + 1;
            }
        } else {
            index += 1;
        }
    }
    index
}

fn skip_bracket_identifier(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && bytes[index] != b']' {
        index += 1;
    }
    (index + 1).min(bytes.len())
}

fn skip_line_comment(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && !matches!(bytes[index], b'\n' | b'\r') {
        index += 1;
    }
    index
}

fn skip_block_comment(bytes: &[u8], mut index: usize) -> usize {
    while index + 1 < bytes.len() {
        if bytes[index] == b'*' && bytes[index + 1] == b'/' {
            return index + 2;
        }
        index += 1;
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    use super::*;

    const SQLITE_MODULES: &[(&str, &str)] = &[
        ("annotations.rs", include_str!("sqlite/annotations.rs")),
        ("curation.rs", include_str!("sqlite/curation.rs")),
        ("apikeys.rs", include_str!("sqlite/apikeys.rs")),
        ("cache.rs", include_str!("sqlite/cache.rs")),
        (
            "classification.rs",
            include_str!("sqlite/classification.rs"),
        ),
        ("coordination.rs", include_str!("sqlite/coordination.rs")),
        ("dv_conversion.rs", include_str!("sqlite/dv_conversion.rs")),
        ("file_grants.rs", include_str!("sqlite/file_grants.rs")),
        ("fragindex.rs", include_str!("sqlite/fragindex.rs")),
        (
            "fragment_index_cluster.rs",
            include_str!("sqlite/fragment_index_cluster.rs"),
        ),
        ("dvr.rs", include_str!("sqlite/dvr.rs")),
        ("housekeeping.rs", include_str!("sqlite/housekeeping.rs")),
        ("remote.rs", include_str!("sqlite/remote.rs")),
        ("invitations.rs", include_str!("sqlite/invitations.rs")),
        (
            "jellyfin_identity.rs",
            include_str!("sqlite/jellyfin_identity.rs"),
        ),
        (
            "jellyfin_catalog.rs",
            include_str!("sqlite/jellyfin_catalog.rs"),
        ),
        ("jellyfin_play.rs", include_str!("sqlite/jellyfin_play.rs")),
        (
            "jellyfin_login.rs",
            include_str!("sqlite/jellyfin_login.rs"),
        ),
        ("library.rs", include_str!("sqlite/library.rs")),
        (
            "library_channels.rs",
            include_str!("sqlite/library_channels.rs"),
        ),
        (
            "live_tv_resource.rs",
            include_str!("sqlite/live_tv_resource.rs"),
        ),
        ("lifecycle.rs", include_str!("sqlite/lifecycle.rs")),
        ("media.rs", include_str!("sqlite/media.rs")),
        ("mod.rs", include_str!("sqlite/mod.rs")),
        ("native_backup.rs", include_str!("sqlite/native_backup.rs")),
        ("native_source.rs", include_str!("sqlite/native_source.rs")),
        ("offline.rs", include_str!("sqlite/offline.rs")),
        ("outbox.rs", include_str!("sqlite/outbox.rs")),
        (
            "playback_handoffs.rs",
            include_str!("sqlite/playback_handoffs.rs"),
        ),
        (
            "device_sign_ins.rs",
            include_str!("sqlite/device_sign_ins.rs"),
        ),
        (
            "background_jobs.rs",
            include_str!("sqlite/background_jobs.rs"),
        ),
        ("plex_account.rs", include_str!("sqlite/plex_account.rs")),
        ("pretranscode.rs", include_str!("sqlite/pretranscode.rs")),
        ("publication.rs", include_str!("sqlite/publication.rs")),
        ("reading.rs", include_str!("sqlite/reading.rs")),
        ("sessions.rs", include_str!("sqlite/sessions.rs")),
        ("shared_cache.rs", include_str!("sqlite/shared_cache.rs")),
        ("sharing.rs", include_str!("sqlite/sharing.rs")),
        ("telemetry.rs", include_str!("sqlite/telemetry.rs")),
        (
            "timeline_annotations.rs",
            include_str!("sqlite/timeline_annotations.rs"),
        ),
        ("trakt.rs", include_str!("sqlite/trakt.rs")),
        ("users.rs", include_str!("sqlite/users.rs")),
        ("watch.rs", include_str!("sqlite/watch.rs")),
    ];

    /// Production code is the file with every `#[cfg(test)]`-gated item
    /// removed: test modules (inline or `#[path]`, such as `sessions.rs`'s
    /// `adaptive_attempt_tests` near its top), test-only `fn`s and `impl`s.
    /// Cutting at the first gate instead hid every production site after a
    /// gated item; cutting at the first test module counted test-only items.
    fn production_source(source: &str) -> String {
        const GATE: &str = "#[cfg(test)]";
        let mut production = String::with_capacity(source.len());
        let mut rest = source;
        while let Some(at) = rest.find(GATE) {
            let line = rest[..at].rfind('\n').map_or(0, |newline| newline + 1);
            if !rest[line..at].trim().is_empty() {
                production.push_str(&rest[..at + GATE.len()]);
                rest = &rest[at + GATE.len()..];
                continue;
            }
            production.push_str(&rest[..line]);
            rest = &rest[at + GATE.len()..];
            // Further attributes belong to the same gated item.
            while rest.trim_start().starts_with("#[") {
                let attribute = rest.len() - rest.trim_start().len();
                rest = &rest[attribute + item_end(&rest[attribute..]) + 1..];
            }
            rest = &rest[item_end(rest) + 1..];
        }
        production.push_str(rest);
        production
    }

    /// Byte offset of the `;` or closing brace ending the item (or bracketed
    /// attribute) at the start of `item`, outside nested delimiters.
    fn item_end(item: &str) -> usize {
        let mut depth = 0usize;
        for (at, byte) in item.bytes().enumerate() {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth = depth.checked_sub(1).expect("balanced gated item");
                    let attribute = byte == b']' && item.starts_with("#[");
                    if depth == 0 && (byte == b'}' || attribute) {
                        return at;
                    }
                }
                b';' if depth == 0 => return at,
                _ => {}
            }
        }
        item.len() - 1
    }

    fn source_for(module: &str) -> &'static str {
        static PRODUCTION: std::sync::OnceLock<BTreeMap<&'static str, String>> =
            std::sync::OnceLock::new();
        PRODUCTION
            .get_or_init(|| {
                SQLITE_MODULES
                    .iter()
                    .map(|(name, source)| (*name, production_source(source)))
                    .collect()
            })
            .get(module)
            .map(String::as_str)
            .unwrap_or_else(|| panic!("unregistered SQLite module {module}"))
    }

    fn without_visibility(line: &str) -> &str {
        if let Some(declaration) = line.strip_prefix("pub ") {
            return declaration;
        }
        line.strip_prefix("pub(")
            .and_then(|restricted| restricted.split_once(") "))
            .map_or(line, |(_, declaration)| declaration)
    }

    fn method_source(site: &SqliteTransactionSite) -> &'static str {
        let source = source_for(site.module);
        let keyword = if site.is_async { "async fn" } else { "fn" };
        let declaration = format!("{keyword} {}", site.method);
        let start = source
            .match_indices(&declaration)
            .find_map(|(start, _)| {
                let prefix = source[..start]
                    .rsplit('\n')
                    .next()
                    .unwrap_or_default()
                    .trim_start();
                (without_visibility(prefix).trim().is_empty()
                    && matches!(
                        source.as_bytes().get(start + declaration.len()),
                        Some(b'(' | b'<')
                    ))
                .then_some(start)
            })
            .unwrap_or_else(|| {
                panic!(
                    "missing {declaration}( or {declaration}< in {}",
                    site.module
                )
            });
        let tail = &source[start + declaration.len()..];
        // Classify the actual boundary owner, including the shared free
        // activation/renewal helpers, rather than their delegating methods.
        let end = tail
            .match_indices('\n')
            .map(|(newline, _)| newline + 1)
            .find(|next| {
                let line = tail[*next..].lines().next().unwrap_or_default();
                let declaration = without_visibility(line.strip_prefix("    ").unwrap_or(line));
                declaration.starts_with("fn ") || declaration.starts_with("async fn ")
            })
            .map_or(source.len(), |offset| start + declaration.len() + offset);
        &source[start..end]
    }

    #[test]
    fn replicated_sql_covers_every_hiqlite_panicking_function() {
        let forbidden = FORBIDDEN_IDENTIFIERS
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        let missing = HIQLITE_GUARDED_IDENTIFIERS
            .iter()
            .copied()
            .filter(|identifier| !forbidden.contains(identifier))
            .collect::<Vec<_>>();
        assert!(missing.is_empty(), "hiqlite guardrail gaps: {missing:?}");
    }

    #[test]
    fn replicated_sql_requires_leader_bound_values() {
        for identifier in FORBIDDEN_IDENTIFIERS {
            let sql = format!("INSERT INTO facts(value) VALUES ({identifier}())");
            let error = ReplicatedSql::new(&sql).expect_err("forbidden value");
            assert_eq!(error.identifier(), *identifier);
        }

        let error = ReplicatedSql::new("INSERT INTO facts(value) VALUES (CURRENT_TIMESTAMP)")
            .expect_err("unguarded clock keyword");
        assert_eq!(error.identifier(), "current_timestamp");
    }

    #[test]
    fn quoted_data_and_comments_do_not_trigger_the_policy() {
        let sql = ReplicatedSql::new(
            "INSERT INTO facts(name, note) VALUES ($1, 'unixepoch()'); \
             -- last_insert_rowid() documents the old implementation\n\
             UPDATE facts SET \"current_timestamp\" = $2 WHERE name = $1",
        )
        .expect("only executable identifiers are governed");
        assert!(sql.as_str().starts_with("INSERT"));
    }

    #[test]
    fn one_pass_lists_every_table_a_statement_may_write() {
        let targets = |sql: &'static str| {
            write_targets(sql)
                .into_iter()
                .map(|target| (target.name, target.deletes))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            targets(
                "WITH gone AS (DELETE FROM devices WHERE id = $1 RETURNING id) \
                 INSERT OR REPLACE INTO main . \"Settings\" SELECT key FROM files; \
                 UPDATE OR REPLACE [libraries] SET name = 'UPDATE users'; \
                 insert into Files DEFAULT VALUES -- DELETE FROM tokens"
            ),
            [
                ("devices", true),
                ("Settings", true),
                // The word after `UPDATE` always counts; no table is named `OR`.
                ("OR", false),
                ("libraries", true),
                ("Files", false),
            ]
        );
        assert_eq!(
            targets("SELECT settings FROM files WHERE \"update\" = 1"),
            []
        );
    }

    #[test]
    fn compare_and_swap_requires_exactly_one_changed_row() {
        assert_eq!(classify_cas(0), Ok(CasOutcome::Stale));
        assert_eq!(classify_cas(1), Ok(CasOutcome::Applied));
        assert_eq!(classify_cas(2).expect_err("too many").actual(), 2);
    }

    #[test]
    fn every_sqlite_transaction_is_named_once() {
        let mut methods = SQLITE_TRANSACTION_SITES
            .iter()
            .map(|site| (site.module, site.method))
            .collect::<Vec<_>>();
        let original_len = methods.len();
        methods.sort_unstable();
        methods.dedup();
        assert_eq!(methods.len(), original_len);
        // 87 on the DVR merge: 80 from the merge described below, plus the
        // seven `dvr.rs` boundaries this effort adds. Each of those seven is a
        // read-then-write that a second writer between the two halves would
        // corrupt: `put_dvr_rule` and `put_dvr_reminder` (upsert),
        // `reorder_dvr_rules` (every row's position moves together),
        // `insert_dvr_airing_if_absent` (the whole point is that exactly one
        // of two racing expansions wins), `request_dvr_stop` and
        // `repoint_dvr_rule_rows` (a state change conditional on the state
        // just read), and `transition_dvr_reminders` (arm-to-fired for a
        // window, where a half-applied sweep fires some reminders twice). The
        // list's other DVR methods open none: the plain reads, and the single
        // conditional `UPDATE`s whose condition is in the statement.
        //
        // 80 came from the merge before this one. Both of those parents moved
        // the counter from a shared 66 and neither parent's total described
        // the merged tree, so it was read off the merge rather than added up —
        // but every boundary each of them classified was retained, and the
        // arithmetic happened to agree:
        //
        // * main reached 69 — 67 after `put_settings_if_generation`'s
        //   generation-fenced write, plus the two `users.rs` boundaries that
        //   pair a password change with revoking that user's tokens,
        //   `reset_password_and_revoke_tokens` and
        //   `promote_user_and_reset_password`. Those existed unclassified,
        //   which is what `every_sqlite_transaction_site_is_classified` was
        //   failing on.
        // * this effort added `reserve_producer_recovery` and
        //   `settle_producer_recovery`. The durable decoder-recovery ledger
        //   has three store methods and two boundaries:
        //   `producer_recovery_for_epoch` is a read and deliberately opens
        //   none, because the connection mutex already serializes it against
        //   every write in the store.
        //
        // 97 after the recording-event, subject-write and content-analysis
        // repair work: seven more `dvr.rs` boundaries that pair a state change
        // with the event explaining it (a half-applied pair is a recording
        // whose history disagrees with its state), `subject_write`, and the two
        // `fragment_index_cluster.rs` boundaries that read a job or a prior
        // repair and write conditionally on what they read.
        //
        // 98 with C-04's device inventory:
        // `delete_token_by_prefix_for_user` counts the rows an eight-hex
        // prefix matches and deletes the one it matched in one boundary,
        // because the count is the authorization for the delete. Registering
        // it is this commit's whole change to this list; M3 added the
        // boundary and left it unnamed.
        // 100 with subtitle-source enqueue and foreground claim. The enqueue
        // joins or promotes before inserting; the claim writes its attempt
        // row only when it wins the conditional request update.
        //
        // 101 with K-05's `with_read_txn`: a read-pool helper that holds one
        // `BEGIN DEFERRED` across a closure's statements so a library page
        // and its count come from one snapshot. It reads only; M1 added the
        // boundary and this registers it.
        //
        // The number is written out rather than derived so that adding a
        // transaction boundary has to be a deliberate edit here. That is the
        // point of the assertion: two of the sites above reached main without
        // one, and ten more did before this correction.
        // Seven legacy execution boundaries now use the one common queue
        // transaction bridge: six claim/publication methods and submission.
        // Subtitle execution now uses the common queue transaction.
        // E2 retires the unfenced manifest-cursor transaction.
        // DVR catalog cleanup removes the linked rows and clears the recording
        // links together so a failed delete remains retryable.
        // Reconciliation adds one atomic successor-insert / predecessor-retire
        // batch. Its SQL predicates own all branching, as in the replicated twin.
        //
        // 97 with authenticated candidate recovery: `observe_candidate_recovery`
        // prunes and inserts in one boundary and returns the scope's memory
        // only when the fenced insert applied. The migration boundary moved
        // from `migrate` into `apply_migration_step` without changing the
        // count: one boundary per step, now stamping `user_version` inside it.

        // Jellyfin play activation binds and conditionally supersedes in one
        // boundary that branches on the binding's rows affected.
        // Merged with main's candidate recovery: 96 + 4 + 1.
        //
        // 103 with continuous quality's two `sessions.rs` boundaries:
        // `request_quality_cancellation` prunes, inserts and reads the winning
        // receipt back, and `settle_quality_cancellation` settles and reads
        // whether the receipt is settled for this owner.
        // Sharing adds three coherent capsule read snapshots and one verbatim
        // guarded transaction, each measured in sqlite/sharing.rs.
        // Cinema adds one paired receiver/grant revoke and four guarded
        // invitation admission/cleanup boundaries, registered above.
        // Root removal adds one guarded delete/prune boundary, named once.
        // v113 adds the atomic annotation rating replacement/fetch marker.
        // Playback handoff redemption adds one fixed claim/mint batch.
        // Node removal retires the removed node's analysis requests and their
        // attempts in one batch (`retire_analysis_requests_for_node`).
        // Curation adds four: tag merge, bulk membership, one title's checklist,
        // suggestion rejections.
        // Adaptive resources add three: the attempt authority's read snapshot
        // and statement batch, and the guarded resource-capacity update.
        // Enhancement admin priority adds one atomic catalogue check and install.
        // Native Source startup checks the layout before publishing authority.
        // The Plex source connector adds two: the Plex link put and unlink
        // that move the Plex switch.
        // Retiring stranded subtitle requests bumps the repair epoch and
        // cancels the rows in one batch (`retire_stranded_subtitle_requests`).
        // Retiring an unused Dolby Vision recovery guard unlinks its row and
        // deletes the guard in one batch (`retire_dv_recovery_guard_intent`).
        // Device sign-in redemption adds one fixed mint/spend batch, and the
        // start one for the request with its nearby-prompt opt-in.
        // Account deletion adds one: `delete_user_row`, which keeps closed
        // adaptive playback history and settles the Plex switch.
        assert_eq!(methods.len(), 133);
    }

    mod source_inventory {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/support/rust_source_inventory.rs"
        ));
    }

    #[test]
    fn every_sqlite_transaction_site_is_classified() {
        let source_directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/store/sqlite");

        let actual_modules = source_inventory::production_files(
            &source_directory,
            &[&source_directory.join("mod.rs")],
        )
        .into_iter()
        .map(|path| {
            path.strip_prefix(&source_directory)
                .expect("SQLite source file")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect::<BTreeSet<_>>();
        let registered_modules = SQLITE_MODULES
            .iter()
            .map(|(module, _)| (*module).to_owned())
            .collect::<BTreeSet<_>>();
        assert_eq!(
            actual_modules, registered_modules,
            "register every SQLite module"
        );

        let observed = SQLITE_MODULES
            .iter()
            .flat_map(|(module, _)| {
                let source = source_for(module);
                [
                    (
                        (*module, TransactionMechanism::RusqliteTransaction),
                        source
                            .matches(TransactionMechanism::RusqliteTransaction.source_marker())
                            .count(),
                    ),
                    (
                        (*module, TransactionMechanism::RawBeginBatch),
                        source
                            .matches(TransactionMechanism::RawBeginBatch.source_marker())
                            .count(),
                    ),
                    (
                        (*module, TransactionMechanism::RusqliteImmediateTransaction),
                        source
                            .matches(
                                TransactionMechanism::RusqliteImmediateTransaction.source_marker(),
                            )
                            .count(),
                    ),
                ]
            })
            .filter(|(_, count)| *count > 0)
            .collect::<BTreeMap<_, _>>();
        let mut expected = BTreeMap::new();
        for site in SQLITE_TRANSACTION_SITES {
            *expected.entry((site.module, site.mechanism)).or_insert(0) += 1;
            assert_eq!(
                method_source(site)
                    .matches(site.mechanism.source_marker())
                    .count(),
                1,
                "{}.{} must own exactly one classified transaction boundary",
                site.module,
                site.method,
            );
        }
        assert_eq!(
            observed, expected,
            "classify every production transaction boundary"
        );
    }
}
