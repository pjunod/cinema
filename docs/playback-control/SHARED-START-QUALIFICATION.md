# Shared-start qualification — how to rehearse shared Source starts

**Status:** open · awaiting the shared-playback effort gate and real-title acceptance.

Companion to [PLAYBACK-TESTING.md](../PLAYBACK-TESTING.md), which covers playback fixtures and browser replays.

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

## Run it

Run it on the Source node that reads the library's files. Supply the admin
token through `PLURX_ADMIN_TOKEN` or an owner-only token file.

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
  [`http/shared_start_qualifier/clients/`](../../crates/plurxd-http/src/http/shared_start_qualifier/clients).
- `--position SECONDS` (repeatable) sets playback positions. The default is
  zero. Include both `--position 0` and the recorded resume position when
  qualifying a resume failure.
- `--server URL` reaches a node other than `http://127.0.0.1:32400`.

It prints one JSON line per title, client and position, with a summary on standard
error. The CLI follows the run ID returned by the node. A replaced run or an
empty file selection produces an error. Ctrl-C stops the identified run and
waits for its children to retire. The same run is `POST`/`GET
/api/v1/analysis/shared-start` ([API.md §16](../API.md)).

| Field | Meaning |
|---|---|
| `file_id`, `client`, `position_seconds` | The title, client and requested playback position |
| `arbitration` | `node_local` |
| `verdict` | `pass` · `refused` · `not_applicable` (the decision for this client is a transcode, so no copy starts) · `yielded`, `stopped`, or `rig_limited` (the run ended with no verdict for that case) |
| `stage` | The production stage reached, by its log name (`growing.copy_head_caps`, `growing.eligible_window`, …); `qualifier.plan` when shared planning itself refused |
| `class`, `reason` | The start's error class and the refusing check's own code (`hevc_configuration_unsupported`, `copy_range_start_deadline`, …) |
| `head` | What the copy head's sample entry declares (codec, profile, size, bit depth, transfer, Dolby Vision record), once it was read |
| `census`, `census_wall_ms` | `stored`, `measured` (for this run only), `inconclusive`, `unavailable` or `not_needed`, and what measuring cost |
| `parameter_sets` | Only for a title whose sampled keyframes redefine a parameter set. One entry per VPS, SPS and PPS id: `definitions` (how many distinct ones), `sample_entry` (which one the `hvcC` holds), `samples` (`[seconds, definition]` for each of the seven census keyframes) and `changes_at_s` (the samples whose definition differs from the sample before). It is a sample, not the whole film: a change lies in the gap before the sample that shows it |
| `first_window_needed_ms` | The measured first-window target in media ms, capped at 48,000 for native HLS and 16,000 for hls.js. Before a first segment exists only the transport cap is known. |
| `case_wall_ms`, `eligible_wall_ms` | Total case time and time from planning to eligibility, before producer cleanup |
| `first_window_origin_ms`, `first_window_media_ms` | Film time of the range origin and how much media it produced by eligibility |
| `first_window_wall_ms`, `first_window_rate` | How long the copy took to produce it, and media seconds per wall second |

Exit status is 0 when the run finished with no refusal, 1 when it finished
with at least one, 2 when the node refused the request, 3 when the run
was interrupted, and 4 when the run was rig-limited.

## Run it in a quiet window

The run takes the node's background turn for each title: the heavy lane an
index pass takes, background copy memory and background-classed children.
When playback wants the node, the run stops with `yielded`. A busy
background memory pool or elapsed startup window ends the run with
`rig_limited`. The browser case measures the 20-second preparation window
and lets an already-owned Source finish through the Receiver's re-post
grace. The command prints the `--from-file` value for the next attempt.

That admission is node-local (`"arbitration": "node_local"` in the status).
The run's reads are not arbitrated against a viewer's reads of the same disk
the way a background job's are, because that arbitration is replicated
custody and a rehearsal writes none. So a run belongs in a window where
nobody is watching from that Source, and its `first_window_*` figures mean
something only on a rig that is otherwise idle.

## What blocks a landing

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
| The candidate run did not finish (`yielded`, `stopped`, `rig_limited`, `failed`) | **No verdict.** Finish it from `--from-file`. |
| A line `refused` on both, same stage and reason | Not a regression. It stays on the list of titles the engine cannot carry, and the pull request says so. |
| A line `refused` on the base and `pass` on the candidate | The fix the change claims; quote the two lines in the pull request. |

A rig-limited result with a deadline reason (`copy_head_deadline`,
`copy_range_start_deadline`) or a `first_window_rate` below 1 is a fact about
the rig until it repeats in a quiet window. A refusal is not a fact about a
file until its reason is captured and reproduced offline on that file's
bytes.

### Bootstrap: the change that introduces the qualifier

The base of the change that adds this qualifier (#2136) has no qualifier, so
it cannot be qualified beside its candidate. For that one change, the owner
approved this gate on 2026-12-10 (effort E-1AD4A8E48B, A-91D71ECD):

- **When the gate applies.** It applies when the candidate is first
  deployed, not when it lands. The candidate is deployed to lab6 alone, in a
  quiet window the fleet coordinator grants. The other nodes stay on the
  base.
- **Base answers** come from three sources:
  - **B1:** the six zero-position Safari and Chrome Air replays (6751,
    7020, 7018) and one 1421 start, run on the deployed base just before lab6
    moves. The stage and reason for each start are read from the lab6 logs.
  - **B2:** the known answers in the table below.
  - **B3:** earlier isolated base-and-candidate rows, used only when their
    candidate identity matches the landed tree.
- **Candidate run.** On lab6, run the four titles at zero for all five
  clients, then each shared library's HDR scope, then the same six
  replays.
- **Roll lab6 back** to the previous `sha-` tag when any of these happens:
  - 1421 is not `pass` for every client.
  - A line differs from its base answer. A change from refused to pass is
    the exception: it is the claimed fix, quoted in the pull request.
  - A refusal's reason does not name the failing condition.
  - A refusal has no base answer. After the rollback, replay that title
    once on the base. If the stage and reason match, the title joins the
    list the engine cannot carry. If the base passes, the change is
    blocked.
  - An Air replay fails where B1 passed.
  - The run is still unfinished (`yielded`, `stopped` or `rig_limited`)
    after one continuation from `--from-file` in the same window. This is
    recorded as no verdict.
- **Every later change** uses the full table above.

Three titles from the original share are the known answers a healthy run must give
until the engine changes them (2026-11-28):

| File | Client | Expected |
|---|---|---|
| 7020 (Air, Dolby Vision Profile 5) | `safari-macos` | `refused` at `growing.copy_head_caps`: `bit_depth`: the head declares 8 bits and the scan recorded 10 |
| 7018 (A Family Affair, the 2024 film) | all | `pass`. Until 2026-12-21 it was `refused`: `hevc_configuration_unsupported` at `growing.eligible_window`, or `copy_head_missing_fragment` at `growing.copy_head_census` probably because the head census spent its read ceiling, which a start now names `copy_head_source_ceiling`. `pass` is a prediction until a deployed build runs it |
| 1421 (Countdown, SDR) | all | `pass` |

Their models run without the cluster:
`http::hls::create::source_start_rehearsal_plan::tests` (the 7020 head) and
`copyrange::start_window::engine_tests` (7018 and 1421, on generated media
through the real copy engine).
