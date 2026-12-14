//! The Plex End sweep (docs/features/PLEX-SOURCE-CONNECTOR-PLAYBACK.md §4
//! "End and sweep").
//!
//! Every node reads the Plex rows that still owe, or may owe, a Plex End.
//! A row whose route has no live owner (its lease lapsed, or the route is
//! gone) and that no actor on this node holds is ended here: its route is
//! retired, Plex is told through the import's current verified connection
//! (never the row's stored text) with the token of the account the row
//! played as ([`token_for_row`]), and the row is settled. Ownership is the
//! route lease, so any node may finish what a lapsed owner left. A direct
//! row has no transcode to stop (F32): it is sent a `stopped` timeline at 0
//! with the row's own token (harmless, F39; Plex delists it at once, F37)
//! and settles `absent`. Without a token, or while Plex fails, it settles
//! `absent` once Plex has reaped it, its lease plus 4 minutes (F33).
//!
//! Every [`PRUNE_EVERY_PASSES`]th pass also prunes settled rows a day old
//! whose route row is gone ([`prune_settled`]), so finished playbacks do
//! not accumulate.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

use plurx_core::error::StoreError;
use plurx_core::sharing_plex_sessions::{
    PlexDelivery, PlexSessionOwner, PlexSessionPrune, PlexSessionState, PlexSessionWrite,
    UnsettledPlexSession, PLEX_ENDED_RETENTION_MS, PLEX_PRUNE_BATCH,
};
use plurx_plex::playback::SessionWire;
use plurx_plex::{PlexToken, PmsError};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::plex_account::ServerAccess;
use crate::state::{clock_ms, AppState};

use super::account::{PlayingAccount, TokenSource};
use super::end::{decide, end_once, EndAttempt, Settlement};
use super::reader::PlexReader;

const SWEEP_EVERY: Duration = Duration::from_secs(30);
const PLAYBACK_TIMEOUT: Duration = Duration::from_secs(30);
/// Sweep passes between prunes of settled rows: about ten minutes.
const PRUNE_EVERY_PASSES: u64 = 20;
/// Prune batches one pass may run, so an upgrade backlog drains over a few
/// passes without one pass holding the store.
const PRUNE_BATCHES_PER_PASS: usize = 8;

/// Attempts per incarnation, so failures back off toward `expired`.
pub(crate) type Attempts = HashMap<Uuid, u32>;

/// Run the sweep until shutdown.
pub(crate) async fn run(state: AppState, shutdown: CancellationToken) {
    let mut attempts = Attempts::new();
    let mut passes = 0;
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(SWEEP_EVERY) => {}
        }
        pass(&state, &mut attempts, &mut passes).await;
    }
}

/// One sweep pass, and on every [`PRUNE_EVERY_PASSES`]th (the first
/// included) a prune. The prune is its own step: [`sweep_once`] returns
/// early when nothing is unsettled, which is exactly when settled rows
/// are left to prune.
async fn pass(state: &AppState, attempts: &mut Attempts, passes: &mut u64) {
    sweep_once(state, attempts).await;
    if passes.is_multiple_of(PRUNE_EVERY_PASSES) {
        prune_once(state).await;
    }
    *passes = passes.wrapping_add(1);
}

/// Prune settled rows past their retention on this pass.
async fn prune_once(state: &AppState) -> usize {
    let store = &state.store;
    prune_settled(
        || store.local_prunable_plex_hint(clock_ms().saturating_sub(PLEX_ENDED_RETENTION_MS)),
        || async {
            let members = PlexReader::plex_members(state).await.ok().flatten();
            store
                .prune_ended_plex_sessions(clock_ms(), members.as_ref())
                .await
        },
    )
    .await
}

/// Up to [`PRUNE_BATCHES_PER_PASS`] prune batches while this node's own
/// replica still holds a prunable row (no consensus when it holds none;
/// the prune alone decides what is deleted). A short batch, a refusal or
/// an error ends the pass; the next prune pass resumes. Returns the rows
/// deleted.
async fn prune_settled<H, HF, P, PF>(mut hint: H, mut prune: P) -> usize
where
    H: FnMut() -> HF,
    HF: std::future::Future<Output = Result<bool, StoreError>>,
    P: FnMut() -> PF,
    PF: std::future::Future<Output = Result<PlexSessionPrune, StoreError>>,
{
    let mut pruned = 0;
    for _ in 0..PRUNE_BATCHES_PER_PASS {
        match hint().await {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => {
                tracing::debug!(target: "plurx::sharing", %error,
                    "Plex session prune hint unavailable; pruning on a later pass");
                break;
            }
        }
        match prune().await {
            Ok(PlexSessionPrune::Pruned(rows)) => {
                pruned += rows;
                if rows < PLEX_PRUNE_BATCH {
                    break;
                }
            }
            Ok(outcome) => {
                tracing::debug!(target: "plurx::sharing", ?outcome,
                    "Plex session prune not applied; pruning on a later pass");
                break;
            }
            Err(error) => {
                tracing::warn!(target: "plurx::sharing", %error, "Plex session prune failed");
                break;
            }
        }
    }
    if pruned > 0 {
        tracing::debug!(target: "plurx::sharing", pruned, "pruned settled Plex session rows");
    }
    pruned
}

/// One pass over the unsettled rows.
pub(crate) async fn sweep_once(state: &AppState, attempts: &mut Attempts) {
    let store = &state.store;
    let Some(rows) = owed_rows(store.local_unsettled_plex_hint(), || {
        store.unsettled_plex_sessions(256)
    })
    .await
    else {
        return;
    };
    let now = clock_ms();
    attempts.retain(|incarnation, _| rows.iter().any(|r| r.incarnation_id == *incarnation));
    for row in rows {
        if state.sharing.plex_sessions.owns(row.incarnation_id) {
            continue;
        }
        let live_owner =
            row.owner_node_id.is_some() && row.lease_expires_at_ms.is_some_and(|lease| lease > now);
        if live_owner && row.state != PlexSessionState::Ending {
            continue;
        }
        let attempt = attempts.entry(row.incarnation_id).or_insert(0);
        if let Some(settlement) = end_orphan(state, &row, "revoked", *attempt).await {
            let members = PlexReader::plex_members(state).await.ok().flatten();
            super::playback::settle(state, row.incarnation_id, settlement, members.as_ref()).await;
            attempts.remove(&row.incarnation_id);
        } else {
            *attempt = attempt.saturating_add(1);
        }
    }
}

/// The rows this pass owes, read in two steps. The sweep runs every 30 s on
/// every node whether or not Plex was ever used, so this node's own replica
/// is asked first (no consensus); only a replica holding an unsettled Plex
/// row pays the linearizable read, which alone decides what is swept. The
/// hint ignores the Plex switch: rows left when it turns off still owe their
/// End. A row this replica has not applied yet is swept on the first pass
/// after it applies (or by a node that has it). A hint that fails is no
/// answer, so the consistent read runs. `None` skips this pass.
async fn owed_rows<H, R, F>(hint: H, rows: R) -> Option<Vec<UnsettledPlexSession>>
where
    H: std::future::Future<Output = Result<bool, StoreError>>,
    R: FnOnce() -> F,
    F: std::future::Future<Output = Result<Vec<UnsettledPlexSession>, StoreError>>,
{
    match hint.await {
        Ok(false) => return None,
        Ok(true) => {}
        Err(error) => {
            tracing::debug!(target: "plurx::sharing", %error,
                "Plex session sweep hint unavailable; reading the cluster");
        }
    }
    match rows().await {
        Ok(rows) => Some(rows),
        Err(error) => {
            tracing::warn!(target: "plurx::sharing", %error, "Plex session sweep could not read");
            None
        }
    }
}

/// What a Plex row recorded as the viewer, as Plex was told it: only a
/// globally routable viewer was forwarded.
fn forwarded(row: &UnsettledPlexSession) -> Option<IpAddr> {
    let ip: IpAddr = row.viewer_address.as_deref()?.parse().ok()?;
    super::address::forwarded_for_recorded(ip)
}

/// End a row no actor on this node holds, now, once: what a superseding
/// Start does for a session another node owns. Unlike the sweep, this
/// retires a live owner's route (by its exact owner and epoch). A stop that
/// fails leaves the row `ending` for the sweep; a refused retire leaves the
/// row to whoever holds its route now.
pub(crate) async fn end_now(state: &AppState, row: &UnsettledPlexSession, reason: &'static str) {
    if let Some(settlement) = end_orphan(state, row, reason, 0).await {
        let members = PlexReader::plex_members(state).await.ok().flatten();
        super::playback::settle(state, row.incarnation_id, settlement, members.as_ref()).await;
    }
}

/// One End attempt for an orphan, retiring its route as `reason`. `None`
/// retries on a later pass.
async fn end_orphan(
    state: &AppState,
    row: &UnsettledPlexSession,
    reason: &'static str,
    attempt: u32,
) -> Option<Settlement> {
    let now = clock_ms();
    let lease = row.lease_expires_at_ms.unwrap_or(row.updated_at_ms);
    if row.state != PlexSessionState::Ending {
        if let (Some(node), Some(epoch)) = (&row.owner_node_id, row.owner_epoch) {
            let members = PlexReader::plex_members(state).await.ok()?;
            // Retire needs no login authority: it only ends access.
            let retired = state
                .store
                .retire_plex_session(
                    &PlexSessionOwner {
                        incarnation_id: row.incarnation_id,
                        owner_node_id: node.clone(),
                        owner_epoch: epoch,
                        now_ms: now,
                    },
                    reason,
                    members.as_ref(),
                )
                .await
                .ok()?;
            // Refused: the route is not this owner's any more (its epoch
            // moved under us). Whoever holds it now ends it; Plex is not
            // told from here.
            if retired != PlexSessionWrite::Written {
                if retired == PlexSessionWrite::Refused {
                    tracing::warn!(target: "plurx::sharing", incarnation = %row.incarnation_id,
                        reason, "Plex orphan retire refused: the route moved; not stopping it");
                }
                return None;
            }
        }
    }
    // A direct play has nothing to stop (F32), and its position died with
    // its owner: a `stopped` timeline at 0 delists it (F37, F39); without
    // one Plex reaps it on its own (F33).
    let direct = row.delivery == PlexDelivery::Direct;
    // Stopping is impossible once the import or its token is gone: nobody
    // holds a credential Plex would accept for this session.
    let stoppable = match state.store.plex_import(row.import_id).await {
        Ok(Some(record)) => state
            .sharing
            .key
            .open_plex(
                plurx_core::secrets::PlexSecret::ServerToken {
                    import: row.import_id,
                    client_identifier: &record.client_identifier,
                },
                &record.token,
            )
            .is_ok(),
        Ok(None) => false,
        Err(_) => return None,
    };
    let import = match state.store.sharing_import(row.import_id).await {
        Ok(import) => import,
        Err(_) => return None,
    };
    let Some(import) = import.filter(|_| stoppable) else {
        if direct {
            return super::end::direct_orphan(now, lease);
        }
        return Some(Settlement::TokenRefused);
    };
    let wire = SessionWire::new(&row.plex_session.to_string(), forwarded(row)).ok()?;
    // The connection is chosen again through the verified selection.
    let reader =
        match PlexReader::open(&state.sharing.plex, &state.sharing.key, state, &import).await {
            Ok(reader) => reader,
            Err(_) if direct => return super::end::direct_orphan(now, lease),
            Err(_) => {
                return settled(decide(
                    Err(PmsError::Transport("no verified connection".into())),
                    attempt,
                    now,
                    lease,
                ))
            }
        };
    let client = reader.playback_client(PLAYBACK_TIMEOUT).ok()?;
    let Some(token) = token_for_row(state, &reader, row).await else {
        if direct {
            return super::end::direct_orphan(now, lease);
        }
        // No token of the row's own account: no stop is sent (another
        // account's could answer a misleading 404 and settle early). The row
        // ends `expired` once Plex's own idle expiry has passed.
        return settled(decide(
            Err(PmsError::Transport(
                "no token of the playing account".into(),
            )),
            attempt,
            now,
            lease,
        ));
    };
    if direct {
        let sent = client
            .timeline(
                &token,
                &wire,
                &row.rating_key,
                plurx_plex::playback::TimelineState::Stopped,
                0,
                0,
            )
            .await;
        return super::end::direct_orphan_told(sent, now, lease);
    }
    settled(end_once(&client, &token, &wire, None, attempt, now, lease).await)
}

/// The token that stops a row's transcode: the account it played as
/// (T4b, amendment 3). `user:` (the importing account) and `admin:` rows
/// use the import's token. A `viewer:` row uses a token of the same
/// viewer's own link, and only while that link is still the account the
/// row names; otherwise `None`.
pub(crate) async fn token_for_row(
    state: &AppState,
    reader: &PlexReader<'_>,
    row: &UnsettledPlexSession,
) -> Option<PlexToken> {
    let user = match PlayingAccount::parse_label(&row.playing_account) {
        Some((TokenSource::Viewer, user)) if row.playing_user_id == Some(user) => user,
        // A viewer row that does not read back exactly has no account to
        // fetch a token for: no stop rather than another account's.
        Some((TokenSource::Viewer, _)) => return None,
        _ => return Some(reader.token().clone()),
    };
    match state
        .plex_accounts
        .server_access(user, &reader.record().client_identifier)
        .await
    {
        Ok((
            ServerAccess::Listed {
                account_uuid,
                token,
            },
            _,
        )) if row.playing_account_uuid.as_deref() == Some(account_uuid.as_str()) => Some(token),
        _ => None,
    }
}

fn settled(attempt: EndAttempt) -> Option<Settlement> {
    match attempt {
        EndAttempt::Settled(settlement) => Some(settlement),
        EndAttempt::Retry(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// The hint gates the consistent read: a replica with no unsettled
    /// Plex row costs no consistent read; one with rows, or a hint that
    /// failed, still reads the cluster.
    #[tokio::test]
    async fn plex_source_sweep_reads_the_cluster_only_when_the_replica_has_rows() {
        let reads = AtomicUsize::new(0);
        let read = || async {
            reads.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        };
        for _ in 0..10 {
            assert!(owed_rows(async { Ok(false) }, read).await.is_none());
        }
        assert_eq!(
            reads.load(Ordering::SeqCst),
            0,
            "an idle node does no consistent read"
        );

        assert!(owed_rows(async { Ok(true) }, read).await.is_some());
        assert_eq!(reads.load(Ordering::SeqCst), 1, "rows here: one read");

        assert!(owed_rows(
            async { Err(StoreError::Database("replica unavailable".into())) },
            read
        )
        .await
        .is_some());
        assert_eq!(
            reads.load(Ordering::SeqCst),
            2,
            "an unavailable hint is no answer"
        );
    }
    /// The prune drains in full batches while the hint holds, stops at a
    /// short batch, a false hint or a refusal, and never exceeds its
    /// per-pass bound; an idle replica proposes nothing.
    #[tokio::test]
    async fn plex_source_prune_drains_bounded_batches_while_the_hint_holds() {
        let prunes = AtomicUsize::new(0);
        let full = || async {
            prunes.fetch_add(1, Ordering::SeqCst);
            Ok(PlexSessionPrune::Pruned(PLEX_PRUNE_BATCH))
        };
        assert_eq!(prune_settled(|| async { Ok(false) }, full).await, 0);
        assert_eq!(
            prunes.load(Ordering::SeqCst),
            0,
            "an idle node proposes nothing"
        );
        assert_eq!(
            prune_settled(|| async { Ok(true) }, full).await,
            PRUNE_BATCHES_PER_PASS * PLEX_PRUNE_BATCH
        );
        assert_eq!(
            prunes.load(Ordering::SeqCst),
            PRUNE_BATCHES_PER_PASS,
            "bounded per pass"
        );
        let mut left = 2 * PLEX_PRUNE_BATCH + 3;
        let drained = prune_settled(
            || async { Ok(true) },
            || {
                let rows = left.min(PLEX_PRUNE_BATCH);
                left -= rows;
                async move { Ok(PlexSessionPrune::Pruned(rows)) }
            },
        )
        .await;
        assert_eq!(
            drained,
            2 * PLEX_PRUNE_BATCH + 3,
            "a short batch ends the pass"
        );
        assert_eq!(
            prune_settled(
                || async { Ok(true) },
                || async { Ok(PlexSessionPrune::Unsupported) }
            )
            .await,
            0
        );
    }

    /// A pass prunes a day-old settled row although no row is unsettled
    /// (when [`sweep_once`] has nothing to do), and keeps a younger one.
    #[tokio::test]
    async fn plex_source_sweep_prunes_settled_rows_when_nothing_is_unsettled() {
        let receiver = crate::plex_source::test_support::receiver().await;
        let state = &receiver.state;
        let old = Uuid::new_v4().to_string();
        let young = Uuid::new_v4().to_string();
        let writer = rusqlite::Connection::open(receiver.path()).expect("writer");
        for (incarnation, updated_at_ms) in [
            (&old, clock_ms() - PLEX_ENDED_RETENTION_MS - 60_000),
            (&young, clock_ms() - 60_000),
        ] {
            writer
                .execute(
                    "INSERT INTO sharing_plex_sessions(incarnation_id,import_id,plex_session,playing_account,connection,rating_key,part_key,delivery,state,end_settled,created_at_ms,updated_at_ms) VALUES(?1,?2,?1,'admin:1','https://plex.example','42','/library/parts/7','transcode','ended','stopped',1,?3)",
                    rusqlite::params![incarnation, Uuid::new_v4().to_string(), updated_at_ms],
                )
                .expect("settled row");
        }
        assert!(!state
            .store
            .local_unsettled_plex_hint()
            .await
            .expect("unsettled hint"));
        let mut passes = 0;
        pass(state, &mut Attempts::new(), &mut passes).await;
        assert_eq!(passes, 1);
        let left: Vec<String> = writer
            .prepare("SELECT incarnation_id FROM sharing_plex_sessions")
            .expect("query")
            .query_map([], |row| row.get(0))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("ids");
        assert_eq!(left, vec![young], "the day-old settled row is pruned");
    }
}
