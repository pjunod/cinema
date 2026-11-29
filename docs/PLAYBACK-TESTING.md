# Playback testing — turn playback failures into a reproducible matrix

Companion to [PLAYBACK.md](PLAYBACK.md) (how a file becomes a stream) and
[STUTTER-4K.md](streaming/STUTTER-4K.md) (the measured 4K investigation) — this is how
you exercise those paths automatically and read the result.

The playback lab generates a deterministic media corpus, boots a new isolated
plurx server, scans the corpus through the real library API, and drives the
shipped web player in a real browser. It does not touch your normal database or
media. One run produces a human summary, a detailed JSON report, and JUnit XML.

## The harness tests four layers, because "did it play?" is not a diagnosis

```text
 cases.json ──▶ ffmpeg corpus ──▶ isolated plurxd ──▶ shipped web player
      │                │                 │                    │
      │                ├─ ffprobe shape  ├─ decision          ├─ first frame
      │                └─ real codecs    ├─ remux/transcode   ├─ media clock
      │                                  └─ HLS/progressive   ├─ stalls/hitches
      └─ source × quality × operation                         └─ fallback/decode
```

The split is load-bearing. Pure Rust tests already prove the decision engine
and ffmpeg argument builders without a browser. The playback lab proves that
the resulting bytes make it through the selected transport and become frames.
When a case fails, its report keeps the API verdict, actual player method,
session health, browser capabilities, and server warnings together.

## Run it

Node 22+ and `ffmpeg`/`ffprobe` are lab prerequisites; they are not new plurxd
runtime dependencies. Chrome and Edge need no separate driver. Safari uses the
`safaridriver` included with macOS. Firefox needs `geckodriver` on `PATH` (or
passed with `--geckodriver`); it adds no package to plurx or the harness.

```bash
make playback-doctor       # check codecs, filters, browser, and the debug server
make playback-fixtures     # build + ffprobe the corpus; cached under target/
make playback-smoke        # 11 risk-weighted Chrome cases, about 2–4 minutes
make playback-full         # 45 Chrome cases: source × quality + operations

# Film-addressed VOD: steady play, 20 seeks, and suspend/resume.
scripts/playback-lab run --suite vod --json out/vod.json

# Fault injection: drive a session through a bandwidth cliff (see below).
make playback-stall-recovery

# Safari: first enable Develop → Allow Remote Automation in Safari.
# macOS may also require you to run `safaridriver --enable` once yourself.
scripts/playback-lab doctor --browser safari
make playback-smoke-safari

# Optional engine coverage. Missing browsers produce a clear diagnostic.
scripts/playback-lab doctor --browser edge
make playback-smoke-edge
scripts/playback-lab doctor --browser firefox
make playback-smoke-firefox

# Shared video across languages: 20 in-place soundtrack switches, scored from
# decoded pixels (frame clock) and decoded PCM (per-language tone).
scripts/playback-lab run --suite shared-video --headed

# Tight loop while fixing one path. Matching is case-insensitive substring.
scripts/playback-lab run --suite smoke --case "2160 :: original" --observe 8
```

The harness binds a loopback port and launches a browser. Sandboxed agent or CI
environments must explicitly allow those two local actions. It makes no network
request outside the machine. Each case begins on a freshly loaded player page;
a failed native-HLS or transcode session therefore cannot poison later results.

## ATSC 1.0 caption regression on macOS

The opt-in [VideoToolbox hardware test](../crates/plurxd/src/live_tv/videotoolbox_tests.rs)
generates MPEG-2/AC-3 with A/53 captions, verifies caption side data, and uses
the production source probe and shared live command builder. Its four cases
cover 480i, 720p with AC-3 5.1, and 1080i at original and 720p output heights.
It requires two playlist entries before EOF, decodes every listed segment's
video, and requires/decode-checks AAC on every non-final segment. A finite
fixture's last segment may have one video frame and no audio packets.

The repository pins Rust 1.97.1; use Rustup's binaries rather than Homebrew
cargo, which does not honor that pin. At final validation, on a Mac with
VideoToolbox access:

```bash
rustup run 1.97.1 cargo test -p plurxd --bin plurxd \
  live_tv_videotoolbox_atsc1 --locked -- --ignored --nocapture
```

`PLURX_FFMPEG` and `PLURX_FFPROBE` select another FFmpeg installation.
Ordinary test runs ignore this hardware test; an ignored test is not hardware
evidence. Input failures print the child's stderr after reaping it. Read the
[root-cause record](streaming/LIVE-TV-VIDEOTOOLBOX-ATSC1-ROOT-CAUSE-AND-FIX.md)
for evidence provenance and the [status page](streaming/LIVE-TV-VIDEOTOOLBOX-STATUS.html)
for the current candidate's validation and merge state.

## The matrix is broad on purpose, but not a blind Cartesian product

[`tests/playback/cases.json`](../tests/playback/cases.json) is the reviewable
test contract. The smoke suite covers each verdict, the three costly 4K
transport choices, and every restart class. The full suite adds the complete
source × quality product, then targeted operations where they are meaningful.

| Axis | Values exercised |
|---|---|
| Verdict | direct play · remux · transcode |
| Transport | native file/range · progressive fMP4 · copy-video HLS · transcode HLS |
| Video | H.264 · HEVC Main 10 HDR · VP9 · unsupported MPEG-4 Part 2 |
| Audio | AAC · AC-3 · Opus · MP3 · multi-track switch |
| Container | MP4 · MKV · WebM · AVI |
| Resolution | 720p · 1080p · 2160p |
| Quality | Auto · Original · Original one-stream · 1080p · 720p · 480p |
| Operation | cold play · seek/restart · 20 native VOD seeks · VOD suspend/resume · audio switch · text-subtitle toggle · 20 manual 720p/down-to-Original quality cycles |
| Browser state | reported codecs · HDR display · MSE · native HLS |

Running every operation against every source adds minutes without adding a new
path: toggling a subtitle on a file with no subtitle cannot teach us anything.
The manifest therefore uses a full product for source × quality and explicit
cases for applicable operations. Add a case when a failure introduces a new
branch; do not multiply the suite merely because another axis exists.

## The corpus makes each intended branch true

| Fixture | Why it exists |
|---|---|
| `direct-h264-aac-1080.mp4` | Browser baseline: H.264 + AAC + MP4 should direct-play. |
| `remux-h264-multitrack-1080.mkv` | Container remux with two audio codecs and a text subtitle; owns seek/audio/subtitle restarts. |
| `transcode-mpeg4-mp3-720.avi` | Unsupported video codec forces a real video transcode. |
| `direct-vp9-opus-720.webm` | Non-MP4 direct path where this browser reports VP9 + Opus. |
| `hevc-hdr-open-gop-2160.mkv` | 3840×2160 · 10-bit PQ/BT.2020 · open GOP · approximately 48 Mb/s, preserving the high-bitrate copy/segmenter stress case. |
| `shaping-mpeg4-mp3-720.avi` | Opt-in, `stall-recovery` only: the same forced-transcode shape as the AVI above, but 120 s long so a cliff at 12 s still leaves a full recovery window. |

Generation is cached. Every invocation still runs `ffprobe` and rejects a file
whose codec, streams, dimensions, HDR tags, duration, or critical bitrate no
longer match. That guard prevents a fast-compressing synthetic 4K clip from
quietly turning a high-bitrate buffer/segmenter case into an ordinary one.

The 4K file is about 108 MB; the whole corpus is about 195 MB under
`target/playback-lab/fixtures/`, which Git ignores. `--rebuild` regenerates it.

## A pass means continuous presentation, not just an HTTP 200

After the first presented frame, the default observation window is 8 seconds.
A case fails on any of these:

- no first frame within 30 seconds;
- an `HTMLMediaElement` error;
- media-clock progress below 0.90× wall time;
- more than two visible hitches in the window;
- any supply or decode stall;
- a direct/remux path rejected by the browser and rescued by fallback;
- a quality rung decoding above its requested height;
- `Original · one stream` accidentally using copy-HLS.

Operation cases keep two clocks. The post-operation snapshot measures steady
playback rate without counting a seek as spontaneous clock progress. A separate
page-lifetime event sequence begins before the operation and survives PLAYER
replacement, so waits, gaps, aborts, and destructive reopens during the switch
cannot disappear when the steady window begins. Requested cases have only two
valid terminal states: `passed` and `failed`; `skipped`, a missing result, or a
missing tool in a strict validation profile is a harness failure.
Chromium's presented-frame callback measures the maximum inter-frame gap;
sampled media-clock progress is the explicit fallback on engines without it.
Each callback is tagged with its method, session, attempt, decoded dimensions,
and media time. A quality change must first expose the exact target state and
then present a later target-tagged frame; an outgoing frame cannot satisfy the
handoff. Page-lifetime stall and hitch totals increment where the player records
the fault, so replacing `PLAYER` between polls cannot erase the last failure.
API presence alone is not frame evidence: Auto trusts this oracle only after a
finite post-cliff callback. If no callback arrives, sampled media-clock gaps are
authoritative; if callbacks stop, the open gap continues to the final sample.
Browsers that expose the callback must also produce an outgoing baseline before
a manual transition begins. The Auto ledger is joined to the first target-tagged
presented frame, which must land within 250 ms of the recorded handoff position.
Because the nightly cliff currently observes one downshift, that transition must
itself satisfy the 100 ms p95 budget; 250 ms remains the absolute maximum for a
future multi-run distribution rather than an excuse for a 200 ms nightly hitch.

**How to read it:** a fallback is a failure even when the rescue transcode
plays. The viewer got pixels, but the requested path broke — exactly the Safari
failure that once turned a 4K remux into a 720p transcode. TTFF, runway, dropped
frames, `MediaCapabilities`, encoder, and server-ahead health are recorded but
not all are hard gates yet; promote a number to a gate only after it is stable
across the target hardware.

## Film-addressed VOD — enable it and prove the client contract

**2026-09-12 correction:** the deployed system is VOD-first with typed
rolling-HLS recovery. The no-fallback statements below describe the earlier
cutover. Use the [lifecycle coverage map](playback-control/PLAYBACK-LIFECYCLE-COVERAGE.md)
for the current path/state matrix and assert the actual presentation in each run.

Every HLS client asks for the VOD presentation, and the server treats an absent
setting as enabled. There is no live-HLS fallback.

In the web app, open **Settings → Playback → Film-addressed VOD**:

1. Leave **Build indexes** at its 15-minute default or choose another nonzero
   cadence, set the working-set budget, and save.
2. Leave **Accept VOD session creation** enabled. The change applies to sessions
   opened after a save; an existing player is untouched.
3. For maintenance, clearing the checkbox refuses new HLS sessions with
   `vod_disabled`. It does not restore the removed live engine.

The equivalent administrative request is:

```http
PUT /api/v1/settings
Authorization: Bearer ADMIN_TOKEN
Content-Type: application/json

{
  "vod_index_mins": 15,
  "vod_presentation": true,
  "vod_working_set_bytes": "8589934592",
  "vod_block_budget_secs": "8",
  "vod_materialize_budget_secs": "30"
}
```

Run the named browser contract after a change:

```bash
scripts/playback-lab run --suite vod --browser chrome \
  --json out/vod.json
```

For web HLS startup changes, run the static policy and shipped-controller
contracts before a browser lab:

```bash
node --test tests/playback/web-policy.test.js
node tests/playback/web-control.test.js
scripts/web-hls-startup-browser-check
cargo test -p plurxd --locked http::hls::tests
```

The browser check serves the shipped page and vendored hls.js from an isolated
loopback server. Its first eight manifest requests receive typed 503s, then a
generated three-second fMP4 fixture becomes available. The receipt prints the
fixture hash, hls.js and browser versions, actual manifest-request count, and
the first observed media position; it does not contact a production server or
reuse a cached production stream.

The matrix is intentionally phase-aware. Exercise an immediate typed 503, a
five-second held 503, readiness near 19 s and 30 s, a transport timeout mixed
with HTTP retries, auth and terminal JSON bodies, pause before and after the
corrective dispatch, close/replacement while stock XHR setup is pending, the
40 s cold boundary, the 20 s seek boundary, and the 16th/17th actual manifest
send. Assert `loadSource(capturedUrl)` only before a manifest parses and
`startLoad(currentTime)` only after it does. Success requires presentation
evidence—clock advance plus a frame when a counter exists—not `playing`,
`MANIFEST_PARSED`, or `readyState`.

The server matrix publishes pending, unreadable, malformed, incomplete,
oversized, valid-but-unsupported, and valid supported initialization media.
Assert the exact typed status/code and repeat every negative result across an
owner replacement: the predecessor result must not be exposed as the
successor's diagnosis. Keep the request's existing five-second publication
bound in every case.

The harness starts an isolated server, turns on that same setting set, waits for
its fragment-index pass, and then runs three cases against the shipped web
player. A pass proves all of the following:

- steady playback is genuinely VOD (`vod: true` at both ends);
- twenty non-linear seeks land within 0.5 seconds on one player generation and
  one server session;
- the live playlist keeper fires zero times;
- the server log contains exactly one VOD-session attach for each case; and
- pausing the media element for eight seconds resumes on the same session.

The last case is a deterministic browser suspension surrogate. It proves the
player/session contract but does not claim that an operating system slept. The
media1 release protocol still closes the laptop or sleeps the browser host
mid-film and checks the same session after wake. Transcode-rung VOD remains
unavailable until the open P2/D6 device measurement establishes that AVPlayer
and Media3 tolerate the planned EXTINF timing; such a request returns the typed
`vod_transcode_unavailable` refusal.

## Network shaping — a bandwidth cliff you can reproduce and timestamp

The `stall-recovery` suite is fault injection, not a correctness matrix. It
holds a link at one rate until the session has proven itself, drops it to a
lower rate at a recorded moment, and then records what the session did about
it. It is the harness [PERF2-PLAN.md §7](performance/PERF2-PLAN.md) requires *before* the
N4 Auto controller exists, so that the controller's acceptance can be measured
rather than asserted.

```bash
scripts/playback-lab run --suite stall-recovery \
  --network-profile 8mbps-to-1.5mbps --json out/stall-recovery.json
```

To measure what a case costs the server, add `--server-metrics`. Each result
then carries `server_metrics.delta`: how much each HLS request, response-byte,
VOD segment-answer, producer-generation and create-time series moved during
that case. The series are listed in
[SPLIT-HLS-DEFAULT-INVENTORY.md §5](streaming/SPLIT-HLS-DEFAULT-INVENTORY.md#5-how-the-baseline-is-measured).
Only series that moved are kept. The delta is diagnostic and never scored, and
a failed `/metrics` read is recorded as `read_error`.

For a failed prepared handoff, add `--frame-diagnostics` to the same
`playback-lab run` command. The result's `frame_diagnostics` retains callback,
presentation and expected-display timestamps, media time, presented-frame
counts and processing duration from the already armed video-frame callbacks.
It also records read-only alignment, mute, rate and retirement state around
each handoff. Storage is bounded to four handoff windows of512 records;
`dropped_windows` and `dropped_records` disclose truncation.

The diagnostic buffer is read once after scoring. It adds no callback or
timer and changes no detector, score or threshold, but its allocations can
affect callback timing. Compare presentation timestamps and frame counts
with callback time; a callback gap alone cannot distinguish delayed
presentation from delayed callback delivery. Exact alignment-seek and
retirement callback timestamps are unavailable; state observations only
bound those events. A diagnostic run retains its verdict and does not replace
an earlier failed acceptance trace.

### Physical Apple acceptance is one unattended run

Do not use Network Link Conditioner presets and a person with the Siri Remote
to time this test. The presets do not expose the actual buffered runway, their
effective transition time depends on how fast the operator returns to the app,
and a playback that advanced in between two changes begins a new recovery
episode. That makes the result both frustrating and ambiguous.

Install and sign in to a debug build once, then close that target app before
starting the run. The runner refuses a target that is already running: it cannot
claim an existing viewer session. Run through the LAN-reachable shaper from the
Mac that can see the device through `devicectl`:

```bash
scripts/playback-lab device-run \
  --device APPLE_DEVICE_UDID \
  --target http://PLURX_SERVER:32400 \
  --public-host MAC_LAN_ADDRESS \
  --file-id 42 --item-id 17 --height 480 \
  --network-profile 8mbps-to-1.1mbps-to-350kbps \
  --observe 180 --json out/apple-device-acceptance.json
```

The command performs the entire sequence:

1. It reserves a new mode-0600 evidence file, binds and checks the reverse proxy,
   resolves the canonical device and installed bundle, and acquires an exclusive
   local device lease. It durably records launch intent before launching the
   app into the selected file through debug-only command-line defaults.
   Omitting `--height` preserves Auto; providing it selects manual quality.
2. The app reports a probe every two seconds with film position, contiguous
   AVPlayer runway, buffer flags, access-log throughput, session/rung, and
   attempt identity.
3. Twelve seconds after the first real frame, the proxy changes the exact link
   from 8 Mb/s to 1.1 Mb/s. After the recovered attempt presents its first
   frame, it changes to 350 kb/s eight seconds later. No operator timing enters
   the result.
4. Whether observation finishes or fails, the runner checks the exact PID and
   executable returned by launch, terminates that owned process if still
   present, and polls until it is absent. Only then does it activate production
   Noirr Cinema (`tv.plurx.app`) without acceptance arguments or
   `--terminate-existing`. The proxy closes after device cleanup. The final
   JSON verdict includes telemetry and every run, cleanup, restore, artifact,
   and proxy error; a cleanup failure fails the command.

The launch hook and periodic probes compile only in `DEBUG`. A normal release
build has neither the direct-playback entry point nor a way to enable the extra
telemetry. The control API uses a random token, and neither that token nor the
app's bearer credential is written to the evidence artifact.

#### Device ownership, interruptions, and recovery

Use `--bundle-id` for a separately installed diagnostic app. Its owned PID must
exit even when a wrapper supplies a custom production-restoration callback;
an existing production process is left intact. `--leave-running` is rejected.
The runner neither uninstalls apps nor terminates by bundle name, process name,
or a guessed PID. An existing `--json` path is refused to preserve prior evidence.

Every checkout on the Mac shares leases under
`~/.local/state/plurx/playback-lab/device-leases/`, keyed by a hash of the
canonical device UUID. Device aliases and different diagnostic bundle IDs
therefore cannot run concurrently. This is a local lease, not a lock against
other Macs or tools outside this runner. The lease records the run ID, evidence
path, installed bundle executable scope, launch intent, returned PID/executable,
and final cleanup status. Intent and ownership writes use atomic replacement
and file/directory synchronization. The observed `devicectl` schema provides no
process start discriminator: during one continuous run the returned PID and
normalized exact executable are checked again before termination. A same-path
PID reuse between that check and termination remains a platform limitation.
A different executable is an identity conflict and is never terminated.

SIGINT and SIGTERM interrupt observation and flow through the same cleanup;
handlers remain installed through cleanup, including repeated signals. Each
device command has a 15-second deadline plus bounded host-child termination;
process-exit polling has a 10-second window, with each census independently
bounded. A launch timeout or malformed reply can mean that an app started
without returning an identity. The runner then retains an unresolved lease and
never infers ownership from a later census. Disconnects, failed termination,
and identity conflicts likewise preserve the lease and fail the run. The host
proxy is still closed, but production is not restored until owned-process
absence has been verified. Artifact-write failures retain the lease as an
audit fallback even when the diagnostic is already absent.

A hard host kill or power loss cannot execute cleanup. Any remaining lease,
even an empty or old one, blocks another run and requires manual reconciliation.
Read its receipt, reconnect the device, and obtain fresh installed-app and
process information before deciding whether a diagnostic is still present.
Do not terminate a recorded stale PID: it may now belong to another process.
After independently confirming the diagnostic is absent, preserve the receipt
and remove only the reconciled lease. The runner deliberately has no automatic
stale-lease recovery. Use a new evidence filename for a subsequent run.

#### Cleanup implementation review and regression evidence

The reviewed cleanup plan addressed the background diagnostic processes that
remained alive after acceptance wrappers returned. Its adversarial findings
are implemented as the following contracts:

| Review finding | Implementation and regression |
| --- | --- |
| Launch can succeed before its reply is lost | Durable prelaunch intent; timeout/malformed reply tests retain an unresolved lease without guessing a PID. |
| Concurrent runs or stale receipts can claim another process | Canonical per-device lease shared across checkouts; alias contention, stale lease, preexisting app, and PID-reuse tests. |
| A successful terminate call does not prove exit | Fresh identity check and bounded absence polling; no-op termination and already-absent tests. |
| Restore hooks and failures can bypass cleanup | Outer owned-PID cleanup precedes awaited production restoration and proxy close; combined observation, termination, artifact, and proxy-error tests. |
| Signals can leave a background decoder alive | Real local child-process SIGINT/SIGTERM tests send a second signal during asynchronous cleanup and require a final receipt. |
| Device JSON paths differ in slash count | Canonical file-URL normalization; four-slash launch URL and UUID-casing test. |

Run the focused contracts without any physical device calls:

```bash
PLAYBACK_LAB_TEST_FILTER='device-run|device command' \
  node tests/playback/network-shaping.test.js
```

The single adversarial PR review (PR #895) found a P2 finalization race: a
SIGINT/SIGTERM arriving during the final receipt write or lease release could
be recorded without changing the successful verdict. The handler now records
interruption as a failure immediately. Final receipt writes reconcile signals
that arrive while writing, and finalization checks again after lease release
before synchronously removing handlers. Four regressions inject both signals
at both asynchronous boundaries and require matching failed returned/durable
verdicts, verified diagnostic absence, and no recreated lease.

Local validation on the current main base passed all 22 focused cleanup
contracts, all 137 shaping contracts (`node tests/playback/network-shaping.test.js`),
and all four documentation-index contracts (`python3 -m unittest discover
-s tests/operations -p test_docs_index.py`). No physical-device run was performed.

All adapters in those contracts use an in-memory process table; the signal and
command-timeout tests spawn ordinary local Node children. The task owns only
`scripts/playback-lab`, `tests/playback/network-shaping.test.js`, and this
existing document; Apple runtime/RCA changes are a separate disjoint task.

For exploratory control without launching a device, `device-proxy` exposes
authenticated status, next-stage, and evidence endpoints. Its randomly
generated token is stored only in the requested mode-0600 control file and the
file is removed when the proxy exits:

```bash
scripts/playback-lab device-proxy \
  --target http://PLURX_SERVER:32400 --listen 0.0.0.0 \
  --public-host MAC_LAN_ADDRESS \
  --network-profile 8mbps-to-1.1mbps-to-350kbps \
  --auto-advance --control-file /tmp/plurx-device-proxy.json
```

**How the shaping works.** A reverse proxy sits between the player and server,
on loopback for browser runs or a named LAN interface for physical devices. It
meters every byte the player pulls through one shared token bucket. This
process keeps talking to the server directly, so the harness's own polling
never competes with the shaped budget. Three properties follow, and each is the
reason it is not an OS-level shaper:

- it needs no root, no `pfctl`/`tc`, and no kernel state that could outlive a
  failed run or affect anything else on the machine;
- the cliff is a function call, so the report can timestamp it exactly rather
  than infer it; and
- the bucket is shared across connections, so the cliff constrains *the link*
  rather than whichever request happened to be open.

Pre-cliff credit is clamped when the rate drops. Without that, a bucket filled
at 8 Mb/s would fund several seconds of post-cliff burst and blur the very
edge the suite exists to observe.

The evidence window starts only after the first presented frame. Stage-zero
byte, time, and ledger counters reset there.

**What is scored, and why it is the ledger.** Every shaped byte is claimed from
the bucket before it is written, so the proxy keeps that bucket's own outflow
ledger: `+bytes` at the instant a reservation claims them, `−bytes` when a
canceled write is refunded, each stamped with the clock reading the bucket used
and filed against the stage live at that instant. Two quantities are read off
it, and both are scored against the same identity:

- `admitted_bytes` over `admitted_span_ms` — the whole stage, from its first
  bucket mutation to its last.
- `admitted_peak_kbps` — the widest one-second rolling window over the same
  ledger.

The identity is token conservation, not an estimate. Over any window that opens
on one claim and closes on another, the balance can only fall by the net bytes
claimed and rise by what the window earned, so `tokens(end) ≤ tokens(start) +
window × rate − claimed`. `refill` caps every balance at 250 ms of rate, and
`setRate` clamps it again when the cliff shrinks the bucket, so `tokens(start) ≤
burst × rate` at the head of any stage. Reservation attempts are serialized: a
later attempt cannot begin until the preceding attempt has repaid its debt to a
non-negative balance and returned. The next claim can therefore drive the
balance no further than one slice into debt, so `tokens(end) ≥ −16 KiB`.
Multiple granted claims may remain outstanding on separate downstream drains;
they do not deepen the bucket debt because their pricing waits completed in
sequence. Rearranged:

    claimed ≤ (burst + window) × rate + one 16 KiB slice

That single slice is the entire in-flight term, and serialization is what proves
it. The same formula scores both gates at the two windows that matter. Over one
second it is 1.25× the cap plus a slice. Over a stage it amortizes the fixed
burst and slice terms, so a long stage is held far closer to its cap than a
short one: on a 45 s stage at 1.5 Mb/s the sustained bound is 1537.9 kb/s, well
inside the flat `cap × 1.25` (1875 kb/s) it replaced.

Refunds cancel out of the identity only because the ledger records them exactly
as the bucket does: the credit the bucket actually took — a balance already at
capacity takes back less than a slice, or none of it — against the stage whose
bucket took it. There is one bucket, so a refund credits whichever stage is live
when it happens, never the stage that made the claim. Filing it against the
claiming stage would hand the post-cliff bucket spendable credit its own ledger
never saw, and the claims that credit funds would then read as bytes the bucket
could not have released.

Neither gate takes a tolerance multiplier. A multiplier is an unproved band in
which a real leak scores as healthy, and the identity leaves nothing for one to
cover: the sustained gate compares exact byte counts, and the burst gate
compares its bound at the same 0.1 kb/s quantum the peak is reported in, so the
only slack is the half-quantum rounding can add. One reporting quantum past the
ceiling already fails — a rate that the 1% tolerance this replaced would have
passed.

**Why delivery is reported but not scored as a rate.** Reservations are
serialized through the shared bucket, but downstream drain is deliberately
per-connection, so one non-reading response cannot stall the rest of the link.
A slice is therefore priced when it is claimed and recorded only when its own
connection drains, and any number of separately priced slices can be recorded
together when several players resume reading at once. Three connections that
each take one legally priced slice and then stop reading, releasing together,
deliver a whole stage in a single instant: 4500 kb/s on a 1500 kb/s link, with a
one-second delivered peak of 2228.2 kb/s once further legal slices follow. No
reservation ever overspent the bucket, so scoring either delivered rate invents
`outcome: shaping` and the run proves nothing about playback. No multiplier and
no eligibility rule repairs it: the skew is one undrained slice *per
connection*, the proxy allows 32 upstream sockets, and the grouping can compress
a stage's delivery interval to zero. `measured_kbps` and `peak_kbps` are still
reported, because they are what a viewer would have felt.

Delivered **bytes** are a different matter — a total survives regrouping when a
rate does not — and they carry the one check the ledger cannot make about
itself: that nothing reached the browser without being claimed from the bucket
first. Total delivered bytes are gated against total admitted bytes.

That gate needs one exemption, because `beginEvidence` clears both series
mid-stage: a slice the bucket priced before the first presented frame can be
delivered after it with its claim in the discarded ledger. The exemption is
**measured, not assumed**. The shaper holds every priced-but-undelivered claim
by identity, marks exactly those outstanding when the evidence window opens, and
settles each one by the path it actually took. A delivered claim contributes to
`carried_over_bytes`. A canceled claim contributes no delivery allowance, but
its actual credited refund contributes to `evidence_refunded_claim_bytes`: the
new ledger retained that negative refund after discarding the matching positive
claim, so the total proof must reconcile it before judging later ordinary
delivery. The two settlements are mutually exclusive and their sum may not
exceed `evidence_pending_claim_bytes`, the bytes measured in flight at the seam.
Those three artifact fields keep every adjustment re-checkable without the
script; neither the nominal claim size nor the socket count can manufacture one.

A post-window cancellation has the opposite shape. Its positive claim is in the
retained admission ledger, but an idle bucket may have refilled to capacity and
accept only part of the requested refund — or none of it. The uncredited part
must stay in the bucket ledger because that is the token mutation that actually
happened, yet it cannot authorize browser delivery because the claim settled
without delivering. `undelivered_admitted_bytes` adds the exact remainder from
each canceled claim, and the delivery gate subtracts that total from admitted
bytes. An equal-size unreserved delivery therefore still returns `outcome:
shaping`; it cannot hide behind a canceled reservation whose refund happened to
be zero.

A blanket `max_sockets × slice_bytes` ceiling was wrong here and was removed: at
32 sockets it excused 512 KiB of delivery with no claim behind it anywhere in
the run, which at 1.5 Mb/s is 2.8 seconds of link capacity scoring `passed`.
`max_sockets` is still reported for context, but no scored bound is derived from
it.

Scheduler delay lengthens the observed window and lowers the measured peak
instead of spending additional headroom.
Only token reservations share the global scheduler; downstream socket drain
remains per-connection, so one non-reading response cannot stop the rest of the
shaped link. The proxy freezes one telemetry snapshot when the observation ends
and reuses it at both result and report level. Browser-side request cancellation
during a rendition restart closes the matching upstream request, refunds an
undelivered reservation, and is not a link error.

A reservation stops being refundable the moment the downstream takes its slice —
either `write` accepted it outright or `drain` reported the buffer emptied behind
it. A `close` arriving after that point, including one that lands between `drain`
and the continuation resuming, leaves both the admission and the delivery
standing. Refunding there would return credit the bucket had already spent on
bytes the socket accepted and drop the delivery from the artifact at the same
time, letting the limiter release those bytes a second time and still score
clean. Only a transfer the client abandons *before* the downstream takes the
slice is refunded, which is the rung switch the stall-recovery suite exercises.

**The profile grammar** is `<high>-to-<low>[@<seconds>]`, e.g.
`8mbps-to-1.5mbps` or `8mbps-to-1.5mbps@20`. The descent is mandatory: a flat
or rising "cliff" is refused, because accepting one would let a green
stall-recovery run mean nothing at all. The cliff defaults to 12 s after the
first presented frame.

**Why 8 → 1.5 Mb/s.** It is the ladder's own geometry. The 1080 rung costs
about 8.16 Mb/s and the 720 rung about 4.16 Mb/s, so 8 Mb/s comfortably feeds
the rung the corpus source starts on; 1.5 Mb/s leaves only the 360 rung
(≈1.36 Mb/s) sustainable. The cliff therefore demands a real way down rather
than a cosmetic one.

**What a failure means.** The checks run in a fixed order, because that order
is the diagnosis. An unapplied or leaked cliff invalidates everything after
it; a baseline that was never healthy makes a post-cliff failure meaningless.
Only when the link and the baseline are both trustworthy does the verdict
describe adaptation. Every artifact therefore carries an `outcome`:

| `outcome` | What it says |
|---|---|
| `passed` | The shaped link and baseline were trustworthy, and the session met every recovery criterion. |
| `shaping` | The cliff never applied, the proxy reported a transport error, or the bucket let out more than its own conservation identity allows — over a whole stage, over one second, or as bytes the browser received without a matching claim. The run proves nothing about playback. |
| `browser_playback` | The baseline was unhealthy, or the player reported a media failure. There is no trustworthy recovery verdict. |
| `server_supply` | The link still had headroom and the player starved anyway — a producer problem, not an adaptation problem. |
| `recovery` | The link was shaped, the baseline was healthy, and the session did not answer the cliff within its criteria. |
| `harness` | The observation was too short to outlast banked runway, or the run itself failed before it could produce a playback verdict. |

The criteria live in `tests/playback/cases.json` beside the case, not in the
script: zero reopens, exactly one downshift by ten seconds, no wait event, at
most a 250 ms video gap, more than one second of post-switch runway, no second
move for the next 60 seconds, and the sustained window are review material. The
player gives every attempt a globally monotonic identity, while its raw stall
counter carries across in-place
`newAttempt()` changes and resets only when `play()` creates a new player
object. The harness samples both identities. Attempt transitions therefore
count same-reason restarts directly; a player-object transition records a
`counter_rebase` and rebases the raw counter before deciding whether a window
was stall-free. Height changes and attempt changes are separate: an in-place
rung move is not mislabeled as a restart, while any changed attempt identity
spends the zero-restart budget. Auto moves come from the player's own
page-monotonic, timestamped switch ledger rather than inferred sampled heights;
multiple moves between 100 ms polls therefore remain multiple moves, and the
ten-second deadline is the switch instant. A page-lifetime sequenced media-event trace
keeps waits and destructive reopens visible across PLAYER replacement and
invalidates the run if its bounded retained window was insufficient. The same
completeness check applies to the bounded Auto-switch log.

**What it deliberately does not do.** It injects no probe onto the play path,
changes no rate control, and does not steer the player. Choosing a rung in
response to the cliff is the controller's job; this harness only creates the
condition and records the answer. The suite is expected to fail until the
controller performs a seamless move; that is a product failure, not permission
to omit the case from nightly validation. `playback-auto-cliff` is therefore a
strict nightly point, and the nightly artifact upload retains its JSON, JUnit,
and capture tree even when the case fails.

**Comparing runs.** `scripts/playback-lab normalize --json <artifact>` reduces
a report to its behavioral shape with UUIDs, ports, wall-clock, temporary
paths, and durations removed. Run the same unshaped smoke suite against the
base commit and the candidate on the same machine, then compare their traces.
Equality is the acceptance evidence that the inactive harness did not alter
existing playback behavior; unit tests or two candidate-only runs do not prove
that claim:

```bash
# In a full clone at the base commit:
scripts/playback-lab run --suite smoke --json out/base.json
scripts/playback-lab normalize --json out/base.json --out out/base.trace.json

# In a separate full clone at the candidate commit, on the same machine:
scripts/playback-lab run --suite smoke --json out/head.json
scripts/playback-lab normalize --json out/head.json --out out/head.trace.json
diff -u out/base.trace.json out/head.trace.json
```

The shaping fixture is opt-in: it is built only for the suite that plays it and
is excluded from `full`'s source × quality product. The full suite adds one
explicit manual quality cycle because transition behavior is not represented
by a steady-state Cartesian product.

## Reports keep enough evidence to reproduce the failing layer

Reports land in `target/playback-lab/reports/`:

- `*.json` contains the corpus probes · browser capabilities · server build and
  ffmpeg · full decision and player snapshots · case-local server logs;
- `*.xml` is JUnit, ready for CI artifact and test-result ingestion.

The console is the shortest reading path:

```text
PASS  remux -> remux / copy-HLS · TTFF 563 ms · clock 0.974x · hitches 0 · stalls 0
FAIL  timed out waiting for first presented frame
SERVER WARN plurxd::transcode: transcode ffmpeg: No such filter: 'zscale'
```

The first line proves the expensive 4K video stayed on the copy path. The next
two isolate a missing first frame to the server's tone-map command rather than
to browser decode. Use the JSON when the one-line cause is not enough.

The browser quality cycle is deliberately labeled `browser_video_partial`.
For each of 40 changes it proves the requested delivered method and exact
height, a newly presented frame, film-position error, runway, player/session
identity, and presented-frame gap through the post-commit hold; it gates p95 at
100 ms and max at 250 ms. Landing uses the accepted target frame's media time,
not an independently sampled audio/media-element clock.
Headless Chromium is muted, so this artifact has no honest audio-render gap
oracle and cannot satisfy the final cross-platform transparent-quality SLO by
itself. Apple and Android device receipts must supply the <=100 ms audio proof.

## Browser and device coverage is a pool, not one pretend-universal browser

**Chrome and Edge:** these are separate explicit targets, both driven through
the browser's built-in DevTools protocol. They run headless unless `--headed`
is passed and need no downloaded driver. Chrome never silently substitutes
Edge, or vice versa, so a green browser name means that browser actually ran.
The pinned CI provisioning action exports its exact Chromium executable as
`PLURX_PLAYBACK_CHROME`; raw-CDP runs launched later through Make inherit that
path. A missing executable is a failed requested case, never a green skip.

**Safari:** `--browser safari` uses macOS's built-in WebDriver and performs a
real element click to satisfy autoplay policy. It is headed because Safari has
no production-equivalent headless mode. Run this on the Mac whose HEVC/HDR
pipeline you care about.

**Firefox:** `--browser firefox` uses Mozilla's small `geckodriver` bridge and
runs headless unless `--headed` is passed. Like Safari, it starts playback with
a real element click instead of weakening the browser's autoplay policy. This
target is optional: if Firefox or `geckodriver` is absent, only the Firefox run
is unavailable; the required Chrome and Safari commands are unaffected.

**Native Apple/Android clients:** not covered by this first slice. Their player
engines and passthrough rules are not the web player's, so pretending a browser
test covers them would be worse than an honest gap. Reuse the same corpus and
result schema when device adapters land; keep the browser-reported capability
block as a device-reported capability block.

Container Chromium without proprietary decoders remains useful as a negative
control, not as 4K proof. [STUTTER-4K.md](streaming/STUTTER-4K.md#6-the-harnesses) records
the scar: that browser cannot validate H.264, HEVC, or AAC.

## Native Apple exits — prove teardown on the device that owns the chrome

The simulator suite pins end classification, dismiss-vs-autoplay routing,
idempotent teardown order, and completion delivery. Run both Apple targets
before a source change lands:

```bash
xcodebuild test -project clients/apple/plurx.xcodeproj -scheme plurx-iOS \
  -destination 'platform=iOS Simulator,name=iPad Pro 13-inch (M5)'
xcodebuild test -project clients/apple/plurx.xcodeproj -scheme plurx-tvOS \
  -destination 'platform=tvOS Simulator,name=Apple TV 4K (3rd generation)'
```

The simulator cannot prove system chrome, PiP, audio-session handoff, or tvOS
focus. Build 37 therefore keeps this physical matrix as a release gate:

| Scenario | Expected result | Evidence to record |
|---|---|---|
| Known duration · autoplay off | Natural end restores iOS chrome, releases the item/session, and dismisses once | End timestamp · detail screen visible · no player cover |
| Unknown catalog duration · finite direct item | The item duration corroborates the end and dismissal follows the same path | Catalog duration is NULL · item duration · dismissal |
| Unknown catalog and item duration · growing HLS | A temporary end reopens at the same film position; it never silently ejects the viewer | `knownDurationMs` · item duration · reopen position |
| Autoplay on · successor exists | Episode N tears down once, keeps the audio session active, and episode N+1 attaches without another app sounding between them | Audio route log · successor first frame |
| Autoplay on · no successor | The cover dismisses after teardown; “Up next” does not remain | Next lookup result · dismissal |
| Manual Close/Menu and failure Close | Every exit restores chrome and releases observers, timers, PiP, overlays, player item, and HLS resources before dismissal | One stop callback · no live session |
| PiP active at natural end | PiP stops and stays detached; SwiftUI does not construct a replacement controller during the dismissal turn | `attach`/`detach` breakpoint order |
| tvOS controls hidden at natural end | The cover keeps a focusable sink until dismissal; the console has no “no focusable views” diagnostic | Focus log · DetailView focus target |

Run the iPad cases in full screen and Split View, and the iPhone cases in
portrait and landscape. A green simulator result is source evidence; this
table is the platform evidence the release claim depends on.

## Shared-start qualification — the landing gate for shared playback

Shared playback has one engine and no fallback: a title the copy cannot carry
is a refusal the viewer sees. The lab above cannot find those titles, because
they are properties of real files (a container header that disagrees with its
own pictures, parameter sets that change mid-film). The shared-start qualifier
finds them before a viewer does. It replaces "deploy, then replay the title".

It rehearses the shared Source start for every title and client, through the
production code and in the production order, and records where each one
would be refused:

```text
 catalogue file × client ──▶ shared planning ──▶ census ──▶ copy head ──▶ contract ──▶ head validation ──▶ first window
                              (decision, asks)   stored or   one keyframe   from_head     against the        until Start
                                                 measured    + clock        + begin       client's caps      would answer
```

A rehearsal creates no Source session, grant, lease or custody, and writes
nothing to the store or to disk. It measures a missing HEVC census without
recording it. It does not rehearse the stages that only write (range files,
activation, publication), so a pass says the copy engine carries the title,
not that authority and capacity will be there on the day.

### Run it

Run it on the Source node that reads the library's files, with an admin
token in an owner-only file:

```bash
plurxd sharing qualify-start --token-file ~/.plurx-admin-token --library 3 --scope hdr --file 1421 > qualify.ndjson
```

- `--library N` takes every file of a library; `--scope hdr` keeps the files
  scanned as HDR or Dolby Vision. `--file ID` (repeatable) adds a title
  whatever the scope says: name at least one SDR title that plays, as the
  control.
- `--client NAME` (repeatable) narrows the clients. The default is all five:
  `safari-macos` (native HLS, Dolby Vision profiles 5 and 8), `chrome-hlsjs`
  (HDR10, no Dolby Vision), `tvos`, `ios` and `android`. Each is the
  capability document that client's own builder emits for a current Dolby
  Vision device, kept in
  [`http/shared_start_qualifier/clients/`](../crates/plurxd/src/http/shared_start_qualifier/clients).
- `--server URL` reaches a node other than `http://127.0.0.1:32400`.

It prints one JSON line per title and client as each is decided, and a
summary on standard error. The same run is `POST`/`GET
/api/v1/analysis/shared-start` ([API.md §16](API.md)).

| Field | Meaning |
|---|---|
| `file_id`, `client` | The title and the client asked as |
| `verdict` | `pass` · `refused` · `not_applicable` (the decision for this client is a transcode, so no copy starts) · `yielded` or `stopped` (the run ended here; no verdict on the title) |
| `stage` | The production stage reached, by its log name (`growing.copy_head_caps`, `growing.eligible_window`, …); `qualifier.plan` when shared planning itself refused |
| `class`, `reason` | The start's error class and the refusing check's own code (`hevc_configuration_unsupported`, `copy_range_start_deadline`, …) |
| `head` | What the copy head's sample entry declares (codec, profile, size, bit depth, transfer, Dolby Vision record), once it was read |
| `census`, `census_wall_ms` | `stored`, `measured` (for this run only), `inconclusive`, `unavailable` or `not_needed`, and what measuring cost |
| `parameter_sets` | Only for a title whose sampled keyframes redefine a parameter set. One entry per VPS, SPS and PPS id: `definitions` (how many distinct ones), `sample_entry` (which one the `hvcC` holds), `samples` (`[seconds, definition]` for each of the seven census keyframes) and `changes_at_s` (the samples whose definition differs from the sample before). It is a sample, not the whole film: a change lies in the gap before the sample that shows it |
| `first_window_needed_ms` | The media this client's transport needs before Start answers (48,000 native HLS, 16,000 hls.js) |
| `first_window_wall_ms`, `first_window_rate` | How long the copy took to produce it, and media seconds per wall second |

Exit status is 0 when the run finished with no refusal, 1 when it finished
with at least one, and 3 when it did not finish.

### Run it in a quiet window

The run takes the node's background turn for each title: the heavy lane an
index pass takes, background copy memory and background-classed children.
When playback wants the node its reads end, the run stops with `yielded`,
and the command prints the `--from-file` to start again from. Nothing resumes
it on a timer.

That admission is node-local (`"arbitration": "node_local"` in the status).
The run's reads are not arbitrated against a viewer's reads of the same disk
the way a background job's are, because that arbitration is replicated
custody and a rehearsal writes none. So a run belongs in a window where
nobody is watching from that Source, and its `first_window_*` figures mean
something only on a rig that is otherwise idle.

### What blocks a landing

A change to the shared start path lands only with a qualification of the
candidate build beside one of the base it branched from, on the same node,
over the same titles: every HDR and Dolby Vision file of each shared
library, plus the SDR control, for all five clients.

The shared start path is `transcode/source_actor*`, `copyrange/**`,
`copy_normalization*`, `hevc_census.rs`, `plurx-core/src/fmp4/**`,
`plurx-core/src/hevc_configuration.rs`, `http/shared_source_playback*`,
`http/shared_receiver_playback*`, and the Source half of
`http/hls/create.rs`.

| Result | Landing |
|---|---|
| A line that is `pass` on the base and `refused` on the candidate | **Blocked.** |
| A `refused` line whose `reason` does not name the failing condition | **Blocked** until the check says which condition failed. |
| The SDR control is not `pass` for every client | **Blocked**: the run measured the rig, not the change. |
| The candidate run did not finish (`yielded`, `stopped`, `failed`) | **No verdict.** Finish it from `--from-file`. |
| A line `refused` on both, same stage and reason | Not a regression. It stays on the list of titles the engine cannot carry, and the pull request says so. |
| A line `refused` on the base and `pass` on the candidate | The fix the change claims; quote the two lines in the pull request. |

A refusal with a deadline reason (`copy_head_deadline`,
`copy_range_start_deadline`) or a `first_window_rate` below 1 is a fact about
the rig until it repeats in a quiet window. A refusal is not a fact about a
file until its reason is captured and reproduced offline on that file's
bytes.

Three titles on the m6 share are the known answers a healthy run must give
until the engine changes them (2026-11-28):

| File | Client | Expected |
|---|---|---|
| 7020 (Air, Dolby Vision Profile 5) | `safari-macos` | `refused` at `growing.copy_head_caps`: the head's `bit_depth` is 8, the scan's is 10 |
| 7018 (A Family Affair, as HDR10) | `chrome-hlsjs` | `refused` at `growing.eligible_window`, `hevc_configuration_unsupported` |
| 1421 (Countdown, SDR) | all | `pass` |

Their models run without the cluster:
`http::hls::create::source_start_rehearsal_plan::tests` (the 7020 head) and
`copyrange::start_window::engine_tests` (7018 and 1421, on generated media
through the real copy engine).

## Add a regression without turning the suite into a junk drawer

1. Reproduce the failure on a corpus fixture. If no fixture has the relevant
   codec/container/GOP/subtitle shape, add one builder in
   [`scripts/playback-lab`](../scripts/playback-lab) and its exact probe
   contract beside the existing builders.
2. Add the smallest case to `smoke.cases` that would have failed before the
   fix. Add broader combinations to `full` only when they exercise distinct
   delivery or restart behavior.
3. Run the case by substring, then the smoke suite. Keep its JSON report with
   the investigation until the failure is understood.
4. Run `make check`; the browser suite supplements the Rust gate and does not
   replace it.

Real commercial-media clips should stay outside Git. A sanitized or synthetic
reproducer belongs in the corpus only when redistribution is safe and its
probe contract is stable.

## Non-goals — what this first harness deliberately does not claim

- **No exhaustive codec-profile proof.** H.264 and HEVC each contain more
  profiles, levels, reference-frame patterns, and vendor quirks than a small
  generated corpus can represent.
- **No WAN or congested-Wi-Fi *fidelity*.** The shaping layer above injects a
  bandwidth cliff, and that is all it claims: one shared rate limit, changed at
  a known moment. It models no latency, jitter, loss, reordering, competing
  traffic, or radio behavior, so it can prove that a session answers a
  bandwidth collapse — never that it behaves like a particular real network.
- **No visual-quality oracle yet.** It detects presentation failure, cadence,
  size, and fallback; it does not score banding, color accuracy, or subtitle
  placement from screenshots.
- **No live-library mutation.** Every run owns a new database and scratch
  directory, because a QC tool must not alter watch state or caches in the
  server you actually use.

## The VOD presentation — a recorded life (2026-08-25, M3 acceptance)

Recorded against a debug `plurxd` on Linux serving the playback-lab fixture
`remux-h264-multitrack-1080` (22.015 s), with `playback.vod_presentation` on
and the fragment index built by the background job (`playback.vod_index_mins`
set, one tick: `built a fragment index file_id=4 fragments=11`). Timings are
wall-clock from `time curl`.

```text
POST /api/v1/files/4/hls/sessions
     {"playback_id":"vod-e2e-1","copy":true,"aac":true,
      "presentation":"vod","block_budget_secs":8}
  -> 200 {"session_id":"8e4bad1c-…","encoder":"vod","vod":true,
          "duration_ms":22015,"start_seconds":0.0,"media_origin_ms":0,…}

GET /api/v1/hls/{s}/index.m3u8              -> 200, the whole film at once:
  #EXT-X-PLAYLIST-TYPE:VOD · #EXT-X-MAP:URI="init.mp4"
  seg00000–seg00004 (video, EXTINF 2.0/6.0/…) · seg00005 (#EXTINF:0.099 —
  the audio tail, planned) · #EXT-X-ENDLIST

GET /api/v1/hls/{s}/init.mp4                -> 200 · 1286 B   · 0.124 s
GET /api/v1/hls/{s}/seg00000.m4s            -> 200 · 2129260 B · 0.042 s
GET /api/v1/hls/{s}/seg00004.m4s  (far)     -> 200 · 1930851 B · 0.076 s
GET /api/v1/hls/{s}/seg00005.m4s  (tail)    -> 200 · 3179 B    · 0.008 s

GET /api/v1/hls/{s}/index.m3u8   (again)    -> 200, byte-identical (cmp)
… 10 s idle — the durable-route lease loop renews a VOD session's route,
    so nothing 410s under a paused player …
GET /api/v1/hls/{s}/seg00001.m4s            -> 200
GET /api/v1/hls/{s}/seg09999.m4s            -> 404 (the only 404 left:
    a name the plan never planned)

DELETE /api/v1/hls/{s}                      -> 204
GET /api/v1/hls/{s}/index.m3u8              -> 410
    {"code":"media_session_ended",
     "message":"this session has ended and will not resume"}
```

`ffprobe` over `init.mp4 + seg00000 + … ` concatenated reports the film's own
duration (21.999 s) — the served bytes are one decodable fMP4 stream. The
server log for the run shows the whole lifecycle in four lines: `vod session
attached (start entry 0)` → `spawned a producer generation` → `rendition
stays working-set-only: TooLarge { …, threshold: 0 }` (no `cache.max_gb`
configured in the lab, so admission correctly refuses) → `vod session ended
for good: Deleted`.
