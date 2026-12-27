//! Make-before-break successors for Plex HLS sessions
//! (docs/features/PLEX-SOURCE-CONNECTOR-PLAYBACK.md §5.2, T3b-3c).
//!
//! The wire is Cinema's shared successor wire
//! (`http/shared_receiver_successor.rs`): the same trigger promise, the same
//! `staging`/`offered`/`none` answers with a `Prepare` action, the same
//! acknowledgements and exact replay. Clients already speak it.
//!
//! A successor is an ordinary second Plex session for the same viewer and
//! player, started through the same internal Start as any Plex Start. What
//! makes it *prepared* is local: until the client commits, it supersedes
//! nothing, reports only paused timelines at its predecessor's position, is
//! no activity for the idle clock, and is withdrawn (route reason
//! `replaced`) when its predecessor ends, when a newer ask replaces it, on an
//! `aborted`/`failed` acknowledgement, or at its deadline. A commit makes it
//! an ordinary session and ends the predecessor as `superseded`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use plurx_core::sharing_file_locators::FileLocatorReference;
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::http::shared_receiver_playback::successor::{
    accepts_shared_successor, successor_request, AckPlan, AckReplay, AckReplies,
};
use crate::playback_control::{
    AcknowledgementState, ClientSelection, ControlAction, ControlRequestV1, ControlResponseV1,
    SubtitleMode,
};
use crate::state::AppState;

use super::{launch, EndPhase, Kind, Launch, PlexReader, PlexSession};

/// How long an offered successor waits for the client's commit before it is
/// withdrawn (playback §5.1, A-17288344).
pub(crate) const SUCCESSOR_DEADLINE: Duration = Duration::from_secs(60);

/// What a Plex Start can change: the quality, the audio track and the
/// burned subtitle track. A native subtitle asks for a track too (and the
/// Plex Start refuses it, A-D71FE0BC); an overlay is the client's own.
pub(crate) fn plex_digest(selection: &ClientSelection) -> String {
    let burned = match selection.subtitle.mode {
        SubtitleMode::Burn | SubtitleMode::Native => selection.subtitle.track,
        SubtitleMode::Off | SubtitleMode::Overlay => None,
    };
    let ask = serde_json::json!({
        "quality": selection.quality,
        "audio": selection.audio_track,
        "burn": burned,
    });
    hex::encode(
        Sha256::new()
            .chain_update(b"plurx.plex.successor-digest.v1\0")
            .chain_update(ask.to_string().as_bytes())
            .finalize(),
    )
}

/// Directed-change bookkeeping on the session the client is watching.
#[derive(Default)]
pub(crate) struct Handoff {
    /// The ask this session itself delivers: its first accepted exchange's
    /// (Local's and Cinema's rule), or the ask a successor was staged for.
    own_digest: Option<String>,
    /// The ask last dispatched, so a refused one is dispatched only once.
    /// Cleared when its successor is withdrawn because the client left it or
    /// aborted it, so a renewed ask stages again.
    dispatched_digest: Option<String>,
    /// The latest `dual_player_preparation` the client declared.
    dual_player: bool,
    /// The one prepared successor slot.
    slot: Option<Slot>,
    /// A withdrawn successor that has not settled yet: its row still names
    /// this session, so a newer ask waits for it (the budget admits one
    /// successor per predecessor).
    withdrawing: Option<Arc<PlexSession>>,
    /// A withdrawn slot whose successor was still being started.
    withdrawn_launch: Option<Uuid>,
    /// Exact answers to this session's acknowledgement exchanges.
    replies: AckReplies,
}

struct Slot {
    id: Uuid,
    digest: String,
    deadline: Instant,
    /// Set once the successor is registered; published once it serves.
    successor: Option<Arc<PlexSession>>,
    /// The budget, Plex's decision or the Start refused it.
    refused: bool,
    /// Minted by the first exchange that offers this successor and reused
    /// by every later offer, so an acknowledgement names this exact staging.
    action_id: Option<String>,
    committed: bool,
}

impl Slot {
    fn live(&self) -> bool {
        !self.refused
            && self
                .successor
                .as_ref()
                .is_none_or(|successor| !successor.ending.is_cancelled())
    }

    /// The registered successor once its Start is published.
    fn published(&self) -> Option<Arc<PlexSession>> {
        self.successor
            .as_ref()
            .filter(|successor| successor.served().is_some() && !successor.ending.is_cancelled())
            .cloned()
    }
}

impl Handoff {
    /// A successor's bookkeeping: its own digest is the ask it was staged
    /// for, so a changed selection on its first exchange stages again.
    pub(super) fn staged_for(digest: String) -> Self {
        Self {
            own_digest: Some(digest),
            ..Self::default()
        }
    }

    /// Take an uncommitted slot out, remembering what still has to settle
    /// before a newer ask may stage.
    fn withdraw(&mut self) -> Option<Arc<PlexSession>> {
        if !self.slot.as_ref().is_some_and(|slot| !slot.committed) {
            return None;
        }
        let slot = self.slot.take()?;
        match slot.successor {
            Some(successor) => {
                self.withdrawing = Some(Arc::clone(&successor));
                Some(successor)
            }
            None => {
                self.withdrawn_launch = Some(slot.id);
                None
            }
        }
    }
}

impl PlexSession {
    fn handoff(&self) -> std::sync::MutexGuard<'_, Handoff> {
        self.handoff.lock().expect("plex handoff")
    }

    /// A prepared successor the client has not committed to.
    pub(crate) fn awaiting_commit(&self) -> bool {
        self.live
            .lock()
            .expect("plex session")
            .prepared
            .as_ref()
            .is_some_and(|prepared| !prepared.committed)
    }

    /// An uncommitted successor at or past its deadline at `now`.
    pub(crate) fn prepared_expired(&self, now: Instant) -> bool {
        self.live
            .lock()
            .expect("plex session")
            .prepared
            .as_ref()
            .is_some_and(|prepared| !prepared.committed && now >= prepared.deadline)
    }

    /// `Some` on an uncommitted successor: its predecessor, if still held.
    pub(super) fn uncommitted_predecessor(&self) -> Option<Option<Arc<PlexSession>>> {
        let live = self.live.lock().expect("plex session");
        let prepared = live
            .prepared
            .as_ref()
            .filter(|prepared| !prepared.committed)?;
        Some(prepared.predecessor.upgrade())
    }

    fn settled(&self) -> bool {
        *self.phase.borrow() >= EndPhase::Settled
    }

    /// The acknowledgement answers this session retained, as it leaves the
    /// registry.
    pub(super) fn take_replies(&self) -> AckReplies {
        std::mem::take(&mut self.handoff().replies)
    }

    /// This session is ending: an uncommitted successor ends with it.
    pub(super) fn withdraw_successor(&self) {
        let withdrawn = self.handoff().withdraw();
        if let Some(successor) = withdrawn {
            successor.request_end("replaced");
        }
    }

    /// A successor started for `slot` is registered. `false` when the slot
    /// was withdrawn meanwhile: the successor then ends without publishing.
    pub(super) fn attach_successor(&self, slot: Uuid, successor: &Arc<PlexSession>) -> bool {
        let mut handoff = self.handoff();
        if handoff.withdrawn_launch == Some(slot) {
            handoff.withdrawn_launch = None;
            handoff.withdrawing = Some(Arc::clone(successor));
            return false;
        }
        match handoff.slot.as_mut() {
            Some(current) if current.id == slot && current.successor.is_none() => {
                if self.ending.is_cancelled() {
                    return false;
                }
                current.successor = Some(Arc::clone(successor));
                true
            }
            _ => false,
        }
    }

    /// A successor that could not be started or published: its ask is
    /// answered `none` and never dispatched again.
    fn successor_refused(&self, slot: Uuid) {
        let mut handoff = self.handoff();
        if handoff.withdrawn_launch == Some(slot) {
            handoff.withdrawn_launch = None;
        }
        if let Some(current) = handoff.slot.as_mut().filter(|current| current.id == slot) {
            current.refused = true;
        }
    }

    /// Record the ask of one accepted exchange and decide whether it
    /// dispatches a successor. Returns the digest to stage.
    ///
    /// The rule is Cinema's (`observe_ask`): the first exchange records the
    /// ask the session was created for; a different ask dispatches once; an
    /// ask arriving while the slot is busy stays undispatched and the first
    /// exchange after the slot frees picks it up. A staged successor for an
    /// ask the client has since left is withdrawn.
    pub(crate) fn observe_ask(&self, request: &ControlRequestV1, enabled: bool) -> Option<String> {
        // An uncommitted successor is not what the viewer watches: it stages
        // nothing of its own until the client commits to it.
        if self.awaiting_commit() {
            return None;
        }
        let digest = plex_digest(&request.selection);
        let (stage, withdrawn) = {
            let mut handoff = self.handoff();
            if let Some(capabilities) = request.capabilities.as_ref() {
                handoff.dual_player = capabilities.dual_player_preparation;
            }
            if handoff
                .slot
                .as_ref()
                .is_some_and(|slot| !slot.committed && !slot.live())
            {
                handoff.slot = None;
            }
            if handoff
                .withdrawing
                .as_ref()
                .is_some_and(|successor| successor.settled())
            {
                handoff.withdrawing = None;
            }
            let withdrawn = if handoff
                .slot
                .as_ref()
                .is_some_and(|slot| !slot.committed && slot.digest != digest)
            {
                handoff.dispatched_digest = None;
                handoff.withdraw()
            } else {
                None
            };
            if handoff.own_digest.is_none() {
                handoff.own_digest = Some(digest.clone());
            }
            let stage = handoff.own_digest.as_deref() != Some(digest.as_str())
                && handoff.dispatched_digest.as_deref() != Some(digest.as_str())
                && handoff.slot.is_none()
                && handoff.withdrawing.is_none()
                && handoff.withdrawn_launch.is_none()
                && handoff.dual_player
                && enabled
                && accepts_shared_successor(request);
            if stage {
                handoff.dispatched_digest = Some(digest.clone());
            }
            (stage.then_some(digest), withdrawn)
        };
        if let Some(successor) = withdrawn {
            successor.request_end("replaced");
        }
        stage
    }

    /// Start the successor for a dispatched ask. A selection a Plex Start
    /// cannot carry stages nothing (the answer is `none`); otherwise the slot
    /// is taken at once (`staging`) and the Start runs in the background.
    ///
    /// The successor proves its authority afresh for `login_hash`, the
    /// login the triggering control request presented, or the predecessor's
    /// own login when it presented none (playback §5.2 "Start").
    pub(crate) fn stage_successor(
        self: &Arc<Self>,
        state: &AppState,
        request: &ControlRequestV1,
        login_hash: Option<String>,
        digest: String,
        now: Instant,
    ) {
        // Anchored at 0: a Plex session always starts at zero.
        let Some(request_json) = successor_request(
            &self.intent.recipe.request_json,
            &request.selection,
            0,
            Uuid::new_v4(),
            false,
        ) else {
            return;
        };
        let slot = Uuid::new_v4();
        let deadline = now + SUCCESSOR_DEADLINE;
        {
            let mut handoff = self.handoff();
            if handoff.dispatched_digest.as_deref() != Some(digest.as_str())
                || handoff.slot.is_some()
                || self.ending.is_cancelled()
            {
                return;
            }
            handoff.slot = Some(Slot {
                id: slot,
                digest: digest.clone(),
                deadline,
                successor: None,
                refused: false,
                action_id: None,
                committed: false,
            });
        }
        let state = state.clone();
        let predecessor = Arc::clone(self);
        let login_hash = login_hash.unwrap_or_else(|| self.intent.login_hash.clone());
        tokio::spawn(async move {
            if let Err(reason) = predecessor
                .begin_successor(&state, slot, deadline, digest, request_json, login_hash)
                .await
            {
                tracing::info!(target: "plurx::sharing", incarnation = %predecessor.incarnation,
                    reason, "Plex successor not started; the client reopens");
                predecessor.successor_refused(slot);
            }
        });
    }

    /// The successor's Start through the internal Plex Start path: the
    /// import read afresh, the predecessor's admitted viewer, the same file
    /// and player.
    async fn begin_successor(
        self: &Arc<Self>,
        state: &AppState,
        slot: Uuid,
        deadline: Instant,
        digest: String,
        request_json: String,
        login_hash: String,
    ) -> Result<(), &'static str> {
        let import = state
            .store
            .sharing_import(self.import_id)
            .await
            .ok()
            .flatten()
            .filter(|import| {
                import.summary.state == "active"
                    && import.summary.kind == plurx_core::sharing::ImportKind::Plex
            })
            .ok_or("plex_import_unavailable")?;
        let recipe = &self.intent.recipe;
        let scope = crate::http::shared_receiver_ingress::receiver_scope(
            &import,
            &recipe.reference.library_id,
        )
        .ok_or("plex_import_unavailable")?;
        let reader = PlexReader::open(&state.sharing.plex, &state.sharing.key, state, &import)
            .await
            .map_err(|_| "plex_server_unavailable")?;
        // The successor plays as its predecessor (D3): its activation SQL
        // requires that account's link to still be the one recorded, so an
        // unlink or a re-link refuses it, and no other account is chosen.
        let request: Value = serde_json::from_str(&request_json).map_err(|_| "invalid_request")?;
        let field = |name: &str| {
            request
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or("invalid_request")
        };
        let request_id = field("request_id")?;
        let playback_id = field("playback_id")?;
        launch(
            state,
            Launch {
                user_id: self.user_id(),
                login_hash,
                import,
                scope,
                reference: FileLocatorReference {
                    item: recipe.reference.clone(),
                    lifecycle_generation: recipe.lifecycle_generation,
                    file_id: recipe.file_id.clone(),
                    revision: recipe.file_revision.clone(),
                },
                request,
                request_id,
                playback_id,
                viewer: self.viewer,
                viewer_admin: self.account.viewer_admin,
                reader,
                kind: Kind::Successor {
                    predecessor: Arc::clone(self),
                    slot,
                    deadline,
                    digest,
                },
            },
        )
        .await
        .map(|_| ())
        .map_err(|_| "plex_successor_refused")
    }

    /// The preparation answer for a client that accepts the shared
    /// successor: `offered` restates a `Prepare` naming only the successor's
    /// session, playlist and control bootstrap; `staging` is a successor for
    /// this exact ask that has not published yet; anything else is `none`,
    /// and the client reopens.
    pub(crate) fn compose_preparation(
        &self,
        response: &mut ControlResponseV1,
        request: &ControlRequestV1,
        now: Instant,
    ) {
        if !accepts_shared_successor(request) {
            return;
        }
        let digest = plex_digest(&request.selection);
        let mut handoff = self.handoff();
        let slot = handoff
            .slot
            .as_mut()
            .filter(|slot| !slot.committed && slot.digest == digest && slot.deadline > now);
        let answer = match slot {
            None => "none",
            Some(slot) if !slot.live() => "none",
            Some(slot) => match slot.published() {
                None => "staging",
                Some(_) if !matches!(response.action, ControlAction::None) => "staging",
                Some(successor) => {
                    let action_id = slot
                        .action_id
                        .get_or_insert_with(|| Uuid::new_v4().to_string())
                        .clone();
                    match successor.hls() {
                        Some(served) => {
                            response.action = ControlAction::Prepare {
                                enhancement: None,
                                delivered_dolby_vision_profile: None,
                                delivered_hdr10plus: served.start.delivered_hdr10plus,
                                processed_transition: None,
                                action_id,
                                session_id: served.start.session_id.clone(),
                                playlist_url: served.start.playlist_url.clone(),
                                control: served.start.control.clone().map(Box::new),
                                media_origin_ms: served.start.media_origin_ms.unwrap_or(0),
                                effective_selection: Box::new(served.effective.clone()),
                                // From this slot's own deadline, for this
                                // answer only (the slot is live, so it is
                                // positive). A kept answer drops it.
                                expires_in_ms: u64::try_from(
                                    slot.deadline.saturating_duration_since(now).as_millis(),
                                )
                                .ok(),
                            };
                            "offered"
                        }
                        None => "staging",
                    }
                }
            },
        };
        response.delivery.preparation = Some(answer.to_owned());
    }

    /// Decide an acknowledgement against the current slot. `Err` is a stale
    /// acknowledgement, refused exactly: an action id this slot never
    /// offered, a late one past the deadline (which withdraws the
    /// successor), or a commit whose ask, timeline origin or successor no
    /// longer matches the offer.
    pub(crate) fn plan_acknowledgement(
        &self,
        request: &ControlRequestV1,
        now: Instant,
    ) -> Result<AckPlan, ()> {
        let ack = request.acknowledgement.as_ref().ok_or(())?;
        let (plan, expired) = {
            let mut handoff = self.handoff();
            let Some(slot) = handoff.slot.as_ref().filter(|slot| {
                !slot.committed && slot.action_id.as_deref() == Some(ack.action_id.as_str())
            }) else {
                return Err(());
            };
            if now >= slot.deadline {
                (Err(()), handoff.withdraw())
            } else {
                let plan = match ack.state {
                    AcknowledgementState::Committed => {
                        if slot.published().is_some()
                            && ack.committed_media_origin_ms == Some(0)
                            && plex_digest(&request.selection) == slot.digest
                        {
                            Ok(AckPlan::Commit(ack.action_id.clone()))
                        } else {
                            Err(())
                        }
                    }
                    AcknowledgementState::Failed | AcknowledgementState::Aborted => {
                        Ok(AckPlan::Abort(ack.action_id.clone()))
                    }
                    AcknowledgementState::MetadataReady
                    | AcknowledgementState::BufferReady
                    | AcknowledgementState::Switched => Ok(AckPlan::Report),
                };
                (plan, None)
            }
        };
        if let Some(successor) = expired {
            successor.request_end("replaced");
        }
        plan
    }

    /// The commit: the successor becomes an ordinary session at once (its
    /// idle clock starts). The caller ends this session as `superseded`
    /// once the commit answer is retained. `false` when the slot no longer
    /// holds that published successor.
    pub(crate) fn commit_successor(&self, action_id: &str) -> bool {
        let successor = {
            let mut handoff = self.handoff();
            let Some(slot) = handoff
                .slot
                .as_mut()
                .filter(|slot| !slot.committed && slot.action_id.as_deref() == Some(action_id))
            else {
                return false;
            };
            let Some(successor) = slot.published() else {
                return false;
            };
            slot.committed = true;
            successor
        };
        // The committed successor is what the viewer watches: it starts
        // from where the viewer last was (playback §6 "T4a"), unless it
        // already heard a newer report of its own.
        // Its watched state too (T4d): the playback's last End scrobbles,
        // after its own stopped timeline, never this one at the commit. The
        // baseline is the playback's, from the first Start (T6 consult A).
        let (seed, watched, baseline) = {
            let mut live = self.live.lock().expect("plex session");
            live.handed_over = true;
            (
                live.reported,
                std::mem::take(&mut live.watched),
                live.baseline,
            )
        };
        let mut live = successor.live.lock().expect("plex session");
        live.watched |= watched;
        live.baseline = baseline;
        if let Some(prepared) = live.prepared.as_mut() {
            prepared.committed = true;
        }
        // The successor's own first-fetch seed never outranks what the
        // viewer reported (the commit exchange itself is a report); only a
        // newer report of its own does.
        if let Some(seed) = seed {
            if live
                .reported
                .is_none_or(|own| own.seeded || own.at < seed.at)
            {
                live.reported = Some(seed);
            }
        }
        live.last_activity = Instant::now();
        true
    }

    /// Withdraw the uncommitted successor named by `action_id`; a renewed
    /// ask stages again once it has settled.
    pub(crate) fn abort_successor(&self, action_id: &str) -> bool {
        let withdrawn =
            {
                let mut handoff = self.handoff();
                if !handoff.slot.as_ref().is_some_and(|slot| {
                    !slot.committed && slot.action_id.as_deref() == Some(action_id)
                }) {
                    return false;
                }
                handoff.dispatched_digest = None;
                handoff.withdraw()
            };
        if let Some(successor) = withdrawn {
            successor.request_end("replaced");
        }
        true
    }

    /// The exact earlier answer to this acknowledgement exchange, if any.
    pub(crate) fn acknowledgement_replay(&self, request: &ControlRequestV1) -> Option<AckReplay> {
        self.handoff().replies.replay(request)
    }

    /// Retain the exact bytes answered to an acknowledgement exchange.
    pub(crate) fn retain_acknowledgement_reply(&self, request: &ControlRequestV1, body: &[u8]) {
        self.handoff().replies.retain(request, body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback_control::{CodecPolicy, DynamicRangePolicy, QualitySelection};

    fn selection(
        quality: QualitySelection,
        mode: SubtitleMode,
        track: Option<i64>,
    ) -> ClientSelection {
        ClientSelection {
            quality,
            audio_track: Some(1),
            subtitle: crate::playback_control::SubtitleSelection { mode, track },
            audio_offset_ms: 0,
            codec: CodecPolicy::Auto,
            dynamic_range: DynamicRangePolicy::Auto,
        }
    }

    #[test]
    fn the_plex_digest_covers_what_a_plex_start_can_change() {
        let base = selection(
            QualitySelection::Manual { height: 720 },
            SubtitleMode::Off,
            None,
        );
        let digest = plex_digest(&base);
        assert_eq!(digest.len(), 64);
        assert_eq!(digest, plex_digest(&base.clone()));
        // Quality, audio and a burned track change it.
        assert_ne!(
            digest,
            plex_digest(&selection(
                QualitySelection::Manual { height: 480 },
                SubtitleMode::Off,
                None
            ))
        );
        let mut audio = base.clone();
        audio.audio_track = Some(2);
        assert_ne!(digest, plex_digest(&audio));
        assert_ne!(
            digest,
            plex_digest(&selection(
                QualitySelection::Manual { height: 720 },
                SubtitleMode::Burn,
                Some(0)
            ))
        );
        // What Plex never sees does not: an overlay, the audio offset, the
        // codec and grade policies.
        assert_eq!(
            digest,
            plex_digest(&selection(
                QualitySelection::Manual { height: 720 },
                SubtitleMode::Overlay,
                Some(0)
            ))
        );
        let mut offset = base.clone();
        offset.audio_offset_ms = 250;
        offset.codec = CodecPolicy::H264;
        offset.dynamic_range = DynamicRangePolicy::Sdr;
        assert_eq!(digest, plex_digest(&offset));
    }
}
