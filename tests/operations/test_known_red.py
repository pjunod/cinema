import datetime as dt
import pathlib
import tempfile
import unittest

from tests.operations.test_container_restart_check import check as container_restart_check
from validation.known_red import (
    IgnoredTest,
    KnownRedError,
    ignored_tests,
    load_entries,
    load_opt_in_fixtures,
    validate_opt_in_fixtures,
    validate_entries,
    validate_listed_tests,
)


ROOT = pathlib.Path(__file__).resolve().parents[2]


class KnownRedContractTest(unittest.TestCase):
    def _crate(self, root: pathlib.Path, lib: str) -> pathlib.Path:
        crate = root / "crates/example"
        (crate / "src").mkdir(parents=True)
        (crate / "Cargo.toml").write_text(
            '[package]\nname = "example"\nversion = "0.1.0"\nedition = "2021"\n',
            encoding="utf-8",
        )
        source = crate / "src/lib.rs"
        source.write_text(lib, encoding="utf-8")
        return crate

    @staticmethod
    def _entry(identity: str) -> dict[str, object]:
        return {
            "suite": "rust",
            "test": identity,
            "owner": "ci",
            "reason": "repair pending",
            "expires": dt.date(2026, 10, 1),
        }

    def test_every_checked_in_entry_is_current_and_ignored(self):
        ignored = ignored_tests(ROOT)
        # S-01 adds two reasoned ffmpeg fixture ignores to the P-01 baseline.
        # S-08 adds two more of the same shape: the deinterlace argv fixture
        # matrix and the descriptor-bound idet pass, each of which needs the
        # shipped ffmpeg or ffprobe named in its own ignore reason.
        # L-03 M3 adds two operator-run caption audits: the per-node hardware
        # audit and the broadcast-capture summary, each driven by
        # scripts/live-tv-caption-audit with the hardware or capture its
        # ignore reason names.
        # K-05 M0 adds the operator-run Hiqlite statement capture,
        # k05_capture_hiqlite_statements, which writes the file named by
        # K05_HIQLITE_CAPTURE for the query-plan evidence.
        # K-08 M4 adds the tokenizer regex-backend equivalence check, which
        # needs the pinned model files its ignore reason names.
        # K-08 M5 adds embed_thread_scaling, the inference thread-count
        # measurement behind EMBED_THREADS, which needs the same model files.
        fixtures = load_opt_in_fixtures()
        validate_opt_in_fixtures(fixtures, ignored, load_entries())
        # The module name can survive a crate move. Check that each opt-in
        # command selects the package containing its exact source, too.
        for fixture in fixtures:
            with self.subTest(identity=fixture["test"]):
                package = fixture["test"].split("/")[1]
                command = fixture["command"].split()
                self.assertIn("-p", command)
                self.assertEqual(command[command.index("-p") + 1], package)
        fixture_ids = {fixture["test"] for fixture in fixtures}
        self.assertEqual(fixture_ids, {
            "crates/plurx-core/src/transcode/dv_refit_title_tests.rs::transcode::dv_refit_title::tests::two_real_helper_runs_give_the_same_digest",
            "crates/plurxd-media-core/src/dv_disk/tests.rs::dv_disk::tests::real_fel_fit_is_written_and_read_back",
            "crates/plurxd-media-core/src/fragindex/refit_acceptance_tests.rs::fragindex::refit_acceptance_tests::real_fitted_index_and_seek_publish_stored_curves",
            "crates/plurxd-media/src/playback_cache.rs::playback_cache::tests::actual_playback_cache_inventory_cost",
            "crates/plurxd-media-core/src/decode_facts/tests.rs::decode_facts::tests::packaged_static_ffprobe_uses_supported_bounded_source_read_syscalls",
            "crates/plurxd-media-core/src/transcoder_optimization/comparison.rs::transcoder_optimization::comparison::tests::real_media_production_tools_comparison",
            "crates/plurxd-media/src/pipeprobe.rs::pipeprobe::tests::real_neutral_peak_gate_rejects_old_metal_units",
            "crates/plurxd-media-core/src/subtitle_transcription.rs::subtitle_transcription::tests::managed_real_engine_held_fd_clean_environment_recognizes_fixture",
            "crates/plurxd-http/src/http/shared_receiver_forwarding_fixture.rs::http::shared_receiver_fixture::forwarding_fixture::sharing_receiver_nonowner_signed_http_resource_and_end_require_actual_driver_closure",
            "crates/plurxd-http/src/http/shared_receiver_fixture.rs::http::shared_receiver_fixture::sharing_receiver_real_pinned_source_h1_b_h1_h2_start_resources_and_confirmed_end",
            "crates/plurxd-http/src/http/shared_receiver_fixture.rs::http::shared_receiver_fixture::sharing_receiver_real_pinned_source_encoded_and_native_lanes_through_b",
            "crates/plurxd-http/src/http/shared_receiver_fixture.rs::http::shared_receiver_fixture::sharing_receiver_real_pinned_caption_reuses_session_admission",
            "crates/plurxd-http/src/http/shared_receiver_fixture.rs::http::shared_receiver_fixture::sharing_receiver_real_pinned_abandoned_start_settles_the_source_entry_and_logs_one_stage",
            "crates/plurxd-http/src/http/shared_receiver_fixture.rs::http::shared_receiver_fixture::sharing_receiver_real_pinned_source_not_yet_rejoins_the_same_source_start",
            "crates/plurxd-http/src/http/shared_receiver_fixture.rs::http::shared_receiver_fixture::sharing_receiver_real_pinned_ready_in_retry_gap_is_retired_without_delivery",
            "crates/plurxd-http/src/http/shared_receiver_fixture.rs::http::shared_receiver_fixture::sharing_receiver_real_pinned_source_direct_range_head_through_b",
            "crates/plurxd-http/src/http/shared_receiver_fixture.rs::http::shared_receiver_fixture::sharing_receiver_real_pinned_quality_reopen_preserves_position_and_releases_slot",
            "crates/plurxd-http/src/http/shared_receiver_fixture.rs::http::shared_receiver_fixture::sharing_receiver_real_pinned_prepared_handoff_commit_and_abort",
            "crates/plurxd-http/src/http/tests.rs::http::tests::sharing_pinned_transport_recovers_committed_claim_and_rotation_after_restart",
            "crates/plurxd-http/src/http/sharing_start_decode.rs::http::sharing_start_decode::tests::sharing_start_transport_pinned_source_h1_and_receiver_h1_h2_preserve_raw_envelope",
            "crates/plurxd-http/src/http/shared_library/tests.rs::http::shared_library::tests::sharing_receiver_pinned_decision_http1_http2_revalidates_file_assignment_and_login",
            "crates/plurxd-http/src/http/shared_library/tests.rs::http::shared_library::tests::sharing_receiver_pinned_source_blocked_http1_http2_revalidate_current_scope",
            "crates/plurxd-http/src/http/shared_library/tests.rs::http::shared_library::tests::sharing_continue_and_detail_name_an_episodes_series_from_a_pinned_source",
            "crates/plurxd-http/src/http/shared_library/tests.rs::http::shared_library::tests::sharing_admin_pinned_library_read_bootstraps_empty_matrix_and_fences_connection",
            "crates/plurxd-media-core/src/subtitle_text_translation/engine.rs::subtitle_text_translation::engine::qualification::pinned_publisher_bundle_passes_production_multilingual_self_test",
            "crates/plurxd-http/src/subtitle_translation/installer.rs::subtitle_translation::installer::qualification::pinned_whisper_install_and_verify_qualify_both_speech_tasks",
            "crates/plurxd-http/src/subtitle_translation/installer.rs::subtitle_translation::installer::qualification::pinned_progressive_worker_commits_both_tasks_for_selected_audio_two",
            "crates/plurxd-http/src/subtitle_translation/installer.rs::subtitle_translation::installer::qualification::pinned_progressive_worker_covers_advancing_playback_for_both_tasks",
        })
        # The pinned restart test is Linux-only. Its new module mount must
        # allow absence on other hosts without exempting another source.
        restart_name = (
            "http::tests::sharing_pinned_transport_recovers_committed_claim_and_rotation_after_restart"
        )
        restart, = (test for test in ignored if test.cargo_name == restart_name)
        validate_listed_tests((restart,), ())
        validate_listed_tests((restart,), (restart_name,))
        old_source = "crates/plurxd-http/src/http/mod.rs"
        wrong_source = IgnoredTest(
            f"{old_source}::{restart_name}", restart_name, restart.reason, old_source, restart.line
        )
        with self.assertRaisesRegex(KnownRedError, "absent"):
            validate_listed_tests((wrong_source,), ())
        # #811 adds three ffmpeg 8 fixture checks of the repeated-HEVC
        # description collapse (generations, output, copy pipe), each needing
        # the captured ffmpeg 8 media its ignore reason names.
        # S11's operator-only capture is not a known-red product regression.
        # It requires an owned manifest, real browser and an explicit ignored
        # invocation; its module is feature/Unix-gated, absent in default lists.
        capture_identity = (
            "crates/plurxd-media-core/src/transcode/tests/rolling_grid_campaign.rs::"
            "transcode::tests::rolling_grid_campaign::owned_real_rolling_cell"
        )
        captures = tuple(item for item in ignored if item.identity == capture_identity)
        self.assertEqual(len(captures), 1)
        capture = captures[0]
        self.assertEqual(capture.reason, "explicit owned rolling campaign only; requires validated manifest and real browser")
        self.assertEqual(capture.cargo_name, "transcode::tests::rolling_grid_campaign::owned_real_rolling_cell")
        # S10 is also an explicitly admitted acquisition, not a known-red
        # product regression. Unlike S11, its source is not feature-gated:
        # it must resolve once in an ordinary Cargo listing, never be absent.
        public_wire_identity = (
            "crates/plurxd-http/src/http/tests/public_copy_wire.rs::"
            "http::tests::public_copy_wire::"
            "public_copy_new_retained_attachment_freezes_measured_master_and_exact_mux_wire"
        )
        public_wires = tuple(item for item in ignored if item.identity == public_wire_identity)
        self.assertEqual(len(public_wires), 1)
        public_wire = public_wires[0]
        self.assertEqual(public_wire.reason, "requires explicit frozen-source and externally bounded runtime admission")
        self.assertEqual(
            public_wire.cargo_name,
            "http::tests::public_copy_wire::public_copy_new_retained_attachment_freezes_measured_master_and_exact_mux_wire",
        )
        subtitle_identity = (
            "crates/plurxd-media-core/src/subtitle_transcription.rs::subtitle_transcription::tests::"
            "managed_real_engine_held_fd_clean_environment_recognizes_fixture"
        )
        subtitle_fixtures = tuple(item for item in ignored if item.identity == subtitle_identity)
        self.assertEqual(len(subtitle_fixtures), 1)
        subtitle_fixture = subtitle_fixtures[0]
        self.assertEqual(
            subtitle_fixture.reason,
            "requires PLURX_SUBTITLE_ENGINE, PLURX_TEST_SUBTITLE_MODEL and packaged ffmpeg",
        )
        validate_listed_tests(subtitle_fixtures, (subtitle_fixture.cargo_name,))
        with self.assertRaisesRegex(KnownRedError, "absent"):
            validate_listed_tests(subtitle_fixtures, ())
        # Native desktop harnesses are exact opt-in fixtures, not known-red
        # product tests. The child entry is invoked by its parent regression;
        # privileged fixtures are executed only in a disposable installation.
        desktop_harness_reasons = {
            "crates/plurx-desktop-control/tests/linux_launch_lock.rs::"
            "linux_launch_lock_allows_only_the_service_group_and_root":
                "requires disposable Linux root and explicit service UID/GID and unrelated UID fixtures",
            "crates/plurx-tray/src/tests.rs::tests::process::"
            "real_controller_runner_writes_effective_xdg_and_refuses_invalid_values":
                "requires an explicitly supplied real controller and root-owned disposable installation record",
            "crates/plurx-tray/src/tests.rs::tests::process::xdg_runner_child":
                "subprocess entry used by the XDG runner regressions",
        }
        desktop_harnesses = tuple(
            item for item in ignored if item.identity in desktop_harness_reasons
        )
        self.assertEqual(
            {item.identity: item.reason for item in desktop_harnesses},
            desktop_harness_reasons,
        )
        # Adaptive playback resources (#1248) adds native containment, finite
        # retirement and two-node qualification checks. Each needs an isolated
        # delegated cgroup v2 root, Landlock, native FFmpeg, real hardware or a
        # private two-daemon lab; the two private_* entries are child processes
        # their parent test executes. Bind each identity to its exact reason.
        adaptive_environment_reasons = {
            "crates/plurx-core/src/adaptive_resources/runtime/finite_vod/tests/retirement_readers.rs::"
            "adaptive_resources::runtime::operations::finite_retirement_reader_tests::bounded_native_indexed_s_startup_disposes_without_serving":
                "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg",
            "crates/plurx-core/src/adaptive_resources/runtime/finite_vod/tests/retirement_readers.rs::"
            "adaptive_resources::runtime::operations::finite_retirement_reader_tests::bounded_native_indexed_s_disposes_after_a_reboot":
                "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg",
            "crates/plurx-core/src/adaptive_resources/runtime/finite_vod/tests/retirement_readers.rs::"
            "adaptive_resources::runtime::operations::finite_retirement_reader_tests::bounded_native_indexed_avc_publishes_and_refunds_same_output_role":
                "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg",
            "crates/plurx-core/src/adaptive_resources/runtime/finite_vod/tests/retirement_readers.rs::"
            "adaptive_resources::runtime::operations::finite_retirement_reader_tests::indexed_original_r_collector_closes_after_alias_and_gate_release":
                "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg",
            "crates/plurx-core/src/adaptive_resources/runtime/operations/copy_vod/runtime_tests.rs::"
            "adaptive_resources::runtime::operations::copy_vod::runtime_tests::bounded_native_copy_publishes_valid_media_and_refunds_after_leaf_close":
                "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg",
            "crates/plurx-core/src/adaptive_resources/runtime/operations/copy_vod/runtime_tests.rs::"
            "adaptive_resources::runtime::operations::copy_vod::runtime_tests::bounded_native_copy_preclone_refusal_closes_exact_original_arm_and_refunds":
                "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg",
            "crates/plurx-core/src/adaptive_resources/runtime/operations/copy_vod/runtime_tests.rs::"
            "adaptive_resources::runtime::operations::copy_vod::runtime_tests::bounded_native_copy_root_only_cancel_closes_enforced_leaf_and_refunds":
                "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg",
            "crates/plurx-core/src/adaptive_resources/runtime/finite_vod/tests/retirement_readers.rs::"
            "adaptive_resources::runtime::operations::finite_retirement_reader_tests::bounded_native_software_preclone_refusal_settles_exact_original_arm":
                "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg",
            "crates/plurx-core/src/adaptive_resources/runtime/finite_vod/tests/retirement_readers.rs::"
            "adaptive_resources::runtime::operations::finite_retirement_reader_tests::bounded_native_software_vod_retires_original_and_reuses_capacity":
                "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg",
            "crates/plurx-core/src/adaptive_resources/runtime/finite_vod/tests/retirement_readers.rs::"
            "adaptive_resources::runtime::operations::finite_retirement_reader_tests::bounded_native_software_vod_consumes_same_paid_successor_grant":
                "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::delegated_root_outlives_the_thread_that_launched_it":
                "requires explicit delegated cgroup2 root and clone3; proves the root outlives its launching thread",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::private_contained_child_entry":
                "private child executable entry; invoked only by delegated cgroup test",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::private_restricted_child_entry":
                "private sandbox child; invoked only by the capped delegated parent",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::strict_atomic_launch_is_born_inside_original_domain":
                "requires explicit writable delegated cgroup2 root and clone3 support; run with PLURX_TEST_CGROUP_ROOT and --ignored",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::strict_drop_retains_original_domain_until_descendants_close":
                "requires explicit delegated cgroup2 root and clone3; proves original owner reaches the bounded reaper",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::strict_exec_failure_retains_original_root_and_domain_custody":
                "requires explicit delegated cgroup2 root and clone3; deliberately executes a pinned non-executable file",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::strict_extinction_never_takes_the_status_of_an_uncollected_root":
                "requires explicit delegated cgroup2 root and clone3 as PID 1; an uncollected root keeps its status for its owner",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::strict_native_memory_limit_kills_original_allocating_root":
                "requires explicit delegated cgroup2 root and clone3; intentionally causes a private domain OOM",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::strict_native_pids_limit_refuses_descendant_forks":
                "requires explicit delegated cgroup2 root and clone3; tests actual fork admission refusal",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::strict_native_pids_limit_refuses_descendant_threads":
                "requires explicit delegated cgroup2 root and clone3; tests actual pthread admission refusal",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::strict_preclone_refusal_preserves_original_unentered_domain":
                "requires explicit delegated cgroup2 root; refusal occurs before any clone",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::strict_restricted_ffmpeg_uses_original_fd_three_four_and_nine":
                "requires explicit capped delegated cgroup root, native FFmpeg and Landlock ABI6",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::strict_root_exit_does_not_prove_descendant_extinction":
                "requires explicit delegated cgroup2 root and clone3; no fixture files substitute for enforcement",
            "crates/plurx-core/src/process/contained_launch.rs::"
            "process::contained_launch::tests::strict_sandbox_denies_controller_namespace_and_descriptor_escape":
                "requires capped delegated cgroup2 root and Landlock ABI6; run explicitly with --ignored",
            "crates/plurx-core/src/process/containment/linux.rs::"
            "process::containment::linux::tests::repeated_unused_domain_drop_removes_original_names_and_reuses_fixed_slots":
                "requires explicit writable delegated cgroup2 root; run with PLURX_TEST_CGROUP_ROOT and --ignored",
            "crates/plurx-core/src/process/containment/linux.rs::"
            "process::containment::linux::tests::strict_native_empty_domain_configures_limits_and_proves_extinction":
                "requires explicit writable delegated cgroup2 root; run with PLURX_TEST_CGROUP_ROOT and --ignored",
            "crates/plurxd/tests/adaptive_two_node.rs::"
            "adaptive_create_places_on_a_peer_and_falls_back_when_the_grant_cannot_be_proved":
                "requires Linux and, on x86-64, two clean delegated cgroup v2 roots, non-root clone3, Landlock ABI6 and the packaged FFmpeg",
            "crates/plurxd/tests/adaptive_two_node/cold_fel.rs::"
            "cold_fel::cold_auto_fel_keeps_origin_until_verified_peer_commit":
                "requires qualified FEL hardware, the real renderer, and built redistributable controls",
            "crates/plurxd/tests/adaptive_two_node/hardware_fallback.rs::"
            "hardware_fallback::real_hardware_busy_uses_one_signed_peer_start_and_releases_its_slot":
                "requires a real supported VA-API encoder and an isolated two-daemon lab",
            "crates/plurxd/tests/adaptive_two_node/singleton_trial.rs::"
            "singleton_trial::activated_hiqlite_singleton_closes_native_trial_before_dvr_capture_opens":
                "requires the native trial prerequisites and an isolated private IPv4 with non-root access to ports 80 and 5004",
            "crates/plurxd/tests/adaptive_two_node/singleton_trial.rs::"
            "singleton_trial::activated_hiqlite_singleton_qualifies_and_adopts_a_real_native_vod_trial":
                "requires private noswap tmpfs, delegated cgroup v2, non-root clone3 and Landlock ABI6, and native FFmpeg/FFprobe",
            "crates/plurxd/tests/adaptive_two_node/singleton_trial.rs::"
            "singleton_trial::activated_hiqlite_singleton_adopts_a_native_vod_trial_beside_a_playing_incumbent":
                "requires private noswap tmpfs, delegated cgroup v2, non-root clone3 and Landlock ABI6, and native FFmpeg/FFprobe",
            # The adaptive-resources batch's native planning, probe-root and
            # three-voter DVR checks need the isolated hosts their reasons name.
            "crates/plurx-core/src/adaptive_resources/runtime/operations/planning_tasks/tests/joined.rs::"
            "adaptive_resources::runtime::operations::planning_tasks::tests::joined::ordinary_planning_keeps_its_engine_when_a_sealed_package_is_installed":
                "requires the isolated native cgroup, audited FFmpeg package and ordinary toolchain",
            "crates/plurx-core/src/adaptive_resources/runtime/operations/planning_tasks/tests/joined.rs::"
            "adaptive_resources::runtime::operations::planning_tasks::tests::joined::sealed_engine_prelaunch_drift_settles_after_the_original_probe_joins":
                "requires the isolated native cgroup, audited package and authored HEVC control",
            "crates/plurx-core/src/adaptive_resources/runtime/planning_probe/plan/tests.rs::"
            "adaptive_resources::runtime::planning_probe::plan::tests::adaptive_planning_retires_its_original_contained_probe_roots":
                "requires the isolated capped cgroup and packaged HEVC control media",
            "crates/plurx-core/src/adaptive_resources/runtime/planning_probe/plan/tests.rs::"
            "adaptive_resources::runtime::planning_probe::plan::tests::original_hevc_planning_settles_both_source_aliases_and_keeps_report_charged":
                "requires the installed FFmpeg and bound FFprobe, and the authored progressive Profile 7 control",
            "crates/plurx-core/src/process/fixed_planning_engine.rs::"
            "process::fixed_planning_engine::tests::native_engine_roots_execute_held_ffmpeg_and_report_its_dynamic_dependencies":
                "requires a private delegated cgroup, real dynamic FFmpeg and the host ldd script",
            "crates/plurx-core/src/process/fixed_planning_engine.rs::"
            "process::fixed_planning_engine::tests::sealed_engine_roots_match_the_pre_captured_loader_closure":
                "requires an isolated cgroup and a real pre-captured glibc FFmpeg closure",
            "crates/plurx-core/src/process/fixed_probe/tests.rs::"
            "process::fixed_probe::tests::admitted_hevc_configuration_joins_a_separately_prearmed_original_root":
                "requires the packaged static FFprobe and independently authored Progressive Profile 7 control",
            "crates/plurx-core/src/process/fixed_probe/tests.rs::"
            "process::fixed_probe::tests::native_document_entry_reads_the_original_held_source_and_closes_its_leaf":
                "needs a private delegated cgroup2 root, packaged FFprobe and synthetic H.264 input",
            "crates/plurx-core/src/process/fixed_probe/tests.rs::"
            "process::fixed_probe::tests::native_version_entry_executes_the_same_sealed_image_and_closes_its_leaf":
                "requires explicit private delegated cgroup2 root and the packaged real FFprobe",
            "crates/plurxd/tests/adaptive_two_node/singleton_trial.rs::"
            "singleton_trial::three_voter_dvr_intent_closes_original_native_trial_before_capture_opens":
                "requires native trial prerequisites and isolated IPv4 tuner fixture ports",
        }
        # The speech child's write confinement: kernel enforcement, which the
        # lane's kernels are not known to offer.
        for identity in (
            "crates/plurx-core/src/process/contained_launch/sandbox.rs::"
            "process::contained_launch::sandbox::write_tests::a_confined_child_writes_only_what_it_was_granted",
            "crates/plurx-core/src/process/contained_launch/sandbox.rs::"
            "process::contained_launch::sandbox::write_tests::a_grant_that_cannot_be_made_fails_the_spawn",
            "crates/plurxd-media-core/src/subtitle_models/recognizer_child.rs::"
            "subtitle_models::recognizer_child::tests::a_sealed_vulkan_child_writes_its_shader_cache_and_nothing_else",
        ):
            adaptive_environment_reasons[identity] = (
                "requires Landlock ABI3; run explicitly with --ignored"
            )
        # The restart tests that the lane's containers refuse. Exactly the ones
        # that the opt-in target runs name it.
        needs = "a PID and mount namespace"
        for source, tests, reason in (
            ("adaptive_resources/runtime/direct_source/tests.rs",
             container_restart_check.NAMESPACE_TESTS[:1], needs),
            ("adaptive_resources/runtime/operations/copy_vod/container_restart_tests.rs",
             container_restart_check.NAMESPACE_TESTS[1:-1], needs),
            ("adaptive_resources/runtime/operations/copy_vod/restart_tests.rs",
             container_restart_check.NAMESPACE_TESTS[-1:], needs),
            ("adaptive_resources/runtime/operations/copy_vod/container_restart_tests.rs",
             container_restart_check.CONTAINED_TESTS[1:], needs + " and a delegated cgroup"),
            ("process/containment/linux.rs",
             container_restart_check.CONTAINED_TESTS[:1], "a delegated cgroup"),
        ):
            for test in tests:
                adaptive_environment_reasons[f"crates/plurx-core/src/{source}::{test}"] = (
                    f"needs {reason}; run by make container-restart-check"
                )
        self.assertEqual(
            {item.cargo_name for item in ignored if "make container-restart-check" in item.reason},
            {*container_restart_check.NAMESPACE_TESTS, *container_restart_check.CONTAINED_TESTS},
        )
        self.assertEqual(
            {
                item.identity: item.reason
                for item in ignored
                if item.identity in adaptive_environment_reasons
            },
            adaptive_environment_reasons,
        )
        # These tests run normally on Linux. A blanket ignore, a renamed
        # test or a different platform condition must fail the inventory.
        source = "crates/plurxd-media-core/src/copyrange/local_tests.rs"
        prefix = f"{source}::copyrange::local::tests::engine::"
        linux_ranges = {prefix + name for name in (
            "a_local_range_charges_the_source_as_a_rolling_local_session_does",
            "a_local_range_reads_its_census_and_primary_under_one_custody",
            "a_dropped_local_range_releases_its_custody_and_leaves_its_files",
            "a_rolling_session_serves_and_retires_its_local_range",
            "a_resumed_local_ranges_captions_use_its_media_clock",
            "a_local_range_runs_under_its_own_request_and_settles_to_nothing",
        )}
        range_tests = [item for item in ignored if item.identity in linux_ranges]
        self.assertCountEqual([item.identity for item in range_tests], linux_ranges)
        lines = (ROOT / source).read_text(encoding="utf-8").splitlines()
        for item in range_tests:
            self.assertEqual(item.reason, "requires the Linux FFmpeg fixture")
            self.assertEqual(
                lines[item.line - 1].strip(),
                '#[cfg_attr(not(target_os = "linux"), ignore = "requires the Linux FFmpeg fixture")]',
            )
        admitted_identities = (
            {capture_identity, public_wire_identity}
            | fixture_ids
            | desktop_harness_reasons.keys()
            | adaptive_environment_reasons.keys()
            | linux_ranges
        )
        # Main's native FFmpeg/libvmaf qualification remains independently
        # admitted; keep it in addition to effort's two acquisition identities.
        # The pinned restart test is Linux-only. Its new module mount must
        # allow absence on other hosts without exempting another source.
        restart_name = (
            "http::tests::sharing_pinned_transport_recovers_committed_claim_and_rotation_after_restart"
        )
        restart, = (test for test in ignored if test.cargo_name == restart_name)
        validate_listed_tests((restart,), ())
        validate_listed_tests((restart,), (restart_name,))
        old_source = "crates/plurxd-http/src/http/mod.rs"
        wrong_source = IgnoredTest(
            f"{old_source}::{restart_name}", restart_name, restart.reason, old_source, restart.line
        )
        with self.assertRaisesRegex(KnownRedError, "absent"):
            validate_listed_tests((wrong_source,), ())
        # #811 adds three operator-run ffmpeg 8 fixture checks (captured
        # generations, a captured output and a captured copy pipe), each
        # needing the capture its ignore reason names: 21 -> 24.
        # Main #859 adds three explicit Linux namespace controls; Cinema B04
        # adds a loopback-only synthetic acceptance server. Bind their identities
        # and environment reasons rather than silently admitting unknown ignores.
        additional_fixture_reasons = {
            "crates/plurx-core/src/process/fixed_probe/tests.rs::process::fixed_probe::tests::" + name:
                "requires a compiled daemon in PLURX_TEST_NAMESPACE_BOOTSTRAP and unprivileged user namespaces"
            for name in (
                "namespace_probe_executes_bound_source_and_denies_secondary_images",
                "namespace_probe_hides_parent_files_and_reaps_descendants",
                "namespace_probe_cancellation_kills_started_descendants",
            )
        }
        additional_fixture_reasons[
            "crates/plurxd-http/src/http/remote/live_fixture.rs::http::remote::live_fixture::"
            "remote_live_server_fixture"
        ] = "explicit loopback-only synthetic acceptance server; stops by file, Ctrl-C or one hour"
        additional_fixture_reasons[
            "crates/plurx-core/src/transcode/encoder.rs::transcode::encoder::tests::"
            "benchmark_real_cpu_emits_a_complete_positive_measurement"
        ] = "requires a real FFmpeg with libx264"
        # The DV processing effort (#968) adds one operator-run probe of the
        # installed FEL helper against a bounded timestamped source.
        additional_fixture_reasons[
            "crates/plurxd-media-core/src/dv_segment.rs::dv_segment::tests::"
            "actual_segment_helper_nut_encoder_preserves_owned_custody"
        ] = "requires reviewed Linux FEL helper and bounded timestamped source"
        # The tone-map census (#1019) adds one operator-run smoke of a real
        # census on the build host through the production spawn seam.
        additional_fixture_reasons[
            "crates/plurxd-media-core/src/pipeprobe/census.rs::pipeprobe::census::tests::"
            "census_smoke_on_this_host"
        ] = "needs real ffmpeg and, for a hardware encoder, a GPU"
        # Shared-read indexing adds one operator-run differential over a real
        # source on the target storage, named by PLURX_SHARED_READ_SOURCE.
        additional_fixture_reasons[
            "crates/plurxd-media-core/src/fragindex/tests.rs::fragindex::tests::"
            "real_source_shared_read_differential"
        ] = "reads a whole real source several times; run by hand on the target storage"
        # DV repair R02 exercises actual source probing, native helper windows,
        # AAC cadence and VAAPI output; it requires the installed HDR graph.
        additional_fixture_reasons[
            "crates/plurxd-media-core/src/vodencode_manager_tests.rs::transcode::tests::"
            "actual_processed_hdr_windows_verify_audio_cadence_native_shapes_and_seek"
        ] = "requires actual HDR source, deployed renderer, real GPU and measured FEL receipt for Profile81"
        # DV Profile 5 completeness uses private, bounded FFmpeg captures;
        # keep these operator-run checks distinct from known-red tests.
        for identity in (
            "crates/plurx-core/src/fmp4/dvh1_tests.rs::fmp4::tests::"
            "captured_dvh1_completeness_preserves_dolby_vision_and_publishes",
            "crates/plurxd-media-core/src/copyseg.rs::copyseg::tests::"
            "captured_dvh1_rolling_options_publish_and_reject_unproven_samples",
            "crates/plurxd-media-core/src/fragindex/tests.rs::fragindex::tests::"
            "captured_dvh1_completeness_builds_a_constant_index",
        ):
            additional_fixture_reasons[identity] = (
                "needs a private FFmpeg dvh1 capture; PLURX_DVH1_CAPTURE"
            )
        # Mac package repair (#1239) executes actual Metal/Vulkan graphs with
        # an explicit complete package; ordinary Linux unit runners lack it.
        additional_fixture_reasons[
            "crates/plurxd-media-core/src/ffmpeg_support.rs::ffmpeg_support::tests::"
            "complete_macos_package_runs_metal_and_vulkan"
        ] = "requires PLURX_TEST_FFMPEG pointing at a complete native Mac package"
        # Profile 7 FEL qualification (#1290) runs the deployed helper on a
        # radeonsi VA-API device against a real P7 FEL title.
        additional_fixture_reasons[
            "crates/plurxd-http/src/state/source_probe_daemon_tests.rs::job_manager::tests::source_probe_daemon_tests::"
            "physical_title_job_qualifies_a_p7_fel_title_and_stores_its_verdict"
        ] = "physical: the deployed processing helper, a radeonsi VA-API device and a P7 FEL title"
        # The title/index parity check (#1301) needs a real title, the
        # processing bundle and its standalone aggregate; ordinary unit
        # runners do not provide those operator-owned inputs.
        additional_fixture_reasons[
            "crates/plurxd-media-core/src/fragindex/tests.rs::fragindex::tests::dv_title_companion::"
            "physical_the_index_pass_reads_the_standalone_title_aggregate"
        ] = "physical: a processing bundle (PLURX_DV_PROCESSING_DIR), a Dolby Vision title and its standalone aggregate"
        # Vendor FEL qualification (#1491) measures one real P7 FEL title with
        # the actual AMD, Intel or NVIDIA encoder of the host it runs on.
        additional_fixture_reasons[
            "crates/plurxd-media-core/src/source_probe/fel_qualification.rs::source_probe::fel_qualification::tests::"
            "actual_vendor_fel_qualification_measures_and_stores_its_own_recipe"
        ] = "requires an actual P7 FEL source, deployed renderer and actual GPU/driver"
        # Two-track Profile 7 (E-F50C4EBE88) copies one real title whose
        # enhancement layer is its own track, named by PLURX_TWO_TRACK_SOURCE.
        for name in (
            "a_real_split_source_converts_as_one_stream",
            "a_real_split_source_seeks_like_its_base_picture",
            "a_real_split_source_measures_as_its_served_copy",
        ):
            additional_fixture_reasons[
                "crates/plurx-core/src/transcode/index_pipe_tests.rs::"
                "transcode::index_pipe_tests::" + name
            ] = (
                "copies the file named by PLURX_TWO_TRACK_SOURCE with ffmpeg"
            )
        # The object renderer's real-sample check (E-292F8E56AD) decodes a
        # private elementary TrueHD Atmos stream that no runner carries.
        additional_fixture_reasons[
            "crates/plurx-object-render/src/lib.rs::tests::renders_a_real_atmos_sample"
        ] = "needs PLURX_TRUEHD_ATMOS_SAMPLE"
        # One client of the Dolby Vision move lab: scripts/dv-nfs-lab.py starts
        # it on two machines that mount a real NFS server.
        additional_fixture_reasons[
            "crates/plurxd-media-core/src/dv_disk/nfs_lab.rs::dv_disk::nfs_lab::nfs_client"
        ] = "one client of scripts/dv-nfs-lab.py, which needs a real NFS server and two clients"
        additional_fixtures = tuple(
            item for item in ignored if item.identity in additional_fixture_reasons
        )
        self.assertEqual(
            {item.identity: item.reason for item in additional_fixtures},
            additional_fixture_reasons,
        )
        self.assertEqual(len(additional_fixtures), 21)
        # HDR/DV and the explicit Mac graph check are operator-run fixtures.
        # Explicitly registered CGNAT and private F+ acceptance fixtures are
        # excluded from this unchanged unadmitted-identity bound; each has an
        # exact identity, owner, input requirements and opt-in command above.
        # They are not known-red exemptions.
        self.assertEqual(len(tuple(item for item in ignored if item.identity not in admitted_identities)), 45)
        validate_listed_tests(public_wires, (public_wire.cargo_name,))
        with self.assertRaisesRegex(KnownRedError, "absent"):
            validate_listed_tests(public_wires, ())
        # Optional absence is exact-identity only, and feature-enabled presence
        # must still resolve once. A similarly named unknown source refuses.
        validate_listed_tests(captures, ())
        validate_listed_tests(captures, (capture.cargo_name,))
        foreign = IgnoredTest(capture.identity + "_foreign", capture.cargo_name + "_foreign",
                              capture.reason, capture.path, capture.line)
        with self.assertRaisesRegex(KnownRedError, "absent"):
            validate_listed_tests((foreign,), ())
        self.assertTrue(all(item.reason for item in ignored))
        self.assertTrue(all(item.path in item.identity for item in ignored))
        self.assertTrue(all(item.cargo_name in item.identity for item in ignored))
        validate_entries(load_entries(), ignored, dt.date(2026, 9, 20))

    def test_opt_in_fixture_is_explicit_and_separate_from_known_red(self):
        ignored = (IgnoredTest("crates/example/src/lib.rs::held_case", "held_case", "namespace", "crates/example/src/lib.rs", 1),)
        fixture = {"test": ignored[0].identity, "owner": "sharing", "reason": "namespace", "requires": "disposable network", "command": "cargo test -p example held_case -- --ignored --exact"}
        validate_opt_in_fixtures((fixture,), ignored)
        for invalid in (
            {**fixture, "test": "held_case"},
            {**fixture, "requires": ""},
            {**fixture, "command": "cargo test -p example held_case"},
        ):
            with self.assertRaises(KnownRedError):
                validate_opt_in_fixtures((invalid,), ignored)
        with self.assertRaises(KnownRedError):
            validate_opt_in_fixtures((fixture, fixture), ignored)
        with self.assertRaisesRegex(KnownRedError, "known-red debt"):
            validate_opt_in_fixtures((fixture,), ignored, (self._entry(ignored[0].identity),))

    def test_comments_and_raw_text_cannot_create_ignore_attributes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            self._crate(
                root,
                '''
// #[test]\n// #[ignore = "comment"]\n// fn commented() {}\n
/* #[ignore = "block"] fn blocked() {} */
const EXAMPLE: &str = r###"#[ignore = "raw"] fn raw_text() {}"###;

#[test]
#[ignore = r"owned reason"]
fn held_case() {}
''',
            )
            ignored = ignored_tests(root)
            self.assertEqual(len(ignored), 1)
            self.assertEqual(ignored[0].cargo_name, "held_case")
            self.assertEqual(ignored[0].reason, "owned reason")

    def test_literal_delimiters_cannot_unbalance_a_module_or_attribute(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            self._crate(
                root,
                r'''
mod suite {
    const OPEN: &[u8] = b"{";
    const CLOSE: &str = r#"}"#;

    #[test]
    #[ignore = "owned, reason"]
    fn held_case() {}
}
''',
            )
            ignored = ignored_tests(root)
            self.assertEqual(len(ignored), 1)
            self.assertEqual(ignored[0].cargo_name, "suite::held_case")
            self.assertEqual(ignored[0].reason, "owned, reason")

    def test_bare_or_empty_ignore_reason_fails_closed(self):
        for attribute in (
            "#[ignore]",
            '#[ignore = ""]',
            '#[ignore = b"bytes are not a Rust ignore reason"]',
            "#[cfg_attr(test, ignore)]",
            '#[cfg_attr(test, ignore = "")]',
        ):
            with self.subTest(attribute=attribute), tempfile.TemporaryDirectory() as directory:
                root = pathlib.Path(directory)
                self._crate(root, f"#[test]\n{attribute}\nfn held_case() {{}}\n")
                with self.assertRaisesRegex(KnownRedError, "ignore"):
                    ignored_tests(root)

    def test_detached_ignore_does_not_attach_across_an_unrelated_item(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            self._crate(
                root,
                '''
#[ignore = "owned reason"]
const DETACHED: () = ();

#[test]
fn later_test() {}
''',
            )
            with self.assertRaisesRegex(KnownRedError, "detached"):
                ignored_tests(root)

    def test_ignore_must_share_the_attribute_bundle_of_a_test(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            self._crate(root, '#[ignore = "owned reason"]\nfn helper() {}\n')
            with self.assertRaisesRegex(KnownRedError, "not attached to a test"):
                ignored_tests(root)

    def test_reasoned_ignore_has_a_stable_source_and_module_identity(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            self._crate(
                root,
                '''
mod suite {
    #[cfg_attr(test, tokio::test, ignore = "hardware owner: remove after lab qualification")]
    async fn held_case() {}
}
''',
            )
            ignored = ignored_tests(root)
            self.assertEqual(
                ignored,
                (
                    IgnoredTest(
                        identity="crates/example/src/lib.rs::suite::held_case",
                        cargo_name="suite::held_case",
                        reason="hardware owner: remove after lab qualification",
                        path="crates/example/src/lib.rs",
                        line=3,
                    ),
                ),
            )

    def test_same_function_name_across_modules_and_files_is_not_a_bare_identity(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            crate = self._crate(
                root,
                '''
mod alpha {
    #[test]
    #[ignore = "alpha owner"]
    fn held_case() {}
}
mod beta;
''',
            )
            (crate / "src/beta.rs").write_text(
                '#[test]\n#[ignore = "beta owner"]\nfn held_case() {}\n',
                encoding="utf-8",
            )
            ignored = ignored_tests(root)
            self.assertEqual(
                {item.identity for item in ignored},
                {
                    "crates/example/src/lib.rs::alpha::held_case",
                    "crates/example/src/beta.rs::beta::held_case",
                },
            )
            with self.assertRaisesRegex(KnownRedError, "one ignored test identity"):
                validate_entries(
                    (self._entry("held_case"),), ignored, dt.date(2026, 9, 20)
                )
            validate_entries(
                (self._entry("crates/example/src/lib.rs::alpha::held_case"),),
                ignored,
                dt.date(2026, 9, 20),
            )
            validate_listed_tests(
                ignored, ("alpha::held_case", "beta::held_case")
            )

    def test_path_under_inline_module_uses_the_inline_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            crate = self._crate(root, "mod outer;\n")
            src = crate / "src"
            (src / "outer.rs").write_text(
                '#[path = "sibling.rs"] mod at_file;\n'
                'mod inline { #[path = "fixture.rs"] mod mounted; }\n'
            )
            nested = src / "outer" / "inline"
            nested.mkdir(parents=True)
            for file in (src / "sibling.rs", nested / "fixture.rs"):
                file.write_text('#[test] #[ignore = "owned fixture"] fn fixture() {}\n')
            self.assertEqual(
                {item.identity for item in ignored_tests(root)},
                {
                    "crates/example/src/sibling.rs::outer::at_file::fixture",
                    "crates/example/src/outer/inline/fixture.rs::outer::inline::mounted::fixture",
                },
            )

    def test_duplicate_catalog_and_cargo_identities_fail_closed(self):
        ignored = (
            IgnoredTest(
                "crates/example/src/lib.rs::suite::held_case",
                "suite::held_case",
                "reason",
                "crates/example/src/lib.rs",
                1,
            ),
        )
        entry = self._entry(ignored[0].identity)
        with self.assertRaisesRegex(KnownRedError, "duplicates"):
            validate_entries((entry, entry), ignored, dt.date(2026, 9, 20))
        with self.assertRaisesRegex(KnownRedError, "ambiguous"):
            validate_listed_tests(
                ignored, ("suite::held_case", "suite::held_case")
            )
        with self.assertRaisesRegex(KnownRedError, "absent"):
            validate_listed_tests(ignored, ("prefix::suite::held_case",))

    def test_nonignored_and_expired_entries_fail_closed(self):
        ignored = (
            IgnoredTest(
                "crates/example/src/lib.rs::held_case",
                "held_case",
                "reason",
                "crates/example/src/lib.rs",
                1,
            ),
        )
        base = self._entry(ignored[0].identity)
        validate_entries((base,), ignored, dt.date(2026, 9, 20))
        with self.assertRaises(KnownRedError):
            validate_entries(
                ({**base, "test": "crates/example/src/lib.rs::green_case"},),
                ignored,
                dt.date(2026, 9, 20),
            )
        with self.assertRaises(KnownRedError):
            validate_entries(
                ({**base, "expires": dt.date(2026, 9, 20)},),
                ignored,
                dt.date(2026, 9, 20),
            )


if __name__ == "__main__":
    unittest.main()
