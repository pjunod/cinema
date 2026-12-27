#![cfg(test)]

#[cfg(target_os = "linux")]
#[path = "../source_actor/restart_admission_tests.rs"]
mod restart_admission_tests;

#[cfg(target_os = "linux")]
#[path = "../source_actor/settlement_tests.rs"]
mod settlement_tests;

#[cfg(target_os = "linux")]
#[path = "source_fixed_native.rs"]
mod fixed_native;

use super::*;
use crate::http::hls::PreparedSourcePlaybackResponse as _;
use crate::http::shared_source_playback::source_voter_fixture;
#[cfg(target_os = "linux")]
use plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED;
use plurx_core::sharing_resources::SharingHlsResource;
use plurx_core::sharing_source_sessions::{
    SourceDispatchAssignment, SourceIngressAdmissionPermission, SourceReleaseOutcome,
    SourceWriteAuthorityRead,
};
use plurx_core::store::{keys, Store};
use plurx_core::transcode::{EncoderCaps, Pipeline};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One complete planning inventory read beside a live Source owner task.
///
/// The production read never waits: it answers `None` while the owner task
/// holds the book or a bundle, which says nothing about the counts. Only that
/// is retried; the first complete inventory goes to the caller's assertions.
#[cfg(target_os = "linux")]
async fn planning_inventory(
    runtime: &plurx_core::adaptive_resources::runtime::NodeResourceRuntime,
    deadline: Instant,
    what: &str,
) -> plurx_core::adaptive_resources::runtime::PlanningOwnershipDiagnostics {
    loop {
        if let Some(counts) = runtime.planning_ownership_diagnostics() {
            return counts;
        }
        assert!(
            Instant::now() < deadline,
            "FAILURE watchdog: planning inventory stayed busy: {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// This fixture boots the production one-voter selector. Candidate installation
/// and explicit capability seeding are test setup, not rolling-upgrade proof.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_preadmission_owns_real_capacity_before_activation_and_queue() {
    Box::pin(source_copy_preadmission_fixture(0)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_attachment_registers_current_producer_and_reaps_owned_permit() {
    Box::pin(source_copy_preadmission_fixture(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_actor_survives_waiter_cancellation_and_holds_capacity_through_body_retirement()
{
    Box::pin(source_copy_preadmission_fixture(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_actor_failed_physical_admission_releases_only_owned_no_spawn_assignment() {
    Box::pin(source_copy_preadmission_fixture(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_actor_stops_owned_renewal_after_actual_viewer_idle_reap() {
    Box::pin(source_copy_preadmission_fixture(4)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_actor_builds_cold_index_under_actual_owned_admission() {
    Box::pin(source_copy_preadmission_fixture(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_cold_index_owned_child_survives_cancelled_waiter_and_revoke() {
    Box::pin(source_copy_preadmission_fixture(6)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_cold_index_refuses_sharing_off_before_actual_child() {
    Box::pin(source_copy_preadmission_fixture(7)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_cold_index_retains_actual_permit_after_injected_wait_failure() {
    Box::pin(source_copy_preadmission_fixture(8)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_cold_index_refuses_expired_original_observation_before_child() {
    Box::pin(source_copy_preadmission_fixture(9)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_factory_refusal_returns_exact_invocation_receipt_before_admission() {
    Box::pin(source_copy_preadmission_fixture(48)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_factory_refuses_unbound_normalized_preparation_before_admission() {
    Box::pin(source_copy_preadmission_fixture(49)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_factory_refuses_permission_from_another_actual_registry_boot() {
    Box::pin(source_copy_preadmission_fixture(50)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_ingress_permission_refuses_empty_ledger_before_factory() {
    Box::pin(source_copy_preadmission_fixture(51)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_producer_preparation_requires_fresh_unsealed_ingress_permission() {
    Box::pin(source_copy_preadmission_fixture(52)).await;
}

/// The first range's bootstrap spawns after the probe and census, which take
/// longer than a member observation lives on a loaded host. Its authority
/// carries the ingress permission refreshed for that spawn, not the one the
/// actor retained when it was created, so a slow preparation still spawns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_preparing_bootstrap_outlives_the_retained_ingress_observation() {
    Box::pin(source_copy_preadmission_fixture(64)).await;
}

/// A non-growing Source start that is refused at a stage whose error used to
/// be discarded records the stage and the underlying error it logs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_non_growing_source_start_records_its_stage_and_reason() {
    Box::pin(source_copy_preadmission_fixture(
        SOURCE_FIXTURE_REFUSED_START_BUDGET,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_retained_permission_survives_zero_open_connections_and_reconnect() {
    Box::pin(source_copy_preadmission_fixture(54)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_retired_predecessor_cannot_invalidate_surviving_owner_generation_permission() {
    Box::pin(source_copy_preadmission_fixture(53)).await;
}

fn source_fixture_state() -> Arc<crate::state::AppState> {
    Arc::new(crate::http::source_actor_test_state())
}

fn source_fixture_store(
    config: &plurx_core::config::Config,
) -> std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = Result<
                    plurx_core::cluster::migration::SelectedStore,
                    plurx_core::error::StoreError,
                >,
            > + Send
            + '_,
    >,
> {
    Box::pin(async move {
        // Only private, pre-admission Store bootstrap uses the daemon-main
        // debug-frame allowance. Source factory/native work still runs on
        // the ORIGINAL runtime's ordinary worker stacks after this returns.
        // Construct the actual selector future INSIDE the owned thread.
        let runtime = tokio::runtime::Handle::current();
        assert!(
            matches!(
                runtime.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
            ),
            "Source fixture bootstrap requires its original multithread runtime"
        );
        std::thread::scope(|scope| {
            let bootstrap = std::thread::Builder::new()
                .name("source-fixture-store-bootstrap".into())
                .stack_size(8 * 1024 * 1024)
                .spawn_scoped(scope, move || {
                    runtime.block_on(Box::pin(
                        crate::sharing_fixture_clock::select_applied_singleton(config),
                    ))
                })
                .expect("owned Source fixture Store bootstrap thread");
            // No cancellable await or detached owner exists between launch
            // and positive join. Scope also joins if this parent unwinds.
            match bootstrap.join() {
                Ok(result) => result,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        })
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn source_unknown_local_register_actual_closure_and_exact_ack_clear_pending_before_new_driver(
) {
    Box::pin(source_copy_preadmission_fixture(55)).await;
}
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_original_p_open_inputs_cancelled_waiter_replays_same_m_and_cleanup() {
    Box::pin(source_copy_preadmission_fixture_with_fixed(12, Some(0))).await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_selected_software_actor_uses_original_p_and_retains_m_through_media_retirement() {
    Box::pin(source_copy_preadmission_fixture_with_fixed(12, Some(1))).await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_original_p_native_collector_cancellation_joins_same_cleanup_before_source_release()
{
    Box::pin(source_copy_preadmission_fixture_with_fixed(12, Some(2))).await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_actual_expired_planning_and_stale_direct_refusals_hold_no_reservation() {
    Box::pin(source_copy_preadmission_fixture_with_fixed(12, Some(3))).await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_actual_application_lease_refusal_retires_same_original_planning_owner() {
    Box::pin(source_copy_preadmission_fixture_with_fixed(12, Some(4))).await;
}

async fn source_copy_preadmission_fixture(mode: u8) {
    source_copy_preadmission_fixture_with_fixed(mode, None).await;
}

async fn source_copy_preadmission_fixture_with_fixed(mode: u8, fixed_case: Option<u8>) {
    source_copy_preadmission_fixture_with_restart(mode, fixed_case, None).await;
}

async fn source_copy_preadmission_fixture_with_restart(
    mode: u8,
    fixed_case: Option<u8>,
    restart_case: Option<u8>,
) {
    Box::pin(source_copy_preadmission_fixture_with_video(
        mode,
        SourceFixtureVideo::H264,
        fixed_case,
        restart_case,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_actor_builds_cold_hdr10_hevc_index_and_serves_hdr10_bytes() {
    Box::pin(source_copy_preadmission_fixture_with_hdr10(
        5,
        SourceFixtureVideo::Hdr10,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_cold_hdr10_index_survives_cancelled_waiter_and_settles_on_revoke() {
    Box::pin(source_copy_preadmission_fixture_with_hdr10(
        6,
        SourceFixtureVideo::Hdr10,
    ))
    .await;
}

#[derive(Clone, Copy)]
enum SourceFixtureVideo {
    H264,
    Hdr10,
    Hdr10Promotion,
    Hdr10Retention,
    /// An HDR10 source whose second half redefines PPS 0 (other chroma QP
    /// offsets), the chunk-encoded WEB-DL shape, with no census recorded: the
    /// first play of the title anywhere is this shared one.
    Hdr10UncensusedVarying,
    /// The HDR10 source scanned as Dolby Vision Profile 8.1 on a node with
    /// `dovi_rpu`, started by an HDR10 player: the planner strips to the
    /// HDR10 base. The generated stream carries no RPU (no fixture encoder
    /// writes one), so this proves the Source's cold Dolby Vision strip
    /// index and HDR10 delivery are wired, not RPU removal itself.
    DolbyVisionStrip,
    /// The HDR10 source scanned as Dolby Vision Profile 5 (no compatible
    /// base) on a node with the boot-proved RPU renderer, started as an encode:
    /// the Source runs the per-source pixel proof as its own children.
    DolbyVisionProfile5,
}

/// The actor mode that pauses a Source's own Profile 5 pixel-proof child.
const SOURCE_FIXTURE_PROFILE5_PROOF: u8 = 66;
const SOURCE_FIXTURE_PROCESSED_SETTLEMENT: u8 = 67;
const SOURCE_FIXTURE_PROCESSED_DEADLINE: u8 = 68;
const SOURCE_FIXTURE_PROCESSED_ADMIN_STOP: u8 = 69;
/// The non-growing owner's start budget read fails (VOD presentation off).
const SOURCE_FIXTURE_REFUSED_START_BUDGET: u8 = 70;
/// Encoded planning held past the retained observation's age, with the
/// purpose capability gone when it resumes.
#[cfg(target_os = "linux")]
const SOURCE_FIXTURE_AGED_PLANNING_LOST_FLOOR: u8 = 71;

/// Modes whose encoded planning runs under the fixed P/M owner on Linux.
fn source_fixture_fixed_planning(mode: u8) -> bool {
    #[cfg(target_os = "linux")]
    if mode == SOURCE_FIXTURE_AGED_PLANNING_LOST_FLOOR {
        return true;
    }
    (12..=20).contains(&mode)
}

/// Activity is visible under the admitted Source owner before any processed
/// Start publishes, and its admin Stop waits for the owned child and reader.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admin_stop_of_a_source_processed_session_settles_and_ends_the_start() {
    Box::pin(source_copy_preadmission_fixture_with_hdr10(
        SOURCE_FIXTURE_PROCESSED_ADMIN_STOP,
        SourceFixtureVideo::DolbyVisionStrip,
    ))
    .await;
}

/// A real Source Store assignment drives the detached processed operation;
/// its receipt cannot be used for a different live assignment. The operation
/// must also wait for its actual child and reader before issuing that receipt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_processed_settlement_of_another_assignment_is_a_mismatch() {
    Box::pin(source_copy_preadmission_fixture_with_hdr10(
        SOURCE_FIXTURE_PROCESSED_SETTLEMENT,
        SourceFixtureVideo::H264,
    ))
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_processed_trial_past_its_deadline_releases_the_preparation_slot() {
    Box::pin(source_copy_preadmission_fixture_with_hdr10(
        SOURCE_FIXTURE_PROCESSED_DEADLINE,
        SourceFixtureVideo::H264,
    ))
    .await;
}

/// Modes whose Source owns native subtitles.
fn source_fixture_native(mode: u8) -> bool {
    mode >= 21
        && !source_fixture_fixed_planning(mode)
        && !matches!(
            mode,
            SOURCE_FIXTURE_PROFILE5_PROOF
                | SOURCE_FIXTURE_PROCESSED_SETTLEMENT
                | SOURCE_FIXTURE_PROCESSED_DEADLINE
                | SOURCE_FIXTURE_PROCESSED_ADMIN_STOP
        )
}

/// Modes whose prepared recipe is an encode.
fn source_fixture_encoded(mode: u8) -> bool {
    source_fixture_fixed_planning(mode)
        || matches!(mode, 29 | 31 | 58 | SOURCE_FIXTURE_PROFILE5_PROOF)
}

/// The Source runs a Profile 5 encode's pixel proof as its own child, under
/// its copy permit and file fence: the child is listed in Activity →
/// Processes under the Source purpose with a Stop, it holds the start's CPU
/// admission, a revocation while it runs leaves nothing published, and
/// retirement settles only after the child is reaped. An interrupted proof
/// is not a verdict, so nothing is remembered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_profile5_proof_runs_under_source_custody_and_settles_on_revoke() {
    Box::pin(source_copy_preadmission_fixture_with_hdr10(
        SOURCE_FIXTURE_PROFILE5_PROOF,
        SourceFixtureVideo::DolbyVisionProfile5,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_actor_builds_cold_dolby_vision_strip_index_and_serves_hdr10_bytes() {
    if !crate::ffmpeg::has_dovi_rpu().await {
        eprintln!("SKIP: this ffmpeg has no dovi_rpu bitstream filter to strip with");
        return;
    }
    Box::pin(source_copy_preadmission_fixture_with_hdr10(
        5,
        SourceFixtureVideo::DolbyVisionStrip,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_cold_hdr10_index_matches_probe_selected_promotion_recipe() {
    Box::pin(source_copy_preadmission_fixture_with_hdr10(
        5,
        SourceFixtureVideo::Hdr10Promotion,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_cold_hdr10_index_matches_probe_selected_retention_recipe() {
    Box::pin(source_copy_preadmission_fixture_with_hdr10(
        5,
        SourceFixtureVideo::Hdr10Retention,
    ))
    .await;
}

/// A Source-first copy of a title that redefines its parameter sets measures
/// the census under the Source's own owner and keeps them. Before, the Source
/// read the stored probe as it stood, so with no census its copy deleted the
/// in-band VPS/SPS/PPS: the cold index refused the configuration change and
/// the title could not be copied from the Source at all until some local play
/// or index pass measured it. Recording the census here also leaves the
/// grant's witnessed revision standing, which the later activation checks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_first_copy_of_an_uncensused_varying_hevc_title_keeps_its_parameter_sets() {
    Box::pin(source_copy_preadmission_fixture_with_hdr10(
        5,
        SourceFixtureVideo::Hdr10UncensusedVarying,
    ))
    .await;
}

async fn source_fixture_probe(file: &std::path::Path) -> std::process::Output {
    tokio::process::Command::new(crate::ffmpeg::ffprobe_bin())
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-show_chapters",
            "-of",
            "json",
        ])
        .arg(file)
        .output()
        .await
        .expect("actual scan fixture probe")
}

async fn source_copy_preadmission_fixture_with_hdr10(mode: u8, video: SourceFixtureVideo) {
    Box::pin(source_copy_preadmission_fixture_with_video(
        mode, video, None, None,
    ))
    .await;
}

async fn source_copy_preadmission_fixture_with_video(
    mode: u8,
    video: SourceFixtureVideo,
    fixed_case: Option<u8>,
    restart_case: Option<u8>,
) {
    let hdr10 = !matches!(video, SourceFixtureVideo::H264);
    use crate::http::hls::{prepare_source_playback, CreateSession};
    use crate::transcode::source_playback::SourcePlaybackTarget;
    use plurx_core::{
        config::Config,
        domain::{ItemKind, LibraryKind, NewItem, NewLibrary},
        sharing::{new_secret, secret_hash, InvitationRecord, SecretDomain, ShareClaim, SourceId},
        sharing_catalogue_details::CatalogueRevisionKey,
        sharing_source_sessions::*,
        store::sharing_catalogue_details::SourceDetailsRead,
    };
    let _fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    let directory = crate::test_tempdir().expect("actual Source root");
    eprintln!("Source fixture: actual standalone selection");
    let mut config = Config::default();
    config.storage.data_dir = directory.path().join("database");
    // The voter binds after asynchronous store initialization; owning the
    // sockets until it serves on them keeps another fixture off its ports.
    let raft = std::net::TcpListener::bind("127.0.0.1:0").expect("Source fixture Raft listener");
    let api = std::net::TcpListener::bind("127.0.0.1:0").expect("Source fixture API listener");
    config.cluster.raft_bind = raft.local_addr().expect("Source fixture Raft address");
    config.cluster.api_bind = api.local_addr().expect("Source fixture API address");
    config.cluster.listeners = plurx_core::config::ClusterListeners::owned(raft, api);
    config.cluster.advertise_host = "localhost".into();
    crate::canonicalize_storage_roots(&mut config)
        .expect("production non-destructive storage preflight before Store ownership");
    let result = source_fixture_store(&config).await;
    let mut selected =
        source_voter_fixture::finish_boot(&config, result, "actual standalone voter");
    eprintln!("Source fixture: actual standalone voter selected");
    selected
        .store
        .put_setting(keys::SHARING_ENABLED, "true")
        .await
        .expect("saved Source choice before startup");
    eprintln!("Source fixture: saved Source choice");
    if mode == SOURCE_FIXTURE_PROCESSED_ADMIN_STOP {
        selected
            .store
            .put_setting(keys::DV_HDR_PROCESSING, "true")
            .await
            .expect("enable processed HDR10 upgrade for actual Source owner");
    }
    assert!(Box::pin(selected.prepare_source_schema_before_serving())
        .await
        .expect("actual Source startup coordinator"));
    eprintln!("Source fixture: Source schema prepared");
    #[cfg(target_os = "linux")]
    let fixed_runtime = if fixed_case.is_some()
        || source_fixture_fixed_planning(mode)
        || (80..=83).contains(&mode)
    {
        Some(
            crate::resource_runtime::open_cluster_fixture_before_cleanup(&mut selected, &config)
                .await
                .expect("real Source custody startup")
                .expect("Linux Source runtime"),
        )
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    assert!(
        fixed_case.is_none(),
        "fixed Source P fixture requires Linux"
    );
    eprintln!("Source fixture: original resource runtime opened or not selected");
    let client = selected.local_client().expect("actual local client");
    let master = Arc::clone(&selected.credential_key);
    let membership = selected.membership_manager();
    membership
        .prepare_purpose_master(Arc::clone(&master))
        .await
        .expect("actual selected master");
    eprintln!("Source fixture: original purpose master prepared");
    let mut state = source_fixture_state();
    let state_mut = Arc::get_mut(&mut state).expect("sole fixture state");
    eprintln!("Source fixture: state constructed without Router");
    let dolby_vision = matches!(video, SourceFixtureVideo::DolbyVisionStrip);
    if dolby_vision {
        state_mut.system = Arc::new(crate::system_info::SystemInfo {
            dovi_rpu: true,
            ..(*state_mut.system).clone()
        });
    }
    state_mut.store = Arc::clone(&selected.store);
    state_mut.replace_membership(membership.clone());
    state_mut.media_sessions = crate::media_sessions::MediaSessionCoordinator::new(
        membership.clone(),
        Arc::clone(&state_mut.store),
    );
    state_mut.sharing = Arc::new(crate::sharing::SharingManager::new(
        Arc::clone(&master),
        config.storage.data_dir.clone(),
        config.sharing.clone(),
    ));
    state_mut.node_id = selected.identity.node_id.clone();
    #[cfg(target_os = "linux")]
    {
        state_mut.resource_runtime = fixed_runtime.clone();
    }

    state_mut
        .cluster
        .test_membership()
        .set_ingress_custody_boot(Some(state_mut.sharing.accepted_drivers.boot_id()));
    state_mut
        .cluster
        .test_membership()
        .publish_ingress_custody_boot()
        .await
        .expect("actual registry boot publication before admission");

    let store = &state.store;
    store
        .put_setting(keys::SHARING_ENABLED, "true")
        .await
        .expect("saved choice");
    store
        .put_setting(keys::SW_POOL_THREADS, "4")
        .await
        .expect("actual budget");
    let identity = store.sharing_identity(1000).await.expect("identity");
    let library = store
        .create_library(&NewLibrary {
            name: "Source".into(),
            kind: LibraryKind::Movies,
            paths: vec![directory.path().to_owned()],
            anime: false,
        })
        .await
        .expect("library")
        .id;
    let item = store
        .insert_item(&NewItem {
            library_id: library,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Actual Source".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file = directory.path().join(if source_fixture_native(mode) {
        "source.mkv"
    } else {
        "source.mp4"
    });
    let mut generate = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin());
    generate.args(["-v", "error", "-f", "lavfi", "-i", "color=s=128x72:r=24"]);
    if hdr10 {
        generate.args([
            "-f", "lavfi", "-i", "anullsrc=channel_layout=5.1:sample_rate=48000", "-c:a", "eac3",
            "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le",
            "-color_trc", "smpte2084", "-color_primaries", "bt2020", "-colorspace", "bt2020nc",
            "-x265-params", "pools=1:frame-threads=1:wpp=0:repeat-headers=1:keyint=12:min-keyint=12:scenecut=0:bframes=0:colorprim=9:transfer=16:colormatrix=9:hdr10=1:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400",
        ]);
    } else {
        generate.args(["-c:v", "libx264", "-pix_fmt", "yuv420p"]);
    }
    let generated = generate
        .args(["-t", "2", "-y"])
        .arg(&file)
        .output()
        .await
        .expect("actual fixture FFmpeg");
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    if matches!(video, SourceFixtureVideo::Hdr10UncensusedVarying) {
        // Keep the first second as encoded and append a second one whose PPS
        // 0 says other chroma QP offsets: the record (from the first) is
        // stale for every picture after the join.
        let first = directory.path().join("first.mp4");
        let second = directory.path().join("second.mp4");
        let trimmed = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .args(["-v", "error", "-i"])
            .arg(&file)
            .args(["-t", "1", "-c", "copy", "-y"])
            .arg(&first)
            .output()
            .await
            .expect("first half");
        assert!(
            trimmed.status.success(),
            "{}",
            String::from_utf8_lossy(&trimmed.stderr)
        );
        let redefined = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .args([
                "-v", "error", "-f", "lavfi", "-i", "color=s=128x72:r=24",
                "-f", "lavfi", "-i", "anullsrc=channel_layout=5.1:sample_rate=48000", "-c:a", "eac3",
                "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le",
                "-color_trc", "smpte2084", "-color_primaries", "bt2020", "-colorspace", "bt2020nc",
                "-x265-params", "pools=1:frame-threads=1:wpp=0:repeat-headers=1:keyint=12:min-keyint=12:scenecut=0:bframes=0:cbqpoffs=-1:crqpoffs=-2:colorprim=9:transfer=16:colormatrix=9:hdr10=1:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400",
                "-t", "1", "-y",
            ])
            .arg(&second)
            .output()
            .await
            .expect("redefining half");
        assert!(
            redefined.status.success(),
            "{}",
            String::from_utf8_lossy(&redefined.stderr)
        );
        let list = directory.path().join("concat.txt");
        std::fs::write(&list, "file 'first.mp4'\nfile 'second.mp4'\n").expect("concat list");
        let joined = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .args(["-v", "error", "-f", "concat", "-safe", "0", "-i"])
            .arg(&list)
            .args(["-c", "copy", "-y"])
            .arg(&file)
            .output()
            .await
            .expect("joined source");
        assert!(
            joined.status.success(),
            "{}",
            String::from_utf8_lossy(&joined.stderr)
        );
        for scratch in [first, second, list] {
            std::fs::remove_file(scratch).expect("fixture scratch");
        }
    }
    if source_fixture_native(mode) {
        let caption = directory.path().join("actual.srt");
        std::fs::write(
            &caption,
            "1\n00:00:00,200 --> 00:00:01,800\nActual Source caption\n\n",
        )
        .expect("actual embedded caption");
        let muxed = directory.path().join("captioned.mkv");
        let result = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .arg("-i")
            .arg(&file)
            .arg("-i")
            .arg(&caption)
            .args([
                "-map", "0:v:0", "-map", "1:s:0", "-c:v", "copy", "-c:s", "subrip", "-y",
            ])
            .arg(&muxed)
            .output()
            .await
            .expect("actual subtitle mux");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        std::fs::rename(muxed, &file).expect("actual captioned source");
    }
    let metadata = std::fs::metadata(&file).expect("actual Source facts");
    let mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    let probe = source_fixture_probe(&file).await;
    assert!(probe.status.success());
    let mut probe = String::from_utf8(probe.stdout).expect("actual scan JSON");
    if hdr10 {
        let source_probe: serde_json::Value =
            serde_json::from_str(&probe).expect("actual HDR10 scan");
        let video = source_probe["streams"]
            .as_array()
            .expect("source streams")
            .iter()
            .find(|stream| stream["codec_type"] == "video")
            .expect("source video");
        assert_eq!(video["pix_fmt"], "yuv420p10le");
        assert_eq!(video["color_primaries"], "bt2020");
        assert_eq!(video["color_transfer"], "smpte2084");
    }
    // Exercise stored recipe selection independently of the tiny constant-
    // configuration media. Both Source indexing and VOD must use these same
    // persisted promotion/retention facts, not a plain-copy index identity.
    if matches!(
        video,
        SourceFixtureVideo::Hdr10Promotion | SourceFixtureVideo::Hdr10Retention
    ) {
        let mut document: serde_json::Value = serde_json::from_str(&probe).expect("scan document");
        if matches!(video, SourceFixtureVideo::Hdr10Promotion) {
            document["streams"][0]["extradata_size"] = serde_json::json!(23);
        } else {
            document[plurx_core::transcode::hevc_census::PROBE_KEY] = serde_json::json!({
                "revision":plurx_core::transcode::hevc_census::REVISION,
                "verdict":"varying","size":metadata.len(),"mtime":mtime,"samples":1,"differing":1
            });
        }
        probe = serde_json::to_string(&document).expect("stored recipe facts");
    }
    client.execute("INSERT INTO files(id,item_id,path,size,mtime,duration_ms,container,video_codec,width,height,bit_depth,bitrate,probe_json,scanned_at) VALUES(1,$1,$2,$3,$4,2000,'mp4','h264',128,72,8,100000,$5,$6)",hiqlite::params!(item,file.to_string_lossy().to_string(),metadata.len() as i64,mtime,probe,crate::fragment_index_cluster::unix_ms()/1000)).await.expect("actual file facts");
    if hdr10 {
        client.execute("UPDATE files SET video_codec='hevc',bit_depth=10,hdr='hdr10',audio_streams='[{\"index\":0,\"codec\":\"eac3\",\"channels\":6,\"default\":true}]' WHERE id=1", hiqlite::params!()).await.expect("actual HDR10 scan facts");
    }
    if matches!(video, SourceFixtureVideo::DolbyVisionProfile5) {
        client.execute("UPDATE files SET hdr='dolby_vision',hdr_format='Dolby Vision · Profile 5',dv_profile=5,dv_bl_compat_id=0,dv_rpu_present=1 WHERE id=1", hiqlite::params!()).await.expect("Dolby Vision Profile 5 scan facts");
    }
    if dolby_vision {
        client.execute("UPDATE files SET hdr='dolby_vision',hdr_format='Dolby Vision · Profile 8.1 (HDR10-compatible)',dv_profile=8,dv_level=6,dv_bl_compat_id=1,dv_el_present=0,dv_rpu_present=1 WHERE id=1", hiqlite::params!()).await.expect("Dolby Vision Profile 8.1 scan facts");
    }
    if source_fixture_native(mode) {
        client
            .execute(
                "UPDATE files SET container='matroska' WHERE id=1",
                hiqlite::params!(),
            )
            .await
            .expect("actual Source container");
        let tracks = serde_json::to_string(&vec![plurx_core::domain::SubtitleStream {
            index: 0,
            codec: "subrip".into(),
            language: None,
            title: None,
            default: true,
            forced: false,
            hearing_impaired: false,
        }])
        .expect("actual scanned track");
        client
            .execute(
                "UPDATE files SET subtitle_streams=$1 WHERE id=1",
                hiqlite::params!(tracks),
            )
            .await
            .expect("actual embedded subtitle facts");
    }
    let envelope = store
        .source_catalogue_revision_key(identity.server_id, identity.catalogue_epoch)
        .await
        .expect("installed Source key read")
        .expect("startup-owned Source key");
    let key = CatalogueRevisionKey::open(&master, identity.clone(), &envelope)
        .expect("open startup-owned Source key");
    // A raw legacy heartbeat withdraws every capability, including this
    // process's actual ingress registry boot. Publish the canonical heartbeat
    // after Source startup instead of reconstructing a partial capability set.
    membership
        .publish_ingress_custody_boot()
        .await
        .expect("actual complete ingress boot heartbeat after candidate installation");
    let now = crate::fragment_index_cluster::unix_ms();
    let grant = uuid::Uuid::new_v4();
    let invitation = uuid::Uuid::new_v4();
    let secret = new_secret().expect("fixture secret");
    let hash = secret_hash(SecretDomain::Grant, &secret);
    store
        .create_share_invitation(InvitationRecord {
            id: invitation,
            token_hash: "a".repeat(64),
            library_ids: vec![library],
            created_at_ms: now,
            expires_at_ms: now + 60000,
        })
        .await
        .expect("invitation");
    store
        .claim_share(ShareClaim {
            invitation_id: invitation,
            invitation_hash: "a".repeat(64),
            claim_id: uuid::Uuid::new_v4(),
            grant_id: grant,
            recipient_server_id: uuid::Uuid::new_v4(),
            recipient_name: "Actual receiver".into(),
            credential_hash: hash.clone(),
            now_ms: now + 1,
        })
        .await
        .expect("grant");
    store
        .approve_share(grant, 1, now + 2)
        .await
        .expect("scope approval");
    let SourceDetailsRead::Authorized(witness) = store
        .source_item_file_witness(
            &hash,
            grant,
            SourceId::parse(&item.to_string()).expect("item ID"),
            SourceId::parse("1").expect("file ID"),
        )
        .await
        .expect("witness")
    else {
        panic!("authorized witness")
    };
    let actual_envelope = store
        .source_catalogue_revision_key(identity.server_id, identity.catalogue_epoch)
        .await
        .expect("actual stored key read")
        .expect("actual stored Source key");
    assert_eq!(
        actual_envelope.as_stored(),
        envelope.as_stored(),
        "fixture cannot replace a winning Source key"
    );
    let actual_key =
        CatalogueRevisionKey::open(&state.sharing.key, identity.clone(), &actual_envelope)
            .expect("actual SharingManager key open");
    let revision = actual_key
        .file_revision(&witness)
        .expect("actual stored-key revision");
    assert_eq!(
        key.file_revision(&witness).expect("generated-key revision"),
        revision
    );
    let target = SourcePlaybackTarget {
        server_id: identity.server_id,
        catalogue_epoch: identity.catalogue_epoch,
        library_id: SourceId::parse(&library.to_string()).expect("library ID"),
        item_id: SourceId::parse(&item.to_string()).expect("item ID"),
        file_id: SourceId::parse("1").expect("file ID"),
        revision: revision.clone(),
    };
    assert!(witness.matches_source_file(
        target.server_id,
        target.catalogue_epoch,
        &target.library_id,
        &target.item_id,
        &target.file_id
    ));
    assert!(crate::sharing::enabled(store.as_ref())
        .await
        .expect("saved switch read"));
    assert!(store
        .source_catalogue_revision_key(identity.server_id, identity.catalogue_epoch)
        .await
        .expect("actual key read")
        .is_some());
    assert!(store
        .playback_planning_snapshot(1, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("actual planning read")
        .is_some());
    let mut body:CreateSession = serde_json::from_value(serde_json::json!({"playback_id":"copy-source","request_id":"copy-source-request","copy":true,"height":72,"quality_auto":false,"presentation":"vod","caps":{"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"]}})).expect("actual Source request");
    if hdr10 {
        body.aac = Some(true);
        body.caps = Some(serde_json::from_value(serde_json::json!({"v":2,"video":[{"codec":"hevc","max_height":2160,"present":["pq","sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"],"progressive_hevc_sample_entries":["hvc1"]})).expect("HDR10 client"));
    }
    if mode == SOURCE_FIXTURE_PROCESSED_ADMIN_STOP {
        body.processed_upgrade = Some(true);
        let caps = body.caps.as_mut().expect("processed client caps");
        caps.hls_hevc_sample_entries = Some(vec!["hvc1".into()]);
        // The processed Source uses the same canonical encoded-audio claim
        // as an ordinary receiver. Let production planning reconcile the
        // E-AC-3 source track to this declared stereo AAC output route.
        caps.audio_sinks = plurx_core::playback::audio::canonical_producer_claim().sinks;
    }
    if source_fixture_encoded(mode) {
        body.copy = Some(false);
        body.height = Some(if mode == 31 { 144 } else { 36 });
    }
    if source_fixture_native(mode) {
        body.native_subtitles = Some(true);
        body.subtitle = Some(0);
    }
    assert_eq!(
        body.caps.as_ref().expect("v2 caps").v,
        plurx_core::playback::DeviceCaps::VERSION
    );
    assert!(!body.caps.as_ref().expect("v2 caps").is_empty());
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        "authorization",
        format!("CinemaShare {}", secret.expose())
            .parse()
            .expect("header"),
    );
    headers.insert(
        "cinemashare-viewer",
        "c".repeat(64).parse().expect("viewer"),
    );
    let second_prepared = if matches!(
        mode,
        53 | SOURCE_FIXTURE_PROCESSED_SETTLEMENT | SOURCE_FIXTURE_PROCESSED_DEADLINE
    ) {
        let mut second: CreateSession =
            serde_json::from_value(serde_json::to_value(&body).expect("second actual ask"))
                .expect("second complete ask");
        second.playback_id = "copy-source-survivor".into();
        second.request_id = Some("copy-source-survivor-request".into());
        Some(
            Box::pin(prepare_source_playback(
                &state,
                &headers,
                target.clone(),
                second,
            ))
            .await
            .expect("actual second prepared Source invocation"),
        )
    } else {
        None
    };
    let planning_probe = store
        .get_file_probe_json(1)
        .await
        .expect("stored planning evidence");
    let preparation = Box::pin(prepare_source_playback(&state, &headers, target, body));
    eprintln!(
        "Source preparation future: {} bytes",
        std::mem::size_of_val(preparation.as_ref().get_ref())
    );
    let mut prepared = preparation.await.expect("actual Source engine preparation");
    if hdr10 && !source_fixture_encoded(mode) && mode != SOURCE_FIXTURE_PROCESSED_ADMIN_STOP {
        assert_eq!(
            store
                .get_file_probe_json(1)
                .await
                .expect("read-only Source planning"),
            planning_probe,
            "Source planning must not run a local census that invalidates its revision witness"
        );
        assert_eq!(
            prepared
                .decision_for_test()
                .decision
                .delivered_dynamic_range,
            "hdr10"
        );
        assert!(matches!(
            prepared.request().kind,
            SessionKind::Copy { aac: true, .. }
        ));
        let options = plurx_core::transcode::CopyVideoOptions::from_probe(
            prepared.file(),
            planning_probe.as_deref(),
            false,
            false,
        );
        assert_eq!(
            options.promotes_parameter_sets(),
            matches!(video, SourceFixtureVideo::Hdr10Promotion)
        );
        assert_eq!(
            options.retains_hevc_parameter_sets(),
            matches!(video, SourceFixtureVideo::Hdr10Retention)
        );
    }
    if source_fixture_encoded(mode) || mode == SOURCE_FIXTURE_PROCESSED_ADMIN_STOP {
        assert!(
            matches!(prepared.request().kind, SessionKind::Transcode { .. }),
            "actual common preparation resolves an encoded recipe"
        );
    }
    let SourceIntentRead::Ready(intent) = store
        .prepare_source_session_intent(
            SourceSessionRequest {
                principal: prepared.principal().clone(),
                request_id: "copy-source-request".into(),
                request_fingerprint: prepared.fingerprint().into(),
                playback_id: prepared.request().playback_id.clone(),
                incarnation_id: uuid::Uuid::new_v4(),
                ingress_registry_boot_id: state.sharing.accepted_drivers.boot_id(),
                now_ms: now,
                claim_expires_at_ms: now + 60000,
                credential_hash: hash.clone(),
                item_id: SourceId::parse(&item.to_string()).expect("item ID"),
                file_id: SourceId::parse("1").expect("file ID"),
                file_revision: revision,
            },
            &master,
        )
        .await
        .expect("current Source intent")
    else {
        panic!("intent")
    };
    let members = membership
        .observe_source_authority()
        .await
        .expect("actual observation")
        .expect("actual floor");
    let SourceClaimOutcome::Acquired(binding) = store
        .claim_source_media_session(&intent, &members)
        .await
        .expect("claim")
    else {
        panic!("canonical claim")
    };
    if mode != 49 {
        prepared
            .bind_source_invocation(
                &binding,
                crate::transcode::source_playback::SourceCopyPresentation::FullVod,
            )
            .expect("bind actual fresh fixture invocation before factory admission");
    }
    let assignment = store
        .assign_source_dispatch(&binding, &master, &members)
        .await
        .expect("assignment")
        .expect("actual local assignment");
    #[cfg(unix)]
    if mode == 0 {
        plurxd_media_core::copyrange::a_source_owner_through_its_real_binding(&assignment).await;
        plurxd_media_core::source_generation::local_registration_tests::a_source_viewer_attached_after_capture_refuses_the_local_registration(
            &assignment,
        );
    }
    #[cfg(target_os = "linux")]
    if let Some(fixed_case) = fixed_case {
        let runtime = fixed_runtime.expect("actual started runtime");
        let dirs = crate::configured_dirs(&config.storage);
        let manager = Arc::new(
            TranscodeManager::new(
                Arc::clone(store),
                directory.path().join("workers"),
                EncoderCaps::default(),
                Pipeline::Cpu,
            )
            .with_cache_layout(
                dirs.cache,
                dirs.runtime_cache,
                dirs.subs,
                dirs.renditions,
                "fixture identity supplied by admitted P".into(),
                selected.identity.node_id.clone(),
                Some(state.cluster.calls()),
                Some(state.cluster.directory()),
                Some(Arc::clone(&runtime)),
            ),
        );
        if fixed_case == 1 {
            source_actual_actor_boxed(
                state,
                Arc::clone(&manager),
                prepared,
                assignment.clone(),
                12,
                (video, restart_case),
                client.clone(),
            )
            .await;
            // Media/ingress/child/body retirement is complete, but the same
            // long-lived manager still caches its original dormant recipe.
            // That Encoding legitimately retains M; planning repair alone
            // cannot evict a live cache alias or treat it as already absent.
            let (cached_path, original_encoding) = manager
                .settled_source_recipe_observer_for_test(&assignment)
                .await;
            assert!(original_encoding());
            assert_eq!(
                planning_inventory(
                    &runtime,
                    Instant::now() + Duration::from_secs(30),
                    "actual original M inventory before cache eviction",
                )
                .await
                .metadata_owners,
                1,
                "logical media retirement must not refund the cached recipe's M"
            );
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    // Explicitly exercise the original eviction callback,
                    // without claiming real capacity pressure or TTL expiry.
                    // It must retire/drop the actual cached recipe before the
                    // original planning supervisor can return M's charge.
                    manager.source_vod_for_test()
                        .pressure_evict_source_recipe_for_actor_test(&cached_path)
                        .await
                        .expect("original Source cache eviction callback");
                    manager.source_vod_for_test().maintain().await;
                    manager.reconcile_source_fixture_attempts().await;
                    if runtime
                        .planning_ownership_diagnostics()
                        .is_some_and(|counts| counts.metadata_owners == 0)
                    {
                        assert!(
                            !original_encoding(),
                            "M cannot return while the original cached Encoding remains alive"
                        );
                        assert!(
                            matches!(std::fs::symlink_metadata(&cached_path), Err(error) if error.kind() == std::io::ErrorKind::NotFound),
                            "the actual cache owner must remove the original recipe directory"
                        );
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("FAILURE watchdog: actual actor's original M aliases did not retire");
        } else {
            run_source_fixed_planning_fixture(
                fixed_case,
                Arc::clone(&runtime),
                &manager,
                &prepared,
                &assignment,
            )
            .await;
            store
                .seal_source_ingress_custody(&assignment)
                .await
                .expect("actual no-entry ingress seal");
            assert_eq!(
                store
                    .settle_source_assigned_without_activation(&assignment)
                    .await
                    .expect("exact no-activation Source cleanup"),
                SourceReleaseOutcome::Released
            );
        }
        selected
            .shutdown()
            .await
            .expect("actual voter shutdown after original P cleanup");
        return;
    }
    let media = store.get_file(1).await.expect("file read").expect("file");
    if mode < 5 {
        let crate::fragindex::IndexOutcome::Built(index) = Box::pin(crate::fragindex::build(
            &media,
            plurx_core::transcode::CopyVideoOptions::new(false, false),
            directory.path(),
            Duration::from_secs(30),
        ))
        .await
        else {
            panic!("actual scan index")
        };
        store
            .put_fragment_index(1, &index)
            .await
            .expect("actual scan index retained");
    } else {
        assert!(store
            .fragment_index(
                1,
                &crate::fragindex::identity_for(
                    &media,
                    plurx_core::transcode::CopyVideoOptions::new(false, false)
                )
            )
            .await
            .expect("actual cold index read")
            .is_none());
    }
    let manager = TranscodeManager::new(
        Arc::clone(store),
        directory.path().join("workers"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let manager = manager
        .with_dv_strippable(dolby_vision)
        .with_dovi_reshape(matches!(video, SourceFixtureVideo::DolbyVisionProfile5));
    #[cfg(target_os = "linux")]
    let manager = if let Some(runtime) = fixed_runtime {
        let dirs = crate::configured_dirs(&config.storage);
        manager.with_cache_layout(
            dirs.cache,
            dirs.runtime_cache,
            dirs.subs,
            dirs.renditions,
            "fixture cache configuration; recipe uses original P attestation".into(),
            selected.identity.node_id.clone(),
            Some(state.cluster.calls()),
            Some(state.cluster.directory()),
            Some(runtime),
        )
    } else if hdr10 {
        manager.with_cache(
            directory.path().join("cache"),
            "fixture".into(),
            state.node_id.clone(),
        )
    } else {
        manager
    };
    #[cfg(not(target_os = "linux"))]
    let manager = if hdr10 {
        manager.with_cache(
            directory.path().join("cache"),
            "fixture".into(),
            state.node_id.clone(),
        )
    } else {
        manager
    };
    let manager = Arc::new(manager);
    // The global playback budget the daemon's state registers over the
    // configured regenerable namespaces, with this manager as an owner;
    // finite encoded output reserves its operator quota from it.
    #[cfg(target_os = "linux")]
    let _playback_budget = manager.source_runtime_for_test().map(|_| {
        let dirs = crate::configured_dirs(&config.storage);
        let budget = crate::playback_cache::authority_budget_fixture(
            Arc::clone(&state.store),
            vec![
                dirs.cache,
                dirs.subs,
                dirs.runtime_cache,
                dirs.renditions,
                dirs.transcode,
            ],
        );
        manager.register_playback_cache(&budget);
        budget
    });
    if matches!(video, SourceFixtureVideo::Hdr10Promotion) {
        let options =
            manager.source_copy_options_for_test(&media, planning_probe.as_deref(), false, false);
        assert!(options.promotes_parameter_sets());
        let mut stale = plurx_core::segplan::FragmentIndex::new(
            24,
            vec![plurx_core::segplan::IndexRow {
                dts: 0,
                first_cto: None,
                duration: 12,
                bytes: 100,
                video_bytes: 80,
                class: plurx_core::fmp4::CutClass::CleanIdr,
            }],
            "a".repeat(64),
            crate::fragindex::identity_for(&media, options),
        );
        stale.promotion.hevc_configuration = Some(plurx_core::hevc_configuration::Proof {
            revision: plurx_core::hevc_configuration::REVISION,
            source_node_id: state.node_id.clone(),
            source_object_version: crate::fragment_index_cluster::inspect_source(&media)
                .await
                .expect("actual source identity"),
            source_sha256: None,
            stream_index: 0,
            slices: 0,
            refusal: Some("source extradata lacks a complete decoder configuration".into()),
            parser: 0,
        });
        store
            .put_fragment_index(media.id, &stale)
            .await
            .expect("old refusal stored under the current copy recipe");
        assert!(store
            .fragment_index(media.id, &stale.source)
            .await
            .expect("read stale fixture")
            .is_some());
    }
    if let Some(mut second_prepared) = second_prepared {
        let now = crate::fragment_index_cluster::unix_ms();
        let SourceIntentRead::Ready(second_intent) = store
            .prepare_source_session_intent(
                SourceSessionRequest {
                    principal: second_prepared.principal().clone(),
                    request_id: "copy-source-survivor-request".into(),
                    request_fingerprint: second_prepared.fingerprint().into(),
                    playback_id: second_prepared.request().playback_id.clone(),
                    incarnation_id: uuid::Uuid::new_v4(),
                    ingress_registry_boot_id: state.sharing.accepted_drivers.boot_id(),
                    now_ms: now,
                    claim_expires_at_ms: now + 60000,
                    credential_hash: hash,
                    item_id: assignment.binding().item_id().clone(),
                    file_id: assignment.binding().file_id().clone(),
                    file_revision: assignment.binding().file_revision().clone(),
                },
                &master,
            )
            .await
            .expect("actual second Source intent")
        else {
            panic!("second intent");
        };
        let fresh_members = membership
            .observe_source_authority()
            .await
            .expect("actual second members")
            .expect("actual second floor");
        let SourceClaimOutcome::Acquired(second_binding) = store
            .claim_source_media_session(&second_intent, &fresh_members)
            .await
            .expect("actual second claim")
        else {
            panic!("second claim");
        };
        second_prepared
            .bind_source_invocation(
                &second_binding,
                crate::transcode::source_playback::SourceCopyPresentation::FullVod,
            )
            .expect("bind actual second invocation");
        let second_assignment = store
            .assign_source_dispatch(&second_binding, &master, &fresh_members)
            .await
            .expect("actual second assignment")
            .expect("second assigned owner");
        if mode == SOURCE_FIXTURE_PROCESSED_SETTLEMENT {
            source_processed_assignment_settlement(&assignment, &second_assignment).await;
        }
        #[cfg(target_os = "linux")]
        if mode == SOURCE_FIXTURE_PROCESSED_DEADLINE {
            source_processed_deadline_settlement(
                &assignment,
                &second_assignment,
                manager.source_preparation_slot_for_test(),
            )
            .await;
        }
        Box::pin(source_two_owner_generation_fixture(
            state,
            manager,
            prepared,
            assignment,
            second_prepared,
            second_assignment,
        ))
        .await;
        selected.shutdown().await.expect("actual voter shutdown");
        return;
    }
    if mode >= 5 {
        source_actual_actor_boxed(
            state,
            manager,
            prepared,
            assignment,
            mode,
            (video, restart_case),
            client.clone(),
        )
        .await;
        selected.shutdown().await.expect("actual voter shutdown");
        return;
    }
    let settings = manager
        .source_vod_settings_for_test(prepared.request())
        .await
        .expect("settings")
        .expect("enabled VOD");
    let admissions = manager.admissions();
    let admission = Box::pin(manager.source_vod_for_test().prepare_admitted_source_copy(
        &prepared,
        &assignment,
        &settings,
        &admissions,
        store.as_ref(),
        Instant::now() + Duration::from_secs(10),
        manager.dv_strippable(),
    ));
    let bytes = std::mem::size_of_val(admission.as_ref().get_ref());
    eprintln!("Source copy admission future: {bytes} bytes");
    assert!(
        bytes <= 32 * 1024,
        "owned Source preadmission future must stay bounded"
    );
    let admitted = admission.await.expect("actual preadmission");
    admitted.assert_no_demand_or_child().await;
    assert_eq!(manager.admissions().software_in_use(), 4);
    assert!(manager.source_vod_for_test().session_ids().await.is_empty());
    assert!(store
        .media_session_route_by_incarnation(&binding.incarnation_id().to_string())
        .await
        .expect("route read")
        .is_none());
    if mode == 1 {
        source_actual_copy_attachment_boxed(&state, &manager, admitted, &prepared, &assignment)
            .await;
        selected.shutdown().await.expect("actual voter shutdown");
        return;
    }
    drop(admitted);
    assert_eq!(manager.admissions().software_in_use(), 0);
    if (2..=4).contains(&mode) {
        source_actual_actor_boxed(
            state,
            manager,
            prepared,
            assignment,
            mode,
            (video, restart_case),
            client.clone(),
        )
        .await;
        selected.shutdown().await.expect("actual voter shutdown");
        return;
    }
    let seal = store
        .seal_source_ingress_custody(&assignment)
        .await
        .expect("exact empty fixture custody seal");
    assert!(matches!(
        seal,
        plurx_core::store::sharing_source_ingress_custody::SourceCustodyWrite::Applied
            | plurx_core::store::sharing_source_ingress_custody::SourceCustodyWrite::ExactReplay
    ));
    assert_eq!(
        store
            .settle_source_assigned_without_activation(&assignment)
            .await
            .expect("owned actual no-activation fixture cleanup"),
        SourceReleaseOutcome::Released
    );
    selected.shutdown().await.expect("actual voter shutdown");
}

fn source_actual_copy_attachment_boxed<'a>(
    state: &'a crate::state::AppState,
    manager: &'a TranscodeManager,
    admitted: AdmittedSourceVodRendition,
    prepared: &'a crate::transcode::source_playback::PreparedSourcePlayback,
    assignment: &'a plurx_core::sharing_source_sessions::SourceDispatchAssignment,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    let future = source_actual_copy_attachment(state, manager, admitted, prepared, assignment);
    eprintln!(
        "Source attachment future bytes: {}",
        std::mem::size_of_val(&future)
    );
    Box::pin(future)
}

async fn source_actual_copy_attachment(
    state: &crate::state::AppState,
    manager: &TranscodeManager,
    admitted: AdmittedSourceVodRendition,
    prepared: &crate::transcode::source_playback::PreparedSourcePlayback,
    assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
) {
    let store = &state.store;
    let membership = &state.cluster.test_membership();
    let master = &state.sharing.key;
    let binding = assignment.binding();
    use plurx_core::{
        domain::{MediaSessionActivation, MediaSessionEnd, MEDIA_SESSION_PUBLICATION_BLOCKED},
        sharing_source_sessions::{
            SourcePublicationAuthorityRead, SourceReleaseOutcome, SourceWriteAuthorityRead,
        },
    };
    let mut reserved = manager
        .source_vod_for_test()
        .reserve_source_vod(admitted)
        .expect("owned preactivation association");
    let session_id = uuid::Uuid::new_v4().to_string();
    let facts = reserved
        .start_info(&session_id)
        .expect("actual admitted facts");
    let info = facts.start_info();
    assert_eq!(info.target_height, 72);
    assert_eq!(info.media_origin_seconds, 0.0);
    assert_eq!(info.encoder, "vod");
    let members = membership
        .observe_source_authority()
        .await
        .expect("fresh first observation")
        .expect("current floor");
    let SourceWriteAuthorityRead::Ready(authority) = store
        .prepare_source_activation_authority(assignment, master, &members)
        .await
        .expect("fresh activation")
    else {
        panic!("activation authority")
    };
    let response =
        Box::pin(prepared.start_response(state, info, &binding.incarnation_id().to_string(), 1))
            .await
            .expect("complete actual Source start response");
    let now = crate::fragment_index_cluster::unix_ms();
    let activation = MediaSessionActivation {
        incarnation_id: binding.incarnation_id().to_string(),
        session_id: session_id.clone(),
        principal: binding.principal().clone(),
        playback_id: prepared.request().playback_id.clone(),
        recovery_epoch: String::new(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: true,
        request_id: Some(binding.request_id().into()),
        request_fingerprint: prepared.fingerprint().into(),
        owner_node_id: assignment.owner_node_id().into(),
        recipe_json: serde_json::to_string(prepared.request()).expect("actual recipe"),
        response_json: serde_json::to_string(&response).expect("complete Source response"),
        publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: now,
        lease_expires_at_ms: now + 60000,
        expected_desired_revision: None,
    };
    let outcome = store
        .activate_source_media_session(&authority, &activation)
        .await
        .expect("blocked activation")
        .expect("actual active route");
    assert_eq!(
        outcome.route.publication_ready_at_ms,
        MEDIA_SESSION_PUBLICATION_BLOCKED
    );
    assert!(manager.source_vod_for_test().session_ids().await.is_empty());
    let ingress_fixture = Box::pin(SourceFactoryIngressFixture::new(
        Arc::new(state.clone()),
        assignment,
    ))
    .await;
    let gate = FixtureSourceProducerAuthority::new(
        Arc::clone(store),
        state.cluster.source_members(),
        Arc::clone(master),
        state.sharing.accepted_drivers.boot_id(),
        ingress_fixture.permission().await,
        authority.preparation_scope(),
    );
    authority
        .validate_observation_freshness(crate::fragment_index_cluster::unix_ms())
        .expect("original postcommit clock");
    let start = Box::pin(gate.commit(
        manager.source_vod_for_test(),
        &mut reserved,
        &session_id,
        &manager.admissions(),
    ))
    .await
    .expect("actual admitted attachment");
    assert_eq!(start.session_id, session_id);
    let physical = Box::pin(reserved.wait_ready(
        manager.source_vod_for_test(),
        Instant::now() + Duration::from_secs(10),
    ))
    .await
    .expect("actual registered init readiness");
    assert!(physical.matches(assignment));
    let members = membership
        .observe_source_authority()
        .await
        .expect("fresh publication observation")
        .expect("current publication floor");
    let SourcePublicationAuthorityRead::Ready(publication) = store
        .prepare_source_publication_authority(assignment, master, &members)
        .await
        .expect("current publication")
    else {
        panic!("publication authority")
    };
    let ready = store
        .complete_source_media_session_publication(&publication)
        .await
        .expect("coupled readiness")
        .expect("published Source route");
    assert_eq!(ready.publication_ready_at_ms, 0);
    let ended = store
        .end_media_session_if_owner(&MediaSessionEnd {
            incarnation_id: ready.incarnation_id.clone(),
            session_id: ready.session_id.clone(),
            expected_owner_node_id: ready.owner_node_id.clone(),
            expected_owner_epoch: ready.owner_epoch,
            expected_lease_expires_at_ms: ready.lease_expires_at_ms,
            terminal_reason: "deleted".into(),
            now_ms: crate::fragment_index_cluster::unix_ms(),
        })
        .await
        .expect("exact terminal Store")
        .expect("ended Source route");
    ingress_fixture.close().await;
    let settled =
        Box::pin(reserved.retire_for_assignment_test(manager.source_vod_for_test(), assignment))
            .await
            .expect("actual producer and writers barrier");
    assert!(settled);
    assert_eq!(manager.admissions().software_in_use(), 0);
    assert_eq!(
        store
            .settle_source_terminal_worker(assignment, &ended)
            .await
            .expect("postreap SQL permission"),
        SourceReleaseOutcome::Released
    );
}

#[tokio::test]
async fn source_start_budget_uses_actual_vod_settings_and_admission_policy() {
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("actual settings store"));
    let directory = crate::test_tempdir().expect("work directory");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        directory.path().to_owned(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let request = SessionRequest {
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        speaker_atmos_source: None,
        continuous_media: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        audio_delivery: None,
        audio_claim: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        control_sequence: None,
        file_id: 1,
        playback_id: "source-start-budget".into(),
        request_id: None,
        automatic: false,
        previous_session_id: None,
        reopen_reason: None,
        kind: SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        },
        start_seconds: 0.0,
        audio_index: None,
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: Default::default(),
        block_budget_secs: Some(0.001),
        transport: None,
    };
    for (stored, seconds) in [
        (None, 30),
        (Some("42"), 42),
        (Some("999"), 300),
        (Some("NaN"), 30),
    ] {
        if let Some(value) = stored {
            store
                .put_setting(keys::VOD_MATERIALIZE_BUDGET_SECS, value)
                .await
                .expect("set materialization budget");
        }
        assert_eq!(
            manager
                .source_start_budget_for_test(&request)
                .await
                .expect("budget"),
            crate::admission::QUEUE_WAIT + Duration::from_secs(seconds)
        );
    }
    store
        .put_setting(keys::VOD_PRESENTATION, " 0 ")
        .await
        .expect("maintenance");
    assert!(manager
        .source_start_budget_for_test(&request)
        .await
        .is_err());
    assert!(
        manager.source_vod_for_test().session_ids().await.is_empty(),
        "budget observation allocates no session"
    );
    assert_eq!(manager.admissions().software_in_use(), 0);
}

fn source_actual_actor_boxed(
    state: Arc<crate::state::AppState>,
    manager: Arc<TranscodeManager>,
    prepared: crate::transcode::source_playback::PreparedSourcePlayback,
    assignment: SourceDispatchAssignment,
    mode: u8,
    scenario: (SourceFixtureVideo, Option<u8>),
    client: hiqlite::Client,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(source_actual_actor(
        state, manager, prepared, assignment, mode, scenario, client,
    ))
}
/// One scenario of the actual actor fixture, chosen by `mode`.
///
/// Each scenario's own steps run as a separate boxed `async` block. An
/// unoptimized build gives every temporary of an `async fn` its own slot in
/// the one frame that polls it, so with all scenarios inline this function's
/// frame was 1.4 MB and the store calls beneath `SourceViewerActor::control`
/// overflowed the default 2 MiB test thread stack. A boxed block is polled in
/// a frame of its own, so a scenario pays for its steps and not for the others'.
async fn source_actual_actor(
    state: Arc<crate::state::AppState>,
    manager: Arc<TranscodeManager>,
    prepared: crate::transcode::source_playback::PreparedSourcePlayback,
    assignment: SourceDispatchAssignment,
    mode: u8,
    (video, restart_case): (SourceFixtureVideo, Option<u8>),
    client: hiqlite::Client,
) {
    // A Dolby Vision Profile 8.1 strip delivers exactly the HDR10 base.
    let dolby_vision_strip = prepared.file().hdr.as_deref() == Some("dolby_vision");
    let hdr10 = prepared.file().hdr.as_deref() == Some("hdr10") || dolby_vision_strip;
    let delivered_fixture = prepared.file().path.with_extension("delivered.mp4");
    if mode == 55 {
        source_actual_unknown_register_reconciliation(state, manager, assignment).await;
        return;
    }
    #[cfg(target_os = "linux")]
    if mode == 19 {
        manager.source_probe_hooks_for_test().arm_fixed_cpu_denial();
    }
    // Mode 28 drops its budget only after publication (main's ab1c67f63).
    if mode == 3 || (mode == 19 && !cfg!(target_os = "linux")) {
        state
            .store
            .put_setting(keys::SW_POOL_THREADS, "3")
            .await
            .expect("actual insufficient saved CPU budget");
    }
    let members = state
        .cluster
        .test_membership()
        .observe_source_authority()
        .await
        .expect("actual members")
        .expect("actual floor");
    let SourceWriteAuthorityRead::Ready(activation) = state
        .store
        .prepare_source_activation_authority(&assignment, &state.sharing.key, &members)
        .await
        .expect("actual initial observation")
    else {
        panic!("activation hint")
    };
    if mode == 51 {
        Box::pin(async {
            assert!(state
                .store
                .prepare_source_ingress_admission(
                    &assignment,
                    state.sharing.accepted_drivers.boot_id(),
                    &members
                )
                .await
                .expect("guarded empty ledger read")
                .is_none());
            state
                .store
                .seal_source_ingress_custody(&assignment)
                .await
                .expect("empty exact custody seal");
            assert_eq!(
                state
                    .store
                    .settle_source_assigned_without_activation(&assignment)
                    .await
                    .expect("sealed empty assignment cleanup"),
                SourceReleaseOutcome::Released
            );
            assert!(manager.source_lookup_for_test(&assignment).is_none());
            assert_eq!(manager.admissions().software_in_use(), 0);
        })
        .await;
        return;
    }
    let ingress_fixture = Box::pin(SourceFactoryIngressFixture::new(
        Arc::clone(&state),
        &assignment,
    ))
    .await;
    let ingress_permission = ingress_fixture.permission().await;
    if mode == 64 {
        Box::pin(async {
            let gate = FixtureSourceProducerAuthority::new(
                Arc::clone(&state.store),
                state.cluster.source_members(),
                Arc::clone(&state.sharing.key),
                state.sharing.accepted_drivers.boot_id(),
                ingress_permission.clone(),
                activation.preparation_scope(),
            );
            // Let the retained observation age out, as it does while a loaded
            // host probes and censuses the first range.
            let aged = tokio::time::timeout(Duration::from_secs(30), async {
                while ingress_permission
                    .validate_observation_freshness(crate::fragment_index_cluster::unix_ms())
                    .is_ok()
                {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await;
            assert!(aged.is_ok(), "the retained observation ages out");
            let retained = gate
                .retained_ingress(&assignment)
                .expect("the actual retained ingress");
            gate.validate_preparing_generation(&[retained])
                .await
                .expect("a current preparing owner spawns past its retained observation")
                .expect("the spawn checks a current observation");
            ingress_fixture.close().await;
            assert_eq!(
                state
                    .store
                    .settle_source_assigned_without_activation(&assignment)
                    .await
                    .expect("actual closure and sealed assignment cleanup"),
                SourceReleaseOutcome::Released
            );
            assert_eq!(manager.admissions().software_in_use(), 0);
            assert!(manager.source_lookup_for_test(&assignment).is_none());
        })
        .await;
        return;
    }
    if mode == 52 {
        let gate = FixtureSourceProducerAuthority::new(
            Arc::clone(&state.store),
            state.cluster.source_members(),
            Arc::clone(&state.sharing.key),
            state.sharing.accepted_drivers.boot_id(),
            ingress_permission.clone(),
            activation.preparation_scope(),
        );
        assert!(gate.current_preparation(&assignment).await.is_ok());
        ingress_fixture.close().await;
        assert!(gate.current_preparation(&assignment).await.is_err());
        assert_eq!(
            state
                .store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("actual closure and sealed assignment cleanup"),
            SourceReleaseOutcome::Released
        );
        assert_eq!(manager.admissions().software_in_use(), 0);
        assert!(manager.source_lookup_for_test(&assignment).is_none());
        return;
    }
    if matches!(mode, 48..=50) {
        Box::pin(async {
            // A real factory validation refusal, with a genuine acquired/assigned
            // Source claim and activation authority. No registry flag or SQL
            // absence is used to manufacture its no-admission receipt.
            let other = if mode == 49 {
                Arc::clone(&state)
            } else if mode == 50 {
                let mut other = source_fixture_state();
                let owned = Arc::get_mut(&mut other).expect("sole replacement registry fixture");
                owned.store = Arc::clone(&state.store);
                owned.replace_membership(state.cluster.test_membership().clone());
                owned.node_id = state.node_id.clone();
                assert_ne!(
                    owned.sharing.accepted_drivers.boot_id(),
                    ingress_permission.registry_boot_id()
                );
                assert!(prepared.source_matches_assignment_for_test(&assignment));
                other
            } else {
                source_fixture_state()
            };
            if mode == 48 {
                assert!(!Arc::ptr_eq(&state.store, &other.store));
            }
            let refusal = manager
                .start_source_worker(
                    crate::http::transcode_deps::shared(&other),
                    assignment.clone(),
                    *activation,
                    ingress_permission,
                    prepared,
                    Instant::now() + Duration::from_secs(15),
                )
                .await
                .err()
                .expect("actual factory refusal");
            assert_eq!(
                refusal.reason(),
                crate::transcode::source_actor::SourceWorkerError::Conflict
            );
            assert!(refusal.assignment().same_identity(&assignment));
            ingress_fixture.close().await;
            assert_eq!(
                state
                    .store
                    .settle_source_assigned_without_activation(refusal.assignment())
                    .await
                    .expect("exact g1 accounting cleanup after real factory receipt"),
                SourceReleaseOutcome::Released
            );
            assert!(manager.source_lookup_for_test(&assignment).is_none());
            assert_eq!(manager.admissions().software_in_use(), 0);
        })
        .await;
        return;
    }
    #[cfg(target_os = "linux")]
    if (80..=83).contains(&mode) {
        settlement_tests::exercise(
            state,
            manager,
            prepared,
            assignment,
            (*activation, ingress_permission),
            ingress_fixture,
            mode,
        )
        .await;
        return;
    }
    let mut index_pause = match mode {
        6 => Some(manager.source_index_hooks_for_test().pause_after_spawn()),
        7 | 9 | 10 | 11 => Some(manager.source_index_hooks_for_test().pause_before_spawn()),
        8 => Some(
            manager
                .source_index_hooks_for_test()
                .pause_after_wait_failure(),
        ),
        13 => {
            #[cfg(target_os = "linux")]
            {
                manager
                    .source_probe_hooks_for_test()
                    .arm_fixed_native(false);
                None
            }
            #[cfg(not(target_os = "linux"))]
            {
                Some(manager.source_probe_hooks_for_test().pause_after_spawn())
            }
        }
        17 => {
            #[cfg(target_os = "linux")]
            {
                Some(
                    manager
                        .source_probe_hooks_for_test()
                        .pause_before_fixed_inputs(),
                )
            }
            #[cfg(not(target_os = "linux"))]
            {
                Some(manager.source_probe_hooks_for_test().pause_before_spawn())
            }
        }
        14 | 16 | 18 => Some(manager.source_probe_hooks_for_test().pause_before_spawn()),
        15 => {
            #[cfg(target_os = "linux")]
            {
                manager.source_probe_hooks_for_test().arm_fixed_native(true);
                None
            }
            #[cfg(not(target_os = "linux"))]
            {
                Some(
                    manager
                        .source_probe_hooks_for_test()
                        .pause_after_wait_failure(),
                )
            }
        }
        #[cfg(target_os = "linux")]
        SOURCE_FIXTURE_AGED_PLANNING_LOST_FLOOR => {
            Some(manager.source_probe_hooks_for_test().pause_before_spawn())
        }
        20 => Some(manager.source_probe_hooks_for_test().pause_after_evidence()),
        SOURCE_FIXTURE_PROFILE5_PROOF => Some(
            manager
                .source_probe_hooks_for_test()
                .pause_after_dovi_proof_spawn(),
        ),
        22 => Some(manager.source_native_hooks_for_test().pause_after_spawn()),
        23 | 25 | 26 | 27 | 57 | 58 | 84 => {
            Some(manager.source_native_hooks_for_test().pause_before_spawn())
        }
        24 => Some(
            manager
                .source_native_hooks_for_test()
                .pause_after_wait_failure(),
        ),
        _ => None,
    };
    if mode == 58 {
        // Native caption facts need no stored probe. The encoded video still
        // must satisfy its independent stored-vs-held scan attestation.
        let video_probe = state
            .store
            .get_file_probe_json(prepared.file().id)
            .await
            .expect("stored video scan evidence")
            .expect("encoded fixture has its required video probe");
        client
            .execute(
                "UPDATE files SET probe_json=NULL WHERE id=1",
                hiqlite::params!(),
            )
            .await
            .expect("isolate absent stored caption probe");
        assert!(state
            .store
            .get_file_probe_json(prepared.file().id)
            .await
            .expect("probe absence")
            .is_none());
        let tracks = SourceNativeTracks::prepare(
            prepared.file(),
            &assignment,
            prepared.native_subtitles().1,
            state.subs_dir.clone(),
        )
        .expect("native track group uses only held track facts with no stored probe");
        assert!(tracks.has_track(0));
        assert_eq!(tracks.selected(), Some(0));
        client
            .execute(
                "UPDATE files SET probe_json=$1 WHERE id=1",
                hiqlite::params!(video_probe),
            )
            .await
            .expect("restore independent video attestation before encoded Start");
    }
    #[cfg(target_os = "linux")]
    let restart_fence = if restart_case == Some(0) {
        Some(restart_admission_tests::before_factory(&state).await)
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    let processed_stop = if mode == SOURCE_FIXTURE_PROCESSED_ADMIN_STOP {
        use tokio::io::AsyncReadExt;
        let (spawned_tx, spawned_rx) = tokio::sync::oneshot::channel();
        let (reader_closed_tx, reader_closed_rx) = tokio::sync::oneshot::channel();
        let (reader_release_tx, reader_release_rx) = tokio::sync::oneshot::channel();
        manager.arm_source_processed_activity_hook(Box::new(move |producer, cancel| {
            Box::pin(async move {
                let mut child = tokio::process::Command::new("sleep")
                    .arg("30")
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .expect("actual processed child");
                let mut stdout = child.stdout.take().expect("actual processed stdout");
                producer.attach_owned(child, 0, None).await;
                let reader = tokio::spawn(async move {
                    let mut drained = Vec::new();
                    stdout
                        .read_to_end(&mut drained)
                        .await
                        .expect("actual reader EOF");
                    let _ = reader_closed_tx.send(());
                    reader_release_rx
                        .await
                        .expect("reader held until admin Stop checks");
                });
                let _ = spawned_tx.send(());
                cancel.cancelled().await;
                retire_processed_source_child_for_test(&producer)
                    .await
                    .expect("reap processed child");
                reader.await.expect("join processed reader");
            })
        }));
        Some((spawned_rx, reader_closed_rx, reader_release_tx))
    } else {
        None
    };
    if mode == SOURCE_FIXTURE_REFUSED_START_BUDGET {
        state
            .store
            .put_setting(keys::VOD_PRESENTATION, " 0 ")
            .await
            .expect("VOD presentation off");
    }
    let admitted = Box::pin(manager.start_source_worker(
        crate::http::transcode_deps::shared(&state),
        assignment.clone(),
        *activation,
        ingress_permission,
        prepared,
        // Mode 16 spends five seconds of this start ageing its observation,
        // then plans, probes and publishes for real.
        Instant::now() + Duration::from_secs(if mode == 16 { 60 } else { 15 }),
    ))
    .await;
    #[cfg(target_os = "linux")]
    if let Some(fence) = restart_fence {
        restart_admission_tests::refused_factory(
            &state,
            &manager,
            &assignment,
            admitted,
            ingress_fixture,
            fence,
        )
        .await;
        return;
    }
    let actor = admitted.expect("owned Source task");
    if mode == SOURCE_FIXTURE_REFUSED_START_BUDGET {
        assert!(actor
            .wait_ready(Instant::now() + Duration::from_secs(15))
            .await
            .is_err());
        assert_eq!(actor.startup_failure_stage(), Some("startup_budget"));
        let reason = actor
            .startup_failure_reason()
            .expect("the budget error is kept");
        assert!(!reason.is_empty(), "{reason}");
        return;
    }
    if mode == 54 {
        Box::pin(async {
        actor
            .wait_ready(Instant::now() + Duration::from_secs(15))
            .await
            .expect("actual admitted owner");
        ingress_fixture.close_transport(false, None).await;
        let fresh = state
            .cluster
            .test_membership()
            .observe_source_authority()
            .await
            .expect("gap members")
            .expect("gap floor");
        assert!(state
            .store
            .prepare_source_ingress_admission(
                &assignment,
                state.sharing.accepted_drivers.boot_id(),
                &fresh
            )
            .await
            .expect("initial admission requires a current driver")
            .is_none());
        let retained = actor
            .retained_ingress_for_test(&assignment)
            .expect("actual owner's initial permission");
        assert!(
            actor
                .authorize_generation_for_test(&[retained])
                .await
                .is_ok(),
            "ordinary closed connection cannot end a still-admitted producer"
        );
        let reconnected = Box::pin(SourceFactoryIngressFixture::new(
            Arc::clone(&state),
            &assignment,
        ))
        .await;
        let monitor = reconnected.monitor_actor(actor.clone());
        let opened = actor
            .open_resource(
                &SharingHlsResource::parse("index.m3u8").expect("typed reconnect resource"),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("reconnected owner still serves media");
        let (payload, guard) = opened.into_parts();
        assert!(
            matches!(payload, SourceResourcePayload::Playlist(bytes) if bytes.starts_with(b"#EXTM3U"))
        );
        drop(guard);
        tokio::time::timeout(Duration::from_secs(10), actor.retire_for_test())
            .await
            .expect("actual reconnect retirement budget")
            .expect("actual reconnect retirement");
        monitor.join().await;
        })
        .await;
        return;
    }
    let ingress_monitor = ingress_fixture.monitor_actor(actor.clone());
    let joined = manager
        .source_lookup_for_test(&assignment)
        .expect("full assignment lookup");
    assert!(actor.same_source_worker_for_test(&joined));
    #[cfg(target_os = "linux")]
    if let Some(case) = restart_case {
        drop(joined);
        restart_admission_tests::after_factory(
            &state,
            &manager,
            &actor,
            &assignment,
            mode,
            case,
            ingress_monitor,
        )
        .await;
        return;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = restart_case;
    #[cfg(target_os = "linux")]
    if matches!(mode, 13 | 15) {
        drop(joined);
        fixed_native::exercise(&state, &manager, &actor, &assignment, mode, ingress_monitor).await;
        return;
    }
    #[cfg(target_os = "linux")]
    if let Some((spawned, reader_closed, reader_release)) = processed_stop {
        Box::pin(async {
            tokio::time::timeout(Duration::from_secs(5), spawned)
                .await
                .expect("processed child spawn deadline")
                .expect("actual processed child spawned");
            let activities = manager.source_processed_activities();
            let [activity] = activities.as_slice() else {
                panic!("one admitted Source processed Activity before publication");
            };
            let stop_id = activity.stop_id.clone();
            assert_eq!(activity.title, "source.mp4");
            assert_eq!(activity.viewer, "c".repeat(64));
            let plurx_core::playback_principal::PlaybackPrincipal::Sharing { grant_id, .. } =
                assignment.binding().principal()
            else {
                panic!("actual shared Source principal");
            };
            assert_eq!(activity.grant, grant_id.to_string());
            assert!(activity.session_id.is_none());
            assert!(state
                .store
                .media_session_route_by_incarnation(
                    &assignment.binding().incarnation_id().to_string()
                )
                .await
                .expect("unpublished processed route")
                .is_none());
            let stop_manager = Arc::clone(&manager);
            let mut stop =
                tokio::spawn(async move { stop_manager.stop_source_session(&stop_id).await });
            tokio::time::timeout(Duration::from_secs(5), reader_closed)
                .await
                .expect("processed reader EOF deadline")
                .expect("reader closed after actual child reap");
            assert!(
                tokio::time::timeout(Duration::from_millis(50), &mut stop)
                    .await
                    .is_err(),
                "admin Stop waits for the retained reader after child reap"
            );
            assert_eq!(manager.source_processed_activities().len(), 1);
            reader_release.send(()).expect("release retained reader");
            assert!(tokio::time::timeout(Duration::from_secs(10), stop)
                .await
                .expect("admin Stop settlement deadline")
                .expect("admin Stop task")
                .expect("actual Source retirement"));
            assert!(manager.source_processed_activities().is_empty());
            assert!(manager.source_lookup_for_test(&assignment).is_none());
            assert!(actor.wait_ready(Instant::now()).await.is_err());
            assert!(state
                .store
                .media_session_route_by_incarnation(
                    &assignment.binding().incarnation_id().to_string()
                )
                .await
                .expect("no processed publication after Stop")
                .is_none());
            ingress_monitor.join().await;
        })
        .await;
        return;
    }
    if matches!(mode, 22..=27 | 57 | 58 | 84) {
        Box::pin(async {
            // The hook is armed before Start. Publication must happen without
            // reaching a native child, for both copy and encoded recipes.
            actor
                .wait_ready(Instant::now() + Duration::from_secs(15))
                .await
                .expect("native subtitle work cannot gate publication");
            assert_eq!(manager.source_native_hooks_for_test().spawned_pid(), 0);
            let pause = index_pause.take().expect("native operation hook");
            let owned = actor.clone();
            let call = tokio::spawn(Box::pin(async move {
                owned
                    .open_resource(
                        &SharingHlsResource::parse("subs/0/seg00000.vtt").expect("native segment"),
                        Instant::now() + Duration::from_secs(15),
                    )
                    .await
            }));
            let held = pause.reached().await;
            // The window rides on its session: it charges no copy slot.
            assert_eq!(
                manager.admissions().software_in_use(),
                0,
                "a caption window takes no copy slot of its own"
            );
            let route = state
                .store
                .media_session_route_by_incarnation(
                    &assignment.binding().incarnation_id().to_string(),
                )
                .await
                .expect("published route")
                .expect("window work is post-publication");
            assert_eq!(route.publication_ready_at_ms, 0);
            assert!(actor.source_body_count_for_test() > 0);
            if mode == 23 {
                state
                    .store
                    .put_setting(keys::SHARING_ENABLED, "false")
                    .await
                    .expect("disable sharing before window spawn");
            }
            if mode == 26 {
                let file = state.store.get_file(1).await.expect("file").expect("file");
                std::fs::write(&file.path, b"changed native physical source")
                    .expect("physical drift");
            }
            if matches!(mode, 25 | 84) {
                tokio::time::sleep(Duration::from_millis(5100)).await;
            }
            if matches!(mode, 27 | 84) {
                client
                    .execute(
                        "DELETE FROM cluster_node_capabilities WHERE capability=$1",
                        hiqlite::params!(
                            plurx_core::cluster::membership::SHARING_PURPOSE_KEYS_CAPABILITY
                        ),
                    )
                    .await
                    .expect("lost purpose floor");
            }
            if matches!(mode, 22 | 24) {
                call.abort();
                assert!(matches!(call.await, Err(error) if error.is_cancelled()));
                actor.request_source_retirement_for_test();
                tokio::time::sleep(Duration::from_millis(100)).await;
                // What holds retirement here is the window's custody of the held
                // source and its child until the reap, not a copy slot: it has
                // none.
                assert!(
                    actor.settlement_status().is_none(),
                    "actual child/readers retain Source retirement"
                );
                assert_eq!(manager.admissions().software_in_use(), 0);
                drop(held);
            } else {
                drop(held);
                let outcome = call.await.expect("native window waiter");
                if matches!(mode, 25 | 57 | 58) {
                    let (payload, guard) =
                        outcome.expect("fresh owned window authority").into_parts();
                    let SourceResourcePayload::SubtitleText(bytes) = payload else {
                        panic!("actual caption bytes")
                    };
                    assert!(String::from_utf8_lossy(&bytes).contains("Actual Source caption"));
                    drop(guard);
                } else {
                    assert!(outcome.is_err());
                    if mode == 84 {
                        assert_eq!(
                            manager.source_native_hooks_for_test().spawned_pid(),
                            0,
                            "expired original observation cannot launch without a fresh proof"
                        );
                    }
                }
            }
            tokio::time::timeout(Duration::from_secs(10), actor.retire_for_test())
                .await
                .expect("window physical settlement budget")
                .expect("actual window settlement");
            assert_eq!(manager.admissions().software_in_use(), 0);
            assert!(manager.source_lookup_for_test(&assignment).is_none());
            ingress_monitor.join().await;
        })
        .await;
        return;
    }
    if let Some(pause) = index_pause {
        Box::pin(async {
            let held = tokio::time::timeout(Duration::from_secs(30), pause.reached())
                .await
                .expect("FAILURE watchdog: original Source stage was not reached");
            let fixed = cfg!(target_os = "linux") && source_fixture_fixed_planning(mode);
            assert_eq!(
                manager.admissions().software_in_use(),
                if fixed || mode == 20 { 0 } else { 4 }
            );
            #[cfg(target_os = "linux")]
            if fixed {
                let counts = planning_inventory(
                    manager
                        .source_runtime_for_test()
                        .expect("real Source runtime"),
                    Instant::now() + Duration::from_secs(30),
                    "complete P/M stage inventory",
                )
                .await;
                assert_eq!(counts.metadata_owners, 1);
                assert_eq!(counts.native_roles_held, usize::from(mode != 20));
                assert_eq!(
                    counts.original_tasks_pending, 0,
                    "the pre-collector/after-close fixture stage is not native entry proof"
                );
            }
            assert!(manager.source_vod_for_test().session_ids().await.is_empty());
            assert!(state
                .store
                .media_session_route_by_incarnation(
                    &assignment.binding().incarnation_id().to_string()
                )
                .await
                .expect("no preactivation media route")
                .is_none());
            let pid = if source_fixture_native(mode) {
                manager.source_native_hooks_for_test().spawned_pid()
            } else if source_fixture_encoded(mode) {
                manager.source_probe_hooks_for_test().spawned_pid()
            } else {
                manager.source_index_hooks_for_test().spawned_pid()
            };
            if !fixed {
                if matches!(
                    mode,
                    6 | 8 | 13 | 15 | 20 | 22 | 24 | SOURCE_FIXTURE_PROFILE5_PROOF
                ) {
                    assert!(pid > 0, "actual legacy Source child started");
                } else {
                    assert_eq!(pid, 0, "legacy refusal point precedes its child");
                }
            }
            // Fixed mode20 already joined its actual native tasks; its legacy
            // PID slot is unused and cannot stand in for native absence proof.
            assert!(matches!(
                actor.wait_ready(Instant::now()).await,
                Err(SourceWorkerError::Deadline)
            ));
            drop(joined); // A disconnected waiter cannot abandon the scan owner.
            if mode == SOURCE_FIXTURE_PROFILE5_PROOF {
                // Activity attributes the child to the shared start, with a Stop.
                let row = plurx_core::process::priority::running()
                    .into_iter()
                    .find(|row| row.pid == pid)
                    .expect("the Source proof child is listed in Activity");
                assert_eq!(row.purpose, source_dovi_pixel_proof_purpose_for_test());
                assert_eq!(row.class, crate::process_control::ChildClass::Realtime);
                #[cfg(target_os = "linux")]
                assert!(row.stoppable, "Activity can stop the proof child");
            }
            if matches!(
                mode,
                6 | 7 | 13 | 14 | 22 | 23 | SOURCE_FIXTURE_PROFILE5_PROOF
            ) {
                state
                    .store
                    .put_setting(keys::SHARING_ENABLED, "false")
                    .await
                    .expect("actual saved sharing off");
            }
            if mode == 20 {
                state
                    .store
                    .put_setting(keys::SW_POOL_THREADS, "0")
                    .await
                    .expect("actual encoder capacity removed after confirmed probe settlement");
            }
            if matches!(mode, 10 | 17 | 26) {
                let file = state
                    .store
                    .get_file(1)
                    .await
                    .expect("file")
                    .expect("actual file");
                std::fs::write(&file.path, b"changed physical Source before scan")
                    .expect("actual held Source object drift");
            }
            let lost_floor = matches!(mode, 11 | 18 | 27);
            #[cfg(target_os = "linux")]
            let lost_floor = lost_floor || mode == SOURCE_FIXTURE_AGED_PLANNING_LOST_FLOOR;
            if lost_floor {
                client
                    .execute(
                        "DELETE FROM cluster_node_capabilities WHERE capability=$1",
                        hiqlite::params!(
                            plurx_core::cluster::membership::SHARING_PURPOSE_KEYS_CAPABILITY
                        ),
                    )
                    .await
                    .expect("actual purpose capability disappearance after observation");
            }
            let aged = matches!(mode, 9 | 16 | 25);
            #[cfg(target_os = "linux")]
            let aged = aged || mode == SOURCE_FIXTURE_AGED_PLANNING_LOST_FLOOR;
            if aged {
                tokio::time::sleep(Duration::from_millis(5100)).await;
            }
            assert_eq!(
                manager.admissions().software_in_use(),
                if fixed || mode == 20 { 0 } else { 4 },
                "actual P/M custody or legacy permit matches its own stage"
            );
            assert_eq!(actor.settlement_status(), None);
            drop(held);
            if fixed && mode == 16 {
                // Real native planning and a first publication follow; only a
                // hang reaches this bound.
                actor
                    .wait_ready(Instant::now() + Duration::from_secs(90))
                    .await
                    .expect(
                        "planning runs on the current proof, not the retained observation's age",
                    );
            } else {
                assert!(actor
                    .wait_ready(Instant::now() + Duration::from_secs(10))
                    .await
                    .is_err());
            }
            tokio::time::timeout(Duration::from_secs(10), actor.retire_for_test())
                .await
                .expect("actual index retirement budget")
                .expect("confirmed scan/no-media-producer cleanup");
            assert_eq!(manager.admissions().software_in_use(), 0);
            if fixed && mode == 16 {
                // This start was activated, so none of the refusal checks apply.
                assert!(manager.source_lookup_for_test(&assignment).is_none());
                ingress_monitor.join().await;
                return;
            }
            if mode == SOURCE_FIXTURE_PROFILE5_PROOF {
                assert!(
                    !plurx_core::process::priority::running()
                        .iter()
                        .any(|row| row.pid == pid),
                    "retirement settles only after the proof child is reaped"
                );
                let file = state.store.get_file(1).await.expect("file").expect("file");
                assert_eq!(
                    manager.source_dovi_verdict_for_test(&file),
                    None,
                    "an interrupted proof is not a verdict"
                );
            }
            assert!(manager.source_lookup_for_test(&assignment).is_none());
            let file = state
                .store
                .get_file(1)
                .await
                .expect("retained file")
                .expect("actual file");
            assert!(state
                .store
                .fragment_index(
                    1,
                    &crate::fragindex::identity_for(
                        &file,
                        plurx_core::transcode::CopyVideoOptions::new(false, false)
                    )
                )
                .await
                .expect("refused index publication")
                .is_none());
            assert_eq!(
                state
                    .store
                    .settle_source_assigned_without_activation(&assignment)
                    .await
                    .expect("already physically settled exact replay"),
                SourceReleaseOutcome::ExactReplay
            );
            ingress_monitor.join().await;
        })
        .await;
        return;
    }
    if matches!(mode, 3 | 19) {
        Box::pin(async {
            assert!(actor
                .wait_ready(Instant::now() + Duration::from_secs(10))
                .await
                .is_err());
            tokio::time::timeout(Duration::from_secs(10), actor.retire_for_test())
                .await
                .expect("owned no-spawn cleanup budget")
                .expect("actual admission failed without a child");
            assert_eq!(manager.admissions().software_in_use(), 0);
            #[cfg(target_os = "linux")]
            if mode == 19 {
                manager
                    .source_probe_hooks_for_test()
                    .assert_fixed_cpu_refusal();
                let runtime = manager
                    .source_runtime_for_test()
                    .expect("exclusive fresh19runtime");
                let accounting = runtime
                    .accounting()
                    .expect("actual negative admission accounting");
                assert!(matches!(
                    accounting.capacity.cpu_ns_per_second,
                    plurx_core::process::observation::Metric::Known(0)
                ));
                assert_eq!(
                    accounting.used,
                    plurx_core::adaptive_resources::ResourceVector::default()
                );
                let counts = planning_inventory(
                    runtime,
                    Instant::now() + Duration::from_secs(30),
                    "complete postrefusal inventory",
                )
                .await;
                assert_eq!(counts.native_roles_held, 0);
                assert_eq!(counts.metadata_owners, 0);
                assert_eq!(counts.original_tasks_pending, 0);
            }

            assert!(state
                .store
                .media_session_route_by_incarnation(
                    &assignment.binding().incarnation_id().to_string()
                )
                .await
                .expect("no provisional route")
                .is_none());
            assert!(manager.source_vod_for_test().session_ids().await.is_empty());
            assert!(manager.source_lookup_for_test(&assignment).is_none());
            assert_eq!(
                state
                    .store
                    .settle_source_assigned_without_activation(&assignment)
                    .await
                    .expect("already settled exact SQL replay"),
                SourceReleaseOutcome::ExactReplay
            );
            ingress_monitor.join().await;
        })
        .await;
        return;
    }
    // A cancelled response wait leaves the independently owned start intact.
    assert!(matches!(
        actor.wait_ready(Instant::now()).await,
        Err(SourceWorkerError::Deadline)
    ));
    let response = actor
        .wait_ready(Instant::now() + Duration::from_secs(15))
        .await
        .unwrap_or_else(|error| {
            panic!(
                "actual published actor: {error:?} at {:?}: {:?}",
                actor.startup_failure_stage(),
                actor.startup_failure_reason()
            )
        });
    assert!(response.control.is_some());
    if mode == 28 {
        Box::pin(async {
        // A node with no copy slot left at all (three threads, a copy needs
        // four): the playing session's caption window is still served,
        // because it rides on that session rather than taking a slot.
        state
            .store
            .put_setting(keys::SW_POOL_THREADS, "3")
            .await
            .expect("no copy slot left after publication");
        let caption = actor
            .open_resource(
                &SharingHlsResource::parse("subs/0/seg00000.vtt").expect("native window"),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("the session's caption window needs no copy slot");
        let (payload, guard) = caption.into_parts();
        assert!(
            matches!(payload, SourceResourcePayload::SubtitleText(bytes) if String::from_utf8_lossy(&bytes).contains("Actual Source caption"))
        );
        drop(guard);
        assert_eq!(manager.admissions().software_in_use(), 0);
        let movie = actor
            .open_resource(
                &SharingHlsResource::parse("index.m3u8").expect("movie resource"),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("the movie is served beside it");
        let (_, guard) = movie.into_parts();
        drop(guard);
        actor
            .retire_for_test()
            .await
            .expect("no-child native retirement");
        ingress_monitor.join().await;
        })
        .await;
        return;
    }

    if source_fixture_encoded(mode) {
        let value = serde_json::to_value(&response).expect("complete encoded response");
        assert_eq!(value["height"], 72);
        assert_eq!(
            value["encoder"],
            plurx_core::transcode::Encoder::Software.label()
        );
        let segment = actor
            .open_resource(
                &SharingHlsResource::parse("seg00000.m4s").expect("typed actual encoded segment"),
                Instant::now() + Duration::from_secs(10),
            )
            .await
            .expect("actual encoded segment");
        let (payload, guard) = segment.into_parts();
        let SourceResourcePayload::File(file) = payload else {
            panic!("encoded media file")
        };
        assert!(file.len > 0);
        drop(file);
        drop(guard);
    }

    #[cfg(unix)]
    match mode {
        5 => manager
            .source_index_hooks_for_test()
            .assert_closed_parent_settlements(),
        12 => {
            #[cfg(target_os = "linux")]
            if let Some(runtime) = manager.source_runtime_for_test() {
                let counts = planning_inventory(
                    runtime,
                    Instant::now() + Duration::from_secs(30),
                    "actual selected P/M inventory",
                )
                .await;
                assert_eq!(
                    counts.native_roles_held, 0,
                    "the actor finished the original P native closer"
                );
                assert_eq!(
                    counts.metadata_owners, 1,
                    "actual serving Encoding aliases retain M"
                );
            } else {
                manager
                    .source_probe_hooks_for_test()
                    .assert_closed_parent_settlements();
            }
            #[cfg(not(target_os = "linux"))]
            manager
                .source_probe_hooks_for_test()
                .assert_closed_parent_settlements();
        }
        _ => {}
    }

    if mode == 5 {
        let file = state
            .store
            .get_file(1)
            .await
            .expect("actual file")
            .expect("retained file");
        let probe = state
            .store
            .get_file_probe_json(1)
            .await
            .expect("retained recipe facts");
        // The Source's own copy options: for a Dolby Vision strip this is
        // the `dovi_rpu=strip=1` identity local indexes, not `filter_units`.
        let options = manager.source_copy_options_for_test(&file, probe.as_deref(), false, false);
        if dolby_vision_strip {
            assert_eq!(
                options,
                copy_video_pipeline_for_test(&file, probe.as_deref(), true, false, false)
            );
        }
        let index = state
            .store
            .fragment_index(1, &crate::fragindex::identity_for(&file, options))
            .await
            .expect("actual Source scan result")
            .expect("complete cold index retained");
        assert!(!index.rows.is_empty());
        if hdr10 {
            let object = crate::fragment_index_cluster::inspect_source(&file)
                .await
                .expect("actual source identity");
            let proof = index
                .promotion
                .hevc_configuration
                .as_ref()
                .expect("original HEVC header proof");
            if matches!(video, SourceFixtureVideo::Hdr10UncensusedVarying) {
                // The Source measured the census itself, found the
                // redefinition, and cut the retaining copy: its index is the
                // retaining identity, and the header proof records the
                // change a deleting copy could not have delivered.
                let census = plurx_core::transcode::hevc_census::stored(&file, probe.as_deref())
                    .expect("census recorded by the Source start");
                assert_eq!(
                    census.verdict,
                    plurx_core::transcode::hevc_census::Verdict::Varying
                );
                assert!(options.retains_hevc_parameter_sets());
                assert!(proof.current_on_node(&object, &state.node_id));
                assert!(proof.refusal.is_some(), "{proof:?}");
            } else {
                assert!(proof.permits_on_node(&object, &state.node_id));
                assert!(!proof.permits_on_node(&object, "another-node"));
                assert!(!proof.permits_on_node("another-object", &state.node_id));
            }
            assert!(index.promotion.indexed_hdr10_metadata);
            assert!(!index.promotion.hdr10_sei.is_empty());
        }
    }
    let incarnation = assignment.binding().incarnation_id().to_string();
    let route = state
        .store
        .media_session_route_by_incarnation(&incarnation)
        .await
        .expect("published route")
        .expect("retained route");
    assert_eq!(route.publication_ready_at_ms, 0);
    assert_eq!(route.session_id, response.session_id);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&route.response_json)
            .expect("actual retained DTO"),
        serde_json::to_value(&response).expect("actual complete DTO")
    );
    if mode == 62 || mode == 65 {
        Box::pin(async {
            std::fs::create_dir_all(&state.subs_dir).expect("managed subtitle root");
            let budget = crate::playback_cache::authority_budget_fixture(
                Arc::clone(&state.store),
                vec![state.subs_dir.clone()],
            );
            budget.configure_for_test(0);
            if mode == 65 {
                let (_, guard) = actor
                    .open_start_response(Instant::now() + Duration::from_secs(5))
                    .await
                    .expect("actual Source custody");
                let guard = Arc::new(guard);
                let custody = actor.source_resource_custody_for_test(Arc::clone(&guard));
                let native = actor.source_native_tracks_for_test().expect("native group");
                assert!(
                    matches!(
                        native
                            .stage_sparse_input(
                                vec![0; 4096],
                                &custody,
                                Instant::now() + Duration::from_secs(5)
                            )
                            .await,
                        Err(SourceWorkerError::Capacity)
                    ),
                    "zero disk ceiling refuses before the sparse write"
                );
                assert_eq!(
                    std::fs::read_dir(&state.subs_dir)
                        .expect("subtitle root")
                        .count(),
                    0
                );
                budget.configure_for_test(1024 * 1024);
                let directory_baseline = budget
                    .used_bytes()
                    .await
                    .expect("empty root allocation is part of managed usage");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    assert_eq!(
                        directory_baseline,
                        std::fs::metadata(&state.subs_dir)
                            .expect("empty sidecar root")
                            .blocks()
                            * 512
                    );
                }
                let input = native
                    .stage_sparse_input(
                        vec![0; 4096],
                        &custody,
                        Instant::now() + Duration::from_secs(5),
                    )
                    .await
                    .expect("admitted sparse input");
                assert_eq!(
                    budget.used_bytes().await.expect("held reservation"),
                    directory_baseline + 4096,
                    "the exact sparse input reservation is charged above directory allocation"
                );
                drop(input);
                assert_eq!(
                    budget
                        .used_bytes()
                        .await
                        .expect("closed input releases exact reservation"),
                    directory_baseline
                );
                assert_eq!(
                    std::fs::read_dir(&state.subs_dir)
                        .expect("closed sparse staging root")
                        .count(),
                    0,
                    "input closure leaves no named staging artifact"
                );
                drop(custody);
                drop(guard);
            } else {
                let caption =
                    SharingHlsResource::parse("subs/0/seg00000.vtt").expect("caption demand");
                assert!(
                    matches!(
                        actor
                            .open_resource(&caption, Instant::now() + Duration::from_secs(5))
                            .await,
                        Err(crate::transcode::source_actor::LiveRefusal {
                            error: SourceWorkerError::Capacity,
                            ..
                        })
                    ),
                    "managed zero cache ceiling is caption capacity"
                );
                let movie = actor
                    .open_resource(
                        &SharingHlsResource::parse("index.m3u8").expect("movie playlist"),
                        Instant::now() + Duration::from_secs(5),
                    )
                    .await
                    .expect("same movie stays live");
                drop(movie.into_parts());
                budget.configure_for_test(64 * 1024 * 1024);
                let opened = actor
                    .open_resource(&caption, Instant::now() + Duration::from_secs(5))
                    .await
                    .expect("same owner retries after cache pressure");
                drop(opened.into_parts());
                let native = actor.source_native_tracks_for_test().expect("native group");
                let revision = native.take_held_revision_for_test();
                let path = state.subs_dir.join(&revision);
                let eviction = crate::playback_cache::begin_eviction(&path)
                    .expect("real managed eviction collision")
                    .expect("managed eviction owner");
                let resource = SharingHlsResource::parse(&format!("subs/0/cached-{revision}"))
                    .expect("versioned source window");
                assert!(matches!(
                    actor
                        .open_resource(&resource, Instant::now() + Duration::from_secs(5))
                        .await,
                    Err(crate::transcode::source_actor::LiveRefusal {
                        error: SourceWorkerError::Capacity,
                        ..
                    })
                ));
                drop(eviction);
            }
            actor
                .retire_for_test()
                .await
                .expect("managed caption pressure retirement");
            ingress_monitor.join().await;
        })
        .await;
        return;
    }
    if mode == 63 {
        Box::pin(async {
            let pause = manager.source_native_hooks_for_test().pause_before_spawn();
            let request = source_native_control_request(&response, 1);
            let started = Instant::now();
            let opened = actor
                .control_boxed(request.clone(), Instant::now() + Duration::from_secs(4))
                .await
                .expect("control result has its own response budget");
            let (answer, guard) = opened.into_response(&request);
            assert_eq!(
                answer
                    .expect("accepted control")
                    .delivery
                    .subtitle_readiness
                    .as_deref(),
                Some("warming")
            );
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "parked caption work cannot consume the control budget"
            );
            let held = pause.reached().await;
            assert_eq!(
                actor.source_body_count_for_test(),
                1,
                "response and real work share one counted guard"
            );
            drop(guard);
            actor.request_source_retirement_for_test();
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(
                actor.settlement_status().is_none(),
                "work retains the real control guard after its response"
            );
            drop(held);
            actor
                .retire_for_test()
                .await
                .expect("caption work really joins before Source settlement");
            ingress_monitor.join().await;
        })
        .await;
        return;
    }
    if mode == 61 {
        Box::pin(async {
            let opened = actor
                .open_resource(
                    &SharingHlsResource::parse("subs/0/seg00000.vtt")
                        .expect("current native window"),
                    Instant::now() + Duration::from_secs(5),
                )
                .await
                .expect("derive actual Source window");
            let (_, guard) = opened.into_parts();
            drop(guard);
            let native = actor.source_native_tracks_for_test().expect("native group");
            let revision = native.take_held_revision_for_test();
            let path = state.subs_dir.join(&revision);
            let resource = SharingHlsResource::parse(&format!("subs/0/cached-{revision}"))
                .expect("current Source revision");
            for invalid in [vec![b'x'; 2 * 1024 * 1024 + 1], vec![0xff, 0xfe, 0xfd]] {
                std::fs::write(&path, invalid)
                    .expect("deterministically invalid cached caption bytes");
                assert!(
                    matches!(
                        actor
                            .open_resource(&resource, Instant::now() + Duration::from_secs(5))
                            .await,
                        Err(crate::transcode::source_actor::LiveRefusal {
                            error: SourceWorkerError::Unsupported,
                            ..
                        })
                    ),
                    "caption data bounds are not transient capacity"
                );
            }
            let stop = Instant::now() + Duration::from_secs(3);
            let mut request = source_native_control_request(&response, 1);
            loop {
                let (answer, guard) = actor
                    .control_boxed(request.clone(), Instant::now() + Duration::from_secs(4))
                    .await
                    .expect("invalid caption does not hide accepted movie control")
                    .into_response(&request);
                let unavailable = answer
                    .expect("accepted control")
                    .delivery
                    .subtitle_readiness
                    .as_deref()
                    == Some("unavailable");
                drop(guard);
                if unavailable {
                    break;
                }
                assert!(
                    Instant::now() < stop,
                    "unsupported caption cannot remain warming forever"
                );
                request.sequence += 1;
                tokio::task::yield_now().await;
            }
            actor
                .retire_for_test()
                .await
                .expect("invalid caption cache retirement");
            ingress_monitor.join().await;
        })
        .await;
        return;
    }
    if mode == 60 {
        Box::pin(async {
        let opened = actor
            .open_resource(
                &SharingHlsResource::parse("subs/0/seg00000.vtt").expect("native current window"),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("actual current Source cues");
        let (_, guard) = opened.into_parts();
        let current_object = guard
            .source_fence_for_test()
            .expect("current physical source")
            .object_version()
            .to_owned();
        drop(guard);
        let native = actor.source_native_tracks_for_test().expect("native group");
        let revision = native.take_held_revision_for_test();
        let file = state
            .store
            .get_file(1)
            .await
            .expect("current file")
            .expect("file");
        let other_path = file.path.with_extension("previous-object.mkv");
        std::fs::copy(&file.path, &other_path).expect("same bytes, different physical inode");
        let other = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&other_path)
            .expect("old physical object");
        let metadata = std::fs::metadata(&file.path).expect("current physical metadata");
        other
            .set_times(
                std::fs::FileTimes::new().set_modified(metadata.modified().expect("current mtime")),
            )
            .expect("old object retains identical scanned mtime");
        assert_eq!(other.metadata().expect("old size").len(), metadata.len());
        assert_eq!(
            other
                .metadata()
                .expect("old mtime")
                .modified()
                .expect("mtime"),
            metadata.modified().expect("mtime")
        );
        let old_object = crate::fragment_index_cluster::SourceFence::clone_current_held(&other)
            .expect("old physical identity");
        assert_ne!(old_object.object_version(), current_object);
        let stale_revision = native.revision_for_object_for_test(old_object.object_version());
        assert_ne!(stale_revision, revision);
        let stale_path = state.subs_dir.join(&stale_revision);
        std::fs::write(
            &stale_path,
            b"WEBVTT\n\n00:00:00.200 --> 00:00:01.800\nSTALE OTHER PHYSICAL OBJECT\n",
        )
        .expect("real stale-object cached cues exist");
        let generic = crate::subtitles::vtt_path(&state.subs_dir, &file, 0);
        std::fs::write(
            &generic,
            b"WEBVTT\n\n00:00:00.200 --> 00:00:01.800\nUNATTESTED GENERIC CACHE\n",
        )
        .expect("generic cache has no physical provenance");
        for requested in [
            stale_revision,
            generic
                .file_name()
                .expect("generic revision")
                .to_str()
                .expect("UTF8")
                .to_owned(),
        ] {
            let opened = actor
                .open_resource(
                    &SharingHlsResource::parse(&format!("subs/0/cached-{requested}"))
                        .expect("valid versioned cached resource"),
                    Instant::now() + Duration::from_secs(5),
                )
                .await
                .expect("absent revision answer");
            let (payload, guard) = opened.into_parts();
            let SourceResourcePayload::CachedSubtitle {
                bytes,
                absent,
                complete,
            } = payload
            else {
                panic!("cached caption answer")
            };
            assert!(absent);
            assert!(!complete);
            assert!(bytes.is_empty());
            drop(guard);
        }
        let opened = actor
            .open_resource(
                &SharingHlsResource::parse(&format!("subs/0/cached-{revision}"))
                    .expect("current object revision"),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("current object cache remains readable");
        let (payload, guard) = opened.into_parts();
        assert!(
            matches!(payload, SourceResourcePayload::CachedSubtitle { absent: false, complete: false, bytes } if String::from_utf8_lossy(&bytes).contains("Actual Source caption"))
        );
        drop(guard);
        actor
            .retire_for_test()
            .await
            .expect("physical object cache retirement");
        ingress_monitor.join().await;
        })
        .await;
        return;
    }
    if matches!(mode, 42..=44 | 59) {
        Box::pin(async {
            let native_cache_resource = if mode == 59 {
                let opened = actor
                    .open_resource(
                        &SharingHlsResource::parse("subs/0/seg00000.vtt")
                            .expect("Source-derived window"),
                        Instant::now() + Duration::from_secs(5),
                    )
                    .await
                    .expect("derive from current held Source");
                let (payload, guard) = opened.into_parts();
                assert!(matches!(payload, SourceResourcePayload::SubtitleText(_)));
                drop(guard);
                let native = actor.source_native_tracks_for_test().expect("native group");
                let revision = native.take_held_revision_for_test();
                Some(format!("subs/0/cached-{revision}"))
            } else {
                None
            };
            let resource = SharingHlsResource::parse(native_cache_resource.as_deref().unwrap_or(
                if mode != 43 {
                    "init.mp4"
                } else {
                    "seg00000.m4s"
                },
            ))
            .expect("actual closed Source media resource");
            let activity = manager
                .source_vod_for_test()
                .source_control_observation_for_test(&response.session_id)
                .await
                .expect("actual resource activity");
            let pause = actor.pause_source_resource_for_test();
            let deadline = Instant::now() + Duration::from_secs(if mode == 44 { 2 } else { 20 });
            let owned = actor.clone();
            let call = tokio::spawn(Box::pin(async move {
                owned.open_resource(&resource, deadline).await
            }));
            let paused = pause.reached().await;
            // This exact actual cache descriptor is owned by the parked filesystem
            // job, not a simulated producer/closed flag.
            assert_descriptor(pause, true, "parked job owns its descriptor");
            if mode == 44 {
                let called = call.await.expect("actual timed resource waiter");
                assert!(matches!(
                    called,
                    Err(crate::transcode::source_actor::LiveRefusal {
                        error: SourceWorkerError::Deadline,
                        ..
                    })
                ));
                assert!(
                    actor.source_body_count_for_test() > 0,
                    "timed waiter cannot release actual unfinished filesystem job"
                );
                assert_descriptor(pause, true, "timed waiter leaves the job its descriptor");
                drop(paused);
                tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        let changed = actor.source_changed_for_test().notified();
                        tokio::pin!(changed);
                        changed.as_mut().enable();
                        if actor.source_body_count_for_test() == 0 {
                            break;
                        }
                        changed.await;
                    }
                })
                .await
                .expect("actual timed read job joins");
                assert_eq!(
                    manager
                        .source_vod_for_test()
                        .source_control_observation_for_test(&response.session_id)
                        .await
                        .expect("actual postdeadline resource activity"),
                    activity,
                    "late observation cannot touch viewer inactivity/demand"
                );
                assert_descriptor(
                    pause,
                    false,
                    "timed actual read job descriptor closed before final guard drop",
                );
                actor
                    .retire_for_test()
                    .await
                    .expect("actual timed read retirement");
                ingress_monitor.join().await;
                return;
            }
            call.abort();
            assert!(matches!(call.await, Err(error) if error.is_cancelled()));
            actor.request_source_retirement_for_test();
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(
                actor.settlement_status().is_none(),
                "actual opened Source job retains retirement through cancelled waiter"
            );
            assert_descriptor(
                pause,
                true,
                "cancelled waiter leaves the job its descriptor",
            );
            drop(paused);
            tokio::time::timeout(Duration::from_secs(10), actor.retire_for_test())
                .await
                .expect("actual read job settlement deadline")
                .expect("actual joined read job and physical retirement");
            assert_eq!(actor.settlement_status(), Some(Ok(())));
            assert_descriptor(
                pause,
                false,
                "actual read descriptor closes before settled actor is visible",
            );
            ingress_monitor.join().await;
        })
        .await;
        return;
    }
    if (36..=41).contains(&mode) || mode == 45 {
        Box::pin(async {
        let baseline = manager
            .source_vod_for_test()
            .source_control_observation_for_test(&response.session_id)
            .await
            .expect("actual activity");
        if mode == 36 {
            let opened = actor
                .open_status(Instant::now() + Duration::from_secs(10))
                .await
                .expect("actual guarded Source status");
            let (status, held) = opened.into_parts();
            let value = serde_json::to_value(&status).expect("closed telemetry");
            assert!(value.get("file_id").is_none());
            assert!(value.get("id").is_none());
            assert!(value.get("producer_failed").is_none());
            assert!(value.get("final").is_some());
            assert_eq!(value["playlist_shape"], "vod");
            assert_eq!(value["target_height"], response.height);
            assert_eq!(
                manager
                    .source_vod_for_test()
                    .source_control_observation_for_test(&response.session_id)
                    .await
                    .expect("activity after status"),
                baseline
            );
            actor.request_source_retirement_for_test();
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(
                actor.settlement_status().is_none(),
                "actual status Body holds retirement"
            );
            drop(held);
            actor
                .retire_for_test()
                .await
                .expect("actual status retirement");
            ingress_monitor.join().await;
            return;
        }
        let pause = actor.pause_source_status_for_test(matches!(mode, 39 | 41));
        let owned = actor.clone();
        let call = tokio::spawn(Box::pin(async move {
            owned
                .open_status(Instant::now() + Duration::from_secs(14))
                .await
        }));
        let pause_guard = pause.reached().await;
        match mode {
            37 => {
                state
                    .store
                    .put_setting(keys::SHARING_ENABLED, "false")
                    .await
                    .expect("saved switch race");
            }
            38 => {
                client
                    .execute(
                        "DELETE FROM cluster_node_capabilities WHERE capability=$1",
                        hiqlite::params!(
                            plurx_core::cluster::membership::SHARING_PURPOSE_KEYS_CAPABILITY
                        ),
                    )
                    .await
                    .expect("actual purpose floor race");
            }
            39 => {
                call.abort();
                assert!(matches!(call.await, Err(error) if error.is_cancelled()));
                actor.request_source_retirement_for_test();
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert!(actor.settlement_status().is_none(), "owned status observation must retain its actual guard after waiter cancellation");
                drop(pause_guard);
                actor
                    .retire_for_test()
                    .await
                    .expect("actual status job joins retirement");
                ingress_monitor.join().await;
                return;
            }
            40 | 41 => tokio::time::sleep(Duration::from_millis(5100)).await,
            45 => {
                // Another renewal by this same owner wins the optimistic
                // lease race while the observation is parked between its
                // proof read and its renewal.
                let (_, concurrent) = actor
                    .open_start_response(Instant::now() + Duration::from_secs(5))
                    .await
                    .expect("concurrent same-owner renewal");
                drop(concurrent);
            }
            _ => unreachable!(),
        }
        drop(pause_guard);
        let outcome = call.await.expect("owned status waiter");
        if matches!(mode, 41 | 45) {
            let (status, guard) = outcome
                .expect("fresh observation after parked status read or lost lease race")
                .into_parts();
            assert_eq!(status.playlist_shape_for_test(), "vod");
            drop(guard);
            if mode == 45 {
                // Its own second write would only defeat the next renewal.
                assert!(
                    actor.adopted_renewals_for_test() >= 1,
                    "the loser uses the lease its own session just extended"
                );
            }
        } else {
            assert!(matches!(outcome, Err(SourceWorkerError::Unavailable)));
        }
        assert_eq!(
            manager
                .source_vod_for_test()
                .source_control_observation_for_test(&response.session_id)
                .await
                .expect("status activity unchanged"),
            baseline
        );
        actor
            .retire_for_test()
            .await
            .expect("actual raced status retirement");
        ingress_monitor.join().await;
        })
        .await;
        return;
    }
    if (30..=35).contains(&mode) || matches!(mode, 46 | 47) {
        Box::pin(async {
        use crate::playback_control::*;
        let bootstrap = response
            .control
            .as_ref()
            .expect("actual Source control tuple");
        let quality = if mode == 31 {
            serde_json::json!({"mode":"manual","height":144})
        } else {
            serde_json::json!({"mode":"original"})
        };
        let request:ControlRequestV1 = serde_json::from_value(serde_json::json!({
            "protocol":PROTOCOL_V1,"generation":bootstrap.generation,"control_epoch":bootstrap.control_epoch,
            "client_instance_id":uuid::Uuid::new_v4().to_string(),"sequence":1,"demand":"active",
            "position_ms":0,"buffered_from_ms":0,"buffered_through_ms":1000,"playback_rate":1.0,
            "render_state":"seeking","seek_target_ms":1000,
            "selection":{"quality":quality,"audio_track":null,"subtitle":{"mode":"native","track":0},"audio_offset_ms":0,"codec":"auto","dynamic_range":"auto"},
            "capabilities":{"platform":"web","max_height":2160,"codecs":["h264"],"dynamic_ranges":["sdr"],"dual_player_preparation":false},
            "supported_actions":[],"intent":null
        })).expect("actual legacy no-intent Source seek");
        let control_deadline = || Instant::now() + Duration::from_secs(10);
        if (32..=35).contains(&mode) {
            let baseline = manager
                .source_vod_for_test()
                .source_control_observation_for_test(&response.session_id)
                .await
                .expect("actual before-control activity");
            let pause = actor.pause_source_control_for_test(matches!(mode, 32 | 33));
            let owned = actor.clone();
            let called = request.clone();
            let call = tokio::spawn(Box::pin(async move {
                owned
                    .control_boxed(called, Instant::now() + Duration::from_secs(12))
                    .await
            }));
            let held_pause = pause.reached().await;
            match mode {
                32 => {
                    client
                        .execute(
                            "DELETE FROM cluster_node_capabilities WHERE capability=$1",
                            hiqlite::params!(
                                plurx_core::cluster::membership::SHARING_PURPOSE_KEYS_CAPABILITY
                            ),
                        )
                        .await
                        .expect("actual floor loss after observation");
                }
                33 => {
                    state
                        .store
                        .put_setting(keys::SHARING_ENABLED, "false")
                        .await
                        .expect("actual saved switch race");
                }
                34 => tokio::time::sleep(Duration::from_millis(5100)).await,
                35 => {
                    let actual = state
                        .store
                        .get_file(1)
                        .await
                        .expect("actual Source file")
                        .expect("file");
                    std::fs::write(&actual.path, b"changed physical control Source")
                        .expect("actual physical drift");
                }
                _ => unreachable!(),
            }
            drop(held_pause);
            let result = call.await.expect("owned control task");
            if let Ok(opened) = result {
                let (result, guard) = opened.into_parts();
                assert!(matches!(result, Err(ControlStateError::Unavailable)));
                drop(guard);
            } else {
                assert!(matches!(result, Err(SourceWorkerError::Unavailable)));
            }
            assert_eq!(
                manager
                    .source_vod_for_test()
                    .source_control_observation_for_test(&response.session_id)
                    .await
                    .expect("retained actual control/activity evidence"),
                baseline,
                "refused Source control must not accept sequence/activity"
            );
            actor
                .retire_for_test()
                .await
                .expect("actual refused-control retirement");
            ingress_monitor.join().await;
            return;
        }
        let lease_revision = || async {
            client
                .query_consistent(
                    "SELECT revision FROM job_leases WHERE resource='session:'||$1",
                    hiqlite::params!(bootstrap.generation.clone()),
                )
                .await
                .expect("actual session lease")
                .first_mut()
                .expect("one session lease")
                .get::<i64>("revision")
        };
        let (renewals_began, revision_before) = (Instant::now(), lease_revision().await);
        let (accepted, held) = actor
            .control_boxed(request.clone(), control_deadline())
            .await
            .expect("owned Source seek")
            .into_parts();
        let accepted = accepted.expect("accepted seek");
        assert_eq!(accepted.disposition, ControlDisposition::Accepted);
        assert_eq!(accepted.accepted_sequence, 1);
        assert!(accepted.preparation_directive.is_none());
        let (replay, replay_guard) = actor
            .control_boxed(request.clone(), control_deadline())
            .await
            .expect("exact Source replay")
            .into_parts();
        assert_eq!(
            replay.expect("replay").disposition,
            ControlDisposition::Replay
        );
        drop(replay_guard);
        // One exchange renews the lease twice: once opening the live response
        // and once under the lifecycle gate before acceptance. A third renewal
        // spends the exchange's four-second budget proving nothing new. The
        // owner's ten-second heartbeat may add its own renewals.
        let renewals = lease_revision().await - revision_before;
        let heartbeats = 1 + i64::try_from(renewals_began.elapsed().as_secs() / 10).expect("ticks");
        assert!(
            (4..=4 + heartbeats).contains(&renewals),
            "two exchanges renewed {renewals} times with at most {heartbeats} heartbeats"
        );
        let mut wrong = request.clone();
        wrong.control_epoch += 1;
        assert!(matches!(
            actor.control_boxed(wrong, control_deadline()).await,
            Err(SourceWorkerError::Conflict)
        ));
        let mut wrong = request.clone();
        wrong.generation = uuid::Uuid::new_v4().to_string();
        assert!(matches!(
            actor.control_boxed(wrong, control_deadline()).await,
            Err(SourceWorkerError::Conflict)
        ));
        // A changed ask cannot reuse an accepted sequence: that is a stale
        // fence, never a second answer for sequence 1.
        let mut directed = request.clone();
        directed.selection.audio_track = Some(0);
        let (result, stale_guard) = actor
            .control_boxed(directed, control_deadline())
            .await
            .expect("owned stale directed exchange")
            .into_parts();
        assert!(matches!(result, Err(ControlStateError::StaleSequence)));
        drop(stale_guard);
        if mode == 46 {
            // A directed change on a new sequence: accepted and recorded like
            // any other ask, answered `preparation: none` with the current
            // rendition unchanged, so the client reopens with a fresh Start.
            let mut directed = request.clone();
            directed.sequence = 2;
            directed.render_state = RenderState::Rendering;
            directed.seek_target_ms = None;
            directed.selection.quality = QualitySelection::Manual { height: 144 };
            directed.supported_actions = Some(vec![PREPARE_REPLACEMENT_ACTION.to_owned()]);
            let (answer, guard) = loop {
                let (answer, guard) = actor
                    .control_boxed(directed.clone(), control_deadline())
                    .await
                    .expect("owned Source directed change")
                    .into_response(&directed);
                match answer {
                    Err(ControlStateError::RateLimited(ms)) => {
                        drop(guard);
                        tokio::time::sleep(Duration::from_millis(u64::from(ms) + 1)).await;
                    }
                    answer => break (answer, guard),
                }
            };
            let answer = answer.expect("accepted directed change");
            assert_eq!(answer.accepted_sequence, 2);
            assert_eq!(answer.delivery.preparation.as_deref(), Some("none"));
            assert_eq!(answer.action, ControlAction::None);
            assert_ne!(
                answer.effective_selection.height, 144,
                "the current rendition is not replaced in place"
            );
            drop(guard);
            let (snapshot, _) = manager
                .source_vod_for_test()
                .source_control_observation_for_test(&response.session_id)
                .await
                .expect("recorded directed ask");
            assert_eq!(
                snapshot.expect("accepted snapshot").selection.desired(),
                directed.selection.desired(),
                "the Source recorded the viewer's new ask"
            );
            drop(held);
            actor
                .retire_for_test()
                .await
                .expect("retire after directed change");
            ingress_monitor.join().await;
            return;
        }
        if mode == 47 {
            // The Source never offers a successor, so an acknowledgement can
            // name no slot here. Refused before any sequence or activity.
            let baseline = manager
                .source_vod_for_test()
                .source_control_observation_for_test(&response.session_id)
                .await
                .expect("before acknowledgement");
            let mut acknowledged = request.clone();
            acknowledged.sequence = 2;
            acknowledged.render_state = RenderState::Rendering;
            acknowledged.seek_target_ms = None;
            acknowledged.acknowledgement = Some(ActionAcknowledgement {
                action_id: uuid::Uuid::new_v4().to_string(),
                state: AcknowledgementState::MetadataReady,
                buffered_through_ms: None,
                committed_media_origin_ms: None,
                first_frame_unix_ms: None,
            });
            assert!(matches!(
                actor.control_boxed(acknowledged, control_deadline()).await,
                Err(SourceWorkerError::Unsupported)
            ));
            assert_eq!(
                manager
                    .source_vod_for_test()
                    .source_control_observation_for_test(&response.session_id)
                    .await
                    .expect("after refused acknowledgement"),
                baseline,
                "a refused acknowledgement accepts no sequence or activity"
            );
            drop(held);
            actor
                .retire_for_test()
                .await
                .expect("retire after refused acknowledgement");
            ingress_monitor.join().await;
            return;
        }
        let mut pause = request.clone();
        pause.sequence = 2;
        pause.demand = PlaybackDemand::Hold;
        pause.render_state = RenderState::Rendering;
        pause.seek_target_ms = None;
        let (result, pause_guard) = actor
            .control_boxed(pause.clone(), control_deadline())
            .await
            .expect("owned Source pause")
            .into_parts();
        let (result, pause_guard) = if let Err(ControlStateError::RateLimited(ms)) = result {
            drop(pause_guard);
            tokio::time::sleep(Duration::from_millis(u64::from(ms) + 1)).await;
            actor
                .control_boxed(pause, control_deadline())
                .await
                .expect("actual rate-limited Source retry")
                .into_parts()
        } else {
            (result, pause_guard)
        };
        assert_eq!(result.expect("pause").accepted_sequence, 2);
        drop(pause_guard);
        actor.request_source_retirement_for_test();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            actor.settlement_status().is_none(),
            "actual control response body retains physical owner"
        );
        drop(held);
        actor
            .retire_for_test()
            .await
            .expect("retire after held actual control body");
        ingress_monitor.join().await;
        })
        .await;
        return;
    }
    if mode == 4 {
        Box::pin(async {
            manager
                .source_vod_for_test()
                .expire_source_viewer_for_actor_test(&response.session_id, &assignment)
                .await;
            assert!(manager
                .source_vod_for_test()
                .recovered_start(&response.session_id)
                .await
                .is_none());
            // No End, actor.retire, body touch or private control is sent. The
            // actual owner supervisor must notice its real VOD reader disappeared.
            tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    let notification = actor.source_changed_for_test().notified();
                    tokio::pin!(notification);
                    notification.as_mut().enable();
                    if let Some(result) = actor.settlement_status() {
                        result.expect("actual post-idle settlement");
                        break;
                    }
                    notification.await;
                }
            })
            .await
            .expect("automatic actual inactivity cleanup");
            assert_eq!(manager.admissions().software_in_use(), 0);
            assert!(manager.source_lookup_for_test(&assignment).is_none());
            let ended = state
                .store
                .media_session_route_by_incarnation(&incarnation)
                .await
                .expect("retained exact route")
                .expect("ended route");
            assert_eq!(ended.state, "ended");
            ingress_monitor.join().await;
        })
        .await;
        return;
    }
    if mode == 56 {
        let bootstrap = response.control.as_ref().expect("cached caption fixture");
        let request: crate::playback_control::ControlRequestV1 = serde_json::from_value(serde_json::json!({
            "protocol":crate::playback_control::PROTOCOL_V1,"generation":bootstrap.generation,"control_epoch":bootstrap.control_epoch,
            "client_instance_id":uuid::Uuid::new_v4().to_string(),"sequence":1,"demand":"active",
            "position_ms":0,"buffered_from_ms":0,"buffered_through_ms":1000,"playback_rate":1.0,
            "render_state":"seeking","seek_target_ms":1000,
            "selection":{"quality":{"mode":"original"},"audio_track":null,"subtitle":{"mode":"native","track":0},"audio_offset_ms":0,"codec":"auto","dynamic_range":"auto"},
            "capabilities":{"platform":"web","max_height":2160,"codecs":["h264"],"dynamic_ranges":["sdr"],"dual_player_preparation":false},
            "supported_actions":[],"intent":null
        })).expect("cached caption fixture");
        let warmed = actor
            .open_resource(
                &SharingHlsResource::parse("subs/0/seg00000.vtt")
                    .expect("real control cache window"),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("derive requested Source window");
        drop(warmed.into_parts());
        let opened = actor
            .control_boxed(request.clone(), Instant::now() + Duration::from_secs(10))
            .await
            .expect("cached caption fixture");
        let (control, guard) = opened.into_response(&request);
        let control = control.expect("cached caption fixture");
        assert_eq!(
            control.delivery.subtitle_readiness.as_deref(),
            Some("ready")
        );
        let reported = control
            .delivery
            .subtitle_revision
            .expect("cached caption fixture");
        drop(guard);
        let revision = reported;
        assert!(revision.starts_with("f1-s0-"));
        assert!(revision.contains("-o"));
        assert!(revision.contains("-w0-"));
        for (requested, present) in [(revision, true), ("source-stale.vtt".to_owned(), false)] {
            let opened = actor
                .open_resource(
                    &SharingHlsResource::parse(&format!("subs/0/cached-{requested}"))
                        .expect("cached caption fixture"),
                    Instant::now() + Duration::from_secs(5),
                )
                .await
                .expect("the assigned Source owner reads retained captions");
            let (payload, guard) = opened.into_parts();
            let SourceResourcePayload::CachedSubtitle {
                bytes,
                complete,
                absent,
            } = payload
            else {
                panic!("cached caption payload");
            };
            assert!(
                !complete,
                "a requested window is not a whole-track revision"
            );
            assert_eq!(absent, !present);
            assert_eq!(bytes.is_empty(), !present);
            if present {
                assert!(String::from_utf8_lossy(&bytes).contains("Actual Source caption"));
            }
            drop(guard);
        }
    }
    let native_body = if source_fixture_native(mode) {
        assert!(response.playlist_url.contains("master.m3u8"));
        assert!(matches!(
            actor
                .open_resource(
                    &SharingHlsResource::parse("master.m3u8?subtitle=1")
                        .expect("typed foreign selection"),
                    Instant::now() + Duration::from_secs(5)
                )
                .await,
            Err(crate::transcode::source_actor::LiveRefusal {
                error: SourceWorkerError::Unsupported,
                ..
            })
        ));
        let legacy = actor
            .open_resource(
                &SharingHlsResource::parse("index.m3u8?native=1&subtitle=0")
                    .expect("typed native alias"),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("guarded native alias");
        let (payload, guard) = legacy.into_parts();
        let SourceResourcePayload::Playlist(bytes) = payload else {
            panic!("native alias")
        };
        assert!(String::from_utf8_lossy(&bytes).contains("#EXT-X-MEDIA:TYPE=SUBTITLES"));
        drop(guard);
        let master = actor
            .open_resource(
                &SharingHlsResource::parse("master.m3u8?subtitle=0").expect("typed master"),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("actual native master");
        let (payload, guard) = master.into_parts();
        let SourceResourcePayload::Playlist(master) = payload else {
            panic!("master")
        };
        assert!(String::from_utf8_lossy(&master).contains("subs/0/index.m3u8"));
        drop(guard);
        for path in ["video.m3u8", "subs/0/index.m3u8"] {
            let resource = SharingHlsResource::parse(path).expect("typed native playlist");
            let opened = actor
                .open_resource(&resource, Instant::now() + Duration::from_secs(5))
                .await
                .expect("actual native playlist");
            let (payload, guard) = opened.into_parts();
            let SourceResourcePayload::Playlist(bytes) = payload else {
                panic!("native playlist")
            };
            plurx_core::sharing_resources::validate_sharing_playlist(&resource, &bytes)
                .expect("closed native playlist grammar");
            drop(guard);
        }
        assert!(matches!(
            actor
                .open_resource(
                    &SharingHlsResource::parse("subs/1/index.m3u8").expect("typed missing track"),
                    Instant::now() + Duration::from_secs(5)
                )
                .await,
            Err(crate::transcode::source_actor::LiveRefusal {
                error: SourceWorkerError::Unsupported,
                ..
            })
        ));
        let opened = actor
            .open_resource(
                &SharingHlsResource::parse("subs/0/seg00000.vtt").expect("typed actual VTT"),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("actual native VTT");
        let (payload, guard) = opened.into_parts();
        let SourceResourcePayload::SubtitleText(bytes) = payload else {
            panic!("VTT")
        };
        let text = String::from_utf8(bytes).expect("actual bounded UTF8");
        assert!(text.contains("Actual Source caption"));
        assert!(text.contains("X-TIMESTAMP-MAP"));
        Some(guard)
    } else {
        None
    };
    #[cfg(unix)]
    if mode == 21 {
        manager
            .source_native_hooks_for_test()
            .assert_closed_parent_settlements();
    }
    let (start_body, start_guard) = actor
        .open_start_response(Instant::now() + Duration::from_secs(5))
        .await
        .expect("fresh actual counted Start body");
    assert_eq!(
        serde_json::to_value(&start_body).expect("actual Start body"),
        serde_json::to_value(&response).expect("actual retained response")
    );
    let opened = actor
        .open_resource(
            &SharingHlsResource::parse("index.m3u8").expect("typed playlist"),
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .expect("authorized actual playlist");
    let (payload, body_guard) = opened.into_parts();
    let SourceResourcePayload::Playlist(bytes) = payload else {
        panic!("playlist bytes")
    };
    assert!(bytes.starts_with(b"#EXTM3U"));
    let init = actor
        .open_resource(
            &SharingHlsResource::parse("init.mp4").expect("typed actual init"),
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .expect("actual verified open init");
    let (init_payload, init_guard) = init.into_parts();
    let SourceResourcePayload::File(mut init_file) = init_payload else {
        panic!("actual opened file")
    };
    assert!(init_file.len > 0);
    if hdr10 {
        let bytes = init_file
            .file
            .read_all_bounded(init_file.len, Instant::now() + Duration::from_secs(30))
            .await
            .expect("read delivered HDR10 init")
            .to_vec();
        let mut reader = plurx_core::fmp4::FragmentReader::new();
        reader.push(&bytes);
        let Some(plurx_core::fmp4::Unit::Init(init)) = reader.next_unit().expect("delivered init")
        else {
            panic!("HDR10 init must precede media");
        };
        plurx_core::fmp4::validate_hevc_decoder_configuration(&init)
            .expect("delivered HEVC configuration");
        let mut delivered = init.bytes.clone();
        assert!(
            init.bytes.windows(4).any(|bytes| bytes == b"mp4a"),
            "EAC3 must be delivered as AAC beside copied HDR10 video"
        );
        assert!(init.bytes.windows(4).any(|bytes| bytes == b"mdcv"));
        assert!(init.bytes.windows(4).any(|bytes| bytes == b"clli"));
        assert!(
            !init
                .bytes
                .windows(4)
                .any(|bytes| bytes == b"dvvC" || bytes == b"dvcC" || bytes == b"dby1"),
            "an HDR10 delivery, a Dolby Vision strip included, declares no Dolby Vision"
        );
        let opened = actor
            .open_resource(
                &SharingHlsResource::parse("seg00000.m4s").expect("typed copied HDR10 segment"),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("actual copied HDR10 segment");
        let (payload, guard) = opened.into_parts();
        let SourceResourcePayload::File(mut segment) = payload else {
            panic!("copied media file")
        };
        let bytes = segment
            .file
            .read_all_bounded(segment.len, Instant::now() + Duration::from_secs(30))
            .await
            .expect("read copied HDR10 segment")
            .to_vec();
        reader.push(&bytes);
        assert!(matches!(
            reader.next_unit().expect("delivered media"),
            Some(plurx_core::fmp4::Unit::Fragment(_))
        ));
        delivered.extend_from_slice(&bytes);
        std::fs::write(&delivered_fixture, delivered).expect("delivered copy capture");
        // Copy can signal color in the original SPS without an encoded
        // rendition's mandatory colr box. Inspect the delivered media, not
        // catalog tags or the encoder-only sample-entry contract.
        let probe = source_fixture_probe(&delivered_fixture).await;
        assert!(
            probe.status.success(),
            "{}",
            String::from_utf8_lossy(&probe.stderr)
        );
        let probe: serde_json::Value =
            serde_json::from_slice(&probe.stdout).expect("delivered media probe");
        let streams = probe["streams"].as_array().expect("delivered streams");
        let video = streams
            .iter()
            .find(|stream| stream["codec_type"] == "video")
            .expect("delivered video");
        assert_eq!(video["codec_name"], "hevc");
        assert_eq!(video["pix_fmt"], "yuv420p10le");
        assert_eq!(video["color_transfer"], "smpte2084");
        assert_eq!(video["color_primaries"], "bt2020");
        assert_eq!(video["color_space"], "bt2020nc");
        assert_eq!(video["width"], 128);
        assert_eq!(video["height"], 72);
        assert!(streams
            .iter()
            .any(|stream| stream["codec_type"] == "audio" && stream["codec_name"] == "aac"));
        drop(guard);
    }
    let file_id = assignment
        .binding()
        .file_id()
        .as_str()
        .parse::<i64>()
        .expect("actual Source ID");
    let file = state
        .store
        .get_file(file_id)
        .await
        .expect("stored actual file")
        .expect("file");
    let original = file.path.with_extension("held-source-original");
    tokio::fs::rename(&file.path, &original)
        .await
        .expect("replace actual Source path");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&original, &file.path).expect("actual Source link replacement");
    #[cfg(windows)]
    tokio::fs::copy(&original, &file.path)
        .await
        .expect("actual Source replacement");
    assert!(
        actor
            .current_source_owner_for_test(&assignment)
            .await
            .is_ok(),
        "stored authority can lag the physical object"
    );
    assert!(matches!(actor.open_resource(&SharingHlsResource::parse("index.m3u8").expect("typed actual cached playlist"), Instant::now() + Duration::from_secs(5)).await, Err(crate::transcode::source_actor::LiveRefusal { error: SourceWorkerError::Unavailable, .. })), "Source physical boundary must refuse a changed or linked path despite stored authorization");
    tokio::time::timeout(Duration::from_secs(1), init_guard.cancelled())
        .await
        .expect("actual retained Body fence refuses physical Source drift");
    state
        .store
        .put_setting(keys::SHARING_ENABLED, "false")
        .await
        .expect("actual saved disable");
    let retiring = tokio::spawn({
        let actor = actor.clone();
        async move { actor.retire_for_test().await }
    });
    body_guard.cancelled().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !retiring.is_finished(),
        "actual response Body must retain Source obligation"
    );
    assert!(manager.source_lookup_for_test(&assignment).is_some());
    assert!(matches!(
        actor
            .open_resource(
                &SharingHlsResource::parse("index.m3u8").expect("typed resource"),
                Instant::now() + Duration::from_secs(1)
            )
            .await,
        Err(crate::transcode::source_actor::LiveRefusal {
            error: SourceWorkerError::Unavailable,
            ..
        })
    ));
    drop(bytes);
    drop(body_guard);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !retiring.is_finished(),
        "opened file Body independently retains Source obligation"
    );
    drop(init_file);
    drop(init_guard);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !retiring.is_finished(),
        "actual Start response Body independently retains the Source obligation"
    );
    drop(start_body);
    drop(start_guard);
    if let Some(guard) = native_body {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !retiring.is_finished(),
            "actual VTT Body retains Source obligation"
        );
        drop(guard);
    }
    tokio::time::timeout(Duration::from_secs(10), retiring)
        .await
        .expect("actual retirement budget")
        .expect("owned task")
        .expect("postreap, postbody release");
    assert_eq!(manager.admissions().software_in_use(), 0);
    assert!(manager.source_lookup_for_test(&assignment).is_none());
    ingress_monitor.join().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_cold_index_refuses_changed_actual_file_before_child() {
    source_copy_preadmission_fixture(10).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_copy_cold_index_refuses_purpose_floor_loss_before_child() {
    source_copy_preadmission_fixture(11).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_encoded_actor_real_probe_recipe_media_and_body_retirement() {
    Box::pin(source_copy_preadmission_fixture(12)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_encoded_probe_child_survives_cancelled_waiter_and_revoke() {
    Box::pin(source_copy_preadmission_fixture(13)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_encoded_probe_refuses_sharing_off_before_child() {
    Box::pin(source_copy_preadmission_fixture(14)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_encoded_probe_retains_actual_permit_after_injected_wait_failure() {
    Box::pin(source_copy_preadmission_fixture(15)).await;
}

/// The legacy probe checks the proof it carries to the child, so holding it
/// past that proof's age refuses.
#[cfg(not(target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_encoded_probe_refuses_expired_original_observation() {
    Box::pin(source_copy_preadmission_fixture(16)).await;
}

/// Fixed planning takes a current proof before it collects. The retained
/// observation's age is then not a reason to refuse a viewer on a slow host.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_encoded_planning_refreshes_past_the_retained_observation_age() {
    Box::pin(source_copy_preadmission_fixture(16)).await;
}

/// The same aged planning still refuses when the current proof cannot be made.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_encoded_planning_past_the_retained_age_refuses_lost_purpose_floor() {
    Box::pin(source_copy_preadmission_fixture(
        SOURCE_FIXTURE_AGED_PLANNING_LOST_FLOOR,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_encoded_probe_refuses_changed_physical_file() {
    Box::pin(source_copy_preadmission_fixture(17)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_encoded_probe_refuses_lost_purpose_floor() {
    Box::pin(source_copy_preadmission_fixture(18)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_encoded_probe_requires_actual_cpu_admission_before_child() {
    Box::pin(source_copy_preadmission_fixture(19)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_encoded_probe_settles_before_separate_encoder_capacity_wait() {
    Box::pin(source_copy_preadmission_fixture(20)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_embedded_text_media_and_counted_vtt_retirement() {
    Box::pin(source_copy_preadmission_fixture(21)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_child_survives_waiter_cancel_and_revoke() {
    Box::pin(source_copy_preadmission_fixture(22)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_refuses_disabled_before_child() {
    Box::pin(source_copy_preadmission_fixture(23)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_retains_source_custody_and_child_through_actual_reap_retry() {
    Box::pin(source_copy_preadmission_fixture(24)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_refuses_expired_original_observation() {
    Box::pin(source_copy_preadmission_fixture(84)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_refreshes_publication_observation_before_window_child() {
    Box::pin(source_copy_preadmission_fixture(25)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_refuses_changed_physical_source() {
    Box::pin(source_copy_preadmission_fixture(26)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_refuses_lost_purpose_floor() {
    Box::pin(source_copy_preadmission_fixture(27)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_caption_window_rides_on_its_session_without_a_copy_slot() {
    Box::pin(source_copy_preadmission_fixture(28)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_encoded_embedded_text_actual_media_and_body_retirement() {
    Box::pin(source_copy_preadmission_fixture(29)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_preparation_closes_actual_parent_descriptors_before_settlement() {
    Box::pin(source_copy_preadmission_fixture(5)).await;
    Box::pin(source_copy_preadmission_fixture(12)).await;
    Box::pin(source_copy_preadmission_fixture(21)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_control_legacy_copy_seek_replay_pause_and_counted_body() {
    Box::pin(source_copy_preadmission_fixture(30)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_control_legacy_encoded_seek_replay_pause_and_counted_body() {
    Box::pin(source_copy_preadmission_fixture(31)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_control_changed_selection_declines_preparation() {
    Box::pin(source_copy_preadmission_fixture(46)).await;
}
/// The deepest scenario of the fixture, on threads whose stack is set here.
///
/// The harness sizes a test thread from `RUST_MIN_STACK`, which the lanes
/// raise, so a fixture that outgrew the 2 MiB default passed there and aborted
/// the whole test process everywhere else. This run does not read that
/// variable.
#[test]
fn source_control_ack_refused_without_slot() {
    const DEFAULT_THREAD_STACK: usize = 2 * 1024 * 1024;
    let scenario = std::thread::Builder::new()
        .stack_size(DEFAULT_THREAD_STACK)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(DEFAULT_THREAD_STACK)
                .enable_all()
                .build()
                .expect("Source fixture runtime")
                .block_on(Box::pin(source_copy_preadmission_fixture(47)));
        })
        .expect("Source fixture thread");
    if let Err(panic) = scenario.join() {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_control_refuses_same_write_purpose_floor_loss_without_activity() {
    Box::pin(source_copy_preadmission_fixture(32)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_control_refuses_same_write_saved_switch_loss_without_activity() {
    Box::pin(source_copy_preadmission_fixture(33)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_control_refuses_expired_original_clock_without_activity() {
    Box::pin(source_copy_preadmission_fixture(34)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_control_refuses_changed_held_file_without_activity() {
    Box::pin(source_copy_preadmission_fixture(35)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_status_actual_metrics_are_private_activity_free_and_counted() {
    Box::pin(source_copy_preadmission_fixture(36)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_status_saved_switch_race_refuses_without_activity() {
    Box::pin(source_copy_preadmission_fixture(37)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_status_purpose_floor_race_refuses_without_activity() {
    Box::pin(source_copy_preadmission_fixture(38)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_status_waiter_cancellation_retains_owned_observation() {
    Box::pin(source_copy_preadmission_fixture(39)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_status_original_observation_expiry_refuses_without_activity() {
    Box::pin(source_copy_preadmission_fixture(40)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_status_parked_read_reobserves_fresh_authority() {
    Box::pin(source_copy_preadmission_fixture(41)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_status_survives_a_concurrent_same_owner_lease_renewal() {
    Box::pin(source_copy_preadmission_fixture(45)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_resource_init_open_job_retains_actual_fd_and_guard_after_waiter_cancellation() {
    Box::pin(source_copy_preadmission_fixture(42)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_resource_media_open_job_retains_actual_fd_and_guard_after_waiter_cancellation() {
    source_voter_fixture::run(
        "transcode::source_actor::tests::source_resource_media_open_job_retains_actual_fd_and_guard_after_waiter_cancellation",
        Box::pin(source_copy_preadmission_fixture(43)),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_resource_expired_waiter_joins_actual_job_without_late_viewer_activity() {
    Box::pin(source_copy_preadmission_fixture(44)).await;
}

/// Whether the exact descriptor a parked Source read job opened is still open.
/// The census follows the job's own file, not a descriptor number another test
/// may reuse once the job closes it. Only Unix exposes a side-effect-free
/// census of one descriptor; elsewhere the custody and settlement assertions
/// around these calls still run.
#[cfg(unix)]
fn assert_descriptor(pause: &SourceResourceJobPause, open: bool, why: &str) {
    assert_eq!(pause.job_descriptor_open(), open, "{why}");
}
#[cfg(not(unix))]
fn assert_descriptor(_pause: &SourceResourceJobPause, _open: bool, _why: &str) {}

/// Real accepted Hyper custody for factory fixtures. This transport setup is
/// not distributed playback qualification; it prevents a fabricated permission
/// or closure token from standing in for an accepted writer.
pub(crate) struct SourceFactoryIngressFixture {
    state: Arc<crate::state::AppState>,
    assignment: SourceDispatchAssignment,
    obligation: crate::sharing_connection_custody::CapturedIngressObligation,
    registration: plurx_core::sharing_ingress_custody::IngressRegistration,
    client: Option<hyper::client::conn::http2::SendRequest<axum::body::Body>>,
    response: Option<hyper::body::Incoming>,
    driver: Option<tokio::task::JoinHandle<Result<(), hyper::Error>>>,
    server: Option<tokio::task::JoinHandle<anyhow::Result<crate::HttpDrain>>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}
impl Drop for SourceFactoryIngressFixture {
    fn drop(&mut self) {
        // Panic/cancellation owns both real drivers through abort; it does not
        // write an ACK or claim settlement from an aborted observer.
        if let Some(driver) = &self.driver {
            driver.abort();
        }
        if let Some(server) = &self.server {
            server.abort();
        }
    }
}
struct SourceFactoryIngressMonitor(Option<tokio::task::JoinHandle<()>>);
impl SourceFactoryIngressMonitor {
    async fn join(mut self) {
        tokio::time::timeout(
            Duration::from_secs(10),
            self.0.as_mut().expect("retained monitor"),
        )
        .await
        .expect("fixture ingress monitor deadline")
        .expect("fixture ingress monitor panicked");
        self.0.take();
    }
}
impl Drop for SourceFactoryIngressMonitor {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

// A lost custody CAS is acceptable only after the actual owner finishes and
// its exact ledger retains the very receipt this fixture independently joined.
fn source_fixture_ack_race_committed(
    error: &plurx_core::error::StoreError,
    mut ledger: plurx_core::sharing_ingress_custody::IngressCustodyState,
    registration: &plurx_core::sharing_ingress_custody::IngressRegistration,
    confirmation: &str,
) -> bool {
    error
        .to_string()
        .contains("NOT NULL constraint failed: sharing_source_session_bindings.incarnation_id")
        && ledger.is_sealed()
        && ledger.settled()
        && ledger.acknowledge(registration, confirmation)
            == plurx_core::sharing_ingress_custody::CustodyMutation::Replay
}
impl SourceFactoryIngressFixture {
    pub(crate) async fn new(
        state: Arc<crate::state::AppState>,
        assignment: &SourceDispatchAssignment,
    ) -> Self {
        Self::new_registration_outcome(state, assignment, false).await
    }
    async fn new_registration_outcome(
        state: Arc<crate::state::AppState>,
        assignment: &SourceDispatchAssignment,
        lose_register_reply: bool,
    ) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("factory ingress bind");
        let address = listener.local_addr().expect("factory ingress address");
        let (accepted, mut observed) = tokio::sync::mpsc::channel(1);
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(
                move |axum::Extension(connection): axum::Extension<
                    crate::SharingConnectionCancellation,
                >| {
                    let accepted = accepted.clone();
                    async move {
                        accepted
                            .send(connection)
                            .await
                            .expect("actual accepted connection observer");
                        axum::body::Body::empty()
                    }
                },
            ),
        );
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(crate::serve_http(
            listener,
            app,
            async move {
                let _ = stopped.await;
            },
            crate::HTTP_TIMEOUTS,
        ));
        let socket = tokio::net::TcpStream::connect(address)
            .await
            .expect("factory ingress connect");
        let (mut client, driver) = hyper::client::conn::http2::handshake::<_, _, axum::body::Body>(
            hyper_util::rt::TokioExecutor::new(),
            hyper_util::rt::TokioIo::new(socket),
        )
        .await
        .expect("factory ingress handshake");
        let driver = tokio::spawn(driver);
        let response = client
            .send_request(
                axum::http::Request::builder()
                    .uri(format!("http://{address}/"))
                    .body(axum::body::Body::empty())
                    .expect("factory ingress request"),
            )
            .await
            .expect("factory ingress response")
            .into_body();
        let connection = observed.recv().await.expect("actual Hyper connection");
        let captured = state
            .sharing
            .accepted_drivers
            .capture(&connection, assignment.owner_node_id())
            .expect("actual registry capture");
        let mut permit = state
            .sharing
            .accepted_drivers
            .registration_guard()
            .await
            .expect("actual registration permit");
        let obligation = captured
            .prepare_obligation(
                &mut permit,
                "source",
                assignment.binding().incarnation_id(),
                &assignment.custody_identity(),
            )
            .expect("actual Source obligation");
        let registration = plurx_core::sharing_ingress_custody::IngressRegistration {
            node_id: state.node_id.clone(),
            boot_id: captured.id().boot_id,
            connection_id: captured.id().connection_id,
            driver_sequence: captured.id().driver_sequence,
            registration_sequence: obligation.registration_sequence(),
            closed_confirmation: None,
        };
        let members = state
            .cluster
            .test_membership()
            .observe_source_authority()
            .await
            .expect("fresh registration members")
            .expect("fresh registration floor");
        let registered = state
            .store
            .register_source_ingress_custody(assignment, &registration, &members)
            .await
            .expect("guarded actual driver registration");
        assert!(matches!(registered, plurx_core::store::sharing_source_ingress_custody::SourceCustodyWrite::Applied | plurx_core::store::sharing_source_ingress_custody::SourceCustodyWrite::ExactReplay));
        if lose_register_reply {
            // The real durable Register succeeded; cancel its waiter before it
            // records definitive success. Dropping the permit retains the exact
            // principal reservation instead of pretending the row was absent.
            drop(permit);
        } else {
            permit.complete();
        }
        Self {
            state,
            assignment: assignment.clone(),
            obligation,
            registration,
            client: Some(client),
            response: Some(response),
            driver: Some(driver),
            server: Some(server),
            stop: Some(stop),
        }
    }
    pub(crate) async fn permission(&self) -> SourceIngressAdmissionPermission {
        let members = self
            .state
            .cluster
            .test_membership()
            .observe_source_authority()
            .await
            .expect("actual ingress members")
            .expect("actual ingress floor");
        *self
            .state
            .store
            .prepare_source_ingress_admission(
                &self.assignment,
                self.state.sharing.accepted_drivers.boot_id(),
                &members,
            )
            .await
            .expect("guarded permission issuer")
            .expect("registered actual ingress permission")
    }
    pub(crate) async fn close(self) {
        self.close_transport(true, None).await;
    }
    async fn close_transport(mut self, seal: bool, retirement_owner: Option<SourceViewerActor>) {
        if seal {
            let sealed = self
                .state
                .store
                .seal_source_ingress_custody(&self.assignment)
                .await
                .expect("exact Source custody seal");
            assert!(matches!(sealed, plurx_core::store::sharing_source_ingress_custody::SourceCustodyWrite::Applied | plurx_core::store::sharing_source_ingress_custody::SourceCustodyWrite::ExactReplay));
        }
        drop(self.response.take());
        drop(self.client.take());
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(server) = self.server.take() {
            let drained = tokio::time::timeout(Duration::from_secs(10), server)
                .await
                .expect("actual server driver deadline")
                .expect("actual server driver join")
                .expect("actual server stopped");
            assert_eq!(drained, crate::HttpDrain::Complete);
        }
        if let Some(driver) = self.driver.take() {
            let _ = tokio::time::timeout(Duration::from_secs(10), driver)
                .await
                .expect("actual client driver deadline")
                .expect("actual client driver join");
        }
        let receipt = tokio::time::timeout(Duration::from_secs(10), self.obligation.joined())
            .await
            .expect("actual accepted Hyper driver closure");
        let ack = self
            .state
            .store
            .acknowledge_source_ingress_custody(
                &self.assignment,
                &self.registration,
                receipt.confirmation(),
            )
            .await;
        match ack {
            Ok(
                plurx_core::store::sharing_source_ingress_custody::SourceCustodyWrite::Applied
                | plurx_core::store::sharing_source_ingress_custody::SourceCustodyWrite::ExactReplay,
            ) => {}
            Err(error) if retirement_owner.is_some() => {
                tokio::time::timeout(
                    Duration::from_secs(10),
                    retirement_owner
                        .expect("retirement owner")
                        .retire_for_test(),
                )
                .await
                .expect("actual owner settlement deadline")
                .expect("actual owner settlement");
                let ledger = self
                    .state
                    .store
                    .source_ingress_custody(&self.assignment)
                    .await
                    .expect("reread exact custody after competing ACK")
                    .expect("retained exact custody");
                assert!(
                    source_fixture_ack_race_committed(
                        &error,
                        ledger.state,
                        &self.registration,
                        receipt.confirmation()
                    ),
                    "receipt ACK failed without an exact committed accounting race: {error}"
                );
            }
            result => panic!("exact actual receipt ACK refused: {result:?}"),
        }
        self.obligation
            .release_after_ack(&receipt)
            .expect("actual closure after durable ACK");
    }
    fn monitor_actor(self, actor: SourceViewerActor) -> SourceFactoryIngressMonitor {
        SourceFactoryIngressMonitor(Some(tokio::spawn(async move {
            loop {
                let changed = actor.source_changed_for_test().notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if actor.retirement_requested_for_test() {
                    break;
                }
                changed.await;
            }
            // The production actor owns seal/retirement. This fixture owns
            // only its actual accepted transport and joined receipt/ACK; a
            // second seal CAS would race that actor's retained cleanup owner.
            self.close_transport(false, Some(actor)).await;
        })))
    }
}

async fn source_two_owner_generation_fixture(
    state: Arc<crate::state::AppState>,
    manager: Arc<TranscodeManager>,
    prepared_a: crate::transcode::source_playback::PreparedSourcePlayback,
    assignment_a: SourceDispatchAssignment,
    prepared_b: crate::transcode::source_playback::PreparedSourcePlayback,
    assignment_b: SourceDispatchAssignment,
) {
    let ingress_a = Box::pin(SourceFactoryIngressFixture::new(
        Arc::clone(&state),
        &assignment_a,
    ))
    .await;
    let initial_a = ingress_a.permission().await;
    let members = state
        .cluster
        .test_membership()
        .observe_source_authority()
        .await
        .expect("first members")
        .expect("first floor");
    let SourceWriteAuthorityRead::Ready(activation_a) = state
        .store
        .prepare_source_activation_authority(&assignment_a, &state.sharing.key, &members)
        .await
        .expect("first activation")
    else {
        panic!("first activation");
    };
    let actor_a = Box::pin(manager.start_source_worker(
        crate::http::transcode_deps::shared(&state),
        assignment_a.clone(),
        *activation_a,
        initial_a.clone(),
        prepared_a,
        Instant::now() + Duration::from_secs(15),
    ))
    .await
    .expect("first actual owner");
    let monitor_a = ingress_a.monitor_actor(actor_a.clone());
    actor_a
        .wait_ready(Instant::now() + Duration::from_secs(15))
        .await
        .expect("first owner ready");
    let ingress_b = Box::pin(SourceFactoryIngressFixture::new(
        Arc::clone(&state),
        &assignment_b,
    ))
    .await;
    let initial_b = ingress_b.permission().await;
    let members = state
        .cluster
        .test_membership()
        .observe_source_authority()
        .await
        .expect("second members")
        .expect("second floor");
    let SourceWriteAuthorityRead::Ready(activation_b) = state
        .store
        .prepare_source_activation_authority(&assignment_b, &state.sharing.key, &members)
        .await
        .expect("second activation")
    else {
        panic!("second activation");
    };
    let actor_b = Box::pin(manager.start_source_worker(
        crate::http::transcode_deps::shared(&state),
        assignment_b.clone(),
        *activation_b,
        initial_b.clone(),
        prepared_b,
        Instant::now() + Duration::from_secs(15),
    ))
    .await
    .expect("second actual owner");
    let monitor_b = ingress_b.monitor_actor(actor_b.clone());
    actor_b
        .wait_ready(Instant::now() + Duration::from_secs(15))
        .await
        .expect("second owner ready");
    tokio::time::timeout(Duration::from_secs(10), actor_a.retire_for_test())
        .await
        .expect("first retirement deadline")
        .expect("first actual retirement");
    monitor_a.join().await;
    assert!(manager.source_lookup_for_test(&assignment_a).is_none());
    assert!(manager.source_lookup_for_test(&assignment_b).is_some());
    // Exercise the same private per-owner collection used by rendition dispatch;
    // one released permission cannot replace its surviving owner's authority.
    assert!(actor_b
        .authorize_generation_for_test(&[initial_a, initial_b])
        .await
        .is_ok());
    let opened = actor_b
        .open_resource(
            &SharingHlsResource::parse("index.m3u8").expect("typed survivor resource"),
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .expect("surviving owner still serves media");
    let (payload, guard) = opened.into_parts();
    assert!(
        matches!(payload, SourceResourcePayload::Playlist(bytes) if bytes.starts_with(b"#EXTM3U"))
    );
    drop(guard);
    tokio::time::timeout(Duration::from_secs(10), actor_b.retire_for_test())
        .await
        .expect("second retirement deadline")
        .expect("second actual retirement");
    monitor_b.join().await;
}

async fn source_actual_unknown_register_reconciliation(
    state: Arc<crate::state::AppState>,
    manager: Arc<TranscodeManager>,
    assignment: SourceDispatchAssignment,
) {
    use plurx_core::store::sharing_source_ingress_custody::SourceCustodyWrite;
    let fixture = Box::pin(SourceFactoryIngressFixture::new_registration_outcome(
        Arc::clone(&state),
        &assignment,
        true,
    ))
    .await;
    let obligation = fixture.obligation.clone();
    let registration = fixture.registration.clone();
    // Exact pending metadata remains visible through the common gate after a
    // canceled reply, despite the positive durable Source registration.
    drop(
        state
            .sharing
            .accepted_drivers
            .reconcile_guard(&obligation)
            .await
            .expect("unknown Register retained pending fence"),
    );
    let snapshot = state
        .store
        .source_ingress_custody(&assignment)
        .await
        .expect("Source guarded snapshot")
        .expect("Source ledger");
    assert!(snapshot
        .state
        .open()
        .any(|slot| slot.same_driver(&registration)));
    assert_eq!(snapshot.owner_identity, assignment.custody_identity());
    fixture.close_transport(false, None).await;
    let receipt = obligation.joined().await;
    let snapshot = state
        .store
        .source_ingress_custody(&assignment)
        .await
        .expect("actual closure Source snapshot")
        .expect("retained ledger");
    assert!(snapshot.state.open().next().is_none());
    let encoded: serde_json::Value =
        serde_json::from_str(&snapshot.state.encode().expect("exact Source state"))
            .expect("Source JSON");
    assert!(encoded["slots"]
        .as_array()
        .expect("Source slots")
        .iter()
        .any(
            |slot| slot["closed_confirmation"].as_str() == Some(receipt.confirmation())
                && slot["registration_sequence"].as_u64()
                    == Some(registration.registration_sequence)
        ));
    let permit = state
        .sharing
        .accepted_drivers
        .reconcile_guard(&obligation)
        .await
        .expect("ACK waiter resumes exact canceled registration");
    let ack = state
        .store
        .acknowledge_source_ingress_custody(&assignment, &registration, receipt.confirmation())
        .await
        .expect("same-boot exact Source ACK fence");
    assert!(matches!(
        ack,
        SourceCustodyWrite::ExactReplay | SourceCustodyWrite::ReconciledClosed
    ));
    // This is deliberately after actual joined closure and positive same-write
    // Source ACK, never after row absence, lease expiry or canceled Register.
    permit.complete();
    assert!(
        state
            .sharing
            .accepted_drivers
            .reconcile_guard(&obligation)
            .await
            .is_err(),
        "definitive Source ACK cleared local unknown reservation"
    );
    let next = Box::pin(SourceFactoryIngressFixture::new(
        Arc::clone(&state),
        &assignment,
    ))
    .await;
    assert_ne!(next.registration.connection_id, registration.connection_id);
    assert!(next.registration.registration_sequence > registration.registration_sequence);
    assert_ne!(
        next.registration.driver_sequence,
        registration.driver_sequence
    );
    assert_eq!(
        state
            .store
            .acknowledge_source_ingress_custody(&assignment, &registration, receipt.confirmation())
            .await
            .expect("actual old receipt reconciles against retained Source highwater"),
        SourceCustodyWrite::ReconciledClosed
    );
    let members = state
        .cluster
        .test_membership()
        .observe_source_authority()
        .await
        .expect("current members")
        .expect("actual floor");
    assert!(state
        .store
        .prepare_source_ingress_admission(
            &assignment,
            state.sharing.accepted_drivers.boot_id(),
            &members
        )
        .await
        .expect("positive guarded next driver permission")
        .is_some());
    next.close().await;
    assert_eq!(
        state
            .store
            .settle_source_assigned_without_activation(&assignment)
            .await
            .expect("exact sealed actual driver closure"),
        SourceReleaseOutcome::Released
    );
    assert!(manager.source_lookup_for_test(&assignment).is_none());
}

#[test]
fn source_fixture_ack_race_requires_exact_sealed_settled_receipt() {
    use plurx_core::error::StoreError;
    use plurx_core::sharing_ingress_custody::{IngressCustodyState, IngressRegistration};
    let registration = IngressRegistration {
        node_id: "fixture".into(),
        boot_id: uuid::Uuid::new_v4(),
        connection_id: uuid::Uuid::new_v4(),
        driver_sequence: 1,
        registration_sequence: 1,
        closed_confirmation: None,
    };
    let confirmation = "a".repeat(64);
    let race = StoreError::Database(
        "NOT NULL constraint failed: sharing_source_session_bindings.incarnation_id".into(),
    );
    let mut ledger = IngressCustodyState::default();
    ledger.register(registration.clone());
    assert!(!source_fixture_ack_race_committed(
        &race,
        ledger.clone(),
        &registration,
        &confirmation
    ));
    ledger.acknowledge(&registration, &confirmation);
    assert!(!source_fixture_ack_race_committed(
        &race,
        ledger.clone(),
        &registration,
        &confirmation
    ));
    ledger.seal();
    assert!(source_fixture_ack_race_committed(
        &race,
        ledger.clone(),
        &registration,
        &confirmation
    ));
    assert!(!source_fixture_ack_race_committed(
        &StoreError::Database("disk I/O error".into()),
        ledger.clone(),
        &registration,
        &confirmation
    ));
    assert!(!source_fixture_ack_race_committed(
        &race,
        ledger.clone(),
        &registration,
        &"b".repeat(64)
    ));
    let mut other = registration.clone();
    other.registration_sequence += 1;
    assert!(!source_fixture_ack_race_committed(
        &race,
        ledger.clone(),
        &other,
        &confirmation
    ));
    ledger.compact_settled();
    assert!(!source_fixture_ack_race_committed(
        &race,
        ledger,
        &registration,
        &confirmation
    ));
}

#[tokio::test]
async fn source_fixture_monitor_join_propagates_task_failure() {
    let monitor = SourceFactoryIngressMonitor(Some(tokio::spawn(async {
        panic!("injected fixture monitor failure")
    })));
    let joined = tokio::spawn(monitor.join()).await;
    assert!(joined
        .expect_err("monitor panic must reach the fixture")
        .is_panic());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_assigned_owner_cached_caption_revision_reads_retained_bytes_and_refuses_stale_identity(
) {
    Box::pin(source_copy_preadmission_fixture(56)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_copy_start_does_not_wait_for_requested_caption_work() {
    Box::pin(source_copy_preadmission_fixture(57)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_encoded_start_needs_no_stored_caption_probe_and_does_not_wait_for_caption_work(
) {
    Box::pin(source_copy_preadmission_fixture(58)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_cached_read_holds_actual_filesystem_job_through_waiter_cancel_and_end() {
    Box::pin(source_copy_preadmission_fixture(59)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_cached_revision_refuses_another_inode_with_same_file_id_size_and_mtime() {
    Box::pin(source_copy_preadmission_fixture(60)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_oversized_and_non_utf8_cached_cues_are_unsupported_not_busy() {
    Box::pin(source_copy_preadmission_fixture(61)).await;
}

fn source_native_control_request(
    response: &crate::transcode::start_response::StartResponse,
    sequence: u64,
) -> crate::playback_control::ControlRequestV1 {
    let bootstrap = response.control.as_ref().expect("Source control bootstrap");
    serde_json::from_value(serde_json::json!({
        "protocol":crate::playback_control::PROTOCOL_V1,"generation":bootstrap.generation,"control_epoch":bootstrap.control_epoch,
        "client_instance_id":uuid::Uuid::new_v4().to_string(),"sequence":sequence,"demand":"active",
        "position_ms":0,"buffered_from_ms":0,"buffered_through_ms":1000,"playback_rate":1.0,
        "render_state":"rendering","seek_target_ms":null,
        "selection":{"quality":{"mode":"original"},"audio_track":null,"subtitle":{"mode":"native","track":0},"audio_offset_ms":0,"codec":"auto","dynamic_range":"auto"},
        "capabilities":{"platform":"web","max_height":2160,"codecs":["h264"],"dynamic_ranges":["sdr"],"dual_player_preparation":false},
        "supported_actions":[],"intent":null
    })).expect("Source native control request")
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_managed_cache_pressure_preserves_movie_and_typed_retry() {
    Box::pin(source_copy_preadmission_fixture(62)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_native_control_returns_while_parked_caption_work_retains_one_guard() {
    Box::pin(source_copy_preadmission_fixture(63)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_sparse_input_reserves_before_write_and_releases_only_after_close() {
    Box::pin(source_copy_preadmission_fixture(65)).await;
}

fn delivery_policy_request(kind: SessionKind, subtitle_burn: Option<i64>) -> SessionRequest {
    SessionRequest {
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        speaker_atmos_source: None,
        continuous_media: None,
        dv_processing_destination: None,
        dv_refit_digest: None,
        retain_output: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        audio_delivery: None,
        audio_claim: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        control_sequence: None,
        file_id: 1,
        playback_id: "source-delivery-policy".into(),
        request_id: None,
        automatic: false,
        previous_session_id: None,
        reopen_reason: None,
        kind,
        start_seconds: 0.0,
        audio_index: None,
        subtitle_burn,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: Default::default(),
        block_budget_secs: None,
        transport: None,
    }
}

fn delivery_policy_copy(preserve: bool, convert: bool) -> SessionKind {
    SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: preserve,
        convert_dolby_vision: convert,
        dual_layer_as_copied: false,
    }
}

/// A scanned HEVC source with the given coarse range, label and Dolby Vision
/// record — the three facts the delivery policy reads.
fn delivery_policy_file(
    hdr: Option<&str>,
    hdr_format: Option<&str>,
    profile: Option<i64>,
    bl_compat_id: Option<i64>,
) -> plurx_core::domain::MediaFile {
    plurx_core::domain::MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 1,
        item_id: 1,
        path: std::path::PathBuf::from("/media/source-delivery-policy.mkv"),
        size: 1,
        mtime: 1,
        duration_ms: Some(1_000),
        container: Some("matroska".into()),
        video_codec: Some("hevc".into()),
        video_codec_tag: None,
        field_order: None,
        video_profile: Some("Main 10".into()),
        width: Some(3840),
        height: Some(2160),
        bit_depth: Some(10),
        hdr: hdr.map(Into::into),
        hdr_format: hdr_format.map(Into::into),
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        hdr10plus_authored: None,
        bitrate: Some(20_000_000),
        audio_streams: vec![],
        subtitle_streams: vec![],
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: plurx_core::domain::DolbyVisionFacts {
            profile,
            level: profile.map(|_| 6),
            bl_compat_id,
            el_present: Some(profile == Some(7)),
            rpu_present: profile.map(|_| true),
            in_band_only: false,
        },
    }
}

fn delivery_policy_profile8_1() -> plurx_core::domain::MediaFile {
    delivery_policy_file(
        Some("dolby_vision"),
        Some("Dolby Vision · Profile 8.1 (HDR10-compatible)"),
        Some(8),
        Some(1),
    )
}

fn delivery_policy_profile8_4() -> plurx_core::domain::MediaFile {
    delivery_policy_file(
        Some("dolby_vision"),
        Some("Dolby Vision · Profile 8.4 (HLG-compatible)"),
        Some(8),
        Some(4),
    )
}

fn delivery_policy_profile7() -> plurx_core::domain::MediaFile {
    delivery_policy_file(
        Some("dolby_vision"),
        Some("Dolby Vision · Profile 7 (HDR10-compatible)"),
        Some(7),
        Some(6),
    )
}

fn delivery_policy_profile5() -> plurx_core::domain::MediaFile {
    delivery_policy_file(
        Some("dolby_vision"),
        Some("Dolby Vision · Profile 5"),
        Some(5),
        Some(0),
    )
}

#[test]
fn source_delivery_policy_admits_dolby_vision_preserve_and_convert_copies() {
    let no_native = (false, None);
    for (name, file, preserve, convert) in [
        ("P8.1 preserve", delivery_policy_profile8_1(), true, false),
        ("P8.4 preserve", delivery_policy_profile8_4(), true, false),
        ("P5 preserve", delivery_policy_profile5(), true, false),
        (
            "P7 to P8.1 convert",
            delivery_policy_profile7(),
            false,
            true,
        ),
        ("P7 base strip", delivery_policy_profile7(), false, false),
        (
            "P8.1 base strip",
            delivery_policy_profile8_1(),
            false,
            false,
        ),
    ] {
        let request = delivery_policy_request(delivery_policy_copy(preserve, convert), None);
        assert_eq!(
            source_delivery_refusal(&request, &file, no_native),
            None,
            "{name}: a Dolby Vision copy is an in-process rewrite local delivers; the Source must too"
        );
    }
}

#[test]
fn source_delivery_policy_admits_native_subtitles_over_hdr10_hlg_and_dolby_vision() {
    let native = (true, Some(0));
    for (name, file, kind) in [
        (
            "HDR10 copy",
            delivery_policy_file(Some("hdr10"), Some("HDR10"), None, None),
            delivery_policy_copy(false, false),
        ),
        (
            "HLG copy",
            delivery_policy_file(Some("hlg"), Some("HLG"), None, None),
            delivery_policy_copy(false, false),
        ),
        (
            "HDR10 encode",
            delivery_policy_file(Some("hdr10"), Some("HDR10"), None, None),
            SessionKind::Transcode { height: 1080 },
        ),
        (
            "P8.1 preserve",
            delivery_policy_profile8_1(),
            delivery_policy_copy(true, false),
        ),
        (
            "P7 convert",
            delivery_policy_profile7(),
            delivery_policy_copy(false, true),
        ),
        (
            "P5 preserve",
            delivery_policy_profile5(),
            delivery_policy_copy(true, false),
        ),
        (
            "P7 compatible-base encode",
            delivery_policy_profile7(),
            SessionKind::Transcode { height: 1080 },
        ),
    ] {
        let request = delivery_policy_request(kind, None);
        assert_eq!(
            source_delivery_refusal(&request, &file, native),
            None,
            "{name}: native subtitles beside HDR or Dolby Vision need nothing range-specific"
        );
    }
}

#[test]
fn source_delivery_policy_admits_compatible_base_dolby_vision_encodes() {
    for (name, file) in [
        ("P7 HDR10 base", delivery_policy_profile7()),
        ("P8.1 HDR10 base", delivery_policy_profile8_1()),
        ("P8.4 HLG base", delivery_policy_profile8_4()),
        (
            "label-only P8.1",
            delivery_policy_file(
                Some("dolby_vision"),
                Some("Dolby Vision · Profile 8.1 (HDR10-compatible)"),
                None,
                None,
            ),
        ),
    ] {
        assert!(
            !plurx_core::playback::dolby_vision_needs_rpu_render(&file),
            "{name}: a compatible base encodes through the ordinary base route"
        );
        for native in [(false, None), (true, Some(0))] {
            let request = delivery_policy_request(SessionKind::Transcode { height: 1080 }, None);
            assert_eq!(
                source_delivery_refusal(&request, &file, native),
                None,
                "{name} {native:?}: a compatible-base encode spawns no RPU proof"
            );
        }
    }
}

#[test]
fn source_delivery_policy_admits_profile5_encodes_now_the_source_owns_the_proof() {
    let profile5 = delivery_policy_profile5();
    assert!(plurx_core::playback::dolby_vision_needs_rpu_render(
        &profile5
    ));
    let encode = delivery_policy_request(SessionKind::Transcode { height: 1080 }, None);
    // A burn always encodes, so a burn over Profile 5 needs the renderer too.
    let burn = delivery_policy_request(delivery_policy_copy(false, false), Some(0));
    for (name, request, native) in [
        ("encode", &encode, (false, None)),
        ("encode beside native subtitles", &encode, (true, Some(0))),
    ] {
        assert_eq!(
            source_delivery_refusal(request, &profile5, native),
            None,
            "{name}: the Source runs the Profile 5 pixel proof as its own work and plans like local"
        );
    }
    for kind in [
        delivery_policy_copy(true, false),
        delivery_policy_copy(false, false),
    ] {
        let request = delivery_policy_request(kind, None);
        assert_eq!(
            source_delivery_refusal(&request, &profile5, (true, Some(0))),
            None
        );
    }
    // The burn arm is unchanged: a burn of a track the scan does not hold.
    // Over Profile 5 a burn is decided by that arm alone, as over HDR10.
    let hdr10 = delivery_policy_file(Some("hdr10"), Some("HDR10"), None, None);
    assert_eq!(
        source_delivery_refusal(&burn, &hdr10, (false, None)),
        Some(SourceDeliveryRefusal::Unsupported)
    );
    assert_eq!(
        source_delivery_refusal(&burn, &profile5, (false, None)),
        Some(SourceDeliveryRefusal::Unsupported)
    );
}

#[tokio::test]
async fn source_copy_identity_for_dolby_vision_equals_the_local_index_identity() {
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let directory = crate::test_tempdir().expect("work directory");
    for dv_strippable in [false, true] {
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            directory.path().to_owned(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        )
        .with_dv_strippable(dv_strippable);
        for (name, file) in [
            ("P8.1", delivery_policy_profile8_1()),
            ("P7", delivery_policy_profile7()),
            ("P5", delivery_policy_profile5()),
        ] {
            for (shape, preserve, convert) in [
                ("strip", false, false),
                ("preserve", true, false),
                ("convert", false, true),
            ] {
                let source = manager.source_copy_options_for_test(&file, None, preserve, convert);
                let local =
                    copy_video_pipeline_for_test(&file, None, dv_strippable, preserve, convert);
                assert_eq!(
                    crate::fragindex::identity_for(&file, source),
                    crate::fragindex::identity_for(&file, local),
                    "{name} {shape} dovi_rpu={dv_strippable}: the Source must cut the pipeline local indexed"
                );
            }
        }
    }
    // The strip is the shape `dovi_rpu` decides: with it the Source strips
    // with `dovi_rpu=strip=1`, which is a different identity from the
    // `filter_units`-only pipeline a hard-coded `false` named.
    let file = delivery_policy_profile8_1();
    let measured = TranscodeManager::new(
        Arc::clone(&store),
        directory.path().to_owned(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_dv_strippable(true)
    .source_copy_options_for_test(&file, None, false, false);
    assert_ne!(
        crate::fragindex::identity_for(&file, measured),
        crate::fragindex::identity_for(
            &file,
            copy_video_pipeline_for_test(&file, None, false, false, false)
        ),
    );
}

#[test]
fn source_compatible_base_encode_never_renders_a_processed_window_in_the_start() {
    use plurx_core::transcode::dv_processing::{DvFallbackReason, DvSelection};
    // What `vod_dv_processing_from_snapshot` answers for a compatible-base
    // Dolby Vision encode on a node with DV processing on.
    let awaiting = DvSelection::KeepExisting(DvFallbackReason::AwaitingFirstWindow);
    // A Source Start never renders one, trial or not.
    assert!(!TranscodeManager::start_renders_a_processed_window(
        &awaiting, false, true
    ));
    assert!(!TranscodeManager::start_renders_a_processed_window(
        &awaiting, true, true
    ));
    // Locally only the upgrade's own trial renders one. An ordinary start,
    // Auto or not, waits for the post-first-frame upgrade (plan ruling 3).
    assert!(TranscodeManager::start_renders_a_processed_window(
        &awaiting, true, false
    ));
    assert!(!TranscodeManager::start_renders_a_processed_window(
        &awaiting, false, false
    ));
}
