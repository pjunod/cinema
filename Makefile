# Cinema developer tasks. `make` or `make help` shows common workflows.
# CI enters through `scripts/validate`, which composes the same Make targets a
# developer runs. `make validate` is the ordinary local entry point; `make
# check` remains the portable baseline inside it.

CARGO ?= cargo
CARGO_RAW := $(CARGO)
ANDROID_IMAGE ?= plurx-android-build
ANDROID_PLATFORM ?= linux/amd64
ANDROID_DATA_DIR ?=

.DEFAULT_GOAL := help

# Use ##@ for a menu heading and ## after a target to include it in help.
.PHONY: help
help:
	@awk '/^##@ / { heading = substr($$0, 5); next } \
	  /^[[:alnum:]_-]+:.* ## / { \
	    if (heading != "") { \
	      if (shown) print ""; \
	      print heading; \
	      heading = ""; \
	      shown = 1; \
	    } \
	    description = index($$0, " ## "); \
	    printf "  %-24s %s\n", substr($$0, 1, index($$0, ":") - 1), substr($$0, description + 4); \
	  }' $(MAKEFILE_LIST)

##@ Development

.PHONY: build
build: ## Debug build of the whole workspace
	$(CARGO) build --workspace

.PHONY: run
run: ## Run the server (http://localhost:32400)
	$(CARGO) run -p plurxd

.PHONY: fmt
fmt: ## Auto-format all code
	$(CARGO) fmt --all

# The ordinary lane keeps cheap integration contracts alongside unit tests,
# but excludes the separate-process cluster member. Select the cluster backend
# explicitly to keep the existing replicated Store and daemon unit coverage.
# `--no-fail-fast` reports every failing target in one run.
.PHONY: test-socket-permission-check unit unit-core test test-full
test-socket-permission-check: # Verify unit tests may bind loopback mock-server sockets
	@python3 -c 'import socket; listener = socket.socket(); listener.bind(("127.0.0.1", 0)); listener.close()' 2>/dev/null \
		|| { echo >&2 "unit tests require permission to bind local loopback sockets; rerun outside the network-restricted sandbox or grant local-socket access"; exit 1; }

unit: spike-lock-check test-socket-permission-check # Run the fast Rust unit and SQLite contract lane
	$(CARGO) test --workspace --exclude plurx-cluster-check --features plurxd/cluster --no-fail-fast
	$(MAKE) vodencode-restart-check CARGO="$(CARGO_RAW)"

# A focused core run must opt into the replicated-store implementation. The
# workspace lane above selects it through `plurxd/cluster`; a
# bare `cargo test -p plurx-core --lib` does not.
unit-core: override CARGO := PLURX_EXPECT_TEST_COUNT_AT_LEAST=$${PLURX_EXPECT_TEST_COUNT_AT_LEAST:-1100} scripts/require-test-count $(CARGO_RAW)
unit-core: # Run plurx-core with replicated-store tests and enforce the count floor
	$(CARGO) test --locked -p plurx-core --features hiqlite-store --lib

# Shared diagnostics wire, strict privacy schema and hostile-archive regressions.
.PHONY: unit-diagnostics
unit-diagnostics: # Run focused diagnostics schema/archive and web wire tests
	$(CARGO) test --locked -p plurx-core --features hiqlite-store --lib diagnostics::
	node --test tests/web/diagnostics-wire.test.js tests/web/diagnostics-recorder.test.js tests/web/diagnostics-requests.test.js

.PHONY: unit-broker
unit-broker: test-socket-permission-check # Run focused notification broker security and provider contracts
	$(CARGO) test --locked -p plurx-notification-broker

test: unit ## Run the fast Rust unit and SQLite contract tests

test-full: test-socket-permission-check ## Run every Rust test, including replicated and daemon contracts
	$(CARGO) test --workspace \
	  --features plurx-core/hiqlite-contract-tests,plurxd/cluster-integration-tests \
	  --no-fail-fast
	$(MAKE) vodencode-restart-check CARGO="$(CARGO_RAW)"

.PHONY: vodencode-restart-check
# Keep the same package selection as `unit`: selecting only plurxd changes
# dependency feature unification and rebuilds the already-tested daemon. The
# exact filters still execute only the two resource-heavy restart regressions.
vodencode-restart-check: # Run resource-heavy real-FFmpeg restart regressions serially
	$(CARGO) test --locked --workspace --exclude plurx-cluster-check --features plurxd/cluster \
	  vodserve::tests::encoded_vod_vfr_input_is_sampled_on_the_declared_rational_grid \
	  -- --exact --ignored --test-threads=1
	$(CARGO) test --locked --workspace --exclude plurx-cluster-check --features plurxd/cluster \
	  vodserve::tests::encoded_vod_bitmap_burn_restores_cues_that_predate_video_seek_landing \
	  -- --exact --ignored --test-threads=1

.PHONY: clean
clean: ## Remove build artifacts and coverage output
	$(CARGO) clean
	@rm -f lcov.info

.PHONY: hooks
hooks: ## Install the pre-commit (lint) and pre-push (paperwork) hooks, and Ripwire
	@hooks="$$(git rev-parse --git-path hooks)"; mkdir -p "$$hooks"; \
	  install -m 0755 scripts/pre-commit "$$hooks/pre-commit"; \
	  install -m 0755 scripts/pre-push "$$hooks/pre-push"; \
	  echo "Installed $$hooks/pre-commit (make precommit-check) and $$hooks/pre-push (scripts/paperwork)."
	@if perl -e 'alarm 30; exec @ARGV' scripts/ripwire setup >/dev/null 2>&1; then echo "Ripwire is installed (scripts/ripwire find '<words>')."; \
	  else echo "Ripwire setup failed or took over 30 s (offline?); run scripts/ripwire setup when online."; fi
	@echo "Bypass one run with 'git commit --no-verify' or 'git push --no-verify'."

##@ Local checks

.PHONY: fmt-check
fmt-check: ## Verify formatting without changing files
	$(CARGO) fmt --all --check

# Effort branches optimize for integration feedback rather than release
# evidence. Compile every target so production and test-only code must remain
# type-correct, but leave execution to focused local checks and the final
# effort-to-main qualification run.
.PHONY: standalone-graph-check effort-rust-check
standalone-graph-check: ## Prove standalone daemon, controller and tray omit the cluster SDK
	@CARGO="$(CARGO)" scripts/check-standalone-graph

effort-rust-check: fmt-check spike-lock-check standalone-graph-check # Compile standalone and cluster Rust targets
	$(CARGO) check --locked -p plurxd --all-targets
	$(CARGO) check --workspace --locked --all-targets --features plurxd/cluster

# The fast lane's Rust gate. One all-target Clippy pass type-checks everything
# `cargo check --all-targets` does (clippy-driver is rustc plus lints), so the
# separate check pass the lane used to run first compiled the workspace twice.
# The workspace pass turns on cluster-integration-tests, which includes cluster:
# some Linux tests build only with it, and nothing else on a PR compiles them.
# The standalone pass and the macOS type-check each compile three large crates
# in a chain, so either alone keeps one CPU busy; they run at the same time, the
# macOS one in its own target directory (docs/ci/RUST-GATE-IMAGE.md).
.PHONY: fast-rust-gate
fast-rust-gate: fmt-check spike-lock-check standalone-graph-check # Run Clippy for standalone, clustered workspace and vendored Hiqlite, and the macOS type-check
	scripts/run-together \
	  "standalone Clippy" "$(CARGO) clippy --locked -p plurxd --all-targets -- -D warnings" \
	  "macOS type-check" "CARGO='$(CARGO)' scripts/check-macos-cross"
	$(CARGO) clippy --workspace --locked --all-targets --features plurxd/cluster-integration-tests -- -D warnings
	$(MAKE) hiqlite-vendor-clippy

.PHONY: bans-check license-check lint
bans-check: # Reject forbidden duplicate crypto versions and native TLS stacks
	cargo deny check bans

license-check: bans-check # Enforce dependency bans and the license allow-list
	cargo deny check licenses

lint: ## Clippy for standalone and the clustered workspace, warnings are errors
	$(CARGO) clippy --locked -p plurxd --all-targets -- -D warnings
	$(CARGO) clippy --workspace --locked --all-targets --features plurxd/cluster -- -D warnings

# Commits need quick parser and lint feedback, not the test and qualification
# suites. Keep this target separate from `check` and `validate-staged` so adding
# evidence to either gate cannot silently make the local hook slow again.
.PHONY: precommit-check
precommit-check: validation-lint precommit-rust # Run only pre-commit lint and syntax checks
	@scripts/js-check

# Cargo's build directory is shared by every worktree on a machine, so a commit
# that cannot change Clippy's verdict must not queue for it. "Cannot" is the fast
# CI gate's own key: the staged tree has HEAD's (validation/rust_gate.py). Any
# other answer, an error included, runs both.
.PHONY: precommit-rust
precommit-rust:
	@python3 -m validation.rust_gate staged || $(MAKE) --no-print-directory fmt-check lint

.PHONY: rust-check
rust-check: fmt-check lint test # Rust format, lint, and workspace tests

# The fast CI Rust lane owns formatting, Clippy, unit tests, and SQLite
# contracts. Cluster jobs own WAL, replicated Store, topology, and daemon
# contracts. Explicit test features keep those processes out of this lane.
.PHONY: dv-rgb-conversion-check
dv-rgb-conversion-check: # Check HDR measurement colour conversion with an explicitly selected FFmpeg
	@test -n "$(PLURX_FFMPEG)" || { echo >&2 "Set PLURX_FFMPEG to the supported media executable"; exit 1; }
	PLURX_FFMPEG="$(PLURX_FFMPEG)" python3 -m unittest discover -s tests/media -p test_dv_rgb_conversion.py -v

.PHONY: ci-rust-gate
ci-rust-gate: fmt-check spike-lock-check lint test-socket-permission-check # CI Rust gate: format, Clippy, and fast workspace tests
	$(CARGO) test --workspace --locked --exclude plurx-cluster-check --features plurxd/cluster --no-fail-fast
	$(MAKE) vodencode-restart-check CARGO="$(CARGO_RAW)"

# The real mount-namespace exercises for scratch aliasing and mount points
# inside scratch. They call `mount --bind`, so they need CAP_SYS_ADMIN and are
# not part of `check`: a developer without privileges would get a failing
# baseline for a machine capability rather than for the code. Both tests return
# immediately unless PLURX_RUN_BIND_MOUNT_TEST is set, so they are inert
# everywhere else — which is exactly why they need a target that sets it. Run
# this on a privileged Linux host before shipping a change to fs_secure.
.PHONY: bind-mount-check
bind-mount-check: # Privileged Linux: run the opt-in mount-namespace scratch tests
	@test "$$(uname -s)" = Linux || { echo >&2 "bind-mount-check requires Linux"; exit 1; }
	@test "$$(id -u)" -eq 0 || { echo >&2 "bind-mount-check requires root and CAP_SYS_ADMIN"; exit 1; }
	PLURX_RUN_BIND_MOUNT_TEST=1 $(CARGO) test --locked -p plurx-core \
	  fs_secure::tests:: -- --nocapture

# The restart tests that kill a daemon in a PID and mount namespace of its own.
# No CI job runs them: its containers refuse namespaces, and here that is a
# failure, not a skip. BINARY names a prebuilt plurx-core test binary.
.PHONY: container-restart-check
container-restart-check: # Linux with namespaces: run the ignored container restart tests
	CARGO="$(CARGO)" scripts/container-restart-check $(BINARY)

.PHONY: storage-pressure-check
storage-pressure-check: # Root Linux: prove a real ENOSPC cache/scratch device preserves authority
	@test "$$(uname -s)" = Linux || { echo >&2 "storage-pressure-check requires Linux"; exit 1; }
	@test "$$(id -u)" -eq 0 || { echo >&2 "storage-pressure-check requires root and CAP_SYS_ADMIN"; exit 1; }
	PLURX_RUN_STORAGE_PRESSURE_TEST=1 $(CARGO) test --locked -p plurxd --features cluster \
	  a_full_cache_or_scratch_device_never_relocates_authoritative_bytes -- --nocapture

# The bookkeeping rules CI enforces — index rows, mobile versions, infra
# names, Regression-Test lines, route docs — checked in seconds with the fix
# printed beside each failure. The pre-push hook and the fast lane's first job
# run the same script. docs/ci/PAPERWORK.md lists every rule.
.PHONY: paperwork
paperwork: ## Fast bookkeeping checks (index rows, mobile versions, names, Regression-Test) with fixes
	@python3 scripts/paperwork

.PHONY: paperwork-fix
paperwork-fix: ## Apply the derivable paperwork fixes (Markdown host names, index rows) to the working tree
	@python3 scripts/paperwork-fix

.PHONY: history-check
history-check: # Verify every corrective commit has current regression evidence
	@scripts/history-audit --report target/validation/history.json

.PHONY: operations-check
operations-check: # Verify deploy, CI, container, and client shipping contracts
	@python3 -m unittest discover -s tests/operations -p 'test_*.py'

.PHONY: linux-player-check
linux-player-check: # Test the plurx Player launcher against a fake server and a fake mpv (LINUX-PLAYER-PLAN M4); a skipped test fails
	@python3 -B clients/linux-player/packaging/run-tests clients/linux-player/tests

.PHONY: check
check: validation-lint history-check operations-check linux-player-check benchmark-check rust-check ## History + operations + launcher + catalog + benchmark + Rust baseline

.PHONY: spike-lock-check
spike-lock-check: # Prove the isolated spike's lockfile still resolves
	@# `tests/workspaces/hiqlite-m0` is a SEPARATE workspace that path-depends on
	@# plurx-core, so adding a dependency to plurx-core strands its lockfile —
	@# and nothing else in this Makefile touches that workspace, so the first
	@# thing that notices is `cargo clippy --locked` twenty minutes into CI.
	@#
	@# `cargo metadata --locked` resolves without compiling anything: under a
	@# second, and it fails with the same "cannot update the lock file"
	@# message the CI job does. The fix when it fires is one command:
	@#   cargo update --manifest-path tests/workspaces/hiqlite-m0/Cargo.toml --workspace
	@$(CARGO) metadata --locked --manifest-path tests/workspaces/hiqlite-m0/Cargo.toml \
	  --format-version 1 >/dev/null
	@# tests/workspaces/tokenizer-backends depends on no workspace crate, so nothing can
	@# strand its lockfile; checking it here keeps the committed lock honest.
	@$(CARGO) metadata --locked --manifest-path tests/workspaces/tokenizer-backends/Cargo.toml \
	  --format-version 1 >/dev/null

.PHONY: tokenizer-backends
tokenizer-backends: # K-08 M4: onig vs fancy-regex token ids (PLURX_TEST_MINILM_DIR=<pinned tokenizer.json dir>)
	@# plurxd cannot build fancy-regex (candle-core forces tokenizers/onig), so
	@# the comparison builds tokenizers alone, once per backend. Each run checks
	@# the fixture ids against plurxd's recorded ones; PLURX_TEST_TOKENIZER_CORPUS
	@# appends a further corpus to both runs.
	@test -n "$(PLURX_TEST_MINILM_DIR)" || { \
	  echo "set PLURX_TEST_MINILM_DIR to a directory holding the pinned tokenizer.json" >&2; exit 2; }
	@set -e; out=$$(mktemp -d); \
	for backend in onig fancy-regex; do \
	  $(CARGO) run --locked --release --quiet \
	    --manifest-path tests/workspaces/tokenizer-backends/Cargo.toml \
	    --no-default-features --features $$backend -- \
	    "$(PLURX_TEST_MINILM_DIR)" "$$out/$$backend.ids"; \
	done; \
	$(CARGO) tree --locked --manifest-path tests/workspaces/tokenizer-backends/Cargo.toml \
	  --no-default-features --features fancy-regex -e normal,build --prefix none \
	  > "$$out/fancy-regex.tree"; \
	if grep -q '^onig_sys ' "$$out/fancy-regex.tree"; then \
	  echo "the fancy-regex build still compiles onig_sys" >&2; exit 1; fi; \
	cmp "$$out/onig.ids" "$$out/fancy-regex.ids"; \
	echo "tokenizer-backends: onig and fancy-regex ids identical over $$(wc -l < "$$out/onig.ids") inputs; no onig_sys in the fancy-regex graph"; \
	rm -rf "$$out"

.PHONY: hiqlite-spike
hiqlite-spike: # Run the isolated M0 raft/SQLite semantic proof
	$(CARGO) test --locked --manifest-path tests/workspaces/hiqlite-m0/Cargo.toml \
	  --test hiqlite_m0 -- --nocapture

.PHONY: hiqlite-vendor-clippy
hiqlite-vendor-clippy: # Deny warnings in the vendored production snapshot transport
	$(CARGO) clippy --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --lib --no-default-features --features auto-heal,cache,macros,sqlite \
	  -- -D warnings

.PHONY: hiqlite-baseline
hiqlite-baseline: # Measure the manual M0 one-voter cost gate on a quiet host
	$(CARGO) test --release --manifest-path tests/workspaces/hiqlite-m0/Cargo.toml \
	  --test hiqlite_m0 \
	  single_voter_cost_stays_inside_the_m0_budget -- --ignored --exact --nocapture

.PHONY: cluster-wal-check
cluster-wal-check: override CARGO := scripts/require-test-count $(CARGO_RAW)
cluster-wal-check: # Run exact Hiqlite and WAL recovery regressions
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  store::state_machine::sqlite::state_machine::held_entry_contracts::a_full_disk_holds_the_entry_until_it_applies \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  store::state_machine::sqlite::state_machine::held_entry_contracts::a_failure_every_node_shares_is_answered_and_passed \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  store::state_machine::sqlite::state_machine::held_entry_contracts::a_batch_whose_first_statement_fails_is_held \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  store::state_machine::sqlite::state_machine::held_entry_contracts::a_node_holding_an_entry_still_stops \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  store::state_machine::sqlite::state_machine::held_entry_contracts::a_cancelled_startup_releases_the_entry_it_holds \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  store::state_machine::sqlite::state_machine::held_entry_contracts::a_stop_that_cannot_record_the_index_forces_a_rebuild \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  store::state_machine::sqlite::state_machine::held_entry_contracts::a_half_applied_batch_stops_the_node_and_forces_a_rebuild \
	  --lib -- --exact
	PLURX_EXPECT_TEST_COUNT=3 $(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  store::state_machine::sqlite::state_machine::apply_diagnostics::tests:: --lib
	PLURX_EXPECT_TEST_COUNT=2 $(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  store::state_machine::sqlite::state_machine::writer_plan_contracts:: --lib
	PLURX_EXPECT_TEST_COUNT=2 $(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  stages_ --lib
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::frame_io::tests::raw_write_frame_stays_idle_after_transport_recovers_until_an_explicit_flush \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::api::tests::write_ack_variants_are_appended_after_every_deployed_response_ordinal \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::api::tests::write_ack_log_index_is_sent_only_on_a_negotiated_connection \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_server::tests::pre_vote_variants_follow_every_deployed_raft_stream_ordinal \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::management::applied_metrics_tests::a_membership_outcome_waits_for_metrics_that_show_it_applied \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::management::interrupted_promotion_tests::a_retry_finishes_a_promotion_that_stopped_between_its_two_entries \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::management::interrupted_promotion_tests::a_promotion_does_not_return_the_vote_an_interrupted_removal_took \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_server::tests::only_the_exact_header_value_advertises_pre_vote \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::an_older_server_never_receives_a_pre_vote_and_keeps_its_stream \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::an_advertising_server_answers_the_pre_vote_itself \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_server::tests::both_raft_stream_handlers_advertise_and_answer_pre_vote \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::a_local_only_answer_read_from_a_socket_is_refused \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::an_unreachable_peer_gives_no_pre_vote_answer \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::a_reconnect_renegotiates_pre_vote \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::raft_connection_ledger_counts_a_stream_until_its_last_half_drops \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::dropped_healthy_client_is_leased_without_a_new_socket \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::parked_connection_whose_socket_ends_exits_and_is_not_leased \
	  --lib -- --exact
	PLURX_EXPECT_TEST_COUNT=14 $(CARGO) test --locked --manifest-path vendor/openraft/Cargo.toml \
	  --features serde engine::tests::pre_vote_test:: --lib
	PLURX_EXPECT_TEST_COUNT=6 $(CARGO) test --locked --manifest-path vendor/openraft/Cargo.toml \
	  --features serde,storage-v2 core::sm:: --lib
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  proposal_gate::tests::a_closed_gate_admits_nothing_behind_a_proposal_that_never_ends \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  held_entry::tests::entries_refused_one_after_another_are_one_hold \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite-wal/Cargo.toml \
	  reader::tests::a_byte_limit_ends_the_read_and_the_next_one_continues_behind_it \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::frame_io::tests::real_tls_tail_backpressure_completes_for_every_payload_direction \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::frame_io::tests::real_tls_no_backpressure_control_completes_without_an_extra_frame \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::frame_io::tests::frame_completion_flushes_the_underlying_transport \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::frame_io::tests::flush_failure_is_a_failed_frame_write \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::frame_io::tests::permanently_blocked_flush_expires_the_combined_budget \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::frame_io::tests::close_frame_uses_the_short_fixed_budget \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::production_raft_request_writer_flushes_a_snapshot_chunk_through_tls \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::production_raft_writer_reports_flush_failure_to_its_supervisor \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_server::tests::production_raft_response_writer_flushes_serialized_response_through_tls \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_server::tests::production_raft_response_writer_reports_flush_failure_and_closes \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_server::tests::production_prepares_snapshot_status_before_biased_socket_close_drops_unpolled_work \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_server::tests::long_lived_socket_derives_a_fresh_admission_deadline_per_request \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_server::tests::first_snapshot_identity_reports_terminal_status_when_reader_eof_wins \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_server::tests::changed_snapshot_identity_reports_terminal_status_when_reader_eof_wins \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_server::tests::queued_snapshot_status_is_prepared_before_biased_reader_eof \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_server::tests::inbound_snapshot_status_guard_preserves_worker_owned_and_completed_results \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::production_api_request_writer_flushes_serialized_request_through_tls \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::production_api_writer_reports_flush_failure_to_its_supervisor \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::queued_leader_change_wins_before_queued_api_request \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::queued_api_response_wins_before_queued_leader_change \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::queued_api_response_wins_before_leader_during_writer_backpressure \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::leader_handoff_settles_decoded_response_before_failing_unresolved_requests \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::answers_owed_by_the_old_leader_survive_a_leader_handoff \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::an_old_leader_that_never_answers_fails_its_requests_at_the_bound \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::an_old_leader_that_dies_fails_its_requests_at_once \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::stopping_the_manager_settles_and_joins_its_retired_streams \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::answers_owed_by_a_refusing_proxy_survive_the_proxy_handoff \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::a_refusing_proxy_that_answers_after_its_own_recovery_is_heard \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::a_refusing_proxy_that_never_answers_fails_its_requests_at_the_bound \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::dedicated_leader_control_bypasses_application_backlog_during_writer_backpressure \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::proxy_handoff_settles_decoded_response_before_failing_unresolved_requests \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::dropped_caller_still_allows_its_proxy_refusal_to_claim_handoff \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::concurrent_proxy_refusals_coalesce_into_one_endpoint_advance \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::teardown_drained_proxy_refusal_claims_the_socket_handoff \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::teardown_drained_non_proxy_refusal_preserves_terminal_ambiguity \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::api::tests::production_api_response_writer_flushes_serialized_response_through_tls \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::api::tests::production_api_response_writer_reports_flush_failure_and_closes \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features server \
	  server::proxy::stream::tests::production_proxy_response_writer_flushes_serialized_response_through_tls \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::production_raft_reader_reports_malformed_frames \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::raft_transport_debug_logging_exposes_only_bounded_metadata \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::production_api_reader_reports_malformed_frames \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::handshake::tests::silent_peer_cannot_hold_the_server_handshake_open \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::executor_runs_one_queues_one_and_drops_abandoned_queued_work \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::shutdown_reports_running_work_without_cancelling_it \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::cancelled_shutdown_wait_retains_the_executor_handle \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::shutdown_before_submission_is_latched_and_admits_no_work \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::admission_deadline_never_executes_the_timed_out_job \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::accepted_partial_write_finishes_before_same_offset_retry \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::production_snapshot_executor_worker_records_status_around_injected_installer \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::production_snapshot_executor_fifo_status_ignores_later_admission_waiter \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::production_snapshot_executor_ticket_order_survives_reverse_waiter_polling \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::production_snapshot_status_follows_worker_start_after_pre_ticket_deschedule \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::admission_waiter_budget_bounds_cancelled_ticket_retention_and_reports_busy \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::production_shared_executor_retains_abandoned_other_peer_terminal_status \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::snapshot_executor::tests::inbound_result_disposition_distinguishes_mismatch_higher_vote_and_fatal \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::handler_coordinator_consumes_retained_reset_when_request_queue_is_full \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::replacement_socket_drops_cancelled_request_after_consuming_reset \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::live_request_on_stale_socket_requires_reconnect \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::reset_interrupts_write_enqueue_under_backpressure \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::latched_reset_prevents_write_queue_ownership_transfer \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::latched_reader_failure_prevents_write_queue_ownership_transfer \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::shutdown_interrupts_write_enqueue_under_backpressure \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::handler_coordinator_observes_writer_failure_while_reader_is_pending \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::handler_coordinator_treats_writer_panic_as_terminal \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::handler_coordinator_observes_reader_failure_while_writer_is_pending \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::handler_coordinator_treats_reader_panic_as_terminal \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::forced_reset_cleanup_does_not_wait_for_full_writer_queue \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::dropping_connection_off_runtime_keeps_cleanup_owned \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::repeated_connection_failures_return_supervised_tasks_to_baseline \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::production_connection_supervisor_does_not_invent_snapshot_work \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::production_natural_reconnect_advances_physical_socket_epoch_without_reset \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::production_snapshot_catch_up_preserves_physical_socket_epoch_during_interleaving \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::two_client_churn_cannot_overwrite_the_snapshot_connection_owner \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::sqlite_install_snapshot_preserves_mismatch_for_offset_reset \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::cache_install_snapshot_preserves_mismatch_for_offset_reset \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::snapshot_chunk_deadlines_advance_without_renewing_the_transfer_window \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::non_final_snapshot_rpc_uses_hard_ttl_when_it_is_shorter_than_chunk_budget \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::final_install_deadline_latches_once_and_mismatch_restores_transfer_deadline \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::final_install_respects_the_first_rpc_hard_cap_and_transfer_expiry \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::mismatch_cannot_reenter_final_install_after_transfer_expiry \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::watchable_snapshot_deadline_switches_to_the_active_phase \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::simultaneous_final_phase_update_wins_over_stale_transfer_timer \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::production_final_mismatch_restores_transfer_deadline_before_reread \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::production_final_transport_error_retains_final_install_deadline_in_status \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::production_higher_vote_response_never_advances_snapshot_acknowledgement \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::sqlite_full_snapshot_enters_bounded_wrapper \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::cache_full_snapshot_enters_bounded_wrapper \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::advancing_transfer_may_exceed_one_chunk_window_and_finish_before_transfer_expiry \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::unanswered_non_final_rpc_expires_at_chunk_budget_and_resets_socket \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::repeated_mismatch_style_resets_expire_at_the_original_transfer_deadline \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::final_install_may_exceed_chunk_window_but_cannot_renew_install_window \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::stale_snapshot_guard_cannot_clear_a_newer_attempt \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::caller_cancellation_drops_the_active_snapshot_rpc_guard_immediately \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::aborting_snapshot_owner_publishes_attempt_guarded_terminal_status \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::outbound_snapshot_attempt_bounds_identity_before_supervisor_logging \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::outbound_snapshot_identity_is_bounded_before_retention \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::inbound_snapshot_identity_is_bounded_before_retention \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::outbound_attempted_offset_never_rolls_back_within_one_snapshot_attempt \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::bounded_inbound_display_id_cannot_alias_semantic_snapshot_identity \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::snapshot_fingerprint_correlates_raw_identity_across_directions_without_display_aliasing \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::snapshot_fingerprint_is_optional_for_rolling_status_deserialization \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::local_status_distinguishes_receive_ack_install_retry_and_completion \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::receiver_bytes_are_not_reported_as_sender_acknowledgements \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::inbound_progress_is_monotonic_and_new_identity_clears_attempt_state \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::same_peer_inbound_install_and_outbound_transfer_do_not_collide \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::terminal_wrapper_preserves_the_actionable_failure_category \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::specific_terminal_failure_replaces_prior_transient_category \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::outbound_live_socket_counts_the_first_reconnect \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::raft_client::tests::production_supervisor_start_before_snapshot_attempt_counts_first_reconnect \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::stale_inbound_completion_cannot_mutate_newer_snapshot_identity \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::abandoned_inbound_admission_does_not_displace_worker_result \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::terminal_receipt_before_earlier_worker_start_keeps_attempt_ids_monotonic \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::inbound_socket_epoch_and_reconnect_count_are_attempt_local \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::configured_inbound_inter_chunk_deadline_uses_minimum_and_maximum \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::configured_peer_capacity_covers_both_groups_and_directions \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::live_membership_add_remove_churn_rekeys_capacity_and_retired_allowance \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::active_observation_remains_visible_through_deadline_then_expires \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::late_first_snapshot_cannot_resurrect_work_expired_after_its_deadline \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::late_first_snapshot_cannot_resurrect_work_without_a_deadline \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::deadline_less_retry_serializes_its_effective_fallback_stall_boundary \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::live_install_longer_than_five_minutes_remains_visible_through_its_deadline \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::configured_chunk_deadline_controls_awaiting_ack_stall_projection \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::completed_observation_never_projects_as_stalled_and_eventually_expires \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::valid_install_does_not_stall_at_the_chunk_window \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::retired_peers_are_bounded \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  network::management::transport_route_tests::production_transport_route_enforces_auth_and_returns_memory_only_json \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::mgmt::tests::production_transport_client_uses_exact_authenticated_route_and_accepts_404 \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::mgmt::tests::snapshot_transport_peer_tracks_current_raft_membership_for_new_learner \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::mgmt::tests::production_transport_client_rejects_oversized_unframed_response_body \
	  --lib -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::peer_fanout_applies_the_one_second_per_peer_deadline \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::peer_fanout_never_exceeds_the_eight_peer_bound \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::production_collector_labels_directory_overflow_without_probing_it \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::peer_status_cache_is_fresh_for_five_seconds_then_expires \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::full_refresh_cycle_keeps_cache_fresh_and_ages_transport_from_local_cache_time \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::remote_status_freshness_uses_local_monotonic_age_despite_clock_skew \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::stale_peer_sample_uses_local_elapsed_time_and_cannot_become_healthy \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::absent_and_expired_cache_are_unavailable_never_peer_limited \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::membership_status_cache_is_fresh_for_five_seconds_then_expires \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::membership_projection_refresh_is_bounded_and_preserves_last_good_sample \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::long_install_crosses_to_stalled_then_expires_after_the_post_deadline_window \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::cached_fresh_active_transport_stalls_exactly_when_deadline_reaches_zero \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::cached_deadline_less_active_transport_uses_the_producer_fallback_boundary \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::cached_terminal_transport_observation_expires_at_five_minutes \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::transport_projection_uses_local_monotonic_age_despite_remote_clock_skew \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::peer_status_refresh_keeps_strict_cycle_overhead_margin \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::aggregate_request_reads_only_node_owned_projections \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::unclustered_membership_cache_loop_exits_without_refresh_or_retry \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::mutation_preflight_refreshes_roster_directory_and_bounded_peer_observations \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::mutation_preflight_bounds_the_current_membership_read \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::mutation_preflight_ages_local_transport_across_peer_collection \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::planned_outage_lease_blocks_membership_mutation_during_fresh_preflight \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::failed_fresh_preflight_releases_its_planned_outage_lease \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::aborted_fresh_preflight_releases_the_exact_planned_outage_claim \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::cancelled_acquisition_waiter_releases_only_after_ambiguous_outcome_is_known \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::abort_during_drain_cancels_the_guard_owned_local_fence \
	  -- --exact
	$(CARGO) test --locked -p plurxd-cluster --features cluster --lib \
	  serving_fence::tests::unresolved_exact_release_keeps_admissions_fenced_past_the_lease_deadline \
	  -- --exact
	$(CARGO) test --locked -p plurxd-cluster --features cluster --lib \
	  serving_fence::tests::restart_cancellation_cannot_clear_a_maintenance_owned_fence \
	  -- --exact
	$(CARGO) test --locked -p plurxd-cluster --features cluster --lib \
	  serving_fence::tests::delayed_same_owner_cleanup_cannot_clear_a_successor_generation \
	  -- --exact
	$(CARGO) test --locked -p plurxd-cluster --features cluster --lib \
	  serving_fence::tests::overlapping_cleanup_tokens_are_resolved_independently \
	  -- --exact
	$(CARGO) test --locked -p plurxd-cluster --features cluster --lib \
	  serving_fence::tests::confirmed_release_resolves_latch_but_preserves_timed_fence \
	  -- --exact
	$(CARGO) test --locked -p plurxd-cluster --features cluster --lib \
	  serving_fence::tests::confirmed_current_restart_cancel_resolves_a_preexisting_exact_latch \
	  -- --exact
	$(CARGO) test --locked -p plurxd-cluster --features cluster --lib \
	  serving_fence::tests::confirmed_current_restart_cancel_resolves_an_expired_exact_latch \
	  -- --exact
	$(CARGO) test --locked -p plurxd-cluster --features cluster --lib \
	  serving_fence::tests::confirmed_maintenance_exit_resolves_an_expired_exact_latch \
	  -- --exact
	$(CARGO) test --locked -p plurxd-cluster --features cluster --lib \
	  serving_fence::tests::confirmed_maintenance_exit_preserves_a_restart_owned_latch \
	  -- --exact
	$(CARGO) test --locked -p plurxd-cluster --features cluster --lib \
	  serving_fence::tests::stuck_restart_admission_cannot_outlive_the_exact_fence \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::restart_preparation_claims_and_releases_the_replicated_outage_slot \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::cancelled_maintenance_waiter_does_not_cancel_the_owned_commit \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::cancelled_waiter_keeps_the_serialized_operation_gate_with_its_owner \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::cleanup_retry_backoff_is_capped_and_shutdown_interruptible \
	  -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store --lib \
	  cluster::membership::tests::planned_outage_lease_excludes_a_concurrent_production_removal_attempt \
	  -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::released_planned_outage_claim_cannot_be_resurrected_by_a_delayed_write \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::maintenance_and_exact_release_are_safe_in_both_commit_orders \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::ambiguous_operation_acquire_retries_only_while_its_owned_claim_is_live \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::previous_release_lifecycle_writes_cannot_cross_an_outage_lease \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store --lib \
	  cluster::membership::tests::cache_revocation_capability_covers_the_exact_committed_roster_and_rollback \
	  -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::membership_cannot_commit_after_final_roster_read_before_credential_store_write \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::definitive_cache_admin_acquire_release_cycles_leave_no_receipts \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::definitive_cache_admin_singleton_losers_leave_no_receipts \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::zero_after_ambiguous_cache_admin_acquire_advances_watermark \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::ambiguous_cache_admin_acquire_advances_watermark_and_cannot_resurrect \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::repeated_ambiguous_cache_admin_cleanup_keeps_one_bounded_watermark \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::server_commit_response_loss_and_crash_expire_cache_admin_exclusion_conservatively \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::cache_admin_exclusion_is_separate_rolling_safe_and_capability_v4 \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::active_cache_revocation_exclusion_blocks_readiness_without_wall_clock_expiry \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::cache_revocation_capability_keeps_a_joiner_closed_until_self_is_committed \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::rollback_heartbeat_cannot_republish_retired_cache_revocation_capabilities \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::rollback_credential_mutation_is_rejected_before_readiness_refresh \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::three_voter_rolling_upgrade_activates_credential_guard_only_after_full_roster \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::activated_guard_with_live_mutation_lease_is_not_an_activation_candidate \
	  --lib -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::cache_only_admin_proofs_expire_without_sliding_and_refuse_non_admins \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::cache_only_admin_proofs_honor_digest_and_user_invalidation \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::active_revocation_blocks_ticket_publication_until_guard_drop \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::commit_ambiguous_local_mutation_retains_one_bounded_fail_closed_fence \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::replicated_capability_loss_clears_proofs_and_invalidates_in_flight_publication \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::replicated_exclusion_projection_outlives_remote_ttl_and_clock_skew \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::cache_admin_revocation_operation_queue_is_bounded_and_raii_released \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::capability_refresh_error_and_rollback_clear_cache_only_admin_authority \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::automatic_activation_runs_outside_the_membership_projection \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::full_roster_projection_activates_without_a_credential_mutation \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::permanent_activation_stops_the_one_time_worker \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::stuck_automatic_activation_does_not_block_membership_refresh_or_shutdown \
	  -- --exact
	$(CARGO) test --locked -p plurxd --features cluster --lib \
	  startup_tests::console_password_reset_fails_closed_before_any_store_mutation \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::remote_revocation_fence_expires_bounded_and_reinvalidates \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::remote_revocation_fences_have_a_hard_capacity \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::poisoned_proof_cache_fails_closed_for_authentication_and_revocation \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::internal_auth_revocation::tests::digest_and_user_revocation_on_a_invalidate_primed_b_before_success \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::internal_auth_revocation::tests::credential_revocation_uses_the_exact_committed_security_roster \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::internal_auth_revocation::tests::credential_revocation_accepts_more_than_the_diagnostics_probe_limit \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::internal_auth_revocation::tests::membership_added_between_begin_passes_is_fenced_before_store_admission \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::internal_auth_revocation::tests::replicated_membership_exclusion_spans_final_roster_read_and_peer_end \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::internal_auth_revocation::tests::local_apply_ack_wire_version_rejects_pre_barrier_receivers \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::internal_auth_revocation::tests::begin_ack_installs_memory_fence_before_waiting_for_exact_local_apply \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::internal_auth_revocation::tests::cancelled_local_apply_wait_leaves_peer_memory_fence_closed \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::internal_auth_revocation::tests::origin_waits_for_exact_claim_apply_before_observing_added_member \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::internal_auth_revocation::tests::automatic_activation_checks_the_permanent_marker_before_taking_the_gate \
	  -- --exact
	$(CARGO) test --locked -p plurx-core --lib \
	  store::sqlite::users::tests::password_and_session_revocation_roll_back_together_on_delete_failure \
	  -- --exact
	$(CARGO) test --locked -p plurx-core --lib \
	  store::sqlite::users::tests::failed_combined_promotion_never_authorizes_the_old_session \
	  -- --exact
	RUST_MIN_STACK=8388608 $(CARGO) test --locked -p plurx-core \
	  --features cluster-read-cost-validation,hiqlite-contract-tests \
	  --test store_contract \
	  clustered_promotion_requires_the_exact_claim_and_rolls_back_on_token_failure \
	  -- --exact --test-threads=1
	RUST_MIN_STACK=8388608 $(CARGO) test --locked -p plurx-core \
	  --features cluster-read-cost-validation,hiqlite-contract-tests \
	  --test store_contract \
	  login_token_insert_requires_the_verified_password_version \
	  -- --exact --test-threads=1
	$(CARGO) test --locked -p plurx-core --lib \
	  store::sqlite::users::tests::concurrent_admin_demote_and_delete_preserve_one_administrator \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::cache_only_admin_proofs_have_a_hard_capacity \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::logout_revocation_generation_rejects_an_in_flight_store_result \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::user_revocation_generation_rejects_all_in_flight_store_results \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::extract::tests::authentication_and_revocation_callers_bracket_store_work_with_generations \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::production_collector_preserves_private_transport_when_public_listener_is_closed \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::peer_transport_age_retains_request_to_receipt_uncertainty \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::slow_public_probe_cannot_discard_completed_private_transport \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::identity_mismatch_discards_peer_local_state \
	  -- --exact
	$(CARGO) test --locked -p plurxd-http --features cluster --lib \
	  http::cluster_operations::tests::public_transport_fallback_requires_matching_observer_identity \
	  -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  config::tests::snapshot_deadline_durations_are_bounded_before_instant_arithmetic \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core \
	  config::tests::snapshot_install_timeout_is_bounded_and_env_values_are_parsed \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core \
	  config::tests::snapshot_chunk_and_transfer_timeouts_validate_bounds_and_relationship \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core \
	  config::tests::snapshot_budget_env_overrides_are_parsed_and_empty_values_do_not_override \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::operations_peer_directory_preserves_identities_beyond_the_probe_limit \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::operations_peer_query_materializes_only_the_committed_roster \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::cache_admin_revocation_roster_includes_pending_removals_and_fails_on_omission \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::status_protocol_query_materializes_only_the_committed_roster \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::membership::tests::committed_roster_bound_fails_closed_instead_of_truncating \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::migration::tests::production_timing_admits_recovery_after_upgrade_and_clean_rolling_restarts \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-core --features hiqlite-store \
	  cluster::migration::startup_wait_logging_tests::immediate_watermark_errors_cannot_starve_due_startup_log \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/openraft/Cargo.toml --features generic-snapshot-data \
	  network::snapshot_transport::tests::test_chunked_reset_offset_if_snapshot_id_mismatch \
	  --lib -- --exact
	PLURX_EXPECT_TEST_COUNT=18 $(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,macros,sqlite \
	  snapshot_metrics --lib -- --test-threads=1
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,macros,sqlite \
	  client::helpers::tests::configured_leader_probes_do_not_wait_for_the_first_peer \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  client::stream::tests::proxy_failover_cycles_only_through_configured_endpoints \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,listen_notify,macros,sqlite \
	  client::mgmt::tests::remote_shutdown_joins_streams_with_every_endpoint_unavailable \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,macros,sqlite \
	  http_client::tests::management_client_does_not_forward_api_secret_across_redirects \
	  --lib -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite-wal/Cargo.toml \
	  metadata::tests::interrupted_metadata_replacement_keeps_the_previous_record_readable \
	  -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite-wal/Cargo.toml \
	  writer::tests::single_file_snapshot_tail_restores_its_missing_purge_boundary \
	  -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite-wal/Cargo.toml \
	  wal::tests::full_purge_replaces_stale_mmap_and_memo_across_reused_wal_numbers \
	  -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite-wal/Cargo.toml \
	  reader::tests::failed_claimed_range_does_not_poison_the_next_reader_action \
	  -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite-wal/Cargo.toml \
	  reader::tests::log_responses_apply_capacity_one_backpressure_before_the_terminal_result \
	  -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite-wal/Cargo.toml \
	  writer::tests::full_purge_waits_for_an_unmapped_reader_before_reusing_the_wal_path \
	  -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite-wal/Cargo.toml \
	  wal::tests::duplicate_outer_log_id_is_rejected_even_when_the_record_count_matches \
	  -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite-wal/Cargo.toml \
	  wal::tests::suffix_rewrite_renews_the_incarnation_before_memo_reuse \
	  -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite-wal/Cargo.toml \
	  reader::tests::range_spanning_the_retained_floor_streams_only_retained_records \
	  -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite-wal/Cargo.toml \
	  reader::tests::internal_retained_gap_is_a_terminal_error_after_any_prior_records \
	  -- --exact
	$(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,macros,sqlite,validation-test-helpers \
	  store::state_machine::sqlite::state_machine::snapshot_metrics_contracts::validation_apply_resume_cannot_miss_the_registered_waiter \
	  --lib -- --exact
	PLURX_EXPECT_TEST_COUNT=6 $(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  applied_mark::watch_tests --lib
	PLURX_EXPECT_TEST_COUNT=3 $(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  store::state_machine::sqlite::checkpointer::tests --lib

.PHONY: cluster-store-check
# 8 MiB test threads: in a debug build, one poll of the hundred-step replicated
# migration loop needs more than libtest's default 2 MiB, so every test that
# opens a store from an old marker (v47, v65) aborted the whole binary with a
# stack overflow. Release builds are unaffected; this is a debug-frame bound.
cluster-store-check: # Run the Store contracts against SQLite and three voters
	RUST_MIN_STACK=8388608 $(CARGO) test --locked -p plurx-core \
	  --features cluster-read-cost-validation,hiqlite-contract-tests \
	  --test store_contract -- --test-threads=1
	# The only end-to-end test of the schema-lineage bridge: a real three-voter
	# cluster carried from each private and canonical marker to the head.
	RUST_MIN_STACK=8388608 $(CARGO) test --locked -p plurx-core \
	  --features cluster-read-cost-validation,hiqlite-contract-tests \
	  --test schema_lineage_upgrade -- --test-threads=1

.PHONY: cluster-harness-unit-check
cluster-harness-unit-check: # Run the embedded replicated harness unit contracts
	scripts/require-test-count $(CARGO) test --locked -p plurx-cluster-check \
	  tests::a_legacy_launch_retains_the_production_snapshot_policy \
	  --lib -- --exact
	scripts/require-test-count $(CARGO) test --locked -p plurx-cluster-check \
	  tests::a_snapshot_threshold_round_trips_and_reaches_the_launched_voter_config \
	  --lib -- --exact
	scripts/require-test-count $(CARGO) test --locked -p plurx-cluster-check \
	  tests::an_invalid_snapshot_threshold_is_rejected_without_changing_production \
	  --lib -- --exact
	$(CARGO) test --locked -p plurx-cluster-check \
	  --test harness compacted_growth_gate -- --nocapture
	$(CARGO) test --locked -p plurx-cluster-check \
	  topology::tests::topology_artifact -- --nocapture
	$(CARGO) test --locked -p plurx-cluster-check \
	  failure_drills::tests --lib -- --nocapture
	$(CARGO) test --locked -p plurx-cluster-check \
	  named_runner::tests --lib -- --nocapture
	$(CARGO) test --locked -p plurx-cluster-check \
	  storage_evidence::retained_p5_privileged_storage_evidence_matches_the_closed_schema \
	  --lib -- --exact
.PHONY: cluster-harness-nonunit-check
cluster-harness-nonunit-check: # Run actual replicated harness semantic campaigns
	$(CARGO) run --locked -p plurx-cluster-check -- check
	$(CARGO) run --locked -p plurx-cluster-check -- \
	  topology target/validation/cluster-topology-semantic.json 3,4

.PHONY: cluster-harness-check
cluster-harness-check: # Run replicated growth and topology harness contracts
	$(MAKE) cluster-harness-unit-check CARGO="$(CARGO)"
	$(MAKE) cluster-harness-nonunit-check CARGO="$(CARGO)"

.PHONY: cluster-transport-recovery-contracts
cluster-transport-recovery-contracts: # Run transport recovery schemas, validators, and focused regressions
	test "$$(uname -s)" = Linux
	PLURX_EXPECT_TEST_COUNT=91 \
	  PLURX_EXPECT_TEST_NAMES='transport_recovery::tests::writer_exit_after_readiness_fails_the_recovery_promptly,transport_recovery::tests::two_early_acknowledgements_cannot_hide_a_long_recovery_gap,transport_recovery::tests::writer_must_cover_the_end_of_recovery,transport_recovery::tests::whole_recovery_duration_cannot_exceed_the_absolute_deadline,transport_recovery::tests::worst_transfer_duration_covers_the_complete_source_series,transport_recovery::tests::artifact_publication_replaces_stale_bytes_without_exposing_a_partial_result,transport_recovery::tests::owned_async_task_growth_has_no_resource_slack' \
	  scripts/require-test-count $(CARGO) test --locked \
	  -p plurx-cluster-check transport_recovery --lib
	scripts/require-test-count $(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,macros,sqlite \
	  transport_status::tests::owned_async_task_guard_tracks_abort_safe_lifetime \
	  --lib -- --exact
	scripts/require-test-count $(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,macros,sqlite \
	  transport_status::tests::recovery_series_preserves_failed_retry_and_resets_after_completion \
	  --lib -- --exact
	scripts/require-test-count $(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,cache,macros,sqlite \
	  transport_status::tests::outbound_retry_counts_only_when_openraft_issues_the_next_chunk \
	  --lib -- --exact
	scripts/require-test-count $(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,macros,sqlite \
	  transport_status::tests::recovery_series_counts_every_replacement_client_connection_attempt \
	  --lib -- --exact
	scripts/require-test-count $(CARGO) test --locked --manifest-path vendor/hiqlite/Cargo.toml \
	  --no-default-features --features auto-heal,macros,sqlite \
	  network::snapshot_executor::tests::production_snapshot_executor_worker_is_counted_until_joined \
	  --lib -- --exact

ifndef RECOVERY_EXECUTION_ID
RECOVERY_EXECUTION_ID := local-$(shell date +%s)-$(shell sh -c 'echo $$$$')
endif
RECOVERY_OUTPUT_DIR ?= target/validation/transport-recovery/$(RECOVERY_EXECUTION_ID)
RECOVERY_SMOKE_CYCLES ?= 3
RECOVERY_MAX_RUN_SECONDS ?=
RECOVERY_CARGO_PROFILE ?= transport-recovery
RECOVERY_PROFILE_DIR ?= $(if $(filter dev,$(RECOVERY_CARGO_PROFILE)),debug,$(RECOVERY_CARGO_PROFILE))
RECOVERY_BUILD_SHA ?= $(shell git rev-parse HEAD)
RECOVERY_BINARY_ORIGIN := $(origin RECOVERY_BINARY)
RECOVERY_BINARY ?= $(shell $(CARGO) metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"] + "/$(RECOVERY_PROFILE_DIR)/plurx-cluster-check")')
ifeq ($(RECOVERY_BINARY_ORIGIN),command line)
RECOVERY_BUILD = test -x "$(RECOVERY_BINARY)"
else
RECOVERY_BUILD = PLURX_BUILD_SHA="$(RECOVERY_BUILD_SHA)" $(CARGO) build --locked --profile "$(RECOVERY_CARGO_PROFILE)" -p plurx-cluster-check
endif

.PHONY: cluster-transport-recovery-voter-check
cluster-transport-recovery-voter-check: # Run one full 20-cycle voter role with diagnostics
	test "$$(uname -s)" = Linux
	$(RECOVERY_BUILD); \
	  max_runtime=""; if test -n "$(RECOVERY_MAX_RUN_SECONDS)"; then max_runtime="--max-runtime-seconds $(RECOVERY_MAX_RUN_SECONDS)"; fi; \
	  "$(RECOVERY_BINARY)" transport-recovery-role \
	  --role voter --cycles 20 --execution-id "$(RECOVERY_EXECUTION_ID)" \
	  --output "$(RECOVERY_OUTPUT_DIR)/voter-role.json" \
	  --diagnostics-dir "$(RECOVERY_OUTPUT_DIR)/voter-diagnostics" $$max_runtime

.PHONY: cluster-transport-recovery-learner-check
cluster-transport-recovery-learner-check: # Run one full 20-cycle learner role with diagnostics
	test "$$(uname -s)" = Linux
	$(RECOVERY_BUILD); \
	  max_runtime=""; if test -n "$(RECOVERY_MAX_RUN_SECONDS)"; then max_runtime="--max-runtime-seconds $(RECOVERY_MAX_RUN_SECONDS)"; fi; \
	  "$(RECOVERY_BINARY)" transport-recovery-role \
	  --role learner --cycles 20 --execution-id "$(RECOVERY_EXECUTION_ID)" \
	  --output "$(RECOVERY_OUTPUT_DIR)/learner-role.json" \
	  --diagnostics-dir "$(RECOVERY_OUTPUT_DIR)/learner-diagnostics" $$max_runtime

.PHONY: cluster-transport-recovery-smoke
cluster-transport-recovery-smoke: # Run independent three-cycle voter and learner smokes by default
	test "$$(uname -s)" = Linux
	$(RECOVERY_BUILD); \
	  max_runtime=""; if test -n "$(RECOVERY_MAX_RUN_SECONDS)"; then max_runtime="--max-runtime-seconds $(RECOVERY_MAX_RUN_SECONDS)"; fi; \
	  voter_status=0; learner_status=0; \
	  "$(RECOVERY_BINARY)" transport-recovery-role \
	    --role voter --cycles "$(RECOVERY_SMOKE_CYCLES)" \
	    --execution-id "$(RECOVERY_EXECUTION_ID)" \
	    --output "$(RECOVERY_OUTPUT_DIR)/voter-role.json" \
	    --diagnostics-dir "$(RECOVERY_OUTPUT_DIR)/voter-diagnostics" $$max_runtime \
	    || voter_status=$$?; \
	  "$(RECOVERY_BINARY)" transport-recovery-role \
	    --role learner --cycles "$(RECOVERY_SMOKE_CYCLES)" \
	    --execution-id "$(RECOVERY_EXECUTION_ID)" \
	    --output "$(RECOVERY_OUTPUT_DIR)/learner-role.json" \
	    --diagnostics-dir "$(RECOVERY_OUTPUT_DIR)/learner-diagnostics" $$max_runtime \
	    || learner_status=$$?; \
	  test $$voter_status -eq 0; voter_result=$$?; \
	  test $$learner_status -eq 0; learner_result=$$?; \
	  test $$voter_result -eq 0 -a $$learner_result -eq 0

.PHONY: cluster-transport-recovery-check
cluster-transport-recovery-check: cluster-transport-recovery-contracts # Run full local 20+20 qualification and assemble canonical evidence
	test "$$(uname -s)" = Linux
	$(RM) target/validation/cluster-transport-recovery.json
	$(RECOVERY_BUILD); \
	  max_runtime=""; if test -n "$(RECOVERY_MAX_RUN_SECONDS)"; then max_runtime="--max-runtime-seconds $(RECOVERY_MAX_RUN_SECONDS)"; fi; \
	  voter_status=0; learner_status=0; \
	  "$(RECOVERY_BINARY)" transport-recovery-role \
	    --role voter --cycles 20 --execution-id "$(RECOVERY_EXECUTION_ID)" \
	    --output "$(RECOVERY_OUTPUT_DIR)/voter-role.json" \
	    --diagnostics-dir "$(RECOVERY_OUTPUT_DIR)/voter-diagnostics" $$max_runtime \
	    || voter_status=$$?; \
	  "$(RECOVERY_BINARY)" transport-recovery-role \
	    --role learner --cycles 20 --execution-id "$(RECOVERY_EXECUTION_ID)" \
	    --output "$(RECOVERY_OUTPUT_DIR)/learner-role.json" \
	    --diagnostics-dir "$(RECOVERY_OUTPUT_DIR)/learner-diagnostics" $$max_runtime \
	    || learner_status=$$?; \
	  if test $$voter_status -eq 0 -a $$learner_status -eq 0; then \
	    "$(RECOVERY_BINARY)" transport-recovery-assemble \
	      --execution-id "$(RECOVERY_EXECUTION_ID)" \
	      --voter "$(RECOVERY_OUTPUT_DIR)/voter-role.json" \
	      --learner "$(RECOVERY_OUTPUT_DIR)/learner-role.json" \
	      --output target/validation/cluster-transport-recovery.json; \
	  else \
	    exit 1; \
	  fi

.PHONY: cluster-daemon-check
cluster-daemon-check: # Run real-daemon activation, activity and two-node adaptive contracts
	$(CARGO) test --locked -p plurxd --features cluster-integration-tests \
	  --test cluster_activation -- --nocapture
	$(CARGO) test --locked -p plurxd --features cluster-integration-tests \
	  --test cluster_activity -- --nocapture --test-threads=1
	$(CARGO) test --locked -p plurxd --features cluster-integration-tests \
	  --test adaptive_two_node -- --nocapture --test-threads=1

.PHONY: live-tv-hardware-check
live-tv-hardware-check: # Accept Live TV against a real HDHomeRun (set DEVICE=<tuner ipv4>, optional TUNERS=n)
	test -n "$(DEVICE)" || { \
	  echo "set DEVICE to your HDHomeRun's private IPv4, e.g. make live-tv-hardware-check DEVICE=10.42.4.20"; \
	  exit 2; }
	python3 scripts/live-tv-hardware --self-host --device "$(DEVICE)" \
	  --tuners "$(or $(TUNERS),1)" --out target/live-tv-hardware

.PHONY: live-tv-two-node-check
live-tv-two-node-check: # Run the two-node Live TV acceptance cases (needs a host that can bind ports 80 and 5004)
	$(CARGO) test --locked -p plurxd --features cluster-integration-tests \
	  --test live_tv_two_node -- --nocapture --test-threads=1

.PHONY: cluster-campaign-validate
cluster-campaign-validate: # Validate P0c campaign (set CAMPAIGN=.../campaign.json)
	test -n "$(CAMPAIGN)"
	$(CARGO) run --locked -p plurx-cluster-check -- \
	  topology-campaign-validate "$(CAMPAIGN)"

.PHONY: cluster-instrumentation-validate
cluster-instrumentation-validate: # Validate P2f campaign (set CAMPAIGN=.../instrumentation-campaign.json)
	test -n "$(CAMPAIGN)"
	$(CARGO) run --locked -p plurx-cluster-check -- \
	  instrumentation-campaign-validate "$(CAMPAIGN)"

.PHONY: cluster-growth
cluster-growth: # Measure and gate post-coalescer one-voter compacted growth
	$(CARGO) run --locked -p plurx-cluster-check -- growth

##@ Validation

# `make check` remains the mandatory baseline. The validator sits above it:
# the catalog maps changed paths to named behavior contracts and adds the
# surface-specific checks that ordinary Rust compilation cannot see.
.PHONY: validate-help
validate-help: ## Explain the validation workflow and UI golden commands
	@printf '%s\n' \
	  'Functionality-point validation maps changed files to user-visible promises.' \
	  '' \
	  '  make validate-plan    Explain what the staged change selects; run nothing' \
	  '  make validate-staged  Validate the staged change (the normal local loop)' \
	  '  make validate         Validate every point with the commit profile' \
	  '  make validate-full    Add browser, client, and packaging checks' \
	  '  make validate-nightly Exhaustive playback, recovery, bounds, and packaging' \
	  '  make validation-lint  Check the catalog and path ownership only' \
	  '  make history-check    Map every corrective commit to current evidence' \
	  '  make operations-check Pin deploy, CI, container, and ship contracts' \
	  '' \
	  'UI structure uses a reviewed answer key, tests/ui-structure.golden:' \
	  '  make ui-check         Compare structure and enforce accessibility invariants' \
	  '  make ui-golden        Rewrite the answer after an intentional UI change' \
	  '' \
	  'Details: docs/VALIDATION.md'

.PHONY: validation-lint
validation-lint: # Verify every governed file maps to a valid functionality point
	@scripts/validate lint

.PHONY: validate-plan
validate-plan: ## Explain which points and checks the staged diff selects
	@scripts/validate plan --profile commit --staged

.PHONY: validate
validate: ## Run the commit-profile checks for every functionality point
	@scripts/validate run --profile commit --all

.PHONY: validate-staged
validate-staged: ## Run the commit-profile checks selected by the staged diff
	@scripts/validate run --profile commit --staged

.PHONY: validate-full
validate-full: ## Run extended browser, client, and packaging validations
	@scripts/validate run --profile full --all

.PHONY: validate-nightly
validate-nightly: ## Run exhaustive playback, recovery, bounds, clients, UI, and packaging
	@scripts/validate run --profile nightly --all --strict

.PHONY: coverage
coverage: ## Line coverage (installs cargo-llvm-cov on first run); writes lcov.info
	@$(CARGO) llvm-cov --version >/dev/null 2>&1 || $(CARGO) install cargo-llvm-cov
	$(CARGO) llvm-cov --workspace --lcov --output-path lcov.info
	@$(CARGO) llvm-cov --workspace --summary-only

.PHONY: cluster-check
cluster-check: cluster-wal-check cluster-store-check cluster-harness-check cluster-daemon-check ## Run replicated recovery and failure tests

##@ Playback lab

.PHONY: playback-doctor
playback-doctor: ## Check playback-lab codecs, filters, browser, and server binary
	@scripts/playback-lab doctor

.PHONY: playback-fixtures
playback-fixtures: ## Build + ffprobe the deterministic playback corpus
	@scripts/playback-lab fixtures

.PHONY: playback-smoke
playback-smoke: ## Run the risk-weighted end-to-end playback matrix in Chrome
	@scripts/playback-lab run --suite smoke

.PHONY: playback-smoke-safari
playback-smoke-safari: # Run the playback smoke matrix in Safari (macOS)
	@scripts/playback-lab run --suite smoke --browser safari

.PHONY: playback-smoke-edge
playback-smoke-edge: # Run the playback smoke matrix in Microsoft Edge
	@scripts/playback-lab run --suite smoke --browser edge

.PHONY: playback-smoke-firefox
playback-smoke-firefox: # Run the playback smoke matrix in Firefox (needs geckodriver)
	@scripts/playback-lab run --suite smoke --browser firefox

.PHONY: playback-full
playback-full: ## Run every fixture x quality plus playback restart cases
	@scripts/playback-lab run --suite full

.PHONY: playback-stall-recovery
playback-stall-recovery: # Prove one seamless Auto downshift through the accepted bandwidth cliff
	@scripts/playback-lab run --suite stall-recovery \
	  --network-profile 8mbps-to-1.5mbps \
	  --json target/playback-lab/acceptance/auto-cliff.json \
	  --junit target/playback-lab/acceptance/auto-cliff.xml

##@ Cinema and Plex benchmarks

BENCHMARK_CONFIG ?= benchmarks/cinema-plex.example.toml

.PHONY: benchmark-check
benchmark-check: # Test benchmark config, runners, raw schema, percentiles, and ratios
	@python3 -m unittest discover -s tests/benchmark -p 'test_*.py'
	@scripts/cinema-plex-bench validate --config $(BENCHMARK_CONFIG) --require-v1 >/dev/null

.PHONY: benchmark-plan
benchmark-plan: ## Expand the selected A/B corpus and scenario plan without contacting servers
	@scripts/cinema-plex-bench validate --config $(BENCHMARK_CONFIG) --require-v1

.PHONY: benchmark-run
benchmark-run: ## Run the selected real Cinema/Plex A/B config (tokens come from its env names)
	@scripts/cinema-plex-bench run --config $(BENCHMARK_CONFIG)

##@ Web UI

# The layout work rearranges one 6000-line file with no component tests under
# it. `ui-baseline` captures the shipped UI — every registered layout, nine
# routes, two viewports — so a refactor can be *shown* to have changed nothing.
#
# Two tiers, and the difference is the whole design (see the script's header,
# and docs/clients/UI-LAYOUTS-G3-DECISION.md §5/R1). The STRUCTURAL tier —
# tests/ui-structure.golden — is a reviewed answer key designed to be committed
# and enforced by `ui-check`. Nothing in it is a pixel, a path or a clock, so
# it is the same file on every machine. The PIXEL tier stays in
# target/: a PNG hash depends on the Chromium build and on where the fixture
# library sits on disk, so committing it would commit a fact about one laptop
# and go red on every other.
.PHONY: ui-baseline
ui-baseline: # Capture the UI baseline for every layout (both tiers, into target/)
	@scripts/ui-baseline --self-host

# The gate. Fails on any structural drift and prints which layout, which route,
# which viewport and which key moved. It also rejects deterministic a11y defects
# (unnamed controls, broken ARIA references, duplicate ids, and missing alt).
.PHONY: ui-check
ui-check: ## Sweep every layout and fail if the structural golden moved
	@scripts/ui-baseline --self-host --check
	@python3 scripts/live-tv-browser --self-host --out target/live-tv-browser

# Every other web test reads the reporter as text. This one runs it. The M5
# fleet run was the first execution the web control plane ever had, and it
# threw before exchange one on a receiver every browser brand-checks and Node
# does not — with the whole suite green.
.PHONY: control-browser-check
control-browser-check: # Run the shipped playback-control reporter in a real browser
	@scripts/control-reporter-browser-check

# Real focus ownership uses a headed disposable Chromium. Linux lanes supply
# Xvfb; live Router acceptance keeps its explicit synthetic-fixture requirement.
.PHONY: cinema-remote-browser-check
cinema-remote-browser-check: # Run Cinema browser contracts with provisioned Playwright
	@export PLAYWRIGHT_MODULE="$${PLAYWRIGHT_MODULE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/package")')}"; \
		node="$${PLAYWRIGHT_NODE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/node")')}"; \
		if [ "$$(uname -s)" = Linux ]; then set -- xvfb-run -a "$$node"; else set -- "$$node"; fi; \
		"$$@" --test tests/web/cinema-remote-direction.browser.cjs tests/web/cinema-remote.browser.cjs tests/web/cinema-remote-live.browser.cjs tests/web/cinema-remote-couch.browser.cjs tests/web/meridian.browser.cjs tests/web/marquee.browser.cjs tests/web/title-logo.browser.cjs tests/web/item-actions.browser.cjs tests/web/home-shortcuts.browser.cjs

.PHONY: library-rows-browser-check
library-rows-browser-check: # Test grouped library rows and the duplicate-show finder with provisioned Playwright
	@PLAYWRIGHT_MODULE="$${PLAYWRIGHT_MODULE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/package")')}" \
		"$${PLAYWRIGHT_NODE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/node")')}" \
		--test tests/web/library-rows.browser.cjs tests/web/duplicate-shows.browser.cjs

.PHONY: activity-browser-check
activity-browser-check: # Test that Activity keeps opened rows, filters and scroll through refreshes, in a real browser
	@PLAYWRIGHT_MODULE="$${PLAYWRIGHT_MODULE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/package")')}" \
		"$${PLAYWRIGHT_NODE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/node")')}" \
		--test tests/web/activity.browser.cjs

.PHONY: library-channel-stage-browser-check
library-channel-stage-browser-check: # Test that a Library channel play keeps a page stage that Smaller returns to, in a real browser
	@PLAYWRIGHT_MODULE="$${PLAYWRIGHT_MODULE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/package")')}" \
		"$${PLAYWRIGHT_NODE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/node")')}" \
		--test tests/web/library-channel-stage.browser.cjs

.PHONY: subtitle-generation-browser-check
subtitle-generation-browser-check: # Run subtitle setup and attached playback regressions in provisioned Chromium
	@set -eu; \
		pw_module="$${PLAYWRIGHT_MODULE:-}"; pw_node="$${PLAYWRIGHT_NODE:-}"; \
		if [ -z "$$pw_module" ]; then \
			pw_module="$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/package")')" || { echo 'subtitle browser check requires provisioned Python Playwright or PLAYWRIGHT_MODULE' >&2; exit 2; }; \
		fi; \
		if [ -z "$$pw_node" ]; then \
			pw_node="$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/node")')" || { echo 'subtitle browser check requires provisioned Playwright Node or PLAYWRIGHT_NODE' >&2; exit 2; }; \
		fi; \
		[ -x "$$pw_node" ] || { echo 'subtitle browser check: PLAYWRIGHT_NODE must name an executable runtime' >&2; exit 2; }; \
		command -v ffmpeg >/dev/null 2>&1 || { echo 'subtitle browser check requires provisioned FFmpeg with the libx264 encoder' >&2; exit 2; }; \
		fixture_dir="$$(mktemp -d "$${TMPDIR:-/tmp}/plurx-subtitle-browser.XXXXXX")"; \
		trap 'rm -rf "$$fixture_dir"' EXIT HUP INT TERM; \
		ffmpeg -nostdin -v error -f lavfi -i 'color=c=black:s=640x360:r=24:d=120' -f lavfi -i 'anullsrc=r=48000:cl=stereo' -shortest -t 120 -c:a aac -threads 2 -c:v libx264 -preset ultrafast -pix_fmt yuv420p -movflags +faststart "$$fixture_dir/watch.mp4" || { echo 'subtitle browser check could not generate its bounded H.264 fixture' >&2; exit 2; }; \
		PLAYWRIGHT_MODULE="$$pw_module" WATCH_MEDIA="$$fixture_dir/watch.mp4" "$$pw_node" --test --test-concurrency=1 tests/web/subtitle-generation.browser.cjs tests/web/watch-subtitle-generation.browser.cjs tests/web/subtitle-translation.browser.cjs

# Playback info over real local playback: the keyboard, pointer, strip and
# docking path (PLAYBACK-INFO-DESIGN.md §9 item 4). The bounded fixture lives
# in a private mktemp directory under TMPDIR that is removed on exit.
.PHONY: playback-info-browser-check
playback-info-browser-check: # Run Playback info's keyboard, pointer, strip and docking path in provisioned Chromium
	@set -eu; \
		pw_module="$${PLAYWRIGHT_MODULE:-}"; pw_node="$${PLAYWRIGHT_NODE:-}"; \
		if [ -z "$$pw_module" ]; then \
			pw_module="$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/package")')" || { echo 'playback info browser check requires provisioned Python Playwright or PLAYWRIGHT_MODULE' >&2; exit 2; }; \
		fi; \
		if [ -z "$$pw_node" ]; then \
			pw_node="$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/node")')" || { echo 'playback info browser check requires provisioned Playwright Node or PLAYWRIGHT_NODE' >&2; exit 2; }; \
		fi; \
		[ -x "$$pw_node" ] || { echo 'playback info browser check: PLAYWRIGHT_NODE must name an executable runtime' >&2; exit 2; }; \
		command -v ffmpeg >/dev/null 2>&1 || { echo 'playback info browser check requires provisioned FFmpeg with the libx264 encoder' >&2; exit 2; }; \
		fixture_dir="$$(mktemp -d "$${TMPDIR:-/tmp}/plurx-playback-info-browser.XXXXXX")"; \
		trap 'rm -rf "$$fixture_dir"' EXIT HUP INT TERM; \
		fixture="$$fixture_dir/watch.mp4"; \
		ffmpeg -nostdin -v error -y -f lavfi -i 'testsrc2=s=1280x720:r=24:d=120' -f lavfi -i 'sine=frequency=440:sample_rate=48000' -shortest -t 120 -c:a aac -b:a 64k -c:v libx264 -preset veryfast -crf 38 -g 48 -pix_fmt yuv420p -movflags +faststart "$$fixture" || { echo 'playback info browser check could not generate its bounded H.264 fixture' >&2; exit 2; }; \
		PLAYWRIGHT_MODULE="$$pw_module" WATCH_MEDIA="$$fixture" "$$pw_node" --test --test-concurrency=1 tests/web/playback-info-panel.browser.cjs

# Regenerating the golden is a deliberate act that shows up in a git diff, never
# a side effect of a normal run — a golden that rewrites itself asserts nothing.
# Run this when you MEANT to change the UI, then read the diff before committing.
.PHONY: ui-golden
ui-golden: ## Rewrite tests/ui-structure.golden after an intended UI change
	@scripts/ui-baseline --self-host --update

# `make check` cannot see either of these. index.html is include_str!-embedded,
# so a JS syntax error in it compiles, links, passes every Rust test, and then
# serves a blank page; and the theme tables are data, so a token pair that
# fails contrast is not a type error anywhere. Run this on any web change.
.PHONY: effort-web-static-check
effort-web-static-check: # Lint current web source without behavior or browser fixtures
	@scripts/js-check
	@node scripts/web-jsconfig --check
	@scripts/web-types
	@node scripts/web-shape-check
	@scripts/contrast-check --from-index crates/plurxd/src/web/core/theme.js \
		--foregrounds='--text,--muted,--prose,--accent,--good,--warn,--bad' \
		--allow scripts/contrast-allow.txt

.PHONY: media-preparation-browser-check
media-preparation-browser-check: # Focused media-info browser regression (PLAYWRIGHT_MODULE may name an installed Playwright)
	@node --test tests/web/media-preparation.browser.cjs

.PHONY: web-check
web-check: web-unit-check ## Test playback policy, embedded JS, and every shipped theme
	@scripts/web-hls-startup-browser-check
	@scripts/subtitle-readiness-browser-check
	@scripts/js-check
	# Shape, not order: TypeScript's checker (tsc, checkJs) over the same rows,
	# against a per-file baseline that only shrinks. The file list is generated
	# from the shell, so a new row is read the day it is served.
	# docs/clients/WEB-TYPE-CHECKING-AND-PLAYER-DECOMPOSITION.md §3.
	@node tests/web/jsconfig-generated.test.js
	@scripts/web-types
	@node tests/web/player-typedef.test.js
	@scripts/contrast-check --from-index crates/plurxd/src/web/core/theme.js \
		--foregrounds='--text,--muted,--prose,--accent,--good,--warn,--bad' \
		--allow scripts/contrast-allow.txt

.PHONY: web-unit-check
# Every Node test of the web client and its playback policy, with no browser
# and no TypeScript: about two minutes on two cores. The fast lane's web job
# runs exactly this, so a web pull request executes the same tests web-check
# does apart from the two real-browser scripts.
web-unit-check: ## Run every Node web and playback test (no browser)
	@node --test tests/playback/frame-drop-recorder.test.js
	@node --test tests/web/diagnostics-wire.test.js tests/web/diagnostics-recorder.test.js tests/web/diagnostics-requests.test.js
	@node --test tests/web/cinema-remote-browser-support.test.js
	@node --test tests/web/cinema-remote-client.test.js
	@node --test tests/web/offload.test.js
	@node --test tests/web/dv-version-facts.test.js
	@node --test tests/web/enhancement-status.test.js
	@node --test tests/web/cinema-remote-controller.test.js
	@node --test tests/web/cinema-remote-guard.test.js
	@node --test tests/web/cinema-remote-receiver.test.js
	@node --test tests/web/cinema-remote-settings.test.js
	@node --test tests/web/cinema-remote-ui.test.js
	@node --test tests/web/cinema-remote.test.js
	@node tests/playback/web-policy.test.js
	@node --test tests/playback/web-media-recovery.test.js
	@node tests/playback/web-control.test.js
	@node --test tests/playback/seek-control.test.js
	@node --test tests/playback/audio-alternation.test.js
	@node --test tests/playback/prepared-successor-chase.test.js
	@node tests/playback/player-input-contract.test.js
	@node tests/playback/playback-surface-contract.test.js
	@node tests/web/player-dom.test.js
	# A startup that never presented a frame must not post position 0 over a
	# resume point. One failed session used to erase it for good.
	@node --test tests/web/progress-never-presented.test.js
	@node --test tests/web/seek-telemetry.test.js
	# The picture over the seek bar: tile mapping, one load at a time, no part in a seek.
	@node --test tests/web/scrub-preview.test.js
	# Continuous quality: protocol refusals, adapter reservations, fMP4 inspection.
	@node --test tests/web/continuous-quality.test.js tests/web/continuous-adapter.test.js tests/web/continuous-media.test.js
	@node tests/web/nav-keyboard.test.js
	@node tests/web/reader.test.js
	@node tests/web/library-channels.test.js
	@node tests/web/library-rows.test.js
	@node tests/web/live-tv.test.js
	@node tests/web/layout-containment.test.js
	@node tests/web/calm-library.test.js
	@node tests/web/page-read-budget.test.js
	@node --test tests/web/curation-tags.test.js
	@node --test tests/web/home-placement.test.js
	@node --test tests/web/media-preparation.test.js
	@node --test tests/web/binge-model.test.js tests/web/binge-strip.test.js tests/web/up-next.test.js
	@node tests/web/theme-family.test.js
	@node tests/web/meridian.test.js
	@node tests/web/marquee.test.js
	@node tests/web/marquee-contrast.test.js
	@node tests/web/activity-node-names.test.js
	@node tests/web/activity-controls.test.js
	# Activity gap fixes: causes, retry, drain, restored facts and controls.
	@node --test tests/web/activity-gaps.test.js
	# Activity → Watching: viewer's node → via → worker, and who asked whom.
	@node --test tests/web/activity-cluster-path.test.js
	# Activity → Watching: what is served over a share, once, with its title and viewer.
	@node tests/web/activity-shares.test.js
	# Activity → Starts: one row per create, the nodes that did not answer, Index now.
	@node tests/web/activity-starts.test.js
	# Every child process is listed with its priority class and a stop (P-02 §3.2).
	@node tests/web/activity-processes.test.js
	@node tests/web/analysis-node-names.test.js
	@node --test tests/web/analysis-reconciliation.test.js
	@node --test tests/web/analysis-coverage.test.js
	@node tests/web/settings-sections.test.js
	@node --test tests/web/settings-maintenance.test.js
	@node --test tests/web/subtitle-generation.test.js tests/web/subtitle-translation.test.js tests/web/ai-subtitles.test.js
	@node --test tests/web/subtitle-text-translation.test.js tests/web/shared-subtitle-captions.test.js
	@node --test tests/web/caption-controls.test.js
	# HDR10-E appears only for an accepted current-generation processing report.
	@node --test tests/web/dv-processing-badge.test.js
	@node --test tests/web/dv-provenance-rows.test.js
	# The HDR10+ metadata row shows the server's two sub-rows, or nothing.
	@node --test tests/web/hdr10plus-row.test.js
	@node --test tests/web/hdr10plus-delivered.test.js
	# Playback info's page model: applies_to, no placeholder rows, folds, Data availability, sent_stream binding.
	@node --test tests/web/playback-info-panel.test.js
	@node --test tests/web/object-audio-badges.test.js
	# When Playback info says that frames keep dropping: the rule, the sampler and the drawing.
	@node --test tests/web/frame-drop-finding.test.js
	@node --test tests/web/hdr-display-peak.test.js
	# The HDR display claim follows (dynamic-range: high) after boot (Linux Chrome, monitor moves).
	@node --test tests/web/hdr-display-change.test.js
	# Settings → Playback → Open titles in, and the plurx Player handoff (LINUX-PLAYER-PLAN M3).
	@node --test tests/web/linux-player-handoff.test.js
	@node --test tests/web/subtitle-downloads.test.js
	# A cluster fault must reach the panel, not the login page.
	@node tests/web/cluster-recovery-session.test.js
	# An idle-expired sign-in lands on the login page saying why.
	@node tests/web/session-expiry.test.js
	@node tests/web/device-sign-in.test.js
	@node --test tests/web/qr-code.test.js
	# The Transcoding backend buttons send objects, not pre-serialized strings.
	@node --test tests/web/transcoder-backend-requests.test.js tests/web/system-settings.test.js
	@node tests/web/read-after.test.js
	# The validation runner already has this as `web-membership`, but this is
	# the target a web change reaches for, and the Cluster panel is a web
	# surface like any other here. Two seconds.
	@node tests/web/cluster-membership.test.js
	# Cluster features: the banner, the per-node table and the placement evidence.
	@node --test tests/web/cluster-features.test.js
	@node --test tests/web/error-reporter.test.js
	@node --test tests/playback/current-main-effort-quality.test.js
	@node --test tests/playback/frame-diagnostics.test.js
	@node --test tests/playback/server-metrics.test.js
	@node --test tests/playback/server-start.test.js
	@node tests/playback/network-shaping.test.js
	@node --test tests/playback/cq-native-shipping-evidence.test.js
	@node --test tests/playback/preparation-measurement.test.js
	@node --test tests/playback/frame-clock.test.js
	@node --test tests/playback/quality-cancellation.test.js
	# Every tests/{web,playback}/*.test.js is run here or is required by a test
	# that is; tests/operations/test_web_test_inventory.py fails a pull request
	# that adds one this recipe would not run.
	@node --test tests/web/content-analysis-failures.test.js
	@node --test tests/web/dvr-visibility.test.js
	@node --test tests/web/grid-poster-derivatives.test.js
	@node --test tests/web/hls-seek.test.js
	@node --test tests/web/local-search.test.js
	@node --test tests/web/title-logo.test.js
	@node --test tests/web/theater-hero.test.js
	@node --test tests/web/ui-baseline-capture-clamp.test.js
	# The split shell is sixty-five plain scripts in one scope: the order they
	# are served in is a load order. One reads them, one runs them.
	@node --test tests/web/file-context.test.js
	@node --test tests/web/shared-decision.test.js
	@node --test tests/web/shared-libraries.test.js
	@node --test tests/web/resume-position.test.js
	@node --test tests/web/season-air-dates.test.js
	@node --test tests/web/sharing-protocol-cases.test.js
	@node --test tests/web/shared-artwork.test.js
	@node --test tests/web/sharing-management.test.js
	@node tests/web/asset-order.test.js
	@node tests/web/asset-load.test.js
	@node tests/web/asset-layout.test.js
	@node --test tests/web/continuous-media-worker.test.js
	@node --test tests/web/hitch-lifecycle.test.js
	@node --test tests/web/section-nav.test.js
	@node --test tests/web/refused-change-surface.test.js

##@ Packaging and containers

# What a build from this tree stamps into the binary. Keep in step with
# crates/plurxd-version/build.rs — see docs/RELEASING.md.
VERSION := $(shell sed -n '/^\[workspace.package\]/,/^\[/p' Cargo.toml | sed -n 's/^version = "\(.*\)"/\1/p' | head -1)
BUILD_REF := $(shell git describe --tags --always --dirty 2>/dev/null || echo unknown)
BUILD_SHA := $(shell git rev-parse HEAD 2>/dev/null)
# The commit's committer time. Image builds pass it as SOURCE_DATE_EPOCH so the
# binary's built_at stamp and BuildKit's image timestamps are the same on every
# build of one commit (crates/plurxd-version/build_support/source_date.rs).
# The Docker build context excludes `.git`, so the script cannot read it.
#
# Empty for a `-dirty` tree: HEAD's time would date a binary that is not HEAD,
# so the build script falls back to the clock. And `:=`, not `?=`: the image is
# stamped with this checkout's BUILD_REF and BUILD_SHA, so its date comes from
# the same checkout, never from a SOURCE_DATE_EPOCH some other tool left
# exported in the shell. A deliberate override is still
# `make docker SOURCE_DATE_EPOCH=<seconds>`, which Make lets win.
SOURCE_DATE_EPOCH := $(if $(filter %-dirty,$(BUILD_REF)),,$(shell git log -1 --format=%ct 2>/dev/null))
HOST_SHORTNAME := $(shell hostname -s 2>/dev/null || hostname 2>/dev/null || echo unknown-host)
# Public, independently published media assets; mirrors are explicit repository overrides.
PLURX_MEDIA_RUNTIME_REPOSITORY ?= ghcr.io/pjunod/cinema-media-runtime

.PHONY: version
version: ## Print the version and git build stamp a build would report
	@echo "$(VERSION) ($(BUILD_REF))"

.PHONY: docker
# Media tools and drivers are published separately. Application builds always
# consume the immutable runtime base committed in Dockerfile.
# plurx/plurxd:latest is the image the Compose stack runs, so on a configured
# Compose host (deploy/.env) `make docker` builds the variant `make docker-up` would.
docker: ## Build the application on its pinned media runtime
	@set -eu; platform="$${DOCKER_DEFAULT_PLATFORM:-linux/$$(uname -m)}"; \
	case "$$platform" in linux/amd64|linux/x86_64) arch=amd64 ;; linux/arm64|linux/aarch64) arch=arm64 ;; \
	*) echo "Unsupported container platform $$platform" >&2; exit 1 ;; esac; \
	variant="$${PLURXD_VARIANT:-}"; \
	if [ -z "$$variant" ] && [ -f deploy/.env ]; then \
	  variant="$$(cd deploy && python3 ../scripts/plurxd-variant --compose)" || variant=cluster; \
	fi; \
	docker build --target runtime --platform "linux/$$arch" --build-arg PLURXD_VARIANT="$${variant:-standalone}" --build-arg PLURX_MEDIA_RUNTIME_REPOSITORY="$(PLURX_MEDIA_RUNTIME_REPOSITORY)" --build-arg PLURX_BUILD_REF="$(BUILD_REF)" --build-arg PLURX_BUILD_SHA="$(BUILD_SHA)" --build-arg SOURCE_DATE_EPOCH="$(SOURCE_DATE_EPOCH)" -t plurx/plurxd:latest .

.PHONY: container-smoke
container-smoke: docker ## Build, start, probe, restart, re-probe, then back up and restore the container
	@scripts/container-smoke plurx/plurxd:latest
	@scripts/container-restore-smoke plurx/plurxd:latest

# The Compose deploy, as one command that cannot forget the stamp.
#
# `docker compose up -d --build` is what every doc told people to run, and it
# leaves PLURX_BUILD_REF empty — `.git` is outside the build context, so the
# image comes out stamped "unknown" and the running server cannot say which
# commit it is. That was "fixed" once, by teaching compose to forward the
# variable and documenting that deploys must set it. That is not a fix: it
# moves the work onto a human remembering an environment variable every single
# time, and the failure is silent. Nobody remembered, and the System page read
# "(unstamped build)" for weeks of daily deploys.
#
# So make the correct thing the easy thing. Named `docker-up` and not `deploy`
# because deploying plurx is not one thing: bare metal and systemd are equally
# supported (see deploy/README.md), and a target called `deploy` would claim to
# be the way to ship it while quietly meaning only one of the three. Container
# hosts get this; the other two stamp themselves from their own checkout,
# because `.git` is right there.
#
# **`cd deploy` — never `-f deploy/docker-compose.yml` from here.** Passing
# `-f` turns OFF Compose's automatic override discovery, so
# `docker-compose.override.yml` is silently ignored — and that file is where
# every host keeps the things this tracked repo cannot know: the media mounts,
# the GPU device passthrough, the ports. The stack still comes up, which is the
# worst part: it comes up with no media visible ("path does not resolve" on
# every library), no /dev/dri, and the transcoder fallen back to software x264.
# `-f` also moves the project directory to the repo root, so `deploy/.env` stops
# being read on the way past.
#
# Generate one temporary hardware overlay, keeping the selected base and host
# override files. The same COMPOSE_FILE applies to the proof and rollout; the
# trap removes only this invocation's overlay, including on failure.
# Resolve Compose first so shell variables, deploy/.env, defaults, and override
# files are evaluated with the same precedence as the mutation below. The
# checker refuses a health grace shorter than snapshot recovery plus the named
# startup phases before `compose up` can replace a container.
#
# `--emit-start-period` runs first because the readiness grace is half of a
# pair whose other half usually lives somewhere this repository cannot edit —
# a bind-mounted production `plurx.toml`. Requiring an operator to mirror that
# file's snapshot deadline into `deploy/.env` by hand meant the first report of
# a mismatch was a refused deploy on the box, which is exactly what happened.
# So an unset grace is derived from the same deadline the refusal is computed
# from. A grace the operator did write is passed through untouched and still
# refused by name if it is too short: deriving is for the value nobody chose,
# not a way to overrule somebody who chose to fail fast.
.PHONY: docker-startup-budget-check
docker-startup-budget-check: # Prove the resolved Compose startup budget before deployment
	cd deploy && hardware="$$(mktemp "$${TMPDIR:-/tmp}/plurx-hardware.XXXXXX")" \
	  && trap 'rm -f "$$hardware"' EXIT && trap 'exit 130' HUP INT TERM \
	  && compose_files="$$(python3 ../scripts/docker-hardware --output "$$hardware")" \
	  && export COMPOSE_FILE="$$compose_files" COMPOSE_PATH_SEPARATOR=: \
	  && period="$$(python3 ../scripts/validate-docker-startup-budget --emit-start-period)" \
	  && PLURX_HEALTH_START_PERIOD="$$period" python3 ../scripts/validate-docker-startup-budget

# The mutation below is `docker compose build`, then `docker compose up -d`
# through `scripts/replace-server`. The build comes first and on its own: the
# script asks the running server whether the cluster can spare it, and that
# answer is good for two minutes, not for a compile. On 2026-12-25 one build
# that could not start took down two of three voters because nothing asked.
#
# The derived period is computed once and reused for both the proof and the
# mutation, rather than depending on `docker-startup-budget-check` and letting
# each recipe derive its own. A preflight that proves one number while
# `compose up` applies another is not a preflight.
# Build once per commit, not once per host. With PLURX_IMAGE_REPOSITORY set (an
# image repository in any registry the hosts can log in to, e.g. in
# deploy/.env), `scripts/shared-image pull` looks for this exact clean commit's
# `build-<sha>-<arch>` image once the hardware overlay is resolved. It prints
# `use <image id>` when another host already built it (verified, and both
# services resolve through PLURX_IMAGE): that ID is proved and started with
# --no-build instead of compiling. It prints `share <sha>` when this host
# should build and then `shared-image push --expect <sha>` the result for the
# next host, before the replacement, which the cluster may refuse. It prints
# nothing (plain source build, nothing pushed) when the setting is absent, the
# checkout is dirty, or an overlay pins its own image (the Pi runtime).
# `shared-image turn` first makes hosts started together go one after another,
# so the later ones find that image, and `settle` holds a cluster member's turn
# until it is healthy, then removes this host's old `build-` images. `turn` gets
# the build's variables because the preferred builder compiles in there while its
# claim settles; the build below then finds every layer cached. No step can fail
# the deploy.
#
# A signal exits the recipe's shell, not only the command it reached: Ctrl-C
# during the push, whose own failure is ignored, must not go on to replace the
# server.
.PHONY: docker-up
docker-up: ## Build + (re)start Compose after its startup budget passes
	cd deploy && hardware="$$(mktemp "$${TMPDIR:-/tmp}/plurx-hardware.XXXXXX")" \
	  && trap 'rm -f "$$hardware"' EXIT && trap 'exit 130' HUP INT TERM \
	  && period="$$(python3 ../scripts/validate-docker-startup-budget --emit-start-period)" \
	  && compose_files="$$(python3 ../scripts/docker-hardware --prepare-pi --output "$$hardware")" \
	  && export COMPOSE_FILE="$$compose_files" COMPOSE_PATH_SEPARATOR=: \
	  && variant="$$(python3 ../scripts/plurxd-variant --compose)" \
	  && export PLURXD_VARIANT="$$variant" \
	  && PLURX_MEDIA_RUNTIME_REPOSITORY_DEFAULT="$(PLURX_MEDIA_RUNTIME_REPOSITORY)" PLURX_HEALTH_START_PERIOD="$$period" PLURX_BUILD_REF="$(BUILD_REF)" PLURX_BUILD_SHA="$(BUILD_SHA)" SOURCE_DATE_EPOCH="$(SOURCE_DATE_EPOCH)" python3 ../scripts/shared-image turn --pid "$$$$" \
	  && shared="$$(python3 ../scripts/shared-image pull)" \
	  && case "$$shared" in "use "*) export PLURX_IMAGE="$${shared#use }" ;; esac \
	  && PLURX_HEALTH_START_PERIOD="$$period" python3 ../scripts/validate-docker-startup-budget \
	  && case "$$shared" in \
	     "use "*) \
	       PLURX_HEALTH_START_PERIOD="$$period" PLURX_NODE_HOSTNAME="$(HOST_SHORTNAME)" python3 ../scripts/replace-server --no-build --pull never ;; \
	     *) \
	       PLURX_MEDIA_RUNTIME_REPOSITORY_DEFAULT="$(PLURX_MEDIA_RUNTIME_REPOSITORY)" PLURX_HEALTH_START_PERIOD="$$period" PLURX_BUILD_REF="$(BUILD_REF)" PLURX_BUILD_SHA="$(BUILD_SHA)" SOURCE_DATE_EPOCH="$(SOURCE_DATE_EPOCH)" docker compose build \
	         && case "$$shared" in "share "*) python3 ../scripts/shared-image push --expect "$${shared#share }" || true ;; esac \
	         && PLURX_HEALTH_START_PERIOD="$$period" PLURX_NODE_HOSTNAME="$(HOST_SHORTNAME)" python3 ../scripts/replace-server --no-build ;; \
	     esac \
	  && python3 ../scripts/shared-image settle
	@echo "up: $(VERSION) ($(BUILD_REF))"

.PHONY: docker-turn docker-turn-reset
docker-turn: ## Show which host holds the deploy turn
	@python3 scripts/shared-image status
docker-turn-reset: ## Clear the deploy turn, whoever holds it, so the next host goes
	@python3 scripts/shared-image reset

# Fleet voters consume the already-qualified registry image. Pulling is safe
# while the old container is running; the replacement still waits for the
# resolved startup budget proof. That proof reads constants from this checkout,
# so the pulled runtime's immutable image ID must carry the same revision as a
# clean HEAD before the checker is allowed to run. Pin both Compose services to
# that ID for the proof and mutation: neither a moving tag nor an override may
# swap the artifact after it was inspected.
.PHONY: docker-image-up
docker-image-up: ## Pull + (re)start the prebuilt image after its startup budget passes
	cd deploy && hardware="$$(mktemp "$${TMPDIR:-/tmp}/plurx-hardware.XXXXXX")" \
	  && trap 'rm -f "$$hardware"' EXIT && trap 'exit 130' HUP INT TERM \
	  && compose_files="$$(python3 ../scripts/docker-hardware --output "$$hardware")" \
	  && export COMPOSE_FILE="$$compose_files" COMPOSE_PATH_SEPARATOR=: \
	  && image_ref="$$(docker compose config --images plurxd)" \
	  && test -n "$$image_ref" \
	  && docker compose pull plurxd \
	  && image_id="$$(docker image inspect --format '{{.Id}}' "$$image_ref")" \
	  && test -n "$$image_id" \
	  && revision="$$(docker image inspect --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}' "$$image_id")" \
	  && source_revision="$$(git rev-parse HEAD)" \
	  && if test -n "$$(git status --porcelain --untracked-files=no)"; then \
	       echo >&2 "docker-image-up refuses a tracked-dirty checkout because its source cannot prove a published image"; \
	       echo >&2 "commit or stash tracked changes, then check out revision $$revision"; \
	       exit 1; \
	     fi \
	  && if test -z "$$revision" || test "$$revision" = '<no value>'; then \
	       echo >&2 "pulled image $$image_id ($$image_ref) has no org.opencontainers.image.revision label"; \
	       echo >&2 "choose a qualified Plurx image built with PLURX_BUILD_SHA"; \
	       exit 1; \
	     fi \
	  && if test "$$revision" != "$$source_revision"; then \
	       echo >&2 "pulled image $$image_id was built from $$revision, but this checkout is $$source_revision"; \
	       echo >&2 "fetch and check out $$revision, or choose the image published for $$source_revision"; \
	       exit 1; \
	     fi \
	  && resolved_images="$$(PLURX_IMAGE="$$image_id" docker compose config --images plurxd plurx-discovery)" \
	  && set -- $$resolved_images \
	  && if test "$$#" -ne 2 || test "$$1" != "$$image_id" || test "$$2" != "$$image_id"; then \
	       echo >&2 "plurxd and plurx-discovery must both resolve to inspected image $$image_id"; \
	       echo >&2 "resolved images: $$resolved_images"; \
	       exit 1; \
	     fi \
	  && period="$$(PLURX_IMAGE="$$image_id" python3 ../scripts/validate-docker-startup-budget --emit-start-period)" \
	  && PLURX_IMAGE="$$image_id" PLURX_HEALTH_START_PERIOD="$$period" python3 ../scripts/validate-docker-startup-budget \
	  && PLURX_IMAGE="$$image_id" PLURX_HEALTH_START_PERIOD="$$period" PLURX_NODE_HOSTNAME="$(HOST_SHORTNAME)" python3 ../scripts/replace-server --no-build --pull never
	@echo "image up: $(VERSION)"

.PHONY: release-check
release-check: ## Verify the tree is ready to tag the current version
	@test -z "$$(git status --porcelain)" || { echo "working tree is dirty — commit first"; exit 1; }
	@git rev-parse -q --verify "refs/tags/v$(VERSION)" >/dev/null \
	  && { echo "tag v$(VERSION) already exists — bump the version in Cargo.toml"; exit 1; } || true
	@grep -q '^## \[$(VERSION)\]' CHANGELOG.md \
	  || { echo "CHANGELOG.md has no '## [$(VERSION)]' section"; exit 1; }
	@scripts/validate run --profile ci --all --strict
	@echo "Ready: git tag -a v$(VERSION) -m 'v$(VERSION)' && git push && git push --tags"

# Installing the server is one command per platform, and the platform is
# detected rather than asked for. deploy/install does the work; these targets
# exist so `make install` is the answer on every host, and so the answer is
# the same one deploy/README.md prints. INSTALL_FLAGS passes through, e.g.
# `make install INSTALL_FLAGS='--binary ~/Downloads/plurxd'` to skip the build
# or `make install-docker INSTALL_FLAGS=--dry-run` to see the plan first.
INSTALL_FLAGS ?=
PI_SETUP_FLAGS ?=

# Not in CI: builds the Python/Lua frontend twice in disposable containers,
# verifies the package against system mpv and checks byte-identical artifacts.
# Output goes to target/linux-player-deb/, or to PLURX_DEB_OUT.
.PHONY: linux-player-deb
linux-player-deb: ## Build and verify the Cinema frontend .deb against system mpv
	@clients/linux-player/packaging/build-deb.sh

##@ Installation

.PHONY: pi-setup pi-upgrade pi-status pi-uninstall
pi-setup: ## Set up Pi server and HDMI playback (Docker default; native/systemd selectable)
	@python3 deploy/pi-setup install $(PI_SETUP_FLAGS)

pi-upgrade: ## Upgrade an owned Pi installation, preserving its choices and data
	@python3 deploy/pi-setup upgrade $(PI_SETUP_FLAGS)

pi-status: ## Report the Pi installation, runtime and readiness
	@python3 deploy/pi-setup status $(PI_SETUP_FLAGS)

pi-uninstall: ## Remove an owned Pi installation while retaining data and browser profiles
	@python3 deploy/pi-setup uninstall $(PI_SETUP_FLAGS)

.PHONY: install install-linux install-macos install-windows install-docker install-binary uninstall uninstall-docker
install: ## Install the native server and the applicable local GUI tray companion
	@deploy/install auto $(INSTALL_FLAGS)

install-linux: # Install the systemd server and, in GUI sessions, its tray companion
	@deploy/install linux $(INSTALL_FLAGS)

install-macos: # Install the native macOS server and menu bar companion
	@deploy/install macos $(INSTALL_FLAGS)

install-windows: # Install plurxd as the native Windows service (runs deploy/install.ps1)
	@deploy/install windows $(INSTALL_FLAGS)

install-docker: ## Install Compose server and, in Linux GUI sessions, its host tray
	@deploy/install docker $(INSTALL_FLAGS)

install-binary: # Install core binaries and, in GUI sessions, system tray binaries
	@deploy/install binary $(INSTALL_FLAGS)

uninstall: ## Stop and remove the service installed by `make install`; data stays
	@deploy/install auto --uninstall $(INSTALL_FLAGS)

uninstall-docker: ## Bring the Compose stack down; .env, the override file, and data stay
	@deploy/install docker --uninstall $(INSTALL_FLAGS)

##@ Apple builds and tests

.PHONY: desktop-macos-build desktop-macos-test desktop-macos-check
# The tray is built for Apple Silicon only; unit tests execute on the runner's
# own architecture. Separate scratch roots allow parallel make.
desktop-macos-build: # Compile the Apple Silicon macOS server tray without executing tests
	clients/server-tray/macos/build --configuration release \
	  --version "$(VERSION)" --arch arm64 \
	  --scratch "$(CURDIR)/target/desktop-macos/scratch/arm64" \
	  --output "$(CURDIR)/target/desktop-macos/arm64/Plurx Server.app"

desktop-macos-test: # Run native server tray Swift and AppKit unit contracts
	swift test --package-path clients/server-tray/macos \
	  --scratch-path "$(CURDIR)/target/desktop-macos/tests"

desktop-macos-check: desktop-macos-build desktop-macos-test ## Build and test the Apple Silicon macOS server tray

# iPhone and iPad run the exact same build products, so iOS compiles ONCE with
# `build-for-testing` and both destinations replay it with
# `test-without-building` — the third full Swift compile per run was pure
# waste. The shared DerivedData lives at clients/apple/build/DerivedData so CI
# can cache it between runs; a stale or absent cache only costs a rebuild.
APPLE_DERIVED_DATA := build/DerivedData

.PHONY: apple-tv-navigation-test
apple-tv-navigation-test: # Run native remote journeys and retain source-bound screenshots/results
	@output="$${PLURX_TV_NAVIGATION_OUTPUT:-$$(mktemp -d "$${TMPDIR:-/tmp}/plurx-navigation.XXXXXXXX")/result}"; \
	  python3 scripts/apple-tv-navigation-test --output "$$output" \
	  --derived-data "$(CURDIR)/clients/apple/$(APPLE_DERIVED_DATA)"

.PHONY: apple-build
apple-build: ## Compile iOS and tvOS without running simulator tests
# A generic simulator destination builds every simulator architecture, and
# the Intel slice is only for Intel Macs, which no runner or developer uses:
# build the Apple Silicon slice alone. Code under an Intel-only `#if arch(...)`
# is therefore no longer compiled here.
	cd clients/apple && xcodegen generate
	cd clients/apple && xcodebuild -project plurx.xcodeproj -scheme plurx-iOS \
	  -destination "generic/platform=iOS Simulator" \
	  ARCHS=arm64 \
	  -derivedDataPath "$(APPLE_DERIVED_DATA)" \
	  CODE_SIGNING_ALLOWED=NO build
	cd clients/apple && xcodebuild -project plurx.xcodeproj -scheme plurx-tvOS \
	  -destination "generic/platform=tvOS Simulator" \
	  ARCHS=arm64 \
	  -derivedDataPath "$(APPLE_DERIVED_DATA)" \
	  CODE_SIGNING_ALLOWED=NO build

.PHONY: apple-test
apple-test: ## Generate the Xcode project, build each platform once, test every destination
	cd clients/apple && xcodegen generate
	cd clients/apple && xcodebuild -project plurx.xcodeproj -scheme plurx-iOS \
	  -destination "$${APPLE_IOS_SIM:-platform=iOS Simulator,name=iPhone 17 Pro}" \
	  -derivedDataPath "$(APPLE_DERIVED_DATA)" \
	  CODE_SIGNING_ALLOWED=NO build-for-testing
	cd clients/apple && xcodebuild -project plurx.xcodeproj -scheme plurx-iOS \
	  -destination "$${APPLE_IOS_SIM:-platform=iOS Simulator,name=iPhone 17 Pro}" \
	  -derivedDataPath "$(APPLE_DERIVED_DATA)" \
	  CODE_SIGNING_ALLOWED=NO test-without-building
	@if [ -n "$${APPLE_IPAD_SIM:-}" ]; then \
	  cd clients/apple && xcodebuild -project plurx.xcodeproj -scheme plurx-iOS \
	    -destination "$${APPLE_IPAD_SIM}" \
	    -derivedDataPath "$(APPLE_DERIVED_DATA)" \
	    CODE_SIGNING_ALLOWED=NO test-without-building; \
	fi
	cd clients/apple && xcodebuild -project plurx.xcodeproj -scheme plurx-tvOS \
	  -destination "$${APPLE_TVOS_SIM:-platform=tvOS Simulator,name=Apple TV 4K (3rd generation)}" \
	  -derivedDataPath "$(APPLE_DERIVED_DATA)" \
	  CODE_SIGNING_ALLOWED=NO build-for-testing
	cd clients/apple && xcodebuild -project plurx.xcodeproj -scheme plurx-tvOS \
	  -destination "$${APPLE_TVOS_SIM:-platform=tvOS Simulator,name=Apple TV 4K (3rd generation)}" \
	  -derivedDataPath "$(APPLE_DERIVED_DATA)" \
	  CODE_SIGNING_ALLOWED=NO test-without-building

##@ Android client

# CI pre-pulls the image from GHCR keyed on the Dockerfile's hash and sets
# PLURX_ANDROID_IMAGE_READY=1, so two jobs per run stop re-downloading the SDK
# from Google. Anything else — a local build, a cache miss, a fork without
# registry access — falls through to the same docker build as always.
.PHONY: android-image
android-image: # Build the pinned Android build-env image (JDK 25 + SDK)
	@if [ "$${PLURX_ANDROID_IMAGE_READY:-}" = "1" ]; then \
	  echo "android-image: reusing pre-pulled $(ANDROID_IMAGE)"; \
	else \
	  docker build --platform $(ANDROID_PLATFORM) -t $(ANDROID_IMAGE) clients/android; \
	fi

# The Kotlin compiler runs out of process here, so it exits when compilation
# does. Left as a daemon it stays resident, about 2.2 GiB, through the whole
# test task of this one-shot build, and with the native-graphics tests in the
# test worker the job no longer fitted its runner: the Gradle daemon was
# killed 40 s into testDebugUnitTest on both runs that tried (15390, 15535).
# The gradlew line stays as it is: validation reads it from the job log.
.PHONY: android-test
android-test: android-image ## Run Android JVM unit tests + lint in the pinned image
	docker run --rm --platform $(ANDROID_PLATFORM) \
	  -u $$(id -u):$$(id -g) -e HOME=/tmp \
	  -e GRADLE_USER_HOME=/workspace/clients/android/.gradle-validation \
	  -e GRADLE_OPTS=-Dorg.gradle.project.kotlin.compiler.execution.strategy=out-of-process \
	  -v "$(CURDIR)":/workspace -w /workspace/clients/android \
	  $(ANDROID_IMAGE) ./gradlew --no-daemon testDebugUnitTest lintDebug

.PHONY: android-unit-compile-lint
android-unit-compile-lint: android-image # Compile every JVM test source and lint after authenticated unit adoption
	docker run --rm --platform $(ANDROID_PLATFORM) \
	  -u $$(id -u):$$(id -g) -e HOME=/tmp \
	  -e GRADLE_USER_HOME=/workspace/clients/android/.gradle-validation \
	  -v "$(CURDIR)":/workspace -w /workspace/clients/android \
	  $(ANDROID_IMAGE) ./gradlew --no-daemon compileDebugUnitTestKotlin compileDebugUnitTestJavaWithJavac lintDebug
	@if [ "$${RETAIN_JVM_UNITS:-}" = true ]; then \
	  docker run --rm --platform $(ANDROID_PLATFORM) \
	    -u $$(id -u):$$(id -g) -e HOME=/tmp \
	    -e GITHUB_SHA -e PLURX_RETAINED_UNITS \
	    -v "$(CURDIR)":/workspace -w /workspace \
	    $(ANDROID_IMAGE) python3 -m validation.jvm_unit_discovery --verify-adopted \
	      --source-commit "$$(git rev-parse HEAD)"; \
	fi

.PHONY: android-instrumentation-build
android-instrumentation-build: android-image # Build app + test APKs for an emulator/device run
	docker run --rm --platform $(ANDROID_PLATFORM) \
	  -u $$(id -u):$$(id -g) -e HOME=/tmp \
	  -e GRADLE_USER_HOME=/workspace/clients/android/.gradle-validation \
	  -v "$(CURDIR)":/workspace -w /workspace/clients/android \
	  $(ANDROID_IMAGE) ./gradlew --no-daemon assembleDebug assembleDebugAndroidTest

.PHONY: android-instrumentation-run
android-instrumentation-run: # Install and run instrumented tests (set PLURX_ANDROID_SERIAL)
	@test -n "$${PLURX_ANDROID_SERIAL:-}" || { echo "set PLURX_ANDROID_SERIAL to a disposable emulator/device serial"; exit 1; }
	adb -s "$${PLURX_ANDROID_SERIAL}" wait-for-device
	adb -s "$${PLURX_ANDROID_SERIAL}" uninstall tv.plurx.app.test >/dev/null 2>&1 || true
	adb -s "$${PLURX_ANDROID_SERIAL}" uninstall tv.plurx.app >/dev/null 2>&1 || true
	adb -s "$${PLURX_ANDROID_SERIAL}" install -r clients/android/app/build/outputs/apk/debug/app-debug.apk
	adb -s "$${PLURX_ANDROID_SERIAL}" install -r clients/android/app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk
	@mkdir -p target/validation
	@output="$$(adb -s "$${PLURX_ANDROID_SERIAL}" shell am instrument -w \
	  tv.plurx.app.test/androidx.test.runner.AndroidJUnitRunner 2>&1)"; status=$$?; \
	  printf '%s\n' "$$output" | tee target/validation/android-instrumentation.txt; \
	  if [ "$$status" -ne 0 ] || ! printf '%s\n' "$$output" | grep -Eq '^OK \([0-9]+ tests?\)\r?$$'; then \
	    echo "Android instrumentation did not report a passing suite" >&2; \
	    exit 1; \
	  fi

.PHONY: android-instrumentation
android-instrumentation: android-instrumentation-build android-instrumentation-run ## Run UI tests on an explicitly selected disposable device

# The debug build also runs the Google TV feature gate: its merged manifest is
# the release one plus `debugImplementation` test manifests, so a library that
# would make Play hide the app from Google TVs fails here, in the lane's fast
# Android compile, before a release build exists. android-release gates the
# shipped APK again.
.PHONY: android
android: android-image ## Build the Android debug APK for local use
	docker run --rm \
	  --platform $(ANDROID_PLATFORM) \
	  -u $$(id -u):$$(id -g) -e HOME=/tmp \
	  -e GRADLE_USER_HOME=/workspace/clients/android/.gradle-docker \
	  -v "$(CURDIR)":/workspace -w /workspace/clients/android \
	  $(ANDROID_IMAGE) sh -ec './gradlew --no-daemon :app:assembleDebug && python3 /workspace/scripts/android-tv-feature-gate app/build/outputs/apk/debug/app-debug.apk'
	@echo "→ clients/android/app/build/outputs/apk/debug/app-debug.apk"

.PHONY: apk
apk: android # Build the Android debug APK (alias for android)

# The variant that reaches devices. `release` clears `debuggable`, which is
# what `adb shell run-as` follows: while the fleet ran the debug APK, any host
# the device trusted could read the account bearer straight out of
# `files/datastore/plurx.preferences_pb`.
#
# Both keystores and the signing lineage stay on the host, outside the repo
# and image, and are bind-mounted read-only for the one build. Passwords and
# aliases pass by environment variable name rather than appearing in command
# arguments. Gradle first signs with the durable release key; the helper then
# applies the audited lineage and verifies the effective signer at API 28 and
# 36. Any missing input or mismatch fails before publishing an APK.
#
# The image carries no Git and cannot see a worktree's history, so the store
# build number is derived here on the host (`scripts/build-number --release`)
# and handed to Gradle as the plurxVersionCode project property.
#
# The keystore path is resolved to an absolute one before `docker run -v`
# sees it. Docker reads a source that is not absolute as a *volume name*: the
# `plurx-upload.jks` that PUBLISHING.md's `keytool` line leaves in the cwd
# would become an empty named volume, mounted as a directory at
# /signing/upload.jks, and the build would fail on a keystore that exists.
.PHONY: android-release
android-release: android-image ## Build the lineage-signed Android release APK (needs the release and migration signers)
	@test -n "$${PLURX_ANDROID_KEYSTORE:-}" || { echo "set PLURX_ANDROID_KEYSTORE to the upload keystore's path on this host (streamed from the vault, not stored in the repo)"; exit 1; }
	@test -f "$${PLURX_ANDROID_KEYSTORE}" || { echo "PLURX_ANDROID_KEYSTORE=$${PLURX_ANDROID_KEYSTORE} is not a file"; exit 1; }
	@test -f "$${PLURX_ANDROID_OLD_KEYSTORE:-}" || { echo "set PLURX_ANDROID_OLD_KEYSTORE to the audited original signer"; exit 1; }
	@test -f "$${PLURX_ANDROID_LINEAGE:-}" || { echo "set PLURX_ANDROID_LINEAGE to the signed debug-to-release lineage"; exit 1; }
	keystore="$$(cd "$$(dirname "$${PLURX_ANDROID_KEYSTORE}")" && pwd -P)/$$(basename "$${PLURX_ANDROID_KEYSTORE}")" && \
	oldkeystore="$$(cd "$$(dirname "$${PLURX_ANDROID_OLD_KEYSTORE}")" && pwd -P)/$$(basename "$${PLURX_ANDROID_OLD_KEYSTORE}")" && \
	lineage="$$(cd "$$(dirname "$${PLURX_ANDROID_LINEAGE}")" && pwd -P)/$$(basename "$${PLURX_ANDROID_LINEAGE}")" && \
	versioncode="$$(scripts/build-number --release)" && \
	docker run --rm \
	  --platform $(ANDROID_PLATFORM) \
	  -u $$(id -u):$$(id -g) -e HOME=/tmp \
	  -e GRADLE_USER_HOME=/workspace/clients/android/.gradle-docker \
	  -e PLURX_ANDROID_KEYSTORE_PASSWORD -e PLURX_ANDROID_KEY_ALIAS \
	  -e PLURX_ANDROID_KEY_PASSWORD \
	  -e PLURX_ANDROID_OLD_KEYSTORE_PASSWORD -e PLURX_ANDROID_OLD_KEY_ALIAS \
	  -e PLURX_ANDROID_OLD_KEY_PASSWORD -e PLURX_ANDROID_RELEASE_CERT_SHA256 \
	  -e PLURX_ANDROID_KEYSTORE=/signing/upload.jks \
	  -e PLURX_ANDROID_OLD_KEYSTORE=/signing/old.jks \
	  -e PLURX_ANDROID_LINEAGE=/signing/lineage.bin \
	  -e ORG_GRADLE_PROJECT_plurxVersionCode="$$versioncode" \
	  -v "$$keystore":/signing/upload.jks:ro \
	  -v "$$oldkeystore":/signing/old.jks:ro \
	  -v "$$lineage":/signing/lineage.bin:ro \
	  -v "$(CURDIR)":/workspace -w /workspace/clients/android \
	  $(ANDROID_IMAGE) sh -ec './gradlew --no-daemon :app:assembleRelease && python3 /workspace/scripts/sign-android-release && python3 /workspace/scripts/android-tv-feature-gate app/build/outputs/apk/release/app-release.apk'
	@echo "→ clients/android/app/build/outputs/apk/release/app-release.apk"

# Publishing keeps the R8 mapping of every build it serves (plan
# ANDROID-CREDENTIAL-EXPOSURE-AND-RELEASE-BUILD §3.5, F-android-12): the
# release APK is obfuscated, so a device stack trace means nothing without the
# `mapping.txt` of the exact build that produced it, and the next Gradle run
# overwrites that file. It is kept beside the APK as
# `plurx-android-<versionCode>.mapping.txt`, the versionCode read from the
# build's own output-metadata.json rather than from build.gradle.kts. The
# mapping is written before the APK is replaced, so a served APK always has
# one; a republish of the same versionCode with a different mapping moves the
# earlier one aside instead of overwriting it. Only
# /download/plurx-android.apk is served, so the mappings stay private.
ANDROID_OUTPUTS ?= clients/android/app/build/outputs

.PHONY: android-publish
android-publish: android-release ## Build the signed APK + serve it from the web UI (ANDROID_DATA_DIR=/path/to/data)
	@test -n "$(ANDROID_DATA_DIR)" || { echo "set ANDROID_DATA_DIR to the server's data_dir, e.g. make android-publish ANDROID_DATA_DIR=~/.local/share/plurx"; exit 1; }
	@metadata="$(ANDROID_OUTPUTS)/apk/release/output-metadata.json"; \
	  mapping="$(ANDROID_OUTPUTS)/mapping/release/mapping.txt"; \
	  code="$$(sed -n 's/.*"versionCode": *\([0-9][0-9]*\).*/\1/p' "$$metadata" | head -1)"; \
	  test -n "$$code" || { echo "no versionCode in $$metadata; nothing published"; exit 1; }; \
	  test -s "$$mapping" || { echo "no R8 mapping at $$mapping; nothing published (a release APK without its mapping cannot be de-obfuscated)"; exit 1; }; \
	  kept="$(ANDROID_DATA_DIR)/plurx-android-$$code.mapping.txt"; \
	  if [ -e "$$kept" ] && ! cmp -s "$$mapping" "$$kept"; then \
	    aside="$$kept.$$(date +%Y%m%dT%H%M%S)"; \
	    mv "$$kept" "$$aside" && echo "versionCode $$code was published before with a different build; its mapping is kept as $$aside"; \
	  fi; \
	  cp "$$mapping" "$$kept.tmp" && mv "$$kept.tmp" "$$kept" && \
	  cp "$(ANDROID_OUTPUTS)/apk/release/app-release.apk" "$(ANDROID_DATA_DIR)/plurx-android.apk" && \
	  echo "R8 mapping for versionCode $$code -> $$kept"
	@echo "Published -> $(ANDROID_DATA_DIR)/plurx-android.apk (served at /download/plurx-android.apk, no restart needed)"
	@echo "NOTE: retain the verified release key and lineage for every future update."

# Explicit agent navigation setup; no existing target depends on Ripwire.
.PHONY: ripwire-setup ripwire-doctor ripwire-smoke
ripwire-setup:
	./scripts/ripwire setup
ripwire-doctor:
	./scripts/ripwire doctor
ripwire-smoke:
	./scripts/ripwire-smoke

.PHONY: web-shared-artwork-browser-check
web-shared-artwork-browser-check: # Qualify actual Shared artwork decode and retirement in isolated Chromium
	@python3 tests/web/shared-artwork.browser.py

.PHONY: web-shared-library-browser-check
web-shared-library-browser-check: # Check Shared browse, enriched details and player sizes at desktop and phone widths
	@PLAYWRIGHT_MODULE="$${PLAYWRIGHT_MODULE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/package")')}" \
		"$${PLAYWRIGHT_NODE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/node")')}" \
		--test tests/web/shared-libraries.browser.cjs tests/web/shared-watch-stage.browser.cjs tests/web/shared-recovery.browser.cjs

.PHONY: web-binge-browser-check
web-binge-browser-check: # Check binge strip, dialogs and Up next geometry and focus at desktop and phone widths
	@PLAYWRIGHT_MODULE="$${PLAYWRIGHT_MODULE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/package")')}" \
		"$${PLAYWRIGHT_NODE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/node")')}" \
		--test tests/web/binge.browser.cjs

.PHONY: curator-login-browser-check
curator-login-browser-check: # Check cold Curator consent and login in the shipped browser shell
	@PLAYWRIGHT_MODULE="$${PLAYWRIGHT_MODULE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/package")')}" \
		"$${PLAYWRIGHT_NODE:-$$(python3 -c 'import pathlib, playwright; print(pathlib.Path(playwright.__file__).parent / "driver/node")')}" \
		--test tests/web/curator-login.browser.cjs
