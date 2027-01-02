# How Cinema schedules library work and playback dependencies

**Status** · Open · E-6BDE01613C · incident baseline `8afed3496`

A viewer who needs a subtitle or an enhancement decision has a deadline. A library scan needs eventual progress across thousands of titles. Both need durable identity, safe reassignment and a result that still belongs to the current source. This document proposes the service contract. The incident repairs cover a subset of it.

## What a caller requests

| Work | Identity and lifetime | Service |
|---|---|---|
| Recurring maintenance | Schedule and due occurrence. Coalesce missed occurrences where one pass covers them. Persist the next due occurrence alongside completion. | Run within spare capacity. Age eligible jobs, rotate across independent source scopes and retain progress across a restart. |
| One-time analysis | File, source generation, component, recipe and requested output. Repeated requests join the same work. | Preserve the durable request until settlement. Bound intake, with an explicit refusal and retry information when full. |
| Playback dependency | A renewable session interest in an exact result, with a deadline and an explicit fallback selected by the playback caller. | Wake an eligible worker on admission. Promote matching queued work. Dispatch the smallest usable output first, such as the next subtitle interval. Expire the viewer interest on disconnect or deadline. Retain independent library interests. |

Work may execute more than once after failure. Conditional publication makes the result visible once for its identity. A successful cache hit satisfies a new interest immediately. A later viewer can reuse a valid result from an earlier session.

## How workers make progress

1. **Submit or join.** Check the source and output identity, join an existing request, then apply intake limits for *new* work. A playback interest can use bounded headroom. A completion, checkpoint, cancellation or lease release can always reach its own fenced state transition under a full intake queue.
2. **Choose eligible work.** A worker supplies capabilities and source reachability. The scheduler chooses live dependencies by deadline, then background work by eligible waiting time. A bounded scan advances past a blocked source so that unrelated runnable work gets a turn. Record why a job was skipped and the next event or time that can change the decision.
3. **Acquire one attempt.** Atomically check current generation, previous lease, worker eligibility and admission for the resource set the attempt will actually use. Record the worker incarnation, attempt number and expiry. Each heartbeat, checkpoint and publication must present that attempt token. Capacity policy supplies admission and revocation decisions.
4. **Yield safely.** Running work has a cancellation boundary and a maximum time between checkpoints. Stop and join the physical reader before returning its capacity. An expired database lease revokes publication authority. Actual reader custody needs separate release or reconciliation. A partitioned worker loses the right to publish and stops when it cannot renew.
5. **Recover automatically.** A bounded sweep rediscovers due retries and expired attempts even when no viewer remains. A periodic scan covers lost wakeups and restarts. Classify transient failures, back off with jitter, and expose a terminal reason when the retry budget runs out. A permanently failing item must leave other eligible work runnable.

## One instance and a Raft cluster

Use one scheduling contract with two authorities. A standalone daemon claims and settles work in local SQLite transactions and recovers from its own durable state on boot. In cluster mode claims and fences use the replicated store. Eligible workers on multiple nodes can execute simultaneously. Only small ownership and progress transitions need consensus. Media reads, inference, temporary output and progress samples stay on the worker. A worker publishes an output reference only when the consumer can reach that output.

Placement considers source access, tool or model identity, current capacity and the job deadline. Two nodes reading the same physical device share its admission budget even if mounted under different paths. Independent physical devices can progress concurrently. Additional nodes contribute CPU, accelerators and accessible storage according to their capabilities. Quorum loss suspends new authoritative claims. Recovery reconciles custody before resuming conflicting reads.

## Ownership at integration

| Owner | Interface to this effort |
|---|---|
| Job service, E-6BDE01613C | Request identity and interests, admission outcomes for the durable queue, deadline and fairness ordering, attempt lifecycle, exact-job diagnosis, recovery and idempotent completion. |
| Raft architecture, E-E154B131A2, PR 1811 | Supplies authoritative transactions and bounded reads. Reuse its authority and observation boundaries. |
| Adaptive playback, E-9D4B6E79FD, PR 1248 | Supplies physical admission, placement evidence and yield decisions for playback, subtitles and FEL. The scheduler consumes those decisions when selecting work and records the reason for delay. |

The adaptive candidate changes title dispatch, resource claims and source custody. The cluster candidate also changes worker and playback ingress paths. Compare changed functions at integration and run combined tests on the resulting tree. A clean textual merge alone cannot verify these interfaces.

## November 20 repair scope

At the deployed revision a four-root library yields four source reservations for a title read from one file. Synthetic disjoint files in that library block each other. Catalog paths establish logical containment. Safely narrowing the durable reservation also requires binding the worker's opened source to the configured physical domain, including aliases, nested mounts and node-specific mount layouts. Preserve the broad reservation whenever the worker cannot establish that binding. Existing reservations must survive migration until their attempts settle.

The local viewer-demand producer now wakes the title worker after the store acknowledges the interest. The periodic poll discovers remote interests and covers restarts. Cross-node wake latency remains a qualification item.

A separate dispatch-turn trigger lets manual library work take precedence over a current title viewer even when source admission passes. A pending enhancement recipe also suppresses discovery of an expired title attempt after its viewer departs. These mechanisms can be reproduced independently. Their individual contribution to the reported 40-hour wait remains unmeasured.

The existing [queue incident ledger](../server/JOB-QUEUE-ROOT-CAUSE-AND-FIX.md) tracks earlier source-custody repairs and scan chunking. This follow-up covers the November 20 incident and service-level acceptance.

The dispatch migration preserves wait credit and installs new trigger definitions. Older replicas require the previous exact catalog at bootstrap. Qualify a coordinated version change and the restore procedure on a disposable copy before updating a deployed cluster.

## Acceptance before rollout

- With the background queue full, finish existing outputs, retry publication, join duplicate requests, and start a live dependency within its deadline when capacity exists. Report source change, stale generation and backlog saturation separately.
- Start maintenance on two independent physical sources. Submit live work sharing one source. Verify that it gets the reserved reader safely, the independent job continues and a conflicting maintenance reader waits. Repeat with aliases for one physical device.
- Run the same claim and completion scenarios against SQLite and replicated storage. Restart the standalone daemon mid-attempt. In a real multi-node Raft fixture kill the worker, change leader, restore the stale worker, and verify a single visible result and retained attempt history. Record the nodes that actually ran distinct jobs concurrently.
- Exercise subtitle extraction and incremental AI transcription during playback, a cold Dolby Vision request, disconnect/rejoin and a missed notification. Measure enqueue-to-first-usable-result, missed deadlines and oldest eligible background age. Establish per-workload budgets from player deadlines and measured worker capacity before promotion.
- Inspect one file, request and attempt through the authenticated daemon. Show live ownership, expired ownership, physical custody, refusal or wait reason and next retry. Recover the exact entry without erasing existing valid work. Repeat the November queue observation against the deployed candidate when authorized.

## Failures that cannot run again

Needs attention, *Failed, by cause*, **Retry all** and
[`analysis/reopen`](../OPERATIONS.md#putting-a-failed-queue-back-to-work) skip
a failed analysis request when its target node runs a different index engine
than the one it names and no reporting node runs that one, its
target node was removed from the cluster, its source revision is no longer in
the catalog, or it ended as `pipeline_superseded`, `publication_superseded`, `source_superseded`,
`source_changed`, `source_deleted`, `unsupported`, `source_video_short` or
`source_video_damaged`.
Running such a request again would only end the same way. A copy-index coordinator
that ended as `copy_keyframes_too_far` is skipped for the same reason. A failed copy-index coordinator (`coordination-contract`
pipeline) is skipped too when the copy index that readers are served (healthy,
published, its artifact recorded) was published at the very generation that
coordinator was for, for the same file revision, origin node, object version,
contract and video identity. A readable index of any other generation does not
settle it: the coordinator of a repair generation that failed before it could
quarantine a contradicted index stays in Needs attention, and Retry releases
it. The rows stay in the analysis history as expected, and
`plurx_analysis_queue_failed_by_code` still counts them, so that metric can
exceed Needs attention. An idle node running the named engine may take the
request, so any such node keeps the failure here.

Each node records the engine it runs in the settings table when that changes.
While a node does not answer, or the worker inventory is unknown (no
successful read in the last 90 seconds), its own failures are judged by that
record, so a server that is off does not bring back failures of engines it had
already left. The record hides them and no more: it settles nothing, keeps no
engine alive for other nodes' failures, and a retry does not name it. A node
that reports an old engine again brings back the failures that can run there,
except those a retry has settled (below). A node that has never recorded an
engine keeps its failures here while it is silent, and so does a request that
names no target. A release from before this record does not update it: after a
rollback to one, a silent node is judged by the engine it ran before that.

### What a retry queues

A retry of a failed analysis request is derived for its target, as that
node's own request would be, not copied from the failed row. A fragment-index
retry names the index engine its target reports now, so its target can claim
it even after that node's FFmpeg changed. The single Retry, **Retry all** and
`analysis/reopen` read the worker inventory themselves for this, and fall
back to the last read inside its 90 seconds when the peers do not answer.

A retry of an index build names the video identity whose build failed. A
request that names none, as a prediction does, refuses that retry with `409`
only until it finishes, because the retry would cancel its build. That includes
the time its build waits to run again. Once finished it refuses nothing.

When the target reports another engine and no reporting node runs the one the
failed request names, nothing can run that request again. The single Retry
then queues nothing and answers `409`, and the request is settled: it stays
`failed`, its code becomes `pipeline_superseded`, and it is history under
every inventory from then on. **Retry all** counts such a request in
`superseded`, not `retried`, and says so. A new generation under the current
engine is requested from the file.

A target that reports nothing settles nothing. Its retry is refused while its
record says it has left the engine and no reporting node runs it; otherwise it
names what the failed request named and waits for that node, as the request
did. If the node comes back on another engine, the queue pass replaces the
waiting retry with one for the engine it reports (the old one ends `request_reconciled`), and a
retry that keeps its forced rebuild.

A failure whose newest later run is queued or running is being retried. It
stays in its cause, the overview counts it in `retrying`, and the Activity
page says how many of a cause are being retried; a cause made only of them is
shown as work in progress, not as a failure waiting for someone. A later
request that is still queued under a retired engine, or for a removed node,
is no run of anything and holds no failure this way: the failure it was meant
to retry is offered a retry again.

An encoded output preparation names the recipe the player was offered. When
the node resolves another one (`candidate_recipe_changed`), no attempt of that
job can succeed, so it is cancelled at the first and is no failure. The next
play queues what the node resolves then.

A request that reaches a build which has already failed or been cancelled
ends with that build's own code. It is the same work reaching the same end:
a verdict about the file settles the request as it settled the build, and
any other failure is counted once, under the cause it belongs to.
`job_terminal` remains only for a build that recorded no code.

### Retrying a copy-index coordinator

A coordinator is worked only by the copy-analysis worker of its origin node,
through the coordination claim, for a title that worker has been asked for. A
copy of its row would have no role and no claim would accept it, so the single
Retry, **Retry all** and `analysis/reopen` do not copy a failed coordinator.
They release it: the request ends as canceled with `coordination_stranded` and
no attempts, which frees its generation, and the worker makes a new coordinator
with a full attempt limit the next time the title is played as a copy. The
release advances the request's fence, as every other retirement of a
coordinator does. The source's other failed coordinators that a retry could
help, the same work under earlier generations, are released with it. Nothing
is queued until then, so a release needs no queue headroom and uses none. The
failure leaves Needs attention at once, the single Retry returns the request
itself, `analysis/reopen` counts it in `released` and reports its
`successor_id` as `null`, and **Retry all** counts it in `released` and says
that it is rebuilt when the title is next played as a copy, not that it was
retried. A coordinator that was already released, or that joined another
coordinator for the same source, is history: it is listed as expected and
offered no retry, and the single Retry answers `409`.

A server that has to copy a finished index no reachable server holds asks for
its rebuild and waits (`awaiting_artifact_repair`). It asks again every hour,
and each request lasts two, so the rebuild keeps its place in the queue for as
long as the server asks. When the last request runs out the rebuild ends
`cancelled`, and a later request queues a new one. A rebuild whose request was
cancelled before it ran out, as an administrator's cancel normally does, is
not queued again while that request's receipt is kept, seven days at most.

A failed or refused copy step (`copy_quarantine_retry`, `copy_gap_fill_retry`,
`copy_publication_retry`, `copy_observation_refused`) is charged an attempt, records
the copy engine's own code instead (for example `copy_child_failed`) when it has one, and
waits the analysis backoff before its next one: the base interval doubled per
attempt spent, with jitter, up to the cap (5 seconds and 5 minutes by default).
A source that was only busy (`copy_index_busy`) is not charged and waits the
base interval. While other background work holds its reader, it asks for the
reader's next turn ([READER-TURNS-BUILD.md](../server/READER-TURNS-BUILD.md) §2.2).

A read that met more than 16 seconds of video between two keyframes ends the
request at once as `copy_keyframes_too_far`: every read stops at the same place,
whatever soundtrack it carries. That is a
verdict about this revision of the file: it is not counted in Needs attention,
it is offered no retry, and a later play does not queue it again. A replaced
file is analysed anew. In the first segment after a seek the landing may have
caused it, so the title is read once from its start, which settles it. After a
read of the source that failed it is only a failed attempt, since the lost
bytes may have held the keyframe.

A segment that only its soundtrack makes longer than 16 seconds ends the request
as `copy_target_exceeded`. The file's video is fine and another soundtrack may
fit, so that one stays in Needs attention and a retry releases it. A server of
an earlier version writes this code for both.

The `analysis/reopen` response says what stopped it.
`skipped_unavailable` counts rows whose
successor could not be created: the request stopped being runnable since the
read (for example its file changed, so discovery owns it now), or another actor
inserted a successor between this call's read and its write.
`stopped_at_headroom` means the active-request table was close enough to its
4,096-row ceiling that continuing would have started refusing *every other*
producer — discovery, playback's foreground enqueue, your own single-row Retry —
so the call stopped early; run it again once the queue has drained.
`scan_truncated` means more is reopenable than one call reads, so run it again.

### Verdicts about the file

Some failures say nothing went wrong with the run: the work ran to completion
on good reads, and the answer is that this revision of the file cannot be
done. These codes mean that, and only that.

A `fragment_index_build` ends `unsupported` only on what the index engine
made of the file's bytes under one recipe: no video stream, a stream that
cannot be classified or converted, a served init that cannot be built or
validated, a recipe whose own inputs (a fitted curve table, a generated
HDR10+ scan) are no longer kept. The engine is part of the build's identity,
so another engine is other work. Anything of the host or the run (the
source's I/O, the store, a permit or descriptor, cancellation, a limit of
the pass) is an `index_source_io` or `index_process_failed` failure, which
is retried and counted like any other.

A `fragment_index_build` ends `source_video_short` only when the index
process exited successfully, the scan of its log for damaged reads reached
the end and found none, an HEVC pass's source tap was read whole, and the
selected video's packets still end more than two seconds before the duration
that stream declares. The file says it is longer than its video is, and every
run finds the same. FFmpeg exits successfully after a damaged read, and such
a read can stop the video early too, so a shortfall with a damaged read
reported, or on a pass whose log or tap was not read to its end, is an
`index_process_failed` failure, which is retried and counted like any other.
The older code `index_video_shortfall` is not a verdict: builds before this
check recorded it for damaged reads too, so those rows stay retryable, and a
retry settles which it was. It is also kept when the source tap was refused
for something other than the source's own configuration.

It ends `source_video_damaged` when the pass read the whole source without a
read or demux error, an HEVC source tap included, and FFmpeg still reported
video NAL units it could not parse and left out. The bytes arrived and their
content is broken, so no complete index of that file can be built. A read or
demux error in the same pass makes it `index_process_failed` instead. The
file has to be replaced; a replaced file is a new revision and is analysed
again.

An `index_process_failed` of an HEVC source whose log shows that the storage
failed a read (`Input/output error`) runs again by itself, whatever FFmpeg's
exit status: the bytes may be fine. A sector that never reads costs each
identity up to the job's attempts before it ends `attempt_limit`. A Matroska
file that stops early gives the same text after `File ended prematurely`; that
one waits for a retry, as does any other damaged read.

A `media_probe` ends `probe_refused` only when FFprobe ran, exited with its
own refusal, and the reads behind it settled soundly. A probe killed by a
signal, or one that could not be executed (exit 126 or 127), or whose reads
did not settle, is a `probe_failed` retry.

An `audio_packet_prepare` ends `audio_packet_source_invalid` only when the
packet census read the whole track of an unchanged file without an error and
its packets cannot be proven. A job whose file, server or scanner is no longer
the one it names is stopped as `audio_packet_superseded`: it says nothing about
the file. Anything else, a cache or store error included, is an
`audio_packet_prepare_failed` retry.

A `dv_title_scan` ends `title_scan_refused` only when the scanner read the
whole selected video of an unchanged file without an error and refused its
content. A changed file or another scanner opens the title again.

An index job that newer work replaced is settled the same way, though it says
nothing about the file: `publication_superseded`, `pipeline_superseded`,
`source_superseded` and `source_deleted` on a `fragment_index_build` mean what
they mean on its request, so neither is counted. `source_changed` stays counted
and retryable, because a worker also reports it when only the file's metadata
moved, and then nothing queues the index again. Whatever its code, a failed
index build or `subtitle_extract` stops counting once the catalogue holds
another revision of its file. A failed `subtitle_extract` also stops counting
when a later request for the same revision succeeds, or fails and is counted
itself: a retry is a new request with a job of its own.

`scratch_space_exhausted` on a `subtitle_extract` is no verdict: the server's
cache disk budget or its disk had no room for the pass's working files. The
pass reserves the most its tracks may keep (a WebVTT sidecar 8 MiB, a PGS or
Matroska track 256 MiB, and 8 MiB for each packet list), not the largest file
a runaway output could leave. It is charged and retried on any server.

A verdict is a settled outcome. Its job is not a failure cause and is not in
the group's failed count, so it is not in Needs attention or *Failed, by
cause*; the single Retry answers `409`, **Retry all** and `analysis/reopen`
skip it, and its row offers no Retry. It stays in the job list among the
failed rows, marked `settled` and shown as Settled, and in the analysis
history: `unsupported` under its own disposition, a shortfall as expected.
The verdict is about one
revision of the file: a changed file is a new revision under a new key, and
discovery gives it new work. No step of a copy
coordinator ends `unsupported`, so that code on one is not a verdict and a
retry still releases it; its own verdict is `copy_keyframes_too_far`.

### Work that waits for another server

A job that waits for one server is blocked with the reason on its row, and
Needs attention shows one line per server with the count of jobs that wait
for it (`waiting_on_nodes` in the overview). The server marks each row it
counted (`waits_for_node`), and the page groups exactly those rows; every
other blocked job keeps its own line.

A hydration (`artifact_hydrate`) copies artwork from a node that holds it.
When a holder that is still a member of the cluster cannot be asked (the peer
directory does not offer it, or it gave no answer), the job is handed back as
`artwork_holder_unreachable` without charging an attempt, and the hand-back
leaves the holder's id in the job's checkpoint. From the first hand-back the
job is blocked as `holder_unreachable`, naming that holder. It is tried again
after 5 seconds, then 30 seconds, then 2 minutes, then every 10 minutes for
as long as the holder stays a member and cannot be asked: the step is the
number of hand-backs in a row for this reason, read from the job's attempts.
A holder that refuses the request for a reason of its own (any status but
not found: authentication, capacity, an error) has said nothing about the
artwork, and counts as one that gave no answer.

Only *not found* is a holder's answer that it does not have the artwork.
Holders that all answered so, or that have left the cluster, are charged as
`artwork_unavailable`, and so is copied output that is not valid artwork. A
store read or write that failed is charged as `store_unavailable`, and an
artwork cache that could not be written or read back as `cache_unavailable`.
A hydration that asked no holder, because a transfer permit, the request's
signature, the peer directory or the cluster roster was not to be had on
this node, is handed back uncharged as `artwork_copy_deferred` with the same
steps.

A holder that answers *not found* for artwork its own location row
advertises asks for that row's verification at once (`artifact_verify`, at
most once an hour for one generation of the row), as does a node whose own
row a hydration found false. Verification reads the bytes again; when they
are not the row's it retires the row and plans the repair: a copy from
another holder, else a rebuild by the original derivative. Hot copies are
made only for artwork a row advertises, so once the row is retired the
hydration is not made again. A hydration left with no other node that
advertises the artwork has nothing to copy: it is stopped with
`artwork_not_held` (the job ends cancelled), not failed. That end settles an
earlier failure to copy the same artwork, which leaves Needs attention; any
other cancelled run leaves the failure standing. A failed hydration whose
artwork no row advertises at all has no source to copy either, a retry of it
is refused, and it is not counted.

Only a file that is not there, or holds other bytes, is *not found*. A holder
that could not open or read its file (permissions, descriptors, disk I/O)
answers `503`, which leaves the asker waiting uncharged, and its verification
fails as `cache_unavailable` and runs again: the row stays.

A job whose payload names the node it runs on (its own copy of the media:
artifact verification and hydration, output and audio preparation, subtitle
work, index publication) cannot run anywhere else, and no other node is
offered for it. While that node is in maintenance, or is a learner that is
not serving, each such queued job waits for it and says why the node takes no
work. When the node is a serving learner that only does not run that kind of
job, the row says that and is not counted as waiting. *Show them* on the
line opens that server's queue in Work.

A text model operation (`subtitle_text_model_operation`) names the worker boot
it was made for. After a restart the operation of the boot that ended is
stopped with `worker_changed` (the job ends cancelled, and its row says the
server restarted). The restarted worker's self-install pass makes its own
operations again for the new boot. An Install or Verify an administrator
asked for is not made again by itself; it is run again from Settings.

A failed text model operation is settled with its cause, and the node log
has the underlying error once, with the job id. A download that failed
(`model_download_failed`), a model store that was held by another installer
or could not be used (`model_store_unavailable`) and a store read or write
that failed (`store_unavailable`) may pass on another attempt: each is
charged and tried again after 5 seconds, 30 seconds, 2 minutes, then every
10 minutes, until the job's attempt limit fails it. A bundle that does not
match its catalog size or checksum (`model_verification_failed`), an engine
that is missing or not qualified (`engine_unavailable`) or that stopped with
an error (`text_engine_failed`), a full disk (`insufficient_disk`) and a
failed self-test fail at once. A cause of no known family is still
`text_translation_failed`.

A newer operation for the same node and model is the later run of a failed
model operation (`subtitle_text_model_operation` and
`subtitle_model_operation`), whatever its key: the self-install pass keys
each operation by the worker boot and its count of failures. While the newer
one is queued or running the failure is shown as being retried; once it
succeeds the failure leaves Needs attention; if it fails, it is the one
failure that is counted. A newer one that was cancelled ran nothing and is
passed over, so it does not bring back a failure an earlier one fixed.

### Work that waits for a removed server

Once a server's removal is final, the voters' settle pass ends the queued work
that waited for it. A removal that is refused and rolled back touches nothing:
the pass reads the membership record, not the fence written when a removal
begins.

- A job that only that server could use (its prepared audio or video output, a
  copy of an artifact to it, a speech model on it) is cancelled with
  `node_removed`. A server that needs the same thing asks for its own.
- A job an administrator had only pinned there loses the pin and runs on any
  server.
- An offline download's placement is not a pin. Removal resolves it with the
  download itself ([OPERATIONS.md](../OPERATIONS.md)).

A failure that only that server could use, a job or an index or copy request,
is no longer counted, and its retry is refused, because running it again could
not help. This follows the fence, so it starts when the removal begins and ends
if the removal is rolled back; it changes no row.

### A title scan handed back as a continuation

A node's stale-FEL pass gives each stale title a `Requalify` turn, which
measures this node's verdict under the title's one `dv_title_scan` job: its
own reopen, or a queued job for no node in particular, which it borrows and
hands back. A viewer's playback turn runs only the same measurement and hands
the job back too. The job ends only when a maintenance turn runs its own work.

The hand-back says how the measurement ended:

| Code | The turn |
|---|---|
| `title_qualification_continuation` | stored its verdict, or found nothing due on this node, and no request for this node is left on the title |
| `fel_recipe_pending` | stored its verdict, or found nothing due, and still left a measurement owed here: another request for this node (for a viewer's turn, one of that viewer's recipes) is pending |
| `fel_measurement_busy` | found the render slot or the GPU taken; the request stays |
| `fel_measurement_over_budget` | needs more processor threads or GPU sessions than this node's settings allow, so not even an idle node could make it |
| `title_interrupted`, or the scheduler's reason (`title_playback_released` and the like) | was stopped by foreground work, a preempting play, shutdown or its viewer leaving, whether or not the request is still pending |
| `fel_qualification_failed` | ended in an error with nothing stored |
| `fel_qualification_unavailable` | was asked for a measurement this node does not make as things are: FEL re-encoding is off, or the title's scan found no full layer |

Both kinds of turn read the title's pending requests before they hand back.
The job is offered again one second after a continuation or an interruption,
and five seconds after the others, or while a measurement is owed. A viewer's request is claimed only while
this node would measure it: with FEL re-encoding off, or on a title scanned
without a full layer, the viewer's interest takes no turn. The request itself
stays (the setting may return; the stale-FEL pass retires those of a title
without a full layer), so `fel_qualification_unavailable` is seen only when
the setting or the scan changes between the claim and the measurement.

None of them is charged. Activity does not show a job as turned down for
`title_qualification_continuation`, however often one node repeats it: the
node did its part and the job is waiting for its own work. Nor does it for
`fel_measurement_busy`, `title_interrupted` or the scheduler's reasons: a slot that
was taken or a turn that was stopped says nothing about the node. The same node
handing a job back twice in a row under `fel_recipe_pending`,
`fel_measurement_over_budget`,
`fel_qualification_failed`, `fel_qualification_unavailable` or any other
deferral (`m7_retry_pending`) is
still shown as turned down.
