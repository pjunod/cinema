# Indexed AVC copy routing

**Status:** built · routing source and its unit tests; inert in every shipped deployment, which sets up [no contained producer root](#where-it-can-run); a node that has routed must not roll back below the [rollback floor](../RELEASING.md#rollback-floor) · **Written:** 2026-12-18.

Which copy builds the one-entry indexed AVC finite producer serves, and what
every other copy build keeps. The delivery checklist this belongs to is the
[delivery log](ADAPTIVE-PLAYBACK-DELIVERY.md).

## Where the decision is made

`Shared::build_rendition_with_storage` (`vod/shared.rs`), on Linux only. The
encoded finite branch is tried first; a copy recipe then asks
`finite_indexed::build` (`vod/finite_indexed.rs`) before the legacy copy
`RenditionDir` code runs. macOS and every other target are unchanged: the
module is not compiled there.

The answer is one of three:

- **Built** — the indexed rendition is published like any finite rendition.
- **Legacy** — the request is not eligible, or the indexed build was refused
  before any effect. The legacy copy runs in the same call, so the viewer
  sees no difference beyond the producer.
- **Failed** — the indexed build was refused after an effect (a reservation,
  an installed owner). The request fails as any finite build does; nothing is
  left half-owned for the legacy path to trip over. The failure is recorded
  for the source (see below), so the next request builds the legacy copy.

## The eligibility rule

`finite_indexed::route` is a pure function of the request and of fixed node
facts. It launches nothing, reserves nothing and creates no directory. A
request routes indexed only when all of these hold:

- the rendition key is not a Source key (`source-…`), and storage is neither
  private nor ephemeral;
- it is not a successor generation, and its first demand is in entry 0;
- the recipe copies (`encoding: None`) with plain video options
  (`CopyVideoOptions::new(false, false)`), and is not a split presentation's
  shared video (`audio_excluded`);
- the plan is exactly one entry;
- the source is probed, h264, has no audio stream, no audio offset and no
  Dolby Vision;
- the index carries the sealed indexed AVC promotion
  (`indexed_hdr10_metadata`), and the recipe carries its sealed v3 init
  contract as 64 lowercase hex characters (core binds the ASCII text);
- the recipe's source object version is an exact `s1:` identity
  (`SourceIdentity::parse_s1`, the strict inverse of `render_s1`: a
  non-canonical spelling such as `+1` or `007` is refused);
- no continuous family reserved intervals of this key's legacy directory;
- neither `base/<key>` nor `base/<key>.ix1` exists (anything but NotFound
  from `symlink_metadata` keeps the legacy copy);
- core compiles the one-entry command: `compile_indexed_one_entry` checks the
  index, plan, contract and executable again and refuses a package-bound
  (`linux_binding`) executable;
- no indexed failure is recorded this boot for this key and the binding core
  just compiled;
- the complete compiled demand, metadata included, fits the admission
  capacity and occupancy sampled at the compile epoch
  (`ResourceCapacity::admits_occupied`, the capacity half of the ledger's
  rule with the most permissive memory claim). A request the ledger would
  refuse keeps the legacy copy before the build's cache reservation, which
  may evict media, is asked.

The production caller first asks whether the node has the contained finite
producer root (`has_finite_native_root`); without it the legacy copy runs and
nothing below is done. Then it adds the node facts: the copy executable and
its loader closure are captured without an encoding
(`EncodedExecutable::capture`, `EncodedEngine::capture`), the source fence
proves the frozen version still names the live object, and the admission
epoch, capacity and occupancy are read.

## Where it can run

Indexed builds, like every contained finite producer, need a delegated native
cgroup root (`has_finite_native_root`). No shipped deployment provides one, so
there every request keeps the legacy copy:

- **Docker / Compose:** Docker's default seccomp profile answers `ENOSYS` to
  `clone3`, and the container's `/sys/fs/cgroup` is read-only. Observed on a
  production learner on 2026-12-21; the voters run the same Compose file.
- **systemd:** `deploy/plurxd.service` delegates no cgroup subtree.

A usable root is a cgroup separate from the daemon's own, named by
`PLURX_NATIVE_CGROUP_ROOT`, with the memory and pids controllers enabled for
its children and finite `memory.max` and `pids.max`. An operator can opt a
Compose deployment in with the
[container native root kit](ADAPTIVE-PLAYBACK-CONTAINER-ROOT.md), which is
unproven on real hardware; that turns this route on. A default for any
supported deployment is open work of the adaptive playback programme, not of
this route. The daemon logs one startup line, `no delegated native root;
finite producers run uncontained`, with the reason it has none. The System
page and `resource_ownership.producer_containment` in `/api/v1/system` repeat
that reason.

## What an indexed build holds

The request is compiled against the copy plan itself: the parser and landing
partitions follow the plan's largest entry, the cut policy is the shipped
copy policy and CPU is one core (never more than is unspent). Storage is one
media file per planned segment at the largest entry's worst case (copy output
has no rate control), plus the init file (bounded by the init partition), the
identity file (bounded by the metadata partition) and the fixed per-object
and directory charges, each charged as custody charges it. For a one-entry
plan that is the title plus a few MiB, never a multiple of the title.

The cache reservation may evict media. It is kept evicting because a full
cache is the steady state: a reservation that could not evict would route
nearly every request to the legacy copy. What is evicted for a request that
is then refused before an effect is roughly what its legacy copy writes
anyway, and the admission check above runs before the reservation.

It holds **no encoder compatibility claim**. The shared finite tail takes the
claim as optional: an encoded build always brings one, an indexed build
brings none, so it takes no encoder pool share, never trials and binds no
continuous entitlement. It is never a successor generation.

Output is written to `<key>.ix1` under resource custody; core appends the
suffix (`FiniteOutputKind`). The rendition metadata projection and the
playback-cache reservation both name `<key>.ix1`, so the cache pin covers
the directory actually written. Custody of `<key>.ix1` never protects or
blocks `base/<key>`: protection compares whole path components.

## Indexed output is rebuilt, not reattached

A completed indexed output is never served again by a later rendition.
Recovered-output reuse and retained capture apply to encoded recipes only,
and a completed output's state check demands the encoded process marker.

A retained or still-closing `<key>.ix1` from the same boot would make a
fresh indexed owner's exclusive directory creation fail, and only after
admission. The rule therefore routes that request to the legacy copy, which
keeps the title playable; the retained output leaves through its ordinary
eviction, or through [reboot disposal](ADAPTIVE-PLAYBACK-REBOOT-DISPOSAL.md)
after a reboot.

Cache pressure lists `<key>.ix1` as a candidate under its own name and maps
it to its key (`cache_budget.rs`). Only the finite rendition that owns exactly
that directory is asked to retire, through the same dormant purge as any
finite rendition. An indexed directory without that owner is left to core
custody; the legacy unlink path never sees it.

## A failed indexed build is not retried

The only trace an indexed attempt leaves on disk is `<key>.ix1`, and closing
removes it. Without another record, a source the indexed producer cannot
handle would route indexed again on every request and fail each time, though
the legacy copy served it before indexed routing existed.

`IndexedFailures` (on the VOD shared state) is that record: a per-boot set of
(key, recipe/source binding) pairs. Two events write it, both terminal
failures of an indexed owner: a build refused after an effect
(`Outcome::Failed`), and a running indexed producer's own failure (the
finite producer's `fail`, which carries the binding only when it is
indexed). Requested retirement (dormant purge, cache pressure, an operator
stop) never writes it. The rule checks the set right after
`compile_indexed_one_entry`, which is still effect-free, so the pair builds
the legacy copy. A changed source, init contract or executable compiles a
different binding and qualifies again, with no invalidation code. There is
no flag, timer, retry count or expiry.

The set is per boot: after a restart the first request for a bad source may
fail once more. Keeping it across restarts would be a store change, left for
when that shows up in practice.

## Known limits

- `finite_closing` is keyed by the bare key. While a same-boot `<key>.ix1`
  closes, a request for that key is refused, the legacy copy included, until
  the close finishes. The close is bounded, and after a restart the `.ix1`
  rule routes the key to legacy at once. Keying closing state by output
  identity (key and output kind) is its own change: about twenty sites read
  that map, and pressure eviction treats a closing key as ownership.
- A same-boot `<key>.ix1` with no finite owner and no closing entry is listed
  by cache pressure but never evicted. That state means an owner vanished
  without closing, a custody defect to fix where it happens. The key routes
  legacy, so the title stays playable, and reboot disposal reclaims the
  bytes.

## Rollback

A release that routes indexed copies writes `<key>.ix1` under custody. Only
releases with startup disposal know how to remove it, so a node that has run
routing must not be rolled back below the
[rollback floor](../RELEASING.md#rollback-floor).

## Tests

`vod/tests/finite_indexed.rs` drives `route` with a synthetic sealed index and
fixed planner answers: an eligible request routes indexed with
`recipe_source_binding == hex(binding)`; a pre-created `base/<key>`, a
retained `base/<key>.ix1`, a two-entry plan, a malformed contract and a demand
beyond the sampled capacity each keep the legacy copy, and none creates
`base/<key>` or `base/<key>.ix1`. A recorded failure for the compiled
(key, binding) keeps the legacy copy, while a failure recorded for another
binding of the same key does not. It also pins the storage reservation to one
media file plus small fixed objects.

The Linux cluster integration cases in `vod/tests/finite_software.rs` use the
real runtime and playback cache. A request compiled at one admission epoch and
refused by the tail's refresh is `before_effect` and releases its cache grant.
Through `build_rendition_with_storage`, an eligible copy refused before any
effect (by the zero operator cache budget in the tail on a node with a native
root, by the root probe on the fixture's root-less runtime) and a request with
a retained `<key>.ix1` each get a legacy copy in the same call.

No test builds an indexed rendition end to end: that needs a delegated
contained producer root, which test hosts lack, just as for the encoded
finite producer. `Built` is covered by the rule's tests and the tail's
refusal by the stale-epoch case.

`cache_budget.rs` tests map `<64 hex>.ix1` to its key and show pressure never
unlinks an indexed directory without its finite owner.
`source_identity::tests` round-trips `parse_s1` and refuses non-canonical
numbers that `parse_fields` still accepts.
