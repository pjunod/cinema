use super::shared::AttachmentPurpose;
use super::vod_serve_serve::QualityReservationCommit;
use super::*;
use plurx_core::playback::continuous_quality::{
    QualityAttachment, QualityLedger, QualityOperation, QualityPreparationBinding, QualityState,
    QualityTransitionError, QualityTransitionReceipt, QualityTransitionRequest,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QualityScheduleRequest {
    pub version: u8,
    pub generation: String,
    pub control_epoch: u64,
    pub attachment: QualityAttachment,
    pub transition: Option<QualityTransitionRequest>,
    pub frontier: Option<QualityAppendFrontier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<QualityReadyWindow>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QualityAppendFrontier {
    pub timescale: u32,
    pub through_tick: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QualityReadyWindow {
    pub transaction_id: String,
    pub frontier: QualityAppendFrontier,
}
impl QualityAppendFrontier {
    fn valid(&self) -> bool {
        (1..=1_000_000).contains(&self.timescale) && self.through_tick <= 9_007_199_254_740_991
    }
}

impl QualityScheduleRequest {
    pub(crate) fn valid(&self) -> bool {
        self.version == 1
            && uuid::Uuid::parse_str(&self.generation).is_ok()
            && (1..=9_007_199_254_740_991).contains(&self.control_epoch)
            && self.attachment.valid()
            && self.transition.as_ref().is_none_or(|request| {
                request.valid()
                    && request.generation == self.generation
                    && request.control_epoch == self.control_epoch
                    && request.attachment == self.attachment
            })
            && match self.transition.as_ref().map(|request| &request.operation) {
                Some(QualityOperation::Prepare { .. }) => self
                    .frontier
                    .as_ref()
                    .is_some_and(|frontier| frontier.valid()),
                _ => self.frontier.is_none(),
            }
            && self.window.as_ref().is_none_or(|window| {
                self.transition.is_none()
                    && self.frontier.is_none()
                    && uuid::Uuid::parse_str(&window.transaction_id).is_ok()
                    && window.frontier.valid()
            })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QualityScheduleResponse {
    pub version: u8,
    pub generation: String,
    pub control_epoch: u64,
    pub attachment: QualityAttachment,
    pub revision: i64,
    /// A durable End fence permits reconciliation of a lost reservation ack.
    /// Omit on active replies to preserve the earlier additive v1 wire shape.
    #[serde(default, skip_serializing_if = "quality_flag_is_false")]
    pub terminal: bool,
    // A replay returns the original acknowledgement, separately from facts
    // that the owner has learned since that command was accepted.
    pub receipt: Option<QualityTransitionReceipt>,
    pub ledger: QualityLedger,
}
fn quality_flag_is_false(value: &bool) -> bool {
    !*value
}

impl QualityScheduleResponse {
    pub(crate) fn valid_for(&self, request: &QualityScheduleRequest) -> bool {
        self.version == 1
            && (!self.terminal
                || (request.window.is_none()
                    && request.frontier.is_none()
                    && request.transition.as_ref().is_none_or(|transition| {
                        !matches!(
                            transition.operation,
                            QualityOperation::Prepare { .. } | QualityOperation::Scheduled { .. }
                        )
                    })))
            && self.generation == request.generation
            && self.control_epoch == request.control_epoch
            && self.attachment == request.attachment
            && self.revision > 0
            && self.ledger.valid()
            && self.ledger.generation == self.generation
            && self.ledger.control_epoch == self.control_epoch
            && self.ledger.attachment == self.attachment
            && match (&self.receipt, &request.transition) {
                (Some(receipt), Some(transition)) => receipt.valid_for(transition),
                (None, None) => true,
                _ => false,
            }
    }
}

/// How a controlled-video admission may spend its deadline, and for whom.
#[derive(Clone, Copy)]
enum ControlledAdmission {
    /// An explicit media request: queue for its build gates and capacity.
    Wait,
    /// Optional work beside another response: one atomic attempt only.
    Once,
    /// `/control`'s accepted companion sequence: one attempt, and only while
    /// that sequence is still current.
    Control(u64),
}

impl VodServe {
    /// Reacquire only the selected controlled video plus its existing AAC
    /// credit. Every await remains inside the intent's original deadline.
    pub(super) async fn admit_controlled_video_before(
        &self,
        session_id: &str,
        rendition_id: &str,
        frontier_ms: i64,
        deadline: Instant,
    ) -> Result<(), String> {
        self.admit_controlled_video_with(
            session_id,
            rendition_id,
            frontier_ms,
            deadline,
            ControlledAdmission::Wait,
        )
        .await
    }

    /// Optional controlled-video work beside another response (the
    /// first-frame companion release in a quality-schedule acknowledgement):
    /// one atomic attempt that never queues for a build gate or capacity, so
    /// it cannot hold the acknowledgement that carries it.
    pub(super) async fn try_admit_controlled_video_before(
        &self,
        session_id: &str,
        rendition_id: &str,
        frontier_ms: i64,
        deadline: Instant,
    ) -> Result<(), String> {
        self.admit_controlled_video_with(
            session_id,
            rendition_id,
            frontier_ms,
            deadline,
            ControlledAdmission::Once,
        )
        .await
    }

    /// Install a parked child's incarnation and attach its reader. Returns
    /// false when `rendition_key` names no parked child (already installed).
    ///
    /// Order: the incarnation is built or joined under its build gate (held by
    /// the attachment), then the parent's lifecycle and incarnation fence are
    /// checked, then the reader is reserved from the new rendition's own lease
    /// and inserted under the session registry, as create attaches children.
    /// The reader carries the parent's accepted control, so later control and
    /// admission treat it exactly like a child attached at create. A refused
    /// build leaves the child parked and returns its typed refusal.
    async fn install_parked_child(
        &self,
        session_id: &str,
        rendition_key: &str,
        control_sequence: Option<u64>,
        wait_for_capacity: bool,
    ) -> Result<bool, String> {
        let (lifecycle, incarnation, parked, file, parent_anchor) = {
            let sessions = self.shared.sessions.lock().await;
            let session = sessions
                .get(session_id)
                .ok_or("controlled parent disappeared")?;
            if session.tombstone.is_some() {
                return Err("controlled parent ended".into());
            }
            let Some(parked) = session
                .parked_children
                .iter()
                .find(|child| child.rendition_key == rendition_key)
            else {
                return Ok(false);
            };
            // The parent's accepted playback anchor, in milliseconds.
            let parent_anchor = match session.live_rendition() {
                Some(root) => {
                    let readers = root.readers.lock().await;
                    readers
                        .get(session_id)
                        .map(|reader| (reader.control_sequence, reader.frontier))
                        .and_then(|(sequence, frontier)| {
                            let entry = root.plan.entry(frontier)?;
                            let ms = (u128::from(entry.start_ticks) * 1000
                                / u128::from(root.plan.timescale.max(1)))
                            .min(i64::MAX as u128) as i64;
                            Some((sequence, ms))
                        })
                }
                None => None,
            };
            (
                Arc::clone(&session.lifecycle),
                Arc::clone(&session.incarnation),
                (
                    parked.request.clone(),
                    Arc::clone(&parked.encoding),
                    parked.settings.clone(),
                    parked.viewer.clone(),
                    parked.admission_priority,
                ),
                Arc::clone(&session.file),
                parent_anchor,
            )
        };
        let (request, encoding, settings, viewer, admission_priority) = parked;
        let purpose = if wait_for_capacity {
            AttachmentPurpose::Playback
        } else {
            AttachmentPurpose::ControlledOnce
        };
        let attachment = self
            .resolve_rendition_for_purpose(
                &mut VodRecipeRequest {
                    split_soundtracks: Vec::new(),
                    admission_priority,
                    root_admission: None,
                    measured_candidate: None,
                    retained_capture: RetainedOutputCapture::New,
                    request: &request,
                    encoding: Some(encoding),
                    soundtrack: None,
                    companion: None,
                },
                &file,
                &settings,
                viewer.as_ref(),
                None,
                None,
                false,
                purpose,
                None,
            )
            .await?
            .0;
        let rendition = Arc::clone(&attachment.rendition);
        let installed = async {
            if rendition.key != rendition_key {
                return Err("parked child resolved to another recipe".to_owned());
            }
            let _lifecycle = lifecycle.lock().await;
            let mut sessions = self.shared.sessions.lock().await;
            let session = sessions
                .get_mut(session_id)
                .ok_or("controlled parent disappeared")?;
            if session.tombstone.is_some()
                || !Arc::ptr_eq(&session.incarnation, &incarnation)
                || !Arc::ptr_eq(&session.lifecycle, &lifecycle)
            {
                return Err("controlled attachment changed during installation".to_owned());
            }
            if control_sequence.is_some_and(|sequence| {
                !session
                    .control
                    .lock()
                    .expect("control lock")
                    .accepted_policy_identity()
                    .is_some_and(|(_, _, current, _)| current == sequence)
            }) {
                return Err("selected companion control changed during installation".to_owned());
            }
            let Some(index) = session
                .parked_children
                .iter()
                .position(|child| child.rendition_key == rendition_key)
            else {
                return Ok(false);
            };
            let entry =
                media_entry_containing_ms(&rendition.plan, parent_anchor.map_or(0, |(_, ms)| ms));
            let reader_id = uuid::Uuid::new_v4().to_string();
            let (key, mut reader) = rendition.prepare_client_reader(
                &reader_id,
                entry,
                crate::admission::Priority::Speculative,
                &session.playback_id,
            )?;
            reader.companion_bootstrap = true;
            reader.authority_only = true;
            if let Some(sequence) = control_sequence {
                // The accepted selection that names this companion.
                reader.accept_control(sequence, entry);
                reader.control_required = true;
                reader.admission_priority = crate::admission::Priority::Live;
            } else if let Some(sequence) = parent_anchor.and_then(|(sequence, _)| sequence) {
                reader.accept_control(sequence, entry);
            }
            let parked = session.parked_children.remove(index);
            session.children.push(ParentMediaReader {
                versioned_family: parked.versioned_family,
                companion_bootstrap: true,
                controlled: parked.controlled,
                candidate_id: parked.candidate_id,
                reader_id,
                rendition: Arc::clone(&rendition),
                _reservation: None,
            });
            // Re-charge the parent's record for its installed shape before
            // the reader becomes visible. The prior slot stays held until the
            // reader is in, so a refusal restores the parked shape exactly.
            #[cfg(target_os = "linux")]
            let previous_slot = session.finite_session_slot.clone();
            #[cfg(target_os = "linux")]
            if let Err(error) = session.reserve_finite_session_state(session_id) {
                session.children.pop();
                session.parked_children.insert(index, parked);
                return Err(error);
            }
            let inserted = rendition.readers.lock().await.try_insert(key, reader);
            if inserted.is_err() {
                #[cfg(target_os = "linux")]
                {
                    session.finite_session_slot = previous_slot;
                }
                session.children.pop();
                session.parked_children.insert(index, parked);
                return Err("finite reader table has no remaining slot".to_owned());
            }
            *rendition.dormant_since.lock().expect("dormant lock") = None;
            Ok(true)
        }
        .await;
        drop(attachment);
        match installed {
            Ok(true) => {
                rendition.kick();
                Ok(true)
            }
            other => {
                // Nothing attached to this build: its dormant incarnation
                // returns whatever it admitted rather than waiting a TTL.
                self.shared
                    .purge_if_dormant(rendition_key, Duration::ZERO)
                    .await;
                other
            }
        }
    }

    /// A parent selection may need the deferred companion before any init is
    /// available. Only its still-current accepted sequence may spend credit.
    pub(super) async fn admit_controlled_video_for_control_before(
        &self,
        session_id: &str,
        rendition_id: &str,
        frontier_ms: i64,
        deadline: Instant,
        expected_sequence: u64,
    ) -> Result<(), String> {
        self.admit_controlled_video_with(
            session_id,
            rendition_id,
            frontier_ms,
            deadline,
            ControlledAdmission::Control(expected_sequence),
        )
        .await
    }

    async fn admit_controlled_video_with(
        &self,
        session_id: &str,
        rendition_id: &str,
        frontier_ms: i64,
        deadline: Instant,
        mode: ControlledAdmission,
    ) -> Result<(), String> {
        let wait_for_capacity = matches!(mode, ControlledAdmission::Wait);
        let expected_sequence = match mode {
            ControlledAdmission::Control(sequence) => Some(sequence),
            ControlledAdmission::Wait | ControlledAdmission::Once => None,
        };
        let work = async {
            // A parked companion first gets its incarnation and reader.
            self.install_parked_child(
                session_id,
                rendition_id,
                expected_sequence,
                wait_for_capacity,
            )
            .await?;
            let (lifecycle, incarnation, mut media) = {
                let sessions = self.shared.sessions.lock().await;
                let session = sessions
                    .get(session_id)
                    .ok_or("controlled parent disappeared")?;
                if session.tombstone.is_some() {
                    return Err("controlled parent ended".into());
                }
                let child = session
                    .children
                    .iter()
                    .find(|child| child.rendition.key == rendition_id)
                    .ok_or("controlled target is outside its parent")?;
                if !child.controlled {
                    return Ok(());
                }
                let media = session
                    .children
                    .iter()
                    .filter(|child| {
                        child.rendition.key == rendition_id || child.candidate_id.is_none()
                    })
                    .map(|child| Arc::clone(&child.rendition))
                    .collect::<Vec<_>>();
                (
                    Arc::clone(&session.lifecycle),
                    Arc::clone(&session.incarnation),
                    media,
                )
            };
            media.sort_unstable_by(|left, right| left.key.cmp(&right.key));
            let mut gates = Vec::with_capacity(media.len());
            for rendition in &media {
                let gate = self.shared.rendition_build_gate(&rendition.key)?;
                // A control exchange has already accepted the selection. An
                // explicit media request may own this build gate while it queues.
                let guard = if wait_for_capacity {
                    gate.lock_owned().await
                } else {
                    gate.try_lock_owned()
                        .map_err(|_| "controlled rendition admission is busy")?
                };
                gates.push(guard);
            }
            let (needs_reservation, priority, demand) = {
                let _lifecycle = lifecycle.lock().await;
                let sessions = self.shared.sessions.lock().await;
                let session = sessions
                    .get(session_id)
                    .ok_or("controlled parent disappeared")?;
                if session.tombstone.is_some()
                    || !Arc::ptr_eq(&session.incarnation, &incarnation)
                    || !Arc::ptr_eq(&session.lifecycle, &lifecycle)
                {
                    return Err("controlled attachment changed during admission".into());
                }
                let child = session
                    .children
                    .iter()
                    .find(|child| child.controlled && child.rendition.key == rendition_id)
                    .ok_or("controlled target disappeared")?;
                let readers = child.rendition.readers.lock().await;
                let reader = readers
                    .get(&child.reader_id)
                    .ok_or("controlled reader disappeared")?;
                if expected_sequence.is_some_and(|sequence| {
                    !reader.companion_bootstrap
                        || !reader.control_required
                        || reader.control_sequence != Some(sequence)
                }) {
                    return Err("selected companion control changed".into());
                }
                let priority = reader.admission_priority;
                // The companion serves this session's viewer: its blocked
                // wait is that viewer's own switch, never pressure against
                // the viewer's prepared successor. `/control` has no demand
                // scope, so name the owner from the session itself.
                let demand = crate::admission::LiveDemand::owned(
                    crate::admission::DemandOwner::playback(&session.playback_id),
                    crate::admission::demand_purpose::VOD_CONTROLLED_COMPANION,
                );
                (child._reservation.is_none(), priority, demand)
            };
            if media.iter().any(|rendition| {
                rendition.closed.load(Acquire)
                    || rendition
                        .source
                        .as_ref()
                        .is_some_and(|source| !source.unchanged_in_place())
            }) {
                return Err("controlled source changed during admission".into());
            }
            let permits = if needs_reservation {
                Some(Self::reserve_media_group(&media, priority, wait_for_capacity, demand).await?)
            } else {
                None
            };
            // Capacity may take time to become available. Reacquire the
            // lifecycle gate and recheck the attachment before publishing credit.
            let _lifecycle = lifecycle.lock().await;
            if media.iter().any(|rendition| {
                rendition.closed.load(Acquire)
                    || rendition
                        .source
                        .as_ref()
                        .is_some_and(|source| !source.unchanged_in_place())
            }) {
                return Err("controlled source changed during admission".into());
            }
            let mut sessions = self.shared.sessions.lock().await;
            let session = sessions
                .get_mut(session_id)
                .ok_or("controlled parent disappeared")?;
            if session.tombstone.is_some()
                || !Arc::ptr_eq(&session.incarnation, &incarnation)
                || !Arc::ptr_eq(&session.lifecycle, &lifecycle)
            {
                return Err("controlled parent changed during admission".into());
            }
            let child = session
                .children
                .iter_mut()
                .find(|child| child.controlled && child.rendition.key == rendition_id)
                .ok_or("controlled target disappeared")?;
            let mut readers = child.rendition.readers.lock().await;
            let reader = readers
                .get_mut(&child.reader_id)
                .ok_or("controlled reader disappeared")?;
            if expected_sequence.is_some_and(|sequence| {
                !reader.companion_bootstrap
                    || !reader.control_required
                    || reader.control_sequence != Some(sequence)
            }) {
                return Err("selected companion control changed".into());
            }
            if reader.admission_priority != priority {
                return Err("controlled reader priority changed during admission".into());
            }
            // A concurrent settlement can retire the old credit while this
            // admission is between lifecycle guards. Never publish demand
            // without a current permit.
            if child._reservation.is_none() {
                let permits = permits.ok_or("controlled credit was retired during admission")?;
                let permit = media
                    .iter()
                    .zip(permits)
                    .find_map(|(rendition, permit)| {
                        (rendition.key == rendition_id).then_some(permit)
                    })
                    .ok_or("controlled credit missing")?;
                child._reservation = Some(permit);
            }
            reader.preparation_frontier = Some(media_entry_containing_ms(
                &child.rendition.plan,
                frontier_ms,
            ));
            reader.authority_only = false;
            child.rendition.kick();
            Ok(())
        };
        tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), work)
            .await
            .map_err(|_| "controlled admission exceeded its original deadline".to_owned())?
    }

    /// The latest accepted Scheduled promise changes future loading. Its
    /// verified bytes and the old loaded buffer are retained independently
    /// of either producer. Pending preparation keeps the incumbent working.
    pub(super) fn controlled_video_demand(
        ledger: &QualityLedger,
    ) -> Option<std::collections::BTreeSet<&str>> {
        let incumbent = ledger
            .transactions
            .iter()
            .filter(|tx| tx.first_presented_tick.is_some())
            .max_by_key(|tx| tx.intent_revision);
        let latest = ledger.transactions.iter().find(|tx| {
            tx.intent_revision == ledger.latest_intent_revision
                && !tx.cancel_requested
                && !tx.intent_superseded
        });
        if let Some(tx) = latest.filter(|tx| {
            matches!(
                tx.state,
                QualityState::Scheduled | QualityState::Appended | QualityState::Presented
            ) || (tx.state == QualityState::Disposed && tx.first_presented_tick.is_some())
        }) {
            return Some(std::collections::BTreeSet::from([tx
                .target_rendition_id
                .as_str()]));
        }
        let mut keep = std::collections::BTreeSet::new();
        if let Some(tx) = incumbent {
            keep.insert(tx.target_rendition_id.as_str());
        }
        if let Some(tx) =
            latest.filter(|tx| matches!(tx.state, QualityState::Preparing | QualityState::Ready))
        {
            keep.insert(tx.target_rendition_id.as_str());
        }
        (!keep.is_empty()).then_some(keep)
    }

    pub(super) fn companion_source_required(ledger: &QualityLedger, rendition_id: &str) -> bool {
        Self::controlled_video_demand(ledger).is_some_and(|keep| keep.contains(rendition_id))
            && ledger.transactions.iter().any(|tx| {
                tx.target_rendition_id == rendition_id
                    && (tx.first_presented_tick.is_some()
                        || (tx.intent_revision == ledger.latest_intent_revision
                            && !tx.cancel_requested
                            && !tx.intent_superseded
                            && matches!(
                                tx.state,
                                QualityState::Preparing
                                    | QualityState::Ready
                                    | QualityState::Scheduled
                                    | QualityState::Appended
                                    | QualityState::Presented
                            )))
            })
    }

    /// Completed scheduling retires demand, never the immutable child or
    /// its committed interval pins. Shared workers retain their physical
    /// permit through confirmed reap and continue for any other active reader.
    pub(super) async fn settle_controlled_video(
        &self,
        session_id: &str,
        owner: &ResponseOwner,
        ledger: &QualityLedger,
    ) -> Result<(), String> {
        let keep = Self::controlled_video_demand(ledger).unwrap_or_default();
        if keep.is_empty() && ledger.transactions.is_empty() {
            return Ok(());
        }
        let _lifecycle = owner.lifecycle.lock().await;
        {
            let sessions = self.shared.sessions.lock().await;
            if sessions
                .get(session_id)
                .is_some_and(|session| !session.children.iter().any(|child| child.controlled))
            {
                return Ok(());
            }
        }
        // A newer accepted intent cannot be retired by an older response.
        let current = self
            .shared
            .store
            .quality_ledger(&ledger.generation)
            .await
            .map_err(|error| error.to_string())?;
        if current
            .as_ref()
            .is_none_or(|snapshot| snapshot.ledger != *ledger)
        {
            return Ok(());
        }
        let mut sessions = self.shared.sessions.lock().await;
        let session = sessions
            .get_mut(session_id)
            .ok_or("controlled parent disappeared")?;
        if session.tombstone.is_some()
            || !Arc::ptr_eq(&session.incarnation, &owner.incarnation)
            || !session.owns_response_media(owner)
        {
            return Err("controlled settlement owner changed".into());
        }
        let mut media = session
            .children
            .iter()
            .filter(|child| child.controlled)
            .map(|child| (Arc::clone(&child.rendition), child.reader_id.clone()))
            .collect::<Vec<_>>();
        media.sort_unstable_by(|left, right| left.0.key.cmp(&right.0.key));
        let mut readers = Vec::with_capacity(media.len());
        for (rendition, _) in &media {
            readers.push(rendition.readers.lock().await);
        }
        if media
            .iter()
            .zip(&readers)
            .any(|((_, id), readers)| !readers.contains_key(id))
        {
            return Err("controlled settlement reader disappeared".into());
        }
        let mut released = Vec::new();
        for ((rendition, id), readers) in media.iter().zip(readers.iter_mut()) {
            let reader = readers.get_mut(id).expect("validated controlled reader");
            let persistent_companion = reader.companion_bootstrap
                && session.children.iter().any(|child| {
                    child.reader_id == *id
                        && child.controlled
                        && Arc::ptr_eq(&child.rendition, rendition)
                });
            if persistent_companion {
                // The accepted ledger, under this exact parent's lifecycle
                // and incarnation, is the only authority that upgrades the
                // optional source purpose. Preparing is already a directed
                // selection; waiting for Ready would deadlock its first init.
                reader.quality_required = Self::companion_source_required(ledger, &rendition.key);
                let priority = if reader.control_required || reader.quality_required {
                    crate::admission::Priority::Live
                } else {
                    crate::admission::Priority::Speculative
                };
                if reader.admission_priority != priority {
                    reader.admission_priority = priority;
                    rendition.kick();
                }
            }
            let preparing = ledger.transactions.iter().any(|tx| {
                tx.intent_revision == ledger.latest_intent_revision
                    && tx.target_rendition_id == rendition.key
                    && !tx.cancel_requested
                    && !tx.intent_superseded
                    && matches!(tx.state, QualityState::Preparing | QualityState::Ready)
            });
            if !preparing {
                reader.preparation_frontier = None;
            }
            if reader.control_required
                || reader.quality_required
                || keep.contains(rendition.key.as_str())
                || session.children.iter().any(|child| {
                    child.reader_id == *id
                        && child.companion_bootstrap
                        && child._reservation.is_some()
                })
            {
                continue;
            }
            reader.authority_only = true;
            let child = session
                .children
                .iter_mut()
                .find(|child| child.reader_id == *id && Arc::ptr_eq(&child.rendition, rendition))
                .expect("validated controlled child");
            if let Some(permit) = child._reservation.take() {
                released.push(permit);
            }
            rendition.kick();
        }
        drop(readers);
        drop(sessions);
        drop(released);
        Ok(())
    }

    pub(crate) async fn quality_schedule_before(
        &self,
        session_id: &str,
        owner_node_id: &str,
        request: &QualityScheduleRequest,
        deadline: Instant,
    ) -> Result<QualityScheduleResponse, String> {
        if !request.valid() {
            return Err("invalid quality schedule request".into());
        }
        let existing = self
            .shared
            .store
            .quality_ledger(&request.generation)
            .await
            .map_err(|error| error.to_string())?;
        let facts_only = request.window.is_none()
            && match request.transition.as_ref() {
                Some(transition) => !matches!(
                    transition.operation,
                    QualityOperation::Prepare { .. } | QualityOperation::Scheduled { .. }
                ),
                None => existing.is_some(),
            };
        let (owner, verified) = if facts_only {
            // Disposal and completed append facts remain reducible after a
            // producer/source failure. They introduce no physical reservation.
            let publication = self
                .session_rendition(session_id)
                .await
                .ok_or("quality parent is not attached")?;
            (publication.owner, None)
        } else {
            let publication = self
                .verified_continuous_family_before(session_id, deadline)
                .await
                .ok_or("continuous family is not attached")?;
            let verified = publication
                .result
                .map_err(|error| format!("{error:?}"))?
                .ok_or("continuous family is not verified")?;
            if verified.family.id() != request.attachment.family_id {
                return Err("quality family changed".into());
            }
            (publication.owner, Some(verified))
        };
        let family = verified.as_ref().map(|verified| &verified.family);
        if request
            .transition
            .as_ref()
            .is_some_and(|transition| match &transition.operation {
                QualityOperation::Prepare {
                    target_rendition_id,
                    ..
                } => family.is_none_or(|family| {
                    !family
                        .video()
                        .rungs()
                        .iter()
                        .any(|rung| rung.rendition_id() == target_rendition_id)
                }),
                _ => false,
            })
        {
            return Err("quality target is outside its family".into());
        }
        let mut receipt = None;
        let mut accepted = false;
        for _ in 0..4 {
            let snapshot = self
                .shared
                .store
                .quality_ledger(&request.generation)
                .await
                .map_err(|error| error.to_string())?;
            let mut candidate = if let Some(snapshot) = &snapshot {
                if snapshot.ledger.attachment != request.attachment {
                    return Err("quality attachment changed".into());
                }
                let mut ledger = snapshot.ledger.clone();
                if ledger.control_epoch < request.control_epoch {
                    ledger
                        .adopt_epoch(request.control_epoch)
                        .map_err(|error| error.to_string())?;
                }
                if ledger.control_epoch != request.control_epoch {
                    return Err("quality owner epoch changed".into());
                }
                ledger
            } else {
                if facts_only || request.window.is_some() {
                    return Err("quality facts have no attached ledger".into());
                }
                QualityLedger::new(
                    request.generation.clone(),
                    request.control_epoch,
                    request.attachment.clone(),
                )
                .map_err(|error| error.to_string())?
            };
            if let Some(transition) = &request.transition {
                receipt = Some(candidate.apply(transition, now_ms()).map_err(|error| {
                    if error == QualityTransitionError::Capacity {
                        let usage = candidate.capacity_usage();
                        tracing::debug!(
                            target: "plurxd::vodserve",
                            session_id,
                            transactions = usage.transactions,
                            unresolved = usage.unresolved_transactions,
                            pinned_intervals = usage.pinned_intervals,
                            pinned_bytes = usage.pinned_bytes,
                            receipts = usage.receipts,
                            encoded_bytes = usage.encoded_bytes,
                            "quality transition refused at a ledger bound"
                        );
                    }
                    error.to_string()
                })?);
                if let Some(frontier) = &request.frontier {
                    candidate
                        .bind_preparation(
                            &transition.transaction_id,
                            QualityPreparationBinding {
                                timescale: frontier.timescale,
                                through_tick: frontier.through_tick,
                                deadline_ms: now_ms()
                                    .saturating_add(
                                        i64::try_from(
                                            deadline
                                                .saturating_duration_since(Instant::now())
                                                .as_millis(),
                                        )
                                        .unwrap_or(12_000),
                                    )
                                    .saturating_sub(3000),
                            },
                        )
                        .map_err(|error| error.to_string())?;
                }
                if let QualityOperation::CancelUnappended { .. } = transition.operation {
                    if candidate.transactions.iter().any(|tx| {
                        tx.transaction_id == transition.transaction_id
                            && tx.state == QualityState::Cancelling
                            && tx.reserved.is_empty()
                            && !tx.ever_appended
                    }) {
                        candidate
                            .cancelled(&transition.transaction_id)
                            .map_err(|error| error.to_string())?;
                    }
                }
            }
            let expired = candidate
                .transactions
                .iter()
                .filter(|tx| {
                    tx.state == QualityState::Preparing
                        && tx
                            .preparation
                            .as_ref()
                            .is_some_and(|binding| binding.deadline_ms <= now_ms())
                })
                .map(|tx| tx.transaction_id.clone())
                .collect::<Vec<_>>();
            for id in expired {
                candidate
                    .refuse_preparation(&id)
                    .map_err(|error| error.to_string())?;
            }
            if snapshot.as_ref().is_some_and(|old| old.ledger == candidate)
                || self
                    .publish_quality_candidate(QualityCandidatePublication {
                        session_id,
                        owner: &owner,
                        owner_node_id,
                        snapshot: snapshot.as_ref(),
                        candidate: &candidate,
                        family,
                        deadline,
                    })
                    .await?
            {
                accepted = true;
                break;
            }
        }
        if !accepted {
            return Err("quality schedule revision changed repeatedly".into());
        }
        if let (Some(transition), Some(_frontier), Some(family)) =
            (&request.transition, &request.frontier, family)
        {
            if let QualityOperation::Prepare {
                target_rendition_id,
                ..
            } = &transition.operation
            {
                let snapshot = self
                    .shared
                    .store
                    .quality_ledger(&request.generation)
                    .await
                    .map_err(|error| error.to_string())?
                    .ok_or("quality preparation ledger disappeared")?;
                if snapshot.ledger.transactions.iter().any(|tx| {
                    tx.transaction_id == transition.transaction_id
                        && tx.state == QualityState::Preparing
                        && !tx.cancel_requested
                        && !tx.intent_superseded
                }) {
                    let binding = snapshot
                        .ledger
                        .transactions
                        .iter()
                        .find(|tx| tx.transaction_id == transition.transaction_id)
                        .and_then(|tx| tx.preparation.as_ref())
                        .ok_or("quality preparation frontier disappeared")?;
                    let remaining = binding.deadline_ms.saturating_sub(now_ms());
                    let preparation_deadline =
                        Instant::now() + Duration::from_millis(remaining.max(0) as u64);
                    let preparation_deadline = preparation_deadline.min(deadline);
                    let ready = self
                        .quality_ready_before(
                            session_id,
                            family,
                            target_rendition_id,
                            binding.timescale,
                            binding.through_tick,
                            preparation_deadline,
                        )
                        .await;
                    for _ in 0..4 {
                        let snapshot = self
                            .shared
                            .store
                            .quality_ledger(&request.generation)
                            .await
                            .map_err(|error| error.to_string())?
                            .ok_or("quality preparation ledger disappeared")?;
                        if snapshot.ledger.attachment != request.attachment
                            || snapshot.ledger.control_epoch != request.control_epoch
                        {
                            return Err("quality preparation owner changed".into());
                        }
                        let mut candidate = snapshot.ledger.clone();
                        let Some(tx) = candidate
                            .transactions
                            .iter()
                            .find(|tx| tx.transaction_id == transition.transaction_id)
                        else {
                            break;
                        };
                        if tx.state != QualityState::Preparing
                            || tx.cancel_requested
                            || tx.intent_superseded
                        {
                            break;
                        }
                        match &ready {
                            Ok(intervals) => candidate
                                .ready(&transition.transaction_id, intervals.clone())
                                .map_err(|error| error.to_string())?,
                            Err(error) => {
                                let reason = if error.starts_with("Pending {") {
                                    "media_wait_pending"
                                } else if error.contains("deadline") {
                                    "preparation_deadline"
                                } else if error.contains("capacity") || error.contains("credit") {
                                    "capacity"
                                } else if error.contains("source") {
                                    "source_changed"
                                } else {
                                    "media_or_owner_unavailable"
                                };
                                tracing::debug!(target: "plurxd::vodserve", session = %session_id, rendition = %target_rendition_id,
                                    reason, frontier = binding.through_tick, "continuous preparation retained current");
                                candidate
                                    .refuse_preparation(&transition.transaction_id)
                                    .map_err(|error| error.to_string())?;
                            }
                        }
                        if self
                            .publish_quality_candidate(QualityCandidatePublication {
                                session_id,
                                owner: &owner,
                                owner_node_id,
                                snapshot: Some(&snapshot),
                                candidate: &candidate,
                                family: Some(family),
                                deadline,
                            })
                            .await?
                        {
                            break;
                        }
                    }
                }
            }
        }
        if let Some(window) = &request.window {
            let family = family.ok_or("quality window has no verified family")?;
            let snapshot = self
                .shared
                .store
                .quality_ledger(&request.generation)
                .await
                .map_err(|error| error.to_string())?
                .ok_or("quality window ledger disappeared")?;
            let tx = snapshot
                .ledger
                .transactions
                .iter()
                .find(|tx| tx.transaction_id == window.transaction_id)
                .ok_or("quality window transaction disappeared")?;
            if tx.cancel_requested
                || tx.intent_superseded
                || !matches!(
                    tx.state,
                    QualityState::Ready
                        | QualityState::Scheduled
                        | QualityState::Appended
                        | QualityState::Presented
                        | QualityState::Disposed
                )
            {
                return Err("quality window target is no longer wanted".into());
            }
            let target = tx.target_rendition_id.clone();
            let preparation_deadline = deadline
                .checked_sub(Duration::from_secs(3))
                .unwrap_or(deadline);
            let intervals = self
                .quality_ready_before(
                    session_id,
                    family,
                    &target,
                    window.frontier.timescale,
                    window.frontier.through_tick,
                    preparation_deadline,
                )
                .await?;
            let mut settled = false;
            for _ in 0..4 {
                let snapshot = self
                    .shared
                    .store
                    .quality_ledger(&request.generation)
                    .await
                    .map_err(|error| error.to_string())?
                    .ok_or("quality window ledger disappeared")?;
                if snapshot.ledger.attachment != request.attachment
                    || snapshot.ledger.control_epoch != request.control_epoch
                {
                    return Err("quality window owner changed".into());
                }
                let mut candidate = snapshot.ledger.clone();
                candidate
                    .ready(&window.transaction_id, intervals.clone())
                    .map_err(|error| error.to_string())?;
                if self
                    .publish_quality_candidate(QualityCandidatePublication {
                        session_id,
                        owner: &owner,
                        owner_node_id,
                        snapshot: Some(&snapshot),
                        candidate: &candidate,
                        family: Some(family),
                        deadline,
                    })
                    .await?
                {
                    settled = true;
                    break;
                }
            }
            if !settled {
                return Err("quality window revision changed repeatedly".into());
            }
        }
        let snapshot = self
            .shared
            .store
            .quality_ledger(&request.generation)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("quality ledger disappeared")?;
        if snapshot.ledger.attachment != request.attachment
            || snapshot.ledger.control_epoch != request.control_epoch
            || !self.response_owner_is_live(session_id, &owner).await
        {
            return Err("quality response owner changed".into());
        }
        tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.settle_controlled_video(session_id, &owner, &snapshot.ledger),
        )
        .await
        .map_err(|_| "controlled settlement exceeded its response deadline".to_owned())??;
        // First-frame proof releases optional startup work. Its own speculative
        // admission cannot fail, nor wait inside, an already accepted
        // presentation acknowledgement: a refused attempt stays deferred for
        // the next schedule or the viewer's own selection.
        if snapshot
            .ledger
            .transactions
            .iter()
            .any(|tx| tx.first_presented_tick.is_some())
        {
            let companion = {
                let sessions = self.shared.sessions.lock().await;
                sessions.get(session_id).and_then(|session| {
                    session
                        .children
                        .iter()
                        .find(|child| child.companion_bootstrap && child._reservation.is_none())
                        .map(|child| child.rendition.key.clone())
                        .or_else(|| {
                            session
                                .parked_children
                                .iter()
                                .find(|child| child.controlled)
                                .map(|child| child.rendition_key.clone())
                        })
                })
            };
            if let Some(companion) = companion {
                let frontier_ms = snapshot
                    .ledger
                    .transactions
                    .iter()
                    .filter_map(|tx| {
                        tx.first_presented_tick.and_then(|tick| {
                            tx.appended.first().map(|interval| {
                                ((u128::from(tick) * 1000) / u128::from(interval.timescale)) as i64
                            })
                        })
                    })
                    .max()
                    .unwrap_or(0);
                if let Err(error) = self
                    .try_admit_controlled_video_before(
                        session_id,
                        &companion,
                        frontier_ms,
                        deadline,
                    )
                    .await
                {
                    tracing::debug!(target: "plurxd::vodserve", session_id, %error, "optional continuous companion remains deferred");
                }
            }
        }
        Ok(QualityScheduleResponse {
            version: 1,
            generation: request.generation.clone(),
            control_epoch: request.control_epoch,
            attachment: request.attachment.clone(),
            revision: snapshot.revision,
            terminal: false,
            receipt,
            ledger: snapshot.ledger,
        })
    }
}

struct QualityCandidatePublication<'a> {
    session_id: &'a str,
    owner: &'a ResponseOwner,
    owner_node_id: &'a str,
    snapshot: Option<&'a plurx_core::store::QualityLedgerSnapshot>,
    candidate: &'a QualityLedger,
    family: Option<&'a plurx_core::transcode::VodPresentationFamily>,
    deadline: Instant,
}
impl VodServe {
    async fn publish_quality_candidate(
        &self,
        publication: QualityCandidatePublication<'_>,
    ) -> Result<bool, String> {
        let QualityCandidatePublication {
            session_id,
            owner,
            owner_node_id,
            snapshot,
            candidate,
            family,
            deadline,
        } = publication;
        if let Some(expected) = snapshot {
            let old = expected
                .ledger
                .transactions
                .iter()
                .flat_map(|tx| &tx.reserved)
                .collect::<Vec<_>>();
            let adds_pins = candidate
                .transactions
                .iter()
                .flat_map(|tx| &tx.reserved)
                .any(|interval| !old.contains(&interval))
                || candidate
                    .shared_audio_reserved()
                    .iter()
                    .any(|interval| !expected.ledger.shared_audio_reserved().contains(interval));
            if adds_pins {
                let family = family.ok_or("quality reservation has no verified family")?;
                return self
                    .commit_quality_reservations_bound(
                        QualityReservationCommit {
                            owner_node_id,
                            expected,
                            candidate,
                            family,
                            now_ms: now_ms(),
                            deadline,
                        },
                        Some((session_id, owner)),
                    )
                    .await;
            }
        }
        // Initial and facts-only writes introduce no physical pins. Bind it to the same attachment
        // lifetime gate that serializes local End and reattachment, and retain
        // that gate until a submitted Store CAS settles after cancellation.
        let guard = Arc::clone(&owner.lifecycle).lock_owned().await;
        {
            let sessions = self.shared.sessions.lock().await;
            if sessions.get(session_id).is_none_or(|session| {
                session.tombstone.is_some()
                    || !Arc::ptr_eq(&session.incarnation, &owner.incarnation)
                    || !session.owns_response_media(owner)
            }) {
                return Err("quality ledger parent attachment changed".into());
            }
        }
        let store = Arc::clone(&self.shared.store);
        let revision = snapshot.map_or(0, |snapshot| snapshot.revision);
        let candidate = candidate.clone();
        let owner_node_id = owner_node_id.to_owned();
        let settlement = tokio::spawn(async move {
            let result = store
                .write_quality_ledger(&candidate, &owner_node_id, revision, now_ms())
                .await
                .map_err(|error| error.to_string());
            drop(guard);
            result
        });
        tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), settlement)
            .await
            .map_err(|_| "quality ledger settlement exceeded its inherited deadline".to_owned())?
            .map_err(|error| error.to_string())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schedule_identity_and_frontier_are_strict_and_independently_versioned() {
        let attachment = QualityAttachment {
            client_instance_id: uuid::Uuid::new_v4().to_string(),
            lifetime_id: "movie".into(),
            attachment_id: uuid::Uuid::new_v4().to_string(),
            family_id: "a".repeat(64),
        };
        let generation = uuid::Uuid::new_v4().to_string();
        let mut request = QualityScheduleRequest {
            version: 1,
            generation: generation.clone(),
            control_epoch: 1,
            attachment: attachment.clone(),
            frontier: None,
            transition: None,
            window: None,
        };
        assert!(request.valid());
        request.transition = Some(QualityTransitionRequest {
            version: 1,
            generation,
            control_epoch: 1,
            sequence: 1,
            attachment,
            transaction_id: uuid::Uuid::new_v4().to_string(),
            operation: QualityOperation::Prepare {
                intent_revision: 1,
                target_rendition_id: "b".repeat(64),
            },
        });
        assert!(
            !request.valid(),
            "prepare requires an exact append frontier"
        );
        request.frontier = Some(QualityAppendFrontier {
            timescale: 24000,
            through_tick: 240240,
        });
        assert!(request.valid());
        let mut json = serde_json::to_value(&request).expect("wire");
        json["extra"] = serde_json::json!(true);
        assert!(serde_json::from_value::<QualityScheduleRequest>(json).is_err());
        request
            .transition
            .as_mut()
            .expect("transition")
            .control_epoch = 2;
        assert!(!request.valid(), "nested owner cannot differ");
    }
}
