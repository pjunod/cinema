//! One bounded owned translation operation at a time on the serving worker.
use super::{artifacts, profile, runtime, Manager, StoreError, TranslationQuery, TranslationRead};
use crate::background_jobs::{ActiveBackgroundJob, JobFence};
use plurx_core::store::{
    background_jobs::{
        CandidateQuery, ClaimBlock, ClaimJob, EnqueueJob, JobKind, JobPayload, JobRequest,
        JobSettlement,
    },
    subtitle_translation::{RangeRecipe, SourceProofKind, SourceRevision, TranslationProfile},
    subtitle_translation_mutation::{TranslationAction, TranslationMutation},
    Store,
};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub(super) async fn read(
    store: &dyn Store,
    query: TranslationQuery,
) -> Result<Vec<Value>, StoreError> {
    tokio::time::timeout(
        Duration::from_secs(2),
        store.read_subtitle_translation(TranslationRead {
            user_id: 0,
            now_ms: crate::clock::clock_ms(),
            query,
        }),
    )
    .await
    .map_err(|_| StoreError::Task("worker_observation_unavailable".into()))?
}

pub(super) fn number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}
fn demand_wants(d: &Value, core: i64, width: i64) -> bool {
    let current = number(&d["position_ms"]).unwrap_or(0) / width;
    let ahead = (d["playback_rate"].as_f64().unwrap_or(1.0) as i64 + 1).min(2);
    core >= current && core <= current + ahead
}
#[derive(Clone, Copy)]
enum SpeechDemand {
    Viewer,
    Finish,
}

async fn interested(
    store: &dyn Store,
    source: &JobPayload,
    running_job: Option<&str>,
) -> Result<bool, StoreError> {
    if matches!(source, JobPayload::SubtitleTranslationRange { .. }) {
        if let Some(job_id) = running_job {
            return Ok(read(
                store,
                TranslationQuery::RangeInterest {
                    job_id: job_id.into(),
                },
            )
            .await?
            .first()
            .is_some_and(|row| row["interested"] == true));
        }
    }
    Ok(speech_demand(store, source).await?.is_some())
}

async fn speech_demand(
    store: &dyn Store,
    source: &JobPayload,
) -> Result<Option<SpeechDemand>, StoreError> {
    let (op, epoch, core) = match source {
        JobPayload::SubtitleTranslationPrepare {
            operation_id,
            operation_epoch,
            ..
        } => (operation_id, *operation_epoch, None),
        JobPayload::SubtitleTranslationRange { recipe, .. } => (
            &recipe.operation_id,
            recipe.operation_epoch,
            Some((recipe.core_index, i64::from(recipe.profile.core_ms))),
        ),
        _ => return Ok(None),
    };
    let demands = read(
        store,
        TranslationQuery::LiveDemands {
            operation_id: op.clone(),
            operation_epoch: epoch,
        },
    )
    .await?;
    if demands
        .iter()
        .any(|d| core.is_none_or(|(index, width)| demand_wants(d, index, width)))
    {
        return Ok(Some(SpeechDemand::Viewer));
    }
    Ok(read(
        store,
        TranslationQuery::Operation {
            operation_id: op.clone(),
        },
    )
    .await?
    .first()
    .is_some_and(|row| {
        row["finish_requested"] == true
            && number(&row["operation_epoch"]) == Some(epoch)
            && !matches!(
                row["state"].as_str(),
                Some("complete" | "failed" | "stopped")
            )
    })
    .then_some(SpeechDemand::Finish))
}

/// The revision key and proof of the source binding this node's current boot
/// holds for the operation's epoch, which the store requires before it
/// accepts the operation's published cues.
pub(super) async fn this_boot_binding(
    store: &dyn Store,
    boot: super::WorkerBoot<'_>,
    asset_id: &str,
    operation_id: &str,
    epoch: i64,
) -> Result<Option<(String, SourceProofKind)>, StoreError> {
    Ok(read(
        store,
        TranslationQuery::SourceBinding {
            asset_id: asset_id.into(),
            node_id: boot.node_id.to_owned(),
        },
    )
    .await?
    .iter()
    .find(|b| {
        b["operation_id"] == operation_id
            && number(&b["operation_epoch"]) == Some(epoch)
            && b["boot_id"] == boot.boot_id
            && b["preparation_ready"] == true
    })
    .and_then(|b| {
        Some((
            b["source_sha256"].as_str()?.to_owned(),
            serde_json::from_value(b["source_proof_kind"].clone()).ok()?,
        ))
    }))
}

/// Whether this boot bound the operation's current epoch to its own
/// node-local proof keyed by `key`, ready or not. A retried preparation
/// clears readiness but keeps the binding it is about to replace.
async fn this_boot_bound(
    store: &dyn Store,
    boot: super::WorkerBoot<'_>,
    asset_id: &str,
    operation_id: &str,
    epoch: i64,
    key: &str,
) -> Result<bool, StoreError> {
    Ok(read(
        store,
        TranslationQuery::SourceBinding {
            asset_id: asset_id.into(),
            node_id: boot.node_id.to_owned(),
        },
    )
    .await?
    .iter()
    .any(|b| {
        b["operation_id"] == operation_id
            && number(&b["operation_epoch"]) == Some(epoch)
            && b["boot_id"] == boot.boot_id
            && b["source_sha256"] == key
            && b["source_proof_kind"] == "local"
    }))
}

/// Whether this boot's binding of the preparation's current epoch is a
/// confirmed one for the held object `held` under `key`: the store keeps an
/// unconfirmed bind onto that binding confirmed.
async fn confirmed_here(
    worker: &super::LocalWorker<'_>,
    source: &JobPayload,
    key: &str,
    held: &runtime::VerifiedSource,
) -> Result<bool, StoreError> {
    let JobPayload::SubtitleTranslationPrepare {
        operation_id,
        operation_epoch,
        ..
    } = source
    else {
        return Ok(false);
    };
    let op = read(
        worker.store.as_ref(),
        TranslationQuery::Operation {
            operation_id: operation_id.clone(),
        },
    )
    .await?;
    let Some(asset) = op.first().and_then(|op| op["asset_id"].as_str()) else {
        return Ok(false);
    };
    let identity = artifacts::identity_key(held.identity());
    let boot = worker.boot();
    Ok(read(
        worker.store.as_ref(),
        TranslationQuery::SourceBinding {
            asset_id: asset.into(),
            node_id: boot.node_id.to_owned(),
        },
    )
    .await?
    .iter()
    .any(|b| {
        b["operation_id"] == operation_id.as_str()
            && number(&b["operation_epoch"]) == Some(*operation_epoch)
            && b["boot_id"] == boot.boot_id
            && b["source_sha256"] == key
            && b["local_identity"] == identity.as_str()
            && b["unconfirmed"].is_null()
    }))
}

/// Whether this node's current boot holds the source binding the store
/// requires before it accepts this operation's published cues.
async fn bound_this_boot(
    store: &dyn Store,
    boot: super::WorkerBoot<'_>,
    asset_id: &str,
    operation_id: &str,
    epoch: i64,
) -> Result<bool, StoreError> {
    Ok(
        this_boot_binding(store, boot, asset_id, operation_id, epoch)
            .await?
            .is_some(),
    )
}

/// Existing signed node observations decide availability; no new liveness timer.
fn incumbent_unavailable(
    owner: Option<crate::subtitle_models::OwnerAvailability>,
    now: i64,
) -> bool {
    owner.is_none_or(|worker| {
        !worker.accepting_work
            || worker.observed_at_ms > now.saturating_add(5_000)
            || worker.observed_at_ms < now.saturating_sub(30_000)
    })
}

/// An accepted mutation stays accepted even when peer observation times out.
/// A later heartbeat or scheduling pass can retry the same fenced recovery.
pub async fn reconcile_after_demand(state: &Manager<'_>, operation_id: &str, user_id: i64) {
    if !matches!(
        tokio::time::timeout(
            Duration::from_secs(4),
            reconcile_producer(state, operation_id, user_id, Incumbent::Keeps)
        )
        .await,
        Ok(Ok(_))
    ) {
        tracing::debug!("caption producer reconciliation deferred");
    }
    state.worker.models.translation.wake.notify_one();
}

/// How long a requested finish may gain nothing on a live producer before an
/// idle peer takes it. A takeover restarts this clock, so two nodes cannot
/// pass one finish back and forth faster than this, nor fill its requester's
/// receipt quota with moves.
const FINISH_WAIT_LIMIT_MS: i64 = 30 * 60 * 1000;

/// The limit while the finish holds captions that a move would discard. The
/// producer's whole-file hash makes them transferable and needs no heavy turn,
/// so only a hash that failed or was lost to a restart takes this long.
const UNTRANSFERABLE_WAIT_LIMIT_MS: i64 = 2 * 60 * 60 * 1000;

/// Whether a live, accepting producer keeps the operation it holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Incumbent {
    Keeps,
    /// The finish waited past its limit and this node is idle,
    /// so the producer keeps it only while a job of it is running.
    YieldsWaitingFinish,
}

/// Whether this node could start a peer's finish at once: no viewer job, a
/// free heavy turn, and no translation work of its own.
async fn idle_for_a_peer_finish(state: &Manager<'_>) -> Result<bool, StoreError> {
    if state.worker.models.translation.viewer_is_running()
        || !state.worker.transcode.heavy_turn_is_free()
    {
        return Ok(false);
    }
    Ok(read(
        state.worker.store.as_ref(),
        TranslationQuery::WorkerOperations {
            node_id: state.worker.node_id.to_owned(),
            after: None,
        },
    )
    .await?
    .is_empty())
}

/// A producer can be live yet busy for hours with other heavy work, while a
/// peer has nothing to do. An idle node takes the longest-waiting finish it
/// can run, one per sweep; the store's fence settles a race between peers.
async fn take_waiting_finish(state: &Manager<'_>, peers: &[Value]) -> Result<(), StoreError> {
    let now = crate::clock::clock_ms();
    let mut waiting: Vec<_> = peers
        .iter()
        .filter_map(|op| {
            let limit = if op["untransferable"] == false {
                FINISH_WAIT_LIMIT_MS
            } else {
                UNTRANSFERABLE_WAIT_LIMIT_MS
            };
            let since = number(&op["waiting_since_ms"])
                .filter(|since| now.saturating_sub(*since) > limit)?;
            Some((
                since,
                op["operation_id"].as_str()?,
                number(&op["requested_by"])?,
            ))
        })
        .collect();
    if waiting.is_empty() || !idle_for_a_peer_finish(state).await? {
        return Ok(());
    }
    waiting.sort_unstable();
    for (since, id, user) in waiting {
        let taken = tokio::time::timeout(
            Duration::from_secs(4),
            reconcile_producer(state, id, user, Incumbent::YieldsWaitingFinish),
        )
        .await;
        if matches!(taken, Ok(Ok(true))) {
            tracing::info!(
                operation_id = id,
                waited_ms = crate::clock::clock_ms().saturating_sub(since),
                "took a requested subtitle finish that waited on a busy peer"
            );
            break;
        }
    }
    Ok(())
}

/// A finish can outlive both its viewers and its original producer. Probe the
/// bounded active set on the library scheduler, outside the viewer claim loop.
pub async fn reconcile_peer_finishes(state: &Manager<'_>) -> Result<(), StoreError> {
    use futures_util::{stream, StreamExt};
    let peers = read(
        state.worker.store.as_ref(),
        TranslationQuery::PeerFinishes {
            local_node_id: state.worker.node_id.to_owned(),
        },
    )
    .await?;
    stream::iter(&peers)
        .for_each_concurrent(4, |op| async move {
            if let (Some(id), Some(user)) =
                (op["operation_id"].as_str(), number(&op["requested_by"]))
            {
                reconcile_after_demand(state, id, user).await;
            }
        })
        .await;
    take_waiting_finish(state, &peers).await
}

/// A fresh accepted Create/Demand may recover only its own operation on this
/// qualified receiver. Root Stop epochs, viewer demands and cached bytes stay intact.
/// Returns whether this node now holds the operation because of this call.
async fn reconcile_producer(
    state: &Manager<'_>,
    operation_id: &str,
    user_id: i64,
    incumbent: Incumbent,
) -> Result<bool, StoreError> {
    // Only a node that may run the preparation takes the work; a learner
    // never does (owner, 2026-12-19). Viewer demand reaches this path
    // without the library sweep's execution check.
    if !state
        .worker
        .authority
        .may_execute_job(JobKind::SubtitleTranslationPrepare)
        .await
    {
        return Ok(false);
    }
    let Some(op) = read(
        state.worker.store.as_ref(),
        TranslationQuery::Operation {
            operation_id: operation_id.into(),
        },
    )
    .await?
    .pop() else {
        return Ok(false);
    };
    if op["cached_complete"] == true
        || matches!(
            op["state"].as_str(),
            Some("stopped" | "failed" | "complete")
        )
    {
        return Ok(false);
    }
    let Some(epoch) = number(&op["operation_epoch"]) else {
        return Ok(false);
    };
    let Some(view) = number(&op["view_revision"]) else {
        return Ok(false);
    };
    let Some(target) = op["target_node_id"].as_str() else {
        return Ok(false);
    };
    let Some(preparation) = op["preparation_job_id"].as_str() else {
        return Ok(false);
    };
    if target != state.worker.node_id {
        // A learner never keeps AI subtitle work (owner, 2026-12-19), even
        // one whose older binary still claims it, so its fresh observation
        // does not count: the fenced retarget below moves the work to this
        // voter. A failed roster read defers, like a failed peer read.
        let Ok(learner) = state.owners.learner(target).await else {
            return Ok(false);
        };
        if !learner {
            let Ok(outcome) = state.owners.owner(target).await else {
                return Ok(false);
            };
            let yields = incumbent == Incumbent::YieldsWaitingFinish
                && !matches!(
                    op["active_job"]["state"].as_str(),
                    Some("running" | "cancelling")
                );
            if !yields && !incumbent_unavailable(outcome, crate::clock::clock_ms()) {
                return Ok(false);
            }
        }
    } else if op["preparation_state"] == "queued"
        || op["preparation_state"] == "running"
            && op["preparation_owner_boot_id"] == state.worker.models.boot_id.as_str()
    {
        return Ok(false);
    }
    let Some(file_id) = number(&op["file_id"]) else {
        return Ok(false);
    };
    let Some(file) = state.worker.store.get_file(file_id).await? else {
        return Ok(false);
    };
    if op["source_size"].as_str() != Some(file.size.to_string().as_str())
        || op["source_mtime"].as_str() != Some(file.mtime.to_string().as_str())
    {
        return Ok(false);
    }
    let profile: TranslationProfile = serde_json::from_value(op["profile"].clone())
        .map_err(|_| StoreError::Task("worker_observation_unavailable".into()))?;
    if target == state.worker.node_id
        && state
            .worker
            .models
            .translation
            .cached(&file)
            .await
            .is_some()
    {
        if let Some(asset) = op["asset_id"].as_str() {
            if bound_this_boot(
                state.worker.store.as_ref(),
                state.worker.boot(),
                asset,
                operation_id,
                epoch,
            )
            .await?
            {
                return Ok(false);
            }
        }
    }
    if super::eligible_local_worker(&state.worker, &file, &profile)
        .await
        .is_err()
    {
        return Ok(false);
    }
    let now = crate::clock::clock_ms();
    let action = TranslationAction::Retarget {
        operation_id: operation_id.into(),
        expected_operation_epoch: epoch,
        expected_view_revision: view,
        expected_preparation_job_id: preparation.into(),
        expected_target_node_id: target.into(),
        target_node_id: state.worker.node_id.to_owned(),
    };
    let request_id = uuid::Uuid::new_v4().to_string();
    let request_digest = plurx_core::store::subtitle_translation::digest(
        &serde_json::to_value(&action)
            .map_err(|_| StoreError::Task("worker_observation_unavailable".into()))?,
    )?;
    let result = state
        .worker
        .store
        .mutate_subtitle_translation(TranslationMutation {
            user_id,
            request_id,
            request_digest,
            now_ms: now,
            intent_expires_at_ms: now + 60_000,
            action,
        })
        .await?;
    let accepted = result["outcome"] == "accepted";
    if accepted {
        state.worker.models.translation.wake.notify_one();
    }
    Ok(accepted)
}

async fn queue_range(
    state: &Manager<'_>,
    recipe: RangeRecipe,
    producer_preparation_job_id: String,
    range_revision: i64,
    priority: u8,
) -> Result<(), StoreError> {
    recipe.validate()?;
    // The range finishes the accepted translation operation it belongs to.
    let parent = recipe.operation_id.clone();
    let now = crate::clock::clock_ms();
    let id = uuid::Uuid::new_v4().to_string();
    let digest = plurx_core::store::subtitle_translation::digest(
        &serde_json::to_value(&recipe)
            .map_err(|_| StoreError::Task("worker_observation_unavailable".into()))?,
    )?;
    let dedupe_key = format!(
        "translation-range:{}:{}:{}:{range_revision}",
        recipe.operation_id, recipe.operation_epoch, recipe.core_index
    );
    state
        .worker
        .store
        .enqueue_continuation(
            EnqueueJob {
                id: id.clone(),
                payload: JobPayload::SubtitleTranslationRange {
                    file_id: recipe.source.file_id,
                    recipe,
                    producer_preparation_job_id,
                    target_node_id: state.worker.node_id.to_owned(),
                },
                dedupe_key,
                priority,
                not_before_ms: now,
                now_ms: now,
                request: JobRequest {
                    scope: "subtitle-translation-range".into(),
                    request_id: id,
                    request_digest: digest.clone(),
                    consumer_kind: "subtitle_translation_range".into(),
                    consumer_ref: digest,
                    target_node_id: Some(state.worker.node_id.to_owned()),
                    deadline_ms: None,
                    retain_identity: false,
                },
            },
            &parent,
        )
        .await?;
    Ok(())
}

/// Enqueue one missing core, serving any playhead window before finishing a
/// track in the background.
async fn schedule(state: &Manager<'_>) -> Result<bool, StoreError> {
    schedule_operations(state, None).await
}

/// [`schedule`], or with `only` the viewer window of that one operation: it
/// reads the first page of this node's operations without moving the
/// cursor or the rotations, never queues a finish core and never
/// re-prepares a producer.
pub(super) async fn schedule_operations(
    state: &Manager<'_>,
    only: Option<&str>,
) -> Result<bool, StoreError> {
    let after = match only {
        Some(_) => None,
        None => state
            .worker
            .models
            .translation
            .operation_cursor
            .read()
            .await
            .clone(),
    };
    let mut ops = read(
        state.worker.store.as_ref(),
        TranslationQuery::WorkerOperations {
            node_id: state.worker.node_id.to_owned(),
            after,
        },
    )
    .await?;
    if let Some(operation_id) = only {
        ops.retain(|op| op["operation_id"] == operation_id);
    } else {
        let next = (ops.len() > 32).then(|| {
            ops[31]["operation_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        });
        *state
            .worker
            .models
            .translation
            .operation_cursor
            .write()
            .await = next;
    }
    ops.truncate(32);
    let demanded = !ops.is_empty();
    if only.is_none() && !ops.is_empty() {
        let turn = state
            .worker
            .models
            .translation
            .turn
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let len = ops.len();
        ops.rotate_left(turn % len);
    }

    let mut finish = None;
    for op in ops {
        let operation_id = op["operation_id"]
            .as_str()
            .ok_or_else(|| StoreError::Task("translation operation identity".into()))?
            .to_owned();
        let epoch = number(&op["operation_epoch"])
            .ok_or_else(|| StoreError::Task("translation epoch".into()))?;
        let profile: TranslationProfile = serde_json::from_value(op["profile"].clone())
            .map_err(|_| StoreError::Task("worker_observation_unavailable".into()))?;
        if !super::profile::registered(&profile) {
            continue;
        }
        let source: SourceRevision = serde_json::from_value(op["source"].clone())
            .map_err(|_| StoreError::Task("worker_observation_unavailable".into()))?;
        let Some(file) = tokio::time::timeout(
            Duration::from_secs(2),
            state.worker.store.get_file(source.file_id),
        )
        .await
        .map_err(|_| StoreError::Task("worker_source_unavailable".into()))??
        else {
            continue;
        };
        let translation = &state.worker.models.translation;
        let binding = match op["asset_id"].as_str().zip(translation.cached(&file).await) {
            Some((asset, held)) => this_boot_binding(
                state.worker.store.as_ref(),
                state.worker.boot(),
                asset,
                &operation_id,
                epoch,
            )
            .await?
            .filter(|(key, proof)| translation.vouches(&held, *proof, key))
            .map(|(key, proof)| (asset, key, proof)),
            None => None,
        };
        let (asset, key, proof) = match binding {
            Some(bound) => bound,
            _ => {
                if let Some(requested_by) =
                    number(&op["finish_requested_by"]).filter(|_| only.is_none())
                {
                    // A restarted producer re-attests this operation through
                    // the same fenced source preparation as a viewer retry.
                    reconcile_producer(state, &operation_id, requested_by, Incumbent::Keeps)
                        .await?;
                }
                continue;
            }
        };
        let duration = number(&op["duration_ms"]).unwrap_or(0);
        let make_recipe = |core_index| {
            Ok::<_, StoreError>(RangeRecipe {
                asset_id: asset.into(),
                operation_id: operation_id.clone(),
                operation_epoch: epoch,
                source: source.clone(),
                source_sha256: key.clone(),
                source_proof: proof,
                profile: profile.clone(),
                audio_index: number(&op["audio_index"])
                    .ok_or_else(|| StoreError::Task("translation audio identity".into()))?,
                spoken_language: op["spoken_language"].as_str().unwrap_or_default().into(),
                duration_ms: duration,
                core_index,
            })
        };
        let preparation_job = op["preparation_job_id"]
            .as_str()
            .ok_or_else(|| StoreError::Task("translation producer missing".into()))?;
        let demands = read(
            state.worker.store.as_ref(),
            TranslationQuery::LiveDemands {
                operation_id: operation_id.clone(),
                operation_epoch: epoch,
            },
        )
        .await?;
        // Rotate the first viewer to prevent a stable UUID ordering starving a
        // second viewer. All viewers may keep a shared core alive.
        // Only the shared pass advances the rotation; a carried turn reads it.
        let turn = if only.is_none() {
            state
                .worker
                .models
                .translation
                .turn
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        } else {
            state
                .worker
                .models
                .translation
                .turn
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        for offset in 0..demands.len() {
            let d = &demands[(offset + turn) % demands.len()];
            let current = number(&d["position_ms"]).unwrap_or(0) / i64::from(profile.core_ms);
            for index in
                current..=current + (d["playback_rate"].as_f64().unwrap_or(1.0) as i64 + 1).min(2)
            {
                if index * i64::from(profile.core_ms) >= duration {
                    break;
                }
                let prior = read(
                    state.worker.store.as_ref(),
                    TranslationQuery::CoreState {
                        operation_id: operation_id.clone(),
                        operation_epoch: epoch,
                        core_index: index,
                    },
                )
                .await?;
                if prior.first().is_some_and(|r| {
                    r["accepted"] == true
                        || r["state"]
                            .as_str()
                            .is_some_and(|s| ["queued", "running", "failed"].contains(&s))
                }) {
                    continue;
                }
                queue_range(
                    state,
                    make_recipe(index)?,
                    preparation_job.into(),
                    prior
                        .first()
                        .and_then(|r| number(&r["range_revision"]))
                        .unwrap_or(0),
                    1,
                )
                .await?;
                return Ok(true);
            }
        }
        if finish.is_none() && only.is_none() {
            let next = tokio::time::timeout(
                Duration::from_secs(2),
                state.worker.store.next_translation_finish_core(
                    &operation_id,
                    epoch,
                    crate::clock::clock_ms(),
                ),
            )
            .await
            .map_err(|_| StoreError::Task("worker_observation_unavailable".into()))??;
            if let Some((index, revision)) = next {
                finish = Some((make_recipe(index)?, preparation_job.to_owned(), revision));
            }
        }
    }
    if let Some((recipe, preparation_job, revision)) = finish {
        queue_range(state, recipe, preparation_job, revision, 0).await?;
        state.worker.models.translation.background_wake.notify_one();
    }
    Ok(demanded)
}

/// How a preparation proves its source.
#[derive(Debug)]
pub(super) enum PrepareProof {
    /// The complete content digest: the operation's asset is keyed by it, or
    /// this boot already hashed the held object completely.
    Content,
    /// This boot's node-local attestation; the complete digest follows in
    /// the background and promotes the asset.
    Local,
    /// The operation's provisional asset, which an earlier boot promoted:
    /// its revision key, joined with the complete digest this boot hashed.
    Promoted { key: String },
    /// The operation's asset already records a complete digest that this
    /// boot has not hashed: this boot's attestation binds unconfirmed under
    /// the asset's own `key` and `kind`, and the background re-proof of
    /// `digest` confirms the binding or retires the asset.
    Unconfirmed {
        key: String,
        kind: SourceProofKind,
        digest: String,
    },
    /// The operation's provisional asset was attested for another object of
    /// this node and has been discarded; its operation re-proves in a new epoch.
    Discarded,
}

/// Prove the preparation's source without reading its content. A new
/// operation, or one on an unpromoted provisional asset, binds a node-local
/// attestation in milliseconds. An operation whose asset already holds a
/// complete digest binds the same attestation unconfirmed, unless this boot
/// already hashed the held object; the digest is re-proved in the background
/// on the node's promotion hash lane, which holds no heavy permit.
pub(super) async fn prepare_source(
    worker: &super::LocalWorker<'_>,
    file: &plurx_core::domain::MediaFile,
    revision: &SourceRevision,
    operation_id: &str,
    fence: &JobFence,
    cancel: &CancellationToken,
) -> Result<(Arc<runtime::VerifiedSource>, PrepareProof), StoreError> {
    let store = worker.store.as_ref();
    let op = read(
        store,
        TranslationQuery::Operation {
            operation_id: operation_id.into(),
        },
    )
    .await?
    .pop()
    .ok_or_else(|| StoreError::Task("translation operation identity".into()))?;
    let asset = op["asset_id"].as_str();
    let kind = asset.and_then(|_| {
        serde_json::from_value::<SourceProofKind>(op["source_proof_kind"].clone()).ok()
    });
    let key = op["content_revision"].as_str();
    // The complete digest the operation's asset records: its key for a
    // full-digest asset, the promoted digest of a provisional one.
    let recorded = asset.and(op["content_sha256"].as_str());
    let promoted = kind == Some(SourceProofKind::Local) && recorded.is_some();
    let translation = &worker.models.translation;
    let held = match translation.cached(file).await {
        Some(held) => held,
        None => {
            let attested = Arc::new(
                runtime::attest_local_source(worker.execution(), file, revision, fence, cancel)
                    .await?,
            );
            translation.remember(attested.clone()).await;
            attested
        }
    };
    // This boot bound the operation's provisional asset to another held
    // object: the source changed under it. A binding of another node or boot
    // is the store's to replace when this preparation binds.
    let replaced_here = match (kind, key, asset) {
        (Some(SourceProofKind::Local), Some(key), Some(asset))
            if !promoted && !translation.vouches(&held, SourceProofKind::Local, key) =>
        {
            let epoch = number(&op["operation_epoch"])
                .ok_or_else(|| StoreError::Task("translation epoch".into()))?;
            this_boot_bound(store, worker.boot(), asset, operation_id, epoch, key).await?
        }
        _ => false,
    };
    let hashed = held.content_sha256().is_some();
    let proof = match (kind, key, recorded, asset) {
        (Some(kind), Some(key), Some(digest), _) if !hashed => PrepareProof::Unconfirmed {
            key: key.to_owned(),
            kind,
            digest: digest.to_owned(),
        },
        (Some(SourceProofKind::Sha256), ..) => PrepareProof::Content,
        (Some(SourceProofKind::Local), Some(key), _, _) if promoted => PrepareProof::Promoted {
            key: key.to_owned(),
        },
        (Some(SourceProofKind::Local), _, _, Some(asset)) if replaced_here => {
            discard_provisional(store, worker.boot(), asset).await?;
            PrepareProof::Discarded
        }
        (Some(SourceProofKind::Local), ..) => PrepareProof::Local,
        _ if hashed => PrepareProof::Content,
        _ => PrepareProof::Local,
    };
    Ok((held, proof))
}

/// Retire this node's provisional asset whose attested object no longer
/// holds, and suspend its operation into a new epoch.
pub(super) async fn discard_provisional(
    store: &dyn Store,
    boot: super::WorkerBoot<'_>,
    asset_id: &str,
) -> Result<(), StoreError> {
    store
        .discard_provisional_translation_sources(
            plurx_core::store::subtitle_translation_publication::DiscardProvisionalSources {
                node_id: boot.node_id.to_owned(),
                boot_id: boot.boot_id.to_owned(),
                asset_id: Some(asset_id.into()),
                now_ms: crate::clock::clock_ms(),
            },
        )
        .await
}

/// Queue the background hash of the asset this preparation just bound under
/// `key`: the promotion of a provisional asset keyed by this boot's local
/// key (`expected` absent), or the re-proof of the digest a digest-holding
/// asset records (`expected`).
async fn enqueue_promotion(
    worker: &super::LocalWorker<'_>,
    file: &plurx_core::domain::MediaFile,
    operation_id: &str,
    key: &str,
    held: &Arc<runtime::VerifiedSource>,
    expected: Option<String>,
) -> Result<(), StoreError> {
    let Some(op) = read(
        worker.store.as_ref(),
        TranslationQuery::Operation {
            operation_id: operation_id.into(),
        },
    )
    .await?
    .pop() else {
        return Ok(());
    };
    if let (Some(asset_id), Some(epoch)) = (op["asset_id"].as_str(), number(&op["operation_epoch"]))
    {
        if op["content_revision"] == key && op["content_sha256"].as_str() == expected.as_deref() {
            super::promotion::enqueue(
                &worker.models.translation,
                super::promotion::Promotion {
                    asset_id: asset_id.into(),
                    operation_id: operation_id.into(),
                    operation_epoch: epoch,
                    revision_key: key.into(),
                    expected,
                    file: file.clone(),
                    source: held.clone(),
                },
            );
        }
    }
    Ok(())
}

pub(super) async fn execute(
    worker: &super::LocalWorker<'_>,
    source: &JobPayload,
    fence: &JobFence,
    cancel: &CancellationToken,
    admission: &crate::fragment_admission::FragmentAdmission,
) -> Result<bool, StoreError> {
    let (revision, selected) = match source {
        JobPayload::SubtitleTranslationPrepare {
            file_id,
            source_size,
            source_mtime,
            profile,
            ..
        } => (
            SourceRevision {
                file_id: *file_id,
                source_size: *source_size,
                source_mtime: *source_mtime,
            },
            profile,
        ),
        JobPayload::SubtitleTranslationRange { recipe, .. } => {
            (recipe.source.clone(), &recipe.profile)
        }
        _ => return Ok(false),
    };
    if !profile::registered(selected) {
        return Err(StoreError::Task("translation_profile_unavailable".into()));
    }
    let file = tokio::time::timeout(
        Duration::from_secs(2),
        worker.store.get_file(revision.file_id),
    )
    .await
    .map_err(|_| StoreError::Task("worker_source_unavailable".into()))??
    .filter(|f| f.size == revision.source_size && f.mtime == revision.source_mtime)
    .ok_or_else(|| StoreError::Task("source_changed".into()))?;
    let audio_index = match source {
        JobPayload::SubtitleTranslationPrepare { audio_index, .. } => *audio_index,
        JobPayload::SubtitleTranslationRange { recipe, .. } => recipe.audio_index,
        _ => unreachable!(),
    };
    super::selected_file_capability(worker.store.as_ref(), &file, audio_index)
        .await
        .map_err(|e| StoreError::Task(e.into()))?;
    let (held, proof) = match source {
        // Preparation alone proves the source and records this boot's
        // binding. A range never re-proves on its own: its publication
        // would be refused without that binding.
        JobPayload::SubtitleTranslationRange { .. } => {
            match worker.models.translation.cached(&file).await {
                Some(held) => (held, None),
                None => return Err(StoreError::Task("source_unverified".into())),
            }
        }
        JobPayload::SubtitleTranslationPrepare { operation_id, .. } => {
            let (held, proof) =
                prepare_source(worker, &file, &revision, operation_id, fence, cancel).await?;
            (held, Some(proof))
        }
        _ => return Ok(false),
    };
    if matches!(proof, Some(PrepareProof::Discarded)) {
        return Ok(false);
    }
    if !interested(
        worker.store.as_ref(),
        source,
        fence.snapshot().await.as_ref().map(|t| t.job_id.as_str()),
    )
    .await?
        || cancel.is_cancelled()
    {
        return Err(StoreError::Task("demand_expired".into()));
    }
    match source {
        JobPayload::SubtitleTranslationPrepare {
            spoken_language,
            operation_id,
            operation_epoch,
            ..
        } => {
            worker
                .models
                .translation
                .heads
                .set(operation_id, Vec::new());
            let spoken = if spoken_language == "auto" {
                let spec = profile::model_spec_for(selected)?;
                let playhead_ms = read(
                    worker.store.as_ref(),
                    TranslationQuery::LiveDemands {
                        operation_id: operation_id.clone(),
                        operation_epoch: *operation_epoch,
                    },
                )
                .await?
                .iter()
                .max_by_key(|demand| number(&demand["expires_at_ms"]))
                .and_then(|demand| number(&demand["position_ms"]));
                let detection = runtime::detect_spoken_language(
                    worker.execution(),
                    &file,
                    &held,
                    runtime::LanguageProbe {
                        audio_index,
                        admission,
                        use_vad: profile::uses_vad(selected),
                        playhead_ms,
                        task: selected.task,
                    },
                    &spec,
                    fence,
                    cancel,
                );
                tokio::pin!(detection);
                Some(tokio::select! {
                    result = &mut detection => result?,
                    () = crate::subtitle_transcription::watch_speech_capacity(worker.transcode, admission) => {
                        cancel.cancel();
                        let _ = detection.await;
                        return Err(StoreError::Task("waiting_for_playback_capacity".into()));
                    }
                })
            } else {
                None
            };
            let content = || {
                held.content_sha256()
                    .map(str::to_owned)
                    .ok_or_else(|| StoreError::Task("source_unverified".into()))
            };
            let Some(proof) = proof else {
                return Ok(false);
            };
            let (key, kind, content_sha256) = match &proof {
                PrepareProof::Content => (content()?, SourceProofKind::Sha256, None),
                PrepareProof::Local => (held.local_key().to_owned(), SourceProofKind::Local, None),
                PrepareProof::Promoted { key } => {
                    (key.clone(), SourceProofKind::Local, Some(content()?))
                }
                PrepareProof::Unconfirmed { key, kind, .. } => (key.clone(), *kind, None),
                PrepareProof::Discarded => return Ok(false),
            };
            let (resolved_language, head) =
                spoken.map(|spoken| (spoken.language, spoken.head)).unzip();
            let bound = fence
                .bind_translation_source(
                    source.clone(),
                    key.clone(),
                    kind,
                    content_sha256,
                    artifacts::identity_key(held.identity()),
                    resolved_language,
                    matches!(proof, PrepareProof::Unconfirmed { .. }),
                )
                .await?;
            if bound {
                worker
                    .models
                    .translation
                    .heads
                    .set(operation_id, head.unwrap_or_default());
                match proof {
                    PrepareProof::Promoted { key } => worker.models.translation.adopt(&held, &key),
                    PrepareProof::Local => {
                        enqueue_promotion(worker, &file, operation_id, &key, &held, None).await?
                    }
                    PrepareProof::Unconfirmed { key, digest, .. } => {
                        // Ranges run at once under the asset's key; the
                        // re-proof confirms the binding or retires the asset.
                        worker.models.translation.adopt(&held, &key);
                        // A fresh attestation of an object this boot already
                        // proved (its cached proof missed the fence open's
                        // deadline) stays confirmed: no second full hash.
                        if !confirmed_here(worker, source, &key, &held).await? {
                            enqueue_promotion(
                                worker,
                                &file,
                                operation_id,
                                &key,
                                &held,
                                Some(digest),
                            )
                            .await?
                        }
                    }
                    PrepareProof::Content | PrepareProof::Discarded => {}
                }
            }
            Ok(bound)
        }
        JobPayload::SubtitleTranslationRange { recipe, .. } => {
            if !worker
                .models
                .translation
                .vouches(&held, recipe.source_proof, &recipe.source_sha256)
            {
                return Err(StoreError::Task("source_changed".into()));
            }
            if !bound_this_boot(
                worker.store.as_ref(),
                worker.boot(),
                &recipe.asset_id,
                &recipe.operation_id,
                recipe.operation_epoch,
            )
            .await?
            {
                return Err(StoreError::Task("source_unverified".into()));
            }
            let engines = artifacts::inspect_engines()
                .await
                .map_err(StoreError::Task)?;
            let spec = profile::model_spec_for(selected)?;
            let hash = artifacts::open_model_cancellable(&worker.models.root, &spec, cancel);
            tokio::pin!(hash);
            let model = tokio::select! {result=&mut hash=>result.map_err(StoreError::Task)?,()=crate::subtitle_transcription::watch_speech_capacity(worker.transcode,admission)=>{cancel.cancel();let _=hash.await;return Err(StoreError::Task("waiting_for_playback_capacity".into()));}};
            // The current receipt must match the exact model identity opened
            // AFTER admission; metadata observed before a claim is insufficient.
            if !super::observe_worker(worker)
                .await
                .map_err(|_| StoreError::Task("worker_observation_unavailable".into()))?
                .iter()
                .any(|w| {
                    w["capabilities"].as_array().is_some_and(|caps| {
                        caps.iter().any(|c| {
                            c["status"] == "verified"
                                && c["profile_id"].as_str() == selected.id().ok().as_deref()
                        })
                    })
                })
            {
                return Err(StoreError::Task("translation_unverified".into()));
            }
            if artifacts::model_identity(&worker.models.root, &spec)
                .await
                .map_err(StoreError::Task)?
                != model.identity
            {
                return Err(StoreError::Task("artifact_changed".into()));
            }
            let proofs = crate::subtitle_models::selection::Proofs::load(
                worker.store.as_ref(),
                worker.node_id,
            )
            .await?;
            let chosen = proofs.choose(
                &worker.models.translation,
                worker.boot(),
                &spec,
                &engines,
                model.identity,
                crate::subtitle_models::selection::Work::Window,
            );
            let engine = crate::subtitle_models::selection::admitted(
                worker.transcode,
                admission,
                &engines,
                chosen,
            )
            .await;
            let job_id = fence
                .snapshot()
                .await
                .map(|token| token.job_id)
                .unwrap_or_default();
            let segment = runtime::translate_range(
                worker.execution(),
                &file,
                &held,
                recipe,
                engine,
                &model,
                fence,
                admission,
                cancel,
            )
            .await
            .map_err(|error| {
                if cancel.is_cancelled() {
                    error
                } else {
                    worker
                        .models
                        .translation
                        .attempt_error(engine, &spec.id, &job_id, error)
                }
            })?;
            if cancel.is_cancelled() {
                return Err(StoreError::Task("demand_expired".into()));
            }
            if worker.models.translation.cached(&file).await.is_none() {
                return Err(StoreError::Task("source_changed".into()));
            }
            fence
                .publish_translation_segment(source.clone(), segment)
                .await
        }
        _ => Ok(false),
    }
}

/// One page of this node's speech jobs from `cursor`, which moves past it.
async fn next_candidates(
    state: &Manager<'_>,
    cursor: &tokio::sync::RwLock<Option<plurx_core::store::background_jobs::CandidateCursor>>,
) -> Result<Vec<plurx_core::store::background_jobs::BackgroundJob>, StoreError> {
    let after = cursor.read().await.clone();
    let page = state
        .worker
        .store
        .job_candidates(CandidateQuery {
            node_id: state.worker.node_id.to_owned(),
            // Model operations, including queued legacy translation actions,
            // belong to `subtitle_models::worker_pass`.
            kinds: vec![
                JobKind::SubtitleTranslationPrepare,
                JobKind::SubtitleTranslationRange,
            ],
            after,
            now_ms: crate::clock::clock_ms(),
            limit: 32,
            admissible_only: false,
        })
        .await?;
    *cursor.write().await = page.next;
    Ok(page.jobs)
}

/// One pass of the viewer lane: schedule this node's operations and run the
/// first job a viewer waits on. Finishing a title nobody waits on is
/// [`finish_pass`], in a lane of its own: a viewer who asks while a finish
/// runs must reach the capacity queue, which is what makes the finish yield.
/// Returns whether translation has live work (a demanded operation or a
/// runnable job), which keeps the loop responsive.
pub async fn worker_pass(
    state: &Manager<'_>,
    shutdown: &CancellationToken,
) -> Result<bool, StoreError> {
    let now = crate::clock::clock_ms();
    let previous = state
        .worker
        .models
        .translation
        .maintenance_at
        .load(std::sync::atomic::Ordering::Relaxed);
    // The first pass of each boot runs this, so provisional assets an
    // earlier boot of this node attested retire before any new binding.
    // Each step runs on its own: a failed one is retried next pass and
    // never holds back the others.
    if now.saturating_sub(previous) >= 60000 {
        let maintained = state.worker.store.maintain_translation_cache(now).await;
        if let Err(error) = &maintained {
            tracing::warn!(%error, "translation cache maintenance deferred");
        }
        let discarded = state
            .worker
            .store
            .discard_provisional_translation_sources(
                plurx_core::store::subtitle_translation_publication::DiscardProvisionalSources {
                    node_id: state.worker.node_id.to_owned(),
                    boot_id: state.worker.models.boot_id.clone(),
                    asset_id: None,
                    now_ms: now,
                },
            )
            .await;
        if let Err(error) = &discarded {
            tracing::warn!(%error, "earlier-boot provisional translation sources not yet retired");
        }
        if maintained.is_ok() && discarded.is_ok() {
            state
                .worker
                .models
                .translation
                .maintenance_at
                .store(now, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let scheduled = schedule(state).await;
    if let Err(error) = super::promotion::pass(&state.worker).await {
        tracing::warn!(%error, "provisional translation source promotion deferred");
    }
    let demanded = scheduled?;
    let authority = Arc::clone(&state.worker.authority);
    let candidates =
        next_candidates(state, &state.worker.models.translation.candidate_cursor).await?;
    for candidate in candidates {
        let Some((source, SpeechDemand::Viewer)) =
            ready_candidate(state, shutdown, &authority, &candidate).await?
        else {
            continue;
        };
        if !may_ask_for_a_turn(reader_block(state, &candidate, &source).await?) {
            continue;
        }
        let _running = state.worker.models.translation.viewer_running.lock().await;
        let waited = std::time::Instant::now();
        let admission = state
            .worker
            .transcode
            .admit_progressive_speech(shutdown)
            .await
            .filter(|a| state.worker.transcode.speech_capacity_available(a));
        let waited = waited.elapsed();
        state.worker.models.translation.ttfc.permit_wait(
            super::ttfc::Kind::Audio,
            waited,
            admission.is_some(),
        );
        let Some(admission) = admission else {
            continue;
        };
        let admission = Arc::new(admission);
        let mut ran = run_admitted(
            state,
            shutdown,
            &authority,
            &candidate,
            &source,
            Arc::clone(&admission),
            Some(waited),
        )
        .await?;
        if ran == Ran::Progressed && matches!(source, JobPayload::SubtitleTranslationPrepare { .. })
        {
            // Best effort: the preparation's progress stands, and
            // the pass reports it (and wakes the loop) either way.
            match first_range_on_prepared_turn(state, shutdown, &authority, &source, admission)
                .await
            {
                Ok(Some(range)) => ran = range,
                Ok(None) => {}
                Err(error) => {
                    tracing::debug!(%error, "carrying a viewer turn into its first range stopped");
                }
            }
        }
        if ran != Ran::Refused {
            wake_after_viewer_progress(
                &state.worker.models.translation.wake,
                ran == Ran::Progressed,
            );
            return Ok(true);
        }
    }
    Ok(demanded)
}

/// How one pass of the background lane ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinishPass {
    /// Nothing to finish.
    Idle,
    /// A finish waits for a viewer's job, a disk reader or capacity, or ended
    /// without progress.
    Blocked,
    /// A finish ran, or its state changed.
    Ran,
}

/// One pass of the background lane: finish a title whose viewer has left.
/// It gives way to viewers twice over: it starts nothing while a viewer's job
/// runs or can run here, and a running finish yields when a viewer queues for
/// its capacity (`watch_speech_capacity`).
pub async fn finish_pass(
    state: &Manager<'_>,
    shutdown: &CancellationToken,
) -> Result<FinishPass, StoreError> {
    if state.worker.models.translation.viewer_is_running() {
        return Ok(FinishPass::Blocked);
    }
    let authority = Arc::clone(&state.worker.authority);
    let candidates = next_candidates(state, &state.worker.models.translation.finish_cursor).await?;
    let mut finish = None;
    for candidate in candidates {
        let Some((source, demand)) =
            ready_candidate(state, shutdown, &authority, &candidate).await?
        else {
            continue;
        };
        let block = reader_block(state, &candidate, &source).await?;
        match demand {
            SpeechDemand::Viewer if may_ask_for_a_turn(block) => return Ok(FinishPass::Blocked),
            SpeechDemand::Viewer => {}
            SpeechDemand::Finish => {
                if block.is_some() {
                    want_finish_reader(
                        state.worker.store.as_ref(),
                        state.worker.transcode,
                        state.worker.node_id,
                        &candidate.id,
                    )
                    .await;
                }
                if !matches!(finish, Some((true, _))) {
                    consider_finish(&mut finish, candidate, block);
                }
            }
        }
    }
    let Some((_, candidate)) = finish else {
        return Ok(FinishPass::Idle);
    };
    finish_on_heavy_turn(state, shutdown, &authority, candidate).await
}

/// Ask for the reader a finish waits on, unless this node's heavy turn is
/// taken. The job that has the turn may be paused and waiting for the same
/// reader, and would leave it to a finish that cannot start. The claim made
/// once the finish has its turn asks again.
async fn want_finish_reader(
    store: &dyn Store,
    transcode: &dyn crate::fragment_admission::SubtitleCapacity,
    node_id: &str,
    job_id: &String,
) {
    if transcode.heavy_turn_is_free() {
        crate::background_jobs::want_reader(store, node_id, std::slice::from_ref(job_id)).await;
    }
}

/// What refuses this job's claim now, by this node's own copy of the store.
async fn reader_block(
    state: &Manager<'_>,
    candidate: &plurx_core::store::background_jobs::BackgroundJob,
    source: &JobPayload,
) -> Result<Option<ClaimBlock>, StoreError> {
    Ok(state
        .worker
        .store
        .claim_verdict(
            &candidate.id,
            source.kind(),
            state.worker.node_id,
            crate::clock::clock_ms(),
        )
        .await?
        .and_then(|verdict| verdict.block))
}

/// Whether a viewer's job with this block asks for the heavy turn, which stops
/// the background work that has it. A full disk is no reason to hold back: the
/// reader may be that very work. Any other block would refuse the job after
/// the work had stopped for it, again at every pass.
fn may_ask_for_a_turn(block: Option<ClaimBlock>) -> bool {
    matches!(block, None | Some(ClaimBlock::SourceHolders))
}

/// Keep the first reader-blocked finish in the heavy FIFO if nothing
/// else can run. The current heavy owner may release that very reader.
/// Admission is always checked again after the wait.
fn consider_finish<T>(choice: &mut Option<(bool, T)>, candidate: T, block: Option<ClaimBlock>) {
    use plurx_core::store::background_jobs::ClaimBlock;
    match block {
        None => *choice = Some((true, candidate)),
        Some(ClaimBlock::MaintenanceReader | ClaimBlock::SourceHolders) if choice.is_none() => {
            *choice = Some((false, candidate));
        }
        _ => {}
    }
}

/// The longest one pass waits in the heavy queue for a requested finish.
/// The background lane also runs text finishes, model passes and job
/// retirement, so the wait yields back to it at this cadence and the next
/// pass, a second later, queues again. A finish then loses a release only
/// if one lands in that short gap: at worst one more producer title.
const FINISH_TURN_SLICE: Duration = Duration::from_secs(15);

/// What ended a requested finish's wait for the node's heavy turn.
enum FinishTurn {
    /// The turn and the speech capacity it needs, ready to claim the job.
    Granted(Box<crate::fragment_admission::FragmentAdmission>),
    /// Live or offline demand, or too little CPU, declined the admission
    /// (before queueing or when the turn arrived); no permit is held.
    Declined,
    /// Shutdown or the end of this pass's wait slice came first.
    /// The queue position is given up; the next pass queues again.
    Interrupted,
}

/// Wait in the heavy lane's queue for a requested finish. The wait is
/// polled here, in the pass that will use the turn, so a granted permit is
/// never held by an owner that is not ready to run the job: whichever branch
/// loses the race is dropped together with anything it acquired.
async fn wait_for_finish_turn(
    transcode: &dyn crate::fragment_admission::SubtitleCapacity,
    shutdown: &CancellationToken,
    slice_ended: impl std::future::Future<Output = ()>,
) -> FinishTurn {
    tokio::select! {
        biased;
        () = shutdown.cancelled() => FinishTurn::Interrupted,
        admission = transcode.admit_background_progressive_speech_queued(shutdown) => {
            match admission.filter(|a| transcode.speech_capacity_available(a)) {
                Some(admission) => FinishTurn::Granted(Box::new(admission)),
                None => FinishTurn::Declined,
            }
        }
        () = slice_ended => FinishTurn::Interrupted,
    }
}

/// Queue a requested finish for the next heavy turn, then claim and run it.
async fn finish_on_heavy_turn(
    state: &Manager<'_>,
    shutdown: &CancellationToken,
    authority: &Arc<dyn plurx_core::cluster::coordination::ClusterJobAuthority>,
    candidate: plurx_core::store::background_jobs::BackgroundJob,
) -> Result<FinishPass, StoreError> {
    tracing::debug!(
        job_id = %candidate.id,
        reason = "waiting_for_heavy_turn",
        "requested subtitle finish is queued for the next heavy turn"
    );
    let turn = wait_for_finish_turn(
        state.worker.transcode,
        shutdown,
        tokio::time::sleep(FINISH_TURN_SLICE),
    )
    .await;
    let admission = match turn {
        FinishTurn::Granted(admission) => admission,
        FinishTurn::Interrupted => {
            tracing::debug!(
                job_id = %candidate.id,
                "requested subtitle finish left the heavy-turn queue"
            );
            return Ok(FinishPass::Ran);
        }
        FinishTurn::Declined => {
            tracing::debug!(
                job_id = %candidate.id,
                reason = "heavy_turn_declined",
                "requested subtitle finish declined its heavy turn (live or offline demand, or CPU)"
            );
            return Ok(FinishPass::Blocked);
        }
    };
    // The wait can outlast the candidate: read the job again and validate it
    // from scratch while holding the turn, and release the turn at once if
    // it no longer applies.
    let fresh = state
        .worker
        .store
        .background_job(&candidate.id)
        .await?
        .filter(|job| job.state == plurx_core::store::background_jobs::JobState::Queued);
    let ready = match fresh {
        Some(job) => ready_candidate(state, shutdown, authority, &job)
            .await?
            .map(|(source, demand)| (job, source, demand)),
        None => None,
    };
    let Some((job, source, demand)) = ready else {
        drop(admission);
        tracing::info!(
            job_id = %candidate.id,
            reason = "finish_candidate_stale",
            "requested subtitle finish no longer applies after its heavy turn"
        );
        return Ok(FinishPass::Ran);
    };
    if matches!(demand, SpeechDemand::Viewer) || state.worker.models.translation.viewer_is_running()
    {
        // Its viewer came back during the wait and the viewer lane runs it,
        // or another viewer's job took the lane.
        return Ok(FinishPass::Blocked);
    }
    let ran = run_admitted(
        state,
        shutdown,
        authority,
        &job,
        &source,
        Arc::from(admission),
        None,
    )
    .await?;
    if ran == Ran::Refused {
        return Ok(FinishPass::Blocked);
    }
    tracing::info!(job_id = %job.id, outcome = ?ran, "requested subtitle finish ran on its heavy turn");
    Ok(finish_ended(ran))
}

/// What a finish that reached its claim means for the next pass. One that
/// ended without a range (refused, displaced, failed) is not retried a second
/// later: whatever stopped it is usually still there.
fn finish_ended(ran: Ran) -> FinishPass {
    match ran {
        Ran::Progressed => FinishPass::Ran,
        Ran::Refused | Ran::Settled => FinishPass::Blocked,
    }
}

/// Whether a viewer's admission may carry on into its next job: the node is
/// not stopping or draining for a planned restart (a fresh admission would
/// be refused, so a drain never waits on a new range), and live playback or
/// an offline download is not waiting for the capacity it holds (the same
/// test that preempts running speech).
pub(super) fn carry_viewer_turn<W: crate::fragment_admission::FragmentWorker + ?Sized>(
    worker: &W,
    shutdown: &CancellationToken,
    admission: &crate::fragment_admission::FragmentAdmission,
) -> bool {
    !shutdown.is_cancelled()
        && worker.restart_admission_open()
        && worker.speech_capacity_available(admission)
}

/// The queued window cores of `operation_id` at `epoch`, in candidate order:
/// the only ranges a carried turn may run.
pub(super) fn carried_ranges<'a>(
    candidates: &'a [plurx_core::store::background_jobs::BackgroundJob],
    operation_id: &'a str,
    epoch: i64,
) -> impl Iterator<Item = &'a plurx_core::store::background_jobs::BackgroundJob> + 'a {
    candidates.iter().filter(move |candidate| {
        matches!(
            candidate.supported_payload(),
            Ok(JobPayload::SubtitleTranslationRange { recipe, .. })
                if recipe.operation_id == operation_id && recipe.operation_epoch == epoch
        )
    })
}

/// A viewer's preparation just bound its source on `admission`. Run the
/// first window core that binding made due on the same admission, in this
/// pass, instead of releasing the heavy turn between the two jobs for
/// background work to retake and then be asked to yield again. Bounded to
/// one range of that operation and epoch: it carries only while
/// [`carry_viewer_turn`] holds, and the next core contends as usual.
/// Returns how the range ended, or `None` when none ran (the turn is
/// released when `admission` drops).
async fn first_range_on_prepared_turn(
    state: &Manager<'_>,
    shutdown: &CancellationToken,
    authority: &Arc<dyn plurx_core::cluster::coordination::ClusterJobAuthority>,
    prepared: &JobPayload,
    admission: Arc<crate::fragment_admission::FragmentAdmission>,
) -> Result<Option<Ran>, StoreError> {
    let Some((operation_id, epoch, _)) = traced(prepared) else {
        return Ok(None);
    };
    if !carry_viewer_turn(state.worker.transcode, shutdown, &admission) {
        return Ok(None);
    }
    schedule_operations(state, Some(operation_id)).await?;
    let candidates = state
        .worker
        .store
        .job_candidates(CandidateQuery {
            node_id: state.worker.node_id.to_owned(),
            kinds: vec![JobKind::SubtitleTranslationRange],
            after: None,
            now_ms: crate::clock::clock_ms(),
            limit: 32,
            admissible_only: false,
        })
        .await?
        .jobs;
    let mut range = None;
    for candidate in carried_ranges(&candidates, operation_id, epoch) {
        if let Some((source, SpeechDemand::Viewer)) =
            ready_candidate(state, shutdown, authority, candidate).await?
        {
            range = Some((candidate, source));
            break;
        }
    }
    let Some((candidate, source)) = range else {
        return Ok(None);
    };
    if !carry_viewer_turn(state.worker.transcode, shutdown, &admission) {
        return Ok(None);
    }
    // The one range this turn carries.
    let ran = run_admitted(
        state,
        shutdown,
        authority,
        candidate,
        &source,
        admission,
        Some(Duration::ZERO),
    )
    .await?;
    Ok((ran != Ran::Refused).then_some(ran))
}

/// How one admitted candidate ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ran {
    /// The claim was refused; the admission is released and nothing ran.
    Refused,
    /// The job ran and settled without progress (failed, yielded, stopped).
    Settled,
    /// The job bound its source (preparation) or published its core.
    Progressed,
}

/// Viewer work that just made progress usually made the next viewer step
/// due: a bound source makes its first window core schedulable, a published
/// core or text slice makes the next one due. Wake the daemon loop now
/// instead of after its one-second poll. A refused, failed or yielded run
/// keeps the poll, so a job that keeps failing cannot spin the loop, and an
/// idle node keeps its idle sleep.
pub fn wake_after_viewer_progress(wake: &tokio::sync::Notify, progressed: bool) {
    if progressed {
        wake.notify_one();
    }
}

/// The operation, epoch and file a speech job serves: the key its
/// time-to-first-cue trace is kept under.
fn traced(source: &JobPayload) -> Option<(&str, i64, i64)> {
    match source {
        JobPayload::SubtitleTranslationPrepare {
            operation_id,
            operation_epoch,
            file_id,
            ..
        } => Some((operation_id, *operation_epoch, *file_id)),
        JobPayload::SubtitleTranslationRange { recipe, .. } => Some((
            &recipe.operation_id,
            recipe.operation_epoch,
            recipe.source.file_id,
        )),
        _ => None,
    }
}

/// Validate one queued candidate for this node: retire it when its range or
/// demand is gone, and confirm the verified model it needs. Returns the
/// payload and the demand it serves when it may run now.
async fn ready_candidate(
    state: &Manager<'_>,
    shutdown: &CancellationToken,
    authority: &Arc<dyn plurx_core::cluster::coordination::ClusterJobAuthority>,
    candidate: &plurx_core::store::background_jobs::BackgroundJob,
) -> Result<Option<(JobPayload, SpeechDemand)>, StoreError> {
    let source = candidate.supported_payload()?;
    if let JobPayload::SubtitleTranslationRange {
        recipe,
        producer_preparation_job_id,
        target_node_id,
        ..
    } = &source
    {
        let current = read(
            state.worker.store.as_ref(),
            TranslationQuery::Operation {
                operation_id: recipe.operation_id.clone(),
            },
        )
        .await?;
        if producer_preparation_job_id.is_empty()
            || current.first().is_none_or(|op| {
                op["preparation_job_id"] != producer_preparation_job_id.as_str()
                    || op["target_node_id"] != target_node_id.as_str()
                    || op["cached_complete"] == true
                    || number(&op["operation_epoch"]) != Some(recipe.operation_epoch)
            })
        {
            state
                .worker
                .store
                .cancel_job(plurx_core::store::background_jobs::CancelJob {
                    job_id: candidate.id.clone(),
                    now_ms: crate::clock::clock_ms(),
                })
                .await?;
            return Ok(None);
        }
    }
    let selected = match &source {
        JobPayload::SubtitleTranslationPrepare { profile, .. } => profile.clone(),
        JobPayload::SubtitleTranslationRange { recipe, .. } => recipe.profile.clone(),
        _ => return Ok(None),
    };
    if shutdown.is_cancelled() || !authority.may_execute_job(source.kind()).await {
        return Ok(None);
    }
    let Some(demand) = speech_demand(state.worker.store.as_ref(), &source).await? else {
        state
            .worker
            .store
            .cancel_job(plurx_core::store::background_jobs::CancelJob {
                job_id: candidate.id.clone(),
                now_ms: crate::clock::clock_ms(),
            })
            .await?;
        return Ok(None);
    };
    if !super::observe_worker(&state.worker)
        .await
        .map_err(|_| StoreError::Task("worker_observation_unavailable".into()))?
        .iter()
        .any(|w| {
            w["capabilities"].as_array().is_some_and(|c| {
                c.iter().any(|v| {
                    v["status"] == "verified"
                        && v["profile_id"].as_str() == selected.id().ok().as_deref()
                })
            })
        })
    {
        if selected.model_id == "large-v3-q5_0" {
            let spec = profile::model_spec_for(&selected)?;
            crate::subtitle_models::self_install::ensure_speech(
                &crate::subtitle_models::self_install::InstallDeps {
                    store: state.worker.store.as_ref(),
                    subtitle_models: state.worker.models,
                    node_id: state.worker.node_id,
                    authority: Arc::clone(&state.worker.authority),
                },
                &spec,
            )
            .await?;
        }
        return Ok(None);
    }
    Ok(Some((source, demand)))
}

/// Claim an admitted candidate and run it to settlement. Returns
/// [`Ran::Refused`], releasing the admission, when the claim is refused.
/// `viewer` work (with its permit wait) feeds the operation's
/// time-to-first-cue trace.
async fn run_admitted(
    state: &Manager<'_>,
    shutdown: &CancellationToken,
    authority: &Arc<dyn plurx_core::cluster::coordination::ClusterJobAuthority>,
    candidate: &plurx_core::store::background_jobs::BackgroundJob,
    source: &JobPayload,
    admission: Arc<crate::fragment_admission::FragmentAdmission>,
    viewer: Option<Duration>,
) -> Result<Ran, StoreError> {
    let now = crate::clock::clock_ms();
    let kind = source.kind();
    let Some((job, deadline)) = crate::background_jobs::claim_with_resolution(
        state.worker.store.as_ref(),
        candidate,
        ClaimJob {
            job_id: candidate.id.clone(),
            expected_revision: candidate.revision,
            node_id: state.worker.node_id.to_owned(),
            boot_id: state.worker.models.boot_id.clone(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind,
            payload_version: 1,
            now_ms: now,
            dispatched_at_ms: now,
        },
    )
    .await?
    else {
        return Ok(Ran::Refused);
    };
    let claimed_at_ms = crate::clock::clock_ms();
    let ttfc = &state.worker.models.translation.ttfc;
    let trace = traced(source).zip(viewer);
    if let Some(((operation_id, epoch, file_id), waited)) = trace {
        if let JobPayload::SubtitleTranslationPrepare { .. } = source {
            ttfc.claimed(
                super::ttfc::Kind::Audio,
                operation_id,
                epoch,
                file_id,
                candidate.created_at_ms,
                claimed_at_ms,
            );
        }
        ttfc.waited(super::ttfc::Kind::Audio, operation_id, epoch, waited);
    }
    let active = ActiveBackgroundJob::start(
        Arc::clone(state.worker.store),
        authority.clone(),
        job.token
            .clone()
            .ok_or_else(|| StoreError::Task("translation claim token missing".into()))?,
        deadline,
        kind,
    )
    .await?;
    let fence = active.fence();
    let cancel = fence.loss_token().child_token();
    let operation = plurx_core::process::bounded::cancellable(
        cancel.clone(),
        execute(&state.worker, source, &fence, &cancel, &admission),
    );
    let operation = crate::subtitle_models::admitted_work::scope(Some(&admission), operation);
    let operation = crate::background_jobs::budgeted(fence.source_budget(), operation);
    tokio::pin!(operation);
    let result = loop {
        tokio::select! {
            result=&mut operation=>break result,
            ()=shutdown.cancelled()=>{cancel.cancel();break operation.await;},
            ()=tokio::time::sleep(Duration::from_millis(250))=>{
                match tokio::time::timeout(Duration::from_secs(2),interested(state.worker.store.as_ref(),source,Some(&job.id))).await{Ok(Ok(true))=>{},Ok(Ok(false))|Ok(Err(_))|Err(_)=>{cancel.cancel();let _=operation.await;break Err(StoreError::Task("demand_expired".into()));}}
            }
        }
    };
    let progressed = matches!(result, Ok(true));
    match result {
        Ok(true) => {
            if let Some(((operation_id, epoch, _), _)) = trace {
                let now = crate::clock::clock_ms();
                if matches!(source, JobPayload::SubtitleTranslationPrepare { .. }) {
                    ttfc.prepared(operation_id, epoch, now);
                    if state.worker.models.translation.heads.contains(operation_id) {
                        if let Some(report) = ttfc.provisional(operation_id, epoch, now) {
                            super::ttfc::log(&report, state.worker.node_id);
                        }
                    }
                } else if let Some(report) = ttfc.published(
                    super::ttfc::Kind::Audio,
                    operation_id,
                    epoch,
                    super::ttfc::FirstJob {
                        claimed_at_ms,
                        published_at_ms: now,
                    },
                ) {
                    super::ttfc::log(&report, state.worker.node_id);
                }
            }
        }
        Ok(false) => {
            let _ = fence
                .settle(JobSettlement::Stop {
                    error_code: "translation_publication_refused".into(),
                })
                .await;
        }
        Err(error) => {
            let message = error.to_string();
            if message.contains("demand_expired") {
                let _ = fence
                    .settle(JobSettlement::Stop {
                        error_code: "demand_expired".into(),
                    })
                    .await;
            } else if message.contains("source_unverified") {
                // Not a range failure: this boot has no source proof for
                // the operation. A fresh translation request prepares it.
                let _ = fence
                    .settle(JobSettlement::Stop {
                        error_code: "source_unverified".into(),
                    })
                    .await;
            } else if cancel.is_cancelled()
                || shutdown.is_cancelled()
                || message.contains("playback_capacity")
                || message.contains("worker_interrupted")
            {
                let _ = fence
                    .settle(JobSettlement::Yield {
                        error_code: Some(
                            if message.contains("playback") {
                                "waiting_for_playback_capacity"
                            } else {
                                "worker_interrupted"
                            }
                            .into(),
                        ),
                        checkpoint: None,
                        not_before_ms: crate::clock::clock_ms() + 1000,
                    })
                    .await;
            } else if message.contains("accelerator_") {
                // The next claim of this job runs on the CPU engine.
                let _ = fence
                    .settle(JobSettlement::Retry {
                        error_code: safe_reason(&message).into(),
                        not_before_ms: crate::clock::clock_ms() + 1000,
                    })
                    .await;
            } else {
                let reason = safe_reason(&message);
                // The settled code is deliberately coarse (one of a fixed
                // set); the raw message is the only record of which check
                // refused, so keep it in the node log.
                tracing::warn!(job_id = %candidate.id, reason, error = %message, "subtitle work failed");
                let _ = fence
                    .settle(JobSettlement::Fail {
                        error_code: reason.into(),
                    })
                    .await;
            }
        }
    }
    active.finish().await;
    Ok(if progressed {
        Ran::Progressed
    } else {
        Ran::Settled
    })
}
pub(crate) fn safe_reason(message: &str) -> &'static str {
    if message.contains("engine") {
        return "engine_unavailable";
    }
    if message.contains("artifact_digest") || message.contains("artifact_length") {
        return "model_verification_failed";
    }

    if message.ends_with(super::KILLED) {
        return "inference_failed";
    }
    [
        "source_changed",
        "source_clock_unsupported",
        "spoken_language_unknown",
        "worker_source_unavailable",
        "translation_profile_unavailable",
        "translation_unverified",
        "decode_failed",
        "no_speech_detected",
        "inference_failed",
        "inference_timeout",
        "output_invalid",
        "output_too_large",
        "engine_unavailable",
        "model_verification_failed",
        "model_self_test_failed",
        "artifact_changed",
    ]
    .into_iter()
    .find(|code| message.ends_with(code))
    .unwrap_or("translation_failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finish_keeps_fifo_place_but_prefers_an_available_root() {
        use plurx_core::store::background_jobs::ClaimBlock;
        let mut choice = None;
        consider_finish(&mut choice, 1, Some(ClaimBlock::KindDemand));
        assert_eq!(choice, None);
        consider_finish(&mut choice, 2, Some(ClaimBlock::MaintenanceReader));
        consider_finish(&mut choice, 3, Some(ClaimBlock::SourceHolders));
        assert_eq!(choice, Some((false, 2)));
        consider_finish(&mut choice, 4, None);
        assert_eq!(choice, Some((true, 4)));
    }

    /// A viewer's admission carries from its bound preparation into the first
    /// range without ever releasing the node's heavy turn, so background work
    /// cannot retake it in between. It does not carry once playback waits
    /// for the capacity, the node stops, or a planned-restart drain starts
    /// (the held admission would otherwise make the drain wait on a new
    /// range); dropping it frees the turn.
    #[tokio::test]
    async fn a_viewer_turn_carries_into_its_first_range_unless_playback_waits() {
        use crate::fragment_admission::{FragmentAdmission, FragmentWorker};
        use plurx_core::transcode::{EncoderCaps, Pipeline};
        struct PlaybackWaiting<'a>(&'a crate::transcode::TranscodeManager);
        #[async_trait::async_trait]
        impl FragmentWorker for PlaybackWaiting<'_> {
            fn background_park_refused(&self) -> bool {
                FragmentWorker::background_park_refused(self.0)
            }
            fn park_fragment(&self, admission: &FragmentAdmission) -> bool {
                FragmentWorker::park_fragment(self.0, admission)
            }
            async fn try_unpark_fragment(&self, admission: &FragmentAdmission) -> bool {
                FragmentWorker::try_unpark_fragment(self.0, admission).await
            }
            fn fragment_worker_idle(&self, admission: &FragmentAdmission) -> bool {
                FragmentWorker::fragment_worker_idle(self.0, admission)
            }
            fn speech_capacity_available(&self, _: &FragmentAdmission) -> bool {
                false
            }
            fn restart_admission_open(&self) -> bool {
                FragmentWorker::restart_admission_open(self.0)
            }
        }
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let work = crate::test_tempdir().expect("work");
        let fence = crate::serving_fence::ServingFence::new(
            plurx_core::cluster::migration::status::ReplicationMonitor::sqlite().metrics_handle(),
        );
        let manager = crate::transcode::TranscodeManager::new(
            Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        )
        .with_serving_authority(fence.authority());
        let gate = manager.background_heavy_gate();
        let shutdown = CancellationToken::new();
        let admission = Arc::new(
            manager
                .admit_progressive_speech(&shutdown)
                .await
                .expect("viewer preparation admission"),
        );
        let range = Arc::clone(&admission);
        assert!(carry_viewer_turn(&manager, &shutdown, &range));
        assert!(
            Arc::clone(&gate).try_acquire_owned().is_err(),
            "background work cannot take the turn between preparation and range"
        );
        assert!(!carry_viewer_turn(
            &PlaybackWaiting(&manager),
            &shutdown,
            &range
        ));
        let stopping = CancellationToken::new();
        stopping.cancel();
        assert!(!carry_viewer_turn(&manager, &stopping, &range));
        assert!(carry_viewer_turn(&manager, &shutdown, &range));
        fence
            .begin_restart_preparation_until(
                u64::try_from(crate::clock::clock_ms()).expect("positive wall clock") + 60_000,
            )
            .await
            .expect("planned restart drain");
        assert!(
            !carry_viewer_turn(&manager, &shutdown, &range),
            "a draining node runs no new range on a held admission"
        );
        drop(range);
        drop(admission);
        assert!(
            Arc::clone(&gate).try_acquire_owned().is_ok(),
            "an uncarried turn is released"
        );
    }

    #[test]
    fn incumbent_freshness_includes_both_endpoints() {
        let unavailable = |accepting_work, observed_at_ms| {
            incumbent_unavailable(
                Some(crate::subtitle_models::OwnerAvailability {
                    accepting_work,
                    observed_at_ms,
                }),
                100_000,
            )
        };
        assert!(incumbent_unavailable(None, 100_000));
        assert!(unavailable(false, 100_000));
        assert!(unavailable(true, 69_999));
        assert!(!unavailable(true, 70_000));
        assert!(!unavailable(true, 105_000));
        assert!(unavailable(true, 105_001));
    }

    #[test]
    fn failed_model_speech_test_retains_trusted_setup_recovery_reason() {
        assert_eq!(
            safe_reason("task failed: model_self_test_failed"),
            "model_self_test_failed"
        );
        assert_eq!(
            safe_reason("untrusted raw recognizer output"),
            "translation_failed"
        );
    }
    #[test]
    fn shared_demand_window_preserves_peer_interest_and_caps_total_cores() {
        let a = serde_json::json!({"position_ms":0,"playback_rate":4.0});
        let b = serde_json::json!({"position_ms":120000,"playback_rate":1.0});
        assert!(demand_wants(&a, 2, 30000));
        assert!(!demand_wants(&a, 3, 30000));
        assert!(!demand_wants(&b, 0, 30000));
        assert!(demand_wants(&b, 4, 30000));
        assert!([&a, &b].iter().any(|d| demand_wants(d, 0, 30000)));
    }

    #[test]
    fn a_viewers_job_stops_background_work_only_when_that_can_help() {
        for block in ClaimBlock::ALL {
            assert_eq!(
                may_ask_for_a_turn(Some(block)),
                block == ClaimBlock::SourceHolders,
                "{block:?}"
            );
        }
        assert!(may_ask_for_a_turn(None));
    }

    /// Why finishing has a lane of its own: a viewer who asks while a finish
    /// holds the node's heavy turn gets it as soon as the finish looks up,
    /// not when its range ends. This needs both to be polled at once.
    #[tokio::test]
    async fn a_viewer_takes_the_turn_a_running_finish_holds() {
        use plurx_core::transcode::{EncoderCaps, Pipeline};
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let work = crate::test_tempdir().expect("work");
        let manager = crate::transcode::TranscodeManager::new(
            Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let shutdown = CancellationToken::new();
        let FinishTurn::Granted(finish) =
            wait_for_finish_turn(&manager, &shutdown, std::future::pending()).await
        else {
            panic!("an idle node grants the finish");
        };
        let running_finish = async {
            crate::subtitle_transcription::watch_speech_capacity(&manager, &finish).await;
            drop(finish);
        };
        let ((), viewer) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(running_finish, manager.admit_progressive_speech(&shutdown))
        })
        .await
        .expect("the finish yields to the viewer");
        assert!(viewer.is_some(), "and the viewer has its turn");
    }

    #[test]
    fn a_finish_without_progress_is_not_retried_at_once() {
        assert_eq!(finish_ended(Ran::Progressed), FinishPass::Ran);
        assert_eq!(finish_ended(Ran::Settled), FinishPass::Blocked);
        assert_eq!(finish_ended(Ran::Refused), FinishPass::Blocked);
    }

    /// A finish that waits for the node's heavy turn asks for no reader: the
    /// job that has the turn may be paused, waiting for that same reader.
    #[tokio::test]
    async fn a_finish_asks_for_a_reader_only_while_the_heavy_turn_is_free() {
        use plurx_core::store::background_jobs::{EnqueueJob, JobKind, JobPayload, JobRequest};
        use plurx_core::transcode::{EncoderCaps, Pipeline};
        // A running job has the disk's one reader.
        let (store, running, active) = crate::background_jobs::tests::active().await;
        store
            .put_setting(plurx_core::store::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
            .await
            .expect("one root reader");
        let mut payload = store
            .background_job(&running)
            .await
            .expect("read")
            .expect("job")
            .supported_payload()
            .expect("typed payload");
        let JobPayload::FragmentIndexBuild {
            cache_key,
            source_sha256,
            ..
        } = &mut payload
        else {
            panic!("the fixture is an index build");
        };
        *cache_key = "e".repeat(64);
        // Other bytes: a build of the same bytes would wait for the running
        // one, not for its reader.
        *source_sha256 = "e".repeat(64);
        let waiting = uuid::Uuid::new_v4().to_string();
        let now_ms = crate::clock::clock_ms();
        store
            .enqueue_job(EnqueueJob {
                id: waiting.clone(),
                payload,
                dedupe_key: waiting.clone(),
                priority: 1,
                not_before_ms: now_ms,
                now_ms,
                request: JobRequest {
                    scope: "waiting-finish".into(),
                    request_id: waiting.clone(),
                    request_digest: "b".repeat(64),
                    consumer_kind: "analysis".into(),
                    consumer_ref: waiting.clone(),
                    target_node_id: None,
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
            .await
            .expect("waiting job");
        let work = crate::test_tempdir().expect("work");
        let manager = crate::transcode::TranscodeManager::new(
            Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        // A group whose want is fresh is offered no more jobs to ask with.
        let asked = || async {
            store
                .jobs_waiting_for_reader(
                    JobKind::FragmentIndexBuild,
                    "node-a",
                    crate::clock::clock_ms(),
                    &Default::default(),
                )
                .await
                .expect("waiting jobs")
                .is_empty()
        };
        assert!(!asked().await, "the job waits for the reader");
        let turn = manager
            .background_heavy_gate()
            .try_acquire_owned()
            .expect("another job has the heavy turn");
        want_finish_reader(store.as_ref(), &manager, "node-a", &waiting).await;
        assert!(!asked().await, "it could not use a reader yet");
        drop(turn);
        want_finish_reader(store.as_ref(), &manager, "node-a", &waiting).await;
        assert!(asked().await, "now it can");
        active.finish().await;
    }

    /// The pass's finish wait, against a real heavy lane whose producer
    /// re-takes the slot with a single try between titles: the waiting
    /// finish claims the released turn. The end of its slice ends the wait
    /// without leaving a reservation behind.
    #[tokio::test]
    async fn waiting_finish_claims_the_turn_a_title_retaker_releases() {
        use plurx_core::transcode::{EncoderCaps, Pipeline};
        use std::{future::Future, task::Poll};
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let work = crate::test_tempdir().expect("work");
        let manager = crate::transcode::TranscodeManager::new(
            Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let gate = manager.background_heavy_gate();
        let shutdown = CancellationToken::new();

        let title = Arc::clone(&gate)
            .try_acquire_owned()
            .expect("producer's current title");
        let mut wait = Box::pin(wait_for_finish_turn(
            &manager,
            &shutdown,
            std::future::pending(),
        ));
        std::future::poll_fn(|cx| {
            assert!(wait.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(title);
        assert!(
            Arc::clone(&gate).try_acquire_owned().is_err(),
            "the producer's next-title try loses to the waiting finish"
        );
        let FinishTurn::Granted(admission) = wait.await else {
            panic!("the waiting finish claims the released turn");
        };
        assert!(manager.speech_capacity_available(&admission));
        drop(admission);

        let title = Arc::clone(&gate)
            .try_acquire_owned()
            .expect("producer's next title");
        let mut wait = Box::pin(wait_for_finish_turn(
            &manager,
            &shutdown,
            std::future::pending(),
        ));
        std::future::poll_fn(|cx| {
            assert!(wait.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(wait);
        let ended = wait_for_finish_turn(&manager, &shutdown, std::future::ready(()));
        assert!(matches!(ended.await, FinishTurn::Interrupted));
        drop(title);
        assert!(
            Arc::clone(&gate).try_acquire_owned().is_ok(),
            "an abandoned wait leaves no queued reservation"
        );
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;
    use plurx_core::{
        fs_secure::FileIdentity, store::background_jobs_transcription::SubtitleModelReceipt,
    };

    /// Progressive translation and transcription accept the one model
    /// receipt: a node with only a current-boot receipt for `small` (no
    /// per-profile capability row exists any more) is verified for both
    /// speech tasks, and the same receipt is refused after a reboot.
    // Builds a Unix FileIdentity; Windows identities carry more fields.
    #[cfg(unix)]
    #[test]
    fn progressive_profiles_accept_the_model_receipt_and_refuse_it_after_reboot() {
        let spec = profile::model_spec();
        let model = FileIdentity {
            device: 7,
            inode: 11,
            size: spec.download_bytes,
            changed_seconds: 1,
            changed_nanoseconds: 2,
        };
        let engine_file = FileIdentity { inode: 12, ..model };
        let engine = crate::subtitle_models::EngineIdentity {
            adapter_contract: &crate::subtitle_models::catalog().adapter_contract,
            binary_sha256: &"e".repeat(64),
            identity: engine_file,
        };
        let receipt = SubtitleModelReceipt {
            node_id: "worker".into(),
            boot_id: "boot-one".into(),
            model_id: spec.id.clone(),
            model_sha256: spec.sha256.clone(),
            adapter_contract: engine.adapter_contract.to_owned(),
            engine_sha256: engine.binary_sha256.to_owned(),
            model_file_identity: artifacts::identity_key(model),
            engine_file_identity: artifacts::identity_key(engine_file),
            job_id: "job".into(),
            fence: 1,
            verified_at_ms: 1234,
        };
        let receipts = [receipt];
        for selected in profile::legacy_profiles() {
            let status = |boot: &str| {
                super::super::profile_capability(
                    &selected,
                    &spec,
                    Ok(engine),
                    &Ok(model),
                    &receipts,
                    false,
                    super::super::WorkerBoot {
                        node_id: "worker",
                        boot_id: boot,
                    },
                )
                .expect("capability")
            };
            let current = status("boot-one");
            assert_eq!(current["status"], "verified", "{:?}", selected.task);
            assert_eq!(current["verified_at_ms"], 1234);
            let rebooted = status("boot-two");
            assert_eq!(rebooted["status"], "unverified_cache");
            assert_eq!(rebooted["reason"], "translation_unverified");
            let replaced = super::super::profile_capability(
                &selected,
                &spec,
                Ok(engine),
                &Ok(FileIdentity { inode: 99, ..model }),
                &receipts,
                false,
                super::super::WorkerBoot {
                    node_id: "worker",
                    boot_id: "boot-one",
                },
            )
            .expect("capability");
            assert_eq!(replaced["status"], "unverified_cache");
        }
    }
}
