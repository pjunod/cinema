# Adaptive resource custody — storage, startup and recovery limits

**Status:** open · implementation active · updated 2026-12-20. Selected Linux
owners use the retained journal and operation book; complete admission and
recovery remain unfinished. The [implementation ledger](ADAPTIVE-PLAYBACK-RESOURCE-STATUS.md)
records source, execution evidence and remaining M0–M7 work separately. No
unresolved accounting may be deleted to regain capacity.

## Registered planning closure — non-entry needs its own proof

The original probe and engine tasks are acquired owners once registered. Each
waits first on its own one-shot start receiver. Dropping that sender without
sending can establish non-entry only after the same registered handle joins
with its private non-entry result. Panic, lost outcomes and generic task errors
cannot produce that witness.

The [planning collector](../../crates/plurx-core/src/adaptive_resources/runtime/operations/planning_tasks.rs)
retains both original handles and checks their binding, member and registration
identity. The [settlement adapter](../../crates/plurx-core/src/adaptive_resources/runtime/operations/planning_settlement.rs)
also requires the same sealed graph's native absence proof. An acquired source
parent remains separate: its actual aliases must drain and its original close
operation must finish before P can settle. Cancellation or a surviving alias
retains these same witnesses and owners for retry.

| Planning task state | Accepted close evidence |
|---|---|
| Never registered | Existing task-never-acquired disposition, with separate original source closure. |
| Registered and positively joined without entry | Distinct `FixedProbeDiscoverTaskNeverEnteredV1` or `FixedPlanningEngineTaskNeverEnteredV1` fact, bound to the original task and join. |
| Entered, failed, panicked or lost outcome | Existing supported native closure, otherwise full retained charge. A never-entered fact cannot stand in for it. |

The new [typed facts](../../crates/plurx-core/src/resource_custody/codec_v2/settlement.rs)
contain no invented executable or media digest. They require absent task
observations and matching cross-member root/copy facts; old decoders reject
unknown tags. Full borrowed DTO and size validation precedes consuming any
one-shot proof. The original P native and application owners are destroyed before the matching
durable settlement releases P. M remains separately counted until its actual
application owner is gone. Nonzero original overage is not cleared by task non-entry.

Eight runtime/codec regressions are authored for these paths; exact-source
compilation and behavioral execution are pending. This implements selected
planning closure, not complete R1 selective recovery, native peak bounds or
legacy admission coverage. Custody that stays unreconciled after startup
reconciliation is held and charged while the daemon serves; see
[Current refusal and platform behavior](#current-refusal-and-platform-behavior).

## Restart closure of fixed planning graphs — PID namespace extinction

LiveOnly roots otherwise survive a restart only as held custody. One case now
has a positive restart proof: a fixed planning P graph (its constructor's
LiveOnly roots, one discovered source, one probe task, one engine task) and its
companion M metadata graph. Everything those graphs own is a process, pipe,
descriptor, task or allocation of the original daemon's process graph.

[`planning_exit.rs`](../../crates/plurx-core/src/resource_custody/planning_exit.rs)
closes them at journal open, under the held installation lock, only when the
original owner recorded itself as PID 1 of its PID namespace and a daemon
registered later on the same known boot recorded itself as PID 1 of a namespace
with the same nsfs token and a later start. A namespace has one init for its
whole life, every descendant process stays in it or a nested namespace, any
live or zombie member keeps it allocated, and an allocated namespace's nsfs
inode is unique on that boot. So the original namespace, with every process of
the graph, had ended before the later daemon existed. Restarted containers
recycle the inode often, which is how the stuck node's journal already holds
its witness. The current owner can be the witness only while it is actually
PID 1 of the namespace it recorded.

The settlement is a distinct `planning_pid_namespace_extinct_v1` audit naming
the old, witness and closing owners. Reconstruction re-derives the proof from
those owner rows and their registration order and checks the request
fingerprint, so an edited audit fails. A different token, a non-init owner,
an unknown boot or namespace, a witness registered or started earlier, and any
graph with scratch, cgroup, tuner, remote or direct-source custody all stay
held. A changed boot is not used to settle them; it only stops them from being
charged or counted ([amendment of 2026-12-23](#current-refusal-and-platform-behavior)). Native cgroup leaves are not P members; the
native factory's clean-parent check fences them. A start removes only the empty
ones. The startup gate is unchanged.

## Historical storage and bridge record through b63cb217c

The node-local authority is separate from replicated Store, recovery catalogue,
telemetry and caches:

    <storage.data_dir>/resource-custody/obligations.sqlite3
    <storage.data_dir>/resource-custody/installation.json

A bounded blocking owner retains the actual data-directory daemon lock, SQLite
connection and queued commands independently of an async waiter's lifetime.
The journal's typed private API supplies atomic family prepare, arm-before-
acquisition, identity enrichment, seal, hold and durable settlement. This API is
connected through a private retained-operation book, not ordinary production.
In particular, the
existence of a PREPARED/ACQUISITION_POSSIBLE row is not a launch capability.

Startup obtains single-use inputs from the actual SelectedStore and checks the
held lock inode against its no-follow path. The journal and actual physical
graphs use the same daemon process-instance identity and native boot observation.
No configured node ID or random token substitutes for host continuity. Startup
opens this one runtime before scratch clearing, system probes and media work;
serving AppState clones retain that same owner rather than opening more journals.

All recovered non-settled obligations become cleanup-only UnknownHeld in the
private ledger. Full costs and old allocation epochs survive a reduced cap;
shared family edges are retained but charges count each distinct obligation once.
All trial members retain their latch. New runtime bindings are minted locally;
old receipts and disk UUIDs cannot refund them. Complete old-owner records and
protected paths remain available for future positive reconciliation. No current
public accessor exposes the ledger, journal, an acquisition owner or receipt.

The runtime owns complete provisional families before the first wait, including
actual graph generations and pending journal receivers. Dropping a waiter cannot
refund or replay a named root. Prepare commits before current epoch/drain/deadline
recheck; every root slot arms before the actual retained launcher and enriches
its identity afterward. Ambiguous failure seals/holds rather than retrying a slot.
The concrete discard-root-pipes task now arms before creation, retains its actual
JoinHandle and enriches exact graph/member identity. It takes no arbitrary future
or callback, exports no pipe, and uses two fixed read buffers. Sealed abort plus
actual join closes ONLY those pipes, not descendants or external work. Generic
legacy writers remain non-certifying; other typed-resource adapters are still
absent and cannot bypass write-ahead custody through legacy entry points.

Concrete source/pipe adapters now share combined pre-acquisition bounds. Every
root reserves three possible pipe slots before launch; source handles cannot
borrow those slots again. Pending reads retain their full requested buffer even
after their task completes until its result is consumed; audited drain buffers
use the same charge. Unknown generic writer costs are not finite spare memory.
This closes a local accounting gap, not process/containment kernel-overhead
estimation, durable source-file recovery, a physical receipt or production demand.

LIVE Windows process containment now requests termination and queries population
through each original retained unnamed Job, including after its leader exits.
Only the suspended-before-assignment launcher establishes descendant coverage;
ordinary attach-after-execution Jobs cannot certify it. A sealed complete root
inventory plus actual waits and native active-zero queries supplies private
graph-bound PROCESS-ONLY evidence. Ambiguous launches, failed/active queries or
unsupported platforms cannot become zero. The private restricted live-close path
now combines that process proof with actual audited task joins, source-operation/
handle close joins and disposal of unclaimed root pipes. It issues at most one
nonclone graph-bound receipt AFTER dropping real native Child/Job owners, without
refunding by itself. Generic writer factory
handoff (including panic before task registration) and returned copied source
buffers permanently disqualify the graph: their downstream ownership is unaudited.
Hardware/tuner/scratch costs also refuse because no external adapter closes them.
Public close remains UnknownHeld. No restart proof or Windows durable admission.

`feb5c2fdf` adds exact live runtime-member composition: every manifest slot must
be an actual armed/invoked root or named discard task. The sealed original graph's
generation/counts must match, with no omitted source handle. Facts are captured
before native disposal; the real single-use receipt enters the existing retained
journal mutation synchronously. A rejected queue/unknown commit retains original
proof, while only a matching durable settlement permits the existing once-refund.
Seven Unix fixtures host-compile (10.075s); none ran. This does not supply a
positive Linux/restart backend or production finite path. The final C1 amendment
accepts a trusted fixed-software/known-helper normal graph, not arbitrary hostile
descendants. No custom broker/service/configuration or deployment is selected.

`b63cb217c` adds mandatory exact same-file v1→v2 migration at real storage startup.
The ready witness/location guard and database inode stay unchanged. Original v1
DDL/documents/history remain strict; recognized installation completes before an
upgrade transaction rebuilds only meta/members and adds retained asset ownership.
Historical rows/JSON/operations/u64 values and full totals are validated before
and after; unknown commit never permits empty authority or owner registration.
Typed source/copy/task/scratch and Closed-or-Transferred records feed the existing
journal reconstruction. Every active obligation is family-owned OR asset-owned,
disjoint, including full trial costs. Assets are cleanup-only and cannot spawn;
retained handles, buffers, readers and files cannot become free CPU-sized zeros.
Fourteen new bodies host-COMPILED NOT RUN;225.756s combined then56.750s only
source-invalidated core. Actual v2 acquisition/atomic R→S writer, concrete VOD
owners, positive restart transport and behavioral acceptance remain missing.

The controller's genuine SDK-bound core+daemon all-target Windows compile passes
on fixture repair2726df816 (96.023s); prior failures remain evidence. New live-close
source host-compiles (combined125.139s, changed core47.42s); full Windows check
passes135.763s on35f0d8715 with changed core73.591s on6dc165309. Native execution/
restart acceptance remains owed; every behavioral fixture remains NOT RUN.

Private cleanup consumes the original nonclone proof, retains it on queue refusal
or uncertain commit, and refunds only after exact durable settlement. A public
cleanup refusal returns that original proof. Reservation/graph Drop cannot refund
a durable tag; restart reconstruction installs tags too. Retained successor pins
fence owner retirement until users close or transfer. Corrected data-only facts
require definite rollback; unknown operations retain their exact payload/UUID.

## Current refusal and platform behavior

Released M4 Store authority is also integrated: exact request/Prepared/winner/
adoption transactions and migration/old-writer fences are coordination, NOT
physical proof. Its normal API cannot mark Closed or refund a local reservation;
fixture history erasure exists only under the contract-test compilation feature.
Worker RPC/admission/publication composition remains open, not advertised ready.

Unreconciled custody is contained per obligation; it never stops the daemon.
A recovered job that startup cannot close keeps its original owner and its full
ledger charge, its protected paths stay excluded from every sweeper
(`protects_output_path`), and startup scratch cleanup skips exactly those paths,
matched by path or, inside the scratch root, by inode, and the directories
leading to them. It preserves a whole managed scratch root only when a held path
covers that root, the held paths cannot be read, or the tree exceeds the cleanup
ceiling on entries or depth. An entry that cleanup refuses, such as a symbolic
link, normally fails startup; while a job is held it is logged and the rest of
the scratch waits for a later start. Everything else serves.
Only a journal or storage failure, which makes every charge untrustworthy,
fails startup. A successful root wait or file close alone does not establish
descendant extinction.

A previous daemon that was init (PID 1) of a Linux PID namespace is proven
exited when a later same-boot daemon registered under the installation lock as
init of a different namespace, or recycled the old nsfs token
(`planning_exit::previous_init_exited`). Startup uses that proof to settle
fixed planning graphs and rolling-copy graphs whose scratch already reached
RetiredClosed (the daemon exited between scratch retirement and the graph's
final settlement).

The installation lock carries that proof, so `plurxd` keeps one duplicate of it
until the process exits. Shutting down and dropping the store does not release
it, and the next daemon cannot start while the old one still finishes blocking
work.

A rolling-copy close commits its scratch retirement and its graph settlement
separately. The retired grace and the last application alias lie between them,
so the two cannot share a transaction without hiding the retired scratch from
startup recovery. A graceful shutdown closes that window instead: after HTTP has
drained it retires every rolling copy, ends the grace and waits, for about 30
seconds at most (5 when the database's Raft core has died), until no copy that can still settle is unsettled. A hard kill, or a
copy that misses that deadline, is left to startup. If the old daemon was init of
a PID namespace, as in a container, startup settles a copy whose scratch was
already retired, and removes the output of any other copy as described below.
Otherwise the copy stays held and charged.

**Amendment, 2026-12-23 — a direct play of an ended daemon is not charged.**
Startup proves that an earlier daemon has ended when it was init of a destroyed
PID namespace (above) or ran on an earlier boot. It then charges nothing for
that daemon's direct sources and read domains, which were only its own
descriptors and threads. After a reboot the same holds for its fixed planning
graphs (`resource_custody/ended_processes.rs`).

Since 2026-12-24 that start also settles those direct sources and read domains
in the journal, all in one transaction. Until then every crash left one row for
each open direct play and one for their read domain, and the rows used up the
journal's limit of 1,024 active obligations for good. The rows are ordinary
physical settlements, because an older release refuses a journal that settles
with a proof it does not know.

For a direct source, `actual_owned_close` means that the owning descriptor no
longer exists. The kernel may have closed it when the daemon died, and a source
that was armed may never have been opened at all. No later validation may
require an observation for it. The startup log names the ended run, its proof
and up to 16 of its rows. In the journal, the request digest of a row's last
operation tells such a row from a live close. It is the SHA-256 of the compact
JSON, keys sorted, of `{"close_ended_direct_v1": {graph, obligation, owner,
proof, result}}`: the row's own columns, the operation's result, and
`pid_namespace_ended` or `reboot` as the proof.

A daemon that is not PID 1 gives no proof when its container ends, for example
under `docker run --init` or in a pod with a shared PID namespace. Its rows stay
charged and count toward the limit until the host reboots, unless a later daemon
in the same PID namespace proves its exit.

No ordinary settlement fits a planning graph that a reboot ended. The journal
keeps its rows unsettled, every start derives the answer again, and they still
count toward the limit. At that limit the journal refuses new work; it always
opens. The journal's own producer check skips these rows: a planning graph that
a reboot ended holds no producer slot, so it cannot refuse a producer that the
ledger admits. (Until 2026-12-26 only the ledger skipped them. One leftover
planning graph of unknown peak then made the journal refuse every new process
producer, on every start.) Startup warns with the count and the limit, and
`resource_ownership.ended_custody` in the system report shows both, because
`unreconciled_custody` leaves these rows out. A reboot leaves two rows for each
analysis that was running.

A settlement for them needs a new format value: the audit that settles planning
after a container's end, with an earlier boot as its proof instead of a later
daemon of the same boot. It would name the ended and the closing daemon and the
row's last operation, sequence and phase, and its validation would compare the
two recorded boots. An older release refuses a journal with a value that it does
not know, so one release has to read it before another writes it.

Every proof from a later daemon relies on `.plurxd.lock`: a later daemon on the
same data directory proves that the earlier one let go of the lock, and so
ended. A data directory on a filesystem without working locks is unsafe. Two
live daemons could open it, and the second would write off work that the first
still does.
What has scratch or output, a contained root, hardware, a tuner or a remote
attempt stays charged by this rule, because files outlive the proof. A
daemon that was not PID 1 proves nothing on the same boot.

**Amendment, 2026-12-28 — an encode or a copy that a reboot ended holds its
files and no producer slot.** Its row has scratch, so the rule above keeps it.
Until this change it was kept whole, with the unknown peak of a process that the
reboot had ended. One such peak excludes every other producer, in the ledger and
in the journal. So a host that went down during an encode, a rolling copy or an
indexed copy refused every new one, at every later start, and nothing settled
the row.

A reboot ends every process of the earlier boot, whether or not the daemon was
PID 1 and whether or not the job had a cgroup of its own. If the owner of such a
producer, and every instance that adopted it, ran on an earlier boot, the ledger
now charges only the job's `scratch_bytes`. Its processes, CPU, memory,
descriptors and hardware sessions ended with the boot. The journal's producer
check skips the same rows, from the same set
(`ended_processes::rebooted_producers`). A tuner, a remote attempt or a row of
the older untyped format stays charged in full. A rolling copy that is also
proven extinct (amendment of 2026-12-20) keeps that rule's charge, with its
memory and descriptors.

A trial encode is treated the same, but keeps its trial group, because an older
release refuses a journal with two. No new trial starts while the row is
unsettled: a request gets no trial permit and uses ordinary admission. The group no longer refuses the ledger's support reservations,
without which no contained producer starts.

The proof is process-local, as above: nothing is written, and an older release
opens the journal. This rule is for what the same start could not remove and
settle first (amendment of 2026-12-24 below; the table there lists the reasons).
Such a row still counts as unreconciled custody. Its output stays on disk,
protected and never served, and each such row keeps its scratch charge, towards
the limit of 1,024 rows and the scratch limit. Startup warns with
the count, and `resource_ownership.ended_custody.rebooted_producers` in the
system report shows it.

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
  already records that no output is left. An encode or a copy whose output is
  held is then charged for its files only (amendment of 2026-12-28). Nothing is
  removed, but a process of theirs may still run. Finished output of such a daemon is removed. Its encode
  had ended, and the installation lock shows that the daemon had too.
- They compare with this kernel only. A data directory shared with a daemon on
  another kernel is not supported. That is a virtual machine, or a sandbox with
  its own kernel such as gVisor or Kata. Its daemon has another boot ID, and an
  encode of it that has not written since this kernel started looks ended. Its
  files could then be removed while it still runs. A copied data directory is
  not supported either (see "Backup, copies and moves").

After a reboot no device number is compared, because the disk may have another
one. The inodes and the one filesystem have to match. Two differences allow for
a power loss, because file contents are not synced one by one: a recorded file
may be shorter than recorded, and it may still have its temporary name. A file
that the job had already removed and that the power loss brought back is a
foreign entry, and holds the output.

No supported action releases the charge of a job that is held for good. Do not
edit or delete the journal to get it back.

**Amendment, 2026-12-20 — an extinct joined rolling copy stops serializing
admission.** The rule above stands: a root wait and closed pipes alone are not
descendant extinction. An uncontained rolling-copy root (no PID namespace) is
therefore launched so that it can have no descendants: its last caller
`pre_exec` hook sets `no_new_privs` and installs a seccomp-BPF filter that refuses
`fork`, `vfork` and `clone` without `CLONE_THREAD` (`clone3` returns ENOSYS so
libc falls back to `clone`), and the root leads its own process group. The
live basis is kernel-denied process creation, plus the root waited with exit
status, its parser joined and both pipes closed (the matched original
`CopyProcessClosure` with an entered terminal, completed or killed), every
closed source fact, its process group observed empty after the wait and no
cleanup hold. A killed root qualifies: it could have no descendants, so its
wait is the whole tree's. Only then does the role spend
its extinct-copy charge: process, CPU and unknown producer peak leave the live
ledger; memory, handles and scratch stay charged while the output is
protected. This is not restart's proof: restart projects the same charge only
from the PID-namespace `RollingCopyReadersExtinctV1`. The durable row does not
change: the journal keeps full R and the unknown-peak claim until settlement,
so restart derives its charge from its own proof as before.
An unfiltered root (a kernel without seccomp errno filters spawns it without
the filter), a never-entered copy, a non-empty group, contained roles, trial
members, shared families and fenced ledgers keep full R.

**Amendment, 2026-12-22 — both books admit the next producer, so both honour
the extinction.** The amendment above changed only the ledger. The journal
applies the same one-unknown-producer rule inside each prepare and still
counted the joined copy's unsettled row, so the ledger admitted a replacement
stream that the journal then refused. The join now records the live fact in the
journal's process-local memory before the ledger stops counting the copy, and
the prepare's claim check skips such a row. The row must still be this owner's
untrialed, unsettled, one-root rolling copy; any other row keeps its peak.
Nothing about the fact is persisted, and it settles or refunds nothing.

Two unsettled unknown-peak rows can therefore exist. A restart that proves the
old namespace extinct projects or closes them as before. One that cannot prove
it holds both: `memory_claims_fit` refuses every new producer while restored
claims conflict, and stops refusing when reconciliation has settled them. There
is no separate sticky fence.

A planning prepare the journal definitely refused (`CommitCertainty` other than
`Unknown`) has no obligation to settle. Cleanup returns P's charge on its
retained inputs and its own sealed graph's native-absence witness, then M's on
its application alias fence. An uncertain commit keeps both charged. The claim
conflict has its own `ErrorKind::ProducerBusy`, which a rolling start answers
as waitable capacity (503 `transcode_capacity_pending`).

**Amendment, 2026-12-26 — one failed journal write no longer refuses every
later stream.** The journal refuses every new prepare and arm behind an
operation whose COMMIT outcome is unknown. Two faults made that permanent until
restart: every storage error counted as unknown, even one that never reached
COMMIT, and nothing ever submitted an uncertain prepare again. Now:

| Where the prepare failed | Certainty | What follows |
|---|---|---|
| Before COMMIT, storage errors included | `RolledBack` | Nothing was stored. Later prepares continue and the producer's own cleanup returns the charge. |
| At COMMIT or after it | `Unknown` | The whole charge stays, and later prepares and arms wait. |

The existing maintenance pass (`maintain_planning_cleanup`) resolves an unknown
prepare of any kind of producer. Once per pass it submits the same retained
command with the same operation ID. The journal then finds the stored result, or
reads that there is none and commits it, so nothing is charged twice. If that
second attempt is refused after the journal read that the operation is absent,
the refusal is definite. If the journal still cannot be read, the prepare stays
unknown and held until the next pass. Resolving refunds nothing: the result goes
back to its original bundle, and that producer's cleanup settles it.

**Amendment, 2026-12-27 — a direct play the journal refused gives its slot
back.** The retirement of a direct source that never opened its file asked for
its prepare to succeed first. After a definite refusal it never could, so the
daemon asked again every second, and the play kept one of the 64 owner slots
and its memory charge until restart. Retirement now takes the refusal as its
proof, as planning, copy and finite producers do: the open request is still
unused, so nothing native exists to close, and no durable row exists to settle.
Each role is refunded once, after its application owner has closed. If the
refused prepare also carried the shared read domain, that domain takes no new
source and leaves with its last member. An uncertain commit is not a refusal
and stays held for the pass above.

A prepare that was stored but may no longer open (its deadline passed during a
slow commit, the capacity epoch moved, or the daemon is draining) kept its slot
the same way. It is no longer cancelled under its living application owner. The
source is refused, and its retirement records that it never opened and settles
it. Retiring asks for no new admission.

An existing namespace, including an empty directory, malformed file or dangling
symlink, is Existing authority, not a reason to retry FirstInstallation. Missing,
corrupt, future or mismatched authority refuses without rebuilding an empty DB.
An unreadable namespace is not absence. Do not remove either file, edit costs,
copy in an older witness/DB, or fall back to legacy admission to recover headroom.

The installation implementation currently supports private Unix storage with its
actual locking/sync/filesystem requirements. Windows durable ACL/publication is
explicitly unsupported. A fresh unsupported platform with no custody namespace
keeps ordinary legacy behavior and has NO physical ledger; that is not zero
usage or permission for adaptive expansion. Existing authority there refuses.
There is no fallback from a failed Unix journal open to empty accounting.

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

## Backup, copies and moves

This local authority is not part of logical cluster snapshots or peer state
transfer. Preserve the current local DB, witness and any crash journal separately
from catalogue backups. Do not replace them with older snapshot contents or
relabel obligations when changing node identity. The offline restore/reidentity
integration and its refusal cases remain part of the implementation backlog.
A logical backup of a fresh node never settles the source node's physical work.

The private witness (`installation.json`) binds the retained directory's
platform, canonical path, inode and, on Linux, filesystem. It rejects detectable
moves/copies and same-path directory replacement without rewriting identity. This
is an installation-LOCATION guard, not authenticated host/deployment continuity,
old-owner fencing or a refund. No supported move, rebind or force-adopt API exists.

**Amendment, 2026-12-25 — a new device number is still the same installation.**
Linux assigns device numbers when it probes NVMe partitions, activates LVM
volumes or mounts btrfs and ZFS, and macOS assigns them at mount. A reboot can
change them. The witness used to compare the number on Linux, so a server whose
NVMe partition came back as 259:10 instead of 259:4 refused to start with
"custody installation binding differs". The number is still written, for diagnosis
only.

On Linux the identity is now version 2 and names the filesystem: `ext:`, `btrfs:`
and `zfs:` with the `statfs` filesystem ID, `xfs:` with the UUID, because XFS puts
its device number in that ID. A version 1 identity, which names no filesystem, is
accepted on platform, path and inode, and replaced with version 2 at the next
start, with a warning if the device number differs. That first start cannot detect
a copy on another filesystem at the same path that kept the inode number, as a
block clone, `zfs send` or `btrfs send` can. macOS keeps version 1.

- A release from before this change refuses a version 2 witness ("invalid"), as it
  refuses a newer journal schema. Rolling back past it needs a newer build, not an
  edit of the file.
- A filesystem whose own ID changes is another filesystem to this guard:
  `tune2fs -U`, `xfs_admin -U`, `btrfstune -u`, a btrfs snapshot put in place of
  the subvolume, or a cloned btrfs disk that is mounted while its original is (the
  one mounted second gets a temporary ID, so the mount order decides). Restore the
  ID, or keep the original disk. A filesystem with an all-zero ID is refused.
- A crash while the witness is replaced leaves `installation-<uuid>.pending`. The
  next start removes it once the published witness is verified.

Matching fields do not detect coherent VM/filesystem clones, inode reuse,
coincident cross-host identities or old DB+witness bytes restored INTO the same
retained directory. Those operations remain unsupported for live custody. Local
hashes and UUIDs cannot detect lost valid history. A changed boot ID alone also
cannot prove that a copied source host's processes or external resources ended,
nor that this host rebooted (see the amendment of 2026-12-24 on what else a
start checks before it accepts a reboot).

## Evidence and remaining work

The released journal retains original authorship and earlier scoped compiler
receipts; its synthetic fixtures are protocol checks, not native physical proof.
Twelve new live-close bodies are Windows-compiled, nine also host-compiled.
All behavior remains NOT RUN.
The canonical ledger binds current source/compiler evidence and preserved failures.
Private APIs still produce warnings because production composition is missing;
there is no strict Clippy, independent full-candidate review, behavioral
qualification or native platform physical-close pass.

Synthetic private test receipts prove only protocol shape, not kernel or physical
closure. Remaining work includes existing-supervisor/production composition of
the retained bridge; positive normal/restart/fencing and typed-resource backends;
shared-role transfer, real production demands and all adapters; safe learning/pacing, M4
remote runtime and M5 peer/deadline/domain/drain policy; diagnostics; independent
complete-candidate Fable review/fixes and once-only affected tests/fast lane before
an authorized merge. R2/R3 targeted design decisions are not that final review.
