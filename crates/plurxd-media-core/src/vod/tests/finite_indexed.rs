//! AC-3: the pure indexed routing rule. No native root, store or producer:
//! each case compiles (or refuses) a request against fixed node facts and
//! observes only the two directories the rule reads. The fixture builders
//! are shared with the Linux integration cases in `tests/finite_software.rs`,
//! which drive the same requests through the real build tail.

use super::{route, Candidate, IndexedFailures, NodeFacts, NodePlanner, Route};
use super::{Recipe, SegmentPlan};
use plurx_core::adaptive_resources::runtime::finite_vod::{
    FiniteEngineSnapshot, FiniteNativePlan, SoftwareAvcCommand, SoftwareAvcExecutable,
    SoftwareVodRequest,
};
use plurx_core::adaptive_resources::{ResourceCapacity, ResourceVector};
use plurx_core::process::observation::Metric;
use plurx_core::segplan::{FragmentIndex, IndexRow, TrackDurations};
use plurx_core::source_identity::SourceIdentity;
use plurx_core::transcode::CopyVideoOptions;
use std::path::{Path, PathBuf};

const TIMESCALE: u32 = 90_000;
const KEY: &str = "copy-indexed-fixture";

/// Fixed answers for a node without a native root: the rule is exercised
/// without launching or reserving anything.
struct FixedPlanner;

impl NodePlanner for FixedPlanner {
    fn native_plan(&self, _: &SoftwareAvcCommand) -> Option<FiniteNativePlan> {
        None
    }

    fn application_metadata(&self, _: &SoftwareVodRequest) -> Result<(usize, usize), String> {
        Ok((4096, 4096))
    }
}

fn source_version() -> SourceIdentity {
    SourceIdentity::from_fields(7, 11, 4_096, 1_700_000_000, 0, 1_700_000_000, 0)
}

fn source_file(root: &Path) -> plurx_core::domain::MediaFile {
    let mut file =
        super::super::copy_preparation_fixture::media_file_at(root.join("source.mp4"), 1_000);
    let version = source_version();
    file.video_codec = Some("h264".into());
    file.size = i64::try_from(version.size).expect("fixture size");
    file.mtime = version.mtime;
    file
}

/// A sealed indexed AVC copy index: one clean row per duration, zero origin.
fn index_for(file: &plurx_core::domain::MediaFile, seconds: &[u64]) -> FragmentIndex {
    sealed_index(file, source_version(), seconds)
}

/// A sealed indexed AVC copy index for `file` at `version`.
pub(in crate::vodserve) fn sealed_index(
    file: &plurx_core::domain::MediaFile,
    version: SourceIdentity,
    seconds: &[u64],
) -> FragmentIndex {
    let video = CopyVideoOptions::new(false, false);
    let source = plurx_core::segplan::SourceIdentity::new(
        version.size,
        version.mtime,
        plurx_core::segplan::argv_fingerprint(&plurx_core::transcode::indexed_copy_video_args(
            file, video,
        )),
    );
    let mut dts = 0;
    let rows = seconds
        .iter()
        .map(|seconds| {
            let duration = seconds * u64::from(TIMESCALE);
            let row = IndexRow {
                dts,
                first_cto: None,
                duration,
                bytes: 4_096,
                video_bytes: 4_096,
                class: plurx_core::fmp4::CutClass::CleanIdr,
            };
            dts += duration;
            row
        })
        .collect();
    let mut index = FragmentIndex::new(TIMESCALE, rows, "ab".repeat(32), source);
    index.promotion.indexed_hdr10_metadata = true;
    index
}

pub(in crate::vodserve) fn plan_for(index: &FragmentIndex, seconds: &[u64]) -> SegmentPlan {
    let video_ms = i64::try_from(seconds.iter().sum::<u64>() * 1_000).expect("fixture duration");
    plurx_core::segplan::plan_copy(
        index,
        &crate::m7_copy::shipped_policy(TIMESCALE),
        &TrackDurations {
            video_ms,
            audio_ms: 0,
            audio_bits_per_second: 0,
        },
    )
}

fn recipe_for(file: plurx_core::domain::MediaFile, contract: &str) -> Recipe {
    copy_recipe(file, source_version(), contract)
}

/// An indexed-eligible copy recipe for `file` frozen at `version`.
pub(in crate::vodserve) fn copy_recipe(
    file: plurx_core::domain::MediaFile,
    version: SourceIdentity,
    contract: &str,
) -> Recipe {
    Recipe {
        source_telemetry: false,
        retained_logical: None,
        measured_candidate: None,
        file,
        audio_index: None,
        aac: false,
        audio_delivery: None,
        audio_excluded: false,
        video: CopyVideoOptions::new(false, false),
        dv_refit_gain: None,
        source_object_version: Some(version.render_s1()),
        cluster_cache_key: None,
        copy_index_init_contract: Some(contract.to_owned()),
        split_video_index_artifact: None,
        encoding: None,
    }
}

/// Ample known capacity with nothing used.
fn roomy() -> (ResourceCapacity, ResourceVector) {
    let capacity = ResourceCapacity {
        cpu_ns_per_second: Metric::Known(4_000_000_000),
        memory_bytes: Metric::Known(64 << 30),
        handles: Metric::Known(65_536),
        kernel_tasks: Metric::Known(4_096),
        processes: Metric::Known(64),
        hardware_slots: Metric::Known(0),
        tuner_slots: Metric::Known(0),
        scratch_bytes: Metric::Known(1 << 40),
    };
    (capacity, ResourceVector::default())
}

fn facts(base: &Path) -> NodeFacts<'_> {
    let (capacity, used) = roomy();
    fixed_facts(base, base, 1, capacity, used)
}

/// No indexed failure recorded: the facts every fixture starts from.
static NO_FAILURES: std::sync::LazyLock<IndexedFailures> =
    std::sync::LazyLock::new(IndexedFailures::default);

/// Node facts with a fixed executable and loader snapshot, so a request
/// compiles without capturing the host's FFmpeg.
pub(in crate::vodserve) fn fixed_facts<'a>(
    base: &'a Path,
    runtime_cache: &'a Path,
    epoch: u64,
    capacity: ResourceCapacity,
    used: ResourceVector,
) -> NodeFacts<'a> {
    NodeFacts {
        base,
        runtime_cache,
        reserved_quality: false,
        epoch,
        capacity,
        used,
        executable: SoftwareAvcExecutable::new(
            PathBuf::from("/usr/bin/ffmpeg"),
            SourceIdentity::from_fields(1, 3, 1_024, 1, 0, 1, 0),
            &"cd".repeat(32),
        )
        .expect("fixture executable plan"),
        engine: FiniteEngineSnapshot::from_captured(
            &[(
                PathBuf::from("/usr/lib/libavformat.so"),
                "1:4:1024:1:0:1:0".into(),
            )],
            None,
        )
        .expect("fixture engine fence"),
        failures: &NO_FAILURES,
    }
}

static ADMISSION: crate::vodencode::FiniteAdmissionRequest =
    crate::vodencode::FiniteAdmissionRequest {
        priority: crate::admission::Priority::Live,
        prepared: None,
        start_seconds: 0.0,
        successor: None,
    };

async fn route_fixture(base: &Path, seconds: &[u64], contract: &str) -> Route {
    let file = source_file(base);
    let index = index_for(&file, seconds);
    let plan = plan_for(&index, seconds);
    let recipe = recipe_for(file, contract);
    let candidate = Candidate {
        key: KEY,
        recipe: &recipe,
        index: Some(&index),
        plan: &plan,
        private: false,
        ephemeral: false,
        admission: &ADMISSION,
    };
    route(&candidate, facts(base), &FixedPlanner).await
}

fn legacy_reason(route: Route) -> String {
    match route {
        Route::Legacy(reason) => reason,
        Route::Indexed(_) => panic!("expected the legacy copy"),
    }
}

pub(in crate::vodserve) fn sealed_contract() -> String {
    "0123456789abcdef".repeat(4)
}

#[tokio::test]
async fn eligible_one_entry_copy_routes_indexed_with_its_command_binding() {
    let root = tempfile::tempdir().expect("fixture root");
    let base = root.path();
    let indexed = match route_fixture(base, &[1], &sealed_contract()).await {
        Route::Indexed(indexed) => indexed,
        Route::Legacy(reason) => panic!("eligible copy kept the legacy copy: {reason}"),
    };
    let request = &indexed.request;
    assert_eq!(request.recipe_source_binding, hex::encode(indexed.binding));
    assert_eq!(request.rendition_id, KEY);
    assert_eq!(request.output_directory_name(), format!("{KEY}.ix1"));
    assert_eq!(request.segment_count, 1);
    assert!(!request.encoded_process_marker);
    assert_eq!(
        request.generation_epoch,
        SoftwareVodRequest::INITIAL_GENERATION_EPOCH
    );
    assert_eq!(request.sources.len(), 1);
    assert_eq!(
        request.sources[0].object_version,
        source_version().render_s1()
    );
    assert!(indexed.projected_metadata > 0);
    // The same inputs bind the same command.
    let again = match route_fixture(base, &[1], &sealed_contract()).await {
        Route::Indexed(indexed) => indexed,
        Route::Legacy(reason) => panic!("second route kept the legacy copy: {reason}"),
    };
    assert_eq!(again.binding, indexed.binding);
    // Routing observes; it never creates either output directory.
    assert!(!base.join(KEY).exists());
    assert!(!base.join(format!("{KEY}.ix1")).exists());
}

/// A source the indexed producer failed on this boot builds the legacy copy,
/// which served it before indexed routing; a failure recorded for another
/// binding of the same key (a changed source or contract) does not.
#[tokio::test]
async fn a_recorded_indexed_failure_routes_that_source_legacy_and_creates_nothing() {
    let root = tempfile::tempdir().expect("fixture root");
    let base = root.path();
    let binding = match route_fixture(base, &[1], &sealed_contract()).await {
        Route::Indexed(indexed) => hex::encode(indexed.binding),
        Route::Legacy(reason) => panic!("eligible copy kept the legacy copy: {reason}"),
    };
    let file = source_file(base);
    let index = index_for(&file, &[1]);
    let plan = plan_for(&index, &[1]);
    let recipe = recipe_for(file, &sealed_contract());
    let candidate = Candidate {
        key: KEY,
        recipe: &recipe,
        index: Some(&index),
        plan: &plan,
        private: false,
        ephemeral: false,
        admission: &ADMISSION,
    };

    let other = IndexedFailures::default();
    other.record(KEY, &"00".repeat(32));
    let mut facts_other = facts(base);
    facts_other.failures = &other;
    assert!(
        matches!(
            route(&candidate, facts_other, &FixedPlanner).await,
            Route::Indexed(_)
        ),
        "a failure of another binding must not refuse this source"
    );

    let failed = IndexedFailures::default();
    failed.record(KEY, &binding);
    let mut facts_failed = facts(base);
    facts_failed.failures = &failed;
    let reason = legacy_reason(route(&candidate, facts_failed, &FixedPlanner).await);
    assert!(reason.contains("already failed on this source"), "{reason}");
    assert!(!base.join(KEY).exists());
    assert!(!base.join(format!("{KEY}.ix1")).exists());
}

#[tokio::test]
async fn an_existing_legacy_directory_routes_legacy() {
    let root = tempfile::tempdir().expect("fixture root");
    let base = root.path();
    std::fs::create_dir(base.join(KEY)).expect("pre-created legacy directory");
    let reason = legacy_reason(route_fixture(base, &[1], &sealed_contract()).await);
    assert!(reason.contains("legacy copy directory"), "{reason}");
    assert!(!base.join(format!("{KEY}.ix1")).exists());
}

/// The open risk: a same-boot retained `<key>.ix1` would refuse a fresh
/// indexed owner's exclusive directory creation only after admission. The
/// rule refuses before anything is reserved and leaves the retained output
/// untouched. That the same call then builds a playable legacy copy is
/// `vodserve::tests::pre_effect_indexed_refusals_build_the_legacy_copy_in_the_same_call`
/// (Linux, cluster integration).
#[tokio::test]
async fn a_retained_indexed_output_routes_legacy() {
    let root = tempfile::tempdir().expect("fixture root");
    let base = root.path();
    std::fs::create_dir(base.join(format!("{KEY}.ix1"))).expect("retained indexed output");
    let reason = legacy_reason(route_fixture(base, &[1], &sealed_contract()).await);
    assert!(reason.contains("earlier indexed output"), "{reason}");
    assert!(!base.join(KEY).exists());
    assert!(base.join(format!("{KEY}.ix1")).is_dir());
}

/// A demand the admission ledger would refuse keeps the legacy copy before
/// the build's cache reservation, which may evict media, is ever asked.
#[tokio::test]
async fn a_demand_beyond_sampled_capacity_routes_legacy_before_any_reservation() {
    let root = tempfile::tempdir().expect("fixture root");
    let base = root.path();
    let file = source_file(base);
    let index = index_for(&file, &[1]);
    let plan = plan_for(&index, &[1]);
    let recipe = recipe_for(file, &sealed_contract());
    let candidate = Candidate {
        key: KEY,
        recipe: &recipe,
        index: Some(&index),
        plan: &plan,
        private: false,
        ephemeral: false,
        admission: &ADMISSION,
    };
    let (mut capacity, used) = roomy();
    capacity.memory_bytes = Metric::Known(1 << 20);
    let reason = legacy_reason(
        route(
            &candidate,
            fixed_facts(base, base, 1, capacity, used),
            &FixedPlanner,
        )
        .await,
    );
    assert!(reason.contains("would refuse"), "{reason}");
    assert!(reason.contains("Memory"), "{reason}");
    // Occupancy counts: the same capacity, already used, refuses too.
    let (capacity, mut used) = roomy();
    used.scratch_bytes = 1 << 40;
    let reason = legacy_reason(
        route(
            &candidate,
            fixed_facts(base, base, 1, capacity, used),
            &FixedPlanner,
        )
        .await,
    );
    assert!(reason.contains("Scratch"), "{reason}");
    assert!(!base.join(KEY).exists());
    assert!(!base.join(format!("{KEY}.ix1")).exists());
}

/// The storage reservation is one media file of the plan's largest entry
/// plus the small init and identity objects and fixed charges, not a
/// multiple of the title, and it still covers every file at core's charge.
#[test]
fn indexed_storage_reserves_one_media_file_and_small_fixed_objects() {
    let root = tempfile::tempdir().expect("fixture root");
    let file = source_file(root.path());
    let index = index_for(&file, &[1]);
    let plan = plan_for(&index, &[1]);
    let limits = super::finite_profile::indexed_output_limits(&plan, 4096).expect("limits");
    let media = limits.one_file_logical_bytes;
    assert!(media >= plurx_core::vod_generation::copy_parser_input_bytes(&plan) as u64);
    let storage_for = |end: u64| {
        end.div_ceil(limits.allocation_unit_bytes) * limits.allocation_unit_bytes
            + limits.per_object_reserve_bytes
    };
    // Core refuses a plan whose reservation cannot hold one whole file.
    assert!(
        limits.reserved_storage_bytes
            >= storage_for(media)
                + limits.child_directory_reserve_bytes
                + limits.parent_entry_reserve_bytes
    );
    // Every file the writer can publish fits the logical and storage bounds.
    assert!(limits.resident_logical_bytes >= media + (4 << 20) + (64 << 10));
    assert!(
        limits.reserved_storage_bytes
            >= storage_for(media) + storage_for(4 << 20) + storage_for(64 << 10)
    );
    // ...and the init and identity objects add a few MiB, not media files.
    assert!(
        limits.reserved_storage_bytes < storage_for(media) + (8 << 20),
        "{} reserves more than one media file plus fixed objects",
        limits.reserved_storage_bytes
    );
}

#[tokio::test]
async fn a_two_entry_plan_routes_legacy() {
    let root = tempfile::tempdir().expect("fixture root");
    let base = root.path();
    let file = source_file(base);
    let index = index_for(&file, &[3, 3]);
    assert_eq!(
        plan_for(&index, &[3, 3]).len(),
        2,
        "fixture plans two entries"
    );
    let reason = legacy_reason(route_fixture(base, &[3, 3], &sealed_contract()).await);
    assert!(reason.contains("one entry"), "{reason}");
}

#[tokio::test]
async fn a_malformed_contract_routes_legacy_and_creates_nothing() {
    let root = tempfile::tempdir().expect("fixture root");
    let base = root.path();
    for contract in ["", "not-a-digest", &"0123456789ABCDEF".repeat(4)] {
        let reason = legacy_reason(route_fixture(base, &[1], contract).await);
        assert!(reason.contains("init contract"), "{reason}");
        assert!(!base.join(KEY).exists());
        assert!(!base.join(format!("{KEY}.ix1")).exists());
    }
}
