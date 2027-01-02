# Shared ingress custody — ownership across a cluster hop

**Status:** implemented in the completion batch; qualification open
**Date:** 2026-10-06  
**Decision owner:** Root, coordinating the Source and receiver builders under
Paul's instruction to resolve architectural causes.

This decision extends the [implementation contract](SHARED-LIBRARIES-IMPLEMENTATION.md).
The [status page](SHARED-LIBRARIES-STATUS.md) records actual integration and
evidence. It does not replace the contract's physical closure requirements.

## Context

A request can arrive at a cluster node other than the Source producer or B
receiver owner. Forwarding it to that owner is necessary, but the internal
response writer is not the outer ingress writer. The internal response may
finish while the ingress still has bytes queued to its accepted client
connection. Joining only the owner's internal writer therefore cannot prove
that all Source/B writes have closed before End succeeds.

The same cause exists on both sides of sharing. Duplicating a monitor or
adding a timeout would not create the missing closure evidence. A durable
owner assignment likewise cannot manufacture a physical actor or writer.

## Decision

Use one node-local accepted-driver custody mechanism, with principal-bound
durable obligations for Source and B playback:

1. Capture the actual accepted connection's private identity, closure observer,
   hard-cancel and graceful-drain controls at ingress. Register its exact
   obligation with the physical owner before exposing forwarded bytes.
2. Authenticate the internal request as a current cluster member and bind the
   obligation to principal, session incarnation/epoch, ingress node and boot,
   and registration identity. Routing metadata never supplies physical proof.
3. Seal registration when retirement starts. The owner requests closure of
   every outstanding ingress obligation and waits for the exact acknowledgement
   produced after the captured driver actually closes. Supersession drains;
   revocation/deletion can hard-close. Source End and final retirement follow
   those joins. Close exchanges fan out within the existing bounded ledger
   under one inherited deadline; the owner serializes acknowledgments so its
   own close requests do not contend over the same ledger revision.
4. Retry lost registration/closure replies with the same identity. Missing
   registry entries, an unreachable ingress, a new process boot and elapsed
   deadlines are unresolved states, not successful closure receipts.
5. Deduplicate by accepted connection and session, not by HLS segment. Bound
   active obligations per route/node. A principal registration ordinal is
   separate from physical driver identity: an existing keepalive connection
   can register for a later playback. Retain a per-node registration high-water
   mark so reclaiming a closed slot cannot let a late retry reopen it. Check
   exact active replay before rejecting older ordinals. An unresolved register
   holds that principal's pending reservation, including after physical close;
   it neither blocks unrelated principals nor admits a later ordinal until
   reconciled. No registry mutex is held across the network exchange.
6. Keep the ingress's own connections to the owner apart. The owner registers
   the internal connection of every forwarded operation except End and cleanup
   Status, and retirement closes it with the others. An idle HTTP/1.1
   connection closes without notice, so a request the ingress has just written
   to it is lost. Each assignment's registered operations therefore use their
   own connections (`PeerHttpClient::custody_lane`). All other peer calls use
   the shared pool, which never holds a registered connection (2026-12-24).

Status/control responses also need ownership if their accepted writes carry
the session binding. The existing actor/retirement owners and change signals
own this work; there is no independent playback watchdog. An End request on
a driver it must close returns a closing/unresolved answer first, permitting
that response to finish and the connection to drain. Only a later exact retry
can report confirmed End after actual closure; graceful retirement cannot
wait indefinitely for its own response-held connection.

Fresh producer admission requires an opaque Core-issued permission backed by
an open, registered ingress obligation. Later producer renewal retains that
issued permission and revalidates its exact assignment, boot, unsealed ledger
and current authority. It does not require an HTTP connection to stay open
between requests. A shared rendition retains the permission for each actual
session owner; retiring one owner cannot substitute its proof for, or revoke,
a surviving owner's permission. Sealing prevents new admission and renewal
for that owner while actual closure remains a separate retirement condition.

## Amendment 2026-11-27: a superseded owner boot

Item 4 stands for the missing entry and for a boot that is merely new. It
does not stand for a boot that is gone. A Source owner process that dies
leaves its incarnation's durable rows behind:
- a `held` binding that counts against the grant's occupancy;
- the request row;
- the media session;
- an unsealed ledger.

The restarted process had no entry for it, so every End was refused as
retryable and the binding never released (observed on a Source owner,
2026-11-27, request `4f1f2061`).

**Rule.** A live, non-removed member's fresh heartbeat can prove that an
older ingress registry boot is gone. The heartbeat replaces its
`sharing_ingress_boot_v1:` marker in the same write, and one data directory
admits one daemon. Record this evidence as supersession, with a receipt
domain distinct from an actual driver close.

Media children have a separate lifetime contract. The Linux and Windows
launchers bind child lifetime to the daemon. On other platforms an
unreleased assignment needs the exact persisted direct-play response,
which identifies delivery without a media writer. A missing or ended media
route leaves writer custody unresolved. Some writers start before route
activation, and the terminal row alone cannot attest to their shutdown.

`crates/plurxd/src/http/shared_source_superseded.rs` observes pending
incarnations at startup and on a change to applied ingress boot markers.
The embedded Source member reads its locally applied markers to detect
changes. The Store checks supersession against the authoritative state
when writing the receipt. Transient Store errors leave the scan eligible
for retry on the next applied event. A signed ACK can finish settlement
after the last live ingress closes.
Only an explicit End may request a graceful drain of an active connection.
An End on a registered connection returns a retryable 503 so that same
connection can complete its response. A bounded task keeps the drain and
settlement running while the request returns.

1. Check the exact media owner and writer lifetime before changing custody.
2. Seal the ledger and record supersession for slots whose old boots are
   gone. The Store checks the fresh replacement marker in the same
   compare-and-swap write. Without fresh replacement evidence, the slot
   remains open and eligible for the normal drain.
3. Wait for natural close acknowledgements or drain the live ingress on
   explicit End. Record actual closure receipts from the close exchange.
4. End the exact media route after custody settles.
5. Release through the guarded Store write. A dispatched End returns the
   same confirmation on replay across owner boots for receipts originating
   with this implementation.

Cleanup Status verifies the known lineage and reports the durable state. It
does not settle custody.

**What stays fail-closed.**
- A slot whose node still publishes the slot's boot needs a real close
  receipt. End can request a drain and settles after the ingress confirms
  the close. If a node stops heartbeating, End remains unresolved until
  there is a close receipt or fresh proof of a replacement boot.
- Start, media and Register never take this path.
- A request no member claimed finds no row here. Its End settles through the
  fence below instead. A claim that was never assigned is released by the
  2026-12-31 amendment.
- A forwarded control or ACK takes this path only when its signed authority
  names this node under the exact boot the ledger routes to, and every
  identity field agrees with the durable rows.

### End of a request the Source never admitted

A receiver records that it dispatched a Start before the first byte leaves,
so it owes an End for a Start that never arrived, or that a since-restarted
Source process refused before its claim. No entry, pin or durable row names
that request. Absence alone cannot settle it, because the Start could still
be on its way to a claim.

The Source makes the absence permanent. `fence_unadmitted_source_request`
writes the request into `sharing_source_session_bindings` already released.
A claim needs that same owner and request row, so exactly one of the two
commits. If the fence commits, no Start for the request is ever admitted and
the End gets a settled receipt, the same one on every replay from any member.
If a claim committed first, the End stays a retryable 503 and its next
attempt finds that claim's route.

- The End is authenticated by its grant credential, or by the one the grant's
  last rotation replaced: a receiver ends with the credential it dispatched
  with. A credential two rotations old names nothing and stays refused. An
  ended grant or a changed file does not refuse the End, because this is
  cleanup, not admission.
- A process that failed the Start before its claim, or whose claim has an
  unknown outcome and no row, settles the End through the same fence. Its own
  memory cannot rule out a claim on another member.
- An ingress sends the End to the candidate it pinned for the Start while that
  candidate's boot is still published. If the boot was replaced, or the
  candidate holds nothing for the request, the fence settles it. The ingress
  drops the pin once the End settles.
- An End that names a published lineage is not settled this way. A missing
  row contradicts it and proves nothing about that playback.
- A grant writes at most 1,024 fences a day. A fence is never deleted.
- A Start that the Store refused, or that found an older claim in its place,
  owns nothing in its process. Its End goes to the Store like any other: to
  the older claim if there is one, or to the fence.

## Amendment 2026-12-30: what the Source keeps

The Source used to refuse every new Start, from every grant, once
`sharing_source_session_bindings` held 4,096 rows. Nothing deletes a released
row, so a server would have reached that for good after 4,096 Starts.

**A released binding is kept forever.** It is the only durable proof that its
request can never start again. Age cannot replace it: a receiver's retry
clock stops while its machine sleeps, so a Start can arrive days after its
End, and it carries no time of its own. Deleting the row would make that Start
claimable. This covers fences too, which were pruned after 24 hours.
Custody and designation rows stay with their binding.

**Growth is bounded by rate instead of by total.**

| Bound | Limit | Clears |
|---|---|---|
| Held bindings | 8 per Source, 4 per grant | on release |
| Resolved Starts and fences | 4,096 per grant in 24 hours | as they age past a day |
| Fences | 1,024 per grant in 24 hours | as they age past a day |

Because history has no size limit, no Start, Locate or End query may walk it.
Each finds a binding by key, by reservation, or from a table that holds only
recent work. A test reads the query plans.

**Session maintenance and bindings.** Maintenance deletes a settled request
row after an hour (failed) or a day (resolved), and an ended media route after
a day.
- While the binding is held, both rows stay whatever their age. The guarded
  release reads them, so deleting either would leave the slot held forever.
- After release, the binding answers alone. A late End gets the same settled
  receipt from any member, in any boot, with or without the request row. A
  late Start is refused as retired.
- So an owner may never hear that End. A failed Start whose release it could
  not confirm keeps one of its 8 registry slots; when they are full, the next
  Start retries those releases first.
- With the request row gone, the published session and control epoch cannot be
  checked. The incarnation, which only the Source mints, must still match, and
  the receipt echoes the rest. A different incarnation is a conflict.
- A file can move to another owner node after its anchor's request row is
  gone. The row used to be required, so such a file stayed with its first
  owner.

During a rolling upgrade, a member on the older build still refuses at 4,096
rows, still deletes the rows of a held binding, and still deletes fences older
than a day when it writes one. All three end when the last member is
upgraded. The next amendment releases what such a member left held.

## Amendment 2026-12-31: claims no owner was assigned

A Start commits its claim, then assigns itself as owner in a second write. A
process that died between the two left the claim held for good. The recovery
of the 2026-11-27 amendment read only assigned bindings, and an End could not
fence a request that has one. Two such claims refuse every new Start of their
grant, which may have two unresolved Starts at a time; eight fill the Source.

The claim already records which node made it and under which registry boot. So
the same recovery, in the same scan, now also covers:

- **An unassigned claim of a superseded boot.** It is released through the
  guarded never-dispatched write. No child, route or ingress slot can exist
  before the assignment, so this needs no platform rule and no drain.
- **An unassigned claim of a removed member.** Any member releases it: that
  node has no later boot to do so, and the assignment write refuses a removed
  owner. A member that is only unreachable keeps its claims.
- **A binding whose request row an older build deleted.** Unassigned claims
  are released without the row. For an assigned one the row is put back, as
  failed and with no response, and the ordinary settlement follows. If the
  older build also deleted the ended route, the binding is released without
  one, once its ledger is sealed with every slot closed. An End is checked
  against the session the route still names. With both rows gone it is checked
  against the incarnation alone, as after release.

An assignment that the dead process had already sent can commit during the
scan. Release and assignment each require the state the other one changes, so
exactly one commits. Claims are read before assigned bindings, so an
assignment that wins is settled later in the same scan.

A released claim stays released: a late Start is refused as retired and a late
End gets its receipt.

**Still held until their node returns:** assigned bindings of a removed
member, because its processes may still run, and any binding of a member that
is down but not removed. Outside Linux and Windows, an assigned binding with
no direct-play response also stays held, as before.

## Options considered

| Option | Complexity and cost | Result |
|---|---|---|
| Forward through the existing media relay only | Small code change and one internal hop | Rejected: internal EOF does not prove outer accepted-writer closure |
| Add timeout-based release or infer closure from missing owner state | Small implementation, uncertain physical lifetime | Rejected: admits premature settlement and loses cleanup custody |
| Principal-bound durable obligations plus shared actual-driver close RPC | Adds persistence, exact retry state and one bounded close exchange per active ingress connection | Selected: preserves the existing End proof across a cluster hop |
| Refuse all non-owner ingress | Smallest safe interim behavior | Rejected as the completed behavior: does not satisfy the cluster routing contract |

## Persistence and compatibility

Custody is a dedicated adjunct to session ownership, not a generic settings
blob. It has no deletion cascade that can erase an unresolved writer debt
when a stale route is removed. Both Store backends need guarded registration,
seal and acknowledgement behavior, with current-member capability checks.
The receiver's ingress capability proof reuses the current committed roster
and membership generation without requiring Source-purpose readiness. A
receiver-only cluster can use baseline v72; enabling reception does not install
the Source-principal v73 layout. Source admission additionally keeps its
existing Source authority and purpose-key checks.

A fresh Source Start locates an authorized exact file through bounded signed
read-only member observations before claiming g0. Placement does not require
an existing fragment index or legacy MPEG-TS encoder eligibility. The selected
worker performs the actual player-capability and recipe planning. A placement
observation creates no factory, producer or session claim.

Fresh Source routing is recorded atomically with the g0 claim: the adjunct
binds the selected worker, its actual registry boot and the initial credential
hash before preparation can fail or a prepare reply can be lost. Its identity is the same binding planned
for g1 dispatch. A retry through another ingress uses that retained owner;
current file locality cannot redirect an uncertain invocation. The retained
hash lets an exact old-credential cleanup find that worker after rotation; the
worker still independently authenticates its retained obligation. No plaintext
credential is added to the adjunct. A historical claim without this routing
evidence stays unresolved. The g0 route authorizes
neither publication nor registration.

The existing replicated v71 is reserved for Source-principal installation;
it cannot be reused as an ordinary additive migration. The selected migration
plan advances ordinary baseline v70 to v72 and installed Source v71 to v73;
Source installation then advances v72 to v73. The frozen Source layout marker
v71 remains distinct from the current committed schema. Exact predecessor
shape and membership/floor checks apply before mutation. Legacy v71 must have
no held Source bindings, starting requests, non-ended Source routes or Source
preparations in the same atomic migration guard. Original owners must settle
those obligations before upgrade; lease expiry is insufficient. This is a
coordinated transition, with no claim of rolling compatibility. The migration
is integrated in `69876dfce`; runtime upgrade qualification remains open.

Restore/import must explicitly retain or fence old custody without adopting a
prior boot or synthesizing a receipt. Supported restore still disables sharing
and requires re-pairing. A restart with no genuine retained closure evidence
can leave a diagnostic stranded obligation. Interrupted restore can retain
admission capacity debt until actual old-owner teardown or fencing is proved;
re-pairing alone does not erase that debt. Availability must not silently
override that boundary.

## Consequences and acceptance

The design makes cleanup retryable after response loss and owner failure, and
keeps Source/B transport ownership consistent. It adds bounded durable state
and can require operator reconciliation after an ingress disappears without
closure evidence. It does not promise seamless adoption of a dead producer.

Implementation must cover current-owner routing, lost register and close
replies, owner-crash persistence, old-boot replay, quota reclamation, concurrent
retirement and an unreachable ingress refusing End. Actual HTTP/2 backpressure
must demonstrate that no End receipt precedes outer driver closure. Regression
definitions and test-target compilation occur during development; execution
is deferred to main promotion under Paul's explicit test policy.
