# Expired index repairs are admitted again

Reviewer: Claude Opus 5.6, effort E-F7C07EB079. Source review only; no model
was run.

Item: `const ENQUEUE_SQL` in `crates/plurx-core/src/store/background_jobs.rs`.

What changed: the `domain_terminal` refusal of a fragment index admission no
longer applies to a repair (`fragment_repair = 1`) whose recorded build is
`cancelled`, unless a repair waiter of the same scope and cache key was
cancelled before its deadline. Failed builds are refused as before, and so is every
admission that is not a repair. A repair's waiter now lasts two hours instead
of one; that is a value in the request, not in this item.

Why the model stands: the model starts from an admitted job and does not model
this refusal. The accepted case takes the same envelope as any other: the same
command row, a new request id for the hour, and a new job id unless a live
build of the same index exists, which it joins. The cancelled job
is not touched, so no cancelled job, claim or renewal comes back to life, which
is what `control-renewal-revives-cancel.cfg` guards. The verdicts after this
one (draining, conflict, capacity) are evaluated as before.
