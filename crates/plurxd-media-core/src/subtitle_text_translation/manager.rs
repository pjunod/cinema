//! One serial text-model/caption pass on the existing subtitle worker loop.
use super::TextWorker;
use super::{artifacts, config, engine, text, ADAPTER_CONTRACT, MODEL_ID};
use crate::subtitle_translation::ttfc::{FirstJob, Kind};
use crate::{
    background_jobs::{ActiveBackgroundJob, JobFence},
    fragment_admission::FragmentAdmission,
};
use plurx_core::{
    domain::{DownloadedSubtitle, MediaFile, SubtitleTextTranslation},
    error::StoreError,
    store::{
        background_jobs::{CandidateQuery, ClaimJob, JobKind, JobPayload, JobSettlement},
        background_jobs_transcription::{
            artifact_key, ModelAction, SubtitleModelReceipt, SubtitlePhase,
        },
    },
};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;
/// An attempt's end. `reason` is kept as it was given, so the node log can
/// name the check that refused; [`attempt_reason`] reduces it to the bounded
/// code the job is settled with.
fn failure(reason: &str) -> StoreError {
    StoreError::Task(reason.into())
}
fn interrupted(cancel: &CancellationToken) -> Result<(), StoreError> {
    if cancel.is_cancelled() {
        Err(failure("worker_interrupted"))
    } else {
        Ok(())
    }
}
async fn phase(
    fence: &JobFence,
    phase: SubtitlePhase,
    done: usize,
    total: usize,
) -> Result<(), StoreError> {
    if !fence
        .observe_text_progress(
            phase,
            u32::try_from(done).map_err(|_| failure("output_invalid"))?,
            u32::try_from(total).map_err(|_| failure("output_invalid"))?,
        )
        .await?
    {
        return Err(failure("worker_interrupted"));
    }
    Ok(())
}
async fn infer(
    state: &TextWorker<'_>,
    bundle: Arc<artifacts::VerifiedBundle>,
    cues: Vec<text::TextCue>,
    fence: &JobFence,
    admission: Arc<FragmentAdmission>,
    cancel: &CancellationToken,
    (offset, overall): (usize, usize),
) -> Result<Vec<text::TextCue>, StoreError> {
    let total = cues.len();
    phase(fence, SubtitlePhase::Translating, offset, overall).await?;
    let progress = Arc::new(AtomicUsize::new(0));
    let keepalive: Arc<dyn Send + Sync> = admission.clone();
    let inference =
        engine::translate_with_progress(bundle, cues, cancel.clone(), keepalive, progress.clone());
    tokio::pin!(inference);
    let capacity =
        crate::subtitle_transcription::watch_speech_capacity(state.local.transcode, &admission);
    tokio::pin!(capacity);
    let mut prior = 0;
    loop {
        tokio::select! {
            result=&mut inference=>{let output=result.map_err(|why|failure(&why))?;phase(fence,SubtitlePhase::Validating,offset+total,overall).await?;return Ok(output);},
            ()=&mut capacity=>{cancel.cancel();let _=inference.await;return Err(failure("waiting_for_playback_capacity"));},
            ()=tokio::time::sleep(Duration::from_millis(500))=>{let done=progress.load(Ordering::Acquire).min(total);if done!=prior{if let Err(error)=phase(fence,SubtitlePhase::Translating,offset+done,overall).await { cancel.cancel(); let _=inference.await; return Err(error); }prior=done;}}
        }
    }
}
async fn current_source(
    state: &TextWorker<'_>,
    file: &MediaFile,
    held: &crate::fragment_index_cluster::SourceFence,
) -> Result<(), StoreError> {
    if !held.unchanged().await {
        return Err(failure("source_changed"));
    }
    let current = state
        .local
        .store
        .get_file(file.id)
        .await?
        .filter(|current| current.size == file.size && current.mtime == file.mtime)
        .ok_or_else(|| failure("source_changed"))?;
    let named = crate::fragment_index_cluster::open_source_playback_fence(
        &current,
        Some(held.object_version()),
    )
    .await
    .map_err(|_| failure("source_changed"))?;
    if plurx_core::media_io::identity(&named.handle).await.ok()
        != plurx_core::media_io::identity(&held.handle).await.ok()
        || !named.unchanged().await
    {
        return Err(failure("source_changed"));
    }
    Ok(())
}
/// Whether this server would translate a job as the server that queued it
/// would have. The model digest and the adapter contract fix what a translation
/// says. The engine digest covers the whole server executable, so it differs
/// after every upgrade; it is provenance and does not decide.
fn same_recipe(bundle: &str, model: &str, adapter: &str) -> Result<(), StoreError> {
    if bundle != model {
        return Err(failure("model_changed"));
    }
    if adapter != ADAPTER_CONTRACT {
        return Err(failure("engine_changed"));
    }
    Ok(())
}
async fn execute(
    state: &TextWorker<'_>,
    job_id: &str,
    source: &JobPayload,
    fence: &JobFence,
    admission: Option<Arc<FragmentAdmission>>,
    cancel: &CancellationToken,
) -> Result<bool, StoreError> {
    interrupted(cancel)?;
    match source {
        JobPayload::SubtitleTextModelOperation {
            action,
            model_sha256,
            target_boot_id,
            ..
        } => {
            if target_boot_id != &state.local.models.boot_id {
                return Err(failure("worker_changed"));
            }
            phase(fence, SubtitlePhase::Downloading, 0, 0).await?;
            let bundle = match action {
                ModelAction::Install => artifacts::install(&state.local.models.root, cancel).await,
                ModelAction::Verify => artifacts::inspect(&state.local.models.root, cancel).await,
                _ => return Err(failure("model_unverified")),
            }
            .map_err(|why| failure(&why))?;
            if bundle.bundle_digest != *model_sha256 {
                return Err(failure("model_changed"));
            }
            phase(fence, SubtitlePhase::WaitingForCapacity, 0, 0).await?;
            let admission = Arc::new(
                state
                    .local
                    .transcode
                    .admit_speech_queued(cancel)
                    .await
                    .ok_or_else(|| failure("waiting_for_playback_capacity"))?,
            );
            let bundle = Arc::new(bundle);
            let before = super::engine_identity()
                .await
                .map_err(|why| failure(&why))?;
            phase(fence, SubtitlePhase::Verifying, 0, 3).await?;
            let keepalive: Arc<dyn Send + Sync> = admission.clone();
            let verification = engine::self_test(bundle.clone(), cancel.clone(), keepalive);
            tokio::pin!(verification);
            tokio::select! {
                result=&mut verification=>result.map_err(|why|failure(&why))?,
                ()=crate::subtitle_transcription::watch_speech_capacity(state.local.transcode,&admission)=>{cancel.cancel();let _=verification.await;return Err(failure("waiting_for_playback_capacity"));}
            }
            phase(fence, SubtitlePhase::Validating, 3, 3).await?;
            interrupted(cancel)?;
            let named = artifacts::inspect(&state.local.models.root, cancel)
                .await
                .map_err(|why| failure(&why))?;
            if named.identity() != bundle.identity()
                || super::engine_identity()
                    .await
                    .map_err(|why| failure(&why))?
                    != before
            {
                return Err(failure("model_changed"));
            }
            fence
                .publish_subtitle_model(
                    source.clone(),
                    SubtitleModelReceipt {
                        node_id: String::new(),
                        boot_id: String::new(),
                        model_id: MODEL_ID.into(),
                        model_sha256: bundle.bundle_digest.clone(),
                        adapter_contract: ADAPTER_CONTRACT.into(),
                        engine_sha256: before.0,
                        model_file_identity: bundle.identity(),
                        engine_file_identity: before.1,
                        job_id: String::new(),
                        fence: 0,
                        verified_at_ms: 0,
                    },
                    Vec::new(),
                )
                .await
        }
        JobPayload::SubtitleTextTranslate {
            file_id,
            source_size,
            source_mtime,
            subtitle_index,
            input_sha256,
            source_language,
            target_language,
            model_sha256,
            adapter_contract,
            ..
        }
        | JobPayload::SubtitleTextTranslateArtifact {
            file_id,
            source_size,
            source_mtime,
            subtitle_index,
            input_sha256,
            source_language,
            target_language,
            model_sha256,
            adapter_contract,
            ..
        } => {
            let admission = admission.ok_or_else(|| failure("waiting_for_playback_capacity"))?;
            if !config::read(state.local.store.as_ref())
                .await
                .map_err(|_| failure("configuration_conflict"))?
                .enabled
            {
                return Err(failure("disabled"));
            }
            if !super::verified(state).await? {
                return Err(failure("model_unverified"));
            }
            let file = state
                .local
                .store
                .get_file(*file_id)
                .await?
                .filter(|file| file.size == *source_size && file.mtime == *source_mtime)
                .ok_or_else(|| failure("source_changed"))?;
            phase(fence, SubtitlePhase::CheckingSource, 0, 0).await?;
            let held = crate::fragment_index_cluster::open_source_playback_fence(&file, None)
                .await
                .map_err(|_| failure("source_changed"))?;
            let (input, _input_pin) = super::artifact_input_bytes(
                state.subs_dir,
                &file,
                *subtitle_index,
                &state.source.open_access(),
                input_sha256,
            )
            .await
            .map_err(|why| failure(&why))?;
            let cues = text::parse(&input).map_err(|_| failure("subtitle_invalid"))?;
            current_source(state, &file, &held).await?;
            let bundle = Arc::new(
                artifacts::inspect(&state.local.models.root, cancel)
                    .await
                    .map_err(|why| failure(&why))?,
            );
            same_recipe(&bundle.bundle_digest, model_sha256, adapter_contract)?;
            let bundle_identity = bundle.identity();
            let engine = super::engine_identity()
                .await
                .map_err(|why| failure(&why))?;
            let mut translated = std::collections::BTreeMap::new();
            for saved in state
                .local
                .store
                .read_text_translation_cues(source.clone())
                .await?
            {
                let original = cues
                    .get(saved.cue_index as usize)
                    .ok_or_else(|| failure("subtitle_changed"))?;
                let input_digest = plurx_core::store::subtitle_translation::digest(original)?;
                if saved.input_sha256 != input_digest
                    || saved.id != original.id
                    || saved.start_ms != original.start_ms
                    || saved.end_ms != original.end_ms
                {
                    return Err(failure("subtitle_changed"));
                }
                translated.insert(
                    saved.cue_index as usize,
                    text::TextCue {
                        id: saved.id,
                        start_ms: saved.start_ms,
                        end_ms: saved.end_ms,
                        text: saved.text,
                    },
                );
            }
            let playheads = viewer_requests(state, job_id)
                .await?
                .into_iter()
                .map(|request| request.position_ms)
                .collect::<Vec<_>>();
            let missing = next_slice(&cues, &translated, &playheads);
            if !missing.is_empty() {
                let chunk = missing
                    .iter()
                    .map(|index| cues[*index].clone())
                    .collect::<Vec<_>>();
                // Only a traced viewer job still waiting for its first
                // slice records these.
                let ttfc = |stage| {
                    state.local.models.translation.ttfc.stage(
                        crate::subtitle_translation::ttfc::Kind::Text,
                        job_id,
                        0,
                        stage,
                        crate::clock::clock_ms(),
                    )
                };
                ttfc(crate::subtitle_translation::ttfc::Stage::Decoded);
                let output = infer(
                    state,
                    bundle,
                    chunk.clone(),
                    fence,
                    admission.clone(),
                    cancel,
                    (translated.len(), cues.len()),
                )
                .await?;
                ttfc(crate::subtitle_translation::ttfc::Stage::Inferred);
                if output.len() != chunk.len()
                    || output.iter().zip(&chunk).any(|(translated, original)| {
                        translated.id != original.id
                            || translated.start_ms != original.start_ms
                            || translated.end_ms != original.end_ms
                    })
                {
                    return Err(failure("output_invalid"));
                }
                let drafts = output
                    .iter()
                    .zip(&missing)
                    .map(|(cue, index)| {
                        Ok(
                            plurx_core::store::subtitle_text_translation::TextTranslationCue {
                                cue_index: *index as u32,
                                input_sha256: plurx_core::store::subtitle_translation::digest(
                                    &cues[*index],
                                )?,
                                id: cue.id.clone(),
                                start_ms: cue.start_ms,
                                end_ms: cue.end_ms,
                                text: cue.text.clone(),
                            },
                        )
                    })
                    .collect::<Result<Vec<_>, StoreError>>()?;
                current_source(state, &file, &held).await?;
                interrupted(cancel)?;
                if !fence.publish_text_slice(source.clone(), drafts).await? {
                    return Err(failure("slice_publication_refused"));
                }
                for (cue, index) in output.into_iter().zip(missing) {
                    translated.insert(index, cue);
                }
            }
            if translated.len() < cues.len() {
                let checkpoint = serde_json::json!({"recipe_digest":artifact_key(source)?,"completed_cues":translated.len(),"total_cues":cues.len(),"phase":"translating","fence":fence.snapshot().await.ok_or_else(||failure("worker_interrupted"))?.fence});
                if !fence
                    .settle(JobSettlement::Yield {
                        error_code: None,
                        checkpoint: Some(checkpoint),
                        not_before_ms: crate::clock::clock_ms() + 1,
                    })
                    .await?
                {
                    return Err(failure("worker_interrupted"));
                }
                return Ok(true);
            }
            let output = translated.into_values().collect::<Vec<_>>();
            let bytes = text::render(&output).map_err(|_| failure("output_invalid"))?;
            let vtt = String::from_utf8(bytes).map_err(|_| failure("output_invalid"))?;
            if vtt.len() > plurx_core::store::MAX_DOWNLOADED_SUBTITLE_BYTES {
                return Err(failure("subtitle_too_large"));
            }
            current_source(state, &file, &held).await?;
            let (_current_input, _current_pin) = super::artifact_input_bytes(
                state.subs_dir,
                &file,
                *subtitle_index,
                &state.source.open_access(),
                input_sha256,
            )
            .await
            .map_err(|why| failure(&why))?;
            if artifacts::inspect(&state.local.models.root, cancel)
                .await
                .map_err(|why| failure(&why))?
                .identity()
                != bundle_identity
                || super::engine_identity()
                    .await
                    .map_err(|why| failure(&why))?
                    != engine
            {
                return Err(failure("model_changed"));
            }
            interrupted(cancel)?;
            phase(fence, SubtitlePhase::Publishing, output.len(), output.len()).await?;
            let key = artifact_key(source)?;
            let caption = DownloadedSubtitle {
                source_size: *source_size,
                source_mtime: *source_mtime,
                provider_file_id: 0,
                transcription: None,
                text_translation: Some(SubtitleTextTranslation {
                    artifact_key: key,
                    subtitle_index: *subtitle_index,
                    input_sha256: input_sha256.clone(),
                    source_language: source_language.clone(),
                    target_language: target_language.clone(),
                    model_id: MODEL_ID.into(),
                    model_sha256: model_sha256.clone(),
                    adapter_contract: ADAPTER_CONTRACT.into(),
                    engine_sha256: engine.0,
                    generated_at_ms: crate::clock::clock_ms(),
                }),
                language: target_language.clone(),
                title: format!("English · translated from {source_language}"),
                hearing_impaired: false,
                forced: false,
                vtt,
            };
            // The admission remains alive until fenced publication completes.
            let published = fence.publish_transcription(source.clone(), caption).await;
            drop(admission);
            published
        }
        _ => Ok(false),
    }
}
/// How long after its creation a watched text translation may still ask
/// for the preempting admission before its first slice: a backstop for a job
/// whose first slice keeps failing.
const VIEWER_TEXT_PREEMPTS_FOR_MS: i64 = 10 * 60 * 1000;

/// Whether this text translation takes the preempting viewer admission
/// (asking background work to yield) instead of a single try at a free turn.
/// Only a watched job's first slice does, which is all its first cue needs:
/// later slices run ahead of the player and take free turns, so a watched
/// track does not keep background work (and parked scans) yielding.
fn viewer_text_preempts(viewer: bool, fresh: bool, created_at_ms: i64, now_ms: i64) -> bool {
    viewer && fresh && now_ms.saturating_sub(created_at_ms) < VIEWER_TEXT_PREEMPTS_FOR_MS
}

/// Whether this job has published no slice yet.
fn first_slice(candidate: &plurx_core::store::background_jobs::BackgroundJob) -> bool {
    candidate
        .checkpoint
        .as_ref()
        .and_then(|checkpoint| checkpoint["completed_cues"].as_u64())
        .unwrap_or(0)
        == 0
}

/// Cues translated and published together.
const SLICE_CUES: usize = 8;

/// The next cues to translate: the untranslated ones from a viewer's playhead
/// onwards, then the ones before it. Each cue is translated on its own, so any
/// order gives the same track. Viewers at different places take turns; with
/// nobody watching, the work runs from the first cue.
fn next_slice(
    cues: &[text::TextCue],
    translated: &std::collections::BTreeMap<usize, text::TextCue>,
    playheads: &[i64],
) -> Vec<usize> {
    let playhead = if playheads.is_empty() {
        0
    } else {
        playheads[translated.len().div_ceil(SLICE_CUES) % playheads.len()]
    };
    // Judge each cue, not a starting index: a sign that stays up for most of
    // the film ends after every playhead without marking where the viewer is.
    let (ahead, behind): (Vec<_>, Vec<_>) = (0..cues.len())
        .filter(|index| !translated.contains_key(index))
        .partition(|index| cues[*index].end_ms > playhead);
    ahead.into_iter().chain(behind).take(SLICE_CUES).collect()
}

/// The request of each viewer waiting on this translation: where they are
/// watching, and when they asked.
async fn viewer_requests(
    state: &TextWorker<'_>,
    job_id: &str,
) -> Result<Vec<plurx_core::store::ai_subtitles::Intent>, StoreError> {
    use plurx_core::store::ai_subtitles::IntentAccess;
    let now = crate::clock::clock_ms();
    let mut requests = Vec::new();
    for waiter in waiting_viewers(state, job_id).await? {
        let Some(user) = waiter
            .scope
            .strip_prefix("subtitle-text-user:")
            .and_then(|user| user.parse().ok())
        else {
            continue;
        };
        // A request made outside the AI subtitle API has no receipt here.
        if let Some(intent) = state
            .local
            .store
            .ai_subtitle_intent(
                user,
                now,
                IntentAccess::Operation {
                    id: waiter.request_id,
                },
            )
            .await?
        {
            requests.push(intent);
        }
    }
    Ok(requests)
}

/// Whether a viewer still waits on this text translation.
async fn viewer_waiting(state: &TextWorker<'_>, job_id: &str) -> Result<bool, StoreError> {
    Ok(!waiting_viewers(state, job_id).await?.is_empty())
}

/// The pending live requests on this text translation, not those whose player
/// released them into a background finish (`IntentAccess::ReleaseTextViewer`).
async fn waiting_viewers(
    state: &TextWorker<'_>,
    job_id: &str,
) -> Result<Vec<plurx_core::store::background_jobs::JobWaiter>, StoreError> {
    let now = crate::clock::clock_ms();
    Ok(state
        .local
        .store
        .job_waiters(plurx_core::store::background_jobs::WaiterQuery {
            job_id: job_id.into(),
            after: None,
            limit: 16,
        })
        .await?
        .waiters
        .into_iter()
        .filter(|waiter| {
            waiter.consumer_kind == "subtitle_text_translation"
                && waiter.state == "pending"
                && waiter.deadline_ms.is_none_or(|deadline| deadline > now)
        })
        .collect())
}

/// Which jobs a text pass runs. A viewer's lane never waits behind work
/// nobody is watching; see `subtitle_translation::manager::worker_pass`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// Translations a viewer waits on.
    Viewer,
    /// Model operations and translations whose viewer has left.
    Background,
}

/// Runs the first job of `lane` that can run. Returns whether to look again
/// soon: a job ran, or a viewer's slice was refused its turn.
pub async fn worker_pass(
    state: &TextWorker<'_>,
    lane: Lane,
    shutdown: &CancellationToken,
) -> Result<bool, StoreError> {
    let authority = std::sync::Arc::clone(&state.local.authority);
    let candidates = |kinds| {
        state.local.store.job_candidates(CandidateQuery {
            node_id: state.local.node_id.to_owned(),
            kinds,
            after: None,
            now_ms: crate::clock::clock_ms(),
            limit: 16,
            admissible_only: false,
        })
    };
    // Model work goes first and has its own listing: translations wait for the
    // model to be verified, so a long queue of them must not hide that job.
    let mut jobs = candidates(vec![JobKind::SubtitleTextModelOperation])
        .await?
        .jobs;
    let translations = candidates(vec![
        JobKind::SubtitleTextTranslate,
        JobKind::SubtitleTextTranslateArtifact,
    ])
    .await?
    .jobs;
    // After a restart the model is verified again before it may be used. Until
    // then translations wait; claiming one would only fail it.
    if !translations.is_empty() && super::verified(state).await? {
        jobs.extend(translations);
    }
    let mut viewer_refused = false;
    for candidate in jobs {
        let source = candidate.supported_payload()?;
        if shutdown.is_cancelled() {
            continue;
        }
        if !authority.may_execute_job(source.kind()).await {
            // A text model operation installs on the node it names, so only
            // that node could run it; a learner, which runs no AI subtitle
            // work (owner, 2026-12-19), settles its own. Translations stay
            // queued: an administrator cancels and retries them on a voter.
            if matches!(source, JobPayload::SubtitleTextModelOperation { .. })
                && source.target_node_id() == Some(state.local.node_id)
                && crate::subtitle_models::refuses_ai_subtitles_by_role(authority.as_ref()).await
            {
                tracing::info!(
                    job_id = %candidate.id,
                    "learner cancelled its own text model operation: learners run no AI subtitle work"
                );
                state
                    .local
                    .store
                    .cancel_job(plurx_core::store::background_jobs::CancelJob {
                        job_id: candidate.id.clone(),
                        now_ms: crate::clock::clock_ms(),
                    })
                    .await?;
            }
            continue;
        }
        let file_id = match &source {
            JobPayload::SubtitleTextTranslate { file_id, .. }
            | JobPayload::SubtitleTextTranslateArtifact { file_id, .. } => Some(*file_id),
            _ => None,
        };
        let viewer = match file_id {
            Some(_) => viewer_waiting(state, &candidate.id).await?,
            None => false,
        };
        if viewer != (lane == Lane::Viewer)
            || (!viewer && file_id.is_some() && state.local.models.translation.viewer_is_running())
        {
            continue;
        }
        let ttfc = &state.local.models.translation.ttfc;
        let fresh = first_slice(&candidate);
        let mut waited = std::time::Duration::ZERO;
        let admission = if file_id.is_some() {
            let started = std::time::Instant::now();
            let transcode = state.local.transcode;
            if viewer {
                transcode.note_viewer_text();
            }
            let admitted = if viewer_text_preempts(
                viewer,
                fresh,
                candidate.created_at_ms,
                crate::clock::clock_ms(),
            ) {
                transcode
                    .admit_viewer_text(shutdown)
                    .await
                    .filter(|admission| transcode.speech_capacity_available(admission))
            } else {
                transcode.admit_speech().await
            };
            waited = started.elapsed();
            if viewer {
                ttfc.permit_wait(Kind::Text, waited, admitted.is_some());
            }
            match admitted {
                Some(admission) => Some(Arc::new(admission)),
                None => {
                    viewer_refused |= viewer;
                    continue;
                }
            }
        } else {
            None
        };
        let now = crate::clock::clock_ms();
        let Some((job, deadline)) = crate::background_jobs::claim_with_resolution(
            state.local.store.as_ref(),
            &candidate,
            ClaimJob {
                job_id: candidate.id.clone(),
                expected_revision: candidate.revision,
                node_id: state.local.node_id.to_owned(),
                boot_id: state.local.models.boot_id.clone(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: source.kind(),
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            },
        )
        .await?
        else {
            continue;
        };
        let claimed_at_ms = crate::clock::clock_ms();
        // A viewer job with no slice yet starts its time-to-first-cue trace;
        // one resumed from earlier slices has no first cue left to measure.
        if let (true, true, Some(file_id)) = (viewer, fresh, file_id) {
            // The viewer's wait began with the request, which may have had to
            // extract the source track before this job could exist.
            let demand_at_ms = viewer_requests(state, &candidate.id)
                .await?
                .iter()
                .map(|request| request.issued_at_ms)
                .fold(candidate.created_at_ms, i64::min);
            ttfc.claimed(
                Kind::Text,
                &candidate.id,
                0,
                file_id,
                demand_at_ms,
                claimed_at_ms,
            );
        }
        if viewer {
            ttfc.waited(Kind::Text, &candidate.id, 0, waited);
        }
        let active = ActiveBackgroundJob::start(
            state.local.store.clone(),
            authority.clone(),
            job.token
                .clone()
                .ok_or_else(|| failure("worker_interrupted"))?,
            deadline,
            source.kind(),
        )
        .await?;
        let fence = active.fence();
        let cancel = fence.loss_token().child_token();
        let operation = plurx_core::process::bounded::cancellable(
            cancel.clone(),
            execute(state, &candidate.id, &source, &fence, admission, &cancel),
        );
        tokio::pin!(operation);
        let result = tokio::select! {result=&mut operation=>result,()=shutdown.cancelled()=>{cancel.cancel();operation.await}};
        match result {
            Ok(true) => {
                if let Some(report) = ttfc.published(
                    Kind::Text,
                    &candidate.id,
                    0,
                    FirstJob {
                        claimed_at_ms,
                        published_at_ms: crate::clock::clock_ms(),
                    },
                ) {
                    crate::subtitle_translation::ttfc::log(&report, state.local.node_id);
                }
                // A viewer's next slice is due at once (its yield asks for
                // the next millisecond); do not leave it to the loop's poll.
                // A model operation runs in the background lane, and may be
                // the verification a viewer's translation waits for.
                crate::subtitle_translation::manager::wake_after_viewer_progress(
                    &state.local.models.translation.wake,
                    viewer || file_id.is_none(),
                );
            }
            Ok(false) => {
                let _ = fence
                    .settle(JobSettlement::Stop {
                        error_code: "publication_refused".into(),
                    })
                    .await;
            }
            Err(error) => {
                let reason = attempt_reason(&error);
                let settlement = unfinished_settlement(
                    reason,
                    cancel.is_cancelled(),
                    (&candidate.id, job.failed_attempts),
                    crate::clock::clock_ms(),
                );
                // The settled code is one of a fixed set; the error itself
                // is the only record of which check refused or what the
                // store said, so keep it in the node log.
                if matches!(
                    settlement,
                    JobSettlement::Fail { .. } | JobSettlement::Retry { .. }
                ) {
                    tracing::warn!(job_id = %candidate.id, reason, %error, "subtitle text work failed");
                }
                let _ = fence.settle(settlement).await;
            }
        }
        active.finish().await;
        return Ok(true);
    }
    Ok(viewer_refused)
}
/// How an attempt of job `id` that ended with `reason` settles. An
/// interrupted attempt, or one waiting for playback capacity, goes back to
/// the queue. A model operation names the worker boot it was made for, so
/// after a restart the operation of the boot that ended is stopped, not
/// failed (`worker_changed`): nothing went wrong with the model, and the
/// restarted worker's self-install pass, or an administrator's Install or
/// Verify, makes the operation again for the new boot. A cause that another
/// attempt may not meet ([`passes_with_time`]) is charged and tried again
/// after the back-off for the `failed` attempts so far, until the job's
/// attempt limit fails it. Anything else is a failure at once.
fn unfinished_settlement(
    reason: &'static str,
    interrupted: bool,
    (id, failed): (&str, i64),
    now_ms: i64,
) -> JobSettlement {
    if interrupted || reason == "waiting_for_playback_capacity" {
        JobSettlement::Yield {
            error_code: Some(reason.into()),
            checkpoint: None,
            not_before_ms: now_ms + 1000,
        }
    } else if reason == "worker_changed" {
        JobSettlement::Stop {
            error_code: reason.into(),
        }
    } else if passes_with_time(reason) {
        JobSettlement::Retry {
            error_code: reason.into(),
            not_before_ms: now_ms
                .saturating_add(crate::background_jobs::retry_delay_ms(id, failed)),
        }
    } else {
        JobSettlement::Fail {
            error_code: reason.into(),
        }
    }
}

/// Whether `reason` is a cause the same attempt may not meet again: the
/// model download or the network under it, the model store held by another
/// installer or not to be had, and a store read or write that failed. A
/// bundle that does not verify, an engine that refuses and a full disk are
/// answers; they fail at once.
fn passes_with_time(reason: &str) -> bool {
    matches!(
        reason,
        "model_download_failed" | "model_store_unavailable" | "store_unavailable"
    )
}

/// The bounded code an attempt that ended in `error` is settled with. A
/// reason this module or the model store gave is reduced by
/// [`safe_reason`]; any other error is the store's own.
fn attempt_reason(error: &StoreError) -> &'static str {
    match error {
        StoreError::Task(reason) => safe_reason(reason),
        _ => "store_unavailable",
    }
}

pub(crate) fn safe_reason(message: &str) -> &'static str {
    for reason in [
        "waiting_for_playback_capacity",
        "worker_interrupted",
        "configuration_conflict",
        "disabled",
        "worker_changed",
        "source_changed",
        "subtitle_changed",
        "subtitle_unavailable",
        "subtitle_invalid",
        "subtitle_too_large",
        "model_missing",
        "model_not_installed",
        "model_unverified",
        "model_self_test_failed",
        "text_self_test_failed",
        "text_inference_timeout",
        "text_input_too_long",
        "text_engine_failed",
        "slice_publication_refused",
        "model_changed",
        "engine_changed",
        "engine_unavailable",
        "inference_timeout",
        "output_invalid",
        // The codes `model_store_reason` and `attempt_reason` give, so a
        // settled code reads back as itself.
        "model_download_failed",
        "model_store_unavailable",
        "model_verification_failed",
        "insufficient_disk",
        "store_unavailable",
    ] {
        if message.contains(reason) {
            return reason;
        }
    }
    model_store_reason(message).unwrap_or("text_translation_failed")
}

/// The cause behind a reason of the model store or the packaged engine
/// (`subtitle_models::artifacts`), which names the exact step: one bounded
/// code for each cause an administrator can act on. A reason of no such
/// family has none.
fn model_store_reason(message: &str) -> Option<&'static str> {
    let code = message.rsplit(": ").next().unwrap_or(message);
    let family = |prefixes: &[&str]| prefixes.iter().any(|prefix| code.starts_with(prefix));
    if family(&["model_download_", "model_redirect_"]) {
        Some("model_download_failed")
    } else if family(&["model_store_", "model_install_store_", "model_temporary_"]) {
        Some("model_store_unavailable")
    } else if family(&["model_disk_"]) {
        Some("insufficient_disk")
    } else if family(&["artifact_digest_", "artifact_length_"]) || code == "artifact_changed" {
        Some("model_verification_failed")
    } else if family(&["packaged_engine_", "managed_engine_", "engine_"]) {
        Some("engine_unavailable")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten-second cues, back to back.
    fn cue(index: usize) -> text::TextCue {
        text::TextCue {
            id: index.to_string(),
            start_ms: index as i64 * 10_000,
            end_ms: (index as i64 + 1) * 10_000,
            text: "Text".into(),
        }
    }

    #[test]
    fn a_text_translation_starts_at_its_viewers_playhead_and_follows_a_seek() {
        let cues = (0..40).map(cue).collect::<Vec<_>>();
        let mut translated = std::collections::BTreeMap::new();
        let mut run = |playheads: &[i64]| {
            let slice = next_slice(&cues, &translated, playheads);
            translated.extend(slice.iter().map(|index| (*index, cues[*index].clone())));
            slice
        };
        // The cue on screen at 3:25 is the 21st.
        assert_eq!(run(&[205_000]), (20..28).collect::<Vec<_>>());
        assert_eq!(run(&[215_000]), (28..36).collect::<Vec<_>>());
        // A seek back is served next; what is already translated is skipped.
        assert_eq!(run(&[50_000]), (5..13).collect::<Vec<_>>());
        // Past the last cue still missing, it wraps to the beginning.
        assert_eq!(run(&[390_000]), vec![39, 0, 1, 2, 3, 4, 13, 14]);
        // Nobody watching: finish in film order.
        assert_eq!(run(&[]), vec![15, 16, 17, 18, 19, 36, 37, 38]);
        assert!(run(&[0]).is_empty());
        assert!(translated.into_keys().eq(0..40), "every cue, in film order");
    }

    #[test]
    fn viewers_at_different_places_take_turns() {
        let cues = (0..80).map(cue).collect::<Vec<_>>();
        let mut translated = std::collections::BTreeMap::new();
        let mut firsts = Vec::new();
        for _ in 0..4 {
            let slice = next_slice(&cues, &translated, &[0, 400_000]);
            firsts.push(slice[0]);
            translated.extend(slice.into_iter().map(|index| (index, cues[index].clone())));
        }
        assert_eq!(firsts, vec![0, 40, 8, 48]);
    }

    #[test]
    fn a_cue_that_stays_up_does_not_hold_the_work_at_its_start() {
        let mut cues = (0..40).map(cue).collect::<Vec<_>>();
        cues[1].end_ms = 400_000;
        let mut translated = std::collections::BTreeMap::new();
        let mut run = || {
            let slice = next_slice(&cues, &translated, &[205_000]);
            translated.extend(slice.iter().map(|index| (*index, cues[*index].clone())));
            slice
        };
        assert_eq!(run(), vec![1, 20, 21, 22, 23, 24, 25, 26]);
        assert_eq!(run(), (27..35).collect::<Vec<_>>());
    }

    #[test]
    fn a_playhead_after_the_last_cue_works_from_the_beginning() {
        let cues = (0..10).map(cue).collect::<Vec<_>>();
        assert_eq!(
            next_slice(&cues, &Default::default(), &[900_000]),
            (0..8).collect::<Vec<_>>()
        );
    }

    /// A model operation left over from a worker boot that ended is stopped
    /// (the job ends cancelled, as a probe of a changed source does), never
    /// failed: every restart leaves one, and the new boot makes its own. A
    /// real model failure still fails, and an interruption still yields.
    #[test]
    fn an_operation_of_an_ended_worker_boot_is_stopped_not_failed() {
        let job = ("job", 0);
        let ended = unfinished_settlement(safe_reason("worker_changed"), false, job, 1_000);
        assert!(
            matches!(&ended, JobSettlement::Stop { error_code } if error_code == "worker_changed"),
            "{ended:?}"
        );
        let failed = unfinished_settlement(safe_reason("model_changed"), false, job, 1_000);
        assert!(
            matches!(&failed, JobSettlement::Fail { error_code } if error_code == "model_changed"),
            "{failed:?}"
        );
        for (reason, interrupted) in [
            ("worker_changed", true),
            ("worker_interrupted", true),
            ("waiting_for_playback_capacity", false),
        ] {
            let yielded = unfinished_settlement(reason, interrupted, job, 1_000);
            assert!(
                matches!(&yielded, JobSettlement::Yield { error_code: Some(code), not_before_ms: 2_000, .. }
                    if code == reason),
                "{reason}: {yielded:?}"
            );
        }
    }

    /// A failed model operation keeps its cause. What the model store or the
    /// engine said is reduced to one code per cause, and a store error is
    /// the store's, where all of them used to be `text_translation_failed`.
    /// A download or a busy store is charged and tried again after the
    /// back-off (5 s, 30 s, 2 min, then 10 min), so the job's attempts are
    /// spent on causes that can pass; a bundle that does not verify, an
    /// engine that refuses and a full disk fail at once.
    #[test]
    fn a_failed_model_operation_keeps_its_cause_and_only_a_passing_one_is_retried() {
        let task = |reason: &str| attempt_reason(&failure(reason));
        for (said, code, retried) in [
            ("model_download_http_failure", "model_download_failed", true),
            ("model_download_interrupted", "model_download_failed", true),
            ("model_redirect_refused", "model_download_failed", true),
            (
                "model_install_store_busy_or_unavailable",
                "model_store_unavailable",
                true,
            ),
            (
                "model_temporary_unavailable",
                "model_store_unavailable",
                true,
            ),
            (
                "artifact_digest_mismatch",
                "model_verification_failed",
                false,
            ),
            (
                "artifact_length_mismatch",
                "model_verification_failed",
                false,
            ),
            ("model_disk_full", "insufficient_disk", false),
            ("packaged_engine_unqualified", "engine_unavailable", false),
            ("text_engine_failed", "text_engine_failed", false),
            ("model_self_test_failed", "model_self_test_failed", false),
            ("model_changed", "model_changed", false),
            ("something_unforeseen", "text_translation_failed", false),
        ] {
            assert_eq!(task(said), code, "{said}");
            assert_eq!(
                safe_reason(code),
                code,
                "a settled code reads back as itself"
            );
            let settled = unfinished_settlement(code, false, ("job", 0), 1_000);
            let matched = if retried {
                matches!(&settled, JobSettlement::Retry { error_code, .. } if error_code == code)
            } else {
                matches!(&settled, JobSettlement::Fail { error_code } if error_code == code)
            };
            assert!(matched, "{said}: {settled:?}");
        }
        // The store's own error is not a reason of the work.
        let store = attempt_reason(&StoreError::Database("database is locked".into()));
        assert_eq!(store, "store_unavailable");
        let mut waits = Vec::new();
        for failed in 0..4 {
            let JobSettlement::Retry { not_before_ms, .. } =
                unfinished_settlement(store, false, ("job", failed), 1_000)
            else {
                panic!("a store error is tried again");
            };
            waits.push((not_before_ms - 1_000) / 1_000);
        }
        for (wait, floor) in waits.iter().zip([5, 30, 120, 600]) {
            assert!(
                (floor..floor + floor / 5 + 1).contains(wait),
                "{waits:?}: {wait} s is not the {floor} s step"
            );
        }
        // An interrupted attempt is handed back whatever it was doing.
        let interrupted = unfinished_settlement("model_download_failed", true, ("job", 0), 1_000);
        assert!(
            matches!(interrupted, JobSettlement::Yield { .. }),
            "{interrupted:?}"
        );
    }

    /// A speech attempt on a GPU engine counts against the node's hardware
    /// sessions; with none free it is refused at once, not queued.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_gpu_speech_attempt_takes_a_hardware_session_and_never_waits_for_one() {
        use crate::fragment_admission::SubtitleCapacity;
        use plurx_core::transcode::{EncoderCaps, Pipeline};
        let store: Arc<dyn plurx_core::store::Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        store
            .put_setting(plurx_core::store::keys::MAX_HW_SESSIONS, "1")
            .await
            .expect("one hardware session");
        let work = crate::test_tempdir().expect("work");
        let manager = crate::transcode::TranscodeManager::new(
            Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let admission = SubtitleCapacity::admit_speech(&manager)
            .await
            .expect("speech admission");
        let other_user = manager
            .admissions()
            .try_admit_bundle(
                1,
                8,
                &crate::admission::TranscodeResourceEstimate {
                    hardware_slot: true,
                    cpu_threads: 0,
                    decoder_threads: None,
                },
                crate::admission::Priority::Speculative,
            )
            .expect("the session in use");
        assert_eq!(
            SubtitleCapacity::claim_speech_gpu(&manager, &admission).await,
            Err("hardware_session_unavailable")
        );
        drop(other_user);
        for _ in 0..2 {
            assert_eq!(
                SubtitleCapacity::claim_speech_gpu(&manager, &admission).await,
                Ok(()),
                "one session serves the whole job"
            );
        }
        assert_eq!(manager.admissions().yielding_in_use(), 1);
        store
            .put_setting(plurx_core::store::keys::MAX_HW_SESSIONS, "0")
            .await
            .expect("no hardware sessions");
        let second = SubtitleCapacity::admit_speech(&manager).await;
        if let Some(second) = second {
            assert_eq!(
                SubtitleCapacity::claim_speech_gpu(&manager, &second).await,
                Err("hardware_sessions_disabled")
            );
        }
        drop(admission);
        assert_eq!(manager.admissions().yielding_in_use(), 0);
    }

    /// Speech never costs a viewer the node's only hardware session: the node
    /// advertises it as free, the playback request gets it, and speech stops.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_playback_request_takes_the_hardware_session_speech_holds() {
        use crate::fragment_admission::SubtitleCapacity;
        use plurx_core::transcode::{EncoderCaps, Pipeline};
        let store: Arc<dyn plurx_core::store::Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        store
            .put_setting(plurx_core::store::keys::MAX_HW_SESSIONS, "1")
            .await
            .expect("one hardware session");
        let work = crate::test_tempdir().expect("work");
        let manager = crate::transcode::TranscodeManager::new(
            Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let admission = SubtitleCapacity::admit_speech(&manager)
            .await
            .expect("speech admission");
        SubtitleCapacity::claim_speech_gpu(&manager, &admission)
            .await
            .expect("an idle node");
        assert!(manager.speech_capacity_available(&admission));
        assert_eq!(manager.hardware_slots().await, (0, 1));
        let playback = manager
            .admissions()
            .try_admit_bundle(
                1,
                64,
                &crate::admission::TranscodeResourceEstimate {
                    hardware_slot: true,
                    cpu_threads: 1,
                    decoder_threads: None,
                },
                crate::admission::Priority::Live,
            )
            .expect("playback gets the hardware session");
        assert!(!manager.speech_capacity_available(&admission));
        assert!(!manager.fragment_worker_idle(&admission));
        assert_eq!(
            SubtitleCapacity::claim_speech_gpu(&manager, &admission).await,
            Err("hardware_session_unavailable")
        );
        drop(playback);
    }

    /// A background producer holds the node's one heavy turn. The single
    /// try a background text translation makes loses to it; a translation a
    /// viewer waits on queues as a preempting viewer, takes the turn as soon
    /// as the producer releases it, and reserves only the text engine's
    /// threads. It honours an upgrade's background pause, and only the
    /// job's first slice preempts.
    #[tokio::test]
    async fn a_viewer_text_translation_takes_the_heavy_turn_a_producer_releases() {
        use crate::fragment_admission::SubtitleCapacity;
        use plurx_core::transcode::{EncoderCaps, Pipeline};
        use std::{future::Future, task::Poll};
        let store: Arc<dyn plurx_core::store::Store> =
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
        assert!(
            SubtitleCapacity::admit_speech(&manager).await.is_none(),
            "a background text slice's single try loses to the held turn"
        );
        let mut viewer = Box::pin(SubtitleCapacity::admit_viewer_text(&manager, &shutdown));
        std::future::poll_fn(|cx| {
            assert!(viewer.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(title);
        let admission = viewer
            .await
            .expect("the viewer's text slice takes the released turn");
        assert_eq!(admission.cpu_threads(), engine::THREADS);
        assert!(manager.speech_capacity_available(&admission));
        assert!(
            Arc::clone(&gate).try_acquire_owned().is_err(),
            "the producer's next title waits behind the viewer"
        );
        drop(admission);
        let upgrade = manager.pause_background_for_upgrade();
        assert!(
            SubtitleCapacity::admit_viewer_text(&manager, &shutdown)
                .await
                .is_none(),
            "a viewer text slice waits out an upgrade's background pause"
        );
        drop(upgrade);

        // Only a watched job's first slice preempts, within its backstop.
        assert!(viewer_text_preempts(true, true, 1_000, 1_000));
        assert!(viewer_text_preempts(
            true,
            true,
            1_000,
            1_000 + VIEWER_TEXT_PREEMPTS_FOR_MS - 1
        ));
        assert!(!viewer_text_preempts(
            true,
            true,
            1_000,
            1_000 + VIEWER_TEXT_PREEMPTS_FOR_MS
        ));
        assert!(
            !viewer_text_preempts(true, false, 1_000, 1_000),
            "later slices of a watched job take free turns"
        );
        assert!(!viewer_text_preempts(false, true, 1_000, 1_000));
        let mut job = plurx_core::store::background_jobs::BackgroundJob {
            id: "job".into(),
            payload_version: 1,
            payload: serde_json::Value::Null,
            dedupe_key: String::new(),
            priority: 1,
            state: plurx_core::store::background_jobs::JobState::Queued,
            token: None,
            fence: 0,
            revision: 0,
            failed_attempts: 0,
            attempt_limit: 1,
            retry_deadline_ms: 0,
            attempt_errors: String::new(),
            index_diagnostic_json: String::new(),
            yield_count: 0,
            abandoned_count: 0,
            not_before_ms: 0,
            checkpoint: None,
            result_ref: None,
            last_error_code: None,
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        assert!(first_slice(&job));
        job.checkpoint = Some(serde_json::json!({"completed_cues": 0}));
        assert!(first_slice(&job));
        job.checkpoint = Some(serde_json::json!({"completed_cues": 8}));
        assert!(!first_slice(&job));
    }

    #[test]
    fn only_the_model_and_adapter_decide_whether_an_older_servers_job_goes_on() {
        assert!(same_recipe("model", "model", ADAPTER_CONTRACT).is_ok());
        let reason =
            |result: Result<(), StoreError>| safe_reason(&result.expect_err("refused").to_string());
        assert_eq!(
            reason(same_recipe("model", "other", ADAPTER_CONTRACT)),
            "model_changed"
        );
        assert_eq!(
            reason(same_recipe("model", "model", "candle-marian-0.12-v1")),
            "engine_changed"
        );
    }
}
