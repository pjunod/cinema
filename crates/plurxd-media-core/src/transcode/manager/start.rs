#[cfg(target_os = "linux")]
pub(super) const NATIVE_FEL_START_UNAVAILABLE: &str = "native_fel_start_unavailable";
#[cfg(target_os = "linux")]
pub(super) const NATIVE_CRA_RESUME_RETRY_MUXED: &str = "native_cra_resume_retry_muxed";

#[derive(Clone, Copy)]
enum CopyStartPreference {
    Required,
    #[cfg(target_os = "linux")]
    NativeFel,
    #[cfg(target_os = "linux")]
    BrowserHdr10Split,
}

impl CopyStartPreference {
    #[cfg(unix)]
    fn permits_local_range(self, selected_core_copy: bool) -> bool {
        matches!(self, Self::Required) && !selected_core_copy
    }

    /// A proved resume whose own opening was refused starts again as the
    /// ordinary mux. That mux would play the bed, so a start that only prefers
    /// this route sends the object render to the indexed one instead.
    #[cfg(target_os = "linux")]
    fn refused_resume(self, carries_render: bool, reason: String) -> String {
        if carries_render && matches!(self, Self::NativeFel) {
            return self.local_failure(reason);
        }
        vod_refusal_error(NATIVE_CRA_RESUME_RETRY_MUXED, reason)
    }

    fn local_failure(self, error: String) -> String {
        match self {
            Self::Required => error,
            #[cfg(target_os = "linux")]
            Self::NativeFel => vod_refusal_error(NATIVE_FEL_START_UNAVAILABLE, error),
            #[cfg(target_os = "linux")]
            Self::BrowserHdr10Split => vod_refusal_error(BROWSER_HDR10_SPLIT_UNAVAILABLE, error),
        }
    }
}

use super::*;

pub(crate) use plurxd_media::copyseg::rolling_copy_video_options;

#[cfg(target_os = "linux")]
pub(super) const BROWSER_HDR10_SPLIT_UNAVAILABLE: &str = "browser_hdr10_split_unavailable";

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
pub(super) struct BrowserHdr10SplitStart {
    pub(super) cleanup_deadline: tokio::time::Instant,
}

#[cfg(all(test, target_os = "linux"))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BrowserSplitTestFailure {
    ScratchUpload,
    ProducerSpawn,
}

#[cfg(all(test, target_os = "linux"))]
tokio::task_local! {
    pub(super) static BROWSER_SPLIT_TEST_FAILURE: BrowserSplitTestFailure;
}

#[cfg(all(test, target_os = "linux"))]
impl BrowserSplitTestFailure {
    fn check(self) -> Result<(), String> {
        if BROWSER_SPLIT_TEST_FAILURE
            .try_with(|fault| *fault == self)
            .unwrap_or(false)
        {
            let message = match self {
                Self::ScratchUpload => "binding the scratch upload endpoint: injected failure",
                Self::ProducerSpawn => "spawning copy pipe producer: injected failure",
            };
            Err(message.to_owned())
        } else {
            Ok(())
        }
    }
}

#[cfg(target_os = "linux")]
const BROWSER_HDR10_SPLIT_RETIREMENT: &str = "browser_split_start_unqualified";

#[cfg(target_os = "linux")]
impl BrowserHdr10SplitStart {
    pub(super) async fn settle_failure(
        self,
        manager: &TranscodeManager,
        session_id: &str,
        session: &Arc<Session>,
        mut settlement: Option<PrepublicationStartSettlement>,
        registered: bool,
        reason: String,
    ) -> String {
        // Bound the request's wait, including when exact retirement has
        // already committed. The original cleanup must finish independently.
        let retirement = tokio::time::timeout_at(
            self.cleanup_deadline,
            manager.retire_session_until_with_cause(
                session_id,
                session,
                None,
                BROWSER_HDR10_SPLIT_RETIREMENT,
            ),
        )
        .await
        .unwrap_or_else(|_| Err(replacement_deadline_error()));
        if retirement.is_ok() {
            settlement.disarm();
        }
        // On an uncertain retirement, leave the cancellation guard armed.
        // It joins the same cleanup or takes over if no terminal was admitted.
        browser_split_failure_after_retirement(reason, registered, retirement)
    }
}

#[cfg(target_os = "linux")]
fn browser_split_failure_after_retirement(
    reason: String,
    registered: bool,
    retirement: Result<RollingRetirementOutcome, String>,
) -> String {
    match retirement {
        Ok(retired)
            if retired.removed == registered
                && retired.participation == RollingRetirementParticipation::Won
                && retired.cause.as_ref() == BROWSER_HDR10_SPLIT_RETIREMENT =>
        {
            CopyStartPreference::BrowserHdr10Split.local_failure(reason)
        }
        Ok(_) => reason,
        Err(error) => error,
    }
}

#[cfg(target_os = "linux")]
pub(super) struct PreparedNativeFelStart {
    head: Option<Arc<super::manager_native_fel::NativeFelHead>>,
    scratch: crate::scratch_ledger::ScratchPermit,
    requires_cra_proof: bool,
}

#[cfg(target_os = "linux")]
pub(super) fn native_cra_media_origin(
    resume: Option<&crate::copyseg::NativeCraResume>,
    requires_cra_proof: bool,
) -> Result<Option<f64>, String> {
    match resume {
        Some(proof) => Ok(Some(proof.media_origin_us as f64 / 1_000_000.0)),
        // The preferred rolling attempt has exposed no media. Leave the
        // ordinary indexed VOD route in charge of the initial response.
        None if requires_cra_proof => Err(vod_refusal_error(
            NATIVE_FEL_START_UNAVAILABLE,
            "native CRA Resume could not prove the opening clock",
        )),
        None => Ok(None),
    }
}

#[cfg(target_os = "linux")]
struct SelectedCopyPlanning {
    owner: plurx_core::adaptive_resources::runtime::planning_probe::FixedPlanningProbeOwner,
    application: plurx_core::adaptive_resources::runtime::finite_vod::FiniteApplicationLease,
    report: plurx_core::adaptive_resources::runtime::planning_probe::FixedProbeMetadataLease,
    recipe_binding: String,
}

#[cfg(target_os = "linux")]
fn selected_copy_session_dynamic_bytes(session: &Session) -> Option<usize> {
    let RollingBacking::Writer { directory } = &session.backing else {
        return None;
    };
    session
        .frozen_presentation
        .as_ref()?
        .requested_heap_bytes()?
        .checked_add(directory.capacity())?
        .checked_add(session.item_title.capacity())?
        .checked_add(session.user_name.capacity())?
        .checked_add(session.supersession_user.capacity())?
        .checked_add(session.playback_id.capacity())?
        // Reserved at its maximum: the pin is bound after start.
        .checked_add(session.speaker_atmos_source.get().map_or(
            crate::transcode::SPEAKER_ATMOS_SOURCE_MAX_BYTES,
            String::capacity,
        ))?
        .checked_add(session.audio_delivery.as_ref().map_or(
            Some(0),
            plurx_core::playback::audio::AudioDelivery::requested_heap_bytes,
        )?)?
        .checked_add(
            session
                .recovery
                .as_ref()
                .map_or(Some(0), SessionRecoveryIdentity::requested_heap_bytes)?,
        )
}

#[cfg(target_os = "linux")]
fn selected_copy_session_fixed_heap_bytes() -> Option<usize> {
    // These are the actual Arc::new payloads in the selected Session literal.
    // Its inline fields and the Arc<Session> header are counted separately.
    [
        std::alloc::Layout::new::<AtomicBool>(), // actor_prepublication_producer
        std::alloc::Layout::new::<AtomicBool>(), // terminal_response_pending
        std::alloc::Layout::new::<AtomicBool>(), // failed
        std::alloc::Layout::new::<AtomicBool>(), // retention_cleanup_active
        std::alloc::Layout::new::<AtomicI64>(),  // high_segment
        std::alloc::Layout::new::<AtomicI64>(),  // fetched_end_ms
        std::alloc::Layout::new::<AtomicI64>(),  // live_bytes
        std::alloc::Layout::new::<AtomicI64>(),  // retention_garbage_bytes
        std::alloc::Layout::new::<Progress>(),
        std::alloc::Layout::new::<RetiredRelease>(),
        std::alloc::Layout::new::<std::sync::Mutex<Vec<(std::path::PathBuf, i64)>>>(),
        std::alloc::Layout::new::<std::sync::Mutex<u64>>(), // compatibility_attempt
    ]
    .into_iter()
    .try_fold(0usize, |total, payload| {
        total.checked_add(crate::playback_control::arc_requested_layout(payload)?)
    })
}

// Selected copy has no daemon-created scratch to clean up. Keep the legacy
// start guard's call sites identical while its ownership is optional here.
trait OptionalCopyStartSettlement {
    fn attach(&mut self, session: &Arc<Session>);
    fn disarm(&mut self);
    fn settle(self);
}
impl OptionalCopyStartSettlement for Option<PrepublicationStartSettlement> {
    fn attach(&mut self, session: &Arc<Session>) {
        if let Some(owner) = self.as_mut() {
            owner.attach(session);
        }
    }
    fn disarm(&mut self) {
        if let Some(owner) = self.as_mut() {
            owner.disarm();
        }
    }
    fn settle(self) {
        if let Some(owner) = self {
            owner.settle();
        }
    }
}

/// Construct the entire selected R demand while the original P still owns its
/// native planning work. This is pure: no source, output directory or root is
/// opened here. The resident window is a policy ceiling, independent of the
/// lifetime segment-name range; a full window backpressures the original
/// pipe until the rolling actor approves a typed prefix removal.
#[cfg(target_os = "linux")]
#[expect(
    clippy::too_many_arguments,
    reason = "bind the selected copy graph to its original planning owner, exact recipe inputs, application charge, and authoritative epoch/capacity in one pure preparation step"
)]
fn selected_copy_request(
    runtime: &Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>,
    planning: &SelectedCopyPlanning,
    source: &plurx_core::domain::MediaFile,
    rendition_id: String,
    video: plurx_core::transcode::CopyVideoOptions,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: plurx_core::transcode::Pacing,
    audio_delivery: Option<&plurx_core::playback::audio::AudioDelivery>,
    runtime_cache: std::path::PathBuf,
    application_metadata_bytes: usize,
    limit_epoch: u64,
    capacity: plurx_core::adaptive_resources::ResourceCapacity,
) -> Result<plurx_core::adaptive_resources::runtime::copy_vod::CopyVodRequest, String> {
    use plurx_core::adaptive_resources::runtime::copy_vod::{CopyPipeCommand, CopyVodRequest};
    use plurx_core::adaptive_resources::runtime::finite_vod::{
        FiniteOutputLimits, FiniteResponseBuffer, SoftwareAvcExecutable,
    };
    use plurx_core::adaptive_resources::{ResourceVector, WorkloadDemand};
    use plurx_core::process::observation::Metric;
    let max_segments = CopyVodRequest::maximum_segment_names();
    let parser_limits = plurx_core::copy_segmenter::Limits {
        max_bytes: plurx_core::adaptive_resources::runtime::copy_vod::COPY_VOD_MAX_SEGMENT_BYTES,
        ..Default::default()
    };
    if max_segments == 0 || parser_limits.max_bytes == 0 {
        return Err("selected copy has no bounded segment inventory".into());
    }
    let one_file =
        u64::try_from(parser_limits.max_bytes).map_err(|_| "selected copy file bound overflows")?;
    let resident_files = 128u32;
    let resident_logical_bytes = u64::from(resident_files)
        .checked_mul(one_file)
        .ok_or("selected copy resident window overflows")?;
    let reserved_storage_bytes = resident_logical_bytes
        .checked_add(u64::from(resident_files) * 16 * 1024)
        .and_then(|n| n.checked_add(128 * 1024))
        .ok_or("selected copy storage bound overflows")?;
    let playlist_bytes = usize::try_from(max_segments)
        .ok()
        .and_then(|n| n.checked_mul(64))
        .and_then(|n| {
            n.checked_add(plurx_core::fmp4::playlist_header(parser_limits.target_seconds).len())
        })
        .and_then(|n| n.checked_add(plurx_core::fmp4::MAX_PICTURE_LEAD_LINE_BYTES))
        .and_then(|n| n.checked_add("#EXT-X-ENDLIST\n".len()))
        .ok_or("selected copy playlist bound overflows")?;
    let app_entries = usize::try_from(max_segments)
        .ok()
        .and_then(|n| n.checked_mul(std::mem::size_of::<SegmentMeta>() + 12))
        .and_then(|n| n.checked_mul(3))
        .ok_or("selected copy rolling index bound overflows")?;
    // A terminal Session is replaced by one compact same-operation selector
    // in the manager's BTree book. Charge a sparse leaf plus internal node
    // for that entry until the original known close refunds this role.
    let compact_entry = std::mem::size_of::<uuid::Uuid>()
        .checked_add(std::mem::size_of::<SelectedCopyTerminalTicket>())
        .and_then(|n| n.checked_mul(11))
        .and_then(|n| n.checked_add(16 * std::mem::size_of::<usize>()))
        .and_then(|n| n.checked_mul(2))
        .ok_or("selected copy terminal selector bound overflows")?;
    let retired_entry = std::mem::size_of::<String>()
        .checked_add(std::mem::size_of::<RetiredPresentation>())
        .and_then(|n| n.checked_mul(11))
        .and_then(|n| n.checked_add(16 * std::mem::size_of::<usize>()))
        .and_then(|n| n.checked_mul(2))
        .and_then(|n| n.checked_add(36))
        .and_then(|n| n.checked_add(retired_presentation_cleanup_frame_bytes()))
        .and_then(|n| n.checked_add(36))
        .ok_or("selected copy retired presentation bound overflows")?;
    let application_owner_bytes = app_entries
        .checked_add(
            playlist_bytes
                .checked_mul(2)
                .ok_or("selected copy playlist overlap overflows")?,
        )
        .and_then(|n| n.checked_add(compact_entry))
        .and_then(|n| n.checked_add(retired_entry))
        .and_then(|n| {
            n.checked_add(std::mem::size_of::<Session>() + 2 * std::mem::size_of::<usize>())
        })
        .and_then(|n| n.checked_add(selected_copy_session_fixed_heap_bytes()?))
        .and_then(|n| {
            n.checked_add(
                crate::playback_control::RollingControlHandle::original_actor_frame_bytes()?,
            )
        })
        .and_then(|n| n.checked_add(source.requested_heap_bytes()?))
        .and_then(|n| n.checked_add(application_metadata_bytes))
        .ok_or("selected copy application owner bound overflows")?;
    let response_memory_bytes =
        FiniteResponseBuffer::required_partition_bytes(parser_limits.max_bytes, 2)
            .ok_or("selected copy response partition overflows")?;
    let output = FiniteOutputLimits {
        response_memory_bytes,
        retained_metadata_bytes: 0,
        client_state_bytes: 16 * 1024 * 1024,
        resident_file_objects: resident_files,
        resident_logical_bytes,
        reserved_storage_bytes,
        one_file_logical_bytes: one_file,
        one_io_payload_bytes: one_file,
        live_handles: 24,
        reader_leases: 8,
        resident_memory_bytes: 128 * 1024 * 1024,
        allocation_unit_bytes: 4096,
        per_object_reserve_bytes: 16 * 1024,
        child_directory_reserve_bytes: 64 * 1024,
        parent_entry_reserve_bytes: 64 * 1024,
        bootstrap_memory_bytes: 1024 * 1024,
    };
    let producer = planning.report.engine().producer();
    let executable = SoftwareAvcExecutable::new(
        producer.path().to_owned(),
        producer.source_identity(),
        producer.sha256(),
    )
    .map_err(|error| format!("selected copy executable plan: {error}"))?;
    let mut command = CopyPipeCommand::compile(
        source.clone(),
        video,
        executable,
        runtime_cache,
        audio_index,
        transcode_audio,
        pacing,
        audio_delivery,
    )
    .map_err(|error| format!("selected copy command: {error}"))?;
    let (native_handles, native_memory) = runtime
        .select_copy_native_resources(&mut command, planning.report.engine())
        .unwrap_or_default();
    let Metric::Known(cpu_ns_per_second) = capacity.cpu_ns_per_second else {
        crate::cluster_features::record_admission_refusal(
            crate::cluster_features::AdmissionPath::CopyVod,
            crate::cluster_features::AdmissionDimension::Cpu,
            true,
        );
        return Err("selected copy CPU capacity is unknown".into());
    };
    if cpu_ns_per_second == 0 {
        return Err("selected copy CPU capacity is zero".into());
    }
    let mut request = CopyVodRequest {
        rendition_id,
        generation_epoch: CopyVodRequest::INITIAL_GENERATION_EPOCH,
        recipe_source_binding: planning.recipe_binding.clone(),
        source: planning.report.finite_source_request(),
        command,
        max_segments,
        parser_limits,
        reader_bounds: plurx_core::fmp4::FragmentReaderBounds {
            buffer_bytes: parser_limits.max_bytes,
            unit_bytes: parser_limits.max_bytes,
            max_tracks: 8,
            max_runs: 262_144,
            max_samples: 262_144,
        },
        max_pending_fragments: 8,
        operation_timeout: Duration::from_secs(60),
        demand: WorkloadDemand {
            resources: Metric::Known(ResourceVector {
                cpu_ns_per_second,
                peak_memory_bytes: 0,
                handles: u64::from(output.live_handles)
                    .checked_add(9)
                    .and_then(|handles| handles.checked_add(native_handles))
                    .ok_or("selected copy handle demand overflows")?,
                processes: 1,
                hardware_slots: 0,
                tuner_slots: 0,
                scratch_bytes: reserved_storage_bytes,
            }),
            limit_epoch,
            trial: false,
        },
        application_owner_bytes: u64::try_from(application_owner_bytes)
            .map_err(|_| "selected copy application charge overflows")?,
        output,
    };
    let known_memory = runtime
        .copy_vod_known_memory_bytes(&request)
        .map_err(|error| format!("sizing selected copy role: {error}"))?;
    let Metric::Known(resources) = &mut request.demand.resources else {
        return Err("selected copy known component disappeared".into());
    };
    resources.peak_memory_bytes = known_memory
        .checked_add(native_memory)
        .ok_or("selected copy memory demand overflows")?;
    Ok(request)
}

#[cfg(all(test, target_os = "linux"))]
impl TranscodeManager {
    /// A create plans from the row it read first, and grafts land on that row
    /// before the selected copy is admitted: the create's own HEVC census, or
    /// an index pass publishing what it measured. Neither is a new source.
    pub(crate) async fn selected_copy_probe_graft_regression(&self, file_id: i64) {
        use plurx_core::transcode::hevc_census::{Census, Verdict, REVISION};
        let runtime = self.resource_runtime.as_ref().expect("actual runtime");
        let inputs = self
            .rolling_start_inputs(file_id, None, None)
            .await
            .expect("the create's one planning read");
        let options = CopySessionOptions {
            transcode_audio: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
            hdr10plus_generated: false,
        };
        let (size, mtime) = (inputs.file.size, inputs.file.mtime);
        let census = Census {
            revision: REVISION,
            verdict: Verdict::Constant,
            size,
            mtime,
            samples: 7,
            differing: 0,
            index_attempts: 0,
            reader: 0,
        };
        assert!(self
            .store
            .merge_file_probe_hevc_parameter_sets(file_id, size, mtime, &census.to_json())
            .await
            .expect("census graft"));
        assert!(self
            .store
            .merge_file_probe_hevc_scan(file_id, size, mtime, r#"{"probed":true}"#)
            .await
            .expect("second graft"));
        let enriched = self
            .store
            .get_file_probe_json(file_id)
            .await
            .expect("enriched probe");
        assert_ne!(enriched, inputs.probe_json, "the row was enriched");

        let mut planning = self
            .collect_selected_copy_planning(
                &inputs.file,
                inputs.probe_json.as_deref(),
                None,
                &options,
            )
            .await
            .expect("an enriched probe is still the planned source");
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        planning
            .owner
            .finish_native(deadline)
            .await
            .expect("same original P native close");
        let mut cleanup = planning.owner.into_cleanup();
        drop(planning.report);
        drop(planning.application);
        cleanup
            .finish_retirement(deadline)
            .await
            .expect("same original P retirement");

        // The row moving to another revision is a change of source, and the
        // refusal is one a client's create ladder retries from the new row.
        let used = runtime.accounting().expect("settled accounting").used;
        let mut resized = inputs.file.clone();
        resized.size += 1;
        let mut touched = inputs.file.clone();
        touched.mtime += 1;
        let mut moved = inputs.file.clone();
        moved.path.push("moved");
        for (field, planned) in [("size", resized), ("mtime", touched), ("path", moved)] {
            let error = self
                .collect_selected_copy_planning(
                    &planned,
                    inputs.probe_json.as_deref(),
                    None,
                    &options,
                )
                .await
                .err()
                .unwrap_or_else(|| panic!("a changed {field} is refused"));
            assert!(
                crate::transcode::is_catalog_input_error(&error),
                "{field}: {error}"
            );
        }
        assert_eq!(
            runtime.accounting().expect("refusals charge nothing").used,
            used
        );

        // A media fact that moved at the same revision is not a graft: the
        // held source refuses it, whichever document the row carries now.
        let mut rescanned: serde_json::Value =
            serde_json::from_str(inputs.probe_json.as_deref().expect("stored probe"))
                .expect("probe JSON");
        rescanned["streams"][0]["width"] = serde_json::json!(2);
        let error = self
            .collect_selected_copy_planning(
                &inputs.file,
                Some(&rescanned.to_string()),
                None,
                &options,
            )
            .await
            .err()
            .expect("a changed media fact is refused");
        assert!(
            crate::transcode::is_catalog_input_error(&error) && error.contains("width"),
            "{error}"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        tokio::time::timeout_at(deadline.into(), async {
            while runtime.accounting().expect("refused P cleanup").used != used {
                runtime.maintain_planning_cleanup(deadline).await;
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the refused planning owner is refunded");
    }
}

#[cfg(all(test, target_os = "linux", feature = "cluster-integration-tests"))]
impl TranscodeManager {
    async fn selected_copy_quota_request_fixture(
        &self,
        file_id: i64,
    ) -> plurx_core::adaptive_resources::runtime::copy_vod::CopyVodRequest {
        let runtime = self
            .resource_runtime
            .as_ref()
            .expect("actual selected runtime");
        let inputs = self
            .rolling_start_inputs(file_id, None, None)
            .await
            .expect("actual source snapshot");
        let options = CopySessionOptions {
            transcode_audio: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
            hdr10plus_generated: false,
        };
        let mut planning = self
            .collect_selected_copy_planning(
                &inputs.file,
                inputs.probe_json.as_deref(),
                None,
                &options,
            )
            .await
            .expect("same real selected P");
        let capacity = runtime.accounting().expect("actual observed capacity");
        let request = selected_copy_request(
            runtime,
            &planning,
            &inputs.file,
            format!("copy-quota-{}", uuid::Uuid::new_v4()),
            plurx_core::transcode::CopyVideoOptions::new(false, false),
            None,
            false,
            plurx_core::transcode::Pacing::unpaced(),
            None,
            self.runtime_cache.clone(),
            0,
            capacity.limit_epoch,
            capacity.capacity,
        )
        .expect("real finalized selected request");
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        planning
            .owner
            .finish_native(deadline)
            .await
            .expect("same original P native close");
        let mut cleanup = planning.owner.into_cleanup();
        drop(planning.report);
        drop(planning.application);
        cleanup
            .finish_retirement(deadline)
            .await
            .expect("actual P payload/journal close");
        request
    }

    pub(crate) async fn selected_copy_quota_terminal_regression(&self, file_id: i64) {
        let runtime = self.resource_runtime.as_ref().expect("actual runtime");
        let baseline = runtime.accounting().expect("original baseline");
        let request = self.selected_copy_quota_request_fixture(file_id).await;
        let path = runtime
            .copy_vod_output_path(&request.rendition_id)
            .expect("configured same copy root");
        let application_bytes =
            usize::try_from(request.application_owner_bytes).expect("actual application bytes");
        let client_bytes =
            usize::try_from(request.output.client_state_bytes).expect("actual client partition");
        let quota =
            crate::playback_cache::reserve_finite(&path, request.output.reserved_storage_bytes)
                .await
                .expect("authentic global quota");
        let quota = crate::playback_cache::FiniteCacheReservation::enter(quota);
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        // Match production after the original P retirement and cache wait:
        // obtain a real current observation without rebinding the finalized
        // request's demand or allocation epoch.
        let (_, sample) = runtime
            .refresh_admission_capacity_held(deadline)
            .await
            .expect("actual current capacity before original copy R");
        let mut original = runtime
            .prepare_copy_vod(request, deadline)
            .await
            .expect("actual original copy R");
        drop(sample);
        assert!(crate::playback_cache::is_pinned(&path));
        let application = original
            .take_application_lease(application_bytes)
            .expect("actual original app lease");
        let output = original.output();
        let actor_bytes = crate::playback_control::RollingActorAccounting::owner_bytes()
            .expect("actual actor layout");
        let (metadata, client) = tokio::time::timeout_at(
            deadline.into(),
            output.reserve_metadata_partitions(
                actor_bytes,
                client_bytes
                    .checked_sub(actor_bytes)
                    .expect("actor fits actual partition"),
            ),
        )
        .await
        .expect("real borrowed metadata deadline")
        .expect("same original budget slices");
        let accounting = crate::playback_control::RollingActorAccounting::new(metadata, client)
            .expect("actual actor accounting");
        let (control, registration) = crate::playback_control::RollingControlHandle::spawn_prepublication_producer_with_application(
            "copy-quota-original-actor", application, accounting);
        let snapshot = control.snapshot().await.expect("actual actor snapshot");
        let last_alias = snapshot.clone();
        let actor = control.original_actor_join();
        let native = original
            .prepare_retirement(true, deadline)
            .await
            .expect("same original copy no-entry ticket");
        drop(output);
        drop(original);
        drop(registration);
        drop(control);
        let identity = uuid::Uuid::new_v4();
        self.retired_copy_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                identity,
                SelectedCopyTerminalTicket {
                    playback_lane: None,
                    native,
                    quota: Some(quota),
                    actor: Some(actor),
                },
            );
        for _ in 0..16 {
            self.reconcile_selected_copy_tickets_for_test().await;
            let joined = self
                .retired_copy_tickets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&identity)
                .is_some_and(|ticket| ticket.actor.is_none());
            if joined {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            self.retired_copy_tickets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&identity)
                .is_some_and(|ticket| ticket.actor.is_none() && ticket.quota.is_some()),
            "actual actor joined but same original native/app close still owns quota"
        );
        assert!(crate::playback_cache::is_pinned(&path));
        drop(snapshot);
        self.reconcile_selected_copy_tickets_for_test().await;
        assert!(
            crate::playback_cache::is_pinned(&path),
            "last actual application alias still holds original native retirement"
        );
        drop(last_alias);
        tokio::time::timeout_at(deadline.into(), async {
            loop {
                self.reconcile_selected_copy_tickets_for_test().await;
                if !self
                    .retired_copy_tickets
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(&identity)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("original native/app close completes through existing book");
        assert!(!crate::playback_cache::is_pinned(&path));
        assert_eq!(
            runtime.accounting().expect("actual final refund").used,
            baseline.used
        );
    }

    /// A shutdown that lands between a copy's scratch retirement and its graph
    /// settlement waits for the last alias, then settles the same obligation.
    pub(crate) async fn selected_copy_shutdown_drain_regression(&self, file_id: i64) {
        let runtime = self.resource_runtime.as_ref().expect("actual runtime");
        let request = self.selected_copy_quota_request_fixture(file_id).await;
        let application_bytes =
            usize::try_from(request.application_owner_bytes).expect("actual application bytes");
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        runtime
            .refresh_admission_capacity(deadline)
            .await
            .expect("actual current capacity before original copy R");
        assert!(!runtime.has_unsettled_copy());
        let mut original = runtime
            .prepare_copy_vod(request, deadline)
            .await
            .expect("actual original copy R");
        let application = original
            .take_application_lease(application_bytes)
            .expect("actual original app lease");
        let native = original
            .prepare_retirement(true, deadline)
            .await
            .expect("scratch retired, graph sealed");
        drop(original);
        self.retired_copy_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                uuid::Uuid::new_v4(),
                SelectedCopyTerminalTicket {
                    playback_lane: None,
                    native,
                    quota: None,
                    actor: None,
                },
            );
        self.drain_selected_copies_for_shutdown(
            std::time::Instant::now() + Duration::from_millis(50),
        )
        .await
        .expect_err("a live application alias still holds the close");
        assert!(runtime.has_unsettled_copy());
        drop(application);
        self.drain_selected_copies_for_shutdown(deadline)
            .await
            .expect("the shutdown drain settles the original close");
        assert!(!runtime.has_unsettled_copy());
        assert!(
            self.retired_copy_tickets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty(),
            "the settled ticket leaves the registry"
        );
    }

    /// A shutdown retires a copy that still plays, and settles it and one that
    /// was already retired long before either's grace ends.
    pub(crate) async fn selected_copy_shutdown_sessions_regression(&self, file_id: i64) {
        const GRACE_MS: i64 = 3_600_000;
        let runtime = self.resource_runtime.as_ref().expect("actual runtime");
        for already_retired in [false, true] {
            let session = self.playing_selected_copy_fixture(file_id, GRACE_MS).await;
            let id = "shutdown-copy".to_owned();
            self.register_session_for_test(&id, Arc::clone(&session))
                .await;
            if already_retired {
                let (_, ticket) = spawn_rolling_retirement_owner(
                    Arc::clone(&self.sessions),
                    Arc::clone(&self.retired_presentations),
                    Arc::clone(&self.active_session_count),
                    Arc::clone(&self.store),
                    Arc::clone(&self.recent_marker_ambiguities),
                    id.clone(),
                    Arc::clone(&session),
                    None,
                    "test_end",
                );
                tokio::time::timeout(Duration::from_secs(60), ticket.settlement.wait())
                    .await
                    .expect("the ordinary retirement finishes")
                    .expect("the ordinary retirement succeeds");
                assert!(self.sessions.lock().await.is_empty());
                assert!(self.retired_presentations.lock().await.contains_key(&id));
                assert!(
                    session.retired_release.deadline().is_some_and(|until| until
                        > Instant::now() + Duration::from_secs(GRACE_MS as u64 / 2_000)),
                    "the retired copy is still inside its grace"
                );
            }
            drop(session);
            assert!(runtime.has_unsettled_copy());
            self.drain_selected_copies_for_shutdown(
                std::time::Instant::now() + Duration::from_secs(60),
            )
            .await
            .expect("the shutdown drain does not wait for the grace");
            assert!(!runtime.has_unsettled_copy());
            assert!(self.sessions.lock().await.is_empty());
            assert!(self.retired_presentations.lock().await.is_empty());
        }
    }

    /// A session whose real copy has started and that advertises one segment
    /// of `grace_ms`, so its retirement promises that long a grace.
    async fn playing_selected_copy_fixture(&self, file_id: i64, grace_ms: i64) -> Arc<Session> {
        let runtime = self.resource_runtime.as_ref().expect("actual runtime");
        let request = self.selected_copy_quota_request_fixture(file_id).await;
        let application_bytes =
            usize::try_from(request.application_owner_bytes).expect("actual application bytes");
        let client_bytes =
            usize::try_from(request.output.client_state_bytes).expect("actual client partition");
        let path = runtime
            .copy_vod_output_path(&request.rendition_id)
            .expect("configured same copy root");
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        let (_, sample) = runtime
            .refresh_admission_capacity_held(deadline)
            .await
            .expect("actual current capacity before original copy R");
        let mut original = runtime
            .prepare_copy_vod(request, deadline)
            .await
            .expect("actual original copy R");
        drop(sample);
        let application = original
            .take_application_lease(application_bytes)
            .expect("actual original app lease");
        let actor_bytes = crate::playback_control::RollingActorAccounting::owner_bytes()
            .expect("actual actor layout");
        let (metadata, client) = original
            .output()
            .reserve_metadata_partitions(
                actor_bytes,
                client_bytes
                    .checked_sub(actor_bytes)
                    .expect("actor fits actual partition"),
            )
            .await
            .expect("same original budget slices");
        let accounting = crate::playback_control::RollingActorAccounting::new(metadata, client)
            .expect("actual actor accounting");
        let (control, registration) = crate::playback_control::RollingControlHandle::spawn_prepublication_producer_with_application(
            "shutdown-copy-actor", application, accounting);
        drop(registration);
        original.start(deadline).await.expect("actual copy starts");
        let mut session =
            crate::transcode::test_support::test_session_with_optional_child(path, control, false);
        session.selected_core_copy = true;
        session.core_copy = Mutex::new(Some(original));
        session.retirement_context = Some(self.rolling_retirement_context());
        session.segments.lock().await.segs.push(SegmentMeta {
            index: 0,
            name: "seg00000.m4s".to_owned(),
            start_ms: 0,
            end_ms: grace_ms,
            bytes: 4,
            visibility: SegmentVisibility::Advertised,
        });
        Arc::new(session)
    }

    pub(crate) async fn selected_copy_quota_refusal_regression(&self, file_id: i64) {
        let runtime = self.resource_runtime.as_ref().expect("actual runtime");
        let mut request = self.selected_copy_quota_request_fixture(file_id).await;
        let baseline = runtime.accounting().expect("actual before-R baseline");
        let path = runtime
            .copy_vod_output_path(&request.rendition_id)
            .expect("same configured output");
        let quota =
            crate::playback_cache::reserve_finite(&path, request.output.reserved_storage_bytes)
                .await
                .expect("same authentic grant before invalid request");
        let quota = crate::playback_cache::FiniteCacheReservation::enter(quota);
        request.parser_limits.max_bytes =
            plurx_core::adaptive_resources::runtime::copy_vod::COPY_VOD_MAX_SEGMENT_BYTES + 1;
        let error = runtime
            .prepare_copy_vod(request, std::time::Instant::now() + Duration::from_secs(90))
            .await
            .err()
            .expect("actual pure invalid request refusal");
        assert!(error.definitely_before_reservation());
        quota.known_closed(); // Exact private core provenance; never generic Err.
        assert!(!crate::playback_cache::is_pinned(&path));
        assert_eq!(
            runtime.accounting().expect("actual unchanged ledger").used,
            baseline.used
        );
        assert!(!path.exists());

        let mut request = self.selected_copy_quota_request_fixture(file_id).await;
        let path = runtime
            .copy_vod_output_path(&request.rendition_id)
            .expect("same configured second output");
        let quota =
            crate::playback_cache::reserve_finite(&path, request.output.reserved_storage_bytes)
                .await
                .expect("authentic grant before actual constructor error");
        let quota = crate::playback_cache::FiniteCacheReservation::enter(quota);
        // Real CopySink constructor refuses this only after R was queued.
        request.operation_timeout = Duration::from_secs(121);
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        // P and quota waits consume the earlier observation. Reobserve the
        // actual node before testing the post-R constructor boundary.
        let (_, sample) = runtime
            .refresh_admission_capacity_held(deadline)
            .await
            .expect("actual current capacity before the constructor refusal");
        let error = runtime
            .prepare_copy_vod(request, deadline)
            .await
            .err()
            .expect("actual generic post-R constructor error");
        drop(sample);
        assert!(
            !error.definitely_before_reservation(),
            "the real constructor refusal must occur after R: {error:?}"
        );
        drop(quota);
        assert!(
            crate::playback_cache::is_pinned(&path),
            "generic error/default Drop keeps SAME pending grant"
        );
    }

    pub(crate) async fn selected_copy_zero_quota_regression(&self, file_id: i64) {
        let runtime = self.resource_runtime.as_ref().expect("actual runtime");
        let baseline = runtime.accounting().expect("actual baseline");
        self.store
            .put_setting(keys::CACHE_MAX_GB, "0")
            .await
            .expect("actual operator setting");
        let result = self
            .start_copy(
                file_id,
                0.0,
                None,
                CopySessionOptions {
                    transcode_audio: false,
                    preserve_dolby_vision: false,
                    convert_dolby_vision: false,
                    dual_layer_as_copied: false,
                    hdr10plus_generated: false,
                },
                "actual-copy-quota-test",
                &uuid::Uuid::new_v4().to_string(),
            )
            .await;
        assert!(result
            .err()
            .expect("actual selected start refuses zero quota")
            .contains("operator quota"));
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        tokio::time::timeout_at(deadline.into(), async {
            loop {
                runtime.maintain_planning_cleanup(deadline).await;
                if runtime
                    .accounting()
                    .expect("actual original P cleanup")
                    .used
                    == baseline.used
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("same original P cleanup after before-R quota refusal");
        assert!(self
            .retired_copy_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty());
        assert!(self.sessions.lock().await.is_empty());
    }

    pub(crate) async fn selected_copy_profile_admission_regression(&self, file_id: i64) {
        use plurx_core::adaptive_resources::runtime::copy_vod::COPY_VOD_MAX_SEGMENT_BYTES;
        let runtime = self
            .resource_runtime
            .as_ref()
            .expect("actual selected runtime");
        let baseline = runtime.accounting().expect("real initial accounting");
        let inputs = self
            .rolling_start_inputs(file_id, None, None)
            .await
            .expect("actual source/probe/settings snapshot");
        let options = CopySessionOptions {
            transcode_audio: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
            hdr10plus_generated: false,
        };
        let mut planning = self
            .collect_selected_copy_planning(
                &inputs.file,
                inputs.probe_json.as_deref(),
                None,
                &options,
            )
            .await
            .expect("actual original selected P and frozen inputs");
        let accounting = runtime.accounting().expect("same observed capacity");
        let request = selected_copy_request(
            runtime,
            &planning,
            &inputs.file,
            format!("copy-profile-{}", uuid::Uuid::new_v4()),
            plurx_core::transcode::CopyVideoOptions::new(false, false),
            None,
            false,
            plurx_core::transcode::Pacing::unpaced(),
            None,
            self.runtime_cache.clone(),
            // No Session or external dynamic presentation payload is built by
            // this boundary fixture. The production helper still projects its
            // actual Session/control/core layouts and source/recipe capacity.
            0,
            accounting.limit_epoch,
            accounting.capacity,
        )
        .expect("actual selected request");
        assert_eq!(request.parser_limits.max_bytes, COPY_VOD_MAX_SEGMENT_BYTES);
        assert!(
            plurx_core::copy_segmenter::Limits::default().max_bytes
                > request.parser_limits.max_bytes,
            "legacy global default stays larger than the selected typed ceiling"
        );
        assert_eq!(
            request.output.one_file_logical_bytes,
            COPY_VOD_MAX_SEGMENT_BYTES as u64
        );
        assert_eq!(
            request.output.one_io_payload_bytes,
            COPY_VOD_MAX_SEGMENT_BYTES as u64
        );
        assert_eq!(
            request.output.resident_logical_bytes,
            u64::from(request.output.resident_file_objects) * COPY_VOD_MAX_SEGMENT_BYTES as u64
        );
        assert_eq!(
            request.output.reserved_storage_bytes,
            request.output.resident_logical_bytes
                + u64::from(request.output.resident_file_objects) * 16 * 1024
                + 128 * 1024
        );
        assert!(
            runtime
                .copy_vod_known_memory_bytes(&request)
                .expect("actual fixed graph memory projection")
                > 0
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        planning
            .owner
            .finish_native(deadline)
            .await
            .expect("positive original P native close");
        let mut cleanup = planning.owner.into_cleanup();
        drop(planning.report);
        drop(planning.application);
        cleanup
            .finish_retirement(deadline)
            .await
            .expect("same original P application/journal retirement");
        let path_id = request.rendition_id.clone();
        // The actual P/journal close can outlive its earlier observation.
        // Production reobserves here while keeping this exact finalized
        // demand and allocation epoch; exercise that same boundary.
        let (_, sample) = runtime
            .refresh_admission_capacity_held(deadline)
            .await
            .expect("actual current capacity after original copy planning close");
        let mut original = runtime
            .prepare_copy_vod(request, deadline)
            .await
            .expect("selected request crosses the actual core pre-R cap validation");
        drop(sample);
        assert_eq!(
            runtime
                .accounting()
                .expect("actual R charged")
                .unknown_peak_producers,
            baseline.unknown_peak_producers + 1
        );
        assert!(original.directory_path().ends_with(&path_id));
        assert!(
            !original.directory_path().exists(),
            "no output/native entry was requested"
        );
        let mut ticket = original
            .prepare_retirement(true, deadline)
            .await
            .expect("same original positive no-entry copy closure");
        drop(original);
        ticket
            .finish_retirement(deadline)
            .await
            .expect("same original typed native/app terminal retirement");
        let settled = runtime.accounting().expect("actual known terminal refund");
        assert_eq!(settled.used, baseline.used);
        assert_eq!(
            settled.unknown_peak_producers,
            baseline.unknown_peak_producers
        );
    }
}

/// Everything a rolling start reads from the Store — the file, its stored
/// probe and every setting on the path — from one statement.
///
/// The start path used to read settings one key at a time as each step needed
/// them: thirteen serial linearizable reads on a rolling transcode start at
/// position 0 by the week of 2026-09-27 (eight after #627), two of them inside
/// an optional lookup with `?`, so a store error there failed Play.
pub(super) struct RollingStartInputs {
    pub(super) file: plurx_core::domain::MediaFile,
    pub(super) probe_json: Option<String>,
    #[cfg(target_os = "linux")]
    pub(super) generation: i64,
    pub(super) settings: std::collections::BTreeMap<String, String>,
    pub(super) capacity: plurx_core::store::PlanningCapacity,
    /// The file's item title from the same statement, for attribution only.
    pub(super) item_title: Option<String>,
}

impl RollingStartInputs {
    pub(super) fn capacity_limits(&self) -> (usize, usize) {
        let parse = |key, default| {
            TranscodeManager::parse_num_setting(
                self.capacity.admission_value(&self.settings, key),
                default,
            )
        };
        (
            parse(keys::MAX_HW_SESSIONS, DEFAULT_MAX_HW_SESSIONS),
            parse(keys::SW_POOL_THREADS, crate::admission::software_budget()),
        )
    }

    /// The stored encoder preference; empty is auto.
    pub(super) fn encoder_preference(&self) -> String {
        self.settings
            .get(keys::HWACCEL)
            .cloned()
            .unwrap_or_default()
    }
}

impl TranscodeManager {
    /// The one Store read of a rolling start. A start bound to a candidate
    /// reuses the snapshot its plan was accepted from, which was fetched with
    /// the same key list; anything else reads one now. Its error is fatal: it
    /// carries the file.
    pub(super) async fn rolling_start_inputs(
        &self,
        file_id: i64,
        candidate_context: Option<&super::CandidateExecutionContext>,
        plan: Option<&crate::transcode::start_plan::StartPlan>,
    ) -> Result<RollingStartInputs, String> {
        // The same guard the catalog restore path keeps: a processed candidate
        // exists only as the prepared VOD graph it was qualified with, and the
        // rolling engine would serve its recipe identity unprocessed.
        if candidate_context.is_some_and(|context| context.selected_candidate.processed_dv) {
            return Err(vod_refusal_error(
                "candidate_recipe_unavailable",
                "processed candidate requires fresh admitted owner qualification",
            ));
        }
        // The create's plan (D3b) is the same statement with the same keys.
        if let Some(snapshot) = candidate_context
            .and_then(|context| context.planning_snapshot.as_ref())
            .or_else(|| plan.map(|plan| &plan.snapshot))
            .filter(|snapshot| snapshot.file.id == file_id)
        {
            return Ok(RollingStartInputs {
                file: snapshot.file.clone(),
                probe_json: snapshot.probe_json.clone(),
                #[cfg(target_os = "linux")]
                generation: snapshot.generation,
                settings: snapshot.settings.clone(),
                capacity: snapshot.capacity.clone(),
                item_title: snapshot.item_title.clone(),
            });
        }
        let snapshot = self
            .store
            .playback_planning_snapshot(file_id, &super::QUALITY_PLANNING_KEYS)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "file not found".to_owned())?;
        Ok(RollingStartInputs {
            file: snapshot.file,
            probe_json: snapshot.probe_json,
            #[cfg(target_os = "linux")]
            generation: snapshot.generation,
            settings: snapshot.settings,
            capacity: snapshot.capacity,
            item_title: snapshot.item_title,
        })
    }

    /// The rolling-retention budget from settings already read: a pure
    /// parse, never a Store read. `None` is off. Rolling retention is always
    /// on; its budget is `cache.max_gb` under the one unset rule
    /// ([`crate::cachekeep::cache_budget`]).
    pub(super) fn rolling_retained_budget_from(
        settings: &std::collections::BTreeMap<String, String>,
    ) -> Option<u64> {
        crate::cachekeep::cache_budget(
            settings
                .get(plurx_core::store::keys::CACHE_MAX_GB)
                .map(String::as_str),
        )
    }

    /// Input pacing from settings already read.
    pub(super) async fn pacing_from_settings(
        settings: &std::collections::BTreeMap<String, String>,
        for_copy: bool,
    ) -> Pacing {
        Self::pacing_from(
            Self::num_from(settings, keys::HLS_READRATE, HLS_READRATE_DEFAULT),
            Self::num_from(settings, keys::HLS_BURST_SECS, HLS_BURST_SECS_DEFAULT),
            for_copy,
        )
        .await
    }

    /// Film a rolling producer's source input reads at source speed before its
    /// transfer epochs pace it: the same seconds as the ffmpeg burst above.
    fn source_burst_from_settings(settings: &std::collections::BTreeMap<String, String>) -> f64 {
        Self::num_from(settings, keys::HLS_BURST_SECS, HLS_BURST_SECS_DEFAULT)
    }

    /// The scratch and ahead limits from settings already read, published as
    /// the current snapshot so the 2 s refresh and this start agree.
    pub(super) fn ahead_limits_for_start(
        &self,
        settings: &std::collections::BTreeMap<String, String>,
    ) -> AheadLimits {
        let limits = Self::ahead_limits_from(settings);
        self.publish_ahead_limits(limits);
        limits
    }

    /// The rolling producer owns route-specific initial negotiation. A retained
    /// producer answer is already authoritative, even if catalog facts changed.
    pub(super) fn rolling_start_audio_options(
        &self,
        file: &plurx_core::domain::MediaFile,
        mut options: TranscodeOptions,
        claim: Option<&plurx_core::playback::audio::AudioClaim>,
        retained: Option<&plurx_core::playback::audio::AudioDelivery>,
    ) -> TranscodeOptions {
        let audio = retained.cloned().or_else(|| {
            claim.map(|claim| {
                plurx_core::playback::audio::resolve_program_audio(
                    &file.audio_streams,
                    &file.audio_equivalence,
                    options
                        .audio_index
                        .and_then(|index| {
                            file.audio_streams
                                .iter()
                                .find(|stream| stream.index == index)
                        })
                        .or_else(|| file.audio_streams.first()),
                    &claim.profile(),
                    plurx_core::playback::audio::AudioRoute::RollingHls,
                    file.audio_offset_ms,
                )
            })
        });
        if let Some(audio) = audio {
            options.set_audio_delivery(audio);
        }
        options
    }

    /// The original P owner enters the core book synchronously before its
    /// first native await. Its real probe and executable facts are compared
    /// to the catalog row before any rolling R can acquire a source or root.
    #[cfg(target_os = "linux")]
    async fn collect_selected_copy_planning(
        &self,
        file: &plurx_core::domain::MediaFile,
        stored_probe: Option<&str>,
        audio_override: Option<i64>,
        options: &CopySessionOptions,
    ) -> Result<SelectedCopyPlanning, String> {
        use sha2::Digest as _;
        let runtime = self
            .resource_runtime
            .as_ref()
            .ok_or("rolling copy resource runtime is unavailable")?;
        runtime
            .refresh_admission_capacity(std::time::Instant::now() + Duration::from_secs(15))
            .await
            .map_err(|error| format!("observing rolling copy admission capacity: {error:?}"))?;
        let snapshot = self
            .store
            .playback_planning_snapshot(file.id, &super::QUALITY_PLANNING_KEYS)
            .await
            .map_err(|error| format!("reading copy planning snapshot: {error}"))?
            .ok_or_else(|| catalog_input_error("rolling copy source is missing"))?;
        // The revision is the source; its stored probe is not compared here.
        // Measurements are grafted onto that document at any time, by this
        // create's own HEVC census among others, and a graft is not another
        // source. The probe this start planned from is held to the source
        // itself below, where the comparison knows a graft from a media fact.
        if snapshot.file.id != file.id
            || snapshot.file.path != file.path
            || snapshot.file.size != file.size
            || snapshot.file.mtime != file.mtime
        {
            return Err(catalog_input_error(
                "rolling copy source changed between catalog and admission",
            ));
        }
        let stored =
            stored_probe.ok_or("rolling copy requires a stored probe; rescan the source")?;
        let mut hasher = sha2::Sha256::new();
        hasher.update(b"rolling-copy-one-input-v1\0");
        hasher.update(file.id.to_le_bytes());
        hasher.update(file.size.to_le_bytes());
        hasher.update(file.mtime.to_le_bytes());
        hasher.update(audio_override.unwrap_or(-1).to_le_bytes());
        hasher.update([
            u8::from(options.transcode_audio),
            u8::from(options.preserve_dolby_vision),
            u8::from(options.convert_dolby_vision),
        ]);
        let recipe_binding = hex::encode(hasher.finalize());
        let snapshot_bytes =
            crate::transcode::adaptive_attempts::planning_snapshot_requested_heap_bytes(&snapshot)
                .ok_or("rolling copy planning snapshot heap overflows")?;
        let application_bytes = snapshot_bytes
            .checked_add(crate::transcode::adaptive_attempts::PLANNING_TO_R_HANDOFF_BYTES)
            .ok_or("rolling copy planning application charge overflows")?;
        let mut request = crate::transcode::adaptive_attempts::fixed_planning_request(
            self,
            &snapshot,
            &recipe_binding,
            application_bytes,
        )?;
        request.purpose = plurx_core::process::fixed_probe::AdmittedProbePurpose::StreamCopy;
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        let mut planning = runtime
            .prepare_fixed_planning_probe(request, deadline)
            .map_err(|error| {
                rolling_admission_error(
                    runtime,
                    "admitting rolling copy planning",
                    error.admission_refusal(),
                    error.definitely_before_reservation(),
                    &error,
                )
            })?;
        let application = planning
            .take_application_lease(application_bytes)
            .map_err(|error| format!("retaining rolling copy planning owner: {error}"))?;
        planning.prepare_inputs(deadline).await.map_err(|error| {
            rolling_journal_error(
                "acquiring rolling copy planning inputs",
                error.journal_refusal(),
                &error,
            )
        })?;
        let report = planning
            .collect_and_refine(deadline)
            .await
            .map_err(|error| rolling_planning_facts_error(error.probe_engine_refusal(), &error))?;
        if report.source_file_id() != file.id.to_string()
            || report.source_path() != file.path
            || report.scanner_size() != file.size
            || report.scanner_mtime() != file.mtime
        {
            return Err("rolling copy admitted source differs from catalog".into());
        }
        let comparison = crate::ffmpeg::compare_probe_documents(stored, report.document())
            .map_err(|error| format!("rolling copy stored probe differs: {error}"))?;
        if !comparison.same {
            let differences = comparison.rendered_differences();
            // A rescan replaced the document this start planned from. The next
            // attempt plans from the new one.
            if snapshot.probe_json.as_deref() != stored_probe {
                return Err(catalog_input_error(format!(
                    "rolling copy source was rescanned during its start at {differences}"
                )));
            }
            return Err(format!(
                "rolling copy source requires rescan at {differences}"
            ));
        }
        Ok(SelectedCopyPlanning {
            owner: planning,
            application,
            report,
            recipe_binding,
        })
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)] // one stream's worth of knobs
    pub async fn start(
        &self,
        file_id: i64,
        target_height: i64,
        start_seconds: f64,
        audio_override: Option<i64>,
        subtitle_override: Option<i64>,
        user_name: &str,
        playback_id: &str,
    ) -> Result<StartInfo, String> {
        let supersession_user = serde_json::json!(["username", user_name]).to_string();
        // A process-local start has no durable recovery identity.
        self.start_with_audio_offset(
            file_id,
            target_height,
            start_seconds,
            audio_override,
            subtitle_override,
            0,
            user_name,
            &supersession_user,
            None,
            None,
            None,
            playback_id,
            false,
            false,
            None,
            Priority::Live,
            None,
            None,
            None,
            false,
            false,
            None,
            None,
        )
        .await
    }

    /// [`Self::start`] for a client that sends audio sinks, as every current
    /// client does.
    #[cfg(test)]
    pub async fn start_claiming(
        &self,
        file_id: i64,
        target_height: i64,
        playback_id: &str,
        claim: &plurx_core::playback::audio::AudioClaim,
    ) -> Result<StartInfo, String> {
        // Match the ordinary fixture start: this unclaimed manager launch has
        // no durable recovery identity, rather than a synthetic Local user0.
        self.start_with_audio_offset(
            file_id,
            target_height,
            0.0,
            None,
            None,
            0,
            "paul",
            &serde_json::json!(["username", "paul"]).to_string(),
            None,
            None,
            None,
            playback_id,
            false,
            false,
            None,
            Priority::Live,
            Some(claim),
            None,
            None,
            false,
            false,
            None,
            None,
        )
        .await
    }

    /// Acquire the foreground encoder's durable permit after every background
    /// encoder has actually yielded.
    ///
    /// The waiter remains registered until the returned hardware/software
    /// permit exists, so there is no handoff gap in which a producer can take
    /// capacity back. The permit then carries live ownership for the session's
    /// whole lifetime, keeping every background pool parked after this method
    /// drops the short-lived waiter.
    pub(super) async fn admit_live(
        &self,
        preferred: Encoder,
        plan: Option<&ResolvedTranscode>,
        work: Workload<'_>,
        max_wait: Duration,
        priority: Priority,
    ) -> Result<LiveAdmission, String> {
        let sw_budget = self.software_budget().await;
        let max_hw = if preferred != Encoder::Software {
            self.max_hw_sessions().await
        } else {
            0
        };
        self.admit_live_with(preferred, plan, work, max_wait, priority, sw_budget, max_hw)
            .await
    }

    /// [`Self::admit_live`] under pool sizes the caller already read.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn admit_live_with(
        &self,
        preferred: Encoder,
        plan: Option<&ResolvedTranscode>,
        work: Workload<'_>,
        max_wait: Duration,
        priority: Priority,
        sw_budget: usize,
        max_hw: usize,
    ) -> Result<LiveAdmission, String> {
        let mut queued = (priority == Priority::Live).then(|| {
            self.admissions
                .queue_for_slot(crate::admission::demand_purpose::LIVE_START)
        });
        let deadline = Instant::now() + max_wait;

        if preferred != Encoder::Software {
            let max = max_hw;
            // What this pipeline will actually spend, read off the plan rather
            // than off the encoder's name. A hardware encoder fed by a software
            // decode spends most of a box's cores on the decode, and admitting
            // it as "hardware, therefore no CPU" is how several of them end up
            // on one node with every counter reading healthy.
            let estimate = plan.map(|plan| TranscodeResourceEstimate::of(plan, &work));
            let mixed =
                estimate.is_some_and(|estimate| estimate.hardware_slot && estimate.cpu_threads > 0);
            loop {
                let decision = self.admissions.admit_with_priority(max, work, priority);
                if let Admission::Hardware(slot) = decision {
                    if !mixed {
                        return Ok(LiveAdmission {
                            encoder: preferred,
                            hw_slot: Some(slot),
                            sw_permit: None,
                        });
                    }
                    // Release the slot before re-taking both together. The two
                    // pools are one mutex, so the bundle is granted whole or
                    // not at all; holding this slot while waiting for CPU is
                    // the shape that deadlocks against a start doing the same
                    // in the other order.
                    drop(slot);
                    let estimate = estimate.expect("a mixed pipeline has an estimate");
                    if let Some(bundle) = self
                        .admissions
                        .try_admit_bundle(max, sw_budget, &estimate, priority)
                    {
                        let (hw_slot, sw_permit) = bundle.into_parts();
                        tracing::info!(
                            target: "plurxd::transcode",
                            threads = estimate.cpu_threads,
                            "software decode into a hardware encoder; reserving the CPU it will spend"
                        );
                        return Ok(LiveAdmission {
                            encoder: preferred,
                            hw_slot,
                            sw_permit,
                        });
                    }
                    // A slot exists but the CPU the decode needs does not.
                    // Bounded, and answered honestly: the old accounting would
                    // have started here and simply not reserved the cores.
                    if let Some(waiting) = queued.as_mut() {
                        waiting.mark_capacity_blocked();
                    }
                    let now = Instant::now();
                    if now < deadline {
                        tokio::time::sleep(ADMISSION_POLL.min(deadline - now)).await;
                        continue;
                    }
                    let why = format!(
                        "a hardware slot is free but this title decodes in software and the CPU pool is spent ({} of {sw_budget} threads reserved); try again in a moment",
                        self.admissions.software_in_use()
                    );
                    tracing::warn!(
                        target: "plurxd::transcode",
                        class = %work.software_class(), "{why}"
                    );
                    return Err(capacity_error(why));
                }

                // Poll only while the answer can still become hardware
                // without this start doing anything: a background encoder
                // that has not yet checkpointed. `Software` and `Refused` are
                // already the answer this start will get — sleeping out the
                // queue window on them only spent the viewer's allowance and
                // then returned the same thing.
                if matches!(decision, Admission::WaitingForBackground) {
                    if let Some(waiting) = queued.as_mut() {
                        waiting.mark_capacity_blocked();
                    }
                    let now = Instant::now();
                    if now < deadline {
                        tokio::time::sleep(ADMISSION_POLL.min(deadline - now)).await;
                        continue;
                    }
                }

                return match decision {
                    // Background work owned a pool for the whole cooperative
                    // window and never yielded. That is a stuck worker, not a
                    // busy encoder, and the viewer does not pay for it: take
                    // the slot the cap allows (background holds still count),
                    // or the CPU forced, and let the holder find the pool
                    // owned at its next check. Only a live viewer earns this;
                    // a speculative start has nobody waiting on it.
                    Admission::WaitingForBackground if priority == Priority::Live => self
                        .admit_over_background(
                            preferred,
                            max,
                            sw_budget,
                            estimate.as_ref(),
                            work,
                            max_wait,
                        ),
                    Admission::WaitingForBackground => Err(capacity_error(format!(
                        "background encoding did not yield within {:.1}s; try again in a moment",
                        max_wait.as_secs_f64()
                    ))),
                    Admission::Software => match self.admissions.try_admit_software(
                        sw_budget,
                        work.software_threads(),
                        priority,
                    ) {
                        Some(permit) => {
                            tracing::info!(
                                target: "plurxd::transcode",
                                class = %work.software_class(),
                                threads = permit.threads(),
                                "hardware transcode slots full; this class runs comfortably in software here, so starting it there"
                            );
                            Ok(LiveAdmission {
                                encoder: Encoder::Software,
                                hw_slot: None,
                                sw_permit: Some(permit),
                            })
                        }
                        None => {
                            let why = format!(
                                "all {max} hardware transcode slots are in use and the software CPU pool is spent ({} of {sw_budget} threads reserved); try again in a moment",
                                self.admissions.software_in_use()
                            );
                            tracing::warn!(
                                target: "plurxd::transcode",
                                class = %work.software_class(), "{why}"
                            );
                            Err(capacity_error(why))
                        }
                    },
                    Admission::Refused(why) => {
                        tracing::warn!(
                            target: "plurxd::transcode",
                            class = %work.software_class(), "{why}"
                        );
                        Err(capacity_error(why))
                    }
                    Admission::Hardware(_) => unreachable!("hardware returned above"),
                };
            }
        }

        loop {
            if let Some(permit) =
                self.admissions
                    .try_admit_software(sw_budget, work.software_threads(), priority)
            {
                return Ok(LiveAdmission {
                    encoder: Encoder::Software,
                    hw_slot: None,
                    sw_permit: Some(permit),
                });
            }
            if let Some(waiting) = queued.as_mut() {
                waiting.mark_capacity_blocked();
            }
            let now = Instant::now();
            if now < deadline {
                tokio::time::sleep(ADMISSION_POLL.min(deadline - now)).await;
                continue;
            }
            if self.admissions.background_is_active() && priority == Priority::Live {
                // Same ruling as the hardware branch: the window is the
                // background worker's chance to checkpoint, not the viewer's
                // deadline. The take discounts the stuck background
                // reservation only; live usage still bounds it, so a pool
                // spent by other viewers is refused exactly as it would be
                // with no background worker in the picture.
                let weight = work.software_threads();
                if let Some(permit) = self
                    .admissions
                    .software_pool()
                    .take_over_background(sw_budget, weight)
                {
                    self.note_background_overrun("software", weight, max_wait);
                    return Ok(LiveAdmission {
                        encoder: Encoder::Software,
                        hw_slot: None,
                        sw_permit: Some(permit),
                    });
                }
                let why = format!(
                    "the software CPU pool is spent by live sessions ({} of {sw_budget} threads reserved) and no slot freed within {:.1}s; try again in a moment",
                    self.admissions.software_in_use(),
                    max_wait.as_secs_f64()
                );
                tracing::warn!(target: "plurxd::transcode", class = %work.software_class(), "{why}");
                return Err(capacity_error(why));
            }
            let why = if self.admissions.background_is_active() {
                format!(
                    "background encoding did not yield within {:.1}s; try again in a moment",
                    max_wait.as_secs_f64()
                )
            } else {
                format!(
                    "the software CPU pool is spent ({} of {sw_budget} threads reserved) and no slot freed within {:.1}s; try again in a moment",
                    self.admissions.software_in_use(),
                    max_wait.as_secs_f64()
                )
            };
            tracing::warn!(target: "plurxd::transcode", class = %work.software_class(), "{why}");
            return Err(capacity_error(why));
        }
    }

    /// The live admission a viewer gets when background ownership outlived
    /// the cooperative window. Hardware within the cap first (a background
    /// hardware hold still counts against `max`, so this never oversubscribes
    /// the GPU); otherwise the ordinary software decision, with the CPU taken
    /// over the background reservation and bounded by live usage. A class
    /// software cannot carry is still refused, honestly — that refusal is
    /// about the stream, not about the stuck worker — and so is a pool that
    /// other viewers have spent.
    fn admit_over_background(
        &self,
        preferred: Encoder,
        max: usize,
        sw_budget: usize,
        estimate: Option<&TranscodeResourceEstimate>,
        work: Workload<'_>,
        waited: Duration,
    ) -> Result<LiveAdmission, String> {
        match self.admissions.admit_over_background(max, work) {
            Admission::Hardware(slot) => {
                // A software decode into this hardware encoder still spends
                // the cores the estimate names; reserve them the same bounded
                // way, or give the slot back — the ordinary path takes the
                // bundle whole or not at all, and so does this one.
                let cpu_threads = estimate
                    .filter(|estimate| estimate.hardware_slot && estimate.cpu_threads > 0)
                    .map(|estimate| estimate.cpu_threads);
                let sw_permit = match cpu_threads {
                    None => None,
                    Some(threads) => match self
                        .admissions
                        .software_pool()
                        .take_over_background(sw_budget, threads)
                    {
                        Some(permit) => Some(permit),
                        None => {
                            drop(slot);
                            let why = format!(
                                "a hardware slot is free but this title decodes in software and the CPU pool is spent by live sessions ({} of {sw_budget} threads reserved); try again in a moment",
                                self.admissions.software_in_use()
                            );
                            tracing::warn!(
                                target: "plurxd::transcode",
                                class = %work.software_class(), "{why}"
                            );
                            return Err(capacity_error(why));
                        }
                    },
                };
                self.note_background_overrun(
                    "hardware",
                    sw_permit
                        .as_ref()
                        .map_or(0, crate::admission::SwPermit::threads),
                    waited,
                );
                Ok(LiveAdmission {
                    encoder: preferred,
                    hw_slot: Some(slot),
                    sw_permit,
                })
            }
            Admission::Software => {
                let weight = work.software_threads();
                let Some(permit) = self
                    .admissions
                    .software_pool()
                    .take_over_background(sw_budget, weight)
                else {
                    let why = format!(
                        "all {max} hardware transcode slots are in use and the software CPU pool is spent by live sessions ({} of {sw_budget} threads reserved); try again in a moment",
                        self.admissions.software_in_use()
                    );
                    tracing::warn!(
                        target: "plurxd::transcode",
                        class = %work.software_class(), "{why}"
                    );
                    return Err(capacity_error(why));
                };
                self.note_background_overrun("software", weight, waited);
                tracing::info!(
                    target: "plurxd::transcode",
                    class = %work.software_class(),
                    threads = weight,
                    "hardware transcode slots full; this class runs comfortably in software here, so starting it there"
                );
                Ok(LiveAdmission {
                    encoder: Encoder::Software,
                    hw_slot: None,
                    sw_permit: Some(permit),
                })
            }
            Admission::Refused(why) => {
                tracing::warn!(
                    target: "plurxd::transcode",
                    class = %work.software_class(),
                    software_budget = sw_budget,
                    "{why}"
                );
                Err(capacity_error(why))
            }
            Admission::WaitingForBackground => {
                unreachable!("admit_over_background never waits for background")
            }
        }
    }

    /// One log line and one counter per viewer started over a background
    /// hold. The counter is the signal that some background worker is holding
    /// a permit through a phase that never looks at the pool; the log line
    /// names the pool so the worker can be found.
    fn note_background_overrun(&self, pool: &'static str, threads: usize, waited: Duration) {
        let snapshot = self.admissions.snapshot();
        tracing::warn!(
            target: "plurxd::transcode",
            pool,
            threads,
            waited_s = waited.as_secs_f64(),
            hardware_used = snapshot.hardware_used,
            software_used = snapshot.software_used,
            "background work did not yield within the cooperative window; starting the viewer over it"
        );
        crate::telemetry::record_background_overrun(pool);
    }

    /// Reserve the foreground encoder pool for the measured live workload.
    /// Copy and audio-only routes never call this method, so an unavailable or
    /// saturated video encoder cannot block source-compatible playback.
    pub(crate) async fn admit_live_tv(
        &self,
        source_height: u16,
        codec: &str,
        hdr: Option<&str>,
        target_height: u16,
        constrained_baseline: bool,
        max_wait: Duration,
    ) -> Result<LiveAdmission, String> {
        let preferred = if constrained_baseline {
            Encoder::Software
        } else {
            self.encoder().await
        };
        let work = Workload {
            source_height: i64::from(source_height),
            codec,
            hdr,
            target_height: i64::from(target_height),
        };
        // Live TV plans its own command and is never served from the movie
        // cache, so there is no resolved movie plan to read an estimate from.
        self.admit_live(preferred, None, work, max_wait, Priority::Live)
            .await
    }

    async fn seal_rolling_start_layout(
        &self,
        session_id: &str,
        session: &Arc<Session>,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<Option<RollingHlsLayout>, String> {
        let Some(inventory) = &session.native_split else {
            return Ok(None);
        };
        let deadline =
            deadline.unwrap_or_else(|| tokio::time::Instant::now() + ROLLING_PUBLICATION_HARD);
        loop {
            if session.control.is_retired() || session.failed.load(Acquire) {
                return Err(format!(
                    "rolling presentation failed before activation: {:?}",
                    session.failure_reason()
                ));
            }
            let resolved = tokio::time::timeout_at(deadline, async {
                let _transition = session.child_transition.lock().await;
                if session.replacing_child.load(Acquire) || session.control.is_retired() {
                    return Ok(None);
                }
                let published = plurx_core::transcode::manifest::read_bounded_playlist(
                    session.directory(),
                    "index.m3u8",
                )
                .await
                .map_err(|error| error.to_string())?;
                if published.is_some_and(|playlist| {
                    !parse_playlist(&String::from_utf8_lossy(&playlist)).is_empty()
                }) {
                    return inventory.seal_for_activation().map(Some);
                }
                Ok(None)
            })
            .await
            .map_err(|_| {
                format!("rolling presentation {session_id} did not open before its deadline")
            })??;
            if let Some(layout) = resolved {
                return Ok(layout);
            }
            tokio::time::timeout_at(deadline, tokio::time::sleep(Duration::from_millis(40)))
                .await
                .map_err(|_| {
                    format!("rolling presentation {session_id} did not open before its deadline")
                })?;
        }
    }

    #[allow(clippy::too_many_arguments)] // one stream's worth of knobs
    pub(super) async fn start_with_audio_offset(
        &self,
        file_id: i64,
        target_height: i64,
        start_seconds: f64,
        audio_override: Option<i64>,
        subtitle_override: Option<i64>,
        audio_offset_ms: i64,
        user_name: &str,
        supersession_user: &str,
        recovery: Option<&SessionRecoveryIdentity>,
        replacement_deadline: Option<tokio::time::Instant>,
        takeover: Option<SessionTakeoverStart>,
        playback_id: &str,
        automatic: bool,
        hdr10: bool,
        candidate_context: Option<&super::CandidateExecutionContext>,
        priority: Priority,
        audio_claim: Option<&plurx_core::playback::audio::AudioClaim>,
        retained_audio: Option<&plurx_core::playback::audio::AudioDelivery>,
        retain_output: Option<bool>,
        source_telemetry: bool,
        allow_rolling_split: bool,
        expected_layout: Option<&crate::transcode::RollingHlsLayout>,
        plan: Option<&crate::transcode::start_plan::StartPlan>,
    ) -> Result<StartInfo, String> {
        #[cfg(target_os = "linux")]
        let playback_lane = self
            .admissions
            .acquire_protected_playback_lane(
                replacement_deadline
                    .unwrap_or_else(|| {
                        crate::media_pool::create_stage_deadline(crate::admission::QUEUE_WAIT)
                    })
                    .into_std(),
            )
            .await
            .map_err(str::to_owned)?;
        let rate_control = self.rate_control_snapshot();
        // Cluster replacements are provisional until their durable pointer CAS
        // wins. Killing the old process here would turn an admission/Store
        // failure into an avoidable playback outage. Takeovers likewise
        // continue an existing incarnation and supersede nothing.
        if replacement_deadline.is_none() && takeover.is_none() {
            self.reap_superseded_before(None, supersession_user, playback_id)
                .await?;
        }

        // The file, its probe and every setting this start reads, in one
        // statement (D4). Nothing below reads settings from the Store.
        let inputs = self
            .rolling_start_inputs(file_id, candidate_context, plan)
            .await?;
        let preference = inputs.encoder_preference();
        let (max_hw_sessions, sw_budget) = inputs.capacity_limits();
        let RollingStartInputs {
            mut file,
            probe_json,
            settings,
            item_title,
            ..
        } = inputs;
        // The server's cache budget governs both reuse of an existing retained
        // copy and new collection. `retain_output: Some(false)` is the
        // viewer's per-playback opt-out (`SessionRequest::retain_output`): it
        // stops this session collecting, never its reuse of a copy that
        // already exists.
        let collect_retained = retain_output != Some(false);
        let pacing = Self::pacing_from_settings(&settings, false).await;
        let source_burst_secs = Self::source_burst_from_settings(&settings);

        file.audio_offset_ms = if file.audio_streams.is_empty() {
            0
        } else {
            audio_offset_ms.clamp(-15_000, 15_000)
        };
        #[cfg(windows)]
        let source_handle = bind_windows_session_source(&mut file).await?;
        let item_title = item_title.unwrap_or_else(|| "(unknown)".to_owned());

        // Which tracks this session carries. Before the hardware slot, because
        // the cache lookup below needs the answer — two sessions differing only
        // in audio track are different bytes, and a cache that ignored that
        // would serve the wrong language.
        // The grade with no burn. Read before the tracks, because whether the
        // implicit pick may be a burn at all depends on what this session
        // would otherwise be delivering.
        let base_grade = self
            .grade_preview_with_preference(&file, hdr10, target_height, None, &preference)
            .await;
        let Tracks {
            audio_index,
            subtitle_burn,
        } = Self::select_tracks_with_prefs(
            &file,
            audio_override,
            subtitle_override,
            &Self::lang_prefs_from(&settings),
            base_grade == OutputGrade::Hdr10,
        );

        // The cache, before anything is claimed. A hit needs no encoder, no
        // hardware slot and no place in the queue — the work is already done,
        // and making a viewer wait behind a busy GPU for bytes that exist is
        // the one thing this cache exists to prevent.
        // Resolved together, once, before the cache lookup: the grade and
        // encoder both change the bytes and therefore the recipe identity.
        let constrained_baseline = Self::selected_constrained_baseline(candidate_context);
        let (mut encoder, grade) = if constrained_baseline {
            (Encoder::Software, OutputGrade::Sdr)
        } else {
            self.encoder_and_grade_for_with_preference(
                &file,
                hdr10,
                target_height,
                subtitle_burn.is_some(),
                &preference,
            )
            .await?
        };
        let mut opts = self.live_lookup_options(
            rate_control,
            encoder,
            &file,
            target_height,
            start_seconds,
            audio_index,
            subtitle_burn.clone(),
            None,
            grade,
        );
        if constrained_baseline {
            Self::apply_constrained_baseline_options(&mut opts);
        } else if let Some(context) = candidate_context {
            opts.normalized_geometry = context.normalized_geometry;
            if let Some(profile) = context.profile {
                opts.auto_quality_rate_profile = Some(profile);
                opts.video_bitrate_kbps = profile.video_bitrate_kbps();
                opts.effective_rate_control = plurx_core::transcode::EffectiveRateControl::Vbr;
            }
        }
        opts = self.rolling_start_audio_options(&file, opts, audio_claim, retained_audio);
        let audio_delivery = opts.audio.clone();
        if let Some(takeover) = takeover.as_ref() {
            opts.start_number = takeover.media_sequence;
        }
        let plan =
            self.resolve_movie_plan_from_probe(&file, &opts, encoder, probe_json.as_deref())?;
        opts.pipeline = plan.options().pipeline;
        opts.strict_dolby = plan.options().strict_dolby.clone();
        if takeover.is_none() {
            if let Some(info) = self
                .serve_cached(
                    &file,
                    &opts,
                    &plan,
                    &item_title,
                    SessionOwner {
                        user_name,
                        supersession_user,
                        playback_id,
                        automatic,
                    },
                )
                .await
            {
                return Ok(info);
            }
        }
        let rolling_split = expected_layout.is_some()
            || allow_rolling_split
                && takeover.is_none()
                && plan.options().input_has_audio
                && opts.audio.as_ref().is_none_or(|audio| {
                    audio
                        .presentation_identity()
                        .is_some_and(|(codec, _)| codec == "aac")
                });
        let retained_budget = if rolling_split {
            None
        } else {
            Self::rolling_retained_budget_from(&settings)
        };
        // The retained lookup's captured production, kept for the producer
        // below when its logical graph is byte-identical: one source fence
        // and engine attestation per start, not one per consumer.
        let mut retained_lookup: Option<(
            Vec<u8>,
            Arc<crate::rolling_provenance::RollingProduction>,
        )> = None;
        // A complete retained answer needs no producer resources. Derive the
        // exact preferred graph's thread weight from the same admission policy,
        // without taking a permit or installing a waiter. A later demotion is
        // a different graph and deliberately cannot broaden this lookup.
        if start_seconds == 0.0
            && takeover.is_none()
            && opts.subtitle_burn.is_none()
            && retained_budget.is_some()
        {
            let work = Workload::of(&file, target_height);
            let estimate = TranscodeResourceEstimate::of(&plan, &work);
            let mut retained_opts = opts.clone();
            retained_opts.software_threads = if encoder == Encoder::Software {
                Some(work.software_threads() as u32)
            } else if estimate.hardware_slot && estimate.cpu_threads > 0 {
                Some(estimate.cpu_threads as u32)
            } else {
                None
            };
            // The lookup is optional. A plan it cannot resolve is counted
            // and skipped — a miss starts a producer — never a failed Play.
            let retained_plan = match self.resolve_movie_plan_from_probe(
                &file,
                &retained_opts,
                encoder,
                probe_json.as_deref(),
            ) {
                Ok(plan) => Some(plan),
                Err(error) => {
                    tracing::info!(
                        target: "plurxd::transcode",
                        file = file_id,
                        %error,
                        "skipping the retained-output lookup: its plan did not resolve"
                    );
                    crate::telemetry::record_rolling_retained_lookup_skipped("plan_error");
                    None
                }
            };
            if let Some((retained_plan, Ok(execution))) = retained_plan.map(|plan| {
                retained_opts.pipeline = plan.options().pipeline;
                retained_opts.strict_dolby = plan.options().strict_dolby.clone();
                let execution = TranscodeExecution::from_options(
                    &file,
                    &retained_opts,
                    pacing,
                    "retained-output",
                );
                (plan, execution)
            }) {
                let observation = DiagnosticObservation::for_plan(
                    &retained_plan,
                    &self.measured_decoders,
                    self.automatic_decoder_recovery_enabled(),
                );
                let execution =
                    execution.observing_qualified_grammar(observation.qualified_logging());
                let logical = serde_json::to_vec(&serde_json::json!({
                    "file": &file,
                    "kind": SessionKind::Transcode { height: target_height },
                    "audio": &retained_opts.audio,
                    "plan": retained_plan.plan_digest(),
                    "args": transcode::hls_args(&retained_plan, &execution),
                }))
                .ok();
                if let Some(logical) = logical {
                    if let Some(production) = crate::rolling_provenance::RollingProduction::capture(
                        &file,
                        &logical,
                        false,
                        &producer_ffmpeg_bin(),
                    )
                    .await
                    .filter(|production| production.executable_matches_plan(&retained_plan))
                    {
                        let kind = SessionKind::Transcode {
                            height: target_height,
                        };
                        let frozen = FrozenHlsPresentation::from_contract(
                            file.clone(),
                            HlsContext {
                                codec_facts: Some(FrozenHlsCodecFacts::encoded(&retained_plan)),
                                bandwidth: None,
                                file_id,
                                start_seconds,
                                media_origin_seconds: start_seconds,
                                film_zero_seconds: 0,
                                codecs: audio_delivery_hls_codecs(
                                    transcoded_hls_codecs_for_plan(&retained_plan),
                                    retained_opts.audio.as_ref(),
                                ),
                                supplemental_codecs: None,
                                frame_rate: frozen_video_frame_rate(probe_json.as_deref()),
                            },
                            &kind,
                            Some(retained_plan.output_contract()),
                        );
                        if let Some(info) = self
                            .attach_rolling_retained(
                                &production,
                                frozen,
                                kind,
                                Some(retained_plan.output_contract()),
                                retained_opts.audio.clone(),
                                retained_opts.pipeline.output_grade(),
                                target_height,
                                user_name,
                                supersession_user,
                                playback_id,
                                &item_title,
                                automatic,
                            )
                            .await
                        {
                            return Ok(info);
                        }
                        retained_lookup = Some((logical, production));
                    }
                }
            }
        }
        // A measured speculative producer has a distinct recipe. Try only
        // its completed artifact: neither analysis nor a measured live encode
        // belongs on Play. A miss leaves the original plan/options untouched.
        // Explicit candidate bindings and takeovers already name their exact
        // recipe and must never be redirected to a different one.
        if takeover.is_none() && candidate_context.is_none() {
            if let Some(mut cached_options) = self
                .measured_content_cache_options_from(&file, &opts, encoder, probe_json.as_deref())
                .await
            {
                // Resolution reads stored decoder facts; it does not probe or
                // score media. serve_cached retains all manifest/source checks,
                // shared generation pins and normal session ownership.
                if let Ok(cached_plan) = self.resolve_movie_plan_from_probe(
                    &file,
                    &cached_options,
                    encoder,
                    probe_json.as_deref(),
                ) {
                    cached_options.pipeline = cached_plan.options().pipeline;
                    cached_options.strict_dolby = cached_plan.options().strict_dolby.clone();
                    if let Some(info) = self
                        .serve_cached(
                            &file,
                            &cached_options,
                            &cached_plan,
                            &item_title,
                            SessionOwner {
                                user_name,
                                supersession_user,
                                playback_id,
                                automatic,
                            },
                        )
                        .await
                    {
                        return Ok(info);
                    }
                }
            }
        }
        // Can this ffmpeg build actually burn? Asked here — after the cache
        // lookup, which needs no ffmpeg at all, and before any slot, process
        // or session exists — because the alternative is spawning a graph that
        // dies at once with `No such filter` and reporting that to the viewer
        // as an anonymous stream failure a minute later. A build without the
        // filter will never grow one mid-session; refusing at the door names
        // the reason while the request is still in front of the person who
        // made it.
        if let Some(burn) = subtitle_burn.as_ref() {
            if let Some(reason) = crate::pipeprobe::burn_filters().await.refusal(burn.bitmap) {
                tracing::warn!(
                    target: "plurxd::transcode",
                    file = file_id,
                    subtitle = burn.subtitle_index,
                    bitmap = burn.bitmap,
                    "refusing a subtitle burn this ffmpeg build cannot run: {reason}"
                );
                return Err(unsupported_build_error(reason));
            }
        }
        let subtitle_handle = self
            .ensure_text_subtitle(
                &file,
                subtitle_burn.as_ref(),
                crate::process_control::ChildWork::realtime("text subtitle for a session start"),
            )
            .await?;

        // Claim a hardware slot before spawning anything. An iGPU has one
        // video-processing block, and a third 4K session on it does not run a
        // third as fast — it drags the other two under realtime with it, so one
        // person pressing play becomes three people stuttering.
        //
        // The wait is short and deliberate: a slot usually frees within seconds
        // (a superseded session, a closed tab), and someone who has pressed
        // play will forgive five seconds far sooner than a hang.
        let work = Workload::of(&file, target_height);
        let admission = self
            .admit_live_with(
                encoder,
                Some(&plan),
                work,
                if priority == Priority::Speculative {
                    Duration::ZERO
                } else {
                    QUEUE_WAIT
                },
                priority,
                sw_budget,
                max_hw_sessions,
            )
            .await?;
        encoder = admission.encoder;
        hdr10_4k_encoder_refusal(grade, target_height, encoder)?;
        let hw_slot = admission.hw_slot;
        let sw_permit = admission.sw_permit;
        let session_id = takeover
            .as_ref()
            .map(|takeover| takeover.provisional_session_id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        // The public UUID is a bearer capability. Keep it out of ffmpeg's
        // argv and stderr entirely by giving the scratch directory an
        // independent, process-private name.
        let dir = self.work_dir.join(format!("w-{}", uuid::Uuid::new_v4()));
        #[cfg(windows)]
        let dir = std::path::absolute(dir)
            .map_err(|error| format!("resolving Windows session directory: {error}"))?;
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| format!("creating session dir: {e}"))?;
        #[cfg(windows)]
        let output_handle = plurx_core::fs_secure::SecureDirectory::open(&dir)
            .await
            .map_err(|error| format!("holding Windows session directory: {error}"))?;
        let mut start_settlement = PrepublicationStartSettlement::new(dir.clone());

        // Admission may have moved this session to software, which changes the
        // pipeline it is entitled to — so the options are rebuilt rather than
        // patched. Same builder, so the two cannot describe different sessions.
        // The software permit's thread budget rides in the same rebuild: what
        // admission reserved is exactly what x264 is told to spend.
        let mut opts = self.live_lookup_options(
            rate_control,
            encoder,
            &file,
            target_height,
            start_seconds,
            audio_index,
            subtitle_burn,
            sw_permit.as_ref().map(|p| p.threads() as u32),
            grade,
        );
        if let Some(audio) = &audio_delivery {
            opts.set_audio_delivery(audio.clone());
        }
        if constrained_baseline {
            Self::apply_constrained_baseline_options(&mut opts);
        } else if let Some(context) = candidate_context {
            opts.normalized_geometry = context.normalized_geometry;
            if let Some(profile) = context.profile {
                opts.auto_quality_rate_profile = Some(profile);
                opts.video_bitrate_kbps = profile.video_bitrate_kbps();
                opts.effective_rate_control = plurx_core::transcode::EffectiveRateControl::Vbr;
            }
        }
        if let Some(takeover) = takeover.as_ref() {
            opts.start_number = takeover.media_sequence;
        }
        #[cfg(windows)]
        if let Some(subtitle) = subtitle_handle.as_ref() {
            opts.subtitle_file = Some(
                plurx_core::fs_secure::std_file_path(subtitle)
                    .map_err(|error| format!("resolving held Windows subtitle path: {error}"))?,
            );
        }
        // Admission is allowed to demote the encoder. That is a different
        // byte-producing decision, so it receives a fresh complete plan;
        // neither the old encoder nor its decode surface is patched in place.
        let plan =
            self.resolve_movie_plan_from_probe(&file, &opts, encoder, probe_json.as_deref())?;
        // Retries, descriptors and attribution carry the graph resolution
        // selected, including its verdict-aware software downgrade.
        opts.pipeline = plan.options().pipeline;
        opts.strict_dolby = plan.options().strict_dolby.clone();
        let macos_executable = capture_macos_plan_executable(&plan, &producer_ffmpeg_bin()).await?;
        // Every object FFmpeg's muxer writes for this session passes a
        // scratch grant before it reaches the disk, so the session starts on
        // its startup allowance and grows, instead of reserving the whole
        // per-session ceiling that an unbounded writer had to.
        let output_bitrate = transcode_output_bitrate(&opts);
        let scratch_envelope = rolling_scratch_envelope(output_bitrate, 1.0);
        let scratch_reservation = self.reserve_rolling_scratch_with(
            RollingScratchSizing::Startup(rolling_startup_bytes(output_bitrate, 1.0)),
            self.ahead_limits_for_start(&settings),
        )?;
        let upload = self.bind_scratch_upload(&dir, &scratch_reservation, scratch_envelope)?;
        let automatic_decoder_recovery = self.automatic_decoder_recovery_enabled();
        let observation = DiagnosticObservation::for_plan(
            &plan,
            &self.measured_decoders,
            automatic_decoder_recovery,
        );
        let mut execution =
            TranscodeExecution::from_options(&file, &opts, pacing, &upload.base_url(0))
                .map_err(|error| error.to_string())?
                .observing_qualified_grammar(observation.qualified_logging());
        let mut canonical_execution = execution.clone();
        canonical_execution.out_dir = "retained-output".to_owned();
        let logical = serde_json::to_vec(&serde_json::json!({
            "file": &file,
            "kind": SessionKind::Transcode { height: target_height },
            "audio": &opts.audio,
            "plan": plan.plan_digest(),
            "args": transcode::hls_args(&plan, &canonical_execution),
        }))
        .ok();
        let rolling_provenance = if start_seconds == 0.0
            && takeover.is_none()
            && opts.subtitle_burn.is_none()
            && retained_budget.is_some()
        {
            match logical {
                Some(logical) => match retained_lookup.take() {
                    Some((looked_up, production))
                        if looked_up == logical && production.unbound() =>
                    {
                        Some(production)
                    }
                    _ => {
                        crate::rolling_provenance::RollingProduction::capture(
                            &file,
                            &logical,
                            false,
                            &producer_ffmpeg_bin(),
                        )
                        .await
                    }
                },
                None => None,
            }
        } else {
            None
        };
        let rolling_provenance =
            rolling_provenance.filter(|production| production.executable_matches_plan(&plan));
        if let Some(provenance) = &rolling_provenance {
            execution.source_path = provenance.input_path();
        }
        let mut execution_file = file.clone();
        if let Some(provenance) = &rolling_provenance {
            execution_file.path = provenance.input_path();
        }
        let args = if rolling_split {
            transcode::rolling_fmp4_pipe_args(&plan, &execution)
        } else {
            transcode::hls_args(&plan, &execution)
        };
        if plan.input_is_hdr()
            && plan.options().pipeline == Pipeline::Cpu
            && plan.options().tone_map == ToneMap::Zscale
        {
            crate::telemetry::record_tone_map_peak(plan.options().tone_map_peak_source);
        }
        // Log the exact command — the single most useful diagnostic. It reveals
        // the decode/filter/encode pipeline actually used (e.g. whether heavy
        // HEVC is being hardware-decoded), and confirms which build is running.
        //
        // And, when this session did not get the graph the node proved, why
        // not. Without it `pipeline=cpu` on a 4K HDR title reads as the GPU
        // path being broken, when the usual answer is that the source is Dolby
        // Vision and the CPU chain is the *correct* choice.
        let declined = Pipeline::declined(
            self.pipeline,
            encoder,
            transcode::routing_hdr(&file),
            transcode::heavy_source(&file),
            opts.subtitle_burn.as_ref().is_some_and(|b| !b.bitmap),
        );
        tracing::info!(
            target: "plurxd::transcode",
            session = %session_log_id(&session_id), encoder = encoder.label(), pipeline = opts.pipeline.name(),
            proven = self.pipeline.name(), hdr = file.hdr.as_deref().unwrap_or("sdr"),
            peak_nits = plan.options().tone_map_peak_nits,
            peak_source = plan.options().tone_map_peak_source.name(),
            declined = declined.unwrap_or(""),
            deinterlace = plan.deinterlace().name(),
            build = self.build_label,
            "{}", ffmpeg_args_log_message("transcode ffmpeg args", &args, &session_id)
        );
        let session_kind = SessionKind::Transcode {
            height: target_height,
        };
        let hls_codecs =
            audio_delivery_hls_codecs(transcoded_hls_codecs_for_plan(&plan), opts.audio.as_ref());
        let frozen_presentation = FrozenHlsPresentation::from_contract(
            file.clone(),
            HlsContext {
                codec_facts: Some(FrozenHlsCodecFacts::encoded(&plan)),
                bandwidth: None,
                file_id,
                start_seconds,
                media_origin_seconds: start_seconds,
                film_zero_seconds: 0,
                codecs: hls_codecs.clone(),
                supplemental_codecs: None,
                frame_rate: frozen_video_frame_rate(probe_json.as_deref()),
            },
            &session_kind,
            Some(plan.output_contract()),
        );
        let presentation_contract_fingerprint = frozen_presentation.contract_fingerprint.clone();
        let rolling_collection = self
            .begin_rolling_retention(
                rolling_provenance.as_ref(),
                file.duration_ms,
                file.size,
                retained_budget.filter(|_| collect_retained),
                &dir,
                file.id,
                &item_title,
            )
            .await;
        if let Some(collection) = &rolling_collection {
            upload.bind_retained(Arc::clone(collection));
        }
        let retry = if !needs_startup_transcode_retry(&plan) {
            None
        } else {
            // One value for both recipes: they are frozen together, and a
            // budget that moved between them would put the pair on two
            // different pictures of the node. It is the one this start was
            // admitted under, from its planning snapshot.
            let software_budget = sw_budget;
            let prepared_plan = if encoder == Encoder::Software {
                // Keep the encoder, admitted CPU reservation and presentation;
                // only the hardware decoder moves. Resolve under an explicit
                // restriction so startup cannot reselect the failed backend.
                self.resolve_restricted_movie_plan(
                    &file,
                    &opts,
                    encoder,
                    &plurx_core::transcode::AttemptRestrictions::requiring(
                        plurx_core::transcode::DecodeBackend::Software,
                    ),
                )
                .await
                .and_then(|retry_plan| {
                    PrepublicationTranscodeRetry::prepare_decode_restricted(
                        &plan,
                        &retry_plan,
                        &opts,
                        encoder,
                    )?
                    .ok_or_else(|| {
                        "hardware decode has no distinct software startup retry".to_owned()
                    })
                    .map(|prepared| (prepared, retry_plan))
                })
            } else {
                match PrepublicationTranscodeRetry::prepare(
                    &file,
                    &opts,
                    encoder,
                    rate_control.effective_for(Encoder::Software),
                ) {
                    Ok(prepared) => self
                        .resolve_movie_processing_retry(
                            &file,
                            &prepared.opts,
                            prepared.encoder,
                            opts.pipeline,
                        )
                        .await
                        .map(|retry_plan| (prepared, retry_plan)),
                    Err(error) => Err(error),
                }
            };
            let retry = prepared_plan.and_then(|(prepared, retry_plan)| {
                PrepublicationTranscodeRetry::build(
                    &execution_file,
                    prepared,
                    &retry_plan,
                    plan.output_contract().output_codec(),
                    pacing,
                    &upload.base_url(1),
                    &presentation_contract_fingerprint,
                    self.admissions.software_pool(),
                    software_budget,
                    self.runtime_cache.clone(),
                    &self.measured_decoders,
                    automatic_decoder_recovery,
                    if encoder == Encoder::Software {
                        "startup-software-decode"
                    } else {
                        "one-step-color-safe"
                    },
                )
            });
            match retry {
                Ok(retry) => {
                    // The software-decode alternate, frozen beside the
                    // colour-safe one and by the same rule: resolved now, from
                    // this plan, so that nothing re-runs policy in the middle
                    // of a recovery.
                    //
                    // A failure to build it is *not* a failure to start the
                    // session. The colour-safe retry is what this session has
                    // always had and it is unaffected; an absent alternate
                    // costs a decode fault its recovery and nothing else, and
                    // refusing to play a title because its hypothetical
                    // second recipe would not resolve is a worse trade than
                    // any recovery it buys.
                    let alternate = match self
                        .resolve_restricted_movie_plan(
                            &file,
                            &opts,
                            encoder,
                            &plurx_core::transcode::AttemptRestrictions::requiring(
                                plurx_core::transcode::DecodeBackend::Software,
                            ),
                        )
                        .await
                    {
                        Ok(alternate_plan) => {
                            PrepublicationTranscodeRetry::prepare_decode_restricted(
                                &plan,
                                &alternate_plan,
                                &opts,
                                encoder,
                            )
                            .and_then(|prepared| {
                                prepared
                                    .map(|prepared| {
                                        PrepublicationTranscodeRetry::build(
                                            &execution_file,
                                            prepared,
                                            &alternate_plan,
                                            plan.output_contract().output_codec(),
                                            pacing,
                                            &upload.base_url(2),
                                            &presentation_contract_fingerprint,
                                            self.admissions.software_pool(),
                                            software_budget,
                                            self.runtime_cache.clone(),
                                            &self.measured_decoders,
                                            automatic_decoder_recovery,
                                            "software-decode",
                                        )
                                    })
                                    .transpose()
                            })
                            .unwrap_or_else(|error| {
                                tracing::warn!(
                                    target: "plurxd::transcode",
                                    session = %session_log_id(&session_id),
                                    "no software-decode alternate for this session: {error}"
                                );
                                None
                            })
                        }
                        Err(error) => {
                            tracing::warn!(
                                target: "plurxd::transcode",
                                session = %session_log_id(&session_id),
                                "software-decode alternate did not resolve: {error}"
                            );
                            None
                        }
                    };
                    // The durable budget, consulted once, here — and only to
                    // withhold.
                    //
                    // The actor chooses between the two frozen recipes, and it
                    // cannot ask the store: it is synchronous and holds no
                    // handle. So "has this playback already spent its one
                    // automatic recovery" is answered where a store and the
                    // identity are both in hand, by not giving the actor an
                    // alternate to name. A reopen of a playback that already
                    // recovered then reaches M5c1's permanent verdict on its
                    // first qualified fault — the honest terminal answer this
                    // effort exists to produce — instead of being told to
                    // retry and then failing at install.
                    //
                    // A row in *any* state withholds. `Reserved` is a recovery
                    // in flight or one abandoned by a cancelled executor, and
                    // both terminal states are a budget already spent.
                    let alternate = match (
                        alternate,
                        recovery.and_then(|identity| {
                            crate::playback_control::ProducerRecoveryLedger::new(
                                Arc::clone(&self.store),
                                identity.principal.clone(),
                                playback_id,
                                &identity.recovery_epoch,
                                // The generation being started is the one that will
                                // fail, which is what a reservation records.
                                &identity.incarnation_id,
                            )
                        }),
                    ) {
                        (Some(alternate), Some(ledger)) => match ledger.existing().await {
                            Ok(None) => Some(alternate.with_recovery(DecodeRecoveryReservation {
                                ledger,
                                failed_plan_digest: plan.plan_digest(),
                            })),
                            Ok(Some(existing)) => {
                                tracing::info!(
                                    target: "plurxd::transcode",
                                    session = %session_log_id(&session_id),
                                    state = existing.state.as_str(),
                                    "this playback has already used its recovery budget; \
                                     no software-decode alternate for this session"
                                );
                                None
                            }
                            Err(error) => {
                                // Fail closed. An unreadable budget is not an
                                // unspent one, and the cost of being wrong the
                                // other way is a second automatic recovery on
                                // a source that has already proven it does not
                                // decode.
                                tracing::warn!(
                                    target: "plurxd::transcode",
                                    session = %session_log_id(&session_id),
                                    %error,
                                    "the recovery budget could not be read; withholding the \
                                     software-decode alternate"
                                );
                                None
                            }
                        },
                        // No durable identity: a legacy process-local start, a
                        // relayed worker start, or a session predating the
                        // epoch column. Those keep the in-process one-shot they
                        // have always had — one automatic recovery per session
                        // — because withholding recovery from them would be a
                        // regression rather than a fix, and the reopen loop
                        // they can still reach is the loop that existed before
                        // this effort, not one it introduced.
                        (alternate, None) => alternate,
                        (None, _) => None,
                    };
                    Some(retry.with_decode_alternate(alternate))
                }
                Err(error) => {
                    let _ = tokio::fs::remove_dir_all(&dir).await;
                    start_settlement.disarm();
                    return Err(error);
                }
            }
        };
        let expected_remaining_ms =
            file.duration_ms
                .filter(|duration_ms| *duration_ms > 0)
                .map(|duration_ms| {
                    duration_ms
                        .saturating_sub((start_seconds * 1_000.0).round() as i64)
                        .max(0)
                });
        let completion_tolerance_ms = (transcode::SEGMENT_SECONDS as i64).saturating_mul(1_000);
        let policy = if let Some(retry) = retry.as_ref() {
            crate::playback_control::InitialProducerPolicy::hardware_with_startup(
                presentation_contract_fingerprint,
                PROGRESS_STALL,
                retry.actor_recipe.clone(),
                transcode_startup_kind(&plan),
            )
            // The actor decides between the two; it can only do that if it can
            // see both. The executor holds the material either way, so an
            // alternate the policy did not name is one the actor will never
            // ask for and the executor will never install.
            .with_decode_alternate(
                retry
                    .decode_alternate
                    .as_deref()
                    .map(|alternate| alternate.actor_recipe.clone()),
            )
        } else {
            crate::playback_control::InitialProducerPolicy::software(
                presentation_contract_fingerprint,
                PROGRESS_STALL,
            )
        }
        .with_completion_expectation(expected_remaining_ms, completion_tolerance_ms);
        let policy = if rolling_split {
            policy.with_fragment_reader()
        } else {
            policy
        };
        let progress = Arc::new(Progress::new());
        let (control, mut executor_registration) =
            crate::playback_control::RollingControlHandle::spawn_prepublication_transcode(
                "session-start",
            );

        let session = Arc::new(Session {
            #[cfg(target_os = "linux")]
            playback_lane: std::sync::Mutex::new(Some(playback_lane)),
            backing: RollingBacking::Writer {
                directory: dir.clone(),
            },
            response_incarnation: uuid::Uuid::new_v4(),
            frozen_presentation: Some(frozen_presentation),
            hdr10plus_outcome: std::sync::Mutex::new(None),
            fallback_analysis_interest: std::sync::Mutex::new(None),
            source_request: self.rolling_source_request(
                &file,
                &session_id,
                source_telemetry,
                source_burst_secs,
            ),
            rolling_provenance,
            rolling_collection,
            rolling_artifact: None,
            copy_output_measurement: std::sync::Mutex::new(None),
            copy_reader_task: Mutex::new(CopyReaderTask::default()),
            #[cfg(target_os = "linux")]
            core_copy: Mutex::new(None),
            #[cfg(target_os = "linux")]
            core_copy_close: Mutex::new(None),
            #[cfg(target_os = "linux")]
            core_copy_quota: std::sync::Mutex::new(None),
            #[cfg(target_os = "linux")]
            core_copy_refresh_gate: Mutex::new(()),
            selected_core_copy: false,
            actor_managed_response_publication: true,
            actor_managed_prepublication_process: true,
            actor_prepublication_producer: Arc::new(AtomicBool::new(true)),
            response_publication_transition: Mutex::new(()),
            first_media_handoff_applied: AtomicBool::new(false),
            first_media_handoff_notify: tokio::sync::Notify::new(),
            prepublication_cleanup_active: AtomicBool::new(false),
            retirement_cleanup_started: AtomicBool::new(false),
            retirement_cleanup_finished: AtomicBool::new(false),
            retirement_settlement: std::sync::Mutex::new(None),
            scratch_cleanup_started: AtomicBool::new(false),
            retirement_context: Some(self.rolling_retirement_context()),
            cache_integrity_cleanup_started: AtomicBool::new(false),
            child: Mutex::new(None),
            child_transition: Mutex::new(()),
            replacing_child: AtomicBool::new(false),
            terminal_response_pending: Arc::new(AtomicBool::new(false)),
            terminal_control: std::sync::Mutex::new(None),
            hooks: crate::seam_hooks::HookSlot::new(&NoopSessionHooks),
            subtitle_handle,
            #[cfg(windows)]
            source_handle: Some(source_handle),
            #[cfg(windows)]
            output_handle: Some(output_handle),
            control,
            publication: Mutex::new(RollingPublicationClock::default()),
            native_split: rolling_split.then(|| {
                Arc::new(
                    copyseg::NativeSplitInventory::with_budget(
                        0,
                        u64::try_from(RollingScratchSizing::session_ceiling(
                            Self::ahead_limits_from(&settings),
                        ))
                        .unwrap_or(0),
                    )
                    .with_audio_index(
                        opts.audio
                            .as_ref()
                            .and_then(|audio| audio.source_index)
                            .or(audio_index)
                            .or_else(|| file.audio_streams.first().map(|stream| stream.index)),
                    )
                    .with_unprocessed_projection()
                    .with_expected_layout(expected_layout.cloned()),
                )
            }),
            publication_worker_started: AtomicBool::new(false),
            flow_worker_started: AtomicBool::new(false),
            client: std::sync::OnceLock::new(),
            file_id,
            item_id: file.item_id,
            item_title,
            user_name: user_name.to_owned(),
            supersession_user: supersession_user.to_owned(),
            playback_id: playback_id.to_owned(),
            recovery: recovery.cloned(),
            automatic,
            kind: session_kind,
            audio_delivery: opts.audio.clone(),
            source_audio_index: audio_index
                .or_else(|| file.audio_streams.first().map(|stream| stream.index)),
            speaker_atmos_source: std::sync::OnceLock::new(),
            // An accurate transcode starts exactly at the requested start.
            media_origin_exact: true,
            picture_lead_ms: 0,
            muxer_picture_lead_ms: std::sync::OnceLock::new(),
            method: crate::delivery::Method::Transcode,
            start_seconds,
            // A transcode seeks accurately, so its media begins exactly where
            // it was asked to: no probe, no discrepancy to resolve.
            media_origin_seconds: start_seconds,
            grade: opts.pipeline.output_grade(),
            target_height,
            tone_map_peak_nits: (plan.options().tone_map == ToneMap::Zscale)
                .then_some(plan.options().tone_map_peak_nits),
            tone_map_peak_source: (plan.options().tone_map == ToneMap::Zscale)
                .then_some(plan.options().tone_map_peak_source.name()),
            tone_mapped: plan.tone_maps_to_sdr(),
            encoder_label: Mutex::new(encoder.label()),
            started_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
            failed: Arc::new(AtomicBool::new(false)),
            failure: std::sync::Mutex::new(None),
            playlist_published: AtomicBool::new(false),
            high_segment: Arc::new(AtomicI64::new(-1)),
            compatibility_attempt: Arc::new(std::sync::Mutex::new(0)),
            fetched_end_ms: Arc::new(AtomicI64::new(0)),
            segments: Mutex::new(SegmentIndex::default()),
            ahead_bytes: AtomicI64::new(0),
            live_bytes: Arc::new(AtomicI64::new(0)),
            scratch: Some(scratch_reservation.bound_to(&session_id, 0)),
            retired_release: Arc::new(RetiredRelease::new()),
            scratch_envelope,
            upload: Some(upload),
            retention_garbage_bytes: Arc::new(AtomicI64::new(0)),
            retention_cleanup_queue: Arc::new(std::sync::Mutex::new(Vec::new())),
            retention_cleanup_active: Arc::new(AtomicBool::new(false)),
            progress: Arc::clone(&progress),
            class: std::sync::Mutex::new(work.class(if encoder == Encoder::Software {
                crate::admission::SOFTWARE
            } else {
                encoder.label()
            })),
            hw_slot: std::sync::Mutex::new(hw_slot),
            sw_permit: std::sync::Mutex::new(sw_permit),
            sw_delta_permit: std::sync::Mutex::new(None),
            delivery: Meter::for_method(crate::delivery::Method::Transcode.metric_label()),
            http_waits: HttpWaitLedger::default(),
            readrate: pacing
                .readrate
                .unwrap_or(if pacing.legacy_re { 1.0 } else { 0.0 }),
            suspended: AtomicBool::new(false),
            suspended_at: Mutex::new(None),
            suspend_count: AtomicU64::new(0),
            placed_by: std::sync::OnceLock::new(),
            takeover,
            first_slide_logged: AtomicBool::new(false),
        });
        start_settlement.attach(&session);
        #[cfg(target_os = "linux")]
        session.arm_playback_lane();
        if let Err(reason) = executor_registration.register().await {
            fail_prepublication_transaction(
                &session,
                format!("rolling control actor rejected executor registration: {reason:?}"),
            )
            .await;
            start_settlement.disarm();
            return Err(format!(
                "rolling control actor rejected executor registration: {reason:?}"
            ));
        }
        let executor_retry = retry
            .clone()
            .map(|retry| PrepublicationRetry::Transcode(Box::new(retry)));
        let (executor_activation, manager_publication) = tokio::sync::oneshot::channel();
        spawn_prepublication_executor_owner(
            &session,
            executor_registration,
            manager_publication,
            executor_retry,
            session_id.clone(),
        );
        let generation = match session.control.begin_initial_producer_attempt(policy).await {
            Ok(generation) => generation,
            Err(reason) => {
                fail_prepublication_transaction(
                    &session,
                    format!(
                        "rolling control actor rejected the initial producer policy: {reason:?}"
                    ),
                )
                .await;
                start_settlement.disarm();
                return Err(format!(
                    "rolling control actor rejected the initial producer policy: {reason:?}"
                ));
            }
        };
        if let Some(provenance) = &session.rolling_provenance {
            provenance.bind_initial_attempt(generation);
        }
        session.bind_retry_compatibility_attempt(generation).await;
        if let Some(executable) = &macos_executable {
            if !executable.is_current().await {
                let reason = "macos_processing_implementation_changed: captured encoder changed before launch".to_owned();
                fail_prepublication_transaction(&session, reason.clone()).await;
                start_settlement.disarm();
                return Err(reason);
            }
        }
        let ffmpeg_bin = producer_ffmpeg_bin();
        let program = macos_executable
            .as_ref()
            .map(|executable| executable.path.as_path())
            .or_else(|| {
                session
                    .rolling_provenance
                    .as_ref()
                    .map(|proof| proof.executable_path())
            })
            .unwrap_or(std::path::Path::new(&ffmpeg_bin));
        let processing_env = macos_executable
            .as_ref()
            .map(|executable| executable.processing_child_env())
            .unwrap_or_default();
        let descriptors = |uses_held_file: bool| -> Result<FfmpegDescriptors, String> {
            #[cfg(unix)]
            return Ok(FfmpegDescriptors::from_raw_fds(
                session
                    .rolling_provenance
                    .as_ref()
                    .filter(|_| uses_held_file)
                    .map(|proof| proof.source_fd()),
                None,
                session
                    .subtitle_handle
                    .as_ref()
                    .map(std::os::fd::AsRawFd::as_raw_fd),
                false,
            ));
            #[cfg(windows)]
            return windows_session_descriptors(&session);
        };
        let observer = || {
            FfmpegProgressObserver::rolling(
                Arc::clone(&progress),
                generation,
                session.control.clone(),
            )
        };
        // An HDR10+ title's own messages, carried into each re-encoded
        // picture before segmenting (E-3EDECE2CA6 AC-8).
        let (hdr10plus_writer, hdr10plus_report) = match rolling_split
            .then(|| {
                crate::hdr10plus_rolling::rolling_carriage(
                    &file,
                    &plan,
                    probe_json.as_deref(),
                    start_seconds,
                    program,
                    &self.runtime_cache,
                )
            })
            .flatten()
        {
            Some(carriage) => {
                let (report, carried) = crate::hdr10plus_rolling::report();
                (
                    Some(crate::hdr10plus_rolling::RollingHdr10Plus::Carried(
                        crate::hdr10plus_rolling::RollingCarriedHdr10Plus::new(carriage, report),
                    )),
                    Some(carried),
                )
            }
            None => (None, None),
        };
        let started = if rolling_split {
            session
                .spawn_and_install_prepublication_pipe_child(generation, |source_input| {
                    let source_url = source_input.map(crate::source_input::SourceInput::url);
                    spawn_ffmpeg_pipe_at(
                        program,
                        &crate::source_input::source_args(&args, &file.path, &[3], source_url),
                        crate::process_control::ChildWork::realtime("playback transcode"),
                        encoder.label(),
                        &session_id,
                        observer(),
                        &self.runtime_cache,
                        descriptors(source_input.is_none())?,
                        observation.clone(),
                        &processing_env,
                    )
                })
                .await
                .map(Some)
        } else {
            session
                .spawn_and_install_prepublication_child(generation, |source_input| {
                    spawn_ffmpeg_at_with_env(
                        program,
                        &crate::source_input::source_args(&args, &file.path, &[3], source_input),
                        crate::process_control::ChildWork::realtime("playback transcode"),
                        encoder.label(),
                        &session_id,
                        observer(),
                        &self.runtime_cache,
                        descriptors(source_input.is_none())?,
                        observation.clone(),
                        &processing_env,
                    )
                })
                .await
                .map(|()| None)
        };
        match started {
            Ok(Some(stdout)) => {
                let grants = session.scratch.as_ref().map(|permit| {
                    copyseg::WriteGrants::new(
                        Arc::clone(permit.ledger()),
                        permit.key(),
                        Arc::clone(&self.scratch_cap),
                        scratch_envelope,
                    )
                    .with_starved_signal(Arc::clone(&self.scratch_starved))
                });
                if let Err(reason) = spawn_copy_reader_owner(
                    Arc::clone(&session),
                    stdout,
                    dir.clone(),
                    session_id.clone(),
                    generation,
                    self.build_label,
                    file.clone(),
                    transcode::CopyVideoOptions::new(false, true),
                    grants,
                    #[cfg(target_os = "linux")]
                    None,
                    hdr10plus_writer,
                )
                .await
                {
                    fail_prepublication_transaction(&session, reason.clone()).await;
                    start_settlement.disarm();
                    return Err(reason);
                }
            }
            Ok(None) => {}
            Err(reason) => {
                fail_prepublication_transaction(
                    &session,
                    format!("initial transcode producer could not be installed: {reason}"),
                )
                .await;
                start_settlement.disarm();
                return Err(reason);
            }
        }
        tracing::info!(
            target: "plurxd::transcode",
            session = %session_log_id(&session_id), file_id, target_height, start_seconds,
            encoder = encoder.label(), "started actor-owned prepublication transcode session"
        );
        if let Err(reason) = self
            .register_session(&session_id, Arc::clone(&session), generation)
            .await
        {
            start_settlement.disarm();
            return Err(reason.start_error("rolling session"));
        }
        if executor_activation.send(()).is_err() {
            let reason = "prepublication executor ended before manager publication".to_owned();
            fail_prepublication_transaction(&session, reason.clone()).await;
            start_settlement.disarm();
            return Err(reason);
        }
        let rolling_hls_layout = match self
            .seal_rolling_start_layout(&session_id, &session, replacement_deadline)
            .await
        {
            Ok(layout) => layout,
            Err(reason) => {
                let _ = self
                    .retire_session_until_with_cause(
                        &session_id,
                        &session,
                        replacement_deadline,
                        "rolling_layout_refused",
                    )
                    .await;
                start_settlement.disarm();
                return Err(reason);
            }
        };
        start_settlement.settle();
        self.emit_session_event(
            &session_id,
            &session,
            "session_start",
            SessionEventFields {
                extra: Some(serde_json::json!({ "cache": "miss" }).to_string()),
                ..SessionEventFields::default()
            },
        )
        .await;
        self.record_codec_qualification_session(
            encoder,
            opts.pipeline.output_grade(),
            Some(opts.pipeline),
        );
        // Claimed only once a published segment carries it.
        let hdr10plus_carried = match hdr10plus_report {
            Some(report) => {
                crate::hdr10plus_rolling::register(&session_id, &report, false);
                crate::hdr10plus_rolling::carried_by(
                    report,
                    replacement_deadline
                        .unwrap_or_else(|| tokio::time::Instant::now() + ROLLING_PUBLICATION_HARD),
                )
                .await
            }
            None => false,
        };

        Ok(StartInfo {
            hdr10plus_carried,
            hdr10plus_generated: false,
            vod_copy_layout: None,
            rolling_hls_layout: rolling_hls_layout.clone(),
            processed_dv_profile: None,
            processed_fel: None,
            degraded_processing: None,
            retained_output: None,
            audio_delivery: opts.audio.clone(),
            playlist_url: format!(
                "/api/v1/hls/{session_id}/{}",
                rolling_hls_layout
                    .as_ref()
                    .map_or("index.m3u8", RollingHlsLayout::playlist_filename),
            ),
            session_id,
            duration_ms: file.duration_ms,
            start_seconds,
            media_origin_seconds: start_seconds,
            target_height,
            kind: SessionKind::Transcode {
                height: target_height,
            },
            encoder: encoder.label(),
            grade: opts.pipeline.output_grade(),
            vod: false,
            control_lease_timeout_ms: crate::playback_control::ROLLING_LEASE_TIMEOUT_MS,
        })
    }

    /// Start a **copy-video** HLS session: the source video is repackaged into
    /// HLS (fMP4 segments) untouched, and only the audio is transcoded when the
    /// client can't take it. This is the remux path for players whose `<video>`
    /// won't accept a progressive fragmented MP4 (Safari) but decode HEVC/HDR
    /// natively via HLS — so the original 4K stream is preserved instead of the
    /// error-fallback re-encoding it down to 720p. No hardware/software encoder
    /// ladder (nothing is encoded), just a fail-fast guard.
    #[cfg(test)]
    pub(super) async fn start_copy(
        &self,
        file_id: i64,
        start_seconds: f64,
        audio_override: Option<i64>,
        options: CopySessionOptions,
        user_name: &str,
        playback_id: &str,
    ) -> Result<StartInfo, String> {
        let supersession_user = serde_json::json!(["username", user_name]).to_string();
        // As above: no cluster identity, no budget.
        self.start_copy_with_audio_offset(
            file_id,
            start_seconds,
            audio_override,
            0,
            options,
            user_name,
            &supersession_user,
            None,
            None,
            None,
            playback_id,
            false,
            None,
            None,
            None,
            false,
            false,
            false,
            false,
            None,
            None,
            #[cfg(unix)]
            None,
            #[cfg(target_os = "linux")]
            None,
            #[cfg(target_os = "linux")]
            None,
        )
        .await
    }

    #[cfg(target_os = "linux")]
    pub(super) fn reserve_prepared_native_fel_start(
        &self,
        planning: &plurx_core::store::PlaybackPlanningSnapshot,
        audio: Option<&plurx_core::playback::audio::AudioDelivery>,
        head: Option<Arc<super::manager_native_fel::NativeFelHead>>,
        requires_cra_proof: bool,
    ) -> Option<PreparedNativeFelStart> {
        if !copyseg::supports(planning.file.video_codec.as_deref()) {
            return None;
        }
        let startup_bytes = rolling_startup_bytes(split_copy_bitrate(&planning.file, audio), 1.0);
        let limits = self.ahead_limits_for_start(&planning.settings);
        // Without a prepared head, the split stages beside the ordinary copy
        // within the session's ceiling, which the writer measures as it goes;
        // the 2S figure is only the reservation, clamped to that ceiling.
        let sizing = if head.is_some() {
            prepared_native_fel_sizing(startup_bytes, limits)?
        } else {
            RollingScratchSizing::Startup(startup_bytes.saturating_mul(2))
        };
        let scratch = self.reserve_rolling_scratch_with(sizing, limits).ok()?;
        Some(PreparedNativeFelStart {
            head,
            scratch,
            requires_cra_proof,
        })
    }

    #[allow(clippy::too_many_arguments)] // one stream's worth of knobs
    pub(super) async fn start_copy_with_audio_offset(
        &self,
        file_id: i64,
        start_seconds: f64,
        audio_override: Option<i64>,
        audio_offset_ms: i64,
        options: CopySessionOptions,
        user_name: &str,
        supersession_user: &str,
        recovery: Option<&SessionRecoveryIdentity>,
        replacement_deadline: Option<tokio::time::Instant>,
        takeover: Option<SessionTakeoverStart>,
        playback_id: &str,
        automatic: bool,
        audio_delivery: Option<&plurx_core::playback::audio::AudioDelivery>,
        audio_claim: Option<&plurx_core::playback::audio::AudioClaim>,
        retain_output: Option<bool>,
        source_telemetry: bool,
        allow_native_split: bool,
        allow_basic_split: bool,
        linux_hdr10_in_band: bool,
        expected_layout: Option<&crate::transcode::RollingHlsLayout>,
        plan: Option<&crate::transcode::start_plan::StartPlan>,
        #[cfg(unix)] local_range: Option<super::manager_local_range_start::LocalRangeTransport<'_>>,
        #[cfg(target_os = "linux")] prepared_native_fel: Option<PreparedNativeFelStart>,
        #[cfg(target_os = "linux")] browser_split: Option<BrowserHdr10SplitStart>,
    ) -> Result<StartInfo, String> {
        #[cfg(target_os = "linux")]
        let preference = if browser_split.is_some() {
            CopyStartPreference::BrowserHdr10Split
        } else if prepared_native_fel.is_some() {
            CopyStartPreference::NativeFel
        } else {
            CopyStartPreference::Required
        };
        #[cfg(not(target_os = "linux"))]
        let preference = CopyStartPreference::Required;
        #[cfg(target_os = "linux")]
        let playback_lane = self
            .admissions
            .acquire_protected_playback_lane(
                replacement_deadline
                    .unwrap_or_else(|| {
                        crate::media_pool::create_stage_deadline(crate::admission::QUEUE_WAIT)
                    })
                    .into_std(),
            )
            .await
            .map_err(|reason| {
                if browser_split.is_some() {
                    preference.local_failure(reason.to_owned())
                } else {
                    reason.to_owned()
                }
            })?;
        // One Store read for the file, its probe and its settings (D4), or
        // the create's plan (D3b).
        let RollingStartInputs {
            mut file,
            probe_json: mut stored_probe,
            settings,
            item_title,
            #[cfg(target_os = "linux")]
                generation: planning_generation,
            ..
        } = self.rolling_start_inputs(file_id, None, plan).await?;
        // Only the native Dolby Vision split carries the object render, chosen
        // below once that split is certain. Any other rolling copy (it runs
        // when the VOD path refuses, e.g. while the index is pending) serves a
        // delivery planned as the render as the same claim's answer without
        // that rung, the lossless bed, which transcodes exactly as the render did.
        #[cfg(target_os = "linux")]
        let object_render = audio_delivery.filter(|delivery| delivery.is_object_render());
        let rolling_audio = audio_delivery
            .filter(|delivery| delivery.is_object_render())
            .map(|_| {
                let claim = audio_claim.ok_or("object render planned without an audio claim")?;
                let selected = audio_override
                    .and_then(|index| file.audio_streams.iter().find(|track| track.index == index))
                    .or_else(|| file.audio_streams.first());
                let bed = plurx_core::playback::audio::resolve_program_audio(
                    &file.audio_streams,
                    &file.audio_equivalence,
                    selected,
                    &claim.profile_without_object_render(),
                    claim.muxed_copy_route(),
                    audio_offset_ms,
                );
                if !bed.transcodes() {
                    return Err("the rolling copy has no answer for an object render");
                }
                Ok(bed)
            })
            .transpose()?;
        let audio_delivery = rolling_audio.as_ref().or(audio_delivery);
        #[cfg(target_os = "linux")]
        let resume_video_index = if start_seconds > 0.0 && self.source_identity.is_some() {
            stored_probe.as_deref().and_then(native_copy_video_index)
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let can_split_at_requested_offset = start_seconds == 0.0 || resume_video_index.is_some();
        #[cfg(not(target_os = "linux"))]
        let can_split_at_requested_offset = start_seconds == 0.0;
        let basic_split_requested = allow_basic_split
            && !options.convert_dolby_vision
            && !file.audio_streams.is_empty()
            && audio_offset_ms == 0;
        let native_split_requested = allow_native_split
            && can_split_at_requested_offset
            && audio_offset_ms == 0
            && options.convert_dolby_vision
            && takeover.is_none();
        let split_audio = audio_delivery
            .and_then(|delivery| {
                copyseg::selected_split_audio(delivery, options.convert_dolby_vision)
            })
            .unwrap_or_default();
        #[cfg(target_os = "linux")]
        let requires_cra_proof = prepared_native_fel
            .as_ref()
            .is_some_and(|start| start.requires_cra_proof);
        #[cfg(target_os = "linux")]
        let (warm_head, prepared_scratch) = if let Some(prepared) = prepared_native_fel {
            (prepared.head, Some(prepared.scratch))
        } else if native_split_requested
            && split_audio == copyseg::SplitAudioEncode::Aac
            // The head is AAC, and the render may yet replace this start's bed.
            && object_render.is_none()
            && start_seconds == 0.0
            && recovery.is_some()
        {
            self.note_native_fel_head_target(&file);
            let head = self
                .warm_native_fel_head(&file, planning_generation, stored_probe.as_deref())
                .await;
            (head, None)
        } else {
            (None, None)
        };
        // The viewer's opt-out only stops collection for this playback.
        let collect_retained = retain_output != Some(false);
        // The selected copy owner covers a single muxed layout. A native
        // split request keeps its separate paired startup grant and writer.
        // This exact one-input rolling profile is admitted through the core
        // P→R graph. Once selected, a planning or admission refusal is a
        // refusal of this start; it cannot fall through to the legacy native
        // probe, raw scratch directory, or unregistered FFmpeg spawn.
        #[cfg(target_os = "linux")]
        let selected_core_copy = self.resource_runtime.is_some()
            && !basic_split_requested
            && !native_split_requested
            && expected_layout.is_none()
            && start_seconds == 0.0
            && takeover.is_none()
            && audio_offset_ms == 0
            && copyseg::supports(file.video_codec.as_deref());
        #[cfg(not(target_os = "linux"))]
        let selected_core_copy = false;
        // Same make-before-break rule as the transcode path. A takeover
        // continues an existing incarnation and supersedes nothing.
        if replacement_deadline.is_none() && takeover.is_none() {
            self.reap_superseded_before(None, supersession_user, playback_id)
                .await?;
        }

        #[cfg(target_os = "linux")]
        let selected_planning = if selected_core_copy {
            Some(
                self.collect_selected_copy_planning(
                    &file,
                    stored_probe.as_deref(),
                    audio_override,
                    &options,
                )
                .await?,
            )
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let probe_json = if let Some(report) = selected_planning.as_ref() {
            Some(report.report.document().to_owned())
        } else {
            crate::hevc_census::probe_json_for_copy_from(
                self.store.as_ref(),
                &file,
                stored_probe.take(),
            )
            .await
            .ok()
            .flatten()
        };
        #[cfg(not(target_os = "linux"))]
        let probe_json = crate::hevc_census::probe_json_for_copy_from(
            self.store.as_ref(),
            &file,
            stored_probe.take(),
        )
        .await
        .ok()
        .flatten();
        file.audio_offset_ms = if file.audio_streams.is_empty() {
            0
        } else {
            audio_offset_ms.clamp(-15_000, 15_000)
        };
        #[cfg(windows)]
        let source_handle = bind_windows_session_source(&mut file).await?;
        // Copy-video sessions and transcodes must interpret an omitted audio
        // override identically. `/decision` marks the shared-policy pick as
        // default, so silently falling back to ffmpeg's first stream here can
        // make the player show English while the session carries (for example)
        // an Italian container default. An explicit viewer choice still wins.
        // A copy session burns nothing — only the audio index is read here —
        // but the fact is reported honestly rather than defaulted, so the one
        // predicate cannot be handed a lie at any call site. A copy delivers
        // the source's own grade, which is `Sdr`'s row in
        // `delivered_dynamic_range` for an SDR file and the source grade for
        // an HDR one.
        let copy_delivers_hdr = plurx_core::playback::burn_would_discard_hdr(
            plurx_core::playback::delivered_dynamic_range(
                &file,
                plurx_core::playback::PlaybackMethod::Remux,
                options.preserve_dolby_vision,
                OutputGrade::Sdr,
            ),
            true,
        );
        let audio_index = Self::select_tracks_with_prefs(
            &file,
            audio_override,
            None,
            &Self::lang_prefs_from(&settings),
            copy_delivers_hdr,
        )
        .audio_index;
        // A reusable prepared video prefix was checked against one specific
        // soundtrack. Keep other selections on the cold route.
        #[cfg(target_os = "linux")]
        let (warm_head, prepared_scratch) = match warm_head {
            Some(head) if head.audio_index == audio_index => (Some(head), prepared_scratch),
            None => (None, prepared_scratch),
            Some(_) => (None, None),
        };
        let item_title = item_title.unwrap_or_else(|| "(unknown)".to_owned());
        // Every object this session writes passes a Rust grant boundary
        // before it exists, so it may start small and grow. Sizing covers the
        // *effective* startup gate —
        // the rolling publication clock's runway, not just the copy writer's
        // own 12 s — plus one complete segment, plus the envelope, because a
        // session that cannot reach a published playlist has no client to
        // drain it and nothing to wait for.
        //
        // FFmpeg's own `-f hls` muxer, where this session uses it, is held
        // to the same rule through the upload endpoint bound below.

        // An ffmpeg capability, read from the daemon's own record of which
        // ffmpeg it runs. It used to be read off the CACHE config — which
        // carries a copy of the same string — so a node with no cache
        // configured silently answered "no dovi_rpu" whatever it was running,
        // left the DV configuration in every remux, and had Chrome refuse the
        // stream Safari played fine.
        let have_dovi = self.dv_strippable();
        // The GOP-aware segmenter owns an in-process RPU rewrite, so a fresh
        // HEVC copy can deliver the requested P7 -> P8.1 conversion. Takeover
        // and the legacy muxer cannot, and still narrow to the HDR10 base via
        // `served_copy_options`.
        //
        // `options` is **shadowed** rather than read alongside the served
        // value, because reading the wrong one is the bug this exists to
        // prevent and it shipped once already: the returned `SessionKind` was
        // built from the asked-for options, and that is what the create
        // response's badge is computed from, so a stream this path stripped to
        // HDR10 was badged Dolby Vision. Shadowing makes that unspellable —
        // every later `options.` in this function is the served answer. `asked`
        // survives only to log the difference.
        let asked = options;
        let segmenting = (takeover.is_none() || expected_layout.is_some())
            && copyseg::supports(file.video_codec.as_deref());
        if expected_layout.is_some() && !segmenting {
            return Err("the source cannot reproduce its rolling fMP4 generation".to_owned());
        }
        let options = if segmenting && asked.convert_dolby_vision {
            asked
        } else {
            served_copy_options(&file, asked)
        };
        let served = options;
        let preserve = options.preserve_dolby_vision;
        // Logged whenever EITHER field was given up, not only when a conversion
        // was asked for. `convert && !preserve` is the pair split the other
        // way, and a path that silently discarded a conversion is exactly as
        // worth a line as one that silently discarded a preservation.
        if asked.preserve_dolby_vision != options.preserve_dolby_vision
            || asked.convert_dolby_vision != options.convert_dolby_vision
        {
            tracing::info!(
                target: "plurxd::transcode",
                file_id,
                asked_preserve = asked.preserve_dolby_vision,
                asked_convert = asked.convert_dolby_vision,
                dual_layer = plurx_core::playback::dolby_vision_is_dual_layer(&file),
                dual_layer_as_copied = asked.dual_layer_as_copied,
                served_preserve = preserve,
                "this copy cannot convert Dolby Vision, so it serves the source's base \
                 layer rather than a stream that names a profile it did not produce"
            );
        }
        let video_options = rolling_copy_video_options(
            &file,
            probe_json.as_deref(),
            have_dovi,
            preserve,
            options.convert_dolby_vision,
        );
        // Generated HDR10+ for a stripped copy on a display with no known
        // peak, from the title's current scan. Its picture clock needs a
        // timestamped container: `-copyts` passes a transport stream's
        // timestamp jumps through to the copy.
        // The picture clock that times it runs only on Linux: elsewhere no
        // writer is built, and the copy keeps its retained output.
        let hdr10plus_generation = if options.hdr10plus_generated
            && cfg!(target_os = "linux")
            && segmenting
            && !video_options.preserves_dolby_vision()
            && crate::hdr10plus_copy_serving::eligible(&file)
            && matches!(
                file.container.as_deref(),
                Some("mkv" | "mp4" | "m4v" | "mov")
            ) {
            match crate::hdr10plus_copy_serving::current(self.store.as_ref(), &file).await {
                Ok(generation) => generation,
                Err(error) => {
                    tracing::warn!(target: "plurxd::hdr10plus", file_id, %error,
                        "reading the generated HDR10+ scan for a rolling copy");
                    None
                }
            }
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let hdr10plus_video_index = hdr10plus_generation
            .as_ref()
            .and(probe_json.as_deref())
            .and_then(native_copy_video_index);
        let (hdr10plus_writer, hdr10plus_report) = match hdr10plus_generation {
            Some(generation) => {
                let (report, carried) = crate::hdr10plus_rolling::report();
                (
                    Some(crate::hdr10plus_rolling::RollingHdr10Plus::Generated(
                        crate::hdr10plus_rolling::RollingGeneratedHdr10Plus::new(
                            generation, report,
                        ),
                    )),
                    Some(carried),
                )
            }
            None => (None, None),
        };
        if video_options.promotes_parameter_sets() && takeover.is_some() && !segmenting {
            return Err(
                "this HEVC source requires GOP-aware init promotion and cannot use the legacy takeover muxer"
                    .to_owned(),
            );
        }
        let limits = self.ahead_limits_for_start(&settings);
        #[cfg(target_os = "linux")]
        let copy_bitrate = split_copy_bitrate(
            &file,
            object_render.filter(|_| {
                options.convert_dolby_vision
                    && (native_split_requested || expected_layout.is_some())
            }),
        );
        #[cfg(not(target_os = "linux"))]
        let copy_bitrate = copy_bitrate(&file);
        let startup_bytes = rolling_startup_bytes(copy_bitrate, 1.0);
        // Keep the original mux and both role objects alive through their
        // ordinary grace. The reservation asks for startup for both copies,
        // clamped to the session's ceiling; when the estimate alone reaches
        // that ceiling nothing extra is reserved, and the writer measures
        // whether both copies of the served window fit beside what the
        // ordinary copy still needs.
        let ordinary_sizing = RollingScratchSizing::Startup(startup_bytes);
        let split_eligible = segmenting
            && (native_split_requested || basic_split_requested || expected_layout.is_some());
        #[cfg(target_os = "linux")]
        let split_reservation = prepared_scratch.filter(|_| split_eligible).or_else(|| {
            // A warm head is staged whole beside both copies: it needs the
            // full 3S grant, not one clamped to the ceiling.
            warm_head
                .as_ref()
                .filter(|_| split_eligible)
                .and_then(|_| prepared_native_fel_sizing(startup_bytes, limits))
                .and_then(|sizing| self.reserve_rolling_scratch_with(sizing, limits).ok())
        });
        #[cfg(target_os = "linux")]
        let warm_head = warm_head.filter(|_| split_reservation.is_some());
        #[cfg(not(target_os = "linux"))]
        let split_reservation = None;
        let split_reservation = split_reservation.or_else(|| {
            split_eligible
                .then(|| self.reserve_rolling_scratch_with(ordinary_sizing, limits))
                .and_then(Result::ok)
        });
        let native_split = split_reservation.is_some();
        #[cfg(target_os = "linux")]
        if browser_split.is_some()
            && (!native_split || (start_seconds > 0.0 && resume_video_index.is_none()))
        {
            return Err(vod_refusal_error(
                BROWSER_HDR10_SPLIT_UNAVAILABLE,
                "the rolling start could not reserve split output or identify the Resume picture track",
            ));
        }
        #[cfg(target_os = "linux")]
        let render_opening =
            if object_render.is_some() && native_split && options.convert_dolby_vision {
                // An issued rolling recipe names the render only when its media
                // carries it, muxed or split, so a takeover reproduces it.
                let maximum = crate::m7_copy::MEDIA_ORIGIN_PROBE_TIMEOUT;
                super::manager_object_render_opening::measure(
                    &file,
                    start_seconds,
                    probe_json.as_deref(),
                    replacement_deadline.map_or(maximum, |deadline| {
                        crate::media_pool::advisory_share(deadline, maximum)
                            .saturating_duration_since(tokio::time::Instant::now())
                    }),
                )
                .await
                .inspect_err(|error| {
                    tracing::info!(
                        target: "plurxd::transcode",
                        file_id,
                        start_seconds,
                        %error,
                        "native FEL splice cannot place the object render"
                    );
                })
                .ok()
            } else {
                None
            };
        // The indexed route carries the render, so a start that only prefers
        // this one leaves it there instead of playing the bed.
        #[cfg(target_os = "linux")]
        if object_render.is_some()
            && render_opening.is_none()
            && matches!(preference, CopyStartPreference::NativeFel)
        {
            return Err(preference
                .local_failure("the native FEL splice could not carry the object render".into()));
        }
        #[cfg(target_os = "linux")]
        if object_render.is_some() && render_opening.is_none() && expected_layout.is_some() {
            return Err("the issued object render could not be placed again".to_owned());
        }
        #[cfg(target_os = "linux")]
        let (audio_delivery, split_audio) = match object_render.filter(|_| render_opening.is_some())
        {
            Some(render) => (
                Some(render),
                copyseg::selected_split_audio(render, true).unwrap_or_default(),
            ),
            None => (audio_delivery, split_audio),
        };
        if expected_layout.is_some() && !native_split {
            return Err("could not reserve scratch to reproduce the rolling generation".to_owned());
        }
        if options.convert_dolby_vision && !native_split {
            let reason = if !allow_native_split {
                "not_allowed_for_request"
            } else if !can_split_at_requested_offset {
                "offset_without_video_index"
            } else if audio_offset_ms != 0 {
                "audio_offset"
            } else if takeover.is_some() {
                "takeover"
            } else if !segmenting {
                "not_segmenting"
            } else {
                "split_scratch_reservation_refused"
            };
            tracing::info!(
                target: "plurxd::transcode",
                file_id,
                start_seconds,
                reason,
                "native HLS split not reserved; the copy keeps the ordinary mux"
            );
        }
        // Only a split with a grant needs a fresh inventory. Keep ordinary
        // retained output eligible when its extra scratch reservation fails.
        // A copy carrying generated HDR10+ is never retained: its recipe
        // names no HDR10+, so a later known-peak viewer would replay it.
        let retained_budget = if native_split || hdr10plus_writer.is_some() {
            None
        } else {
            Self::rolling_retained_budget_from(&settings)
        };
        let pacing = Self::pacing_from_settings(&settings, true).await;
        let source_burst_secs = Self::source_burst_from_settings(&settings);
        let retained_resume = !selected_core_copy
            && start_seconds > 0.0
            && file
                .duration_ms
                .is_some_and(|duration| start_seconds * 1_000.0 < duration as f64)
            && replacement_deadline.is_none()
            && self.vod.has_rolling_output_for_file(file_id);
        #[cfg(target_os = "linux")]
        let may_attach_retained = browser_split.is_none();
        #[cfg(not(target_os = "linux"))]
        let may_attach_retained = true;
        let retained_provenance = if !selected_core_copy
            && (start_seconds == 0.0 || retained_resume)
            && takeover.is_none()
            && retained_budget.is_some()
        {
            // Completed retained output is always produced at zero. Reconstruct
            // that recipe for lookup even when the new viewer will seek into it.
            let canonical_args = if segmenting {
                transcode::rolling_copy_pipe_args(
                    &file,
                    0.0,
                    audio_index,
                    options.transcode_audio,
                    pacing,
                    video_options,
                    audio_delivery,
                )
            } else {
                transcode::hls_copy_args_with_audio_delivery(
                    &file,
                    0.0,
                    audio_index,
                    options.transcode_audio,
                    pacing,
                    video_options,
                    0,
                    "init.mp4",
                    "retained-output",
                    audio_delivery,
                )
            };
            let mut logical = serde_json::json!({
                "file": &file,
                "kind": SessionKind::Copy {
                    aac: options.transcode_audio,
                    preserve_dolby_vision: options.preserve_dolby_vision,
                    convert_dolby_vision: options.convert_dolby_vision,
                    dual_layer_as_copied: options.dual_layer_as_copied,
                },
                "audio_index": audio_index,
                "audio": audio_delivery,
                "args": canonical_args,
            });
            // This transform runs after FFmpeg, so its version is not in argv.
            // Keep completed rolling output from aliasing the old retaining bytes.
            if segmenting
                && video_options.retains_hevc_parameter_sets()
                && transcode::hevc_copy_tag_for_source(
                    &file,
                    video_options.preserves_dolby_vision(),
                ) == "dvh1"
            {
                logical["copyseg_dvh1_guard"] = serde_json::json!(1);
            }
            // The same for the sets it writes into bare keyframes.
            if segmenting && video_options.retains_hevc_parameter_sets() {
                logical["copyseg_entry_sets"] = serde_json::json!([
                    plurx_core::hevc_configuration::ENTRY_SETS_REVISION,
                    u32::from(video_options.hevc_parameter_sets_vary()),
                ]);
            }
            let logical = serde_json::to_vec(&logical).ok();
            match logical {
                Some(logical) => {
                    crate::rolling_provenance::RollingProduction::capture(
                        &file,
                        &logical,
                        file.audio_offset_ms != 0
                            && !file.audio_streams.is_empty()
                            && audio_delivery
                                .map_or(!options.transcode_audio, |audio| !audio.transcodes()),
                        &if segmenting {
                            ffmpeg_bin()
                        } else {
                            producer_ffmpeg_bin()
                        },
                    )
                    .await
                }
                None => None,
            }
        } else {
            None
        };
        // A cold resume cannot collect a complete zero-origin artifact.
        let rolling_provenance = retained_provenance
            .as_ref()
            .filter(|_| start_seconds == 0.0)
            .cloned();
        let mut execution_file = (!selected_core_copy).then(|| file.clone());
        if let (Some(execution_file), Some(provenance)) =
            (execution_file.as_mut(), rolling_provenance.as_ref())
        {
            execution_file.path = provenance.input_path();
        }
        let legacy_args = |output: &str| match takeover.as_ref() {
            Some(takeover) => transcode::hls_copy_args_with_audio_delivery(
                execution_file
                    .as_ref()
                    .expect("legacy copy has its execution source"),
                start_seconds,
                audio_index,
                options.transcode_audio,
                pacing,
                video_options,
                takeover.media_sequence,
                &init_object_name(Some(takeover.owner_epoch)),
                output,
                audio_delivery,
            ),
            None => transcode::hls_copy_args_with_audio_delivery(
                execution_file
                    .as_ref()
                    .expect("legacy copy has its execution source"),
                start_seconds,
                audio_index,
                options.transcode_audio,
                pacing,
                video_options,
                0,
                "init.mp4",
                output,
                audio_delivery,
            ),
        };
        // Take over the cutting when the source is one whose keyframes can be
        // read (docs/streaming/SEGMENTER-PLAN.md). ffmpeg then writes one continuous
        // fragmented stream down a pipe and `copyseg` decides where the
        // segments end — in front of a keyframe no player will discard a
        // leading picture at. A structural Unsupported result may ask the
        // actor for the one frozen legacy retry; the reader never performs the
        // replacement itself.

        // `served`, not `options`, from here on: the playlist must advertise
        // the HDR10 base this path serves and the session record must not
        // claim a conversion that did not happen.
        let (hls_codecs, hls_supplemental_codecs) =
            copied_hls_codecs(&file, audio_index, served, probe_json.as_deref());
        let hls_codecs = audio_delivery_hls_codecs(hls_codecs, audio_delivery);
        let copy_kind = SessionKind::Copy {
            aac: served.transcode_audio,
            preserve_dolby_vision: served.preserve_dolby_vision,
            convert_dolby_vision: served.convert_dolby_vision,
            dual_layer_as_copied: served.dual_layer_as_copied,
        };
        let mut context = HlsContext {
            codec_facts: Some(FrozenHlsCodecFacts::audio(
                audio_delivery,
                !file.audio_streams.is_empty(),
                served.transcode_audio,
            )),
            bandwidth: plurxd_media::hls_codecs::object_render_bandwidth(&file, audio_delivery),
            file_id,
            start_seconds,
            media_origin_seconds: 0.0,
            film_zero_seconds: 0,
            codecs: hls_codecs.clone(),
            supplemental_codecs: hls_supplemental_codecs.clone(),
            frame_rate: frozen_video_frame_rate(probe_json.as_deref()),
        };
        if let Some(production) = retained_provenance.as_ref().filter(|_| may_attach_retained) {
            // Retained output was made from the start of the film, wherever
            // this viewer joins it.
            context.film_zero_seconds = segmenting
                .then(|| transcode::rolling_copy_film_zero_seconds(&file, 0.0))
                .flatten()
                .unwrap_or(0);
            if let Some(attached) = self
                .attach_rolling_retained(
                    production,
                    FrozenHlsPresentation::new(file.clone(), context.clone(), &copy_kind),
                    copy_kind,
                    None,
                    audio_delivery.cloned(),
                    OutputGrade::Sdr,
                    file.height.unwrap_or(0),
                    user_name,
                    supersession_user,
                    playback_id,
                    &item_title,
                    automatic,
                )
                .await
            {
                return Ok(attached);
            }
        }
        drop(retained_provenance);
        // On Linux a zero-origin muxed copy selected by the adaptive
        // runtime owns its original planning and producer admission. The
        // local range uses its own copy-memory and source custody and is
        // eligible only outside that selected role.
        #[cfg(unix)]
        if segmenting
            && !native_split
            && preference.permits_local_range(selected_core_copy)
            && hdr10plus_writer.is_none()
            && expected_layout.is_none()
            && audio_offset_ms == 0
            && retain_output != Some(true)
            && replacement_deadline.is_none()
            && takeover.is_none()
        {
            if let (Some(local_range), Some(recovery)) = (local_range, recovery) {
                let recipe = crate::copy_analysis::CopyRecipe {
                    video: video_options,
                    audio_index,
                    transcode_audio: served.transcode_audio,
                    audio_delivery: audio_delivery.cloned(),
                };
                let start = super::manager_local_range_start::LocalRollingStart {
                    file: &file,
                    context: context.clone(),
                    recipe,
                    kind: copy_kind,
                    owner: SessionOwner {
                        user_name,
                        supersession_user,
                        playback_id,
                        automatic,
                    },
                    recovery,
                    transport: local_range.transport,
                    item_title: &item_title,
                };
                if let Some(attached) = self.try_attach_local_rolling_range(start).await? {
                    return Ok(attached);
                }
            }
        }
        #[cfg(target_os = "linux")]
        let resumed_split = native_split
            && options.convert_dolby_vision
            && start_seconds > 0.0
            && !matches!(expected_layout, Some(RollingHlsLayout::FragmentedMuxedV1));
        #[cfg(target_os = "linux")]
        let witness_hdr10_resume = native_split
            && basic_split_requested
            && !options.preserve_dolby_vision
            && file.dolby_vision.profile == Some(7)
            && file.dolby_vision.el_present == Some(true)
            && hdr10plus_video_index.is_none();
        #[cfg(target_os = "linux")]
        let native_cra_resume = if resumed_split
            && allow_native_split
            && expected_layout.is_none()
            && takeover.is_none()
        {
            let mut proof = None;
            if let Some(video_index) = resume_video_index {
                let args = transcode::copy_pipe_args_with_picture_clock(
                    &file,
                    start_seconds,
                    audio_index,
                    options.transcode_audio,
                    pacing,
                    video_options,
                    audio_delivery,
                    "pipe:7",
                    std::num::NonZeroUsize::new(crate::copyseg::COPY_PICTURE_LIMIT)
                        .expect("nonzero picture cap"),
                )
                .and_then(|mut args| {
                    if let Some(opening) = render_opening {
                        transcode::place_object_render(
                            &mut args,
                            opening.first_sample(true, true),
                        )?;
                    }
                    Ok(args)
                });
                if let Ok(args) = args {
                    let render = render_opening.map(|opening| {
                        super::manager_native_cra_resume::ResumeObjectRender {
                            audio_index: audio_delivery
                                .and_then(|audio| audio.delivered_index(audio_index))
                                .unwrap_or(0),
                            start_seconds: opening.start_seconds(true),
                        }
                    });
                    let maximum = Duration::from_secs(6);
                    let stage = crate::media_pool::create_stage_deadline(maximum);
                    let deadline = replacement_deadline.map_or(stage, |deadline| {
                        stage.min(crate::media_pool::advisory_share(deadline, maximum))
                    });
                    let requested_us = (start_seconds * 1_000_000.0).round() as u64;
                    match self
                        .probe_native_cra_resume(
                            &file,
                            video_index,
                            requested_us,
                            &args,
                            render,
                            deadline,
                        )
                        .await
                    {
                        Ok(resume) => proof = Some(resume),
                        Err(error) => {
                            tracing::debug!(target: "plurxd::transcode", file_id, %error, "native CRA Resume preflight did not qualify")
                        }
                    }
                }
            }
            proof
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let proved_cra_origin =
            native_cra_media_origin(native_cra_resume.as_ref(), requires_cra_proof)?;
        #[cfg(target_os = "linux")]
        let normalize_cra_prefix = native_cra_resume.is_some();
        #[cfg(not(target_os = "linux"))]
        let proved_cra_origin: Option<f64> = None;
        // Split renditions and `-copyts` picture clocks are cut from the rebased
        // mux, and FFmpeg's own HLS muxer writes it.
        #[cfg(target_os = "linux")]
        let picture_clocked = hdr10plus_video_index.is_some();
        #[cfg(not(target_os = "linux"))]
        let picture_clocked = false;
        let rolling_mux = segmenting && !native_split && !picture_clocked;
        let keeps_track_starts = rolling_mux
            && transcode::rolling_copy_keeps_track_starts(&file, start_seconds, audio_delivery);
        // A takeover continues media that another owner's clock already started.
        let film_zero_seconds = (rolling_mux && takeover.is_none())
            .then(|| transcode::rolling_copy_film_zero_seconds(&file, start_seconds))
            .flatten();
        // Freeze the achieved media origin before actor admission. The actor,
        // retry recipe, and response contract must describe one immutable
        // presentation even if the start future is later cancelled.
        #[cfg(target_os = "linux")]
        let without_sound = render_opening.map(|_| plurx_core::playback::audio::AudioDelivery {
            action: plurx_core::playback::audio::AudioAction::None,
            downmix: None,
            reason: String::new(),
            source_index: None,
        });
        // The render starts on the first picture, so that picture is the origin.
        #[cfg(target_os = "linux")]
        let origin_audio = without_sound.as_ref().or(audio_delivery);
        #[cfg(not(target_os = "linux"))]
        let origin_audio = audio_delivery;
        let origin = if let Some(origin) = proved_cra_origin {
            MediaOrigin::exact(origin)
        } else if selected_core_copy {
            // The only selected seek is exactly zero. The keyframe probe's
            // source-backed implementation returns zero without native entry.
            MediaOrigin::exact(0.0)
        } else {
            probe_media_origin(CopyOriginRequest {
                file: &file,
                start_seconds,
                audio_index,
                transcode_audio: options.transcode_audio,
                audio: origin_audio,
                keeps_track_starts,
            })
            .await
        };
        let media_origin_seconds = origin.seconds;
        // Cues are cut against the media's clock, not the player's.
        context.media_origin_seconds = origin.media_zero;
        context.film_zero_seconds = film_zero_seconds.unwrap_or(0);
        let frozen_presentation = FrozenHlsPresentation::new(file.clone(), context, &copy_kind);
        let presentation_contract_fingerprint = frozen_presentation.contract_fingerprint.clone();
        // Release the planning settings before selected copy charges R.
        drop(settings);
        let scratch_reservation = if selected_core_copy {
            None
        } else {
            Some(match split_reservation {
                Some(reservation) => reservation,
                None => self
                    .reserve_rolling_scratch_with(ordinary_sizing, limits)
                    .map_err(|reason| preference.local_failure(reason))?,
            })
        };
        let scratch_factor = if native_split { 2 } else { 1 };
        #[cfg(target_os = "linux")]
        let scratch_factor = scratch_factor + i64::from(warm_head.is_some());
        let scratch_envelope =
            rolling_scratch_envelope(copy_bitrate, 1.0).saturating_mul(scratch_factor);
        let session_id = takeover
            .as_ref()
            .map(|takeover| takeover.provisional_session_id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        #[cfg(target_os = "linux")]
        let selected_owner = if let Some(mut planning) = selected_planning {
            let runtime = self
                .resource_runtime
                .as_ref()
                .ok_or("selected rolling copy runtime disappeared")?;
            let accounting = runtime
                .accounting()
                .map_err(|error| format!("reading selected copy capacity: {error:?}"))?;
            let rendition_id = format!("copy-{session_id}");
            let path_capacity = runtime
                .copy_vod_application_path_capacity(&rendition_id)
                .map_err(|error| format!("sizing selected copy session path: {error}"))?;
            let selected_session_metadata_bytes = frozen_presentation
                .requested_heap_bytes()
                .and_then(|n| n.checked_add(path_capacity))
                .and_then(|n| n.checked_add(item_title.capacity()))
                .and_then(|n| n.checked_add(user_name.len()))
                .and_then(|n| n.checked_add(supersession_user.len()))
                .and_then(|n| n.checked_add(playback_id.len()))
                // The speaker pin bound after start (`SessionRequest::
                // speaker_atmos_source`), reserved at its maximum.
                .and_then(|n| n.checked_add(crate::transcode::SPEAKER_ATMOS_SOURCE_MAX_BYTES))
                .and_then(|n| {
                    n.checked_add(audio_delivery.map_or(
                        Some(0),
                        plurx_core::playback::audio::AudioDelivery::requested_heap_bytes,
                    )?)
                })
                .and_then(|n| {
                    n.checked_add(
                        recovery.map_or(Some(0), SessionRecoveryIdentity::requested_heap_bytes)?,
                    )
                })
                .ok_or("selected copy session metadata bound overflows")?;
            // Four original UUID selectors can coexist across manager,
            // observer, retired map and original grace owner.
            let application_metadata_bytes = selected_session_metadata_bytes
                // The local start path and the Session-attached guard
                // created below retain the second and third daemon paths.
                // The core owner's directory Arc is charged separately.
                .checked_add(
                    path_capacity
                        .checked_mul(2)
                        .ok_or("selected copy application path overlap overflows")?,
                )
                .and_then(|n| n.checked_add(session_id.capacity().checked_mul(4)?))
                .ok_or("selected copy application metadata bound overflows")?;
            let request = selected_copy_request(
                runtime,
                &planning,
                &file,
                rendition_id,
                video_options,
                audio_index,
                options.transcode_audio,
                pacing,
                audio_delivery,
                self.runtime_cache.clone(),
                application_metadata_bytes,
                accounting.limit_epoch,
                accounting.capacity,
            )?;
            let client_partition_bytes = usize::try_from(request.output.client_state_bytes)
                .map_err(|_| "selected copy client partition overflows")?;
            let app_bytes = usize::try_from(request.application_owner_bytes)
                .map_err(|_| "selected copy application charge overflows")?;
            let deadline = std::time::Instant::now() + Duration::from_secs(90);
            let quota_path = runtime
                .copy_vod_output_path(&request.rendition_id)
                .map_err(|error| format!("projecting selected copy quota path: {error}"))?;
            let quota = tokio::time::timeout_at(
                deadline.into(),
                crate::playback_cache::reserve_finite(
                    &quota_path,
                    request.output.reserved_storage_bytes,
                ),
            )
            .await
            .map_err(|_| "selected copy operator quota deadline expired")?
            .map_err(|error| format!("reserving selected copy operator quota: {error}"))?;
            // All JSON interpretation, command construction and hard-vector
            // sizing above occur while the actual P owner remains charged.
            // P native closure is the last step before the distinct R admit.
            drop(probe_json);
            drop(stored_probe);
            planning
                .owner
                .finish_native(deadline)
                .await
                .map_err(|error| format!("closing selected copy planning native work: {error}"))?;
            let mut cleanup = planning.owner.into_cleanup();
            drop(planning.report);
            drop(planning.application);
            cleanup
                .finish_retirement(deadline)
                .await
                .map_err(|error| format!("settling selected copy planning metadata: {error}"))?;
            // P/native/journal and quota waits consume the earlier capacity
            // observation. Reobserve before R; keep the finalized resource
            // demand and allocation epoch unchanged: changed policy, lower
            // capacity or Unknown evidence still refuses it.
            runtime
                .refresh_admission_capacity(deadline)
                .await
                .map_err(|error| format!("observing final selected copy admission: {error:?}"))?;
            // Error cleanup may await after R. Convert the SAME grant before
            // polling this constructor; generic errors/default Drop hold it.
            let quota = crate::playback_cache::FiniteCacheReservation::enter(quota);
            let owner = match runtime.prepare_copy_vod(request, deadline).await {
                Ok(owner) => owner,
                Err(error) => {
                    if error.definitely_before_reservation() {
                        quota.known_closed();
                    }
                    return Err(rolling_admission_error(
                        runtime,
                        "admitting selected rolling copy",
                        error.admission_refusal(),
                        error.definitely_before_reservation(),
                        &error,
                    ));
                }
            };
            if owner.directory_path() != quota_path {
                return Err("selected copy output differs from its original quota path".into());
            }
            let app = owner
                .take_application_lease(app_bytes)
                .map_err(|error| format!("retaining selected copy application owner: {error}"))?;
            // Slice the already charged client partition; no new allowance.
            let owner_bytes = crate::playback_control::RollingActorAccounting::owner_bytes()
                .ok_or("selected copy actor budget layout overflows")?;
            let client_limit = client_partition_bytes
                .checked_sub(owner_bytes)
                .ok_or("selected copy actor budget exceeds client partition")?;
            // queue_copy_vod already retained this SAME preparation before
            // returning owner. Cancellation drops owner, setting its original
            // cleanup repair request; ordinary maintain_failed_copy_admissions
            // selects that book entry through retained_preparations(). No
            // detached registration race or lost local selector is introduced.
            let output = owner.output();
            let (metadata, client) = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                output.reserve_metadata_partitions(owner_bytes, client_limit),
            )
            .await
            .map_err(|_| "selected copy client partition deadline expired")?
            .map_err(|error| format!("reserving selected copy client ownership: {error}"))?;
            drop(output);
            let accounting = crate::playback_control::RollingActorAccounting::new(metadata, client)
                .map_err(|_| "reserving initial selected copy actor payload")?;
            Some((
                owner,
                (app, accounting),
                selected_session_metadata_bytes,
                quota,
            ))
        } else {
            None
        };
        let dir = {
            #[cfg(target_os = "linux")]
            if let Some((owner, _, _, _)) = selected_owner.as_ref() {
                owner.directory_path().to_owned()
            } else {
                self.work_dir.join(format!("w-{}", uuid::Uuid::new_v4()))
            }
            #[cfg(not(target_os = "linux"))]
            {
                self.work_dir.join(format!("w-{}", uuid::Uuid::new_v4()))
            }
        };
        #[cfg(windows)]
        let dir = std::path::absolute(dir)
            .map_err(|error| format!("resolving Windows session directory: {error}"))?;
        let mut start_settlement =
            (!selected_core_copy).then(|| PrepublicationStartSettlement::new(dir.clone()));
        if !selected_core_copy {
            tokio::fs::create_dir_all(&dir).await.map_err(|error| {
                preference.local_failure(format!("creating session dir: {error}"))
            })?;
        }
        #[cfg(windows)]
        let output_handle = plurx_core::fs_secure::SecureDirectory::open(&dir)
            .await
            .map_err(|error| format!("holding Windows session directory: {error}"))?;
        // FFmpeg's own HLS muxer -- the legacy writer, a takeover, and the
        // legacy retry a segmenter session keeps in reserve -- uploads
        // through this endpoint, so its objects are granted before they land
        // exactly as the segmenter's are. Lane 0 is the initial attempt and
        // lane 1 the retry.
        let upload = if let Some(reservation) = scratch_reservation.as_ref() {
            let bind_upload = || {
                #[cfg(all(test, target_os = "linux"))]
                BrowserSplitTestFailure::ScratchUpload.check()?;
                self.bind_scratch_upload(&dir, reservation, scratch_envelope)
            };
            Some(bind_upload().map_err(|reason| preference.local_failure(reason))?)
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let mut picture_clock = None;
        let pipe_args = if keeps_track_starts || film_zero_seconds.is_some() {
            transcode::rolling_copy_pipe_args
        } else {
            transcode::copy_pipe_args_with_audio_delivery
        };
        #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
        let mut initial_args = if selected_core_copy {
            None
        } else if segmenting {
            Some(pipe_args(
                execution_file
                    .as_ref()
                    .ok_or("legacy copy execution source is absent")?,
                start_seconds,
                audio_index,
                options.transcode_audio,
                pacing,
                video_options,
                audio_delivery,
            ))
        } else {
            Some(legacy_args(
                &upload
                    .as_ref()
                    .ok_or("legacy copy upload is absent")?
                    .base_url(0),
            ))
        };
        #[cfg(target_os = "linux")]
        if let (Some(args), Some(opening)) = (initial_args.as_mut(), render_opening) {
            transcode::place_object_render(args, opening.first_sample(false, false))
                .map_err(|error| preference.local_failure(error.to_owned()))?;
        }
        if let Some(initial_args) = initial_args.as_ref() {
            tracing::info!(
                target: "plurxd::transcode",
                session = %session_log_id(&session_id),
                file_id,
                start_seconds,
                mode = if segmenting { "segmenter" } else { "legacy" },
                build = self.build_label,
                "{}",
                ffmpeg_args_log_message("copy-video HLS ffmpeg args", initial_args, &session_id)
            );
        }
        let rolling_collection = if selected_core_copy {
            None
        } else {
            self.begin_rolling_retention(
                rolling_provenance.as_ref(),
                file.duration_ms,
                file.size,
                retained_budget.filter(|_| collect_retained),
                &dir,
                file.id,
                &item_title,
            )
            .await
        };
        if let Some(collection) = &rolling_collection {
            upload
                .as_ref()
                .ok_or("legacy copy upload is absent")?
                .bind_retained(Arc::clone(collection));
        }
        // The legacy muxer has no object render input.
        #[cfg(target_os = "linux")]
        let feeds_render = render_opening.is_some();
        #[cfg(not(target_os = "linux"))]
        let feeds_render = false;
        let retry = if selected_core_copy || proved_cra_origin.is_some() || feeds_render {
            None
        } else {
            let mut args = legacy_args(
                &upload
                    .as_ref()
                    .ok_or("legacy copy upload is absent")?
                    .base_url(1),
            );
            // The retry answers for the same captions.
            if let Some(seconds) = film_zero_seconds {
                transcode::place_hls_film_zero(&mut args, seconds);
            }
            build_prepublication_copy_retry(
                segmenting,
                video_options,
                args,
                &presentation_contract_fingerprint,
                self.runtime_cache.clone(),
            )
        };
        let expected_remaining_ms =
            file.duration_ms
                .filter(|duration_ms| *duration_ms > 0)
                .map(|duration_ms| {
                    duration_ms
                        .saturating_sub((media_origin_seconds * 1_000.0).round() as i64)
                        .max(0)
                });
        let completion_tolerance_ms = (transcode::SEGMENT_SECONDS as i64).saturating_mul(1_000);
        #[cfg(target_os = "linux")]
        let copy_progress_budget = if selected_core_copy {
            CORE_COPY_PROGRESS_STALL
        } else {
            PROGRESS_STALL
        };
        #[cfg(not(target_os = "linux"))]
        let copy_progress_budget = PROGRESS_STALL;
        let policy = if segmenting {
            crate::playback_control::InitialProducerPolicy::copy(
                presentation_contract_fingerprint,
                copy_progress_budget,
                retry.as_ref().map(|retry| retry.actor_recipe.clone()),
            )
        } else {
            crate::playback_control::InitialProducerPolicy::copy_immediate(
                presentation_contract_fingerprint,
                PROGRESS_STALL,
            )
        }
        .with_completion_expectation(expected_remaining_ms, completion_tolerance_ms);
        let progress = Arc::new(Progress::new());
        #[cfg(target_os = "linux")]
        let (selected_core_owner, selected_core_app, selected_metadata_bound, selected_core_quota) =
            match selected_owner {
                Some((owner, app, bound, quota)) => {
                    (Some(owner), Some(app), Some(bound), Some(quota))
                }
                None => (None, None, None, None),
            };
        #[cfg(target_os = "linux")]
        let (control, mut executor_registration) = match selected_core_app {
            Some((application, accounting)) => crate::playback_control::RollingControlHandle::spawn_prepublication_producer_with_application(
                "copy-session-start", application, accounting,
            ),
            None => crate::playback_control::RollingControlHandle::spawn_prepublication_producer(
                "copy-session-start",
            ),
        };
        #[cfg(not(target_os = "linux"))]
        let (control, mut executor_registration) =
            crate::playback_control::RollingControlHandle::spawn_prepublication_producer(
                "copy-session-start",
            );
        let failed = Arc::new(AtomicBool::new(false));
        let session = Arc::new(Session {
            #[cfg(target_os = "linux")]
            playback_lane: std::sync::Mutex::new(Some(playback_lane)),
            // A copy session encodes nothing; `session_delivered_dynamic_range`
            // reads its range off the source and `preserve_dolby_vision`.
            grade: OutputGrade::Sdr,
            backing: RollingBacking::Writer {
                directory: dir.clone(),
            },
            response_incarnation: uuid::Uuid::new_v4(),
            frozen_presentation: Some(frozen_presentation),
            hdr10plus_outcome: std::sync::Mutex::new(None),
            fallback_analysis_interest: std::sync::Mutex::new(None),
            source_request: self.rolling_source_request(
                &file,
                &session_id,
                source_telemetry,
                source_burst_secs,
            ),
            rolling_provenance,
            rolling_collection,
            rolling_artifact: None,
            copy_output_measurement: std::sync::Mutex::new(None),
            copy_reader_task: Mutex::new(CopyReaderTask::default()),
            #[cfg(target_os = "linux")]
            core_copy: Mutex::new(selected_core_owner),
            #[cfg(target_os = "linux")]
            core_copy_close: Mutex::new(None),
            #[cfg(target_os = "linux")]
            core_copy_quota: std::sync::Mutex::new(selected_core_quota),
            #[cfg(target_os = "linux")]
            core_copy_refresh_gate: Mutex::new(()),
            selected_core_copy,
            actor_managed_response_publication: true,
            actor_managed_prepublication_process: true,
            actor_prepublication_producer: Arc::new(AtomicBool::new(true)),
            response_publication_transition: Mutex::new(()),
            first_media_handoff_applied: AtomicBool::new(false),
            first_media_handoff_notify: tokio::sync::Notify::new(),
            prepublication_cleanup_active: AtomicBool::new(false),
            retirement_cleanup_started: AtomicBool::new(false),
            retirement_cleanup_finished: AtomicBool::new(false),
            retirement_settlement: std::sync::Mutex::new(None),
            scratch_cleanup_started: AtomicBool::new(false),
            retirement_context: Some(self.rolling_retirement_context()),
            cache_integrity_cleanup_started: AtomicBool::new(false),
            child: Mutex::new(None),
            child_transition: Mutex::new(()),
            replacing_child: AtomicBool::new(false),
            terminal_response_pending: Arc::new(AtomicBool::new(false)),
            terminal_control: std::sync::Mutex::new(None),
            hooks: crate::seam_hooks::HookSlot::new(&NoopSessionHooks),
            subtitle_handle: None,
            #[cfg(windows)]
            source_handle: Some(source_handle),
            #[cfg(windows)]
            output_handle: Some(output_handle),
            control,
            publication: Mutex::new(RollingPublicationClock::default()),
            native_split: native_split.then(|| {
                let split = crate::copyseg::NativeSplitInventory::with_budget(
                    u64::try_from(ordinary_sizing.grant_bytes(limits)).unwrap_or(0),
                    u64::try_from(RollingScratchSizing::session_ceiling(limits)).unwrap_or(0),
                )
                .with_writer_layout()
                .with_startup_secs(rolling_startup_media_ms(1.0) as f64 / 1_000.0)
                .with_audio_index(
                    audio_delivery
                        .and_then(|audio| audio.source_index)
                        .or(audio_index)
                        .or_else(|| file.audio_streams.first().map(|stream| stream.index)),
                )
                .with_split_audio(split_audio)
                .with_expected_layout(expected_layout.cloned());
                let split = if options.convert_dolby_vision {
                    split
                } else {
                    split
                        .with_unprocessed_projection()
                        .with_hdr10_in_band(linux_hdr10_in_band)
                };
                #[cfg(target_os = "linux")]
                let split = if warm_head.is_some() {
                    split.compare_prepared_head()
                } else {
                    split
                };
                #[cfg(target_os = "linux")]
                let split = if resumed_split {
                    split
                        .require_resume_clock()
                        .with_native_cra_resume(native_cra_resume)
                } else {
                    split
                };
                Arc::new(split)
            }),
            publication_worker_started: AtomicBool::new(false),
            flow_worker_started: AtomicBool::new(false),
            client: std::sync::OnceLock::new(),
            file_id,
            item_id: file.item_id,
            item_title,
            user_name: user_name.to_owned(),
            supersession_user: supersession_user.to_owned(),
            playback_id: playback_id.to_owned(),
            recovery: recovery.cloned(),
            automatic,
            kind: copy_kind,
            audio_delivery: audio_delivery.cloned(),
            source_audio_index: audio_index
                .or_else(|| file.audio_streams.first().map(|stream| stream.index)),
            speaker_atmos_source: std::sync::OnceLock::new(),
            media_origin_exact: origin.exact,
            picture_lead_ms: (origin.lead_seconds * 1_000.0).round() as i64,
            muxer_picture_lead_ms: std::sync::OnceLock::new(),
            method: crate::delivery::Method::HlsCopy,
            start_seconds,
            media_origin_seconds,
            target_height: file.height.unwrap_or(0),
            tone_map_peak_nits: None,
            tone_map_peak_source: None,
            // Copy delivers the source grade untouched.
            tone_mapped: false,
            encoder_label: Mutex::new("copy"),
            started_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
            failed,
            failure: std::sync::Mutex::new(None),
            playlist_published: AtomicBool::new(false),
            high_segment: Arc::new(AtomicI64::new(-1)),
            compatibility_attempt: Arc::new(std::sync::Mutex::new(0)),
            fetched_end_ms: Arc::new(AtomicI64::new(0)),
            segments: Mutex::new(SegmentIndex::default()),
            ahead_bytes: AtomicI64::new(0),
            live_bytes: Arc::new(AtomicI64::new(0)),
            scratch: scratch_reservation.map(|reservation| reservation.bound_to(&session_id, 0)),
            retired_release: Arc::new(RetiredRelease::new()),
            scratch_envelope,
            upload,
            retention_garbage_bytes: Arc::new(AtomicI64::new(0)),
            retention_cleanup_queue: Arc::new(std::sync::Mutex::new(Vec::new())),
            retention_cleanup_active: Arc::new(AtomicBool::new(false)),
            progress: Arc::clone(&progress),
            class: std::sync::Mutex::new(String::new()),
            hw_slot: std::sync::Mutex::new(None),
            sw_permit: std::sync::Mutex::new(None),
            sw_delta_permit: std::sync::Mutex::new(None),
            delivery: Meter::for_method(crate::delivery::Method::HlsCopy.metric_label()),
            http_waits: HttpWaitLedger::default(),
            readrate: pacing
                .readrate
                .unwrap_or(if pacing.legacy_re { 1.0 } else { 0.0 }),
            suspended: AtomicBool::new(false),
            suspended_at: Mutex::new(None),
            suspend_count: AtomicU64::new(0),
            placed_by: std::sync::OnceLock::new(),
            takeover,
            first_slide_logged: AtomicBool::new(false),
        });
        // Selected output is core-owned: construct this existing cancellation
        // owner only with a rich Session attached, so its raw-directory branch
        // is unreachable. It retains the original actor join and core owner
        // before the first awaited actor bind can be cancelled.
        if selected_core_copy {
            start_settlement = Some(PrepublicationStartSettlement::new(dir.clone()));
        }
        start_settlement.attach(&session);
        #[cfg(target_os = "linux")]
        session.arm_playback_lane();
        #[cfg(target_os = "linux")]
        if let Some(bound) = selected_metadata_bound {
            if selected_copy_session_dynamic_bytes(&session).is_none_or(|actual| actual > bound) {
                return Err("selected copy session metadata exceeded its admitted capacity".into());
            }
        }
        if let Err(reason) = session
            .control
            .bind_response_publication_contract(
                session
                    .frozen_presentation
                    .as_ref()
                    .expect("new copy session has a frozen presentation")
                    .contract_fingerprint
                    .clone(),
                Arc::clone(&session.failed),
            )
            .await
        {
            fail_prepublication_transaction(&session,
                format!("rolling control actor rejected copy response-publication failure fencing: {reason:?}"),
            ).await;
            start_settlement.disarm();
            return Err(format!(
                "rolling control actor rejected copy response-publication failure fencing: {reason:?}"
            ));
        }
        if let Err(reason) = executor_registration.register().await {
            fail_prepublication_transaction(
                &session,
                format!("rolling control actor rejected copy executor registration: {reason:?}"),
            )
            .await;
            start_settlement.disarm();
            return Err(format!(
                "rolling control actor rejected copy executor registration: {reason:?}"
            ));
        }
        let (executor_activation, manager_publication) = tokio::sync::oneshot::channel();
        spawn_prepublication_executor_owner(
            &session,
            executor_registration,
            manager_publication,
            retry.clone().map(PrepublicationRetry::Copy),
            session_id.clone(),
        );
        let generation = match session.control.begin_initial_producer_attempt(policy).await {
            Ok(generation) => generation,
            Err(reason) => {
                fail_prepublication_transaction(
                    &session,
                    format!(
                        "rolling control actor rejected the initial copy producer policy: {reason:?}"
                    ),
                )
                .await;
                start_settlement.disarm();
                return Err(format!(
                    "rolling control actor rejected the initial copy producer policy: {reason:?}"
                ));
            }
        };
        if let Some(provenance) = &session.rolling_provenance {
            provenance.bind_initial_attempt(generation);
        }
        session.bind_retry_compatibility_attempt(generation).await;
        let pipe_stdout = if selected_core_copy {
            #[cfg(target_os = "linux")]
            {
                let deadline = std::time::Instant::now() + Duration::from_secs(90);
                let started = {
                    let mut selected = session.core_copy.lock().await;
                    selected
                        .as_mut()
                        .ok_or("selected copy owner was lost before entry")?
                        .start(deadline)
                        .await
                };
                if let Err(error) = started {
                    fail_prepublication_transaction(
                        &session,
                        format!("selected copy root did not start: {error}"),
                    )
                    .await;
                    start_settlement.disarm();
                    // R's journal prepare resolves here, not at admission. The
                    // session's ordinary close still owns its grant and charge.
                    return Err(rolling_journal_error(
                        "selected copy root did not start",
                        error.journal_refusal(),
                        &error,
                    ));
                }
                if let Err(error) = spawn_core_copy_result_owner(
                    Arc::clone(&session),
                    session_id.clone(),
                    generation,
                )
                .await
                {
                    fail_prepublication_transaction(&session, error.clone()).await;
                    start_settlement.disarm();
                    return Err(error);
                }
                None
            }
            #[cfg(not(target_os = "linux"))]
            {
                unreachable!("selected copy requires the Linux owner")
            }
        } else if segmenting {
            match session
                .spawn_and_install_prepublication_pipe_child(generation, |source_input| {
                    let source_url = source_input.map(|input| input.url());
                    let initial_args = initial_args
                        .as_deref()
                        .ok_or("legacy copy arguments are absent")?;
                    #[cfg(target_os = "linux")]
                    let clock_output = resume_video_index
                        .filter(|_| resumed_split || witness_hdr10_resume)
                        .or(hdr10plus_video_index)
                        .and_then(|video_index| {
                            source_input
                                .and_then(|input| input.source_object_version())
                                .and_then(|version| {
                                    let (write, read) =
                                        crate::copyrange::pipes::output_pair().ok()?;
                                    let mut args = transcode::copy_pipe_args_with_picture_clock(
                                        execution_file.as_ref()?,
                                        start_seconds,
                                        audio_index,
                                        options.transcode_audio,
                                        pacing,
                                        video_options,
                                        audio_delivery,
                                        "pipe:7",
                                        std::num::NonZeroUsize::new(
                                            crate::copyseg::COPY_PICTURE_LIMIT,
                                        )
                                        .expect("nonzero picture cap"),
                                    )
                                    .ok()?;
                                    if normalize_cra_prefix {
                                        super::manager_native_cra_resume::normalize_cra_decode_prefix(
                                            &mut args,
                                        )
                                        .ok()?;
                                    }
                                    if let Some(opening) = render_opening {
                                        transcode::place_object_render(
                                            &mut args,
                                            opening.first_sample(normalize_cra_prefix, true),
                                        )
                                        .ok()?;
                                    }
                                    Some((version, video_index, write, read, args))
                                })
                        });
                    #[cfg(target_os = "linux")]
                    let args = clock_output
                        .as_ref()
                        .map_or(initial_args, |(_, _, _, _, args)| args);
                    #[cfg(not(target_os = "linux"))]
                    let args = initial_args;
                    #[cfg(target_os = "linux")]
                    let (render_pcm, render_stage) = render_opening
                        .map(|opening| {
                            use crate::object_render_stage::{start, RenderSource};
                            let source = match source_input {
                                Some(input) => {
                                    input.share_with_object_render();
                                    RenderSource::Url(input.url())
                                }
                                None => RenderSource::Path(&file.path),
                            };
                            start(
                                source,
                                audio_delivery
                                    .and_then(|audio| audio.delivered_index(audio_index))
                                    .unwrap_or(0),
                                opening
                                    .start_seconds(normalize_cra_prefix && clock_output.is_some()),
                                0,
                                &self.runtime_cache,
                            )
                        })
                        .transpose()
                        .map_err(|reason| preference.local_failure(reason))?
                        .unzip();
                    let spawn_pipe = || {
                        #[cfg(all(test, target_os = "linux"))]
                        BrowserSplitTestFailure::ProducerSpawn.check()?;
                        spawn_ffmpeg_pipe_at(
                            session
                                .rolling_provenance
                                .as_ref()
                                .map(|proof| proof.executable_path())
                                .unwrap_or(std::path::Path::new(&ffmpeg_bin())),
                            &crate::source_input::source_args(args, &file.path, &[3], source_url),
                            crate::process_control::ChildWork::realtime("playback transcode"),
                            "copy",
                            &session_id,
                            FfmpegProgressObserver::rolling(
                                Arc::clone(&progress),
                                generation,
                                session.control.clone(),
                            ),
                            &self.runtime_cache,
                            {
                                #[cfg(unix)]
                                let descriptors = FfmpegDescriptors::from_raw_fds(
                                    session
                                        .rolling_provenance
                                        .as_ref()
                                        .map(|proof| proof.source_fd()),
                                    None,
                                    None,
                                    false,
                                );
                                #[cfg(target_os = "linux")]
                                let descriptors = if let Some((_, _, write, _, _)) = &clock_output {
                                    descriptors.with_copy_picture_clock(write)
                                } else {
                                    descriptors
                                };
                                #[cfg(target_os = "linux")]
                                let descriptors = match &render_pcm {
                                    Some(pcm) => descriptors.with_object_render_input(pcm),
                                    None => descriptors,
                                };
                                #[cfg(windows)]
                                let descriptors = windows_session_descriptors(&session)?;
                                descriptors
                            },
                            DiagnosticObservation::copy(&session_id),
                            &[],
                        )
                    };
                    let output = spawn_pipe().map_err(|reason| preference.local_failure(reason))?;
                    #[cfg(target_os = "linux")]
                    let output = (output.0.with_object_render(render_stage), output.1);
                    #[cfg(target_os = "linux")]
                    if let Some((version, video_index, _, read, _)) = clock_output {
                        picture_clock = Some(crate::copyseg::CopyPicturePipe::spawn(
                            version,
                            generation,
                            video_index,
                            read,
                        ));
                    }
                    Ok(output)
                })
                .await
            {
                Ok(stdout) => Some(stdout),
                Err(reason) => {
                    // Only the producer launch itself tagged a local refusal.
                    // Source custody and actor fence failures still propagate.
                    #[cfg(target_os = "linux")]
                    if let Some((attempt, detail)) = browser_split.and_then(|attempt| {
                        vod_refusal(&reason)
                            .filter(|(code, _)| *code == BROWSER_HDR10_SPLIT_UNAVAILABLE)
                            .map(|(_, detail)| (attempt, detail.to_owned()))
                    }) {
                        session.fail(PlaylistError::SessionFailed(detail.clone()));
                        // Success for an unpublished Session removes no
                        // registry entry but still proves physical retirement.
                        return Err(attempt
                            .settle_failure(
                                self,
                                &session_id,
                                &session,
                                start_settlement,
                                false,
                                detail,
                            )
                            .await);
                    }
                    fail_prepublication_transaction(
                        &session,
                        format!("initial copy pipe producer could not be installed: {reason}"),
                    )
                    .await;
                    start_settlement.disarm();
                    return Err(reason);
                }
            }
        } else {
            if let Err(reason) = session
                .spawn_and_install_prepublication_child(generation, |source_input| {
                    spawn_ffmpeg_at(
                        session
                            .rolling_provenance
                            .as_ref()
                            .map(|proof| proof.executable_path())
                            .unwrap_or(std::path::Path::new(&producer_ffmpeg_bin())),
                        &crate::source_input::source_args(
                            initial_args
                                .as_ref()
                                .ok_or("legacy copy arguments are absent")?,
                            &file.path,
                            &[3],
                            source_input,
                        ),
                        crate::process_control::ChildWork::realtime("playback copy HLS"),
                        "copy",
                        &session_id,
                        FfmpegProgressObserver::rolling(
                            Arc::clone(&progress),
                            generation,
                            session.control.clone(),
                        ),
                        &self.runtime_cache,
                        {
                            #[cfg(unix)]
                            let descriptors = FfmpegDescriptors::from_raw_fds(
                                session
                                    .rolling_provenance
                                    .as_ref()
                                    .map(|proof| proof.source_fd()),
                                None,
                                None,
                                false,
                            );
                            #[cfg(windows)]
                            let descriptors = windows_session_descriptors(&session)?;
                            descriptors
                        },
                        DiagnosticObservation::copy(&session_id),
                    )
                })
                .await
            {
                fail_prepublication_transaction(
                    &session,
                    format!("initial direct copy producer could not be installed: {reason}"),
                )
                .await;
                start_settlement.disarm();
                return Err(reason);
            }
            None
        };
        if let Some(stdout) = pipe_stdout {
            // Every object this writer publishes is authorized before it
            // exists. That is what makes the smaller admission above safe: an
            // under-estimated envelope makes the writer wait for the budget
            // rather than overrun it.
            let grants = session.scratch.as_ref().map(|permit| {
                crate::copyseg::WriteGrants::new(
                    Arc::clone(permit.ledger()),
                    permit.key(),
                    Arc::clone(&self.scratch_cap),
                    scratch_envelope,
                )
                .with_starved_signal(Arc::clone(&self.scratch_starved))
            });
            #[cfg(target_os = "linux")]
            if let Some(head) = warm_head {
                head.stage_for_start(
                    Arc::clone(&session),
                    generation,
                    Arc::clone(&self.scratch_cap),
                );
            }
            if let Err(reason) = spawn_copy_reader_owner(
                Arc::clone(&session),
                stdout,
                dir.clone(),
                session_id.clone(),
                generation,
                self.build_label,
                file.clone(),
                video_options,
                grants,
                #[cfg(target_os = "linux")]
                picture_clock,
                hdr10plus_writer,
            )
            .await
            {
                fail_prepublication_transaction(&session, reason.clone()).await;
                start_settlement.disarm();
                return Err(reason);
            }
        }
        tracing::info!(
            target: "plurxd::transcode",
            session = %session_log_id(&session_id),
            file_id,
            start_seconds,
            producer_attempt = generation,
            mode = if segmenting { "segmenter" } else { "legacy" },
            "started actor-owned prepublication copy session"
        );
        if let Err(reason) = self
            .register_session(&session_id, Arc::clone(&session), generation)
            .await
        {
            // Registration rejection owns synchronous/detached retirement;
            // do not race that exact settlement with this start guard.
            start_settlement.disarm();
            return Err(reason.start_error("rolling copy session"));
        }
        if executor_activation.send(()).is_err() {
            let reason = "copy producer executor ended before manager publication".to_owned();
            fail_prepublication_transaction(&session, reason.clone()).await;
            start_settlement.disarm();
            return Err(reason);
        }
        let sealed = self
            .seal_rolling_start_layout(&session_id, &session, replacement_deadline)
            .await;
        #[cfg(target_os = "linux")]
        let sealed = if browser_split.is_some()
            && sealed.is_ok()
            && (!self
                .rolling_supports_hdr10_picture_upgrade(&session_id, false)
                .await
                || !self.rolling_split_has_picture_anchor(&session_id).await)
        {
            Err(
                "the rolling writer could not prove the HDR10 split and its source picture anchor"
                    .into(),
            )
        } else {
            sealed
        };
        let rolling_hls_layout = match sealed {
            Ok(layout) => layout,
            #[cfg(target_os = "linux")]
            Err(reason) if browser_split.is_some() => {
                let attempt = browser_split.expect("preferred browser split");
                return Err(attempt
                    .settle_failure(self, &session_id, &session, start_settlement, true, reason)
                    .await);
            }
            Err(reason) => {
                let retired = self
                    .retire_session_until_with_cause(
                        &session_id,
                        &session,
                        replacement_deadline,
                        "rolling_layout_refused",
                    )
                    .await;
                start_settlement.disarm();
                #[cfg(target_os = "linux")]
                if proved_cra_origin.is_some() {
                    let retired = retired?;
                    if retired.removed
                        && retired.participation == RollingRetirementParticipation::Won
                        && retired.cause.as_ref() == "rolling_layout_refused"
                        && session
                            .native_split
                            .as_ref()
                            .is_some_and(|inventory| inventory.native_cra_refused())
                        && replacement_deadline
                            .is_none_or(|deadline| tokio::time::Instant::now() < deadline)
                    {
                        return Err(preference.refused_resume(render_opening.is_some(), reason));
                    }
                    return Err(reason);
                }
                let _ = retired;
                return Err(preference.local_failure(reason));
            }
        };
        start_settlement.settle();
        self.emit_session_event(
            &session_id,
            &session,
            "session_start",
            SessionEventFields::default(),
        )
        .await;
        // Claimed only once the first fragment carries it: the start never
        // says a stream carries what its writer could not prove.
        let hdr10plus_generated = match hdr10plus_report {
            Some(report) => {
                crate::hdr10plus_rolling::register(&session_id, &report, true);
                crate::hdr10plus_rolling::carried_by(
                    report,
                    replacement_deadline
                        .unwrap_or_else(|| tokio::time::Instant::now() + ROLLING_PUBLICATION_HARD),
                )
                .await
            }
            None => false,
        };

        Ok(StartInfo {
            hdr10plus_carried: hdr10plus_generated,
            hdr10plus_generated,
            vod_copy_layout: None,
            rolling_hls_layout: rolling_hls_layout.clone(),
            processed_dv_profile: None,
            processed_fel: None,
            degraded_processing: None,
            retained_output: None,
            audio_delivery: audio_delivery.cloned(),
            playlist_url: format!(
                "/api/v1/hls/{session_id}/{}",
                rolling_hls_layout
                    .as_ref()
                    .map_or("index.m3u8", RollingHlsLayout::playlist_filename),
            ),
            session_id,
            duration_ms: file.duration_ms,
            start_seconds,
            media_origin_seconds,
            target_height: file.height.unwrap_or(0),
            // `served`, not `options` — for the reason the strip-down above
            // gives. This is the value the create response's
            // `delivered_dynamic_range` is computed from, and it overrides
            // whatever `/decision` said, so `options`' `preserve` would badge
            // a stream this path stripped to HDR10 as Dolby Vision: the
            // session record, the playlist and the badge would disagree about
            // one delivery, and the badge is the one the viewer reads.
            kind: SessionKind::Copy {
                aac: served.transcode_audio,
                preserve_dolby_vision: served.preserve_dolby_vision,
                convert_dolby_vision: served.convert_dolby_vision,
                dual_layer_as_copied: served.dual_layer_as_copied,
            },
            encoder: "copy",
            // A copy session encodes nothing; its dynamic range is the
            // source's, read off `kind`/`preserve_dolby_vision`.
            grade: OutputGrade::Sdr,
            vod: false,
            control_lease_timeout_ms: crate::playback_control::ROLLING_LEASE_TIMEOUT_MS,
        })
    }
}

// The rolling FFmpeg command maps `0:v:0`, which counts attached pictures as
// video. Answer that stream's absolute index only when it is the one picture
// stream in the held plan. An MKV poster attachment *after* the picture (an
// MJPEG `attached_pic`) does not change what `0:v:0` selects, so it must not
// refuse the resume. A cover placed before the picture would make `0:v:0` the
// cover, and a second real video track is ambiguous, so both are still refused.
#[cfg(target_os = "linux")]
pub(super) fn native_copy_video_index(probe: &str) -> Option<u32> {
    let document: serde_json::Value = serde_json::from_str(probe).ok()?;
    let mapped = crate::decode_facts::absolute_video_ordinal(&document, 0)?;
    let mut pictures = document
        .get("streams")?
        .as_array()?
        .iter()
        .filter(|stream| {
            stream.get("codec_type").and_then(serde_json::Value::as_str) == Some("video")
                && stream
                    .get("disposition")
                    .and_then(|value| value.get("attached_pic"))
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0)
                    == 0
        });
    let picture = u32::try_from(pictures.next()?.get("index")?.as_u64()?).ok()?;
    (pictures.next().is_none() && picture == mapped).then_some(picture)
}

fn copy_bitrate(file: &plurx_core::domain::MediaFile) -> Option<f64> {
    file.bitrate
        .filter(|rate| *rate > 0)
        .map(|rate| rate as f64)
}

/// A split copy's rate. The object render is far larger than the TrueHD it
/// replaces; any other soundtrack is inside the container's own rate.
#[cfg(target_os = "linux")]
fn split_copy_bitrate(
    file: &plurx_core::domain::MediaFile,
    audio: Option<&plurx_core::playback::audio::AudioDelivery>,
) -> Option<f64> {
    let render = audio
        .filter(|delivery| delivery.is_object_render())
        .and_then(|delivery| delivery.bitrate_kbps())
        .map_or(0.0, |kbps| f64::from(kbps) * 1_000.0);
    copy_bitrate(file).map(|rate| rate + render)
}

#[cfg(target_os = "linux")]
fn native_split_startup_budget(startup_bytes: i64, limits: AheadLimits) -> i64 {
    RollingScratchSizing::Startup(startup_bytes.saturating_mul(2))
        .grant_bytes(limits)
        .saturating_sub(RollingScratchSizing::Startup(startup_bytes).grant_bytes(limits))
}

#[cfg(target_os = "linux")]
fn prepared_native_fel_sizing(
    startup_bytes: i64,
    limits: AheadLimits,
) -> Option<RollingScratchSizing> {
    let required = startup_bytes.saturating_mul(3);
    let sizing = RollingScratchSizing::Startup(required);
    // An ordinary split can start with a capped grant. A warm start may
    // replace a ready VOD only if its additional objects have the full grant.
    (native_split_startup_budget(startup_bytes, limits) > 0
        && sizing.grant_bytes(limits) >= required)
        .then_some(sizing)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn a_refused_resume_leaves_the_object_render_to_the_indexed_route() {
    let code = |preference: CopyStartPreference, render| {
        let error = preference.refused_resume(render, "refused".to_owned());
        vod_refusal(&error).map(|(code, _)| code.to_owned())
    };
    let native = CopyStartPreference::NativeFel;
    assert_eq!(
        code(native, true).as_deref(),
        Some(NATIVE_FEL_START_UNAVAILABLE)
    );
    for (preference, render) in [(native, false), (CopyStartPreference::Required, true)] {
        assert_eq!(
            code(preference, render).as_deref(),
            Some(NATIVE_CRA_RESUME_RETRY_MUXED)
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn prepared_native_fel_requires_the_full_startup_scratch_grant() {
    let startup = 512 * 1024 * 1024;
    let capped = AheadLimits {
        max_secs: 120,
        max_bytes: startup * 2,
        global_max_bytes: startup * 4,
    };
    assert!(native_split_startup_budget(startup, capped) > 0);
    assert!(prepared_native_fel_sizing(startup, capped).is_none());

    let enough = AheadLimits {
        max_bytes: startup * 3,
        ..capped
    };
    let prepared = prepared_native_fel_sizing(startup, enough).expect("full prepared grant");
    assert_eq!(prepared.grant_bytes(enough), startup * 3);
}

/// A 4K HDR10 output is proved on QuickSync only, so a start for one that
/// admission placed on any other encoder (the QuickSync slot busy, software
/// admitted instead) is refused, terminally: the same request can only be
/// served on that one slot again, and the viewer's client has to ask for a
/// smaller height.
pub(super) fn hdr10_4k_encoder_refusal(
    grade: OutputGrade,
    target_height: i64,
    encoder: Encoder,
) -> Result<(), String> {
    if grade == OutputGrade::Hdr10 && target_height == HDR10_4K_HEIGHT && encoder != Encoder::Qsv {
        return Err(terminal_capacity_error(
            TRANSCODE_HEIGHT_UNAVAILABLE,
            "the proved 4K HDR10 QuickSync slot is busy; retry at 1080p",
        ));
    }
    Ok(())
}

/// A ledger refusal the node can outlive, made before any reservation: with
/// no contained leaf limits an unknown-peak producer serializes against every
/// other producer (`docs/performance/ADAPTIVE-PLAYBACK-DELIVERY.md`), so a
/// rolling copy that asks while another title encodes is refused until that
/// producer finishes. That is busy capacity, not a server fault: it joins the
/// capacity class, which the viewer sees as a 503 `transcode_capacity_pending`
/// its client retries, and which placement and yield already read. Any other
/// failure, or a refusal whose reservation may have happened, stays as it was.
#[cfg(target_os = "linux")]
fn rolling_admission_error(
    runtime: &plurx_core::adaptive_resources::runtime::NodeResourceRuntime,
    what: &str,
    refusal: Option<plurx_core::adaptive_resources::AdmissionRefusal>,
    before_reservation: bool,
    error: &dyn std::fmt::Display,
) -> String {
    let Some(refusal) = refusal.filter(|_| before_reservation) else {
        return format!("{what}: {error}");
    };
    let accounting = runtime.accounting();
    let (dimension, unknown) = crate::cluster_features::classify_ledger_refusal(
        Some(refusal),
        accounting.as_ref().ok().map(|snapshot| &snapshot.capacity),
    );
    crate::cluster_features::record_admission_refusal(
        crate::cluster_features::AdmissionPath::CopyVod,
        dimension,
        unknown,
    );
    rolling_refusal_message(what, Some(refusal), before_reservation, error)
}

/// The custody journal admits a prepare after the ledger has. Its definite
/// refusal for another unsettled producer committed nothing and entered
/// nothing, so it is the same waitable busy capacity as a ledger refusal; any
/// other failure at that step keeps its plain error.
#[cfg(target_os = "linux")]
fn rolling_journal_error(
    what: &str,
    journal_refusal: Option<plurx_core::adaptive_resources::AdmissionRefusal>,
    error: &dyn std::fmt::Display,
) -> String {
    if let Some(refusal) = journal_refusal {
        let (dimension, unknown) =
            crate::cluster_features::classify_ledger_refusal(Some(refusal), None);
        crate::cluster_features::record_admission_refusal(
            crate::cluster_features::AdmissionPath::CopyVod,
            dimension,
            unknown,
        );
    }
    rolling_refusal_message(what, journal_refusal, journal_refusal.is_some(), error)
}

/// A refused FFprobe image fails every source the same way until the operator
/// configures a self-contained FFprobe, so it is answered as `unsupported_build`;
/// any other collection failure (an I/O fault identifying the probe included)
/// keeps its plain, retryable error.
#[cfg(target_os = "linux")]
fn rolling_planning_facts_error(
    probe_image_refusal: Option<&str>,
    error: &dyn std::fmt::Display,
) -> String {
    match probe_image_refusal {
        Some(reason) => unsupported_build_error(format!(
            "rolling copy needs a self-contained FFprobe for planning facts \
             (set PLURX_BOUND_FFPROBE): {reason}"
        )),
        None => format!("collecting rolling copy planning facts: {error}"),
    }
}

/// The create error a rolling-copy admission failure becomes. Only a
/// waitable ledger refusal made before any reservation joins the capacity
/// class; everything else keeps the plain message it always had.
#[cfg(target_os = "linux")]
fn rolling_refusal_message(
    what: &str,
    refusal: Option<plurx_core::adaptive_resources::AdmissionRefusal>,
    before_reservation: bool,
    error: &dyn std::fmt::Display,
) -> String {
    if before_reservation && refusal.is_some_and(rolling_capacity_refusal) {
        capacity_error(format!("{what}: {error}"))
    } else {
        format!("{what}: {error}")
    }
}

/// The ledger refusals a retry of the same rolling copy can outlive: the same
/// set finite software VOD answers as capacity.
#[cfg(target_os = "linux")]
fn rolling_capacity_refusal(refusal: plurx_core::adaptive_resources::AdmissionRefusal) -> bool {
    use plurx_core::adaptive_resources::AdmissionRefusal;
    matches!(
        refusal,
        AdmissionRefusal::InsufficientEvidence
            | AdmissionRefusal::HardLimit(_)
            | AdmissionRefusal::TrialAlreadyHeld
            | AdmissionRefusal::LedgerFull
    )
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
pub fn rolling_busy_refusal_for_test() -> String {
    rolling_refusal_message(
        "admitting rolling copy planning",
        Some(plurx_core::adaptive_resources::AdmissionRefusal::InsufficientEvidence),
        true,
        &"resource admission refused: InsufficientEvidence",
    )
}

#[cfg(all(test, target_os = "linux"))]
mod rolling_admission_tests {
    use plurx_core::adaptive_resources::AdmissionRefusal;

    #[test]
    fn selected_core_copy_and_split_preferences_keep_their_original_owner() {
        use super::CopyStartPreference;

        assert!(!CopyStartPreference::Required.permits_local_range(true));
        assert!(CopyStartPreference::Required.permits_local_range(false));
        assert!(!CopyStartPreference::NativeFel.permits_local_range(false));
        assert!(!CopyStartPreference::BrowserHdr10Split.permits_local_range(false));
    }

    /// A refusal whose reservation may already have happened, or a failure
    /// that is not a ledger refusal, is not claimed as busy capacity.
    #[test]
    fn uncertain_or_unrelated_rolling_failures_keep_their_plain_error() {
        for (refusal, before) in [
            (Some(AdmissionRefusal::InsufficientEvidence), false),
            (None, true),
            (Some(AdmissionRefusal::Unavailable), true),
        ] {
            let error = super::rolling_refusal_message("admitting", refusal, before, &"x");
            assert_eq!(error, "admitting: x", "{refusal:?} before={before}");
        }
    }

    /// The custody journal refusing a replacement for a producer that has not
    /// settled is busy capacity (a retryable 503), not the internal error a
    /// viewer restarting a stream used to get. Any other failure at the same
    /// step is still a plain error.
    #[test]
    fn only_a_journal_refusal_for_another_producer_is_busy_capacity() {
        let what = "acquiring rolling copy planning inputs";
        let busy = super::rolling_journal_error(
            what,
            Some(AdmissionRefusal::InsufficientEvidence),
            &"unknown producer peak conflicts with an active producer",
        );
        assert!(
            matches!(
                crate::transcode::capacity_refusal(&busy),
                Some((crate::transcode::CapacityRefusal::Waitable { .. }, _))
            ),
            "{busy}"
        );
        let fault = super::rolling_journal_error(what, None, &"custody SQLite operation failed");
        assert_eq!(fault, format!("{what}: custody SQLite operation failed"));
    }

    /// Only a refused FFprobe image is the terminal `unsupported_build` answer;
    /// every other planning failure stays the plain, retryable error.
    #[test]
    fn only_a_refused_probe_image_is_an_unsupported_build() {
        let refused = super::rolling_planning_facts_error(
            Some("configured FFprobe must be statically linked"),
            &"refusing the FFprobe image",
        );
        let reason = crate::transcode::unsupported_build_reason(&refused)
            .unwrap_or_else(|| panic!("typed unsupported build, got {refused}"));
        assert!(reason.contains("PLURX_BOUND_FFPROBE"), "{reason}");
        assert!(reason.contains("statically linked"), "{reason}");
        let transient = super::rolling_planning_facts_error(
            None,
            &"identifying FFprobe: Too many open files (os error 24)",
        );
        assert!(
            crate::transcode::unsupported_build_reason(&transient).is_none(),
            "{transient}"
        );
        assert_eq!(
            transient,
            "collecting rolling copy planning facts: identifying FFprobe: Too many open files (os error 24)"
        );
    }
}
