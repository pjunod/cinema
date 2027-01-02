# File preparation can report an existing shared copy index

Codex, effort E-1632026A9A, reviewed the three changed durable-jobs items
against the branch base. This is a source review. No model run is claimed.

The `BackgroundJobStore` trait and its `impl<T: QueueSql> BackgroundJobStore
for T` in `crates/plurx-core/src/store/background_jobs.rs` add
`copy_index_v3_candidates`. The adapter labels a single read. Its delegate in
`copy_index_v3.rs` calls `queue_sql` with mutation disabled. It checks the
file and recipe, readable generation, artifact, holder, and, for a different
object, a matching receipt and absence of a matching local quarantine.
A catalogue replica can answer this display query. A stale display answer
cannot authorize publication, a job claim or playback.

The `MIGRATIONS` array in `crates/plurx-core/src/store/sqlite/mod.rs`
appends v183. `FILE_HEAD_INDEX` is a nonunique index on catalogue namespace
and file id in the copy-head table. The clustered installer uses the existing
migration admission and checks the installed definition. Neither store
changes a job, a lease, a reservation or the order of the existing migrations.

The queue's eligibility, fencing, recovery and settlement rules remain
those of the reviewed model. No new same-file dependency contributes to
those rules. The new projection reports readiness, and the playback reader
still checks the object it obtains.
