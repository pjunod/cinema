//! Compile the frozen daemon recipe into the finite software-AVC request.
//! Planning only: source/executable custody and all output I/O happen later.

use super::*;
use plurx_core::adaptive_resources::runtime::finite_vod::{
    FiniteOutputLimits, FiniteResponseBuffer, FiniteSourceRequest, SoftwareAvcCommand,
    SoftwareAvcPumpPlan, SoftwareVodRequest,
};
use plurx_core::adaptive_resources::{ResourceCapacity, ResourceVector, WorkloadDemand};
use plurx_core::process::observation::Metric;
use plurx_core::transcode::{Pacing, TranscodeExecution, COPY_SEGMENT_MAX_BYTES};
use plurx_core::vod_generation::GenerationMemoryLimits;
use std::ffi::OsString;

const MIB: u64 = 1024 * 1024;
const FILE_BYTES: usize = COPY_SEGMENT_MAX_BYTES;
const READ_CHUNK_BYTES: usize = 128 * 1024;
const RETAINED_FRAGMENTS: usize = 64;
const RETAINED_FRAGMENT_MEMORY_BYTES: usize = 256 * 1024 * 1024;
const INIT_MEMORY_BYTES: usize = 4 * 1024 * 1024;
const MERGE_WORKSPACE_BYTES: usize = 128 * 1024 * 1024;
const MERGE_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
const MAX_TRACKS: usize = 8;
const MAX_SAMPLES: usize = 262_144;
const PREFIX_MEMORY_BYTES: usize = 64 * 1024 * 1024;
const SPLIT_MEMORY_BYTES: usize = 128 * 1024 * 1024;
const PUBLISHED_BATCH_BYTES: usize = 128 * 1024 * 1024;
const DIAGNOSTIC_BYTES: usize = 16 * 1024;
const METADATA_BYTES: usize = 64 * 1024;
const READER_LEASES: u32 = 8;
const LIVE_HANDLES: u32 = 24;
const RESIDENT_MEMORY_BYTES: u64 = 128 * MIB;
const BOOTSTRAP_MEMORY_BYTES: u64 = MIB;
/// An explicit, independently enforced partition for finite client tables,
/// reader ledgers and materialization-clock tasks. Table admission derives
/// its slot count from this byte partition, not from a guessed viewer count.
pub(super) const CLIENT_STATE_BYTES: u64 = 16 * MIB;
const ALLOCATION_UNIT_BYTES: u64 = 4096;
const PER_OBJECT_RESERVE_BYTES: u64 = 16 * 1024;
const CHILD_DIRECTORY_RESERVE_BYTES: u64 = 64 * 1024;
const PARENT_ENTRY_RESERVE_BYTES: u64 = 64 * 1024;
/// Fragment, index and playlist bytes allowed per output object beyond its media.
const CONTAINER_OBJECT_BYTES: u64 = 256 * 1024;
const STATIC_MANIFEST_FILE_BYTES: u64 = 4 * MIB;

/// Expand the already compiled finite output plan for one additional
/// `complete-v1.json` in the SAME scratch directory before core admission.
/// Core separately charges its manifest serialization/validation workspace;
/// this function accounts only for the retained native file and storage.
#[cfg(target_os = "linux")]
pub(super) fn with_static_manifest_file(
    mut request: SoftwareVodRequest,
) -> Result<SoftwareVodRequest, String> {
    if request.output.one_file_logical_bytes < STATIC_MANIFEST_FILE_BYTES
        || request.output.one_io_payload_bytes < STATIC_MANIFEST_FILE_BYTES
    {
        return Err("finite static manifest exceeds the planned file or IO bound".into());
    }
    request.output.resident_file_objects = request
        .output
        .resident_file_objects
        .checked_add(1)
        .ok_or("finite static file count overflows")?;
    request.output.resident_logical_bytes = request
        .output
        .resident_logical_bytes
        .checked_add(STATIC_MANIFEST_FILE_BYTES)
        .ok_or("finite static logical bytes overflow")?;
    let extra_storage = STATIC_MANIFEST_FILE_BYTES
        .checked_add(request.output.per_object_reserve_bytes)
        .ok_or("finite static storage reserve overflows")?;
    request.output.reserved_storage_bytes = request
        .output
        .reserved_storage_bytes
        .checked_add(extra_storage)
        .ok_or("finite static storage reserve overflows")?;
    let Metric::Known(resources) = &mut request.demand.resources else {
        return Err("finite static storage requires a known resource vector".into());
    };
    resources.scratch_bytes = resources
        .scratch_bytes
        .checked_add(extra_storage)
        .ok_or("finite static scratch demand overflows")?;
    Ok(request)
}

#[cfg(target_os = "linux")]
pub(super) fn source_version(recipe: &Recipe) -> Result<String, String> {
    let encoding = recipe
        .encoding
        .as_ref()
        .ok_or_else(|| "finite software profile requires a frozen encoding".to_owned())?;
    match (
        recipe.source_object_version.as_deref(),
        Some(encoding.source_object_version.as_str()),
    ) {
        (Some(recipe_version), Some(encoding_version)) if recipe_version != encoding_version => {
            Err("recipe and encoding source versions differ".into())
        }
        (Some(version), _) | (None, Some(version)) if !version.is_empty() => Ok(version.to_owned()),
        _ => Err("finite software source requires an exact object version".into()),
    }
}

#[cfg(target_os = "linux")]
#[expect(
    clippy::too_many_arguments,
    reason = "The finite plan binds borrowed source, key, index, segment plan, observed epoch/capacity and thread policy together before native entry; its measured projection introduces no argument allocation."
)]
pub(super) fn compile(
    shared: &Shared,
    key: &str,
    recipe: &Recipe,
    index: Option<&FragmentIndex>,
    plan: &SegmentPlan,
    limit_epoch: u64,
    capacity: ResourceCapacity,
    software_pool_threads: u64,
    start_seconds: f64,
) -> Result<(SoftwareVodRequest, u32), String> {
    let encoding = recipe
        .encoding
        .as_ref()
        .ok_or_else(|| "finite software profile requires a frozen encoding".to_owned())?;
    if plan.timescale == 0 || plan.entries.is_empty() || key.is_empty() {
        return Err("finite software profile requires a nonempty plan and rendition key".into());
    }
    let output_path = shared.base.join(key);
    let retained_metadata_bytes = crate::vodserve::finite_metadata::projected_requested_heap_bytes(
        recipe,
        index,
        plan,
        key,
        &output_path,
    )
    .and_then(|bytes| u64::try_from(bytes).ok())
    .filter(|bytes| *bytes > 0)
    .ok_or("finite retained metadata projection overflows")?;

    let object_version = source_version(recipe)?;
    if recipe.file.size < 0 || recipe.file.mtime < 0 {
        return Err("finite software source has invalid scanner facts".into());
    }

    let unspent_cpu_ns_per_second = match capacity.cpu_ns_per_second {
        Metric::Known(value) if value > 0 => value,
        Metric::Known(_) => return Err("finite software CPU capacity is zero".into()),
        Metric::Unknown(_) => {
            crate::cluster_features::record_admission_refusal(
                crate::cluster_features::AdmissionPath::FiniteVod,
                crate::cluster_features::AdmissionDimension::Cpu,
                true,
            );
            return Err("finite software CPU capacity is unknown".into());
        }
    };
    let software_threads = encoder_threads(
        unspent_cpu_ns_per_second,
        encoding.options.software_threads,
        software_pool_threads,
    )?;
    let cpu_ns_per_second = cpu_service_claim(unspent_cpu_ns_per_second, software_threads)?;

    // The producer starts at the video entry containing the first demand.
    // Command, pump and output custody must all agree on this one entry.
    if !start_seconds.is_finite() {
        return Err("finite software start position is not finite".into());
    }
    let start_entry = super::plan::entry_containing(plan, start_seconds);
    let start_entry_seconds = plan
        .entry(start_entry)
        .map(|entry| entry.start_ticks as f64 / f64::from(plan.timescale))
        .ok_or("finite software start entry is outside the plan")?;
    let mut options = encoding.options.clone();
    options.start_seconds = start_entry_seconds;
    options.start_number = i64::from(start_entry);
    options.software_threads = Some(software_threads);
    let execution =
        TranscodeExecution::from_options(&recipe.file, &options, Pacing::unpaced(), ".")
            .map_err(|error| error.to_string())?;
    let executable = encoding
        .executable
        .finite_software_plan()
        .map_err(|error| format!("planning the selected software executable: {error}"))?;
    let loader_env = encoding
        .executable
        .finite_software_loader_env()
        .map_err(|error| format!("planning the selected executable loader environment: {error}"))?
        .into_iter()
        .map(|(name, value)| (OsString::from(name), OsString::from(value)))
        .collect();
    let duration_seconds = plan.duration_ticks() as f64 / f64::from(plan.timescale);
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return Err("finite software plan duration is invalid".into());
    }
    let command = SoftwareAvcCommand::compile(
        &recipe.file,
        &encoding.plan,
        &execution,
        encoding.grid,
        duration_seconds,
        encoding.reorder_frames,
        encoding.source_clock,
        executable,
        encoding
            .engine
            .finite_software_snapshot(&encoding.executable)
            .map_err(|error| format!("capturing the finite engine fence: {error}"))?,
        loader_env,
        shared.runtime_cache.clone(),
    )
    .map_err(|error| format!("compiling the finite software command: {error}"))?;

    let segments = u32::try_from(plan.len())
        .map_err(|_| "finite software segment count overflows".to_owned())?;
    let resident_file_objects = segments
        .checked_add(3)
        .ok_or_else(|| "finite software resident file count overflows".to_owned())?;
    let resident_logical_bytes = u64::from(resident_file_objects)
        .checked_mul(FILE_BYTES as u64)
        .ok_or_else(|| "finite software logical output bound overflows".to_owned())?;
    let audio_kbps = if encoding.shared_audio.is_some() || encoding.plan.options().input_has_audio {
        encoding.options.audio_bitrate_kbps
    } else {
        0
    };
    let reserved_storage_bytes = software_output_reservation(
        encoding.options.video_bitrate_kbps,
        audio_kbps,
        plan.duration_ticks(),
        plan.timescale,
        resident_file_objects,
        resident_logical_bytes,
    )?;
    let response_memory_bytes = FiniteResponseBuffer::required_partition_bytes(FILE_BYTES, 2)
        .ok_or_else(|| "finite response-buffer partition overflows".to_owned())?;
    let output = FiniteOutputLimits {
        response_memory_bytes,
        retained_metadata_bytes,
        client_state_bytes: CLIENT_STATE_BYTES,
        resident_file_objects,
        resident_logical_bytes,
        reserved_storage_bytes,
        one_file_logical_bytes: FILE_BYTES as u64,
        one_io_payload_bytes: FILE_BYTES as u64,
        live_handles: LIVE_HANDLES,
        reader_leases: READER_LEASES,
        resident_memory_bytes: RESIDENT_MEMORY_BYTES,
        allocation_unit_bytes: ALLOCATION_UNIT_BYTES,
        per_object_reserve_bytes: PER_OBJECT_RESERVE_BYTES,
        child_directory_reserve_bytes: CHILD_DIRECTORY_RESERVE_BYTES,
        parent_entry_reserve_bytes: PARENT_ENTRY_RESERVE_BYTES,
        bootstrap_memory_bytes: BOOTSTRAP_MEMORY_BYTES,
    };

    let memory = GenerationMemoryLimits {
        reader: plurx_core::fmp4::FragmentReaderBounds {
            buffer_bytes: FILE_BYTES,
            unit_bytes: FILE_BYTES,
            max_tracks: MAX_TRACKS,
            max_runs: MAX_SAMPLES,
            max_samples: MAX_SAMPLES,
        },
        read_chunk_bytes: READ_CHUNK_BYTES,
        retained_fragment_memory_bytes: RETAINED_FRAGMENT_MEMORY_BYTES,
        retained_fragments: RETAINED_FRAGMENTS,
        init_memory_bytes: INIT_MEMORY_BYTES,
        segmenter: plurx_core::fmp4::FiniteSegmenterLimits {
            merge: plurx_core::fmp4::MergeMemoryLimits {
                workspace_bytes: MERGE_WORKSPACE_BYTES,
                output_bytes: MERGE_OUTPUT_BYTES,
                max_tracks: MAX_TRACKS,
                max_samples: MAX_SAMPLES,
            },
            prefix_memory_bytes: PREFIX_MEMORY_BYTES,
            split_memory_bytes: SPLIT_MEMORY_BYTES,
            published_batch_bytes: PUBLISHED_BATCH_BYTES,
            retained_fragments: RETAINED_FRAGMENTS,
        },
    };
    let pump = SoftwareAvcPumpPlan::new(
        plan.clone(),
        start_entry,
        encoding.grid,
        crate::m7_copy::shipped_policy(plan.timescale),
        memory,
        DIAGNOSTIC_BYTES,
        METADATA_BYTES,
        encoding
            .engine
            .stable_software_digest()
            .ok_or("same-boot finite software engine identity unavailable")?
            .to_owned(),
    )
    .map_err(|error| format!("planning the finite software writer: {error}"))?;
    let runtime = shared
        .resource_runtime
        .as_ref()
        .ok_or("finite resource runtime unavailable for metadata projection")?;
    #[cfg(target_os = "linux")]
    let native_plan = runtime.finite_native_plan(&command);
    #[cfg(target_os = "linux")]
    let (native_handles, native_memory) = match &native_plan {
        Some(plan) => plan
            .requested_resources()
            .ok_or("finite native demand overflows")?,
        None => (0, 0),
    };
    #[cfg(not(target_os = "linux"))]
    let (native_handles, native_memory) = (0, 0);
    let known_memory = SoftwareVodRequest::known_memory_component(&command, &pump, &output, 0)
        .map_err(|error| format!("sizing the finite software memory component: {error}"))?;

    // One held source for the video and one for an audio input the plan
    // decodes; a continuous family's video-only role holds no audio input.
    let source_count = if encoding.plan.options().input_has_audio {
        2
    } else {
        1
    };
    let mut sources = Vec::new();
    sources
        .try_reserve_exact(source_count)
        .map_err(|_| "reserving finite source request entries failed".to_owned())?;
    for _ in 0..source_count {
        sources.push(FiniteSourceRequest {
            path: recipe.file.path.clone(),
            media_file_id: recipe.file.id.to_string(),
            object_version: object_version.clone(),
            scanner_size: recipe.file.size,
            scanner_mtime: recipe.file.mtime,
        });
    }
    // One registered engine-check worker can hold a package digest File.
    let handles = finite_handles(source_count, native_handles)?;
    // This charges the selected bounded allocations. FFmpeg's additional
    // peak, parser metadata and framework/runtime overhead remain explicitly
    // unknown and are serialized by the core memory-claim policy.
    let demand = WorkloadDemand {
        resources: Metric::Known(ResourceVector {
            cpu_ns_per_second,
            peak_memory_bytes: known_memory
                .checked_add(native_memory)
                .ok_or("finite memory demand overflows")?,
            handles,
            processes: 1,
            hardware_slots: 0,
            tuner_slots: 0,
            scratch_bytes: reserved_storage_bytes,
        }),
        limit_epoch,
        trial: false,
    };

    let mut request = SoftwareVodRequest {
        #[cfg(target_os = "linux")]
        native_plan,
        continuous_entry_deadline: None,
        rebound: None,
        rendition_id: key.to_owned(),
        generation_epoch: SoftwareVodRequest::INITIAL_GENERATION_EPOCH,
        recipe_source_binding: key.to_owned(),
        command,
        producer: pump,
        sources,
        segment_count: segments,
        encoded_process_marker: true,
        demand,
        application_owner_bytes: 0,
        output,
        placement_observation: None,
    };
    if let Some((digest, planning)) = encoding
        .placement_request_digest
        .zip(encoding.planning_metadata.as_ref())
    {
        request.observe_placement_for(digest, planning);
    }
    // Complete the SAME metadata profile before core admission. Runtime
    // knows its configured root and the exact source/executable selections;
    // construction later checks actual requested capacities against this
    // projection. Reserving a larger daemon lease after prepare is too late.
    let (owner_heap, output_heap) = runtime
        .software_application_metadata_projection(&request)
        .map_err(|error| format!("projecting finite application metadata: {error}"))?;
    charge_application_metadata(&mut request, key, owner_heap, output_heap)?;
    Ok((request, software_threads))
}

/// Add the finite owner's application metadata (producer, output, closing
/// owner and driver frames) to the request's metadata partition and memory
/// demand. Both the encoded and the indexed compile charge exactly this.
pub(super) fn charge_application_metadata(
    request: &mut SoftwareVodRequest,
    key: &str,
    owner_heap: usize,
    output_heap: usize,
) -> Result<(), String> {
    let additional =
        super::finite_software::FiniteSoftwareProducer::projected_heap_bytes(owner_heap)
            .and_then(|bytes| bytes.checked_add(output_heap))
            .and_then(|bytes| {
                bytes.checked_add(super::finite_metadata::closing_owner_heap_bytes(key.len())?)
            })
            .and_then(|bytes| {
                bytes.checked_add(super::finite_software::projected_driver_future_bytes())
            })
            .and_then(|bytes| u64::try_from(bytes).ok())
            .ok_or("finite application metadata projection overflows")?;
    request.output.retained_metadata_bytes = request
        .output
        .retained_metadata_bytes
        .checked_add(additional)
        .ok_or("finite metadata partition overflows")?;
    let Metric::Known(resources) = &mut request.demand.resources else {
        return Err("finite application metadata requires a known requested component".into());
    };
    resources.peak_memory_bytes = resources
        .peak_memory_bytes
        .checked_add(additional)
        .ok_or("finite requested memory component overflows")?;
    Ok(())
}

/// The one-entry indexed copy writer's memory partitions. The parser and
/// landing bounds follow the copy plan's own largest entry, which is the
/// largest fragment the source's GOP can emit; nothing is guessed.
pub(super) fn indexed_generation_limits(
    plan: &SegmentPlan,
    policy: &plurx_core::fmp4::CutPolicy,
) -> Result<GenerationMemoryLimits, String> {
    let parser = plurx_core::vod_generation::copy_parser_input_bytes(plan);
    let bound =
        plurx_core::vod_generation::OrdinaryGenerationMemoryBound::derive(parser, policy, false);
    // Landing and pending can coexist during transfer: the retention
    // partition covers both payloads and the fragment inventory.
    let retained_fragment_memory_bytes = RETAINED_FRAGMENTS
        .checked_mul(
            2 * std::mem::size_of::<plurx_core::fmp4::Fragment>() + std::mem::size_of::<u32>(),
        )
        .and_then(|bytes| bytes.checked_add(bound.landing))
        .and_then(|bytes| bytes.checked_add(bound.segment))
        .ok_or("finite indexed retention partition overflows")?;
    Ok(GenerationMemoryLimits {
        reader: plurx_core::fmp4::FragmentReaderBounds {
            buffer_bytes: parser,
            unit_bytes: parser,
            max_tracks: MAX_TRACKS,
            max_runs: MAX_SAMPLES,
            max_samples: MAX_SAMPLES,
        },
        read_chunk_bytes: READ_CHUNK_BYTES.min(parser),
        retained_fragment_memory_bytes,
        retained_fragments: RETAINED_FRAGMENTS,
        init_memory_bytes: INIT_MEMORY_BYTES,
        segmenter: plurx_core::fmp4::FiniteSegmenterLimits {
            merge: plurx_core::fmp4::MergeMemoryLimits {
                workspace_bytes: MERGE_WORKSPACE_BYTES,
                output_bytes: MERGE_OUTPUT_BYTES,
                max_tracks: MAX_TRACKS,
                max_samples: MAX_SAMPLES,
            },
            prefix_memory_bytes: PREFIX_MEMORY_BYTES,
            split_memory_bytes: SPLIT_MEMORY_BYTES,
            published_batch_bytes: PUBLISHED_BATCH_BYTES,
            retained_fragments: RETAINED_FRAGMENTS,
        },
    })
}

/// The indexed writer's fixed diagnostic and metadata partitions: the same
/// bounds the encoded writer is planned with.
pub(super) const INDEXED_DIAGNOSTIC_BYTES: usize = DIAGNOSTIC_BYTES;
pub(super) const INDEXED_METADATA_BYTES: usize = METADATA_BYTES;

/// The largest init file the indexed writer can publish. Core refuses a
/// muxer init whose resident form (its bytes included) exceeds a quarter of
/// the init partition, and promotion adds only a few colour boxes, so the
/// served init stays within the whole partition.
const INDEXED_INIT_FILE_BYTES: u64 = INIT_MEMORY_BYTES as u64;
/// The identity metadata file is serialized into a buffer of exactly the
/// writer's metadata partition.
const INDEXED_IDENTITY_FILE_BYTES: u64 = METADATA_BYTES as u64;

/// Output custody for the indexed copy. Each media segment is at most one
/// file of the largest planned entry (never below the shipped copy segment
/// ceiling); copy output has no rate control, so each is reserved at that
/// worst case. The init and identity files are sized by their own small
/// bounds rather than as media files: the storage reservation is the media
/// plus fixed per-object and directory charges, never a multiple of the
/// title. Every file is charged as core charges it (its logical end aligned
/// to the allocation unit, plus the per-object reserve), so the reservation
/// never under-covers what custody will charge.
pub(super) fn indexed_output_limits(
    plan: &SegmentPlan,
    retained_metadata_bytes: u64,
) -> Result<FiniteOutputLimits, String> {
    let overflow = || "finite indexed output bound overflows".to_owned();
    let segments =
        u32::try_from(plan.len()).map_err(|_| "finite indexed segment count overflows")?;
    let media_file =
        (plurx_core::vod_generation::copy_parser_input_bytes(plan) as u64).max(FILE_BYTES as u64);
    // One cap applies to every file; the media bound dominates both small
    // objects (FILE_BYTES is far above either).
    let one_file = media_file
        .max(INDEXED_INIT_FILE_BYTES)
        .max(INDEXED_IDENTITY_FILE_BYTES);
    let one_file_bytes = usize::try_from(one_file).map_err(|_| overflow())?;
    // Segments, init and identity. The third fixed slot is the object count
    // an encoded writer spends on its process marker; the indexed writer
    // publishes none, but the count stays a cap, charged here as a small one.
    let resident_file_objects = segments
        .checked_add(3)
        .ok_or("finite indexed resident file count overflows")?;
    let small_files = [
        INDEXED_INIT_FILE_BYTES,
        INDEXED_IDENTITY_FILE_BYTES,
        INDEXED_IDENTITY_FILE_BYTES,
    ];
    let resident_logical_bytes = u64::from(segments)
        .checked_mul(media_file)
        .and_then(|bytes| {
            small_files
                .iter()
                .try_fold(bytes, |total, file| total.checked_add(*file))
        })
        .ok_or_else(overflow)?;
    let charged = |bytes: u64| {
        align_up(bytes, ALLOCATION_UNIT_BYTES)?
            .checked_add(PER_OBJECT_RESERVE_BYTES)
            .ok_or_else(overflow)
    };
    let mut reserved_storage_bytes = charged(media_file)?
        .checked_mul(u64::from(segments))
        .and_then(|bytes| bytes.checked_add(CHILD_DIRECTORY_RESERVE_BYTES))
        .and_then(|bytes| bytes.checked_add(PARENT_ENTRY_RESERVE_BYTES))
        .ok_or_else(overflow)?;
    for file in small_files {
        reserved_storage_bytes = reserved_storage_bytes
            .checked_add(charged(file)?)
            .ok_or_else(overflow)?;
    }
    let response_memory_bytes = FiniteResponseBuffer::required_partition_bytes(one_file_bytes, 2)
        .ok_or("finite indexed response-buffer partition overflows")?;
    Ok(FiniteOutputLimits {
        response_memory_bytes,
        retained_metadata_bytes,
        client_state_bytes: CLIENT_STATE_BYTES,
        resident_file_objects,
        resident_logical_bytes,
        reserved_storage_bytes,
        one_file_logical_bytes: one_file,
        one_io_payload_bytes: one_file,
        live_handles: LIVE_HANDLES,
        reader_leases: READER_LEASES,
        resident_memory_bytes: RESIDENT_MEMORY_BYTES,
        allocation_unit_bytes: ALLOCATION_UNIT_BYTES,
        per_object_reserve_bytes: PER_OBJECT_RESERVE_BYTES,
        child_directory_reserve_bytes: CHILD_DIRECTORY_RESERVE_BYTES,
        parent_entry_reserve_bytes: PARENT_ENTRY_RESERVE_BYTES,
        bootstrap_memory_bytes: BOOTSTRAP_MEMORY_BYTES,
    })
}

/// Descriptor demand of a finite producer with `sources` held inputs: each
/// input and the output own three, plus the live reader handles, the three
/// standard streams and one registered engine-check worker.
pub(super) fn finite_handles(sources: usize, native_handles: u64) -> Result<u64, String> {
    u32::try_from(sources)
        .ok()
        .and_then(|count| count.checked_add(1))
        .and_then(|count| count.checked_mul(3))
        .and_then(|count| count.checked_add(LIVE_HANDLES))
        .and_then(|count| count.checked_add(3))
        .and_then(|count| count.checked_add(1))
        .map(u64::from)
        .and_then(|count| count.checked_add(native_handles))
        .ok_or_else(|| "finite software handle demand overflows".to_owned())
}

#[cfg(target_os = "linux")]
/// Output storage one finite software rendition may write.
///
/// Every software encode runs with `-maxrate` at [`vbv_maxrate_kbps`] and a
/// VBV buffer of twice the target, so over the whole stream its video cannot
/// exceed the cap times the duration plus one buffer. Audio is charged at twice
/// its rate, each object gets a fixed container and alignment allowance, and
/// the media bound is doubled for rate-control overshoot. Custody refuses any
/// publish past this reservation, so an overshoot fails the producer rather
/// than using storage it never reserved. One whole file must still fit, and
/// an unbounded (zero) video rate keeps the per-file worst case.
///
/// [`vbv_maxrate_kbps`]: plurx_core::transcode::vbv_maxrate_kbps
fn software_output_reservation(
    video_kbps: u32,
    audio_kbps: u32,
    duration_ticks: u64,
    timescale: u32,
    objects: u32,
    worst_case_logical_bytes: u64,
) -> Result<u64, String> {
    let overflow = || "finite software storage reserve overflows".to_owned();
    let fixed = u64::from(objects)
        .checked_mul(PER_OBJECT_RESERVE_BYTES)
        .and_then(|bytes| bytes.checked_add(CHILD_DIRECTORY_RESERVE_BYTES))
        .and_then(|bytes| bytes.checked_add(PARENT_ENTRY_RESERVE_BYTES))
        .ok_or_else(overflow)?;
    let worst_case = align_up(worst_case_logical_bytes, ALLOCATION_UNIT_BYTES)?
        .checked_add(fixed)
        .ok_or_else(overflow)?;
    if video_kbps == 0 || timescale == 0 {
        return Ok(worst_case);
    }
    let rate_bps = u128::from(plurx_core::transcode::vbv_maxrate_bps(video_kbps))
        + u128::from(audio_kbps) * 2_000;
    let buffer_bits = u128::from(video_kbps) * 2_000;
    let media_bits =
        (rate_bps * u128::from(duration_ticks)).div_ceil(u128::from(timescale)) + buffer_bits;
    let media_bytes = media_bits.div_ceil(8) * 2;
    let per_object = u128::from(CONTAINER_OBJECT_BYTES + ALLOCATION_UNIT_BYTES);
    let bounded = media_bytes + u128::from(objects) * per_object + u128::from(fixed);
    let one_file =
        u128::from(align_up(FILE_BYTES as u64, ALLOCATION_UNIT_BYTES)?) + u128::from(fixed);
    let reserved = align_up(
        u64::try_from(bounded.max(one_file)).map_err(|_| overflow())?,
        ALLOCATION_UNIT_BYTES,
    )?;
    Ok(reserved.min(worst_case))
}

fn align_up(value: u64, unit: u64) -> Result<u64, String> {
    if unit == 0 {
        return Err("finite software allocation unit is zero".into());
    }
    value
        .checked_add(unit - 1)
        .map(|rounded| rounded / unit * unit)
        .ok_or_else(|| "finite software aligned output bound overflows".into())
}

/// The CPU service a finite producer is charged: one core per encoder thread
/// it may create, never more than the unspent hard budget it was planned
/// against. Charging the encoder's own threads rather than the whole unspent
/// budget lets other finite builds use what this one cannot. Neither input
/// may be zero, so the claim is never zero.
#[cfg(target_os = "linux")]
fn cpu_service_claim(unspent_cpu_ns_per_second: u64, threads: u32) -> Result<u64, String> {
    if unspent_cpu_ns_per_second == 0 || threads == 0 {
        return Err("finite software CPU claim requires positive CPU and threads".into());
    }
    Ok(u64::from(threads)
        .saturating_mul(1_000_000_000)
        .min(unspent_cpu_ns_per_second))
}

/// Encoder creation limit, separate from expected CPU service and total kernel
/// tasks. Zero pool policy means one serialized producer, not zero threads;
/// the core's unknown producer claims supply that concurrency restriction.
#[cfg(target_os = "linux")]
fn encoder_threads(
    cpu_ns_per_second: u64,
    inherited: Option<u32>,
    pool: u64,
) -> Result<u32, String> {
    if cpu_ns_per_second == 0 || inherited == Some(0) {
        return Err("finite software encoder requires positive CPU and thread limits".into());
    }
    let physical = cpu_ns_per_second
        .div_ceil(1_000_000_000)
        .min(u64::from(u32::MAX));
    let recipe = inherited.map(u64::from).unwrap_or(physical);
    let threads = physical.min(recipe);
    let threads = if pool == 0 {
        threads
    } else {
        threads.min(pool)
    };
    u32::try_from(threads).map_err(|_| "finite software encoder thread count overflows".into())
}

#[cfg(all(test, target_os = "linux"))]
#[allow(
    clippy::unwrap_used,
    reason = "Fixture setup and expected-refusal assertions deliberately fail the test on the opposite result; production is checked separately."
)]
mod tests {
    use super::*;

    #[test]
    fn software_output_reservation_follows_the_vbv_cap_not_the_copy_worst_case() {
        const TIMESCALE: u32 = 90_000;
        let worst = 49 * FILE_BYTES as u64;
        let fixed = 49 * PER_OBJECT_RESERVE_BYTES
            + CHILD_DIRECTORY_RESERVE_BYTES
            + PARENT_ENTRY_RESERVE_BYTES;
        let reserved = software_output_reservation(
            3_000,
            128,
            90 * u64::from(TIMESCALE),
            TIMESCALE,
            49,
            worst,
        )
        .unwrap();
        // 90 s at a 4.5 Mbit/s cap plus a 6 Mbit buffer and 256 kbit/s audio.
        let media = (4_500_000 * 90 + 6_000_000 + 256_000 * 90) / 8;
        assert!(reserved >= 2 * media + 49 * CONTAINER_OBJECT_BYTES + fixed);
        assert!(
            reserved < worst / 10,
            "{reserved} still near the copy worst case {worst}"
        );
        assert_eq!(reserved % ALLOCATION_UNIT_BYTES, 0);
    }

    #[test]
    fn software_output_reservation_keeps_one_whole_file_and_never_exceeds_the_worst_case() {
        const TIMESCALE: u32 = 90_000;
        let fixed = 4 * PER_OBJECT_RESERVE_BYTES
            + CHILD_DIRECTORY_RESERVE_BYTES
            + PARENT_ENTRY_RESERVE_BYTES;
        let worst = 4 * FILE_BYTES as u64;
        let tiny = software_output_reservation(500, 64, u64::from(TIMESCALE), TIMESCALE, 4, worst)
            .unwrap();
        assert!(tiny >= FILE_BYTES as u64 + fixed);
        // An unbounded (zero) rate or a degenerate clock keeps the per-file case.
        assert_eq!(
            software_output_reservation(0, 64, u64::from(TIMESCALE), TIMESCALE, 4, worst).unwrap(),
            worst + fixed
        );
        assert_eq!(
            software_output_reservation(500, 64, 1, 0, 4, worst).unwrap(),
            worst + fixed
        );
        let huge = software_output_reservation(
            200_000,
            640,
            10 * 3_600 * u64::from(TIMESCALE),
            TIMESCALE,
            4,
            worst,
        )
        .unwrap();
        assert_eq!(huge, worst + fixed);
    }

    #[test]
    fn explicit_pool_and_frozen_recipe_bound_encoder_creation_without_rewriting_cpu_service() {
        assert_eq!(encoder_threads(16_000_000_000, Some(8), 3).unwrap(), 3);
        assert_eq!(encoder_threads(16_000_000_000, Some(2), 8).unwrap(), 2);
        assert_eq!(encoder_threads(1_500_000_000, None, 8).unwrap(), 2);
    }

    /// Each build is charged its own encoder threads against what the ones
    /// before it left unspent: two fit side by side, and the third finds no
    /// unspent budget (which build_inner refuses as vod_family_capacity).
    #[test]
    fn finite_builds_are_charged_their_own_threads_so_two_fit_and_a_third_is_refused() {
        let capacity = 4_000_000_000_u64;
        let mut used = 0_u64;
        for _ in 0..2 {
            let unspent = capacity - used;
            let threads = encoder_threads(unspent, None, 2).unwrap();
            assert_eq!(threads, 2);
            let claim = cpu_service_claim(unspent, threads).unwrap();
            assert_eq!(
                claim, 2_000_000_000,
                "charged its own threads, not all unspent CPU"
            );
            used += claim;
        }
        assert_eq!(
            capacity - used,
            0,
            "a third build sees no unspent hard CPU budget"
        );
        assert!(cpu_service_claim(capacity - used, 2).is_err());
        assert!(encoder_threads(capacity - used, None, 2).is_err());
        // A claim never exceeds what was unspent, and is never zero.
        assert_eq!(cpu_service_claim(1_500_000_000, 2).unwrap(), 1_500_000_000);
        assert!(cpu_service_claim(4_000_000_000, 0).is_err());
    }

    #[test]
    fn serialized_zero_pool_preserves_one_producers_positive_encoder_threads() {
        assert_eq!(encoder_threads(4_000_000_000, Some(3), 0).unwrap(), 3);
        assert!(encoder_threads(0, None, 0).is_err());
        assert!(encoder_threads(4_000_000_000, Some(0), 0).is_err());
    }
}
