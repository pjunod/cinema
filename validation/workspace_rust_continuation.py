"""Authenticate a partial Cargo run, leaving the current Rust CI job required."""
from __future__ import annotations

import hashlib
import os
from pathlib import Path
import re
import subprocess

from validation import mirror_guard
from validation import promotion_unit_retention as retention
from validation import python_unit_receipts as receipts
from validation import qualification_unit_continuation as commands
from validation import recipe_pins
from validation import workspace_rust_outcomes as native
from validation.native_makefile_compatibility import reviewed_native_makefile_transition

# Reviewed native job includes the unmodified checkout, toolchain, image, root
# ownership prerequisite, Cargo flags and runtime limits. A changed historical
# job needs explicit review before any earlier pass is usable.
ORIGINAL_JOB = '1a68af55093f2b325f2187fe79082a03f1c6bf8b13ea75545e99f3155783f304'
# Reviewed four-line HDR inverse check uses the already pinned FFmpeg 8
# action. Checkout/toolchain/image/Cargo commands/flags/limits are unchanged;
# ORIGINAL_JOB and protected-input refusal remain exact and unchanged.
PRE_NONVOTER_JOB = '8672bfc684e8900df352a108a13fe12946ca6bde0f451b8895482379f3072da8'
# Reviewed nonvoter role and effective 20 GiB/no-swap/four-CPU guard only.
# Checkout, pinned image/toolchain, Cargo flags, job/test threads and timeout
# remain exact. Historical admission names each reviewed recipe explicitly;
# current admission accepts only the new recipe, never arbitrary resource edits.
NONVOTER_JOB = '6bccb65add53e801408f5ff9143022c9ddf7dc68854cf2ff3eabb5a6f4214a49'
# Reviewed verifier parsing only: the first step finds the single unified
# (cgroup v2) line of /proc/self/cgroup instead of requiring it to be first,
# so a hybrid host's unrelated v1 hierarchy (lab5's net_cls) no longer fails
# it. The five checked limits, their values and every refusal are unchanged.
CGROUP_PARSE_JOB = 'c337a99f0dd97cbb824ce3207cf11abb81f2bab1768db7ddf6214ccfdc81051b'
# Reviewed timeout only: 120 -> 180 minutes (2026-11-11). On the four-CPU
# nonvoter the full suite needs ~175 minutes (run 7243 timed out at 4,870 of
# ~7,850 cases with none failed). Checkout, image, toolchain, Cargo flags,
# job/test threads and every resource limit are unchanged.
TIMEOUT_180_JOB = '5ed443546bfbd4d4cfea28aeccd3add213f3dcc61a1be65f99a4a65822478668'
# Reviewed image pin only (#1607, 2026-11-15): the job's container moves from
# plurx-ci@sha256:3d84b711... to the probed plurx-ci@sha256:6a989b4d... that
# every general lane job now uses. Checkout, toolchain, Cargo flags, job/test
# threads, timeout and resource limits are unchanged. Passes recorded under
# the previous image stay historical and are not current evidence.
IMAGE_6A989B4D_JOB = 'ea8ae633cfe0e1b489dfa9295b7ab83a8b0b1d54564ac8c9312197be16df5e77'
# Reviewed test-thread stack only (2026-11-16): match rust-units.yml's 8 MiB
# floor for debug source-actor futures (docs/ci/RUST-UNIT-FANOUT.md).
# Checkout, image, toolchain, Cargo flags, thread counts and resource caps
# are unchanged. Prior recipes remain historical; failed or unrun bodies
# still require execution, and current admission accepts only this recipe.
STACK_8M_JOB = '89fcea13dc18711bb02021fcd414e2489a07ce51831e0322fbc9940637e0fd3b'
# Reviewed step removal only (source lease plan step 2, PR #1728): the
# root-container source recovery ownership step leaves with the host recovery
# helper and test it exercised. Checkout, image, toolchain, Cargo flags,
# job/test threads, stack, timeout and resource limits are unchanged; current
# admission accepts only this recipe.
ROOT_STEP_RETIRED_JOB = 'd5ab64d11a15bc00aedfb2c6d099bd079f94091a4dcedef585aaa1384cda1fd6'
# Reviewed image pin only (2026-12-23): the container moves from BASELINE_IMAGE
# to CI_IMAGE: added tools and libraries and a newer media runtime base
# (docs/ci/GENERAL-LANE-IMAGE.md). rust-toolchain.toml still fixes the compiler.
# Commands, flags, threads, stack, timeout and limits are unchanged. No pass
# recorded on another image is retained.
CURRENT_JOB = 'f8385e1c542e9942cca501ca2bcb2c0541d26716626ffcf46a1abb8d01b3d202'
# A `stands-for` pin says the recipe does what the baseline does, on CI_IMAGE.
BASELINE_IMAGE = b'6a989b4d92f55b29befa9eae08f9cd59940b3067d771629549ebf5ab1f4d433d'
CI_IMAGE = b'0bceeb18293884dc3dd0fb4a8b1516d8083f69bdde97f7ad779c81d2945b34bc'
HISTORICAL_JOBS = (ORIGINAL_JOB, PRE_NONVOTER_JOB, NONVOTER_JOB, CGROUP_PARSE_JOB, TIMEOUT_180_JOB,
                   IMAGE_6A989B4D_JOB, STACK_8M_JOB, ROOT_STEP_RETIRED_JOB, CURRENT_JOB)
PROTECTED = {'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'Makefile'}
NATIVE_ACTIONS = ('.cargo/', '.github/actions/rust-native-deps/', '.github/actions/rust-toolchain/',
                  '.github/actions/ffmpeg/',
                  '.github/actions/cargo-cache/', '.github/actions/cargo-cache-finalize/')
POLICY = 'workspace-rust-continuation-v1'


def check_changes(record, candidate, targets):
    prior = receipts.sha(record['prior'])
    changes = record['changes']
    receipts.require(isinstance(changes, dict) and set(changes) == retention.changed(prior, candidate),
                     'Rust applicability must classify every changed path')
    known = {target + '::' + name for target, row in targets.items() for name in row['outcomes']}
    known.update(target+'::'+row['interrupted_test'] for target, row in targets.items() if row.get('interrupted_test'))
    invalidated = set()
    for path, witness in changes.items():
        old, new = retention.git_bytes(prior, path), retention.git_bytes(candidate, path)
        compatible_make = path == 'Makefile' and reviewed_native_makefile_transition(old, new)
        receipts.require((path not in PROTECTED or compatible_make) and not path.startswith(NATIVE_ACTIONS)
                         and not path.endswith('/Cargo.toml'),
                         'Historical Rust compile or execution environment changed')
        receipts.require(isinstance(witness, dict) and set(witness) == {'before', 'after', 'affected', 'reason'}
                         and isinstance(witness['reason'], str) and 0 < len(witness['reason'].strip()) <= 2048,
                         'Rust applicability reason is missing')
        receipts.require(witness['before'] == (retention.digest(old) if old is not None else None)
                         and witness['after'] == (retention.digest(new) if new is not None else None),
                         'Rust applicability path bytes contradict source')
        ids = witness['affected']
        receipts.require(isinstance(ids, list) and len(ids) == len(set(ids)) and set(ids) <= known,
                         'Rust applicability references an unknown historical body')
        invalidated.update(ids)
    return invalidated


SOURCE_GATE_UPLOAD = "      - name: Retain the selected Rust source-gate completion\n        if: steps.workspace-continuation.outputs.provider == 'workspace-nextest-shards-v1'\n        uses: https://data.forgejo.org/forgejo/upload-artifact@16871d9e8cfcf27ff31822cac382bbb5450f1e1e # v4\n        with:\n          name: selected-pr-rust-source-gate-${{ github.run_id }}\n          path: |\n            target/validation/nextest-continuation/receipt.json\n            target/validation/nextest-continuation/listing.json\n          if-no-files-found: error\n          retention-days: 14\n"
SOURCE_GATE_PAPERWORK = "      - name: Check current ordinary-PR source-gate paperwork\n        if: github.event_name == 'workflow_dispatch' && inputs.workspace_rust_evidence != ''\n        env:\n          GITHUB_TOKEN: ${{ github.token }}\n          PROMOTION_BINDING: ${{ needs.scope.outputs.promotion_binding }}\n        run: python3 -m validation.source_gate_landing paperwork\n"


# Main's reviewed ARM64 device route is outside the Rust/Python recipes.
# These exact blocks remain mandatory native qualification, never retained
# device test outcomes. Any other workflow byte still fails projection.
ANDROID_DEVICE_ROUTE_SHA256 = {'e1f5fbed22eeba3b72031a31dbdb4f4eb8aeb00e9ac2679d0bbd4d440c606953', '8a870a911c050bc33281e7986196a5bcad125131dce15cf85ea717f5ababdbd8'}


def non_rust_device_projection(raw):
    matches = list(re.finditer(rb'(?ms)^  android_(?:apks|device):\n.*?(?=^  package_smoke:)', raw))
    receipts.require(len(matches) == 1 and retention.digest(matches[0].group()) in ANDROID_DEVICE_ROUTE_SHA256,
                     'Unreviewed native Android device workflow projection')
    return raw[:matches[0].start()] + b'  <reviewed-native-android-device-jobs>\n' + raw[matches[0].end():]


def metadata_only_workflow(before, after):
    if not all(before.count(block.encode()) == 0 and after.count(block.encode()) == 1
               for block in (SOURCE_GATE_UPLOAD, SOURCE_GATE_PAPERWORK)):
        return False
    stripped = after.replace(SOURCE_GATE_UPLOAD.encode(), b'').replace(SOURCE_GATE_PAPERWORK.encode(), b'')
    if stripped == before:
        return True
    try:
        return non_rust_device_projection(stripped) == non_rust_device_projection(before)
    except receipts.ReceiptError:
        return False


SELECTED_PREFLIGHT_BLOCKS = (
    (
        b'    timeout-minutes: 30\n'
        b'    outputs:\n'
        b'      root_ownership_retained: ${{ steps.python-continuation.outputs.root_ownership_retained }}\n'
        b'      apple_native_retained: ${{ steps.python-continuation.outputs.apple_native_retained }}\n'
        b'      apple_current_reader_required: ${{ steps.python-continuation.outputs.apple_current_reader_required }}\n',
        b'    timeout-minutes: 30\n',
    ),
    (
        b'      - name: Prepare authenticated Python test selection\n'
        b'        id: python-continuation\n'
        b"        if: inputs.python_unit_evidence != ''\n"
        b'        env:\n'
        b'          GITHUB_TOKEN: ${{ github.token }}\n'
        b'          PROMOTION_BINDING: ${{ needs.scope.outputs.promotion_binding }}\n'
        b'          PYTHON_UNIT_EVIDENCE: ${{ inputs.python_unit_evidence }}\n'
        b'          RETAIN_VALIDATION_UNITS: ${{ needs.scope.outputs.retain_validation_units }}\n'
        b'          RETAIN_OPERATIONS_UNITS: ${{ needs.scope.outputs.retain_operations_units }}\n'
        b'          RETAIN_WEB_PREFLIGHT: ${{ needs.scope.outputs.retain_web_preflight }}\n'
        b'        run: python3 -m validation.native_python_execute prepare\n',
        b'      - name: Prepare authenticated Python test selection\n'
        b'        id: python-continuation\n'
        b"        if: inputs.python_unit_evidence != ''\n"
        b'        env:\n'
        b'          GITHUB_TOKEN: ${{ github.token }}\n'
        b'          PROMOTION_BINDING: ${{ needs.scope.outputs.promotion_binding }}\n'
        b'          PYTHON_UNIT_EVIDENCE: ${{ inputs.python_unit_evidence }}\n'
        b'          RETAIN_VALIDATION_UNITS: ${{ needs.scope.outputs.retain_validation_units }}\n'
        b'          RETAIN_OPERATIONS_UNITS: ${{ needs.scope.outputs.retain_operations_units }}\n'
        b'        run: python3 -m validation.native_python_execute prepare\n',
    ),
    (
        b'      - name: Check the shared player input contract\n'
        b'        env:\n'
        b'          RETAIN_WEB_PREFLIGHT: ${{ needs.scope.outputs.retain_web_preflight }}\n'
        b'          NODE_SELECTION: ${{ steps.python-continuation.outputs.node_selection }}\n'
        b'          PYTHON_SELECTION_SHA256: ${{ steps.python-continuation.outputs.selection_sha256 }}\n'
        b'        run: |\n'
        b'          if [ "$RETAIN_WEB_PREFLIGHT" = true ]; then\n'
        b'            echo "Adopted authenticated complete two-script Node preflight"\n'
        b'          elif [ "$NODE_SELECTION" = true ]; then\n'
        b'            python3 -m validation.native_python_execute node\n'
        b'          else\n'
        b'            node tests/playback/player-input-contract.test.js\n'
        b'            node tests/web/player-dom.test.js\n'
        b'          fi\n',
        b'      - name: Check the shared player input contract\n'
        b'        env:\n'
        b'          RETAIN_WEB_PREFLIGHT: ${{ needs.scope.outputs.retain_web_preflight }}\n'
        b'        run: |\n'
        b'          if [ "$RETAIN_WEB_PREFLIGHT" = true ]; then\n'
        b'            echo "Adopted authenticated complete two-script Node preflight"\n'
        b'          else\n'
        b'            node tests/playback/player-input-contract.test.js\n'
        b'            node tests/web/player-dom.test.js\n'
        b'          fi\n',
    ),
    (
        b'      - name: Complete worker-refinement formal smoke configurations\n'
        b'        id: formal-worker-refinement-smoke\n'
        b"        if: steps.formal-inputs.outputs.affected_worker_refinement == 'true' && steps.python-continuation.outputs.formal_worker_refinement_retained != 'true'\n"
        b'        run: python3 scripts/check-formal smoke --package worker-refinement --cache-dir target/formal-toolchain\n',
        b'      - name: Complete worker-refinement formal smoke configurations\n'
        b'        id: formal-worker-refinement-smoke\n'
        b"        if: steps.formal-inputs.outputs.affected_worker_refinement == 'true'\n"
        b'        run: python3 scripts/check-formal smoke --package worker-refinement --cache-dir target/formal-toolchain\n',
    ),
    (
        b'      - name: Build and test native macOS server tray\n'
        b"        if: needs.scope.outputs.desktop_macos == 'true' && needs.preflight.outputs.apple_native_retained != 'true'\n",
        b'      - name: Build and test native macOS server tray\n'
        b"        if: needs.scope.outputs.desktop_macos == 'true'\n",
    ),
    (
        b'      - name: Preserve native macOS server tray check output\n'
        b"        if: always() && needs.scope.outputs.desktop_macos == 'true' && needs.preflight.outputs.apple_native_retained != 'true'\n",
        b'      - name: Preserve native macOS server tray check output\n'
        b"        if: always() && needs.scope.outputs.desktop_macos == 'true'\n",
    ),
    (
        b'      - name: Compile and verify the current iOS reader resource\n'
        b"        if: needs.preflight.outputs.apple_native_retained == 'true' && needs.preflight.outputs.apple_current_reader_required == 'true'\n"
        b'        run: python3 -m validation.selected_apple_preflight build-current-ios-reader\n'
        b'      - name: Verify the pinned mobile Apple toolchain\n'
        b"        if: needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true' && needs.preflight.outputs.apple_native_retained != 'true'\n",
        b'      - name: Verify the pinned mobile Apple toolchain\n'
        b"        if: needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true'\n",
    ),
    (
        b'      - name: Create isolated iPhone, iPad, and Apple TV simulators\n'
        b"        if: needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true' && needs.preflight.outputs.apple_native_retained != 'true'\n",
        b'      - name: Create isolated iPhone, iPad, and Apple TV simulators\n'
        b"        if: needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true'\n",
    ),
    (
        b'      - name: Run the shared XCTest suite on iPhone, iPad, and Apple TV\n'
        b"        if: needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true' && needs.preflight.outputs.apple_native_retained != 'true'\n",
        b'      - name: Run the shared XCTest suite on iPhone, iPad, and Apple TV\n'
        b"        if: needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true'\n",
    ),
    (
        b'      - name: Require native TV navigation journeys\n'
        b"        if: needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true' && needs.preflight.outputs.apple_native_retained != 'true'\n",
        b'      - name: Require native TV navigation journeys\n'
        b"        if: needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true'\n",
    ),
    (
        b'      - name: Preserve TV navigation evidence including failures\n'
        b"        if: always() && needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true' && needs.preflight.outputs.apple_native_retained != 'true'\n",
        b'      - name: Preserve TV navigation evidence including failures\n'
        b"        if: always() && needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true'\n",
    ),
    (
        b"      - name: Delete the run's simulators\n"
        b"        if: always() && needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true' && needs.preflight.outputs.apple_native_retained != 'true'\n",
        b"      - name: Delete the run's simulators\n"
        b"        if: always() && needs.scope.outputs.apple == 'true' && needs.scope.outputs.retain_apple != 'true'\n",
    ),
)


def job_body(raw, job, next_job):
    header, end = f'\n  {job}:\n'.encode(), f'\n  {next_job}:\n'.encode()
    start, finish = raw.find(header), raw.find(end)
    receipts.require(raw.count(header) == raw.count(end) == 1 and 0 <= start < finish,
                     'Invalid selected preflight workflow job boundary')
    return raw[start:finish]


def check_body(raw):
    # The serial Store job followed `check` until it was retired.
    legacy = b'\n  cluster_store_legacy:\n' in raw
    return job_body(raw, 'check', 'cluster_store_legacy' if legacy else 'cluster_store_shards')


# Reviewed delta (source lease plan step 2): the root-container source
# recovery ownership step leaves the check job with the host recovery helper
# and test it exercised. Nothing else in the predecessor's recipe changes.
RETIRED_ROOT_RECOVERY_STEP = (
    b'      - name: Verify source recovery ownership in the root Linux unit container\n'
    b"        if: steps.workspace-continuation.outputs.root_retained != 'true' && needs.preflight.outputs.root_ownership_retained != 'true'\n"
    b'        run: |\n'
    b'          # This container is already the root-capable pinned Linux unit\n'
    b'          # surface. Exercise real UID/GID handoff instead of counting the\n'
    b"          # non-root operations lane's ownership-case skip as coverage.\n"
    b'          python3 -c \'import os; assert os.geteuid() == 0, "source recovery ownership regression requires the root unit container"\'\n'
    b'          python3 -m unittest discover -s tests/operations -p test_source_custody_recovery.py -v\n'
)


# Reviewed check job with three official-only Rust partitions.
OFFICIAL_RUST_CHECK_SHA256 = 'fec3b7b6826a2eed20fe84a9571db3713b47c59fda7e77d00e203a4e9104e462'

# This exact workflow swaps the independent rust_compile job to the pinned
# Firecracker image. Its preflight and workspace test jobs are byte-identical
# to the reviewed continuation workflow.
FIRECRACKER_RUST_GATE_WORKFLOW_SHA256 = '2e26c8d0a20fa08ed306e4d9c37128d8c0ead22372c112e5f1138abaf5a92788'

# Reviewed recovery recipe after the standard mirror guard projection. The
# preflight producer, workspace commands and container bounds are unchanged.
# The workspace check requires the compile runner label for the daemon and
# unpartitioned paths. The real
# daemon fixture's separate job checks its private scratch filesystem.
DAEMON_RECOVERY_WORKFLOW_SHA256 = '096127dbddb832908ef1e86116c22b4f5a627c47384fa4ec7f70b7a03de5cc84'
DAEMON_RECOVERY_OFFICIAL_RUST_CHECK_SHA256 = '12b6286a455dad847a9e26e49a5dd67a2aafe6a4a72315a59a788abc03e2dae0'

# Each exact coverage overlay projects to a verified coverage-off recipe.
# Its badge variant changes only the final CI badge publisher.
COVERAGE_WORKFLOW_SHA256 = '909be43410fb057993044306d6a2d9663539823c33ff17d72be98dc0fdb554c1'
COVERAGE_WORKFLOW_BADGE_SHA256 = 'c49f415e284ee4f0a9e8f5d2956d2772896966d11777fa979a4bde414fcf5714'
COVERAGE_WORKFLOW_BASE = 'eb67b9d33aed92403168c6c3f9b541d1f8b4ad3f'
DAEMON_RECOVERY_COVERAGE_WORKFLOW_SHA256 = '80e1bc8b14852e14904cc573e369b2ae03cd0dedc6b71fd9a5b9a4ec793088cb'
DAEMON_RECOVERY_COVERAGE_WORKFLOW_BADGE_SHA256 = '1b123ba2f9ad94b58fa8dae91303ea74b65e8ce7c5fdadef9694e451bf098578'
# The coverage doctests explicitly select the previously default cluster feature.
EXPLICIT_CLUSTER_COVERAGE_WORKFLOW_SHA256 = 'd2dadd344a5ac24eebd74dc299847c6104d3df04f1a3d9bf2780d8e3409f1d47'
# The badge variant recognizes the dedicated Docker mount root in four
# pre-checkout ownership guards. Persistent ownership and the execution
# recipes are unchanged, so the verified coverage-off recipe still applies.
DOCKER_VOLUME_OWNERSHIP_COVERAGE_WORKFLOW_SHA256 = '2e33d6ea351fe0a67d25e1a4775155fc13e1c698160a971e18a9fc518ad394bb'
# The two reviewed coverage overlays also compose on the merged source.
EXPLICIT_CLUSTER_DOCKER_VOLUME_COVERAGE_WORKFLOW_SHA256 = '5e47b5c0f75cb79ac2fd8bf56ef8e634431bc5b29a2ab4c5a8bf4bcbf519536c'
# The post-merge producer enrollment leaves the coverage-off recipe intact.
MAIN_COVERAGE_WORKFLOW_SHA256 = 'fe5b77ed7d7c4bb3036d682cc6b1448bf6a5112de2d89c693b9f8c6416b890c0'
# The combined workflow selects cluster explicitly for the coverage doctests.
EXPLICIT_CLUSTER_MAIN_COVERAGE_WORKFLOW_SHA256 = 'b2d6aeb30f5f2bc455e83b1abbbe80dccbdcecda2fc73c9a814b6d08b51c8c1d'
# PR #2259 adds only the Activity browser-check step to the web browser job.
SETTINGS_UI_COVERAGE_WORKFLOW_SHA256 = '386d748df7ce7946d34a6e497fb41f5d6b8168139b38f134ca69aa4f7c273060'
# Both changes compose without altering the reviewed coverage-off recipe.
EXPLICIT_CLUSTER_SETTINGS_UI_COVERAGE_WORKFLOW_SHA256 = '672c1079ffcd1b978759d7d4e92b36bcf67a9fd812279e7ad8ca588c533c100a'
# PR #2283 adds the Library channel browser check.
LIBRARY_CHANNEL_STAGE_COVERAGE_WORKFLOW_SHA256 = '744d3b97f2b9b6f83d0a2d687e70eb1bf551289b372ec3d53b45ea97d177d3ae'
# The combined workflow also selects cluster explicitly for coverage doctests.
EXPLICIT_CLUSTER_LIBRARY_CHANNEL_STAGE_COVERAGE_WORKFLOW_SHA256 = 'fcd6e7b84676197810b110eb5b8033bf050f8ab7873a0e934cd2ca3a3cd8a977'
# Main's reviewed package and debug fixture variants preserve the selected producers.
ARM_PACKAGE_WORKFLOW_SHA256 = '51a7916ffe4a9614a43193ff64c30ba2f954ddf0da2540866b9b8ee2dd114f23'
DEBUG_SMOKE_WORKFLOW_SHA256 = '305feb208ff41b71b2b74306bcdccb0827b06b642ef9f6f3a924ea5990a4f246'
ARM_PACKAGE_AND_DEBUG_SMOKE_WORKFLOW_SHA256 = 'e369bf3cc7dbe540a056548d8402d4dd938d165da049dce8358e23df4f881022'
# This merged variant also explicitly selects the cluster doctest feature.
EXPLICIT_CLUSTER_ARM_PACKAGE_AND_DEBUG_SMOKE_WORKFLOW_SHA256 = '3ddc873ffd6cc2ed777131088f7010df4bd2e674d8db973b208183d592525a53'
# PR #2320 moves only publish_main to the single release carrier
# (ci-nonvoter-release-amd64). The Rust and Python producers are unchanged.
RELEASE_CARRIER_WORKFLOW_SHA256 = 'cc261d5c37f741e4b554ae218fd4cf4616e874532dde834fa682ed68f4767ab8'
# This exact release-carrier variant builds the separately qualified VOD browser
# fixture with cluster support and points its browser at that artifact.
RELEASE_CARRIER_CLUSTER_VOD_WORKFLOW_SHA256 = 'fae491dc6faa506765b0c48dbedbbc457308d16ed0cffb2ce03e74094a9bd731'
# PR #2352 changes only the deadline of the independently run web_layout job.
WEB_RELEASE_BROWSER_BUDGET_WORKFLOW_SHA256 = '1704cca997b5e3ea685d84caa202fa23b729b6aaf858ad71eca2ca0f8460bea2'
# The merged browser deadline and VOD fixture leave the preflight producer
# untouched. Pin the version before the exact cluster-doctest projection.
RELEASE_CARRIER_CLUSTER_VOD_WITH_WEB_BUDGET_WORKFLOW_SHA256 = '673ae3c915857b8065b0698414d74e8142ab646e84e5e637b38eaa5707822021'
# The Rust job allows the full daemon suite to finish, and its official
# partition step binds the static parser. The selected preflight is unchanged.
OFFICIAL_DAEMON_FIXTURE_WORKFLOW_SHA256 = '74ceb09ad4ff5396a8d477d265063dd2d3a5f6249bc636d430bbaa2938e11bf8'
# This merge also keeps the browser budget and the clustered VOD carrier.
RELEASE_CARRIER_WITH_OFFICIAL_DAEMON_FIXTURE_WORKFLOW_SHA256 = 'e3e0260f63864c3f06708acc4a98cbc1b9848659bae446ad11cfdd43ae5b195d'
# The separately run WAL job has more time for its cold serial compile.
OFFICIAL_WAL_BUDGET_WORKFLOW_SHA256 = 'e6d5d74185089655820ce890621034e5eca31a8b30dea87f764f2446a2eed20f'
# The combined workflow also keeps the release carrier and daemon fixture.
RELEASE_CARRIER_WITH_WAL_BUDGET_WORKFLOW_SHA256 = 'e86d0c84cc80353af2898ea3f01035fa3f11879e51a953ab708f8b9dd9b90899'
# The official daemon shards run only in the official-image execution mode.
OFFICIAL_DAEMON_SHARDS_WORKFLOW_SHA256 = 'ff8eb04842ad47f37fcaf19e0981697ed517920720241b3d23bbfb578bc1ee5f'
# The exact merged workflow also carries the standalone and release fixture setup.
RELEASE_CARRIER_WITH_DAEMON_SHARDS_WORKFLOW_SHA256 = '1b48803f51a9b7420d5e5848be58426a5e404e1228f871b85cef8510332e049f'
# Full promotion qualification uses the official partitions, its gate verifies
# their receipts, and VOD acceptance keeps its server on custody storage. The
# check job and the selected preflight are unchanged.
PROMOTION_PARTITIONS_WORKFLOW_SHA256 = '1058cc93c8f8654e4e1c2c97f36a3809304802d6514e8633b600b031ab0129ae'
# The exact merged workflow keeps the release carrier and standalone fixture
# setup together with the promotion partitions and VOD custody storage.
RELEASE_CARRIER_WITH_PROMOTION_PARTITIONS_WORKFLOW_SHA256 = 'e6d108ee6fc4b1fada16c43d9164e4883c3d0f39ddd48e66e42a8c15d01a674d'
# The independent WAL job stores its fixtures on the workspace volume and the
# independent daemon job gets a longer deadline. The continued Rust and Python
# jobs keep their reviewed recipes.
RELEASE_CLUSTER_RESOURCE_WORKFLOW_SHA256 = 'b3ab1044856ebc1f731f4de6c28a9d0810f3172059fceea0c7846c884d9ab609'
# The combined promotion retains both sets of reviewed workflow changes.
RELEASE_CARRIER_WITH_CLUSTER_RESOURCES_WORKFLOW_SHA256 = '5e53d66ca632f10508177fe86ef33f99725d3fbaaf6daa0c44503ab20b02fd1c'
# Playback info adds only the playback-info-browser-check step to the
# independently run web_layout job. Removing that step restores the release
# cluster resource workflow byte for byte.
PLAYBACK_INFO_BROWSER_WORKFLOW_SHA256 = '1bcd5ef70ffc767a638b6d0c82ffbcf23332ecbd229366a271b232bbc5b877c4'
# The same step on the crate split's workflow: removing it restores the
# split's measured rust_coverage workflow byte for byte.
PLAYBACK_INFO_ON_SPLIT_WORKFLOW_SHA256 = '934b96097613e522ac6b5b73ed057866cc6416d81e62727580888bdabff92f85'
# The same step on #2548's structure-gated workflow (daf73c70): removing it
# restores that reviewed workflow byte for byte.
PLAYBACK_INFO_ON_STRUCTURE_GATE_WORKFLOW_SHA256 = '606a49bfefe3de8a5dcd8c9df82cf3d1776a0f47bd72fdab9171a6a3cf307e91'
DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE = 'eb1a3fdc18795a58d10ae18e1dff4f1eb1b2540b'
# Closed: these whole-file identities are for commits made before per-job pins.
# Never add one. A current ci.yml is reviewed through validation/recipe-pins/ci.yml.
COVERAGE_WORKFLOW_BASES = {
    # The fresh cluster daemon job uses the pinned static parser. These
    # variants cover the separate and combined reviewed ARM and debug jobs.
    '67878a00bea21085e2996bb6f686477d106d7ee268e490905673c8f7d727fcb7': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    'ad614acc8bd95a38eb5a7f80a430a49434b1233a3ceb5593cfe0a70759703eb7': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    'b91fdd96426805c7ace015519f8b0266c8115490918852607f5a0df5b51e20f9': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    'fd5e82b0e0de39d4537d14005a14423d191378534a2b93be0669b76cdb4d5083': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    COVERAGE_WORKFLOW_SHA256: (COVERAGE_WORKFLOW_BASE, FIRECRACKER_RUST_GATE_WORKFLOW_SHA256),
    COVERAGE_WORKFLOW_BADGE_SHA256: (COVERAGE_WORKFLOW_BASE, FIRECRACKER_RUST_GATE_WORKFLOW_SHA256),
    DAEMON_RECOVERY_COVERAGE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    DAEMON_RECOVERY_COVERAGE_WORKFLOW_BADGE_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    EXPLICIT_CLUSTER_COVERAGE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    DOCKER_VOLUME_OWNERSHIP_COVERAGE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    EXPLICIT_CLUSTER_DOCKER_VOLUME_COVERAGE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    MAIN_COVERAGE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    EXPLICIT_CLUSTER_MAIN_COVERAGE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    SETTINGS_UI_COVERAGE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    EXPLICIT_CLUSTER_SETTINGS_UI_COVERAGE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    LIBRARY_CHANNEL_STAGE_COVERAGE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    EXPLICIT_CLUSTER_LIBRARY_CHANNEL_STAGE_COVERAGE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    ARM_PACKAGE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    DEBUG_SMOKE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    ARM_PACKAGE_AND_DEBUG_SMOKE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    EXPLICIT_CLUSTER_ARM_PACKAGE_AND_DEBUG_SMOKE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    RELEASE_CARRIER_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    RELEASE_CARRIER_CLUSTER_VOD_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    WEB_RELEASE_BROWSER_BUDGET_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    RELEASE_CARRIER_CLUSTER_VOD_WITH_WEB_BUDGET_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    OFFICIAL_DAEMON_FIXTURE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    RELEASE_CARRIER_WITH_OFFICIAL_DAEMON_FIXTURE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    OFFICIAL_WAL_BUDGET_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    RELEASE_CARRIER_WITH_WAL_BUDGET_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    OFFICIAL_DAEMON_SHARDS_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    RELEASE_CARRIER_WITH_DAEMON_SHARDS_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    PROMOTION_PARTITIONS_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    RELEASE_CARRIER_WITH_PROMOTION_PARTITIONS_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # Only the instrumented cluster-daemon step inherits the debug stack.
    'a365175e8edf22e9fca313332866e31c47a01cd16f5afde4ae17e98eaebafbc1': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # Only the measured rust_coverage job installs Rust before cache setup.
    'c6f51da478066568a9145eb2432fa0e85cae982f58b6a18b3e1af8a939fc3c3c': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # The SQLite promotion's merge of the plurxd split: the promotion's pinned
    # workflow plus exactly the split's two reviewed additions above.
    '6cc73c1b07ef0af60c1efa024b35d21b783bc1aa87215cd1c6dc4e250d8e46b5': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    RELEASE_CLUSTER_RESOURCE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),    # Only scheduling changes: a `structure` job (scripts/ci-structure-check) gates the
    # jobs that waited on preflight and the final gates require it; the vod_web and
    # transport voter/learner comments name their capacity and cost edges. Preflight and every
    # compile and test step, image and bound are the previous workflow's.
    'daf73c7000869b6ae48d39721b694acdab2777488db21290007aa464b7a76f8a': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # The SQLite promotion on main's structural-gate workflow: daf73c70 plus only
    # the promotion's VOD acceptance server build (--features cluster) and its
    # explicit --server path.
    '1687a6189b55cadf239c15f4750358042547ae703a94f21fdcc74742d61e441a': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    RELEASE_CARRIER_WITH_CLUSTER_RESOURCES_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    PLAYBACK_INFO_BROWSER_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # The crate split's measured rust_coverage workflow (c6f51da4 above) plus
    # only Playback info's playback-info-browser-check step in web_layout.
    PLAYBACK_INFO_ON_SPLIT_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # The SQLite promotion on main's Playback info workflow: main's recipe plus
    # only the promotion's VOD acceptance server build (--features cluster)
    # and its explicit --server path.
    'a957b673579c04e0ed3469d024fdae756bd4e2800b3361e0f5c1ed0ae6b1ed4a': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # #2548 and #2540 landed together: the structure-gated workflow (daf73c70
    # above) plus only Playback info's playback-info-browser-check step in
    # web_layout, which 934b9609 reviewed on the crate split's workflow.
    PLAYBACK_INFO_ON_STRUCTURE_GATE_WORKFLOW_SHA256: (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # That workflow (606a49bf), changed only in three jobs that continue no
    # Rust or Python receipt: `apple`, `android_device` and `package_smoke`
    # lose their unenforced job-level concurrency group, and `package_smoke`
    # passes the pinned toolchain image to its compile as a named build
    # context after logging in to the fleet registry. Preflight and the Rust
    # check jobs are the previous workflow's.
    '8f69132baecf34f77c9326655ad623a107287c612409496d439489fbc898e0bf': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # Main's reviewed carrier workflow (8f69132b above) plus the standalone
    # promotion's clustered VOD acceptance build and explicit server path.
    'd27393ed212aee7f238aa697c45ed7aeb4c5af41ddf23670f95fb32dae2c3297': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # Only the Android APK upload retention changes from 8f69132b. Forgejo
    # rounds one requested day down to zero, stranding queued consumers.
    'da4b0a9860008594c501770dd0372741927fd0590117af86723ab447882f3efe': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # Main's APK retention workflow (da4b0a98 above) plus the promotion's
    # clustered VOD build and explicit server path.
    'f15a7491fadeaee891be886844f6e612b0cf78fe070968208e163aa98268e3dc': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # TV diagnostics now expire separately from the reusable receipt.
    '234a909788dc7657eda142a46091ac4561480b6b34589327d4bc0884c0d40686': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # Only the independent VOD browser job's deadline changes from the
    # preceding workflow. The continued preflight and Rust recipes are unchanged.
    '4cc01c8c55ccbc61905d2bbe61b280fd35564b0111a1b3ca0b473b19402b49b8': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # Workspace coverage uploads the failed campaign log and host receipt from
    # its separate qualification job. The continued preflight and Rust check
    # jobs have the same recipe as 234a9097 above.
    'aec888f25e9066fcebd982512aa6d21bbb9bdf5ceb73696bb32946a5a3a10e6e': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # The light class changes runner placement and container limits for
    # existing small jobs. Main's coverage diagnostics and all job steps
    # are retained.
    'fa94008112857a9b7269658d449cfbb8eb075b916d6f185bfcd6e55af32f0f63': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # The same workflow with rust_compile's image re-pinned to the build that adds
    # the macOS standard library. No other line of ci.yml changes.
    'df3a63961e642410c481713585db8ed22911210e1b2a4b6279079752eac44848': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # The re-pinned workflow above with the VOD browser job's longer deadline.
    # The continued preflight and Rust recipes are unchanged.
    '038d0eb82ba5f47335e812693be8cc6745e1970e431dafabcdc9a7d597cdf014': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
    # First, only scheduling changes: container jobs move to the CI Fleet label classes
    # (ci-fleet-plurx-light-v1, ci-fleet-plurx-heavy-v1). The check job's
    # partitions all select the heavy class; web_layout and vod_web stay, and
    # preflight returns to a high-cpu general runner. That move keeps every
    # compile and test step and image.
    # Then `check` and `cluster_daemon` take a 16 GiB container and end by
    # printing the job's memory use. Every compile and test step is unchanged.
    '19c58f0b1781da8b64aa7ecfa1df1d363be887466ab8ff722a9d857a794c4d6c': (
        DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, DAEMON_RECOVERY_WORKFLOW_SHA256,
    ),
}


# The standalone default requires explicitly opting back into cluster doctests.
# Only this exact coverage step may project onto an already pinned workflow.
CLUSTER_DOCTEST_FEATURE = b' --features plurxd/cluster'
EXPLICIT_CLUSTER_DOCTEST_STEP = (
    b'      - name: Run the non-coverage Rust qualification checks\n'
    b"        if: needs.scope.outputs.measure_coverage == 'true'\n"
    b'        run: |\n'
    b'          make fmt-check spike-lock-check lint test-socket-permission-check\n'
    b'          cargo test --doc --workspace --locked --exclude plurx-cluster-check'
    + CLUSTER_DOCTEST_FEATURE + b' --no-fail-fast\n'
)


def without_full_rust_fixture_storage(raw):
    # These steps belong to the full-suite fallback. The selected Rust
    # continuation and its preflight run the same commands as before.
    start = b'      - name: Prepare durable storage for Rust fixtures\n'
    if start not in raw:
        return raw
    end = b'      - name: Run the non-coverage Rust qualification checks\n'
    check = check_body(raw)
    _, opening, remainder = check.partition(start)
    steps, closing, _ = remainder.partition(end)
    added = opening + steps
    receipts.require(opening and closing and raw.count(start) == 1
                     and hashlib.sha256(added).hexdigest()
                     == '5e3c23133454c3eb7f3c4c9b1c9daf8b20f16ae893997c2f753472fa4518873d',
                     'Unreviewed ordinary source-gate continuation workflow fixture storage')
    original = (
        b'      - name: Run format, Clippy, unit, and SQLite contracts\n'
        b"        if: ${{ !matrix.partition && inputs.workspace_rust_evidence == ''"
        b" && needs.scope.outputs.measure_coverage != 'true' }}\n"
        b'        run: make ci-rust-gate\n'
    )
    return raw.replace(added, original, 1)


def pinned_workflow(raw):
    try:
        recipe_pins.require_reviewed_workflow('ci.yml', raw, baseline=DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE)
    except receipts.ReceiptError:
        return False
    return True


def ci_images(raw):
    return set(re.findall(rb'/plurx-ci@sha256:([0-9a-f]{64})', raw))


def require_same_image(prior, current):
    receipts.require(ci_images(prior) == ci_images(current),
                     'Historical Rust passes were recorded on another CI image')


def continuation_preflight_recipe(raw):
    raw = mirror_guard.historical_recipe(raw)
    pinned = b'SOURCE_GATE_REPAIR_SELECTION_SHA256' in raw and pinned_workflow(raw)
    if pinned:
        receipts.require(ci_images(raw) == {CI_IMAGE}, 'Pinned workflow does not run on the reviewed CI image')
        # Each pin says its recipe still does what this baseline does. A recipe
        # reviewed without that statement is refused here and cuts old passes.
        raw = retention.git_bytes(DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, '.github/workflows/ci.yml')
        receipts.require(raw is not None and hashlib.sha256(raw).hexdigest() == DAEMON_RECOVERY_WORKFLOW_SHA256,
                         'Reviewed uninstrumented coverage baseline is missing')
    raw = without_full_rust_fixture_storage(raw)
    if b'SOURCE_GATE_REPAIR_SELECTION_SHA256' not in raw:
        return raw
    from validation import source_gate_repair as continuation
    workflow_digest = hashlib.sha256(raw).hexdigest()
    if workflow_digest not in COVERAGE_WORKFLOW_BASES and raw.count(EXPLICIT_CLUSTER_DOCTEST_STEP) == 1:
        implicit_step = EXPLICIT_CLUSTER_DOCTEST_STEP.replace(CLUSTER_DOCTEST_FEATURE, b'', 1)
        implicit_workflow = raw.replace(EXPLICIT_CLUSTER_DOCTEST_STEP, implicit_step, 1)
        implicit_digest = hashlib.sha256(implicit_workflow).hexdigest()
        if implicit_digest in COVERAGE_WORKFLOW_BASES:
            workflow_digest = implicit_digest
    if workflow_digest in COVERAGE_WORKFLOW_BASES:
        baseline, baseline_digest = COVERAGE_WORKFLOW_BASES[workflow_digest]
        raw = retention.git_bytes(baseline, '.github/workflows/ci.yml')
        receipts.require(raw is not None and hashlib.sha256(raw).hexdigest() == baseline_digest,
                         'Reviewed uninstrumented coverage baseline is missing')
        workflow_digest = baseline_digest
    receipts.require(workflow_digest in (
        continuation.WORKFLOW_SHA256, FIRECRACKER_RUST_GATE_WORKFLOW_SHA256,
        DAEMON_RECOVERY_WORKFLOW_SHA256,
    ), 'Unreviewed ordinary source-gate continuation workflow')
    original = retention.git_bytes(continuation.PREDECESSOR['head'], '.github/workflows/ci.yml')
    preflight = job_body(raw, 'preflight', 'rust_compile')
    previous = job_body(original, 'preflight', 'rust_compile')
    hdr_guard = (b'      - name: Validate HDR measurement colour conversion\n'
                 b"        if: needs.preflight.outputs.hdr_rgb_retained != 'true'\n")
    hdr_original = b'      - name: Validate HDR measurement colour conversion\n'
    check = check_body(raw)
    expected_check = check_body(original).replace(RETIRED_ROOT_RECOVERY_STEP, b'')
    if b'Run an official Rust partition' in check:
        expected_digest = (DAEMON_RECOVERY_OFFICIAL_RUST_CHECK_SHA256
                           if workflow_digest == DAEMON_RECOVERY_WORKFLOW_SHA256
                           else OFFICIAL_RUST_CHECK_SHA256)
        receipts.require(hashlib.sha256(check).hexdigest() == expected_digest,
                         'Unreviewed official Rust partition job')
    else:
        receipts.require(hdr_guard in check and check.replace(hdr_guard, hdr_original) == expected_check,
                         'Ordinary continuation changed the reviewed Rust recipe')
    raw = raw.replace(preflight, previous).replace(check, expected_check)
    return raw.replace(BASELINE_IMAGE, CI_IMAGE) if pinned else raw


def selected_preflight_projection(raw):
    raw = continuation_preflight_recipe(raw)
    if not any(marker in raw for marker in (
        b'root_ownership_retained', b'NODE_SELECTION', b'formal_worker_refinement_retained', b'apple_native_retained',
    )):
        return raw
    preflight = job_body(raw, 'preflight', 'rust_compile')
    apple = job_body(raw, 'apple', 'android_apks')
    blocks = (preflight,) * 4 + (apple,) * 8
    receipts.require(all(raw.count(selected) == 1 and selected in job
                         for (selected, _), job in zip(SELECTED_PREFLIGHT_BLOCKS, blocks, strict=True)),
                     'Unreviewed selected preflight workflow change or job placement')
    for selected, original in SELECTED_PREFLIGHT_BLOCKS:
        raw = raw.replace(selected, original)
    return raw


def source_gate_workflow_compatible(before, after):
    try:
        from validation import source_gate_repair as continuation
        before = mirror_guard.historical_recipe(before)
        after = mirror_guard.historical_recipe(after)
        if hashlib.sha256(after).hexdigest() == continuation.WORKFLOW_SHA256:
            # This exact reviewed workflow keeps the original Python producer
            # under its ordinary dispatch. Package custody is outside that
            # producer, and enrolled continuation uses a distinct step path.
            continuation_preflight_recipe(after)
            after = retention.git_bytes(continuation.PREDECESSOR['head'], '.github/workflows/ci.yml')
        return metadata_only_workflow(before, selected_preflight_projection(after))
    except receipts.ReceiptError:
        return False


def check_workflow_environment(workflow, expected):
    workflow = selected_preflight_projection(workflow.encode()).decode()
    commands.canonical_job_keys(workflow)
    job = re.search(r'(?s)\n  check:\n.*?(?=\n  cluster_store_(?:legacy|shards):)', workflow)
    global_env = re.findall(r'(?m)^env:\n((?:  [^\n]+\n)+)',workflow)
    roots = re.findall(r'(?m)^[^\s#][^\n]*$', workflow)
    accepted = expected if isinstance(expected, tuple) else (expected,)
    receipts.require(job and job[0].count(SOURCE_GATE_UPLOAD) <= 1
                     and retention.digest(job[0].replace(SOURCE_GATE_UPLOAD, '').encode()) in accepted
                     and roots == ['name: ci', 'on:', 'env:', 'concurrency:', 'jobs:']
                     and global_env == ['  CARGO_TERM_COLOR: always\n']
                     and not re.search(r'(?m)^defaults:',workflow),
                     'Unrecognized workflow or native Rust job execution environment')


def require_native_inputs(inputs):
    receipts.require(all(not inputs.get(key) for key in (
        'retained_units_sha256', 'retained_units_attachment_id',
        'retained_units_attachment_uuid', 'workspace_rust_evidence')),
        'Historical Rust job may not adopt earlier unit outcomes')


def authenticate_native_inputs(api, inputs, binding, repository, prior):
    receipts.require(inputs.get('measure_coverage') in (None, '', False, 'false'),
                     'Coverage qualification is not a native workspace-test producer')
    digest = inputs.get('retained_units_sha256')
    attachment = inputs.get('retained_units_attachment_id')
    uuid = inputs.get('retained_units_attachment_uuid')
    if not any((digest, attachment, uuid)):
        require_native_inputs(inputs)
        return

    # Retaining Android-only commands cannot replace the historical Rust
    # command. Authenticate the producer's actual proof before accepting it.
    receipts.require(binding.get('schema') == 1
                     and not inputs.get('workspace_rust_evidence')
                     and not inputs.get('python_unit_evidence')
                     and isinstance(digest, str) and retention.DIGEST.fullmatch(digest)
                     and isinstance(attachment, str) and attachment.isascii()
                     and attachment.isdecimal() and isinstance(uuid, str),
                     'Historical Rust job may retain only authenticated Android units')
    attachment_id = receipts.positive(int(attachment))
    historical_base = receipts.sha(inputs['promotion_base_sha'])
    current_base = receipts.sha(binding['base_sha'])
    if historical_base != current_base:
        receipts.require(subprocess.run(
            ['git', 'merge-base', '--is-ancestor', historical_base, current_base],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10,
        ).returncode == 0, 'Historical Android evidence base is not an ancestor of current main')

    pr = binding['pull_request']
    raw = retention.attachment_bytes(api, pr, attachment_id, uuid, digest)
    retention.verify_attachment_attestation(api, repository, pr, digest, attachment_id, uuid)
    document = receipts.bounded_json(raw)
    lanes = document.get('lanes')
    receipts.require(document.get('version') == 1 and document.get('source_commit') == prior
                     and document.get('repository') == repository and document.get('pr') == pr
                     and document.get('branch') == binding['head_ref']
                     and document.get('base_sha') == historical_base
                     and document.get('windows_waiver') is None and isinstance(lanes, dict)
                     and lanes and set(lanes) <= {'android_device', 'android_jvm'},
                     'Historical Rust job may retain only authenticated Android units')
    retention.validate(document, prior)


def authenticate(api, descriptor, binding, candidate, *, current_run=None):
    receipts.require(set(descriptor) == {'sha256', 'attachment_id', 'attachment_uuid'},
                     'Unknown workspace continuation descriptor')
    attachment = receipts.positive(descriptor['attachment_id'])
    uuid, digest = descriptor['attachment_uuid'], descriptor['sha256']
    raw = retention.attachment_bytes(api, binding['pull_request'], attachment, uuid, digest)
    record, _, repository, _ = retention.verify_identity(api, raw, digest, binding, candidate, attachment, uuid)
    if record.get('version') == 'workspace-nextest-fel-base-bridge-v1':
        from validation import nextest_base_bridge
        proof = nextest_base_bridge.authenticate(api, record, binding, candidate, repository, current_run=current_run)
        return {**proof, 'digest': digest}
    if record.get('version') == 'workspace-nextest-shards-v1':
        from validation import nextest_shard_continuation as nextest
        proof = nextest.authenticate(api, record, binding, candidate, repository, current_run=current_run)
        return {**proof, 'digest': digest}
    receipts.require(set(record) == {'version','repository','pr','branch','base_sha','source_commit',
                                    'prior','run','job','log_sha256','changes'}
                     and record['version'] == POLICY and record['source_commit'] == candidate,
                     'Rust continuation must bind this exact promotion')
    prior = receipts.sha(record['prior'])
    run_id, job_id = receipts.positive(record['run']), receipts.positive(record['job'])
    run = api.get(f'/actions/runs/{run_id}')
    payload = receipts.bounded_json(run['event_payload'].encode())
    inputs = payload['inputs']
    receipts.require(run['repository']['id'] == repository and run['workflow_id'] == 'ci.yml'
                     and run['trigger_event'] == 'workflow_dispatch' and run['commit_sha'] == prior
                     and run['prettyref'] == record['branch'] and inputs['promotion_head_sha'] == prior
                     and str(record['pr']) == str(inputs['promotion_pr']),
                     'Historical Rust promotion identity differs')
    # Only a Rust job that ran the workspace tests itself can seed a
    # continuation. An older partitioned run has suffixed legs and is refused
    # here. Beside the unit fan-out the job has this name but never logs the
    # workspace test command, so `workspace_targets` refuses it.
    jobs = [j for j in api.pages(f'/actions/runs/{run_id}/jobs')
            if j['name'] == 'Rust unit and SQLite contracts']
    receipts.require(len(jobs) == 1 and jobs[0]['id'] == job_id and jobs[0]['run_id'] == run_id
                     and jobs[0]['repo_id'] == repository and jobs[0]['attempt'] == 1
                     and jobs[0]['status'] in ('success','failure'), 'Original native Rust job differs')
    workflow = retention.git_bytes(prior, '.github/workflows/ci.yml').decode()
    check_workflow_environment(workflow,HISTORICAL_JOBS)
    current = retention.git_bytes(candidate,'.github/workflows/ci.yml')
    check_workflow_environment(current.decode(),CURRENT_JOB)
    require_same_image(workflow.encode(), current)
    commands.authenticate_scope(api, run_id, run, workflow, record, prior, repository)
    authenticate_native_inputs(api, inputs, binding, repository, prior)
    source = api.bytes(f'/actions/jobs/{job_id}/logs')
    receipts.require(retention.digest(source) == record['log_sha256'], 'Original native Rust log changed')
    lines = native.clean_lines(source)
    for value in ('commit-hash: 8bab26f4f68e0e26f0bb7960be334d5b520ea452',
                  'host: x86_64-unknown-linux-gnu', 'release: 1.97.1'):
        receipts.require(value in lines, 'Historical Rust compiler identity is missing')
    targets = native.workspace_targets(source, allow_unfinished_final_target=jobs[0]['status'] == 'failure')
    invalidated = check_changes(record, candidate, targets)
    retained = {target: [name for name, status in row['outcomes'].items()
                         if status == 'pass' and target + '::' + name not in invalidated]
                for target, row in targets.items()}
    observed = {target: sorted(row['outcomes']) for target, row in targets.items()}
    must_pass = {target: [name for name, status in row['outcomes'].items()
                          if status == 'fail' or (status == 'pass' and name not in retained[target])]
                 for target, row in targets.items()}
    for target, row in targets.items():
        if row.get('interrupted_test'):
            observed[target].append(row['interrupted_test'])
            must_pass[target].append(row['interrupted_test'])
    return {'candidate':candidate,'prior':prior,'digest':digest,'retained':retained,
            'observed':observed,'must_pass':must_pass}



def main():
    candidate = receipts.sha(os.environ['GITHUB_SHA'])
    receipts.require(subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip() == candidate,
                     'Rust continuation checkout differs')
    proof = authenticate(retention.runner_api(os.environ),
                         receipts.bounded_json(os.environ['WORKSPACE_RUST_EVIDENCE'].encode()),
                         receipts.bounded_json(os.environ['PROMOTION_BINDING'].encode()), candidate)
    destination = Path('target/validation/workspace-rust-selection.json')
    receipts.atomic_json(destination,proof)
    print('Verified prior Rust passes for', (len(proof['retained_ids']) if 'retained_ids' in proof else sum(map(len, proof['retained'].values()))), 'named target bodies')
    with open(os.environ['GITHUB_OUTPUT'],'a') as output:
        print('provider=' + proof.get('provider', POLICY), file=output)


if __name__ == '__main__':
    main()
