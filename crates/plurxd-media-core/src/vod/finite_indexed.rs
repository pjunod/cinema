//! Route an eligible copy recipe through the one-entry indexed AVC finite
//! producer, with the legacy copy `RenditionDir` as its fallback.
//!
//! A copy recipe (`encoding: None`) whose v3 index was sealed with an init
//! contract, whose plan is one entry and whose source is plain video-only
//! h264 compiles into core's one-entry indexed command and writes
//! `<key>.ix1` under resource custody. Every other request, and every refusal
//! before an effect, builds the legacy copy in the same call. Indexed output
//! is rebuilt, never reattached. The rule and its reasons are in
//! docs/performance/ADAPTIVE-PLAYBACK-INDEXED-ROUTING.md.

use super::*;
use plurx_core::adaptive_resources::runtime::finite_vod::{
    FiniteEngineSnapshot, FiniteNativePlan, FiniteSourceRequest, IndexedAvcPlanInput,
    SoftwareAvcCommand, SoftwareAvcExecutable, SoftwareVodRequest, INDEXED_OUTPUT_SUFFIX,
};
use plurx_core::adaptive_resources::runtime::NodeResourceRuntime;
use plurx_core::adaptive_resources::{ResourceCapacity, ResourceVector, WorkloadDemand};
use plurx_core::process::observation::Metric;

/// One core of CPU service: a stream copy is a demux/remux, not an encode.
const INDEXED_CPU_NS_PER_SECOND: u64 = 1_000_000_000;

/// The request facts the routing rule reads. Borrowed from the one build
/// call; nothing here is cloned unless the request routes indexed.
pub(super) struct Candidate<'a> {
    pub(super) key: &'a str,
    pub(super) recipe: &'a Recipe,
    pub(super) index: Option<&'a FragmentIndex>,
    pub(super) plan: &'a SegmentPlan,
    pub(super) private: bool,
    pub(super) ephemeral: bool,
    pub(super) admission: &'a crate::vodencode::FiniteAdmissionRequest,
}

/// Sources the indexed producer failed on this boot, by key and the
/// recipe/source binding core compiled. A failure after an effect, or a
/// running indexed producer's own failure, records its pair here; requested
/// retirement (dormant purge, cache pressure, an operator stop) never does.
/// Routing then builds the legacy copy for that pair, which served the title
/// before indexed routing existed. A changed source, init contract or
/// executable compiles a different binding and qualifies again. The set is
/// per boot: a restart forgets it, and the first request after it may fail
/// once more before the legacy copy takes over.
#[derive(Default)]
pub(super) struct IndexedFailures(std::sync::Mutex<std::collections::HashSet<(String, String)>>);

impl IndexedFailures {
    pub(super) fn record(&self, key: &str, binding: &str) {
        let mut failed = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if failed.insert((key.to_owned(), binding.to_owned())) {
            tracing::warn!(
                target: "plurxd::vodserve",
                rendition = %key,
                %binding,
                "indexed AVC producer failed: this source builds the legacy copy until restart"
            );
        }
    }

    pub(super) fn contains(&self, key: &str, binding: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&(key.to_owned(), binding.to_owned()))
    }
}

/// The node facts a route compiles against: observed by the caller, never by
/// the rule itself, so the rule stays a pure function of its inputs plus the
/// two directory observations it makes.
pub(super) struct NodeFacts<'a> {
    pub(super) base: &'a std::path::Path,
    pub(super) runtime_cache: &'a std::path::Path,
    /// A continuous family reserved intervals of this key's legacy directory.
    pub(super) reserved_quality: bool,
    pub(super) epoch: u64,
    /// The admission capacity and occupancy sampled at `epoch`. The compiled
    /// demand is checked against them before anything is reserved, so a
    /// request the ledger would refuse keeps the legacy copy before the
    /// cache reservation can evict media for it.
    pub(super) capacity: ResourceCapacity,
    pub(super) used: ResourceVector,
    pub(super) executable: SoftwareAvcExecutable,
    pub(super) engine: FiniteEngineSnapshot,
    pub(super) failures: &'a IndexedFailures,
}

/// The runtime projections a compile needs. Production asks the node's
/// resource runtime; a test supplies fixed answers without a native root.
pub(super) trait NodePlanner {
    fn native_plan(&self, command: &SoftwareAvcCommand) -> Option<FiniteNativePlan>;
    fn application_metadata(&self, request: &SoftwareVodRequest) -> Result<(usize, usize), String>;
}

impl NodePlanner for NodeResourceRuntime {
    fn native_plan(&self, command: &SoftwareAvcCommand) -> Option<FiniteNativePlan> {
        self.finite_native_plan(command)
    }

    fn application_metadata(&self, request: &SoftwareVodRequest) -> Result<(usize, usize), String> {
        self.software_application_metadata_projection(request)
            .map_err(|error| format!("projecting finite application metadata: {error}"))
    }
}

/// A compiled indexed request.
pub(super) struct IndexedRequest {
    pub(super) request: SoftwareVodRequest,
    pub(super) binding: [u8; 32],
    /// Rendition metadata projected for the `<key>.ix1` output directory.
    pub(super) projected_metadata: usize,
}

pub(super) enum Route {
    Indexed(Box<IndexedRequest>),
    Legacy(String),
}

struct Eligible<'a> {
    index: &'a FragmentIndex,
    contract: [u8; 64],
    source_version: plurx_core::source_identity::SourceIdentity,
}

/// The pure eligibility rule. Each refusal names why the legacy copy keeps
/// the request.
fn eligible<'a>(candidate: &Candidate<'a>) -> Result<Eligible<'a>, &'static str> {
    let recipe = candidate.recipe;
    let file = &recipe.file;
    if candidate.key.starts_with("source-") {
        return Err("a Source rendition keeps its own copy path");
    }
    if candidate.private || candidate.ephemeral {
        return Err("private or ephemeral storage keeps the legacy copy");
    }
    if candidate.admission.successor.is_some() {
        return Err("an indexed producer is never a successor generation");
    }
    if recipe.encoding.is_some() {
        return Err("the recipe encodes rather than copies");
    }
    if recipe.video != plurx_core::transcode::CopyVideoOptions::new(false, false) {
        return Err("the copy converts or refits its video");
    }
    if recipe.audio_excluded {
        return Err("a split presentation's shared video keeps the legacy copy");
    }
    if candidate.plan.len() != 1 {
        return Err("the copy plan is not exactly one entry");
    }
    if super::plan::entry_containing(candidate.plan, candidate.admission.start_seconds) != 0 {
        return Err("the first demand is outside the zero-origin entry");
    }
    if !file.probed
        || file.video_codec.as_deref() != Some("h264")
        || !file.audio_streams.is_empty()
        || file.audio_offset_ms != 0
        || !file.dolby_vision.is_empty()
    {
        return Err("the source is not plain video-only h264");
    }
    let index = candidate
        .index
        .filter(|index| index.promotion.indexed_hdr10_metadata)
        .ok_or("the copy index carries no sealed indexed AVC promotion")?;
    // The sealed contract is the ASCII hex digest itself, as core binds it.
    let contract = recipe
        .copy_index_init_contract
        .as_deref()
        .and_then(|text| <[u8; 64]>::try_from(text.as_bytes()).ok())
        .filter(|bytes| bytes.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .ok_or("the copy index has no sealed v3 init contract")?;
    let source_version = recipe
        .source_object_version
        .as_deref()
        .and_then(plurx_core::source_identity::SourceIdentity::parse_s1)
        .ok_or("the source has no exact s1 object version")?;
    Ok(Eligible {
        index,
        contract,
        source_version,
    })
}

/// Decide indexed or legacy and, when indexed, compile the complete request.
/// This launches nothing, reserves nothing and creates no directory: it
/// only observes whether `base/<key>` or `base/<key>.ix1` exists, and checks
/// the compiled demand against the sampled admission capacity.
pub(super) async fn route(
    candidate: &Candidate<'_>,
    facts: NodeFacts<'_>,
    planner: &impl NodePlanner,
) -> Route {
    match compile(candidate, facts, planner).await {
        Ok(indexed) => Route::Indexed(Box::new(indexed)),
        Err(reason) => Route::Legacy(reason),
    }
}

/// Anything but NotFound keeps the legacy copy, including an unreadable path.
async fn absent(path: &std::path::Path, what: &str) -> Result<(), String> {
    match tokio::fs::symlink_metadata(path).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(format!("{what} already exists")),
        Err(error) => Err(format!("observing {what}: {error}")),
    }
}

async fn compile(
    candidate: &Candidate<'_>,
    facts: NodeFacts<'_>,
    planner: &impl NodePlanner,
) -> Result<IndexedRequest, String> {
    let eligible = eligible(candidate)?;
    let key = candidate.key;
    if facts.reserved_quality {
        return Err("a continuous family reserved this key's legacy directory".into());
    }
    // An existing legacy directory owns this key's playback: the legacy
    // path adopts or repairs it, and indexed output never shadows it.
    absent(&facts.base.join(key), "a legacy copy directory").await?;
    // Indexed output is rebuilt, never reattached. A same-boot retained or
    // closing `.ix1` would refuse the fresh owner's exclusive directory
    // creation only after admission, so it keeps the legacy copy instead.
    let output_path = facts.base.join(format!("{key}{INDEXED_OUTPUT_SUFFIX}"));
    absent(&output_path, "an earlier indexed output").await?;
    let Metric::Known(cpu_capacity) = facts.capacity.cpu_ns_per_second else {
        return Err("finite CPU capacity is unknown".into());
    };
    let unspent_cpu_ns_per_second = cpu_capacity.saturating_sub(facts.used.cpu_ns_per_second);
    if unspent_cpu_ns_per_second == 0 {
        return Err("no unspent hard CPU budget".into());
    }
    let recipe = candidate.recipe;
    let file = &recipe.file;
    let policy = crate::m7_copy::shipped_policy(candidate.plan.timescale);
    let memory = finite_profile::indexed_generation_limits(candidate.plan, &policy)?;
    let input = IndexedAvcPlanInput {
        plan: candidate.plan.clone(),
        index: eligible.index.clone(),
        video_init_contract_sha256: eligible.contract,
        cut_policy: policy,
        memory,
        diagnostic_bytes: finite_profile::INDEXED_DIAGNOSTIC_BYTES,
        metadata_bytes: finite_profile::INDEXED_METADATA_BYTES,
    };
    let (command, producer, binding) = SoftwareAvcCommand::compile_indexed_one_entry(
        file.clone(),
        eligible.source_version,
        facts.executable,
        facts.engine,
        facts.runtime_cache.to_owned(),
        input,
    )
    .map_err(|error| format!("compiling the indexed AVC command: {error}"))?;
    let recipe_source_binding = hex::encode(binding);
    if facts.failures.contains(key, &recipe_source_binding) {
        return Err("the indexed producer already failed on this source this boot".into());
    }
    let projected_metadata = finite_metadata::projected_requested_heap_bytes(
        recipe,
        Some(eligible.index),
        candidate.plan,
        key,
        &output_path,
    )
    .ok_or("indexed rendition metadata projection overflowed")?;
    let output = finite_profile::indexed_output_limits(
        candidate.plan,
        u64::try_from(projected_metadata)
            .ok()
            .filter(|bytes| *bytes > 0)
            .ok_or("indexed retained metadata projection overflows")?,
    )?;
    let native_plan = planner.native_plan(&command);
    let (native_handles, native_memory) = match &native_plan {
        Some(plan) => plan
            .requested_resources()
            .ok_or("indexed native demand overflows")?,
        None => (0, 0),
    };
    let known_memory = SoftwareVodRequest::known_memory_component(&command, &producer, &output, 0)
        .map_err(|error| format!("sizing the indexed memory component: {error}"))?;
    let demand = WorkloadDemand {
        resources: Metric::Known(ResourceVector {
            cpu_ns_per_second: unspent_cpu_ns_per_second.min(INDEXED_CPU_NS_PER_SECOND),
            peak_memory_bytes: known_memory
                .checked_add(native_memory)
                .ok_or("indexed memory demand overflows")?,
            handles: finite_profile::finite_handles(1, native_handles)?,
            processes: 1,
            hardware_slots: 0,
            tuner_slots: 0,
            scratch_bytes: output.reserved_storage_bytes,
        }),
        limit_epoch: facts.epoch,
        trial: false,
    };
    let mut request = SoftwareVodRequest {
        native_plan,
        continuous_entry_deadline: None,
        rebound: None,
        rendition_id: key.to_owned(),
        generation_epoch: SoftwareVodRequest::INITIAL_GENERATION_EPOCH,
        recipe_source_binding,
        command,
        producer,
        sources: vec![FiniteSourceRequest {
            path: file.path.clone(),
            media_file_id: file.id.to_string(),
            object_version: eligible.source_version.render_s1(),
            scanner_size: file.size,
            scanner_mtime: file.mtime,
        }],
        segment_count: 1,
        encoded_process_marker: false,
        demand,
        application_owner_bytes: 0,
        output,
        placement_observation: None,
    };
    let (owner_heap, output_heap) = planner.application_metadata(&request)?;
    finite_profile::charge_application_metadata(&mut request, key, owner_heap, output_heap)?;
    // The complete demand, metadata included, must fit the sampled capacity
    // now. The build's cache reservation may evict media; a request that
    // admission would refuse is sent to the legacy copy before it.
    let Metric::Known(resources) = request.demand.resources else {
        return Err("the indexed demand is not a known vector".into());
    };
    facts
        .capacity
        .admits_occupied(facts.used, resources)
        .map_err(|refusal| {
            format!("finite admission would refuse the indexed demand: {refusal:?}")
        })?;
    Ok(IndexedRequest {
        request,
        binding,
        projected_metadata,
    })
}

/// What the production caller does with a copy build.
pub(super) enum Outcome {
    Built(Arc<Rendition>),
    /// A refusal after an effect: the request fails like any finite build.
    Failed(String),
    /// Ineligible, or refused before any effect: build the legacy copy.
    Legacy(String),
}

/// Route one copy build, and build it indexed when it routes there. The
/// caller holds the key's rendition build gate.
pub(super) async fn build(
    shared: &Arc<Shared>,
    candidate: Candidate<'_>,
    settings: &VodSettings,
) -> Outcome {
    if let Err(reason) = eligible(&candidate) {
        return Outcome::Legacy(reason.to_owned());
    }
    let Some(runtime) = shared.resource_runtime.as_ref() else {
        return Outcome::Legacy("no finite resource runtime".into());
    };
    // Without the contained producer root no finite command can be planned
    // here: decide that before any capture, fence or admission refresh.
    if !runtime.has_finite_native_root() {
        return Outcome::Legacy("this node has no contained finite producer".into());
    }
    let key = candidate.key;
    let reserved_quality = match shared.store.quality_reserved_intervals(key).await {
        Ok(intervals) => !intervals.is_empty(),
        Err(error) => {
            return Outcome::Legacy(format!("reading continuous media dependencies: {error}"))
        }
    };
    let started = Instant::now();
    let mut admission_deadline =
        crate::media_pool::create_stage_deadline(settings.materialize_budget).into_std();
    let continuous_entry_deadline = crate::media_pool::create_continuous_entry_deadline();
    let original_policy_cutoff = match continuous_entry_deadline.as_ref() {
        Some(cutoff) => match cutoff.monotonic_cutoff() {
            Ok(original) => {
                admission_deadline = admission_deadline.min(original);
                original
            }
            Err(error) => {
                return Outcome::Legacy(format!("the original prepare cutoff: {error}"));
            }
        },
        None => started,
    };
    // The copy producer's own executable and loader closure: no encoding
    // carries them, so capture them here. Both captures reuse the process's
    // retained attestations and rehash only a changed object.
    let captured = tokio::time::timeout_at(admission_deadline.into(), async {
        let executable = crate::ffmpeg::EncodedExecutable::capture().await?;
        let plan = executable.finite_software_plan()?;
        let engine = crate::ffmpeg::EncodedEngine::capture(None).await?;
        let snapshot = engine.finite_software_snapshot(&executable)?;
        Ok::<_, String>((plan, snapshot))
    })
    .await;
    let (executable, engine) = match captured {
        Ok(Ok(captured)) => captured,
        Ok(Err(error)) => {
            return Outcome::Legacy(format!("capturing the copy executable: {error}"))
        }
        Err(_) => return Outcome::Legacy("capturing the copy executable timed out".into()),
    };
    // The frozen version must still name the live object; a changed source
    // refuses here exactly as the legacy build's own fence will.
    match crate::fragment_index_cluster::open_source_fence(
        &candidate.recipe.file,
        candidate.recipe.source_object_version.as_deref(),
    )
    .await
    {
        Ok(fence) => drop(fence),
        Err(error) => return Outcome::Legacy(error),
    }
    let epoch = match runtime.refresh_admission_capacity(admission_deadline).await {
        Ok(epoch) => epoch,
        Err(error) => return Outcome::Legacy(format!("observing finite admission: {error:?}")),
    };
    let accounting = match runtime.accounting() {
        Ok(accounting) => accounting,
        Err(error) => return Outcome::Legacy(format!("reading finite admission: {error:?}")),
    };
    if accounting.limit_epoch != epoch {
        return Outcome::Legacy("finite admission capacity changed while sampling".into());
    }
    let facts = NodeFacts {
        base: &shared.base,
        runtime_cache: &shared.runtime_cache,
        reserved_quality,
        epoch,
        capacity: accounting.capacity,
        used: accounting.used,
        executable,
        engine,
        failures: &shared.indexed_failures,
    };
    let indexed = match route(&candidate, facts, &**runtime).await {
        Route::Indexed(indexed) => indexed,
        Route::Legacy(reason) => return Outcome::Legacy(reason),
    };
    let IndexedRequest {
        mut request,
        binding,
        projected_metadata,
    } = *indexed;
    if request.native_plan.is_none() {
        return Outcome::Legacy("the contained finite producer cannot bound this command".into());
    }
    tracing::debug!(
        target: "plurxd::vodserve",
        rendition = %key,
        binding = %hex::encode(binding),
        "copy rendition routes through the indexed AVC finite producer"
    );
    request.continuous_entry_deadline = continuous_entry_deadline;
    match finite_software::build_indexed(
        shared,
        key,
        candidate.index.cloned(),
        candidate.recipe.clone(),
        candidate.plan.clone(),
        settings,
        finite_software::IndexedBuild {
            request,
            epoch,
            admission_deadline,
            original_policy_cutoff,
            projected_metadata,
        },
    )
    .await
    {
        Ok(rendition) => Outcome::Built(rendition),
        Err(failure) if failure.before_effect => Outcome::Legacy(failure.message),
        Err(failure) => {
            shared.indexed_failures.record(key, &hex::encode(binding));
            Outcome::Failed(failure.message)
        }
    }
}

/// The indexed builder's concrete future frame, charged beside the driver
/// like the encoded builder's (see `projected_driver_future_bytes`).
pub(super) fn build_frame_bytes() -> usize {
    fn frame_bytes<F: std::future::Future<Output = Outcome>>(
        _: fn(&'static Arc<Shared>, Candidate<'static>, &'static VodSettings) -> F,
    ) -> usize {
        std::mem::size_of::<F>()
    }
    frame_bytes(build)
}

#[cfg(test)]
#[path = "tests/finite_indexed.rs"]
pub(super) mod tests;
