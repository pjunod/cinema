# Adaptive playback resources — qualification log

**Status:** running log · read by section · newest first.

Dated qualification entries moved out of
[ADAPTIVE-PLAYBACK-RESOURCE-STATUS.md](ADAPTIVE-PLAYBACK-RESOURCE-STATUS.md)
to keep that ledger within the doc size budget. Append new dated entries here.

## 2026-12-22 Progressive remux beside a finite trial

A progressive remux that arrived while a finite trial was yielding answered
503 at once. It now waits for the trial like the other protected owners, for
at most 2.5 seconds (`stream.rs`, `PROGRESSIVE_TRIAL_YIELD_WAIT`), and answers
the same 503 after that. Trials need a native cgroup root, which no shipped
deployment provides, so this was latent.

The remux still takes no CPU thread, like the rolling and VOD copies. A live
thread charge would refuse or displace playback that works today, so it is
decided for every local copy path together. On Linux its protected lane is
held until reap, stderr join, source close and group quiescence.

## 2026-12-23 Two-node adaptive target in CI

The two-node target passed without running when `PLURX_FFMPEG` was unset, no
CI job built it, and with FFmpeg it stopped at a log line that `8311711a26`
had removed. It now reads each node's own item detail for the index, fails
without FFmpeg, and is two tests:

- `two_voters_share_an_index_follow_clock_evidence_and_serve_a_create` runs in
  `make cluster-daemon-check`. It covers the join, scan, index, clock evidence
  and a created rendition. It passed on macOS arm64 and has not run on Linux.
- `adaptive_create_places_on_a_peer_and_falls_back_when_the_grant_cannot_be_proved`
  is ignored by default, so no CI job proves remote placement, the clock skip
  or the refused grant. On x86-64 it takes one clean delegated cgroup v2 root
  per daemon from `PLURX_TEST_FINITE_NATIVE_ROOT` and
  `PLURX_TEST_FINITE_NATIVE_PEER_ROOT`, and has not run in this form.

## 2026-12-17 Subtitle extraction flight admission

Subtitle extraction on the request path (the sidecar route, offline
packages and offline recovery, session-start burn sources, translation
input and warm-up) all join one detached flight per cache key
(`subtitles::ensure_vtt_at`), and that flight ran ffmpeg with no CPU
admission. Each ffmpeg step of a flight now takes one software thread:

- Only the step that spawns a child holds the thread
  (`subtitles::on_flight_thread`, a task-local the flight's own task
  scopes). A cluster wait, a store read, a downloaded track or a copied
  stored burn track takes none. Before this rework the whole extractor held
  it, which kept the local queue worker the cluster path waits on from
  starting.
- A caller's class is the class it gives its ffmpeg (`ChildWork::class`).
  Realtime callers wait as foreground work: the sidecar route, offline
  recovery (now realtime), session start and translation input (now
  realtime). Background callers wait as companions and register no viewer
  demand: warm-up and the offline package producer.
- A viewer who joins a flight a background caller started raises it; the
  wait re-reads that on every poll (`admit_escalating_helper`).
- A step waits at most five seconds (`FLIGHT_ADMISSION_WAIT`). A refusal
  answers pending, is never remembered as a failure, and every caller treats
  it as retryable: 503 `subtitle_pending` with `Retry-After` on the sidecar,
  offline recovery and translation routes (translation create and retry
  included), `startup_timeout` for a start, a yielded offline package. A
  refused cheap step (a cue-indexed conversion, a burn track derived from the
  store, a sparse window) answers pending too, rather than falling back to the
  source demux, which would need a thread of its own. The one child outside
  admission is the cached `ffprobe` of a source's start time
  (`source_start_seconds`), whose refusal would change the timeline.
- The step's keeper is scoped around the child alone. A timed-out ffmpeg is
  reaped by `BoundedDiagnosticChild` on a detached task that now carries the
  spawning task's original-work keeper, so the thread comes back only after
  the reap, and a failed reap is reported to it.
- When work that will not yield fills the budget (live and speculative
  usage plus companion work, such as a viewer's transcode and their track's
  warm-up), a foreground helper takes one recorded thread of headroom
  (`SwPool::take_helper_headroom`, `HELPER_HEADROOM_CAP` = 1). Admission
  cannot tell whose presentation it serves, and a prepared successor is
  overcommitted past rather than pre-empted. It is never taken past yielding
  background ownership or a trial, it is counted in
  `software_used`, and `PoolSnapshot::helper_headroom` reports it. The
  interim rule is in plan section 6.3; ask A-2F71A0F6 records the choice.

Playhead window extraction (`ensure_window_owned`) admits its two ffmpeg
steps (the cue-indexed conversion and the span demux) the same way, as a
viewer's foreground helper, inside the caller's task: a supersession cancels
a step still waiting for its thread, and a refusal answers pending without
suppressing the span. A panic in a whole-track flight's owner now settles the
flight as pending instead of leaving its key registered until restart, and a
child dropped off the runtime reports `RuntimeUnavailable` to its keeper.

A peer's subtitle range request takes one companion thread on the serving
node for at most one second (`internal_media.rs`), and a refusal is the same
429 a busy worker gives, so the peer extracts its own window.

Not covered: native HLS viewers reach the whole
track only through the companion warm-up, which nothing escalates; their
window extraction is foreground. The whole-budget maintenance gap that
thumbnails have applies until S1b.

## 2026-12-17 Request helper admission (chapter thumbnails)

Chapter thumbnails ran ffmpeg on request with no CPU admission. (Artwork
derivatives already run as admitted durable jobs; subtitle extraction is
still unadmitted, see below.) A thumbnail now takes one software thread as
companion work (`plurxd_admission::request_helpers::admit_companion_helper`):

- It runs beside work that fits and counts in the background totals.
- It is refused while a viewer waits for capacity or background work is
  paused, and registers no viewer demand of its own.
- A running extraction stops and gives its thread back when a live start
  is waiting for capacity.
- Placement does not count it as background a start must wait out
  (`Admissions::preempting_background_is_active`).
- The child is held to that one thread (`-threads 1 -filter_threads 1`).
- The private two-at-a-time semaphore stays as the feature's fan-out cap.

A refusal, or an extraction that yielded, answers 503 with
`Retry-After: 5` and `no-store`. It writes no failure marker, so the next
page view tries again. A request waits at most 10 s for a fan-out slot,
then at most one further second for the CPU thread.

The extraction runs in its own task that owns the thread and the fan-out
slot, and it records its own outcome. A viewer who navigates away cannot
release the thread while ffmpeg still runs. A timeout or a yield stops the
child cooperatively (kill, then wait), so both are released only after the
child is reaped.

The foreground subtitle admission moved into the same module
(`admit_foreground_helper`, with its permit keeper) for the subtitle slice
to reuse.

Known gap: thumbnails answer busy while the node's software budget is
full. Two cases cause it:

- a maintenance pass still charged the whole budget (the fragment index
  pass and copy preparation), for the length of that pass;
- playback that fills the budget, such as a software transcode on a small
  node or a low thread setting.

Before this change thumbnails ran unaccounted beside both. The maintenance
case closes when those passes are measured and claim their real threads
(S1b). Ask A-D366E524 records the choice.

Subtitle extraction flights were not covered by this change; the entry
above covers them.

## 2026-12-16 Bounded maintenance admission (incomplete adapter)

Idle-node maintenance work (`TranscodeManager::admit_fragment`) used to claim
the whole software budget. Each caller now declares the threads its work is
bounded to:

- library scan, artwork derivative, integrity scrub, and hydrates outside the
  fragment queue: 1;
- semantic embedding, managed transcription and the non-Linux probe batch: 2.

Work with no thread bound, or with an unmeasured cost, keeps the whole budget
(`UNBOUNDED_MAINTENANCE_THREADS`). That covers copy preparation, whose
audio path is unbounded, and the fragment index pass with ride-along and
HEVC trace parsing, whose argv is part of every cluster cache key.

Several children also got explicit bounds:

- the artwork resize runs with `-threads 1 -filter_threads 1`;
- library-scan probes are single-threaded;
- transcription generation decodes with `-filter_threads 1`.

The smaller claim must not change what the whole-budget claim used to prevent:

- A maintenance permit holds the background share of the pool exclusively,
  so no other background work takes software threads beside it.
- Placement reports the whole budget as busy while a live start would have to
  wait out background work (`Admissions::software_in_use_for_live`). This also
  corrects nodes running legacy background producers.
- The idle-node start, the heavy lane and the live-start refusal are
  unchanged.

A maintenance job's yield check now ignores companion work. Today no
companion runs beside maintenance, because both use the heavy lane. The
request-driven helpers (next slice) will be the first.

This is still the plan's conservatively serialized, incomplete adapter.
Letting live work fit beside bounded maintenance needs per-class CPU and RSS
measurements first. Two gaps remain:

- **Early release on abort.** Children spawned through `spawn_job_owned`
  release their admission before reap if their task is aborted.
- **CPU-only parking.** `FragmentAdmission::park` lends only CPU, not memory.

## 2026-12-09 Source socket cap

Each Source input now accepts at most 32 sockets, with a listen backlog of
32. A slot is reserved before `accept` and released when the accepted socket
drops, so excess connections wait in the kernel backlog without HTTP tasks.
HTTP reuse is unchanged and no idle deadline was added (decision A-1CC3BBFC).
Real FFmpeg used at most three live sockets per input (two for one input and
three for two inputs during a seek). On the uncapped broker, FFmpeg also
finished while a harness held 32 extra idle sockets open. Tests cover slot lifetime, a queued Range that progresses once a
slot frees, and shutdown with idle, partial and queued peers. Mac
qualification also covered real FFmpeg H1/H2 and split finite playback.
Linux qualification and the aggregate legacy memory charge remain open.

## 2026-11-29 landing and remaining qualification

PR #1248 landed on main as `f85911a8a9f94aafc875f4d2bc2409e383b43db9`.
Main promotion run 10627 passed for reviewed head `2face6e88446`.
The Rust verdict reused 10,022 passing results. The two due cases, Copy VOD
pending-observation replay and native-range forwarding, passed in one Linux
shard. The landing commit includes all 880 regression references.

On the landed Linux daemon, the Intel VAAPI fallback fixture filled the
original local slot, sent one signed peer Start and relayed cold-worker
media. Closing the viewer released the slot. The DVR fixture proved the
original native trial leaf and output closed before the tuner opened.

The Linux two-node ordinary replay passed on exact candidate `9fc1ef4e1`.
It served the original route, skipped the peer when the ingress could not
prove its clock, then recorded the worker's typed Grant refusal, fenced the
original attempt and served the local fallback. The pending publication
response uses the web player's existing retry contract and replays the same
Create. An earlier direct run still exhausted the viewer budget in two cases.

The pinned Linux daemon `d7a0d2d50` with harness `2d5a62f3f` passed all
three ordinary two-node scenarios. Each daemon owned an initially clean
delegated parent under the same aggregate cap. The fixture served the
selected height on the peer and both local fallbacks, skipped the peer
before Register when ingress clock evidence was absent, and fenced the
exact attempt after one typed Grant refusal with no native entry. Each
viewer ended on its original session. A shared-parent run had refused
local planning after the peer used that parent.

The exact managed Bookworm build `2a2acef8` passed the ordinary retained
output and process-restart tests on durable ext4. The first served actual
init and segments, reused the producer's original reservation, retained
charges while output aliases survived, and refunded after final eviction.
The restart test crossed real process exits, attached the same stored
rendition, served retained media without another encoder and closed the
recovered owner. Ordinary finite VOD acceptance is met for this scope.

The standalone native trial first verified sustained output with 307 ms left
and fenced the producer at its original cutoff. Another run entered the
trial's native leaf and refused it before sustained output. The steady-daemon
control on the same product binary verified sustained output with 637 ms
left, committed Prepared and started Adopt with 166 ms left. The test served
media and confirmed the original native leaf closed. The combined incumbent
run later passed on exact Linux daemon `d7a0d2d50` with fixture
`2d5a62f3f`.

Both late-Adopt terminal cases passed on the isolated Linux lab with durable
ext4 using the exact managed build `2a2acef8`.
A delayed original worker reply retained the same durable End, and the
escaped original output alias closed before the refund. A separate
failed-planning regression at `f07b7196` passed on durable Bookworm storage
with the binary from run 10871. The original worker accepted Cancel and kept
retry pending while the original coordinator still owned cleanup. Retry
continued after closure within the same cutoff.

The cold-origin FEL fixture passed processing readiness and created its
origin producer. After a serving fence interrupted the response, the viewer
replayed the original Create within its existing preparation budget and
played ordinary media from the origin. The peer registered the exact
attempt, then returned `processed_recipe_unverified` during Grant. The
viewer stayed on the ordinary route. In the repeat on `9fc1ef4e1`, both
original planning tasks entered. The worker lost serving authority during
a 618 ms state-machine apply before either collector produced a report.
After both boot caption probes finished and the fixture ran on adequate
durable storage, the worker still returned a typed Grant refusal after
607 ms without a report. Batching the original planning Arm reduced the
observed reservation-to-latches time from 143 ms to 26 ms in a separate
control. That run also refused the peer Grant and kept the ordinary viewer
on the origin. At production scheduler cadence the first run lacked the
origin's HEVC copy proof. The follow-up `8874adfc` waited for the origin to
build that ordinary index before opening either viewer. It played the origin
media, and both original peer planning tasks entered. The worker returned
the typed Grant refusal after 679 ms, before a report. A subsequent
instrumented run classified its planning refusal as `probe_failed` with
6.826 seconds still available. The exact `f8c5e6b2` physical run confirmed
that FFprobe had closed its original held-source document. HEVC stream 0
lacked the required scan evidence, and the worker refused with 6.721 seconds
still available. A targeted probe of the same authored Profile 7 fixture
returned progressive hvcC, VPS and SPS constraints. In a separate
attachment control, adding codec data to the entire document produced
19,420,556 bytes and exceeded the existing 16 MiB limit. The production
follow-up prearms a separate bounded probe for the absolute selected stream.

The isolated `3edcca3a` diagnostic supplied that scan evidence and verified
the exact worker recipe. Rendering reached 48 pictures, then the source
cadence guard rejected the window. The same authored control put 810 of 882
picture timestamps more than one stored millisecond off the 24 fps grid.
The first picture in window 3 was 3 ms early. The corrected fixture sets one
continuous grid while preserving every coded packet hash and the Dolby
Vision side data. Its maximum error is one third of a millisecond, and every
48-picture boundary is exact.

With the corrected author and the same daemon, the isolated Intel worker
verified the first FEL window and durably recorded Prepared. The fixture
observed one staged Adopt before the viewer's acknowledgement. That stage
attaches the worker so the viewer can fetch its media. The viewer commit
advances the playback pointer and starts the incumbent drain. The revised
fixture decoded original media and the peer relay after staged attachment.
The first viewer acknowledgement returned `stale_control` because the
fixture omitted the decoder snapshot bound at Create. With the same decoder
revision carried through Control, the real viewer committed the staged peer,
switched to its relay and released the incumbent as Superseded. Later FEL
windows and the delivered Profile 8.1 packet check passed. An independent
composition comparison stopped when the synthetic enhancement-layer removal
control was tagged with compatibility ID 2. Pinned conversion tools confirmed
that explicit coded BT.2020/PQ produced compatibility ID 1 with the enhancement
layer removed. The repeat diagnostic `698ffd1b` passed the real viewer
switch, incumbent retirement and explicit peer End. The worker returned 204
and its original route returned Gone afterward. The delivered Profile 8.1
packet check and both independent composition controls passed. The exact
authored source, delivered window and window clock were preserved with hashes.
The diagnostic used a temporary scan override. The refreshed candidate at
`caf144e3`, which merged main `4519d4bf`, passed the same full test using
the production selected HEVC scan. The exact candidate tree `a9d31ba4`
built with Rust 1.97.1. Both daemons, the owned scope and the private ext4
mounts exited, and the authored source and delivered peer window were
retained with hashes. The diagnostic and production-path runs delivered
identical peer-window bytes.

Isolated Linux fixtures entered and closed each planning root under enforced
memory and task ceilings. The FFprobe fixtures used the original sealed
version image and held source document. Real dynamic FFmpeg and `ldd` used
the same held executable and returned a verified dependency report. Each
fixture reaped the process and removed its original native leaf. A separate
Linux cancellation check retained the original Source offset and permit until
the real blocking worker joined. The selected HEVC scan has a prearmed
third FFprobe root. Four focused Linux cases verified its separate charge,
expiry before either root entered, closure of the separately armed original
root and settlement of both Source aliases while the report stayed charged.
The original FFprobe cutoff follow-up `f905d1c3` passed two Linux cases
covering expiry before image acquisition and an occupied version lane.
The real HEVC settlement also passed with the shorter original cutoff.
The exact Linux `2d2aa6e0` fixture qualified containment of the original
adaptive FFprobe version command. The planner reserved support before
entry, charged the selected leaf's memory and task limits, rejoined the
original launch after a waiter timed out in a separate regression, and
verified native leaf removal before the version receipt advanced.
The refreshed daemon type-checked with the attachment. Its follow-up
`d3ffb6dd` passed both focused tests with a bounded FFprobe environment
and verified cgroup and journal cleanup.

Production follow-ups `bcbad6f4` and `3289fbfd` extend native containment
to the original held-source document and the separately armed HEVC
configuration command. The pinned Linux runtime test at `1a4cf288` used
the same production code with an additional test assertion. One adaptive
planning attempt opened a real Profile 7 source and retained matching
close receipts for three distinct original command roots. The timed-out
waiter regression also passed. The test verified native leaf removal and
the owned runtime scope and journal mounts exited. The integrated daemon
type-checked at `3289fbfd` with Rust 1.97.1.

Landed planning carries an unknown peak. Candidate `69865eb6f` verifies
and holds the original package files before launching either FFmpeg command.
It admits a bounded planning charge only when every original planning
root has an enforced native ceiling. Focused Linux tests passed package
drift and cleanup before entry, and aggregate planning beside a bounded
incumbent. Physical qualification remains open.

The shipping package follow-up `14815c48` projects the FFmpeg-only
interpreter and library inventory from the static ELF audit. The package
capsule binds the inventory digest. The candidate uses the installed image's
system-library checksums when validating the held files. The isolated
runtime image predates the shipping manifest and used an independently
captured fixture manifest in its private overlay.

The Linux fixture at `89a7f3ed` ran the real FFmpeg version command and
the shell-free dependency query through the filesystem and syscall sandbox.
Both original cgroup leaves enforced 128 MiB and 16 tasks. The query
matched 188 library paths and the independently held ELF interpreter.
Both sets of output pipes drained and the original leaves were removed.
The prior fixture at `94cf34cb` also passed expiry before executable
resolution, canonical path replacement, and original timeout cleanup.
These results establish the isolated command behavior.

The physical Linux overlap retry at `e3d2008e` served media from the real
incumbent under its native leaf. The second viewer kept its original
Create identity, but the adaptive worker refused fixed planning with
`InsufficientEvidence`. The original viewer deadline elapsed before
adoption. The owned scope and private mounts were positively absent
after the test.

The first `69865eb6f` physical run with readable package authority reached
durable preparation of the ordinary seed viewer. The journal rejected the
bounded planning producer and its metadata companion before source
acquisition. Its validation still required an unknown producer claim.
The physical overlap test did not reach trial creation in that run.
Candidate `79189463` accepts the companion with a bounded producer
when the durable plan names the sealed ELF loader and both discovery
tasks. The pinned Linux SQLite regression passed on private ext4 and
confirmed that the bounded legacy loader plan is still refused.

The exact `79189463` Linux daemon exercised both original bounded
planning roots for the seed viewer and the incumbent. On private ext4 the
seed viewer served media and closed its original native owner, qualifying
the trial envelope. The incumbent then attached its own native rendition,
but its guarded Adopt publication failed before the second viewer's trial
could enter. A separate run reproduced the SQLite publication assertion
failure on the seed viewer. The read-only sampler found that the lease
loop had armed the ordinary 372-second handoff boundary while the original
adaptive worker still held publication authority. The route, request,
pointer and both unexpired lease copies still matched. Candidate
`dd456da15` makes handoff reconciliation honor the original adaptive
settlement guard before dispatch and after the durable route read.
Its focused Linux daemon regression passed with Rust 1.97.1. Two
physical runs on the exact candidate qualified the seed, published the
incumbent, and served its first native segment. Both bounded original
planning tasks then completed for the second viewer. The trial hit its
original startup cutoff before reporting producer entry. Those runs ended
before an Adopt or any joint cleanup observation.

Later direct-ext4 runs reached native entry beside the playing incumbent.
The original first-output wall cutoff expired before verification. Paul
approved using the existing qualification measure for live startup. Charge
one second of work through first verified output, excluding measured waits
for FFmpeg output. Keep the original native-entry, viewer, stop, adoption and
cleanup deadlines and leave the full sustained-output window available.

Exact Linux candidate `7fe15b871` compiled with Rust 1.97.1. The isolated
Linux run qualified the seed, served the incumbent and populated a second
original bounded native leaf. It exhausted the charged startup before its
first verified segment. Scratch setup took 251 ms, the first FFmpeg read
found bytes available, and the three init publications took 313 ms. The
native trial leaf then closed. This run ended before adoption and both
original-owner cleanup could be observed.

Candidate `38b24b153` kept the original publications serial and used one
sync for the three init files. The first isolated Linux run took 208 ms to
publish init and made the first segment durable about 2 ms after the charged
cutoff. A control with the same daemon, resource limits and fixture removed
external SQLite polling. It verified the first segment and sustained trial
output beside the incumbent. Prepared committed with 70 ms left before stop.
Adopt arrived after that cutoff and the original driver refused it.

Candidate `1ab6558e8` moved the blocked Prepared commit into the trial's
observation window. Fresh and replayed Prepare replies still required
sustained service. In its isolated Linux run the commit overlapped scratch
setup and the trial's first segment became durable 19 ms after the charged
cutoff. The follow-up moves the Store write after the first verified segment
and syncs the private trial's init files together with that segment.

Exact Linux daemon `d7a0d2d50` verified its first segment before starting
the blocked Prepared write and continued to collect sustained output. Two
isolated runs each published one durable trial Winner. The incumbent served
distinct media during Create and after adoption, and the trial served its
own output. Both original producers joined on Stop and their native leaves
disappeared. The second run also directly observed both rendition directories
gone within 220 ms of the last Stop. The fixture had counted the daemon's
persistent `.retained` namespace as a rendition. Fixture-only `2d5a62f3f`
tracks the original output paths and the native leaves under the same
15-second deadline. The corrected fixture passed on the same checksum-verified
daemon. It matched the returned session to one durable Winner, played the
trial output and a new incumbent segment, and observed both original native
leaves and rendition directories disappear. A separate protected-capture
case on the same daemon confirmed trial exit and output removal before DVR
capture opened. The standalone native trial also verified sustained output,
published one durable Winner, played media and removed its original native
leaf and output directory after Stop.

The exact Linux daemon unit binary at `2d5a62f3f` passed eight focused
checks on durable ext4. They covered the original activation allowance,
retaining restart admission after the waiter dropped, the prepared owner
and its route through Adopt, refusal at the original cutoff, and cleanup
after a lost waiter. The desktop drain case held shutdown while two
response bodies were open, refused a new relay and allowed shutdown
after both bodies closed. The runtime re-used the checksum-verified
binary after fixing test-only storage and leaf configuration.

Independent Astra 6.2 review of `2d5a62f3f` found an unrefundable planning
charge after a failed sealed package check, leakage of the sealed package
into ordinary planning, and a lost retry when the original Adopt owner
was already fenced. The follow-up branch retains the selected package,
returns the typed early authority refusal for the exact owner, and
settles held files and the original joined probe after a pre-launch
package refusal. Independent readback at `067832af3` verified these
fixes and the mixed journal's actual V1 root and source-copy checks.
Pinned Linux accepted the mixed journal fixture and the ordinary planner
with a different audited package installed. In the sealed refusal case
the original probe's three roots joined, both opened engine files closed
before either engine root launched, and the journal settled P. The
corrected Linux fixture at `3cde5ae21` measured process-wide native
support separately. M retained its charge through a real application
alias and returned to the support baseline when that alias closed.
The exact Linux Adopt fixture at `cabf7dc42` distinguished early
serving-generation loss from an elapsed original deadline. Both left
the pre-existing provisional route unchanged. The original valid Adopt
then attached the owner and published its route before it reported
success.

Four Linux Store regressions verified the deepest configured source root,
one aggregate maintenance-reader limit across mapped roots, an expired
unknown attempt blocking source rebind, and preservation of terminal
custody records across the drained rebind. The exact `cabf7dc42`
replicated Store contract passed the mapping change on durable SQLite
and a private three-voter Hiqlite cluster. It let an unrelated mapping
change apply and held the original mapped domain until exact closure.
Seven further cases on that binary passed maintenance fencing, expired
preparation custody until reap, lost-reply replay, and outage inventory
through generation changes.

The follow-up at `f058906a1` reserves each explicitly mapped shared source
domain through the durable attempt Store before the original singleton
DVR-safe trial enters native work. It keeps the per-node trial permit and
source mapping fence. A competing request must wait for the exact owner
to publish or close. Deadline expiry, fencing, and an uncertain response
leave the claim held. Publication and exact Close release the claim in
the transaction that settles the original route. Independent review
verified that both paths reuse the existing readiness read.

The pinned Linux Store contract for `f058906a1` passed on SQLite and a
private three-voter Hiqlite cluster. It accepted replay by the original
worker, refused a forged worker and an unrelated contender, retained the
claim through expiry and fencing, and admitted a new contender after the
original Close. The exact `0edc01fdf` Linux daemon and harness passed
the mapped singleton DVR preemption case on the isolated Linux learner. The original attempt
held the domain while its native producer ran. Its rendition and cgroup
closed, exact Close released the claim, and the real capture sink
recorded positive bytes. The first mapped promotion run verified
sustained output, then a 733 ms SQLite apply coincided with loss of
serving authority during Adopt. The original viewer Create refused. The
retry used the same verified daemon and fixture with the original
deadlines. The exact owner held the domain while producing, published its
Winner route before the domain claim disappeared, served the viewer, and
closed its cgroup leaf and rendition. Both native runs used private ext4.
After the retry, no owned qualification scope, mount, or process
remained on the isolated Linux learner.

The pinned Linux three-voter Store contract passed at `6f42059b7`. A remote
voter committed protected DVR intent while the original trial still held
exclusion. Capture stayed blocked through expiry, fencing, and a Close from
the wrong worker. The original exact Close allowed capture to claim its
existing DVR route.

Candidate `619235e71` connects the distributed claim to the original local
native trial. It watches committed membership, DVR intent, and the original
serving generation. The capture ledger grants writer and tuner-body custody
independently. Their original worker identities settle those receipts after
physical close. A replacement epoch leaves additional custody in the journal
until its own close. Replicated singleton admission honors custody left after
a membership change. Logical import preserves an empty modern journal when
the source proves it. Older capture history carries unknown custody.
The normal commit checks and independent source readback passed. The
expanded Store contract passed on three pinned Linux voters at `f75850586`.
It verified that closing a writer did not release the tuner-body receipt,
and that remote finalization left both old and replacement custody intact.
The first native run stopped at joined-voter configuration. Fixture commit
`fb4791c19` pairs each voter's cgroup settings with its delegated parent.
That run formed three voters and qualified the ordinary producer. The trial
then refused capacity at reservation before entering native work.
Candidate `17c1ecf96` refreshes the original capacity epoch after the durable
hold within the unchanged startup deadline. Its first run stopped before
trial entry when a 795 ms SQLite apply let serving authority expire during
the ordinary seed's adoption. The native fixture then qualified the
ordinary producer before joining the additional voters. With three voters,
the original trial acquired the mapped source domain and the global DVR
hold and entered native work. Pausing the trial voter while it still led
Raft exposed the fixture's intent write to election delay.

The exact `d7d7de81a` pinned Linux build passed the three-voter native DVR
fixture on the isolated learner with private ext4. The fixture confirmed
that a different voter led Raft before pausing the original owner. The
recording voter committed DVR intent while the original producer and its
holds were live. Its tuner opened only after the original attempt reached
exact Close, the global DVR hold cleared, and the original rendition and
cgroup leaf were gone. The recording voter wrote positive capture bytes
and reaped its tuner on Stop. The qualification left no owned scope,
mount, or process on the learner.

Candidate `48ddb6f4a` limits the adaptive worker's Store projection before
application decoding. It uses a scalar principal lookup and carries the
same generation-bound settings and source probe through recipe selection.
The pinned Linux SQL regression and the real three-voter Store contract
passed. They distinguished a refused oversized projection from a missing
source and preserved accepted values. The authenticated grant regression
passed on the same verified daemon binary after the fixture received private
ext4 journal ancestry.

Candidate `2e711ff91` passed the pinned Linux planner-profile, frame-grid
and probe-worker checks. The exact integration and daemon binaries also passed
singleton Create and Adopt, and the two-node Register and Grant lifecycle on
the isolated learner. The peer grant and worker closure matched the same
attempt. The original physical run refused the launcher because one library
in the fixture lacked root ownership. Binding the root-owned library in the
private fixture resolved the refusal without rebuilding either binary.

Whole-planner candidate `72c752cd9` moves the original probe document and
final recipe into bounded children under the existing planning owner. The
selected route reserves the native aggregate, IPC and daemon staging before
opening the source. A child must close before its bounded receipt can pass
to the next planning stage. The exact pinned Linux check and 21 focused
cases passed. The two-node run passed Register and Grant with the same
attempt's original recipe close, and both nodes closed the document and
recipe children. This peer evidence covers compatible receivers on the
same candidate.

The first playing-incumbent run stopped at the node memory admission cap
before a second producer started. The planner and incumbent fit within
their 1.5 GiB native parent. Counting the node's retained reports, writer,
planner and standing support reaches 4 GiB before additional overhead.
The successful retry used a 5 GiB enclosing node budget with the same
native parent, 128 MiB producer leaves and startup deadlines. It verified
first and sustained trial output, one durable Winner, and distinct incumbent
segments during Create and after Adopt. Stop removed both original producer
leaves and both rendition directories. The isolated scopes, mounts and
harness processes exited. This physical evidence covers the selected Linux
software VOD route.

Physical shared NAS pressure remains open. Before returning a node to a
release that cannot enforce shared claims, drain its trials and verify that
their claims have settled.

Managed Bookworm run 10862 compiled the daemon and two-node harness on the
integrated current-main tree `3a2cee06` using Rust 1.97.1. The downloaded
binary hashes and exact source provenance matched the package. Managed
Bookworm run 10879 compiled the follow-up tree `867096d1` and verified
both binaries and the fixture archive. The later main merge `a9d31ba4`
used its own pinned direct Linux build for the successful physical run.

On Apple Silicon, the landed daemon served a local 480p software VOD segment
with the verified Jellyfin FFmpeg and FFprobe 8.1.3 bundle and its companion
parser. The isolated test closed the original viewer and observed no remote
Prepare. The debug fixture used the established 8 MiB Rust worker stack.
The Apple peer-placement case remains open because the landed Apple daemon
does not publish an adaptive worker quote. The separate 100-workload
process-sampler measurement used 0.0018% of one CPU core and 1.25 MiB above
its empty process. The full daemon's observer used an incremental 0.006615%
of one CPU core with no sampled RSS increase across 100 synthetic workload
graphs. Both builds presented start and same-session seek frames in a
paired APFS pilot. The first warm campaign ended after 24 of 210 attempts
following seek timeouts and an unconfirmed viewer release. Its successor
completed 105 matched pairs, including 5 warmups. Every original viewer
returned End 204 and each owned browser exited. The candidate had zero
failures and start and seek p95 values of 809 ms and 151 ms. The previous
release measured 1,785 ms and 244 ms and failed two attempts that created
an extra durable VOD session. In both cases the previous-release server
attached an initial session, lost serving authority before publication,
deleted that session and returned 503. The browser's bounded retry
attached a second durable session and later ended it. The strict warm
receipt remains unqualified.
A separate failure-inclusive analysis found that the candidate met the
written warm latency endpoints and the start comparison. Its seek
comparison did not establish a speedup.

The matched cold Chrome H.264 remux comparison qualified. Both builds
completed 105 starts and same-session seeks, including five warmups per
build. All 210 attempts verified zero resident source pages before playback
and returned End 204. Every original browser and both daemon arms closed,
and the APFS image was ejected. Candidate p95 start and seek were 846 ms
and 151 ms, compared with 1,798 ms and 151 ms for the previous release.
Neither build recorded a failure. Candidate seek landing error was at most
32 ms. GPU and mixed-workload comparisons remain open.

The separately checked Source response buffer retains its bounded permit
through the last owned response-frame alias. Actual encoded H1 and H2
playlist, init and segment tests passed on that change. A separate held-slot
fixture passed authority revocation during a cached read wait and verified
that the revoked reader received no cached bytes. The provisional Source
connection limiter passed the existing H1 and H2 encoded playback test.
A separate real FFmpeg seek drove Range replacement while an earlier
connection remained open. The single-input case observed two live sockets
and the dual-input case observed three. Both original broker scopes closed.
Those observations leave the production connection cap and whole legacy
encoder ceiling open.

The ordinary finite VOD and landing requirements are met. Release qualification remains open across
M0–M7 and V1–V5. Remaining implementation includes bounding the planning
processes and charging the legacy encoded driver once its memory bound is
established. The [acceptance protocol](ADAPTIVE-PLAYBACK-RESOURCE-ACCEPTANCE.md)
defines the remaining release evidence.
