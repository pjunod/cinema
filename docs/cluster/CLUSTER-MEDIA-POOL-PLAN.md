# Cluster media pool — make every node improve playback

**Status:** built — P0–P8 delivered ·
**Executes:** M4–M5 from [CLUSTERING-PLAN.md](CLUSTERING-PLAN.md) and M4 from
[PERF-PLAN.md](../performance/PERF-PLAN.md) · **Written:** 2026-08-21 against `main`
`a543dcaa`

Companion to [CLUSTERING-PLAN.md](CLUSTERING-PLAN.md), which owns consensus,
membership, and the ten-second failover promise; [PERF-PLAN.md](../performance/PERF-PLAN.md)
§7, which owns the transcode-pool and HLS takeover mechanics; and
[PLAYBACK.md](../PLAYBACK.md), which owns the client-visible direct · remux ·
transcode decisions. Work this document milestone by milestone. If a change
appears to require putting media, artwork, subtitle, playlist, or segment
bytes through Raft, stop: this plan replicates facts and fences, then routes,
proxies, shares, or regenerates bytes.

## 1. Objective — spend the cluster on latency and capacity

Three voters should behave like one media server with three sets of hardware.
A request may enter through any node, but the cluster should execute it where
the required bytes and proven pipeline make it cheapest. Idle nodes should
prepare likely-next media without competing with a viewer. A failed owner
should cost a bounded interruption rather than a terminal player error.

The cluster improves two different shapes and the measurements keep them
separate:

| Shape | What improves | What does not |
|---|---|---|
| One stream | A completed cache hit or placement on a faster compatible GPU lowers start/seek cost | Direct play does not become faster merely because more voters exist |
| Concurrent streams | Free encoder slots, CPU pools, and local caches on every node become usable through one ingress | All nodes still share the NAS and client network ceilings |
| Node loss | Another owner resumes the delivery inside the failover budget | A client cannot recover until it knows another address or its ingress retries |
| Background work | Whole-title jobs spread across idle workers; singleton jobs run once | Splitting one title into cross-node segment ranges remains out of scope |

### 1.1 Success budgets are observable at the client boundary

| Measure | Budget | Why this is the gate |
|---|---:|---|
| Placement decision | p95 ≤200 ms with three healthy LAN voters | A critical-path fan-out that costs more than the live start it optimizes has made playback worse |
| Remote start overhead | p95 ≤250 ms above the same request sent directly to the selected worker | Proxying one LAN hop is acceptable; another cold-start phase is not |
| Completed-cache start | TTFF ≤1.5 s | Preserves the shipped pre-transcode objective in PERF-PLAN §6 |
| Completed-cache seek | decoded frame ≤0.5 s after the seek request | A VOD cache hit must continue to seek like direct play |
| Capacity routing | zero capacity refusals while a compatible healthy node has a free proven slot | This is the primary aggregate-throughput win |
| Background yield | live playback receives the encoder lane ≤5 s after asking | Matches the existing foreground admission bound |
| Session takeover | decoded media resumes ≤10 s after owner death | REQ-HA-4 and CLUSTERING-PLAN §3.5 own this promise |
| Session coordination writes | at 80 active sessions: ≤1 quorum transaction per owner node per 2 s, p95 commit ≤100 ms, and ≤6 MiB/min session-attributable replicated WAL growth | Heartbeats must not turn playback progress into a consensus write storm |
| Stale publication | zero writes accepted from an expired fence | Availability may degrade; two owners publishing one generation may not |
| Scheduler duplication | one active owner per singleton resource | Three voters must not triple-scan the NAS or triple-hit metadata providers |

The corpus records p50 · p95 · failure rate · selected node · placement reason
for each delivery method. A median alone can hide the one cold or contended
start the cluster exists to avoid.

### 1.2 The measurement manifest is fixed before implementation

Run the same source snapshots and output contracts before enabling a milestone
and after it lands. Preserve the request id, node snapshots, placement trace,
client timestamps, relevant metrics, and daemon logs as one artifact bundle.

| Scenario | Required variants | Boundary recorded |
|---|---|---|
| Start | direct play · copy remux · cold transcode · completed-cache hit | request received → first decoded audio/video frame |
| Seek | direct · remux · transcode · cache hit at 10% and 80% | seek issued → first decoded frame at the new position |
| Capacity | 1 · 2 · 4 · 6 concurrent starts on three two-slot workers | placement decision, refusal, encoder start, and first frame |
| Contention | speculative encode active, then live direct/remux/transcode start | live request → background permit released → first frame |
| Owner loss | owner killed and partitioned during playlist and mid-segment delivery | last decoded frame → first decoded frame from the successor |
| Degradation | slow peer · stale snapshot · absent source · missing cache bytes · quorum loss | bounded decision or explicit failure, never an unbounded wait |

Use one LAN client clock for end-to-end budgets and monotonic daemon clocks for
phase attribution. Record source size, codec/profile, resolution, HDR state,
selected tracks, cache warmth, and node hardware so a later run is comparable.

## 2. Starting point — replicated state is not a media pool

### 2.1 What `main` already provides

The following seams are implemented and should be extended rather than
replaced:

| Seam | Current contract | Consequence |
|---|---|---|
| `Arc<dyn Store>` | Durable application state is backend-neutral and Hiqlite writes are quorum-acked | Coordination tables join the same storage boundary |
| Membership | Every voter has a stable node id plus persisted Raft/API addresses | Internal media RPCs address nodes without exposing those addresses publicly |
| Cache recipe/location split | A recipe may have separate node-local locations | Placement can prefer a holder without copying bytes first |
| `TranscodeManager` | Boot-validated encoder caps, tone-map pipeline, admission counts, speed history, cache lookup, and production already live together | A media offer can report the same facts the selected worker will actually use |
| Pre-transcode producer | Ranking, content-addressed production, crash resume, and live-work preemption are shipped | Distribution changes ownership and dispatch, not encoding behavior |
| Session telemetry | Published/fetched frontiers, media origin, sequence indexes, delivery speed, and hold state already exist in process | Takeover publishes a bounded projection of real session state rather than inventing another clock |
| Cluster harness | Real separate voter processes already exercise membership, loss, and replicated store contracts | Every new distributed invariant belongs in that harness |

Re-verify the exact interfaces against
[`store/mod.rs`](../../crates/plurx-core/src/store/mod.rs),
[`membership.rs`](../../crates/plurx-core/src/cluster/membership.rs),
[`state.rs`](../../crates/plurxd/src/state.rs), and
[`transcode.rs`](../../crates/plurxd/src/transcode.rs) at the start of each
milestone. File positions will move; the ownership boundaries may not.

### 2.2 Merge dependencies before media placement begins

Three active M3 changes own prerequisites and must land or be explicitly
superseded before §8.4:

| Dependency | Surface this plan consumes | Rule |
|---|---|---|
| PR #405 / issue #325 | Node-specific discovery and replicated server name | Do not build a second node-list advertisement |
| PR #420 / issue #417 | Authenticated internal activity transport and retained internal API addresses | Generalize its peer client/signature envelope; do not invent another cluster credential |
| PR #490 | Artwork holder fetch/repair and graceful leave | Reuse its holder and drain semantics; do not race a second leave protocol |

Pure coordination storage in §8.2 may start independently if it does not touch
those branches' files. Media snapshots, offers, proxying, and leave-time
session drain wait for the dependencies.

### 2.3 What is still process-local

- Every daemon starts its own scheduler. Replicated timestamps reduce repeat
  frequency but are not mutual exclusion; simultaneous ticks can still
  dispatch the same work.
- A live HLS session, its child process, and its segment directory belong to
  the process that created them.
- Cache read guards protect one process. A replicated location row does not
  prove another node can read the named bytes.
- Hardware limits and recent speed are measured locally. The replicated
  setting `transcode.max_hw_sessions` is policy, not proof of free capacity.
- A node receiving an unknown session capability cannot yet find or proxy to
  the owner.

These are the exact boundaries this plan moves. It does not rework the
playback decision engine, encoder arguments, cache recipe hash, or client
quality policy unless a milestone names that change.

## 3. System shape — facts through Raft, bytes over the LAN

```text
                              replicated Hiqlite
                    ┌────────────────────────────────┐
                    │ leases · work queue · owners   │
                    │ cache locations · frontiers    │
                    └──────────────┬─────────────────┘
                                   │
 client ──▶ ingress node ── quote/score ──▶ selected worker
                │                                  │
                │ owner lookup                     ├─ direct source bytes
                │                                  ├─ local cached VOD
                └──── streamed proxy ◀─────────────└─ live HLS child
                                   │
                         authenticated peer HTTP
                   snapshots · offers · media bodies
```

There are three replication classes:

| State | Transport | Reason |
|---|---|---|
| Ownership, monotone fences, queue state, cache indexes, session recipe/frontiers | Raft-backed SQL | Losing or forking it can publish conflicting work |
| Encoder/load snapshot, offer details, proxy bodies | Authenticated peer HTTP | It is volatile or large; repeating it through consensus wastes the write budget |
| Media, artwork, subtitle, playlist, segment bytes | Local/shared filesystem or streamed peer response | Bytes are regenerable or operator-owned and do not belong in the Raft log |

At the intended 3–7 node scale, each node polling every peer every ten seconds
is bounded and simpler than a separate gossip system. Revisit the transport at
more than seven voters or when snapshot traffic exceeds 1% of cluster-API
bandwidth.

## 4. Coordination contract — one lease primitive, every stale writer fenced

### 4.1 Types separate storage from node identity

Add `cluster/coordination.rs` and compose its backend methods into `Store`.
Names below are the contract; re-verify surrounding error types before build.

```rust
pub struct Lease {
    pub resource: String,
    pub owner_node_id: String,
    pub fence: u64,
    pub revision: u64,
    pub expires_at_unix_ms: i64,
}

pub enum LeaseClaim {
    Acquired(Lease),
    Held {
        owner_node_id: String,
        fence: u64,
        expires_at_unix_ms: i64,
    },
}

#[async_trait]
pub trait CoordinationStore: Send + Sync + 'static {
    async fn acquire_lease(
        &self,
        resource: &str,
        owner_node_id: &str,
        now_unix_ms: i64,
        expires_at_unix_ms: i64,
    ) -> Result<LeaseClaim, StoreError>;

    async fn renew_lease(
        &self,
        lease: &Lease,
        now_unix_ms: i64,
        expires_at_unix_ms: i64,
    ) -> Result<Option<Lease>, StoreError>;

    async fn release_lease(
        &self,
        lease: &Lease,
        now_unix_ms: i64,
    ) -> Result<bool, StoreError>;
}
```

`StoreCoordinator` holds `Arc<dyn Store>` plus the local `node_id`, supplies
the clock, clamps TTLs, and exposes `acquire(resource, ttl)`. Store methods
stay explicit about the owner so backend contract tests can create competing
nodes without constructing a daemon. It is the concrete implementation of the
`ClusterCoordinator` seam named in CLUSTERING-PLAN; the repository must not
grow two independent lease abstractions. A successful renewal returns a new
`Lease`; the caller replaces its old token because the dedicated monotone
revision is part of the same-fence compare-and-swap identity.

Media sessions deliberately do not call generic `acquire_lease` and then edit
a second row. `claim_session`, `renew_session`, `publish_session_frontier`,
`supersede_session`, and `end_session` are the only session coordination API.
Each locks/validates `job_leases["session:<incarnation_id>"]` and the matching
`media_sessions` row in one transaction, and requires
`job_leases.fence == media_sessions.owner_epoch`. The claim transaction alone
advances both. A mismatch is corruption and fails closed; neither row is an
independent source of authority.

### 4.2 Reusable `job_leases` never delete the monotone fence

Add the table to SQLite and the replicated schema:

```sql
CREATE TABLE job_leases (
    resource       TEXT PRIMARY KEY,
    owner_node_id  TEXT NOT NULL,
    fence           INTEGER NOT NULL CHECK (fence > 0),
    revision        INTEGER NOT NULL CHECK (revision > 0),
    expires_at_ms   INTEGER NOT NULL,
    updated_at_ms   INTEGER NOT NULL
) STRICT;
```

Acquiring an absent row writes fence `1`. Acquiring an expired or explicitly
released row increments the existing fence. Renew succeeds only for the exact
resource · owner · fence · revision · previous expiry while that token is still
live, advances both the revision and expiry, and returns the replacement token.
Release compares the same identity, advances the revision, and sets
`expires_at_ms = min(current_expiry, now)`. Consequently a delayed same-fence
renewal cannot resurrect a release, an expiry value recurring after release
cannot create an ABA match, reordered renewals cannot shorten newer state, and
a caller clock ahead of expiry cannot make an expired lease live again. Release
does not delete the row, because deleting would let a later owner reuse fence
`1` and make an old token current again.

The only bounded-lifecycle exception is a random server-minted session
incarnation that the session APIs permanently mark ended and will never claim
again. After its retry/child-shutdown window, its detail and lease rows may be
deleted together; a stale publish then finds no exact row and rejects, while a
future playback uses a different incarnation/resource. Generic lease acquire
is never used for these resources. Scheduled job names and every other reusable
logical resource retain their rows forever.

Wall clocks may delay or hasten takeover, but they cannot authorize a stale
write: every fenced publication validates the exact fence in the same SQL
transaction. Nodes should run time synchronization; the system remains safe
under skew and reports availability loss rather than pretending timestamps
are a consensus clock.

### 4.3 Checking before a write is not fencing the write

Every operation that publishes durable singleton work gains a `&Lease` and
validates it in the same transaction as each mutation, not merely at the start
or end of a pass. A scan that writes 500 media rows performs fenced bounded
batches, so a stale scanner cannot interleave item writes with its successor.
The first conversion set is:

```text
mark_library_scanned_fenced
scan reconcile batch/cursor publication
metadata and genre item publication
pre-transcode queue enqueue/claim/complete/fail
cache claim heartbeat/completion/forget for distributed work
```

The SQL predicate includes resource · owner · fence and a live expiry against
the same caller-supplied `now_unix_ms`. Zero affected rows returns
`StoreError::FenceRejected`; it never reports success after silently dropping
the mutation.

Process-local cleanup, telemetry pruning, local-cache reader protection, and
artwork materialization remain node-local and do not take a cluster singleton
lease. P6 explicitly replaces that assumption for shared-cache readers with
cluster-visible pins. Provider fetch selection and shared index publication do.

### 4.4 Lease durations match the failure they detect

| Resource | TTL | Renewal | Takeover behavior |
|---|---:|---:|---|
| Scan / refresh / genre backfill | 90 s | 30 s | Successor restarts the bounded pass; scan cursor resume waits for a later explicit milestone |
| Candidate generation | 90 s | 30 s | Successor recomputes idempotent dedupe keys |
| Pre-transcode queue job | 30 s | 10 s | With node-local staging, the old node may resume only while it retains the lease; a successor starts from zero. Shared staging resume waits for verified shared storage in P6 |
| Media session | 6 s | 2 s | Successor claims the next owner epoch and resumes one segment before the fetched frontier |

The owner stops its child and refuses publication as soon as renewal fails.
A five-second live-admission wait is not extended by a ninety-second scheduler
lease: foreground preemption terminates the background child independently.

## 5. Distributed pre-cache — parallelize whole titles, not one timeline

### 5.1 Candidate generation and execution are separate jobs

One lease owner evaluates Continue Watching · Next Up · Recently Added and
enqueues work. Every compatible node may claim execution. This prevents three
nodes from choosing the same candidates while still spending three idle GPUs.

```sql
CREATE TABLE pretranscode_jobs (
    id                TEXT PRIMARY KEY,
    dedupe_key        TEXT NOT NULL,
    file_id           INTEGER NOT NULL,
    source_size       INTEGER NOT NULL,
    source_mtime      INTEGER NOT NULL,
    target_height     INTEGER NOT NULL,
    policy_generation TEXT NOT NULL,
    requirements_json TEXT NOT NULL,
    reason            TEXT NOT NULL CHECK (
                          reason IN ('in_progress', 'next_up', 'recent')),
    priority          INTEGER NOT NULL,
    state             TEXT NOT NULL CHECK (
                          state IN ('queued', 'running', 'ready', 'failed',
                                    'cancelled')),
    owner_node_id     TEXT,
    staging_node_id   TEXT,
    fence             INTEGER NOT NULL DEFAULT 0,
    lease_expires_ms  INTEGER,
    attempts          INTEGER NOT NULL DEFAULT 0,
    not_before_ms     INTEGER NOT NULL,
    last_error_code   TEXT,
    recipe_hash       TEXT,
    storage_id        TEXT,
    relative_dir      TEXT,
    manifest_digest   TEXT,
    created_at_ms     INTEGER NOT NULL,
    updated_at_ms     INTEGER NOT NULL
) STRICT;

CREATE INDEX pretranscode_jobs_due
    ON pretranscode_jobs(
        state, not_before_ms, priority DESC, created_at_ms, id);

CREATE INDEX pretranscode_jobs_dedupe
    ON pretranscode_jobs(dedupe_key, state);

CREATE INDEX pretranscode_jobs_staging
    ON pretranscode_jobs(staging_node_id, state, id);

CREATE UNIQUE INDEX pretranscode_jobs_active
    ON pretranscode_jobs(dedupe_key)
    WHERE state IN ('queued', 'running');
```

`dedupe_key` covers file id · size · mtime · target height · policy generation.
Policy generation hashes the cache recipe/output-contract version plus the
cluster-wide requested encoder, rate-control, audio language, subtitle
language, and subtitle-mode policy snapshot. Language aliases are normalized.
A mutable policy change therefore creates new work instead of letting a ready
row for obsolete bytes suppress it, while a spelling-only language change or
a different scheduler node's local hardware does not invent a new generation.
The worker still builds the canonical node-local `Recipe` immediately before
claiming cache output; the queue is scheduling identity, not byte identity.
Track selection and validated effective rate control continue through the
same `TranscodeManager` functions as live and offline production.

`requirements_json` is a versioned, bounded claim filter containing decoder,
acceptable encoder-family set, output contract, tone-map, output-grade, and
scratch-space requirements. It never requires only the candidate generator's
local QSV/NVENC/VideoToolbox family when another family can produce the same
contract. The claiming worker chooses its local family and includes that choice
in its recipe hash. A node that cannot satisfy the contract never claims the
row. Library deletion cancels active
rows and removes terminal rows in the media tombstone transaction. A ready row
names its recipe/storage result; if no verified complete location remains,
candidate generation may create a new active row for the same dedupe key.
Eviction therefore rewarms, while the partial unique index still prevents two
active copies.

Production decoder capability comes from the boot-time `ffmpeg -decoders`
inventory, encoder and tone-map facts come from the existing behavioral boot
probes, and scratch capacity is the cache filesystem's current available bytes
minus a 512 MiB emergency reserve. Candidate scratch is the full-title peak
ladder estimate plus 64 MiB generation overhead, never zero. Dolby Vision is
not queued under the ordinary HDR bit; it remains on the live path until the
claim contract can name the RPU renderer proof.

Queue retention is bounded: admission stops at 4,096 active or 10,000 total
rows, every enqueue prunes up to 512 ready generations whose complete local
location is gone, and only the newest 4,096 failed/cancelled dedupe tombstones
are retained. Terminal transitions clear capability/policy and staging
payloads while retaining the dedupe/source identity needed for suppression.
Claim scans use bounded 128-row keyset pages, so incompatible
high-priority work cannot hide a compatible lower row.

### 5.2 Queue claims allocate their own fence atomically

`claim_pretranscode_job(node, capabilities, now)` moves one due row to running,
increments its fence, and returns its immutable source snapshot. Renew,
complete, yield, and fail compare id · owner · fence in their update. Node-local
source-open failures yield without attempts and enter a bounded process-local
claim exclusion; they never make a replicated path look mounted on every node,
and they do not prevent another worker claiming immediately. Node-local
staging uses a job-stable identity so the same node can resume numbered parts;
the final directory includes the job fence/generation. The worker completes
the filesystem rename first, then one fenced transaction publishes that exact
generation's cache-location row and completes the job. An expired worker may
leave unreferenced bytes, but cannot replace an authoritative URI or publish a
location. Reconciliation later removes unreferenced generations. A successor
with node-local staging starts from zero rather than trusting inaccessible
partial files. That one transaction is also the crash boundary: it writes the
complete cache location plus `state='ready'`, `recipe_hash`, and `storage_id`.
A successor checks for that canonical result before encoding. No state may say
ready without a complete location or running after its own completed location
was accepted.

The process-local cache ownership registry pins both a reused recipe and a
newly renamed queue generation until that transaction finishes. Housekeeping
therefore cannot delete bytes in either publication gap. The nullable
authoritative manifest digest lives on the cache location itself and is
written in the same fenced transaction; cache start compares the loaded
manifest to that digest. Null is the explicit legacy-cache path.

Completion also writes an immutable generation manifest containing format
version, generation id, object count, ordered names/sizes/digests, and one
manifest digest. Publication atomically points the cache location at that
manifest. Full object verification happens once at publication and later in a
background scrub, not on every placement request.

Retries use bounded exponential backoff and retain the last stable code. Five
failed attempts make the row terminal until a new source snapshot or policy
generation produces a new dedupe key. A transient capacity miss yields without
incrementing the failure count.

### 5.3 Existing live priority remains absolute

The distributed worker enters the same background admission lane as today's
producer. A live waiter causes checkpoint · terminate · permit release. It does
not suspend a GPU process, because a suspended background process still owns
the hardware session the viewer needs.

Offline preparation stays between live and speculative work:

```text
live playback  ▶  offline package  ▶  speculative pre-transcode
```

No worker may claim speculative work while it reports a live waiter, an active
live encoder, or offline work waiting for that encoder family.

## 6. Media placement — ask every node the question it can prove

### 6.1 Snapshots are private, bounded, and stale by construction

Generalize the authenticated M3e peer transport into one internal peer client.
Add:

```text
GET /internal/v1/media/snapshot
POST /internal/v1/media/offers
POST /internal/v1/media/sessions
ANY /internal/v1/media/sessions/{session_id}/...
```

Every request uses the existing cluster-scoped signature envelope. These
routes never accept a household bearer, never appear in public discovery, and
never log a capability URL or media path.

```rust
pub struct MediaNodeSnapshot {
    pub node_id: String,
    pub observed_at_unix_ms: i64,
    pub build: String,
    pub protocol_version: i64,
    pub encoders: Vec<EncoderOfferCapability>,
    pub tone_map: Vec<ToneMapOfferCapability>,
    pub hardware_slots_used: u32,
    pub hardware_slots_max: u32,
    pub software_threads_used: u32,
    pub software_threads_max: u32,
    pub scratch_bytes_free: u64,
    pub scratch_pressure: PressureBand,
    pub source_io_pressure: PressureBand,
    pub egress_pressure: PressureBand,
    pub live_waiting: bool,
    pub background_active: bool,
}
```

`PressureBand` is a fixed protocol enum (`idle`, `moderate`, `high`,
`unavailable`), not a peer-supplied arbitrary label. Thresholds are local and
reported in diagnostics so heterogeneous nodes can describe themselves safely.

Snapshots contain no usernames · titles · file paths · session ids · tokens.
Each node polls healthy peers every ten seconds with a two-second deadline and
expires a snapshot after fifteen seconds. A request never waits for the poll;
it reads the latest in-memory directory.

### 6.2 Offers normalize on the worker that would execute them

A heterogeneous ingress cannot safely guess another node's recipe hash or
tone-map graph. It sends an owned request containing file id · source snapshot
· target/track choices · output contract. The candidate loads replicated media
facts, uses proactively refreshed root-scoped readability facts to shortlist,
resolves its proven pipeline, computes its local recipe, and responds:

```rust
pub struct MediaOffer {
    pub node_id: String,
    pub request_fingerprint: String,
    pub eligible: bool,
    pub refusal_code: Option<String>,
    pub cache_hit: bool,
    pub source_likely_readable: bool,
    pub scratch_bytes_required: u64,
    pub scratch_bytes_free: u64,
    pub source_io_pressure: PressureBand,
    pub egress_pressure: PressureBand,
    pub method: DeliveryMethod,
    pub encoder: String,
    pub pipeline: String,
    pub free_hardware_slots: u32,
    pub free_software_threads: u32,
    pub recent_speed: Option<f64>,
}
```

Offer fan-out is parallel and bounded to 200 ms. A missing or late offer is an
ineligible node for this request, not a cluster-wide error. A proven local
cache hit may return immediately while other offers are cancelled; otherwise
the ingress uses fresh snapshots to shortlist compatible nodes before the
bounded fan-out. `cache_hit` is true only after a bounded check of the immutable
generation root and its atomically published manifest/digest, backed by a
short-lived generation-level integrity verdict. A replicated recipe or
location row alone is not proof. Serving validates the specifically requested
object against that manifest; any mismatch invalidates the verdict/location
and falls back. A validated complete cache hit may remain eligible when the
source mount is asleep because no encoder has to open the original.

Offer fan-out never opens every copy of a sleeping NAS path and only estimates
scratch headroom; offers reserve nothing. For live production, the selected
candidate atomically reserves encoder/software capacity plus scratch, then
performs the authoritative open/stat against the offered source snapshot.
Failure releases that single reservation and advances to the next candidate.
Scratch exhaustion is a hard refusal. Coarse bounded storage-I/O and egress
pressure bands participate in ordering, not high-cardinality measurements. A
stale source open, reservation loss, or disk-full result is a retryable
placement change under the same overall deadline.

### 6.3 Placement is lexicographic, not a pile of magic weights

Choose the maximum tuple in this order:

1. eligible and protocol-compatible;
2. complete cache hit;
3. can start now without waiting for background work;
4. scratch, source-I/O, and egress pressure band, least loaded first;
5. proven recent speed margin, descending;
6. spare capacity ratio, descending;
7. request-scoped rendezvous hash, spreading otherwise equivalent requests;
8. local node, avoiding a proxy when all material facts tie.

Hard constraints never become weights a lower-priority advantage can
outscore. A node without the required decoder or tone-map graph cannot win
because it is idle.

The selected node re-normalizes and atomically obtains a short local admission
reservation before starting. If its offer is stale, source/scratch changed, or
capacity was reserved first, it returns a stable retryable response. The
ingress then tries the next eligible candidate, without repeating one, until
one reserves or all candidates/one overall placement deadline are exhausted.
Cancellation and expiry release unused reservations. There is no unbounded
retry loop behind a player's spinner, and concurrent starts are spread before
they collide on the same worker.

### 6.4 Idempotency becomes cluster-wide before forwarding

When a request id is present, the ingress first claims
`(user_id, request_id)`, preserving today's attempt-level conflict semantics,
then resolves the current
`(user_id, playback_id)` pointer. It mints a random, never-reused incarnation
id before remote start. The session lease resource is
`session:<incarnation_id>`; playback ids are not fences.

```sql
CREATE TABLE media_session_requests (
    user_id             INTEGER NOT NULL,
    request_id          TEXT NOT NULL CHECK (
                            length(request_id) BETWEEN 1 AND 128),
    request_fingerprint TEXT NOT NULL,
    playback_id         TEXT NOT NULL CHECK (
                            length(playback_id) BETWEEN 1 AND 128),
    state               TEXT NOT NULL CHECK (
                            state IN ('starting', 'resolved', 'failed')),
    claim_expires_at_ms INTEGER NOT NULL,
    incarnation_id      TEXT NOT NULL,
    owner_node_id       TEXT,
    response_json       TEXT,
    updated_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (user_id, request_id)
) STRICT;

CREATE INDEX media_session_requests_expiry
    ON media_session_requests(state, claim_expires_at_ms);

CREATE TABLE media_playback_pointers (
    user_id                INTEGER NOT NULL,
    playback_id            TEXT NOT NULL CHECK (
                               length(playback_id) BETWEEN 1 AND 128),
    current_incarnation_id TEXT NOT NULL UNIQUE,
    updated_at_ms           INTEGER NOT NULL,
    PRIMARY KEY (user_id, playback_id)
) STRICT;
```

An identical request retry waits only to the bounded claim deadline and then
returns the persisted, versioned normalized response or safely recovers the
same incarnation. A fingerprint conflict retains the current conflict error.
A missing public request id remains a fresh, non-idempotent attempt, matching
today's POST and deprecated GET bridge. The server still claims its random
incarnation as an internal request id before worker allocation, so ordinary
creates cannot bypass per-user admission; only caller-visible replay semantics
remain absent. Requiring public request ids waits for a versioned API and
migrated clients.
The durable fingerprint is scoped by immutable `user_id` plus the byte- and
timeline-affecting request intent. The mutable display username is deliberately
excluded, so renaming an account cannot turn a retry into a conflict; the
legacy process-local retry map keeps its established username scope.
A request is normalized and length-checked before any consensus write. Limit
each user to 32 in-flight claims and 64 current/starting incarnations, with an
explicit stable overload error. Prune abandoned `starting` rows after their
claim deadline plus recovery window, failed rows after one hour, resolved rows
after the 24-hour retry window, and obsolete playback pointers with their ended
incarnations. Rate/spam tests assert bounded rows and WAL under endlessly
unique authenticated ids.
Claim recovery CASes the exact expired `starting` row before returning
`InFlight`; it does not depend on that row landing inside a globally bounded
maintenance page. Failed and expired attempts apply the same in-flight,
current-session, and retained-session admission bounds on both backends.
A replacement for the exact current `(user_id, playback_id)` discounts that
one predecessor from the 64-current check during both first claim and expired
claim recovery. Activation repeats the same exclusion inside its transaction,
so a user at the cap may replace one stream but cannot grow to 65.
A new request for the same user/playback atomically changes the pointer and
ends the predecessor. Two users may use the same playback id without sharing
state. A stall reopen additionally compares the pointer with the exact durable
predecessor it named; a rolling-upgrade reopen of a process-local legacy
session compares against an absent pointer, so either form loses rather than
superseding a newer start. The selected worker receives no user bearer; the
signed internal request carries only the already-authorized user id and
resolves the current display name from replicated user state.

Cluster starts serialize replacement by immutable `user_id` plus playback id
through a bounded process-local gate. The gate covers predecessor reap, worker
start, durable activation, local lease seeding, and any commit-unknown
reconciliation; it is released only after the exact worker is accepted or
aborted. This still reaps the old local worker before admission, which lets a
one-slot encoder replace itself without deadlocking. A racing replacement may
wait at most three seconds for that gate and must still be inside the caller's
common placement deadline before it can reap anything. The worker carries that
deadline through request claim recovery and normalization, then checks it again
immediately before either transcode or copy-video predecessor reap. Session-map
and child-transition acquisition use that same deadline, with a final check
under both retirement locks before the predecessor is marked retired. The
activation and its cleanup guard run in an owned task, so client disconnects,
placement deadlines, renames, and racing starts cannot strand an encoder or
publish a route to a worker another attempt already killed.

## 7. Owner proxy and takeover — the capability URL stays stable

### 7.1 `media_sessions` owns routing and the failover frontier

The replicated session row follows the canonical CLUSTERING-PLAN §3.5 fields
and adds lifecycle/fingerprint columns needed for routing:

```sql
CREATE TABLE media_sessions (
    incarnation_id                TEXT PRIMARY KEY,
    session_id                    TEXT NOT NULL UNIQUE,
    user_id                       INTEGER NOT NULL,
    playback_id                   TEXT NOT NULL,
    request_fingerprint           TEXT NOT NULL,
    owner_node_id                 TEXT NOT NULL,
    owner_epoch                   INTEGER NOT NULL CHECK (owner_epoch > 0),
    lease_expires_at_ms           INTEGER NOT NULL,
    state                         TEXT NOT NULL CHECK (
                                      state IN ('starting', 'active', 'ended')),
    recipe_json                   TEXT NOT NULL,
    produced_playable_through_ms  INTEGER NOT NULL,
    fetched_through_ms            INTEGER NOT NULL,
    media_origin_ms               INTEGER NOT NULL,
    media_sequence                INTEGER NOT NULL,
    discontinuity_sequence        INTEGER NOT NULL,
    updated_at_ms                 INTEGER NOT NULL
) STRICT;

CREATE INDEX media_sessions_owner
    ON media_sessions(owner_node_id, state, lease_expires_at_ms);
CREATE INDEX media_sessions_user
    ON media_sessions(user_id, state, lease_expires_at_ms);
CREATE INDEX media_sessions_expiry
    ON media_sessions(state, lease_expires_at_ms, incarnation_id);
CREATE INDEX media_sessions_retention
    ON media_sessions(state, updated_at_ms, incarnation_id);
```

The server never reuses an incarnation id. After the request-retry window and
maximum child-shutdown window, ended detail/request rows and their session
lease rows may be pruned while the user/playback pointer is replaced or
removed. A stale publisher names the retired incarnation, finds no exact live
lease/session row, and is rejected; it cannot become current if the playback
id is later reused. Historical activity remains in its existing history
tables. CI gates bounded row/WAL growth plus playback reuse after pruning.

`recipe_json` is a versioned owned normalized-session wire object, not the
borrowed node-local cache `Recipe`. It exhaustively maps every current
byte-, timing-, and playlist-affecting field from `SessionRequest` and
normalized `StartInfo`: file/source snapshot · delivery method · Auto intent ·
height/bitrate and effective rate-control · output grade/HDR10 · Dolby Vision
preservation · audio action/index/rate/channels/offset · subtitle burn and
native-HLS rendition identity · master-playlist selection · tone-map
requirement. The survivor selects a locally valid encoder and computes its own
pipeline digest without changing that contract. A compile-time conversion and
serialized fixture fail when a new relevant request/start field has no
explicit wire decision.

### 7.2 Proxy first; redirects wait for clients that carry node lists

An external playlist, segment, subtitle, status, or delete request checks the
local session map, then a fixed 4,096-entry in-memory
`session_id → active owner/epoch or miss` routing cache populated at creation
or the first owner lookup. Its 32 deterministic query shards single-flight the
same capability and bound concurrent Store reads during random-capability
spray; one three-second deadline covers cache admission, shard admission,
the Store read, and cache publication. A fixed generation table prevents a
read begun before activation or fencing from publishing afterward, even when
the one-second cache entry has expired or been evicted. Both active and negative
answers expire after one second, and activation immediately overwrites a
cached miss. Ordinary playlist and segment requests use that cache without
reading Raft. TTL expiry,
`wrong_owner`, lease-expired, and takeover notifications trigger one consistent
owner-row repair before retry. The ingress streams the signed peer response,
preserving status · content type · content length · range semantics · ETag ·
cache control. Do not buffer a segment in memory and do not expose an internal
address to the client.

Missing, terminal, and expired rows enter the cache only as negative answers;
ending or superseding a route overwrites any local positive entry immediately.
Another ingress that already validated the random bearer
capability may finish authorizing from that entry only until its one-second
monotonic TTL expires; owner fencing and best-effort exact worker abort run in
parallel. This bounded media-capability revocation window is explicit and does
not apply to household token/API-key authorization, which remains immediate.

These are typed proxies, not a general header tunnel. Requests allow only the
route's Range and conditional headers; responses allow only the documented
content, range, validator, length, disposition, and cache headers. Strip Host,
Connection and every hop-by-hop header, household Authorization, cookies, and
forwarded identity. Synthesize peer authentication, binding its signature to
method, normalized path, query, body digest, timestamp, and nonce. Tests send
forbidden headers and secrets and assert that neither peer requests nor logs
contain them.

P5 also removes raw capability/session ids from structured daemon telemetry and
HTTP trace targets. Those surfaces use a non-secret one-way correlation value,
and ffmpeg receives an independent scratch-directory id rather than the bearer
UUID. Captured command and stderr fixtures prove that their emitted messages
replace both a raw UUID and a complete capability URL before logging; static
use coverage retains the correlation helper on the other session log fields.

DELETE first performs the same bounded active-route admission as every other
capability path, so random UUIDs are served from the negative cache instead of
amplifying writes. An admitted capability then calls `end_session` on the
authoritative state machine. That CAS
marks the incarnation ended and invalidates renewal/takeover before returning;
stopping the observed worker is best-effort cleanup. Repeated deletes are
idempotent, and a delete racing takeover resolves to ended without a replacement
child remaining alive.

Proxying is the compatibility baseline for Safari, Apple TV, Android, Plex
clients, and a reverse proxy with no session awareness. A later 307 path is
allowed only for clients that already carry the node list and have passed the
same interruption corpus.

### 7.3 Takeover publishes one new generation after a fenced claim

Each owner node submits at most one bounded consensus transaction every two
seconds containing renewal plus both frontiers for all of its changed sessions.
Playlist and segment requests never write consensus state. The batch validates
each incarnation/owner/epoch independently, so one stale member cannot reject
the others. After expiry, voters run bounded takeover offers from the persisted
normalized contract. A candidate must prove exact pipeline/source/scratch
eligibility and hold a short local admission reservation before it may call
`claim_session`; losers release or expire their reservations. Only that eligible
candidate can CAS the active incarnation to the next owner epoch. It restarts
one complete segment before `fetched_through_ms`, starts numbering at the
replicated `media_sequence`, emits one discontinuity, and increments
`discontinuity_sequence`.

The old prefix is sequencing metadata, not proof that its bytes survived. The
replacement playlist advertises only overlap and new-generation objects present
on the survivor (or on a separately verified shared holder). fMP4 creates a
generation-specific init URI and `EXT-X-MAP`; it never overwrites an init object
a client may have cached. With the old node and disk absent, every URI in every
newly served playlist must still be retrievable.

Every durable frontier/cache-location pointer publication compares the owner
epoch in the same transaction. Playlist and segment objects use immutable
generation URIs; serving them checks the locally tracked epoch and successful
renewal deadline without adding a consensus write. If the old owner wakes after
`SIGSTOP`, its next write/serve is rejected and it kills its child. No URI may
name different bytes at two points in one session lifetime.

Renew uncertainty immediately stops new playlist/segment publication and the
mutable child, no later than the owner's locally tracked lease deadline. A
longer readiness or process-shutdown grace applies only to read-only work that
cannot conflict with a successor.

Direct play takeover is a range retry against the same source snapshot. Remux
and transcode takeover use the same owner/epoch machinery but build their own
replacement child. The web client consumes the proven server response first;
Apple and Android follow only after the web corpus is green.

### 7.4 Shared cache has storage identity and distributed reader pins

P6 migrates producer-keyed locations to storage-keyed locations. A local root
gets `storage_id = node:<node_id>:cache`; a verified shared root gets a stable
id derived from cluster id plus the operator's shared id. Existing locations
migrate one-for-one to their producer's local storage id.

```sql
CREATE TABLE cache_storage_members (
    storage_id          TEXT NOT NULL,
    node_id             TEXT NOT NULL,
    storage_class       TEXT NOT NULL CHECK (
                            storage_class IN ('local', 'shared')),
    verified_at_ms      INTEGER NOT NULL,
    verification_state TEXT NOT NULL,
    PRIMARY KEY (storage_id, node_id)
) STRICT;

CREATE TABLE cache_consumer_pins (
    storage_id       TEXT NOT NULL,
    recipe_hash      TEXT NOT NULL,
    generation_id    TEXT NOT NULL,
    consumer_kind    TEXT NOT NULL CHECK (
                         consumer_kind IN ('media_session', 'offline_package',
                                           'offline_download')),
    consumer_id      TEXT NOT NULL,
    consumer_epoch   INTEGER NOT NULL,
    expires_at_ms    INTEGER NOT NULL,
    PRIMARY KEY (
        storage_id, recipe_hash, generation_id, consumer_kind, consumer_id)
) STRICT;
```

The cache-location key and APIs become
`(recipe_hash, storage_id, generation_id)` with member lookup separated from
producer identity. Pin acquisition and location validation are one transaction:
it inserts/renews the typed consumer pin only if that exact generation remains
complete and current. Failure forces routing fallback. Media sessions renew
one pin in the node's existing owner-liveness batch; they do not write per
segment. Offline package creation and active downloads use the same typed pin
contract, so shared GC cannot invalidate any durable consumer. Exactly one holder of
`shared-cache-gc:<storage_id>` may delete shared generations, and only after
excluding live pins for the exact generation in the same fenced transaction
that retires its location. Pin-acquire and retire therefore serialize on the
same generation identity. Filesystem deletion follows pointer retirement and
uses immutable generation paths. Shared deletion stays disabled during rolling
activation until every voter and offline path supports pins; local LRU behavior
remains process-local.

The node-local TOML surface is
`cluster.shared_cache_dir`/`cluster.shared_cache_id`, deliberately under the
forward-compatible `[cluster]` section rather than strict `[storage]`. Older
binaries ignore these keys on rollback. The directory is never written to the
replicated settings store; peers see only storage id and verification state.

## 8. Milestones — one invariant per mergeable PR

### 8.1 P0 — land this contract and its measurement manifest

Add this document to the README reading path and record the benchmark
scenarios/metrics that later milestones must populate. Resolve adversarial
review findings in the same PR; a design finding deferred without a named
milestone is unresolved.

**Acceptance:** documentation links resolve · every milestone has a runnable
or observable gate · `git diff --check` passes · PR CI is green.

### 8.2 P1 — implement the backend-neutral lease primitive

Add `CoordinationStore`, SQLite and Hiqlite schemas/implementations, the
monotone release rule, `FenceRejected`, and backend-neutral contract tests.
Do not wire scheduler behavior yet. This slice may proceed before §2.2 if it
avoids their files.

**Acceptance:** PR CI proves both backends agree on acquire · held · renew ·
release · expiry takeover · monotone fence · stale renewal; the real-process
cluster harness proves two voters racing after expiry produce one winner.

**Delivered:** `CoordinationStore`, exact revision-bound tokens, and matching
SQLite/Hiqlite contracts landed before scheduler behavior changed.

### 8.3 P2 — fence singleton scheduler work

Acquire named leases at the common scan/refresh/probe/provider/genre/candidate
execution boundaries used by scheduled, startup, manual, and integration
triggers. Add transaction-level fences to every durable publishing method.
Keep telemetry prune, local cache cleanup, and artwork byte materialization
local. Generalize shared/provider artwork scheduling only after PR #490's
rules are present.

**Acceptance:** pause an owner past TTL, let a successor acquire, resume the
old process, and prove its next publication is rejected; three simultaneous
scheduler ticks produce one scan/provider pass.

**Delivered:** the common daemon boundaries use these resource names and the
90 s / 30 s policy from §4.4:

| Work | Resource | Publication rule |
|---|---|---|
| Full, refresh, startup, manual, and targeted scans | `scan:library:<id>` | Item, file, metadata, root reconciliation, and completion stamps are fenced |
| Scheduled and manual probe repair | `repair:probe` | Every repaired file upsert is fenced |
| Artwork retry and manual artwork refresh | `provider:artwork` | Provider metadata is fenced; downloaded/generated image bytes stay local |
| Title logos | `provider:title-logos` | Each row is fenced to the TMDB id it was asked for; image bytes stay local |
| Genre backfill | `provider:genres` | Item patches, cursor, and disarm stamp are fenced |
| Pre-transcode candidate pass | `candidate:pretranscode` | Candidate claim/touch/complete/forget and generation paths are fenced now; P3 replaces the singleton executor with per-worker queue fences |

The daemon HTTP paths and the `refresh-metadata` maintenance command use the
same boundaries. Renewal loss cancels the running pass; speculative production
passes that signal through the producer's existing checkpoint-and-terminate
path so an expired owner does not keep an encoder busy.

Telemetry retention, transcode scratch cleanup, and local cache eviction keep
running per node. Their last-run keys include the stable node id so one voter's
local cleanup cannot suppress another's. A targeted request that encounters a
remote scan owner remains queued and retries acquisition. Every waiter retains
its own terminal request record and caller-supplied metadata hints; none is
treated as a successful no-op or discarded because another waiter names the
same path. The per-library waiter queue is bounded, and same-path waiters share
one canonicalized physical scan/enrichment pass before their individual hints
and statuses are published.

### 8.4 P3 — turn pre-transcode candidates into a distributed queue

Add `pretranscode_jobs`, singleton candidate enqueue, worker claim/renew/yield/
complete, and node-local cache publication. Reuse the existing producer,
admission lane, checkpoint parts, and stop control. Do not add shared cache or
live placement in this PR.

**Acceptance:** three idle workers claim distinct whole-title jobs; a killed
worker's node-local job restarts elsewhere; incompatible workers cannot claim
it; a stale worker cannot publish; location plus ready state is atomic; source
deletion cancels it; eviction re-enqueues it; the generation manifest detects
a corrupt requested object without an offer-time full walk; one live start preempts
speculative work inside five seconds; the resulting local cache hit starts
with no ffmpeg child.

**Delivered:** SQLite v24 and replicated schema v9 add the bounded
`pretranscode_jobs` queue. The existing `candidate:pretranscode` singleton now
does only immutable source ranking and fenced enqueue; every voter
independently claims the highest-priority row its decoder, encoder family, HLS
contract, tone-map, output-grade, and scratch capabilities satisfy. The
generation key includes normalized audio/subtitle preferences as well as the
requested encoder and rate-control policy. Job leases last 30 s and renew every
10 s; an in-flight renewal is raced against the exact local expiry and
self-fences if consensus has not answered in time or its response arrives on
the deadline. Each claimant opens/stats the immutable source snapshot before
ffmpeg; an unreadable mount is a bounded node-local refusal, not a global
failure attempt. Claim takeover advances a row-local fence, completion checks
the exact source generation and fence, and the ready state plus node-local
cache location commit in one transaction.

Yielded work keeps a job-stable staging identity on its current node, so the
existing numbered-part checkpoint resumes there. A different node that takes
over receives the durable staging identity but starts from zero because the
bytes never travelled; its final generation path includes the new fence. Queue
staging is now part of cache housekeeping's fail-closed ownership inventory,
so a sweep neither deletes live checkpoints nor preserves a predecessor's
abandoned copy after takeover. Queue-shaped staging and final paths are
reconciled from the authoritative queue inventory even after a restart with an
empty cache-location inventory. Publication holds both recipe-eviction and
final-path guards through fenced completion. Empty queue polls only remeasure
free space and attempt a cheap claim; producer-enabled nodes separately
rate-limit one bounded local cache sweep to every 15 minutes even when the
queue stays empty, while the normal cleanup schedule remains a backstop.
Source deletion cancels active rows, and local
eviction makes a formerly ready dedupe key eligible again. Missing ready
locations and old terminal history are pruned under the singleton enqueue
fence, with hard active/total admission ceilings.

Every new distributed generation carries a bounded authenticated object
manifest. Cache offer/start reads only that small file; playlist and segment
handlers authenticate the exact bytes or file handle they return. Scheduled
housekeeping rotates presence heartbeats through at most 128 locations and
deep-verifies as many as 4,096 objects under one 132 MiB plus two-byte
EOF-probe physical-read ceiling and a two-second wall-clock ceiling. It
durably sorts the location that consumed deep I/O behind presence-only peers,
so one maximum-sized object cannot monopolize later passes. It persists object cursors in
one backend batch, yields between objects when playback arrives, and removes
only the exact corrupt location before orphan cleanup may touch its bytes.
Unsafe relative paths are invalidated without filesystem deletion. Offline
leases fail coherently when their exact authoritative generation is removed;
a stale reader cannot fail a package after a replacement wins the location
race. The fenced digest is stored with the cache location, so replacing both
bytes and their self-declared manifest cannot manufacture a valid generation.
Legacy local cache entries remain readable without a manifest. Production
still uses the shipped background admission lane, five-second live handoff,
track/recipe selection, stop control, and cached-session path with no child
process. Shared cache, remote offers, and live placement remain deferred to
P4–P6.

### 8.5 P4 — publish media snapshots and bounded offers

After PR #420, refactor its peer client into a shared authenticated transport,
add snapshot polling and offer fan-out, and expose placement diagnostics without
changing which node starts a session. This isolates observation from action.

**Acceptance:** forged/stale signatures fail · snapshots expire · one slow
peer cannot exceed the 200 ms offer budget · heterogeneous fixtures reject an
incapable idle node and prefer a byte-verified cache holder · scratch-full,
stale-source, and saturated-egress nodes do not win.

**Delivered:** voter requests now bind sender, target, timestamp, random nonce,
method, normalized route, and raw-body digest to the durable node key; a
bounded per-sender window rejects replay of an already accepted signed nonce
without conflating identical concurrent requests. The daemon polls
privacy-safe capability snapshots every ten seconds, gives each response only
the remainder of its signed fifteen-second lifetime, and collects only reachable
peers immediately under one common bounded transport deadline, so failed early
peers cannot starve a healthy later voter. Successful snapshots are marked
`Cache-Control: private, no-store`. The daemon shortlists heterogeneous peers
from memory and collects non-reserving offers under one common 200 ms deadline.
Admin diagnostics expose the directory and ranked reasons, while the live start
path remains unchanged. A cache advantage requires the exact complete
generation's fenced manifest and verified VOD playlist. Cache scratch capacity
is sampled by one non-accumulating background OS worker and expires fail-closed,
keeping a hard cache mount and an indefinitely stale positive result out of the
async offer deadline. When a reachable remote candidate exists, tracked child
processes refresh command-safe absolute projections of both absolute and
cwd-relative library roots under one common deadline. Probing `root/.` forces
command-line symlinks to resolve to directories. A timed-out probe is signalled
but remains registered until the OS confirms exit; the fixed global process
bound reserves one complete configured generation beyond the root limit, so
one retired generation cannot block its replacement. Offer
fan-out consults only that age-limited signal, replicated media facts, recent
file availability, local capacity, and local cache bytes, so an offer never
opens a candidate source path. Requested audio and subtitle indices must exist
in the exact replicated file snapshot before a node can answer eligible.

### 8.6 P5 — place and proxy new HLS sessions

Add cluster-wide session idempotency, remote start, owner lookup, and streamed
playlist/segment/status/delete proxying. Implement the bounded three-second
per-owner batch that renews session liveness; it need not publish takeover
frontiers yet. Keep failover disabled: an owner that actually expires still
produces the existing terminal error until §8.8. At drain start, a node stops
offering immediately, cancels unused reservations, and adds owned sessions and
active reservations to PR #490's removal barrier. P7 may transfer sessions;
P5 safely refuses removal until they end.

**Acceptance:** a request entering a GPU-less node starts on the capable node;
six simultaneous starts consume free slots across three two-slot workers before
any capacity refusal; segment bodies stream without full buffering; a repeated
request returns the persisted response for one user/session while conflicting
fingerprints and cross-user playback ids retain their semantics; legacy POST
and GET starts without request ids still work; client identity spam remains
bounded; forbidden proxy headers and raw capability ids never cross or enter
logs; authoritative delete wins against a concurrent
start and reaches the worker; healthy sessions remain live beyond the lease;
a draining node receives no starts and cannot be removed while it owns one.

**Delivered:** new HLS sessions rank eligible offers, start locally or through
exact-auth peer control, activate one durable owner, and stream typed relay
responses through any ingress. Twelve-second owner leases renew in bounded
parallel batches; work without the complete renewal window and every
commit-unknown result self-fence the exact worker. Stale durable settlement is
deduplicated and capped, and removed or exhausted Hiqlite lease owners cannot
activate through a retained row. Public and peer starts share one bounded wire
contract; local and remote worker responses pass the same validation. All
placement, owner-assignment, activation, reconciliation, lookup, and renewal
waits have explicit deadlines, and the remote worker's activation watcher
strictly outlives the complete ingress timeline. Fenced workers stop renewing
even while child teardown waits on a transition lock. SQLite route/inventory
lookups use the read pool, while active/negative route caching bounds Hiqlite
read pressure. Stale-session settlement attempts also time out and release
their in-flight tracking state into the same fixed 64-slot retry boundary.
Failed attempts use a 30-second exponential backoff capped at five minutes,
and retry state is retained only while the durable route remains visible. This
allows an idempotent later retry after an unknown commit result without queuing
another uncancellable Store operation on every three-second lease tick. A due
retry converts its exact retained slot back to in-flight before any fresh stale
row is admitted, so route ordering cannot expand the shared boundary.

Remote placement remains an explicit cluster-wide opt-in. An admin enables it
with `PUT /api/v1/settings` and
`{"cluster_media_pool_enabled": true}`; the write is refused until every
committed voter is reachable with a fresh current-protocol snapshot, while
disabling always succeeds. `GET /api/v1/cluster/media` reports
`remote_placement_enabled`, `remote_placement_rollout_ready`, and
`remote_placement_ready` separately so operators can distinguish policy from
rollout health. Every actual start rechecks both the replicated setting and
the all-voter gate.

### 8.7 P6 — add verified shared-cache roots as an optional fast path

First ship local-holder routing. Then add the storage-id migration,
`cluster.shared_cache_dir`/`cluster.shared_cache_id`, an authenticated two-way
canary proof that nodes see the same writable filesystem, distributed pins,
and fenced shared GC. Extend P5's owner-liveness batch with typed pin renewals.
A path string alone is not proof of a shared mount. The
canary is an admission proof, not a permanent guarantee: every serve still
validates named bytes. Runtime `ENOENT`, I/O, or identity failure disables
shared classification, marks the location suspect, and falls back to a verified
holder or production until a later canary passes.

**Acceptance:** a node that did not produce an entry serves it from the shared
root without proxying; mismatched or missing mounts fail the canary and fall
back to local-holder routing; a remote reader's session pin prevents deletion;
offline package/download pins also prevent deletion; pin acquisition racing GC
has one winner; loss after startup disables shared classification; rolling
rollback ignores node-local keys safely.

**Delivered:** SQLite v26 and replicated schema v11 add storage/generation
identity, verified storage membership, and typed consumer pins while retaining
the legacy producer key for rolling writes. Every voter proves a configured
mount with an authenticated two-way canary before direct reads or portable
publication; manifest-fenced local generations remain ready if that copy fails.
Media-session owner renewals extend exact pins, supersession/end/maintenance
release them, offline package and download lifecycles pin transactionally, and
lease-fenced GC serializes retirement against pin acquisition. Runtime shared
I/O or integrity loss marks membership suspect and returns routing to verified
node-local holders until a later canary succeeds.

### 8.8 P7 — implement web session takeover

Extend the existing owner-liveness batch with frontiers/sequence state,
self-fence on renewal loss, run eligible-survivor placement, claim on that
survivor, and stitch the replacement generation. Add web node-list retry only
after proxy takeover passes.

**Acceptance:** direct play resumes by a byte-correct range retry against the
same source snapshot. For copy-remux and transcode, including owner loss during
a segment response, decoded media resumes within ten seconds with exactly one
HLS discontinuity, monotone progress, a generation-specific fMP4 map, no reused
URI with different bytes, and every newly advertised URI retrievable after the
old disk disappears. An incapable survivor cannot claim; delete racing takeover
leaves no replacement child; 80 concurrent sessions stay within the named Raft
budget.

**Delivered:** owner renewals now publish bounded monotone produced, fetched,
and next-sequence frontiers. Expired active routes remain recoverable for one
minute and eligible survivors start a bounded-overlap provisional worker before
an exact owner/epoch/lease CAS advances the fence. The winner retains the
stable public session bearer, starts at the next unused segment sequence, uses
a generation-specific fMP4 map, and publishes exactly one HLS discontinuity;
losers stop their provisional workers. The separately gated rollout is off by
default, requires effective P5 placement readiness, and disabling placement
also disables takeover. Direct-play range delivery remains stateless through a
healthy ingress.

**Not delivered, and not claimed:** the ten-second budget above. Detection
cannot begin before the owner's lease expires, and P5 shipped
`LEASE_TTL_MS = 12_000` / `LEASE_INTERVAL = 3 s` rather than the 6 s/2 s §4.4
specifies. Abrupt owner loss is therefore observed 9–12 s later, before any
takeover work starts; add the two-second contest tick and the eight-second
takeover deadline and the floor is above ten seconds by construction. P7 does
not retune those constants — they govern every fenced singleton, not just
media sessions, and moving them belongs with a measurement rather than with
this milestone, which is operations and client consumption rather than lease
tuning. It is the one acceptance clause this plan leaves open: either §4.4's
values are adopted and measured, or §8.8's number is amended to the one the
constants permit. Nothing else in P0-P8 depends on which.

Four implementation facts the contract above does not fix, recorded because
they constrain anything built on top:

- **The epoch sequence range is a million wide, and bounded.** "Starts
  numbering at the replicated `media_sequence`" is a floor, not the value: the
  successor starts at `max(media_sequence, owner_epoch × 1,000,000)`, so no
  epoch can name a URI another epoch used even for segments the expired owner
  produced after its last successful heartbeat. The ceiling is ffmpeg's — the
  HLS muxer carries the segment number through a C `int`, so a floor above
  `i32::MAX` is truncated into a negative filename that nothing will serve.
  A takeover whose floor would cross that line is refused rather than
  published.
- **A generation-specific init object is `init-e{epoch}.mp4`.** Epoch 1 keeps
  the historical `init.mp4`, so no existing URL changes meaning. Every
  filename allowlist, exact-codec probe, and Apple tier rewrite recognises the
  generation form, because a URI advertised in `EXT-X-MAP` that the serving
  path will not return is worse than no failover at all.
- **A session a successor may republish serves the typeless sliding shape from
  its first response.** A replacement playlist renumbers and drops the
  predecessor's prefix, which RFC 8216 §6.2.1 forbids an EVENT playlist from
  doing. Changing shape at failover would break the invariant on exactly the
  client the acceptance corpus ends with, so the shape is chosen once, at
  creation, from whether takeover is enabled — and recorded on the recipe, so
  a session that predates the switch being turned on is refused a takeover
  rather than having its semantics changed underneath a running player.
- **A successor overlaps one whole segment of its own shape, not a fixed
  margin.** `fetched_through_ms` advances to a segment's end when the client
  *requests* it, so an owner lost mid-response has published a frontier ahead
  of what the viewer holds — by up to `COPY_SEGMENT_MAX_SECS` on a remux. The
  overlap is that segment plus two seconds; the cost is media the viewer sees
  twice across the discontinuity, which is the right side of the trade against
  media nothing ever produces.

### 8.9 P8 — finish operations and native-client consumption

Add load-balancer/keepalived/Kubernetes routing examples, cluster media status,
documentation for the shipped rolling-drain barrier, and backup implications.
Then implement the same node-list
retry semantics in Apple and Android without translating node loss into their
codec-compatibility fallback ladders.

**Acceptance:** PR CI plus the named physical-device corpus passes; one-voter
mode retains the same routes and no peer polling; an operator can explain every
placement, proxy, queue, fence rejection, and takeover from Settings/metrics.

**Delivered:** `GET /api/v1/cluster/ingress` publishes at most eight reachable
node-specific origins to a signed-in caller. It is its own route rather than a
field on `/api/v1/server` because that endpoint is what a client uses to
identify a server it has not decided to trust — it is probed without a
credential, and the cluster's topology is not something an anonymous prober
should enumerate. Apple and Android retry the unchanged media path through
those origins on an explicit transport-failure allowlist, without moving the
account origin and without consuming a codec/HDR fallback; a candidate whose
scheme is weaker than the session's own is refused, because the account
credential travels with the retry. Cluster media diagnostics expose
placement/takeover policy, effective readiness, active local sessions, and
per-node capacity snapshots; takeover outcome counters and duration histograms
are exported to Prometheus. Concrete HAProxy, keepalived, and Kubernetes
routing examples use `/readyz`, and the operations runbook defines sticky
routing, one-voter drain/re-admit, permanent-leave separation, and the exact
backup/restore boundary.

**Not delivered:** the acceptance sentence's Settings surface — the operator
reads placement, takeover and fence outcomes from the admin
`/api/v1/cluster/media` JSON and from `/metrics`, not from the web UI. The
named physical-device corpus and the eighty-session Raft budget remain
unmeasured here; both need hardware this milestone did not run on. And
`local_active_sessions` counts transcode and remux sessions only, so it is a
drain signal for those and not for direct play.

**Follow-up:** the Settings surface this section did not deliver is specified in
[CLUSTER-FEATURE-VISIBILITY.md](CLUSTER-FEATURE-VISIBILITY.md): a cluster feature
registry, per-node outcome counters, `GET /api/v1/cluster/features`, activity
roles and an admission-capacity card.

## 9. Failure behavior — degraded must remain correct

| Failure | Required behavior | Forbidden behavior |
|---|---|---|
| Peer snapshot/offer timeout | Exclude that offer; use another eligible node or the existing local refusal | Wait indefinitely or guess the peer is capable |
| Selected capacity changes | Try each remaining offer at most once inside one overall deadline | Retry a node twice or retry forever |
| Source path missing on candidate | Reject live production there; a verified complete cache may still serve | Treat a replicated path as proof of a mount |
| Quorum lost | Fail readiness; stop mutable serving immediately on renewal uncertainty and no later than the local lease deadline; grace only read-only shutdown | Continue serving mutable session state as if writes succeeded |
| Lease owner paused | Successor takes higher fence; old owner is rejected on resume | Accept both because their wall clocks disagree |
| Cache row exists but bytes do not | Mark the location suspect, try a verified holder or live production | Return a playlist that will 404 on its next segment |
| Shared-root canary fails | Disable shared classification on that node and retain local/proxy behavior | Join paths with the same spelling and assume the storage is shared |
| Mixed protocol versions | Exclude incompatible peers and refuse unsafe rolling activation | Send a newer recipe/session shape and hope unknown fields are ignored |
| Owner dies mid-response | Retry/proxy to the new owner and preserve sequence semantics | Reuse the old segment URI for replacement bytes |

## 10. Observability — every optimization explains itself

Add bounded labels only; node ids and reason enums are bounded by cluster size
and code vocabulary, while session/file/title values never become labels.

```text
plurx_cluster_media_placement_total{reason,method,remote}
plurx_cluster_media_offer_seconds
plurx_cluster_media_offer_failures_total{reason}
plurx_cluster_proxy_active
plurx_cluster_proxy_bytes_total{kind}
plurx_cluster_proxy_failures_total{reason}
plurx_cluster_job_leases{kind}
plurx_cluster_fence_rejections_total{kind}
plurx_pretranscode_jobs{state}
plurx_pretranscode_takeovers_total
plurx_media_session_takeovers_total{method,outcome}
plurx_media_session_takeover_seconds{method}
plurx_media_session_batch_size
plurx_media_session_batch_commit_seconds
plurx_media_session_wal_bytes_total
```

The activity/UI projection names ingress node · owner node · placement reason ·
cache scope · proxy yes/no. A healthy shape is explainable: “entered through
node A, cache hit on node C” is useful; “cluster optimized” is not.

## 11. Upgrade and rollout — compatibility before cleverness

1. **Schema-only lease support first.** The first schema step adds coordination
   tables without changing peer HTTP. Re-verify the then-current replicated
   schema number and add an explicit previous-version migration; do not assume
   `v8` remains current after the lease primitive lands.
2. **Protocol bumps follow wire changes.** Media snapshots/offers/session RPCs
   bump the cluster protocol. A node advertises compatibility before it may
   receive work.
3. **Feature activation is cluster-wide.** `cluster.media_pool_enabled` defaults
   off through observation-only §8.5, then may be enabled only when every voter
   supports the protocol. One-node mode behaves exactly as today.
4. **Placement and takeover have separate switches.** Placement may ship while
   takeover remains dark; a failed owner then follows the existing terminal
   behavior rather than a half-implemented splice.
5. **Rollback never reads newer session/queue rows with an older binary.** The
   maintenance window and marker rules in OPERATIONS apply. Mixed-version
   routing is refused instead of silently downgrading a session contract.

Configuration introduced by this plan:

| Key | Scope | Default | Meaning |
|---|---|---|---|
| `cluster.media_pool_enabled` | replicated policy | `0` | Enable remote offer selection and start forwarding after every voter is compatible |
| `cluster.session_takeover_enabled` | replicated policy | `0` | Enable owner lease expiry and replacement generation after the failover corpus passes |
| `cluster.shared_cache_dir` | node-local config | empty | Optional completed-cache root mounted on multiple nodes; `PLURX_SHARED_CACHE_DIR` is the environment equivalent |
| `cluster.shared_cache_id` | node-local config | empty | Operator-chosen identity confirmed by the two-way canary; `PLURX_SHARED_CACHE_ID` is the environment equivalent and same path text is insufficient |

Shared paths remain node-local configuration; secrets and filesystem layout
never enter replicated settings.

## 12. Non-goals — the first release stays whole-title and LAN-shaped

1. **Do not split one encode across nodes.** Whole-title queue parallelism uses
   every GPU without PTS reset, audio join, and cross-worker muxing seams.
2. **Do not replicate cache bytes through Raft.** Consensus is for ownership
   and publication facts, not multi-gigabyte regenerable outputs.
3. **Do not make shared cache mandatory.** Local NVMe plus owner routing is a
   complete supported mode and often the lower-latency one.
4. **Do not require byte-identical mixed encoders.** Takeover changes generation
   at an explicit discontinuity; node-local recipe hashes stay honest.
5. **Do not place direct play by CPU load.** Direct bytes are storage/network
   work; a GPU score is irrelevant.
6. **Do not expose peer addresses or cluster credentials through public status.**
   Public clients receive the deliberately designed node-list contract only.
7. **Do not turn placement into adaptive quality.** This plan chooses a worker
   for the already-decided output contract; Performance II owns rung changes.

## 13. Delivery discipline — review and CI are part of the implementation

Each milestone uses a fresh branch from updated `origin/main`, one or more
cohesive commits, and one PR. Behavior and its documentation land in the same
commit. Before opening or updating a PR:

1. run an independent adversarial agent review against the diff and the
   contracts in this document;
2. fix every correctness, safety, security, compatibility, and missing-test
   finding or record the exact later milestone that owns it;
3. run only cheap non-duplicative local hygiene (`cargo fmt --all -- --check`
   when Rust changed · `git diff --check` always);
4. let PR CI run the test matrix once, inspect the first causal failure, fix
   it, and avoid rerunning unchanged green work locally;
5. watch the required checks through the aggregate gate, then merge only when
   green and mergeable.

No later milestone starts from an unmerged predecessor branch. This keeps the
sequence reviewable and prevents a passing stack from hiding which invariant a
commit actually introduced.
