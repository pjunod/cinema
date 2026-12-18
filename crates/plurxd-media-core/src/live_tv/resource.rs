//! Cluster authority for starts and shared channel transports.
use super::*;
use plurx_core::live_tv_resource::{
    self as ledger, Command, Outcome, Record, Start, StartPhase, Worker,
};

/// Wall-clock milliseconds. Leases and ledger deadlines are compared in
/// milliseconds, so this must tick in them: a clock that only advances once a
/// second makes every step taken within that second look simultaneous.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}
fn store_error(error: plurx_core::error::StoreError) -> LiveTvError {
    LiveTvError::OwnerUnavailable(format!("Live TV authority is unavailable: {error}"))
}
fn fenced() -> LiveTvError {
    LiveTvError::CapabilityExpired("the cluster no longer authorizes this Live TV attempt".into())
}
fn start_record(
    request: &LiveTvStartRequest,
    device_id: &str,
    now: i64,
) -> Result<Start, LiveTvError> {
    let digest = serde_json::to_string(&(
        request.channel_id.as_str(),
        request.config_generation,
        &request.playback,
    ))
    .map_err(|e| LiveTvError::InvalidResponse(e.to_string()))?;
    use sha2::Digest;
    let digest = format!("{:x}", sha2::Sha256::digest(digest.as_bytes()));
    Ok(Start {
        user_id: request.user_id,
        request_id: request.request_id.clone(),
        digest,
        generation: request.config_generation,
        device_id: device_id.into(),
        channel_id: request.channel_id.clone(),
        issued_at_ms: now,
        admission_until_ms: now.saturating_add(ledger::INTENT_MS),
        epoch: 0,
        worker: None,
        ingest_id: None,
        phase: StartPhase::Issued,
        response: None,
    })
}
impl LiveTvManager {
    pub(crate) fn resource_worker(&self) -> Worker {
        Worker {
            node_id: self.node_id.clone(),
            boot_id: self
                .incarnation
                .current
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .incarnation
                .clone(),
        }
    }

    pub async fn resource_snapshot(
        &self,
        user: i64,
        id: &str,
    ) -> Result<ledger::Snapshot, LiveTvError> {
        self.store
            .live_tv_resource_snapshot(user, id, now_ms())
            .await
            .map_err(store_error)
    }

    pub async fn resource_issue(
        &self,
        request: &LiveTvStartRequest,
        device_id: &str,
    ) -> Result<Start, LiveTvError> {
        match self
            .store
            .live_tv_resource_command(
                Command::Issue(start_record(request, device_id, now_ms())?),
                now_ms(),
            )
            .await
            .map_err(store_error)?
        {
            Outcome::Record(Record::Start(s)) => Ok(s),
            Outcome::Capacity => Err(LiveTvError::Capacity(
                "too many outstanding Live TV intents".into(),
            )),
            _ => Err(fenced()),
        }
    }

    fn prepare_viewer_reserve(
        &self,
        request: &LiveTvStartRequest,
        device_id: &str,
        limit: u8,
    ) -> Result<ledger::Reserve, LiveTvError> {
        Ok(ledger::Reserve {
            start: start_record(request, device_id, now_ms())?,
            worker: self.resource_worker(),
            ingest_id: uuid::Uuid::new_v4().simple().to_string(),
            limit,
        })
    }

    pub(super) async fn resource_start_original(
        &self,
        request: &LiveTvStartRequest,
        device_id: &str,
        limit: u8,
        deadline: tokio::time::Instant,
    ) -> Result<
        (
            dvr::capture_owner::TransportAdmission,
            tokio_util::sync::DropGuard,
            String,
            i64,
        ),
        LiveTvError,
    > {
        let admission = self
            .capture_owners
            .transport_admission(&request.channel_id)
            .await;
        let reserve = self.prepare_viewer_reserve(request, device_id, limit)?;
        let authority = CaptureAuthority {
            store: Arc::clone(&self.store),
            worker: reserve.worker.clone(),
            #[cfg(test)]
            at_ms: None,
        };
        let (observe, lease) = self
            .capture_owners
            .reserve_viewer_opening(authority, reserve, &admission, deadline)?;
        let outcome = observe
            .await
            .map_err(|_| {
                LiveTvError::OwnerUnavailable("original viewer reservation is unresolved".into())
            })?
            .map_err(store_error)?;
        let start = self.finish_viewer_reserve(request, outcome).await?;
        Ok((
            admission,
            lease,
            start.ingest_id.ok_or_else(fenced)?,
            start.epoch,
        ))
    }

    // These tests seed already-authorized sessions with synthetic workers.
    #[cfg(test)]
    pub(crate) async fn resource_start(
        &self,
        request: &LiveTvStartRequest,
        device_id: &str,
        limit: u8,
    ) -> Result<Start, LiveTvError> {
        let reserve = self.prepare_viewer_reserve(request, device_id, limit)?;
        let outcome = self
            .store
            .live_tv_resource_command(Command::Reserve(reserve), now_ms())
            .await
            .map_err(store_error)?;
        self.finish_viewer_reserve(request, outcome).await
    }

    async fn finish_viewer_reserve(
        &self,
        request: &LiveTvStartRequest,
        outcome: Outcome,
    ) -> Result<Start, LiveTvError> {
        match outcome {
            Outcome::Record(Record::Start(start)) if !start.phase.terminal() => {
                if start.worker.as_ref() != Some(&self.resource_worker()) {
                    return Err(LiveTvError::OwnerUnavailable(
                        "this request is assigned to another channel worker".into(),
                    ));
                }
                if start.phase == StartPhase::Reserved {
                    self.resource_advance(request, StartPhase::Opening, None)
                        .await?;
                }
                Ok(start)
            }
            Outcome::Capacity => Err(LiveTvError::Capacity(
                "the cluster's tuner or request capacity is occupied".into(),
            )),
            Outcome::Conflict => Err(LiveTvError::Conflict(
                "this request ID already names different playback, or its channel is draining"
                    .into(),
            )),
            _ => Err(fenced()),
        }
    }

    pub(crate) async fn resource_advance(
        &self,
        request: &LiveTvStartRequest,
        phase: StartPhase,
        response: Option<String>,
    ) -> Result<(), LiveTvError> {
        let snapshot = self
            .resource_snapshot(request.user_id, &request.request_id)
            .await?;
        let start = snapshot
            .records
            .iter()
            .find_map(|r| match r {
                Record::Start(s)
                    if s.user_id == request.user_id && s.request_id == request.request_id =>
                {
                    Some(s)
                }
                _ => None,
            })
            .ok_or_else(fenced)?;
        if start.digest != start_record(request, &start.device_id, now_ms())?.digest {
            return Err(LiveTvError::Conflict(
                "this request ID names different playback".into(),
            ));
        }
        if start.phase == phase && start.worker.as_ref() == Some(&self.resource_worker()) {
            return Ok(());
        }
        match self
            .store
            .live_tv_resource_command(
                Command::Advance {
                    user_id: request.user_id,
                    request_id: request.request_id.clone(),
                    epoch: start.epoch,
                    worker: self.resource_worker(),
                    phase,
                    response,
                },
                now_ms(),
            )
            .await
            .map_err(store_error)?
        {
            Outcome::Record(_) => Ok(()),
            _ => Err(fenced()),
        }
    }

    pub async fn resource_retire(&self, user: i64, id: &str) -> Result<(), LiveTvError> {
        self.store
            .live_tv_resource_command(
                Command::Retire {
                    user_id: user,
                    request_id: id.into(),
                },
                now_ms(),
            )
            .await
            .map_err(store_error)?;
        Ok(())
    }

    /// The serving half of a session's fence: no Store read, so a playlist or
    /// segment request answers from it alone. The ledger half is the session
    /// observer's: it reads the ledger off the tick
    /// (`spawn_session_ledger_fence`) and a refusal ends the session, which
    /// cancels it before anything slower, so `resource_local` sees that
    /// verdict as a cancelled or terminal session. While a ledger read is
    /// outstanding the tick still checks the settings observation every
    /// second (`session_fence_local`), so a disable, a generation change or a
    /// settings store that stops answering ends the session as before, and the
    /// transport's ingest lease, renewed against a deadline the Store cannot
    /// extend, bounds what only the ledger records.
    pub(super) fn resource_serving_fence(
        &self,
        session: &LiveTvSession,
    ) -> Result<(), LiveTvError> {
        if !self.serving.running(session.owner_serving_generation) {
            return Err(fenced());
        }
        if !self.serving.is_ready() {
            // A loss inside the session grace: the session is kept, and this
            // request is answered with a retryable refusal rather than a 410
            // that would end the viewer's stream.
            return Err(LiveTvError::OwnerUnavailable(
                crate::serving_fence::SERVING_FENCED_MESSAGE.to_owned(),
            ));
        }
        Ok(())
    }

    pub(super) async fn resource_session_fence(
        &self,
        session: &LiveTvSession,
    ) -> Result<(), LiveTvError> {
        self.resource_serving_fence(session)?;
        #[cfg(test)]
        {
            self.session_fence_reads_started
                .fetch_add(1, Ordering::AcqRel);
            let mut held = self.hold_session_fence_reads.subscribe();
            let _ = held.wait_for(|hold| !*hold).await;
        }
        let snapshot = self
            .resource_snapshot(session.request.user_id, &session.request.request_id)
            .await?;
        if !snapshot.enabled || snapshot.generation != session.request.config_generation {
            return Err(fenced());
        }
        let start = snapshot
            .records
            .iter()
            .find_map(|r| match r {
                Record::Start(s)
                    if s.user_id == session.request.user_id
                        && s.request_id == session.request.request_id =>
                {
                    Some(s)
                }
                _ => None,
            })
            .ok_or_else(fenced)?;
        if start.phase.terminal() || start.worker.as_ref() != Some(&self.resource_worker()) {
            return Err(fenced());
        }
        if !snapshot.records.iter().any(|r| {
            matches!(r, Record::Ingest(i) if
            Some(&i.id) == start.ingest_id.as_ref() && i.epoch == start.epoch &&
            i.worker == self.resource_worker() && i.expires_at_ms > now_ms() && !i.draining)
        }) {
            return Err(fenced());
        }
        Ok(())
    }

    pub(super) fn transport_authority(&self) -> TransportAuthority {
        TransportAuthority {
            store: Arc::clone(&self.store),
            worker: self.resource_worker(),
            serving: self.serving.clone(),
        }
    }
}

/// Only these authority objects are needed by a tuner worker. In particular,
/// retaining them never retains LiveTvManager or its original capture root.
pub(super) struct TransportAuthority {
    store: Arc<dyn Store>,
    worker: Worker,
    serving: LiveTvAuthority,
}
impl TransportAuthority {
    pub(super) async fn resource_transport_release(&self, ingest: &ledger::Ingest) {
        settle_transport(
            self.store.as_ref(),
            &ingest.id,
            Some(ingest.epoch),
            &ingest.worker,
        )
        .await;
    }

    pub(super) async fn resource_transport_ingest(
        &self,
        transport: &dvr::DvrTransport,
        ingest_id: &str,
        epoch: i64,
    ) -> Result<(tokio::time::Instant, ledger::Ingest), LiveTvError> {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(ledger::LEASE_MS as u64);
        let snapshot = tokio::time::timeout_at(
            deadline,
            self.store.live_tv_resource_snapshot(0, "", now_ms()),
        )
        .await
        .map_err(|_| fenced())?
        .map_err(store_error)?;
        let ingest = snapshot
            .records
            .into_iter()
            .find_map(|r| match r {
                Record::Ingest(i)
                    if i.id == ingest_id
                        && i.epoch == epoch
                        && i.device_id == transport.device_id
                        && i.channel_id == transport.channel.id
                        && i.generation == transport.generation
                        && i.worker == self.worker =>
                {
                    Some(i)
                }
                _ => None,
            })
            .ok_or_else(fenced)?;
        Ok((deadline, ingest))
    }

    pub(super) async fn resource_transport_admit(
        &self,
        deadline: tokio::time::Instant,
        ingest: &ledger::Ingest,
    ) -> Result<ledger::Ingest, LiveTvError> {
        let result = tokio::time::timeout_at(
            deadline,
            self.store.live_tv_resource_command(
                Command::Renew {
                    ingest_id: ingest.id.clone(),
                    epoch: ingest.epoch,
                    revision: ingest.revision,
                    worker: self.worker.clone(),
                },
                now_ms(),
            ),
        )
        .await
        .map_err(|_| fenced())?
        .map_err(store_error)?;
        let next = match result {
            Outcome::Record(Record::Ingest(i))
                if !i.draining && tokio::time::Instant::now() < deadline =>
            {
                i
            }
            _ => return Err(fenced()),
        };
        Ok(next)
    }

    /// The lease RPC starts the monotonic deadline. Neither a late reply nor a
    /// stalled database can extend a socket's local authority.
    pub(super) async fn resource_transport_lease(
        &self,
        transport: &dvr::DvrTransport,
        mut valid_until: tokio::time::Instant,
        mut ingest: ledger::Ingest,
    ) -> Result<(), LiveTvError> {
        let worker = self.worker.clone();
        loop {
            let began = tokio::time::Instant::now();
            let deadline = valid_until.min(began + Duration::from_millis(ledger::LEASE_MS as u64));
            let outcome = tokio::time::timeout_at(
                deadline,
                self.store.live_tv_resource_command(
                    Command::Renew {
                        ingest_id: ingest.id.clone(),
                        epoch: ingest.epoch,
                        revision: ingest.revision,
                        worker: worker.clone(),
                    },
                    now_ms(),
                ),
            )
            .await
            .map_err(|_| fenced())?
            .map_err(store_error)?;
            ingest = match outcome {
                Outcome::Record(Record::Ingest(i)) => i,
                _ => return Err(fenced()),
            };
            if tokio::time::Instant::now() >= deadline
                || !self.serving.running(transport.owner_serving_generation)
            {
                return Err(fenced());
            }
            valid_until = began + Duration::from_millis(ledger::LEASE_MS as u64);
            tokio::select! {
                _ = transport.cancel.cancelled() => return Ok(()),
                _ = tokio::time::sleep_until(began + Duration::from_secs(5)) => {},
            }
        }
    }
}

/// A local owner calls this after it has proved that the original tuner body
/// never opened or has closed. The receipt has no lease deadline. Applied,
/// Absent and Fenced all commit deletion of this exact physical receipt.
async fn settle_transport(
    store: &dyn ledger::LiveTvResourceStore,
    ingest_id: &str,
    epoch: Option<i64>,
    worker: &Worker,
) {
    let command = match epoch {
        Some(epoch) => Command::Release {
            ingest_id: ingest_id.to_owned(),
            epoch,
            worker: worker.clone(),
        },
        None => Command::ReconcileUnopenedViewer {
            ingest_id: ingest_id.to_owned(),
            worker: worker.clone(),
        },
    };
    let mut log_retry = true;
    loop {
        if matches!(
            tokio::time::timeout(
                Duration::from_secs(2),
                store.live_tv_resource_command(command.clone(), now_ms()),
            )
            .await,
            Ok(Ok(Outcome::Applied | Outcome::Absent | Outcome::Fenced))
        ) {
            return;
        }
        if log_retry {
            tracing::warn!(
                ingest_id,
                ?epoch,
                "retrying closed tuner custody settlement"
            );
            log_retry = false;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

impl LiveTvManager {
    pub(super) async fn resource_capture(
        &self,
        id: &str,
    ) -> Result<Option<ledger::Capture>, LiveTvError> {
        Ok(
            match self
                .store
                .live_tv_resource_lookup(&format!("capture:{id}"), now_ms())
                .await
                .map_err(store_error)?
            {
                Some(Record::Capture(c)) => Some(c),
                _ => None,
            },
        )
    }
    pub(super) fn prepare_capture_claim(
        &self,
        live: &LiveTvConfig,
        dvr: &DvrConfig,
        row: &plurx_core::dvr::DvrRecording,
        device: &str,
        base: &Path,
        storage_id: String,
    ) -> (CaptureAuthority, Command) {
        let capture = ledger::Capture {
            recording_id: row.id.clone(),
            epoch: 0,
            worker: self.resource_worker(),
            ingest_id: String::new(),
            ingest_epoch: 0,
            storage_id,
            base_path: base.to_string_lossy().into_owned(),
            generation: live.generation,
            expires_at_ms: 0,
            stopped: false,
            deleted: false,
            finalizer: None,
            finalizer_epoch: 0,
            published_path: None,
        };
        (
            CaptureAuthority {
                store: Arc::clone(&self.store),
                worker: capture.worker.clone(),
                #[cfg(test)]
                at_ms: None,
            },
            Command::ClaimCapture {
                capture,
                ingest_id: uuid::Uuid::new_v4().simple().to_string(),
                limit: live.max_sessions,
                reserve: dvr.tuner_reserve,
                device_id: device.into(),
                channel_id: row.channel_id.clone(),
            },
        )
    }
    pub(super) fn validate_capture_claim(
        &self,
        claim: &ledger::Capture,
    ) -> Result<(), LiveTvError> {
        if claim.worker != self.resource_worker() {
            return Err(fenced());
        }
        Ok(())
    }
    pub(super) async fn resource_finalize(
        &self,
        id: &str,
        storage_id: String,
    ) -> Result<ledger::Capture, LiveTvError> {
        let legacy = self
            .store
            .get_dvr_recording(id)
            .await
            .map_err(store_error)?
            .and_then(|row| {
                let base_path = row.path.as_deref()?.strip_suffix(".ts")?.to_owned();
                Some(ledger::Capture {
                    recording_id: id.into(),
                    epoch: row.attempt,
                    worker: self.resource_worker(),
                    ingest_id: String::new(),
                    ingest_epoch: 0,
                    storage_id: storage_id.clone(),
                    base_path,
                    generation: 0,
                    expires_at_ms: 0,
                    stopped: true,
                    deleted: false,
                    finalizer: None,
                    finalizer_epoch: 0,
                    published_path: None,
                })
            });
        match self
            .store
            .live_tv_resource_command(
                Command::ClaimFinalizer {
                    recording_id: id.into(),
                    worker: self.resource_worker(),
                    storage_id,
                    legacy,
                },
                now_ms(),
            )
            .await
            .map_err(store_error)?
        {
            Outcome::Record(Record::Capture(c)) => Ok(c),
            _ => Err(fenced()),
        }
    }
    pub(super) async fn resource_finalize_lease(
        &self,
        claim: &ledger::Capture,
        mut deadline: tokio::time::Instant,
    ) -> Result<(), LiveTvError> {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let began = tokio::time::Instant::now();
            let result = tokio::time::timeout_at(
                deadline,
                self.store.live_tv_resource_command(
                    Command::RenewFinalizer {
                        recording_id: claim.recording_id.clone(),
                        worker: self.resource_worker(),
                        epoch: claim.finalizer_epoch,
                    },
                    now_ms(),
                ),
            )
            .await
            .map_err(|_| fenced())?
            .map_err(store_error)?;
            if !matches!(result, Outcome::Record(Record::Capture(_)))
                || tokio::time::Instant::now() >= deadline
            {
                return Err(fenced());
            }
            deadline = began + Duration::from_millis(ledger::LEASE_MS as u64);
        }
    }

    pub(super) async fn resource_publish(
        &self,
        claim: &ledger::Capture,
        path: &Path,
        bytes: i64,
        gap_s: i64,
        stopped_by: Option<i64>,
    ) -> Result<(), LiveTvError> {
        match self
            .store
            .live_tv_resource_command(
                Command::PublishCapture {
                    recording_id: claim.recording_id.clone(),
                    worker: self.resource_worker(),
                    epoch: claim.finalizer_epoch,
                    path: path.to_string_lossy().into_owned(),
                    bytes,
                    gap_s,
                    stopped_by,
                },
                now_ms(),
            )
            .await
            .map_err(store_error)?
        {
            Outcome::Applied => Ok(()),
            _ => Err(fenced()),
        }
    }
}

// Original SQL work holds only Store and its exact worker incarnation; it
// cannot retain LiveTvManager -> CaptureOwners -> original task backedges.
#[derive(Clone)]
pub(super) struct CaptureAuthority {
    store: Arc<dyn Store>,
    pub(super) worker: Worker,
    #[cfg(test)]
    pub(super) at_ms: Option<i64>,
}
impl CaptureAuthority {
    pub(super) async fn settle_unopened_transport(&self, ingest_id: &str, epoch: Option<i64>) {
        settle_transport(self.store.as_ref(), ingest_id, epoch, &self.worker).await;
    }

    pub(super) async fn execute(
        &self,
        command: Command,
    ) -> Result<Outcome, plurx_core::error::StoreError> {
        let at_ms = now_ms();
        #[cfg(test)]
        let at_ms = self.at_ms.unwrap_or(at_ms);
        self.store.live_tv_resource_command(command, at_ms).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct ReleaseStore(std::sync::Mutex<Vec<Command>>);

    #[async_trait::async_trait]
    impl ledger::LiveTvResourceStore for ReleaseStore {
        async fn live_tv_resource_command(
            &self,
            command: Command,
            _now_ms: i64,
        ) -> Result<Outcome, plurx_core::error::StoreError> {
            let attempt = {
                let mut commands = self.0.lock().expect("observed Release commands");
                commands.push(command);
                commands.len()
            };
            match attempt {
                1 => std::future::pending().await,
                2 => Err(plurx_core::error::StoreError::Task(
                    "response lost after Release".into(),
                )),
                _ => Ok(Outcome::Absent),
            }
        }

        async fn live_tv_resource_lookup(
            &self,
            _key: &str,
            _now_ms: i64,
        ) -> Result<Option<Record>, plurx_core::error::StoreError> {
            unreachable!("exact settlement only uses the original Release command")
        }

        async fn live_tv_resource_snapshot(
            &self,
            _user_id: i64,
            _request_id: &str,
            _now_ms: i64,
        ) -> Result<ledger::Snapshot, plurx_core::error::StoreError> {
            unreachable!("exact settlement only uses the original Release command")
        }
    }

    #[tokio::test(start_paused = true)]
    async fn closed_transport_retries_the_exact_release_after_timeout_and_store_error() {
        let store = ReleaseStore::default();
        let ingest_id = "original-ingest";
        let worker = Worker {
            node_id: "original-node".into(),
            boot_id: "original-boot".into(),
        };
        settle_transport(&store, ingest_id, Some(3), &worker).await;

        let commands = store.0.lock().expect("observed original Release retries");
        assert_eq!(commands.len(), 3);
        for command in commands.iter() {
            assert!(matches!(command, Command::Release {
                ingest_id: id,
                epoch: 3,
                worker: original_worker,
            } if id == ingest_id && original_worker == &worker));
        }
    }
}
