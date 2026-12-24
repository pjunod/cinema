# Retained S disposal after a reboot

**Status:** done · implemented in `reboot_exit.rs`; unit-tested; the encoded reboot test runs in the lane, the indexed one needs a delegated cgroup root · **Written:** 2026-12-18.

The one exception to "reboot recovery remains unsupported" in the
[delivery log](ADAPTIVE-PLAYBACK-DELIVERY.md#finite-lifecycle-and-restart-qualification).
It only disposes. Output from an earlier boot is never served again.

**What it removes.** Retained S output, encoded or indexed, whose owner ran on
an earlier kernel boot of the same node. At startup, under the installation
lock, the closer removes it and settles its obligation with a
`retained_s_boot_ended_v1` audit that every later open re-validates
(`crates/plurx-core/src/resource_custody/reboot_exit.rs`).

**Why a reboot is enough.** The reboot ended every process that could hold
the output, so no reader or writer can still touch it.

**How it identifies the output.** Mount ids, the mount namespace and, on
device-mapper, btrfs or overlay filesystems, st_dev all change across a
reboot. The closer instead walks from `/` without following links and checks
what a remount keeps:
- the recorded configured root's inode;
- the output directory's inode;
- every published file's inode, size and recorded name, all on one
  filesystem.

It verifies everything before unlinking anything. A crash part way leaves a
subset of files, which the next startup finishes.

**What stays held.**
- Any entry it cannot identify.
- A root that is not the recorded directory.
- A missing output directory under a root that is a mount point, because
  another disk of the same filesystem type has the same root inode.
- Retained S that a later run adopted on the same boot (it has a holder
  row), as on main.

Held custody keeps its charge, and startup refuses to proceed until it is
resolved.
