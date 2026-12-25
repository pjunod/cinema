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
a failed analysis request when its target node currently reports a different
index engine than the one it names and no reporting node runs that one, its
target node was removed from the cluster, its source revision is no longer in
the catalog, or it ended as `pipeline_superseded`, `source_superseded`,
`source_changed`, `source_deleted` or `unsupported`. A retry copies the request, so it would
only fail the same way. A failed copy-index coordinator (`coordination-contract`
pipeline) is skipped too when the copy index that readers are served (healthy,
published, its artifact recorded) was published at the very generation that
coordinator was for, for the same file revision, origin node, object version,
contract and video identity. A readable index of any other generation does not
settle it: the coordinator of a repair generation that failed before it could
quarantine a contradicted index stays in Needs attention, and Retry releases
it. The rows stay in the analysis history as expected, and
`plurx_analysis_queue_failed_by_code` still counts them, so that metric can
exceed Needs attention. An idle node running the named engine may take the
request, so any such node keeps the failure here. A target that is offline or
restarting keeps its failures here, whatever other nodes run, and so does a
request that names no target. While the worker inventory is unknown (no
successful read in the last 90 seconds) no engine is treated as retired, so the
count can rise until the next read.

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

A failed or refused copy step (`copy_quarantine_retry`, `copy_gap_fill_retry`,
`copy_publication_retry`, `copy_observation_refused`) is charged an attempt and
waits the analysis backoff before its next one: the base interval doubled per
attempt spent, with jitter, up to the cap (5 seconds and 5 minutes by default).
A source that was only busy (`copy_index_busy`) is not charged and waits the
base interval.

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
done. Two codes mean that. A `fragment_index_build` that ends `unsupported` is
the indexer's own refusal (the build cannot succeed for this source), and a
`media_probe` that ends `probe_refused` is FFprobe running to completion and
rejecting the file. Every other index or probe code names a budget, a
timeout, source I/O or the tool, which another run can change, so those stay
failures.

A verdict is a settled outcome. Its job is not a failure cause, so it is not
in Needs attention or *Failed, by cause*; the single Retry answers `409`,
**Retry all** and `analysis/reopen` skip it, and its row offers no Retry. It
stays in the job list among the failed rows, marked `settled` and shown as
Settled, and in the analysis history under its `unsupported` disposition. The
verdict is about one revision of the file: a changed file is a new revision
under a new key, and discovery gives it new work.

### Work that waits for another server

Three outcomes are a server waiting for another, not a failure of the work,
and none is charged an attempt or listed as a failure.

A hydration (`artifact_hydrate`) copies artwork from a node that holds it.
When a holder that is still a member of the cluster cannot be asked (the peer
directory does not offer it, or it gave no answer), the job is handed back as
`artwork_holder_unreachable` and tried again after 5 seconds, 30 seconds, 2
minutes, then every 10 minutes. It is not shown as blocked: the holder's own
outage is what needs attention. Holders that all answered without the bytes,
a holder that has left the cluster, a missing manifest and bad output are
still charged as `artwork_unavailable`.

A text model operation (`subtitle_text_model_operation`) names the worker boot
it was made for. After a restart the operation of the boot that ended is
stopped with `worker_changed` (the job ends cancelled), and the restarted
worker's self-install pass, or an administrator's Install or Verify, makes the
operation again for the new boot.

A job whose payload names the node it runs on (its own copy of the media:
artifact verification and hydration, output and audio preparation, subtitle
work, index publication) cannot run anywhere else. While that node is in
maintenance, or is a learner that is not serving, each such queued job says
that it waits for that server to serve again and why the server is not
serving, and no other node is offered. Needs attention shows them as one line
per server with their count (`waiting_on_nodes` in the overview); *Show them*
opens that server's queue in Work, where every row is listed.

A Dolby Vision requalify turn that borrows a queued title job and hands it
back (`title_qualification_continuation`) is still shown as turned down when
the same node does it twice in a row. A measurement that fails without storing
a verdict leaves the title stale, and the node borrows the same job again
after its six-hour retry, so the label is what shows that loop.
