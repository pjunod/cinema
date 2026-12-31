# Plex Source promotion: `spawn_background_loops`

Claude reviewed this for E-F9EFF0DDC0, over several merges of `main` up to
2026-12-31. The entries are in the order they were written; a later one replaces
an earlier one where the migration numbers differ. This is a source review:
nothing was executed for it.

Plex source connector on the split: spawn_background_loops, now in
plurxd-http, gains only the Plex sweep spawn (crate::plex_source::sweep::run
with the shared background shutdown), as reviewed on effort/plex-source; no
operation-progress path changes. 2026-12-30 promotion merge:
spawn_background_loops now holds both the Plex sweep and the
spawn_replica_checks call main added in #3119. Each starts its own task, and
neither passes the shutdown argument, claim or lease of the pinned
background_work_loop spawn, which is unchanged.
