# Checkpoints moved off the SQL writer (2027-01-01)

Reviewed by Claude Opus 5.6 for E-E7DE473EA6 (noirr/plurx#3438). Source review
only: no model or configuration changed and no TLC run was made for this review.

Item read: `fn spawn_writer > arm` in
`vendor/hiqlite/src/store/state_machine/sqlite/writer.rs`, row "27 vendor
serial SQLite transaction".

What changed in it:

- Before the request loop the function starts a checkpoint thread with its own
  SQLite connection. The writer's commit hook wakes that thread with a
  `try_send`, which never waits.
- After the loop, the function joins that thread before it closes the writer's
  connection.

The `Query::Transaction` arm itself is unchanged, as is every other arm. Entries
are still applied one at a time, in log order, on one connection, and a reply
still follows the commit. The checkpoint copies pages that are already
committed. It decides no outcome and takes no write lock for its copy.

The mapping stands. The change removes a wait from inside a transaction and adds
none that a request can see; a transaction's duration stays arbitrary and finite
in the model. The join happens only at shutdown, after the last request, and
lasts at most one copy in progress and one already asked for.
