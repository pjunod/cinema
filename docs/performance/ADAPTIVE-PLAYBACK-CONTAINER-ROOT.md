# The container native root kit

**Status:** built · opt-in, and part of no default install · all 11 phases proven in a VM · unproven on real hardware · **Written:** 2026-12-22.

plurxd can start each finite producer (an FFmpeg that builds one rendition) in
its own cgroup, with a memory and task ceiling the kernel enforces. It needs a
delegated cgroup v2 root for that, and a container gets none: Docker blocks
the `clone3` call and mounts `/sys/fs/cgroup` read-only. The files in
[`deploy/container-native-root/`](../../deploy/container-native-root/README.md)
provide one for the Compose deployment. Nothing changes on a host until an
operator installs them.

## At a glance

- **What you gain.** A producer that runs away is killed at its own ceiling,
  and the daemon keeps running.
- **What you give up.** The container sees and can partly write the host's
  cgroup tree, and its syscall filter allows `clone3`. If `PUID` is a person's
  own uid, a compromised daemon could kill or freeze that person's processes.
  See [Security](#security-what-is-loosened).
- **It turns indexed routing on.** Eligible copy builds use the
  [indexed producer](ADAPTIVE-PLAYBACK-INDEXED-ROUTING.md) as soon as the
  daemon accepts the root. From then on this host must not run a build below
  the [rollback floor](../RELEASING.md#rollback-floor), **even after you undo
  the kit**: an older daemon refuses to start on indexed output it finds.
- **Do not install it on a Raft voter yet.** It has no evidence from real
  hardware, and a voter that runs short of memory costs the cluster its leader.

## What it needs

`check` tests each of these and prints the fix for any that fails.

| Requirement | Why |
|---|---|
| x86-64, Linux 6.12 or newer with Landlock enabled | The daemon requires Landlock ABI 6, which first appears in 6.12. |
| systemd with the unified cgroup v2 hierarchy | The service below holds the delegated cgroup. |
| Rootful Docker with the `systemd` cgroup driver and no `userns-remap` | Slices as cgroup parents, and a uid that means the same inside and outside. |
| Memory cgroup swap accounting | Each leaf sets `memory.swap.max` to 0. |
| A container that runs as a non-root `PUID` | The daemon refuses to contain producers as root. |
| A `PUID` that belongs to nobody who logs in | See the next section. |

## Choose the uid first

Many installs run with `PUID=1000`, which on most hosts is the first person's
login. systemd gives that uid the cgroups of everything the person's service
manager runs (`user@1000.service`): background services, and on a desktop the
applications too. The kit mounts the host's cgroup tree writable, so a
compromised daemon with the same uid could **kill or freeze** all of that with
one write, or starve it of memory, from inside its container. Without the kit
the container cannot reach those files.

`setup` therefore refuses a uid that has a login session or a login shell. You
have two choices:

1. **Run plurxd as a dedicated account (recommended).** Create one, stop the
   container, give it the data directory, make sure it can read your media, and
   set `PUID` and `PGID` to it:

   ```sh
   sudo useradd --system --user-group --no-create-home --shell /usr/sbin/nologin plurx
   docker compose stop plurxd
   sudo chown -R plurx:plurx /path/to/your/PLURX_DATA
   id plurx    # the numbers for PUID and PGID
   ```

   Changing it back means changing the owner back too.
2. **Keep the uid and accept the risk** by adding `--accept-login-uid` to
   `setup install`. That is reasonable only where losing that person's
   processes would cost little. `check` keeps naming the uid afterwards.

`setup` cannot see every use of a uid. A service account that also runs
another service as a systemd user manager is exposed the same way.

## Sizing

Every value is yours to give; the scripts guess nothing.

- `--memory-max`, in bytes: the ceiling for all producers together. Measure an
  FFmpeg peak on your own media first. Too low and builds die at the limit;
  too high and producers can push the host into reclaim, which is what the
  ceiling is there to prevent. Leave room for the daemon and every other
  container.
- `--pids-max`: the task ceiling for all producers together. FFmpeg starts
  many threads, and one refused thread fails the build.
- `--daemon-memory-low`, in bytes: memory the kernel protects for the plurxd
  container. Repeat its `mem_reservation` here (3221225472 for the default
  `3g`), or give 0 for none. A container's protection is limited by the
  `memory.low` of every slice above it, so 0 here can cancel its reservation.

`setup` refuses a partial page, a task ceiling the kernel would never reach, a
total above the host's memory, and a root too small for the daemon's own 96 MiB,
16-task planning leaf.

Three more limits are fixed. Producers cannot swap (`memory.swap.max` 0, as in
each leaf). Nothing can be nested below a leaf (`cgroup.max.depth` 1). And the
root holds at most 256 leaves (`cgroup.max.descendants`): the daemon runs at
most 16 at once, and the rest is room for what crashes leave behind, at worst
15 of them before `setup reset` is due. `check` fails before that point.

Producers sit beside the container, not in it. `docker stats` and the
container's limits do not count them. They share the CPU weight of
`plurx.slice`, so on a host with [voter isolation](../../deploy/voter-isolation/README.md)
they also rank above other containers.

## Install

On the host, from the checkout. This example gives producers 4 GiB and 1024
tasks; choose your own.

```sh
cd deploy/container-native-root
sudo ./setup install --uid "$(id -u plurx)" --memory-max 4294967296 --pids-max 1024 --daemon-memory-low 3221225472
./check --host-only
```

Then merge the keys of
[`docker-compose.native-root.example.yml`](../../deploy/container-native-root/docker-compose.native-root.example.yml)
into the `plurxd` service of `deploy/docker-compose.override.yml`, and recreate
the container with `make docker-up`.

**Do not give the container an init** (`init: true`, `docker run --init`, or
`"init": true` in Docker's `daemon.json`). plurxd must be PID 1. After a crash,
a restarted daemon releases what the crashed one had charged only if both were
PID 1 of their container
([why](ADAPTIVE-RESOURCE-CUSTODY.md#restart-closure-of-fixed-planning-graphs--pid-namespace-extinction)).
Behind an init, interrupted work would stay charged at least until the host
reboots, and enough of it makes the daemon refuse new builds. An init is not
needed either: as PID 1, plurxd collects the orphans of its contained producers
itself. The example sets `init: false`, and `check`
fails on anything else, or when PID 1 is not plurxd.

Running `setup install` again with the same values changes nothing. With other
values it replaces the installation, once the container is stopped.

## Verify

```sh
./check
```

Every line must say `PASS`. The last one is the daemon's own answer: when it
refuses the root it logs `no delegated native root; finite producers run
uncontained` with the reason, and carries on without containment.

## Undo

```sh
# 1. take the kit's keys out of docker-compose.override.yml and recreate plurxd
# 2. remove what install added
sudo ./setup undo
```

`undo` removes the two units, the needrestart rule, the installed script and its
config, with each directory `install` had to create, and gives the one file it
had chowned back to root. It leaves the `plurx` account and `PUID` to you. It refuses while the container still
runs in the kit's slice, and refuses to delete a file somebody has edited. The
rollback floor stays in force.

## How it works

```text
plurx.slice                          the existing parent, not modified
└─ plurx-cinema.slice                added by the kit
   ├─ docker-<id>.scope              the plurxd container; new on every recreate
   └─ plurx-native-root.service      added by the kit, Delegate=memory pids
      ├─ holder                      one sleeping process
      └─ native                      PLURX_NATIVE_CGROUP_ROOT, with your limits
         └─ plurx-<uuid>             one leaf per producer, made by the daemon
```

**Why the host's whole tree is mounted.** The daemon requires the root and its
own cgroup under one cgroup2 mount rooted at `/`. The kernel also requires
write access to `cgroup.procs` of their common ancestor, and, with the
`nsdelegate` option systemd mounts with, that both are visible in the caller's
cgroup namespace
([cgroup v2, Delegation Containment](https://docs.kernel.org/admin-guide/cgroup-v2.html#delegation-containment)).
A bind mount of the root alone, or a private cgroup namespace, fails both.

**Why a running service and not a oneshot.** Two systemd rules decide it.
Cgroups may only be created by hand below a unit with `Delegate=`, and slices
cannot have it
([Control Group APIs and Delegation](https://systemd.io/CGROUP_DELEGATION/)).
And when a service reaches its exited state, systemd removes its empty cgroups
(`service_set_state` calls `unit_prune_cgroup`; read in v257), so a oneshot's
root would vanish the moment it finished. The service therefore keeps one
process asleep.

**The one liberty taken.** The kit chowns `cgroup.procs` of
`plurx-cinema.slice` to the daemon's uid. systemd's guide asks others not to
write to cgroups it manages. The kernel rule above leaves no other way with
the `systemd` driver, and the slice is the kit's own. That systemd leaves the
owner alone held in the VM proof across a reload and a re-execution.

**Boot.** The service is ordered before `docker.service` but not tied to it.
If it fails, Docker and plurxd start as usual and the daemon runs uncontained.

**One installation.** Run one plurxd per root, and so one per host: the kit
makes a single root. With two on it, the start of one can remove the empty leaf
that the other is about to launch into, and that launch fails.

## After a restart or a crash

A recreated or restarted container keeps using the same root; the root itself
is recreated at boot.

An unclean death leaves its leaf directories behind. Their processes are gone,
because they shared the container's PID namespace. The next daemon start removes
the empty ones that carry the daemon's own names (`plurx-` and a UUID), and
nothing else. A leaf that stays is harmless by default: the daemon demands a
clean root only when `PLURX_NATIVE_CGROUP_LEAF_LIMITS` is set. To clear the root
by hand:

```sh
docker compose stop plurxd
sudo ./setup reset
docker compose start plurxd
```

### If the service is restarted under a running container

Do not restart `plurx-native-root.service` while plurxd runs. The restart kills
the producers in it and puts a new directory in place of the one the daemon
holds.

**Restart the plurxd container whenever this root has been recreated**, by a
restart of the service or in any other way (`setup reset` stops it first).
Nothing else repairs it. Until then:

- Builds that need encoding **fail** until the container is restarted. They do
  not run uncontained. In the VM the player got `502 producer_failed`, with
  only "physical operation failed" as the reason: the daemon decided at startup that it has a root, and
  each build checks that the root is still the original.
- An indexed copy build fails once; that title then uses the ordinary copy
  path, which is uncontained, as it is without the kit. (Read in the code, not
  yet observed.)

The daemon stays healthy meanwhile, so nothing but playback shows it. `check`
does, in its `same root` line: the process that made the root must be older
than the daemon. Restart the container to repair it.

Two things could cause this without you. `needrestart`, which Debian and Ubuntu
run after a package upgrade, restarts services that use a replaced library, and
this one's `sleep` uses libc. `install` therefore writes
`/etc/needrestart/conf.d/plurx-native-root.conf`, which excludes the service,
whether or not needrestart is present. The rule is tested as Perl, not yet with
a real needrestart. Any other tool that restarts services needs the same
exclusion. Upgrading systemd or Docker does not restart the service.

### Leaf limits

By default each producer gets the whole ceiling, so producers run one at a
time. `PLURX_NATIVE_CGROUP_LEAF_LIMITS` gives each a smaller share so several
can run, but the kit leaves it unset and `check` fails when it is set:

- The first producer after a daemon start then needs a root with no leaf, no
  dying cgroup and no memory charged. A used root may not meet that: the
  kernel keeps a removed leaf dying for an undefined time. The daemon would
  start, look healthy, and refuse every contained producer until `setup reset`.
- Docker restarts a crashed container by itself, with nothing to run the reset.
- With the variable set, a root the daemon cannot use stops it from starting.

Lifting this needs a change in the daemon, not in the kit.

## Security: what is loosened

| Change | Consequence |
|---|---|
| Host cgroup tree mounted writable, host cgroup namespace | The container can read the name and usage of every cgroup on the host. File ownership alone protects the rest: `PUID` can write only what it owns: `native`, the slice's `cgroup.procs`, and, if somebody logs in with that uid, the cgroups of that person's service manager, which it could then kill or freeze ([Choose the uid first](#choose-the-uid-first)). A process that is root in the container could write all of it, so never run one with these mounts. |
| `clone3` allowed | Docker blocks it because seccomp cannot read its flags. Any process in the container can now create a user namespace, and with it reach kernel code that Docker's default keeps out of reach. `mount`, `setns` and `unshare` stay blocked. The producers cannot use it: the daemon's own filter denies them `clone3`. |
| The daemon can move its own processes into `native` | It could step out of the container's own limits, into the producers' ceiling. It cannot raise that ceiling: the root's limits stay owned by root. |

In return the kit drops all capabilities and sets `no-new-privileges`. The
daemon runs as a non-root uid and holds no capability to begin with, its image
build grants none to a file, and GPU access goes through device and group
permissions, so it should lose nothing it uses. GPU access is not yet tested
this way.

`seccomp.json` is the default profile of `moby/profiles` `seccomp/v0.3.0`
(commit `4b8214fc4971`) with that one change, and a test holds it to exactly
that. **It replaces the profile of your Docker version, so it does not improve
when you update Docker.** The older profile in `deploy/pi-runtime-assets/` is
not used here because it still allows `AF_ALG` sockets, which Docker has since
blocked for CVE-2026-31431. When a newer `moby/profiles` release tightens the
default, replace both files.

SELinux in enforcing mode has not been considered.

## Proof

[`vm-proof`](../../deploy/container-native-root/vm-proof) proves the kit in a
fresh x86-64 VM that will be deleted afterwards. The
[first run](#the-first-run) proved all but one phase. It refuses to run outside a virtual machine, without the marker file
`/etc/plurx-disposable-vm` holding that machine's id, or on a machine that
already has containers. Its header lists what the VM must hold; it downloads
nothing. Before the first phase it lists the test binary's tests inside the
image, so a binary that does not fit stops the run at once. The image may come
from another commit than the checkout; its commit label is recorded.

**A VM with 4 CPUs and 6 GiB is enough.** The daemon admits a build when its
whole demand fits the machine's `MemTotal`, whatever is free. In the proof one
build costs 1024 MiB for the root, which its only leaf takes whole, and about
1110 MiB for the daemon's own buffers: some 2134 MiB of about 5900. A smaller
VM is refused at the start, and a build the daemon will not admit fails after
45 seconds with the daemon's reason.

**The FFmpeg must have at most 248 libraries.** The daemon encodes outside the
root, silently, with one that has more. The image of the first
run had 69. The proof counts them in the image it is given and refuses above the limit.

| Phase | What it proves |
|---|---|
| `default_refuses` | The shipped Compose file starts healthy, uncontained, and logs why. |
| `installs` | Unsafe input changes nothing; a second install keeps the same root. |
| `startup_accepts` | The daemon accepts the root, and refuses a leaf larger than it. |
| `daemon_builds` | **The running daemon itself** transcodes a title: its FFmpeg is seen inside a leaf and nowhere else, the root's `memory.peak` rises, and the segment is served and is real media. |
| `contained_producers` | The existing ignored kernel tests pass behind the boundary `docker inspect` reports for the real container. A leaf over its memory limit is killed while the daemon and a sibling survive, and no leaf is left. |
| `production_path` | The copy and indexed producers build valid output in a leaf. These are tests, not the daemon. Records whether a used root is refused with leaf limits. |
| `recreate` | The root survives a recreated container, a systemd reload and re-execution, and a killed daemon, which then builds again. |
| `replaced_root` | With the service restarted under the daemon, `check` fails, a transcode is refused for that reason and none runs uncontained; a container restart repairs it. A daemon that is only slow or busy does not pass. |
| `before_reboot`, `after_reboot` | Both come back after a reboot with nothing run by hand, and the daemon builds in a leaf. |
| `undo` | Refused while in use, then exact and repeatable, and the default behaves as before. |

A daemon that cannot be made to build is a failed phase with the reason, and
the result then reads `not proven`.

### The runs so far

Both on 2026-12-23, in a VM with 4 CPUs and 6 GiB (Debian 13, Linux 6.12,
systemd 257, Docker 29.10).

1. 10 of 11 phases. `contained_producers` failed: two kernel tests timed out.
   Each kills a process that outlived its parent. In a container it is handed to
   PID 1, and plurxd did not collect such a process then. It stayed a zombie and
   held its leaf.
2. **11 of 11 phases, so the verdict was `proven`**, with plurxd as PID 1
   collecting the orphans of a leaf when it checks whether the leaf is empty.
   Two builds with that change deliberately broken failed its tests.

The second run was made before the daemon removed ended leaves at its start.
That removal has its own tests, run in the same VM (`make
container-restart-check`); the two have not run together in a VM. `recreate`
now also plants an ended leaf with a daemon's name, which the next start must
remove. No run has played that step yet.

It cannot prove your hardware: your kernel's security modules, GPU access
under the dropped capabilities, `make docker-up` with your override, or a
sensible size. Those need one non-voter server, watched, before anything else.
