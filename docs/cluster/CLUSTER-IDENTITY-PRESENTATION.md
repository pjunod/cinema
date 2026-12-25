# Cluster identity presentation — one server, with nodes shown on request

**Status:** open — design for Paul's review; nothing is implemented.
**Owner:** Claude (effort `E-165E63C85B`). **Written:** 2026-12-23.
**Source baseline:** `main @ 3c0bc002b`, read only. Nothing was compiled, run
or tested for this record; every `file:line` needs re-verification when a
slice starts.

**Decisions so far (Paul, 2026-12-23):**

- A cluster should be able to present one identity for signing in from
  clients and for the web UI, instead of one identity per node.
- No other installation exists, so no slice carries a migration path for
  already-paired clients.
- Cluster-only presentation must be a reversible choice, and it must be
  possible to present the node identities as well.

Builds on [CLUSTERING-PLAN.md](CLUSTERING-PLAN.md) §3.1 (the three separate
identities), §3.6 and §6.7 M3d (per-node discovery), and on
[LEARNER-DISCOVERY-BUILD.md](LEARNER-DISCOVERY-BUILD.md). It reverses one
contract of that plan and one client invariant, both named in §3.

## 1. The rule

**The server a person signs in to is the cluster. A node is an address and a
label inside it.**

One replicated switch decides whether clients are also shown the nodes:

| Setting | Default | Meaning |
|---|---|---|
| `cluster.present_nodes` | off | Off: clients see one server. On: our own clients see the server and can also choose a specific node; Plex-family clients see the nodes **instead of** the server (§3). |
| `cluster.public_url` | empty | The one address for the web UI and for sharing a link to the server. Empty means there is none and every node's own address is used as today. |

Both are replicated settings. They are permanent choices, so their home is
Settings → Cluster; while slices 1–3 are unfinished they sit in Settings →
Developer, as the contributor rules require, and move when those slices work.

Three properties make the switch reversible:

1. **No identifier is created or destroyed by it.** The cluster id is the
   replicated `instance.id`; a node's id is its local `node.id`. Both exist
   in either position.
2. **Our own clients and the Jellyfin facade always key a saved server by
   the cluster id.** A pairing made in one position is valid in the other.
   A pinned node is kept with the saved server but applied only while the
   switch is on. Plex-family clients are the exception (§3).
3. **No stored row is keyed by the switch.** Cache, offline packages and
   activity keep using `node.id` internally, in both positions.

A standalone server is a cluster of one: it presents one server, and the
switch has nothing to show.

## 2. What exists today

Verified in source at the baseline. `http/` is `crates/plurxd-http/src/http/`
and `lib.rs` is `crates/plurxd-http/src/lib.rs`.

| Surface | Today | Where |
|---|---|---|
| Native API | Public `GET /api/v1/server` returns the replicated name and `instance_id`, plus `node_id`. | `http/system.rs:89-115` |
| Jellyfin facade | `Id`/`ServerId` is `instance_id`; `ServerName` is the replicated name. | `http/jellyfin.rs:437-468` |
| Plex facade | `machineIdentifier` is the **node id** on a cluster member. | `http/plex.rs:84-117` |
| GDM | `Resource-Identifier` is the **node id**; `Logical-Identifier` carries the cluster id. | `crates/plurx-compat-plex/src/gdm.rs:43-71` |
| Bonjour | One record per node. TXT `id` is the cluster id, with `node_id` beside it. | `lib.rs:1819-1855` |
| Apple, Android picker | One row per Bonjour record; no grouping by `id`. | `clients/apple/Sources/ServerDiscovery.swift`, `clients/android/.../data/ServerDiscovery.kt` |
| Apple, Android saved server | One origin, the `instanceId` and a token. | `SettingsStore.swift:61-90`, `SettingsStore.kt:25-34` |
| Node list | Authenticated `GET /api/v1/cluster/ingress` returns peer origins only, held in memory by the client and used for media retries only. | `http/cluster.rs:91-129`, `Session.swift:108-145`, `data/Session.kt:94-124` |
| Web | The token is in `localStorage`, so a sign-in is per node address. The `tokens` table is replicated, so the token itself is valid on any node. | `crates/plurxd/src/web/core/auth.js:164,186`, `crates/plurx-core/src/store/hiqlite.rs:342` |
| HTTPS | Certificate identity and settings are per node and never replicated. | `crates/plurxd-http/src/https.rs:47-75` |

So accounts, tokens, the name and the server id are already shared. The
"four servers" impression comes from four places: the native pickers do not
group, the Plex-family identifier is per node, the web sign-in is per
address, and nothing names one address for the cluster.

Three further findings from the same reading. None was reproduced at
runtime; each is settled in the slice that touches it.

- **The Plex and discovery identifier is decided by configuration alone.**
  It keys off a non-empty `cluster.advertise_host` (`lib.rs:2325`,
  `lib.rs:2596`, `http/plex.rs:84-95`), which a joined member may leave
  empty. Other callers already combine that flag with the facade's role
  answer; the presentation rule should ask the facade, as learner discovery
  does.
- **The node list is not limited to voters.** `ingress_targets`
  (`crates/plurxd-cluster/src/cluster.rs:254-259`) returns the artwork peer
  targets, whose rule
  (`crates/plurx-core/src/cluster/membership/directory.rs:230-242`) filters
  on a published URL and a recent sighting and, by its own comment, includes
  uncommitted nodes. A learner join writes that row.
  [REQUIREMENTS.md](../REQUIREMENTS.md) REQ-HA-6 says a learner is not a
  failover origin. The origins are also the peer-facing `artwork_url`, not
  an address chosen for clients.
- **An HTTPS client gets no failover peers by default.** Those URLs default
  to `http://advertise_host:port` (`crates/plurx-core/src/config.rs:293-296`)
  and both native clients drop HTTP peers under an HTTPS primary.

## 3. Behaviour by surface

| Surface | `present_nodes` off (default) | `present_nodes` on |
|---|---|---|
| Native picker | One row per cluster id, titled with the server name. | The same row, expandable to its nodes; choosing a node pins the session to it. |
| Native saved server | Cluster id, token, and the last known node list, persisted. | The same, plus the pinned node when one was chosen. |
| Native requests | Any voter on the node list; reads fail over along it. | A pinned session stays on its node and reports that node's failure instead of moving. |
| Bonjour | One record per node, TXT `id` = cluster id. | Unchanged. |
| Plex facade and GDM | Every voter answers with the **cluster id**: one server. | Every voter answers with its **node id**, as today: the nodes, and no cluster row. |
| Jellyfin facade | Cluster id. | Cluster id. A specific node is reached by its address. |
| Web | `public_url` is the address; a page load on any other host name is sent there. | Node addresses serve the UI directly and the header names the node. |

Notes on the rows that need one:

**Bonjour keeps per-node records in both positions.** Two hosts cannot
register one service name; the second is renamed. Grouping therefore belongs
in the client, on the TXT `id` the records already carry. Android reads
that field today (`ServerDiscovery.kt:231`). Apple does not: its browse
deliberately stops at the service name (`ServerDiscovery.swift:11-22`), and
slice 3 changes that choice.

**The Plex-family identifier is the one place the switch changes an id.**
The protocol carries one identifier per address, so this facade can show
the cluster or the nodes, never both. The clustering plan chose nodes as a
contract (`CLUSTERING-PLAN.md` §3.6: the node id is used "so Plex clients do
not deduplicate the voters"), M3's acceptance asks for three distinct node
records, and the comment at `gdm.rs:44-48` calls a collapsed record
unusable. This record reverses that default, because one collapsed row is
now the intent. That clients do deduplicate is taken from that comment, not
from a test. Consequences:

- Flipping the switch makes a Plex-family client see different servers, so
  the server is re-selected on that client. Anything such a client keys
  locally by the server identifier starts again; which clients do that was
  not checked.
- Slice 1 changes the plan's §3.6 wording, M3's acceptance line, and the
  assertions that reference `Logical-Identifier` in
  `crates/plurx-compat-plex/tests/cluster_discovery.rs` and
  `crates/plurx-cluster-check/src/lib.rs` (named by the review, not opened).
- Whether Kodi keeps a working address when the node it first heard from
  stops is not known. Slice 1's acceptance tests it; if the row goes dead,
  the default for this facade stays on node ids and this record is amended.

**The web redirect covers page loads only.** API, media and peer requests
are never redirected, because native clients and the other nodes use node
addresses. A page load is redirected only when its `Host` is not the public
host, so a proxy in front must preserve `Host`. The redirect exists only
while `public_url` is set and the switch is off.

A wrong `public_url` must not lock the operator out of the UI that corrects
it. Saving the address reports whether it answered with this cluster's id;
that result is advisory and never refuses the save. Because the settings API
is not redirected, a `plurxd` command on any node can clear the address or
turn the switch on. Slice 4 specifies that command.

**Signing in through any node reverses a client invariant.** Both native
clients state that failover never changes the account origin, so a transport
retry cannot become a sign-in to another server (`Session.swift:132-134`,
and the matching comment in `Session.kt`). Under this design the node list
becomes an authority for account requests. The replacing rule: a client
sends its token to a listed origin only after that origin's public
`/api/v1/server` answers with the saved cluster id, and it accepts a node
list only from an origin that has passed the same check.

**`public_url` names an address; it does not create one.** A shared
hostname, a virtual address or a proxy from
[`deploy/cluster-routing/`](../../deploy/cluster-routing/README.md) makes it
resolve. A Bonjour name shared by several hosts is not an option, for the
same reason as the service name. Non-goal 6 of the clustering plan still
holds: the address locates a node, and replicated state plus the node list
is what keeps a session alive.

## 4. Slices

Each slice is a pull request with its own focused tests. Slice 1 is
server-only and makes third-party clients see one server; slices 2–3 do the
same for our clients; slice 4 is the web.

1. **Identity rule and the switch.** One function decides the presented
   identifier from cluster standing and `cluster.present_nodes`; the Plex
   facade, GDM, Bonjour and the `plurxd advertise` companion all call it.
   Public `/api/v1/server` reports the switch so a client knows the position
   before signing in. Discovery follows a change of the switch or the name
   without a restart (the name is captured at startup today, `lib.rs:611-637`).
   *Accept:* three voters answer GDM and `/identity` with one id when off
   and three when on; a flip is visible within one advertisement interval;
   Kodi lists one server when off and plays after the first-heard node stops.
2. **A complete node list.** The ingress answer lists committed voters
   only, includes the answering node, and gives each entry a client-facing
   origin (HTTPS wherever the node serves it) and a display label taken from
   the node's host name. The route's comment says it names origins only and
   never a node id (`http/cluster.rs:101-103`); the label is not an id, and
   the comment is amended to say so. *Accept:* a learner or uncommitted node
   never appears; an HTTPS client receives a usable peer for every voter.
3. **Apple and Android.** Group the picker by cluster id, which on Apple
   means browsing with TXT records; persist the node list with the saved
   server; start from any listed node when the paired one is down, under the
   trust rule in §3; retry reads along the list. Mutations are never replayed
   automatically, matching the routing contract. With the switch on, the row
   expands to nodes and a chosen node pins the session. *Accept:* four nodes
   show one row; sign-in succeeds with the first-paired node stopped; a
   pinned session does not move.
4. **Web front door.** Add `cluster.public_url`, the page-load redirect and
   the node label in the header. Decide here how every node presents a
   certificate valid for the shared name: per-node certificates that each
   include it, or one replicated cluster certificate. `https.rs` has not
   been read closely enough to choose in this record. *Accept:* one sign-in
   at the public address survives stopping the node that served it.
5. **Documents.** [OPERATIONS.md](../OPERATIONS.md) discovery and ingress
   sections, [REQUIREMENTS.md](../REQUIREMENTS.md) REQ-HA-5/6,
   [CLIENTS.md](../CLIENTS.md) and the routing README.

## 5. Not in this design

- A position with node identities and no cluster identity, except on the
  Plex facade, where the "on" position is exactly that because the protocol
  allows nothing else.
- Node selection on the Jellyfin facade. Its clients are pointed at an
  address.
- Any change to `node.id` as the cache, offline and activity key.
- Media placement, session takeover and failover timing, which keep their
  own documents.

## 6. Evidence limits

- All of §2 is from reading source at one commit. No fleet was inspected, so
  this says nothing about how the four live nodes are configured.
- Third-party client behaviour with a shared identifier is unverified,
  including whether every voter can serve a Plex-family client that first
  heard from another.
- The two node-list findings and the configuration-keyed "clustered" test
  are source readings, not reproduced defects.
