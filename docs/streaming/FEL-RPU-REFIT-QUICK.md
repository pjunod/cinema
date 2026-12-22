# F+ curves sooner

**Status:** queue order built; quick fit in progress; not deployed · **Updated:** 2026-12-22 ·
**Owner:** Claude (E-7EDD818603) · Companion to the
[F+ build ledger](FEL-RPU-REFIT-BUILD.md), whose fit, guards and serving are
unchanged here.

A full F+ fit decodes both layers of a whole title. Three measured titles took
between 3 h 9 m and 3 h 38 m on a fleet host with two decoder threads per
layer, and one fit runs at a time. This page covers how a title gets its
curves sooner than its place in that queue.

## 1. The order titles are fitted in

Until 2026-12-22 the lane walked titles in file order, so a title someone had
just played could wait behind the whole library. The one exception was a
queued fit an administrator had moved to the front.

Two demand walks now share the lane (`RefitWalk` in `store/dv_refit_jobs.rs`,
`RefitTurns` in `source_probe/refit_work.rs`):

- **Recent:** the title most recently played by anyone, added, or replaced on
  disk comes first. A replacement counts from the file's own modification
  time. `scanned_at` moves with every reprobe, so it only bounds a
  modification time that lies in the future.
- **Backlog:** every title in file order.

They alternate while both have work. A title someone just played waits for at
most the running fit and one backlog fit, plus any recent title ahead of it. A
steady flow of recent titles never holds the backlog back. A walk that can
start nothing leaves the lane to the other and keeps its turn. A title refused
only because the node has no room keeps its place. Fits an administrator moved
to the front still go before both walks.

Both walks reach the same titles; only the order differs. Store contract tests
cover it on both backends. It has not been observed on a real library.
