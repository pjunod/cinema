# Cluster identity presentation — one server, with nodes shown on request

**Status:** built — all five slices. §4 says what each slice built and where
it differs from the plan; §6 says what is not proven. Two acceptance checks
are open (§4, slice 5).
**Owner:** Claude (effort `E-165E63C85B`). **Written:** 2026-12-23, **updated**
2026-12-24. **Source baseline:** §2 describes `main @ 3c0bc002b`, before any
slice; its `file:line` references are of that commit.

To run it, read [CLUSTER-IDENTITY-OPERATIONS.md](CLUSTER-IDENTITY-OPERATIONS.md).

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

Both are replicated settings and permanent choices. They are in Settings →
Cluster: the switch in *Cluster settings*, the address in its own card.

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
switch has no nodes to show. A public address works there too, and the switch
stops its redirect, so its Cluster page holds those two controls and nothing
else.

A cluster's founding node has the same id as the cluster. With nodes shown it
therefore keeps presenting that id, and only the nodes that joined later
change theirs.

## 2. What existed before

Verified in source at the baseline. `http/` is `crates/plurxd-http/src/http/`
and `lib.rs` is `crates/plurxd-http/src/lib.rs`.

| Surface | Before | Where |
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
runtime; slice 1 settled the first and slice 2 the other two.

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
| Native picker | One row per cluster id, titled with the server name an operator chose. While the name is still the default `plurx`, the title is the hostname Bonjour announces (for a cluster, that of one of its announced nodes, so it can change when that node goes away), because every unnamed server reports the same default. | The same row, expandable to its nodes; choosing a node pins the session to it. |
| Native saved server | Cluster id, token, and the last known node list, persisted. | The same, plus the pinned node when one was chosen. |
| Native requests | Any voter on the node list; reads fail over along it. | A pinned session stays on its node and reports that node's failure instead of moving. |
| Bonjour | One record per node, TXT `id` = cluster id. Its name follows a rename only after that node restarts; GDM follows live. | Unchanged. |
| Plex facade and GDM | Every voter answers with the **cluster id**: one server. | Every voter answers with its **node id**: the nodes, and no cluster row. The founding node's id is the cluster id (§1). |
| Jellyfin facade | Cluster id. | Cluster id. A specific node is reached by its address. |
| Web | `public_url` is the address; a page load on any other host name is sent there. | Node addresses serve the UI directly. |

On a cluster member the web header names the node that served the page, in both
positions.

Notes on the rows that need one:

**Bonjour keeps per-node records in both positions.** Two hosts cannot
register one service name; the second is renamed. Grouping therefore belongs
in the client, on the TXT `id` the records already carry. Android already read
that field; slice 3 made Apple's browse read it too.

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
  stops is still not known: no real Kodi was run. If the row goes dead, the
  default for this facade returns to node ids and this record is amended.

**The web redirect covers page loads only.** API, media and peer requests
are never redirected, because native clients and the other nodes use node
addresses. A page load is redirected only when its `Host` is not the public
host, so a proxy in front must preserve `Host`. The redirect exists only
while `public_url` is set and the switch is off.

A wrong `public_url` must not lock the operator out of the UI that corrects
it. Saving the address reports whether it answered with this cluster's id;
that result is advisory and never refuses the save. Because the settings API
is not redirected, `plurxd cluster clear-public-url` on any node clears the
address, and `--show-nodes` also turns the switch on.

**Signing in through any node reverses a client invariant.** Both native
clients state that failover never changes the account origin, so a transport
retry cannot become a sign-in to another server (`Session.swift:132-134`,
and the matching comment in `Session.kt`). Under this design the node list
becomes an authority for account requests. The replacing rule: a client
sends its token to a listed origin only after that origin's public
`/api/v1/server` answers with the saved cluster id, and it accepts a node
list only from an origin that has passed the same check. The origin the person
signed in to counts as checked. A cluster id is public, so this check is not
authentication (§6).

**`public_url` names an address; it does not create one.** A shared
hostname, a virtual address or a proxy from
[`deploy/cluster-routing/`](../../deploy/cluster-routing/README.md) makes it
resolve. A Bonjour name shared by several hosts is not an option, for the
same reason as the service name. Non-goal 6 of the clustering plan still
holds: the address locates a node, and replicated state plus the node list
is what keeps a session alive.

## 4. Slices

Each slice is a pull request with its own focused tests. The numbered text is
the plan as written; **Built** says what exists and where it differs.

1. **Identity rule and the switch.** One function decides the presented
   identifier from cluster standing and `cluster.present_nodes`; the Plex
   facade, GDM, Bonjour and the `plurxd advertise` companion all call it.
   Public `/api/v1/server` reports the switch so a client knows the position
   before signing in. Discovery follows a change of the switch or the name
   without a restart (the name is captured at startup today, `lib.rs:611-637`).
   *Accept:* three voters answer GDM and `/identity` with one id when off
   and three when on; a flip is visible within one advertisement interval;
   Kodi lists one server when off and plays after the first-heard node stops.

   **Built.** One function decides for the Plex facade and GDM. Bonjour and the
   `plurxd advertise` companion do not call it, because their records are the
   same in both positions. GDM follows the switch and a rename live; Bonjour's
   name follows only after a restart. A standalone server with an
   `advertise_host` now presents its server id. The Kodi part of the
   acceptance was not run.
2. **A complete node list.** The ingress answer lists committed voters
   only, includes the answering node, and gives each entry a client-facing
   origin (HTTPS wherever the node serves it) and a display label taken from
   the node's host name. The route's comment says it names origins only and
   never a node id (`http/cluster.rs:101-103`); the label is not an id, and
   the comment is amended to say so. *Accept:* a learner or uncommitted node
   never appears; an HTTPS client receives a usable peer for every voter.

   **Built.** `GET /api/v1/cluster/ingress` lists at most eight voters heard
   from recently, the answering node first, and adds `nodes: [{url, label}]`
   beside `node_urls`. Each node publishes its own client origin at startup:
   `cluster.client_url`, else one derived from `advertise_host`. A newly
   generated certificate also names `advertise_host`; an existing one is never
   replaced. A voter that publishes no origin is not listed.
3. **Apple and Android.** Group the picker by cluster id, which on Apple
   means browsing with TXT records; persist the node list with the saved
   server; start from any listed node when the paired one is down, under the
   trust rule in §3; retry reads along the list. Mutations are never replayed
   automatically, matching the routing contract. With the switch on, the row
   expands to nodes and a chosen node pins the session. *Accept:* four nodes
   show one row; sign-in succeeds with the first-paired node stopped; a
   pinned session does not move.

   **Built**, with three rules the plan did not have. A server saved over HTTPS
   is never recovered over HTTP. An open stream keeps the API on its node, and
   media fails over by its own route. If the pinned node is down and another
   node reports that nodes are no longer presented, the pin stops applying.
   Neither app was run against a live cluster.
4. **Web front door.** Add `cluster.public_url`, the page-load redirect and
   the node label in the header. Decide here how every node presents a
   certificate valid for the shared name: per-node certificates that each
   include it, or one replicated cluster certificate. `https.rs` has not
   been read closely enough to choose in this record. *Accept:* one sign-in
   at the public address survives stopping the node that served it.

   **Built.** Neither certificate option was needed: the server adds nothing to
   its generated certificate, and the operator serves the name from a proxy, a
   supplied certificate or the existing list of names. Host names are compared
   without ports, because a proxy may pass the public port, its own or none.
   The apps' book reader is not redirected. The node label shows for a cluster
   member in both switch positions, not only while nodes are shown.
5. **Documents.** [OPERATIONS.md](../OPERATIONS.md) discovery and ingress
   sections, [REQUIREMENTS.md](../REQUIREMENTS.md) REQ-HA-5/6,
   [CLIENTS.md](../CLIENTS.md) and the routing README.

   **Built.** This slice also moved both settings from Settings → Developer to
   Settings → Cluster. OPERATIONS.md is at its size ceiling, so the operator
   text is in [CLUSTER-IDENTITY-OPERATIONS.md](CLUSTER-IDENTITY-OPERATIONS.md).

   **Decision, 2026-12-24 (autonomous, pending the owner's check).** The
   settings moved with both of their Developer acceptance checks **open, not
   run**: a real Plex-family client choosing the server with the switch off and
   on, and one sign-in at a real public address surviving the stop of the node
   that served it.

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

- **A matching cluster id is not authentication.** The id is public, so any
  device on the network can announce a service that carries it. The apps lower
  the risk by trying addresses they already hold before announced ones. Closing
  it needs the server to prove its identity, which is not designed here.
- **No real Plex-family client was run**, Kodi included. Whether one keeps
  working after the node it first heard from stops is unverified.
- **No real proxy, shared address or HTTPS public address was used.**
- **`plurxd cluster clear-public-url` is unproven** on a node with a supplied
  certificate or a remapped HTTPS port.
- **No multi-machine cluster was used.** The three-voter test runs three real
  server processes on one machine.
- **Android was proven by unit tests in CI only**, on no device or emulator.
  Apple was proven by unit tests on simulators, plus one interface test class
  on tvOS.
- All of §2 is from reading source at one commit. Its node-list findings and
  the configuration-keyed "clustered" test are source readings, not reproduced
  defects. No fleet was inspected.
