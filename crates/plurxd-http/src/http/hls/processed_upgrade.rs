//! Processed Dolby Vision / HDR10-E as an upgrade after the first frame.
//!
//! Plan ruling 3 (Paul, 2026-11-07): processed output is never work before the
//! viewer's first frame. A create resolves the ordinary plan only; when that
//! plan could be processed it leaves an [`UpgradeIntent`] here, on the node
//! that owns the session, and so does the activation of a locally owned
//! ordinary prepared successor. The first proof that the viewer is presenting
//! the session takes the intent and runs one bounded trial: its `ttff`
//! beacon, an accepted rendering control exchange from its own generation
//! (the only proof for a resume or a stall recovery, which send no `ttff`),
//! or, for a prepared successor, its commit, which the client sends only
//! after showing the successor's frame. The trial is
//! [`crate::transcode::TranscodeManager::prepare_processed_upgrade`]. A
//! verified first window is staged as an M6 prepared successor
//! ([`super::preparation::stage_prepared_successor_as`]) and the control
//! exchange offers it like any other. Compatible rolling split sessions can
//! splice their picture at the verified transition and keep the audio.
//! Every refusal leaves the ordinary session playing. A refusal for capacity
//! that other work holds is not a verdict on the session: the upgrade waits
//! and tries again, at a bounded spacing, while the viewer is still watching.
//!
//! Cancellation: a release of the session ([`cancel_for_session`]), a newer
//! session for the playback ([`cancel_for_playback`], from
//! `cancel_preparations_for_superseded_predecessor`), or a viewer's own
//! quality change, which takes the playback's one pending-candidate slot and
//! so cancels the upgrade's claim on it.

use super::*;

use crate::media_sessions::processed_upgrade_wire::generation_proof;

pub(crate) use crate::media_sessions::processed_upgrade_wire::{
    ascii_header_json, EnhancementBlocking, EnhancementStatus, ProcessingSkip, RemoteUpgrade,
    RemoteUpgradeStart, ENHANCEMENT_STATUS_HEADER,
};

#[path = "processed_upgrade_qualification.rs"]
mod qualification;
#[cfg(test)]
pub(super) use qualification::exercise_check;
pub(super) use qualification::note_accepted_control;
#[cfg(test)]
pub(super) use qualification::tests::pending_qualification_fixture;

/// How long an intent waits for its first frame. A start whose picture has
/// not appeared by then is not one an upgrade should be spent on; the entry is
/// dropped at the next registration, not by a timer.
const FIRST_FRAME_WINDOW: std::time::Duration = std::time::Duration::from_secs(120);
/// How long an upgrade refused for capacity is kept without a rendering
/// exchange. Its viewer has already been seen presenting the session, so no
/// pause and no busy spell ends it; a release or a newer session does. This
/// only bounds an entry whose session vanished without either.
const CAPACITY_WAIT_RETENTION: std::time::Duration = std::time::Duration::from_secs(86_400);
/// The spacing between two looks at whether this node or a peer has room. A
/// look reads the admission pools and the peers' cached advertisements only.
const CAPACITY_LOOK_SPACING: std::time::Duration = std::time::Duration::from_secs(15);
/// The first and the longest spacing after a refusal by a place, this node or
/// one peer worker, that a look had seen room at. A trial opens the source and
/// may ask peers, and each peer asked leaves request rows that are never
/// pruned.
const CAPACITY_RETRY_FIRST: std::time::Duration = std::time::Duration::from_secs(15);
const CAPACITY_RETRY_LONGEST: std::time::Duration = std::time::Duration::from_secs(300);
/// How long after claiming a peer request its worker may still act on it.
#[cfg(any(target_os = "linux", test))]
const PEER_REQUEST_LIFETIME: std::time::Duration = std::time::Duration::from_secs(60);
/// How much longer this node takes an attempt it never saw close to be open.
/// The lifetime is also the attempt's own deadline, read on the worker's
/// clock: the worker may run up to it, then still has to stop its encoder and
/// give the capacity back, and its clock may be behind this one.
#[cfg(any(target_os = "linux", test))]
const PEER_CLEANUP_MARGIN: std::time::Duration = std::time::Duration::from_secs(30);
/// When an attempt claimed at `claimed` can no longer be running.
#[cfg(any(target_os = "linux", test))]
fn peer_request_expiry(claimed: std::time::Instant) -> std::time::Instant {
    claimed + PEER_REQUEST_LIFETIME + PEER_CLEANUP_MARGIN
}
/// The most of a trial's budget that refusals may use before a peer is asked
/// under the same budget. A worker needs nearly all of it for a cold
/// trial, and one cut short answers as if it could not make the recipe. Past
/// this the next look asks the peer, with a budget of its own.
const PEER_TRIAL_LATEST_START: std::time::Duration = std::time::Duration::from_secs(2);
/// Peers asked for one upgrade trial.
const PEERS_PER_TRIAL: usize = 3;
/// How long an upgrade whose viewer left its switch, or reached it before the
/// picture was rendered, waits for them to play on.
/// Its first frame was shown long ago. An explicit end of the session removes
/// it sooner; an abandoned one is dropped at a registration after this.
const MOVED_VIEWER_WINDOW: std::time::Duration = std::time::Duration::from_secs(60 * 60);

fn waiting_window(
    capacity: &Option<CapacityWait>,
    viewer_moves: u8,
    memory: &SharedCapacityMemory,
) -> std::time::Duration {
    let late_runways = memory
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .late_runways;
    if capacity.is_some() {
        CAPACITY_WAIT_RETENTION
    } else if viewer_moves == 0 && late_runways == 0 {
        FIRST_FRAME_WINDOW
    } else {
        MOVED_VIEWER_WINDOW
    }
}
/// Longer than any staged successor's own deadline, whose settlement is the
/// last thing that can still decline it.
const STAGED_RETENTION: std::time::Duration = std::time::Duration::from_secs(900);
/// Bounds the registry against a node that starts many sessions no client
/// ever reports a frame for.
const MAX_INTENTS: usize = 512;

#[cfg(any(target_os = "linux", test))]
fn hdr10_picture_splice_route_admitted(
    android_vod: bool,
    linux_vod: bool,
    capable_web: bool,
    confirmed_fel: bool,
) -> bool {
    android_vod || linux_vod || (capable_web && confirmed_fel)
}

pub(in crate::http) trait RemoteUpgradeOwner {
    fn for_owner(
        self,
        start: &RemoteStartRequest,
        plan: &crate::http::hls::start_plan::StartPlan,
        user: &plurx_core::domain::User,
        session_id: &str,
    ) -> Option<UpgradeIntent>;
}

impl RemoteUpgradeOwner for RemoteUpgrade {
    fn for_owner(
        self,
        start: &RemoteStartRequest,
        plan: &crate::http::hls::start_plan::StartPlan,
        user: &plurx_core::domain::User,
        session_id: &str,
    ) -> Option<UpgradeIntent> {
        let source = &plan.snapshot.file;
        if start.library_channel.is_some()
            || start.principal.local_user_id() != Some(user.id)
            || start.request.file_id != source.id
            || start.source_size != source.size
            || start.source_mtime != source.mtime
        {
            return None;
        }
        let mut request = start.request.clone();
        if let Some(query) = self.accepted_query {
            // The query describes discovery before normalization of the
            // ordinary audio/copy route. Retain that provenance.
            if request.candidate_context.is_some()
                || query.file_id != source.id
                || query.source_size != source.size
                || query.source_mtime != source.mtime
                || query.presentation != request.presentation
                || query.validate().is_err()
            {
                return None;
            }
            let height = super::create::ordinary_rendition_height(Some(source), &request)?;
            request.accepted_processed_ask =
                Some(Box::new(crate::transcode::ProcessedUpgradeAsk::accepted(
                    query.caps.clone(),
                    height,
                    super::create::ordinary_delivered_grade(Some(source), &request),
                    matches!(request.kind, crate::transcode::SessionKind::Copy { .. }),
                    query,
                )));
        }
        request.processed_ask_target_height()?;
        let network = match self.network {
            Some(network) => {
                let generation = plurx_core::domain::CredentialGeneration::derive(
                    user.id,
                    user.created_at,
                    &user.password_hash,
                );
                let prefix = network
                    .network_fingerprint
                    .strip_suffix("/24")?
                    .parse::<std::net::Ipv4Addr>()
                    .ok()?;
                if !crate::telemetry::CLIENT_CLASSES.contains(&network.client_class.as_str())
                    || prefix.octets()[3] != 0
                    || generation_proof(&generation) != network.generation_proof
                {
                    return None;
                }
                Some(crate::telemetry::NetworkIdentity {
                    client_class: network.client_class,
                    network_fingerprint: network.network_fingerprint,
                    credential_generation: Some(generation),
                    user_id: Some(user.id),
                })
            }
            None => None,
        };
        Some(UpgradeIntent {
            user_id: user.id,
            playback_id: request.playback_id.clone(),
            session_id: session_id.to_owned(),
            incarnation_id: start.incarnation_id.clone(),
            request,
            hdr10_intent: self.hdr10_intent,
            auto_policy: self.auto_policy,
            network,
            network_prior: self.link_starvation.map(|(height, at)| {
                plurx_core::domain::NetworkPrior {
                    link_worst_rung_height: Some(height),
                    link_starved_at_ms: Some(at),
                    ..Default::default()
                }
            }),
            incumbent_receipt: self
                .incumbent_receipt
                .filter(|value| uuid::Uuid::parse_str(value).is_ok()),
        })
    }
}

/// What the create knew that the upgrade needs, captured once, on the owner.
#[derive(Clone)]
pub(in crate::http) struct UpgradeIntent {
    pub(in crate::http) user_id: i64,
    pub(in crate::http) playback_id: String,
    pub(in crate::http) session_id: String,
    pub(in crate::http) incarnation_id: String,
    /// The ordinary request the session was started with, including its
    /// process-private candidate context (catalog query, canonical caps,
    /// planning binding), which no durable reconstruction can restore.
    pub(in crate::http) request: crate::transcode::SessionRequest,
    pub(in crate::http) hdr10_intent: bool,
    pub(in crate::http) auto_policy: bool,
    pub(in crate::http) network: Option<crate::telemetry::NetworkIdentity>,
    pub(in crate::http) network_prior: Option<plurx_core::domain::NetworkPrior>,
    pub(in crate::http) incumbent_receipt: Option<String>,
}

/// What a waiting upgrade keeps from a trial refused for capacity.
struct CapacityWait {
    /// No exchange looks for room again before this.
    not_before: std::time::Instant,
    /// Why, for the viewer, until the next trial.
    report: ProcessingSkip,
}

/// The spacing after `refusals` trials refused for capacity.
fn capacity_retry_delay(refusals: u32) -> std::time::Duration {
    CAPACITY_RETRY_FIRST
        .saturating_mul(1 << refusals.saturating_sub(1).min(8))
        .min(CAPACITY_RETRY_LONGEST)
}

/// A shared Source has no local pool advertisement on the Receiver.
/// Treat its typed capacity answer as a refused trial at one place.
/// Existing rendering exchanges supply the next look and current position.
#[derive(Default)]
pub(in crate::http) struct SharedCapacityWait {
    memory: CapacityMemory,
    last_seen: Option<std::time::Instant>,
}

impl SharedCapacityWait {
    pub(in crate::http) fn refused(&mut self, now: std::time::Instant, after: std::time::Duration) {
        let local = self.memory.refused_here(now);
        self.memory.next_trial = now.checked_add(local.max(after.min(CAPACITY_WAIT_RETENTION)));
        self.last_seen = Some(now);
    }

    pub(in crate::http) fn ready(&mut self, now: std::time::Instant) -> bool {
        if self
            .last_seen
            .is_some_and(|last| now.duration_since(last) >= CAPACITY_WAIT_RETENTION)
        {
            return false;
        }
        self.last_seen = Some(now);
        self.memory.next_trial.is_none_or(|at| now >= at)
    }
}

/// A request a peer may still be working on.
#[derive(Clone)]
struct PeerRequest {
    key: plurx_core::store::adaptive_resource_attempts::RequestKey,
    principal: plurx_core::playback_principal::PlaybackPrincipal,
    expires: std::time::Instant,
}

/// What one peer worker has refused this session. A restarted worker has a
/// new identity, and starts with nothing against it.
struct WorkerRefusals {
    worker: uuid::Uuid,
    /// Attempts that failed on room it had advertised.
    capacity: u32,
    /// Trials it ran without producing this session's recipe.
    recipe: u32,
    /// It is not asked before this.
    ask_after: std::time::Instant,
}

/// The unproduced recipes after which a worker is not asked again. The first
/// may be a read or a deadline that a warm trial meets.
const RECIPE_REFUSALS_FINAL: u32 = 2;

/// What one session's upgrade has learned about capacity. It outlives each
/// run and wait, and ends with the session.
#[derive(Default)]
struct CapacityMemory {
    /// Trials this node refused on room a look had seen here.
    refusals: u32,
    /// When a trial last asked, or the session first waited without one.
    asked_at: Option<std::time::Instant>,
    /// This node's room is not tried before this.
    next_trial: Option<std::time::Instant>,
    /// The last trial's local refusal left a peer too little time, so the
    /// next look asks the peer first.
    peer_first: bool,
    /// The bundle this node last refused, and why.
    needed: Option<crate::admission::TranscodeResourceEstimate>,
    local_reason: Option<String>,
    workers: Vec<WorkerRefusals>,
    /// The last peer request, until every attempt of it is closed.
    open_request: Option<PeerRequest>,
    /// Switches this session's viewer reached before their runway was
    /// rendered. Each gives the next attempt a longer head start.
    late_runways: u8,
}

type SharedCapacityMemory = Arc<std::sync::Mutex<CapacityMemory>>;

/// What a look at this node and its peers found, without a trial.
struct CapacityLook {
    /// Why this node's reconstruction slot cannot be had.
    slot_held: Option<String>,
    /// Whether the last refused bundle could be admitted here now.
    permits_free: bool,
    /// The best room any peer this session may ask advertises.
    peers: Option<crate::media_pool::PeerRoom>,
}

/// Where the next trial runs, if one is worth its cost.
#[derive(Debug, PartialEq, Eq)]
enum TrialPlan {
    /// Here first, then at a peer.
    Local {
        ask_busy_peers: bool,
        /// Whether the look saw room here. A refusal of room it did not see
        /// says nothing against the next look that does.
        room_seen: bool,
    },
    /// This node cannot take it, for this reason, but a peer may.
    PeersOnly {
        local_reason: String,
        ask_busy_peers: bool,
    },
    /// Nobody has room.
    Wait(String),
}

impl CapacityMemory {
    /// Each place keeps the spacing its own refusals earned, whatever room it
    /// shows and hides meanwhile, and none holds back another. A place that
    /// has refused nothing is tried on the first look that sees room there.
    fn plan(&mut self, look: CapacityLook, now: std::time::Instant) -> TrialPlan {
        use crate::media_pool::PeerRoom;
        // An advertisement and the last refused bundle are estimates. When
        // they have said no for this long, one trial asks for real.
        let overdue = self
            .asked_at
            .is_some_and(|at| now.duration_since(at) >= CAPACITY_RETRY_LONGEST);
        let slot_held = look.slot_held.is_some();
        let known_reason = self
            .local_reason
            .clone()
            .unwrap_or_else(|| "other work holds this server's capacity".to_owned());
        let blocked = look
            .slot_held
            .or_else(|| (!look.permits_free).then(|| known_reason.clone()));
        let due_here = overdue || self.next_trial.is_none_or(|at| now >= at);
        // The look counts only workers that may be asked now.
        let peer_free = look.peers.is_some_and(|room| room != PeerRoom::Busy);
        let ask_busy_peers = overdue;
        match blocked {
            None if due_here && !(self.peer_first && peer_free) => TrialPlan::Local {
                ask_busy_peers,
                room_seen: true,
            },
            blocked if peer_free || overdue && slot_held && look.peers.is_some() => {
                self.peer_first = false;
                TrialPlan::PeersOnly {
                    local_reason: blocked.unwrap_or(known_reason),
                    ask_busy_peers,
                }
            }
            Some(_) if overdue && !slot_held => TrialPlan::Local {
                ask_busy_peers,
                room_seen: false,
            },
            blocked => {
                self.asked_at.get_or_insert(now);
                TrialPlan::Wait(blocked.unwrap_or(known_reason))
            }
        }
    }

    /// This node refused room a look had seen: the spacing to its next trial.
    fn refused_here(&mut self, now: std::time::Instant) -> std::time::Duration {
        self.refusals = self.refusals.saturating_add(1);
        let delay = capacity_retry_delay(self.refusals);
        self.next_trial = Some(now + delay);
        delay
    }

    fn may_ask(&self, worker: uuid::Uuid, now: std::time::Instant) -> bool {
        self.workers
            .iter()
            .find(|known| known.worker == worker)
            .is_none_or(|known| known.recipe < RECIPE_REFUSALS_FINAL && now >= known.ask_after)
    }

    fn worker(&mut self, worker: uuid::Uuid, now: std::time::Instant) -> &mut WorkerRefusals {
        let index = self
            .workers
            .iter()
            .position(|known| known.worker == worker)
            .unwrap_or_else(|| {
                self.workers.push(WorkerRefusals {
                    worker,
                    capacity: 0,
                    recipe: 0,
                    ask_after: now,
                });
                self.workers.len() - 1
            });
        &mut self.workers[index]
    }

    /// `worker` answered that it ran the trial without producing the recipe,
    /// or this playback's evidence was against what it produced.
    #[cfg(any(target_os = "linux", test))]
    fn recipe_refused(&mut self, worker: uuid::Uuid, now: std::time::Instant) {
        let known = self.worker(worker, now);
        known.recipe = known.recipe.saturating_add(1);
        known.ask_after = now + CAPACITY_RETRY_LONGEST;
    }

    /// An attempt at a peer that a look had seen room at failed otherwise.
    fn peer_failed(&mut self, worker: uuid::Uuid, now: std::time::Instant) {
        let known = self.worker(worker, now);
        known.capacity = known.capacity.saturating_add(1);
        known.ask_after = known
            .ask_after
            .max(now + capacity_retry_delay(known.capacity));
    }
}

enum Entry {
    Waiting {
        intent: Box<UpgradeIntent>,
        registered: std::time::Instant,
        remote_owner_epoch: Option<i64>,
        capacity: Option<CapacityWait>,
        memory: SharedCapacityMemory,
        /// Runs already ended by [`VIEWER_MOVED`].
        viewer_moves: u8,
    },
    AwaitingQualification(Box<qualification::AwaitingQualification>),
    Skipped {
        playback_id: String,
        report: ProcessingSkip,
        recorded: std::time::Instant,
    },
    Running {
        playback_id: String,
        incarnation_id: String,
        claim: u64,
        cancelled: tokio_util::sync::CancellationToken,
        report: Option<ProcessingSkip>,
        /// Why it last waited for capacity, until a trial starts.
        capacity: Option<ProcessingSkip>,
    },
    /// The upgrade's successor is staged and the session still plays the
    /// ordinary picture. Kept so that a successor this server takes back
    /// becomes a decline ([`report_withdrawn_successor`]). A release or a
    /// newer session removes it like any other entry; after a commit it says
    /// nothing until then.
    Staged {
        playback_id: String,
        incarnation_id: String,
        report: Option<ProcessingSkip>,
        recorded: std::time::Instant,
    },
}

impl Entry {
    fn playback_and_incarnation(&self) -> (&str, &str) {
        match self {
            Self::Waiting { intent, .. } => (&intent.playback_id, &intent.incarnation_id),
            Self::AwaitingQualification(wait) => {
                (&wait.intent.playback_id, &wait.intent.incarnation_id)
            }
            Self::Skipped {
                playback_id,
                report,
                ..
            } => (playback_id, &report.generation),
            Self::Running {
                playback_id,
                incarnation_id,
                ..
            }
            | Self::Staged {
                playback_id,
                incarnation_id,
                ..
            } => (playback_id, incarnation_id),
        }
    }
}

fn registry() -> &'static std::sync::Mutex<std::collections::HashMap<String, Entry>> {
    static REGISTRY: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Entry>>,
    > = std::sync::OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

fn lock() -> std::sync::MutexGuard<'static, std::collections::HashMap<String, Entry>> {
    registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The sentence a viewer reads for a recorded reason. A classified refusal is
/// kept tagged (`vod_refusal`) so [`enhancement_status`] can name its code; the
/// tag is the daemon's own and never part of the explanation. Neither is what
/// a refusal says about the server's files: the run logs the full reason.
///
/// A trial's untagged errors cross many layers as plain text, some of it an
/// operating system error with the path it failed on, so any absolute path
/// left in the sentence withholds it.
fn viewer_reason(reason: &str) -> String {
    let shown = explained_reason(crate::transcode::without_helper_log(reason));
    if super::create::names_absolute_path(&shown) {
        return "this server could not prepare the enhanced stream; its log names the cause"
            .to_owned();
    }
    shown
}

fn explained_reason(reason: &str) -> String {
    // The final refusal of a trial window wraps the planner's own error, so
    // the tag can also follow the wrapper.
    for (at, _) in reason.char_indices() {
        if let Some((code, message)) = crate::transcode::vod_refusal(&reason[at..]) {
            let message = super::create::public_refusal_message(code, message);
            return format!("{}{message}", &reason[..at]);
        }
    }
    reason.to_owned()
}

pub(in crate::http) fn processing_skip(session: &str, generation: &str) -> Option<ProcessingSkip> {
    let recorded = recorded_skip(session, generation)?;
    Some(ProcessingSkip {
        reason: viewer_reason(&recorded.reason),
        generation: recorded.generation,
    })
}

fn recorded_skip(session: &str, generation: &str) -> Option<ProcessingSkip> {
    match lock().get(session) {
        Some(
            Entry::Skipped { report, .. }
            | Entry::Running {
                report: Some(report),
                ..
            }
            | Entry::Staged {
                report: Some(report),
                ..
            },
        ) if report.generation == generation => Some(report.clone()),
        Some(Entry::AwaitingQualification(wait)) if wait.report.generation == generation => {
            Some(wait.report.clone())
        }
        _ => None,
    }
}

/// A scan exclusion or a refusal naming a Dolby Vision fallback, as its
/// code and the sentence a viewer reads.
fn declined_refusal(reason: &str) -> Option<(&str, &str)> {
    crate::transcode::vod_refusal(reason).filter(|(code, _)| {
        *code == crate::transcode::NO_FEL_CODE
            || plurx_core::transcode::dv_processing::DvFallbackReason::from_refusal_code(code)
                .is_some()
    })
}

/// The session's upgrade stage for `generation`; `None` once nothing is
/// pending (no upgrade registered, or its successor is staged: the `prepare`
/// action says that).
pub(in crate::http) fn enhancement_status(
    session: &str,
    generation: &str,
) -> Option<EnhancementStatus> {
    let entries = lock();
    let entry = entries.get(session)?;
    if entry.playback_and_incarnation().1 != generation {
        return None;
    }
    let status = |stage: &str,
                  reason_code: Option<&str>,
                  reason: Option<&str>,
                  blocking: Option<EnhancementBlocking>| EnhancementStatus {
        generation: generation.to_owned(),
        stage: stage.to_owned(),
        reason_code: reason_code.map(str::to_owned),
        reason: reason.map(str::to_owned),
        blocking,
    };
    Some(match entry {
        // Refused for capacity: still pending, with the reason.
        Entry::Waiting {
            capacity: Some(CapacityWait { report, .. }),
            ..
        }
        | Entry::Running {
            capacity: Some(report),
            ..
        } => status(
            "preparing",
            Some(CAPACITY_BUSY),
            Some(&viewer_reason(&report.reason)),
            None,
        ),
        Entry::Waiting { .. } => status(
            "first_frame",
            None,
            None,
            Some(EnhancementBlocking::AwaitingFirstFrame),
        ),
        Entry::Running { report: None, .. } => status(
            "preparing",
            None,
            None,
            Some(EnhancementBlocking::SlotTrial),
        ),
        Entry::Running {
            report: Some(report),
            ..
        } => status(
            "preparing",
            None,
            Some(&viewer_reason(&report.reason)),
            None,
        ),
        Entry::AwaitingQualification(wait) => status(
            "qualifying",
            Some("qualification_pending"),
            Some(&wait.report.reason),
            Some(EnhancementBlocking::Job {
                kind: "dv_title_scan".to_owned(),
                file_id: wait.wait.file_id,
                job_id: None,
                source: Some((
                    wait.wait.request.source_size,
                    wait.wait.request.source_mtime,
                )),
            }),
        ),
        Entry::Skipped { report, .. } => match declined_refusal(&report.reason) {
            // A classified refusal names its own code (an EL pairing refusal:
            // the layers did not pair, so nothing was FEL-composed).
            Some((code, _)) => status(
                "declined",
                Some(code),
                Some(&viewer_reason(&report.reason)),
                None,
            ),
            None => status(
                "declined",
                Some("declined"),
                Some(&viewer_reason(&report.reason)),
                None,
            ),
        },
        Entry::Staged { .. } => return None,
    })
}

/// The server took back a staged upgrade successor of `predecessor` (its
/// incarnation) without the viewer's session ending. The client may never
/// have been offered it, so nothing else can tell the viewer how the upgrade
/// they were shown as preparing ended.
///
/// Only a staged upgrade is declined. While its run is still finishing the
/// entry is `Running`, and [`UpgradeRun::staged`] looks for the successor
/// itself; a stage cancelled earlier waits again instead. A successor still
/// registered for `predecessor` belongs to a later attempt.
pub(super) fn report_withdrawn_successor(predecessor: &str, reason: &str) {
    if super::preparation::upgrade_successor_registered(predecessor) {
        return;
    }
    let mut entries = lock();
    let Some(entry) = entries.values_mut().find(|entry| {
        matches!(entry, Entry::Staged { incarnation_id, .. } if incarnation_id == predecessor)
    }) else {
        return;
    };
    let playback_id = entry.playback_and_incarnation().0.to_owned();
    *entry = Entry::Skipped {
        playback_id,
        report: ProcessingSkip {
            generation: predecessor.to_owned(),
            reason: withdrawn_reason(reason).to_owned(),
        },
        recorded: std::time::Instant::now(),
    };
}

/// What a viewer reads for one of the settlement reasons
/// `preparation::settle_cancelled_preparation` is given.
fn withdrawn_reason(reason: &str) -> &'static str {
    match crate::playback_control::preparation_cancelled_label(reason) {
        "foreground_claimed" => {
            "the prepared enhanced stream was stopped because another play needed its capacity"
        }
        "incumbent_waiting" => {
            "the prepared enhanced stream was stopped because the current stream was waiting for video"
        }
        "expired" => "the prepared enhanced stream expired before playback switched to it",
        "disabled" => "prepared stream switching was turned off before the switch",
        _ => "the prepared enhanced stream was withdrawn before playback switched to it",
    }
}

static NEXT_CLAIM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Leave an upgrade waiting for `intent.session_id`'s first frame.
pub(in crate::http) fn register(intent: UpgradeIntent) {
    register_waiting(intent, None);
}

/// Bind a worker-created intent to the route that actually published on
/// that worker. A finite handoff can reach this watcher before the client
/// gets the response, but only the owner's accepted rendering exchange can
/// take this entry.
pub(in crate::http) fn register_confirmed_remote(
    pending: &mut Option<UpgradeIntent>,
    route: &MediaSessionRoute,
    owner: &str,
) {
    if pending.as_ref().is_some_and(|intent| {
        route.session_id == intent.session_id
            && route.incarnation_id == intent.incarnation_id
            && route.playback_id == intent.playback_id
            && route.principal.local_user_id() == Some(intent.user_id)
            && route.owner_node_id == owner
            && route.owner_epoch == 1
            && route.state == "active"
            && route.publication_ready_at_ms
                != plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED
            && route.lease_expires_at_ms > unix_ms()
    }) {
        if let Some(intent) = pending.take() {
            register_waiting(intent, Some(route.owner_epoch));
        }
    }
}

fn register_waiting(intent: UpgradeIntent, remote_owner_epoch: Option<i64>) {
    let now = std::time::Instant::now();
    let mut entries = lock();
    for entry in entries.values_mut() {
        // Whoever finds it expired, its viewer is told so.
        if let Entry::AwaitingQualification(wait) = entry {
            if wait.expired() {
                let expired = wait.end(qualification::EXPIRED);
                *entry = expired;
            }
        }
    }
    entries.retain(|_, entry| match entry {
        Entry::Waiting {
            registered,
            capacity,
            viewer_moves,
            memory,
            ..
        } => now.duration_since(*registered) < waiting_window(capacity, *viewer_moves, memory),
        Entry::AwaitingQualification(_) => true,
        Entry::Skipped { recorded, .. } => {
            now.duration_since(*recorded) < std::time::Duration::from_secs(86_400)
        }
        // A resumed run's explanation is kept as long as a skip's.
        Entry::Staged {
            report: Some(_),
            recorded,
            ..
        } => now.duration_since(*recorded) < std::time::Duration::from_secs(86_400),
        Entry::Staged { recorded, .. } => now.duration_since(*recorded) < STAGED_RETENTION,
        Entry::Running { .. } => true,
    });
    if remote_owner_epoch.is_some() && entries.contains_key(&intent.session_id) {
        return;
    }
    if entries.len() >= MAX_INTENTS {
        tracing::warn!(target: "plurxd::http::hls",
            session = %crate::transcode::session_log_id(&intent.session_id),
            "processed upgrade not registered: the intent registry is full");
        return;
    }
    tracing::info!(target: "plurxd::http::hls",
        session = %crate::transcode::session_log_id(&intent.session_id),
        "processed upgrade registered; it waits for the session's first frame");
    entries.insert(
        intent.session_id.clone(),
        Entry::Waiting {
            intent: Box::new(intent),
            registered: now,
            remote_owner_epoch,
            capacity: None,
            memory: SharedCapacityMemory::default(),
            viewer_moves: 0,
        },
    );
}

/// A first frame was reported for `session_id` by `user_id`. Returns the
/// intent to run, once: the entry becomes `Running` and later frames (a seek's
/// picture, a stall's recovery) find nothing to take.
pub(in crate::http) fn take_on_first_frame(
    user_id: i64,
    session_id: &str,
) -> Option<(Box<UpgradeIntent>, UpgradeRun)> {
    take_waiting(user_id, session_id, None)
}

/// A rendering control exchange for `incarnation_id` was accepted on this
/// node: the viewer is presenting that session's frames. Like
/// [`take_on_first_frame`], but fenced to the generation the exchange named,
/// so a stale exchange cannot start the upgrade of a later incarnation.
pub(in crate::http) fn take_on_rendering(
    user_id: i64,
    session_id: &str,
    incarnation_id: &str,
) -> Option<(Box<UpgradeIntent>, UpgradeRun)> {
    // Another preparation holds the playback's slot: leave the upgrade
    // waiting for a later exchange rather than spend it against that slot.
    if matches!(lock().get(session_id), Some(Entry::Waiting { intent, .. })
        if super::preparation::preparation_slot_held(&intent.playback_id))
    {
        return None;
    }
    take_waiting(user_id, session_id, Some(incarnation_id))
}

fn take_waiting(
    user_id: i64,
    session_id: &str,
    incarnation_id: Option<&str>,
) -> Option<(Box<UpgradeIntent>, UpgradeRun)> {
    let mut entries = lock();
    let Some(Entry::Waiting {
        intent,
        registered,
        remote_owner_epoch,
        capacity,
        viewer_moves,
        memory,
        ..
    }) = entries.get(session_id)
    else {
        return None;
    };
    if intent.user_id != user_id
        || remote_owner_epoch.is_some() && incarnation_id.is_none()
        || incarnation_id.is_some_and(|incarnation| incarnation != intent.incarnation_id)
    {
        return None;
    }
    if capacity.is_none() && registered.elapsed() >= waiting_window(capacity, *viewer_moves, memory)
    {
        entries.remove(session_id);
        return None;
    }
    if capacity
        .as_ref()
        .is_some_and(|wait| std::time::Instant::now() < wait.not_before)
    {
        return None;
    }
    let Some(Entry::Waiting {
        intent,
        remote_owner_epoch,
        capacity,
        memory,
        viewer_moves,
        ..
    }) = entries.remove(session_id)
    else {
        return None;
    };
    let claim = NEXT_CLAIM.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let cancelled = tokio_util::sync::CancellationToken::new();
    entries.insert(
        session_id.to_owned(),
        Entry::Running {
            playback_id: intent.playback_id.clone(),
            incarnation_id: intent.incarnation_id.clone(),
            claim,
            cancelled: cancelled.clone(),
            report: None,
            capacity: capacity.map(|wait| wait.report),
        },
    );
    Some((
        intent,
        UpgradeRun {
            session_id: session_id.to_owned(),
            claim,
            cancelled,
            presented_at: std::time::Instant::now(),
            expected_owner_epoch: remote_owner_epoch,
            memory,
            viewer_moves,
        },
    ))
}

/// The running upgrade's own claim on its entry. Dropping it (the task ended,
/// however it ended) removes the entry only if it is still this run's.
pub(in crate::http) struct UpgradeRun {
    session_id: String,
    claim: u64,
    cancelled: tokio_util::sync::CancellationToken,
    /// When the picture this run answers was reported. Before the first
    /// control exchange is accepted, the film has played from the session's
    /// start for this long; see [`viewer_film_time_ms`].
    presented_at: std::time::Instant,
    expected_owner_epoch: Option<i64>,
    memory: SharedCapacityMemory,
    /// Earlier runs of this upgrade ended by [`VIEWER_MOVED`].
    viewer_moves: u8,
}

/// A reason as the registry keeps it.
fn bounded_reason(reason: &str) -> String {
    reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(512)
        .collect()
}

impl UpgradeRun {
    pub(in crate::http) fn cancelled(&self) -> &tokio_util::sync::CancellationToken {
        &self.cancelled
    }

    /// Whether `outcome` only lost the playback's preparation slot to another
    /// preparation, found the store not answering, found this node's capacity
    /// held by other work, was left behind by the viewer, or may still succeed
    /// with a longer head start: no verdict on this session. The run itself (its session's release or supersession)
    /// was not cancelled, so the session may still be upgraded.
    fn displaced(&self, outcome: &str) -> bool {
        matches!(
            outcome,
            "cancelled"
                | SLOT_HELD
                | STORE_UNAVAILABLE
                | CAPACITY_BUSY
                | VIEWER_MOVED
                | RUNWAY_LATE
        ) && !self.cancelled.is_cancelled()
    }

    /// The viewer paused or sought away from the switch this run prepared. The
    /// next exchange that proves playback starts another at the viewer's place,
    /// up to [`MAX_VIEWER_MOVES`] times: each costs a renderer trial.
    fn viewer_moved(&self) -> &'static str {
        if self.viewer_moves < MAX_VIEWER_MOVES {
            return VIEWER_MOVED;
        }
        self.skipped("playback kept moving away from each prepared switch to the enhanced picture");
        "not_staged"
    }

    /// The viewer reached the switch before its runway was rendered. The next
    /// attempt starts further ahead of them, up to [`MAX_LATE_RUNWAYS`] times;
    /// a renderer that is late even then cannot keep this viewer supplied.
    fn runway_late(&self) -> &'static str {
        let late = {
            let mut memory = self.memory();
            memory.late_runways = memory.late_runways.saturating_add(1);
            memory.late_runways
        };
        if late <= MAX_LATE_RUNWAYS {
            return RUNWAY_LATE;
        }
        self.skipped("the server could not render the enhanced picture ahead of playback");
        "not_staged"
    }

    /// How far ahead of the viewer this run renders a private runway.
    fn private_runway_lead_ms(&self) -> i64 {
        private_runway_lead_ms(self.memory().late_runways)
    }

    /// A peer must still rendezvous under its original preparation grant.
    /// Split the client's permitted overlap across the bounded retries and
    /// leave one share for staging. The first request keeps its old position.
    #[cfg(any(target_os = "linux", test))]
    fn peer_lead_ms(&self, remaining_ms: i64) -> i64 {
        let late = self.memory().late_runways.min(MAX_LATE_RUNWAYS);
        let extra = SUCCESSOR_MAX_HEAD_START_MS.saturating_mul(i64::from(late))
            / (1 + i64::from(MAX_LATE_RUNWAYS));
        remaining_ms.saturating_add(extra)
    }

    /// Only displacement is retryable. A real staging refusal remains a
    /// terminal skip even if another task cancels the token after that refusal.
    pub(super) fn finish_staging(
        &self,
        staged: super::preparation::PreparationStageOutcome,
    ) -> &'static str {
        use super::preparation::{PreparationStageOutcome, PreparationStageRefusal};
        match staged {
            PreparationStageOutcome::Staged => "staged",
            PreparationStageOutcome::Cancelled => "cancelled",
            PreparationStageOutcome::Refused(PreparationStageRefusal::FelViewerMoved) => {
                self.viewer_moved()
            }
            PreparationStageOutcome::Refused(PreparationStageRefusal::FelRunwayLate) => {
                self.runway_late()
            }
            PreparationStageOutcome::Refused(_) => {
                self.skipped(
                    "the verified reconstruction could not be staged for the current playback",
                );
                "not_staged"
            }
        }
    }

    #[cfg(any(target_os = "linux", test))]
    fn finish_native_splice(
        &self,
        result: Result<bool, String>,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> &'static str {
        // Native splice winds down and returns whether it published anything.
        // Losing only the preparation slot must leave an active incumbent able
        // to try again, even if it already received some enhanced segments.
        if cancellation.is_cancelled() {
            return "cancelled";
        }
        match result {
            Ok(true) => "native_splice_staged",
            Ok(false) => {
                self.skipped("the native stream could not publish a verified FEL segment");
                "declined"
            }
            Err(reason) => {
                tracing::warn!(target: "plurxd::http::hls",
                    session = %crate::transcode::session_log_id(&self.session_id), %reason,
                    "native FEL splice failed; the ordinary session keeps playing");
                self.skipped(&reason);
                "declined"
            }
        }
    }

    /// The run staged its successor: keep the entry for whatever takes that
    /// successor back. One already taken back before this run finished found
    /// the entry still `Running`, so its absence is checked here.
    fn staged(&self) {
        let predecessor = {
            let mut entries = lock();
            let Some(entry) = entries.get_mut(&self.session_id) else {
                return;
            };
            let Entry::Running {
                playback_id,
                incarnation_id,
                claim,
                report,
                ..
            } = entry
            else {
                return;
            };
            if *claim != self.claim {
                return;
            }
            let incarnation_id = incarnation_id.clone();
            *entry = Entry::Staged {
                playback_id: playback_id.clone(),
                incarnation_id: incarnation_id.clone(),
                report: report.take(),
                recorded: std::time::Instant::now(),
            };
            incarnation_id
        };
        report_withdrawn_successor(&predecessor, "");
    }

    /// Put the upgrade back to wait for the session's next rendering exchange,
    /// if the entry is still this run's. A run resumed from a completed
    /// qualification waits again too: its intent already carries the
    /// qualified request, and dropping it would turn a displacement into the
    /// terminal skip its report describes. A run displaced before its trial
    /// began is still waiting for capacity, and says so.
    fn wait_again(&self, intent: Box<UpgradeIntent>) {
        self.back_to_waiting(intent, std::time::Duration::ZERO);
    }

    fn back_to_waiting(&self, intent: Box<UpgradeIntent>, spacing: std::time::Duration) {
        let mut entries = lock();
        let Some(Entry::Running {
            claim, capacity, ..
        }) = entries.get_mut(&self.session_id)
        else {
            return;
        };
        if *claim != self.claim {
            return;
        }
        let now = std::time::Instant::now();
        let capacity = capacity.take().map(|report| CapacityWait {
            not_before: now + spacing,
            report,
        });
        entries.insert(
            self.session_id.clone(),
            Entry::Waiting {
                intent,
                registered: now,
                remote_owner_epoch: self.expected_owner_epoch,
                capacity,
                memory: Arc::clone(&self.memory),
                viewer_moves: self.viewer_moves,
            },
        );
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, CapacityMemory> {
        self.memory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A trial starts, here or at a peer: what the viewer read about the wait
    /// before it no longer holds.
    fn trial_started(&self) {
        self.memory().asked_at = Some(std::time::Instant::now());
        if let Some(Entry::Running {
            claim, capacity, ..
        }) = lock().get_mut(&self.session_id)
        {
            if *claim == self.claim {
                *capacity = None;
            }
        }
    }

    #[cfg(any(target_os = "linux", test))]
    fn recipe_refused(&self, worker: uuid::Uuid) {
        self.memory()
            .recipe_refused(worker, std::time::Instant::now());
    }

    /// The trial's peer step failed. Each worker it reached waits by its own
    /// record; a step that reached none counts against all it had selected.
    /// Room a worker did not advertise is no broken promise: only a trial
    /// that is overdue asks for it.
    fn peers_failed(&self, selected: &[crate::media_pool::DeferredFelPeer]) {
        let now = std::time::Instant::now();
        let mut memory = self.memory();
        if selected
            .iter()
            .any(|peer| !memory.may_ask(peer.worker, now))
        {
            return;
        }
        for peer in selected {
            if peer.room != crate::media_pool::PeerRoom::Busy {
                memory.peer_failed(peer.worker, now);
            }
        }
    }

    /// `peer` failed an attempt; the trial may go on to the next one.
    #[cfg(any(target_os = "linux", test))]
    fn peer_failed(&self, peer: &crate::media_pool::DeferredFelPeer) {
        self.peers_failed(std::slice::from_ref(peer));
    }

    /// A peer may act on this request until its attempts close or it expires.
    #[cfg(any(target_os = "linux", test))]
    fn peer_request_opened(&self, request: PeerRequest) {
        self.memory().open_request = Some(request);
    }

    /// Nobody has capacity for the upgrade. Keep why on the running entry;
    /// [`Self::wait_for_capacity`] carries it to the wait.
    fn capacity_busy(&self, reason: &str) {
        let reason = bounded_reason(reason);
        if let Some(Entry::Running {
            incarnation_id,
            claim,
            capacity,
            ..
        }) = lock().get_mut(&self.session_id)
        {
            if *claim == self.claim {
                *capacity = Some(ProcessingSkip {
                    generation: incarnation_id.clone(),
                    reason,
                });
            }
        }
    }

    /// This node refused a trial on room a look had seen here.
    fn refused_here(&self) -> std::time::Duration {
        self.memory().refused_here(std::time::Instant::now())
    }

    /// Wait for capacity: a rendering exchange looks for room again after
    /// [`CAPACITY_LOOK_SPACING`], and the viewer keeps reading why.
    fn wait_for_capacity(&self, intent: Box<UpgradeIntent>) {
        self.back_to_waiting(intent, CAPACITY_LOOK_SPACING);
    }

    fn skipped(&self, reason: &str) {
        let reason = bounded_reason(reason);
        if reason.trim().is_empty() || self.cancelled.is_cancelled() {
            return;
        }
        let mut entries = lock();
        let Some(Entry::Running {
            playback_id,
            incarnation_id,
            claim,
            ..
        }) = entries.get(&self.session_id)
        else {
            return;
        };
        if *claim != self.claim {
            return;
        }
        let (playback_id, generation) = (playback_id.clone(), incarnation_id.clone());
        entries.insert(
            self.session_id.clone(),
            Entry::Skipped {
                playback_id,
                report: ProcessingSkip { generation, reason },
                recorded: std::time::Instant::now(),
            },
        );
    }
}

impl Drop for UpgradeRun {
    fn drop(&mut self) {
        let mut entries = lock();
        if matches!(entries.get(&self.session_id),
            Some(Entry::Running { claim, .. }) if *claim == self.claim)
        {
            if let Some(Entry::Running {
                playback_id,
                report: Some(report),
                ..
            }) = entries.remove(&self.session_id)
            {
                entries.insert(
                    self.session_id.clone(),
                    Entry::Skipped {
                        playback_id,
                        report,
                        recorded: std::time::Instant::now(),
                    },
                );
            }
        }
    }
}

fn cancel_entry(entry: Entry) {
    match entry {
        Entry::Running { cancelled, .. } => cancelled.cancel(),
        Entry::AwaitingQualification(wait) => wait.cancelled.cancel(),
        _ => {}
    }
}

/// The session was released: no upgrade waits for it or keeps running for it.
pub(in crate::http) fn cancel_for_session(session_id: &str) {
    let entry = lock().remove(session_id);
    if let Some(entry) = entry {
        cancel_entry(entry);
    }
}

/// A new session activated for `playback_id`. Every upgrade for an older
/// session of that playback is superseded; `keep` is the activating
/// incarnation, whose own intent (registered after this) is not touched.
pub(in crate::http) fn cancel_for_playback(playback_id: &str, keep: Option<&str>) {
    let superseded = {
        let mut entries = lock();
        let sessions: Vec<String> = entries
            .iter()
            .filter(|(_, entry)| {
                let (playback, incarnation) = entry.playback_and_incarnation();
                playback == playback_id && keep != Some(incarnation)
            })
            .map(|(session, _)| session.clone())
            .collect();
        sessions
            .into_iter()
            .filter_map(|session| entries.remove(&session))
            .collect::<Vec<_>>()
    };
    superseded.into_iter().for_each(cancel_entry);
}

#[cfg(test)]
pub(in crate::http) fn is_waiting(session_id: &str) -> bool {
    matches!(lock().get(session_id), Some(Entry::Waiting { .. }))
}

#[cfg(test)]
pub(in crate::http) fn is_running(session_id: &str) -> bool {
    matches!(lock().get(session_id), Some(Entry::Running { .. }))
}

/// The client-log seam: a `ttff` beacon naming a session on this node starts
/// that session's upgrade, if one is waiting.
pub(in crate::http) fn note_first_frame(state: &AppState, user_id: i64, session_id: &str) {
    let Some((intent, run)) = take_on_first_frame(user_id, session_id) else {
        return;
    };
    start_upgrade(state, intent, run);
}

/// The control-exchange seam: an accepted exchange from the session's own
/// generation, with active demand and a rendering picture, proves the viewer
/// is presenting this session. The `ttff` beacon is a start measurement and
/// is never sent for a resume, a seek, or a stall recovery, so a session that
/// began any of those ways would otherwise never be offered its upgrade.
pub(in crate::http) fn note_rendering(state: &AppState, route: &MediaSessionRoute) {
    // A draining predecessor still answers, and its last exchange reports a
    // picture, but the viewer is on its successor: an upgrade started for it
    // would spend the reconstruction slot on a session about to end.
    if route.owner_node_id != state.node_id
        || route.state != "active"
        || route.drain_deadline_ms.is_some()
    {
        return;
    }
    // A viewer still waiting on its title's measurement keeps that scan's
    // live demand while it is watching.
    qualification::hold_viewer_demand(state, &route.session_id, &route.incarnation_id);
    let Some(user_id) = route.principal.local_user_id() else {
        return;
    };
    #[cfg(target_os = "linux")]
    if state.transcode.reconstruction_slot_held_by_play()
        && hold_while_reconstruction_busy(user_id, &route.session_id, &route.incarnation_id)
    {
        return;
    }
    let Some((intent, run)) = take_on_rendering(user_id, &route.session_id, &route.incarnation_id)
    else {
        return;
    };
    start_upgrade(state, intent, run);
}

/// Another playback's reconstruction holds this worker's one slot. A waiting
/// Profile 8.1 upgrade for a session that is still presenting stays waiting:
/// the exchange proves the viewer is here, so its first-frame window restarts,
/// and no trial, planning or preparation slot is spent until the slot frees.
/// An Automatic upgrade is not held: a peer may have a slot for it, and
/// [`plan_upgrade`] looks for one before spending anything.
/// Returns whether the upgrade was held.
#[cfg(target_os = "linux")]
pub(in crate::http) fn hold_while_reconstruction_busy(
    user_id: i64,
    session_id: &str,
    incarnation_id: &str,
) -> bool {
    let mut entries = lock();
    let Some(Entry::Waiting {
        intent, registered, ..
    }) = entries.get_mut(session_id)
    else {
        return false;
    };
    if intent.user_id != user_id
        || intent.incarnation_id != incarnation_id
        || intent.hdr10_intent
        || intent.auto_policy
    {
        return false;
    }
    *registered = std::time::Instant::now();
    true
}

/// A prepared successor this node owns was committed for `user_id`: the
/// client commits only after it has shown the successor's own frame, so the
/// commit is that session's first presented frame, and the upgrade the
/// successor's activation left waiting starts here
/// ([`super::preparation::stage_prepared_successor_as`]). VOD sessions keep no
/// presentation phase of their own; the commit is their presented proof.
pub(in crate::http) fn note_presented(state: &AppState, user_id: i64, session_id: &str) {
    note_first_frame(state, user_id, session_id);
}

/// Run one taken upgrade to its outcome on a task of its own.
///
/// The run is awaited to completion, never raced against its cancellation: a
/// future dropped between the successor's registration and its deadline arm
/// would strand that successor. Cancellation instead reaches every phase
/// through the playback slot's token, a child of the run's
/// ([`super::preparation::begin_processed_upgrade`]): the trial races it, and
/// the staged successor registers under it and exits on it by the same
/// cleanup an ordinary preparation's cancellation takes.
fn start_upgrade(state: &AppState, intent: Box<UpgradeIntent>, run: UpgradeRun) {
    start_upgrade_claim(state, intent, run, None);
}

fn start_upgrade_claim(
    state: &AppState,
    intent: Box<UpgradeIntent>,
    run: UpgradeRun,
    pending: Option<super::preparation::PendingCandidateGuard>,
) {
    let state = state.clone();
    tokio::spawn(async move {
        let plan = plan_upgrade(&state, &intent, &run).await;
        if let TrialPlan::Wait(reason) = plan {
            tracing::debug!(target: "plurxd::http::hls",
                session = %crate::transcode::session_log_id(&intent.session_id), %reason,
                "processed upgrade keeps waiting: no capacity here or at a peer");
            run.capacity_busy(&reason);
            run.wait_for_capacity(intent);
            return;
        }
        crate::playback_control::record_processed_upgrade("scheduled");
        let outcome = run_upgrade(&state, &intent, &run, pending, plan).await;
        finish_upgrade_run(intent, run, outcome);
    });
}

/// The peers this session may ask now, best first. None while an earlier
/// request may still be running at one: two workers would hold capacity for
/// one viewer.
async fn usable_peers(
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
) -> Vec<crate::media_pool::DeferredFelPeer> {
    // Only Automatic may leave this node, and only for a FEL reconstruction.
    if !intent.auto_policy || intent.hdr10_intent || peer_request_open(state, run).await {
        return Vec::new();
    }
    let needed = run.memory().needed;
    let mut peers = state
        .media_pool
        .deferred_fel_peers(&state.node_id, needed.as_ref())
        .await;
    let memory = run.memory();
    let now = std::time::Instant::now();
    peers.retain(|peer| memory.may_ask(peer.worker, now));
    peers
}

/// Whether every attempt of a peer request is recorded closed. A request
/// that cannot be read is not.
pub(super) async fn peer_request_closed(
    state: &AppState,
    key: &plurx_core::store::adaptive_resource_attempts::RequestKey,
    principal: &plurx_core::playback_principal::PlaybackPrincipal,
) -> bool {
    use plurx_core::store::adaptive_resource_attempts::AttemptPhase;
    matches!(
        state.store.adaptive_request_status(key, principal).await,
        Ok(Some(status)) if status
            .attempts
            .iter()
            .all(|attempt| attempt.phase == AttemptPhase::Closed)
    )
}

/// Whether this session's last peer request is neither confirmed closed nor
/// past its lifetime.
async fn peer_request_open(state: &AppState, run: &UpgradeRun) -> bool {
    let Some(request) = run.memory().open_request.clone() else {
        return false;
    };
    let settled = std::time::Instant::now() >= request.expires
        || peer_request_closed(state, &request.key, &request.principal).await;
    if settled {
        run.memory().open_request = None;
    }
    !settled
}

/// Look for room here and at the peers, and decide whether a trial is worth
/// its cost: opening the source here, and permanent request rows at a peer.
async fn plan_upgrade(state: &AppState, intent: &UpgradeIntent, run: &UpgradeRun) -> TrialPlan {
    #[cfg(target_os = "linux")]
    let slot_held = (!intent.hdr10_intent)
        .then(|| state.transcode.reconstruction_slot_refusal())
        .flatten();
    #[cfg(not(target_os = "linux"))]
    let slot_held = None;
    let needed = run.memory().needed;
    let permits_free = match needed.as_ref() {
        Some(needed) => {
            state
                .transcode
                .processed_trial_may_fit(&intent.session_id, needed)
                .await
        }
        None => true,
    };
    let peers = usable_peers(state, intent, run)
        .await
        .first()
        .map(|peer| peer.room);
    run.memory().plan(
        CapacityLook {
            slot_held,
            permits_free,
            peers,
        },
        std::time::Instant::now(),
    )
}

/// Finish through the same displacement lifecycle regardless of whether the
/// pending claim was cancelled before the trial or inside successor staging.
pub(super) fn finish_upgrade_run(
    intent: Box<UpgradeIntent>,
    run: UpgradeRun,
    mut outcome: &'static str,
) -> &'static str {
    let mut run = run;
    if run.displaced(outcome) {
        run.viewer_moves += u8::from(outcome == VIEWER_MOVED);
        if outcome == CAPACITY_BUSY {
            run.wait_for_capacity(intent);
        } else {
            run.wait_again(intent);
        }
        outcome = "displaced";
    } else if outcome == "not_applicable" {
        // Report the end of this trial while its claim still owns the exact
        // session. A moved or cancelled claim cannot publish a refusal.
        run.skipped("the current play did not produce an eligible enhancement stream");
    } else if outcome == "staged" {
        run.staged();
    } else if matches!(outcome, SLOT_HELD | STORE_UNAVAILABLE | CAPACITY_BUSY) {
        // The session ended during a retryable outcome: nothing waits, and
        // the internal label is not an outcome of its own.
        outcome = "displaced";
    }
    crate::playback_control::record_processed_upgrade(outcome);
    drop(run);
    outcome
}

/// The run found another preparation holding the playback's slot before it
/// claimed it; [`start_upgrade_claim`] puts the upgrade back to wait.
const SLOT_HELD: &str = "slot_held";

/// The trial's planning read found the store not answering before its
/// deadline: the store's state, not a verdict on the session, so the upgrade
/// waits for a later exchange like a held slot does.
const STORE_UNAVAILABLE: &str = "store_unavailable";

/// The trial was refused for capacity other work holds, and no peer took it:
/// the node's state, not a verdict on the session. The upgrade waits for a
/// later exchange that sees room; see [`CapacityMemory::plan`].
const CAPACITY_BUSY: &str = "capacity_busy";

/// The viewer is not where the prepared switch needs them, because of what
/// they did (a pause, a seek) and not because rendering was too slow.
pub(super) const VIEWER_MOVED: &str = "viewer_moved";
const MAX_VIEWER_MOVES: u8 = 3;

/// The viewer reached the prepared switch before enough of it was rendered.
/// Rendering was late, not impossible: a busy node renders near playback speed
/// and only needs to begin sooner.
const RUNWAY_LATE: &str = "runway_late";
/// How often a late runway is tried again. The last head start, with the trial
/// and the switch itself, still fits `PREPARATION_PRIME_BUDGET`.
const MAX_LATE_RUNWAYS: u8 = 2;

/// What the trial step answers; see [`run_upgrade_with`].
pub(in crate::http) type TrialOutcome =
    Result<Option<crate::transcode::ProcessedUpgradeTrial>, String>;

/// One upgrade, start to staged. Returns its outcome label.
async fn run_upgrade(
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
    pending: Option<super::preparation::PendingCandidateGuard>,
    plan: TrialPlan,
) -> &'static str {
    run_upgrade_with_claim(
        state,
        intent,
        run,
        pending,
        plan,
        |request, recovery, hdr10_pictures_only| async move {
            state
                .transcode
                .prepare_processed_upgrade(
                    &intent.session_id,
                    &request,
                    &recovery,
                    intent.hdr10_intent,
                    hdr10_pictures_only,
                )
                .await
        },
        |incarnation, needed| async move {
            state
                .transcode
                .claim_incumbent_permit(&intent.session_id, &incarnation, needed)
                .await
        },
        &StageAtPeers,
    )
    .await
}

/// A film position bounded by the film: a successor may not begin past its
/// end, and never before its start.
fn bounded_film_ms(ms: i64, duration_ms: Option<i64>) -> i64 {
    match duration_ms {
        Some(duration) if duration > 0 => ms.clamp(0, duration),
        _ => ms.max(0),
    }
}

/// Where the viewer of the upgraded session is now, on the source timeline.
///
/// The successor has to begin where the viewer is, as an ordinary prepared
/// successor does from its control ask's accepted position — not at the
/// create's `start_seconds`, which a viewer reaches the first frame of and
/// then leaves behind for as long as the trial and the staging take. This is
/// the predecessor's latest accepted demand advanced by its age, the playhead
/// estimate the producers already read
/// ([`crate::playback_control::rolling_estimated_position_ms`]). Before any
/// exchange has been accepted, the first frame was at the start position and
/// the film has played since.
pub(in crate::http) async fn viewer_film_time_ms(
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
) -> i64 {
    if let Some(estimated) = state
        .transcode
        .session_playhead_estimate_ms(&intent.session_id)
        .await
    {
        return estimated.max(0);
    }
    let start_ms = (intent.request.start_seconds.max(0.0) * 1_000.0).round() as i64;
    let played_ms = i64::try_from(run.presented_at.elapsed().as_millis()).unwrap_or(i64::MAX);
    start_ms.saturating_add(played_ms)
}

/// The processed candidate this upgrade's trial would produce, when this node
/// has already described it for the session's catalog query: a processed row
/// of the ordinary catalog, on this node, at the height the trial renders.
/// Its recipe digest and bitrate are what recovery and link evidence are kept
/// under, so admission can refuse it before the trial spends the GPU.
pub(in crate::http) fn projected_processed_candidate(
    state: &AppState,
    intent: &UpgradeIntent,
    source: &plurx_core::domain::MediaFile,
) -> Option<plurx_core::playback::candidate::QualityCandidate> {
    let ordinary = intent.request.candidate_context.as_ref()?;
    let source_height = source.height.filter(|height| *height > 0)?;
    let height = source_height.min(i64::from(ordinary.selected_candidate.target_height)) & !1;
    if let Some(catalog) = intent.request.quality_catalog.as_deref() {
        return catalog
            .candidates
            .iter()
            .find(|entry| {
                entry.node_id == state.node_id
                    && entry.candidate.processed_dv
                    && i64::from(entry.candidate.target_height) == height
            })
            .map(|entry| entry.candidate.clone());
    }
    // The remote START wire carries the ordinary catalog context, not the
    // ingress fan-out result. The same worker-local hints supplied its
    // processed descriptions to that fan-out.
    let snapshot = ordinary.planning_snapshot.as_deref()?;
    let query = ordinary.catalog_query.as_ref()?;
    if snapshot.file.id != source.id
        || snapshot.file.size != source.size
        || snapshot.file.mtime != source.mtime
    {
        return None;
    }
    state
        .transcode
        .processed_quality_descriptions(snapshot, query)
        .into_iter()
        .find(|candidate| candidate.processed_dv && i64::from(candidate.target_height) == height)
}

/// How far ahead of the viewer a processed upgrade's successor may begin.
/// The incumbent keeps playing until it reaches the successor's start, and
/// both pipelines run meanwhile: the Apple client plans its rendezvous within
/// its overlap's commit lead (`PreparedCommitRendezvous.planLoaded`, at most
/// 8 s and less as priming spends the overlap), and Android within its 12 s
/// overlap bound. Four seconds at staging leaves both room after priming.
pub(super) const SUCCESSOR_MAX_HEAD_START_MS: i64 = 4_000;

/// Media past the furthest switch point a client may still choose.
const FEL_SWITCH_RUNWAY_MS: i64 = 3_000;

/// How far before the successor's first prepared entry its client may acquire
/// it, for the clients whose offer waits for a private runway.
///
/// Android begins its overlap at the prepared entry. Apple acquires at the
/// viewer's own position, so an offer made earlier sends AVPlayer to entries
/// that were never prepared, and rendering those on demand spends its overlap.
///
/// A browser aims about 3 s past the viewer and re-aims when it falls behind.
/// Offered with nothing rendered, it chased a renderer barely faster than
/// playback: two Safari switches took 31 s and 88 s (2026-12-30). So it waits
/// as Apple does, and its first aim lies inside prepared media.
///
/// This covers a successor rendered on this node beside a running incumbent.
/// One whose incumbent gave up its permit, or on another node, is still offered
/// with its first entry only.
pub(super) fn fel_offer_head_start_ms(
    platform: Option<crate::playback_control::ClientPlatform>,
) -> Option<i64> {
    use crate::playback_control::ClientPlatform;
    match platform? {
        ClientPlatform::Android => Some(SUCCESSOR_MAX_HEAD_START_MS),
        ClientPlatform::Apple | ClientPlatform::Web => Some(0),
        ClientPlatform::Linux => None,
    }
}

/// Whether this viewer's successor is staged as soon as its trial ends. Its
/// offer still waits for the runway; only the rendering starts early.
pub(super) fn renders_private_runway_early(
    platform: Option<crate::playback_control::ClientPlatform>,
    presentation: crate::transcode::Presentation,
    primes: bool,
) -> bool {
    primes
        && presentation == crate::transcode::Presentation::Vod
        && fel_offer_head_start_ms(platform).is_some()
}

/// Whether the trial leaves this viewer the time a private runway takes.
///
/// A first-frame report can start the upgrade before the first control
/// exchange has named the client (2026-12-23: an iPhone's came 6 s later, and
/// its successor began too close to the viewer for the runway to be rendered
/// in time). Until the client is named it may be one that waits. A native
/// split never waits for a private runway.
pub(super) fn leaves_private_runway_lead(
    platform: Option<crate::playback_control::ClientPlatform>,
    presentation: crate::transcode::Presentation,
    primes: bool,
    native_split: bool,
) -> bool {
    match platform {
        _ if native_split => false,
        Some(_) => renders_private_runway_early(platform, presentation, primes),
        None => primes && presentation == crate::transcode::Presentation::Vod,
    }
}

/// How far ahead of the viewer a private runway starts to be rendered, after
/// `late` earlier ones were not ready in time. Each adds a trial's budget.
fn private_runway_lead_ms(late: u8) -> i64 {
    i64::try_from(crate::transcode::PROCESSED_UPGRADE_TRIAL_BUDGET.as_millis())
        .unwrap_or(i64::MAX)
        .saturating_mul(1 + i64::from(late))
        .saturating_add(SUCCESSOR_MAX_HEAD_START_MS)
}

/// Whether the viewer went from `then` to `now` faster than playback can: a
/// forward seek. The allowance is for a corrected estimate, and is well under
/// the smallest skip a player offers (10 s).
pub(super) fn viewer_sought_forward(then: i64, now: i64, elapsed: std::time::Duration) -> bool {
    let elapsed = i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX);
    now.saturating_sub(then) > elapsed.saturating_add(3_000)
}

pub(super) fn fel_minimum_runway(floor_ms: i64) -> std::ops::Range<i64> {
    floor_ms..floor_ms.saturating_add(FEL_SWITCH_RUNWAY_MS)
}

/// Delay the offer until the private rendition covers acquisition and a full
/// switch runway. Keep the floor from the exact trial so the worker fills a
/// fixed interval even before the viewer is close to it.
pub(super) fn fel_offer_interval(
    viewer_ms: i64,
    floor_ms: i64,
    head_start_ms: i64,
) -> Option<std::ops::Range<i64>> {
    (floor_ms <= viewer_ms.saturating_add(head_start_ms)
        && viewer_ms <= floor_ms.saturating_add(SUCCESSOR_MAX_HEAD_START_MS))
    .then(|| {
        floor_ms
            ..viewer_ms
                .saturating_add(SUCCESSOR_MAX_HEAD_START_MS)
                .saturating_add(FEL_SWITCH_RUNWAY_MS)
    })
}

/// A future prepared entry is met at its actual start. If it is still too
/// far ahead, schedule staging later, before the client's overlap starts;
/// clamping backward would put the producer on unprepared media again.
/// A viewer already past the entry is never sent backward.
pub(in crate::http) fn successor_start_ms(viewer_ms: i64, verified_ms: i64) -> Option<i64> {
    (verified_ms <= viewer_ms.saturating_add(SUCCESSOR_MAX_HEAD_START_MS))
        .then_some(verified_ms.max(viewer_ms))
}

pub(super) async fn await_successor_start(
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
    pending: &super::preparation::PendingCandidateGuard,
    prepared_window: Option<&std::ops::Range<i64>>,
    duration_ms: Option<i64>,
) -> Result<(i64, bool), &'static str> {
    let cancelled = pending.cancellation_token();
    let mut waited = false;
    loop {
        if cancelled.is_cancelled() {
            return Err("cancelled");
        }
        if state
            .transcode
            .session_preparation_gate(&intent.session_id)
            .await
            .is_none()
        {
            return Err("not_applicable");
        }
        let viewer = bounded_film_ms(viewer_film_time_ms(state, intent, run).await, duration_ms);
        let Some(window) = prepared_window else {
            // A reused producer owns its live coverage; there is no new
            // private trial window to wait for or to claim as cached media.
            return Ok((viewer, waited));
        };
        if let Some(start) = successor_start_ms(viewer, window.start) {
            return Ok((start, waited));
        }
        waited = true;
        // This schedules a handoff, not a recovery timer. A paused incumbent
        // retains the admitted root until it resumes, is superseded, or its
        // session ends; the existing cancellation/instance bounds still own it.
        tokio::select! {
            () = cancelled.cancelled() => return Err("cancelled"),
            () = tokio::time::sleep(std::time::Duration::from_millis(250)) => {}
        }
    }
}

/// Resolves with `floor_ms` once an accepted exchange has named a client whose
/// offer waits for a private runway and the viewer is playing toward that
/// floor: rendering then starts now instead of when the viewer is close.
///
/// Staging has a fixed budget, so a paused viewer, or
/// one a seek took far back, is left to [`await_successor_start`], which waits
/// without a limit. Never resolves for any other client.
pub(super) async fn await_named_runway_client(
    state: &AppState,
    intent: &UpgradeIntent,
    route: &MediaSessionRoute,
    floor_ms: i64,
    reach_ms: i64,
) -> i64 {
    let mut previous = None;
    loop {
        let named = match state
            .transcode
            .session_preparation_gate(&intent.session_id)
            .await
        {
            Some(gate) => {
                gate.accepted_client_platform(route.incarnation_id.clone(), route.owner_epoch)
                    .await
            }
            None => None,
        };
        if named.is_some() {
            if !renders_private_runway_early(
                named,
                intent.request.presentation,
                state.hls_route_hooks.get().primes_prepared_successor(),
            ) {
                return std::future::pending().await;
            }
            let viewer = state
                .transcode
                .session_playhead_estimate_ms(&intent.session_id)
                .await;
            // The estimate moves only while the viewer renders.
            let playing = viewer.zip(previous).is_some_and(|(now, then)| now > then);
            if playing && viewer.is_some_and(|ms| floor_ms <= ms.saturating_add(reach_ms)) {
                return floor_ms;
            }
            previous = viewer;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

/// [`run_upgrade`] with its trial supplied: production passes
/// `prepare_processed_upgrade`, and tests pass a trial of their own, so the
/// upgrade's decisions around the trial are exercised without a renderer.
/// The trial is given the request to verify (positioned at the viewer) and
/// the identity of the successor it is verified for.
#[cfg(test)]
pub(in crate::http) async fn run_upgrade_with<F, Fut>(
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
    run_trial: F,
) -> &'static str
where
    F: FnMut(crate::transcode::SessionRequest, crate::transcode::SessionRecoveryIdentity) -> Fut,
    Fut: std::future::Future<Output = TrialOutcome>,
{
    run_upgrade_with_peers(state, intent, run, run_trial, &StageAtPeers).await
}

/// [`run_upgrade_with`] with the peers' answer supplied too.
#[cfg(test)]
pub(in crate::http::hls) async fn run_upgrade_with_peers<F, Fut>(
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
    mut run_trial: F,
    peers: &impl PeerStage,
) -> &'static str
where
    F: FnMut(crate::transcode::SessionRequest, crate::transcode::SessionRecoveryIdentity) -> Fut,
    Fut: std::future::Future<Output = TrialOutcome>,
{
    run_upgrade_with_claim(
        state,
        intent,
        run,
        None,
        plan_upgrade(state, intent, run).await,
        |request, recovery, _| run_trial(request, recovery),
        |incarnation, needed| async move {
            state
                .transcode
                .claim_incumbent_permit(&intent.session_id, &incarnation, needed)
                .await
        },
        peers,
    )
    .await
}

/// [`run_upgrade_with`] with the incumbent claim supplied too, so the
/// refusal → claim → retry path is exercised without a vod incumbent.
#[cfg(test)]
pub(in crate::http) async fn run_upgrade_with_incumbent<F, Fut, C, CFut>(
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
    mut run_trial: F,
    claim_incumbent: C,
) -> &'static str
where
    F: FnMut(crate::transcode::SessionRequest, crate::transcode::SessionRecoveryIdentity) -> Fut,
    Fut: std::future::Future<Output = TrialOutcome>,
    C: FnOnce(String, crate::admission::TranscodeResourceEstimate) -> CFut,
    CFut: std::future::Future<Output = Option<crate::vodserve::IncumbentPermitClaim>>,
{
    run_upgrade_with_claim(
        state,
        intent,
        run,
        None,
        plan_upgrade(state, intent, run).await,
        |request, recovery, _| run_trial(request, recovery),
        claim_incumbent,
        &StageAtPeers,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_upgrade_with_claim<F, Fut, C, CFut, P>(
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
    pending: Option<super::preparation::PendingCandidateGuard>,
    plan: TrialPlan,
    mut run_trial: F,
    claim_incumbent: C,
    peers: &P,
) -> &'static str
where
    F: FnMut(
        crate::transcode::SessionRequest,
        crate::transcode::SessionRecoveryIdentity,
        bool,
    ) -> Fut,
    Fut: std::future::Future<Output = TrialOutcome>,
    C: FnOnce(String, crate::admission::TranscodeResourceEstimate) -> CFut,
    CFut: std::future::Future<Output = Option<crate::vodserve::IncumbentPermitClaim>>,
    P: PeerStage,
{
    let (peers_only, ask_busy_peers, room_seen_here) = match plan {
        TrialPlan::Local {
            ask_busy_peers,
            room_seen,
        } => (None, ask_busy_peers, room_seen),
        TrialPlan::PeersOnly {
            local_reason,
            ask_busy_peers,
        } => (Some(local_reason), ask_busy_peers, false),
        TrialPlan::Wait(reason) => {
            run.capacity_busy(&reason);
            return CAPACITY_BUSY;
        }
    };
    let session = crate::transcode::session_log_id(&intent.session_id);
    // One preparation slot per playback: a viewer's own change in flight wins,
    // and a viewer's change arriving during the trial cancels this one.
    let Some(pending) = pending.or_else(|| {
        super::preparation::begin_processed_upgrade(&intent.playback_id, run.cancelled())
    }) else {
        if run.cancelled().is_cancelled() {
            return "cancelled";
        }
        tracing::info!(target: "plurxd::http::hls", session = %session,
            "processed upgrade waits: another preparation holds the playback's slot");
        return SLOT_HELD;
    };
    if pending.cancelled() {
        return "cancelled";
    }
    let route = match state
        .store
        .media_session_route_by_incarnation(&intent.incarnation_id)
        .await
    {
        Ok(Some(route))
            if route.session_id == intent.session_id
                && route.owner_node_id == state.node_id
                && route.state == "active"
                && run
                    .expected_owner_epoch
                    .is_none_or(|epoch| route.owner_epoch == epoch) =>
        {
            route
        }
        _ => return "not_applicable",
    };
    let Ok(predecessor) = serde_json::from_str::<RemoteStartRequest>(&route.recipe_json) else {
        return "not_applicable";
    };
    let Some(gate) = state
        .transcode
        .session_preparation_gate(&intent.session_id)
        .await
    else {
        return "not_applicable";
    };
    let platform = tokio::time::timeout(
        super::preparation::PREPARATION_STORE_BUDGET,
        gate.accepted_client_platform(route.incarnation_id.clone(), route.owner_epoch),
    )
    .await
    .ok()
    .flatten();
    #[cfg(target_os = "linux")]
    let android_vod = platform == Some(crate::playback_control::ClientPlatform::Android)
        && intent.request.presentation == crate::transcode::Presentation::Vod
        && state.hls_route_hooks.get().primes_prepared_successor();
    // Every client whose offer waits for a private runway also needs the time
    // to render it before the viewer has passed it.
    let runway_vod = renders_private_runway_early(
        platform,
        intent.request.presentation,
        state.hls_route_hooks.get().primes_prepared_successor(),
    );
    let Ok(Some(source)) = state.store.get_file(intent.request.file_id).await else {
        return "not_applicable";
    };
    // Admission before the GPU (review 3 S6): when this node has already
    // described the processed recipe for this query, the recovery and link
    // evidence kept under its digest and bitrate decides now, and a refused
    // recipe costs no trial; its production is proven by the trial itself.
    // A read that misses its deadline is not a refusal: the trial runs
    // unproven and the check after it is the admission. Without a description
    // there is no evidence about the recipe yet (recovery and link memory are
    // kept under its digest, which only exists once it has been rendered), and
    // the check after the trial is the admission.
    let projected = projected_processed_candidate(state, intent, &source);
    let mut proven_before = true;
    if let Some(projected) = projected.as_ref() {
        match admit_processed_candidate(
            state,
            intent,
            &source,
            &route,
            projected,
            AdmissionStage::BeforeTrial,
        )
        .await
        {
            Ok(Admission::Proven) => {}
            Ok(Admission::Unproven) => {
                tracing::info!(target: "plurxd::http::hls", session = %session,
                    "processed upgrade trial runs without readable link memory; the admission after it decides");
                proven_before = false;
            }
            Err(reason) => {
                return reason.finish(run);
            }
        }
    }
    let native_split = state
        .transcode
        .native_split_owns_fel(&intent.session_id)
        .await;
    #[cfg(target_os = "linux")]
    let web_hdr10 = platform == Some(crate::playback_control::ClientPlatform::Web)
        && intent.request.hlsjs_hdr10_split_capable();
    #[cfg(not(target_os = "linux"))]
    let web_hdr10 = false;
    let runway_lead = leaves_private_runway_lead(
        platform,
        intent.request.presentation,
        state.hls_route_hooks.get().primes_prepared_successor(),
        native_split,
    );
    let known_fel = (runway_lead || web_hdr10)
        && super::create::session_title_scan(state, Some(&source))
            .await
            .is_some_and(|title| {
                title.el_kind == Some(plurx_core::scan::dv_title::TitleElKind::Fel)
            });
    #[cfg(target_os = "linux")]
    let linux_player = platform == Some(crate::playback_control::ClientPlatform::Linux);
    #[cfg(target_os = "linux")]
    let linux_vod = linux_player
        && crate::media_sessions::processed_upgrade_wire::linux_picture_splice_admitted(
            intent.request.presentation,
            intent.request.transport.as_deref(),
            intent
                .request
                .processed_upgrade_ask()
                .as_ref()
                .and_then(|ask| ask.canonical_caps.as_ref()),
        );
    #[cfg(target_os = "linux")]
    let hdr10_pictures_only =
        hdr10_picture_splice_route_admitted(android_vod, linux_vod, web_hdr10, known_fel)
            && state
                .transcode
                .rolling_supports_hdr10_picture_upgrade(&intent.session_id, linux_player)
                .await;
    #[cfg(not(target_os = "linux"))]
    let hdr10_pictures_only = false;
    #[cfg(target_os = "linux")]
    if linux_player && !native_split && !hdr10_pictures_only {
        // The native Linux client plays with one mpv. Keep the already
        // presented stream unless its compatible split video can be spliced.
        run.skipped("the Linux player has no compatible rolling HDR10 picture split");
        return "not_applicable";
    }
    #[cfg(target_os = "linux")]
    if hdr10_pictures_only
        && !state
            .transcode
            .rolling_split_has_picture_anchor(&intent.session_id)
            .await
    {
        // The advertised split still has valid media. Replacing it with a
        // full muxed successor would restart the running soundtrack.
        run.skipped("the current HDR10 split has no verified source picture anchor");
        return "not_applicable";
    }
    let native_split = native_split || hdr10_pictures_only;
    let ids = super::preparation::StagedSuccessorIds::mint();
    let recovery = crate::transcode::SessionRecoveryIdentity {
        principal: route.principal.clone(),
        incarnation_id: ids.incarnation_id.clone(),
        recovery_epoch: route.recovery_epoch.clone(),
    };
    // The trial verifies its first window where the viewer will be when it
    // ends: at most its own budget past where the viewer is now. The
    // successor begins at that window (see `successor_start_ms` below), so
    // its producer starts from media the trial already produced.
    let trial_budget_ms =
        i64::try_from(crate::transcode::PROCESSED_UPGRADE_TRIAL_BUDGET.as_millis())
            .unwrap_or(i64::MAX);
    // These clients start their overlap on the offer. Start rendering a
    // future entry early, while it is still ineligible to offer.
    // A runway that was already late proves this title renders one, whatever
    // its scan recorded.
    let prime_lead = if runway_lead && (known_fel || run.memory().late_runways > 0) {
        run.private_runway_lead_ms().saturating_sub(trial_budget_ms)
    } else {
        0
    };
    let verified_ms = bounded_film_ms(
        viewer_film_time_ms(state, intent, run)
            .await
            .saturating_add(trial_budget_ms)
            .saturating_add(prime_lead),
        source.duration_ms,
    );
    let budget_started = tokio::time::Instant::now();
    let peer_budget = crate::media_pool::CreateStartupBudget::new_with_clock(
        trial_budget_ms as u64,
        &state.cluster.clock(),
    );
    let mut trial_request = intent.request.clone();
    trial_request.start_seconds = verified_ms as f64 / 1_000.0;
    let superseded = pending.cancellation_token();
    let admission = Arc::new(crate::vodencode::ProcessedTrialAdmission::default());
    run.trial_started();
    let trial = if let Some(local_reason) = peers_only.as_ref() {
        // This node was seen to be full: only a peer is asked.
        Err(local_reason.clone())
    } else {
        tokio::select! {
            () = superseded.cancelled() => return "cancelled",
            trial = crate::vodencode::PROCESSED_TRIAL_ADMISSION
                .scope(Arc::clone(&admission), run_trial(trial_request, recovery.clone(), hdr10_pictures_only)) => trial,
        }
    };
    // Refused for capacity this viewer's own incumbent holds: claim that
    // permit through the predecessor-yield handoff, and only once it is in
    // hand run the trial again, so the wait never comes out of the window's
    // own budget. Any other refusal, or an incumbent that cannot yield
    // (another viewer reads it, no runway, it would still not fit), leaves
    // the refusal as it is: held capacity waits for a later trial, which
    // asks for the permit again.
    let mut incumbent_claim = None;
    let trial = match (trial, admission.needed()) {
        (Err(reason), Some(needed)) if !native_split => {
            match claim_incumbent(ids.incarnation_id.clone(), needed).await {
                None => Err(reason),
                Some(claim) => {
                    let granted = tokio::select! {
                        () = superseded.cancelled() => return "cancelled",
                        token = claim.claim().wait_ready(
                            tokio::time::Instant::now() + crate::admission::QUEUE_WAIT) => token,
                    };
                    if granted.is_none() {
                        Err(reason)
                    } else {
                        let verified_ms = bounded_film_ms(
                            viewer_film_time_ms(state, intent, run)
                                .await
                                .saturating_add(trial_budget_ms),
                            source.duration_ms,
                        );
                        let mut retry = intent.request.clone();
                        retry.start_seconds = verified_ms as f64 / 1_000.0;
                        let trial = run_trial(retry, recovery.clone(), hdr10_pictures_only);
                        #[cfg(any(target_os = "linux", test))]
                        let trial = crate::vodencode::PROCESSED_TRIAL_ADMISSION.scope(
                            Arc::new(crate::vodencode::ProcessedTrialAdmission::with_claim(
                                Arc::clone(claim.claim()),
                            )),
                            trial,
                        );
                        // A claim closed mid-trial (a seek past the runway)
                        // means the incumbent must produce now: the trial is
                        // dropped at once rather than holding its capacity
                        // to its own deadline.
                        let trial = tokio::select! {
                            () = superseded.cancelled() => return "cancelled",
                            () = claim.claim().closed() => {
                                run.skipped(INCUMBENT_RUNWAY_SPENT);
                                return "declined";
                            }
                            trial = trial => trial,
                        };
                        incumbent_claim = Some(claim);
                        trial
                    }
                }
            }
        }
        (trial, _) => trial,
    };
    let trial = match trial {
        Ok(Some(trial)) => trial,
        Ok(None) => return "not_applicable",
        Err(reason) => {
            if let Some(wait) = crate::transcode::pending_fel_qualification(&reason) {
                if qualification::retain(intent, run, wait) {
                    qualification::hold_viewer_demand(
                        state,
                        &intent.session_id,
                        &intent.incarnation_id,
                    );
                    return "qualification_pending";
                }
                if run.cancelled().is_cancelled() {
                    return "cancelled";
                }
                run.skipped("the current reconstruction recipe no longer matches its completed qualification");
                return "declined";
            }
            if crate::transcode::is_planning_store_deadline(&reason) {
                tracing::info!(target: "plurxd::http::hls", session = %session,
                    "processed upgrade waits: the store did not answer its planning read in time");
                return STORE_UNAVAILABLE;
            }
            // Read before a peer's answer is added to the reason. A bundle no
            // released permit answers is the one capacity refusal that is
            // final here; peers are asked for either.
            let local_reason = if peers_only.is_some() {
                Some(reason.clone())
            } else {
                crate::transcode::vod_refusal(&reason)
                    .filter(|(code, _)| {
                        *code == crate::media_sessions::ADAPTIVE_PROCESSED_CAPACITY_REFUSED
                    })
                    .map(|(_, message)| message.to_owned())
            };
            let mut capacity_busy = local_reason.is_some() && !admission.never_fits();
            if peers_only.is_none() {
                if let Some(local_reason) = local_reason.as_ref() {
                    let mut memory = run.memory();
                    memory.local_reason = Some(local_reason.clone());
                    if let Some(needed) = admission.needed() {
                        memory.needed = Some(needed);
                    }
                }
                if capacity_busy && room_seen_here {
                    let retry_after = run.refused_here();
                    tracing::info!(target: "plurxd::http::hls", session = %session,
                        retry_after_s = retry_after.as_secs(),
                        "this node refused the processed trial for capacity");
                }
            }
            let reason = match local_reason {
                Some(local_reason) if intent.auto_policy => {
                    use super::preparation::PreparationStageOutcome;
                    // The remote successor owns no local yield. Return any
                    // parked producer to the incumbent before considering a peer.
                    drop(incumbent_claim.take());
                    let budget_spent = if peers_only.is_some() {
                        std::time::Duration::ZERO
                    } else {
                        budget_started.elapsed()
                    };
                    let remote = peer_budget
                        .scope(ask_peers(
                            peers,
                            state,
                            intent,
                            run,
                            &pending,
                            &route,
                            &predecessor,
                            &source,
                            projected.as_ref(),
                            ask_busy_peers,
                            budget_spent,
                        ))
                        .await;
                    match remote {
                        Ok(PreparationStageOutcome::Staged) => return "staged",
                        Ok(PreparationStageOutcome::Cancelled) => return "cancelled",
                        Ok(PreparationStageOutcome::Refused(_)) => {
                            run.skipped(&format!(
                                "{}. A verified same-quality peer upgrade could not be staged.",
                                local_reason.trim_end_matches('.')
                            ));
                            return "not_staged";
                        }
                        Err(error) => {
                            if matches!(error, DeferredFelPeerFailure::ViewerMoved) {
                                return run.viewer_moved();
                            }
                            if matches!(error, DeferredFelPeerFailure::RunwayLate) {
                                return run.runway_late();
                            }
                            if let DeferredFelPeerFailure::RecoveryDeadline(reason) = error {
                                return AdmissionFailure::RecoveryDeadline(reason).finish(run);
                            }
                            if matches!(error, DeferredFelPeerFailure::TooLate) {
                                // A peer with room is still to be asked, also
                                // when this node never fits the trial.
                                capacity_busy = true;
                                run.memory().peer_first = true;
                            }
                            let (public_reason, diagnostic) = error.explanation();
                            tracing::info!(target: "plurxd::http::hls", error = %diagnostic,
                                "same-quality FEL peer did not stage a successor");
                            format!("{}. {public_reason}", local_reason.trim_end_matches('.'))
                        }
                    }
                }
                #[cfg(target_os = "linux")]
                Some(local_reason) => local_reason,
                _ => reason,
            };
            // A busy reconstruction slot that no peer may answer needs no
            // spacing: `note_rendering` holds the upgrade until it frees. An
            // Automatic upgrade waits as held capacity below.
            #[cfg(target_os = "linux")]
            if crate::transcode::TranscodeManager::is_reconstruction_slot_busy(&reason) {
                // Another playback took this worker's reconstruction slot
                // after the rendering check. That is capacity, not a verdict
                // on this session: wait for a later rendering exchange.
                tracing::info!(target: "plurxd::http::hls", session = %session,
                    "processed upgrade waits: this worker's reconstruction slot is busy");
                return SLOT_HELD;
            }
            if capacity_busy {
                tracing::info!(target: "plurxd::http::hls", session = %session, %reason,
                    "processed upgrade waits: other work holds this node's capacity");
                run.capacity_busy(&reason);
                return CAPACITY_BUSY;
            }
            tracing::warn!(target: "plurxd::http::hls", session = %session, %reason,
                "processed upgrade declined; the ordinary session keeps playing");
            run.skipped(&reason);
            return "declined";
        }
    };
    if pending.cancelled() {
        return "cancelled";
    }
    // The trial spent up to its budget; the session it upgrades may have
    // ended meanwhile, and a successor for nothing is not staged.
    if state
        .transcode
        .session_preparation_gate(&intent.session_id)
        .await
        .is_none()
    {
        return "not_applicable";
    }
    let crate::transcode::ProcessedUpgradeTrial {
        request: mut processed,
        candidate,
        root,
        prepared_window,
    } = trial;
    #[cfg(target_os = "linux")]
    if native_split {
        if post_trial_admission_needed(proven_before, projected.as_ref(), &candidate) {
            if let Err(reason) = admit_processed_candidate(
                state,
                intent,
                &source,
                &route,
                &candidate,
                AdmissionStage::AfterTrial,
            )
            .await
            {
                return reason.finish(run);
            }
        }
        let cancellation = pending.cancellation_token();
        let result = state
            .transcode
            .run_native_fel_splice(
                &intent.session_id,
                &intent.incarnation_id,
                &source,
                &root,
                cancellation.clone(),
            )
            .await;
        let outcome = run.finish_native_splice(result, &cancellation);
        tracing::info!(target: "plurxd::http::hls", %session, outcome,
            "native FEL splice settled");
        return outcome;
    }
    // A suspended incumbent has only the runway its permit claim preserves.
    // Its bounded hand-back path cannot wait for the larger private prime.
    // The first accepted control exchange can arrive during the trial.
    // Staging binds the actual platform to the owner; the earlier read is
    // only used to schedule an earlier private start for a client that waits.
    let may_wait_for_private_runway =
        incumbent_claim.is_none() && root.encoding.processed_fel() == Some(true);
    let (film_time_ms, waited) = {
        // A parked incumbent keeps only its published runway. When that no
        // longer covers a failed hand-back (or the viewer seeks past it), the
        // claim closes and this upgrade gives back what it took, now.
        let claim_closed = async {
            match incumbent_claim.as_ref() {
                Some(claim) => claim.claim().closed().await,
                None => std::future::pending().await,
            }
        };
        // The client that waits for a private runway may have been named
        // before the trial or by an exchange accepted since it began.
        let runway_client_named = async {
            match prepared_window
                .as_ref()
                .filter(|_| may_wait_for_private_runway)
            {
                Some(window) => {
                    await_named_runway_client(
                        state,
                        intent,
                        &route,
                        window.start,
                        run.private_runway_lead_ms(),
                    )
                    .await
                }
                None => std::future::pending().await,
            }
        };
        let asked = std::time::Instant::now();
        match tokio::select! {
            // Seeing the viewer move takes two looks. Only a longer wait makes
            // the admission before the trial old enough to ask again.
            start = runway_client_named => {
                Ok((start, asked.elapsed() > std::time::Duration::from_secs(2)))
            }
            waited = await_successor_start(
                state,
                intent,
                run,
                &pending,
                prepared_window.as_ref(),
                source.duration_ms,
            ) => waited,
            () = claim_closed => {
                run.skipped(INCUMBENT_RUNWAY_SPENT);
                return "declined";
            }
        } {
            Ok(position) => position,
            Err(outcome) => return outcome,
        }
    };
    // The recipe the trial actually froze is admitted unless it is exactly
    // the one admitted before the trial: same digest, same bitrate.
    if waited || post_trial_admission_needed(proven_before, projected.as_ref(), &candidate) {
        if let Err(reason) = admit_processed_candidate(
            state,
            intent,
            &source,
            &route,
            &candidate,
            AdmissionStage::AfterTrial,
        )
        .await
        {
            return reason.finish(run);
        }
    }
    if let Err(reason) = trial_proved_production(&candidate) {
        tracing::warn!(target: "plurxd::http::hls", session = %session, %reason,
            "processed upgrade not admitted; the ordinary session keeps playing");
        run.skipped(reason);
        return "admission_refused";
    }
    // Admission may await Store reads. Keep its elapsed time out of the
    // successor's start without losing the future prepared-entry floor.
    let viewer_ms = bounded_film_ms(
        viewer_film_time_ms(state, intent, run).await,
        source.duration_ms,
    );
    let viewer_seen = std::time::Instant::now();
    let film_time_ms = film_time_ms.max(viewer_ms);
    let runway_client = may_wait_for_private_runway
        && (runway_vod
            || renders_private_runway_early(
                tokio::time::timeout(
                    super::preparation::PREPARATION_STORE_BUDGET,
                    gate.accepted_client_platform(route.incarnation_id.clone(), route.owner_epoch),
                )
                .await
                .ok()
                .flatten(),
                intent.request.presentation,
                state.hls_route_hooks.get().primes_prepared_successor(),
            ));
    let film_time_ms = match prepared_window.as_ref() {
        // The viewer is already past the prepared start (a skip during the
        // trial), so the lead is gone. A private runway starting under them can
        // rarely be filled in time: render ahead of them again instead. The
        // last attempt takes its chance.
        Some(window)
            if runway_client
                && film_time_ms > window.start
                && run.viewer_moves < MAX_VIEWER_MOVES =>
        {
            tracing::info!(target: "plurxd::http::hls", session = %session, film_time_ms,
                "processed upgrade waits: the viewer is past its prepared start");
            return run.viewer_moved();
        }
        // A reused root has no window of its own to start at. Leave the lead a
        // trial would, so its runway need not be filled from under the viewer.
        None if runway_client => bounded_film_ms(
            film_time_ms.saturating_add(run.private_runway_lead_ms()),
            source.duration_ms,
        ),
        _ => film_time_ms,
    };
    // The actual prepared entry, not the requested trial timestamp, decides
    // the start. If playback has already passed that entry, current media must
    // be produced instead; never replay old film to consume a stale window.
    let prepared_window_reused = prepared_window
        .as_ref()
        .is_some_and(|window| window.contains(&film_time_ms));
    if let Some(ordinary) = processed
        .candidate_context
        .as_mut()
        .and_then(|context| context.ordinary_request.as_mut())
    {
        ordinary.start_seconds = film_time_ms as f64 / 1_000.0;
    }
    let Some(context) = processed.candidate_context.as_deref().cloned() else {
        run.skipped("the verified processing recipe has no current candidate context");
        return "declined";
    };
    if let Some(ordinary) = intent.request.quality_catalog.as_deref() {
        let mut catalog = ordinary.clone();
        let upserted = super::create::upsert_processed_worker_candidate(
            &mut catalog,
            crate::media_pool::WorkerQualityCandidate {
                node_id: state.node_id.clone(),
                candidate: candidate.clone(),
                binding: context.planning_binding.clone(),
                partial: false,
                dispatch_supported: true,
            },
        );
        if let Err(reason) = upserted {
            tracing::warn!(target: "plurxd::http::hls", session = %session, reason,
                "processed upgrade not admitted: the quality catalog refused the candidate");
            run.skipped(reason);
            return "admission_refused";
        }
        processed.quality_catalog = Some(Arc::new(catalog));
    }
    state.transcode.remember_processed_candidate(&processed);
    // Capture the admitted output plan while this exact verified root is
    // still in hand. The hold and staging share the minted incarnation below;
    // candidate descriptions and requested destinations do not author delivery.
    let delivery = super::preparation::StagedProcessingDelivery {
        dolby_vision_profile: root.encoding.preserves_processed_dv().then_some(8),
        fel: root.encoding.processed_fel(),
        may_wait_for_private_runway,
        viewer: Some((viewer_ms, viewer_seen)),
    };
    // Held until staging returns: the successor's first preparation takes it
    // by its incarnation, and whatever it did not take is freed on drop.
    let _root = state
        .transcode
        .hold_processed_upgrade_root(&ids.incarnation_id, context, root);
    if incumbent_claim
        .as_ref()
        .is_some_and(|claim| claim.claim().is_closed())
    {
        run.skipped(INCUMBENT_RUNWAY_SPENT);
        return "declined";
    }
    let primes = state.hls_route_hooks.get().primes_prepared_successor();
    let staged = super::preparation::stage_prepared_successor_with_delivery_as(
        state,
        &intent.session_id,
        &route,
        &predecessor,
        &processed,
        Some(&source),
        &state.node_id,
        super::preparation::PreparationPurpose::SelectionChange,
        super::preparation::AcceptedAsk {
            prepared_proof: None,
            platform,
            film_time_ms,
            desired_digest: None,
            planning_cancellation: Some(pending.cancellation_token()),
            planning_registration: Some(pending.registration()),
            quality_intent: None,
        },
        primes,
        ids,
        Some(delivery),
        None,
    )
    .await;
    if staged == super::preparation::PreparationStageOutcome::Staged {
        tracing::info!(target: "plurxd::http::hls", session = %session,
            film_time_ms, prepared_window_reused,
            incumbent_yielded = incumbent_claim.is_some(),
            "processed upgrade staged as a prepared successor");
        // The incumbent stays parked under the staged slot's binding, which
        // commit, abort and rejection already settle.
        if let Some(claim) = incumbent_claim.take() {
            claim.hand_to_staging();
        }
    }
    run.finish_staging(staged)
}

// Off Linux no peer can be asked, so only tests make most of these.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(in crate::http::hls) enum DeferredFelPeerFailure {
    NotEvaluated(String),
    NoEligibleOffer,
    /// Every eligible peer advertises that it is full.
    PeersBusy,
    /// This node's own refusal used the time a peer's trial needs.
    TooLate,
    /// An earlier attempt may still hold a peer's capacity.
    EarlierAttemptOpen,
    /// The coordinator timed out reading its own playback evidence.
    RecoveryDeadline(String),
    /// The verified entry was already behind the viewer at rendezvous.
    RunwayLate,
    ViewerMoved,
    AdmissionRefused(String),
    Unverified(String),
}

impl DeferredFelPeerFailure {
    fn counts_against_worker(&self) -> bool {
        !matches!(
            self,
            Self::RecoveryDeadline(_) | Self::RunwayLate | Self::ViewerMoved
        )
    }

    fn explanation(&self) -> (&'static str, &str) {
        match self {
            Self::NotEvaluated(detail) => (
                "No same-quality peer was checked under the original preparation deadline.",
                detail,
            ),
            Self::NoEligibleOffer => (
                "No eligible peer advertised same-quality FEL preparation.",
                "no eligible worker advertises deferred FEL preparation",
            ),
            Self::PeersBusy => (
                "Every eligible peer is busy too.",
                "every eligible worker advertises too little free capacity",
            ),
            Self::TooLate => (
                "A peer is asked next.",
                "the local refusal left a peer too little of the trial's budget",
            ),
            Self::EarlierAttemptOpen => (
                "An earlier attempt at a peer has not finished closing.",
                "the previous deferred FEL request is neither closed nor expired",
            ),
            Self::ViewerMoved => (
                "The viewer sought ahead of the verified entry.",
                "the viewer sought past the peer switch",
            ),
            Self::RunwayLate => (
                "Playback passed the verified entry.",
                "the peer missed the prepared switch",
            ),
            Self::RecoveryDeadline(detail) => ("Recovery evidence will be checked again.", detail),
            Self::AdmissionRefused(detail) => {
                ("An eligible peer also refused FEL admission.", detail)
            }
            Self::Unverified(detail) => (
                "A same-quality peer upgrade could not be verified for this playback.",
                detail,
            ),
        }
    }
}

impl From<&str> for DeferredFelPeerFailure {
    fn from(detail: &str) -> Self {
        Self::Unverified(detail.to_owned())
    }
}

#[cfg(any(target_os = "linux", test))]
impl From<ApiError> for DeferredFelPeerFailure {
    fn from(error: ApiError) -> Self {
        let detail = format!("{error:?}");
        if error.code() == Some(crate::media_sessions::ADAPTIVE_PROCESSED_CAPACITY_REFUSED) {
            Self::AdmissionRefused(detail)
        } else {
            Self::Unverified(detail)
        }
    }
}

impl From<String> for DeferredFelPeerFailure {
    fn from(detail: String) -> Self {
        Self::Unverified(detail)
    }
}

/// Whether a worker answered that it ran the trial and could not produce this
/// session's recipe. It has no code for the reads and deadlines that also end
/// there, so only a second such answer is final ([`RECIPE_REFUSALS_FINAL`]).
#[cfg(any(target_os = "linux", test))]
fn recipe_unverified(code: Option<&str>) -> bool {
    code == Some(crate::media_sessions::ADAPTIVE_PROCESSED_RECIPE_UNVERIFIED)
}

/// Whether the next peer may be asked after `peer` failed. Only a refusal
/// whose attempt is confirmed closed (`settled`) lets another worker start:
/// until then this one may still hold capacity for the same viewer.
#[cfg(any(target_os = "linux", test))]
fn after_peer_failure(
    run: &UpgradeRun,
    peer: &crate::media_pool::DeferredFelPeer,
    error: ApiError,
    settled: bool,
) -> std::ops::ControlFlow<DeferredFelPeerFailure, DeferredFelPeerFailure> {
    use std::ops::ControlFlow;
    if recipe_unverified(error.code()) {
        run.recipe_refused(peer.worker);
    } else {
        run.peer_failed(peer);
    }
    if settled {
        ControlFlow::Continue(error.into())
    } else {
        ControlFlow::Break(error.into())
    }
}

/// A test's own answer for the peers a trial selected.
/// One trial's question to the peers it selected.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Copy)]
pub(in crate::http::hls) struct PeerAsk<'a> {
    state: &'a AppState,
    intent: &'a UpgradeIntent,
    run: &'a UpgradeRun,
    pending: &'a super::preparation::PendingCandidateGuard,
    route: &'a MediaSessionRoute,
    predecessor: &'a RemoteStartRequest,
    source: &'a MediaFile,
    projected: Option<&'a plurx_core::playback::candidate::QualityCandidate>,
    workers: &'a [crate::media_pool::DeferredFelPeer],
}

/// How a trial stages its successor at the peers it selected. Production
/// passes [`StageAtPeers`]; it is an argument of the run, like the trial.
pub(in crate::http::hls) trait PeerStage: Sync {
    fn stage(
        &self,
        ask: PeerAsk<'_>,
    ) -> impl std::future::Future<
        Output = Result<super::preparation::PreparationStageOutcome, DeferredFelPeerFailure>,
    > + Send;
}

/// The real placement: only Linux builds prepare FEL at a peer.
struct StageAtPeers;

impl PeerStage for StageAtPeers {
    #[cfg(target_os = "linux")]
    async fn stage(
        &self,
        ask: PeerAsk<'_>,
    ) -> Result<super::preparation::PreparationStageOutcome, DeferredFelPeerFailure> {
        let deadline = crate::media_pool::create_preparation_deadline().ok_or_else(|| {
            DeferredFelPeerFailure::NotEvaluated(
                "the original deferred FEL preparation cutoff is absent".into(),
            )
        })?;
        crate::media_pool::create_remote_grant(deadline)
            .map_err(|error| DeferredFelPeerFailure::NotEvaluated(error.to_string()))?;
        stage_remote_fel_after_capacity_refusal(
            ask.state,
            ask.intent,
            ask.run,
            ask.pending,
            ask.route,
            ask.predecessor,
            ask.source,
            ask.projected,
            deadline,
            ask.workers,
        )
        .await
    }

    #[cfg(not(target_os = "linux"))]
    async fn stage(
        &self,
        _ask: PeerAsk<'_>,
    ) -> Result<super::preparation::PreparationStageOutcome, DeferredFelPeerFailure> {
        Err(DeferredFelPeerFailure::NoEligibleOffer)
    }
}

/// The peers this trial asks, in order.
async fn select_peers(
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
    ask_busy_peers: bool,
) -> Result<Vec<crate::media_pool::DeferredFelPeer>, DeferredFelPeerFailure> {
    if peer_request_open(state, run).await {
        return Err(DeferredFelPeerFailure::EarlierAttemptOpen);
    }
    let mut workers = usable_peers(state, intent, run).await;
    if workers.is_empty() {
        return Err(DeferredFelPeerFailure::NoEligibleOffer);
    }
    if !ask_busy_peers {
        workers.retain(|peer| peer.room != crate::media_pool::PeerRoom::Busy);
        if workers.is_empty() {
            return Err(DeferredFelPeerFailure::PeersBusy);
        }
    }
    workers.truncate(PEERS_PER_TRIAL);
    Ok(workers)
}

/// Stage the successor at a peer with room for it.
#[allow(clippy::too_many_arguments)]
async fn ask_peers(
    peers: &impl PeerStage,
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
    pending: &super::preparation::PendingCandidateGuard,
    route: &MediaSessionRoute,
    predecessor: &RemoteStartRequest,
    source: &MediaFile,
    projected: Option<&plurx_core::playback::candidate::QualityCandidate>,
    ask_busy_peers: bool,
    budget_spent: std::time::Duration,
) -> Result<super::preparation::PreparationStageOutcome, DeferredFelPeerFailure> {
    let workers = select_peers(state, intent, run, ask_busy_peers).await?;
    if budget_spent > PEER_TRIAL_LATEST_START {
        return Err(DeferredFelPeerFailure::TooLate);
    }
    let answer = peers
        .stage(PeerAsk {
            state,
            intent,
            run,
            pending,
            route,
            predecessor,
            source,
            projected,
            workers: &workers,
        })
        .await;
    if answer
        .as_ref()
        .is_err_and(DeferredFelPeerFailure::counts_against_worker)
        && !pending.cancelled()
    {
        run.peers_failed(&workers);
    }
    answer
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
async fn stage_remote_fel_after_capacity_refusal(
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
    pending: &super::preparation::PendingCandidateGuard,
    route: &MediaSessionRoute,
    predecessor: &RemoteStartRequest,
    source: &MediaFile,
    projected: Option<&plurx_core::playback::candidate::QualityCandidate>,
    deadline: tokio::time::Instant,
    workers: &[crate::media_pool::DeferredFelPeer],
) -> Result<super::preparation::PreparationStageOutcome, DeferredFelPeerFailure> {
    use crate::media_sessions::AdaptivePreparePurpose;
    use plurx_core::transcode::dv_processing::DvDestination;

    let planning = state
        .store
        .playback_planning_snapshot(source.id, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .map_err(|error| error.to_string())?
        .ok_or("deferred FEL source planning is unavailable")?;
    let original = intent
        .request
        .candidate_context
        .as_deref()
        .ok_or("the deferred FEL request has no selection context")?;
    let incumbent = predecessor
        .candidate_catalog
        .as_ref()
        .filter(|catalog| {
            !catalog.candidate.processed_dv
                && predecessor.candidate_id == Some(catalog.candidate.id)
                && catalog.candidate.id == original.candidate_id
                && catalog.candidate.recipe_digest == original.recipe_digest
        })
        .ok_or("the current incumbent has no matching ordinary candidate")?;
    let requested = projected.unwrap_or(&incumbent.candidate);
    let source_height = source
        .height
        .filter(|height| *height > 0)
        .ok_or("the Profile 7 source has no known picture height")?;
    let height = source_height.min(i64::from(incumbent.candidate.target_height)) & !1;
    if height < 32 || (requested.processed_dv && i64::from(requested.target_height) != height) {
        return Err("the original deferred FEL raster is no longer current".into());
    }
    let query = original
        .catalog_query
        .as_ref()
        .and_then(|query| {
            crate::transcode::TranscodeManager::processed_catalog_query(&planning, query)
        })
        .ok_or("the deferred FEL audio or source contract changed")?;
    if crate::transcode::TranscodeManager::processed_catalog_destination(&planning, &query)
        != Some(DvDestination::Profile81)
        || pending.cancelled()
        || tokio::time::Instant::now() >= deadline
    {
        return Err("the deferred FEL source, settings or original cutoff changed".into());
    }
    let viewer_ms = viewer_film_time_ms(state, intent, run).await;
    let observed = (viewer_ms, tokio::time::Instant::now());
    let remaining_ms = i64::try_from(
        deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .as_millis(),
    )
    .unwrap_or(i64::MAX);
    let requested_ms = bounded_film_ms(
        viewer_ms.saturating_add(run.peer_lead_ms(remaining_ms)),
        source.duration_ms,
    );
    let root_id = uuid::Uuid::new_v4().to_string();
    let claim_id = format!("deferred-fel:{root_id}");
    let mut request = intent.request.clone();
    request.start_seconds = requested_ms as f64 / 1000.0;
    request.kind = crate::transcode::SessionKind::Transcode { height };
    request.hdr10 = true;
    request.dv_processing_destination = Some(DvDestination::Profile81);
    request.hdr10plus_known_peak = false;
    request.dv_refit_digest = None;
    request.audio_index = query.audio_index;
    request.audio_offset_ms = query.audio_offset_ms;
    request.audio_claim = query.audio_claim.clone();
    request.audio_delivery = query.audio_delivery.clone();
    request.request_id = Some(root_id.clone());
    request.previous_session_id = None;
    request.reopen_reason = None;
    request.control_sequence = None;
    request.quality_catalog = None;
    request.candidate_context = None;
    request.transport = super::preparation::prepared_transport(&request, source);
    let catalog = crate::media_sessions::CandidateCatalogContext {
        caps: query.caps.clone(),
        candidate: requested.clone(),
        binding: crate::media_pool::PlanningBinding::from_snapshot(&planning),
        catalog_query: Some(query),
    };
    let pristine = RemoteStartRequest {
        retained_output_receiver: Some(1),
        retained_output: None,
        candidate_id: Some(requested.id),
        candidate_catalog: Some(catalog),
        decoder_caps: predecessor.decoder_caps.clone(),
        presentation_target: predecessor.presentation_target,
        protocol_version: crate::media_pool::PROTOCOL_VERSION,
        incarnation_id: root_id.clone(),
        principal: route.principal.clone(),
        source_size: source.size,
        source_mtime: source.mtime,
        typeless_playlist: predecessor.typeless_playlist,
        library_channel: None,
        request,
    };
    let fingerprint = pristine
        .request
        .durable_intent_fingerprint(&pristine.principal);
    let desired_revision = state
        .store
        .desired_selection(&route.principal, &route.playback_id)
        .await
        .map_err(|error| error.to_string())?
        .map(|desired| desired.revision);
    let now_ms = crate::media_sessions::unix_ms();
    let claim_expiry =
        now_ms.saturating_add(i64::try_from(PEER_REQUEST_LIFETIME.as_millis()).unwrap_or(i64::MAX));
    let expires = peer_request_expiry(std::time::Instant::now());
    let (mut guard, acquired) = super::session_guard::MediaSessionRequestGuard::claim(
        state.clone(),
        route.principal.clone(),
        claim_id.clone(),
        root_id.clone(),
        async {
            let (outcome, _) = state
                .store
                .claim_media_session_request_recording(
                    &route.principal,
                    &claim_id,
                    &fingerprint,
                    &route.playback_id,
                    &root_id,
                    now_ms,
                    claim_expiry,
                    None,
                )
                .await?;
            Ok(outcome)
        },
    )
    .await
    .map_err(|error| error.to_string())?
    .map_err(|_| "deferred FEL root claim is unavailable")?;
    if acquired != root_id {
        return Err("the deferred FEL root claim selected another incarnation".into());
    }
    use super::create::adaptive_retry::AdaptiveOriginFailure;

    let mut context = None;
    let mut last_refusal = None;
    for peer in workers {
        let crate::media_pool::DeferredFelPeer {
            node_id: owner,
            worker,
            ..
        } = peer;
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if pending.cancelled()
            || left.is_zero()
            || last_refusal.is_some()
                && left + PEER_TRIAL_LATEST_START < crate::transcode::PROCESSED_UPGRADE_TRIAL_BUDGET
        {
            break;
        }
        let Some(quote) = state
            .media_pool
            .adaptive_fel_stage_quote(owner, last_refusal.is_some())
            .await
        else {
            continue;
        };
        if quote.owner_id != *worker {
            continue;
        }
        let selected = super::create::prepare_adaptive_origin(
            state,
            &mut context,
            owner,
            quote,
            source,
            &planning,
            &pristine,
            &claim_id,
            &root_id,
            &fingerprint,
            &route.recovery_epoch,
            Some(route),
            Some(&route.incarnation_id),
            desired_revision,
            claim_expiry,
            deadline,
            AdaptivePreparePurpose::DeferredFel,
        )
        .await;
        if let Some(context) = context.as_ref() {
            guard.disarm();
            run.peer_request_opened(PeerRequest {
                key: context.binding.key.clone(),
                principal: context.binding.principal.clone(),
                expires,
            });
        }
        match selected {
            Ok(prepared) => {
                return stage_verified_remote_fel(
                    state,
                    intent,
                    run,
                    pending,
                    route,
                    predecessor,
                    source,
                    owner,
                    *worker,
                    prepared,
                    observed,
                    requested_ms,
                    deadline,
                )
                .await
                .inspect_err(|error| {
                    if !pending.cancelled() && error.counts_against_worker() {
                        run.peer_failed(peer);
                    }
                });
            }
            Err(failure) => {
                let (error, settled) = match failure {
                    AdaptiveOriginFailure::SettledDeferredFelRefusal(error) => (error, true),
                    AdaptiveOriginFailure::NextWorker(error)
                    | AdaptiveOriginFailure::Hold(error) => (error, false),
                };
                match after_peer_failure(run, peer, error, settled) {
                    std::ops::ControlFlow::Continue(refusal) => last_refusal = Some(refusal),
                    std::ops::ControlFlow::Break(refusal) => return Err(refusal),
                }
            }
        }
    }
    Err(last_refusal.unwrap_or_else(|| "deferred FEL worker quote is no longer current".into()))
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
async fn stage_verified_remote_fel(
    state: &AppState,
    intent: &UpgradeIntent,
    run: &UpgradeRun,
    pending: &super::preparation::PendingCandidateGuard,
    route: &MediaSessionRoute,
    predecessor: &RemoteStartRequest,
    source: &MediaFile,
    owner: &str,
    worker: uuid::Uuid,
    prepared: super::create::AdaptiveOriginPrepared,
    observed: (i64, tokio::time::Instant),
    requested_ms: i64,
    deadline: tokio::time::Instant,
) -> Result<super::preparation::PreparationStageOutcome, DeferredFelPeerFailure> {
    let ready = async {
        let (start, end) = prepared
            .prepared_window_ms
            .ok_or("the worker has no verified FEL window")?;
        if requested_ms < start
            || requested_ms >= end
            || (prepared.preview.start_seconds * 1000.0).round() as i64 != requested_ms
        {
            return Err(
                "the original verified worker window does not cover the deferred playhead".into(),
            );
        }
        let route_recipe: RemoteStartRequest = serde_json::from_str(&prepared.selected_recipe_json)
            .map_err(|error| error.to_string())?;
        let catalog = route_recipe
            .candidate_catalog
            .as_ref()
            .ok_or("the worker has no selected FEL candidate")?;
        let mut request = route_recipe.request.clone();
        let mut selected =
            crate::transcode::TranscodeManager::candidate_context(&catalog.candidate);
        selected.bind_canonical_caps(catalog.caps.clone());
        selected.catalog_query = catalog.catalog_query.clone();
        selected.planning_binding = Some(catalog.binding.clone());
        selected.owner_node_id = Some(owner.to_owned());
        request.candidate_context = Some(Box::new(selected));
        request.audio_delivery = prepared.preview.audio_delivery.clone();
        admit_processed_candidate(
            state,
            intent,
            source,
            route,
            &catalog.candidate,
            AdmissionStage::AfterTrial,
        )
        .await
        // A local deadline says nothing about the worker's recipe or capacity.
        .map_err(|failure| match failure {
            AdmissionFailure::RecoveryDeadline(reason) => {
                DeferredFelPeerFailure::RecoveryDeadline(reason)
            }
            AdmissionFailure::Refused(reason) => {
                run.recipe_refused(worker);
                DeferredFelPeerFailure::Unverified(reason)
            }
        })?;
        let verified_entry = requested_ms..end;
        let (rendezvous_ms, _) = tokio::time::timeout_at(
            deadline,
            await_successor_start(
                state,
                intent,
                run,
                pending,
                Some(&verified_entry),
                source.duration_ms,
            ),
        )
        .await
        .map_err(|_| "the original deferred FEL rendezvous cutoff expired")??;
        if pending.cancelled() || tokio::time::Instant::now() >= deadline {
            return Err("the original deferred FEL opportunity ended".into());
        }
        // The claim and its verified start are immutable. Cancel the old
        // origin before asking again at a new position on a later exchange.
        if rendezvous_ms != requested_ms {
            return Err(
                if viewer_sought_forward(observed.0, rendezvous_ms, observed.1.elapsed()) {
                    DeferredFelPeerFailure::ViewerMoved
                } else {
                    DeferredFelPeerFailure::RunwayLate
                },
            );
        }
        let cancellation_key = crate::media_sessions::bounded_adaptive_digest(&prepared.claim.key)?;
        let duration_ms = prepared
            .preview
            .duration_ms
            .ok_or("the worker has no bound VOD duration")?;
        Ok((request, cancellation_key, duration_ms))
    }
    .await;
    let (request, cancellation_key, duration_ms) = match ready {
        Ok(ready) => ready,
        Err(error) => {
            super::create::cancel_deferred_fel_origin(state, &prepared).await;
            return Err(error);
        }
    };
    let ids = super::preparation::StagedSuccessorIds {
        incarnation_id: prepared.claim.key.route_incarnation_id.to_string(),
        session_id: prepared.claim.key.session_id.to_string(),
    };
    let deferred = super::preparation::DeferredFelStage {
        recipe_json: prepared.selected_recipe_json.clone(),
        request_fingerprint: prepared.claim.binding.request_fingerprint.clone(),
        desired_revision: prepared.claim.binding.expected_desired_revision,
        cancellation_key,
        duration_ms,
        owner_epoch: prepared.claim.key.owner_epoch,
        prepared,
        deadline,
    };
    let outcome = super::preparation::stage_prepared_successor_with_delivery_as(
        state,
        &intent.session_id,
        route,
        predecessor,
        &request,
        Some(source),
        owner,
        super::preparation::PreparationPurpose::SelectionChange,
        super::preparation::AcceptedAsk {
            prepared_proof: None,
            film_time_ms: requested_ms,
            desired_digest: None,
            planning_cancellation: Some(pending.cancellation_token()),
            planning_registration: Some(pending.registration()),
            quality_intent: None,
            platform: None,
        },
        true,
        ids,
        Some(super::preparation::StagedProcessingDelivery {
            dolby_vision_profile: Some(8),
            fel: Some(true),
            may_wait_for_private_runway: false,
            viewer: None,
        }),
        Some(&deferred),
    )
    .await;
    if outcome != super::preparation::PreparationStageOutcome::Staged {
        super::create::cancel_deferred_fel_origin(state, &deferred.prepared).await;
    }
    Ok(outcome)
}

/// Skip reason when a parked incumbent's published runway (or a seek past it)
/// ended the claim before the processed successor was staged.
pub(in crate::http) const INCUMBENT_RUNWAY_SPENT: &str =
    "the incumbent's published runway no longer covers a processed upgrade hand-back";

/// When an admission is asked: before the GPU trial, or after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::http) enum AdmissionStage {
    BeforeTrial,
    AfterTrial,
}

/// Whether an admission rested on evidence it actually read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::http) enum Admission {
    /// Every evidence read answered and none refused the recipe.
    Proven,
    /// Before the trial, the link memory could not be read in time. Nothing
    /// refused the recipe, so the trial may run, but the check after it is
    /// the admission and must not be skipped.
    Unproven,
}

/// How one link-memory read bears on a processed recipe at one stage.
pub(in crate::http) fn link_admission(
    evidence: super::link_receipts::ProcessedLinkEvidence,
    stage: AdmissionStage,
) -> Result<Admission, String> {
    use super::link_receipts::ProcessedLinkEvidence as Evidence;
    match (evidence, stage) {
        (Evidence::Admissible, _) => Ok(Admission::Proven),
        (Evidence::Negative, _) => Err(
            "this network's link memory holds an active negative for the processed recipe".into(),
        ),
        (Evidence::Unavailable, AdmissionStage::BeforeTrial) => Ok(Admission::Unproven),
        (Evidence::Unavailable, AdmissionStage::AfterTrial) => Err(
            "this network's link memory for the processed recipe could not be read before its deadline"
                .into(),
        ),
    }
}

/// A missed read cannot authorize a switch. Only a fresh attempt can
/// establish that the same viewer still owns an admissible recipe.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::http) enum AdmissionFailure {
    RecoveryDeadline(String),
    Refused(String),
}

impl AdmissionFailure {
    fn finish(self, run: &UpgradeRun) -> &'static str {
        match self {
            Self::RecoveryDeadline(reason) => {
                tracing::info!(target: "plurxd::http::hls", %reason,
                    "processed upgrade awaits a fresh recovery check");
                STORE_UNAVAILABLE
            }
            Self::Refused(reason) => {
                tracing::warn!(target: "plurxd::http::hls", session = %run.session_id, %reason,
                    "processed upgrade not admitted; the ordinary session keeps playing");
                run.skipped(&reason);
                "admission_refused"
            }
        }
    }
}

impl From<String> for AdmissionFailure {
    fn from(reason: String) -> Self {
        Self::Refused(reason)
    }
}

/// How one recovery-memory read bears on a processed recipe at one stage.
pub(in crate::http) fn recovery_admission(
    evidence: super::candidate_recovery::ProcessedRecoveryEvidence,
    stage: AdmissionStage,
) -> Result<Admission, AdmissionFailure> {
    use super::candidate_recovery::ProcessedRecoveryEvidence as Evidence;
    match (evidence, stage) {
        (Evidence::Admissible, _) => Ok(Admission::Proven),
        (Evidence::Rejected, _) => Err(AdmissionFailure::Refused(
            "this playback's recovery evidence rejects the processed recipe".into(),
        )),
        (Evidence::Unavailable(reason), AdmissionStage::BeforeTrial) => {
            crate::playback_control::record_processed_recovery_unavailable(reason, false);
            Ok(Admission::Unproven)
        }
        (Evidence::Unavailable(reason), AdmissionStage::AfterTrial) => {
            crate::playback_control::record_processed_recovery_unavailable(reason, true);
            let cut = if reason.is_deadline() {
                " before its deadline"
            } else {
                ""
            };
            let detail = format!(
                "this playback's recovery evidence for the processed recipe could not be read{cut} ({})",
                reason.label()
            );
            Err(if reason.is_deadline() {
                AdmissionFailure::RecoveryDeadline(detail)
            } else {
                AdmissionFailure::Refused(detail)
            })
        }
    }
}

/// Whether the recipe a trial froze still needs the admission after the
/// trial. Only a recipe exactly the one admitted on evidence before the trial
/// (same digest, same bitrate) is spared it; an unproven pre-trial admission
/// never is.
pub(in crate::http) fn post_trial_admission_needed(
    proven_before: bool,
    projected: Option<&plurx_core::playback::candidate::QualityCandidate>,
    candidate: &plurx_core::playback::candidate::QualityCandidate,
) -> bool {
    !(proven_before
        && projected.is_some_and(|projected| {
            projected.recipe_digest == candidate.recipe_digest
                && projected.average_bps == candidate.average_bps
                && projected.peak_bps == candidate.peak_bps
        }))
}

/// The admission the in-create qualification applied to a processed
/// candidate, against the session it now upgrades: this playback's recovery
/// evidence, and for Auto the link evidence for its bitrate.
///
/// Before the trial only an exact negative refuses: a read that misses its
/// deadline is not a verdict about the recipe, and refusing on it skipped the
/// upgrade for the whole playback whenever the store was slow right after the
/// first frame. After the trial an unreadable link memory still refuses,
/// because that reserved read is the last word before a grant.
async fn admit_processed_candidate(
    state: &AppState,
    intent: &UpgradeIntent,
    source: &plurx_core::domain::MediaFile,
    route: &MediaSessionRoute,
    candidate: &plurx_core::playback::candidate::QualityCandidate,
    stage: AdmissionStage,
) -> Result<Admission, AdmissionFailure> {
    let advisory = crate::media_pool::create_stage_deadline(std::time::Duration::from_millis(500));
    let network = intent.network.as_ref();
    // Recovery memory is keyed by the viewer's network identity. Without one
    // there is no memory to consult, and the in-create qualification of a
    // fresh start did not consult one either.
    let recovery = if network.is_none() {
        super::candidate_recovery::ProcessedRecoveryEvidence::Admissible
    } else {
        super::candidate_recovery::processed_candidate_recovery_evidence(
            state,
            network,
            source,
            &intent.playback_id,
            candidate,
            Some(route),
            advisory,
        )
        .await
    };
    let recovered = recovery_admission(recovery, stage)?;
    if !intent.auto_policy {
        return Ok(recovered);
    }
    let evidence = super::link_receipts::processed_candidate_link_evidence(
        state, network, source, candidate, advisory,
    )
    .await;
    let admission = match (recovered, link_admission(evidence, stage)?) {
        (Admission::Proven, Admission::Proven) => Admission::Proven,
        _ => Admission::Unproven,
    };
    let mut admitted = vec![candidate.clone()];
    admitted = super::link_receipts::link_starved_catalog(
        intent.network_prior.as_ref(),
        admitted,
        unix_ms(),
    );
    if let Some(receipt) = intent.incumbent_receipt.as_deref() {
        admitted = super::link_receipts::positive_catalog(
            state,
            network,
            source,
            Some(receipt),
            Some(&intent.playback_id),
            admitted,
            None,
            advisory,
        )
        .await;
    }
    // Production is not part of this: before the trial the recipe is not
    // producing, so a description of it from an earlier trial has no current
    // proof, and the trial is what proves it (checked on the frozen recipe
    // after the trial, whatever this admission found).
    if super::create::processed_candidate_kept(&admitted, candidate).is_some() {
        Ok(admission)
    } else {
        Err(AdmissionFailure::Refused("Auto's link evidence for this playback does not admit the processed candidate's bitrate".into()))
    }
}

/// The recipe the trial froze is only staged when the trial proved it
/// sustains production: [`QualityCandidate::playable`] on the trial's own
/// candidate, which carries the trial's production proof.
fn trial_proved_production(
    candidate: &plurx_core::playback::candidate::QualityCandidate,
) -> Result<(), &'static str> {
    if candidate.playable() {
        Ok(())
    } else {
        Err("the processed trial did not prove the recipe sustains realtime production")
    }
}

#[cfg(test)]
#[path = "processed_upgrade_tests.rs"]
pub(in crate::http) mod tests;
