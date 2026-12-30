//! Durable item computation; query embedding remains local and ephemeral.
use super::*;
use plurx_core::store::background_jobs::{
    CandidateCursor, CandidateQuery, ClaimJob, EnqueueJob, JobKind, JobPayload, JobRequest,
    JobSettlement,
};
use plurx_core::store::background_jobs_embeddings::SharedEmbedding;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}
pub(super) async fn enqueue(
    state: &WorkerDeps,
    item_id: i64,
    content: &str,
    predecessor: Option<&str>,
) -> Result<()> {
    let payload = JobPayload::SemanticEmbedding {
        item_id,
        content_digest: content.into(),
        model_digest: model_identity().digest(),
    };
    let digest = hex::encode(Sha256::digest(serde_json::to_vec(&payload)?));
    let request_id = hex::encode(Sha256::digest(format!(
        "{digest}:{}",
        predecessor.unwrap_or("initial")
    )));
    let now = now_ms();
    state
        .store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload,
            dedupe_key: format!("embedding:{digest}"),
            priority: 0,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "semantic".into(),
                request_id,
                request_digest: digest,
                consumer_kind: "semantic".into(),
                consumer_ref: item_id.to_string(),
                target_node_id: None,
                deadline_ms: Some(now.saturating_add(86_400_000)),
                retain_identity: false,
            },
        })
        .await?;
    Ok(())
}

/// Retain the same admitted value in the existing native-thread task, even
/// after its async waiter is dropped. This is lifetime ownership, not a new
/// admission or a proof that the model's native runtime has become absent.
fn spawn_admitted_inference<T, F>(
    admission: Arc<plurxd_admission::fragment_admission::FragmentAdmission>,
    inference: F,
) -> tokio::task::JoinHandle<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        // Declared before inference so it survives the call and its unwind.
        let _original_admission = admission;
        inference()
    })
}

pub(super) async fn run(
    state: &WorkerDeps,
    boot: &str,
    cursor: &mut Option<CandidateCursor>,
    shutdown: &CancellationToken,
) -> Result<bool> {
    let authority = Arc::clone(&state.authority);
    if shutdown.is_cancelled()
        || !ENABLED.load(Ordering::Acquire)
        || !authority.may_execute_job(JobKind::SemanticEmbedding).await
    {
        return Ok(false);
    }
    let loaded = runtime().try_lock().is_ok_and(|r| r.encoder.is_some());
    if !loaded {
        return Ok(false);
    }
    let mut page = state
        .store
        .job_candidates(CandidateQuery {
            node_id: state.node_id.clone(),
            kinds: vec![JobKind::SemanticEmbedding],
            after: cursor.clone(),
            now_ms: now_ms(),
            limit: 64,
            admissible_only: false,
        })
        .await?;
    page.jobs.retain(|job| matches!(job.supported_payload(), Ok(JobPayload::SemanticEmbedding { model_digest, .. }) if model_digest == model_identity().digest()));
    if page.jobs.is_empty() {
        *cursor = page.next;
        return Ok(false);
    }
    // The embedding runs on its own pool of `EMBED_THREADS` workers.
    let Some(admission) = state
        .transcode
        .admit_fragment(crate::library_search::semantic::EMBED_THREADS)
        .await
    else {
        return Ok(false);
    };
    // One Arc allocation shares this same moved original admission. Its value
    // size is not an allocator, blocking-frame or native-runtime peak bound.
    let admission = Arc::new(admission);

    let identity = model_identity();
    for candidate in page.jobs {
        let Ok(JobPayload::SemanticEmbedding {
            item_id,
            content_digest,
            model_digest,
        }) = candidate.supported_payload()
        else {
            continue;
        };
        if model_digest != identity.digest() {
            continue;
        }
        if !authority.may_execute_job(JobKind::SemanticEmbedding).await
            || shutdown.is_cancelled()
            || !ENABLED.load(Ordering::Acquire)
            || !state.transcode.fragment_worker_idle(&admission)
        {
            return Ok(false);
        }
        let now = now_ms();
        let Some((job, deadline)) = plurxd_admission::background_jobs::claim_with_resolution(
            state.store.as_ref(),
            &candidate,
            ClaimJob {
                job_id: candidate.id.clone(),
                expected_revision: candidate.revision,
                node_id: state.node_id.clone(),
                boot_id: boot.into(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::SemanticEmbedding,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            },
        )
        .await?
        else {
            continue;
        };
        let active = plurxd_admission::background_jobs::ActiveBackgroundJob::start(
            Arc::clone(&state.store),
            authority,
            job.token
                .clone()
                .ok_or_else(|| anyhow::anyhow!("embedding claim missing token"))?,
            deadline,
            JobKind::SemanticEmbedding,
        )
        .await?;
        let fence = active.fence();
        let cancel = fence.loss_token().child_token();
        let result: Result<bool> = async {
            let entries = state.store.classification_page(item_id.saturating_sub(1), 1).await?;
            let Some(entry) = entries.first().filter(|entry| entry.input().is_ok_and(|input| input.id == item_id)
                && source_key(entry) == content_digest) else {
                fence.settle(JobSettlement::Stop { error_code: "embedding_source_changed".into() }).await?;
                *cursor = None;
        return Ok(true);
            };
            let text = embedding_text(entry)?;
            let source_json = entry.source_json.clone();
            let revision = entry.record.as_ref().map_or(0, |record| record.revision);
            let r = runtime();
            let cancelled = cancel.clone();
            let mut task = spawn_admitted_inference(Arc::clone(&admission), move || -> Result<Vec<f32>> {
                let r = r.lock().map_err(|_| anyhow::anyhow!("model lock"))?;
                if cancelled.is_cancelled() || !ENABLED.load(Ordering::Acquire) { bail!("embedding cancelled"); }
                r.encoder.as_ref().ok_or_else(|| anyhow::anyhow!("encoder unloaded"))?.embed(&text)
            });
            let vector = loop {
                tokio::select! {
                    result = &mut task => break result??,
                    () = tokio::time::sleep(Duration::from_millis(250)) => {
                        if shutdown.is_cancelled() || !ENABLED.load(Ordering::Acquire)
                            || !state.transcode.fragment_worker_idle(&admission) { cancel.cancel(); }
                    }
                }
            };
            // The CPU task is joined before releasing physical admission, even
            // when the lease or consumer disappeared during inference.
            if cancel.is_cancelled() || shutdown.is_cancelled() || !ENABLED.load(Ordering::Acquire) { return Ok(false); }
            let artifact = SharedEmbedding { item_id, content_digest, model: identity,
                vector_sha256: SharedEmbedding::vector_digest(&vector), vector };
            let published = fence.publish_embedding(artifact.clone(), source_json, revision).await?;
            if published {
                // Publication validated the current source/model. Expose each
                // completion now, independently of the catalogue discovery cursor.
                let r = runtime();
                let mut r = r.lock().map_err(|_| anyhow::anyhow!("model lock"))?;
                if ENABLED.load(Ordering::Acquire) && r.encoder.is_some() {
                    r.index.install(artifact)?;
                }
            }
            Ok(published)
        }.await;
        if !matches!(result, Ok(true)) {
            let settlement = if cancel.is_cancelled()
                || shutdown.is_cancelled()
                || !ENABLED.load(Ordering::Acquire)
            {
                JobSettlement::Yield {
                    error_code: Some("worker_interrupted".into()),
                    not_before_ms: now_ms().saturating_add(5000),
                    checkpoint: None,
                }
            } else {
                if let Err(error) = result {
                    tracing::warn!(target: "plurxd::library_search::semantic::work", job = job.id, %error, "semantic embedding failed");
                }
                JobSettlement::Retry {
                    error_code: "embedding_unavailable".into(),
                    not_before_ms: now_ms().saturating_add(
                        plurxd_admission::background_jobs::retry_delay_ms(
                            &job.id,
                            job.failed_attempts,
                        ),
                    ),
                }
            };
            if let Err(error) = fence.settle(settlement).await {
                tracing::warn!(target: "plurxd::library_search::semantic::work", %error, "embedding settlement unavailable");
            }
        }
        active.finish().await;
        return Ok(true);
    }
    *cursor = page.next;
    Ok(false)
}

#[cfg(test)]
#[path = "semantic_work/tests.rs"]
mod tests;
