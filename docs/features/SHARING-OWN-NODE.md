# Sharing own node — Docker Cinema joins Tailscale itself, no host worker

**Status:** design proposed; implementation pending approval · **Updated:** 2026-12-18

Supersedes the Docker half of [host setup](SHARING-HOST-SETUP.md). The native
macOS and native Linux service paths are unchanged.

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
   runs `tailscale up --auth-key` against its own socket. The key is passed
   through the child's stdin/env, never argv, and never stored.
4. The node gets a stable hostname (`cinema-<server name>`), then plurxd disables
   key expiry for **its own device ID only**
   (`POST /api/v2/device/{id}/key {"keyExpiryDisabled": true}`), so the node keeps
   working after the user's API key (≤ 90 days) expires.
5. Inbound: the existing managed-native code path configures Serve **on Cinema's
   own node** (`serve --bg --tcp=32443 tcp://127.0.0.1:32444`). The listener stays
   the default `host_loopback` profile inside the container.
6. Outbound: plurxd dials peers through the node's loopback SOCKS5 listener
   (`--socks5-server=127.0.0.1:<port>`), a new `PinnedEgress::OwnNode` variant.
   Numeric targets only; pinned TLS and source-UUID checks are unchanged.
7. Device invites share **Cinema's node**, not the Docker host: the endpoint
   Cinema publishes is its own node's address, which `select_devices` already
   matches against the provider inventory.

With no API key saved, the node can still join interactively: plurxd surfaces
the `AuthURL` from `tailscale status` in Settings → Sharing as "Sign in to
Tailscale". The API key then only adds invitations and expiry management.

### What this removes

| Today (Docker) | With own node |
|---|---|
| Root systemd worker per registration | none |
| Host `tailscale serve` rule | Serve on Cinema's node, inside the container |
| Host iptables egress guard + `require_host_egress_guard` | not needed: tailnet egress is a loopback SOCKS connection to Cinema's own node; there is no routed path to leak |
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
directory on two hosts at once yields two processes with one node key; Tailscale
disconnects one. Documented; restore guidance says to stop the old one first.
Each Docker node in a cluster has its own data directory and so its own device.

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

**Throughput.** Userspace netstack costs CPU per byte. Shared playback of a 4K
remux needs ≈ 80–120 Mbit/s. Acceptance includes a measured stream at that rate
on m6. If it falls short, the fallback is TUN mode as an opt-in Developer
setting (advisory, not gating), not a return to the host worker.

**Visibility.** A new device named `cinema-<name>` appears in the owner's admin
console. Settings → Sharing shows its name, address, online state and expiry.

## 5. Native paths

macOS and native Linux service installs keep using the host's Tailscale exactly
as today; `HostMode::ManagedNative` / `UnmanagedNative` are untouched. Only
`HostMode::ExternalContainer` is replaced by `HostMode::OwnNode`, selected when
plurxd runs in a container. A native install never starts its own node.

## 6. Migration for existing host-worker installs

1. The new image ignores `sharing-host/request.json`; with no fresh request the
   worker reports the stale generation and changes nothing further.
2. `listener_profile = "docker_bridge"` and `require_host_egress_guard` remain
   parseable so old node configs start, but own-node mode supersedes them;
   Settings → Sharing shows "A legacy host sharing component is installed" with
   the uninstall command.
3. `scripts/install-sharing-host --uninstall` (one-time, run by the administrator,
   because root installed it): stop and remove the unit, registration and
   installed agent; remove the host Serve rule only if its ownership record and
   target still match; remove the iptables guard; restore the pre-install Compose
   inputs and node config from the retained backup; leave the state directory's
   backups for inspection.
4. Device invites issued for the old host device stay valid until revoked, but
   point at the host, not Cinema's node. Slice C adds a one-time re-issue: for each
   live grant, create a share of Cinema's node and retire the host share through
   the existing cleanup journal. Each recipient accepts the new share once.
5. After one release, `scripts/plurx-sharing-host` and the install path are
   deleted; only `--uninstall` remains.

m6 never completed the install (the Compose-input refusal), so it needs only the
new image.

## 7. Implementation slices

| Slice | Content | Focused checks |
|---|---|---|
| A | Image binaries, notices, `tailscale_program` path | image build; notice test |
| B | `sharing_node` supervisor: spawn/reap/backoff, socket/state dir, `HostMode::OwnNode` | unit tests with a fake `tailscaled` |
| C | Join via minted auth key, expiry disable, AuthURL fallback, Tailnet Lock state | `sharing_network` request tests against a fake API |
| D | `PinnedEgress::OwnNode` SOCKS5 connect in `sharing_tls` | dial tests against a local SOCKS fixture |
| E | Settings → Sharing states; legacy-component notice | sharing-management web checks |
| F | `--uninstall`, docs (this file, SHARING-HOST-SETUP, deploy/README) | installer unit tests |

Acceptance on m6: fresh image, saved key only, sharing on → node joins, Serve on
the node, invitation created and imported by the M4 Air, 4K shared playback at
the measured rate; sharing off → node offline, Serve removed.

## 8. Already fixed

`install-sharing-host` now names each missing Compose input (and the label it
came from) and refuses before creating its backup or request directory.
