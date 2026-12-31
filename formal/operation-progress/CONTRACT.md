# Operation progress — what the finite model can establish

**Status:** all nine configurations qualified at the original reviewed
source. The adaptive/current-main integration requires fresh source mapping
and promotion checks. See the status page for delivery and gate results.

Companion to [README.md](README.md) (commands and configuration registry)
and [WAIT-MAP.md](WAIT-MAP.md) (source waits and external boundaries).
This contract defines the meaning of `OperationProgress.tla`; it does not
extend the original [safety contract](../durable-jobs/CONTRACT.md).

## HDR integration with item pins — 2026-11-18

Main `1d350d82` introduces item pins and the reviewed claim/predicate
closure. Every incoming item pin and dependency is retained. The mapped
custody activation and TranscodeManager producer items remain byte-identical;
the HDR changes in those files lie outside those pinned items. No item hash
is refreshed. The dated whole-file review below remains historical context.
Models, configurations and prior qualification identities are unchanged;
this source review does not claim new TLC or runtime execution.

## HDR playback ownership — scoped source review on 2026-11-17

Codex compared PR #1727 at `19266fde08e2` with main `e59cd50c69b1`.
An independent Sol source review checked the changed ordering and model
boundaries. This correspondence review records no new runtime execution,
TLC qualification or refinement theorem.

The mapped custody activation body is byte-identical. The surrounding
production change splits policy enqueue from acknowledgement: the observer
publication mutex covers enqueue, while the asynchronous reply is awaited
outside it. Successful acknowledgement still precedes releasing held reads,
notifying readers and publishing rolling state; send/reply failures propagate.
A queued operation may outlive a dropped waiter, which cannot by itself resume
reads or establish rolling state without the successful reply path.

`AdmissionUntilJoined` and `AttemptCleanup` retain owned admission through
work join. The custody activation/cleanup dependency remains outside the
finite model, as recorded in [WAIT-MAP.md](WAIT-MAP.md). Observer publication
revocation, identity/epoch checks and enqueue-versus-retirement ordering are
runtime obligations; revocation is not a physical-stop proof. Actual
SourceInput/read/child/writer joins must retain custody through settlement.
The existing PR #1727 lifetime regressions exercise those runtime boundaries;
their definitions do not establish their execution or model qualification.

Only this reviewed whole-file custody fingerprint and its correspondence
record change here. Model, configuration, property, fairness and historical
receipt bytes remain unchanged. This review adds no observer-liveness,
byte-service, scheduling-fairness or physical-stop guarantee to the model.

## Current-main item pin reconciliation — 2026-11-18

PR1676 head `804633cb4` is integrated with main `965900224` without changing
incoming Rust, SQL, model, configuration or toolchain bytes. Main moved
claim execution into `claim_attempt` and `local_claim_verdict`, and split
`CLAIM_SQL` into predicate macros. The former state-predicate anchor now
selects `macro_rules! claim_state`; keeping only that item would lose the
rest of the formerly pinned claim statement. Eleven additional dependency
rows pin the statement/verdict constants, moved helpers and extracted
predicate macros. The existing mutation checks exercise every moved item.

The selected library candidate listing retains `admissible_only: false`.
The daemon records the incoming Skipped/Settled/Proposed classification;
claim acknowledgement and deadline resolution retain their existing wait
and authority boundaries. The finite models do not establish local-replica
application liveness or qualify the new title/artifact admission paths.
Only the nine drifted item pins across the three packages are refreshed.
Source correspondence is separate from affected formal smokes and full
Main promotion qualification; historical receipts retain their identities.

## Source-budget recipe requests — source review on 2026-11-09

Compared with main `8ab61a779`, the shared queue adds only the
`request_dv_fel_variant` trait method and its title-store delegation. The
conformance parent adds that method to its inventory. Current source custody,
claim, renewal, settlement, publication and authority bodies remain unchanged.
The title store reopens its demand outbox for source-bound recipe requests,
reuses queued work, and retains bounded peer receipts. These title-specific
operations remain outside the modeled library publication path. The new
runtime regression exercises them separately; defining it is not execution
or formal qualification evidence.

Only live whole-file fingerprints for the changed sources are refreshed.
Current mappings, unique anchors, model/configuration bytes and historical
qualification identities are preserved. This source review adds no fairness
premise, model transition, TLC execution or refinement claim.

## Queue observation source review on 2026-11-07

Compared with `4ddbf1229`, the shared queue adds read-only counts of recent
worker attempts and waiting manual requests. The SQLite and Hiqlite metrics
queries count expired source custody, and the daemon caches that count for
Activity and its sampler warning. These reads have no effect on claim,
renewal, physical settlement, or any modeled transition. The focused queue
regressions cover the observable rates and warnings.

## Composed main/effort source correspondence — 2026-10-28

The resolved merge combines maintenance `96ab7f0e82de` and main
`66a33d723096`. The exact resolved source bytes are recorded in `mapping.json`;
this source-only review does not qualify the new merge or transfer either
parent's execution receipts. Earlier review and model qualification identities
below remain historical.

Main's caption-kind demand predicates, managed-v2 active resource view, exact
predecessor/transaction guards and strict rewind fixtures are retained. The
selected library kinds keep their source-domain/provider requirements. Caption
work can compete for existing resources; caption fairness and online schema
upgrade correctness remain outside these finite models. The progressive speech
path retains the effort's original restart admission through its capacity wait
and the admitted work; this adds no native-close or resource-refund witness.

The effort's `finish_original_controller` anchor, retained heartbeat/token mutex
and acknowledged/resolved retirement abstraction remain authoritative. The old
move-consuming `finish(mut self)` anchor is not restored. Failed joins,
ambiguous retirement, last-alias release, native closure and the separate title
requalification read/bind TOCTOU keep their recorded limits. Queue renewal and
resource-currentness SQL are byte-identical to both parents; the selected
fragment admission remains try-only. Conformance registration is unchanged. The
formal-publication module is identical to maintenance; its sole difference
from main relocates an Arc import into the replicated test module.

Six distinct mapped files require new whole-file pins: the shared queue,
replicated store, SQLite store, conformance parent, daemon state and transcode
manager constructor. Every mapped anchor remains unique. Both parents' source
reviews and exclusions, including main's subtitle/managed-v2 authority and the
effort's title/Linux-cfg review, are preserved. Models, configurations, bounds,
fairness premises, properties, action/check/test inventories and validators do
not change. No tests, compilers or models ran for this correspondence review;
no new acceptance or qualification is claimed.

## Artifact-only text translation — scoped source review on 2026-10-28

Managed v3 / SQLite v121 exempts only the new closed
`subtitle_text_translate_artifact` job kind. Its worker reads pinned, bounded,
materialized VTT bytes, verifies the original input SHA, and retains source,
model, configuration, administrative and publication authority checks. A miss
fails explicitly; Retry reacquires input before enqueue. Legacy
`subtitle_text_translate` remains source-fenced because old workers can extract
media. Old candidate-kind filters cannot dispatch the new kind; queued and
running legacy jobs are not rewritten. The upgrade requires exact v2 DDL and
marker, commits atomically, and preserves existing owners and reservations.

The selected `library_scan` / `metadata_refresh` source-domain and provider
rows, claim identity, renewal, binding, publication and settlement remain
unchanged, as do the two-reader and one-speculative-reader limits. The v3 view
and upgrade guards are mapped correspondence inputs. Caption inference,
rolling upgrades and input acquisition remain outside this finite model;
model/configuration/property/bound/toolchain bytes are unchanged. This source
review supplies no new runtime, formal-execution or qualification evidence.

## Subtitle resource admission — scoped refresh on 2026-10-28

Codex reviewed `c3d764a01` against `f2120bd9a`. Five mapped whole-file pins
change: the shared queue adds exact demand-bound caption admission, the
replicated store installs a guarded managed-resource v2 view, and the transcode
manager adds a bounded cooperative wait used only by demanded progressive
captions. The selected `admit_fragment` path remains try-only. Library worker
admission, claim, domain/token/publication lock order, completion, settlement,
heartbeat retirement and physical-admission lifetime are unchanged.

The v2 view is now a mapped input because it supplies current source-reader
requirements. `library_scan` and `metadata_refresh` keep their source-domain
and provider rows. Artifact-only text model setup loses its media-reader row;
qualified caption demand can use the existing reserved live slot without
changing the two-reader/one-speculative-reader limits. Competing caption work
can cause selected background work to yield; this package does not establish
per-job source scheduling fairness or caption progress. Its stable-demand and
external-return premises remain explicit.

Every existing mapped anchor remains unique and unchanged. Model, configuration,
fairness, property, bound and toolchain bytes are unchanged; no model delta is
needed for these out-of-scope caption paths. Online schema upgrades, caption
admission and playback require their own runtime evidence. This source mapping
review does not renew historical qualification or claim fresh TLC execution.

## Useful completion and cleanup are separate observations

`request = "done"` means a durable, non-pending library request result
(completed or failed) and its waiter's terminal update were applied atomically.
The model's `StoreApply` performs both updates. `ResultAtomicity` and
`NoFictitiousRelease` are model-consistency guards that hold by construction:
they pin the chosen update and lock-ownership shapes, not the correctness of
SQL atomicity or Rust lock handling. Source evidence belongs to the wait map
and mapped excerpts separately. Item insertion is an intermediate milestone.
A successful `process_library_requests` turn settles `Yield(now)` and requeues
the job; it does not put the job in a terminal successful state.

`Cleanup` means the selected worker holds no physical admission, domain
lease or local queue claim. Its durable queue row can still be running after
a lost/non-applied settlement. That row becomes eligible only after expiry.
Admission stays held until the blocking walker returns, work joins, domain
heartbeat drains and release returns, queue heartbeat drains and the local
claim retires. Cancellation can reach cleanup with a pending request. The
cancellation witness enables `Cancel` only during scanning; it does not cover
interruptions at every source await or a general shutdown path.

| Formula | Exact meaning | Configurations |
|---|---|---|
| `UsefulProgress` | If the execution never cancels and never exhausts retry budget, pending selected request eventually has a durable result | `progress.cfg` |
| `AttemptProgress` | Running selected queue row eventually becomes queued, including expiry after a non-applied settlement | Both positives; lost-settlement control |
| `AttemptCleanup` | Every state holding admission eventually reaches `Cleanup` | Both positives; other three controls |
| `AdmissionUntilJoined` | A busy blocking walker still has physical admission | Positives and witnesses |
| `NoFictitiousRelease` | A publication writer remains owned by the explicit domain-renewal task until its caller return | Positives and witnesses |
| `NoSuccessWitness` | Negated target: durable result, terminal waiter, completed cleanup | Success witness |
| `NoReconcileWitness` | Negated target: durable result, lost acknowledgement, authoritative non-pending reread, cleanup | Reconcile witness |
| `NoCancelCleanupWitness` | Negated target: selected cancellation, cleanup and still-pending durable request | Cancellation witness |

With fault budget 1 and retry limit 2, the normal positive cannot exhaust
its retry budget: each failing selected attempt consumes a fault. Exhaustion
has its own state and does not alter request/waiter state. The conditional
formula never equates exhaustion with durable completion. The contention
positive deliberately checks cleanup/retirement only: a competitor can
reacquire the domain indefinitely, and no source queue-order guarantee
justifies per-job starvation freedom. `TypeOK` bounds retries only for the
registered fault budgets 0/1 and retry limit 2. Larger fault budgets are
unsupported: retry increments are not capped, so widening the constants
requires review and an explicit retry bound/capping decision.

## Dependencies are scheduled individually

```text
probe -> admission -> claim -> domain -> token mutex -> publication read
                                                 |          |
                                                 |          v
                                                 |      bind backend
                                                 v
scan join -> item write -> completion -> result+waiter -> Yield(now)
                                                          |
                                                          v
drop admission <- retire token <- queue heartbeat join <- domain release
                                                           ^
                                                           |
                                               domain heartbeat join
                                               publication write
                                               backend caller return
```

The actual code takes token mutex before publication read for bind/complete.
The domain renewal holds publication write across its backend await and never
takes that token mutex. Queue renewal holds the token mutex across authority
and backend waits. Intent queues `tq` and `pq` contain at most one selected
worker intent and one heartbeat intent each. Grants inspect the queue head
and holder; neither acquisition nor release is fused with backend application.

Tokio 1.53.1 documents FIFO for
[`Mutex`](https://docs.rs/tokio/1.53.1/tokio/sync/struct.Mutex.html)
and a FIFO, write-preferring
[`RwLock`](https://docs.rs/tokio/1.53.1/tokio/sync/struct.RwLock.html).
The lockfile is a mapped source. The model never cancels an acquisition and
then preserves its old queue place. One selected reader and one writer make
exclusive ownership equivalent to the selected read/write conflict: concurrent
reader/reader behavior and other lock users are outside the model.

`Fair` lists weak fairness for each independently scheduled action. It never
asserts unconditional fair lock release, an eventually-free lock, whole-worker
execution or successful completion. Caller return must first have the
backend reply state; backend reply must first have application. A heartbeat
cannot release publication write before its own return. The lock-cycle
mutation adds the missing reverse wait, and fairness cannot rescue it.

| Boundary | Classification and premise |
|---|---|
| `ProbeReturn`, `WalkReturn` | **PRM-fs:** each selected filesystem step eventually returns; blocking filesystem syscalls have no local finite bound |
| `Admission` | **PRM-admission:** the selected capable worker has suitable physical capacity; production admission is try-only, not a waiting reservation. Scope: the `library-work-v1` path. A targeted library job's probe-only admission does not instantiate this premise, and `StoreApply` has no claim-refused outcome, so the model says nothing about the progress of a targeted request; it is not proved |
| `AuthorityReturn`, `QueueAuthorityReturn` | **PRM-authority:** selected authority checks return; local metrics are examined, remote client construction is an external boundary |
| `StoreApply`, `StoreReply`, domain/queue backend steps | **PRM-backend:** after finite modeled faults, quorum, transport, rate limiting, forwarding and store scheduling permit normal calls to apply and return |
| Caller timeout | **Code fact for selected Hiqlite caller:** TimedClient wraps the whole transaction future with a 3-second deadline; acquiring the publication lock can precede that window |
| FIFO grants | **Code fact plus fair runtime scheduling:** pinned Tokio lock discipline prevents later heartbeat intents from barging past an existing selected intent |
| `ScanFinish`, individual send/return/join/retire/drop actions | **PRM-runtime:** enabled independently scheduled task steps eventually run |
| `Tick`, `QueueExpiry`, `DomainExpiry` | **PRM-time:** eligible backoff/expiry barriers are eventually observed; no clock precision, skew bound or bounded scheduling delay is inferred |
| Peer backend return and release application | **PRM-peer:** this finite selected competitor's external work and backend return; release is downstream of those actions, never unconditional fairness on a held lock |

Finite faults are nondeterministic and need not happen. Each modeled failure
consumes `s.faults`; therefore infinitely many faults are excluded without
requiring a fault to occur. Normal heartbeats, retry/reacquire, peer cycles
and ticks are not budgeted and can repeat forever. Stable demand, valid
selected payload, a capable surviving worker, no configuration removal,
and enough retry budget belong to the positive environment premise.

## Caller timeout does not roll back a replicated mutation

The selected worker has one ordinary backend slot and one detached completion
slot. Dispatch, application, reply and caller observation are separate.
`CompleteTimeout` releases caller-held locks and moves the lower request into
the detached slot. `DetachedApply` may still atomically publish request result
and terminal waiter afterward. It is permitted, not fair: a timed-out lower
request may never commit. Cleanup never waits for that detached slot.
`DrainDetached` only retires a slot whose lower application has already been
observed. This distinction avoids deriving lower-write cancellation from
the caller's deadline.

The model narrows one source behavior: `Current` includes local `~revoked`,
so local revocation immediately prevents modeled backend completion. The
source backend sees durable queue/domain rows, not that local flag; a detached
completion may still commit after local revoke and before durable release.
Those earlier-result traces are omitted. The durable stale-attempt guard is
represented separately by clearing `detachedCurrent` on release or fresh claim
application. Neither this guard nor the local simplification proves full
source refinement.

The authoritative reread can observe non-pending and set `reconciled`, or
observe pending and fail the attempt before a later retry. Reconciliation is
about the worker learning the outcome and cleaning up; durable usefulness
already occurred at the commit. Removing reconciliation would not undo it.
The lost-ack witness requires the non-pending reread, not merely a commit.

This slot abstracts a selected completion timeout, not arbitrary detached
claim, renewal, release or settlement mutations. Normal domain/queue renewal
steps model eventually successful caller returns in the stable suffix.
Their selected deadline action revokes and signals loss but still retains
the writer and waits for renewal return. The model makes no theorem that
all lower-layer writes have drained when release returns.

## Finite state classes preserve selected waits, not all production traces

1. **One selected request and finite work.** One blocking filesystem return,
   one representative fenced item insert and one completion stand for a
   selected finite request. Additional pages/items/children must independently
   satisfy the same finite-return premise. The model does not establish their
   bounds or scan throughput. The source bounds a turn to eight rounds of
   up to 256 pending rows each; that is not a lifetime event bound.
2. **One full worker and one optional competitor.** The peer has separate
   claimed/admitted, domain-acquired/backend, release and backoff stages.
   It represents domain contention only; its queue mutex/publication pipeline,
   request success, authority faults and admission details are outside scope.
   Peer acquisition cannot displace a current selected holder.
3. **Current versus superseded authority.** `relation = "current"` denotes
   the currently owned domain generation, while revocation/retirement makes
   publication invalid. `detachedCurrent` becomes false on release or a fresh
   queue claim, so a late old write cannot adopt a new attempt's identity.
   This is a relational abstraction of the selected owner, not modulo fence
   arithmetic. Source binding can replace an older binding with a higher
   domain fence; it rejects a lower superseded fence or a different attempt
   at the same domain fence. `Current` abstracts the selected valid owner
   after those source guards; equality alone does not preserve all fence
   ordering. Ordering among several stale fences, old-boot reply payloads and
   stale claim-resolution traffic remain in the original safety pilot or
   outside these progress claims.
4. **Time barriers never wrap.** `eligible` is reset on each new backoff and
   moves from waiting to reached on `Tick`. It is shared across the selected
   backoff/expiry class and does not encode TTL ratios or independent wall
   clocks. The separate tick bit permits real infinite activity even when
   eligibility is already reached. No maximum event count makes a stuck
   attempt disappear from the graph.
5. **Small failure budgets are explicit restrictions.** Progress uses fault
   budget 1 and retry limit 2; contention uses zero faults. Work failure,
   queue loss, renewal deadline, completion timeout, failed release and
   non-applied settlement are alternative uses of that one fault. They do not
   claim composition of many simultaneous failures. Release retains the
   modeled limit of five release attempts, with a backoff barrier and TTL
   fallback, corresponding to the source limit. Every registered fault budget
   is at most one: the fifth-failure branch and `DomainExpiry` are unreachable,
   so their coverage is not claimed. The model contains that branch for local
   cleanup followed by independent durable TTL recovery; larger budgets remain
   unsupported without the retry-bound review above. Item-insert timeout and
   its attempt failure/retry control flow are abstracted by `WorkFault`; any
   ambiguous intermediate catalogue effect is not asserted to roll back. This
   abstraction does not enumerate all item-timeout traces.
6. **Successful suffix and cleanup paths are distinct.** Work success settles
   before domain release; failure/cancellation joins work, releases domain,
   then settles. Queue loss prevents a successful settlement and needs queue
   expiry. An unavailable domain yields, cleans up and retries instead of
   assuming domain acquisition fairness. A non-pending result is absorbing;
   repeated pending attempts, renewals and peer cycles remain cyclic.

The claim path abstracts the successful durable claim protocol after the
filesystem probe and physical admission. It does not re-prove ambiguous
claim resolution, boot recovery, slot accounting or backend SQL safety.
The backend `StoreApply` is one serialized authority step with guards,
not an implementation of Raft. The result is finite conditional progress,
not a proof that these abstractions refine every execution of the daemon.

## Controls distinguish missing premises from source mutations

The lock control adds a token-mutex wait to renewal while renewal owns
publication write. Bind/complete can own token and wait for publication read,
forming a real cycle in the mutated wait graph. The source has no reverse
edge. `Tick` is always enabled, so global TLC deadlock detection cannot fire.
The temporal `AttemptCleanup` failure is the progress check for this cycle.

The renewal-livelock control removes only fairness of `ScanFinish`: external
work has returned, but worker scheduling can starve while renewal/ticks keep
running. It demonstrates why runtime scheduling is a premise, not a claim
that heartbeat activity proves useful work. The external-stall control removes
only `WalkReturn` fairness; cooperative cancellation/cleanup can then wait
forever on blocking I/O. The settlement control permits a settlement that
never applies, then removes queue expiry: local cleanup can finish, but the
durable running row never requeues. All four are expected temporal failures,
with exactly one property configured so TLC's generic temporal error is
unambiguously attributable.

There is no graceful-daemon-shutdown theorem: these worker loops are not
wired to the daemon background shutdown token. Abrupt process loss, arbitrary
boot adoption, per-job starvation freedom, unbounded in-flight writes,
numeric response time, remote authority internals and Raft liveness require
separate evidence. No timer or watchdog is proposed as a runtime fix.

## Subtitle completion construction correspondence

The 2026-10-26 mapping refresh compares the source with `origin/main` at
`087e836d369eb2b8f94ec1d0454ea6c157612df9`. Selected library claim, heartbeat,
bind/complete and retirement paths remain unchanged. Fragment admission
remains try-only. New speech work takes two bounded CPU threads through the
shared heavy gate; read attestation takes one speculative CPU slot without
producer authority. Those competitors do not establish admission fairness
for the selected library worker and are outside this model. New caption
schema installation preserves the mapped store timeout boundary.

Only source correspondence and hashes are refreshed. Model/configuration
bytes and fairness clauses are unchanged. Final adversarial review,
current-source runtime checks and TLC qualification remain pending.

## Subtitle producer recovery correspondence

The independent final review on 2026-10-26 inspected the frozen completion
and retargeting delta atop `be9ee45ae`. Shared queue changes add producer-node
and preparation-incarnation checks only for `subtitle_translation_prepare`
and `subtitle_translation_range`; legacy payloads remain inspectable but
cannot acquire new authority. The selected library enqueue/claim, binding,
renewal, cancellation, publication and cleanup paths retain their behavior.

The [exact-shape migration recognizer](../../crates/plurx-core/src/store/subtitle_translation_schema.rs)
and [replacement trigger](../../crates/plurx-core/src/store/subtitle_translation_retarget.sql)
were also inspected because migration installs effects on the shared job
table. They recognize the complete legacy caption shape, replace its trigger
transactionally, preserve domain data and refuse unknown shapes. Queue
updates select caption kinds for one operation; they do not cancel the
selected library jobs. New mapping dependencies pin these two boundaries.
SQLite v117, Hiqlite extension installation and added store-contract module
wiring leave the selected publication transaction and timeout unchanged.

This source review supersedes the earlier construction-only correspondence
status for these changes. It does not extend the finite model to caption
completion, producer recovery, remote-worker liveness or admission fairness.
Model/configuration bytes, fairness premises and historical receipts remain
unchanged. Offline mapping validation checks the reviewed inputs and anchors;
it is not Rust test execution, TLC qualification or a refinement proof.

## Moving-playback continuity correspondence

The independent bounded review on 2026-10-26 inspected the frozen delta atop
`352137f764d8cf87d530352222d5948a77275d4f`. Hiqlite changes only the
recognized caption extension chain; SQLite adds caption migration118. The
selected library transaction, publication and timeout paths are unchanged.

The exact original0/retarget1/continuity2 recognizer refuses unknown shapes.
The new [continuity triggers](../../crates/plurx-core/src/store/subtitle_translation_continuity.sql)
capture and retire grants only for `subtitle_translation_range`; demand
revocation deletes only matching captured caption grant rows. Comparing
the replacement mutation trigger with the previous retarget trigger confirms
that its shared-job effects retain their caption-kind/operation scope. New
dependency anchors pin these isolation boundaries. The expiry/UUID-reuse
review finding was fixed by atomic demand-trigger grant withdrawal.

The selected library enqueue, claim, renewal, binding, settlement and cleanup
semantics remain unchanged. This source correspondence does not extend the
finite model to caption continuity, playback deadlines or remote-worker
liveness. Model/configuration bytes, fairness premises and historical
receipts retain their identities. Offline mapping validation is distinct
from runtime tests, TLC qualification and a refinement proof.

## November 7 library dispatch and source release

Library discovery now polls during an active scan. Source pressure checks read the original physical claim identity without locking the publisher whose pending write the driver must poll. Current Store authority and the local monotonic deadline still govern source use. The release regression holds a committed acknowledgement pending during a pressure check, then observes the next real scan complete.

## Pipeline-v2 and HDR integration — source correspondence, 2026-11-09

The merged source retains the pipeline sidecar admission/status methods and
adds main's `request_dv_fel_variant` trait method with its title-store
delegation. The library claim, renewal, settlement, publication and authority
bodies retain both parents' source. The Store parent registers both sets of
conformance tests. Refresh only those whole-file source hashes after checking
the existing anchors; model/configuration bytes and qualification identities
are unchanged. This is source correspondence, not model execution evidence.

## Item pins replace whole-file pins — 2026-11-15

Paul ruled on 2026-11-15 that a mapping pins the anchored item, not the whole
source file. Each row now records the item its anchor selects (`scope`,
`item`, `item_sha256`);
[the README](../durable-jobs/README.md#source-pins-cover-the-anchored-item)
defines the items and the hash. The migration ran at main `40cc6460d`, where
every whole-file pin matched, so each pin records source already reviewed.

**Coverage changed, and this is what it is now.** The 60 original rows pin
named items. Two anchor a match arm (`Request::AcquireDomain => {` in
`perform`, and row 27's `Query::Transaction(req) => {` in the vendored
writer); each pins its function without the bodies of the other arms, so
row 27 still sees the writer's loop, the scrutinee and every arm's pattern in
order, which is where "serial" lives.

70 `same-file dependency of …` rows pin what those items read in their own
file and that carries part of the claim: `decide_cluster_job_authority`,
`local_node_is_committed_voter` and the other membership reads behind rows 31
and 32; `RELEASE_ATTEMPTS`, `RELEASE_RETRY_DELAY`, `lease_time_remaining` and
`revoke` behind rows 13 to 15; `claim_with_resolution`, `library_candidates`,
`settle` and the other helpers of rows 01 to 07; `publish_then_send`,
`send_reply` and the source-layout guards of row 27; the publication helpers
of rows 19 and 20; the timed client's `inner`, `validate_sql` and timeout
error; the walker's page size and cancellation check; and the scheduler and
worker loop bodies behind rows 42 and 43. `trait ClusterJobAuthority` in
`coordination.rs` has a row because `may_execute_job` is its provided method.

**Accepted loss.** No dependency rows for the rows recorded as outside the
model (caption migration, managed-resource views, source-custody recovery),
for `main.rs` startup, for the snapshot, backup and migration helpers of the
writer, or for the scanner's naming and reporting helpers. Nothing in another
file is followed except the trait above, and nothing more than one call away.

No source, anchor, model, configuration or property changes. This is a change
to the drift check, not review or execution evidence.

## Held replicated entries — source review on 2026-12-27

Row 27's transaction arm changes what a node does when its own storage
refuses a committed entry: a full disk, an I/O error, no memory or a damaged
file. It used to record the entry as applied and return the error to the
leader's caller. It now restores the previous applied index, and the state
machine runs the entry again until it is stored. A failure every node shares,
such as a constraint, still advances the index and returns as before.

**What stays the same.** The writer is still one serial loop. A held
transaction has rolled back before it runs again, so one entry has one
effect, and later entries wait behind it in log order. `publish_then_send`
still publishes before it replies. The arm takes no application lock. The
caller still leaves after the 3-second `STORE_TIMEOUT` with an ambiguous
result; the write may land later than before, which `StoreApply` after a
caller timeout already allows.

**What the model does not cover.** **PRM-backend** assumes that store
scheduling lets normal calls apply and return. A leader whose disk stays full
does not meet that premise: it holds the entry, stays leader, and every
replicated write times out until it has space or leadership moves. The model
claims no progress there. Before this change such calls returned an error at
once, and a follower or learner skipped the entry silently. The state
machine's retry loop, the shutdown release and the rebuild of a damaged
database are outside this package; the vendored `held_entry_contracts` tests
exercise them.

Row 27's pin is refreshed, and five dependency rows pin the helpers that
decide whether an entry is held: `local_failure_kind`, `apply_error`,
`note_local_failure`, `hold_entry_on_local_failure` and
`RebuildFlag::condemn`. Model, configuration, property and fairness bytes are
unchanged. This is source review, not TLC execution or qualification.

## Leadership moves off a held leader — source review on 2026-12-28

The section above says a leader whose disk stays full "stays leader". It now
hands leadership to a voter whose storage works, 5 seconds after the first
refused attempt (`yield_leadership_while_held` in
`crates/plurx-core/src/cluster/membership.rs`). `cluster-check held-leader`
measures the first accepted write. **PRM-backend** still fails while no
healthy voter can win, on a one-node install, and for calls already accepted
by the old leader, so the model claims no progress there either.

Row 27's pin is refreshed. The pinned writer loop gained one arm,
`LimitDatabasePages`, which only the `validation-test-helpers` feature
compiles. The transaction arm is unchanged, and so are the model,
configuration and properties. This is source review, not TLC execution or
qualification.

## Replica content check — source review on 2026-12-27

Once a day the leader inserts one row that asks every node to digest its own
database. Three pinned items change for it.

- **Row 27's writer loop.** The update hook records in one atomic that an
  insert reached the registered table. A snapshot restore and the shutdown
  path raise a stop flag for whoever is reading. The transaction arm itself is
  unchanged.
- **`publish_then_send`.** It still publishes, then replies. Afterwards, only
  for a committed entry that inserted into the registered table, the writer
  opens one read-only connection and starts its read before it takes the next
  request. That is bounded local work after the caller has its answer. A
  failure is logged and changes no result. The library transaction this
  package models never inserts into that table.
- **Row 44's `spawn_background_loops`.** It starts one more independent loop,
  the replica check. The background worker is still spawned without a shutdown
  argument, and the new loop holds no library claim, lease or resource.

The digest runs outside the writer, on the pinned connection; its pacing and
its limits are outside this package. `vendor/hiqlite/src/applied_cut.rs` is
another file and has no row, as the item-pin rules above accept.

The three pins are refreshed. Model, configuration, property and fairness
bytes are unchanged. This is source review, not TLC execution or
qualification.
