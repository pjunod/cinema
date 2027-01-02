# Transport-recovery resource contract — the decision

**Status:** decided and built — Option C as a connection ledger (§0.8,
2026-11-29): sockets, tasks and Raft streams in use are exact at every
cycle; threads keep Option A's envelope with the trend and step tests
(§0, §0.7) ·
**Decides:** what the campaign's resource check asserts · **Companion to:**
[TRANSPORT-RECOVERY-RESOURCE-BASELINE.md](TRANSPORT-RECOVERY-RESOURCE-BASELINE.md)
(the measurement) · **Written:** 2026-09-08 · **Decided:** 2026-09-08

§0 is what was chosen and why it differs in one respect from §4 as first
written. §1–§10 are kept as the record the choice was made from. The
diagnostic work that made the choice visible is on `main` — `cd75fd4d` (#98),
`ca198da7` (#100), `4036e8dc` (#121) — and the per-cycle log line from #123
lands with the same change as §0.

---

## 0. What was decided

**Option A, with the comparison made between the two halves of the campaign
rather than between its first and last cycle, and at both edges of the range
a resource moves in rather than at one point.** Option C stays open as the
follow-up that makes `idle` honest; nothing here depends on it. Option B was
not taken.

### 0.1 Why not §4 exactly as written

§4.1 asserts "the last recorded cycle's counts do not exceed the first
recorded cycle's, margins at zero". That is two samples of the same two-state
range §2.3 describes. The drain lands each sample high or low; cycle 1 low and
cycle 20 high reads as +3 sockets on node 1 at zero margin — the same false
positive as today, drawn twice per campaign instead of forty times. The
measured series alternates strictly (low, high, low, high), which would put
cycles 1 and 20 on *opposite* sides every time. §4.3's arithmetic is right
about a leak; it is wrong about the noise, because a single sample carries
the full noise amplitude however far apart two samples are.

A statistic over a *window* does not. Ten samples of a series that visits
both of its states every few cycles contain both states, so the minimum of
ten is the low state and the maximum of ten is the high state, whichever
cycles happened to land where. A leak moves both. So the assertion is on the
band each resource moved in — its **envelope** — over each half of the
campaign:

> For each node and each resource, neither the floor nor the ceiling of the
> *closing* half of the campaign exceeds the floor or ceiling of the
> *opening* half by more than that resource's allowance.

The series is the warmup baseline (cycle 0) followed by the twenty recorded
cycles. The opening window is the first half rounded up — cycles 0..=10 —
and the closing window is cycles 11..=20. The two edges catch different
leaks: one that starts early adds every cycle and lifts the closing *floor*
by ten or more; one that starts after the opening window never lifts the
closing floor (its first cycles are still at the old floor) but puts most of
the closing window above anything the opening half showed, and that is the
closing *ceiling*.

The two edges are not the same kind of number, and the ceiling is defined
accordingly. The floor is a resting state — one sample of it is evidence.
The ceiling is whatever was still in flight when the sampler looked, and
§2.2's own table shows it is not one value: node 1's owned tasks sat at 35
on one high-side cycle and 34 on the next. A raw maximum at zero allowance
would fail the campaign on that alone. So the **closing ceiling is the
fourth-highest sample of the closing window**
(`RESOURCE_CEILING_SUSTAINED_SAMPLES`): a count that three cycles reached
and seven did not is a spike — a replacement connection during one
recovery, a slower drain on one cycle, a blocking thread that had not idled
out — and a leak is not a spike. On a flat series a leak from cycle 13
puts eight samples above the opening ceiling and its fourth-highest is five
over, and one socket leaked at cycle 15 and never released puts six samples
one over. On the series the lane actually samples the bar is the drain's
high state, so only high-side samples after the leak count, and the
boundary sits earlier — §0.2 states it against that series. The opening
ceiling is the plain highest of cycles 1 through 10, so a spike there
raises the bar for the closing window rather than lowering it (and, by the
same token, widens what a late leak can hide under). The warmup baseline,
the one number in the artifact that nothing recomputes, bounds the floor
only. The artifact records the order statistic
(`closing_ceiling_sustained_samples`) beside the window sizes, so a reader
recomputing the halves knows which number the closing ceiling is.

### 0.2 The allowances, and what each one hides

| resource | allowance | why, and the boundary |
|---|---|---|
| sockets | **0** | the drain is one connection per peer, and a ten-cycle opening window holds both of its states; a per-peer transport that stops being released is +10 at the floor. At the ceiling, on the alternating series the lane samples, only high-side samples after a late leak clear the opening's high state, so four of them are needed: **a single connection leaked by cycle 13 is caught** in either phase of the alternation (by 14 in one of them), one leaked from cycle 15 on is the documented miss; **a per-cycle leak from cycle 15 or earlier is caught**, cycle 16–17 depends on the phase and the node's amplitude, and from cycle 18 on it is missed. A spike in the opening half raises the bar by its own height and widens that gap. That is the limit of a sustained statistic on this signal, and the alternative was a ceiling that fails on one sample |
| owned async tasks | **0** | same shape, same reasoning, same boundary |
| threads | **2** | §2.3 and §5.3: threads jitter with no recovery in flight, and the floor is not seen on every cycle; two is the widest measured swing. A thread leaked every recovery is +10 at the floor; one every third recovery lifts the closing floor by three and is caught; **one every fourth recovery or slower hides** inside the allowance at both edges. The per-cycle check could not see a leak that slow either, because it never finished a campaign |

**Idle threads are not counted (runs 19856, 19982, 22800 and 23039).** Several
campaigns gained three or four threads and then stopped. The threads that can
grow in a node are Tokio's blocking pool. Tokio keeps an idle blocking thread
for 10 s, and every small task wakes one idle thread and restarts its wait.
Steady work can therefore hold the count at an earlier peak, and a stall on a
busy host raises that peak. That was first read from Tokio's source; the
campaigns before and after the change support it. The stall was not measured.

| campaign | idle threads kept | leader (node 1) | node 2 | node 3 | node 4 (restarted) |
|---|---|---|---|---|---|
| 23039 learner, failed on node 2 | 10 s | 16–18 | 10–14 | 10–13 | 11–12 |
| 23064 voter, passed | 10 s | 17–18 | 10–13 | 10–13 | 11–13 |
| 23064 learner, passed | 10 s | 16–19 | 11–12 | 12 | 11–14 |
| 23100 voter, passed | 250 ms | 13 | 10 | 10 | 10–11 |
| 23100 learner, passed | 250 ms | 13–16 | 10 | 10–11 | 10–11 |

**How to read it:** thread counts over the baseline and all twenty cycles. The
keep-alive ends only blocking threads that are idle in Tokio's pool. A thread
that is blocked or still working outlives it. With it short, node 2 stays at 10
in every sample, the lowest count run 23039 recorded for it, so the three or
four threads above 10 were most likely idle, not leaked. Passing campaigns
carried them too. The runs are of different commits on a shared fleet, not a
controlled pair, and run 23039 did not record what its threads were doing, so
a thread blocked in that run alone is not ruled out.

- **The change:** the harness's processes keep an idle blocking thread for
  250 ms (`BLOCKING_THREAD_KEEP_ALIVE`), far less than the 3 s between the two
  resource samples. The count is then the threads in use and
  the few that just finished. The value is in the evidence (schema version 4,
  role report 3) and is pinned like the allowances.
- **Threads need not repeat exactly (run 23364).** The count is now the work in
  flight, and in one cycle on a loaded host 20 samples in 60 s never read the
  same twice running on all four nodes, though the last ten agreed on
  everything else. Two identical samples still settle a cycle at once. So do
  five in a row that differ only in threads (`RESOURCE_THREAD_FLOOR_SAMPLES`),
  recorded at each node's lowest in the last three
  (`RESOURCE_THREAD_FLOOR_WINDOW`): a thread left blocked is in all three
  unless it blocked within the last two.
  Sockets, tasks, streams and the leader must still repeat exactly. The five is
  in the evidence (schema version 5, role report 4).
- **Withdrawn:** the rule that passed a rise of up to four threads that stopped
  by cycle 10. A leak of three or four threads that stops now fails again.
- **Differs from production:** plurxd keeps Tokio's 10 s. Only how often idle
  threads are replaced differs, and the campaign does not measure that.
- **Still hidden:** a leak of one thread every fourth recovery or slower, inside
  the allowance, and leaked work that uses a thread only now and then, when one
  of the last three samples misses it. Thread names are still not recorded; Tokio gives its workers
  and blocking threads the same one, so names would not tell them apart.

These replace `THREAD_MARGIN` / `SOCKET_MARGIN` / `OWNED_ASYNC_TASK_MARGIN`
as `THREAD_ENVELOPE_ALLOWANCE` / `SOCKET_ENVELOPE_ALLOWANCE` /
`OWNED_ASYNC_TASK_ENVELOPE_ALLOWANCE`, recorded in the artifact as
`resource_*_envelope_allowance` and pinned by its identity check as before.
This is not §6: nothing per cycle is relaxed, and the socket and task
allowances are exactly where the leak that matters would show.

### 0.3 What it rests on, and the two things that look like a leak

The claim is not "noise cannot move a minimum". It is: if a cycle lands in
the drain's low state with probability *p*, the closing floor misses the low
state with probability (1−*p*)^10, and the sustained closing ceiling clears
the opening ceiling only when the opening's ten cycles never showed the high
state *and* at least four of the closing ten did — *p*^10 · P(Bin(10, 1−*p*)
≥ 4). At the measured *p* = ½ that is 0.1% and 0.08% per node and resource,
about 2% per campaign over the six persistent node-resources of two roles;
at strict alternation, which is what the CI runner's four measured samples
show, it is zero. The two edges fail on opposite hosts. A slow runner that
mostly lands high is exposed at the floor; a fast one that mostly lands low
— lab3 sampled `16/31` on the warmup and cycles 1 and 2, then `19/35` on
cycle 3 — is exposed at the ceiling, and needs four slow drains in the
closing half after none in the opening: at one slow drain in five, 1.3% per
role, about 2.6% per campaign. The other wobble in the record, 34 against 35 owned tasks on node 1's
high side, needs the rarer value four times in the closing half and never in
the opening ten; at one in four it is about 1% per node-resource, and it was
the reason the raw maximum was not shipped. What would move any of these
numbers is a runner whose drain timing *changes between the halves* of a
campaign; the per-cycle print (§0.4) is how the next red says whether it
did, and the first green campaigns are what calibrates them.

Two benign things fail this assertion, and both are visible in the log:

- **The snapshot source moving between the halves.** The leader carries the
  peers' connections (16 sockets on node 1 against 8 on a follower in §2.2).
  If leadership among nodes 1–3 moves at cycle 12 and stays, the new leader's
  floor rises by the difference. The series printed on failure carries the
  source node of every cycle for exactly this reason.
- **Node 4.** It is killed and restarted every cycle, so its twenty-one
  samples are twenty-one fresh processes; nothing can leak *inside* it across
  cycles. Its row is a different claim — that the footprint a fresh target
  comes up with, against the cluster state the previous cycles left, does not
  grow — and it is kept because that is a property of the campaign, not of
  the process.

### 0.4 What moved, site by site

| # | site (§3) | after |
|---|---|---|
| 1 | `wait_for_stable_idle_resources` | readiness is *idle and two identical samples, or five alike in all but threads*; the ceiling term is gone, so a high-side sample no longer burns the sixty-second horizon |
| 2 | `collect_node_resource_evidence` | records `baseline` and `post_quiescence`; the `leaked resources` bail is gone |
| new | `resource_envelopes` · `resource_envelopes_over_allowance` | computed at the end of `exercise_role_campaign` for the campaign and for every smoke, and printed; a rise past the allowance prints the per-node series with the source of each cycle, then fails the role |
| 3 | `validate_cycle_resources` | shape only — four nodes, in order, correctly labelled |
| 4 | `validate_role_campaign` | the no-rebase rule stays; `validate_campaign_resource_envelopes` recomputes the envelopes from the cycles, refuses a recorded envelope that differs, and asks the same question with the artifact's recorded allowances |

`resource_envelopes` refuses, rather than skips, a campaign whose cycle
records are missing, reordered, mislabelled or renumbered, so the offline
check does not depend on the per-cycle checks having run first. The
per-cycle sample is printed as the campaign runs (#123's line), so a failure's
series is in the CI log without a local reproduction.

**The smoke records and prints its envelope but does not fail on it** unless
the closing window holds the ten samples the statistics above are for
(`RESOURCE_ENVELOPE_WINDOW_SAMPLES`): a window of two samples is the coin flip
this change exists to remove, and `transport-recovery-voter-smoke 3` is a
rehearsal of the recovery path, not the leak verdict. Nineteen cycles is the
shortest campaign that asserts.

The artifact gains `resource_envelopes` per role campaign
(`opening_window_last_cycle`, `closing_window_samples`, and each node's
`opening` and `closing` band as floor and ceiling), the same way it carries
`worst_durations` — recomputed and compared by the validator, so the file is
self-proving without the harness. That is a field-set change, so the schema is
**version 2** (`cluster-transport-recovery-v2.json`). No version-1 artifact
was ever produced; the version-1 contract never completed a campaign.

### 0.5 The pinning tests

`transport_recovery::tests` holds 39 (from 31: eleven added, three removed —
the two `one_extra_*_after_quiescence_is_rejected` and the wait report that
named a count over its baseline, which the sampler no longer computes).

Leaks that must fail, and do, naming node, resource, edge and both values:
`a_socket_leaked_every_cycle_is_rejected` ·
`a_thread_leaked_every_cycle_is_rejected` ·
`a_leak_that_begins_late_in_the_campaign_is_rejected` (on a flat series:
onset at cycle 13, caught at the ceiling with the floor untouched, and one
socket leaked at cycle 15; on the alternating series: one connection leaked
at cycle 12 caught and at 15 missed, a per-cycle leak from 15 caught and
from 18 missed — the boundaries in §0.2, pinned both ways; §0.7 replaces the
alternating-series boundaries) · `a_thread_envelope_past_the_allowance_is_rejected` (including
one thread every third recovery, and every fourth as the documented miss) ·
`three_high_closing_samples_are_spikes_and_four_are_a_leak_only_as_a_trend` (and a
baseline written as 99 sockets bounds nothing at the ceiling) ·
`owned_async_task_growth_has_no_resource_slack` — name kept, the Makefile
and `test_contracts.py` pin it; it now proves the sampler records a high
sample rather than refusing it, and that a task floor rising by exactly one
is a leak.

Measured noise that must pass, and does:
`raft_stream_churn_is_not_growth_but_unattributed_sockets_are`, then `the_per_peer_transport_drain_is_not_growth` (§2.2's exact series, both
bands identical across the halves; and the same drain with the warmup on the
high side, landing high every third cycle) ·
`thread_jitter_inside_the_allowance_is_not_growth` ·
`a_single_high_sample_in_either_window_is_recorded_not_rejected` (a lone
spike in either window, unmatched by the other).

The artifact proving itself: `recorded_resource_envelopes_must_match_the_cycles`
(each of the five recorded numbers tampered) ·
`an_envelope_over_incomplete_or_reordered_records_is_refused` ·
`the_opening_window_is_the_first_half_of_the_series_rounded_up` (20 →
0..=10 | 11..=20; smoke 3 → 0..=1 | 2..=3; asserted from nineteen cycles) ·
`every_persistent_source_voter_requires_resource_evidence` ·
`persistent_source_resource_baselines_cannot_be_rebased_between_cycles` ·
`schema_is_closed_and_valid_draft_2020_12`.

### 0.6 What is still true

`RESOURCE_CLEANUP_HORIZON`, `RESOURCE_SAMPLE_INTERVAL`,
`RESOURCE_STABLE_SAMPLES` and the one warmup cycle are unchanged. The `idle`
predicate is still `operation_owns_work`, and it is still wrong on its own
terms — Option C. The campaign stops being broken by it; nothing else that
reads it gets better until C is built, and C is also what would let the
windows shrink and the boundaries in §0.2 tighten with evidence.

### 0.7 Amendment, 2026-11-23 — a rise is a leak only when it trends or steps

**What failed.** CI run 9084's voter campaign failed `node 4 sockets floor
rose 12 -> 13 (allowance 0); node 4 owned async tasks floor rose 19 -> 22`.
Node 4 is the restarted target. It sampled 12/19 once, at cycle 7 — the cycle
where nodes 1–3 were replacing connections (44/20/20 sockets) — and never
below 13/22 again. No node's series rises: the exact upward-trend p-value of
every node and resource is above 0.38.

**Why the envelope alone cannot hold.** §2.3's two-state drain is not what CI
samples any more. Each hiqlite websocket transport is one socket and three
owned tasks (`raft_server.rs`, `raft_client.rs`, `api.rs`), and the number
open at the sample moves by several connections: node 1 between 23 and 44
sockets, followers between 9 and 20, node 4 between 12 and 16. The envelope's
edges are extremes, and the opening floor is one sample. Reordering run
9084's own cycles at random — the same values, any trend removed by
construction — fails the envelope in 78% of orderings (20,000 shuffles). No
floor statistic fixes that: the second-lowest opening sample still fails
27%, the fourth-lowest 9%, and widening the allowance only trades this noise
for a blind spot of the same size.

**What was decided.** A rise past the allowance is a leak only when the same
node's series of that resource, in cycle order, is also significantly unlike a
series with nothing changing in it. Two exact tests share a family bound of
1/10,000 (`RESOURCE_LEAK_SIGNIFICANCE_DENOMINATOR`), half each:

- **Growth** — `upward_trend_is_significant`: a one-sided rank trend on the
  inversion count. Under "no change" every ordering of the recorded values is
  equally likely whatever their distribution, and the number of orderings
  with each inversion count is the q-multinomial coefficient of the value
  multiplicities, so the p-value is counted exactly in integers, ties
  included.
- **A step** — `step_separation_is_significant`: every sample from some cycle
  on sits above every earlier one by a gap `g`. That puts the largest values
  last, which an exchangeable series does with probability `1/C(n, s)`; the
  p-value is bounded by the sum over the sorted gaps of at least `g`. Ranks
  ignore size, so without this a large one-time leak on a noisy node would
  pass.

Both take their null from the run's own values, so the false-positive rate is
fixed by the bound rather than by a runner's noise, which is what the
envelope alone could never give. The envelope stays the effect size and the
allowances keep their meaning: thread jitter, a warmup plateau and one thread
every fourth recovery still pass on the allowance alone.

| on run 9084's shuffled series | per role campaign |
|---|---|
| envelope alone (before) | 78% fail |
| envelope and (trend or step) (now) | 0.02% fail |

What it catches, by the same shuffles (300 per case), with the leak added to
the sockets and owned tasks of one node:

| leak | node 1 (leader, 23–44) | node 2 | node 4 |
|---|---|---|---|
| one socket every recovery from cycle 1 | 69% | 100% | 100% |
| the same from cycle 9 | 14% | 87% | 100% |
| one every 2nd recovery | 11% | 82% | 100% |
| one every 4th recovery | 1% | 24% | 84% |
| fifty at once at cycle 8, 11 or 14 | 100% | 100% | 100% |
| fifty at once at cycle 17 | 1% | 2% | 1% |

Pinned on the synthetic alternating 8/9 drain
(`a_leak_that_begins_late_in_the_campaign_is_rejected`): a per-cycle leak from
any onset up to cycle 13; a socket every *k*-th recovery for *k* ≤ 6; and on a
flat series one socket leaked at any cycle from 7 to 15 and held.

What it gives up, and this is the real cost: **a leak smaller than the noise,
or a step with fewer than six cycles on either side of it.** One connection
leaked once on a drain that already moves by one is indistinguishable from the
drain changing phase; a slow periodic leak on the leader hides in its 23–44
swing; the step bound `1/C(20, s)` beats 1/20,000 only for a step at cycles
7–15, so a one-time leak of any size starting in cycles 2–6 (which looks like
warmup settling) or 16–20 is missed. Those windows are set by twenty samples
*at this bound*: halving the 1/10,000 between two tests is what narrowed the
flat-series window to 7–15, and a looser bound would widen it a cycle at a
time at the price of false positives. The old envelope "caught" these only in the sense
that it failed 78% of campaigns regardless — on this measurement it had no
power to lose. A leak that persists is drawn again in every campaign it runs
in. Getting the small and late cases back needs a quieter measurement, not a
sharper statistic: that is Option C (§5), sampling once the recovery's
transports are released.

A rise that is not a leak is printed beside the per-node series, so it is
never silent. The artifact's fields and schema are unchanged: both tests are
recomputed from the recorded cycles by the same `resource_envelope_verdict`
the run used, as `RESOURCE_ENVELOPE_WINDOW_SAMPLES` already is. Pinning:
`pool_churn_attributed_to_raft_streams_is_not_a_leak`, then `run_9084_voter_campaign_is_sampling_noise_not_growth` (the run, sample for
sample, passes; the same values with a socket leaked every cycle on node 4 or
on the leader, or fifty at once on the leader at cycle 8, fail),
`the_trend_null_distribution_counts_every_ordering_exactly` and
`the_step_separation_bound_is_the_chance_the_largest_values_land_last`.


### 0.8 Amendment, 2026-11-29 — Option C, as a connection ledger

**What the drain was.** Not the recovery's transports draining. A fleet
measurement (compile run 10582, a 10-cycle voter campaign on Linux,
sampled every 3 s for 25 minutes on an idle cluster after the warmup
recovery) shows the rest state flat — leader 19 sockets / 40 owned tasks,
followers 9 / 10 — and, every 30 to 150 s with no recovery in flight, one
to three extra connections on the leader and the follower each targets,
one socket and three tasks per end, gone exactly 30 s later. That is the
Raft client's idle pool (`vendor/hiqlite` patch 28): a dropped client parks
its socket for 30 s (`IDLE_CONNECTION_TTL`) for the next client to reuse,
and a recovery's reads park more. §2.3's "drain" and §0.7's 23–44 swing are
that pool, sampled raw. The pool never empties — about four connections
stay parked at rest — so the readiness predicate §5.1 proposed, "wait until
the transports are released", never comes true on a healthy node; the
first build of it timed out every cycle.

**What was built instead.** The fact §5.2 asked for, on the status route
patch 25 already carries: a ledger of every authenticated Raft stream by
direction, group and peer, counted from its handshake until both socket
halves drop, with how many outbound streams are parked in the pool, and
which owned tasks belong to Raft streams. The sample records, beside the
raw counts, the stream sockets, the stream tasks and the streams in use
(outbound and not parked). The check then asserts:

- **Released.** A sample is taken only when no snapshot transport owns
  work, every stream pairs up — a node's outbound streams to a peer equal
  the peer's inbound streams from it, per group — and every node names the
  same leader. Pairing and leader come from the same per-node read as the
  counts, and each node reads its ledger before and after its `/proc` scan,
  repeating until they agree. A stream held open on one end never pairs and
  fails the cycle's sampling with the stream named.
- **Exact at every cycle, in the node's own role.** Sockets outside Raft
  streams, owned tasks outside them, Raft-stream tasks beyond the three
  every open stream owns (a supervisor or handler left without its socket),
  and streams in use must not rise (allowance 0). A leader holds every
  peer's replication streams and a follower none, so each sample is read
  against the baseline only in the role the baseline was taken in; a node
  that changes role is read against its first sample in the new role. In a
  role, nothing there moves between recoveries, so one socket, task or
  stream left behind is caught whenever it appears — including the last
  cycle and a single connection leaked once, the cases §0.7 named as its
  blind spots. These need no window, so a short campaign fails on them
  too.
- **Threads** keep §0's envelope and §0.7's trend and step tests; their
  jitter (§5.3) is independent of connections.

The pool itself is a bounded cache — at most 64 parked per target, each
closed by its own supervisor at its deadline, pinned by patch 28's tests —
and is not asserted.

**What it costs.** A schema version (artifact 3, role report 2) for three
new per-sample fields and each node's leader role; no lane time; a ledger in the vendored transport
status (patch 25) and a pool hookup (patch 28). Both are generic: upstream
hiqlite 0.16 still dials a connection per `new_client`, so the pool and its
accounting are an upstream candidate together, and the ledger on its own is
plain connection observability.

Pinned by `raft_stream_churn_is_not_growth_but_unattributed_sockets_are`,
`a_leak_that_begins_late_in_the_campaign_is_rejected` (every onset 1–20),
`pool_churn_attributed_to_raft_streams_is_not_a_leak` (run 10582's churn,
modelled), `a_leadership_change_is_read_in_the_new_role`,
`a_stream_task_without_its_socket_is_a_leak`,
`a_short_campaign_fails_on_an_exact_leak`,
`inconsistent_resource_samples_are_refused`,
`owned_async_task_growth_has_no_resource_slack`,
`raft_streams_are_paired_across_the_sampled_nodes`, and in hiqlite
`raft_connection_ledger_counts_a_stream_until_its_last_half_drops` and the
pool tests' ledger and shutdown assertions.

---

## 1. What you are deciding

`ci / cluster transport recovery campaign` has never passed since its resource
check landed at `14d0519a`. The check is not wrong about anything it sees; it
is asserting a property the system does not have, and no amount of tuning
makes a system have a property it does not have.

**The question: should the campaign assert "no cycle exceeds a warmed
ceiling", or "the campaign does not grow"?** Everything below follows from
that.

---

## 2. The problem

### 2.1 The symptom

Red on `main` and on every pull request that runs it, at a different cycle
each time — 1, 4, 6, 9, 13 — which is the signature of a per-cycle
probability, not a defect at a point. `ci / Main promotion gate` fails behind
it in two seconds on every PR. PRs #67, #74, #93, #98, #100 and #121 all
merged with it red, because the alternative was merging nothing.

### 2.2 The measurement

Four consecutive voter recoveries, margins temporarily widened so no cycle
could abort the run. Threads / sockets / owned async tasks, per node, sampled
after quiescence:

| sample | node 1 (source) | node 2 | node 3 | node 4 (target) |
|---|---|---|---|---|
| warmup | 17 / **16** / **31** | 10 / **8** / **7** | 10 / **8** / **7** | 11 / **8** / **7** |
| cycle 1 | 17 / **19** / **35** | 10 / **9** / **8** | 11 / **9** / **8** | 10 / **9** / **8** |
| cycle 2 | 17 / **16** / **31** | 10 / **8** / **7** | 10 / **8** / **7** | 12 / **8** / **7** |
| cycle 3 | 17 / **19** / **34** | 9 / **9** / **8** | 10 / **9** / **8** | 11 / **9** / **8** |

**How to read it:** cycle 2 is identical to the warmup on every node. Nothing
accumulates. With the margins widened the run passed 3/3. This is not a leak.

### 2.3 Two independent noise sources, not one

**The drain.** Sockets and owned async tasks alternate between exactly two
states one recovery apart. The high state is **one connection and one owned
task per peer** — three of each on node 1, which has three peers. The `idle`
predicate is "no observation has `operation_owns_work`", and
`vendor/hiqlite/src/transport_status.rs` clears that flag at logical
completion (`observation.operation_owns_work = !done`). The connection and its
task are still up at that moment and close some tens of seconds later. Each
cycle samples on one side of a drain the readiness predicate does not wait
for.

**Thread jitter.** Separate, and not caused by the drain. Node 4 goes
11 → 10 → 12 → 11 across the same four recoveries; node 1 sits flat at 17.
This is pool behaviour, and it is present with no recovery in flight.

Any option that addresses only the first leaves the second.

### 2.4 Why the current contract cannot hold

The baseline is one sample, taken after one warmup recovery, on whichever
side of the drain that cycle happened to land. Every margin is zero. So a
later cycle landing on the other side is reported as growth.

```
 warmup lands low ─┬─ cycle lands low  ──▶ pass
                   └─ cycle lands high ──▶ "leaked resources"   ◀── false
 warmup lands high ┬─ cycle lands low  ──▶ pass
                   └─ cycle lands high ──▶ pass
```

A campaign is `TRANSPORT_RECOVERY_CYCLES_PER_ROLE` = 20 cycles per role, two
roles, **40 cycles**. Every one of them is a fresh draw. Thread jitter draws
again on top. **The lane needs forty consecutive favourable draws to go
green**, which is why it never has.

---

## 3. Where the contract is enforced today

Four sites, all in
[`crates/plurx-cluster-check/src/transport_recovery.rs`](../../crates/plurx-cluster-check/src/transport_recovery.rs).
Any option has to move all of them or say why it doesn't. Line numbers are
`main` at `e1c82934`; re-verify at build time in case they moved.

| # | Site | What it does |
|---|---|---|
| 1 | `wait_for_stable_idle_resources` (`:1287`) via `resources_within_limits` (`:1508`) → `resources_over_limits` (`:1462`) | waits for the sample to come inside the ceiling; expires at `RESOURCE_CLEANUP_HORIZON` |
| 2 | `collect_node_resource_evidence` (`:1515`, ceiling at `:1529`) | hard `bail!("node N leaked resources: baseline …, post …")` at record time |
| 3 | `validate_cycle_resources` (`:2532`) | re-checks every recorded cycle offline against its own recorded baseline and the recorded margins |
| 4 | `validate_role_campaign` (`:2412`–`:2433`) | the baseline must be byte-identical across all 20 cycles |

Site 3 is what makes the artifact self-proving: the evidence file can be
validated by anyone later, without the harness. Site 4 is what stops a
baseline that follows the counts.

The constants: `RESOURCE_CLEANUP_HORIZON` 60 s · `RESOURCE_SAMPLE_INTERVAL`
3 s · `RESOURCE_STABLE_SAMPLES` 2 · `RESOURCE_BASELINE_WARMUP_CYCLES` 1 ·
`THREAD_MARGIN` / `SOCKET_MARGIN` / `OWNED_ASYNC_TASK_MARGIN` all 0. The
margins and the horizon are recorded in the artifact and pinned by its
identity check, so changing one is a deliberate act with a visible record —
that part of the design is right and should survive whatever is chosen.

Pinning tests that will move with any option:
`one_extra_socket_after_quiescence_is_rejected` (`:2950`),
`one_extra_thread_after_quiescence_is_rejected` (`:2959`),
`every_persistent_source_voter_requires_resource_evidence` (`:2968`),
`persistent_source_resource_baselines_cannot_be_rebased_between_cycles`
(`:2975`), `owned_async_task_growth_has_no_resource_slack` (`:3161`),
`schema_is_closed_and_valid_draft_2020_12` (`:3290`).

---

## 4. Option A — assert growth across the campaign

### 4.1 What it asserts

The last recorded cycle's counts do not exceed the first recorded cycle's,
per node and per resource, with margins still at zero. The per-cycle ceiling
becomes recorded evidence rather than a gate.

### 4.2 What changes

Sites 1 and 2 stop failing a cycle and start recording it. Site 3 keeps
validating that each cycle's recorded numbers are internally consistent but
stops enforcing the ceiling per cycle. Site 4 is unaffected in spirit — the
baseline still may not be rebased — but the campaign-level comparison becomes
the assertion, and needs its own validator rule so the artifact stays
self-proving. The schema keeps `baseline` and `post_quiescence` per node per
cycle; it is the *interpretation* that moves, which is why the closed-schema
test survives but four of the six pinning tests need rewriting.

Confined to `plurx-cluster-check`. No vendored code, no daemon change.

### 4.3 Detection math

Noise amplitude is ±1 socket and ±1 owned task per peer, ±2 threads. A leak
of one socket per cycle shows as **+19 between cycle 1 and cycle 20** — an
order of magnitude outside the noise. A leak has to be slower than one unit
per 20 cycles to hide, and a leak that slow is invisible to the current check
too, since the current check cannot finish a campaign to notice it.

### 4.4 Good and bad

**Good.** It is the invariant actually wanted; the per-cycle ceiling was only
ever a proxy for it. Immune to *both* noise sources, so it needs no separate
answer for thread jitter. Nothing is weakened — margins stay at zero, the
comparison just spans 20 cycles instead of one. It makes the evidence
stronger: "these counts did not grow over twenty recoveries" is a better
claim than "this cycle was ≤ one warmed sample". Entirely inside our own
crate.

**Bad.** Per-cycle attribution is lost — a leak is reported at the end, not
at the cycle that caused it. (#123 puts the per-cycle series in the log, so
the step is still visible, but the *assertion* no longer names it.) It is the
larger diff: four enforcement sites and four pinning tests. And it leaves the
lying `idle` predicate in place — the campaign stops being broken by it, and
nothing else that depends on `operation_owns_work` gets better.

---

## 5. Option C — wait for the transports to be released

### 5.1 What it asserts

The same per-cycle ceiling as today, but readiness means the recovery's
per-peer transports are actually released, not that `operation_owns_work`
cleared. The drain stops being sampled.

### 5.2 What changes

There is no fact to hang this on today. `SnapshotTransportObservation`
(`vendor/hiqlite/src/transport_status.rs:95`–`119`) carries
`operation_owns_work`, `phase`, `attempt_count`, `reconnect_count`,
`retry_count`, ages and byte counters — nothing about whether the connection
is gone. `SnapshotTransportStatus` carries a process-wide `owned_async_tasks`
and no per-recovery breakdown.

So C is: a new lifecycle fact in vendored hiqlite, plumbed through the status
route, consumed by site 1. Sites 2, 3 and 4 are untouched, and so is the
schema.

### 5.3 Good and bad

**Good.** It fixes the cause. A readiness predicate that reports idle while
its connections are up is wrong independently of this lane, and everything
downstream of `operation_owns_work` inherits that. Per-cycle attribution
survives, zero margins survive, the artifact schema does not move, and the
pinning tests keep their meaning.

**Bad — and this is the part that decides it.** *C alone probably does not
turn the lane green.* It removes the drain and leaves thread jitter, and
thread jitter alone breaks a zero-margin per-cycle ceiling: a trial run with
a two-warmup ceiling baseline **and** a 180 s horizon — both drain remedies —
still failed on `node 4 threads 10 > 9`, with no recovery in flight.

The second cost is where the change lives. `vendor/hiqlite` is a maintained
fork; a new status field is a patch carried against upstream indefinitely, in
the file PR #71 already rewrote by 3,050 lines. That is the most expensive
kind of change in this repo to keep.

If C is chosen alone it needs a third piece for threads. The cheapest is to
exempt thread counts from the per-cycle ceiling and assert them
campaign-level — which is Option A for one counter, and rather makes the
point.

---

## 6. Option B — a per-peer allowance (recorded, not recommended)

Keep the per-cycle ceiling; set `SOCKET_MARGIN` and `OWNED_ASYNC_TASK_MARGIN`
to one per peer.

Cheapest possible change: two constants, and the artifact identity check
self-adjusts because the margins are recorded. It also opens the margin
exactly where the leak it exists to catch would live — one connection and one
owned task per peer is precisely the shape of a per-peer transport that stops
being released. It is written here so it is not re-proposed as an obvious
quick win. It is the one option that makes the lane green while making the
check less able to do its job.

---

## 7. A and C together

They are not alternatives at the same level. **A changes what is asserted; C
fixes what is measured.** A makes the lane pass and subsumes thread jitter.
C makes `idle` honest and helps everything else that reads it.

Done together, C narrows A rather than replacing it: with the drain gone, the
campaign-level comparison sits on a quieter signal and could later tighten
toward per-cycle again with evidence rather than hope. Sequenced A first, then
C, each lands independently and neither blocks the other.

---

## 8. Recommendation

**A, and C afterwards if the lane is to carry real weight.**

A is the only single option that ends with a green lane and an assertion
worth having. C is the only option that fixes a predicate that is wrong on its
own terms. B is the trap.

If exactly one thing is built: A.

---

## 9. Non-goals — already tried, do not re-propose

Each of these was run to a real result on 2026-09-07. The findings document
has the detail.

- **Raising `RESOURCE_CLEANUP_HORIZON` alone.** A leak does not drain, so
  more time buys nothing against the condition that matters. Run 546 stayed
  over baseline for the full sixty seconds.
- **Relaxing the two-identical-samples rule for sockets, tasks or streams.**
  The equality is not what fails; the ceiling comparison is. Threads are the
  exception since idle ones stopped being counted (run 23364, above).
- **Baseline as the ceiling of two warmups.** Removes the socket and
  owned-task failures exactly as intended, then fails on thread jitter.
- **That, plus a 180 s horizon.** Same thread failure. This is the pair of
  results that proves the per-cycle ceiling is the problem, not its tuning.
- **Regenerating the baseline per cycle.** Site 4 refuses it, correctly: a
  baseline that follows the counts cannot detect growth.

---

## 10. Acceptance — what "done" looks like

Whichever option is chosen, the same three things:

1. `make ci-rust-gate` clean, and
   `cargo test -p plurx-cluster-check transport_recovery::tests --lib` at its
   declared count — the count is pinned in two places, the `Makefile` target
   and `test_transport_recovery_campaign_is_a_persistent_affected_linux_gate`
   in `tests/operations/test_contracts.py`, and a bare Makefile edit fails
   preflight.
2. A real bounded run, not just unit tests:
   `./target/debug/plurx-cluster-check transport-recovery-voter-smoke 3`
   with `PLURX_BUILD_SHA` bound at build time. Roughly four minutes per
   recovery on two cores.
3. **A mutation that proves the check still bites.** Whatever the new
   assertion is, add a unit that fails when a node's counts are made to grow
   the way a real leak would, and check that it actually fails — a contract
   change that also removes the teeth is worse than the false positive it
   replaced.

And one thing to fix regardless of the option, because it cost a full local
reproduction to work around: a failing campaign aborts before
`publish_artifact_atomically`, so the workflow's upload of
`cluster-transport-recovery.json` finds nothing and the log is the only
channel a failure has. #123 puts the per-cycle sample in that log.
