# Cluster feature visibility — shared contract

Status: contract agreed; implementation in progress (effort E-29E7073A4E).
Parent: [CLUSTER-MEDIA-POOL-PLAN.md §8.9](CLUSTER-MEDIA-POOL-PLAN.md).

## Why

#2186 showed
the gap the "Not delivered" note leaves: two of three nodes refused every
remote placement and every shared-source start because memory capacity was
unknown, and every Settings check still read healthy. This contract closes
the Settings half of the acceptance sentence. The approved renderings are the
artifact <https://claude.ai/artifact/64s67vAWND1cPoAePSRtCP>; durable copies
live outside the repository with the effort. Four PRs build against this
section, and none of them may change a name here without changing it here.

*Feature registry.* A fixed, code-owned list; ids are stable wire values and
Prometheus label values.

| id | Name in the UI | Setting column | Outcome reasons (bounded) |
|---|---|---|---|
| `remote_placement` | Remote adaptive placement | media-pool remote placement on/off | `placed`, `admission_refused`, `worker_failed`, `clock_skipped`, `grant_refused` |
| `session_takeover` | Session takeover | takeover policy | `taken_over`, `refused`, `failed` |
| `control_relay` | Stream control relay | always | `relayed`, `failed` |
| `source_forward` | Sharing source forwarding | always | `started`, `admission_refused`, `failed` |
| `receiver_forward` | Sharing receiver forwarding | always | `started`, `refused`, `failed` |
| `peer_fetch` | Peer cache and index fetches | always | `fetched`, `failed` |
| `shared_subtitles` | Shared subtitle tracks | setting | `served`, `failed` |
| `replica_reads` | Local catalogue reads | setting | `local`, `leader_fallback` |
| `clock_guard` | Clock guard | enforced | `refused` |
| `job_distribution` | Background job distribution | always | `done`, `failed` |
| `livetv_workers` | Live TV channel workers | Live TV enabled | `started`, `refused`, `failed`; `active` gauge |
| `activity_aggregation` | Activity aggregation | always | `reported`, `unreachable` |

An `admission_refused` detail names what refused: the node's Unknown
dimension ("memory capacity unknown") or the worker's typed trial reason
("worker resource admission refused Grant: unknown_memory"). The local metric
below labels the dimension `cpu|memory|handles|processes|kernel_tasks|scratch`
for a ceiling, `hardware` or `tuner` for a device, and `ledger` for a refusal
by the ledger itself (unavailable, full, stale), with `unknown="true"` when
that ceiling was Unknown. A reason this table does not list is a code change
to this table first.

*Settings.* `toggle` features read their setting: `remote_placement` (media
pool remote placement), `session_takeover` (the takeover setting, which also
needs remote placement), `shared_subtitles` (stored subtitle sources),
`replica_reads` (bounded replica reads) and `livetv_workers` (Live TV
enabled). `clock_guard` is `enforced`, enabled while enforcement is on. Every
other feature is `always`. A setting that is off makes the cell `off`.

*Outcome recorder.* One process-wide recorder,
`cluster_features::record(feature, reason, detail)`, holds per (feature,
reason) a counter, the unix time of the last success and of the last refusal,
and a 32-entry ring of recent refusals `{unix, reason, detail, peer_node_id?}`.
`detail` is a short code-written sentence; it never contains a title, path,
user or session id. Exported as:

```text
plurx_cluster_feature_outcomes_total{feature,reason}
plurx_adaptive_remote_placements_total{outcome}   # existing; gains admission_refused
```

Local starts are not registry features: they run whether or not a peer
asked. A local direct read, copy VOD, finite VOD or shared-source start that
resource admission refuses is counted as

```text
plurx_admission_refusals_total{path,dimension,unknown}  # path: local_direct|copy_vod|finite_vod|shared_source
```

and the node's `admission` verdict is its UI surface. The registry records the
cluster side: the coordinator's `remote_placement` and the ingress's
`source_forward` outcomes, each naming the peer. A forwarded Start that the
owner answers with a client error (bad request, not found, forbidden) is the
caller's mistake, not the feature's, and is not counted; the owner's typed
capacity refusal (`sharing_start_capacity`, `sharing_body_capacity`) is
`admission_refused`, and a transport error or server error is `failed`.

Where the rest are recorded:

- `receiver_forward`: each operation a receiver relays to the owner (resource,
  status, control; End is cleanup and is not counted). `refused` when it was
  not admitted before reaching the owner (no read authority, no time left,
  custody refused), `failed` once sent, `started` when the owner answered.
- `shared_subtitles`: a peer-cache hydration. `served` names the holder that
  served the track; `failed` when holders were asked and none served a valid
  one. With no holder to ask, nothing is counted.
- `replica_reads` and `clock_guard` count in `plurx-core`, which cannot call
  the recorder: each node samples them every 15 s
  (`CatalogueReader::bounded_read_counts`,
  `ClusterClockGuard::refusals_by_cause`) and records what changed, so window
  counts are accurate to 15 s. A bounded read made while the operator's switch
  is off is not a fallback and is not counted. Clock refusals are enforced
  ones only; one ring entry names each batch's cause and size.
  `replica_reads` is `not_applicable` without a replicated reader (SQLite).
- `livetv_workers`: Live TV has no single owner node. Each start picks a
  channel worker (`select_start_worker`), so every node is a possible worker
  and the row applies on every node. The row counts starts only, on the worker
  that took them, and each once: a session counts its own start when it
  publishes or ends (`record_session_start`), so waiters that left and replays
  do not change the count, and `LiveTvManager::start_local` counts an attempt
  that got no session. `started`; `refused` for a full tuner or encoder
  (`tuner_capacity`, `encoder_capacity`, `tuner_unavailable`); `failed` for a
  device, stream, startup or codec failure (the node's FFmpeg or FFprobe is
  missing or cannot decode the channel), and for a start abandoned unpublished
  once out of time (15 s with nothing from the tuner, otherwise 19 s, just
  inside the 20 s a relayed start is given). Device reads made for anything
  else (lineup, peer probes, recordings, readiness checks) are not counted: a
  read has no success outcome here, and the device's reachability is
  `plurx_live_tv_device_ready`. Not counted either
  (`LiveTvError::worker_outcome`): the caller's mistakes and settings races
  (malformed request, unknown or DRM channel, Live TV off, stale capability,
  settings conflict, a player that claims no route the channel can take), a
  start whose settings could not be read, a viewer who left early, and a start
  that was not this worker's to take (`owner_unavailable`: another worker's,
  the serving fence, the Live TV authority unavailable, the node yielding to
  protected playback). The tuners are shared by every worker, so a `refused`
  start can mean other nodes hold them all; with no success in the window it
  still reads `cannot_admit` and raises the page banner, as for any feature.
  The cell carries `active`, the tuner connections the node holds now
  (`plurx_live_tv_transports`): held streams lift `idle` to `working` and
  `cannot_admit` to `refusing_some`, never lower a state. Until 2026-12-05
  this row was `livetv_ownership`, a gauge of the single-owner model removed
  on 2026-09-25: it read every node as owner and showed `cannot_admit`
  wherever the 30-second device-snapshot cache had expired.

Existing `RemotePlacementOutcome::Failed` is split: admission refusals become
`AdmissionRefused`; the rest stay `Failed` (exported as `failed`, shown as
"Worker failed"). Every refusal site that today returns a refusal without
counting it records one: the adaptive grant/prepare refusals in
`http/hls/create/adaptive_retry.rs`, `transcode/local_direct.rs`,
`transcode/manager/start.rs`, `vod/finite_profile.rs` and `source_actor.rs`.
`admission.can_admit` is the ledger's own evidence rule
(`ResourceCapacity::admits_by_evidence`) applied to the dimensions an adaptive
worker's reservation adds to (CPU, memory, handles, processes and kernel
tasks, scratch): an Unknown ceiling refuses only where the reservation adds to
it, and `unknown_dimensions` lists every Unknown ceiling for display.
`adaptive_worker_quote` and `placement_refusal` treat `can_admit: false` as
"cannot admit" (`placement_refusal` reason `cannot_admit`), so a coordinator
stops offering work to a node that will refuse it. The media-pool snapshot
carries the node's `admission` for this; a node that reports none (an older
build, a node off Linux, or no ledger) is not judged on it. Request paths read
the ledger's cached sample; a background loop refreshes it every 15 s.
The same loop samples the feature toggles, which are Store reads, for the
cluster status route: it answers without the Store, so `refusing_features`
there uses the last toggles read successfully.

*Endpoint.* `GET /api/v1/cluster/features` (admin). The serving node answers
for itself and fans out to peers the way `internal_activity.rs` does, through
`GET /internal/v1/cluster/features/local` (peer-authenticated, local snapshot
only). One-voter mode answers with its own node only and does no peer polling.

```json
{
  "generated_unix": 1764790000,
  "window_seconds": 3600,
  "nodes": [{"node_id": "node-a", "name": "node-a", "reachable": true,
             "admission": {"can_admit": false,
                           "unknown_dimensions": ["memory"],
                           "refusals_window": 17,
                           "first_refusal_unix": 1764786400,
                           "last_refusal_unix": 1764789720}}],
  "features": [{
    "id": "remote_placement",
    "setting": {"kind": "toggle", "enabled": true},
    "nodes": [{
      "node_id": "node-a",
      "state": "cannot_admit",
      "ready": false,
      "outcomes": {"placed": 0, "admission_refused": 17},
      "outcomes_window": {"placed": 0, "admission_refused": 17},
      "last_success_unix": null,
      "last_refusal_unix": 1764789720,
      "recent_refusals": [{"unix": 1764789720,
                           "reason": "admission_refused",
                           "detail": "memory capacity unknown",
                           "peer_node_id": "node-b"}]
    }]
  }]
}
```

`outcomes` are counters since process start; `outcomes_window` are the same
counters over the last `window_seconds`. `active`, present only for a feature
with a gauge (`livetv_workers`) while it is enabled, is the work the node
carries now. A node that did not answer appears
with `reachable: false` and no feature cells; the UI shows "Not reporting",
never a guess. `state` is one of `cannot_admit`, `working`, `idle`,
`refusing_some`, `falling_back`, `off`, `not_applicable`, `not_reporting`,
computed on the server: `cannot_admit` when the feature is enabled and
`outcomes_window` holds refusals and no success; `refusing_some` when it holds
both; `idle` when it holds neither. An admission-gated feature
(`remote_placement`, `source_forward`) on a node whose own `admission.can_admit`
is false is `cannot_admit` whatever its counters say: peers stop offering it
work, so its counters may stay empty, and its own verdict is the evidence.

`nodes[].admission` is absent off Linux (the ledger there cannot measure
handles, kernel tasks or scratch by design), without a ledger, or from an
older build: "not reported", not a refusal. `refusals_window`,
`first_refusal_unix` and `last_refusal_unix` count this node's local
admission refusals (every path of `plurx_admission_refusals_total`) in the
window; they are absent from an older build.

*Cluster readiness.* `RolloutVerdict` gains the warning code
`cluster_feature_refusing` (one per feature and node in `cannot_admit`; the
finding carries `node_id` and `feature`, the registry id, both optional for
mixed-version readers), and
the per-node operations snapshot gains `admission: {can_admit,
unknown_dimensions}`. The Cluster page health tile reads that warning; the
"Remote media placement" settings row turns its "Worker resources" and "Peer
placement activity" checks into Met/Unmet with node evidence, and its chip
reads "Not working on N of M nodes".

*Activity roles.* `ActivityDelivery` gains `ingress_node_id`,
`worker_node_id` and `via` (`local`, `remote_placement`, `source_forward`,
`receiver_forward`, `takeover`), all optional for mixed-version peers; a `via`
this build does not know reads as `other` rather than failing the snapshot.
For `takeover` it also carries `predecessor_node_id` (the owner whose lease
expired) and no `ingress_node_id`, since the successor does not know which
node relays it. Optional `placement_attempts: [{unix, node_id, outcome,
detail}]` (at most 8, oldest first; `outcome` is a `remote_placement` reason
above) lists the nodes the coordinator asked before the worker.

The worker reports the stream, so the facts live where it does, and a peer
reports only streams whose `worker_node_id` is itself. The worker's transcode
or VOD session records the authenticated peer whose remote START created it
(`via: remote_placement`, that peer as ingress), or the takeover that
reproduced it; neither touches the START wire. The attempts are known only to
the coordinator: the HLS create placement loop keeps a `PlacementLog` that
collects, through the `REMOTE_PLACEMENT_NOTES` task-local, the outcome and
detail `media_pool::record_remote_placement` gives each peer it passed over
(`admission_refused`, `worker_failed`, `clock_skipped`, `grant_refused`, the
same values as the `remote_placement` feature), then `placed`, and records it
with
`internal_activity::record_stream_placement(session_id, worker_node_id,
attempts)` once the worker answers. A stream placed locally on the first try
records nothing. The coordinator's activity snapshot
carries its 32 most recent as an optional `placements: [{session_id,
worker_node_id, attempts}]` (`session_id` is the one-way log id), and the
aggregating node joins them onto the worker's row with the same session id and
worker. A takeover row never inherits the original placement's attempts.

The Activity page draws each row as viewer's node → via → worker (worker
highlighted), and the selected row lists Viewer's node, Worker, Why this
worker (when attempts are known), Control (when the two differ), Started and
the stream's cluster events. A row from a peer without these fields keeps the
single "Serving node". A sharing source session takes its path from the
owner's ingress ledger: `source_forward` with `ingress_node_id` set to the
node whose registration the ledger first recorded, `local` when that is the
owner itself, and no path (never a false `local`) once the start registry no
longer holds it. `receiver_forward` is not produced: receiver starts are not
deliveries. Each peer snapshot read during Activity aggregation is
recorded as `activity_aggregation`: `reported` when the peer answered,
`unreachable` with the reason otherwise.

*System capacity.* Settings › System gains an "Admission capacity" card above
Resource ownership from the existing `resource_ownership.accounting.capacity`
and `resource_limits` fields: each of the six dimensions with its ceiling and
source, a verdict pill, and for an Unknown ceiling the list of playback paths
it blocks. On macOS, where the ledger is unsupported by design, it is one line.

*Reading it (operators).* `GET /api/v1/cluster/features` (Cluster › Features)
shows each feature per node. `cannot_admit` means every attempt there in the
last hour was refused; the recent refusals name the peer and the reason, and
the node's `admission.unknown_dimensions` names any capacity it could not
measure. An Unknown ceiling refuses every reservation that adds to it, which
for adaptive work is every measured dimension, so placement stops offering
that node work: fix the measurement (Settings › System, Admission
capacity), not the feature. The same condition raises the non-blocking rollout
warning `cluster_feature_refusing`.
