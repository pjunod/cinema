# cluster/ — replication, membership, and recovery

The index of `docs/cluster/`: every document in this folder, the question it
answers, and its status. Routed from [the docs index](../README.md), which
defines the status words. Add a row here, in the same commit, when you add
a document to this folder.

Durable cluster work: [implementation](DURABLE-WORK-QUEUE-IMPLEMENTATION.md) ·
[build status](DURABLE-WORK-QUEUE-STATUS.md) — **built**; [Activity and subtitle-throughput follow-up](http://forge.lan:3000/noirr/plurx/pulls/588).

Phase 4 and everything under it: the clustering transition, the performance
and media-pool work built on top, and the diagnoses of specific replicated
failures.

| File | Answers | |
|---|---|---|
| [REPLICA-CONTENT-CHECK.md](REPLICA-CONTENT-CHECK.md) | How the cluster finds a node whose database holds different rows at zero apply lag: what is compared, when, at what cost, and what each warning means. | built |
| [CLUSTER-IDENTITY-PRESENTATION.md](CLUSTER-IDENTITY-PRESENTATION.md) | How a cluster presents one server to clients and the web UI, with nodes shown by a reversible switch; the behaviour per surface, what each slice built and what is not proven. | built |
| [CLUSTER-IDENTITY-OPERATIONS.md](CLUSTER-IDENTITY-OPERATIONS.md) | How to show a cluster as one server or as its nodes, what each client sees in each position, what the apps do when a node stops, how to give the web app one public address and recover from a wrong one, and what follows a rename. | built |
| [STANDALONE-SQLITE-PORT.md](STANDALONE-SQLITE-PORT.md) | How standalone becomes native SQLite with no Raft through a Local facade backend, and the slice and file-ownership plan. | built |
| [CLUSTER-TIMING-BOUNDED-FIXES.md](CLUSTER-TIMING-BOUNDED-FIXES.md) | How delayed activation consumes one lease and optional reconciliation cannot starve renewal. | built |
| [VOTER-TIMING-OBSERVATION-BUILD.md](VOTER-TIMING-OBSERVATION-BUILD.md) | Passive voter timing instrumentation, bounded collection and limits. | open |
| [C4-PREVOTE-BUILD.md](C4-PREVOTE-BUILD.md) | C4 remedy from measured voter stalls: OpenRaft pre-vote, so a stalled voter cannot depose a healthy leader; negotiated per Raft stream. | open |
| [CLUSTER-CATALOGUE-SNAPSHOT-BUILD.md](CLUSTER-CATALOGUE-SNAPSHOT-BUILD.md) | How complete source-bound peer catalogue descriptions are reused without caching execution authority. | built |
| [CLUSTER-WATCH-BUILD.md](CLUSTER-WATCH-BUILD.md) | General table-change watch contract and consumer migration. | built |
| [OPENRAFT-010-EVALUATION.md](OPENRAFT-010-EVALUATION.md) | Which native 0.10 mechanisms can replace fork patches 4, 6 and 28, and what exact 0.9.25 source proves about starved voters. | open |
| [CLUSTER-TIMING-BUILD.md](CLUSTER-TIMING-BUILD.md) | How one shared timing table preserves current budgets and tracks their unresolved relationships and OpenRaft evaluation. | built |
| [PEER-PROOFS-AND-HYDRATION-BUILD.md](PEER-PROOFS-AND-HYDRATION-BUILD.md) | How bounded artifact races and source-bound authentication proofs complete B5/B3a. | built |
| [CLUSTER-FACADE-BOUNDARY-DECISION.md](CLUSTER-FACADE-BOUNDARY-DECISION.md) | How core-private mechanisms cross into one daemon facade without fake privacy. | built |
| [CLUSTER-FACADE-SLICE-7-BUILD.md](CLUSTER-FACADE-SLICE-7-BUILD.md) | The serialized final ownership migrations and evidence required for honest zero. | built |
| [CLUSTER-FACADE-SLICE-6-BUILD.md](CLUSTER-FACADE-SLICE-6-BUILD.md) | How sharing, Source and receiver custody retain fresh typed witnesses through the facade. | built |
| [CLUSTER-FACADE-SLICE-5-BUILD.md](CLUSTER-FACADE-SLICE-5-BUILD.md) | How typed peer-call ownership and stamped owner lookup replace raw transports and the Live TV TTL. | built |
| [ROSTER-APPLIED-MARK-BUILD.md](ROSTER-APPLIED-MARK-BUILD.md) | How bounded table revisions make directory cache invalidation selective. | built |
| [CLIENT-INGRESS-ORIGINS.md](CLIENT-INGRESS-ORIGINS.md) | Which nodes and origins apps are given for failover, how `cluster.client_url` and the generated certificate fit, and the upgrade order. | built |
| [LEARNER-DISCOVERY-BUILD.md](LEARNER-DISCOVERY-BUILD.md) | How Bonjour, GDM and the host companion hide learners and observe promotion without restart. | built |
| [SHARING-AUTHORITY-A6-BUILD.md](SHARING-AUTHORITY-A6-BUILD.md) | How shared-library monitors stop proving their own authority: classified observations, one outage policy through `SessionGrace`, a cached advisory member floor, then change-driven re-observation (audit A6). | built |
| [ASYNC-STORE-REFINEMENT-STATUS.md](ASYNC-STORE-REFINEMENT-STATUS.md) | Why the exhaustive async driver/Store refinement proof is parked, the state it reached, where the work is preserved and what restarting it needs. | open |
| [RUST-ADMISSION-REFINEMENT-STATUS.md](RUST-ADMISSION-REFINEMENT-STATUS.md) | Production admission/start refinement pilot: scope, ownership, verifier feasibility, proof obligations and current delivery state. | built |
| [WORKER-REFINEMENT-STATUS.md](WORKER-REFINEMENT-STATUS.md) | Built source correspondence and two full workers; PR receipt tracks qualification, ownership and landing. | built |
| [OPERATION-PROGRESS-IMPLEMENTATION.md](OPERATION-PROGRESS-IMPLEMENTATION.md) | Source wait-map, repeated-operation model, acceptance and delivery plan. | built |
| [OPERATION-PROGRESS-STATUS.md](OPERATION-PROGRESS-STATUS.md) | Qualified progress scope, evidence, review and live PR delivery link. | built |
| [FORMAL-VERIFICATION-PILOT-PROPOSAL.md](FORMAL-VERIFICATION-PILOT-PROPOSAL.md) | The bounded TLA+/TLC pilot contract, source anchors, verification limits, milestones and acceptance bar. | done |
| [FORMAL-VERIFICATION-PILOT-REVIEW.md](FORMAL-VERIFICATION-PILOT-REVIEW.md) | Fable's design and final implementation findings, scope limits, and coordinator dispositions. | done |
| [FORMAL-VERIFICATION-PILOT-STATUS.md](FORMAL-VERIFICATION-PILOT-STATUS.md) | Qualified finite results, runtime evidence, costs, limits, owner and delivery link. | done |
| [RAFT-FAULT-TESTING-IMPLEMENTATION.md](RAFT-FAULT-TESTING-IMPLEMENTATION.md) | The bounded proposal and build contract for three repeatable Raft fault scenarios, generated WAL regressions, and replay evidence, preserving the current CI/CD process and adding no product gates. | open |
| [RAFT-FAULT-TESTING-REVIEW.md](RAFT-FAULT-TESTING-REVIEW.md) | Independent adversarial findings on the fault-testing proposal and the author's amendments for protocol timing, partition evidence, complete data comparison, and child cleanup. | done |
| [STATUS-HISTORY.md](STATUS-HISTORY.md) | Status history: the `STATUS.md` sections for this folder's efforts, moved verbatim on 2026-09-24 and dated by when each was first recorded; `STATUS.md` keeps a one-line row per section pointing here. | done |
| [CLUSTER-WORK-CAPACITY-IMPLEMENTATION.md](CLUSTER-WORK-CAPACITY-IMPLEMENTATION.md) | Activity tabs, exact worker/job visibility, and reviewed throughput improvements with playback and storage constraints. | open |
| [CLOCK-SKEW-GUARD-DESIGN.md](CLOCK-SKEW-GUARD-DESIGN.md) | Accepted K-06 design and original review/gate receipt; runtime remains open through separately owned measurement and enforcement handoffs. | open |
| [CLOCK-SKEW-MEASUREMENT-IMPLEMENTATION.md](CLOCK-SKEW-MEASUREMENT-IMPLEMENTATION.md) | K-06 measurement release, on `main` since 2026-10-04 (#793): exact signed timing, continuity/filter/roster facts and identified observations; the identified fleet receipt is still owed. | open |
| [CLOCK-MEASUREMENT-OWNED-LAB.md](CLOCK-MEASUREMENT-OWNED-LAB.md) | Prepared owned four-host launcher, bounded idle/network-load collector, source-only artifact boundary and exact-ID cleanup; no build, launch or physical acceptance claimed. | open |
| [CLOCK-SKEW-ENFORCEMENT-IMPLEMENTATION.md](CLOCK-SKEW-ENFORCEMENT-IMPLEMENTATION.md) | K-06 enforcement release, on `main` since 2026-10-04 (#793) behind a Settings → Cluster switch (default off; in Developer until 2026-10-10) the design does not allow: authority boundaries, safe target removal, readiness and controlled acceptance; measurement evidence still owed. | open |
| [STORE-CONTRACT-COVERAGE-AND-PLACEHOLDER-VALIDATION.md](STORE-CONTRACT-COVERAGE-AND-PLACEHOLDER-VALIDATION.md) | Implementation plan from the 2026-09-20 architecture review: why ten store modules never run the three-voter lane, and what a `?N` validator plus a discarded-result audit would catch. | done |
| [HIQLITE-FORK-AND-DEPENDENCY-CLEANUP.md](HIQLITE-FORK-AND-DEPENDENCY-CLEANUP.md) | Hiqlite fork ownership/dependency plan and current upstream inventory: sixteen generic rows, two accepted mechanisms and fourteen pending dispositions; embedding-pool fleet acceptance remains separate. | open |
| [CLUSTER-BACKUP-AND-RESTORE.md](CLUSTER-BACKUP-AND-RESTORE.md) | Implementation plan from the 2026-09-20 architecture review: a portable, verifiable backup of an activated cluster and a restore procedure that resets identity and fences the old cluster, with RPO/RTO measured and drills for one-node and majority loss. | open |
| [RAFT-SNAPSHOT-CADENCE-AND-CONSISTENT-CUT.md](RAFT-SNAPSHOT-CADENCE-AND-CONSISTENT-CUT.md) | Accepted default-preserving snapshot path and October 7 real production-data build/publication receipt; future cadence tuning and restore/release qualification stay separate. | done |
| [REPLICATED-WRITE-RATE-HYGIENE.md](REPLICATED-WRITE-RATE-HYGIENE.md) | Implementation plan from the 2026-09-20 architecture review: stopping the watched-outbox's unconditional 1 Hz raft write on every voter and the takeover loop's idle consistent reads while keeping the atomic replicated claim. | open |
| [REPLICATED-WRITE-RATE-HYGIENE-M0.md](REPLICATED-WRITE-RATE-HYGIENE-M0.md) | K-03 M0 readout: the idle fleet's replicated proposals, authority reads and snapshot builds per voter over the one 12-hour-qualifying window, and which writers dominate the replicated log. | done |
| [REPLICATED-WRITE-RATE-HYGIENE-II.md](REPLICATED-WRITE-RATE-HYGIENE-II.md) | K-10 plan: classification/offline loops, local hints and bounded forced checks; October 13 replaces the twelve-hour requirement with deployment-aware bounded qualification, without a fleet freeze. | open |
| [BOUNDED-REPLICA-READS-ROLLOUT.md](BOUNDED-REPLICA-READS-ROLLOUT.md) | Implementation plan from the 2026-09-20 architecture review: flipping `bounded_replica_reads` as a consistency-policy change with per-route coverage, fewer consistent reads per request, and no ordinary-auth cache. | open |
| [SQLITE-READ-PATH-AND-QUERY-PLANS.md](SQLITE-READ-PATH-AND-QUERY-PLANS.md) | Implementation plan from the 2026-09-20 architecture review: moving genuinely read-only store methods off the writer mutex, splitting `user_for_token`, `EXPLAIN QUERY PLAN`-justified indexes, keyset pagination, and the corrected search predicate. | open |
| [CLUSTERING-PLAN.md](CLUSTERING-PLAN.md) | From one plurxd node to Phase 4, milestone by milestone. | open |
| [CLUSTERING-PLAN-REVIEW.md](CLUSTERING-PLAN-REVIEW.md) | The right first slice, on top of eight contracts that did not hold. | done |
| [PHASE3-SPIKE.md](PHASE3-SPIKE.md) | The decision gate: two HA risks spiked, one answer. | done |
| [CLUSTER-PERFORMANCE-PLAN.md](CLUSTER-PERFORMANCE-PLAN.md) | Turning replicated correctness into useful capacity. | open |
| [CLUSTER-MEDIA-POOL-PLAN.md](CLUSTER-MEDIA-POOL-PLAN.md) | Making every node improve playback rather than just hold state. | built |
| [CLUSTER-PANEL-FOLLOWUPS.md](CLUSTER-PANEL-FOLLOWUPS.md) | Live status, a real module seam, one credential surface. | open |
| [CLUSTER-FEATURE-VISIBILITY.md](CLUSTER-FEATURE-VISIBILITY.md) | Which cluster features exist, whether each works on each node, and why not. | in progress |
| [CLUSTER_TRANSPORT_RECOVERY_IMPLEMENTATION.md](CLUSTER_TRANSPORT_RECOVERY_IMPLEMENTATION.md) | Fixing buffered writes and bounding recovery end to end. | open |
| [CLUSTER_TRANSPORT_RECOVERY_STATUS.md](CLUSTER_TRANSPORT_RECOVERY_STATUS.md) | Live implementation status of that effort. | open |
| [CLUSTER-TRANSPORT-RECOVERY-POST-MERGE-HANDOFF.md](CLUSTER-TRANSPORT-RECOVERY-POST-MERGE-HANDOFF.md) | Finishing qualification and rollout after the merge. | open |
| [TRANSPORT-RECOVERY-CI-STATUS.md](TRANSPORT-RECOVERY-CI-STATUS.md) | Which independent-role CI milestone is built, reviewed, and proved. | open |
| [TRANSPORT-RECOVERY-CI-IMPLEMENTATION-HANDOFF.md](TRANSPORT-RECOVERY-CI-IMPLEMENTATION-HANDOFF.md) | Build order for independent voter and learner execution, durable diagnostics, phase timings, and separately reported CI roles. | open |
| [TRANSPORT-RECOVERY-RESOURCE-BASELINE.md](TRANSPORT-RECOVERY-RESOURCE-BASELINE.md) | Why that lane never passed under the per-cycle ceiling: the measurement. | done |
| [TRANSPORT-RECOVERY-RESOURCE-CONTRACT-DECISION.md](TRANSPORT-RECOVERY-RESOURCE-CONTRACT-DECISION.md) | The campaign-floor contract that replaced it, and the two options not taken. | built |
| [CLUSTER_PAGE_LATENCY_REVIEW.md](CLUSTER_PAGE_LATENCY_REVIEW.md) | Evidence for why Home, Activity and Settings were slow in a cluster. | done |
| [CLUSTER_PAGE_LATENCY_FIX_PLAN.md](CLUSTER_PAGE_LATENCY_FIX_PLAN.md) · [review](CLUSTER_PAGE_LATENCY_FIX_PLAN_REVIEW.md) | Restore quorum truth, then unblock first paint. | built |
| [WAL_GENERATION_REPAIR_PLAN.md](WAL_GENERATION_REPAIR_PLAN.md) · [review](WAL_GENERATION_REPAIR_PLAN_REVIEW.md) | Making snapshot compaction invalidate every stale reader cache. | built |
| [MEMBERSHIP-CREDENTIAL-SPLIT-PLAN.md](MEMBERSHIP-CREDENTIAL-SPLIT-PLAN.md) | Making admission an authorization decision. | open |
| [LAB3_SNAPSHOT_CATCHUP_DIAGNOSIS.md](LAB3_SNAPSHOT_CATCHUP_DIAGNOSIS.md) | Why a live learner waited fifteen idle minutes. | open |
| [ACTIVITY_PEER_READ_FIX_PLAN.md](ACTIVITY_PEER_READ_FIX_PLAN.md) | Coalescing peer-read bursts and reporting failures truthfully. | built |
| [RAFT-READ-CONFIRM-DIAL-RCA-2026-11-14.md](RAFT-READ-CONFIRM-DIAL-RCA-2026-11-14.md) | Why leader read-confirm RPCs timed out at 800 ms (a fresh TCP dial per linearizable read, one lost SYN outlasting the budget), the evidence, Hiqlite patch 28, and the physical-loss items still open. | built |
| [CLUSTER-LAYER-AUDIT-2026-11-14.md](CLUSTER-LAYER-AUDIT-2026-11-14.md) | Whether there is a cluster layer, who goes around it, what the quorum costs on the fleet (measured 2026-11-14), and the ordered action items: a single cluster facade, applied-replica reads by default, one change feed, one peer call path. | open |
| [CLUSTER-FACADE-BUILD.md](CLUSTER-FACADE-BUILD.md) | Build contract for audit items B1 and B2: the `state.cluster` facade, the census and ratchet that keep feature code off raw membership, replication and serving handles, and the cached peer directory; delivery evidence is tracked in promotion #1811. | built |
| [CLUSTER-FACADE-SLICE-2-BUILD.md](CLUSTER-FACADE-SLICE-2-BUILD.md) | Execution plan and delivery ledger for media artifact rosters and Live TV HTTP authority through the shared facade, with existing grace and restart-admission semantics preserved. | built |
| [CLUSTER-FACADE-SLICE-3-BUILD.md](CLUSTER-FACADE-SLICE-3-BUILD.md) | Execution plan and delivery ledger for role, admission, artwork and hostname answers through the facade, preserving fresh voter confirmation and existing peer rules. | built |
| [CLUSTER-FACADE-SLICE-4-BUILD.md](CLUSTER-FACADE-SLICE-4-BUILD.md) | Execution plan for typed operations, exact outage ownership, clock proofs and claim-bound revocation rosters; preserving the landed C7 behavior. | built |
| [CLAIM-LOCAL-VERDICT-BUILD.md](CLAIM-LOCAL-VERDICT-BUILD.md) | Build plan for audit item A1: a node proposes a job claim only when its own replica says the claim statement would accept it — shared predicates, a local verdict before the quorum pre-read, and counters that name why a claim was skipped. | open |
| [LEADER-SHUTDOWN-HANDOFF-BUILD.md](LEADER-SHUTDOWN-HANDOFF-BUILD.md) | How a stopping leader moves leadership to a caught-up voter before its drain (audit C2): the one bounded handoff, Hiqlite patches for disabling its own elections and gating proposals, a real transfer (proposal hold, matched successor) inside `handoff_leadership`, the call site in the signal path, and before/after numbers. | built |
| [FAILED-VOTER-START-DECISION.md](FAILED-VOTER-START-DECISION.md) | Why a voter whose startup fails exits and restarts instead of staying up to vote, what that leaves open, and what would change it. | decided |
| [DOCKER-REPLACEMENT-CHECK.md](DOCKER-REPLACEMENT-CHECK.md) | Why `make docker-up` refuses to replace a voter while another is not ready, how to override it, what it does not cover, and how the answer stays true until the new process is ready. | built |
| [UNSTORABLE-ENTRIES.md](UNSTORABLE-ENTRIES.md) | What to do when a node holds a committed entry because its disk is full, or rebuilds a damaged database. | built |
| [DEAD-RAFT-CORE-EXIT-BUILD.md](DEAD-RAFT-CORE-EXIT-BUILD.md) | Why a node whose database Raft core died on a full disk served fenced for hours, and the fix (audit C7): exit non-zero on the core's own fatal state, never start a build that cannot fit, and leave no snapshot temporaries. | built |
| [PLAYBACK-QUORUM-GAPS-RCA.md](PLAYBACK-QUORUM-GAPS-RCA.md) | Why playback died on brief quorum gaps (serving-fence lapses, fail-fast 503s, a leader-bound cache read, a dead producer polled for 55 s, an uncapped build on a voter), and the milestone plan that fixes each cause. | open |
| [LIVE-TV-QUORUM-HOLD.md](LIVE-TV-QUORUM-HOLD.md) | What a Live TV request does while its node has lost quorum: it waits, serving nothing, for as long as the session itself is kept, on the ingress and on the owner. Also how a relayed VOD read is authorized around the same wait. | built |
| [SERVING-LEASE-BUILD-PROFILE.md](SERVING-LEASE-BUILD-PROFILE.md) | Why lab daemons lost serving authority every few seconds with no partition (`-O0` storage-engine applies delaying the quorum-watermark sample), why authority is judged on release builds, and the deferred confirm-before-apply slice. | decided |
| [DVR-ACTIVITY-ZERO-GENERATION-STATUS.md](DVR-ACTIVITY-ZERO-GENERATION-STATUS.md) | Why remote Activity rejected a healthy recorder's initial serving epoch, and the repair's review and promotion state. | open |
| [IDLE-QUORUM-POLLERS-BUILD.md](IDLE-QUORUM-POLLERS-BUILD.md) | Build plan for audit item A4: background loops read settings from the applied view and check a local hint before asking the leader whether there is work, so an idle tick costs no settings or idle-inventory quorum read. | built |
