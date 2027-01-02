# Deploying plurx

The plurx server is a static binary (`plurxd`) with an embedded web app.
Native GUI installations also install a separate tray app and controller helpers;
headless installations keep the server-only dependency closure. Pick the path
that matches your setup.

Managed offline subtitle setup initially ships its pinned recognizer in the
Linux Docker image and the native macOS release archive/source installer.
macOS keeps the verified bundle in `runtime/subtitle-engine/` beside `plurxd`;
Docker uses `/usr/local/bin/subtitle-engine/`. The macOS source installer
builds the engine automatically and needs CMake among its build prerequisites.
Native Linux `.deb`/`.rpm`, native systemd source installs, Windows, Raspberry
Pi native installs and headless or explicit server-only binary installs do not yet package this managed
engine and are unqualified for setup without a terminal. Existing advanced
local-engine configuration remains separate from managed package readiness.

This document deploys the server. Native Android and Apple delivery runs from
the macOS Ansible controller because that host owns adb pairing, Xcode signing,
and App Store Connect authentication; see
[`docs/PUBLISHING.md`](../docs/PUBLISHING.md#ansible-owns-the-repeatable-mobile-deploy).

For Apple, `scripts/ship --apple` means test, archive, and upload to
TestFlight. There is no direct-install step for the fleet: after the upload is
accepted, each iPhone, iPad, and Apple TV installs that build through
TestFlight. “Deploy to all Apple devices” therefore includes that explicit
on-device install/update step.

## Upgrading a standalone server

Back up an existing standalone installation before upgrading. An unconfigured
server opens native SQLite. If it recognizes a legacy private one-voter store,
it logs where it moved the old storage and starts with an empty library. For
how existing cluster admission, resource custody, and explicit cluster
settings affect an upgrade, see the [storage upgrade guide](../docs/cluster/STANDALONE-SQLITE-PORT.md#storage-choices-when-upgrading).

## Raspberry Pi 5 — automated setup

On 64-bit Raspberry Pi OS Trixie Desktop, run setup from the cloned repository as your normal
desktop user. It presents the installation plan and requests `sudo` for system
changes. Docker is the default server runtime; the HDMI browser runs in the
normal desktop session.

```sh
make pi-setup                                      # Docker server and HDMI launcher
make pi-setup PI_SETUP_FLAGS='--server-runtime native' # native binary with systemd instead
make pi-setup PI_SETUP_FLAGS='--role server'         # headless server only
make pi-setup PI_SETUP_FLAGS='--role cinema --url http://media1:32400' # HDMI client only
```

These are alternative first-install commands. Add `--media /mnt/movies` for
each existing media directory; Docker mounts these paths read-only at the same
location. Add `--autostart` to start the launcher when you log into the desktop.
Setup does not change OS login settings. Use `--dry-run` to inspect the plan and
`--yes` for an unattended install.

The Pi runtime supplies the request decoder, pixel-layout conversion and a
separate static scanner parser; it also provisions an isolated HEVC-capable
Chromium for the launcher. The browser sandbox remains enabled and the system
browser remains available. Initial installation builds the server and media
runtime from pinned source, so it needs network access, free disk space and
time to compile.

```sh
make pi-status       # inspect the owned installation
make pi-upgrade      # apply the checked-out revision, retaining installation choices
make pi-uninstall    # remove owned installation files, retain databases and login profile
```

Setup refuses to overwrite an existing deployment it does not own. Upgrade
stages its replacement before switching the server and restores the previous
artifact if readiness fails. Shared prerequisites remain installed on ordinary
uninstall. The [Pi installation plan](../docs/clients/RASPBERRY-PI-INSTALLATION.md)
describes ownership and recovery; the [live Pi status](../docs/clients/RASPBERRY-PI-STATUS.md)
records verification, including display-output limitations. An installed
decoder does not establish HDR or Dolby Vision HDMI output on a particular TV.

## Docker / Compose (recommended for homelabs)

Linux replicated source ownership requires the actual host machine and boot
identities. The tracked Compose file supplies read-only `/etc/machine-id` and
procfs boot-ID binds with missing-source creation disabled. Preserve them in
overrides; startup refuses an invalid reboot-recovery identity before serving.
The [source-custody recovery procedure](../docs/server/SOURCE-CUSTODY-RECOVERY.md#15-linux-replicated-startup-requires-actual-host-identity)
explains why adding mounts now cannot repair an old empty-identity record.

One command from the repository root brings the stack up for the first time:

```sh
make install-docker
```

It writes `deploy/.env` (with your uid/gid) and
`deploy/docker-compose.override.yml` from their examples when they are
missing, creates the data directory named in `.env`, runs `make docker-up`,
and then waits for `/readyz` and prints the version the server reports.
On a Linux laptop's ordinary local graphical login, this also downloads and opens
an unprivileged **host** tray for that exact Compose deployment. The container
image stays headless. Headless, SSH-only and root installs skip the GUI; root
prints a command to run later as the desktop user. To add the tray to an
already-running checkout without recreating its containers, run:

```sh
python3 scripts/install-compose-tray --checkout "$PWD" --update-mode source
# For a deployment made with docker-image-up, select --update-mode published instead.
```

The host needs Python 3, the GTK4 runtime, `xdg-utils` and access to the selected
local Docker Unix socket. The installer downloads the latest stable standalone
tray for amd64 or arm64 from GitHub and verifies its release `SHA256SUMS` before
staging. It installs runtime packages only; Rust, GTK development headers and a
host server package are not needed. Initial download verification uses GitHub
HTTPS/checksums, separately from the native updater's signed manifests.
Use `--tray-release vX.Y.Z` to select a stable tray release. A release without
tray artifacts fails before runtime package changes and never falls back to
compilation. Developers can explicitly choose `--build-tray`; with Make use
`INSTALL_FLAGS=--build-tray`. This supports the standard two-service project in
`deploy/docker-compose.yml`, including local overrides that retain the owned restart-policy variable.
Literal restart overrides are refused before promising persistent startup.
Refresh preserves the explicit source/published deployment choice. The tray pins Docker
engine, full container and image identities; after `make docker-up` recreates
containers, rerun the command to refresh that same selection. It refuses a
remote engine or ambiguous selection. **Start server automatically** persists
Docker's `always` / `no` policy in `deploy/.env` and updates both containers;
Docker itself must start at boot. An existing `unless-stopped` policy remains
until explicitly changed. Tray login is a separate user preference. Stop and
Restart request graceful TERM without forced container termination.

Container upgrades continue through `make docker-up` for source or the qualified
`make docker-image-up` path for published images. The tray explains this when
checking for updates; it does not apply native GitHub release archives to an
image. Use `INSTALL_FLAGS=--server-only` to skip host controls explicitly.

Host-specific bits (media mounts, explicit GPU selections, and shared Docker networks) live in
that untracked override file, so pulling updates never conflicts with local
edits — put your mounts there and run `make docker-up` again; that is
the deploy from then on. By hand, the same first run is:

```sh
cd deploy
cp .env.example .env                   # PUID/PGID, ports, the data directory
cp docker-compose.override.example.yml docker-compose.override.yml
$EDITOR docker-compose.override.yml   # your media mounts (host:container:ro)
cd .. && make docker-up                  # builds from source; stamps the commit into the build
```

The image `make docker-up` builds is the SQLite-only daemon unless this host
is configured for a cluster: `scripts/plurxd-variant --compose` picks the
cluster build only for `[cluster]` settings in the mounted plurx.toml,
`PLURX_CLUSTER_*` in the service environment, or cluster storage already in
the data directory, and prints why. Set `PLURXD_VARIANT=standalone` or
`PLURXD_VARIANT=cluster` in `.env` to choose yourself. The image's
`tv.plurx.plurxd-variant` label says which one it carries.

Open `http://<host>:32400` and create your admin account. If Plex still owns
TCP 32400, set `PLURX_HTTP_PORT` in `.env` and use that port instead.
Library paths in
the web UI are the *container-side* paths (e.g. `/media/movies`). For
hardware transcode, `make docker-up` detects local Linux GPUs and their
device groups automatically. NVIDIA hosts need NVIDIA Container Toolkit
installed and configured for Docker. If another service (a
still-running Plex) owns UDP 32414, set `PLURX_GDM_PORT` in `.env`
(see `.env.example`).

The base Compose stack keeps `plurxd` on ordinary Docker networking and
publishes TCP `PLURX_HTTP_PORT` (32400 by default) plus UDP 32414. Your
override may therefore attach it to an external network such as `media`. A
separate `plurx-discovery` companion uses host networking only for Bonjour
`_plurx._tcp`; it reads the server identity through the selected published
port and advertises that port with the host's LAN address. That split keeps
automatic iPhone, iPad, Apple TV, and Android discovery without moving the
media server off the networks its peer services use.

When `PLURX_SERVER_NAME` is still the default `plurx`, the companion advertises
the Docker host name plus its LAN address, so a picker says
`lab6 · 10.42.1.20` instead of showing another anonymous `plurx` row. Set a
custom `PLURX_SERVER_NAME` when a room or role name is clearer; the custom name
replaces the host name while the address remains visible. Cluster nodes are
named the same way — every node of one logical server reports the same
`PLURX_SERVER_NAME`, and it is the host name and the address that tell them
apart. A node with neither falls back to the first twelve characters of its
node id, which is the only case where a picker shows a UUID.

### Sharing joins Tailscale as Cinema's own device

Docker Cinema needs nothing on its host to share: no host Tailscale, helper,
bridge or published port. While Settings → Sharing is on, the container runs
its own Tailscale node (userspace networking, the container's own user, no
added capability) with its state under the data directory's `sharing-node/`.
Save a Tailscale API key under Settings → Sharing → Private network and Cinema
signs that device in by itself, as `cinema-<server>-<node>`, and keeps it signed
in; without a key, Settings shows a sign-in link instead. Sharing off takes the
device offline; **Remove Cinema's Tailscale device** deletes it from the
tailnet. See [the design](../docs/features/SHARING-OWN-NODE.md).

If a host shows a direct connection is not possible (Settings reports a relayed
path), publishing the node's UDP port `41641/udp` in your Compose override lets
peers connect directly. That is optional.

A host where an earlier release's sharing helper was installed keeps working
on the new image, and Settings → Sharing reports the leftover helper. Remove it
once, as an administrator, from the Cinema checkout:

```sh
python3 scripts/uninstall-sharing-host
```

It removes only what that installer added and prints how to recreate Cinema
without the old sharing bridge.

Provision a node-only TLS identity in the existing data directory before
starting Sharing. The CLI refuses to overwrite existing identity files:

```sh
cd deploy
docker compose run --rm --no-deps plurxd sharing init-tls --key-directory /var/lib/plurx/sharing-tls
```

The host operator configures raw TCP Serve to preserve the Cinema TLS pin:

```sh
tailscale serve --bg --tcp=32443 tcp://127.0.0.1:32444
tailscale serve status --json
```

Outbound peer sockets bind the configured container address and still accept
only verified numeric Tailscale destinations, pinned TLS and authenticated
Source identities. The host must provide and qualify forwarding/SNAT from
that bridge to Tailscale. Qualify from inside the actual container, including
rejection of a WAN route when Tailscale is unavailable. If private name
resolution cannot reach Tailscale's resolver, provision the verified numeric
endpoint hint through Sharing administration. There is no public DNS,
redirect or environment-proxy fallback. Network qualification remains open
until its runtime receipt exists; choosing this profile does not certify it.

### Writable media is a narrow, explicit opt-in

Every shipped media mount remains read-only. Keep permanent Dolby Vision
Profile 7 → 8.1 conversion **Off** for a library unless all of the following are
true:

- A tested backup exists outside the writable library. **Keep the Profile 7
  original** remains the safer policy, but a sibling original is not a backup
  of the filesystem that contains it.
- plurxd runs as a dedicated Unix uid that no downloader, organizer, shell job,
  or other application uses. The private cleanup anchor isolates other users;
  POSIX cannot isolate a second process deliberately given the daemon's uid.
- The exact library path is writable and traversable by that uid. Other
  libraries and the surrounding media root remain read-only.
- Source, hidden sibling workspace, recovery hard link, witness, and cleanup
  anchor live on one mounted filesystem that supports hard links, atomic rename,
  Unix ownership/modes, and durable file and directory sync. Object-store/FUSE
  adapters that only approximate those operations do not satisfy the contract.
- Every voter that may lease conversion work sees that same mounted filesystem
  with the same write semantics. If one voter cannot, keep conversion Off.

The full publication, recovery-guard, witness, and tombstone lifecycle is in
[`docs/OPERATIONS.md`](../docs/OPERATIONS.md#permanent-dolby-vision-profile-7--81-conversion).
Silence is not proof of a mount: the worker deliberately refuses cleanup when
the source-parent witness is absent.

For Compose, set `PUID` and `PGID` to a dedicated host service account, grant
that account access to only the opted-in library, and add a separate writable
bind rather than changing the broad `/media` bind. The default uid `1000` is
commonly the interactive login user and does **not** satisfy this boundary for
permanent conversion.

```yaml
services:
  plurxd:
    volumes:
      - /mnt/nas/media:/media:ro
      - /mnt/nas/media/dv-conversion:/media-dv-conversion:rw
```

Add `/media-dv-conversion` as its own library in Settings. Do not overlap a
writable child with a library configured through the read-only parent path;
one container path should name each opted-in file. Confirm the effective uid
with `docker compose exec plurxd id`, prove that account can create, hard-link,
sync, rename, and remove a sibling test file on the real mount, then delete the
test artifacts before enabling conversion.

### Recording needs a writable DVR root, and no shipped mount is a good one

Every *media* mount this stack ships is read-only, which is the right default.
The one writable bind it does ship is the data volume,
`${PLURX_DATA:-/srv/plurx}` at `/var/lib/plurx`, and nothing in the code stops you
pointing `dvr.root` inside it — on a single-node install that will record
today. Do not. That volume holds the database, and it is node-local: captures
would compete with the database for space, a full disk there takes the server
down rather than just the DVR, and no other node can serve what the owner
wrote.

So in practice recording needs a bind the shipped Compose file does not create
for you. Add it in `docker-compose.override.yml`:

```yaml
services:
  plurxd:
    volumes:
      - /mnt/shared/plurx-dvr:/dvr:rw
```

Then set `dvr.root` in Settings to the **container** path (`/dvr` above).

Three requirements, and the last two are the ones that bite:

- **Writable** by the uid the container runs as (`PUID`:`PGID`). Create the host
  directory owned by that account before the first start.
- **The same underlying filesystem on every node.** The owner node writes the
  capture and any node may serve it back through the ordinary VOD path, so a
  path that exists on one node only produces recordings the rest of the fleet
  cannot play. In a cluster this means a real shared filesystem — the same
  requirement the shared cache has, for the same reason.
- **Free space above the floor**, which defaults to **50 GB**
  (`dvr.free_floor_gb`). This one is silent and absolute: below the floor every
  scheduled row goes to `Conflict` with "disk below the free-space floor" and
  *nothing records at all*, on a root that is present and perfectly writable.
  A small test share is the easiest way to be defeated by this.

Do not satisfy this by making the `/media` bind writable. Keep the DVR root a
separate path outside the read-only media root, exactly as permanent Dolby
Vision conversion keeps its opted-in library separate above — and note that the
owner creates a `Recordings` library pointed at the DVR root the first time it
sweeps, so a root nested inside an existing library path gives you two
libraries over the same files.

Settings → Developer lists what recording needs and whether each part is met.
**It is advisory and gates nothing** — it exists so a failure has somewhere to
point. Read the whole card before blaming the mount, because the row that is
red is often not this one:

- *The tuner owner can write to the DVR root* — a real probe, but only on the
  owner. On any other node it reports `Unobservable`.
- *Every node can read the DVR root* — always `Unobservable` in a cluster: a
  node sees its own filesystem and no peer's. `Unobservable` is not `Met`;
  check it yourself with `ls` on each node. (On a single-node install it says
  so instead — the node that records is the node that serves.)
- *The DVR root has room above the floor* — the 50 GB default above.
- *The guide reaches far enough to schedule from* — `Unmet` on a free
  HDHomeRun tier, which records what is on but gives a series rule nothing to
  schedule. A subscription tier or an XMLTV source is what changes it, and no
  amount of fixing the mount will.

Recording itself runs only on the Live TV owner node, so `ps` on any other node
shows nothing even when everything is working.

Do not add `network_mode: host` to `plurxd`. Compose forbids one service from
declaring both host networking and `networks`, so doing that recreates the
configuration error the companion is designed to avoid. If the Docker host
cannot provide host networking, the server still works at
`http://<host>:<PLURX_HTTP_PORT>`, but native clients must use manual entry.

### Pull a prebuilt fleet image

The Compose service still builds from the checked-out Dockerfile by default.
Set `PLURX_IMAGE` only when one builder publishes an image that every server
should pull:

```bash
git fetch origin
git switch --detach origin/main # the checkout must match the published image
cd deploy
printf '%s\n' \
  'PLURX_IMAGE=forge.lan:3000/noirr/plurxd:main' >> .env
cd ..
make docker-image-up         # pulls, proves the budget, then uses --no-build
curl -fsS http://127.0.0.1:32400/readyz
```

On a replicated cluster, run `make docker-image-up` and the readiness probe on
one voter at a time, and require `/readyz` to return 200 before advancing. The
target pulls while the existing voter runs, freezes the pulled image ID, and
requires its nonempty `org.opencontainers.image.revision` OCI label to match
the clean checkout before any checkout-owned budget proof runs. It also
requires the server and discovery companion to resolve to that same frozen ID.
Only then does it derive and prove one exact startup period, ask the cluster
whether this voter may go, and replace it with
`compose up --no-build --pull never`. The replacement is refused while another
voter is down or not ready, and the command fails if the new container keeps
restarting. `make docker-up` asks the same way; `docker compose up -d` typed by
hand does not. See
[the check](../docs/cluster/DOCKER-REPLACEMENT-CHECK.md).

The post-merge Forgejo job runs `scripts/registry-push` after the complete
`main` validation fan-out. It publishes the moving `main` tag only after the
immutable `sha-<12hex>` image passes its registry-side identity and smoke
checks. Versioned releases keep the separate `latest` alias. Use the immutable
tag for rollback:

```bash
git fetch origin
git switch --detach <old-40-character-sha>
sed -i.bak \
  's|^PLURX_IMAGE=.*|PLURX_IMAGE=forge.lan:3000/noirr/plurxd:sha-<first-12-characters>|' \
  deploy/.env
make docker-image-up
curl -fsS http://127.0.0.1:32400/readyz
```

The 40-character checkout SHA and the image's `sha-` tag must name the same
commit. A mismatch is refused before the startup-budget checker or replacement
runs; use the exact revision printed by the target rather than guessing which
commit a moving tag contains.

On Linux, a server that has started once on a build with the 2026-12-25 custody
change (a new device number is still the same installation) does not start on an
older one: roll back only to a commit that contains it. Why:
[custody record](../docs/performance/ADAPTIVE-RESOURCE-CUSTODY.md#backup-copies-and-moves).

If the registry is unavailable, the tracked `build:` block remains the local
fallback. Build the checked-out revision with `make docker-up`; it preserves
the build stamp and does not require the registry to answer. The noirr fleet's
registry operations and recovery runbook live in
[`docs/OPERATIONS.md`](../docs/OPERATIONS.md#the-fleet-registry--build-once-pull-everywhere).

### Build once, deploy to several hosts

`make docker-up` compiles the image on the host it runs on, so deploying one
commit to several hosts compiles it on each of them. Point every host at an
image repository they can all reach, in any OCI registry (a self-hosted
`registry:2`, Harbor, Gitea or Forgejo, GHCR, Docker Hub), and only the first
host compiles:

```bash
# deploy/.env on every host
PLURX_IMAGE_REPOSITORY=registry.example:5000/you/plurxd
```

Log each host in once (`docker login registry.example:5000`). For a plain-HTTP
registry, also list it under `insecure-registries` in `/etc/docker/daemon.json`.

Then run `make docker-up` on every host at the same commit, together or one by
one. Hosts take turns, so started together they still compile once:

1. **The first host** takes the turn and finds nothing for this commit. It
   builds as before, pushes
   `registry.example:5000/you/plurxd:build-<commit>-<arch>-<variant>`, then
   replaces its container. The build is shared even if the cluster refuses the
   replacement, so a shared image has not been proven to start. If one build
   came out bad, delete its tag, or build locally once with
   `PLURX_IMAGE_REPOSITORY= make docker-up`.
2. **Every other host** waits, naming the host it is waiting for, while its old
   container keeps running. On its turn it checks for that tag after it resolves its hardware
   overlay. It pulls the image and confirms the commit label matches its own
   `HEAD` and the platform matches its own. Then it proves the startup budget
   against that image and starts it without compiling. The log line names the
   image ID it used.

A cluster member keeps the turn until its container is healthy, so voters
restart one at a time. If it turns unhealthy instead, that host says so, but the
next one still goes ahead: deploy a risky commit to one host first. The turn is one small image in the same
repository, tagged `deploy-turn`, that the deploying host refreshes (a reset adds
`deploy-turn-cleared`). It ends
with the deploy, including after a failed build or Ctrl-C. A host that finds
its own interrupted deploy still holding the turn takes over within seconds. If
a host loses power, another one goes ahead after about ten minutes. If the
registry cannot carry the turn, the host says so and deploys on its own.

To see or clear the turn, from any of the hosts:

```bash
make docker-turn         # who holds it
make docker-turn-reset   # clear it, whoever holds it
```

A reset does not stop a deploy that is still running. That deploy carries on
without the turn, so the next host may restart its voter at the same time: stop
the deploy first, or check that it is gone. A host on a checkout without this
command may still wait for a running deploy that was reset.

Any host may win the first turn. If one compiles much slower, make it wait
longer to claim one, in seconds, in its `deploy/.env`: `PLURX_DEPLOY_TURN_DELAY=30`.
On the host that should build, set it to `0`. Claiming a turn takes about 30
seconds, and that host compiles meanwhile. It stops if another host wins the
turn. Leaving the setting out adds no wait, but does not compile early.

Hosts that share a repository share the turn, whatever their architecture or
cluster. Give separate clusters separate repositories if they should not wait
for each other. The deploying host and each waiting one read both tags about
once a minute; on a registry that limits pulls, such as Docker Hub, that
counts towards the limit.

Things to know:

- **Same commit, clean checkout.** Hosts find each other's builds by commit,
  so check out the same commit everywhere. A checkout with any tracked or
  untracked change builds locally and shares nothing. Copies you keep of
  `deploy/.env` or `deploy/docker-compose.override.yml`, such as `.env.bak`,
  are ignored and do not count.
- **Same architecture.** An arm64 host does not use an amd64 build. The first
  host of each architecture builds and shares its own copy.
- **Only the standard image.** Some hosts' Compose files pin their own image:
  the Raspberry Pi runtime overlay from `--prepare-pi`, or an `image:` line in
  a host override. Those hosts always build locally and never pull or push.
- **Sharing never fails a deploy.** An unreachable registry, a missing login,
  a malformed setting or a refused push prints one line, and the host builds
  for itself. Without the setting nothing is printed and nothing changes.
- **One build runs everywhere.** Every host then runs the image the first host
  built. To check a commit on one host first, deploy that host alone.
- **Hosts remove their old builds.** Once `make docker-up` sees plurxd
  healthy, it removes `build-*` images that no container uses, keeping the five
  this host tagged most recently. It counts the configured repository's path
  (`you/plurxd`) under any registry address, so builds from a previous address
  go too; an image with any other tag stays, so `docker tag` one to keep it.
  The registry may no longer hold a removed build, so it may have been the last
  copy.
- **Registry retention is yours.** Each shared commit adds one image per
  architecture. Use your registry's retention or cleanup policy to remove old
  `build-*` tags, for example keeping the last five.

Exported in the environment (it does not read `deploy/.env`),
`PLURX_IMAGE_REPOSITORY` is also the repository `scripts/registry-push`
publishes versioned `sha-<12hex>` and `main` images to (see "Pull a prebuilt
fleet image" above). `build-` tags are separate: a host's own build of a
commit, not a published image.

### Contained producers (opt-in)

[`container-native-root/`](container-native-root/README.md) lets a
containerized plurxd run each finite producer in its own cgroup. No default
install uses it, and it is unproven on real hardware. Read
[its guide](../docs/performance/ADAPTIVE-PLAYBACK-CONTAINER-ROOT.md) first: it
loosens two container boundaries and restricts later downgrades.

### Project name

The compose file pins `name: plurx`. Left to itself, Compose names the project
after the directory holding the file — which here would be `deploy`, a name a
great many other self-hosted stacks also use. Two stacks that resolve to the
same project name *are* the same project as far as Compose is concerned:
`docker compose ps` in one lists the other's containers, and `up
--remove-orphans` or `down` in one **deletes** the other's, on the reasoning
that they aren't in the compose file it just read. The container disappears
outright rather than exiting, so there is no exit code and no log left to read.

Don't remove the `name:` line, and if you run several stacks from directories
called `deploy`, give each of them one too.

### The data directory

The authoritative database, identity, secrets, and compatibility cache layout
live in one directory, bind-mounted from the host:

```yaml
- type: bind
  source: ${PLURX_DATA:-/srv/plurx}
  target: /var/lib/plurx
  bind:
    create_host_path: false
```

Create it before the first run, owned by the uid the container runs as
(`PUID`:`PGID` in `.env`):

```sh
sudo install -d -o $(id -u) -g $(id -g) /srv/plurx
```

Compose refuses to start when the directory is missing instead of letting
Docker create it. A directory Docker creates is owned by root, the container
cannot write it, and plurxd would crash-loop on its first `mkdir` (for example
`creating configured artwork cache directory /var/lib/plurx/artwork:
Permission denied`). The preflight that `make docker-up` and
`make docker-image-up` run checks the directory first, and the cache and
scratch roots too when `PLURX_CACHE_DIR` or `PLURX_TRANSCODE_DIR` is set and
bind-mounted. Each must exist, be a directory, and be writable by
`PUID`:`PGID`. If not, the preflight stops before anything is built or
restarted and prints the command that fixes it. It judges ownership only on a
local, rootful native-Linux engine, the one place where the host's view of the
directory is the container's. Under a remote engine, Docker Desktop, rootless
Docker or userns-remap, the daemon's own refusal of a missing source is the
check. A directory with a POSIX ACL, or a `group_add` given by name, is checked
only for existence.

To isolate heavy I/O, retain that state mount and add two host-specific
override mounts:

```yaml
services:
  plurxd:
    environment:
      PLURX_CACHE_DIR: /var/cache/plurx
      PLURX_TRANSCODE_DIR: /var/tmp/plurx-transcode
    volumes:
      - /srv/plurx-cache:/var/cache/plurx
      - /srv/plurx-scratch:/var/tmp/plurx-transcode
```

The same block is commented out in `docker-compose.override.example.yml`;
uncomment it rather than retyping it.

Create both with the daemon uid/gid. Cache survives restarts. Scratch must be
empty on first start and must not be a path under `PLURX_DATA`; plurx claims it
with `.plurx-transcode-scratch`, then removes only its verified children at
later starts and fails startup if cleanup is incomplete. The scratch mount must
be owned by the container uid — another uid refuses startup, while a
container-uid-owned mount that is group/world-writable is repaired to `0700`
with a warning. Do not bind the same host directory at a persistent path and
the scratch path. If `PLURX_SHARED_CACHE_DIR` is configured, keep that mount
separate from all three paths too; a missing shared mount retains node-local
fallback and is not created by storage preflight. Neither local path is searched
for a database.

Setting `PLURX_CACHE_DIR` on an existing install moves nothing — the daemon
warns while the legacy trees still hold bytes and starts anyway. Copy
`<data>/artwork`, `<data>/cache/transcode`, `<data>/cache/subs`, and
`<data>/cache/renditions` to the same child names below `<cache>`. Stop the
daemon and delete `<data>/cache/runtime`; that ffmpeg state is regenerable and
the next start creates `<cache>/runtime` as needed. `cp -a <data>/cache
<cache>` is wrong: it nests every child below `<cache>/cache`, where nothing
reads it. Roll back by stopping one non-leader, copying persistent bytes to the
legacy data-root children, discarding the replacement runtime cache, removing
these settings/mounts, and proving `/readyz` before moving the next voter.
Delete the two keys before installing an older image: `[storage]` rejects
unknown fields, so an older binary fails to parse the config rather than
ignoring them.

**Why a bind mount and not a named volume.** A named volume lives at a path
Docker chose, and pointing a container at one that does not exist yet is not an
error — Docker creates an empty one, plurxd initialises a fresh database in it,
and the first-run setup screen appears. That is indistinguishable from losing
your library, and it happens for undramatic reasons: renaming the deployment
directory, recreating the stack in a way that drops the volume, a `down -v`
typed in the wrong terminal. A path you can `ls` cannot go missing quietly.

**Moving from the old named volume.** Revisions before this used
`plurx-data:/var/lib/plurx` (and older ones `<project>_plurx-data`, usually
`deploy_plurx-data`). Copy it across once, with the stack down so you are not
copying a live database:

```sh
docker compose down
docker volume ls | grep plurx-data                  # confirm the source name
sudo install -d -o $(id -u) -g $(id -g) /srv/plurx
docker run --rm -v plurx-data:/from -v /srv/plurx:/to \
    alpine sh -c 'cd /from && cp -a . /to'
sudo chown -R $(id -u):$(id -g) /srv/plurx
docker compose up -d
```

Keep the old volume until you have confirmed your users and libraries are
intact, then `docker volume rm plurx-data`.

**Checking what is actually mounted.** One command, worth running whenever
something that should have persisted did not:

```sh
docker inspect -f '{{range .Mounts}}{{.Type}} {{.Source}} -> {{.Destination}}{{"\n"}}{{end}}' plurxd
```

Nothing mapping to `/var/lib/plurx` means the next rebuild loses everything.

## Optional native HTTPS

HTTPS is an additional listener, off by default. Settings → Developer → HTTPS
edits the addressed node and applies changes at its next restart. While HTTPS
is active, HTTP app/API requests temporarily redirect to HTTPS on the same
hostname, preserving path, query, method and body. Health/readiness, metrics,
discovery, internal RPC and Plex/Jellyfin compatibility retain their HTTP paths.
Discovery may still advertise HTTP; opening the app follows the redirect.
Trust installation and physical browser/native playback qualification remain
open in [the build ledger](../docs/server/HTTPS-BUILD.md).

For Docker/Compose, save the desired enabled state and port in the HTTPS card,
then apply it from the checkout with `make docker-up` (source build) or
`make docker-image-up` (prebuilt image). These commands generate a temporary
port mapping **only while HTTPS is enabled**, using the same TOML → node-local
`https-settings.json` → container environment precedence as the daemon. They
recreate the container when its publications change; a tray restart or
`docker restart` cannot change Docker port mappings. Disable HTTPS and run the
same command to remove the generated publication.

The host port defaults to the configured HTTPS port (32443 initially). Set
`PLURX_HTTPS_HOST_PORT` in `deploy/.env` to choose a different host port.
The rollout forwards a remapped port as `PLURX_HTTPS_REDIRECT_PORT` inside the
container, so `443:32443` redirects to HTTPS port 443. A single fixed manual
publication is handled the same way. For multiple or dynamically allocated
host ports, explicitly set `PLURX_HTTPS_REDIRECT_PORT` in the container's
`environment` to the port clients should use; ambiguous mappings are refused.
Existing explicit TCP publications for the configured container port retain
their operator-chosen host address and port. Remove an old manual HTTPS
publication from your override if you want disabling HTTPS to remove it too.
The automatic path requires readable bind-mounted settings/configuration or
Compose file configs and a local Docker engine; it refuses opaque mounts or
remote-engine paths rather than guessing the state. For a remote engine, run
the rollout command on its host.
Direct `docker compose up` does not generate this overlay; use the Make targets
for conditional publication. Dockerfile `EXPOSE` metadata is not needed for
explicit port publication. With host networking, no mapping is added: the
listener binds directly to the host.

Leaving both certificate paths empty generates and retains a self-signed
identity under the existing data bind mount. Keep that data through container
replacement and back up its private bundle as a secret. For supplied material,
mount a directory read-only and use **container-side** paths in the HTTPS card:

```yaml
services:
  plurxd:
    volumes:
      - /srv/plurx/tls:/etc/plurx/tls:ro
```

Set certificate path `/etc/plurx/tls/fullchain.pem` and key path
`/etc/plurx/tls/privkey.pem`. The configured service uid must be able to read
both files. Unix certificate-manager symlinks are supported when their targets
are visible inside the container; mount the necessary directory tree, rather
than an individual renewing file. Windows supplied identities require regular
local disk files without reparse points, device, pipe or UNC namespaces.
Startup loads renewals only after restart.

For systemd, the existing writable data directory admits generated identity
without expanding `ReadWritePaths`. Place supplied files in a directory the
`plurx` service user can read, such as `/etc/plurx/tls`; the unit's
`ProtectHome=true` hides home directories. Adding `ReadOnlyPaths` cannot make a
hidden home path visible. Keep supplied private keys readable only by their
intended service identities and apply certificate renewals with a planned
restart. While the current process is running, its existing HTTP endpoint can
save corrected desired settings. Enabled invalid TLS at the next restart
refuses daemon startup, so HTTP is unavailable then: stop the service, disable
HTTPS through local configuration or `PLURX_HTTPS_ENABLED=false`, and restart
before repairing the desired configuration. See the recovery instructions below.

Download the active **public** certificate chain from the card, verify its
fingerprint and establish trust in each client explicitly. Generated SANs must
cover the actual hostname/IP used. An unverified address link is only a link;
it does not install trust, probe reachability or carry a sign-in credential.
See [the HTTPS operations guide](../docs/OPERATIONS.md#optional-https-and-persistent-identity)
for precedence, node-local revision guards, identity replacement and recovery.

## Bare metal

```sh
make install-binary # core binaries and, in GUI sessions, system tray binaries
# On a GUI host use Start in the tray. A fresh server stays stopped and startup stays off.
# On a headless host the standalone command remains:
plurxd run
```

On macOS and supported Linux desktops the target installs the complete managed
core/controller/companion cohort; closing the tray leaves the server running.
Existing running and startup preferences survive reinstallation. Headless and
explicit `INSTALL_FLAGS=--server-only` installs retain the standalone binary
path and acquire no GTK dependencies. A bare `cargo build` or manual copy of
`plurxd` installs only the daemon.

`make install` selects the native Windows service, systemd on Linux, or launchd
on macOS. `--dry-run` prints the plan. `--binary <path>` supplies an exact-source
prebuilt daemon; desktop companions still require their host build tools.
Custom `--prefix` is available on the explicit server-only path. Package-managed
Linux removal uses apt/dnf; the legacy uninstall refuses a native record before
changing files. On macOS, `make uninstall` hands a native install to its own
`plurx-control uninstall --confirm-interruption`, which stops the server through
the clean-stop journal and removes the launchd job, app and runtime while keeping
the library, config and log.

Permanent Dolby Vision Profile 7 → 8.1 conversion additionally needs
`dovi_tool` and `mkvmerge` 68 or newer. The Docker image includes pinned builds;
bare-metal installs may put them on `PATH` or set `PLURX_DOVI_TOOL` and
`PLURX_MKVMERGE`. Missing tools disable that admin action with a reason and do
not prevent the server from starting. Run each configured executable with
`--version` as the service account before enabling conversion; an interactive
shell's `PATH` does not prove that systemd or launchd can find it.

### Hardware transcode & recent Intel GPUs

The Docker image defaults to **jellyfin-ffmpeg**, which bundles a current Intel
media driver + libva + oneVPL. This matters for newer silicon: an Arc / Meteor
Lake / **Arrow Lake** iGPU (on the kernel `xe` driver) is years newer than the
VA driver Debian ships, so the distro ffmpeg fails VAAPI init with an I/O error
while jellyfin-ffmpeg drives it fine. Both `make docker-up` and
`make docker-image-up` prepare GPU access before their startup-budget check:

- Local native Linux Docker: expose `/dev/dri` when present and add the numeric
  groups owning its character devices, so the configured non-root user can
  access them. Hosts without GPU devices need no special configuration.
- NVIDIA: detect a working host driver, request the GPUs through NVIDIA
  Container Toolkit, and include `compute,video,utility,graphics` driver capabilities.
  `graphics` supplies the Vulkan libraries used by GPU tone mapping. Encoding
  runs in the Plurx container; no GPU sidecar is needed. If the toolkit hook
  is missing, detection prints the required setup and leaves NVIDIA passthrough
  unset; other hardware and software paths remain available.
- Existing device selections and NVIDIA reservations keep their selected
  devices/count. Existing groups and extra NVIDIA capabilities are preserved.
- macOS, Docker Desktop, and remote Docker engines: keep explicit device
  configuration; local host probes cannot describe the engine's hardware.
  Native macOS Plurx already detects VideoToolbox; Linux containers cannot
  use the macOS VideoToolbox framework.

The helper writes one temporary Compose fragment, uses it for both preflight
and startup, then removes it even if startup fails. It keeps the existing
base/override selection and never rewrites your override. The
`docker hardware:` line reports added device mappings, numeric groups, and
NVIDIA capabilities; it reports configuration, not a passed encode probe.
Plurx still validates encoders at startup and respects its encoder preference.

For fully manual passthrough, put `PLURX_DOCKER_GPU=manual` in `deploy/.env`.
This skips automatic configuration without disabling any server capability.
Direct `docker compose up` also uses only your explicit device settings.
For example, the Intel/AMD block in your override is:

```yaml
    devices:
      - /dev/dri:/dev/dri
    group_add:
      - "992"          # `stat -c '%g' /dev/dri/renderD128` on the host
```

On Intel **Arc**-class GPUs, QuickSync (oneVPL) is usually more reliable than
VA-API — set `PLURX_HWACCEL: "qsv"` in the override to prefer it. Startup
validation test-encodes each path and Settings → Logs shows why any hardware
probe was rejected.

## Run as a service — Windows

One command from an elevated PowerShell in the repository root:

```powershell
powershell -ExecutionPolicy Bypass -File deploy\install.ps1                                   # builds plurxd.exe from this checkout
powershell -ExecutionPolicy Bypass -File deploy\install.ps1 -Binary .\plurxd-windows-x86_64.zip  # or installs the release archive
```

(From an elevated Git Bash or MSYS2 shell with GNU make, `make install` runs
the same script; the script elevates itself when it is not already.) It copies
`plurxd.exe` and `plurx.example.toml` to `C:\Program Files\plurx`, writes
`C:\ProgramData\plurx\plurx.toml` from the example if there is none, installs
ffmpeg with winget when none is found and puts `ffmpeg.exe`/`ffprobe.exe`
beside `plurxd.exe` (the service runs as LocalSystem, which does not share
your `PATH`; machine-level `PLURX_FFMPEG`/`PLURX_FFPROBE` are honoured
instead), registers the automatic LocalSystem service through
`plurxd.exe service install`, opens TCP 32400 and UDP 32414 in Windows
Firewall, then waits for `/readyz` and prints the version the server reports.
Run it again to upgrade: the service is stopped, the binary replaced, and the
service started. `-Uninstall` removes the service and the firewall rules and
keeps the install directory, the config, and the data. `-DryRun` prints the
plan. Edit `plurx.toml` afterwards for your libraries: use absolute Windows
paths for data, cache, transcode scratch, media libraries, and external tools.
The managed data and cache roots must be on NTFS or ReFS; a read-only library
may be on another filesystem or an SMB share.

By hand, the same install is: download `plurxd-windows-x86_64.zip`, expand it
to a stable directory such as `C:\Program Files\plurx`, and copy
`plurx.example.toml` to `C:\ProgramData\plurx\plurx.toml`.

Install a current jellyfin-ffmpeg Windows build. Put `ffmpeg.exe` and
`ffprobe.exe` beside `plurxd.exe`, or set the machine-level
`PLURX_FFMPEG`/`PLURX_FFPROBE` variables to absolute paths. The sibling files
win over `PATH`; explicit environment variables win over both.

From an elevated PowerShell window:

```powershell
New-Item -ItemType Directory -Force C:\ProgramData\plurx | Out-Null
Copy-Item .\plurx.example.toml C:\ProgramData\plurx\plurx.toml
notepad C:\ProgramData\plurx\plurx.toml

.\plurxd.exe service install --config C:\ProgramData\plurx\plurx.toml
Get-Service plurxd

netsh advfirewall firewall add rule name="plurx HTTP" dir=in action=allow protocol=TCP localport=32400
netsh advfirewall firewall add rule name="plurx GDM discovery" dir=in action=allow protocol=UDP localport=32414
```

The service starts automatically as LocalSystem. When `storage.data_dir` is
left at the relative default, service mode deliberately relocates it to
`%ProgramData%\plurx\data`; explicit paths are preserved. Open
`http://<host>:32400` after `Get-Service plurxd` reports `Running`.

UDP 32414 is only discovery: omitting that rule makes automatic server picking
fail silently, while a direct URL can still work. TCP 32400 is the web and
media API. Cluster voters additionally need their explicitly configured Raft
and peer API ports; do not expose any of these ports to the public internet.

For an upgrade, stop the service, replace `plurxd.exe`, and start it again.
Uninstall removes the SCM registration after a bounded stop; it leaves data,
configuration, and the firewall rules for the operator to retain or remove.

```powershell
Stop-Service plurxd
Copy-Item .\plurxd.exe 'C:\Program Files\plurx\plurxd.exe' -Force
Start-Service plurxd

& 'C:\Program Files\plurx\plurxd.exe' service uninstall
netsh advfirewall firewall delete rule name="plurx HTTP"
netsh advfirewall firewall delete rule name="plurx GDM discovery"
```

## Run as a service — systemd (Linux)

Keeps plurxd running across reboots and restarts it if it crashes. The unit
([`plurxd.service`](plurxd.service)) runs as a dedicated unprivileged `plurx`
user and is sandboxed (`ProtectSystem=strict`, `NoNewPrivileges`), writing only
to its data dir. One command from the repository root:

```sh
make install          # or: make install-linux
```

In a verified local GUI session on apt/dpkg or dnf/rpm Linux, the installer
builds the native server/controller and obtains the exact matching prebuilt
GTK tray, assembles the matching native package cohort and installs it through
the package manager. The released tray must match both the checkout version and
source commit; unreleased developer checkouts require
`INSTALL_FLAGS=--build-tray` to opt into local tray compilation and GTK development
packages. Ordinary native release packages already contain the prebuilt tray. Known legacy source
units migrate only after confirmed graceful exit; unknown custom units refuse
migration. Existing enabled/running choices survive. The current install opens
the tray/control window, separately from its future login preference. Headless
and explicit `--server-only` installs use the source service path below.

That server-only path builds `plurxd` from this checkout (`--binary` in `INSTALL_FLAGS` installs a
prebuilt one instead), installs ffmpeg with apt/dnf/pacman/zypper/apk when it
is missing, creates the `plurx` user and `/var/lib/plurx`, installs the binary
and the unit, enables and starts the service, then waits for `/readyz` and
prints the version the server reports. sudo is used for exactly the steps
that need root; the build never runs as root. Run it again to upgrade: a
running service is stopped before its binary is replaced and started after,
and an existing unit is yours — the installer never overwrites it, so the
`SupplementaryGroups`, `ProtectHome`, and `PLURX_FFMPEG` edits below survive.
A `--prefix` other than `/usr/local` lands as a drop-in
(`plurxd.service.d/10-prefix.conf`) rather than an edited unit; a prefix under
`/home` is refused because the unit's `ProtectHome=true` would hide it.
`make uninstall` disables the service and removes the unit, drop-in, and
binary, and keeps `/var/lib/plurx` and the `plurx` user. By hand, the same
install is:

```sh
# 1. Install the binary + a service user + its data dir
sudo install -m755 plurxd /usr/local/bin/plurxd
sudo useradd --system --home /var/lib/plurx --shell /usr/sbin/nologin plurx
sudo install -d -o plurx -g plurx /var/lib/plurx

# 2. Install the unit and start it (edit paths/env in the file first if needed)
sudo cp deploy/plurxd.service /etc/systemd/system/plurxd.service
sudo systemctl daemon-reload
sudo systemctl enable --now plurxd

# 3. Watch it come up
systemctl status plurxd
journalctl -u plurxd -f            # live logs; Ctrl-C to stop tailing
```

Open `http://<host>:32400` and create your admin account. To update later,
replace the binary and `sudo systemctl restart plurxd`.

- **Hardware transcode:** uncomment `SupplementaryGroups=render` in the unit
  (match `stat -c '%G' /dev/dri/renderD128`, usually `render`) so the `plurx`
  user can reach the GPU. The software x264 path works without it.
- **Media under `/home`:** the unit sets `ProtectHome=true`, which *hides*
  `/home` from the service — if your library lives there the scan finds nothing.
  Set `ProtectHome=read-only` before adding the library; an additional
  `ReadOnlyPaths=/path/to/media` can narrow the documented path but cannot make
  a path hidden by `ProtectHome=true` visible.
- **ffmpeg:** uncomment the `PLURX_FFMPEG` line to use a jellyfin-ffmpeg build
  for the best hardware/tone-mapping support.
- **Database scratch space:** the server puts SQLite's temporary files in the
  data directory on every platform, because the unit leaves `/tmp` and
  `/var/tmp` read-only and an upgrade can need room in proportion to the
  database. To put them on another disk, set `SQLITE_TMPDIR` to a directory the
  service can write; `TMPDIR` does not move them.

The unit's `ProtectSystem=strict` and `ReadWritePaths=/var/lib/plurx` keep media
read-only by default. To opt one non-home library into permanent conversion,
first satisfy the writable-media contract above, then add an exact drop-in:

```bash
sudo systemctl edit plurxd
```

Enter this exact-path exception in the editor:

```ini
[Service]
ReadWritePaths=/mnt/media/dv-conversion
Environment=PLURX_DOVI_TOOL=/absolute/path/to/dovi_tool
Environment=PLURX_MKVMERGE=/absolute/path/to/mkvmerge
```

Then reload, restart, and probe through the service account:

```bash
sudo systemctl daemon-reload
sudo systemctl restart plurxd
sudo -u plurx /absolute/path/to/dovi_tool --version
sudo -u plurx /absolute/path/to/mkvmerge --version
```

The underlying directory still needs write/traverse permission for the
dedicated `plurx` account; the systemd allow-list does not grant filesystem
permissions. If the library is below `/home`, also change `ProtectHome` to
`read-only` in the drop-in so the exact `ReadWritePaths` exception can be seen.
Do not replace the exact path with `/mnt` or another broad media root.

## Run as a service — launchd (macOS)

Setting up a Mac from scratch? Follow the step-by-step
[macOS install guide](MACOS.md); this section is the reference behind it.

Runs plurxd as a **LaunchAgent** in your login session — start-at-login, restart
on crash. A user agent rather than a boot-time system daemon on purpose:
VideoToolbox hardware transcoding needs a logged-in GUI session, which a daemon
doesn't have. The template is [`com.plurx.plurxd.plist`](com.plurx.plurxd.plist);
launchd doesn't expand `~`, so the install fills in absolute paths for you.
One command from the repository root:

```sh
make install          # or: make install-macos
```

It builds `plurxd` from this checkout, installs the pinned **Jellyfin FFmpeg
8.1.3-2** portable build (checksum-verified, into
`<prefix>/libexec/plurx/jellyfin-ffmpeg-8.1.3-2/`; Homebrew's ffmpeg is never
used — see the [macOS guide](MACOS.md#the-media-engine-jellyfin-ffmpeg-813-2)),
puts the binary in the Homebrew prefix (no sudo on Apple Silicon;
`--prefix` in `INSTALL_FLAGS` chooses another), renders the agent plist with
your home directory and the real `plurxd`/`ffmpeg`/`ffprobe` paths, bootstraps
and starts it, then waits for `/readyz` and prints the version the server
reports. Run it again to upgrade: the agent is booted out before its binary
is replaced, and an existing plist is yours — the installer never overwrites
it, so `plutil -replace` edits survive. Run it as your login user, never through
`sudo`: the agent belongs to your GUI session (`gui/<uid>`), so a root run is
refused before it builds anything. The installer asks for sudo itself when it
needs it: for a destination you cannot write (`/usr/local/bin` on Intel), and
once to hand back whatever an earlier `sudo` run left root-owned — the build
tree and cargo cache, the binary and engine in a Homebrew prefix,
`~/Library/LaunchAgents` itself (not the other agents in it), the plist,
`~/Library/Application Support/plurx` and the log.
`make uninstall` boots the agent out
and removes the plist and binary, and keeps
`~/Library/Application Support/plurx`. `make uninstall-docker` is the Compose
counterpart (`docker compose down`; `.env`, the override, and data stay).

**This shipped LaunchAgent does not support permanent on-disk Dolby Vision
conversion. Keep that feature Off.** It runs as your interactive login uid, so
desktop apps, downloaders, organizers, and shell jobs share the identity that
owns the private cleanup anchor. That violates the destructive worker's
dedicated-account boundary even when the anchor is mode `0700`. The trade-off
is explicit: this user-session recipe keeps VideoToolbox available; the safer
dedicated-account service needed for permanent conversion loses that guarantee.
Use the Linux container or Linux systemd recipe above for the supported
conversion path. A site-specific macOS LaunchDaemon can use a dedicated
account, but this repository does not ship one because its media ACLs and
user-session hardware policy cannot be inferred safely.

By hand, the same install is:

```sh
# 1. Install the binary and verified Jellyfin FFmpeg 8.1.3-2 on Apple Silicon.
sudo install -m755 plurxd /usr/local/bin/plurxd     # /opt/homebrew/bin on Apple Silicon
JF=/usr/local/libexec/plurx/jellyfin-ffmpeg-8.1.3-2
curl -fLO https://github.com/jellyfin/jellyfin-ffmpeg/releases/download/v8.1.3-2/jellyfin-ffmpeg_8.1.3-2_portable_macarm64-gpl.tar.xz
echo "d898cc819e7c4e9219d6410ddbdaada0838f14bec6ff89e283639915394cb43f  jellyfin-ffmpeg_8.1.3-2_portable_macarm64-gpl.tar.xz" | shasum -a 256 -c - || exit 1
sudo mkdir -p "$JF" && sudo tar -xJf jellyfin-ffmpeg_8.1.3-2_portable_macarm64-gpl.tar.xz -C "$JF"

# 2. Fill in your username + real binary paths, drop the agent into place
mkdir -p ~/Library/LaunchAgents "$HOME/Library/Application Support/plurx"
sed -e "s|YOUR_USERNAME|$USER|g" \
    -e "s|/usr/local/bin/plurxd|$(command -v plurxd)|" \
    -e "s|/usr/local/bin/ffmpeg|$JF/ffmpeg|" \
    -e "s|/usr/local/bin/ffprobe|$JF/ffprobe|" \
    deploy/com.plurx.plurxd.plist > ~/Library/LaunchAgents/com.plurx.plurxd.plist

# 3. Load, enable, and start it (modern launchctl)
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.plurx.plurxd.plist
launchctl enable   gui/$(id -u)/com.plurx.plurxd
launchctl kickstart -k gui/$(id -u)/com.plurx.plurxd

# 4. Check it, then open the app
launchctl print gui/$(id -u)/com.plurx.plurxd | grep -E 'state|pid'
tail -f ~/Library/Logs/plurxd.log
open http://localhost:32400
```

The plist contains absolute placeholders for `PLURX_DOVI_TOOL` and
`PLURX_MKVMERGE` so Settings can report deterministic probe failures instead of
depending on launchd's restricted `PATH`. They do **not** make conversion safe
in this LaunchAgent. If you installed the tools for read-only inspection or a
later move to a dedicated service, replace the placeholders only after proving
the operator-provided paths:

```bash
DOVI_TOOL=/absolute/path/to/dovi_tool       # operator-installed executable
MKVMERGE=/absolute/path/to/mkvmerge         # operator-installed executable
test -x "$DOVI_TOOL" && "$DOVI_TOOL" --version
test -x "$MKVMERGE" && "$MKVMERGE" --version
plutil -replace EnvironmentVariables.PLURX_DOVI_TOOL \
  -string "$DOVI_TOOL" ~/Library/LaunchAgents/com.plurx.plurxd.plist
plutil -replace EnvironmentVariables.PLURX_MKVMERGE \
  -string "$MKVMERGE" ~/Library/LaunchAgents/com.plurx.plurxd.plist
```

macOS prompts once to allow incoming connections (needed for other devices to
reach `:32400`). To update later, replace the binary and re-run the `kickstart`
line. To stop and remove it:

```sh
launchctl bootout gui/$(id -u)/com.plurx.plurxd
rm ~/Library/LaunchAgents/com.plurx.plurxd.plist
```

For a headless Mac that must run **with no one logged in**, a site-specific
system **LaunchDaemon** can run under a non-root account and load under
`system/` instead of `gui/$(id -u)`. This is not a conversion recipe and the
LaunchAgent plist cannot merely be copied into place: a correct daemon needs a
dedicated `UserName`, account-owned data and log paths, explicit tool paths,
and media ACLs for that site. None is safe to infer in a tracked template. Use
the supported Linux container or Linux systemd path for permanent conversion.
The headless trade-off remains real: without a GUI session, VideoToolbox is not
available and hardware transcoding falls back to software x264.

## Unraid

Add [`unraid-plurx.xml`](unraid-plurx.xml) as a user template (or via the
Docker "Add Container" screen), set your media and appdata paths, and
optionally pass through `/dev/dri` for QuickSync/VA-API. The template uses
host networking because Bonjour multicast does not leave a Docker bridge.
That is what makes `_plurx._tcp` visible to iPhone, iPad, and Apple TV; a
bridge deployment can still use manual server entry, but cannot provide
automatic native discovery.

The template keeps Media access mode **Read Only**. Permanent conversion must
stay Off in that default. To opt in, create a second path mapping for only the
conversion library and change that mapping—not the broad Media mapping—to
**Read/Write**. Use `docker exec plurxd id` to identify the image's numeric uid,
grant only that uid access to the selected host path, and do not reuse it for
downloaders or organizers. Confirm the Unraid share really provides the hard
link, rename, sync, and same-filesystem semantics in the writable-media contract
above; a share or remote mount that cannot prove them is read-only for this
feature. Keep an independently restorable backup before enabling the library.

Host networking also means the ports are real host ports. Stop any process
already using TCP 32400, or change `PLURX_BIND`. If Plex still owns UDP 32414,
change `PLURX_GDM_PORT`; this disables GDM discovery on its fixed standard port
but does not affect Bonjour.

## TrueNAS SCALE / Kubernetes

Use the Docker image with stable per-voter storage for `/var/lib/plurx` and a
read-only mount for media. The Service/Ingress routing pattern is in
[`cluster-routing/`](cluster-routing/); it deliberately does not pretend that
the workload, Raft storage, GPU scheduling, or media mounts are stateless.
Follow the cluster bootstrap and rolling-drain rules in
[`docs/OPERATIONS.md`](../docs/OPERATIONS.md#cluster-ingress-drain-and-recovery).

Permanent conversion remains Off for that read-only deployment. An opt-in
workload must use a dedicated non-root `runAsUser`/`runAsGroup` that no other
workload shares, mount only the selected library with `readOnly: false`, and
grant that identity write/traverse access at the storage backend. Every voter
eligible to lease work must mount the same path and filesystem; a node-local
volume, object-store adapter, or CSI driver without proven hard-link, atomic
rename, Unix mode/owner, and durable-sync behavior is unsupported. Keep other
libraries read-only, take and test a backup outside the writable PV, and leave
conversion Off until a real pod proves the filesystem contract above.

## Ports

| Port | Proto | Purpose |
|---|---|---|
| 32400 | TCP | HTTP API + web app (and the Plex-compat façade) |
| 32443 | TCP + TLS | Optional native HTTPS; off by default, published conditionally by the Docker rollout targets; HTTP remains available |
| 8096 | TCP | Jellyfin compatibility at the server root, Jellyfin's standard port, so a Jellyfin client given only a host connects; answers only while Settings → Developer enables it (host port movable via `PLURX_JELLYFIN_HOST_PORT`) |
| 32414 | UDP | GDM discovery so Plex/Kodi clients find the server on the LAN (host port movable via `PLURX_GDM_PORT`, but discovery only works on 32414) |
| 5353 | UDP multicast | Bonjour `_plurx._tcp` discovery for native clients; the Compose companion owns this on the host network |

## Observability

`GET /healthz` is liveness. `GET /readyz` is serving readiness, and the image's
Docker health check uses it so a voter without usable quorum is not marked
healthy. `GET /metrics` includes process, playback, cached cluster membership,
quorum, leader, commit, and apply-lag state without performing a Store read on
scrape. Cluster images (`tv.plurx.plurxd-variant=cluster`, which fleet and
release images are) also contain the read-only `plurx-cluster-check
inspect-wal` stopped-node tool; the safe preservation and interpretation
runbook is in
[`docs/OPERATIONS.md`](../docs/OPERATIONS.md#inspecting-a-stopped-voter-without-changing-it).

The image and Compose default to a 25-minute startup health grace: enough for
the default 1,200-second snapshot transfer stage, 120-second final install, and
three 45-second startup phases. The independent 30-second non-final chunk
watchdog does not extend that formula. A deployment that raises either
`cluster.snapshot_transfer_timeout_secs` or
`cluster.install_snapshot_timeout_secs` — in `.env`, or in a production TOML
this repository never sees — needs a longer grace, and does not have to
maintain one: leave `PLURX_HEALTH_START_PERIOD` unset and either supported
rollout target derives it from both resolved stage timeouts plus 135 seconds.
Use `make docker-up` for a local source build or `make docker-image-up` for a
prebuilt fleet image. Set the variable only to choose a grace deliberately.
Any resolved grace other than the tracked 25-minute default counts as chosen —
wherever you wrote it — and is used exactly as Compose resolved it, refused by
name rather than overruled if it cannot cover both stages. The fleet rollout
pair is shown in `.env.example`.

Run one of those targets from the repository root for every Compose rollout.
After an optional image pull, it derives the grace only if the deployment has
not chosen one, proves the budget it is about to apply — shell variables,
`deploy/.env`, Compose defaults and overrides, and a readable bind-mounted
production TOML all at their usual precedence — and only then does `docker
compose up` replace a container, with the same period that was proved. If a
named volume or another opaque mount hides the production config, the check
assumes the source maximum for each snapshot budget unless all three
`PLURX_CLUSTER_SNAPSHOT_CHUNK_TIMEOUT_SECS`,
`PLURX_CLUSTER_SNAPSHOT_TRANSFER_TIMEOUT_SECS` and
`PLURX_CLUSTER_INSTALL_SNAPSHOT_TIMEOUT_SECS` are explicit. This conservative
fallback prevents custom TOML deadlines from accidentally shipping with a
shorter health grace. An explicit command-line `--config` takes
precedence over `PLURX_CONFIG`, matching the server. A direct `docker compose
up` bypasses the preflight.

## Raspberry Pi — native server and the existing fullscreen web player

Use Raspberry Pi OS 64-bit and the existing ARM64 server binary. Install the
server with `deploy/install linux --binary /absolute/path/plurxd`; the normal
systemd installation and `/readyz` checks still apply. Select your native
FFmpeg and matching ffprobe with `PLURX_FFMPEG` and `PLURX_FFPROBE` in the
service's existing configuration. Also set `PLURX_BOUND_FFPROBE` to a separate,
fully static ARM64 FFprobe for descriptor-bound local source facts. Native
Pi OS FFmpeg/ffprobe can pass scans and hardware probes while caps-v2 web VOD
creation still fails: its bound facts collector needs a self-contained
executable identity, which the general-purpose dynamic ffprobe cannot supply.
When unset, `PLURX_BOUND_FFPROBE` falls back to `PLURX_FFPROBE`; that fallback
is insufficient for this native setup. Keep the identity checks intact.

Build that dedicated parser on Linux ARM64 with the existing
[`scripts/build-static-ffprobe`](../scripts/build-static-ffprobe). It pins
FFmpeg 8.1.3 and verifies the source archive's SHA-256 before building. The
host needs a C toolchain (`build-essential`, including make and binutils),
`pkg-config`, `curl`, `ca-certificates`, `xz-utils`, and the static development
libraries `zlib1g-dev`, `libbz2-dev`, `liblzma-dev` and `libc6-dev`. Build as a
normal user into a staging directory; installation into system paths is a
separate privileged step. Run from the repository root:

```bash
# Build the pinned local-file parser and retain its rebuild/identity receipts.
mkdir -p "$HOME/plurx-static-probe"
sh scripts/build-static-ffprobe \
  "$HOME/plurx-static-probe/ffprobe" "$HOME/plurx-static-probe/receipts"
# Install the parser outside /home, which the service's ProtectHome hides.
sudo install -d /usr/local/lib/plurx /usr/share/doc/plurx/ffprobe
sudo install -m 0755 "$HOME/plurx-static-probe/ffprobe" /usr/local/lib/plurx/ffprobe
sudo cp -a "$HOME/plurx-static-probe/receipts/." /usr/share/doc/plurx/ffprobe/
# Add these three separate entries with sudo systemctl edit plurxd.
```

```ini
[Service]
Environment=PLURX_FFMPEG=/usr/bin/ffmpeg
Environment=PLURX_FFPROBE=/usr/bin/ffprobe
Environment=PLURX_BOUND_FFPROBE=/usr/local/lib/plurx/ffprobe
```

Replace the first two paths if your measured native runtime lives elsewhere,
then restart `plurxd`. Do not point them at the minimal static parser: it has
network and device inputs disabled and only file/pipe protocols enabled. The
build script verifies the version and rejects ELF program headers containing
`INTERP` or `DYNAMIC`; static FFmpeg libraries alone are insufficient. Retain
the generated source archive, resolved `config.h`/`config.mak`, version,
licenses, dependency copyright files and `build.txt` source/binary hash and
ELF receipts with the deployed binary. The Dockerfile already builds and
ships this dedicated parser independently of its general media runtime.
Capture all three resolved executable paths, versions and the bound parser's
binary receipt in private acceptance notes. A successful build establishes
parser identity, not successful Pi playback; exercise real caps-v2 VOD next.

A generic `drm` advertisement is only a candidate: the server's operational
request-decoder probe must succeed for each selected HEVC bit-depth class. Software encoding
still needs transferred CPU frames. Pi 5 has no hardware video encoder.

The standard ARM64 container keeps its pinned Jellyfin media runtime. Its
request-decoder support is unproven; replacing that runtime would risk the
existing AC-4, Dolby Vision and tone-map contracts. Native compatible FFmpeg
is the initial server acceleration route.

**Desktop launcher:** run these commands as your normal desktop user. Python
3 and an already installed Chromium are prerequisites. The installer neither
installs a browser nor changes the server unit or desktop autostart settings.

```bash
python3 deploy/pi-player install --url http://localhost:32400 --dry-run
python3 deploy/pi-player install --url http://localhost:32400
# Open “Plurx HDMI” from the desktop application's menu; sign in normally.
python3 deploy/pi-player launch                  # launch in your desktop session
python3 deploy/pi-player uninstall --dry-run     # preview ownership checks
python3 deploy/pi-player uninstall               # retain browser login/profile
```

Use `--chromium /absolute/path/chromium` if discovery cannot find your installed
browser. URLs must be HTTP(S) origins with an optional trailing slash: paths,
credentials, query strings and fragments are refused to keep tokens out of
process arguments. The launcher uses Chromium's normal sandbox and a separate
`~/.local/share/plurx-hdmi/profile`; it never opens your usual browser profile.
Root launch is refused. A dedicated desktop application entry launches the
existing web UI fullscreen; no new client or recovery supervisor is involved.

Installation is repeatable while the recorded files remain unchanged.
Uninstall checks ownership hashes before removing the launcher, its URL
configuration and application entry; modified or unowned files require manual
attention. It retains the isolated browser profile and an ownership receipt,
so reinstall restores the launcher without deleting login state. To remove
that profile yourself, first exit its Chromium process, then inspect and
remove the dedicated directory. Symlinked installation paths are refused.
No running browser is stopped by uninstall.

**Device access:** inspect actual `/dev/video*`, `/dev/media*` and
`/dev/dri/renderD*` ownership on the target. Grant the `plurx` service only the
`video`/`render` groups its measured native path requires, through a systemd
drop-in with `SupplementaryGroups=video render` where those groups exist.
Restart the service after changing its groups. The desktop browser uses the
logged-in user's session permissions; service group membership does not grant
browser access. Never make nodes world-writable, hard-code a video-node number,
or infer support from a node's filename. Existing service restrictions remain
in force until you deliberately edit them.

**Readiness report:** this command reads the host and runs bounded version and
advertisement commands; it writes no configuration or packages. Each command
has a three-second deadline and a 16 KiB output bound. Missing tools are
reported without stopping the report. `--ffmpeg`, `--ffprobe` and `--chromium`
select installed executable paths; these overrides are executed as the current
user and should identify trusted tools.

```bash
python3 deploy/pi-player readiness
python3 deploy/pi-player readiness --json > pi-readiness.json
```

How to read it: `missing`, `unavailable`, `failed`, `timeout` and `output_limit`
identify a tool needing attention. `ok` means the command exited successfully,
not that hardware decoding works. Versions may be `unknown`. Device read/write
fields describe this diagnostic user's effective access, not service access.
Only allowlisted version strings and hardware-method names are relayed; arbitrary
tool output, environment variables and executable directory paths are omitted.
Review OS/device identifiers before sharing the receipt outside your deployment.

Browser HEVC also depends on the installed Chromium build, kernel, Mesa and
Wayland path. Record their package versions and inspect Chromium media
diagnostics during actual playback. MediaCapabilities predicts support and
efficiency; it cannot identify the active decoder. No 4K60, HDR or concurrent
capacity is established by this readiness report. The physical cases and
pending evidence are listed in the
[Pi implementation plan](../docs/clients/RASPBERRY-PI-IMPLEMENTATION.md).
