# Output of an ended daemon — what the next start removes

**Status:** open · updated 2026-12-30. Built. The removal and its proofs run in
CI's Linux unit tests; the tests in real containers are opt-in (below), and no
host reboot has been tested. This belongs to the
[custody record](ADAPTIVE-RESOURCE-CUSTODY.md), which owns the journal, its
charges and the rules for work without output.

**Amendment, 2026-12-23 — the output of an encode or a rolling copy whose
container ended is removed at the next start.** An indexed copy counts as an
encode. This applies to a software root, and only to removal:
output of the ended run is never served or continued. The old daemon must have
been the init of the PID namespace that ended.

An uncontained root's own record names its PID namespace, and that must be the
one that ended. A contained root ("native" in the code: launched into a cgroup of
its own below the delegated root, whatever it encodes) records neither its
namespace nor its cgroup, only that its recovery is live-only. Its process is
still known to have ended. A process creates children only in its own PID
namespace or in one below it, and both end with the daemon that is their init.
So the end of the daemon's namespace is accepted for a contained root if the
journal has its process, and nothing weaker is.

As a second check, the daemon compares the namespace of each contained process
with its own right after the launch. If they differ, it records no process and
cleans up as after any failed launch. If the kernel does not show the namespace,
the launch goes on. The kernel hides it for a process that the daemon may not
trace, and the rule above does not depend on this check.

After a daemon exit in a PID namespace that still exists the root stays held: the
process may be alive, and no row says in which cgroup to look.

At startup the daemon also removes the empty cgroups that earlier daemons left
below the delegated root. It does this under the installation lock and before its
first launch. The kernel refuses to remove a cgroup that has a process or a child
cgroup, and the daemon ends no process to change that. The lock covers one
installation, so **a delegated root belongs to one installation**. With two, one
could remove the empty cgroup that the other is about to launch into, and that
launch would fail.

A restarted container has another mount namespace, so its start compares what a
remount keeps: the inodes of the rendition root, the output directory and every
file, the file lengths, and that all of them lie on one filesystem and mount.
The mount id is never compared with the recorded one. The device number is, if
it belongs to a block device: another number is another disk. An anonymous
number (major 0: overlay, btrfs, tmpfs, ZFS, NFS) belongs to the mount and may
change. One foreign or different entry leaves the whole output in place and
charged. A missing file or output directory counts as removed, with one
exception below.

The start writes the retirement events that a live daemon writes, and the
settlement, in one transaction. It checks and removes the files once the journal
has accepted every row, and commits after that. It records no holder: the format
admits none after the first one has written a cleanup event. An older release
replays all of these rows.

If this daemon crashes too, or a file cannot be removed, or the commit fails,
the rows are still those of the ended daemon. The job stays held, the daemon
starts, and the next start tries again. The same holds if the journal refuses to
close the readers of an interrupted rolling copy. Only a commit with an unknown
result stops the start. A journal with a history that cannot be read also stops
it, even if the history is that of one job: the charges of the other jobs could
then not be trusted either.

Work in flight at the crash is written down as ended: a sync or read as failed, a
removal as complete, a reader as closed. A write is recorded as never entered
although it may have put a file on disk, which this start removed. The format
has no other outcome that leaves no file and does not hold the job. An unrecorded
file is accepted only under the two names of the one write in flight and up to
its planned length.

These stay held at every later start:

| Held | Why | What an operator can do |
|---|---|---|
| The container was recreated and the rendition root was in its own layer | The recorded root is gone with the old layer, and the new one has another inode | Keep the rendition root on a volume, before the crash |
| The disk of the rendition root has another block device number on the same boot | Another number is another disk | Attach the disk so that it gets the old number, and start again before a reboot |
| The daemon ended between the removal and the commit, and the rendition root is itself the top of a mount with an anonymous device (btrfs subvolume, ZFS dataset, NFS, tmpfs) | The top directory of each such filesystem has the same inode, and the kernel reuses the device number. A missing directory then does not say whether the output is gone or another filesystem is mounted | Make the rendition root a directory below the mount, before the crash |
| A write had already failed, a removal had an unknown result, or the output was being handed over for reuse | The record does not say what is on disk | None |
| The process of the job was not recorded yet, or the daemon was not PID 1 | Nothing proves that every process has ended | Run the daemon as PID 1, before the crash |
| A contained job whose daemon ended in a PID namespace that still exists | The process may be alive, and no row names its cgroup | Run the daemon as PID 1, before the crash |
| Output that an earlier start had adopted, once that daemon ended too and no daemon in its PID namespace follows | Only the end of the first owner is compared | None |
| After a reboot: the output directory is missing and the journal does not record its removal | A disk may have another number now, so nothing says that this is the filesystem of the output. Another disk may be mounted, or none. A rendition root on a tmpfs, or on a disk that is formatted at each boot, always ends like this or with another root inode. So does a start that ended between the removal and the commit. The scratch charge and the output path stay blocked | If the disk was not mounted, mount it and start again. Otherwise none. Keep the rendition root on a disk that survives a reboot |
| Another boot ID, but the output was written since this kernel started, or that cannot be determined | The boot ID may be one that a container manager made up, and the old process may still run | None. A reboot of the host ends every process, and the next start then removes the output |
| The boot ID that this daemon reads is not the kernel's own file | The same. systemd-nspawn mounts a file with another ID over it | Run the daemon where `/proc/sys/kernel/random/boot_id` is the kernel's |

**Amendment, 2026-12-24 — finished output of an ended container, and a job that
a reboot ended, are removed too.** Finished output is what a daemon keeps for
the next viewer once its encode is done. A daemon also keeps it when it shuts
down in order. The next daemon imports and serves it only from the same PID
namespace, mount namespace and mounts, which a restarted container does not
have. Until this change such output stayed on disk, charged in full, and blocked
a new encode at its path until the host rebooted. Now the start removes it with
the checks above and settles it as an eviction by a live daemon does. If the
kernel gave the new container all the old numbers, the import can still take the
output, and this rule leaves it alone. Finished output of an earlier boot was
already removed (`resource_custody/reboot_exit.rs`).

A reboot ends every process of the boot before it, contained or not, and whether
or not the daemon was PID 1. So an encode or a copy whose owner ran on an earlier
boot is removed and settled in the same way. A changed boot ID alone does not
prove the reboot. systemd-nspawn gives each container an ID of its own on the
same kernel, and a job of such a container may still run. Two more checks apply:

- This daemon has to read the ID from the kernel's own file. The mount table has
  to show that file of a proc filesystem at the path, and nothing over it.
  Otherwise no closer accepts a reboot, and finished output, planning rows and
  the processes of a direct play stay held as well.
- The old daemon may have read a made-up ID, which no row says. So every file
  that is left, or the directory if none is, has to be older than this kernel. A
  job that still runs has written all its files since the kernel started. This
  check applies only before the removal of output that a job was writing.

What these checks do not prove:

- They trust the wall clock. If a job wrote before the clock was set forward, on
  a machine without a clock of its own for instance, its files look older than
  the kernel. It is taken for ended only if its daemon also had a made-up ID.
- If the old daemon had a made-up ID, a host start before the reboot returns the
  charge of its planning rows, of a direct play, and of a job whose journal
  already records that no output is left. Nothing is removed, but a process of
  theirs may still run. An encode or a copy whose output was written since this
  kernel started keeps its whole charge. Finished output of such a daemon is
  removed. Its encode had ended, and the installation lock shows that the daemon
  had too.
- An output directory that this daemon does not find says nothing about its job,
  so the boot ID alone then frees the producer slot. A rendition root on a tmpfs
  needs this after a real reboot. If the old ID was made up and this daemon does
  not have the rendition path mounted, a job that still runs loses its charge.
  The same holds for a job without a recorded output plan.
- A start that removes every file after a reboot and ends before it removes the
  directory leaves one that looks new. The job then keeps its whole charge until
  the next reboot.
- They compare with this kernel only. A data directory shared with a daemon on
  another kernel is not supported. That is a virtual machine, or a sandbox with
  its own kernel such as gVisor or Kata. Its daemon has another boot ID, and an
  encode of it that has not written since this kernel started looks ended. Its
  files could then be removed while it still runs. A copied data directory is
  not supported either
([backup, copies and moves](ADAPTIVE-RESOURCE-CUSTODY.md#backup-copies-and-moves)).

After a reboot no device number is compared, because the disk may have another
one. The inodes and the one filesystem have to match. Two differences allow for
a power loss, because file contents are not synced one by one: a recorded file
may be shorter than recorded, and it may still have its temporary name. A file
that the job had already removed and that the power loss brought back is a
foreign entry, and holds the output.

No supported action releases the charge of a job that is held for good. Do not
edit or delete the journal to get it back.

## Container restart tests

The tests that kill a daemon inside a container of its own are opt-in. No CI
job runs them, because the containers of the CI hosts refuse PID and mount
namespaces. Run them before shipping a change to how a restarted daemon clears
what an ended container left behind:

```bash
make container-restart-check
```

It needs Linux and either root or a user who may create user namespaces, and
FFmpeg with libx264. The tests of contained jobs also need x86_64, a user other
than root, and a delegated cgroup v2 directory that nothing else uses, named in
`PLURX_TEST_FINITE_NATIVE_ROOT`. Without that variable they are listed as not
selected. The target prints one line per test and fails when a selected test
did not run. `BINARY` takes a prebuilt `plurx-core` test binary instead of
building one; the source path that it was built from must exist on that host.
