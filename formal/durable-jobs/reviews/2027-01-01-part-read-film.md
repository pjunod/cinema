# A part-read film waits for the node that read it

Reviewer: Claude Opus 5.6, effort E-043F4849A2. Source review only; no model
was run.

Item: `impl<T: QueueSql> BackgroundJobStore for T` in
`crates/plurx-core/src/store/background_jobs.rs`.

What changed, in two of its methods:

- `checkpoint_analysis_source` adds the time to the saved place, and keeps the
  recorded place when another node read further within the last six hours. The
  guard on the analysis request (running, same fence, owner and generation,
  live lease) and the answer to the caller are as before.
- `analysis_preparation_observation` also reports a film that is kept between
  two turns. It is a read.

Why the model stands: neither method touches `background_jobs`, a claim, a
fence, a renewal or a reservation. `CONTRACT.md` places source checkpoint data
outside model state. The claim rule that reads the saved place is in the
analysis request claim, which the model does not cover.
