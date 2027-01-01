# Replica content check — find a node whose database holds different rows

**Status:** built · **Effort:** E-E183CEDC4D

Companion to [OPERATIONS.md](../OPERATIONS.md#daily-cluster-check), which says
what to do with a finding. This page says how the check works and why.

## The gap

`apply_lag_entries` compares log positions. It cannot see a node that passed an
entry without storing it. In December 2026 a learner on a full disk did exactly
that: about 70 of 318 tables differed for a week, at zero lag. Vendor patch 43
stops that cause. This check finds a replica that already differs, whatever the
cause.

## How it works

1. **One replicated row starts a check.** Once a day the leader inserts a row
   into `cluster_replica_checks`. It is an ordinary log entry, so every node
   applies it at the same log index. The insert is conditional, so two nodes
   that both believe they lead start one check.
2. **Each node pins its database at that entry.** Vendor patch 45: when the
   writer commits an insert into the registered table, it opens a read-only
   connection and starts a read transaction before it applies the next entry.
   SQLite's WAL then shows that connection the database exactly as the entry
   left it, while later writes continue.
3. **Each node digests its tables** on a blocking thread, away from the writer:
   a row count and a 128-bit content digest per table. It stores them as one
   row in `cluster_replica_check_results`.
4. **Any node compares the results.** For each table the reference is the value
   that more than half of all committed voters hold. If half of the voters or
   fewer answered, nothing is compared. A node with another
   value is reported with the table and both row counts.

The digest is the sum of a truncated SHA-256 of each row. Row order does not
change it, because `VACUUM` may renumber implicit rowids. The result is for
finding faults, not for proving anything against an attacker.

Two results are compared only when they carry the same applied index. A node
that pinned the wrong entry counts as "not compared", never as different.

## What is not compared

| Left out | Why |
|---|---|
| `_metadata` | Hiqlite's own applied index and snapshot id |
| `_migrations.ts` | each node stamps its own clock; the other columns are compared |
| `sqlite_stat*` | each node runs `PRAGMA optimize` on its own schedule |
| virtual tables, shadow tables ending `_data` or `_idx`, and `_docsize.origin` | full-text index storage; its layout depends on the SQLite build. The stored text (`_content`, where the index keeps one) and token counts (`_docsize`) are compared, so damage to the index alone is not reported |
| implicit rowids | `VACUUM` may renumber them |

`sqlite_schema` is compared as a table of its own, so a missing table, index or
trigger is reported too.

## Limits

| Limit | Value | Reason |
|---|---|---|
| Work and rest | 20 ms, then 80 ms | about a fifth of one core and of the read bandwidth |
| Longest scan | 15 minutes | the pinned read keeps SQLite from reusing the WAL |
| WAL growth during a scan | 512 MiB | writes during the scan cannot reuse the WAL |
| Free space | 512 MiB | a check must not fill a small disk; it does not start below this and stops when it is reached |
| Results kept | 3 checks, plus each node's last answer for up to 60 checks | a finding stays while the node does not answer |

A scan that meets a limit, a snapshot install or a shutdown gives up and stores
nothing. Limits are tested between rows, so one large write can pass them. The node is then reported as not compared, and the leader asks again
after 6 hours instead of 24. The production database is about 350 MB.

## Reports

`GET /api/v1/cluster/status` carries `replica_check`, and its verdict carries
these warnings, which `plurxd cluster status` and Settings → Cluster print:

| Code | Meaning | What to do |
|---|---|---|
| `replica_rows_differ` | this node's rows differ from the voters' majority in the named tables | do not promote it or take a backup from it; look for storage errors in its log, then plan its rebuild |
| `replica_rows_undecided` | the voters disagree and no value has a majority | stop maintenance and keep every voter; decide which copy is right before rebuilding any |
| `replica_check_incomplete` | a reachable node did not report within an hour | read its log for `replica content check`; an older build cannot answer |

For the daily check, the last comparison (the **Database comparison** row, or
the `replica_check:` line of `plurxd cluster status`) should be complete and under two
days old. The check only reports. It never changes or rebuilds a node.

They are warnings, not blockers. A diverged learner must not stop a rollout,
which may carry the fix.

## Limits of the evidence

- If most voters lost the same rows, the healthy node is the one reported.
- A finding stays until the node's next equal answer. After a rebuild under
  the same node id that can take a day.
- A difference made and repaired between two checks is not seen.
- A node running an older build stores no result and is reported as not
  compared. Upgrade voters before learners: the two tables are new membership
  tables ([upgrade order](CLIENT-INGRESS-ORIGINS.md#upgrade-order)).

## Rejected

- **Compare finished snapshots.** Each node builds its snapshots at its own
  index, so equal nodes would differ.
- **Digest on the writer thread.** The index would be exact, but every
  replicated write would wait for the scan.
- **A new log entry type.** An older node cannot decode it.
