# A node that cannot store a committed entry

What an operator sees and does when a node's own disk or database file refuses
a replicated write.

**Status:** built · **Written:** 2026-12-28

A node whose disk is full, or whose database file returns an I/O error, holds
the committed entry it cannot apply and tries again. Its apply lag grows, and
it logs `this node cannot store a committed entry` every 30 seconds. Free the
space soon: waiting entries are kept in memory. The node then logs `applied the
held entry` and catches up by itself.

- **Do not restart it while the disk is full.** The next start meets the same
  entry before the node rejoins, and can time out or rebuild the database.
- **If it is the leader**, replicated writes in the whole cluster wait with it.

`this node's database is damaged or half-applied` means the process exits and
its next start rebuilds the database from its own snapshot and log. If it exits
again at the same index, that snapshot is damaged: rebuild from another voter,
or restore a one-node install from a backup.

Older builds skipped the entry with no log line and zero lag. A restart does
not repair such a replica; rebuild it from a voter.
