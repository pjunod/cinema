# Sharing own node — Docker Cinema joins Tailscale itself, no host worker

**Status:** Docker slices A–F implemented; direct macOS and Linux installs (section 5) shipped in 0.13.0, trials on a real Tailscale account still open · **Updated:** 2026-12-30

Supersedes the Docker half of [host setup](SHARING-HOST-SETUP.md). Direct macOS
and Linux installs may use either path ([section 5](#5-direct-macos-and-linux-installs)).

## 1. Problem

Docker Cinema shares today only after `scripts/install-sharing-host` installs a
root systemd worker on the Docker host. That worker configures host
`tailscale serve` (tailnet 32443 → host loopback 32444), adds an iptables guard
so the container's tailnet traffic leaves only through `tailscale0`, rewrites the
Compose deployment onto a private bridge, and exchanges `request.json` /
`report.json` with plurxd through the data directory.

The owner's objection is to the approach itself, not only to the failed install:

- a second daemon on the host, and a root one, exists only to serve one app;
- the Tailscale API key the owner already gives Cinema can do the provider-side
  work, so the host should need nothing beyond Docker.

Constraint: **no root host helper for sharing**, and no other host daemon.

## 2. Decision

Docker Cinema runs **its own Tailscale node** inside its own container:

1. The image carries pinned `tailscaled` and `tailscale` binaries.
2. While the saved sharing switch is on, plurxd supervises one child
   `tailscaled --tun=userspace-networking` as the container's nonroot user, with
   its state and socket under the data directory
   (`<data>/sharing-node/`, mode 0700).
3. To join, plurxd uses the saved API key to mint a single-use, preauthorized,
   non-ephemeral auth key (`POST /api/v2/tailnet/-/keys`, 10-minute expiry) and
   runs `tailscale up --auth-key=file:<path>` against its own socket. The file is
   0600 in the node's private directory and is removed as soon as `up` returns.
   The key never appears in argv and is not otherwise stored.
4. The node gets a stable per-node hostname (`cinema-<server>-<node>`), then plurxd disables
   key expiry for **its own device ID only** (in a cluster, the key holder does this for each member's own device; see Cluster)
   (`POST /api/v2/device/{id}/key {"keyExpiryDisabled": true}`), so the node keeps
   working after the user's API key (≤ 90 days) expires.
5. Inbound: the existing managed-native code path configures Serve **on Cinema's
   own node** (`serve --bg --tcp=32443 tcp://127.0.0.1:32444`). The listener stays
   the default `host_loopback` profile inside the container.
6. Outbound: plurxd asks the node, over its private control socket, to connect to
   the peer (`POST /localapi/v0/dial`, as `tailscale nc` does), in
   `PinnedEgress::OwnNode`. The node opens no proxy port, which any program could
   use. Every dial checks that Cinema's own child is the process answering.
   Numeric targets only; pinned TLS and source-UUID checks are unchanged. The
   node dials an address it does not know over the host's ordinary network, so
   plurxd first asks it whether the address is a device of its tailnet (`whois`)
   and takes names from its device list instead of DNS.
7. Device invites share **Cinema's node**, not the Docker host: the endpoint
   Cinema publishes is its own node's address, which `select_devices` already
   matches against the provider inventory.

With no API key saved, the node can still join interactively: plurxd starts a
login and surfaces the resulting `AuthURL` (present only once a login has been
started) in Settings → Sharing as "Sign in to Tailscale". The API key then only
adds invitations and expiry management.

**Device lifecycle.** Sharing off: the child stops and the device goes offline;
its state is kept. Sharing removed for this server (or the node is removed from
the cluster): plurxd deletes the device through the API and wipes
`<data>/sharing-node/`. Without this, a copied `tailscaled.state` would remain a
tailnet member indefinitely once expiry is disabled.

### What this removes

| Today (Docker) | With own node |
|---|---|
| Root systemd worker per registration | none |
| Host `tailscale serve` rule | Serve on Cinema's node, inside the container |
| Host iptables egress guard + `require_host_egress_guard` | replaced by an in-process rule: sharing dials only `is_tailnet_address` targets, only through the child's control socket, and fails closed when the child is down. The node itself would dial non-tailnet targets, so this rule, not routing, is the guarantee |
| Private Compose bridge, static IP, `127.0.0.1:32444` publication, generated `docker-compose.sharing-host.json` | none; ordinary Compose service |
| `request.json` / `report.json` + root-ownership authentication | none; plurxd reads its own child's LocalAPI |
| Recipients reach the whole Docker host | recipients reach only Cinema's node |

## 3. Alternatives considered

| Option | Why not chosen |
|---|---|
| **Compose sidecar** `tailscale/tailscale` sharing plurxd's netns | A second container and daemon the owner must deploy; it takes `TS_AUTHKEY` only at start, so plurxd would have to write a key into a shared volume and restart a container it does not own; its lifecycle cannot follow the saved sharing switch; Compose changes return as a precondition. |
| **libtailscale** (tsnet as a C archive) linked into plurxd | No extra process, but brings a Go toolchain and cgo into every Rust build and cross-compile (macOS, arm64), pins plurxd releases to Tailscale's, and libtailscale is a thin, lightly maintained binding. Revisit only if the child process proves insufficient. |
| **TUN mode** in the container | Needs `CAP_NET_ADMIN` and `/dev/net/tun`; the current deployment contract is a nonroot container with no added capabilities. |
| Keep the host worker, make the installer friendlier | Does not meet the constraint. |

A child process keeps plurxd the only service the owner runs, matches Tailscale's
supported container mode (userspace networking), and reuses the existing CLI
contract (`status --json`, `serve status --json`) that native setup already parses.

## 4. Details and tradeoffs

**Image.** `COPY --from=tailscale/tailscale:<version>@sha256:<digest>` the two
binaries into the runtime stage (multi-arch; ≈ 50 MB). Add Tailscale's BSD-3
notice to `THIRD-PARTY-NOTICES.md`. Version bumps follow the existing pinned
digest process. `tailscale_program()` gains the image path; ownership/mode checks
already accept root-owned, non-writable binaries.

**Supervision.** One owner task, using the bounded child-process helpers plurxd
already uses: spawn on enable, kill and reap on disable/shutdown, restart with
backoff on exit, never more than one child. The 5 s host-setup loop becomes the
reconciler for both node and Serve.

**State.** `<data>/sharing-node/tailscaled.state` holds the node private key. It
travels with data-directory backups like the TLS key. Restoring the same data
directory on two hosts at once yields two processes with one node key, and
Tailscale disconnects one. plurxd detects this (its device repeatedly replaced
while running) and reports it in Settings; restore guidance says to stop the
old one first.

**Cluster.** One device per Docker node. This matches the existing contract: the
manifest holds one endpoint per serving node, `select_devices` requires exactly one
non-external device per endpoint, and `issue_inner` creates one device invite per
distinct FQDN. One shared node would need one node key in several processes,
which Tailscale disconnects. The API key is sealed in one node's data
directory (`sharing-network/authorization.json`) and never leaves it: the API
key is a full user credential, so it is not replicated or sent to other nodes.

*Hand-off (`sharing_handoff.rs`).* A node without the key asks the server
designated to keep it over the signed internal peer route
`POST /internal/cluster/sharing/node/key` (exact-request member
authentication; every answer from the hand-off logic, refusals included, is
signed, and only a request that fails peer authentication gets a bare 401).
Before any server is designated, `join`, `keep` and `remove` go to the members
in turn until one answers. The route is open on learners and on nodes in
maintenance, since either may be asked. A malformed request is refused 400
before anything else, and a node that does not hold the key answers 404 to
everything but `node` (and `status`, which the designated node answers even
when its key is unusable). Each member may make each kind of request at most
once per interval (429 `sharing_handoff_rate_limited`): 20 s for `join`, `keep`
and `remove`, 2 s for `issue`, `discard` and `accept`, and no limit for `status`,
`node` and `accept_key`.

| `op` | Who answers | What it does |
|---|---|---|
| `join` | Key holder | Deletes the member's earlier recorded device, if any, then mints one single-use, 10-minute, preauthorized auth key and returns it sealed to the member |
| `keep` | Key holder | Records the member's device and disables its key expiry |
| `remove` | Key holder | Deletes the member's device; an already removed device counts as removed |
| `issue` | Key holder | Creates an invitation's device shares and returns the combined invitation sealed to the member. The member sends a stand-in secret, never the real one |
| `status` | Designated server | Returns the account status that every member's page shows |
| `discard` | Key holder | Removes one stranded share record |
| `accept_key` | Key holder | Returns a one-time public key for the member's next `accept`, valid for 60 s |
| `accept` | Key holder | Accepts another Cinema's device shares, when the key's user owns the member's Tailscale device, and returns one outcome per share |
| `node` | Every member | Reports its own name, Tailscale setup and device, and whether it holds a key; no sign-in link |

`join`, `keep` and `remove` act only for the **requesting member's own device**.
`issue` acts for the server, restricted to this server's own open invitation
with endpoints from its published addresses. `discard` is restricted to a
stranded record: one awaiting cleanup that fresh answers from Tailscale show the
key cannot finish.

`accept` names the asking member's own Tailscale device. Tailscale gives an
accepted share to the key's user alone, so the holder reads the key's owner
from Tailscale (`tailnet/-/keys/{id}`, then `users/{id}`) and accepts nothing
unless that login owns the named, untagged, non-external device in its own
listing. Whoever reads a link on a cleartext peer link could accept it instead,
so the member first asks for a one-time X25519 key (`accept_key`) and seals the
links to it. A holder from before these operations answers 400, and the member
shows the links.

The join key is sealed because the peer link may be cleartext on a trusted
network: the member sends a one-time X25519 public key, the holder answers with
its own one-time public key and the auth key encrypted with ChaCha20-Poly1305
under HKDF-SHA256 of the shared secret, bound to both public keys and both node
IDs. A key that opens for another node pair, or does not have the auth-key
form, is refused. For `keep` and `remove` the holder looks the device up in the
key user's devices by either Tailscale ID (the node reports its stable
`nodeId`; the listing also carries the legacy `id`) and requires a
non-external device whose name is exactly `cinema-<server>-<member>` (409
`sharing_handoff_device_mismatch` otherwise). A renamed server's members get
the 409 until they rejoin under the new name; removing such a node's own device
then wipes its local node key and reports `device_removed: false`, as without a
key. The whole request, including the key's 32-byte form and the device ID's
form, is checked before the holder spends a Tailscale call on it.

A member asks to `join` only when it has no working node: a reinstall, a lost
data directory, or a node signed out. Its old device would otherwise still hold
the name, Tailscale would give the new device a suffixed name
(`cinema-<server>-<member>-1`) that the device check refuses, and the old
device would never be deleted. So before minting, the holder deletes the
member's earlier device, by the exact ID it recorded.

The holder records which member owns which device in the replicated setting
`sharing.network.device.<node id>`, so a later holder can act on it too. An
earlier release's `sharing-network/member-devices.json` is moved into the store
once. With the share cleanup loop (every 30 s) the holder deletes the device of
a recorded member that has been missing from the committed roster for ten
minutes. It never acts on a roster it could
not read, nor outside a cluster (standalone or removed), where it cannot tell who
left. The last server of a cluster can: Raft lists it and no other. A member
that is only down is still listed. A restore drops the device records, since the
servers of the backup may still run. The records lock is never held
across a Tailscale call, so a pass cannot hold up members' requests. Only with no holder in the cluster (no key saved, or the holder
unreachable) does a node fall back to its own sign-in link (sign in as the
key's Tailscale user); it then keeps Tailscale's default key expiry until the
holder can act for it. All of the cluster's devices must belong to the key's user and tailnet,
which `select_devices` requires; a mismatch fails closed with
`sharing_network_device_mismatch`. Recipients accept one share per serving node.

The published list has no fixed length, and a new invitation shares the device
of each address. When a node leaves the cluster, the holder deletes its device as above
and then takes its address off the list, so the invitation is not refused. It removes an address only when the name is a
Cinema device's (`cinema-<server>-<member>`), no committed member has it, and
the complete listing of the key's own tailnet has no such device. The list
is never emptied: a last old address goes once a member's is beside it.

Each node also records the address it publishes in the replicated setting
`sharing.endpoint.node.<node>`. Any other member takes the recorded address of a node
that has been out of the roster for ten minutes off the list, whatever its name
and whether or not its device still exists, so this covers a node on its host's
own Tailscale. Once every member has a record, the holder's check above applies
to every published name that is nobody's, one entered under **Advanced
addresses** included.

Only message sizes bound the list (about a hundred addresses in an invitation).
Releases before this one refuse more than four, so:

- the list grows past four only once every member has an address record, which
  only this release writes; until then a further node waits;
- a cluster saves another Cinema's longer list, from an invitation or a
  refresh, under the same condition, and its first four before that;
- a recipient's request says that it reads any number
  (`cinemashare-endpoints: all`); one that does not say so gets the first four;
- an invitation for an older Cinema is created with `older_recipient: true` and
  carries the first four. The recipient takes the others after its update.

### Cluster-wide account link (2026-12-23)

The account link belongs to the cluster, while the sealed key stays on one node.

- **Designation.** The replicated setting `sharing.network.holder` names the node
  that keeps the key. Saving a key on another node moves the designation there,
  and a node that is no longer designated discards its saved key. A key that
  Tailscale refuses can still hold an empty designation; a working key saved on
  another server takes it over. A designated server missing from the roster for
  ten minutes loses the designation.
- **Signed internal route.** A member asks the designated node for `status` (the
  account answer every member reports) and `issue` (the provider work for an
  external invitation, its sensitive result sealed to the member). Each member
  also answers a `node` report describing its own device and setup state, which
  Settings lists per server. The API key itself is never sent. When the
  designated server does not answer a request that needs it, the refusal is
  `sharing_network_holder_unreachable` (503), distinct from a missing or refused
  key.
- **Job records.** Share cleanup work is kept in the replicated settings
  `sharing.network.job.<invitation>`, each with the `tailnet` it was made under
  and its `origin_node`, and no key material. The node that keeps the key works
  them.
- **When a share is finished.** A share is finished when its device is absent
  from a complete device listing of the same tailnet. **Assumption about the
  provider, not something measured:** Tailscale removes a device's shares
  together with the device, and the listing is complete for the key's user.
  Where the device still exists, the invite is asked for: 404 means it is gone.
  A running cluster got 400 for its ended invites instead (2026-12-26; the body
  was not seen). A 400 can mean other things, so such a share is finished only
  when the device's own list of invites does not have it and the key's user owns
  the device. **Also an assumption about the provider:** that list shows the
  device's owner every invite, accepted ones included. A share Tailscale refuses
  to end is retried without holding up the others. A key refused with 401, a
  rate limit, a server error or a second lost answer ends the pass.
- **Stranded records.** Settings lists a record that Cinema cannot finish for an
  administrator to discard, which removes Cinema's record only. There are three
  reasons: `other_account` (made under a tailnet other than the linked
  account's, or an unknown one), `unknown_outcome` (Cinema cannot learn
  whether the share exists, because Tailscale never answered its creation, or
  does not show the invite to a key whose user is not known to own the device;
  it must be checked in the admin console) and `unreadable` (a stored record Cinema cannot
  read; any share it tracked must be checked by hand).

**Key scopes and expiry.**

| Credential | Lifetime | Stored |
|---|---|---|
| User API key (existing) | Owner's choice, ≤ 90 days | sealed, as today |
| Auth key minted per join | single use, 10 min, preauthorized, not ephemeral | never |
| Node key | expiry disabled on Cinema's own device | `tailscaled.state` |

Ephemeral is wrong here: device invites and published endpoints are bound to a
stable device. If disabling expiry is refused (policy or role), Settings shows the
node's expiry date and plurxd re-joins with a freshly minted key before it, while
the API key is valid.

**ACL and tags.** The node is untagged and owned by the API key's user, like the
host device it replaces. Tags would need `tagOwners` in the tailnet policy,
and the sharing design already rules out Cinema silently changing tailnet
policy. Disabling expiry touches only Cinema's own device and is shown in Settings. The policy limits what reaches Cinema's node, as it limited the host.
Tailnet Lock: a new node needs a signature; Settings reports `locked` with the
`tailscale lock sign` command, rather than failing silently. Device approval is
covered by `preauthorized`.

**Throughput and path.** Userspace netstack costs CPU per byte. Shared playback
of a 4K remux needs ≈ 80–120 Mbit/s. Behind Docker's NAT the node usually still
gets a direct path, because Docker's masquerade is endpoint-independent. If it
falls back to a DERP relay, that rate is not achievable. Acceptance therefore
asserts a direct connection (`tailscale ping` reports direct) as well as the
measured rate on lab6. If the path is not direct, the documented remedy is one
optional Compose line publishing the node's fixed UDP port (`41641/udp`). That
is a port mapping, not a host daemon. If throughput falls short on a direct path,
the fallback is TUN mode as an opt-in Developer setting (advisory, not gating),
not a return to the host worker.

**Visibility.** A new device named `cinema-<name>` appears in the owner's admin
console. Settings → Sharing shows its name, address, online state and expiry.

## 5. Direct macOS and Linux installs

A package or app carries `tailscale` and `tailscaled` beside `plurxd`. Cinema
runs only those: a Tailscale found on `PATH` belongs to the host and is never
used as Cinema's own node.

**Which Tailscale carries sharing** (`sharing_route.rs`). Decided per server from
its own files, before any sharing socket can open, and saved in
`<data>/sharing-route.json`. The first match wins:

1. a container: its own node;
2. the saved choice;
3. an own node's state that is not marked unused: its own node;
4. a trace of an earlier install (`sharing-host/`, the sharing TLS key, or a
   configured sharing address or interface): the host's Tailscale;
5. a new install that carries the programs: its own node;
6. a build without them: the host's Tailscale, with nothing saved. Its first
   sharing pass leaves `sharing-host/`, so from then on rule 4 keeps it on the
   host even when a later build carries the programs.

A choice that cannot be read dials nothing, and Settings asks for it again. So an
upgrade never moves an existing install, and a new one needs nothing on its host.
After a switch back to the host, the node's state stays until the owner removes
the device; `sharing-node/unused` marks it, so that a lost choice does not move
sharing to the node again.

**Ports and privileges.** Everything is as in Docker, with no root and no second
service, except WireGuard's UDP port: 41643, which leaves 41641 to the host's
Tailscale.

**Who can use the node.** Its control socket lies in a directory that only
Cinema's user can enter, so other accounts of the machine cannot reach the
tailnet through it. Programs running as Cinema's user could; they can read
Cinema's data as well. The first version used a loopback SOCKS5 port instead. A
trial on a Mac (2026-12-24) showed that any program could use that port, so it is
gone, in Docker too.

**Speed over Wi-Fi.** The node's own TCP (gVisor's) sent a shared film at a
fraction of a Wi-Fi link's speed. Measured on 2026-12-25 from a MacBook Pro to a
MacBook Air on one Wi-Fi network, one connection: 4-53 Mbit/s, where the host's
Tailscale app reached 114-168. A 71 Mbit/s film stalled. Two causes:

- Slow start ended at the first rise in delay of 4-16 ms. Wi-Fi delay varies by
  far more, so the rate stopped growing almost at once.
- A pause longer than the retransmission timeout cut the rate. gVisor saw that
  the timeout was false, but only counted it.

`deploy/packaging/tailscale-gvisor-wifi.patch` fixes the first: slow start resumes
when the delay that ended it goes away within 20 round trips. A loss, a timeout,
or a sender that runs out of data cancels the return, so a real queue or a pause
in a film does not trigger it. The second is left to gVisor (gvisor/gvisor#17022):
the undo this patch once had could also reverse the response to a real loss.

Measured on 2026-12-26 with the same change on current gVisor, without Tailscale
around it (gvisor/gvisor#18985): 45 alternating pairs over that Wi-Fi network went
from a median of 85 to 232 Mbit/s, faster in 42 of the 45. Resent segments rose
from 0.04% to 0.33% and timeouts from 10 to 43 over the 45 runs of each. In
20,880 simulated transfers, steady links, bursts and outages were unchanged
(1.000) and links with varying delay were 1.58 times as fast, with about twice the
queueing delay at the 95th percentile. The patch itself, on the gVisor that
Tailscale 1.104.7 uses, was simulated the same day over 4,000 transfers: steady
links, bursts and outages unchanged (1.000), varying delay 1.96 times as fast
(1.80-2.14) with 2.6 times the queueing delay. An unchanged flow sharing a link
with a patched one kept 0.996 of its usual share (0.977-1.014) over 120 seeds; the
first 40 alone gave 0.969 (0.936-1.001), below the 0.95 set beforehand, which is
why the other 80 were run. The patch has not yet carried a film in a
built Tailscale. `TS_NETSTACK_ENABLE_RACK` made the real link slower.

A third cause is not fixed here. After a loss, gVisor walks every unacknowledged
segment for each ACK, so at the larger windows the patch allows, ACKs queue and
the retransmission timer fires although the resend arrived. gvisor/gvisor#19026
proposes an index for that. It changed no speed on this Wi-Fi link within the
noise (+11 Mbit/s, interval -25 to +49), and it is about 1,500 lines of new TCP
code, so the patch does not carry it until gVisor has reviewed it.

Only the macOS build carries the patch. The Linux packages and the Docker images
use Tailscale's own programs, which have the same code, so a sender there is
expected to be as slow towards a Wi-Fi viewer.

**A child left behind.** Linux ends the child with its parent. macOS has no such
rule, so before starting a node Cinema asks the control socket in its private
directory which process answers, and ends it if it is a `tailscaled`.

**Switching an existing install.** The owner chooses it in Settings.

1. The host's Tailscale carries sharing until the new device has been ready once.
   From then on the host is no fallback.
2. Both addresses stay published. New invitations carry only the new one.
3. For each share the owner sends one new device link, which the recipient
   accepts once. Cinema's certificate and grants do not change.
4. The owner ends the old connection: the address is unpublished, Cinema's Serve
   rule is removed from the host, and the host device's shares end.

While a server in the cluster runs an earlier release, a list of four addresses
cannot take the new one, so this server stays on the host's Tailscale. Until step 4 the owner can go back with
nothing lost. After it, going back needs a new device link for each share again.
Going back is refused when the computer has no Tailscale installed, because
nothing waits for the host to be ready as step 1 does for the node; a host that
is installed but signed out is accepted and shows as needing sign-in. A new
device link replaces one the recipient has not accepted, so Settings asks first.
The host device's shares in step 4 end on the next cleanup pass of the server
that keeps the API key, not at the click; they are matched by the device's name
at that pass, so a device renamed in between keeps its shares until the owner
ends them in the Tailscale admin console.
In a cluster, update the server that keeps the API key before switching another:
an older one cannot create device links.

## 6. Migration for existing host-worker installs

1. The new image ignores `sharing-host/request.json`; with no fresh request the
   worker reports the stale generation and changes nothing further.
2. `listener_profile = "docker_bridge"` and `require_host_egress_guard` remain
   parseable so old node configs start, but own-node mode supersedes them.
   Settings → Sharing shows "Old host helper" with the uninstall command when
   the installer's guard setting or the worker's `report.json` is present. A
   bridge profile written by hand is not a helper: it needs no uninstall and is
   not reported. Its egress is superseded, but its `bind` still applies and must
   be `0.0.0.0:32444` or `127.0.0.1:32444` for the own node to forward to it.
3. `scripts/uninstall-sharing-host` (one-time, run by the administrator,
   because root installed it): stop and remove the unit, registration and
   installed agent; remove the host Serve rule only if its ownership record and
   target still match; remove guard rules of the exact inserted shape; drop the
   generated overlay from `.env` `COMPOSE_FILE` and delete it; leave the state
   directory's backups for inspection; print the recreate command.
4. Peers learn the new endpoint through the published manifest:
   `merge_endpoint` replaces an entry whose SPKI matches, and Cinema's TLS key (and
   so its pin) is unchanged. Open item for slice C: a peer that last fetched the
   manifest through the old host endpoint must be able to refresh it after that
   endpoint is gone. Until that is solved, cutover order is: node joins and
   publishes, peers refresh, then the host Serve rule is removed.
5. Device invites issued for the old host device stay valid until revoked, but
   point at the host, not Cinema's node. Slice C adds a one-time re-issue: for each
   live grant, create a share of Cinema's node and retire the host share through
   the existing cleanup journal. Each recipient accepts the new share once.
6. `scripts/plurx-sharing-host`, `scripts/install-sharing-host` and the manual
   bridge recipe are deleted now rather than after a release: step 1 already
   stops the worker from doing anything for the new image, so they had no
   remaining use. Only the uninstaller remains.

lab6 never completed the install (the Compose-input refusal), so it needed only the
new image. Checked 2026-12-21 on `c71a514517`: sharing is ready on its own node,
and the uninstaller found nothing to remove. It has a hand-written bridge profile,
which that build still reported as an old helper.

## 7. Implementation slices

Built in one PR (noirr/plurx#2672). The cluster key hand-off followed in its
own PR (effort E-6950CFD928). The host-share re-issue with its cutover ordering
(the step 4 open item) is still deferred; it only matters for a host that
completed the old install, which lab6 is not. Slice D
first resolved names with DNS over TCP to 100.100.100.100 and connected through a
SOCKS5 port; the control socket replaced both (sections 2 and 5).

| Slice | Content | Focused checks |
|---|---|---|
| A | Image binaries, notices, `tailscale_program` path | image build; notice test |
| B | `sharing_node` supervisor: spawn/reap/backoff, socket/state dir, `HostMode::OwnNode`; a `--socket` argument on every CLI call (`command()` has none today) | unit tests with a fake `tailscaled` |
| C | Join via minted auth key, expiry disable, AuthURL fallback, Tailnet Lock state, device delete on removal, cluster key hand-off, host-share re-issue | `sharing_network` request tests against a fake API |
| D | `PinnedEgress::OwnNode` SOCKS5 connect in `sharing_tls`; LocalAPI name resolution in place of `sharing_dns` UDP | dial and resolution tests against local fixtures |
| E | Settings → Sharing states; legacy-component notice | sharing-management web checks |
| F | `--uninstall`, docs (this file, SHARING-HOST-SETUP, deploy/README) | installer unit tests |

Acceptance on lab6: fresh image, saved key only, sharing on → node joins, Serve on
the node, direct path to the M4 Air, invitation created and imported by the
M4 Air, 4K shared playback at the measured rate; sharing off → node offline, Serve
removed. Also: a container restart keeps the same device; with the API key expired
the node stays up; killing the child makes sharing dials fail closed (no
fallback route).

## 8. Fable review (2026-12-18)

Requested by the owner. Fable (Anthropic's top-level model, fresh context) read
this doc, both host scripts and the sharing code. It reviewed Tailscale facts
from its own knowledge, without checking live docs.

**Recommendation.** Embedded child `tailscaled`, as designed. The sidecar is "the
same objection in a smaller form": a second daemon the owner deploys, it brings
back the Compose precondition, and its lifecycle cannot follow the saved switch.
libtailscale adds cgo/Go to every Rust build for little gain. TUN breaks the
nonroot, `cap_drop: ALL` contract. Nothing better keeps plurxd the only service.

**Architecture fit.** It fits. Pinned TLS and UUID checks are untouched, the saved
switch drives the child, Serve reuses `native_setup_with_program`, and recipients
reach only Cinema's node, which is narrower authority than today. It is a design
update rather than a drop-in because of the DNS path and the CLI `--socket` gap;
both are now in slices B and D.

**Owner choices.** Disable key expiry: yes, on condition that removal deletes the
device and wipes its state (now the device lifecycle above). Untagged, user-owned:
yes, because tags need policy edits the design forbids. The cost: the node carries
the owner's full user identity, as the host device did. Tagged devices can also
be shared, so untagged is a policy choice, not a sharing requirement.

**Cluster.** One device per Docker node fits the endpoint and invite model. It
flagged API-key availability on other nodes and per-node hostnames; both are
addressed above.

**Corrections adopted:**
- auth-key delivery by file, not stdin/env;
- the `AuthURL` appears only after a login starts;
- the egress claim reworded (the SOCKS listener is not a tailnet-only route);
- DNS resolution for own-node mode;
- direct-path acceptance;
- a fixed SOCKS port with an ownership check (since replaced by the control socket);
- duplicate-state detection;
- `--uninstall` marked as new work;
- the restart, expired-key and fail-closed acceptance cases.

**Where views differ.**

| Topic | Fable | Author |
|---|---|---|
| Direct path behind Docker NAT | Likely to fall back to DERP; asked whether a published UDP port is allowed. | Docker's masquerade is usually endpoint-independent, so direct paths are the common case. Acceptance asserts it rather than assuming, and the published `41641/udp` line is an optional, documented remedy, not a default. |
| How peers learn the new endpoint | `merge_endpoint` replaces only on a matching FQDN or SPKI, so peers may be stuck on the old host endpoint. | The SPKI does match, because Cinema's TLS key is unchanged, so a refreshed manifest replaces the entry. The real gap is a peer refreshing after the old endpoint is gone; that is recorded as an open item, with cutover order as the interim rule. |

## 9. The original installer failure

The `install-sharing-host` failure that started this work ("An active Compose
input is missing") was first fixed in place: the installer named each missing
input and refused before writing. The same PR then deleted the installer (§6
step 6), so no host installer remains for that failure to come from.
