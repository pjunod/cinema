//! Attach a local copy range when an indexed local copy falls back to rolling.
use super::manager_rolling_retained::AttachedRollingSession;
use super::*;
use crate::copy_analysis::{CopyRecipe, LocalPlaybackOwner};
use crate::copyrange::{LocalCopyRange, LocalCopyRangeStart};
use plurx_core::domain::MediaFile;
use tokio_util::sync::CancellationToken;

pub(super) struct LocalRangeTransport<'a> {
    pub(super) transport: Option<&'a str>,
}

pub(super) struct LocalRollingStart<'a> {
    pub(super) file: &'a MediaFile,
    pub(super) context: HlsContext,
    pub(super) recipe: CopyRecipe,
    pub(super) kind: SessionKind,
    pub(super) owner: SessionOwner<'a>,
    pub(super) recovery: &'a SessionRecoveryIdentity,
    pub(super) transport: Option<&'a str>,
    pub(super) item_title: &'a str,
}

/// A range is producing before registration gives the rolling session its
/// retirement responsibility. Keep cleanup owned if that start is cancelled.
struct PendingLocalRange(Option<Arc<LocalCopyRange>>);

impl PendingLocalRange {
    async fn decline(mut self, reason: &str) -> Result<Option<StartInfo>, String> {
        let range = self.0.as_ref().expect("a pending range");
        range.retire();
        range.settle_for_rolling().await?;
        self.0 = None;
        record_refusal(reason);
        Ok(None)
    }
}

impl Drop for PendingLocalRange {
    fn drop(&mut self) {
        if let Some(range) = self.0.take() {
            range.retire();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    if let Err(error) = range.settle_for_rolling().await {
                        tracing::warn!(
                            target: "plurxd::transcode",%error, "cancelled local copy range cleanup did not settle");
                    }
                });
            }
        }
    }
}

fn record_refusal(reason: &str) {
    tracing::debug!(target: "plurxd::transcode", %reason, "local copy range declined; using rolling copy");
}

/// A rolling copy's recipe for a range. The rolling segmenter drops a stripped
/// film's Dolby Vision layers after the muxer; a range has no such reader, and
/// its measured output must match the one it serves, so FFmpeg strips both.
fn range_recipe(mut recipe: CopyRecipe) -> CopyRecipe {
    recipe.video = recipe.video.with_dolby_vision_dropped_after_mux(false);
    recipe
}

impl TranscodeManager {
    pub(super) async fn try_attach_local_rolling_range(
        &self,
        start: LocalRollingStart<'_>,
    ) -> Result<Option<StartInfo>, String> {
        let LocalRollingStart {
            file,
            mut context,
            recipe,
            kind,
            owner,
            recovery,
            transport,
            item_title,
        } = start;
        let recipe = range_recipe(recipe);
        // A range ends at an SPS or VPS that changes, or a second PPS id. The
        // rolling copy plays on, so a film known to change its sets stays there,
        // and so does one nobody has measured yet. That start measures it.
        if recipe.video.hevc_parameter_sets_vary() {
            record_refusal("hevc_parameter_sets_vary");
            return Ok(None);
        }
        let (Some(identity), Some(observations)) =
            (&self.source_identity, &self.copy_observation_dir)
        else {
            return Ok(None);
        };
        let viewer = crate::playback_viewer_demand::PlaybackViewerDemand {
            principal: recovery.principal.clone(),
            playback_id: owner.playback_id.to_owned(),
        };
        let Ok(playback_owner) = LocalPlaybackOwner::of(&viewer) else {
            return Ok(None);
        };
        let namespace = match self.store.instance_id().await {
            Ok(namespace) => namespace,
            Err(error) => {
                record_refusal(&error.to_string());
                return Ok(None);
            }
        };
        let deadline = self.playlist_request_deadline();
        let charge = crate::copyrange::admission_charge(
            file.size,
            file.duration_ms,
            recipe.tracks(file).audio_bits_per_second,
        );
        let memory = match self
            .admissions
            .copy_memory()
            .acquire(
                charge,
                crate::admission::CopyPriority::Live,
                tokio::time::Instant::from_std(deadline),
            )
            .await
        {
            Ok(permit) => Arc::new(permit),
            Err(refusal) => {
                let reason = match refusal {
                    crate::admission::CopyMemoryRefusal::Busy => "copy_range_memory_busy",
                    crate::admission::CopyMemoryRefusal::OverCeiling => "copy_range_memory_limit",
                };
                record_refusal(reason);
                return Ok(None);
            }
        };
        let session_id = uuid::Uuid::new_v4().to_string();
        let stop = CancellationToken::new();
        let start_seconds = context.start_seconds;
        let audio_delivery = recipe.audio_delivery.clone();
        let range = match LocalCopyRange::start(LocalCopyRangeStart {
            store: Arc::clone(&self.store),
            identity,
            file: Arc::new(file.clone()),
            recipe,
            analysis: self.vod.copy_analysis_registry(),
            memory,
            start_seconds,
            session: &session_id,
            owner: playback_owner,
            ledger: Arc::new(crate::source_generation::SourceRenditionOwners::default()),
            work_dir: &self.work_dir,
            observation_root: observations,
            runtime_cache: &self.runtime_cache,
            catalog_namespace: namespace,
            node_id: &identity.node_id,
            deadline,
            stop: &stop,
        })
        .await
        {
            Ok(range) => range,
            Err(reason) => {
                record_refusal(&reason);
                return Ok(None);
            }
        };
        let mut pending = PendingLocalRange(Some(Arc::clone(&range)));
        let media_origin_ms = match range
            .wait_admitted(transport, start_seconds, 1.0, deadline)
            .await
        {
            Ok(origin) => origin,
            Err(reason) => return pending.decline(&reason).await,
        };
        if let Err(reason) = range.physical_fence().await {
            return pending.decline(&reason).await;
        }
        // Cues are cut against the media's clock; the session reports the
        // first picture, as every copy session does.
        context.media_origin_seconds = media_origin_ms as f64 / 1_000.0;
        // The range keeps the source's clock. A retained copy tried first may
        // have left its muxer's zero here.
        context.film_zero_seconds = 0;
        let picture_lead_ms = range.picture_lead_ms();
        let media_origin_seconds = (media_origin_ms + picture_lead_ms) as f64 / 1_000.0;
        let height = file.height.unwrap_or(0);
        let grade = OutputGrade::Sdr;
        let session = match self
            .build_attached_rolling_session(AttachedRollingSession {
                backing: RollingBacking::for_local_range(range).await,
                frozen: FrozenHlsPresentation::new(file.clone(), context, &kind),
                picture_lead_ms,
                artifact: None,
                recovery: Some(recovery),
                kind,
                audio: audio_delivery.clone(),
                grade,
                tone_mapped: false,
                height,
                user_name: owner.user_name,
                supersession_user: owner.supersession_user,
                playback_id: owner.playback_id,
                item_title,
                automatic: owner.automatic,
                encoder: "copy",
                control_kind: "local-copy-range",
                already_published: false,
            })
            .await
        {
            Ok(session) => session,
            Err(reason) => return pending.decline(&reason).await,
        };
        let registration = self
            .register_session(&session_id, Arc::clone(&session), 0)
            .await;
        // On rejection register_session already delegated retirement to its
        // owner. On success the registered session has that responsibility.
        pending.0 = None;
        registration.map_err(|reason| reason.start_error("local copy range"))?;
        self.emit_session_event(
            &session_id,
            &session,
            "session_start",
            SessionEventFields::default(),
        )
        .await;
        Ok(Some(StartInfo {
            hdr10plus_carried: false,
            hdr10plus_generated: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            processed_dv_profile: None,
            processed_fel: None,
            degraded_processing: None,
            retained_output: None,
            audio_delivery,
            playlist_url: format!("/api/v1/hls/{session_id}/index.m3u8"),
            session_id,
            duration_ms: file.duration_ms,
            start_seconds,
            media_origin_seconds,
            target_height: height,
            kind,
            encoder: "copy",
            grade,
            vod: false,
            control_lease_timeout_ms: crate::playback_control::ROLLING_LEASE_TIMEOUT_MS,
        }))
    }
}

#[cfg(test)]
pub async fn attach_test_local_rolling_range(
    manager: &TranscodeManager,
    file: &MediaFile,
    video: transcode::CopyVideoOptions,
    start_seconds: f64,
    recovery: &SessionRecoveryIdentity,
) -> Result<Option<StartInfo>, String> {
    manager
        .try_attach_local_rolling_range(LocalRollingStart {
            file,
            context: HlsContext {
                film_zero_seconds: 10,
                bandwidth: None,
                file_id: file.id,
                start_seconds,
                media_origin_seconds: 0.0,
                codecs: String::new(),
                codec_facts: None,
                supplemental_codecs: None,
                frame_rate: None,
            },
            recipe: CopyRecipe {
                video,
                audio_index: None,
                transcode_audio: false,
                audio_delivery: None,
            },
            kind: SessionKind::Copy {
                aac: false,
                preserve_dolby_vision: false,
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
            },
            owner: SessionOwner {
                user_name: "viewer",
                supersession_user: "viewer",
                playback_id: "playback-1",
                automatic: false,
            },
            recovery,
            transport: Some("hlsjs"),
            item_title: "Local range fixture",
        })
        .await
}
