# Service limits, child priorities and build hygiene — implementation plan

**Status:** open — M1 partial, M2, M3, M5, M6 (release profile C), M7 PR 3 and
M8 on `main` since 2026-10-04 (#793); M4, the busy-load readbacks and M7 PR 4
open ·
**Executes:** §4.6 / F-build-4 / F-build-8 /
F-build-11 / F-build-13 from
[ARCHITECTURE-REVIEW-2026-09-20.md](../reviews/ARCHITECTURE-REVIEW-2026-09-20.md)
· **Written:** 2026-09-20 against `main` @ `88a3957a`

**Board:** row on the [work board](../reviews/ARCHITECTURE-REVIEW-2026-09-20-WORKBOARD.md) — claim there before starting; record model and session id there and in the Execution log below.

Companion to [OPERATIONS.md](../OPERATIONS.md) (how the fleet is run) and
[RUST-TEST-EXECUTION-POLICY.md](RUST-TEST-EXECUTION-POLICY.md) (which lane
the ffmpeg change in §3.4 lands in). Read review §4.6 and §0's release
profile paragraph, then assessment corrections 18 and rows `4.6`,
`F-build-ops-codehealth-4/8/11/13`, then this document. Five threads
(systemd unit · child priorities · CI ffmpeg · Dockerfile and release
profile · fuzz); each thread's milestones are ordered by their own
"observe first" step, the threads are independent. Line numbers are from
`88a3957a`; re-verify by function name.

The standing instruction: **if a step seems to require changing the
process-supervision contract (`spawn_job_owned`, `kill_on_drop`, the
reap-before-signal select), the scratch-path layout under the data
directory, or `panic = "unwind"`, stop and flag it.** Each directive below
is added beside those mechanisms, validated, and reverted if it breaks
realtime delivery; none replaces them.

**Correction to the review:** two. (1) §4.6 says `plurxd.service` has
"nothing else" beyond three hardening lines; it also has `ReadWritePaths=/var/lib/plurx`
(`deploy/plurxd.service:30`), which is what makes `ProtectSystem=strict`
workable and what any `PrivateTmp` or `ReadOnlyPaths` change has to be
checked against. (2) The `Dockerfile` copies the pinned `rust-toolchain.toml`
into the build context (`COPY . .`, `:15`) and `rustup`-managed `cargo`
honours it, so the compiler is pinned; the float in `rust:1-bookworm` is
the Debian system-library layer and the `rust:` image's own `rustup`
version (assessment 4.6) — this plan pins the image by digest for that
reason and says so in the file.

---

## 1. Objective

1. `plurxd.service` and `docker-compose.yml` carry explicit file-descriptor,
   task, OOM and namespace limits, each set from an observed fleet value
   and validated against a realtime playback run before it stays.
2. ffmpeg children run below the daemon's CPU and I/O priority and with a
   positive OOM adjustment, applied in an async-signal-safe `pre_exec`,
   without hurting realtime delivery — measured.
3. The daemon raises its soft `RLIMIT_NOFILE` to the hard limit at startup
   and logs both.
4. CI's Rust unit lane runs the ffmpeg major the image ships (jellyfin-ffmpeg
   8), with any older-runtime lane retained explicitly.
5. The Dockerfile base is pinned by digest; the release profile carries
   line tables, and any LTO/CGU/overflow change is measured before it
   lands.
6. Four new bounded fuzz targets (fMP4 reader, RPU rewrite, NFO, EPUB) run
   in the nightly campaign beside the PGS one.

Done means: every directive in §3.1 has its observation and validation
row filled; the child-priority change has its realtime measurement; the
`check` job verifies Jellyfin ffmpeg 8 in a digest-pinned CI container (the
§3.4 fallback); the release profile is the §3.5 one with numbers; four fuzz
targets have corpora and artefact upload.

---

## 2. Contract today

Re-verify at build time.

### 2.1 The unit and the Compose service

```ini
# deploy/plurxd.service:6-31 (abridged)
[Service]
Type=simple
User=plurx
Group=plurx
ExecStart=/usr/local/bin/plurxd run
Environment=PLURX_DATA_DIR=/var/lib/plurx
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/plurx
ProtectHome=true
```

No `LimitNOFILE`, `TasksMax`, `OOMScoreAdjust`, `MemoryHigh`, `PrivateTmp`,
`ProtectKernelTunables`, `RestrictSUIDSGID`, `LockPersonality`. systemd's
default soft `NOFILE` for services is 1024 (hard 524288 on current
systemd); `DefaultTasksMax` is 15 % of the pid limit.
`deploy/docker-compose.yml:44-147`: no `ulimits`, no `pids_limit`;
`stop_grace_period` and `healthcheck.start_period` are derived by
`make docker-image-up` (comments `:67-98`).

The fleet runs the container path (`PLURX_IMAGE=forge.lan:3000/noirr/plurxd:main`
in `deploy/.env`, OPERATIONS.md §"The fleet registry"), so the Compose
limits are the ones media1 and lab1–lab6 actually inherit; the unit is the
bare-metal install path.

### 2.2 Child spawning

`crates/plurxd/src/process_control.rs:21-33` `spawn_job_owned(command)`:
`configure_suspended` → `spawn` → `ChildJob::attach` → `resume_suspended`;
no-ops on Unix, Job Object on Windows. Every ffmpeg goes through it except
the VOD spawn (`vodserve.rs:6778-6794`, review §4.1). `configure_ffmpeg_runtime`
(`transcode.rs:2373-2383`) sets `XDG_CACHE_HOME` and `AV_LOG_FORCE_NOCOLOR`
on the command. The only `pre_exec` in the tree is
`inherit_file_descriptors` (`ffmpeg.rs:84-115`): its closure does
`fcntl(F_DUPFD_CLOEXEC)`, `dup2`, `close` and nothing else — "the post-fork
closure performs only descriptor syscalls" (`:83`). That is the model for
any new `pre_exec`. `grep -rn "setpriority\|ioprio\|oom_score_adj\|setrlimit"
crates/` in non-test source: none.

**Corrected 2026-09-24 (review of PR #457).** Two claims above were already
false when this plan was written. `inherit_file_descriptors` is one of five
production `pre_exec` registrations (`ffmpeg.rs:131`, `fragindex.rs:1754`,
`dv_disk.rs:1578` and `:5811`, `decode_facts.rs:2472`), and not every ffmpeg
reaches `spawn_job_owned`: `plurx-core` spawns its own. §3.2.1 has the
survey. `setrlimit` now has one production caller, §3.3's
`process::rlimit`.

### 2.3 CI ffmpeg

`ci.yml:267` `check` runs on `[…, high-cpu, ffmpeg-6]` and calls
`./.github/actions/ffmpeg` with `major: "6"` (`:275-277`); the same label on
`cluster_daemon` (`:848`), `web_layout` (`:882`), `vod_web` (`:930`),
`coverage` (`:1228`). The action's comment (`action.yml:6-14`) records that
ffmpeg 8 ignores `-readrate_initial_burst` (#380/#386) and "CI never caught
it because CI has never run ffmpeg 8". The image installs `jellyfin-ffmpeg8`
and asserts AC-4, `dovi_rpu` and `tonemapx apply_dovi` (`Dockerfile:74-92`),
default engine via `PLURX_FFMPEG=/usr/lib/jellyfin-ffmpeg/ffmpeg`.
Persistent runner VMs are provisioned by Ansible and the action refuses to
mutate them (`action.yml:53-56`).

### 2.4 Dockerfile base and release profile

`Dockerfile:3` `FROM rust:1-bookworm AS build`; `:26` `FROM
debian:bookworm-slim AS runtime-assets`. Neither by digest.
`Cargo.toml:140-142`:

```toml
[profile.release]
lto = "thin"
strip = "symbols"
```

`debug` unset (0), so no line tables; `strip = "symbols"` removes the
symbol table as well. Panic locations print (they are string literals);
native backtraces are addresses. `[profile.transport-recovery]` (`:133-138`)
already shows the house pattern of a profile with `debug = 1` and
`overflow-checks = true` for a diagnostic build.

### 2.5 Fuzz

`fuzz/Cargo.toml`: one target, `inspect_sup` over `plurx-pgs`, own
workspace and toolchain. `validation-nightly.yml:73-125`: `cargo
+nightly-2026-08-01 fuzz run inspect_sup fuzz/corpus/inspect_sup --
-max_total_time=900`, 20-minute job timeout, `continue-on-error` with a
following step that fails the job on a crash, artefacts uploaded 14 days.
`tests/operations/test_evidence_workflows.py:119` pins it as "bounded,
seeded, artifacted and gating". Parser seams with no fuzz target:
`plurx_core::fmp4::FragmentReader::{push,next_unit}` (`fmp4.rs:351-372`),
`plurxd::dvpipe::Converter::{for_init,convert}` (`dvpipe.rs:117,152`),
`plurx_core::scan::nfo::parse(&str)` (`scan/nfo.rs:86`),
`plurx_core::metadata::book::read_epub_facts(&Path)` (`book.rs:121`) and
`plurxd::http::publication::parse_epub(&Path)` (`publication.rs:502`).

---

## 3. Change

### 3.1 Unit and Compose directives — each with its observation and validation

| Directive | Value (proposal) | Observe first | Validate | Reason |
|---|---|---|---|---|
| `LimitNOFILE` / `ulimits.nofile` | `65536:65536` | `cat /proc/$(pidof plurxd)/limits`, `ls /proc/$(pidof plurxd)/fd \| wc -l` on media1 at peak (three sessions + DVR) | the fd count under peak load ≤ 10 % of the new soft limit; no `EMFILE` in the journal for a week | each session holds pipes, the source fd, up to seven sidecar fds (`inherit_file_descriptors` asserts ≤7), segments and sockets; the hiqlite patch ledger records an fd-exhaustion incident |
| `TasksMax` / `pids_limit` | `4096` | `systemctl show plurxd -p TasksCurrent` / `cat /sys/fs/cgroup/…/pids.current` at peak | peak threads + children ≤ 25 % of the limit (tokio workers + blocking pool 512 max + ffmpeg threads × sessions) | a runaway fork bomb in a child must not take the host; too low kills legitimate x265 thread pools |
| `OOMScoreAdjust` | `-500` | `cat /proc/$(pidof plurxd)/oom_score_adj` and each ffmpeg child's | with §3.2's `pre_exec` in place, every child shows `+500` (or the value chosen) and the daemon `-500`; without §3.2 this directive is **not** applied | the killer must prefer a wedged x265 over the daemon; the adjustment is inherited, so a child that keeps `-500` inverts the intent |
| `MemoryHigh` | not set in this plan | `MemoryCurrent` over a week | — | a throttle without a measured ceiling stalls playback silently; revisit after the buffer/scratch work |
| `PrivateTmp` | `true` | `grep -rn "temp_dir\|/tmp" crates/plurxd/src crates/plurx-core/src` (non-test): none in production paths; scratch is under `PLURX_DATA_DIR` (`transcode.rs:27167` `state_root.join("transcode")`) | full playback matrix (direct, copy HLS, transcode, subtitle burn, DVR) on lab1 with the directive; fontconfig cache is `XDG_CACHE_HOME` under the data dir, not `/tmp`; SQLite's own temporary files, which the grep cannot see, go to the data dir (`storage/sqlite_temp.rs`) | isolates the daemon's `/tmp` from other services; safe only because nothing production reads `/tmp` |
| `ProtectKernelTunables=true` | yes | — | GPU probe still selects QSV/VAAPI on media1 (`/sys/class/drm` reads are unaffected; `/proc/sys` writes are not needed) | blocks sysctl writes from a compromised child |
| `RestrictSUIDSGID=true` | yes | — | scratch and DVR writes still succeed (they never set SUID bits) | prevents creating setuid files in `ReadWritePaths` |
| `LockPersonality=true` | yes | — | ffmpeg starts (no personality change needed) | closes an old exploit class at no cost |
| `SupplementaryGroups=render` | stays a comment | — | — | host-specific; documented at `:24-26` |

Every row lands only after its "observe" column is filled with the fleet
value and its "validate" column with a dated result; the assessment's
"missing explicit limits does not establish the fleet's inherited limits or
measured exhaustion threshold" is why the table has those two columns.

### 3.1.1 What the fleet actually inherits — observed 2026-09-23

M1's measurement, as far as this session could take it. Every number below
was read, not proposed. The hosts reachable from the executing session were
**lab3** (10.42.4.7), **lab4** (10.42.4.8) and **media1** (10.42.5.236);
no host named `media1` or `lab1` was reachable, and **every reading is idle**
— see "What is still unobserved" below.

All three run the container path. `systemctl show plurxd -p LoadState`
answered `LoadState=not-found` on all three, so `deploy/plurxd.service` is
installed nowhere on them; that answers open question 1 for this slice of the
fleet (§7.1).

```text
$ ssh <host> "docker exec plurxd sh -c 'cat /proc/1/limits'"     # 2026-09-23
Limit                     Soft Limit           Hard Limit           Units
Max open files            1024                 524288               files
Max processes             unlimited            unlimited            processes
Max stack size            8388608              unlimited            bytes
Max locked memory         8388608              8388608              bytes
```

Identical on lab3, lab4 and media1. The pair is systemd's own default handed
through Docker unchanged — `systemctl show -p DefaultLimitNOFILE
-p DefaultLimitNOFILESoft` reads `524288` / `1024` on all three hosts — and
`docker inspect plurxd` confirms nothing in the Compose file narrows or
widens it:

```text
$ ssh <host> 'docker inspect plurxd --format "Ulimits={{.HostConfig.Ulimits}} PidsLimit={{.HostConfig.PidsLimit}} OomScoreAdj={{.HostConfig.OomScoreAdj}}"'
Ulimits=[] PidsLimit=<nil> OomScoreAdj=0
```

| Reading | lab3 | lab4 | media1 | Command |
|---|---|---|---|---|
| `/proc/1/limits` open files (soft / hard) | 1024 / 524288 | 1024 / 524288 | 1024 / 524288 | `docker exec plurxd cat /proc/1/limits` |
| pid 1 descriptors held (idle, two samples) | 45–46 | 56–61 | 46–47 | `docker exec plurxd sh -c 'ls /proc/1/fd \| wc -l'` |
| pid 1 threads (idle) | 28 | 32 | 28 | `docker exec plurxd sh -c 'ls /proc/1/task \| wc -l'` |
| pid 1 `oom_score_adj` | 0 | 0 | 0 | `docker exec plurxd cat /proc/1/oom_score_adj` |
| cgroup `pids.current` / `pids.max` | 30 / 37262 | 34 / 37300 | 30 / 74782 | `docker exec plurxd cat /sys/fs/cgroup/pids.current /sys/fs/cgroup/pids.max` |
| cgroup `memory.max` | `max` | `max` | `max` | `docker exec plurxd cat /sys/fs/cgroup/memory.max` |
| cgroup `memory.current` | 833658880 (795 MiB) | 21234450432 (19.8 GiB) | 9531957248 (8.9 GiB) | `docker exec plurxd cat /sys/fs/cgroup/memory.current` |
| host `DefaultTasksMax` | 37262 | 37300 | 74782 | `systemctl show -p DefaultTasksMax` |
| `docker.service` own limits | `LimitNOFILE=infinity`, `TasksMax=infinity`, `OOMScoreAdjust=-500` | same | same | `systemctl show docker.service -p LimitNOFILE -p TasksMax -p OOMScoreAdjust` |

`memory.current` is the cgroup's charge, page cache included, not the
daemon's resident set; it is here because §3.1's `MemoryHigh` row asks for
a week of it, and one idle sample is not that.

Three things follow.

1. **The soft limit is the one that runs out, and it is 512× lower than the
   ceiling the deployment actually chose.** Nothing narrowed the hard limit:
   524288 is available on every one of these hosts today, and the daemon may
   have it for the asking. That is §3.3, and it is implemented — it needs no
   deployment-file change and no peak-load number to justify, because it
   cannot lower anything.
2. **`pids.max` is the host's slice default, not a decision.** It varies with
   host RAM (37262 on the two NUCs, 74782 on media1) because systemd derives
   `DefaultTasksMax` from the pid limit. A `pids_limit` in Compose would be
   the first deliberate value; §3.1's row still needs its peak number first.
3. **The OOM killer has no preference to act on.** pid 1 sits at
   `oom_score_adj=0` and Docker resets the container to 0 regardless of
   `docker.service`'s own `-500`. Whatever ffmpeg children inherit is also 0,
   so under memory pressure the kernel is as free to take the daemon — and
   every session with it — as one wedged x265. That is §3.2's case, and this
   session did not implement it; see §3.2.1.

#### What is still unobserved

- **Every reading above is idle.** A `/proc` walk inside each container found
  exactly two processes — `plurxd` and the healthcheck's `sh` — so no
  transcode, no DVR recording and no ffmpeg child was running when these were
  taken. The peak descriptor count §3.1's first row is gated on, and the peak
  `pids.current` the second is gated on, are **not** in this document.
- **No `media1` or `lab1`.** The three hosts above are the ones this session
  could reach. If those names are other machines, their limits are unread.
- **`EMFILE` history is a weak negative.** `docker logs plurxd | grep -ciE
  'too many open files|EMFILE'` returned 0 on all three, but the containers
  had been up 2 h, 11 h and 2 h respectively, which is nothing like the week
  §3.1 asks for, and `docker logs` only covers the current container.
- **No child `oom_score_adj` or `nice` reading**, because no child existed.

M1's GPT prompt in §5.1 remains the way to close all four. It is unchanged
and still needs running on a busy evening.

### 3.2 Child priorities and the `pre_exec` contract

```rust
// process_control.rs — Unix only; called from spawn_job_owned before spawn
#[cfg(unix)]
pub(crate) fn lower_child_priority(command: &mut tokio::process::Command, policy: ChildPriority) {
    let nice = policy.nice;                 // i32, e.g. 10
    let ioprio = policy.ioprio;             // u32, IOPRIO_PRIO_VALUE(IOPRIO_CLASS_BE, 7)
    let oom = policy.oom_score_adj;         // &'static [u8], e.g. b"500\n"
    unsafe {
        command.pre_exec(move || {
            // Async-signal-safe only: raw syscalls, no allocation, no logging,
            // no std::fs, no formatting. Errors are ignored on purpose: a
            // priority that cannot be lowered must not prevent a transcode.
            libc::setpriority(libc::PRIO_PROCESS, 0, nice);
            libc::syscall(libc::SYS_ioprio_set, 1 /* IOPRIO_WHO_PROCESS */, 0, ioprio);
            let fd = libc::open(b"/proc/self/oom_score_adj\0".as_ptr().cast(), libc::O_WRONLY | libc::O_CLOEXEC);
            if fd >= 0 { libc::write(fd, oom.as_ptr().cast(), oom.len()); libc::close(fd); }
            Ok(())
        });
    }
}
```

Rules with reasons:

- **Async-signal-safe** means: `setpriority`, `syscall`, `open`, `write`,
  `close` — all in POSIX's safe list; the OOM string is a `&'static [u8]`
  computed before the fork; no `format!`, no `tracing`, no `std::fs::write`
  (which allocates a `PathBuf`). Between `fork` and `exec` in a
  multithreaded tokio process an allocation can deadlock on a lock another
  thread held at fork time (assessment F-build-8: "do not allocate or
  perform arbitrary file/logging work after fork").
- **`oom_score_adj` written by the child, not by the parent after spawn**:
  the parent-side write races the child's exec and needs the pid; the
  child's own `/proc/self` needs neither. A non-root process may raise its
  own `oom_score_adj` freely; lowering below the inherited value is what
  needs `CAP_SYS_RESOURCE`, and `+500` from `-500` is a raise.
- **Applies to every child path**, including the VOD spawn at
  `vodserve.rs:6778` and `output_job_owned` — which is one more reason
  §4.1's spawn unification matters; until then the call is added at each
  `Command::new(ffmpeg_bin())` site (`transcode.rs:2163, 2299`,
  `ffmpeg.rs:2204, 2313, 2425, 2496, 2556, 2611`, `vodserve.rs:6778`) and
  a test greps that every `ffmpeg_bin()` command passes through it.
- **Checked against realtime delivery** before it stays: `nice 10` and
  `ioprio BE/7` are proposals. On media1 under three concurrent transcodes
  plus a 4K direct play plus a DVR recording, measure the copy-HLS
  producer's segment cadence (`plurx_live_tv_starts_total` is not this; use
  the session status `http_wait_count` and the segment materialisation
  interval in the journal) with and without the priorities. If a producer
  that used to keep up now falls behind, lower `nice` to 5 and ioprio to
  BE/4 and re-measure; if it still falls behind, the priorities stay off
  and this document says so. CPU scheduling and I/O scheduling and the OOM
  killer are three different mechanisms (assessment F-build-8) — the
  measurement records all three separately.
- **cgroup v2 group-kill**: with `OOMPolicy=continue` (the default for
  `Type=simple` without `Delegate`), the killer picks a process, not the
  whole unit; the `+500` child is the pick. Document that `OOMPolicy=kill`
  would kill the daemon along with it and is not set.

### 3.2.1 Flagged, not taken: the child priorities need a decision first

**M3 decided by Paul 2026-09-25: go.** The seam is (b), one launcher, with
the rows below migrated onto it first and an audit over every production
spawn, as this section asked; the classification in §3.2.2 was accepted with
it. What follows is the flag as it was written, kept because §3.2.2 answers
it point by point.

The standing instruction at the head of this plan says that a step which
seems to require changing the process-supervision contract must be stopped
and flagged rather than decided by the executing session, and the work
board's rule 4 says the same. §3.2 is such a step. It is flagged here and in
[PR #457](http://forge.lan:3000/noirr/plurx/pulls/457); nothing in §3.2 or
its `OOMScoreAdjust` companion row in §3.1 is implemented.

**The wiring §3.2 prescribes does not cover the tree.** §3.2 says to add the
call "at each `Command::new(ffmpeg_bin())` site" and to have "a test [grep]
that every `ffmpeg_bin()` command passes through it". A survey of every
`Command::new(` in `crates/plurxd/src` outside test modules (2026-09-23; it
did not look at `plurx-core`, which the correction below does)
finds fourteen sites that name `ffmpeg_bin()` literally — in `ffmpeg.rs`,
`subtitles.rs`, `fragindex.rs`, `pgs_overlay.rs` and `pipeprobe.rs` — and
these, which spawn ffmpeg through a value instead:

| Site | Program expression | Why the grep misses it |
|---|---|---|
| `producer_spawn.rs:182` | `Command::new(program)` | the copy-HLS and transcode producers, the two longest-lived ffmpeg children there are, reach this through a `&Path` argument |
| `live_tv.rs:6083` | `Command::new(&system.ffmpeg)` | the probed system binary, resolved at boot |
| `http/images.rs:863` | `Command::new(ffmpeg_bin)` | a parameter that happens to share the function's name |
| `ffmpeg.rs:2115` | `Command::new(&bin)` | `let bin = ffmpeg_bin();` three lines earlier |
| `dv_disk.rs:5752,5805,5853` | `Command::new(program)` | the Dolby Vision conversion tools |
| `decode_facts.rs:3095,3219,…` | `Command::new(snapshot_execution_path(…))` | a snapshotted executable path |

A test keyed on the literal `ffmpeg_bin()` would be green while the producer
that carries realtime playback spawns unadjusted children. That is a test
which proves nothing, and this campaign does not land those.

**Correction (2026-09-24, review of #457): no seam covers the tree today.**
The first version of this section said that every child reaches
`plurx_core::process::spawn_job_owned`, so one `pre_exec` registration there
"would be complete by construction and provable by one test". That was
false. Its survey covered only `crates/plurxd/src`, and it missed a spawn
there too. Re-surveyed on the branch after merging main, across
`crates/plurx-core/src` and `crates/plurxd/src` (every production
`Command::new(`, then every production `.spawn()` / `.output()` /
`.status()` on a command, each traced to the call that starts the child),
these production children never reach `spawn_job_owned`:

| Site | Child | Started by |
|---|---|---|
| `plurx-core` `metadata/local.rs:402` (`generate_thumb_with`, from `:365` and `:812`) | ffmpeg: library-scan thumbnail extraction | `cmd.spawn()` `:419` |
| `plurx-core` `metadata/book.rs:678` (`extract_attached_picture`, from `:199` and `:610`) | ffmpeg: embedded cover extraction | `.spawn()` `:693` |
| `plurx-core` `transcode/encoder.rs:781` (`detect_video_decoders`) | ffmpeg: decoder inventory | `.output()` `:783` |
| `plurx-core` `transcode/encoder.rs:886` (`try_encode`) | ffmpeg: test-encode validation | `.output()` `:891` |
| `plurx-core` `transcode/encoder.rs:951` (`try_encode_yielding`) | ffmpeg: test-encode validation | `command.spawn()` `:958` |
| `plurx-core` `transcode/encoder.rs:1184` (`detect_encoders`) | ffmpeg: encoder inventory | `.output()` `:1186` |
| `plurx-core` `transcode/decoder_inventory.rs:376`, `:451`, `:509` (`advertised_backends`, `probe_clip`, `probe_decode`) | ffmpeg: decoder inventory probes | `.output()` `:379`, `:470`, `:526`, under the file's own timeout `bounded()` (`:483`), not `process::bounded` |
| `plurx-core` `scan/probe.rs:177` (`probe_reporter_identity`) | `ffprobe -version` | `.spawn()` `:183` |
| `plurxd` `media_pool.rs:910` (`spawn_library_root_probe`) | `find`: library-root reachability probe | `.spawn()` `:918` |
| `plurxd` `subtitle_ride_along.rs:1755` (`run_ffmpeg`; arrived with the main merge) | ffmpeg: PGS ride-along self-test | `command.output()` `:1763` under `tokio::time::timeout` |
| `plurxd` `decode_facts.rs:2314` (`spawn_configured_probe`, from `:3112`, `:3868` and `:4038`) | the held-source decode-fact probes | `command.spawn()` `:2319` inside `spawn_blocking` |

Every other production `Command::new(` in the two crates does reach
`spawn_job_owned`: directly, through `output_job_owned` /
`status_job_owned`, through `process::bounded::output`, through `ffmpeg.rs`'s
`bounded_command_output*` (`:2383`) or `BoundedDiagnosticChild` (`:194`,
`:214`), or through `dv_disk.rs`'s `run_tool_command_with_timeout`
(`:5885`). The three builders that return a `Command` (`live_tv.rs:6071`,
`http/chapter_thumbs.rs:339`, `http/images.rs:855`) are spawned by job-owned
callers. `plurx-pgs` and `plurx-compat-plex` spawn nothing in production, and
`plurx-cluster-check` is a separate harness binary, not a daemon child.

The rows above are exactly the background ffmpeg work that child
priorities exist to push below playback: scan thumbnails, cover extraction,
encoder and decoder inventory, and test encodes. So **neither option is
complete as it stands**:

- **(a) a call at each `Command::new(ffmpeg_bin())` site plus a grep test**
  misses the value-spawned producers in the first table, as above.
- **(b) one `pre_exec` inside `spawn_job_owned`** misses every row of this
  table. Its one test would be green while scan thumbnails and encoder
  probes run at the daemon's priority and `oom_score_adj`, which is the same
  defect that rules out (a).

Each option therefore carries its own migration list. (b) must first move
the rows above onto `spawn_job_owned` or an equivalent owned spawn, and needs
an audit test that fails on any production `.spawn()` / `.output()` /
`.status()` outside `process/`. The existing
`process::tests::output_job_owned_call_sites_are_the_audited_set` has that
shape. (a) needs every literal and value-spawned ffmpeg site in both crates,
including the `plurx-core` rows. The choice between them remains the
decision this section flags, together with whether an OOM preference should
reach non-ffmpeg children such as `find` at all. This PR does not take it.

**`pre_exec` composition is answered.** std's `CommandExt::pre_exec` appends
each closure, and the child runs every registered closure in registration
order before `exec` ("multiple closures can be registered and they will be
called in order of their registration"). tokio's `Command::pre_exec`
delegates to std. This was checked on lab3 with rustc 1.97.1: two closures
on one `Command` printed `first` then `second`. A second registration
composes with `inherit_file_descriptors` and does not replace it. Two things
follow for whichever seam is chosen:

- There are five production `pre_exec` registrations, not one (§2.2's
  correction lists them).
- Order matters where a caller's closure does not return. In production,
  `decode_facts.rs:2472` installs seccomp filters and then execs the probe
  from inside the closure (`execute_held_probe`, `SYS_execveat`, `:2395`).
  A closure registered after it would never run. That is where a
  registration inside `spawn_job_owned` would land, because callers
  configure the command first. A closure registered before it would run
  ahead of the seccomp filter. That path does not reach `spawn_job_owned`
  today anyway (the last row above).

**Independently, §3.2's own acceptance is out of reach here.** The `nice` and
`ioprio` values are explicitly proposals that §3.2's realtime cadence
measurement on a busy media host is supposed to settle, up to and including
settling on "none". No such host was reachable from this session, and §4's
guardrail ("do not keep child priorities that measurably slow realtime
delivery — the measurement decides") is not satisfiable without it.

**So the `OOMScoreAdjust` row in §3.1 also stays out**, under §4's guardrail
that it must not be set without the child `pre_exec`: alone it would make
every ffmpeg exactly as protected as the daemon, which inverts the intent.

What the next session needs, in order:

1. A decision on the seam: (a) with its full site list across both crates;
   (b) with the rows above migrated first and an audit test over every
   production spawn; or §4.1's spawn unification first.
2. For (b), where the registration goes relative to a caller's own
   `pre_exec` (the decode-facts path above), pinned by a test.
3. §3.2's measurement, on a host running real sessions.

### 3.2.2 As built — one launcher, a class on every child (M3, 2026-09-25)

[PR #518](http://forge.lan:3000/noirr/plurx/pulls/518), branch `plan/P-02-m3`. Where §3.2's sketch and the code
differ, the code is right and the reason is here.

**One launcher, and a spawn cannot skip the class.**
`plurx_core::process::spawn_job_owned(command, work)` takes a `ChildWork`
(a `ChildClass` plus a few words of purpose) on every call, and so do
`output_job_owned`, `status_job_owned` and `process::bounded::output`, which
go through it. The one synchronous caller (the PGS ride-along verdict probe,
already inside `spawn_blocking`) has `output_job_owned_blocking`, the same
policy and registration without the async runtime. All eleven rows of
§3.2.1's second table now start through the launcher, and so do the three
Windows-only probes (`decode_facts.rs` `probe_version` and `collect`,
`dv_disk.rs` `probe_bound`) that no Linux build compiles.

**Two classes, not one policy.** §3.2 proposed one value for every child
(nice 10, BE/7, `+500`). A single value would put the copy-HLS producer a
viewer is watching at the same priority as a library-scan thumbnail, so the
launcher has two:

| Class | Who waits | `nice` | I/O | `oom_score_adj` |
|---|---|---:|---|---:|
| `realtime` | a viewer or a recording | 5 | best-effort 4 | 500 |
| `background` | nobody | 15 | best-effort 7 | 800 |

Realtime starts at §3.2's own fallback (5, BE/4), so playback is not the
child that falls behind while the measurement is outstanding; background
takes the lowest best-effort level and the higher OOM score, so the killer's
order is background child, then playback child, then the daemon (0 on every
observed node, §3.1.1). `nice` is a floor: a class never raises a child
above what it would have inherited. The measurement in §3.2 still decides
whether these values stay (§7 question 2).

**The class is the caller's, not the child's.** The first build fixed one
class per kind of child, so the probes and extractions a VOD start waits on
ran at the background class whenever a start, not a warm-up, asked for them
(the review of #518, [comment 4817](http://forge.lan:3000/noirr/plurx/pulls/518#issuecomment-4817), finding 1). Several of them have
short deadlines, and under the load the classes exist for a slow probe
becomes a refusal: `vod_source_rescan_required` for a file that is fine, a
Profile 5 proof memoized as failed, a burn start answered "pending". A helper
whose child either kind of caller can await now takes the class from its
caller:

| Child (helper) | Realtime when | Background when |
|---|---|---|
| held source probe (`ffmpeg::held_source_probe_json(source, work)`) | the VOD start, under the 5 s `ENGINE_PROBE_TIMEOUT` | no production caller |
| decode-fact probes (the `ChildWork` rides on `DecodeFactSource`; `BoundPlanCaller::decode_fact_work`) | the VOD start (`resolve_vod_movie_plan`, `DECODE_PLAN_PROBE_BUDGET`) | the pre-transcode pass (`resolve_bound_movie_plan`); the probe binary's `-version` check at discovery |
| Dolby Vision Profile 5 pixel proof (`dovi_reshape_changes_pixels(file, class)`) | `encoder_and_grade_for`, whose every caller is a session start (VOD or streamed) or a peer's media offer for one | the pre-transcode and offline producers, an offline package's rate-control snapshot, the rate-control refresh |
| burn-in extraction and derivation (`subtitles::ensure_burn_source(…, class)`) | the VOD start that joins it for `SIDECAR_JOIN_BUDGET` | no production caller |
| whole-track text `.vtt` (`ensure_vtt*_with_store(…, work)`) | `GET /api/v1/files/{id}/subs/{n}` when a viewer turns a track on; a streamed start's text burn (`ensure_text_subtitle`) | the native-HLS warm-up; offline package production and the offline subtitle download |

Realtime otherwise: playback transcode, copy HLS and remux producers, the
VOD transcode and its init segment, the Live TV stream and its source probe,
the playhead subtitle window, and the other session-start probes (the
playback-start media probe, the chapter list, `ffprobe -version` for the
reporter identity). Background otherwise: PGS track demux, the PGS
ride-along self-test and verdict probe, the pre-transcode producer, encoder,
decoder, Dolby Vision, HDR and engine capability probes, scan thumbnails,
luminance probes and book covers, chapter thumbnails and artwork
derivatives, fragment indexing, subtitle source extraction, Dolby Vision
conversion and its source probes, Live TV readiness and caption probes, and
the library-root `find`.

`plurx_child_spawns_by_purpose_total{class, purpose}` (and
`process::priority::spawns_of`) reads each caller's choice back, and a test
per path pins it: `vodencode_manager_tests`'s
`an_empty_stored_track_starts_an_encoded_session_without_the_overlay` (the
start's held probe and burn extraction), `decode_fact_probes_take_the_class_of_the_caller_waiting_on_them`
(VOD start realtime, pre-transcode background),
`the_profile5_pixel_proof_takes_the_class_of_the_caller_waiting_on_it`
(start realtime, offline package background),
`a_whole_track_extraction_runs_at_the_class_its_caller_passes` (viewer
realtime, warm-up background) and `subtitle_extraction_is_cached_by_source_identity`
(the `/subs` handler itself).

**A known limit.** A single-flight extraction (a whole-track `.vtt` or a
burn sidecar) and a memoized proof keep the class of the caller that started
them. A viewer who joins a warm-up already running waits on a background
child: an unprivileged daemon cannot lower a running child's `nice` (that
needs `CAP_SYS_NICE`), so a joined flight is not promoted. The first caller
decides; a start that finds nothing running starts it at realtime.

The Profile 5 pixel proof is such a flight, one per source key
(`transcode/dovi_proofs.rs`), and only a verdict is memoized: both probes
ran and the pixels differed (proved) or did not (refuted, the honest
`unsupported_build`). A proof that timed out, could not start or exited
non-zero is handed to every caller waiting on it as a transient
`startup_timeout` refusal and then forgotten, so the next start measures
again. Until 2026-10-10 that failure was memoized as "not Dolby Vision" for
the life of the process.

Unlike the extractions above, the pixel proof's flights are keyed by class
as well as source: a caller joins only a flight at least as urgent as
itself, so a session start never waits on a background proof (the one most
likely to time out on a loaded node) and opens its own realtime flight
instead; a verdict from either is shared. The advertised ladder's ceiling
(`capability_height_ceiling_for_request`), which runs ahead of the start in
the same create, reads the remembered verdict and never opens a proof.

**The `pre_exec`.** `process::priority::apply_policy` registers one closure
that makes raw syscalls on values computed before the fork: `getpriority` /
`setpriority`, `ioprio_set`, and `open` / `write` / `close` of
`/proc/self/oom_score_adj` with the decimal text formatted into a fixed
buffer beforehand. Every result is ignored
(`a_priority_the_kernel_refuses_never_fails_the_spawn` asks for nice −20 and
`oom_score_adj` −1000 and still gets a running child). Linux applies all
three, other Unix `nice` only, Windows none; the Job Object path is
untouched and a Windows child is still listed.

**Registration order.** The launcher registers its closure when it is
called, so after any `pre_exec` the caller registered while configuring the
command. Every such closure returns, except the decode-fact probe's, which
installs seccomp and `execveat`s from inside itself; that caller calls
`priority::apply` in `configure_probe_execution` before registering its
closure, and the launcher's own registration, which lands after it, never
runs (registering twice is harmless). The priority is
therefore set before the seccomp filter, which needs none of those syscalls
afterwards. `a_priority_registered_before_a_closure_that_execs_still_applies`
shows both outcomes on a real exec (applied first: the class's nice; applied
after: the daemon's), and
`the_child_priority_is_registered_before_the_probe_execs_from_pre_exec` pins
the order in `decode_facts.rs`.

**The census, in two halves.**
`process::census::every_production_spawn_goes_through_the_launcher` reads
every source file of `plurx-core`, `plurxd`, `plurx-pgs` and
`plurx-compat-plex`, blanks comments and literals, drops `#[cfg(test)]` items
and every file a test-only module declares or `include!`s, and fails on a
zero-argument `.spawn()` / `.output()` / `.status()` on a command, the same
called as `Command::spawn(…)`, a job attached by hand, or a raw
`fork`/`vfork`/`posix_spawn`; the only exemptions are the launcher's two
`.spawn()`s. The typed half is root `clippy.toml`'s `disallowed-methods` for
`Command::{spawn, output, status}` in tokio and std: each daemon crate root
allows them under `cfg(test)` only, and the harness crate, integration
tests, examples and `build.rs` allow them with a line saying why.
Clippy reads the nearest `clippy.toml` upwards, so the root policy also
reached the separate `spikes/` workspaces and failed the spike's own clippy
lane (`ci.yml`'s replicated topology contracts, on a `ps` RSS read in its
test; review of #518, finding 2). Each spike workspace now carries its own
`clippy.toml` without the policy.
`clippy_refuses_every_spawning_method_outside_tests` pins all three.

**Seen and stopped from inside the product.** Each child is registered with
its class, purpose, program and start time until its owner drops the job.
`/api/v1/activity/detail` carries `processes` for an admin, each row with the
requested and the kernel-reported `nice`, I/O class and level and
`oom_score_adj`, whether the class was applied, and whether it can be
stopped. `DELETE /api/v1/activity/processes/{pid}` (admin) kills a listed
child through the pidfd opened at spawn, so a reused pid cannot be hit
(`404` unlisted, `409` without a pidfd); its owner sees an ordinary exit.
The web Activity page draws a **Processes** table with a **Stop** per
stoppable row (`tests/web/activity-processes.test.js`). `/metrics` adds
`plurx_child_processes`, `plurx_child_spawns_total` and
`plurx_child_priority_unapplied_total`, each by class, and
`plurx_child_spawns_by_purpose_total` by class and purpose (OPERATIONS.md,
Health & metrics).

**Not in M3.** `OOMScoreAdjust=-500` in `deploy/plurxd.service` (and any
Compose `oom_score_adj`) is M4's; §4's guardrail no longer blocks it, since
the child `pre_exec` exists, but nothing here set or validated it. §3.2's
realtime measurement on a busy media host is outstanding; its steps are in
the execution log.

### 3.3 Raise soft `NOFILE` at startup

In `main.rs` before the runtime starts: `getrlimit(RLIMIT_NOFILE)`, set
`rlim_cur = rlim_max`, `setrlimit`, log both values at `info` once. Reason:
systemd and Docker give a soft limit far below the hard one, and tokio does
not raise it; raising it is free and makes `LimitNOFILE`'s hard value the
operative one on every install path (including the Windows service, where
the call is a no-op). A unit test with `ulimit -n 256` in a child process
asserts the log line shows `256 → <hard>`.

**Landed 2026-09-23** (`claude-opus-5`). The raise is
`plurx_core::process::rlimit::raise_open_file_limit`, called from `run()` in
`crates/plurxd/src/main.rs` immediately after `init_logging()` and reported by
`report_open_file_limit` beside it. Two departures from the paragraph above,
both deliberate:

- **Not "before the runtime starts".** `#[tokio::main]` builds the runtime
  before any of `main`'s body runs, so that position does not exist. The
  limit is consulted when a descriptor is opened, and the call runs before
  store activation, the system probe and every listener open theirs.
- **The child lowers its own soft limit rather than inheriting `ulimit -n
  256` from a shell.** The test re-execs the test binary — the pattern the
  sibling process-ownership tests already use — and the child calls
  `setrlimit` on itself, so the test needs no shell and cannot disturb the
  shared test process. It asserts the raise both as the function reports it
  and as an independent `getrlimit` reads it back, and it fails loudly rather
  than vacuously on a host whose hard limit is too low to demonstrate
  anything.

**Corrected 2026-09-24 (review of #457): macOS.** As first landed, the raise
always asked for `rlim_cur = rlim_max`. launchd gives a LaunchAgent such as
`deploy/com.plurx.plurxd.plist` `256` soft against an **unlimited** hard
limit, and macOS enforces `kern.maxfilesperproc` whatever the hard limit
says. The review reasoned from `setrlimit(2)`'s COMPATIBILITY note that
`rlim_cur = RLIM_INFINITY` is refused with `EINVAL`, leaving the daemon at 256
with a WARN on every boot and the unit test red. On the lab Mac `maca`
(macOS 27.0; soft `256`, hard `unlimited`, `kern.maxfilesperproc` `122880`)
that does **not** reproduce. `setrlimit` accepts the infinite soft limit,
`getrlimit` reports it back, the kernel still stops the process at 122877
open descriptors with `EMFILE`, and the unfixed test passes. The defect on
this macOS is therefore a daemon that logs `soft 256 -> 9223372036854775807`
for a limit it does not have. On the older versions the man page describes,
the defect is the one the review names; that was not run.

On either behaviour the target should be the per-process ceiling. The
raise now clamps it to `kern.maxfilesperproc` on Apple targets, as Go's
runtime does, and falls back to `OPEN_MAX` (10240) if the sysctl cannot be
read. The Linux behaviour is unchanged: Linux caps the hard limit at
`fs.nr_open`, so a Linux hard limit is always an acceptable soft limit. The
clamp is a pure function (`raised_soft_limit`), pinned on every host by
`an_unlimited_hard_limit_is_clamped_to_the_platform_ceiling`. The re-exec
test, now `the_soft_limit_is_raised_as_far_as_the_platform_allows`, compares
against `min(hard, sysctl -n kern.maxfilesperproc)` on macOS and against the
hard limit elsewhere. On `maca` it fails when the Apple ceiling is removed
and passes with it; the disposition comment on #457 has the output.

The `LimitNOFILE` / `ulimits.nofile` row in §3.1 did **not** land with it, and
deliberately: the observed hard limit is already 524288, so the raise takes
the fleet from 1024 to 524288 with no deployment-file change at all, while
writing `65536:65536` into Compose would *lower* that ceiling eightfold on
the strength of a number nobody has measured. That row still waits on §3.1.1's
peak descriptor count.

### 3.4 CI unit tests on jellyfin-ffmpeg 8

Two options; the plan takes the first and keeps the second as fallback:

- **Runner provisioning** (preferred): the Ansible role that provisions
  the persistent lab runners installs `jellyfin-ffmpeg8` from the same
  Jellyfin apt repository the `Dockerfile` uses, symlinks it first on
  `PATH` for runner jobs, and relabels those runners `ffmpeg-8`. `ci.yml`'s
  `check`, `cluster_daemon`, `web_layout`, `vod_web` move to
  `ffmpeg-8` with `major: "8"`. The action already fails on a mismatch, so
  a runner that did not get the package fails loudly.
- **Run in the `runtime-assets` image** (fallback): a `container:` job
  built from the Dockerfile's `runtime-assets` stage plus the Rust
  toolchain; slower to start, but byte-identical to what ships.

Either way: **retain an older-runtime lane explicitly** if any test asserts
ffmpeg-6 behaviour (the assessment's "explicitly retain any older-runtime
compatibility lane"). Audit first: `grep -rn "ffmpeg 6\|major 6\|readrate_initial_burst"
crates/ tests/ validation/` and the `#[ignore = "nightly runner capability
contract"]` test in `ffmpeg.rs:4488`. If nothing asserts 6, the label is
retired and VALIDATION.md says why; if something does, that test moves to a
`ffmpeg-6` job of its own. This change lands in whichever lane
RUST-TEST-EXECUTION-POLICY.md §7.1 chooses; if `make unit` joins the fast
lane, the fast lane's `rust_compile` gets the same action and label.

**Audit result, 2026-09-23** (`claude-opus-5`; read-only, no `ci.yml` change
in this slice). Five jobs carry the `ffmpeg-6` label and `major: "6"`:
`check` (`ci.yml:267,278`), `cluster_daemon` (`:848,861`), `web_layout`
(`:882,902`), `vod_web` (`:930,955`) and `coverage` (`:1228,1255`).

Nothing found in `crates/`, `tests/` or `validation/` *asserts* ffmpeg-6
behaviour — but one test quietly *loses* coverage on 8, which the audit
question as §3.4 words it would have missed:

- The one test that asserts a runtime capability,
  `nightly_runner_has_ffmpeg_readrate` (`crates/plurxd/src/ffmpeg.rs:5189`,
  `#[ignore = "nightly runner capability contract"]`), requires only
  `-readrate`, which landed in 5.1 and is present in 8.
- Most of what names `-readrate_initial_burst` either builds an argument list
  and asserts on the strings (`plurx-core/src/transcode/mod.rs:3959`,
  `plurxd/src/ffmpeg.rs:5034,5077`) or exercises the daemon's own capability
  detection against a stub (`ffmpeg.rs:4971,5006,5148`). Those are
  major-independent and stay green on 8.
- **The exception, and it matters.** The live session test in
  `crates/plurxd/src/transcode/tests/chunk_05.rs` branches on
  `pacing_caps().await.initial_burst` at `:1337`: on a build that declares
  the option without honouring it — which the comment at `:1331` names as
  ffmpeg 8 — it prints `INFO: … does not honour -readrate_initial_burst` and
  **skips** the ahead-window and suspend-resume assertions (`:1346-1352`).
  It does not fail, so moving every lane to 8 would retire that coverage
  silently, with a green suite and an INFO line nobody reads.

So the answer to §3.4's audit question is neither of the two it offers. No
test *requires* ffmpeg 6, so no lane has to be retained to keep the suite
green; but one test *is* weaker on 8, so retiring the last burst-honouring
runner is a real coverage decision, not bookkeeping. Whoever executes M5
should either keep one lane on a burst-honouring build for that test, or
change `chunk_05.rs` to assert the paced-rate behaviour on 8 instead of
skipping — and say which in VALIDATION.md, as §3.4 requires.

This is a source audit only. It does **not** establish that `make unit` is
green on the shipped Jellyfin ffmpeg 8 build; that is M5's acceptance.

**M5 fallback decision, 2026-09-29.** The versioned
`pjunod/ansible` `github-runners/` role registers GitHub Actions runners,
while Forgejo is this repository's CI control plane. A read-only check on
`media1` found four active Forgejo runner units using independent
`/opt/forgejo-runner*/.runner` registrations: all four expose
`general`/`high-cpu`/`ubuntu-26.04`, none exposes `ffmpeg-8`; the host's
`/usr/bin/ffmpeg` is distro 8.0.1, not the Jellyfin package. No versioned
Forgejo provisioning owner was identified. M5 therefore takes the
`runtime-assets` container fallback, not a guessed Ansible change.
`main-fast-lane.yml`'s existing Ubuntu 24.04 `rust_compile` job runs
`make unit` on ffmpeg 6, preserving `chunk_05.rs`'s burst-honouring
assertions. The full-sweep jobs move to Jellyfin 8 only after a separately
published CI image has been smoke-checked and its immutable digest written
into `ci.yml`. No runner label or live host is changed by this choice.

**Current-main composition, 2026-10-01.** The four full-sweep jobs are
`check`, `cluster_daemon`, `web_layout` and `vod_web`. Main's landed #660
removed the old fifth `ci.yml` coverage job and moved diagnostic measurement
and dated badge publication to `coverage.yml`; #661 runs that workflow on
general/high-cpu workers in `ubuntu:24.04` with pinned FFmpeg 6, and #667
corrects its installer action pin. P02 preserves all three complete deltas.
The diagnostic coverage lane and the fast lane remain separate FFmpeg 6
consumers; neither uses the private Jellyfin 8 image. The fast lane's
`make unit` still retains the burst-honouring regression. The M5 contract
`test_m5_shipped_ffmpeg_jobs_use_one_digest_and_keep_burst_coverage` checks
this four-job/older-runtime split. The historical five-job audit above is
not a claim about the current workflow.

### 3.5 Dockerfile base pin and the release profile

Pin: `FROM rust:1-bookworm@sha256:<digest> AS build` and
`FROM debian:bookworm-slim@sha256:<digest> AS runtime-assets`, with a
comment stating the digest is the system-library pin (the compiler is
pinned by `rust-toolchain.toml`), and a `tests/operations` check that both
`FROM` lines carry a digest. The weekly `rust-audit.yml` gains a step that
prints the current upstream digest beside the pinned one, so drift is
visible without being automatic.

Profile, one line at a time, each its own measured PR:

```toml
[profile.release]
lto = "fat"                 # PR 3: measure build time and binary size against "thin" first
codegen-units = 1           # PR 3: same measurement; lands with or without lto=fat by the numbers
debug = "line-tables-only"  # PR 1: symbolicated native stacks; ~+10–20 % binary, no runtime cost
strip = "none"              # PR 1: "debuginfo" would remove the line tables above.
                            #       If size matters, PR 2 ships split debug files instead.
overflow-checks = true      # PR 4: changes runtime behaviour (a wrapped counter becomes a panic);
                            #       run make test-full and a week on lab1 before the fleet
```

No semicolons, no `strip = "debuginfo"` (assessment 18).

**Pin landed 2026-09-23** (`claude-opus-5`); **the release profile was
untouched on that date** (superseded — see the 2026-10-04 note at the end of
this section). `Dockerfile:9` and `:35` now read:

```dockerfile
FROM rust:1-bookworm@sha256:93ce27a88655056a51dbdd8f5f2d7ddc071c7b0070fb288a37b5a285fc83971e AS build
FROM debian:bookworm-slim@sha256:3783cc01769c7b2b1b83a5c5ad96c815348e28ed7da68e2e3687004faa906251 AS runtime-assets
```

Both are **index** digests (`application/vnd.oci.image.index.v1+json`), not
per-platform manifest digests, because the image is built for amd64 and arm64
from the same `FROM`. They were read with `docker buildx imagetools inspect`
on lab3 on 2026-09-23, and each was verified to be the SHA-256 of the
manifest bytes `--raw` returns. `tests/operations/test_contracts.py`'s
`test_dockerfile_base_images_are_pinned_by_digest` rejects any registry
`FROM` in `Dockerfile` that carries no digest, and
`test_base_image_pin_drift_is_reported_weekly_and_gates_nothing` pins the
drift report onto `rust-audit.yml`'s weekly `scheduled` job, where
`scripts/image-base-drift` prints each pinned digest beside the current
upstream one under `continue-on-error` and `if: ${{ !cancelled() }}`. The
condition was added after review: `continue-on-error` only keeps the step's
own failure from failing the job and does not make it run after an earlier
step failed, so without the condition the report was skipped in every week
the audit it rides on went red. The contract test now asserts it. That step
has **not** been observed
running on a CI runner; it is non-gating by construction, but the claim here
is only that it is wired, not that it has reported.

`docker/Dockerfile.store-shard:8` pins `rust:1.97.1-bookworm` by version tag and is
left alone: the contract test covers `Dockerfile`, which is what ships.

The profile block above — `lto`, `codegen-units`, `debug`, `strip`,
`overflow-checks` — is **unchanged in `Cargo.toml`**. Each of PRs 1-4 is
gated on a measurement (image size delta, a symbolicated backtrace from a
release build, cold build time on the `high-cpu` runner, seven days of lab1
journal) and none of those was run here. PR 1's acceptance
is a symbolicated backtrace from a deliberate `panic!` behind a hidden CLI
flag on the release binary; PR 2 (`split-debuginfo = "packed"` plus
uploading the `.dwp` beside the image) only if PR 1's size delta on the
image exceeds 15 %; PR 3 records `time cargo build --release` cold on the
`high-cpu` runner and `ls -l target/release/plurxd` for thin vs fat and
CGU 16 vs 1, and lands the combination whose build-time cost Paul accepts;
PR 4 records `make test-full` green and seven days of lab1 journal with no
`attempt to add with overflow` panic. `panic = "unwind"` stays (review
§4.6).

**2026-10-04 note — profile C is the release profile.** The two paragraphs
above describe the tree before M6's release-profile half. `Cargo.toml`'s
`[profile.release]` now reads `lto = "thin"`, `debug = "line-tables-only"`,
`strip = "none"`, `split-debuginfo = "packed"`, with the comment "Paul
selected profile C on 2026-09-30". The `Dockerfile` build stage copies
`plurxd.dwp` and `plurx-cluster-check.dwp` out of the release target and the
runtime image installs both beside their executables in `/usr/local/bin`.
`overflow-checks` is not set in the release profile, so PR 4 has not landed,
and `lto`/`codegen-units` keep their thin/default values. This is on `main`
since 2026-10-04 (#793), and every node runs an image built this way.

### 3.6 Fuzz targets

Four `[[bin]]`s in `fuzz/Cargo.toml`, each a bounded callable seam, each
with a seed corpus of valid and invalid inputs and the same
`-max_total_time=900` budget and artefact upload as `inspect_sup`:

| Target | Seam | Seeds | Bound |
|---|---|---|---|
| `fmp4_reader` | `FragmentReader::new(); push(data); loop next_unit()` | `init.mp4` + two fragments from a real remux (generated fixture, not library media), truncated and bit-flipped variants | `push` in ≤64 KiB slices; stop after 1 000 units; `-rss_limit_mb=1024` |
| `rpu_rewrite` | `Converter::for_init(&init)` then `convert(&mut fragment)` over units from `fmp4_reader`'s corpus with DV NALs | a Profile 7 → 8.1 fixture the `dv-evidence` script already builds | same as above; `Refused` is a valid outcome, a panic is not |
| `nfo_parse` | `scan::nfo::parse(&str)` | the three fixtures in `scan/nfo.rs` tests, plus malformed XML | input ≤1 MiB |
| `epub_facts` | `read_epub_facts(&path)` on a tempfile from the fuzz input; `parse_epub` likewise (a second target if the first is cheap) | a minimal EPUB 2 and EPUB 3, a zip bomb, a missing `mimetype` | `-rss_limit_mb=1024`, tempfile deleted per iteration; the 620 MiB memory-bound proof stays an ignored test, not a fuzz seed |

Rules: filesystem-input seams get a tempfile harness that never reads
outside it (assessment F-build-13); each crash artefact is promoted to a
unit test in the parser's own `mod tests` before the fix merges;
`test_evidence_workflows.py:119`'s assertion extends to all five targets.
Fifteen minutes per target (the 900 s budget) is a budget, not coverage
evidence — each job's summary prints executions and corpus growth so a
target that stops finding new edges is visible.

**As built, 2026-09-24/25 (`plan/P-02-2`, claude-fable-5-1).** The four
targets, `scripts/fuzz-seeds`, `scripts/fuzz-campaign`, the nightly
`parser-fuzz` matrix job and the operations-test extension landed. Where the
table above and the code differ, the code is right and the reason is here:

- **A second fuzz package.** The four targets are `fuzz/parsers/`
  (`plurx-parser-fuzz`: its own `Cargo.toml`, lock, `fuzz_targets/`,
  `corpus/` and `artifacts/`), not `[[bin]]`s beside `inspect_sup` in
  `fuzz/`. A package's dependencies are built for every one of its bins, so
  adding `plurx-core` to the PGS package would have put ~240 crates under
  AddressSanitizer in front of the PGS job's 20-minute step. `inspect_sup`
  and `fuzz/Cargo.lock` are untouched. A campaign is
  `cargo +nightly-2026-08-01 fuzz run --fuzz-dir fuzz/parsers <target>
  fuzz/parsers/corpus/<target>`; `fuzz/parsers/Cargo.lock` was seeded from
  the root lock so the fuzzer resolves the versions that ship.

- **`rpu_rewrite`'s seam.** `Converter::for_init` / `convert` do not exist;
  the module header of `transcode/dvconvert.rs` explains why the
  between-two-ffmpegs form was withdrawn. The seam is
  `convert_length_prefixed(sample, nal_length_size, &mut out)`, and the
  target drives it directly over a length-prefixed sample, with the first
  input byte choosing the `hvcC` width (the three legal widths get seven
  slots in eight, an illegal width one). Its seeds are the repository's own
  Profile 7 RPU (`tests/playback/dv-p7-rpu.hex`) framed as samples, not
  `dv-evidence` output, which needs a server and a real title.
- **Bounds.** Input caps are 4 MiB (`fmp4_reader`) and 1 MiB (the other
  three). The reader target's unit cap is a termination guard at 2²⁰, not
  1 000: a well-formed 4 MiB input cannot reach it, so it fires only for a
  reader that yields without consuming. `-rss_limit_mb` stays at libFuzzer's
  2048 default rather than the 1024 written above: `epub_facts` peaks at
  991 MiB under AddressSanitizer with the reader's own 12 MiB cover cap in
  force, so 1024 would report the sanitizer's overhead as a finding.
- **Tempfile.** `epub_facts` reuses one `NamedTempFile` per thread, truncated
  and rewritten per input, exactly as `inspect_sup` does; the reader is
  handed that path and nothing else. Deleting and recreating per iteration
  bought nothing the reuse does not.
- **`parse_epub`.** No such function; `read_epub_facts` is the catalogue
  seam and the only one a scan reaches. No second EPUB target.
- **Seeds are generated, committed and reproducible.** `scripts/fuzz-seeds`
  writes 13 / 14 / 20 / 17 seeds (≈ 140 / 60 / 80 / 550 KiB); the fMP4 ones
  come from a one-second 64×64 lavfi pattern through libx264, so an x264
  build change can move bytes in them, which is why regeneration is a PR
  that names its build and not a nightly step. `scripts/fuzz-seeds --check`
  runs in the job so an emptied corpus fails before the campaign.
- **The fuzz workspace patches its own `dolby_vision` and `bitvec_helpers`.**
  `fuzz/parsers/Cargo.toml` is a separate workspace and does not inherit the
  root `[patch]` table; the first campaign after the fix below was still
  fuzzing the registry crate until the rows were added there too. Keep the
  two tables in step.
- **Debug assertions are on in the nightly.** `cargo fuzz run` without `-O`
  builds `--release` and adds `-Cdebug-assertions`, so overflow checks are on
  in the campaign and off in the shipped binary. That is wanted (an overflow
  is a finding) and it is why `bitvec_helpers` is vendored too: its `read_ue`
  shifted `1 << 64` on sixty-four zero bits, a panic under the campaign and a
  wrong value in production. The local acceptance runs below used `-O`.

**Findings, first hour.** `fmp4_reader`, `nfo_parse` and `epub_facts` ran
60 s, then 450–300 s, clean (1.1 M / 1.0 M / 21 K executions in the first
minute; 3.2 M / 76 K in the longer runs). `rpu_rewrite` found three ways for
a malformed RPU to stop the conversion inside its first ten thousand
executions, all in the `dolby_vision` 3.4.0 dependency: an allocation sized
from an unbounded ue(v) count (`num_ext_blocks` in the hundreds of millions
→ a 0x603c2cfd0-byte, ~25.8 GB `Vec::with_capacity` → the process aborts),
an `unimplemented!()` two bits away from any valid RPU, and an
`unreachable!()` reached by any level 8/9/10 block with an unlisted length
(those two unwind the converting task, not the process). The crate is now
vendored under `vendor/dolby_vision` with refusals in place of those (its
`PLURX-PATCH.md` has the table, five patches after the review added capped
capacity hints and a per-component mapping-method check that closes a
write-side index panic), `dvconvert` refuses any RPU NAL over 64 KiB before
parsing, and each fuzz input is a fixture under
`tests/playback/dv-p7-rpu-hostile-*.hex` with a test in `dvconvert`'s own
`mod tests`, per the rule above. `bitvec_helpers` 4.0.2, the bit reader
under it, is vendored for two Exp-Golomb overflows the review found. The
vendoring follows `vendor/rust_decimal`: workspace exclude,
`[patch.crates-io]`, `scripts/vendor-audit-lock`, THIRD-PARTY-NOTICES §3.
After the patches `rpu_rewrite` ran 900 s clean: 11.4 M executions, 5 103
new corpus units, 523 MiB peak RSS.

---

## 4. Guardrails (non-goals)

- **Do not set a directive without its observed value.** The table's
  "observe first" column is the gate; a limit chosen from a blog post is
  what the assessment rejected.
- **Do not set `OOMScoreAdjust` without the child `pre_exec`.** Alone it
  makes every ffmpeg as protected as the daemon, which is the opposite of
  the goal.
- **Nothing in `pre_exec` beyond raw syscalls on pre-computed values.** No
  `format!`, no `tracing`, no `std::fs`, no `CString::new` (allocates).
- **Do not keep child priorities that measurably slow realtime delivery.**
  The measurement in §3.2 decides; "sensible defaults" do not.
- **Do not set `MemoryHigh` or `MemoryMax` in this plan.** No ceiling has
  been measured; a throttle stalls playback without a log line.
- **Do not enable `PrivateTmp` until the grep and the playback matrix are
  recorded**, and do not move scratch to `/tmp` to "use" it.
- **Do not widen the ffmpeg action to accept two majors** (`action.yml:120-125`
  says so). One lane, one major; a second major is a second lane.
- **Do not write `strip = "debuginfo"` with `debug = "line-tables-only"`**;
  the first deletes the second.
- **Do not land `lto = "fat"`, `codegen-units = 1` or `overflow-checks`
  without their measurement PRs.** They are trade-offs; the review's
  snippet was corrected to say so.
- **Do not fuzz with library media** or commit any real file as a seed;
  fixtures are generated (`dv-evidence`, `mkpgs`, the nfo test strings).
- **Do not remove the Windows job-object path** while adding Unix
  priorities; the `#[cfg(unix)]` guard is the contract.

---

## 5. Milestones

Draft PRs into `main` under the fast lane; server changes run `make unit`
plus the focused command named.

### 5.1 M1 — observe the fleet (no code)

GPT prompt:

```text
On media1 and lab1 (both run the container), during a busy evening (≥2
transcodes, a direct play, a DVR recording — start them if needed with
Harbor Lights / Night Tide): `docker exec plurxd sh -c 'cat
/proc/1/limits; ls /proc/1/fd | wc -l; cat /proc/1/oom_score_adj; cat
/sys/fs/cgroup/pids.current /sys/fs/cgroup/pids.max 2>/dev/null; for p in
$(pgrep ffmpeg); do cat /proc/$p/oom_score_adj; done'` and on the host
`docker stats --no-stream plurxd`. Repeat idle. Also `systemctl show
plurxd -p LimitNOFILE -p TasksMax -p TasksCurrent -p MemoryCurrent` on any
bare-metal node if one exists. Report each command's output per node,
labelled busy/idle.
```

Acceptance: §3.1's "observe first" column has media1 and lab1 values with a
date.

**Partial, 2026-09-23** (`claude-opus-5`). §3.1.1 records idle values for
lab3, lab4 and media1 with the command that produced each. No busy-evening
sample and no host named media1 or lab1; the prompt above is unchanged and
still has to be run.

### 5.2 M2 — `NOFILE` raise at startup and the `ulimits`/`LimitNOFILE` rows

Per §3.3 and the first table row, values from M1.

Acceptance: `cargo test -p plurxd rlimit` (the `ulimit -n 256` child test);
after deploy, `docker exec plurxd cat /proc/1/limits | grep 'open files'`
shows the new soft = hard; a week of journal with no `EMFILE`/`Too many
open files`.

**The startup raise landed 2026-09-23** (`claude-opus-5`); **the table row
did not** — see §3.3. The test is `cargo test -p plurx-core rlimit`, not
`-p plurxd`: the raise lives in `plurx_core::process::rlimit`, and
`cargo test -p plurxd open_file_limit` covers the daemon's reporting of it.
The two post-deploy halves of the acceptance — `/proc/1/limits` showing soft
= hard, and a week without `EMFILE` — are **outstanding**, because this
session deployed nothing.

### 5.3 M3 — child priorities behind a measurement

`lower_child_priority`, wired at every `ffmpeg_bin()` site, the grep test,
`OOMScoreAdjust=-500` in the unit and `oom_score_adj` `+500` from the
child, the realtime measurement on media1 recorded in §3.2 with the values
that stayed.

Acceptance: `cargo test -p plurxd child_priority` asserts a spawned `sh -c
'cat /proc/self/oom_score_adj; nice'` child reports `500` and `10` (or the
chosen values) while the test process reports its own; on media1 `for p in
$(pgrep ffmpeg); do cat /proc/$p/oom_score_adj; done` prints the child
value and `/proc/$(pidof plurxd)/oom_score_adj` the daemon's; the segment
cadence table before/after is in the PR.

**Built 2026-09-25** (`claude-opus-5-5`, [PR #518](http://forge.lan:3000/noirr/plurx/pulls/518)), as §3.2.2
describes, after Paul's go. The acceptance test is
`cargo test -p plurx-core process::priority`
(`each_class_runs_its_child_at_the_class_nice_ionice_and_oom_score` reads
each class's child back from `/proc/<pid>/stat`, `ioprio_get` and
`/proc/<pid>/oom_score_adj`, and checks the test process kept its own), not
`-p plurxd child_priority`: the launcher lives in `plurx-core`. The
`OOMScoreAdjust` half moved to M4. The media1 readback and the cadence table
are **post-merge** evidence; the steps are in the execution log.

### 5.4 M4 — `TasksMax`/`pids_limit`, `PrivateTmp`, hardening trio

The remaining table rows, each with its validation run on lab1 (the
playback matrix for `PrivateTmp`, GPU selection for
`ProtectKernelTunables`).

Acceptance: `systemd-analyze security plurxd` score improves and is pasted
in the PR; lab1 plays direct, copy HLS, transcode with burned text
subtitles, and records one DVR programme under the new unit; `make
operations-check` green with an updated unit-file text contract if one
exists.

**Not started (2026-09-25), with `OOMScoreAdjust=-500` added to it.** No
node runs `deploy/plurxd.service` (§7 question 1), and every row's
acceptance is a playback matrix or a GPU selection under the new unit on a
lab VM, which a transient unit on lab3 cannot stand in for; `TasksMax` also
still lacks its observed peak. The steps are in the execution log.

**Compose rows proposed, 2026-10-02 (claude-opus-5-5, for Paul to ratify;
nothing deployed).** §7 question 1 found no node running
`deploy/plurxd.service`, so the systemd rows above harden an install path
with nothing behind it. What the fleet inherits is the Compose service.
Rescoping M4 from the unit to Compose is **Paul's call**; this is the
proposal he would ratify, with the read-only evidence for each row. The
systemd rows stay as written for bare-metal installs.

Production deploys this repository's own `deploy/docker-compose.yml`:
`docker inspect plurxd` on lab4 reads
`com.docker.compose.project.config_files=/opt/noirr/plurx/deploy/docker-compose.yml,/opt/noirr/plurx/deploy/docker-compose.override.yml`
(working directory `/opt/noirr/plurx/deploy`, a checkout of this repository
plus the host's untracked override, which the separate ansible repository
provisions). Because the tracked file **is** what production runs, the rows
are documented here and not committed to it: a commit there would change the
fleet on its next deploy without the ratification and lab matrix below.

Evidence, read 2026-10-02 14:38 UTC on all four nodes (lab3, lab4, media1,
lab6), each container started 06:19–06:33 UTC that day:

```text
$ docker inspect plurxd --format '{{json .HostConfig}}'        # lab4, abridged
"LogConfig":{"Type":"json-file","Config":{}} "CapAdd":null "CapDrop":null
"GroupAdd":["109"] "OomScoreAdj":0 "SecurityOpt":null "PidsLimit":null
"Ulimits":null "Devices":[{"PathOnHost":"/dev/dri",...}] "Privileged":false
"ReadonlyPaths":["/proc/bus","/proc/fs","/proc/irq","/proc/sys","/proc/sysrq-trigger"]
$ docker exec plurxd grep -E '^(Cap|NoNewPrivs|Seccomp)' /proc/1/status   # all four
CapInh/CapPrm/CapEff/CapAmb 0000000000000000   CapBnd 00000000a80425fb
NoNewPrivs 0   Seccomp 2
```

| Compose key | Proposed | Observed today | Why it is safe / what it buys | Validate on the lab instance |
|---|---|---|---|---|
| `oom_score_adj` | `-500` | `0` on all four (`HostConfig.OomScoreAdj`, `/proc/1/oom_score_adj`) | M3 (§3.2.2) gives every child `+500` (realtime) or `+800` (background) from its own `pre_exec`. Raising a value needs no capability; the runtime sets `-500` as root, which is also the floor the daemon could not go below later. So children still rank far above the daemon for the OOM killer, which is §3.1's intent, and the daemon no longer ties with a wedged x265 | `/proc/1/oom_score_adj` reads `-500`; under two transcodes each ffmpeg reads `500` or `800`; `plurx_child_priority_unapplied_total` stays 0 |
| `security_opt` | `["no-new-privileges:true"]` | `NoNewPrivs: 0` | The daemon runs as `1000:1000` (`user:` at `deploy/docker-compose.yml:117`, the override's `group_add` for the render group). Nothing it spawns (ffmpeg, ffprobe, the static probe, `dovi_tool`, `mkvmerge`, `find`) needs a setuid or file-capability gain: the image's only setuid/setgid files are the Debian base's `su`, `mount`, `umount`, `passwd`, `chfn`, `chsh`, `gpasswd`, `newgrp`, `chage`, `expiry` and `unix_chkpwd`, and no file carries a capability xattr (read from every layer of §5.6's image). This is the Compose form of the unit's `NoNewPrivileges=true` and `RestrictSUIDSGID=true` | `NoNewPrivs: 1`; the playback matrix and a DVR recording succeed |
| `cap_drop` | `[ALL]` | effective, permitted and ambient sets already empty; bounding set `0xa80425fb` (Docker's default fourteen) | An unprivileged process holds no effective capability, so the drop changes only what an `execve` of a setuid or file-capability binary could regain. Ports are 32400–32402/tcp and 32414/udp (no `NET_BIND_SERVICE`); GPU access is the `/dev/dri` device plus the render group, not a capability. A host that overrides `PUID`/`PGID` to 0 would lose `CHOWN`/`DAC_OVERRIDE` over its data directory, so the row says so in its comment | `CapBnd: 0000000000000000`; scratch, DVR and data-dir writes succeed; QSV/VAAPI still selected |
| `logging` | `driver: json-file`, `max-size: "50m"`, `max-file: "5"` | `json-file` with no options on all four, and `daemon.json` sets none (lab4) | The current container's log was 0.26–4.2 MB after ~8.3 h (largest lab3, ~12 MB/day), and grows without bound for as long as one container lives. 250 MB is about three weeks at that rate, so the week-without-`EMFILE` check (§3.1) can still read `docker logs` | `docker inspect --format '{{json .HostConfig.LogConfig}}'` shows both options; `docker logs` still answers |
| `pids_limit` | `4096`, **pending** | cgroup `pids.max` is the host slice default (29 428–74 782); `pids.peak` since start 146 (lab3), 150 (lab4), 147 (media1), 195 (lab6) | 195 is 4.8 % of 4096, but the day's load is unknown and is not §3.1's named busy sample (two transcodes, a direct play, a DVR recording). The row lands only when that sample's `pids.peak` is ≤ 1024 (25 %) | `pids.peak` read during the busy sample |
| `ulimits.nofile` | **not proposed** | soft/hard 524 288 after §3.3's startup raise | 65 536 would lower the limit the daemon already has (§3.1.1) | — |

Already true of the container and so not proposed: `/proc/sys` is mounted
read-only (`ReadonlyPaths`), the Compose equivalent of
`ProtectKernelTunables=true`; the container has its own `/tmp` (the
`PrivateTmp=true` row); Docker's default seccomp profile (`Seccomp: 2`)
admits `personality(2)` only for a short list of personas, close to what
`LockPersonality=true` buys. `read_only: true` for the root filesystem is a
separate question (font and probe caches) and is not part of this proposal.

The rows as they would read in the `plurxd` service of
`deploy/docker-compose.yml` once ratified:

```yaml
    oom_score_adj: -500        # children set +500/+800 themselves (§3.2.2)
    security_opt:
      - no-new-privileges:true
    cap_drop:
      - ALL                    # an unprivileged daemon holds none; PUID=0 hosts need CHOWN/DAC_OVERRIDE back
    logging:
      driver: json-file
      options:
        max-size: "50m"
        max-file: "5"
    # pids_limit: 4096         # pending the busy sample's pids.peak <= 1024
```

Acceptance, once ratified, on an owned lab instance from the image §5.6
records (not production): recreate with the rows, read back
`docker inspect` and `/proc/1/status`, then play direct, copy HLS, a
transcode with burned text subtitles and one DVR programme, and confirm the
GPU probe still selects QSV/VAAPI. Any row that breaks a step stays out and
is recorded. The fleet rollout is a later deploy through the normal path.

### 5.5 M5 — jellyfin-ffmpeg 8 in CI

The §3.4 container fallback: Dockerfile `ci` stage from `runtime-assets`,
with pinned Rust 1.97.1, Node 22 and Playwright 1.62.0/Chromium; one
published immutable image digest in the five `ci.yml` jobs, each with
`major: "8"`; the existing ffmpeg-6 `main-fast-lane.yml` `make unit` job
explicitly retained for burst-honouring coverage; and VALIDATION.md's
ffmpeg paragraph. The image must exist and be smoke-checked before the
workflow branch is pushed.

Acceptance: the `check` job's step summary reads `expected major: 8`
`resolved: ffmpeg version 8…jellyfin`, with the Jellyfin executable and
package; `make unit` green inside the CI image and in the retained Ubuntu
24.04 fast lane; `grep -n "ffmpeg-6" .forgejo/workflows/ci.yml` returns
nothing, while VALIDATION.md names the retained lane.

**Original image publication sequence (completed 2026-09-30).** Wait until the Mac is free of
the seek gate; Docker Desktop was not running at source-preparation time.
Build the exact committed M5 tree locally for Linux amd64, then smoke the
image before any registry write. The CI stage builds runtime assets and
tooling, not the release binary. These commands contain no credential:

```bash
source_sha="$(git rev-parse HEAD)"
docker buildx build --platform linux/amd64 --target ci --load \
  --build-arg "PLURX_CI_SOURCE_SHA=$source_sha" \
  -t plurx-ci:m5-local .
docker run --rm --platform linux/amd64 plurx-ci:m5-local sh -ec \
  'rustc +1.97.1 --version; node --version; ffmpeg -version | sed -n "1p"; \
   test "$(readlink -f "$(command -v ffmpeg)")" = /usr/lib/jellyfin-ffmpeg/ffmpeg; \
   python3 -c "import importlib.metadata; assert importlib.metadata.version(\"playwright\") == \"1.62.0\""'
docker image inspect plurx-ci:m5-local \
  --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}'
docker run --rm --platform linux/amd64 plurx-ci:m5-local python3 -c \
  'from playwright.sync_api import sync_playwright; p=sync_playwright().start(); b=p.chromium.launch(headless=True, args=["--no-sandbox"]); b.close(); p.stop()'
```

Check that the label equals `source_sha`, Chromium starts headless, and the
FFmpeg action reports the Jellyfin package. Then, with explicit registry
authorization and the operator's existing Docker login, publish only the
unique source-SHA tag:

```bash
image="forge.lan:3000/noirr/plurx-ci:p02-m5-${source_sha}"
docker tag plurx-ci:m5-local "$image"
docker push "$image"
docker buildx imagetools inspect "$image" | sed -n '/^Digest:/p'
```

Resolve the registry manifest digest from that output and put the
`forge.lan:3000/noirr/plurx-ci@sha256:<digest>` reference into all five
jobs before pushing the workflow branch. A tag, local image ID, or Dockerfile
base digest is **not** the published CI image digest. No workflow with the
`M5_CI_IMAGE_DIGEST_REQUIRED` placeholder is pushable.

**Publication receipt, 2026-09-30.** The retained smoke-tested artifact was
published privately at the unique `p02-m5-d1a334853a45d31ec81c6d24f96529bd8752a07a`
tag, manifest
`sha256:6a989b4d92f55b29befa9eae08f9cd59940b3067d771629549ebf5ab1f4d433d`.
All nine OCI blobs were checksum-verified before publication. Its image-input
fingerprint remains
`aaa581bde3e453f15e3ee5942d36cb4fb40826e53fba75a5e0c33ef1a1281701`
on the current effort integration; the original source revision label is
unchanged. No rebuild, source relabel, moving runtime tag or fleet deployment
occurred. Host-only registry requests refused cross-origin redirects and
verified the package owner's private visibility and anonymous denial before
and after publication.

The supplied Forgejo management token could read an actual private manifest;
it was not copied into CI. A `noirr` token scoped only to `read:package` also
read an actual private manifest (HTTP 200) and was stored as repository secret
`CI_REGISTRY_PULL_TOKEN`. The five jobs use that secret with owner `noirr`
and the identical published digest. No credential file or Docker login was
created. This resolves publication and pull authorization, not the owed real
FFmpeg 8 unit lane, campaign receipts or full plan qualification.

### 5.6 M6 — Dockerfile digests and release profile PR 1

Digest pins with the drift-print step; `debug = "line-tables-only"`,
`strip = "none"`; the hidden panic flag for the acceptance.

Acceptance: `python3 -m unittest tests.operations.test_contracts -k
dockerfile_base_is_pinned`; `docker build` reproduces; `plurxd
--diagnostic-panic` (hidden) on the release binary prints a backtrace with
`crates/plurxd/src/…:<line>` frames; image size delta recorded.

**Digest half landed 2026-09-23** (`claude-opus-5`), with the drift step; the
test is `-k dockerfile_base_images` (§3.5 names both new tests). **The
release-profile half did not land at all**: no `debug = "line-tables-only"`,
no `strip = "none"`, no hidden panic flag, no image-size delta, and no
`docker build` was run from the pinned Dockerfile. Those are the parts that
need a release build to mean anything.

**Release-profile half measured 2026-09-25** (`plan/P-02-2`,
claude-fable-5-1) **and not shipped as written.** The hidden flag landed as
the subcommand `plurxd diagnostic-panic` (a subcommand is the shape this CLI
gives every action; `Command::DiagnosticPanic`, `#[command(hide = true)]`).
Four profiles were built from the same tree (`4dd1cfcc`, identical in
content to `c5ee15d8`, the same tree under its final history) on lab3 with the pinned 1.97.1, 16 threads, thin LTO,
`cargo build --release -p plurxd --bin plurxd` after `cargo clean`, and
`RUST_BACKTRACE=1 plurxd diagnostic-panic` run on each binary:

| Profile | `plurxd` bytes | vs A | gzip (image-layer proxy) | vs A | Build wall / peak RSS | Backtrace |
|---|---|---|---|---|---|---|
| A `strip = "symbols"` (main) | 83 637 528 (79.8 MiB) | — | 31 187 341 | — | 6 m 27 s / 8.9 GB | panic line only; **"stack backtrace:" is empty** |
| B `debug = "line-tables-only"`, `strip = "none"` (PR 1 as written) | 440 675 232 (420 MiB) | **+427 %** | 103 867 528 | +233 % | 6 m 55 s / 10.6 GB | full: `plurxd::diagnostic_panic at ./crates/plurxd/src/main.rs:372:5`, `{async_fn#0} at ./crates/plurxd/src/main.rs:413:37`, `main at …:363:7`, tokio and std frames with paths |
| C B + `split-debuginfo = "packed"` (PR 2 as written) | 241 166 712 (230 MiB) + `plurxd.dwp` 185 212 632 (177 MiB) | +188 % (binary alone) | 61 732 532 + 38 458 907 | +98 % (binary alone) | 7 m 12 s / 11.3 GB | full, as B, with the `.dwp` beside the binary |
| D `debug = "line-tables-only"`, `strip = "debuginfo"` | 113 813 160 (109 MiB) | **+36 %** | 34 786 422 | **+11.5 %** | 6 m 48 s / 11.2 GB | named frames, no lines: `plurxd::diagnostic_panic`, `plurxd::dispatch::{closure#0}`, `plurxd::main` |

`size(1)` shows A and B within 20 KiB of each other in `text` + `data`; the
whole difference is debug sections. The image delta is the binary delta:
`Dockerfile` copies `plurxd` and `plurx-cluster-check` into a
`debian:bookworm-slim` base and nothing else changes, so B's image grows by
~357 MB uncompressed and ~73 MB as a compressed layer; no `docker build` was
run because lab3's disk was at 95 % and the binary is the whole of the delta.
On the 2-CPU cloud host that measured A first (83 553 536 bytes, an 84 KiB
path-string difference from lab3's), the B compile of `plurxd` was killed at
6 GB RSS by a ~7 GB cgroup where A's had taken 2.7 GB — line tables through
thin LTO roughly double the linker's peak, a number the §5.7 table wants.

**Outcome.** §3.5's premise, "~+10–20 % binary", is off by an order of
magnitude for this dependency graph (candle, tokenizers, hiqlite, reqwest
and the rest carry most of the line tables), and §5.7's own rule — split
debug only if the delta exceeds 15 % — is met by every option, so PR 1 as
written is **not** the right thing to ship and `Cargo.toml`'s profile stays
main's. The choice is Paul's (§7, question 6): D is the cheap step (named
frames, +11.5 % on the wire, nothing to publish); C is the way to line
numbers without a 420 MiB binary, at the price of a 177 MiB `.dwp` per
release that the release cut (P-03's `scripts/release-cut`) would have to
upload beside the image and an operator would have to fetch to
symbolicate; B is honest and simple and five times the download. Whichever
lands, `plurxd diagnostic-panic` on the deployed image is the check.

**Reproducible image, 2026-10-02** (claude-opus-5-5, branch
`opus/p02-repro-continuation`,
[PR #733](http://forge.lan:3000/noirr/plurx/pulls/733)). This closes M6's
"`docker build` reproduces" and "image size delta recorded" for the profile C
tree, and re-runs `plurxd diagnostic-panic` on the image itself.

*The stamp.* `crates/plurxd/build.rs` stamped `PLURX_BUILT_AT` from
`SystemTime::now()`, so no two builds of a commit could be the same binary.
It is now the build's source date (`crates/plurxd/build_support/source_date.rs`,
unit-tested from `version.rs`): `SOURCE_DATE_EPOCH` when set and non-empty,
else the `HEAD` commit's committer time when the tree is clean, else the
clock; a malformed `SOURCE_DATE_EPOCH` fails the build. A `-dirty` build is
not HEAD, so neither the build script nor `make` dates it with HEAD's time
(review of #733); and `make` takes the date from the checkout it stamps, not
from a `SOURCE_DATE_EPOCH` left exported in the shell (`make docker
SOURCE_DATE_EPOCH=…` still overrides deliberately). The field keeps its name and its job (it
still tells one deploy from the next, because two commits differ in it); its
meaning is documented as "source date". The Docker context has no `.git`, so
every image build passes the commit time: `ARG SOURCE_DATE_EPOCH` in the build
stage, `make docker`/`make docker-up` (through the Compose build args) and
`scripts/registry-push` derive it with `git log -1 --format=%ct`, and CI
package-smoke and publish-release pass it from the commit they compile.
`test_image_builds_pass_the_commit_time_as_source_date_epoch` holds the
wiring. BuildKit also takes it as the image's `created` time.

*Method.* An isolated `docker-container` builder on lab3 (`opus-p02`,
BuildKit v0.33.1, buildx 0.30.1; CPU shares 256 on cores 2–15, 18 GB), and
before each build `docker buildx prune --builder opus-p02 -af`, so the cargo
registry and both target cache mounts start empty as well
(`--no-cache` does not empty cache mounts). Each build:

```sh
docker buildx build --builder opus-p02 --no-cache --provenance=false --sbom=false \
  --platform linux/amd64 --target runtime \
  --build-arg PLURX_BUILD_REF="$(git describe --tags --always --dirty)" \
  --build-arg PLURX_BUILD_SHA="$(git rev-parse HEAD)" \
  --build-arg SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)" \
  --output type=oci,dest=buildN.tar,rewrite-timestamp=true .
```

Provenance is off because the attestation records the build's own start and
finish times; `rewrite-timestamp=true` clamps every file's mtime in each layer
to `SOURCE_DATE_EPOCH`.

*Pair 1, `9b45483e7` (the stamp fix alone):* 1,171 s and 901 s. The **Rust
output reproduced**: `plurxd`
`59e49410d1170ee4330cad452f66ed177e41e5d0b3581a10e811dff8039115ae`
(279,098,144 B), `plurxd.dwp`
`4a038fb5a4e7928def5c8de8da072167ef6f99a26a9f8b361d1ec66b4937f6bd`
(214,635,552 B), `plurx-cluster-check`
`eae1fc1dc303e1abc9d16936b51512af09193c27eed4b1f2a8681c6985c296f6`
(127,421,208 B) and its `.dwp`
`7660a6515ff7aa17908f84660f50466650ae8b19611248a1d0755cc42d0186bf`
(79,310,920 B) were byte-identical, as were eight of the nine layers,
including all four binary layers. The embedded stamp read
`2026-10-02T14:44:46Z`, the commit time. The **image did not reproduce**:
manifest `sha256:563b1172…` against `sha256:8470c836…`, because the
runtime-assets `RUN` layer (`sha256:0dcb08c9…`, 295,570,889 B compressed)
differed in 10 of its 4,549 entries:

| Entry | Why it differed |
|---|---|
| `var/log/dpkg.log`, `var/log/alternatives.log`, `var/log/apt/history.log`, `var/log/apt/term.log` | install timestamps |
| `var/cache/ldconfig/aux-cache` | inode and change times of the libraries |
| four `var/cache/fontconfig/*-le64.cache-8` | they embed the font directories' build-time mtimes (with a `rewrite-timestamp` export, as here, those mtimes are then clamped, so the baked caches are also stale; a plain `docker build` keeps them valid) |
| `usr/share/doc/plurx/ffprobe/config.log` | the configure log dumps the shell environment (BuildKit's per-build `TRACEPARENT`), the script's `mktemp -d` path, configure's own random `ffconf.*` scratch paths and a `mktemp -u` probe |

`/etc/shadow`'s `plurx:!:20728::::::` matched only because both builds ran
on the same day: `useradd` stamps the last-change day from
`SOURCE_DATE_EPOCH` or the clock (checked on the pinned bookworm base:
`SOURCE_DATE_EPOCH=86400 useradd -r t` writes `t:!:1::::::`).

*The layer fix (`9ed98a30c`).* The `RUN` now removes the logs, the aux-cache
and the fontconfig caches after its last package operation. Dropping the
font caches is harmless whichever exporter is used: the image carries six
fonts, which rescan instantly, and each ffmpeg child regenerates its cache
under its `XDG_CACHE_HOME` on the writable data volume; `useradd` gets `SOURCE_DATE_EPOCH` from the pinned `DEBIAN_SNAPSHOT`
day, which is already this layer's input. The commit time is deliberately
not declared in this stage: it would change the `RUN`'s cache key on every
commit and rebuild apt plus the static probe each time.
`scripts/build-static-ffprobe` retains the resolved `config.h` and
`ffbuild/config.mak` (and the configure line in `build.txt`) instead of
`config.log`. `test_runtime_assets_layer_drops_build_time_state` holds both.

*Pair 2, `9ed98a30c` (both fixes): **reproduced.*** 886 s and 1,201 s. The
two OCI archives are byte-identical (SHA-256
`281560581ac5f464a680ee66c6857d3c6058281b7df7276b4e7364a0fe780337`,
496,409,088 B):

| Object | Digest (both builds) |
|---|---|
| `index.json` | `sha256:bed3d8756c79f7049aaabb19bf2ecb1d8344fac54ea7e7edcc57a763d2889a17` |
| image manifest | `sha256:60afe40502fbd6b8b10b93b527e62a98dff5899f927aadbc6966c9a3559a45c5` |
| config (the Docker image ID) | `sha256:90e2a1d25c2fd3b7fed38cb66dd9d6f57cb966b4135498aad1d5a0f6eecb65f4`, `created` `2026-10-02T15:27:03Z` (the commit time) |
| layer 0, `bookworm-slim` | `sha256:774043cc…0150`, 28,238,443 B |
| layer 1, static-probe script | `sha256:660c43c2…1cda`, 1,805 B |
| layer 2, media runtime `RUN` | `sha256:e1f2bb64…cedf2`, 295,457,733 B |
| layers 3–4, notices | `sha256:7017a82b…99fc4`, `sha256:7972f9e3…0c31` |
| layer 5, `plurxd` | `sha256:04607aab…a24f`, 72,823,873 B |
| layer 6, `plurxd.dwp` | `sha256:5529463d…050bf`, 46,656,314 B |
| layer 7, `plurx-cluster-check` | `sha256:3814127d…273d91`, 34,063,466 B |
| layer 8, `plurx-cluster-check.dwp` | `sha256:f01ac004…65208`, 19,123,030 B |

| File in the image | SHA-256 | Bytes |
|---|---|---|
| `plurxd` | `a1df11fbeb99c5dd2ab4043408bbd6507c0da5d78667e82492f4eaf97fa851af` | 279,096,952 |
| `plurxd.dwp` | `4a038fb5a4e7928def5c8de8da072167ef6f99a26a9f8b361d1ec66b4937f6bd` | 214,635,552 |
| `plurx-cluster-check` | `9148263cbc0f4bb1ffe0af7db0fe31bbeeed34157fd02903223b6c64e2e5f3df` | 127,421,904 |
| `plurx-cluster-check.dwp` | `7660a6515ff7aa17908f84660f50466650ae8b19611248a1d0755cc42d0186bf` | 79,310,920 |

Both `.dwp` files are also identical to pair 1's: the commits between them
change no Rust code.

*Size.* Against the production image on lab3 at the time (`plurx/plurxd:latest`,
main `dd304bf99`, profile A, so stripped and with no `.dwp`):

| | `docker image inspect .Size` | `plurxd` | `plurx-cluster-check` | `.dwp` files |
|---|---:|---:|---:|---:|
| production, main | 1,018,459,699 | 94,160,472 | 40,883,440 | — |
| effort, profile C | 1,583,182,667 | 279,096,952 | 127,421,904 | 293,946,472 |
| delta | **+564,722,968 (+55.4 %)** | +184,936,480 | +86,538,464 | +293,946,472 |

The binaries and their debug files account for the whole delta (the runtime
layer is ~0.7 MB smaller without the removed state). Compressed, the effort
image's nine layers are 496,382,446 B, of which the four binary layers are
172,666,683 B.

*`plurxd diagnostic-panic` on the image.* Pair 2's archive was loaded as
**`plurx-opus-lab:effort-9ed98a30c`** (image ID `sha256:90e2a1d2…65f4`, kept
on lab3 for an owned lab instance) and run once:

```sh
docker run --rm --network none --read-only --cpus 1 --memory 512m --pids-limit 64 \
  --cap-drop ALL --security-opt no-new-privileges:true -e RUST_BACKTRACE=1 \
  --entrypoint /usr/local/bin/plurxd plurx-opus-lab:effort-9ed98a30c diagnostic-panic
```

Exit 101; the 3,118-byte log (SHA-256
`ed1ba83b27972b36997eff0a422e53585c839f1c1338543348067a689013a4da`) resolved
`plurxd::diagnostic_panic at ./src/crates/plurxd/src/main.rs:505:5`, the
dispatch at `main.rs:547:37`, the runtime block at `main.rs:488:6` and `main`
at `main.rs:496:7`, with tokio frames at their registry file:line. Those are
this tree's lines (`main.rs:505` is the `panic!`). It also ran with M4's
proposed `cap_drop: ALL` and `no-new-privileges`.


*Still not shown.* Both pairs ran on one day on one amd64 host, so a rebuild
on a later day or on arm64 is unexercised (the `useradd` input is now fixed;
nothing else in the layer is known to read the date). `make docker` and
`scripts/registry-push` use the default `docker` driver without
`rewrite-timestamp`, so their binaries and file contents now reproduce but
their layer mtimes, and therefore layer digests, still carry the build time;
reproducing a published digest needs the OCI or image exporter with
`rewrite-timestamp=true`, which is a change to the fleet publish path and is
not made here. The binaries themselves are the same from either path.

### 5.7 M7 — release profile PRs 2–4 (each by its numbers)

Split debug only if M6's delta > 15 %; fat LTO / CGU 1 with the build-time
table; overflow checks after `make test-full` and seven lab1 days.

Acceptance: each PR body carries its table; PR 4's acceptance is the
journal grep `attempt to .* with overflow` empty after seven days on lab1.

**2026-09-30 PR 3 preparation (not executed).** Existing draft #629 adds
[`scripts/p02-release-cost.py`](../../scripts/p02-release-cost.py): four
serial thin/fat × CGU 16/1 cold builds on the native AMD64 high-CPU runner
**host**, not a Forgejo workflow-job receipt or unit acceptance. A committed
source-only archive and an audited immutable compiler image are prerequisites.
The shipped debug/strip/panic/overflow policy stays unchanged. Each trial has
8 CPU, 24 GiB memory with no swap, 1024 PIDs and 45 minutes; the cumulative
deadline is 180 minutes and actual owned scratch is capped at 20 GiB.
Capacity/production-health checks stop only the owned trial on deterioration;
timeouts/OOMs remain failures without retry. Each target is cold and removed
after its trial; a separately bounded ten-minute fetch precedes every timed
trial, then builds use `--offline --locked` and network-none. Only download
cache may stay warm within the run. The container root is read-only with a
bounded 1 GiB temporary mount; its logging driver is bounded.
The compiler/fetch user is the host controller's numeric UID:GID (asserted
from effective container configuration), with an owned HOME under `/tmp`.
Source is read-only; target and download-cache binds are writable and owned
by that same user, so host cleanup does not encounter root-owned subtrees.
The public image's shared toolchain must be readable by this non-root user.
Host load must be at most 8 initially and 12 while the owned eight-CPU trial runs.
After the first fetch, a subsequent case may wait passively at most 60 seconds
for the original 36 GiB/40 GiB/load-8 preflight to recover, within the unchanged
180-minute cumulative deadline. Ongoing pressure/health guards remain blocking.
Wait duration/cause is recorded; failed recovery stops further cases without
retrying a compiler. The first fetch preflight is immediate.
Health/cgroup samples run every two seconds and full scratch scans every ten
seconds; observer overhead is included in wall time and recorded separately.
The 20 GiB limit is monitored, not a filesystem quota: detection may lag ten
seconds plus bounded RPC time, so a transient overshoot remains possible.
The full temporary/log allocation is conservatively reserved in the budget.
Setup/extraction/preflight failures also retain compact failure receipts and
remove only exact owned scratch, unless a live owned container requires it.
Compact source/archive/image/host provenance, timing/RSS, binary size/hash, OOM/exit
and failed logs survive cleanup. The focused operations contract is
`test_release_cost_measurement_is_serial_cold_bounded_and_not_ci_acceptance`.
The source-free tooling recipe is
[`scripts/p02-release-cost.Dockerfile`](../../scripts/p02-release-cost.Dockerfile),
based on the audited native AMD64 public Rust 1.97.1 image and recording
installed-package versions. Its provisioning is not a measured trial.
Root recipe inspection precedes execution; no profile choice, publication,
deployment or measurement result is claimed by this preparation.

**Source-free tooling provisioned, 2026-09-30 (not a cold-build result).**
One pre-start Docker logging failure was retained: the local logging driver
requires `compress=false` with `max-file=1`. No process/apt ran in that failed
attempt, and its exact container was removed. The explicitly approved finite
configuration continuation passed in 20.02 seconds with unchanged 2 CPU,
2 GiB/no-swap, PID 512 and 900-second bounds. Five host/RW samples recorded
310,751,232 peak writable-layer bytes and at least 58,612,400,128 available
memory bytes. Installed `rustc` reads `1.97.1 (8bab26f4f 2026-07-14)`.
The retained source-free local tooling image ID is
`sha256:858e143bef76b513e689a655a9733faa62f9912fc2db5dc942b11ded31fe2151`;
this is a Docker image ID, not an asserted OCI config digest. The public base
index is `0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`,
its AMD64 child is `408fe88047cef61a2087653b0c5255fa51c0f2d6d94ddedd7a2562a9b91a46f6`.
The exact provisioning container is gone and production stayed healthy with
zero restarts/readiness 200. Media1 retains both provisioning receipts;
successful receipt SHA-256 is
`070b832138823ee9313f06342973a8fd51fbaf113d1c6949bd113be0d6fd44b2`,
package-manifest SHA-256 is
`e01501eeb5973d135ac27717984da780ed012a390c3add5a2923f5afe270c40d`.
No four-way cold build, profile change or CI-job acceptance is claimed.

**Non-root prerequisite probe, 2026-09-30 (not a build).** Root's single
source-free probe confirmed the retained tooling image is readable as host
UID:GID `1000:1000`: Rust 1.97.1 and Cargo 1.97.1 read back, and HOME/Cargo
home under bounded temporary storage were writable. It used 1 CPU, 512 MiB
with no swap, PID 64, a read-only root, network-none, all capabilities dropped,
no-new-privileges and an internal 20-second timeout, with no source/cache bind
or downloads. Exit was zero with no OOM; the exact owned container was removed
and production remained healthy/restarts zero/readiness 200. No second probe
or cold compile is claimed. Effective-user/bind-role cleanup is pinned by
`test_release_cost_effective_user_and_bind_roles_preserve_host_cleanup`.

**PR 3 measured, 2026-09-30 — retain thin/16, not all M7 closed.** The
delegated decision retains the existing thin LTO/default CGU 16 for fastest
builds: every alternative took more than twice as long, and no runtime benefit
was measured. `Cargo.toml` stays unchanged; no full unit run is needed for an
unchanged profile. This settles this four-way build-cost comparison, not PR 2
split-debug plumbing, M6's full release-image/debug acceptance, or PR 4's
overflow/full-suite/seven-day acceptance. Those remain separate and open.

Measured source is exactly `f523e097a5faf98aff36903308927f018468e8cb`, not
any later documentation head. Its source-only archive SHA-256 is
`484686532b50fa4a65e50a3c6bb1fb936008591887b5407da20c3aadcece2558`.
The actual high-CPU runner **host** was media1, Intel Core Ultra 7 255H
(16 logical CPUs), Linux `7.0.0-31-generic`, native AMD64; this was not a
Forgejo workflow job, CI unit acceptance or complete release qualification.
The audited tooling image ID above and Rust 1.97.1 were used as UID:GID
1000:1000. Debug 0, strip symbols, panic unwind and overflow checks false
were fixed throughout. One bounded fetch preceded the fixed serial order
thin/16 → thin/1 → fat/16 → fat/1. Every build used a new empty Cargo target,
`--offline --locked`, and network-none. Download cache was warm; host OS caches
were not flushed. One trial per cell, no retry, and no runtime/performance
benchmark was run. Later base refreshes must preserve this old-source scope.

| LTO / CGU | GNU command wall (s) | Supervisor wall (s) | Binary bytes | GNU child/process max RSS (KiB) | Last sampled cgroup peak (bytes) |
|---|---:|---:|---:|---:|---:|
| thin / 16 | 285.84 | 287.061 | 92,729,688 | 9,128,072 | 10,093,047,808 |
| thin / 1 | 620.94 | 622.748 | 69,899,352 | 7,450,692 | 8,435,294,208 |
| fat / 16 | 612.55 | 614.364 | 81,310,968 | 10,018,608 | 11,324,690,432 |
| fat / 1 | 709.21 | 709.785 | 67,799,608 | 7,428,308 | 8,304,152,576 |

**How to read it.** Relative to thin/16, thin/1 takes 2.172× time for 24.62 %
fewer binary bytes; fat/16 takes 2.143× for 12.31 % fewer; fat/1 takes 2.481×
for 26.88 % fewer. Binary bytes are not compressed-image or runtime benefit.
GNU wall is the measured timeout/Cargo command, excluding fetch; supervisor
wall also includes preflight/start/observer time. Fetch was 3.63 s GNU wall,
4.384 s supervisor wall. GNU max RSS is the command/child-process measure,
not summed concurrent-process memory. Cgroup peak includes the whole
container's memory charge (including cache), and is the **last sampled** peak,
not an asserted exact final peak after exit. They are not interchangeable.

All four cases and fetch passed with exit zero; Docker OOM flags and every
sampled cgroup `oom`/`oom_kill`/`oom_group_kill` were zero. Observer RPC work
was 11.115 / 21.185 / 20.848 / 23.755 s across the four cases; it overlaps the
compiler, remains included, and is not subtracted to invent an adjusted time.
No cooldown was needed (all waits below 0.001 s, no cause). Actual bounds
remained 8 CPU, 24 GiB/no-swap, PID 1024, 45 minutes/case and 180 minutes total.
Initial guard was 36 GiB available/40 GiB disk/load ≤8; ongoing floor was
16 GiB/20 GiB/load ≤12, swap increase ≤512 MiB and unchanged production health.
Across recorded samples including fetch: available memory ≥48,961,646,592 B,
free disk ≥63,288,238,080 B, load ≤8.3741; swap was
6,087,905,280–6,107,533,312 B against baseline 6,107,541,504 B (no increase).
The conservative scratch upper bound peaked at 3,419,742,208 B, including
full reserved tmpfs/log capacity, below the monitored 20 GiB budget.
Health/cgroup checks were every 2 s and full scratch scans every 10 s; a
transient scratch overshoot can exist before detection because this is not
a filesystem quota. All exact owned containers and scratch
`/var/tmp/p02-m7-erfoa1zt` were removed. Production remained
healthy/restarts zero/readiness 200. M5 image inputs remain unchanged and its
private-pull credential/publication prerequisite is still pending.

After measurement, the exact source-free tooling tag/image was removed after
checking no container referenced it; the public base was untouched. The
checksum-verified remote staging archive/controller were removed. Compact
remote receipts (736 KiB) and the complete local receipts remain. Controller
session 30498 exited zero; this completes the owned measurement lifecycle.

Compact raw JSON/log/time/provenance evidence is retained on the Mac at
`/private/tmp/p02-m7-receipts.GAxzsr/receipts`. SHA-256 identities:

| Case | Binary | JSON receipt | GNU time receipt | Log receipt |
|---|---|---|---|---|
| thin/16 | `09f54f85e4fd9dce996a86e49b01053f443ddc102d21ecb89bcbc1825a1ceb5a` | `c3069d8a7ca1cb6f72b4435e7a6d58ecab80be4bfc8deaa17223e9e5fca373d1` | `4cbd26bf1aa94d91ba34fa7b7a33c77bbcf4da8e6cea2054ec40bb1525d93077` | `4c6e22fc3e7a0f371d88b28f3ea1cf8463067a17a2eac459a086c038978694ff` |
| thin/1 | `219060542a07ded0610bb52392882803c8eb8130494ddfeaa49969dc1db4bb02` | `aee2834ed035c805db302f1afd070f0a373af916b8839007db1c35faab6e910c` | `8807b59064f4939f6bea8f56bda098ec4cdab258daf611d21b60177bcb4bdbdd` | `cb3da10fedfd45fc16df67f873afd0eecd8dd1a8f280870dd58d37a809bbe828` |
| fat/16 | `5335360a6858dd1f4140264ed90e2437f4f7aa30b3c8251f2d82063500057b57` | `3b366322083ca7753f481edca992d57aa74878236d4ac4e5fba615ad170f33d8` | `ec111ce1a9906d2a6855ba1ae758834f1907470a6e2ee4dc7fa4149a76b7bf9a` | `86af333079e287418a35ec11942ce7354a5388ec8dbfb0fa0dec1de34304e9e1` |
| fat/1 | `06859af7271957ba1597c1f8ab8c0a569827e40197b40254b89648e7727df172` | `fef54615a2ff19c9c3f5a3467001733fae56f431a12b0ac777809aa84c7f47da` | `29caf094f673844288fd1881c01f90bb66378c4cdb51d88f5be1525a5fb5bea6` | `f4abda1e891f72ca29decace6dae38f2550e50c39ada6261ebd52d30419b40b3` |
| fetch | — | `0fdb5917bda8a4e59957c02d4bf010ae5cfda375753cafa2027c5b604393d948` | `8c2d56981797aae609f08b1a704a2593128c8a4ad263c537c2e73f44fb044d67` | `66c87e6e7669220f9f777a0e4425c51eb5c3783755468f57e227dc0210961875` |

Provenance JSON SHA-256:
`32c62d69a952180480600c35e1202c0fe3e2d66cc3e3787021ceda46e961a8c4`.

### 5.8 M8 — four fuzz targets

`fuzz/Cargo.toml` bins, harnesses, seed corpora, nightly steps, the
operations test extension.

Acceptance: `cargo +nightly-2026-08-01 fuzz run <target> -- -max_total_time=60`
runs each target locally without a crash; the next nightly's summary lists
five campaigns with executions and corpus sizes; `python3 -m unittest
tests.operations.test_evidence_workflows` green.

**Status (2026-09-25):** built on `plan/P-02-2`, in `fuzz/parsers/`. Local
60 s runs with debug assertions on, as the nightly runs them, against the
review-round tree: `fmp4_reader` 544 092, `rpu_rewrite` 1 085 140,
`nfo_parse` 817 151 and `epub_facts` 21 156 executions, no finding, peak
RSS 428–527 MiB; the three earlier crash inputs run clean through the new
binary. Before the `dolby_vision` refusals `rpu_rewrite` crashed within its
first minute (§3.6). `tests.operations.test_evidence_workflows` green. The
five-campaign nightly summary is **post-merge** evidence: the job has not
run on a runner yet, and its first night's summaries belong in the
execution log through the evidence-only docs PR.

**Manual receipt correction (2026-09-29):** The preceding local counts keep
their original review-round scope. PR #510 merged at `b47c5ff88867201e595a7511fe49ef606e07307e`
on 2026-09-25 at 13:18:24 UTC. A read-only Forgejo audit found no later
`validation-nightly.yml` run; its six historical runs were all before the
merge. Runtime schedules were disabled on 2026-09-10, so waiting for a night
cannot supply acceptance. The P-02 continuation prepares an explicit
`fuzz_only` boolean in the existing manual workflow (default `false`).
With `ref: main`, `fuzz_only: true` and `seed_pgs_crash: false`, it runs
`inspect_sup`, `fmp4_reader`, `rpu_rewrite`, `nfo_parse` and `epub_facts`, each
for 900 seconds, while skipping deep validation, ffmpeg 8 pacing and mutation.
The PGS step now records its starting corpus count; all five summaries show
executions and corpus before/after, and an unexecuted campaign cannot report
clean completion. Default manual dispatch still runs the full workflow;
no schedule is added.

The manual runner receipt remains **pending**. After this source change
lands, record the selected source SHA, run and job URLs, all five positive
execution counts, corpus counts/sizes and clean completed logs in this
execution log. A green workflow alone is insufficient. The focused contracts
are `test_manual_fuzz_only_keeps_all_five_campaigns_and_skips_runtime_sweeps`
and `test_fuzz_summary_records_growth_and_refuses_an_unexecuted_clean_receipt`
in `tests.operations.test_evidence_workflows`; neither runs a fuzzer.

**Post-merge receipt, 2026-10-01 — scoped M8 campaign acceptance satisfied.**
The first actual manual fuzz-only run is
[API run 3727 / UI run 3706](http://forge.lan:3000/noirr/plurx/actions/runs/3706)
on effort `d3dfbe2aeaea39f773a20cc08327bddaa74d7ea6`, with
`fuzz_only=true` and `seed_pgs_crash=false`. All five jobs completed cleanly
using `nightly-2026-08-01`. Deep, pacing and mutation suites were skipped,
not passed. Each configured budget was 900 seconds; libFuzzer reported
901 seconds including final stopping. No campaign was repeated for this
evidence-only update. These results supersede the pending runner receipt
above, without relabeling the older local review-round measurements.

| Target / job ID | Executions | Corpus files before → after | Final corpus | Outcome |
|---|---:|---:|---:|---|
| `inspect_sup` / 39480 | 3,695,229 | 2 → 204 | 836 KiB | budget spent, no finding |
| `epub_facts` / 39481 | 281,032 | 17 → 924 | 63,084 KiB | budget spent, no finding |
| `fmp4_reader` / 39482 | 6,267,134 | 13 → 366 | 2,476 KiB | budget spent, no finding |
| `nfo_parse` / 39483 | 44,062,346 | 20 → 2,084 | 8,488 KiB | budget spent, no finding |
| `rpu_rewrite` / 39484 | 36,752,979 | 16 → 802 | 3,276 KiB | budget spent, no finding |

**How to read it:** file growth is each completed campaign summary's actual
before/after count, not libFuzzer's intermediate added-unit count. A spent
budget with no finding is bounded parser evidence, not proof of no bugs.
The PGS job separately executed its explicit seed-opt-in control once:
`tests::only_the_explicit_seed_enables_the_crash_proof` passed; this is not
a repeated task-PR fast lane.

Raw logs and downloaded artifact ZIPs are retained privately. Each actual
upload ZIP hash matches the downloaded bytes; each ZIP contains one target
log, not a full corpus export. No corpus-content identity is inferred from
the file counts. Immutable receipt identities:

| Job | Raw log SHA-256 | Artifact ID | Downloaded ZIP SHA-256 |
|---|---|---:|---|
| 39480 | `4983ca31ce39e80bd0180407a54a7b5f25281c674e5f554b8c549467d59edfb3` | 1497 | `68550afd1dcc7241f677242aa2555eab093321b419bcd20e6f2e2dfca9bc3793` |
| 39481 | `e315bf8426549795fe9956a78df7adb611928b06b3a6ed71be1dfd819e536884` | 1499 | `145c9c5c03607b553425d4451d70c57d726fa56a2efa6c6e6a3fed55b1d1c945` |
| 39482 | `3c5069e6c5e1deea6de4fadbee8c3a6df8da4e9ef73fc37340c0b1782b4977ba` | 1500 | `6187b0a8c9ee40de1aae0f11322f3e5fb620dc1ded611a825077f86574bf1aaf` |
| 39483 | `875d35efb3057603ae52e34dc52aad5e5fbb7ab97e259a6b862185484b929876` | 1498 | `17f1d925a87bbf2157ebc24ba1b7dfedbb847f8ec71424e3873b9d0bbfab8598` |
| 39484 | `39dc8e855af37aa057a89cc25699f3ce0edcfd5da4a308002a2d89f58b435f43` | 1501 | `cda9b85bc165b760bbcc674be31f1e30bd5ae984fe87b47a50eb4647998f2021` |

**Separately scoped M6 file/line backtrace, 2026-10-01.** One deliberate
`plurxd diagnostic-panic` invocation on the frozen `4f243a01` artifact
resolved native file/line frames, with the paired DWP present. Exact source
is `4f243a01c04868f6a4d9a56fdb96f9aeb95ee4d8`, tree
`2814294643036f95bcf8cd51e8bc6c4e736b46bf`, image manifest
`sha256:3b7ea70808a7b212e800768b11ab90cdda35e8093177c0009c36c1b302ac4b18`.
This is not an assertion about the later `d3dfbe2a` release binary.
The full stack resolved `diagnostic_panic` at
`/src/crates/plurxd/src/main.rs:503:5`, dispatch at `545:37` and main at
`494:7`; the panic banner alone was not the proof. Expected and actual
exit were 101, OOM false, start `2026-10-01T10:28:22.712655274Z`, finish
`2026-10-01T10:28:22.840966759Z`. The owned read-only, network-none container
had no host mounts, 1 CPU / 256 MiB / 64 PIDs / 30-second deadline;
no daemon or cluster started and zero unit methods ran. Its exact owned
container was removed after retaining the raw 9,949-byte log, SHA-256
`9a0a5961e930b61a7492c79bdeed7a7b3db6311d3402aefc0cde49b58546fcb7`.

**Still open:** whole P02 and current-main qualification; full-image
reproducibility/size comparison; measured systemd/Compose peak-load and
playback/GPU matrices; realtime priority cadence/readback; and the
overflow/full-suite/workload acceptance. No deployment, service directives,
runner policy, profile settings or production load changed in this update.

---

## 6. Verification and rollout

Fast lane: `make unit` for M2/M3/M6/M7; `make operations-check` for
M4/M5/M6/M8. Fleet: M1's prompt before anything; M3's realtime measurement
on media1; M4's matrix on lab1 first, then the fleet by the ordinary serial
`make docker-image-up` (the Compose file change rides the repo checkout the
role already does). The unit file changes reach bare-metal installs through
`deploy/install`; there is no bare-metal fleet node today, so the unit is
validated on a lab VM.

Rollback: every directive is one line; reverting the line and `systemctl
daemon-reload && systemctl restart plurxd` (or `make docker-image-up`) is
the whole procedure. Profile changes roll back by the `sha-` image tag.

---

## 7. Open questions

1. **Which node is bare-metal, if any.** **Answered 2026-09-23, for the
   three reachable hosts: none.** `systemctl show plurxd -p LoadState`
   returns `LoadState=not-found` on lab3, lab4 and media1, all of which run
   the container (§3.1.1). `deploy/plurxd.service` is an install path with
   no node behind it today, so M4's validation is a lab VM, as the question
   anticipated. Hosts outside those three are unchecked.
2. **`nice`/`ioprio` values.** 10 and BE/7 are proposals; §3.2's
   measurement may settle on 5 and BE/4 or on none.
   **As built (M3):** two classes, realtime 5 / BE 4 / `+500` and
   background 15 / BE 7 / `+800` (§3.2.2); the measurement still decides.
3. **Runner provisioning ownership.** The `pjunod/ansible`
   `github-runners/` role provisions GitHub Actions, not the active Forgejo
   runner units (§3.4, 2026-09-29). M5 uses the container fallback, so no
   Forgejo runner provisioning change is proposed.
4. **Fat LTO build time on the `high-cpu` runner.** If it doubles the
   release build, Paul may prefer thin + CGU 1; PR 3's table is the input.
5. **`epub_facts` vs `parse_epub`.** Two EPUB parsers exist (metadata facts
   and the reader's publication model); whether both get a target depends
   on the first one's cost.
   **Answered 2026-09-25:** there is one, `read_epub_facts`; `parse_epub`
   does not exist. One target (§3.6 as built).
6. **Which release profile ships** (§5.6's table, 2026-09-25): A (today:
   empty backtraces), D (`strip = "debuginfo"`: named frames, +36 % binary,
   +11.5 % compressed), C (packed split debuginfo: file:line frames, 230 MiB
   binary plus a 177 MiB `.dwp` the release cut must publish), or B (file:line
   frames, 420 MiB binary). The executing session's recommendation is D now
   and C when line numbers are worth the artefact plumbing; §5.7's PR 2 is
   C. **Paul's call.**
   **Answered 2026-09-30:** Paul selected C. The dated implementation below
   supersedes the recommendation to ship D; the historical measurements stay
   measurements of their named source, not of the new release tree. Profile C
   is recorded in `Cargo.toml`'s `[profile.release]` and has shipped in every
   image since 2026-10-04 (#793), with the `.dwp` files installed beside the
   executables.

---

## Execution log

**Profile C continuation, 2026-09-30:** The separately owned
`codex/p02-packed-debug-artifacts` branch starts from effort
`8a7dbf5337584b2bb0556d0b617fef48122def2e`. Before edits it fetched newest
main `f16be4f22296f98a6bce9f2a38b76b2411759e53` and audited Cargo, Docker,
release/export/manifest tools, Windows packaging and their focused tests.
Main has no newer hunks in those build files. Open PR629
(`826d3d643cf4eca6ffa38941da25884d9118af53`) owns the intervening CI image
stage and runtime-stage extraction; this task leaves that extraction hunk
unchanged and adds only paired-debug handling. PR403's optical helper and
runtime additions are preserved: when its third binary integrates, its
binary-set contract must also retain that binary's platform debug artifact.
The workboard is not permission to restore older build behavior.

After main-sync landed, the unpublished source was ported onto actual effort
`df1e443dab63653131e2851192529eef1457242b`. Fresh main was
`1da6326d239eb0b809c8a569f36127d58a8efef9`; its removal of the duplicate
`coverage` job from `ci.yml` is retained explicitly. The effort's newer
ten-minute preflight and manual-only image publication policy remain intact:
those unrelated main/effort differences are not reverted by artifact work.
This current-tree composition is qualified separately from the earlier
tiny-fixture and old-base receipts above.

The release profile is `debug = "line-tables-only"`, `strip = "none"`,
`split-debuginfo = "packed"`. Thin LTO, default codegen units, unwind and
overflow policy are unchanged; these are the
[Cargo profile settings](https://doc.rust-lang.org/cargo/reference/profiles.html).
For the GNU amd64/arm64 container paths,
Docker copies each `.dwp` out of its cached target and beside its executable
in `/usr/local/bin`; the binary-only exporter and verified-runtime rewrite
retain the same pair. Package-smoke artifacts retain `.dwp` files, and the
immutable release image carries them beyond the workflow receipt's retention
period. Historical tags without a paired-debug copy keep schema1 and do not
invent a `.dwp` requirement.

Profile-C manifests use schema2. Their exact entry set includes each `.dwp`
and SHA-256 sidecar, binds its bytes to its executable digest and the source
tree/commit/build-ref, and checks actual compiler identity against the tagged
`rust-toolchain.toml`. Packaging rejects tracked source changes before naming
that tree; untracked generated export/packaging files remain allowed. The
bounded ELF/DWARF verifier requires symbol and
line sections, a valid DWP compilation-unit index and coverage of every
executable skeleton DWO identity. Missing, symlinked, torn, wrong-machine or
mismatched debug files fail rather than producing a flags-only receipt.
Metadata reads are capped at 32 MiB; DWP contribution ranges are checked
against their actual section sizes, without reading the whole debug payload.

Windows emits a PDB, not a `.dwp`. Its existing zip now verifies the PE
CodeView GUID/age against the MSF7 PDB identity stream and requires the
existing Windows x86_64 release machine before retaining both
`plurxd.exe` and the verified PDB under its CodeView basename (including a
hashed build basename when present). There is no macOS daemon release archive in
this workflow; macOS packed debug is a dSYM and is not represented as a DWP.
The Windows format/zip regression uses an owned synthetic PE/PDB pair, not a
claim that a Windows release was rebuilt or executed here.
Archive creation uses Python's standard `zipfile` writer, already required
by PE/PDB verification, rather than assuming the preflight host has Info-ZIP.
The regression puts a failing external `zip` on PATH and verifies the actual
archive's executable/PDB bytes and missing-PDB refusal; no dependency skip
or mocked archive substitutes for those checks.

The GNU proof was a separate committed, std-only Rust fixture
`4d52c6d4ca59e18acd086adc4f7532620d213f36`, archive SHA-256
`b51f0ebdbb4672cc1ce33c354142182c7a1e8390943c92151e3d1b133abc8a0b`,
on the existing audited Rust image
`sha256:897e260d0a1a5a5146433bdb73f62bd84f5f47e846d3485e5f70f63912b5917d`.
It verified Rust1.97.1 before its 2.50-second build, then the new verifier
matched all six actual DWO identities. Its panic retained named `/source/src/main.rs`
file/line frames. Removing the DWP did not remove every frame's line table:
some reside in the executable; that observation is not weakened into a false
negative assertion. The shipping contract nevertheless retains and verifies
the complete pair. The first attempt failed before compilation because the
local Docker log driver required `compress=false` with `max-file=1`; that
failure and the separately named corrected attempt remain distinct receipts.
Both exact owned containers and scratch directories were removed; production
remained healthy, restart count0, readiness200. CPU2, RAM2 GiB without swap,
PID128, read-only root, no capabilities, no-new-privileges, no network,
64 MiB scratch and a fixed120-second controller budget were retained; load
was telemetry for this functional fixture, not performance qualification.

Focused format/packaging evidence is named by
`tests/operations/test_release_debug.py` and
`tests/operations/test_release_pdb.py`, with the existing publication and
license-notice contracts retained. This is not full-release qualification,
M4's measured service-limit/playback/GPU matrix, M3's live workload comparison,
or M8's actual fuzz campaigns. No production service directive, runner
configuration, deployment, playback or process-supervision contract changes.
| Date | Model | Session | Milestone | PR | Evidence |
|---|---|---|---|---|---|
| 2026-10-02 | claude-opus-5-5 | https://claude.ai/code/session_01CAyBrYCQ7PpAtuZwUxKfp7 | M6 reproducible image and size; M4 Compose proposal | [#733](http://forge.lan:3000/noirr/plurx/pulls/733) (`opus/p02-repro-continuation`) | `9b45483e7` stamps `built_at` from `SOURCE_DATE_EPOCH` (else commit time, else clock) and every image build passes the commit time; two cold isolated builds then matched in every Rust binary, `.dwp` and binary layer, and differed only in ten build-time entries of the media runtime layer, which `9ed98a30c` removes. Two more cold builds of `9ed98a30c` were byte-identical OCI archives, manifest `sha256:60afe405…`, image ID `sha256:90e2a1d2…`; +564,722,968 B (+55.4 %) over production main, all binaries and debug files. `plurxd diagnostic-panic` on that image resolved file:line frames; the image is kept as `plurx-opus-lab:effort-9ed98a30c`. M4's Compose rows are proposed in §5.4 for Paul (documented only: production deploys this tracked Compose file). Still owed: §3.2's busy-load cadence and the M1/M3 readback with real transcodes, cross-day/arm64 rebuilds, and the publish path's timestamp rewrite (§5.6). |
| 2026-10-01 | gpt-6.1-sol | agent:/root/s09_665_resume_sol61 | M8 actual post-merge campaigns; M6 frozen-artifact backtrace | Evidence-only continuation; draft PR pending | All five bounded run3727 campaigns on exact effort `d3dfbe2a` completed; counts/log/ZIP identities in §5.8. Separate frozen `4f243a01` artifact resolved native file/line stack with expected exit101 and owned cleanup. Neither result closes whole P02 or current-main qualification. No fuzz or unit campaign repeated by this docs author. |
| 2026-09-30 | gpt-6.1-sol | agent:/root/p02_effort_sync_sol61 | M7 PR 3 measured — retain thin/16 | [#629](http://forge.lan:3000/noirr/plurx/pulls/629) draft | Exact `f523e097a` source, serial native AMD64 host matrix, no retry; §5.7 records all binary/receipt hashes and bounded guard ranges. All four passed; unchanged thin/16 retained for build cost only. Owned containers, scratch and tooling image removed; production healthy/restarts0. M7 PRs 2/4, M6 image acceptance, M5 credential prerequisite and M8 post-merge campaigns remain open. |

Executing sessions append one row per milestone PR (see the
[work board](../reviews/ARCHITECTURE-REVIEW-2026-09-20-WORKBOARD.md) for the
claim protocol). **Model** is the runtime's exact model identifier;
**Session** is the session id or URL; the same two values are commit
trailers `Agent-Model:` / `Agent-Session:` on every commit of the branch.

| Date | Model | Session | Milestone | PR | Outcome / evidence |
|---|---|---|---|---|---|
| 2026-09-23 | claude-opus-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M1 (partial) | [#457](http://forge.lan:3000/noirr/plurx/pulls/457) | Idle limits read on lab3, lab4 and media1 and recorded in §3.1.1 with their commands: `/proc/1/limits` open files **1024 soft / 524288 hard** on all three, `Ulimits=[] PidsLimit=<nil> OomScoreAdj=0`, `pids.max` = the host slice default, `memory.max` unset. `plurxd.service` is `LoadState=not-found` on all three, answering §7.1. **No busy-evening sample and no media1/lab1**; §5.1's prompt still has to be run. |
| 2026-09-23 | claude-opus-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M2 (§3.3 only) | [#457](http://forge.lan:3000/noirr/plurx/pulls/457) | `plurx_core::process::rlimit::raise_open_file_limit` raises soft to hard and never touches hard; `run()` reports both values at `info`. Proof it is load-bearing: with the `setrlimit` call removed from the function, `cargo test -p plurx-core rlimit` fails `left: 256, right: 524288`; with the reporter's message and error arm reverted, both `cargo test -p plurxd open_file_limit` tests fail. The §3.1 `LimitNOFILE`/`ulimits` row deliberately did **not** land: the observed hard limit is already 524288, and the plan's 65536 would lower it. Post-deploy `/proc/1/limits` evidence outstanding. |
| 2026-09-23 | claude-opus-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M5 (audit only) | [#457](http://forge.lan:3000/noirr/plurx/pulls/457) | §3.4's audit run read-only; `ci.yml` unchanged. Five `ffmpeg-6` jobs listed; no test *requires* ffmpeg 6, but `transcode/tests/chunk_05.rs:1337` **skips** its ahead-window and suspend-resume assertions on a build that ignores `-readrate_initial_burst`, so moving every lane to 8 silently retires that coverage. Recorded as a decision M5 owes, not as a clean bill. |
| 2026-09-23 | claude-opus-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M6 (digest half) | [#457](http://forge.lan:3000/noirr/plurx/pulls/457) | Both `Dockerfile` bases pinned to their index digests, read on lab3 and each verified against the SHA-256 of `imagetools inspect --raw`. `test_dockerfile_base_images_are_pinned_by_digest` fails on the unpinned Dockerfile (`[('rust:1-bookworm', 'build')] != []`) and `test_base_image_pin_drift_is_reported_weekly_and_gates_nothing` fails with the workflow step removed. `scripts/image-base-drift` exits 1 on an unpinned base. The release profile is untouched; the drift step has not been observed on a runner. |
| 2026-09-23 | claude-opus-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M3 — **flagged, not implemented** | [#457](http://forge.lan:3000/noirr/plurx/pulls/457) | §3.2.1. §3.2's prescribed wiring (each `Command::new(ffmpeg_bin())` site plus a grep test) does not reach the producers that carry realtime playback, which spawn through a value; the seam that does is `spawn_job_owned`, which the plan's standing instruction says to stop and flag rather than change. §3.2's realtime measurement is also unreachable from here, so the `OOMScoreAdjust` row stays out under §4's guardrail. |
| 2026-09-23 | claude-opus-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M4, M7, M8 — not started | [#457](http://forge.lan:3000/noirr/plurx/pulls/457) | M4 needs a lab VM playback matrix and a GPU-selection check under the new unit; M7's three PRs are each gated on a measurement; M8's four fuzz targets need the nightly toolchain and generated corpora. None was attempted, and nothing in the branch pretends otherwise. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | Review of #457 (M2, M3 flag, M6) | [#457](http://forge.lan:3000/noirr/plurx/pulls/457) | Three findings, all addressed on the branch after merging main. (1) §3.2.1's claim that every child reaches `spawn_job_owned` was false. It has been re-surveyed across `plurx-core` and `plurxd`: eleven production sites spawn without it, including scan thumbnails, cover extraction, the encoder/decoder inventory, `media_pool.rs`'s `find`, the PGS ride-along self-test and the held decode-fact probes. Both M3 options now carry a migration list, and the decision stays open. `pre_exec` composition is answered: std runs every closure in registration order, checked on rustc 1.97.1. §2.2's "only `pre_exec`" claim is corrected to five. (2) The open-file raise now clamps to `kern.maxfilesperproc` on Apple targets. On `maca` (macOS 27.0) the review's `EINVAL` did not reproduce: the old code set and reported an infinite soft limit that the kernel does not enforce. `an_unlimited_hard_limit_is_clamped_to_the_platform_ceiling` fails on Linux without the clamp, and `the_soft_limit_is_raised_as_far_as_the_platform_allows` fails on `maca` without the Apple ceiling (`9223372036854775807` vs `122880`). (3) The drift step is `if: ${{ !cancelled() }}`, and `test_base_image_pin_drift_is_reported_weekly_and_gates_nothing` fails without it. M3 is still not implemented. |
| 2026-09-24 | claude-fable-5-1 | https://claude.ai/code/session_01MuSahCpDVTu88LbxWMUMwS | Claim (second pass: M8, M6 release-profile half) | [#510](http://forge.lan:3000/noirr/plurx/pulls/510) | Branch `plan/P-02-2` from `f600d2823`. M3 stays on Paul's seam decision, M4 on the lab1 matrix, M5's lane and M7's PRs 2-4 untouched. |
| 2026-09-24 | claude-fable-5-1 | https://claude.ai/code/session_01MuSahCpDVTu88LbxWMUMwS | M8 (targets, seeds, nightly, contract) | [#510](http://forge.lan:3000/noirr/plurx/pulls/510) | `d51a11d2`, then `6aa9bed2` after review: `fuzz/parsers/` with `fmp4_reader`, `rpu_rewrite`, `nfo_parse`, `epub_facts`; `scripts/fuzz-seeds` (13/16/20/17 seeds); `scripts/fuzz-campaign`; the `parser-fuzz` matrix job; `test_parser_fuzzers_are_bounded_seeded_artifacted_and_gating`. §3.6 "as built" records every departure from the table. 60 s runs clean on all four (see §5.8). |
| 2026-09-24 | claude-fable-5-1 | https://claude.ai/code/session_01MuSahCpDVTu88LbxWMUMwS | M8 finding: `dolby_vision` 3.4.0 | [#510](http://forge.lan:3000/noirr/plurx/pulls/510) | `9024fd63`: `rpu_rewrite` found a ~25.8 GB `Vec::with_capacity` from an unbounded ue(v) (process abort), an `unimplemented!()` and an `unreachable!()` (task unwinds) inside 10 000 executions. Crate vendored at `vendor/dolby_vision` with refusals; fixtures `tests/playback/dv-p7-rpu-hostile-*.hex`; three tests in `dvconvert`, named as `Regression-Test:` lines on the pull request (P-03 phase B was switched on while this branch was open, so the ledger rows first written for these commits were withdrawn). After the patches: 900 s, 11.4 M executions, clean. |
| 2026-09-25 | claude-opus (subagent adc9b30ebfcfc08d9) | https://claude.ai/code/session_01MuSahCpDVTu88LbxWMUMwS | Adversarial review | [#510 comment 4575](http://forge.lan:3000/noirr/plurx/pulls/510#issuecomment-4575) | 3 P1 (catalog lint, PGS job cost, input-scaled bounds), 5 P2, 8 P3. All folded: `ef4bdae7` (patches 4-5, `MAX_RPU_NAL_BYTES`, `vendor/bitvec_helpers` for two Exp-Golomb overflows; its test is the fourth `Regression-Test:` line on the pull request) and `6aa9bed2` (the `fuzz/parsers` split, catalog rows, campaign summary, seeds, audit-lock dedupe, test slices). Disposition on the PR. |
| 2026-09-25 | claude-fable-5-1 | https://claude.ai/code/session_01MuSahCpDVTu88LbxWMUMwS | M6 release-profile half — measured, profile not shipped | [#510](http://forge.lan:3000/noirr/plurx/pulls/510) | `c5ee15d8` adds `plurxd diagnostic-panic`; four profiles built on lab3 (§5.6 table): PR 1 as written is +427 % binary; `strip = "debuginfo"` is +36 % (+11.5 % gzipped) with named frames; packed split is 230 MiB + a 177 MiB `.dwp`. `Cargo.toml` keeps main's profile; which one ships is §7 question 6, Paul's. |
| 2026-09-25 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M3 — built (Paul 2026-09-25: go) | [#518](http://forge.lan:3000/noirr/plurx/pulls/518) | §3.2.2. One launcher with a `ChildWork` on every call; realtime 5 / BE 4 / `+500`, background 15 / BE 7 / `+800`; the eleven §3.2.1 rows and three Windows-only probes migrated; the decode-fact probe registers its priority before its exec-from-`pre_exec`; a source census plus clippy `disallowed-methods` over every production spawn; `processes` on `/activity/detail`, admin `DELETE /activity/processes/{pid}` through a pidfd, the web Processes table and three `/metrics` families. Built on `origin/main` @ `448e803d`, apart from [#510](http://forge.lan:3000/noirr/plurx/pulls/510) (M6 profile measurement, M8); #510 merged while this was open and main was merged in after it, with conflicts in documents only. Each behavioural hunk was reverted and its test seen to fail: the `pre_exec` (three priority tests), the pidfd kill (the stop test times out), a spawn site put back to `cmd.spawn()` (the census names `metadata/local.rs:419`), the decode-facts `apply` (its order test), the `processes` field, the `/metrics` families and the DELETE route (the HTTP test, each at its own assertion), the painter line (the web suite), and the census's lexical path resolution (without it the census reads `vodencode_tests.rs`, `include!`d from a test chunk, as production). Gate results are in the PR body. **Outstanding, post-merge (GPT):** §3.2's measurement — on media1, with three concurrent transcodes, a 4K direct play and a DVR recording, `for p in $(pgrep ffmpeg); do echo $p $(awk '{print $19}' /proc/$p/stat) $(cat /proc/$p/oom_score_adj); done` inside the container (realtime children read 5 / 500, background 15 / 800, `/proc/1` its own), the Activity page's Processes table and `curl -s localhost:32400/metrics \| grep plurx_child_` (`plurx_child_priority_unapplied_total` 0 for both classes), then each session's `http_wait_count` and the journal's segment materialisation interval with the build before this PR and with this PR; if a copy-HLS or transcode producer that kept up now falls behind, report it — the values move, not the launcher. |
| 2026-09-25 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M4 — not started | [#518](http://forge.lan:3000/noirr/plurx/pulls/518) | Not separable from its evidence: no node runs the unit, and each row's acceptance needs a lab VM's playback matrix or GPU selection under the new unit. `OOMScoreAdjust=-500` joins M4. **Steps (GPT, lab VM running `deploy/install`):** (1) at peak (two transcodes, a direct play, a DVR recording) record `systemctl show plurxd -p TasksCurrent -p MemoryCurrent` and `cat /proc/$(pidof plurxd)/oom_score_adj`; (2) add `TasksMax=4096` (only if the peak is ≤ 25 % of it), `PrivateTmp=true`, `ProtectKernelTunables=true`, `RestrictSUIDSGID=true`, `LockPersonality=true` and `OOMScoreAdjust=-500` to the unit, `systemctl daemon-reload && systemctl restart plurxd`; (3) paste `systemd-analyze security plurxd` before and after; (4) play direct, copy HLS, a transcode with burned text subtitles, record one DVR programme, and confirm the GPU probe still selects QSV/VAAPI; (5) confirm `/proc/$(pidof plurxd)/oom_score_adj` is -500 while every ffmpeg reads 500 or 800. Any row that breaks playback stays out and is recorded. |
| 2026-09-29 | gpt-6-sol | none:codex:2026-09-29 | M5 container fallback — source preparation | Draft PR pending CI image digest | Direct-Forgejo branch `codex/p02-m5-container-ci` prepares the pinned Dockerfile CI stage, five full-sweep jobs on Jellyfin ffmpeg 8, and the retained Ubuntu 24.04 fast-lane `make unit` coverage. No image build, registry publication, workflow push, or runner change has occurred. The workflow has an intentional non-runnable image placeholder until an isolated builder is approved, the image is smoke-checked, and its digest is resolved. Static contracts and the exact image evidence will be recorded before the draft PR. |
| 2026-09-29 | gpt-6.1-sol | none:codex:2026-09-29 | M8 manual receipt path — source preparation | Same P-02 continuation; draft PR pending | The `fuzz_only` selector skips unrelated sweeps and keeps all five bounded campaigns. PGS records actual corpus growth; a missing execution count cannot claim clean acceptance. No dispatch occurred. The original local evidence remains scoped to the review-round tree; all five post-merge runner summaries remain pending (§5.8). |
| 2026-09-25 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M3 — review round ([comment 4817](http://forge.lan:3000/noirr/plurx/pulls/518#issuecomment-4817)) | [#518](http://forge.lan:3000/noirr/plurx/pulls/518) | Main @ `3c89ad2ee` merged in first (`76608b5ca`); conflicts in `subtitles.rs` (main's bounded playhead-window pipe kept, this branch's realtime class given to it), `process/mod.rs` (the `output_job_owned` audit), the ownership ledger (three counts measured by zeroing) and the board; the textually clean `/metrics` `format!` had 17 placeholders for 18 arguments and was given one. **Finding 1 (P1), fixed:** the class is now the caller's (§3.2.2's table). The VOD start's held source probe, its decode-fact probes, the Profile 5 pixel proof asked for by any session start or peer offer, the burn extraction a start joins, and the `/subs` extraction a viewer waits on are realtime; the pre-transcode pass, offline packages, the rate-control refresh and the HLS warm-up are background. `plurx_child_spawns_by_purpose_total{class,purpose}` reads each choice back. Revert-proved: each helper put back to its fixed background class (held probe, decode-fact collection, pixel probe, whole-track `.vtt`, burn extraction) and each caller's choice flipped (`SESSION_START_CLASS`, `BoundPlanCaller::decode_fact_work`, the `/subs` handler) fails its test — `an_empty_stored_track_starts_an_encoded_session_without_the_overlay`, `decode_fact_probes_take_the_class_of_the_caller_waiting_on_them`, `the_profile5_pixel_proof_takes_the_class_of_the_caller_waiting_on_it`, `a_whole_track_extraction_runs_at_the_class_its_caller_passes`, `subtitle_extraction_is_cached_by_source_identity`; the counter itself, `every_spawn_is_counted_by_its_class_and_purpose`. **Not changed, recorded:** a joined single flight or a memoized proof keeps the class of the caller that started it (§3.2.2's known limit), and a Profile 5 proof that fails because it timed out is still memoized as failed until restart; the class change makes that timeout less likely under load but does not change the memo, which is a behaviour question for Paul rather than part of this finding. **Finding 2 (P2), fixed:** each `spikes/` workspace carries its own `clippy.toml`; `cargo clippy --locked --manifest-path tests/workspaces/hiqlite-m0/Cargo.toml --tests --no-deps -- -D warnings` exits 0 with it and 101 without it, and `clippy_refuses_every_spawning_method_outside_tests` now fails when a spike workspace has none. **Post-merge (GPT), added to the measurement above:** after a VOD start, a Profile 5 start and a `/subs` request on media1, `curl -s localhost:32400/metrics \| grep plurx_child_spawns_by_purpose_total` shows `held source probe for a session start`, `decode-fact probe for a session start`, `Dolby Vision pixel probe`, `burned-subtitle track extraction` and `subtitle track a viewer turned on` under `class="realtime"`. |
| 2026-10-11 | claude-opus-5-5 | https://claude.ai/code/session_0158MVmDzgMccTLGCMdYLHXA | Post-merge readback (idle) | — | On `05bf60381`: daemon nice 0 / `oom_score_adj` 0 / 524288 open files on all four nodes; observed background children nice 15 / oom 800; no realtime child ran, so that class was not observable. `child_priority_unapplied_total{class="background"}` rose on media1 (51→65) and lab3 (3→5) only from exited, unreaped children whose `ioprio_get` answers class 0 — a read-back false positive, reproduced on lab3; the fix is pending on `claude/arch-followups-2` ([fleet evidence](../reviews/ARCHITECTURE-REVIEW-FLEET-EVIDENCE-2026-10-11.md#p-02-child-priorities)). Busy realtime readback remains open. |
