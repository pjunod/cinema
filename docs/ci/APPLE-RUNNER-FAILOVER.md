# Apple runners — the M4 primary and M3 Max standby

**Status:** live · **Updated:** 2026-11-01

Companion to [CI_TEST_OVERHAUL_PLAN.md](CI_TEST_OVERHAUL_PLAN.md) (what Apple
CI verifies) and [RUNNER-DISK.md](RUNNER-DISK.md) (runner disk maintenance).
This document owns Apple runner preference, outage detection and installation.

## The M4 accepts Apple jobs while it is available

| Role | Forgejo runner | Host | Account | Toolchain |
|---|---|---|---|---|
| Primary | `gha-maca-apple-01` | M4 MacBook Air, `maca` | `githubrunner` | Xcode 27.2, `27B52`; two runner slots |
| Backup | `gha-macb-apple-01` | M3 Max MacBook Pro | `pjunod` | Xcode 27.2, `27B52` |

The toolchain pin is Xcode 27.2 (`27B52`). The standby's Xcode updated itself
from 27.1 to 27.2 on 2026-10-30, which removed 27.1, so no runner matched the old
pin and every Apple job failed its toolchain check. It was observed on 2026-11-01
with the iOS 27.2 and tvOS 27.2 SDKs. Apple test jobs resolve the standard
simulators for those SDKs from the selected Xcode installation. Provision both
current runtimes on each Apple runner. The primary was brought to the same
Xcode pin on 2026-11-01 and its idle daemon
restarted with capacity two. Its v13.1 configuration uses `runner.labels` in
the runner account's `~/forgejo-runner/config.yml` and keeps its existing
registration file. The standby v13.2 labels live in its `server.connections`
entry in `/opt/homebrew/etc/forgejo-runner/config.yaml`; creating a legacy
`.runner` file there makes that daemon refuse to start. The standby's
`xcode-27.1:host` label became `xcode-27.2:host` there on 2026-11-01, and its
daemon was restarted while idle. This source change installs and restarts
nothing.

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

Both carry `self-hosted`, `macOS`, `ARM64`, `lab`, `apple`, and `xcode-27`.
The primary also carries `primary`, and the backup carries `backup`.
Apple workflows additionally require `xcode-27.2`. Both runners provide that label after the primary
toolchain and runner-account checks on 2026-11-01. Forgejo matches labels; the role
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
