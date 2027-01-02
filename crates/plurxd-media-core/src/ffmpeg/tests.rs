#[cfg(unix)]
#[tokio::test]
async fn brokered_packet_probe_launches_with_a_bound_descriptor_manifest() {
    use plurx_core::process::source_lifetime;
    use std::{os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};

    const ROOT: &str = "PLURX_TEST_BROKERED_PACKET_PROBE_ROOT";
    let Some(root) = std::env::var_os(ROOT) else {
        // The process registry has immutable roots. Do not configure them
        // in the test process shared with unrelated tests.
        let directory = crate::test_tempdir().expect("packet probe fixture");
        let child = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "ffmpeg::tests::brokered_packet_probe_launches_with_a_bound_descriptor_manifest",
            ])
            .env(ROOT, directory.path())
            .current_dir(directory.path())
            .output()
            .expect("isolated packet probe test");
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    };
    let root = PathBuf::from(root);
    let owned = root.join("owned");
    let tools = root.join("tools");
    std::fs::create_dir(&owned).expect("daemon-owned cwd");
    std::fs::create_dir(&tools).expect("trusted tools directory");
    let probe = tools.join("ffprobe");
    std::fs::write(&probe, "#!/bin/sh\nprintf '%s\\n' '{\"packets\":[]}'\n")
        .expect("synthetic packet probe");
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700))
        .expect("executable probe");
    let owned = owned.canonicalize().expect("canonical daemon-owned cwd");
    source_lifetime::set_daemon_roots(std::slice::from_ref(&owned), &[tools])
        .expect("configure daemon source verifier");
    let url = "http://127.0.0.1:13451/packet-fixture";
    let _broker = source_lifetime::register_broker(url).expect("exact broker URL");
    for (program, expected_cwd) in [
        (probe, Some(owned.as_path())),
        (PathBuf::from("tools/ffprobe"), None),
    ] {
        let mut metadata = tokio::process::Command::new(&program);
        metadata.args([
            "-v",
            "error",
            "-threads",
            "1",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-show_chapters",
            url,
        ]);

        let before = source_lifetime::launch_snapshot();
        let output = super::brokered_metadata_probe_output(
            metadata,
            Duration::from_secs(5),
            1024,
            "index metadata probe",
            None,
            crate::process_control::ChildWork::background("fragment index metadata probe"),
        )
        .await
        .expect("bounded brokered metadata probe");
        assert_eq!(output.stdout, b"{\"packets\":[]}\n");
        assert_eq!(
            source_lifetime::launch_snapshot().unverified,
            before.unverified + 1
        );
        let mut command = tokio::process::Command::new(program);
        command.args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-select_streams",
            "1",
            "-show_packets",
            "-show_entries",
            "packet=stream_index,pts,dts,duration,size,flags,data_hash:packet_side_data=side_data_type",
            "-show_data_hash",
            "sha256",
            url,
        ]);
        let before = source_lifetime::launch_snapshot();
        let output =
            super::brokered_packet_probe_output(&mut command, Duration::from_secs(5), 1024)
                .await
                .expect("bounded brokered packet probe");
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(output.stdout, b"{\"packets\":[]}\n");
        assert_eq!(command.as_std().get_current_dir(), expected_cwd);
        // A checked broker URL is still counted as unqualified for demuxer confinement.
        assert_eq!(
            source_lifetime::launch_snapshot().unverified,
            before.unverified + 1
        );
        let folded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&folded);
        let output = super::brokered_packet_probe(
            &mut command,
            Duration::from_secs(5),
            4,
            Some(Box::new(move |chunk| {
                seen.lock().expect("fold").extend_from_slice(chunk);
            })),
        )
        .await
        .expect("folded brokered packet probe");
        assert!(output.status.success() && output.stdout.is_empty());
        assert_eq!(*folded.lock().expect("fold"), b"{\"packets\":[]}\n");
    }
}

#[cfg(unix)]
async fn run_index_metadata_fixture(
    script: &str,
    budget: std::time::Duration,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<super::BoundedOutput, super::HeldProbeError> {
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args(["-c", script]);
    super::brokered_metadata_probe_output(
        command,
        budget,
        4,
        "index metadata probe",
        cancel,
        crate::process_control::ChildWork::background("test"),
    )
    .await
}

#[cfg(unix)]
#[tokio::test]
async fn index_metadata_keeps_its_pipe_limits_and_failure_classes() {
    use super::HeldProbeError;
    use std::time::Duration;
    let run = |script| run_index_metadata_fixture(script, Duration::from_secs(5), None);
    assert_eq!(run("printf 1234").await.expect("exact cap").stdout, b"1234");
    for script in ["printf 12345", "printf 12345 >&2", "exit 2"] {
        assert!(matches!(run(script).await, Err(HeldProbeError::Failed(_))));
    }
    assert!(matches!(
        run("kill -9 $$").await,
        Err(HeldProbeError::Interrupted(_))
    ));
    assert!(matches!(
        run_index_metadata_fixture("exec /bin/sleep 10", Duration::from_millis(100), None).await,
        Err(HeldProbeError::Timeout(_))
    ));
    let cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        run_index_metadata_fixture("exit 0", Duration::from_secs(5), Some(&cancel)).await,
        Err(HeldProbeError::Interrupted(_))
    ));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn index_metadata_stops_with_the_source_and_keeps_its_active_deadline() {
    use plurx_core::process::bounded::{pausable, SourcePauseController, SourcePausePhase};
    use std::time::Duration;
    let dir = crate::test_tempdir().expect("source pause fixture");
    let ready = dir.path().join("started");
    let release = dir.path().join("release");
    let mut command = tokio::process::Command::new("/bin/sh");
    command
        .args([
            "-c",
            r#"echo ready > "$1"; while [ ! -f "$2" ]; do /bin/sleep 0.04; done; printf '{}'"#,
            "probe",
        ])
        .arg(&ready)
        .arg(&release);
    let owner = SourcePauseController::new_slot_gated(Duration::from_secs(20));
    let budget = Duration::from_secs(3);
    let probe = pausable(
        owner.clone(),
        super::brokered_metadata_probe_output(
            command,
            budget,
            1024,
            "index metadata probe",
            None,
            crate::process_control::ChildWork::background("test"),
        ),
    );
    let hold = async {
        while !ready.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let revision = owner.request_pause();
        // A standalone wall timer would run out, and an unenlisted child
        // would let the owner acknowledge before it had stopped.
        assert_eq!(owner.observation().phase, SourcePausePhase::Stopping);
        while owner.observation().phase != SourcePausePhase::Paused {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(owner.confirm_capacity_hold(revision));
        std::fs::write(&release, b"").expect("permit the probe to exit on resume");
        tokio::time::sleep(budget + Duration::from_millis(250)).await;
        owner.end_capacity_hold();
        assert!(owner.resume(revision));
    };
    tokio::time::timeout(Duration::from_secs(15), async {
        tokio::pin!(probe);
        tokio::select! {
            result = &mut probe => panic!("probe returned before resume: {:?}", result.err()),
            () = hold => {}
        }
        assert_eq!(probe.await.expect("resumed probe").stdout, b"{}");
    })
    .await
    .expect("bounded pause and resume");
}

#[cfg(unix)]
#[test]
fn cached_executable_identity_becomes_a_finite_planning_value() {
    use super::*;

    let executable = EncodedExecutable {
        path: std::path::PathBuf::from("/usr/bin/ffmpeg"),
        digest: "ab".repeat(32),
        object_version: "1:2:4096:10:11:12:13".to_owned(),
        linux_binding: None,
    };

    let plan = executable
        .finite_software_plan()
        .expect("valid cached finite executable");
    assert_eq!(plan.path(), std::path::Path::new("/usr/bin/ffmpeg"));
    assert_eq!(
        plan.source_identity(),
        plurx_core::source_identity::SourceIdentity::from_fields(1, 2, 4096, 10, 11, 12, 13)
    );
    assert_eq!(plan.sha256(), [0xab; 32]);
}

#[cfg(unix)]
#[test]
fn malformed_cached_executable_identity_is_refused() {
    use super::*;

    let executable = EncodedExecutable {
        path: std::path::PathBuf::from("/usr/bin/ffmpeg"),
        digest: "ab".repeat(32),
        object_version: "1:2:4096:10:11:12:13:extra".to_owned(),
        linux_binding: None,
    };

    assert!(executable.finite_software_plan().is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn finite_loader_environment_is_optional_and_bounded() {
    use super::*;

    assert!(finite_loader_environment(None)
        .expect("absent loader environment")
        .is_empty());
    assert_eq!(
        finite_loader_environment(Some(std::ffi::OsString::from("/opt/ffmpeg/lib")))
            .expect("bounded loader environment"),
        vec![("LD_LIBRARY_PATH".to_owned(), "/opt/ffmpeg/lib".to_owned())]
    );
    let too_long = Some(std::ffi::OsString::from("x".repeat(4097)));
    assert!(finite_loader_environment(too_long).is_err());
    assert!(finite_loader_environment(Some(std::ffi::OsString::from("/opt/lib\0/bad"))).is_err());
}

/// The two QSV Main10 probes must keep taking their graph from the proof
/// builder: an inline frame size in either one is how the 64x64 proof
/// that refused Intel's 4K HDR10 rung came about.
#[test]
fn qsv_main10_probes_take_their_graph_from_the_proof_builder() {
    let source = include_str!("../ffmpeg.rs");
    // Spelled with concat! so this guard does not add a second copy of
    // the inventory's exact source anchors for these probes.
    for probe in [
        concat!("pub async fn ", "has_hdr10_passthrough_qsv("),
        concat!("pub async fn ", "has_dovi_passthrough_with("),
    ] {
        let start = source.find(probe).expect("probe is defined");
        let body = &source[start..];
        let end = body[probe.len()..]
            .find("\npub ")
            .map_or(body.len(), |offset| offset + probe.len());
        let body = &body[..end];
        assert!(body.contains("hardware_main10_probe_args("), "{probe}");
        assert!(!body.contains("color=size="), "{probe}");
    }
}

#[test]
fn unsettled_reporter_metadata_cannot_reuse_changed_bytes_or_replace_an_older_pin() {
    use super::*;
    let directory = tempfile::tempdir().expect("reporter directory");
    let path = directory.path().join("reporter");
    std::fs::write(&path, b"new reporter").expect("reporter");
    let version = engine_path_version(&path).expect("object version");
    let old_digest = Sha256::digest(b"old reporter").to_vec();
    let pinned = pinned_engine_object_version(&version, &hex::encode(&old_digest));
    // A coalesced timestamp returns the same version for old and new bytes.
    // The first verification has not yet earned metadata-only reuse.
    remember_engine_digest(&path, &version, &old_digest, false);
    assert!(!engine_object_is_current(&path, &pinned));
    let new_digest = Sha256::digest(b"new reporter").to_vec();
    remember_engine_digest(&path, &version, &new_digest, true);
    assert!(engine_object_is_current(
        &path,
        &pinned_engine_object_version(&version, &hex::encode(new_digest))
    ));
    assert!(
        !engine_object_is_current(&path, &pinned),
        "a newer capture must never authorize an older byte pin"
    );
}

#[tokio::test]
async fn held_clock_reporter_bytes_enter_existing_engine_identity_and_publication_fence() {
    use super::*;
    let directory = tempfile::tempdir().expect("reporter directory");
    let path = directory.path().join("clock-reporter");
    std::fs::write(&path, b"held reporter first version").expect("reporter");
    let reporter = EncodedExecutable::capture_at(path.clone())
        .await
        .expect("capture");
    let mut engine = EncodedEngine {
        digest: "initial engine".into(),
        process_identity: encoded_process_identity().into(),
        stable_software_digest: None,
        objects: Arc::from([]),
        font_objects: Arc::from([]),
        font_env: None,
    };
    let before = engine.digest.clone();
    engine
        .bind_clock_reporter(&reporter)
        .await
        .expect("held reporter binding");
    assert_ne!(engine.digest, before);
    assert!(engine.is_current().await);
    std::fs::write(path, b"held reporter newer version").expect("same-size replacement");
    assert!(
        !engine.is_current().await,
        "old clock evidence cannot publish after its reporter changes"
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn held_clock_matched_package_rejects_swapped_module_foreign_reporter_and_demux_patch() {
    use super::*;
    let directory = tempfile::tempdir().expect("package");
    let root = directory.path();
    std::fs::create_dir_all(root.join("provenance/source-parser")).expect("provenance");
    std::fs::create_dir_all(root.join("provenance/local-patches")).expect("patch directory");
    for (name, bytes) in [
        ("ffmpeg", b"producer".as_slice()),
        ("ffprobe", b"native reporter".as_slice()),
        ("plurx-source-parser.wasm", b"sealed parser".as_slice()),
        ("foreign", b"foreign reporter".as_slice()),
    ] {
        std::fs::write(root.join(name), bytes).expect("image");
    }
    let producer = EncodedExecutable::capture_at(root.join("ffmpeg"))
        .await
        .expect("producer");
    let native = EncodedExecutable::capture_at(root.join("ffprobe"))
        .await
        .expect("native");
    let module = EncodedExecutable::capture_at(root.join("plurx-source-parser.wasm"))
        .await
        .expect("module");
    let foreign = EncodedExecutable::capture_at(root.join("foreign"))
        .await
        .expect("foreign");
    let quilt: serde_json::Map<String, serde_json::Value> = (0..106)
        .map(|i| {
            (
                format!("{i:04}-test.patch"),
                serde_json::json!("a".repeat(64)),
            )
        })
        .collect();
    let recipes: serde_json::Map<String, serde_json::Value> = quilt
        .iter()
        .map(|(name, digest)| (format!("debian/patches/{name}"), digest.clone()))
        .collect();
    let source = "f8fefe98e57cb02b884bc67b843712071b7c652822b86786fd64da7e015e4078";
    let commit = "7250de8375a4959ac1c25c139ce9789fdac199fb";
    let mut manifest = serde_json::json!({"source_sha256":source,"source_commit":commit,
            "source_recipe_sha256":recipes,"binaries":{"ffmpeg":{"sha256":producer.digest},"ffprobe":{"sha256":native.digest}},
            "source_parser":{"sha256":module.digest},"compiled_source":{"local_patches":{}}});
    let parser = serde_json::json!({"source_sha256":source,"source_commit":commit,
            "source_patch_sha256":quilt,"module_sha256":module.digest});
    let native_path = root.join("provenance/manifest.json");
    let dv_name = "0007-preserve-dovi-feature-flags.patch";
    let dv_patch = include_bytes!(
        "../../../../scripts/macos-video-ffmpeg-patches/0007-preserve-dovi-feature-flags.patch"
    );
    let dv_path = root.join("provenance/local-patches").join(dv_name);
    std::fs::write(&dv_path, dv_patch).expect("DV metadata patch");
    manifest["compiled_source"]["local_patches"][dv_name] =
        serde_json::json!(hex::encode(Sha256::digest(dv_patch)));
    std::fs::write(&native_path, manifest.to_string()).expect("native manifest");
    std::fs::write(
        root.join("provenance/source-parser/manifest.json"),
        parser.to_string(),
    )
    .expect("parser manifest");
    let initial = EncodedEngine {
        digest: "initial engine".into(),
        process_identity: encoded_process_identity().into(),
        stable_software_digest: None,
        objects: Arc::from([]),
        font_objects: Arc::from([]),
        font_env: None,
    };
    initial
        .clone()
        .bind_clock_pair(&module, &producer)
        .await
        .expect("matched sealed pair");
    initial
        .clone()
        .bind_clock_pair(&native, &producer)
        .await
        .expect("matched native pair");
    assert!(initial
        .clone()
        .bind_clock_pair(&foreign, &producer)
        .await
        .is_err());
    std::fs::write(root.join("plurx-source-parser.wasm"), b"changed parser").expect("swap module");
    assert!(initial
        .clone()
        .bind_clock_pair(&native, &producer)
        .await
        .is_err());
    std::fs::write(root.join("plurx-source-parser.wasm"), b"sealed parser").expect("restore bytes");
    let patch =
        b"--- a/libavformat/demux.c\n+++ b/libavformat/demux.c\n@@ -1 +1 @@\n-old\n+changed\n";
    std::fs::write(root.join("provenance/local-patches/timing.patch"), patch)
        .expect("timing patch");
    manifest["compiled_source"]["local_patches"]["timing.patch"] =
        serde_json::json!(hex::encode(Sha256::digest(patch)));
    std::fs::write(&native_path, manifest.to_string()).expect("updated provenance");
    assert!(
        initial
            .clone()
            .bind_clock_pair(&native, &producer)
            .await
            .is_err(),
        "rehashed timing changes do not prove parser/producer equivalence"
    );
    let mut changed = dv_patch.to_vec();
    changed.extend_from_slice(b"\nchanged\n");
    std::fs::write(&dv_path, &changed).expect("replace DV patch");
    manifest["compiled_source"]["local_patches"] = serde_json::json!({
        (dv_name): hex::encode(Sha256::digest(&changed)),
    });
    std::fs::write(&native_path, manifest.to_string()).expect("rehash DV patch");
    assert!(initial
        .clone()
        .bind_clock_pair(&native, &producer)
        .await
        .is_err());
}

#[tokio::test]
async fn engine_object_digest_is_reused_per_version_and_rehashed_on_change() {
    use sha2::Digest as _;
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("engine-object");
    std::fs::write(&path, b"first engine bytes").expect("object");
    let (first, version) = super::hash_engine_object(&path).await.expect("first hash");
    assert_eq!(first, sha2::Sha256::digest(b"first engine bytes").to_vec());
    #[cfg(unix)]
    if !super::engine_metadata_has_settled(&std::fs::metadata(&path).expect("object metadata")) {
        assert_eq!(
            super::cached_engine_digest(&path, &version),
            None,
            "a newly written object has not earned metadata-only reuse"
        );
        // ctime cannot be backdated. Let the actual object age beyond the
        // production two-second grace, then capture its now-settled version.
        tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    }
    let (again, same_version) = super::hash_engine_object(&path)
        .await
        .expect("settled hash");
    assert_eq!((again, same_version), (first.clone(), version.clone()));
    assert_eq!(
        super::cached_engine_digest(&path, &version),
        Some(first.clone()),
        "a settled captured version is served without reading the object again"
    );
    // A replacement changes the cheap object version (size, ctime, inode).
    std::fs::write(&path, b"replaced engine object bytes").expect("replacement");
    let (replaced, replaced_version) = super::hash_engine_object(&path).await.expect("rehash");
    assert_ne!(replaced_version, version);
    assert_eq!(
        replaced,
        sha2::Sha256::digest(b"replaced engine object bytes").to_vec()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cancelled_probe_reaps_child_before_returning() {
    let directory = tempfile::tempdir().expect("directory");
    let marker = directory.path().join("child.pid");
    let mut command = tokio::process::Command::new("sh");
    command
        .args([
            "-c",
            "echo $$ > \"$1\"; exec sleep 60",
            "durable-queue-test",
        ])
        .arg(&marker);
    let cancel = tokio_util::sync::CancellationToken::new();
    let child_cancel = cancel.clone();
    let task = tokio::spawn(async move {
        super::bounded_command_output_cancellable(
            command,
            std::time::Duration::from_secs(60),
            1024,
            "cancel regression",
            Some(&child_cancel),
            crate::process_control::ChildWork::background("cancel regression"),
        )
        .await
    });
    let pid = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok(text) = tokio::fs::read_to_string(&marker).await {
                if let Ok(pid) = text.trim().parse::<i32>() {
                    break pid;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child started");
    cancel.cancel();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .expect("cancel joined")
        .expect("task");
    assert!(result.is_err());
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        -1,
        "child remains alive after admission could be released"
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
}
/// Admission as a boolean. Production reads the richer comparison; these
/// regressions are about the verdict, which must stay identical.
fn probes_describe_same_input(stored: &str, held: &str) -> Result<bool, String> {
    Ok(super::compare_probe_documents(stored, held)?.same)
}

/// The Dolby Vision proof consumes non-comment frame hashes from stdout.
/// Keep the fixture independent of private media while exercising the
/// same ffmpeg output shape and the production process helper.
#[tokio::test]
#[ignore = "needs ffmpeg"]
async fn dovi_probe_output_receives_frame_hashes() {
    let mut command = tokio::process::Command::new(super::ffmpeg_bin());
    command
        .args(["-hide_banner", "-loglevel", "error"])
        .args(["-f", "lavfi", "-i", "testsrc=size=64x64:rate=1:duration=2"])
        .args(["-frames:v", "2", "-an", "-f", "framemd5", "-"]);
    let output = crate::process_control::output_job_owned(
        &mut command,
        crate::process_control::ChildWork::background("test"),
    )
    .await
    .expect("framemd5 probe output");
    assert!(
        output.status.success(),
        "framemd5 probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let hashes: Vec<_> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(str::to_owned)
        .collect();
    assert!(!hashes.is_empty(), "framemd5 stdout had no frame hashes");
}

#[test]
fn every_graft_the_application_writes_is_in_its_namespace() {
    use plurx_core::scan::probe::{is_application_graft, REPORTER_FIELD};
    for key in [
        plurx_core::transcode::hevc_census::PROBE_KEY,
        plurx_core::store::CONTENT_ENCODING_PROBE_KEY,
        plurx_core::scan::dv_title::PROBE_FIELD,
        plurx_core::transcode::dv_fel_qualification::PROBE_KEY,
        plurx_core::transcode::dv_fel_qualification::REQUESTS_KEY,
        plurx_core::transcode::dv_fel_qualification::VARIANTS_KEY,
    ] {
        assert!(
            is_application_graft(key),
            "{key} is outside the application namespace"
        );
    }
    assert!(!is_application_graft(REPORTER_FIELD));
    for ffprobe_owned in ["format", "streams", "chapters", "programs", "stream_groups"] {
        assert!(!is_application_graft(ffprobe_owned));
    }
}

use super::*;
use plurxd_media::ffmpeg_process::{resolve_bin, resolve_executable_in_path};

#[cfg(target_os = "linux")]
#[tokio::test]
async fn linux_clock_pair_requires_bound_reporter_origin_and_retained_capsule() {
    use plurx_core::transcode::{
        LinuxDolbyExecutionBinding, LinuxExecutionObject, LinuxExecutionObjectKind,
        LinuxSourceClockAssociation,
    };
    let base = crate::test_tempdir().expect("Linux clock package");
    let producer_path = base.path().join("ffmpeg");
    let reporter_path = base.path().join("ffprobe");
    let parser_path = base.path().join("sealed-parser");
    let foreign_path = base.path().join("different-origin-ffprobe");
    let capsule = base.path().join("package.json");
    for (path, bytes) in [
        (&producer_path, b"producer".as_slice()),
        (&reporter_path, b"reporter"),
        (&parser_path, b"sealed parser"),
        (&foreign_path, b"reporter"),
        (&capsule, b"bound capsule"),
    ] {
        std::fs::write(path, bytes).expect("clock package object");
    }
    let producer = EncodedExecutable::capture_at(producer_path)
        .await
        .expect("producer capture");
    let reporter = EncodedExecutable::capture_at(reporter_path)
        .await
        .expect("reporter capture");
    let parser = EncodedExecutable::capture_at(parser_path)
        .await
        .expect("parser capture");
    let foreign = EncodedExecutable::capture_at(foreign_path)
        .await
        .expect("foreign origin capture");
    let (capsule_digest, capsule_version) =
        hash_engine_object(&capsule).await.expect("capsule capture");
    let binding = LinuxDolbyExecutionBinding::new(
        vec![
            LinuxExecutionObject {
                path: producer.path.clone(),
                version: Some(producer.object_version.clone()),
                kind: LinuxExecutionObjectKind::ProducerExecutable,
            },
            LinuxExecutionObject {
                path: reporter.path.clone(),
                version: Some(reporter.object_version.clone()),
                kind: LinuxExecutionObjectKind::NativeReporterExecutable,
            },
            LinuxExecutionObject {
                path: parser.path.clone(),
                version: Some(parser.object_version.clone()),
                kind: LinuxExecutionObjectKind::SealedParserExecutable,
            },
            LinuxExecutionObject {
                path: capsule.clone(),
                version: Some(capsule_version),
                kind: LinuxExecutionObjectKind::FollowedFile,
            },
        ],
        vec![],
    )
    .expect("clock role binding")
    .with_source_clock(
        LinuxSourceClockAssociation::new(
            hex::encode(capsule_digest),
            "5".repeat(64),
            reporter.digest.clone(),
            parser.digest.clone(),
        )
        .expect("matched source witness"),
    )
    .expect("reporter roles");
    let producer = producer
        .bind_linux_execution(binding)
        .expect("producer role");
    let engine = || EncodedEngine {
        digest: "base engine".into(),
        process_identity: encoded_process_identity().into(),
        stable_software_digest: None,
        objects: Arc::from([]),
        font_objects: Arc::from([]),
        font_env: None,
    };
    let mut valid = engine();
    valid
        .bind_clock_pair(&reporter, &producer)
        .await
        .expect("actual native reporter association");
    let mut sealed = engine();
    sealed
        .bind_clock_pair(&parser, &producer)
        .await
        .expect("actual sealed reporter association");
    assert_ne!(
        valid.digest, sealed.digest,
        "reporter image role remains in the clock identity"
    );
    assert_eq!(
        foreign.digest, reporter.digest,
        "same bytes are intentionally not enough"
    );
    assert!(
        engine().bind_clock_pair(&foreign, &producer).await.is_err(),
        "different loader origin cannot claim the package reporter"
    );
    let replacement = base.path().join("replacement.json");
    std::fs::write(&replacement, b"different capsule").expect("changed package");
    std::fs::rename(replacement, capsule).expect("atomic capsule replacement");
    assert!(
        engine()
            .bind_clock_pair(&reporter, &producer)
            .await
            .is_err(),
        "captured source-package replacement refuses association"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn linux_processing_binding_fences_driver_lookup_and_package_replacement() {
    use plurx_core::transcode::{
        LinuxDolbyExecutionBinding, LinuxExecutionObject, LinuxExecutionObjectKind,
    };
    let base = crate::test_tempdir().expect("Linux processing capture");
    let encoder = base.path().join("ffmpeg");
    let driver = base.path().join("driver.so");
    let alias = base.path().join("iHD_drv_video.so");
    let shadow = base.path().join("higher-priority-driver.so");
    std::fs::write(&encoder, b"encoder").expect("encoder bytes");
    std::fs::write(&driver, b"driver-a").expect("driver bytes");
    std::os::unix::fs::symlink(&driver, &alias).expect("driver alias");
    let mut captured = EncodedExecutable::capture_at(encoder)
        .await
        .expect("capture encoder");
    captured.linux_binding = Some(
        LinuxDolbyExecutionBinding::new(
            vec![
                LinuxExecutionObject {
                    path: captured.path.clone(),
                    version: Some(captured.object_version.clone()),
                    kind: LinuxExecutionObjectKind::ProducerExecutable,
                },
                LinuxExecutionObject {
                    path: driver.clone(),
                    version: Some(engine_path_version(&driver).expect("driver version")),
                    kind: LinuxExecutionObjectKind::FollowedFile,
                },
                LinuxExecutionObject {
                    path: alias.clone(),
                    version: Some(
                        engine_object_version(
                            &std::fs::symlink_metadata(&alias).expect("alias metadata"),
                        )
                        .expect("alias version"),
                    ),
                    kind: LinuxExecutionObjectKind::LookupObject,
                },
                LinuxExecutionObject {
                    path: shadow.clone(),
                    version: None,
                    kind: LinuxExecutionObjectKind::AbsentLookup,
                },
            ],
            vec![("LIBVA_DRIVER_NAME_JELLYFIN".into(), "iHD".into())],
        )
        .expect("binding"),
    );
    assert!(captured.is_current().await);
    assert_eq!(
        captured.processing_child_env()[0].0,
        "LIBVA_DRIVER_NAME_JELLYFIN"
    );
    std::fs::write(&shadow, b"new shadow").expect("higher-priority driver");
    assert!(
        !captured.is_current().await,
        "a newly present lookup must not silently replace the observed driver"
    );
    std::fs::remove_file(&shadow).expect("remove shadow");
    assert!(captured.is_current().await);
    std::fs::remove_file(&alias).expect("remove alias");
    std::os::unix::fs::symlink(&driver, &alias).expect("replace alias to identical target");
    assert!(
        !captured.is_current().await,
        "lookup inode changes remain visible even when target content is unchanged"
    );
    let replacement = base.path().join("replacement");
    std::fs::write(&replacement, b"driver-b").expect("replacement driver");
    std::fs::rename(&replacement, &driver).expect("replace driver");
    assert!(
        !captured.is_current().await,
        "retained package capture cannot recapture a changed driver"
    );
}

#[tokio::test]
async fn linux_processing_retains_finite_preparation_and_refuses_identical_other_loader_origin() {
    use plurx_core::transcode::{
        LinuxDolbyExecutionBinding, LinuxExecutionObject, LinuxExecutionObjectKind,
    };
    let base = crate::test_tempdir().expect("Linux loader origins");
    let a = base.path().join("package-a");
    let b = base.path().join("package-b");
    std::fs::create_dir(&a).expect("first package");
    std::fs::create_dir(&b).expect("second package");
    let a = a.join("ffmpeg");
    let b = b.join("ffmpeg");
    std::fs::write(&a, b"identical encoder").expect("first encoder");
    std::fs::write(&b, b"identical encoder").expect("second encoder");
    let first = EncodedExecutable::capture_at(a)
        .await
        .expect("capture first");
    let second = EncodedExecutable::capture_at(b)
        .await
        .expect("capture second");
    assert_eq!(
        first.digest, second.digest,
        "content equality cannot prove loader-origin equality"
    );
    let binding = LinuxDolbyExecutionBinding::new(
        vec![LinuxExecutionObject {
            path: first.path.clone(),
            version: Some(first.object_version.clone()),
            kind: LinuxExecutionObjectKind::ProducerExecutable,
        }],
        vec![],
    )
    .expect("captured binding");
    assert!(second.bind_linux_execution(binding.clone()).is_err());
    let frozen = first
        .bind_linux_execution(binding)
        .expect("original origin");
    let retained = EncodedExecutable::capture_for_preparation(&frozen)
        .await
        .expect("retain finite preparation");
    assert_eq!(retained.path, frozen.path);
    assert_eq!(retained.object_version, frozen.object_version);
    assert!(retained.linux_binding.is_some());
    assert!(retained.is_current().await);
}

#[tokio::test]
async fn alternating_tool_captures_do_not_rehash_each_other() {
    let base = crate::test_tempdir().expect("tool capture cache");
    let encoder = base.path().join("encoder");
    let reporter = base.path().join("reporter");
    std::fs::write(&encoder, b"encoder").expect("encoder bytes");
    std::fs::write(&reporter, b"reporter").expect("reporter bytes");
    let cache = ExecutableCaptureCache::default();
    for _ in 0..3 {
        EncodedExecutable::capture_at_with_cache(reporter.clone(), &cache)
            .await
            .expect("reporter capture");
        EncodedExecutable::capture_at_with_cache(encoder.clone(), &cache)
            .await
            .expect("encoder capture");
    }
    assert_eq!(
        cache.hashes(),
        2,
        "a VOD start's reporter and encoder captures keep both attestations"
    );
}

/// The encoder every start captures is not evicted by tools that came after
/// it: with eviction by first capture, the ninth distinct tool threw the
/// encoder out however often it was used, and the next start re-hashed it.
#[tokio::test]
async fn a_tool_in_use_outlives_more_newer_tools_than_slots() {
    let base = crate::test_tempdir().expect("tool capture cache");
    let encoder = base.path().join("encoder");
    std::fs::write(&encoder, b"encoder").expect("encoder bytes");
    let cache = ExecutableCaptureCache::default();
    EncodedExecutable::capture_at_with_cache(encoder.clone(), &cache)
        .await
        .expect("encoder capture");
    for tool in 0..2 * EXECUTABLE_CAPTURE_SLOTS {
        let other = base.path().join(format!("tool-{tool}"));
        std::fs::write(&other, format!("tool-{tool}")).expect("tool bytes");
        EncodedExecutable::capture_at_with_cache(other, &cache)
            .await
            .expect("tool capture");
        EncodedExecutable::capture_at_with_cache(encoder.clone(), &cache)
            .await
            .expect("encoder capture");
    }
    assert_eq!(
        cache.hashes(),
        1 + 2 * EXECUTABLE_CAPTURE_SLOTS as u64,
        "the encoder is hashed once; each other tool once"
    );
    // What goes is the least recently used, not anything but the first
    // capture: the cache holds the newest other tools and the encoder last.
    let tools = 2 * EXECUTABLE_CAPTURE_SLOTS;
    let mut kept: Vec<_> = (tools + 1 - EXECUTABLE_CAPTURE_SLOTS..tools)
        .map(|tool| base.path().join(format!("tool-{tool}")))
        .collect();
    kept.push(encoder);
    assert_eq!(
        cache.paths(),
        kept,
        "the least recently used tools were evicted"
    );
}

/// A capture hashing one tool does not hold up a cached capture of another.
/// The encoder capture runs inside a viewer's create budget, so with one lock
/// across every hash it queued behind whatever unrelated tool was hashing.
/// Here the slow hash is a FIFO, whose open blocks until a writer arrives.
/// The runtime is current-thread on purpose: `yield_now` then runs the slow
/// capture up to its first await, holding whatever lock it takes, before the
/// cached capture starts. On several workers the old global lock could be
/// taken second and the test would pass against the design it guards.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn a_slow_capture_does_not_delay_a_cached_capture_of_another_tool() {
    use std::{
        ffi::CString,
        os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
        time::Duration,
    };

    let base = crate::test_tempdir().expect("tool capture cache");
    let encoder = base.path().join("encoder");
    std::fs::write(&encoder, b"encoder").expect("encoder bytes");
    let slow = base.path().join("slow-tool");
    let name = CString::new(slow.as_os_str().as_bytes()).expect("fifo name");
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let cache = std::sync::Arc::new(ExecutableCaptureCache::default());
    EncodedExecutable::capture_at_with_cache(encoder.clone(), &cache)
        .await
        .expect("encoder capture");

    let hashing = tokio::spawn({
        let cache = cache.clone();
        let slow = slow.clone();
        async move {
            // Its result does not matter: only that it is in progress.
            let _ = EncodedExecutable::capture_at_with_cache(slow, &cache).await;
        }
    });
    // Let the slow capture take its locks and block opening the FIFO.
    tokio::task::yield_now().await;
    let cached = tokio::time::timeout(
        Duration::from_secs(5),
        EncodedExecutable::capture_at_with_cache(encoder.clone(), &cache),
    )
    .await;
    let hashes = cache.hashes();

    // Release the slow capture before asserting, so a failure does not
    // leave a blocking-pool thread parked on the FIFO. A non-blocking writer
    // open fails with ENXIO until the reader is waiting, so this retries
    // under a deadline instead of hanging if the reader never comes.
    let released = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&slow)
            {
                Ok(writer) => break drop(writer),
                Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("open fifo writer: {error}"),
            }
        }
    })
    .await;
    released.expect("the slow capture reached the FIFO");
    tokio::time::timeout(Duration::from_secs(30), hashing)
        .await
        .expect("slow capture finishes once released")
        .expect("slow capture task");

    let cached = cached
        .expect("the cached encoder capture waited on another tool's hash")
        .expect("encoder capture");
    assert_eq!(cached.path, encoder);
    assert_eq!(hashes, 1, "the encoder was not hashed again");
}

#[tokio::test]
async fn encoded_executable_capture_shares_hash_and_rechecks_replacement() {
    let base = crate::test_tempdir().expect("encoder capture cache");
    let path = base.path().join("encoder");
    tokio::fs::write(&path, b"encoder-a")
        .await
        .expect("encoder");
    let modified = std::fs::metadata(&path)
        .expect("encoder metadata")
        .modified()
        .expect("encoder mtime");
    let cache = ExecutableCaptureCache::default();
    let (first, second) = tokio::join!(
        EncodedExecutable::capture_at_with_cache(path.clone(), &cache),
        EncodedExecutable::capture_at_with_cache(path.clone(), &cache),
    );
    let first = first.expect("first capture");
    assert_eq!(first.digest, second.expect("concurrent capture").digest);
    assert_eq!(cache.hashes(), 1, "one actual hash for concurrent recipes");
    let replacement = base.path().join("replacement");
    std::fs::write(&replacement, b"encoder-b").expect("replacement bytes");
    std::fs::File::options()
        .write(true)
        .open(&replacement)
        .expect("replacement handle")
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .expect("preserve mtime");
    std::fs::rename(replacement, &path).expect("replace encoder");
    let changed = EncodedExecutable::capture_at_with_cache(path.clone(), &cache)
        .await
        .expect("replacement capture");
    assert_ne!(
        first.digest, changed.digest,
        "same size and mtime do not reuse old bytes"
    );
    assert_eq!(cache.hashes(), 2);
    tokio::fs::remove_file(&path).await.expect("remove encoder");
    assert!(
        EncodedExecutable::capture_at_with_cache(path, &cache)
            .await
            .is_err(),
        "a missing encoder cannot reuse its cached attestation"
    );
}

#[tokio::test]
async fn encoded_executable_refuses_same_size_mtime_replacement() {
    let base = crate::test_tempdir().expect("engine identity");
    let path = base.path().join("encoder");
    tokio::fs::write(&path, b"encoder-a")
        .await
        .expect("first engine");
    let modified = std::fs::metadata(&path)
        .expect("metadata")
        .modified()
        .expect("mtime");
    let engine = EncodedExecutable::capture_at(path.clone())
        .await
        .expect("capture engine");
    // Exactly the composition `recipe_engine_is_current` uses: the
    // executable is attested inside the engine's blocking batch.
    let closure = EncodedEngine::capture_test_objects(&[], "process-a")
        .await
        .expect("engine closure");
    assert!(closure.is_current_with_executable(&engine).await);
    let replacement = base.path().join("replacement");
    tokio::fs::write(&replacement, b"encoder-b")
        .await
        .expect("new engine");
    std::fs::File::options()
        .write(true)
        .open(&replacement)
        .expect("replacement handle")
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .expect("preserve mtime");
    std::fs::rename(replacement, &path).expect("atomic engine replacement");
    assert!(!closure.is_current_with_executable(&engine).await);
    assert_ne!(
        engine.digest,
        EncodedExecutable::capture_at(path)
            .await
            .expect("new capture")
            .digest
    );
}

#[tokio::test]
async fn encoded_engine_refuses_dependency_replacement_and_isolates_processes() {
    let base = crate::test_tempdir().expect("engine closure");
    let dependency = base.path().join("libcodec");
    tokio::fs::write(&dependency, b"codec-a")
        .await
        .expect("dependency");
    let first = EncodedEngine::capture_test_objects(std::slice::from_ref(&dependency), "process-a")
        .await
        .expect("first engine");
    let other_process =
        EncodedEngine::capture_test_objects(std::slice::from_ref(&dependency), "process-b")
            .await
            .expect("other process");
    assert_ne!(first.digest, other_process.digest);
    assert!(first.is_current().await);

    let replacement = base.path().join("replacement");
    tokio::fs::write(&replacement, b"codec-b")
        .await
        .expect("replacement dependency");
    std::fs::rename(replacement, dependency).expect("replace dependency");
    assert!(!first.is_current().await);
}

#[tokio::test]
async fn a_touched_engine_object_is_not_current_after_the_move() {
    let base = crate::test_tempdir().expect("engine closure");
    let first = base.path().join("libcodec-a");
    let second = base.path().join("libcodec-b");
    tokio::fs::write(&first, b"codec-a").await.expect("first");
    tokio::fs::write(&second, b"codec-b").await.expect("second");
    let engine = EncodedEngine::capture_test_objects(&[first.clone(), second], "process-a")
        .await
        .expect("engine");
    assert!(engine.is_current().await);

    std::fs::File::options()
        .write(true)
        .open(first)
        .expect("open first")
        .set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
        )
        .expect("touch first");
    assert!(!engine.is_current().await);
}

#[test]
fn a_current_engine_is_current_on_the_blocking_pool() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .max_blocking_threads(1)
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let base = crate::test_tempdir().expect("engine closure");
        let dependency = base.path().join("libcodec");
        tokio::fs::write(&dependency, b"codec")
            .await
            .expect("dependency");
        let engine =
            EncodedEngine::capture_test_objects(std::slice::from_ref(&dependency), "process-a")
                .await
                .expect("engine");

        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            started_tx.send(()).expect("announce blocking task");
            release_rx.recv().expect("release blocking task");
        });
        started_rx.recv().expect("blocking task started");
        let check = tokio::spawn(async move { engine.is_current().await });
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(
            !check.is_finished(),
            "the currentness check must queue behind the occupied blocking pool"
        );
        release_tx.send(()).expect("release blocker");
        blocker.await.expect("blocking task");
        assert!(tokio::time::timeout(Duration::from_secs(1), check)
            .await
            .expect("currentness deadline")
            .expect("currentness task"));
    });
}

/// A stale encoder executable must not be detectable without the
/// blocking pool. While the pool is occupied the whole attestation —
/// executable included — has to queue; an inline `std::fs::metadata` on
/// the executable would answer `false` from the runtime thread and the
/// check would finish immediately.
#[test]
fn a_stale_executable_is_detected_on_the_blocking_pool() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .max_blocking_threads(1)
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let base = crate::test_tempdir().expect("engine identity");
        let path = base.path().join("encoder");
        tokio::fs::write(&path, b"encoder-a")
            .await
            .expect("first engine");
        let executable = EncodedExecutable::capture_at(path.clone())
            .await
            .expect("capture engine");
        let closure = EncodedEngine::capture_test_objects(&[], "process-a")
            .await
            .expect("engine closure");
        tokio::fs::write(&path, b"encoder-b-longer")
            .await
            .expect("replace engine");

        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            started_tx.send(()).expect("announce blocking task");
            release_rx.recv().expect("release blocking task");
        });
        started_rx.recv().expect("blocking task started");
        let check =
            tokio::spawn(async move { closure.is_current_with_executable(&executable).await });
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(
            !check.is_finished(),
            "the executable must be attested on the blocking pool, not inline on a runtime worker"
        );
        release_tx.send(()).expect("release blocker");
        blocker.await.expect("blocking task");
        assert!(
            !tokio::time::timeout(Duration::from_secs(1), check)
                .await
                .expect("currentness deadline")
                .expect("currentness task"),
            "a replaced executable must withdraw the recipe"
        );
    });
}

/// One attestation charges each series once, and a burn recipe's media
/// dependency closure is charged under `media` even though the recipe is
/// a font one. Observing per internal batch made the burn path emit three
/// `font,stat` observations per check and none under `media`.
#[tokio::test]
async fn one_attestation_charges_each_series_once_by_what_it_stats() {
    let base = crate::test_tempdir().expect("engine closure");
    let dependency = base.path().join("libcodec");
    let font = base.path().join("font-a");
    tokio::fs::write(&dependency, b"codec")
        .await
        .expect("dependency");
    tokio::fs::write(&font, b"font").await.expect("font");

    let media = EncodedEngine::capture_test_objects(std::slice::from_ref(&dependency), "p")
        .await
        .expect("media engine");
    assert_eq!(
        media.is_current_charged(None).await.1.charged(),
        vec![("media", "stat", 1)],
        "a non-burn check stats the dependency closure and nothing else"
    );

    // The burn half — one `font,stat` observation and no `font,spawn`
    // per check — needs a real frozen environment and is pinned by
    // `fontenv::tests::a_new_system_font_does_not_withdraw_a_frozen_recipe`.
    let _ = font;
}

#[tokio::test]
async fn font_object_versions_are_computed_in_one_blocking_task() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let base = crate::test_tempdir().expect("font closure");
    let paths = [base.path().join("font-a"), base.path().join("font-b")];
    for path in &paths {
        tokio::fs::write(path, b"font").await.expect("font object");
    }
    let tasks = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&tasks);
    let (versions, _elapsed) =
        font_object_versions_observed(paths.into_iter().collect(), move || {
            observed.fetch_add(1, Ordering::Relaxed);
        })
        .await;
    assert!(versions.errors.is_empty(), "{:?}", versions.errors);
    assert_eq!(versions.objects.len(), 2);
    assert_eq!(tasks.load(Ordering::Relaxed), 1);
}

#[test]
fn engine_attestation_metrics_render_all_four_series() {
    let rendered = engine_attestation_prometheus();
    assert!(rendered.contains("# TYPE plurx_engine_attestation_seconds histogram"));
    for kind in ["media", "font"] {
        for phase in ["spawn", "stat"] {
            assert!(rendered.contains(&format!(
                "plurx_engine_attestation_seconds_count{{kind=\"{kind}\",phase=\"{phase}\"}}"
            )));
        }
    }
}

#[test]
fn font_inventory_keeps_a_load_tolerant_probe_budget() {
    assert!(FONT_ENGINE_PROBE_TIMEOUT >= Duration::from_secs(30));
    assert!(FONT_ENGINE_PROBE_TIMEOUT > ENGINE_PROBE_TIMEOUT);
}

#[test]
fn font_identity_ignores_inactive_configuration_inventory() {
    fn identity(configuration: &[u8]) -> Vec<u8> {
        let mut digest = Sha256::new();
        hash_active_font_configuration(&mut digest, configuration);
        digest.finalize().to_vec()
    }
    let consumed = b"+ /fonts/conf.d/10-hinting.conf: Hinting\n+ /fonts/fonts.conf: Root\n";
    let with_available = b"- /build/conf.avail/00-unused.conf: Unused\n+ /fonts/conf.d/10-hinting.conf: Hinting\n- /other/99-unused.conf: Other\n+ /fonts/fonts.conf: Root\n";
    assert_eq!(identity(consumed), identity(with_available));
    assert_ne!(
        identity(consumed),
        identity(b"+ /fonts/conf.d/11-hinting.conf: Hinting\n+ /fonts/fonts.conf: Root\n")
    );
    assert_ne!(
        identity(consumed),
        identity(b"+ /fonts/fonts.conf: Root\n+ /fonts/conf.d/10-hinting.conf: Hinting\n")
    );
}

#[tokio::test]
async fn text_renderer_attests_active_font_rules_and_files() {
    plurx_core::testfixtures::require_ffmpeg();
    let runtime_cache = crate::test_tempdir().expect("runtime cache");
    let engine = EncodedEngine::capture(Some(runtime_cache.path()))
        .await
        .expect("text renderer attestation");
    assert!(engine.is_current().await);
}

#[cfg(unix)]
#[tokio::test]
async fn completed_mp4_probe_retains_private_named_file_until_probe_finishes() {
    let directory = crate::test_tempdir().expect("private completed output");
    let bytes = include_bytes!("../../../plurx-core/tests/fixtures/dv-runtime/authored.mp4");
    let held = stage_completed_probe_file(bytes, directory.path()).expect("stage completed MP4");
    let path = held.path().to_owned();
    assert!(path.exists());
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        held.as_file()
            .metadata()
            .expect("private file")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let document = held_source_probe_json(
        held.as_file(),
        crate::process_control::ChildWork::realtime("test completed output probe"),
    )
    .await
    .expect("actual held completed MP4 probe");
    let document: serde_json::Value = serde_json::from_str(&document).expect("probe JSON");
    let streams = document["streams"].as_array().expect("probed streams");
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0]["codec_name"], "hevc");
    assert_eq!(streams[0]["profile"], "Main 10");
    assert_eq!(streams[0]["width"], 64);
    assert_eq!(streams[0]["height"], 64);
    drop(held);
    assert!(
        !path.exists(),
        "private completed bytes are automatically removed"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn legacy_scan_without_chapters_matches_the_real_held_source_probe() {
    plurx_core::testfixtures::require_ffmpeg();
    let directory = crate::test_tempdir().expect("source fixture");
    let path = directory.path().join("no-chapters.wav");
    // One second of mono 8 kHz PCM, with no chapter metadata.
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&16036u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.resize(16044, 0);
    std::fs::write(&path, wav).expect("write source");
    let metadata = directory.path().join("chapters.txt");
    std::fs::write(
        &metadata,
        ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1000\ntitle=Chapter one\n",
    )
    .expect("chapter metadata");
    let chaptered = directory.path().join("with-chapters.mka");
    let mut muxer = tokio::process::Command::new(ffmpeg_bin());
    muxer
        .args(["-v", "error", "-i"])
        .arg(&path)
        .arg("-i")
        .arg(&metadata)
        .args(["-map_metadata", "1", "-c", "copy"])
        .arg(&chaptered);
    bounded_command_output(muxer)
        .await
        .expect("chapter fixture");
    for (path, chapter_count) in [(&path, 0), (&chaptered, 1)] {
        let mut scanner = tokio::process::Command::new(ffprobe_bin());
        scanner
            .args([
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
            ])
            .arg(path);
        let scanned = bounded_command_output(scanner)
            .await
            .expect("legacy scanner probe");
        let scanned = String::from_utf8(scanned.stdout).expect("probe JSON");
        let stored: serde_json::Value = serde_json::from_str(&scanned).expect("stored probe");
        assert!(stored.get("chapters").is_none());
        let source = std::fs::File::open(path).expect("hold source");
        let held = held_source_probe_json(
            &source,
            crate::process_control::ChildWork::background("test fixture probe"),
        )
        .await
        .expect("descriptor-bound probe");
        let current: serde_json::Value = serde_json::from_str(&held).expect("held probe");
        assert_eq!(
            current["chapters"].as_array().expect("chapter array").len(),
            chapter_count
        );
        assert!(probes_describe_same_input(&scanned, &held).expect("legacy source accepted"));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn cooperative_sample_cancellation_reaps_before_returning_capacity() {
    for pipe in [false, true] {
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", "exec sleep 60"]);
        let work = crate::process_control::ChildWork::background("sample cancellation regression");
        let mut owner = if pipe {
            BoundedDiagnosticChild::spawn_piped_output(&mut command, work)
        } else {
            BoundedDiagnosticChild::spawn(&mut command, work)
        }
        .expect("fixture succeeds");
        let (sent, mut received) = tokio::sync::oneshot::channel();
        owner.reaped = Some(sent);
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        let directory = tempfile::tempdir().expect("fixture succeeds");
        if pipe {
            assert!(owner
                .output_to_bounded_file_cancellable(&directory.path().join("sample"), 1024, &cancel)
                .await
                .is_err());
        } else {
            assert!(!owner
                .output_cancellable(&cancel)
                .await
                .expect("fixture succeeds")
                .0
                .success());
        }
        assert!(
            received.try_recv().is_ok(),
            "caller capacity is held until child has reaped"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn bounded_extraction_drains_noisy_child_and_reaps_nonzero_exit() {
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args([
            "-c",
            "i=0; while [ $i -lt 4096 ]; do printf '0123456789abcdef0123456789abcdef' >&2; i=$((i + 1)); done; printf 'terminal extractor error' >&2; printf 'discarded stdout'; exit 7",
        ]);
    let mut owner = BoundedDiagnosticChild::spawn(
        &mut command,
        crate::process_control::ChildWork::background("test"),
    )
    .expect("noisy child");
    let (reaped_tx, reaped_rx) = tokio::sync::oneshot::channel();
    owner.reaped = Some(reaped_tx);
    let (status, tail) = tokio::time::timeout(Duration::from_secs(5), owner.output())
        .await
        .expect("fully drain without a stderr pipe deadlock")
        .expect("wait for noisy child");
    assert_eq!(status.code(), Some(7));
    assert_eq!(tail.len(), 8 * 1024);
    assert!(tail.ends_with("terminal extractor error"));
    reaped_rx.await.expect("nonzero exit still reaped");
}

#[cfg(unix)]
#[tokio::test]
async fn bounded_output_kills_and_reaps_at_the_physical_disk_cap() {
    let base = crate::test_tempdir().expect("bounded output");
    let output = base.path().join("sidecar");
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args([
        "-c",
        "while :; do printf '0123456789abcdef'; printf 'extracting' >&2; done",
    ]);
    let mut owner = BoundedDiagnosticChild::spawn_piped_output(
        &mut command,
        crate::process_control::ChildWork::background("test"),
    )
    .expect("piped child");
    let (reaped_tx, reaped_rx) = tokio::sync::oneshot::channel();
    owner.reaped = Some(reaped_tx);
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        owner.output_to_bounded_file(&output, 4_096),
    )
    .await
    .expect("cap must stop the child")
    .expect_err("oversized output");
    assert!(error.to_string().contains("disk bound"), "{error}");
    assert_eq!(
        std::fs::metadata(output).expect("bounded file").len(),
        4_096
    );
    reaped_rx.await.expect("oversized child reaped");
}

#[cfg(unix)]
#[tokio::test]
async fn bounded_output_reaps_the_child_when_the_destination_cannot_be_created() {
    let base = crate::test_tempdir().expect("bounded output");
    let output = base.path().join("existing-sidecar");
    tokio::fs::write(&output, b"owned by another extractor")
        .await
        .expect("pre-existing sidecar");
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args([
        "-c",
        "while :; do printf 'blocked stdout'; printf 'extracting' >&2; done",
    ]);
    let mut owner = BoundedDiagnosticChild::spawn_piped_output(
        &mut command,
        crate::process_control::ChildWork::background("test"),
    )
    .expect("piped child");
    let (reaped_tx, reaped_rx) = tokio::sync::oneshot::channel();
    owner.reaped = Some(reaped_tx);
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        owner.output_to_bounded_file(&output, 4_096),
    )
    .await
    .expect("destination error must stop the child")
    .expect_err("create_new refuses a pre-existing sidecar");
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    reaped_rx.await.expect("failed output child reaped");
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_bounded_extraction_transfers_exact_child_to_reaper() {
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args(["-c", "while :; do printf 'waiting extractor' >&2; done"]);
    let mut owner = BoundedDiagnosticChild::spawn(
        &mut command,
        crate::process_control::ChildWork::background("test"),
    )
    .expect("noisy pending child");
    let pid = owner
        .child
        .as_ref()
        .expect("owned child")
        .id()
        .expect("PID");
    let (reaped_tx, reaped_rx) = tokio::sync::oneshot::channel();
    owner.reaped = Some(reaped_tx);
    let output = tokio::spawn(owner.output());
    tokio::task::yield_now().await;
    output.abort();
    let _ = output.await;
    tokio::time::timeout(Duration::from_secs(5), reaped_rx)
        .await
        .expect("cancellation reaper settles")
        .expect("successful exact child wait");
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
}

#[test]
fn executable_resolution_skips_unusable_path_matches_and_refuses_explicit_directories() {
    let root = crate::test_tempdir().expect("resolver fixture");
    let first = root.path().join("first");
    let second = root.path().join("second");
    std::fs::create_dir(&first).expect("first search directory");
    std::fs::create_dir(&second).expect("second search directory");
    let search = std::env::join_paths([&first, &second]).expect("fixture search path");
    let lookup = |name| resolve_executable_in_path(name, Some(&search));
    let filename = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
    let blocked = first.join(&filename);
    let runnable = second.join(&filename);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&blocked, b"not executable").expect("shadow file");
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o600)).expect("mode");
        crate::write_test_executable(&runnable, "#!/bin/sh\nexit 0\n", 0o700);
    }
    #[cfg(windows)]
    {
        std::fs::create_dir(&blocked).expect("directory shadowing tool");
        let shell = std::env::var_os("COMSPEC").expect("Windows command processor");
        std::fs::copy(shell, &runnable).expect("runnable tool");
    }
    assert_eq!(
        lookup("ffmpeg"),
        Some(runnable.canonicalize().expect("canonical tool"))
    );
    assert!(lookup(blocked.to_str().expect("fixture path")).is_none());
    assert!(lookup(first.to_str().expect("fixture path")).is_none());
}

#[test]
fn package_siblings_supply_defaults_without_overriding_operator_paths() {
    let package = crate::test_tempdir().expect("package");
    #[cfg(windows)]
    let name = "ffprobe.exe";
    #[cfg(not(windows))]
    let name = "ffprobe";
    let binary = package.path().join(name);
    std::fs::write(&binary, b"packaged probe").expect("package artifact");
    let bundled = plurx_core::process::resolve_media_tool(None, "ffprobe", Some(package.path()));
    assert_eq!(bundled, binary.to_string_lossy());
    assert_eq!(
        resolve_bin(Some("/operator/ffprobe".into()), &bundled),
        "/operator/ffprobe"
    );
    assert_eq!(resolve_bin(None, &bundled), bundled);
    assert_eq!(
        plurx_core::process::resolve_media_tool(None, "ffmpeg", Some(package.path())),
        "ffmpeg"
    );
}

/// A build that could not be asked must be classified exactly like one
/// that answered "no". Reporting the capability on a failed probe would
/// send every DV remux at a bitstream filter that is not there.
#[test]
fn an_unprobeable_ffmpeg_has_no_dovi_filter() {
    assert!(dovi_from_probe(Ok("  dovi_rpu\n".to_owned())));
    assert!(!dovi_from_probe(Ok("  hevc_metadata\n".to_owned())));
    assert!(!dovi_from_probe(Err(
        "No such file or directory (os error 2)".to_owned()
    )));
    // Truncated output — the spawn succeeded but the listing was cut off
    // mid-name. Half a filter name is not a filter.
    assert!(!dovi_from_probe(Ok(
        "Bitstream filters:\n  dovi_r".to_owned()
    )));
}

/// Same rule for pacing: an ffmpeg that could not be probed gets the
/// pre-5.1 answer, because passing `-readrate` to a build without it is a
/// hard exit rather than a warning.
#[test]
fn an_unprobeable_ffmpeg_gets_the_conservative_pacing_answer() {
    let modern = pacing_from_probe(Ok("  -readrate x\n  -readrate_initial_burst y\n".to_owned()));
    assert!(modern.readrate && modern.initial_burst);

    let failed = pacing_from_probe(Err("Permission denied (os error 13)".to_owned()));
    assert!(!failed.readrate, "a failed probe must not claim -readrate");
    assert!(!failed.initial_burst);
    // And the conservative answer must survive into the flags: nothing is
    // emitted for a transcode, `-re` for the copy path.
    assert!(failed.resolve(2.0, 90.0, false).args().is_empty());
}

/// The 5.1–6.0 middle build, classified through the probe rather than the
/// parser: it keeps `-readrate` and loses only the burst clause. Worth
/// pinning separately because this is the build where the publish gate
/// fills at the paced rate — the flags must still carry the rate, since
/// degrading the whole thing to `-re` would unpace every session on it.
#[test]
fn a_build_with_readrate_but_no_burst_keeps_its_rate() {
    let caps = pacing_from_probe(Ok(
        "  -readrate speed     read input at specified rate\n".to_owned()
    ));
    assert!(caps.readrate, "5.1+ declares -readrate");
    assert!(!caps.initial_burst, "the burst clause arrives in 6.1");
    assert_eq!(
        caps.resolve(2.0, 90.0, true).args(),
        vec!["-readrate", "2.00"],
        "the rate survives; only the burst is dropped"
    );
}

#[test]
fn replacing_an_attested_engine_object_withdraws_the_identity() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("ffmpeg");
    let replacement = directory.path().join("replacement");
    std::fs::write(&path, b"engine-a").expect("write original");
    std::fs::write(&replacement, b"engine-b").expect("write replacement");
    let expected = engine_path_version(&path).expect("object version");
    let objects = vec![(path.clone(), expected)];
    assert!(engine_objects_are_current(&objects));
    std::fs::remove_file(&path).expect("unlink original");
    std::fs::rename(replacement, &path).expect("install replacement");
    assert!(!engine_objects_are_current(&objects));
}

#[tokio::test]
async fn process_fragment_engine_baseline_detects_an_actual_object_change() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("libavcodec");
    let replacement = directory.path().join("replacement");
    std::fs::write(&path, b"engine-baseline-a").expect("write baseline");
    std::fs::write(&replacement, b"engine-baseline-b").expect("write replacement");
    let expected = engine_path_version(&path).expect("object version");
    let baseline = FragmentIndexEngine {
        digest: "process-baseline".to_owned(),
        objects: vec![(path.clone(), expected)].into(),
        usable: true,
    };

    assert!(fragment_index_engine_snapshot_is_current(&baseline).await);
    std::fs::remove_file(&path).expect("unlink original");
    std::fs::rename(replacement, &path).expect("install replacement");
    assert!(!fragment_index_engine_snapshot_is_current(&baseline).await);
}

/// The pacing answer comes from `ffmpeg -h full`, and that listing has been
/// over a megabyte on every build since 6.1 (measured: 1,005,926 bytes on
/// 4.4.2, 1,165,847 on 6.1.1, more on 8.x). Read the size class that broke
/// through the real subprocess path, not through a hand-made string: with
/// the old 1 MiB bound this returns Err, `pacing_from_probe` maps Err to
/// the conservative answer, and every remux stream runs unpaced while HLS
/// falls back to realtime pacing — with nothing in the logs but "could not
/// probe ffmpeg".
#[tokio::test]
async fn a_help_listing_larger_than_a_megabyte_survives_the_probe_bound() {
    let mut command = tokio::process::Command::new("sh");
    command.arg("-c").arg(
        "yes '  -pad <int>  ..FV....... filler line standing in for a real option' \
             | head -n 70000; \
             printf '  -readrate speed\\n  -readrate_initial_burst seconds\\n'",
    );
    let out = bounded_command_output(command)
        .await
        .expect("a help listing of the real size must not trip the bound");
    assert!(
        out.stdout.len() as u64 > 1024 * 1024,
        "the fixture has to be the size class that broke: {} bytes",
        out.stdout.len()
    );

    let caps = pacing_from_probe(Ok(merged_output(&out.stdout, &out.stderr)));
    assert!(
        caps.readrate,
        "the declaration is in the listing; only our own bound could hide it"
    );
    assert!(caps.initial_burst);
}

/// The bound still bites — it is a runaway guard, and raising it must not
/// have quietly turned it off. One byte over is refused, and the refusal
/// says what it refused against.
#[tokio::test]
async fn output_past_the_bound_is_still_refused_and_names_the_bound() {
    let over = tokio::io::repeat(b'x').take(ENGINE_PROBE_MAX_BYTES + 1);
    let error = read_bounded(over)
        .await
        .expect_err("one byte past the bound is refused");
    assert!(
        error.contains(&ENGINE_PROBE_MAX_BYTES.to_string()),
        "the error must name the bound it hit: {error}"
    );

    let exact = read_bounded(tokio::io::repeat(b'x').take(ENGINE_PROBE_MAX_BYTES))
        .await
        .expect("the bound itself is fine");
    assert_eq!(exact.len() as u64, ENGINE_PROBE_MAX_BYTES);
}

/// A bounded command's reader keeps no read buffer in its future. Every
/// bounded ffmpeg command joins two of them, and that future is nested in
/// its callers' (the preparation lane's among them): a 64 KiB chunk array
/// held across the read overflowed an 8 MiB debug worker stack.
#[test]
fn a_bounded_reader_future_holds_no_read_buffer() {
    let delivered = std::sync::atomic::AtomicU64::new(0);
    let reader = read_bounded_counting(tokio::io::empty(), 16, "probe", &delivered);
    let size = std::mem::size_of_val(&reader);
    assert!(size < 4 * 1024, "the bounded reader future is {size} bytes");
}

/// A source scan paused for playback delivers nothing, and that is not a
/// stalled disk: only time the owner let the read run counts toward its
/// stall time and its ceiling. Once running again, a silent read still
/// starves at its stall time, and a delivering one runs to its ceiling.
#[tokio::test(start_paused = true)]
async fn a_pause_for_playback_is_not_a_stalled_read() {
    use plurx_core::process::bounded::{pausable, SourcePauseController};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;
    const STALL: Duration = Duration::from_secs(120);
    const CEILING: Duration = Duration::from_secs(600);

    // Silent: 100 s running, a 10-minute pause, then the stall time's last
    // 20 s (and up to one check) running again.
    let owner = SourcePauseController::new(Duration::from_secs(3600));
    let nothing = AtomicU64::new(0);
    pausable(owner.clone(), async {
        let quiet = quiet_while_running(STALL, Some(CEILING), &nothing);
        tokio::pin!(quiet);
        tokio::select! {
            stop = &mut quiet => panic!("stopped while running quietly under its stall time: {stop:?}"),
            () = tokio::time::sleep(Duration::from_secs(100)) => {}
        }
        let pause = owner.request_pause();
        tokio::select! {
            stop = &mut quiet => panic!("a pause read as {stop:?}"),
            () = tokio::time::sleep(Duration::from_secs(600)) => {}
        }
        assert!(owner.resume(pause));
        let stop = tokio::time::timeout(STALL, &mut quiet)
            .await
            .expect("a silent running read starves at its stall time");
        assert_eq!(stop, Quiet::Stalled);
    })
    .await;

    // Delivering: the ceiling is running time too.
    let owner = SourcePauseController::new(Duration::from_secs(3600));
    let delivered = AtomicU64::new(0);
    pausable(owner.clone(), async {
        let quiet = quiet_while_running(STALL, Some(CEILING), &delivered);
        tokio::pin!(quiet);
        let started = tokio::time::Instant::now();
        // One pause, from 300 s to 1500 s; output every 10 s otherwise.
        let mut pause = None;
        let mut paused_once = false;
        let stop = loop {
            tokio::select! {
                stop = &mut quiet => break stop,
                () = tokio::time::sleep(Duration::from_secs(10)) => {}
            }
            let at = started.elapsed();
            assert!(at < Duration::from_secs(3600), "never reached its ceiling");
            match pause {
                None if !paused_once && at >= Duration::from_secs(300) => {
                    pause = Some(owner.request_pause());
                    paused_once = true;
                    continue;
                }
                Some(revision) if at >= Duration::from_secs(1500) => {
                    assert!(owner.resume(revision));
                    pause = None;
                }
                Some(_) => continue,
                None => {}
            }
            delivered.fetch_add(1, Ordering::Relaxed);
        };
        assert_eq!(stop, Quiet::Ceiling);
        // 600 s running plus the 1200 s pause, within a check of it.
        let ran = started.elapsed();
        assert!(
            ran >= Duration::from_secs(1800) && ran <= Duration::from_secs(1800) + STALL,
            "ran {ran:?}"
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "nightly runner capability contract"]
async fn nightly_runner_has_ffmpeg_readrate() {
    let caps = pacing_caps().await;
    eprintln!(
        "nightly ffmpeg capability: binary={} readrate={} initial_burst={}",
        ffmpeg_bin(),
        caps.readrate,
        caps.initial_burst,
    );
    assert!(
        caps.readrate,
        "nightly arbitration coverage requires ffmpeg 5.1+ (-readrate)"
    );
}
#[cfg(target_os = "linux")]
#[tokio::test]
async fn finite_software_engine_identity_is_same_boot_and_tracks_held_reporter() {
    use super::*;

    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    std::fs::create_dir_all(&target).expect("repo-local fixture root");
    let directory = tempfile::Builder::new()
        .prefix("finite-engine-identity-")
        .tempdir_in(&target)
        .expect("repo-local fixture");
    let media = directory.path().join("media-image");
    let reporter = directory.path().join("clock-reporter");
    std::fs::write(&media, b"same attested media image").expect("media image");
    std::fs::write(&reporter, b"reporter version one").expect("reporter image");

    let first = EncodedEngine::capture_test_objects(std::slice::from_ref(&media), "process one")
        .await
        .expect("first engine");
    let second = EncodedEngine::capture_test_objects(&[media], "process two")
        .await
        .expect("second engine");
    assert_ne!(
        first.digest, second.digest,
        "legacy key remains process-local"
    );
    assert_eq!(
        first.stable_software_digest().expect("Linux boot identity"),
        second
            .stable_software_digest()
            .expect("Linux boot identity"),
        "same attested engine must retain the finite key across processes"
    );

    let original_reporter = EncodedExecutable::capture_at(reporter.clone())
        .await
        .expect("original reporter");
    let mut original = first.clone();
    original
        .bind_clock_reporter(&original_reporter)
        .await
        .expect("bind original reporter");
    assert_ne!(
        original.stable_software_digest(),
        first.stable_software_digest()
    );
    std::fs::write(&reporter, b"reporter version two").expect("changed reporter image");
    assert!(
        !original.is_current().await,
        "the old native fence is stale"
    );
    let changed_reporter = EncodedExecutable::capture_at(reporter)
        .await
        .expect("new reporter");
    let mut changed = second;
    changed
        .bind_clock_reporter(&changed_reporter)
        .await
        .expect("bind new reporter");
    assert_ne!(
        original.stable_software_digest(),
        changed.stable_software_digest(),
        "a changed attested reporter cannot reuse finite bytes"
    );
}

/// A failed VA-API Main10 decode probe (a device still settling at boot) is
/// not remembered forever: it is retried on later need after a bounded
/// backoff. The probe decodes a shipped clip, so it needs no encoder.
#[test]
fn a_failed_main10_decode_probe_is_retried_after_a_bounded_backoff() {
    use std::time::Duration;
    assert_eq!(super::main10_probe_backoff(1), Duration::from_secs(30));
    assert_eq!(super::main10_probe_backoff(2), Duration::from_secs(60));
    assert_eq!(super::main10_probe_backoff(5), Duration::from_secs(480));
    assert_eq!(super::main10_probe_backoff(40), Duration::from_secs(3600));
    // Matroska (EBML magic) carrying the two-picture Main10 clip.
    assert!(super::HEVC_MAIN10_PROBE_CLIP.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]));
    assert!(super::HEVC_MAIN10_PROBE_CLIP.len() < 16 * 1024);
}

/// The clip reaches the decoder as a held descriptor, never as a file in the
/// system temporary directory, which the shipped unit makes read-only: there
/// the probe answered "no GPU decode" without running. Decoded in software
/// here, because the claim is about the input and a runner has no GPU.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_main10_probe_clip_needs_no_system_temp_directory() {
    plurx_core::testfixtures::require_ffmpeg();
    if crate::without_system_temp(
        "ffmpeg::tests::the_main10_probe_clip_needs_no_system_temp_directory",
    )
    .is_none()
    {
        return;
    }
    let clip = super::hevc_main10_probe_clip().await.expect("probe clip");
    let mut decode = tokio::process::Command::new(plurx_core::testfixtures::ffmpeg());
    decode.args([
        "-v",
        "error",
        "-xerror",
        "-i",
        "/dev/fd/3",
        "-frames:v",
        "1",
        "-f",
        "null",
        "-",
    ]);
    super::inherit_file_descriptors(&mut decode, &[(&clip, 3)]);
    let status = crate::process_control::status_job_owned(
        &mut decode,
        crate::process_control::ChildWork::background("test"),
    )
    .await
    .expect("decoder ran");
    assert!(status.success(), "{status}");
}

#[tokio::test]
async fn source_capability_diagnostics_redact_quoted_urls_without_mutating_arguments() {
    let nonce = "0123456789abcdef0123456789ABCDEF";
    let url = format!("http://127.0.0.1:43210/{nonce}");
    let diagnostic = format!("Error opening input '{url}': invalid data; retry {url}\n");
    let redacted = drain_diagnostics(diagnostic.as_bytes()).await;
    assert!(!redacted.contains(nonce));
    assert_eq!(redacted,"Error opening input 'http://127.0.0.1:43210/REDACTED': invalid data; retry http://127.0.0.1:43210/REDACTED\n");
    assert_eq!(url, format!("http://127.0.0.1:43210/{nonce}"));
    let truncated = format!("{url}{}", "x".repeat(8150));
    let tail = drain_diagnostics(truncated.as_bytes()).await;
    assert!(tail.len() <= 8 * 1024);
    assert!(
        !tail.contains(nonce),
        "tail truncation cannot expose a nonce after cutting its URL prefix"
    );
    let other =
        "file /media/movie.mkv; http://127.0.0.1:43210/status; https://example.invalid/video";
    assert_eq!(crate::scratch_put::redact(other), other);
    assert_eq!(
        crate::scratch_put::redact(&format!("({url}), ü {url}/part.m4s")),
        "(http://127.0.0.1:43210/REDACTED), ü http://127.0.0.1:43210/REDACTED/part.m4s"
    );
}

/// A metadata probe killed from outside (the host OOM killer, on lab5 on
/// 2026-11-25) reports an interruption, not a refusal of the source: the
/// runner's own deadline and cancellation never reach an exit status.
#[cfg(unix)]
#[tokio::test]
async fn a_metadata_probe_killed_from_outside_is_an_interruption() {
    async fn run(script: &str) -> Result<super::BoundedOutput, super::HeldProbeError> {
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", script]);
        super::metadata_probe_output(
            command,
            std::time::Duration::from_secs(10),
            1024,
            "index metadata probe",
            None,
            crate::process_control::ChildWork::background("test"),
        )
        .await
    }
    assert_eq!(
        run("kill -9 $$").await.err(),
        Some(super::HeldProbeError::Interrupted(
            "index metadata probe exited signal: 9 (SIGKILL)".into()
        ))
    );
    assert!(matches!(
        run("exit 1").await,
        Err(super::HeldProbeError::Failed(_))
    ));
    assert!(run("exit 0").await.is_ok());
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args(["-c", "exec sleep 30"]);
    let timed_out = super::metadata_probe_output(
        command,
        std::time::Duration::from_millis(100),
        1024,
        "index metadata probe",
        None,
        crate::process_control::ChildWork::background("test"),
    )
    .await
    .err();
    assert!(
        matches!(&timed_out, Some(super::HeldProbeError::Timeout(reason))
            if reason.starts_with("index metadata probe timed out after ")),
        "{timed_out:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_dropped_child_keeps_its_spawners_keeper_until_it_is_reaped() {
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    // The keeper records, as it is released, whether its child was already
    // reaped: an unreaped child (even a zombie) still answers signal 0.
    struct Holder {
        pid: std::sync::Arc<AtomicI32>,
        released_after_reap: std::sync::Arc<AtomicBool>,
    }
    impl plurx_core::process::bounded::OriginalWorkKeeper for Holder {
        fn retain_uncertainty(&self, _: plurx_core::process::bounded::OriginalWorkUncertainty) {}
    }
    impl Drop for Holder {
        fn drop(&mut self) {
            let pid = self.pid.load(Ordering::SeqCst);
            // SAFETY: signal 0 only probes whether the pid exists.
            let gone = pid > 0 && unsafe { libc::kill(pid, 0) != 0 };
            self.released_after_reap.store(gone, Ordering::SeqCst);
        }
    }
    let pid = std::sync::Arc::new(AtomicI32::new(0));
    let released_after_reap = std::sync::Arc::new(AtomicBool::new(false));
    let keeper: std::sync::Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper> =
        std::sync::Arc::new(Holder {
            pid: pid.clone(),
            released_after_reap: released_after_reap.clone(),
        });
    let held = std::sync::Arc::downgrade(&keeper);
    plurx_core::process::bounded::with_original_work_keeper(keeper, async move {
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", "exec sleep 30"]);
        let owner = BoundedDiagnosticChild::spawn(
            &mut command,
            crate::process_control::ChildWork::background("test"),
        )
        .expect("child");
        let id = owner
            .child
            .as_ref()
            .and_then(|child| child.id())
            .expect("pid");
        pid.store(i32::try_from(id).expect("pid fits"), Ordering::SeqCst);
        // Abandoned mid-run, as a timed-out or cancelled extraction is.
        drop(owner);
    })
    .await;
    assert!(
        held.upgrade().is_some(),
        "the keeper (an admitted thread) outlives the caller while the child may run"
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        while held.upgrade().is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("released once the child is reaped");
    assert!(
        released_after_reap.load(Ordering::SeqCst),
        "the keeper was released only after its child was reaped"
    );
}

#[cfg(unix)]
#[test]
fn a_child_dropped_off_the_runtime_tells_its_keeper_instead_of_panicking() {
    use plurx_core::process::bounded::OriginalWorkUncertainty;
    struct Recorder(std::sync::Mutex<Vec<OriginalWorkUncertainty>>);
    impl plurx_core::process::bounded::OriginalWorkKeeper for Recorder {
        fn retain_uncertainty(&self, why: OriginalWorkUncertainty) {
            self.0.lock().expect("recorder").push(why);
        }
    }
    let recorder = std::sync::Arc::new(Recorder(std::sync::Mutex::new(Vec::new())));
    let keeper: std::sync::Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper> =
        recorder.clone();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let owner = runtime.block_on(plurx_core::process::bounded::with_original_work_keeper(
        keeper,
        async {
            let mut command = tokio::process::Command::new("/bin/sh");
            command.args(["-c", "exec sleep 30"]);
            BoundedDiagnosticChild::spawn(
                &mut command,
                crate::process_control::ChildWork::background("test"),
            )
            .expect("child")
        },
    ));
    // Dropped on a thread with no runtime entered, as at shutdown.
    drop(owner);
    assert_eq!(
        *recorder.0.lock().expect("recorder"),
        vec![OriginalWorkUncertainty::RuntimeUnavailable]
    );
    drop(runtime);
}

/// One failed startup probe must not decide the device for the process: a
/// failure is asked again after its backoff, and a success is kept.
#[tokio::test]
async fn a_failed_device_proof_is_retried_and_a_success_is_kept() {
    let proof = DeviceProof::new();
    assert!(!proof.prove(true, || async { false }).await);
    // Within the backoff nothing runs.
    assert!(
        !proof
            .prove(true, || async { panic!("probed during its backoff") })
            .await
    );
    proof.state().retry_at = Some(std::time::Instant::now());
    assert!(proof.prove(true, || async { true }).await);
    assert!(
        proof
            .prove(true, || async { panic!("probed a proved device") })
            .await
    );
}

/// A caller that must not wait answers `false` beside a running probe; one
/// that may wait takes that probe's answer instead of running a second.
#[tokio::test]
async fn a_device_proof_runs_one_probe_at_a_time() {
    let proof = DeviceProof::new();
    let release = tokio::sync::Notify::new();
    let first = proof.prove(true, || async {
        release.notified().await;
        true
    });
    let second = async {
        assert!(
            !proof
                .prove(false, || async { panic!("second probe") })
                .await
        );
        release.notify_one();
        proof.prove(true, || async { panic!("second probe") }).await
    };
    assert_eq!(tokio::join!(biased; first, second), (true, true));
}
