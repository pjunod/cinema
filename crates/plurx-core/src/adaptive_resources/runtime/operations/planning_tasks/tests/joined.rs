//! Actual installed-tool positive P closure. Authored/compiled only; execution
//! belongs to the complete-candidate batch after independent final review.
use super::*;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

fn native_tool(variable: &str, default: &str) -> PathBuf {
    let path = std::env::var_os(variable).map_or_else(|| PathBuf::from(default), PathBuf::from);
    assert!(
        path.is_absolute(),
        "{variable} must name an absolute installed executable: {}",
        path.display()
    );
    let metadata = std::fs::metadata(&path).unwrap_or_else(|error| {
        panic!(
            "required native planning test tool unavailable: {} ({variable}): {error}",
            path.display()
        )
    });
    assert!(
        metadata.is_file(),
        "required native tool is not a file: {} ({variable})",
        path.display()
    );
    assert!(
        metadata.permissions().mode() & 0o111 != 0,
        "required native tool is not executable: {} ({variable})",
        path.display()
    );
    path
}

/// The original P probe task is the production facts collector, which admits
/// only a self-contained parser image (608dd04d2) and refuses the dynamically
/// linked distribution `ffprobe` on `PATH`. Resolve the same bound static probe
/// production uses (`PLURX_BOUND_FFPROBE`, packaged at
/// `/usr/local/lib/plurx/ffprobe` by `scripts/build-static-ffprobe`), and
/// refuse an unsuitable one here rather than as a later opaque `State`.
fn bound_ffprobe() -> PathBuf {
    let variable = if std::env::var_os("PLURX_TEST_FFPROBE").is_some() {
        "PLURX_TEST_FFPROBE"
    } else {
        "PLURX_BOUND_FFPROBE"
    };
    let path = native_tool(variable, "/usr/local/lib/plurx/ffprobe");
    if let Err(error) = crate::process::fixed_probe::require_self_contained_probe_image(&path) {
        panic!(
            "required native planning FFprobe is not a self-contained bound probe: {} ({variable}): {error:?}",
            path.display()
        );
    }
    path
}

pub(super) async fn actual_owner(
    root: &std::path::Path,
) -> (
    Arc<NodeResourceRuntime>,
    crate::adaptive_resources::runtime::planning_probe::FixedPlanningProbeOwner,
    OwnedPreparation,
    Instant,
) {
    actual_owner_with_package(root, bound_ffprobe(), None).await
}

async fn actual_owner_with_package(
    root: &std::path::Path,
    ffprobe: PathBuf,
    audited_package: Option<(&std::path::Path, PathBuf)>,
) -> (
    Arc<NodeResourceRuntime>,
    crate::adaptive_resources::runtime::planning_probe::FixedPlanningProbeOwner,
    OwnedPreparation,
    Instant,
) {
    let ffmpeg = native_tool("PLURX_TEST_FFMPEG", "/usr/bin/ffmpeg");
    let source = root.join("never-opened.mp4");
    // Fixture creation precedes the admitted operation. Every planning source,
    // probe root and engine/dependency root below uses its real original owner.
    let fixture = tokio::process::Command::new(&ffmpeg)
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:r=2",
            "-frames:v",
            "2",
            "-an",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-y",
        ])
        .arg(&source)
        .kill_on_drop(true)
        .output()
        .await
        .expect("execute the required installed FFmpeg for fixture creation");
    assert!(
        fixture.status.success(),
        "required FFmpeg could not create the short AVC fixture: {}",
        String::from_utf8_lossy(&fixture.stderr)
    );
    drop(fixture);
    let mut runtime = fixture_runtime(root);
    if let Some((audited_ffmpeg, cgroup)) = audited_package {
        assert_ne!(
            ffmpeg.canonicalize().expect("ordinary FFmpeg"),
            audited_ffmpeg.canonicalize().expect("audited FFmpeg")
        );
        let startup = Arc::get_mut(&mut runtime).expect("unshared runtime at startup");
        startup
            .configure_finite_native_root(Some(cgroup), None)
            .expect("inspect dedicated planning parent");
        startup
            .configure_fixed_planning_engine_package(audited_ffmpeg.to_str().unwrap())
            .expect("load audited package");
        assert!(startup.fixed_planning_engine_package().is_some());
    }
    let request = fixture_request(
        root,
        ffprobe.to_string_lossy().into_owned(),
        ffmpeg.to_string_lossy().into_owned(),
    );
    let native_deadline = Instant::now() + Duration::from_secs(120);
    let owner = runtime
        .prepare_fixed_planning_probe(request, native_deadline)
        .expect("prepare the original P/M graph");
    let mut selections = runtime
        .retained_preparations()
        .expect("original owner book");
    assert_eq!(selections.len(), 1);
    let selection = selections.pop().expect("one original selection");
    (runtime, owner, selection, native_deadline)
}

#[cfg(target_arch = "x86_64")]
#[tokio::test]
#[ignore = "requires the isolated native cgroup, audited FFmpeg package and ordinary toolchain"]
async fn ordinary_planning_keeps_its_engine_when_a_sealed_package_is_installed() {
    let root = crate::test_tempdir().expect("durable test scratch");
    let audited_ffmpeg = native_tool("PLURX_TEST_AUDITED_FFMPEG", "/opt/plurx/ffmpeg/ffmpeg");
    let cgroup =
        PathBuf::from(std::env::var_os("PLURX_TEST_CGROUP_ROOT").expect("private native cgroup"));
    let (runtime, mut owner, selection, deadline) = actual_owner_with_package(
        root.path(),
        bound_ffprobe(),
        Some((&audited_ffmpeg, cgroup)),
    )
    .await;
    owner
        .prepare_inputs(deadline)
        .await
        .expect("original source");
    let report = owner
        .collect_and_refine(deadline)
        .await
        .expect("ordinary planning uses its own FFmpeg and system dependency inventory");
    assert!(report.document().contains("streams"));
    owner
        .finish_native(deadline)
        .await
        .expect("original P closure");
    drop(report);
    drop(selection);
    let mut cleanup = owner.into_cleanup();
    cleanup
        .finish_retirement(deadline)
        .await
        .expect("original M closure");
    assert!(cleanup.known_closed());
    assert_eq!(
        runtime.accounting().unwrap().used,
        ResourceVector::default()
    );
}

#[cfg(target_arch = "x86_64")]
#[tokio::test]
#[ignore = "requires the isolated native cgroup, audited package and authored HEVC control"]
async fn sealed_engine_prelaunch_drift_settles_after_the_original_probe_joins() {
    use std::os::unix::fs::MetadataExt;
    let root = crate::test_tempdir().expect("durable test scratch");
    let delegated =
        PathBuf::from(std::env::var_os("PLURX_TEST_CGROUP_ROOT").expect("private native cgroup"));
    let ffmpeg = native_tool(
        "PLURX_TEST_AUDITED_FFMPEG",
        "/usr/lib/jellyfin-ffmpeg/ffmpeg",
    );
    let ffprobe = bound_ffprobe();
    let source = PathBuf::from(
        std::env::var_os("PLURX_QUAL_FEL_AUTHORED_SOURCE").expect("authored HEVC control"),
    );
    let metadata = std::fs::metadata(&source).expect("original source metadata");
    let mut runtime = fixture_runtime(root.path());
    let startup = Arc::get_mut(&mut runtime).expect("unshared runtime at startup");
    startup.rendition_root = Some(root.path().to_owned());
    startup
        .configure_finite_native_root(Some(delegated.clone()), None)
        .expect("inspect dedicated planning parent");
    startup
        .configure_fixed_planning_engine_package(ffmpeg.to_str().expect("audited locator"))
        .expect("load audited package");
    startup.change_expected_dependency_for_test();

    let mut request = fixture_request(
        root.path(),
        ffprobe.to_string_lossy().into_owned(),
        ffmpeg.to_string_lossy().into_owned(),
    );
    request.source.path = source;
    request.source.scanner_size = i64::try_from(metadata.len()).unwrap();
    request.source.scanner_mtime = metadata.mtime();
    request.selected_stream = ProbeStreamSelection::Absolute(0);
    request.prearm_hevc_configuration = true;
    let deadline = Instant::now() + Duration::from_secs(30);
    drop(
        runtime
            .prepare_native_factory(deadline, None)
            .await
            .expect("process-wide native support"),
    );
    let baseline = runtime.accounting().unwrap().used;
    assert!(baseline.peak_memory_bytes > 0 && baseline.handles > 0);
    let mut owner = runtime
        .prepare_adaptive_fixed_planning_probe(request, deadline)
        .await
        .expect("reserve original contained probe and engine");
    let application = owner.take_application_lease(64).expect("original M alias");
    let selection = plan::original_preparation_for_test(&owner);
    owner
        .prepare_inputs(deadline)
        .await
        .expect("acquire original source");
    assert!(owner.collect_and_refine(deadline).await.is_err());
    let identities = runtime
        .fixture_joined_probe_identities(&selection)
        .await
        .expect("three original probe roots positively joined");
    assert_ne!(identities[0], identities[1]);
    assert_ne!(identities[0], identities[2]);
    assert_ne!(identities[1], identities[2]);
    {
        let bundle = selection.state.lock().await;
        let tasks = bundle.roles[0].planning_tasks.as_ref().unwrap();
        assert_eq!(
            tasks.native_state(),
            PlanningNativeState::EnginePrelaunchRefused
        );
        let proof = tasks.engine_prelaunch_close.as_ref().unwrap();
        assert_eq!(
            proof.closed_file_prefix(),
            2,
            "producer and first provider closed"
        );
        assert!(tasks.engine_observed.is_none());
    }
    assert!(
        !std::fs::read_dir(&delegated).unwrap().any(|child| {
            child
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("plurx-")
        }),
        "all original native leaves are gone"
    );
    owner
        .finish_native(deadline)
        .await
        .expect("journal settles original P");
    let mut retained = baseline;
    {
        let bundle = selection.state.lock().await;
        assert!(bundle.roles[0].refunded && bundle.roles[0].planning_tasks.is_none());
        assert!(!bundle.roles[1].refunded);
        retained.peak_memory_bytes += bundle.roles[1]
            .planning_metadata
            .as_ref()
            .expect("original M")
            .plan
            .retained_memory_bytes;
    }
    assert_eq!(runtime.accounting().unwrap().used, retained);

    let mut cleanup = owner.into_cleanup();
    let blocked = tokio::time::timeout(
        Duration::from_millis(20),
        cleanup.finish_retirement(deadline),
    )
    .await;
    assert!(
        !matches!(blocked, Ok(Ok(()))),
        "the actual M alias retains its charge"
    );
    drop(application);
    drop(selection);
    cleanup
        .finish_retirement(deadline)
        .await
        .expect("original M closes");
    assert!(cleanup.known_closed());
    assert_eq!(runtime.accounting().unwrap().used, baseline);
}

/// A dynamically linked FFprobe (a distribution build on `PATH`) cannot be a
/// facts collector. Planning says so as a typed engine refusal the daemon can
/// answer as `unsupported_build`, not as the opaque runtime `State` it could
/// only answer with a 500; the original owners stay charged for cleanup.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dynamically_linked_ffprobe_is_a_typed_planning_refusal_not_state() {
    let root = crate::test_tempdir().expect("durable test scratch");
    // Any small dynamically linked ELF stands in for a distribution FFprobe.
    let dynamic = ["/usr/bin/true", "/bin/true"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .expect("an installed dynamically linked `true`");
    assert!(
        crate::process::fixed_probe::require_self_contained_probe_image(&dynamic).is_err(),
        "{} must be dynamically linked to stand in",
        dynamic.display()
    );
    let (runtime, mut owner, selection, deadline) =
        actual_owner_with_package(root.path(), dynamic, None).await;
    owner
        .prepare_inputs(deadline)
        .await
        .expect("original source");
    let charge = runtime.accounting().expect("original P+M").used;
    let error = owner
        .collect_and_refine(deadline)
        .await
        .err()
        .expect("a dynamic probe image is refused");
    let reason = error
        .probe_engine_refusal()
        .unwrap_or_else(|| panic!("typed engine refusal, got {:?}", error.0));
    assert!(reason.contains("statically linked"), "{reason}");
    assert!(error.admission_refusal().is_none());
    assert!(!error.definitely_before_reservation());
    assert_eq!(
        runtime.accounting().expect("retained original charge").used,
        charge
    );
    drop(owner);
    drop(selection);
}

/// Failing to identify the FFprobe at all (here it is missing; in production
/// fd or memory pressure, or a package upgrade replacing it) may be transient,
/// so planning keeps the opaque runtime `State` and never claims the node's
/// media tools refuse the plan.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unidentifiable_ffprobe_is_not_a_typed_planning_refusal() {
    let root = crate::test_tempdir().expect("durable test scratch");
    let missing = root.path().join("no-such-ffprobe");
    let (runtime, mut owner, selection, deadline) =
        actual_owner_with_package(root.path(), missing, None).await;
    owner
        .prepare_inputs(deadline)
        .await
        .expect("original source");
    let charge = runtime.accounting().expect("original P+M").used;
    let error = owner
        .collect_and_refine(deadline)
        .await
        .err()
        .expect("a missing probe cannot collect facts");
    assert!(
        error.probe_engine_refusal().is_none(),
        "an identity fault is not an image refusal: {:?}",
        error.0
    );
    assert!(error.admission_refusal().is_none());
    assert_eq!(
        runtime.accounting().expect("retained original charge").used,
        charge
    );
    drop(owner);
    drop(selection);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn joined_planning_native_settles_seven_members_once_and_keeps_m_until_last_alias() {
    let root = crate::test_tempdir().expect("durable test scratch");
    let (runtime, mut owner, selection, native_deadline) = actual_owner(root.path()).await;
    let application = owner
        .take_application_lease(4096)
        .expect("original coordinator application lease");
    let settlement_operation = {
        let bundle = selection.state.lock().await;
        assert_eq!(bundle.roles[0].typed_members.as_ref().unwrap().len(), 7);
        bundle.roles[0]
            .planning_tasks
            .as_ref()
            .unwrap()
            .settlement_operation_id
    };
    owner
        .prepare_inputs(native_deadline)
        .await
        .expect("acquire the same original source File");
    let report = owner.collect_and_refine(native_deadline).await.expect(
        "join actual original FFprobe and FFmpeg/dependency tasks and refine the fresh document",
    );
    assert!(report.document().contains("streams"));
    let alias = report.clone();
    owner
        .finish_native(native_deadline)
        .await
        .expect("positive seven-member joined P settlement");
    assert_only_m_survives(&runtime, &selection).await;
    let metadata_charge = runtime.accounting().unwrap().used;
    let sequence = {
        let bundle = selection.state.lock().await;
        let p = &bundle.roles[0];
        assert_eq!(p.phase, Phase::Settled);
        assert!(p.transition.is_none() && p.pending_finite_close.is_none());
        assert!(p.members.is_empty() && p.members.capacity() == 0);
        assert!(p.typed_members.is_none() && p.planning_tasks.is_none());
        assert!(p.sources.is_empty() && p.roots.is_empty() && p.drains.is_empty());
        assert!(p.closed_drains.is_empty() && p.bootstrap.is_empty() && p.scratch.is_empty());
        assert!(p.armed.is_empty() && p.invoked.is_empty());
        assert!(p.graph.is_none() && p.sealed.is_none());
        assert!(p.finite_vod.is_none() && p.copy_vod.is_none() && p.retirement.is_none());
        p.sequence
    };
    assert_ne!(settlement_operation, Uuid::nil());
    let diagnostics = runtime
        .read_planning_ownership_diagnostics()
        .expect("complete owner diagnostics");
    assert_eq!(diagnostics.native_roles_held, 0);
    assert_eq!(diagnostics.metadata_owners, 1);
    owner
        .finish_native(native_deadline)
        .await
        .expect("same P settles once");
    assert_eq!(selection.state.lock().await.roles[0].sequence, sequence);
    assert_eq!(runtime.accounting().unwrap().used, metadata_charge);
    assert!(
        alias.document().contains("streams"),
        "M still owns the actual report"
    );
    drop(selection); // no extra rich-book selector may survive final M destruction
    let mut cleanup = owner.into_cleanup();
    assert!(cleanup.finish_retirement(native_deadline).await.is_err());
    assert!(!cleanup.known_closed());
    assert_eq!(runtime.accounting().unwrap().used, metadata_charge);
    drop(report);
    assert!(
        cleanup.finish_retirement(native_deadline).await.is_err(),
        "original report alias retains M"
    );
    assert_eq!(runtime.accounting().unwrap().used, metadata_charge);
    drop(alias);
    assert!(
        cleanup.finish_retirement(native_deadline).await.is_err(),
        "original application frame still retains M"
    );
    assert_eq!(runtime.accounting().unwrap().used, metadata_charge);
    drop(application);
    cleanup
        .finish_retirement(native_deadline)
        .await
        .expect("the original M finalizer completes after every report/application alias drops");
    assert!(cleanup.known_closed());
    assert_eq!(
        runtime.accounting().unwrap().used,
        ResourceVector::default()
    );
    assert!(runtime.retained_preparations().unwrap().is_empty());
    let diagnostics = runtime.read_planning_ownership_diagnostics().unwrap();
    assert_eq!(diagnostics.native_roles_held, 0);
    assert_eq!(diagnostics.metadata_owners, 0);
    drop(cleanup);
    Arc::try_unwrap(runtime)
        .ok()
        .expect("no original task/selector survives")
        .drain()
        .unwrap();
}
