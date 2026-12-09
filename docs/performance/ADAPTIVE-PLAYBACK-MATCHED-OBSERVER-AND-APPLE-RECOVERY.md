# Adaptive playback — matched observer and Apple recovery

**Status:** open · updated 2026-12-09.

The [programme ledger](ADAPTIVE-PLAYBACK-RESOURCE-STATUS.md) records the
reviewed candidate, its original acceptance, and the platform gates.
The dated entries below keep their original wording. Commits they call
local or candidates landed later through PR #2280, except the socket cap.

## Matched Linux observer control

Both arms use the same test-only overlay on reviewed source `7ab991083`
and tree `b98585a7ba7b`. Both use a fresh isolated daemon and three 60-second
windows. The first arm keeps managed workloads at zero. The second runs
the original 100-workload fixture. The acceptance limit remains 16 MiB
of incremental daemon RSS.

The zero-workload arm produced zero registered workloads, graphs, and
CPU rates. Its middle-window peak exceeded its lower empty baseline by
55,513,088 bytes, or 52.9 MiB. This establishes that a large RSS rise can
occur without the 100 observed workloads (EV-048716ff7e).

The first loaded arm recorded external RSS through all three windows.
Its diagnostics could not verify every graph or CPU rate before scoring.
The exact loaded replay verified 100 graphs and rates, the 64-graph admin
limit, two fixed metric classes, and all original reaps (EV-ef4d6c7699).
CPU overhead was 0.017% of one core. The measured RSS comparison was
24.2 MiB, which still exceeds the 16 MiB limit.

External samples showed anonymous RSS growth through the empty arm as
well as the loaded arm. They recorded empty and loaded anonymous RSS of
257.7 and 226.0 MiB at about 192 seconds, respectively. The growth occurs
with zero managed workloads. Its specific allocation source and the
observer's standalone production memory cost remain open.

## Apple alternate audio and bandwidth recovery

On the reviewed Apple release, the isolated indexed Copy HLS suite
passed 20 of 20 decoded switches on each of dual AAC and AAC/DTS.
Chrome used the alternate converted to AAC on the DTS fixture.
Both cases kept a 1.000× video clock with no stalls or hitches
(EV-fdaa4cddc0).

The failed rolling audio fixture disabled indexing and exposed one audio
rendition. The next copy attachment inherited the incumbent's started
state and could count startup waiting as a supply stall. The cold muxed
bandwidth case discarded the ordinary lower rung's configured encode
cost before Link recovery evaluated it.

Local correction `60ed01398` clears the started state when the new copy
attachment takes ownership. It allows Link recovery to consider the
server-resolved ordinary lower encoder rate. Upward moves continue to
require qualified measured-output proof. The focused browser tests and
standard commit hook passed.

Release binary `2851368e` on `60ed01398` passed the rolling AAC/AC-3
smoke case at 0.918× with no scored stalls (EV-416d1d90bf). The switch
still reattached once and recorded a 233 ms video gap. With the same
fixture indexed, both directions confirmed their stable audio rendition
while the original video element, HLS attachment, session, and attempt
advanced. End returned 204 (EV-038a5db3dc).

### Prepared soundtrack change on a recovery stream

The strict cell kept failing at 0.855-0.865× because the switch
reopened playback. About 0.65 s went to the reattach and 0.3 s to the
new buffer's ramp, against the 0.90× floor. Seek on the same fixture
held 1.000×. Four causes were found and fixed on
`codex/legacy-fragment-input-bound-20261204`:

1. A rolling split copy claimed audio alternates. A soundtrack change
   therefore never crossed the preparation axis, and the player reopened
   (`d7dd9735a`).
2. A recovery incumbent is a VOD request sealed onto the rolling engine.
   Preparation copied the request's presentation, so the successor primed
   as VOD, met the same `vod_index_pending` refusal and ended
   `PrimeFailed` without a log line (`e7e7e8640`; decision A-A6576ABC).
3. The incumbent's control checked the staged rolling successor with the
   worker-ingress contract. That contract admits only VOD, so control
   answered 503 until the client gave up after about 11.5 s
   (`cbaa64a3d`; decision A-04D062A7).
4. After commit, control answers `owner_transition` until the
   predecessor drains. The lab read the delivered soundtrack from
   control, so its scoring window ran into the end of the 22 s fixture.
   The player now records the selection its committed offer delivers
   (`62c18497d`).

The evidence followed each fix:

| Release | Result | Evidence |
|---|---|---|
| `d7dd9735a` | Passed at 0.962×, but only through the fallback reopen after `PrimeFailed`. Seek held 1.000×. | EV-1acf2ccd23, EV-48c430231d |
| `e7e7e8640` | Passed at 0.994× through a reopen after an 11.5 s wait. The rolling successor primed but was never offered. | EV-5509546a72 |
| `cbaa64a3d` | Committed the rolling successor without a reopen, but the scoring window was late and the cell failed at 0.778×. | EV-14edf04667 |
| `62c18497d` | Passed through the prepared successor at 1.000×, with no stalls or hitches, a 198 ms maximum video gap and no reopen. The new session delivered track 1. Seek held 1.000× with no reopen. | EV-beb988bac8, EV-59d8494949 |

Each strict cell ran from a clean detached checkout at the release
commit. `http::hls` (508), `media_sessions` (136) and
`playback_control` (332) daemon tests passed. web-control passed
238 of 238. The new offer-to-commit and delivered-selection tests fail
against the old code.

A staged successor that failed its identity checks answered 503 until
the client's offer wait expired. Since `f016c7596` (PR #2280) the
exchange declines it at once.

The software shaper committed the lower 240p producer, followed by a
second downshift request and a stream reopen. The frame trace placed the
433 ms maximum video gap at the reopen (EV-c988e19d82). The VideoToolbox
shaper also requested 240p. Its prepared successor timed out before
exposure with a 52 ms alignment drift and the reopen caused a 1.05 s
gap (EV-f121fe0be6). Both performance cells remained unqualified at
this checkpoint.

Follow-up `653d4d909` resets the pressure sample and runway history
when the prepared session takes ownership. It keeps the cliff time and
viewer switch history. The focused prepared-HLS regression and the
standard commit hook passed.

The release binary `9e5837bf` built from `653d4d909` (EV-304e7e1816).
Both strict shaping retests chose 240p, with one downshift each. Both
timed out before exposing the prepared successor while its media was
buffered. Software logged a 46 ms alignment drift and VideoToolbox
logged 47 ms. Each reopened once, producing a maximum video gap of
1.050 s and 1.033 s respectively (EV-cf4e659126, EV-a085f89d27).
The bandwidth acceptance cells remain open.

A VideoToolbox diagnostic projected 40 decoded frame pairs onto the
incumbent display clock. Every successor frame was 66.3 to 67.0 ms behind
the incumbent, at a 33.3 ms frame cadence (EV-152cfdc546). The next retest
needs successor positioning that corrects this offset before exposure.
Keep the one-frame guard, advancing-frame proof, and incumbent ownership
through that correction.

## Decoded-frame correction under the original deadline

Commit `01223d362` allows one forward correction inside the current
contiguous buffer when successive decoded frame pairs show stable lag.
The incumbent keeps ownership across the seek. Fresh advancing frames
from the successor and a recent incumbent frame must meet the original
one-frame guard before the existing proof deadline.

The release build passed (EV-044c89fefc). The software shaper switched
from 720p to 240p with zero restarts and a 99.9 ms maximum gap
(EV-bdd1562ef2). The VideoToolbox 240p run corrected 66 ms of lag, then
timed out before exposure. Its reopen produced a 1.05 s gap
(EV-7b3af825b8).

A VideoToolbox diagnostic on the same binary switched from 720p to
360p with zero restarts, a 66.6 ms gap, and a decoded frame pair
32.9 ms behind after a 67 ms seek. It passed playback. The command
reported a failure because its end-of-case UI badge was empty.
The incumbent and adopted session both reported `h264_videotoolbox`
in the server timeline (EV-2abd5c0989). The retest verifies those
producer records by session ID.

Follow-up `bb7c57e4f` aims half a cadence inside the target frame to
avoid landing at the timestamp boundary. The same seek cap, contiguous
buffer check, one-frame presentation guard and proof deadline apply.
The browser control suite and commit hook passed.

The frame-centered seek still missed VideoToolbox proof on the 240p
case (EV-fe908d21a7). A browser-only replay converged the muted
successor at a temporary rate without seeking. It restored the viewer
rate and passed the same decoded-frame boundary. The replay switched
from 720p to 240p with a maximum gap of 66.7 ms and zero restarts,
waits or hitches (EV-01d35ec29a).

Packaged candidate `23a071bcc` preserved the handoff, with an isolated
hardware gap of 166.7 ms after exposure on the first run (EV-c0c8265f60).
The retirement timing replay passed with a 50 ms maximum gap and observed
only 1.4 ms of synchronous retirement work on that run (EV-aa546ad897).
The trace leaves the cause of the earlier gap open.

Candidate `2cfc3bd7c` also restores the spare's rate if the viewer
cancels during preparation. The browser-control suite, commit hook,
and exact release build passed (EV-7cff97d190). Both strict release
shapers switched 720p to 240p on the original attempt, with zero
restarts, waits, or hitches. Software reported a 66.8 ms maximum gap
(EV-4fb368c349). VideoToolbox reported an 83.4 ms maximum gap and
server samples confirmed the exact incumbent and adopted encoder
sessions (EV-7470dd5416). This qualifies the two recorded Chrome
shaping cases.

## Linux sampler attribution setup

A test-only fixture moves measurements outside the daemon and uses
matched boot warmup and phase windows. It compares idle and 100 managed
workloads with periodic sampling on and off. The loaded arms preserve
the graph count and reap checks. The sampler-on arm also requires real
CPU-rate evidence.

The first test build was terminated by host-wide memory pressure before
producing a runnable fixture. A standalone entry compiles the same
production router, stores and background loops without collecting the
daemon unit suite. Its sampler switch and entry point live in the staged
qualification sources.

The four-arm run used one exact executable. The loaded sampler-on arm
required one replay after the diagnostics could not verify a graph or
rate. Both measured traces were retained. The table uses each arm's
middle-window RSS peak minus its lower idle-window peak.

| Managed workloads | Periodic sampler | RSS rise |
|---|---|---:|
| 0 | On | 0.57 MiB |
| 0 | Off | 41.23 MiB |
| 100 | Off | 28.29 MiB |
| 100 | On | 16.09 MiB |

The successful 100-workload sampler-on replay proved every graph and
CPU rate, the 64-row activity cap, two fixed metrics series, and original
child reap. Externally measured incremental CPU was 0.75% of one core.
RSS exceeded the 16 MiB limit by 92 KiB. The idle sampler-off arm
establishes that the rise can occur without the periodic process sampler.
The comparison leaves the source of the retained anonymous pages and the
sampler's isolated incremental RSS unresolved (EV-c053bd24fd).

Idle page-fault profiling included the daemon's worker threads. Of
1,038 samples across the owned process tree, 792 named the daemon PID.
SQLite preparation appeared during startup. The 58 samples from the
approximate middle interval ran on Tokio workers and ended mostly in
libc or unresolved frames, while anonymous RSS continued to grow.
These samples show where pages were faulted. They leave the owner and
lifetime of the retained allocations unresolved (EV-ee97c34064).

### Idle free-arena residency

The archived idle fixture ran with sampled allocation lifetimes and
glibc heap reports. Baseline to recovery, anonymous RSS grew from
186.57 to 246.77 MiB, free glibc arena storage from 130.62 to 189.68 MiB,
and estimated live glibc allocations from 37.69 to 40.32 MiB. A single
diagnostic trim released 106.27 MiB of anonymous RSS. The estimated
40.32 MiB live total held steady. This attributes most of the measured
idle growth to allocator retention in this diagnostic (EV-0d9ad1fc96).

The exact uninstrumented Linux executable with four glibc arenas passed
the original 100-managed-workload fixture at 0.89 MiB of incremental
RSS and 0.17% of one CPU core. It proved every graph and rate, reaped
every original child, and kept the admin graph and metrics budgets.
The matched idle run saw 2.49 MiB of RSS growth. The allocator setting
was supplied to the fixture environment for these runs (EV-2eb5a0a008).

### Daemon-only arena limit

A startup prototype applied the arena limit in the daemon and cleared
the preload environment before child exec. It passed the same loaded
fixture at 2.96 MiB incremental RSS and 0.15% of one CPU core, with all
100 rates and child reaps. The real FFmpeg audio-correction, seek,
restart and init checks passed with default and daemon-only settings.
Their single-run elapsed times were 48.67 s and 47.35 s (EV-83b7ce3d7d).

A sealed native split fixture then passed split copy and encoded
playback under both settings. Its default and daemon-only elapsed times
were 67.82 s and 82.98 s including cluster setup. Maximum RSS reported
by the job runner was 593,320 KiB and 544,724 KiB. These single runs
establish functional coverage for the tested routes. A representative
repeat campaign is still required for throughput and latency comparison
(EV-cca6c80290).

The local startup candidate `e6f4a82fd` applies the limit before
daemon workers start on glibc Linux. Its Linux source build used an
identified standalone observer fixture overlay. Normal command startup
requested four arenas by default and preserved explicit arena settings.
With allocator overrides unset, the loaded RSS peak was 293,676 KiB,
below both idle peaks of 301,464 KiB and 300,620 KiB. Incremental CPU
was 0.20% of one core. All 100 graph and rate checks passed, the
original children reaped, and the diagnostic budgets held. This
qualifies the recorded Linux observer gate for the candidate. Wider
rollout, representative latency and throughput, and the final
promotion tree still need qualification (EV-8ed8a6d7ad).

## Legacy muxer init replay

Commit `cf17916a2` gives normal legacy VOD generation the existing
8 MiB muxer-head limit from regeneration. A stream of complete fMP4
padding boxes without an init stops at the byte boundary. On success,
the original prefix still feeds the writer ahead of the live pipe.

The focused replay and regeneration tests passed. Real encoded
FFmpeg delivery passed over H1 and H2 through init and segment, with
sealed original owner cleanup. A manual audio restart retained the
same init. The checked component is the replay prefix. The Source
broker's connection lifetimes and aggregate legacy producer bound
remain open (EV-d0bce8d8a8).

A connection diagnostic opened an older idle Range socket on the
actual Source broker before starting FFmpeg. The real encoded H1/H2
case passed and confirmed original owner retirement. The real split
case passed one-input and two-input FFmpeg invocations, with the older
socket still open at each successful exit. This covers overlap for
those recipes. It leaves the accepted-socket ceiling open
(EV-59db12eef1).

A second diagnostic on the same binary opened 32 simultaneous idle
Range connections to each distinct Source URL. The real encoded H1/H2
and split fixtures passed. All 32 connections stayed open until the
actual FFmpeg child exited, including the split invocation whose two
inputs shared one URL. The encoded Source retirement ledger sealed and
settled with zero live entries. This establishes that 32 accepted
sockets can be retained for the observed broker. It leaves the
accepted ceiling and per-socket memory charge open (EV-fbc9883270).

## Current-main reconciliation

Local integration merged main `5bc227d1f` and the Apple recovery
stack. It kept rolling and joined planning collections and retained
the whole-planner charge for the additional HEVC arm. StreamCopy
preserves its verified document close and settles a prearmed
refinement without entering it.

The pinned Mac workspace hook and 248 focused browser controls passed.
Astra identified two Linux-only test fixtures that did not pass the
collector's probe purpose. The first Linux compile reproduced both
errors. Commit `9a702a7f5` fixes both and extends the StreamCopy
regression to check its unentered refinement receipt (EV-0a51e9faab).

The exact integrated tree passed pinned Linux compilation of the daemon
and both crates' test targets with replicated Store support. The capped
build consumed committed source only. Both disposable Linux stages
were verified absent (EV-720e59487b).

The same tree built for Apple release and passed both strict Chrome
shaping cases. Software moved from 720p to 240p with a 66.7 ms maximum
video gap. VideoToolbox moved from 720p to 360p with a 50.0 ms gap.
Each completed on the original attempt, with zero restarts, waits and
hitches (EV-a847cab3a0, EV-261f8dde5e).

## Ordinary fragment input

A witness linked the exact Apple release parser library. Both readers
accepted a 75,585-byte real FFmpeg control. When the first media box
declared 64 MiB and its feed stayed incomplete, the ordinary reader
retained 25,166,032 bytes using the production 256 KiB read chunks.
The finite reader configured with an experimental 8 MiB input budget
refused the declaration with 208 bytes buffered. This isolates retained
parser input and leaves pending fragments, serialized output, staging,
and total producer memory unqualified (EV-b16a88de07).

Commit `3f29658d7` (landed in PR #2280) bounds the ordinary reader. Reads are sized
to the remaining input, the buffer grows only up to the bound, and an
init or media unit declared larger than the bound is refused at its
header. Bytes ahead of a pending `ftyp` are reclaimed. Focused,
fMP4, generation and daemon tests passed (EV-e5d370ec5b, EV-a79aba4d9f,
EV-5e78e6958c).

A fixed 160 MiB bound refused valid input. A 124 Mb/s stream copy with
a 250-frame keyframe interval produced one 160.6 MiB fragment. Commit
`f021fbfb3` derives each generation's bound from its plan instead.
A copy uses its largest planned entry plus 1 MiB of box framing. An
encoded generation uses the VBV ceiling of its longest segment plus
audio headroom. The finite path keeps its explicit partition. Core
and daemon generation tests passed (EV-e2fe6793ca).

Commit `f0d3d9983` replaces the ordinary path's 160 MiB warning with an
enforced bound. Each partition is derived from the generation's largest
unit `P`. The parser holds at most `P`. The landing holds at most
`max(3P, segment ceiling + P)`, doubled for a fitted copy. The pending
segment holds at most `2P`, because the segmenter follows the plan's
entry starts. A fragment that would exceed its partition is refused
with a typed memory-bound failure before it is held. In EV-2fc766c886 the
core tests passed (182) and the daemon tests passed except the new
adversarial pending-segment test, whose precondition was wrong. Corrected,
it passed: a plan whose pending segment outgrew `2P` was refused with that
failure (EV-2405fc20f9). This bounds
the daemon's share only. FFmpeg child memory stays Unknown. The owner
charge for the total remains open.

## Source connection count

Candidate `a8435f82a` caps accepted sockets at 32 per physical Source
input. It is not on main yet: PR #2370 carries it as `ba234220b`. The exact Mac daemon passed the connection
lifetime and saturation tests. A queued Range request resumed after
one slot opened, and retirement closed idle, partial-header, and
queued clients. Real encoded H1/H2 and split finite FFmpeg delivery
also passed. Encoded retirement sealed and settled the original
ledger with zero live entries. These Mac cases qualify the socket
component. The producer-wide memory charge and Linux release
integration remain open (EV-154b4a26ba).
