//! Closed, authenticated DTOs for translating existing text subtitles.
use super::TextWorker;
use super::{artifacts, ADAPTER_CONTRACT, MODEL_ID};
use crate::api_error::ApiError;
use plurx_core::domain::User;
use plurx_core::store::background_jobs::{
    BackgroundJob, EnqueueJob, EnqueueOutcome, JobPayload, JobRequest, JobState,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    version: u8,
    request_id: String,
    source_size: String,
    source_mtime: String,
    source_language: String,
    target_language: String,
    model_id: String,
    #[serde(skip)]
    expected_input_sha256: Option<String>,
    #[serde(skip)]
    from_ai_intent: bool,
}
impl CreateRequest {
    pub fn ai_start(
        id: String,
        file: &plurx_core::domain::MediaFile,
        language: String,
        expected_input_sha256: Option<String>,
    ) -> Self {
        Self {
            version: 1,
            request_id: id,
            source_size: file.size.to_string(),
            source_mtime: file.mtime.to_string(),
            source_language: language,
            target_language: "en".into(),
            model_id: MODEL_ID.into(),
            expected_input_sha256,
            from_ai_intent: true,
        }
    }
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RetryRequest {
    version: u8,
    request_id: String,
}
fn conflict(code: &'static str, message: &str) -> ApiError {
    ApiError::typed(axum::http::StatusCode::CONFLICT, code, message)
}
fn invalid(code: &'static str, message: &str) -> ApiError {
    ApiError::typed(axum::http::StatusCode::BAD_REQUEST, code, message)
}
/// How long a client waits before asking again for an input track whose
/// extraction is waiting for a CPU thread.
const INPUT_PENDING_RETRY_AFTER_SECS: u64 = 5;

/// An input track that could not be read: retryable while its extraction
/// waits for a CPU thread, otherwise the input is missing.
fn unavailable_input(why: String) -> ApiError {
    if crate::subtitles::is_sidecar_pending_error(&why) {
        return ApiError::TypedRetry {
            status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
            code: "subtitle_pending",
            message: why,
            retry_after_seconds: INPUT_PENDING_RETRY_AFTER_SECS,
        };
    }
    invalid(
        "subtitle_unavailable",
        "A complete text subtitle is required",
    )
}
fn request(version: u8, id: &str) -> Result<(), ApiError> {
    if version != 1 || uuid::Uuid::parse_str(id).is_err() {
        return Err(ApiError::BadRequest(
            "Invalid text translation request identity".into(),
        ));
    }
    Ok(())
}
pub async fn create(
    state: &TextWorker<'_>,
    user: &User,
    file_id: i64,
    index: i64,
    input: CreateRequest,
) -> Result<Value, ApiError> {
    request(input.version, &input.request_id)?;
    let digest = plurx_core::store::subtitle_translation::digest(
        &json!({"file_id":file_id,"subtitle_index":index,"body":input}),
    )?;
    if let Some(reply) = replay(state, user.id, &input.request_id, &digest).await? {
        return Ok(reply);
    }
    if input.model_id != MODEL_ID || input.target_language != "en" {
        return Err(ApiError::BadRequest(
            "Choose English text translation with the supported model".into(),
        ));
    }
    crate::ai_subtitles::may_start(state.local.store.as_ref(), user).await?;
    if !crate::ai_subtitles::settings::read_store(state.local.store.as_ref())
        .await?
        .settings
        .translate_text
    {
        return Err(conflict(
            "disabled",
            "Enable text subtitle translation in Settings",
        ));
    }
    let language = super::normalize_language(&input.source_language)?;
    let file = state
        .local
        .store
        .get_file(file_id)
        .await?
        .ok_or(ApiError::NotFound("file"))?;
    if input.source_size != file.size.to_string() || input.source_mtime != file.mtime.to_string() {
        return Err(conflict("source_changed", "The media source changed"));
    }
    // Pre-upgrade intents had no input digest. An embedded ordinal is
    // stable within the media revision, but a downloaded ordinal is not.
    // This is the same file snapshot submission consumes, after receipt replay.
    if input.from_ai_intent
        && input.expected_input_sha256.is_none()
        && (file.downloaded_subtitle(index).is_some()
            || usize::try_from(index)
                .ok()
                .and_then(|i| file.subtitle_streams.get(i))
                .is_none())
    {
        return Err(conflict(
            "subtitle_changed",
            "The selected subtitle track needs a new request",
        ));
    }
    submit(
        state,
        &file,
        index,
        language,
        Submission {
            actor: user.id,
            request_id: &input.request_id,
            digest,
            expected_input_sha256: input.expected_input_sha256.as_deref(),
        },
    )
    .await
}

pub async fn schedule(
    state: &TextWorker<'_>,
    file: &plurx_core::domain::MediaFile,
    index: i64,
    language: String,
) -> Result<Value, ApiError> {
    let request_id = uuid::Uuid::new_v4().to_string();
    let digest = plurx_core::store::subtitle_translation::digest(&json!({
        "file_id":file.id, "source_size":file.size, "source_mtime":file.mtime,
        "index":index, "language":language, "target":"en",
    }))?;
    submit(
        state,
        file,
        index,
        language,
        Submission {
            actor: 0,
            request_id: &request_id,
            digest,
            expected_input_sha256: None,
        },
    )
    .await
}

struct Submission<'a> {
    actor: i64,
    request_id: &'a str,
    digest: String,
    expected_input_sha256: Option<&'a str>,
}

async fn submit(
    state: &TextWorker<'_>,
    file: &plurx_core::domain::MediaFile,
    index: i64,
    language: String,
    request: Submission<'_>,
) -> Result<Value, ApiError> {
    if file.downloaded_subtitles.len() >= plurx_core::store::MAX_DOWNLOADED_SUBTITLES {
        return Err(conflict(
            "quota_exceeded",
            "This source already has the maximum number of acquired or generated captions",
        ));
    }
    if !super::workers(state)
        .await?
        .iter()
        .any(|worker| worker["status"] == "verified")
    {
        return Err(conflict(
            "translation_unverified",
            "Install and test the text translation model in Settings",
        ));
    }
    let bytes = super::input_bytes(state, file, index)
        .await
        .map_err(unavailable_input)?;

    let input_sha256 = hex::encode(Sha256::digest(bytes));
    if request
        .expected_input_sha256
        .is_some_and(|expected| expected != input_sha256)
    {
        return Err(conflict(
            "subtitle_changed",
            "The selected subtitle track changed",
        ));
    }
    let payload =
        translation_payload(state, file, index, language, input_sha256, request.actor).await?;
    enqueue(
        state,
        request.actor,
        request.request_id,
        request.digest,
        payload,
    )
    .await
}
pub async fn translation_payload(
    state: &TextWorker<'_>,
    file: &plurx_core::domain::MediaFile,
    index: i64,
    language: String,
    input_sha256: String,
    actor: i64,
) -> Result<JobPayload, ApiError> {
    Ok(JobPayload::SubtitleTextTranslateArtifact {
        file_id: file.id,
        source_size: file.size,
        source_mtime: file.mtime,
        subtitle_index: index,
        input_sha256,
        engine_sha256: super::engine_identity()
            .await
            .map_err(|_| ApiError::ServiceUnavailable("Text engine identity unavailable".into()))?
            .0,
        source_language: language,
        target_language: "en".into(),
        model_id: MODEL_ID.into(),
        model_sha256: artifacts::expected_bundle_digest(),
        adapter_contract: ADAPTER_CONTRACT.into(),
        target_node_id: state.local.node_id.to_owned(),
        admin_user_id: actor,
    })
}

pub async fn retry(
    state: &TextWorker<'_>,
    user: &User,
    job_id: String,
    input: RetryRequest,
) -> Result<Value, ApiError> {
    request(input.version, &input.request_id)?;
    let digest = plurx_core::store::subtitle_translation::digest(
        &json!({"retry_job_id":job_id,"body":input}),
    )?;
    if let Some(reply) = replay(state, user.id, &input.request_id, &digest).await? {
        return Ok(reply);
    }
    let job = state
        .local
        .store
        .background_job(&job_id)
        .await?
        .ok_or(ApiError::NotFound("text translation job"))?;
    if !matches!(job.state, JobState::Failed | JobState::Cancelled) {
        return Err(ApiError::Conflict(
            "Refresh the completed attempt before retrying".into(),
        ));
    }
    let mut payload = job.supported_payload()?;
    match &mut payload {
        JobPayload::SubtitleTextTranslate {
            file_id,
            source_size,
            source_mtime,
            subtitle_index,
            input_sha256,
            engine_sha256,
            admin_user_id,
            target_node_id,
            ..
        }
        | JobPayload::SubtitleTextTranslateArtifact {
            file_id,
            source_size,
            source_mtime,
            subtitle_index,
            input_sha256,
            engine_sha256,
            admin_user_id,
            target_node_id,
            ..
        } => {
            crate::ai_subtitles::may_start(state.local.store.as_ref(), user).await?;
            if !crate::ai_subtitles::settings::read_store(state.local.store.as_ref())
                .await?
                .settings
                .translate_text
            {
                return Err(conflict(
                    "disabled",
                    "Enable text subtitle translation in Settings",
                ));
            }
            if !super::workers(state)
                .await?
                .iter()
                .any(|worker| worker["status"] == "verified")
            {
                return Err(conflict(
                    "translation_unverified",
                    "Install and test the text translation model in Settings",
                ));
            }
            let file = state
                .local
                .store
                .get_file(*file_id)
                .await?
                .filter(|file| file.size == *source_size && file.mtime == *source_mtime)
                .ok_or_else(|| conflict("source_changed", "The media source changed"))?;
            // Retry is the explicit acquisition boundary. A claimed translation
            // never regenerates missing/evicted input from the media source.
            let bytes = super::input_bytes(state, &file, *subtitle_index)
                .await
                .map_err(unavailable_input)?;
            if hex::encode(Sha256::digest(bytes)) != *input_sha256 {
                return Err(conflict(
                    "subtitle_changed",
                    "The source subtitle changed; start a new translation",
                ));
            }
            *engine_sha256 = super::engine_identity()
                .await
                .map_err(|_| {
                    ApiError::ServiceUnavailable("Text engine identity unavailable".into())
                })?
                .0;
            *admin_user_id = user.id;
            *target_node_id = state.local.node_id.to_owned();
        }
        JobPayload::SubtitleTextModelOperation {
            admin_user_id,
            target_node_id,
            target_boot_id,
            ..
        } => {
            // Model setup stays admin-only, whatever `who` allows.
            if !user.is_admin {
                return Err(ApiError::Forbidden);
            }
            *admin_user_id = user.id;
            *target_node_id = state.local.node_id.to_owned();
            *target_boot_id = state.local.models.boot_id.clone();
        }
        _ => return Err(ApiError::NotFound("text translation job")),
    }

    enqueue(
        state,
        user.id,
        &input.request_id,
        digest,
        payload.into_artifact_text(),
    )
    .await
}
async fn replay(
    state: &TextWorker<'_>,
    user_id: i64,
    request_id: &str,
    digest: &str,
) -> Result<Option<Value>, ApiError> {
    let Some(receipt) = state
        .local
        .store
        .text_translation_request_receipt(user_id, request_id, digest)
        .await?
    else {
        return Ok(None);
    };
    if receipt["outcome"] == "conflict" {
        return Err(conflict(
            "request_conflict",
            "This request identity belongs to another action",
        ));
    }
    let id = receipt["job_id"]
        .as_str()
        .ok_or_else(|| ApiError::Internal("Text request receipt is invalid".into()))?;
    let job = state
        .local
        .store
        .background_job(id)
        .await?
        .ok_or(ApiError::NotFound("text translation job"))?;
    Ok(Some(json!({"version":1,"job_id":id,"state":job.state})))
}

async fn enqueue(
    state: &TextWorker<'_>,
    user_id: i64,
    request_id: &str,
    digest: String,
    payload: JobPayload,
) -> Result<Value, ApiError> {
    let key = plurx_core::store::subtitle_translation::digest(&payload)?;
    let now = crate::clock::clock_ms();
    let outcome = state
        .local
        .store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload,
            dedupe_key: format!("subtitle-text:{key}"),
            priority: 1,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: format!("subtitle-text-user:{user_id}"),
                request_id: request_id.into(),
                request_digest: digest,
                consumer_kind: "subtitle_text_translation".into(),
                consumer_ref: key,
                target_node_id: Some(state.local.node_id.to_owned()),
                deadline_ms: Some(now + 86_400_000),
                retain_identity: false,
            },
        })
        .await?;
    let id = match outcome {
        EnqueueOutcome::Accepted { job_id, .. } | EnqueueOutcome::Existing { job_id, .. } => job_id,
        EnqueueOutcome::Conflict => {
            return Err(conflict(
                "request_conflict",
                "This request identity was already used for a different action",
            ))
        }
        EnqueueOutcome::UserQuota => {
            return Err(ApiError::typed(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "ai_subtitles_busy",
                "You already have two AI subtitle jobs in progress",
            ));
        }
        EnqueueOutcome::QueueFull => {
            return Err(ApiError::ServiceUnavailable(
                "Text translation queue is full".into(),
            ))
        }
        _ => {
            return Err(conflict(
                "state_conflict",
                "Text translation is not currently admissible; refresh its status",
            ))
        }
    };
    let job = state
        .local
        .store
        .background_job(&id)
        .await?
        .ok_or(ApiError::NotFound("text translation job"))?;
    state.local.models.translation.wake.notify_one();
    state.local.models.translation.background_wake.notify_one();
    Ok(json!({"version":1,"job_id":id,"state":job.state}))
}
pub async fn job(state: &TextWorker<'_>, id: &str) -> Result<Value, ApiError> {
    job_with_payload(state, id)
        .await?
        .map(|(row, _)| row)
        .ok_or(ApiError::NotFound("text translation job"))
}

/// Distinguish a retired queue row from an invalid producer. Keep the payload
/// with its projection so a cue read never needs a second queue lookup.
pub async fn job_with_payload(
    state: &TextWorker<'_>,
    id: &str,
) -> Result<Option<(Value, JobPayload)>, ApiError> {
    let Some(job) = state.local.store.background_job(id).await? else {
        return Ok(None);
    };
    // Same local authenticated catalogue scope as ordinary /files/{id}/subs reads.
    // No remote source references or library credentials enter this route.
    let payload = job.supported_payload()?;
    if !matches!(
        payload,
        JobPayload::SubtitleTextTranslate { .. }
            | JobPayload::SubtitleTextTranslateArtifact { .. }
            | JobPayload::SubtitleTextModelOperation { .. }
    ) {
        return Err(ApiError::NotFound("text translation job"));
    }
    let row = projection(state, &job, &payload).await?;
    Ok(Some((row, payload)))
}
async fn projection(
    state: &TextWorker<'_>,
    job: &BackgroundJob,
    payload: &JobPayload,
) -> Result<Value, ApiError> {
    let mut result = Value::Null;
    if job.state == JobState::Succeeded {
        if let JobPayload::SubtitleTextTranslate { file_id, .. }
        | JobPayload::SubtitleTextTranslateArtifact { file_id, .. } = payload
        {
            if let (Some(file), Some(key)) =
                (state.local.store.get_file(*file_id).await?, &job.result_ref)
            {
                for track in &file.subtitle_streams {
                    if file
                        .downloaded_subtitle(track.index)
                        .and_then(|caption| caption.text_translation.as_ref())
                        .is_some_and(|origin| origin.artifact_key == *key)
                    {
                        result = json!({"file_id":file_id.to_string(),"subtitle_index":track.index,"downloaded_subtitle_id":key,"language":"en"});
                        break;
                    }
                }
            }
        }
    }
    let checkpoint = job
        .checkpoint
        .as_ref()
        .filter(|checkpoint| checkpoint["fence"].as_i64() == Some(job.fence));
    let (phase, reason) = status_phase(
        job.state,
        matches!(
            payload,
            JobPayload::SubtitleTextTranslate { .. }
                | JobPayload::SubtitleTextTranslateArtifact { .. }
        ),
        checkpoint,
        job.fence,
        state.local.transcode.speech_capacity_observation().await.2,
    );
    Ok(
        json!({"version":1,"job_id":job.id,"state":job.state,"phase":phase,"reason":reason.or_else(||job.last_error_code.as_deref().map(super::manager::safe_reason)),"retryable":matches!(job.state,JobState::Failed|JobState::Cancelled),"progress":{"completed":checkpoint.and_then(|c|c["completed_cues"].as_u64()).unwrap_or(0),"total":checkpoint.and_then(|c|c["total_cues"].as_u64()).unwrap_or(0)},"result":result}),
    )
}

fn status_phase(
    state: JobState,
    is_text_translate: bool,
    checkpoint: Option<&Value>,
    fence: i64,
    capacity_available: bool,
) -> (Option<&str>, Option<&'static str>) {
    let checkpoint = checkpoint.filter(|checkpoint| checkpoint["fence"].as_i64() == Some(fence));
    let phase = checkpoint.and_then(|checkpoint| checkpoint["phase"].as_str());
    let waiting = state == JobState::Queued && is_text_translate && !capacity_available;
    if waiting {
        (
            Some("waiting_for_capacity"),
            Some("waiting_for_playback_capacity"),
        )
    } else {
        (phase, None)
    }
}

#[cfg(test)]
mod status_phase_tests {
    use super::status_phase;
    use plurx_core::store::background_jobs::JobState;
    use serde_json::json;

    #[test]
    fn fresh_queued_translation_reports_capacity_wait() {
        assert_eq!(
            status_phase(JobState::Queued, true, None, 1, false),
            (
                Some("waiting_for_capacity"),
                Some("waiting_for_playback_capacity")
            )
        );
    }

    #[test]
    fn queued_model_operation_keeps_its_download_phase() {
        let checkpoint = json!({"fence": 1, "phase": "downloading"});
        assert_eq!(
            status_phase(JobState::Queued, false, Some(&checkpoint), 1, false),
            (Some("downloading"), None)
        );
    }

    #[test]
    fn running_model_operation_preserves_capacity_phase() {
        let checkpoint = json!({"fence": 1, "phase": "waiting_for_capacity"});
        assert_eq!(
            status_phase(JobState::Running, false, Some(&checkpoint), 1, true),
            (Some("waiting_for_capacity"), None)
        );
    }

    #[test]
    fn stale_checkpoint_is_ignored() {
        let checkpoint = json!({"fence": 0, "phase": "downloading"});
        assert_eq!(
            status_phase(JobState::Queued, false, Some(&checkpoint), 1, false),
            (None, None)
        );
    }
}
