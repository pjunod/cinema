# Apple runners — the M4 primary and M3 Max standby

**Status:** live · **Updated:** 2026-12-30

Companion to [CI_TEST_OVERHAUL_PLAN.md](CI_TEST_OVERHAUL_PLAN.md) (what Apple
CI verifies) and [RUNNER-DISK.md](RUNNER-DISK.md) (runner disk maintenance).
This document owns Apple runner preference, outage detection and installation.

## The M4 accepts Apple jobs while it is available

| Role | Forgejo runner | Host | Account | Toolchain |
|---|---|---|---|---|
| Primary | `gha-maca-apple-01` | M4 MacBook Air, `maca` | `githubrunner` | Xcode 27.2, `27B52`, label `xcode-27.2`, until its upgrade; two runner slots |
| Backup | `gha-macb-apple-01` | M3 Max MacBook Pro | `pjunod` | Label `xcode-27.2`; its installed version is unverified |
| Backlog helper | `gha-m5-apple-01` | M5 workstation, `m5` | `plurxci`, not an administrator | Xcode 27.3, `27C47`, label `xcode-27.3`; one runner slot |

The toolchain pin moved from Xcode 27.2 (`27B52`) to Xcode 27.3 (`27C47`) on
2026-12-30, and XcodeGen from 2.46.0 to 2.49.0, because the Apple Macs are being
upgraded to one version. Apple jobs now ask for `xcode-27.3`, a new label.

The Macs move one at a time, in this order:

1. **The M5 first.** It carries `xcode-27.3` and takes the new jobs. It is Paul's
   workstation, so a file on it switches the runner on for a backlog and it is
   off otherwise. It is outside the Raft cluster and outside the standby
   controller, so nothing starts it when jobs queue. Until step 2 is done, a new
   Apple job waits whenever the M5 is off.
2. **Then the M4 Air**, after this pin is on `main`. Until then it keeps Xcode
   27.2 and `xcode-27.2` and works through branches that predate the pin.
3. **Then the M3 Max backup.** Until it is upgraded it cannot stand in for the
   Air on new jobs, so an Air outage leaves only the M5.

The roster in `validation/runner-fleet.toml` states what each Mac carries today;
change a Mac's row when that Mac is upgraded. A runner may carry `xcode-27.3`
only when every line below holds:

| What the job needs | Check on that Mac |
|---|---|
| Xcode 27.3, build `27C47`, at `/Applications/Xcode.app` | `xcodebuild -version` |
| XcodeGen 2.49.0 in `/opt/homebrew/bin` | `xcodegen --version` |
| The tvOS 27.3 simulator runtime (every Apple job with TV journeys) | `python3 -m validation.apple_simulator_runtime tvOS` |
| The iOS 27.3 simulator runtime (`ci.yml` unit tests) | `python3 -m validation.apple_simulator_runtime iOS` |

- **An upgraded Mac must drop `xcode-27.2` in the same edit.** A branch without
  this change still asks for `xcode-27.2` and checks for that Xcode, so on an
  upgraded Mac that kept the old label its job would fail.
- **Old branches wait for an `xcode-27.2` Mac.** The Air serves them until its
  upgrade, and the backup only during an Air outage. After the last such Mac is
  upgraded their jobs wait forever: merge `main` into the branch and request a
  new lane.
- **A 27.2 pass is not evidence for 27.3.** `validation.native_receipts` accepts
  only this pin's label, Xcode and runtime, so each branch runs its journeys
  again once. The compiler, the SDK and the simulator all changed.
- **Homebrew installs only its newest XcodeGen**, which was already 2.49.1 on
  2026-12-30. Install the pinned version from a saved 2.49.0 bottle, and do not
  let `brew upgrade` move it.

The primary's v13.1 configuration uses `runner.labels` in the runner account's
`~/forgejo-runner/config.yml` and keeps its existing registration file. The
standby v13.2 labels live in its `server.connections` entry in
`/opt/homebrew/etc/forgejo-runner/config.yaml`; creating a legacy `.runner` file
there makes that daemon refuse to start. Restart a daemon only while it is idle.
This source change installs, relabels and restarts nothing. The health command
below checks the same pin, so reinstall it on the primary with its upgrade and
not before: the new copy reports a 27.2 primary as unavailable, and the old copy
reports an upgraded one so. Either would start the backup.

Apple jobs keep DerivedData inside their own checkout and reuse it between
that job's build, unit-test and navigation steps. Whole DerivedData is neither
restored nor uploaded by full, effort or main-fast CI: its build database
contains absolute paths, while repeated Forgejo jobs have used different
checkout roots. Path-specific keys would miss those jobs and still upload the
cache. Existing Forgejo cache blobs, Rust caches and tool caches are unchanged.

On 2026-11-01, Paul approved two concurrent fast-lane Apple jobs on the
32 GiB M4 dedicated to CI, bounded by Forgejo runner capacity two. Fast-lane
jobs have no repository-wide heavy-work lock: each owns its checkout,
DerivedData, newly created simulator UUID and run/attempt evidence directory.
The per-PR workflow lock still orders updates to the same pull request.
Full CI's Apple job and Lima ARM64 packaging are not serialized either: the
job-level `plurx-apple-silicon-heavy` group they named was never enforced by
Forgejo and was removed on 2026-12-13
([RUST-TOOLCHAIN-IMAGE.md](RUST-TOOLCHAIN-IMAGE.md)). Full Apple
unit tests still use shared named simulator destinations. The source scheduling
change neither updates runner services nor proves concurrent hardware execution.

Generic iOS and tvOS simulator builds still cover arm64 and x86_64. Toolchain
pins and promotion gates are unchanged by this cache boundary. This
cache boundary does not establish the cause of a compiler failure or qualify a new
candidate; the existing build and native test checks remain required.
The [workflow regression](../../tests/operations/test_apple_tv_navigation_gate.py)
rejects whole-DerivedData transfer in all three workflows and retains their
build commands, pins and scheduling limits.

The Effort Apple compile budget is 45 minutes because it also
builds both macOS tray architectures before generic iOS and tvOS simulators.
Run 5877 exhausted the old 10-minute budget during the first iOS cold build;
that failure establishes neither iOS nor tvOS compilation. Full CI and main
promotion each allow 120 minutes for the Apple job. Full CI runs iPhone,
iPad and tvOS units before the mandatory 35 native journeys. The native XCTest
summary for fast run 5967 (internal 5996) alone lasted 53 minutes 12 seconds
(34 passes and one
guide timeout); that failed-run timing establishes duration, not acceptance.
Full run 5985 (internal 6014) had passed seven journeys, including the guide
in 124.621 seconds, after its unit and build stages. That observation was made
while the job was active, without a terminal outcome. The former
60-minute full-job budget left insufficient room for this measured pipeline.
The per-test 180/240-second limits and all unit/navigation gates remain.

All three carry `self-hosted`, `macOS`, `ARM64`, `lab`, `apple`, and `xcode-27`.
The primary also carries `primary`, and the backup carries `backup`; the M5
carries neither.
Apple workflows additionally require `xcode-27.3`, which a runner gets after
the checks above. Forgejo matches labels; the role
labels do not make its scheduler prefer one runner. The
[standby controller](../../deploy/apple-runner/plurx-apple-standby) enforces
preference by starting the backup daemon only during an outage. Apple jobs request the common labels plus the exact toolchain label.

The controller probes the primary over existing `pjunod` SSH access, with
strict host-key verification and no interactive authentication. The
[primary health command](../../deploy/apple-runner/plurx-apple-primary-health)
requires the M4 runner's launchd service to be running, the active Xcode to
match the workflow pin, and its host to reach Forgejo. A busy primary remains available: the backup never starts merely to
shorten a queue.

## Three failed probes enable the backup; two successful probes drain it

The [configuration](../../deploy/apple-runner/standby.json) waits 20 seconds
between probes and bounds each probe to 12 seconds. Three consecutive failures
start the backup. Two consecutive successes send one `SIGTERM` to it, which
stops polling and permits an active job to finish. The runner's
`shutdown_timeout: 3h` bounds that drain; the controller never force-kills a
job. If the primary fails again during a drain, the existing job finishes
before a new backup daemon starts.

```text
 M4 service running + Forgejo reachable ──▶ M3 standby, no job polling
 three consecutive failed probes       ──▶ M3 starts one Apple job slot
 two consecutive successful probes     ──▶ M3 stops polling, finishes its job
 backup daemon exits                   ──▶ standby, or restart during outage
```

An operator can take the backup out of the pool from
[ci-fleet](http://forge.lan:3000/noirr/ci-fleet) (Drain): that writes the configuration's `pause_marker`,
and while it exists the controller drains the backup the same way and offers no
slot, even during an outage. Resume removes it.

**Limits:** availability is observed from the M3, not from Forgejo's runner
database. A network partition between the two Macs can enable both runners
even if the M4 can still reach Forgejo. A running daemon with invalid
registration credentials can also appear healthy; investigate Forgejo's
runner page if jobs queue despite a successful probe. This setup does not
transfer an interrupted M4 job to the M3. New queued jobs can use the backup;
the interrupted run still follows Forgejo's own failure/retry policy.

## Install the health command on the M4, then the controller on the M3

Install `plurx-apple-primary-health` as root-owned mode `0755` in
`/usr/local/bin` on the M4. Its existing launchd service retains the historical
label `org.forgejo.actions.runner.plurx.gha-maca-apple-01` even though the runner
display name is `gha-maca-apple-01`.

On the M3, stop any directly launched Forgejo daemon and its Homebrew service
before installing the controller. The installer refuses a duplicate daemon.
The existing private runner configuration and token remain in their current
locations; this installation contains no credential.

```bash
sudo deploy/apple-runner/install                 # install the system service
/usr/bin/python3 /usr/local/bin/plurx-apple-standby \
  --config /usr/local/etc/plurx-apple-standby.json --probe  # read primary health
sudo launchctl print system/tv.plurx.apple-standby # verify the controller runs
tail /opt/homebrew/var/log/plurx-apple-standby.log  # read transitions
```

**How to read it:** `primary available` means the primary health command
succeeded. `starting backup daemon` means the third failed probe enabled
polling. `draining backup` means new polling is stopping; a job may still be
finishing. Forgejo shows the backup offline while it is deliberately in
standby. The controller runs as `pjunod`, as authorized for the backup runner;
CI jobs can read that account's files. A system LaunchDaemon survives logout
and reboot while the Mac is awake. It does not prevent laptop sleep.

The [focused tests](../../tests/operations/test_apple_runner_standby.py)
exercise outage/recovery thresholds, busy-primary behavior, daemon restart,
and an active process that finishes its job after a drain signal:

```bash
python3 -m unittest tests.operations.test_apple_runner_standby
```
