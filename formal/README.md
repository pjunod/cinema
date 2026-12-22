# formal/ — TLA+ models of the concurrency protocols

Each folder is one formal package: a TLA+ model, its TLC configurations, and a
reviewed mapping that pins the Rust source the model abstracts. CI fails when a
mapped source changes without a deliberate review (`scripts/check-formal
check-mapping`), and runs the bounded model checks (`scripts/check-formal
smoke`). Run output goes to `target/verification/`.

| Package | Models |
|---|---|
| `durable-jobs/` | The durable job queue: claim, lease renewal, cancellation, replay and recovery. |
| `operation-progress/` | That waits in the operation path make progress (the wait map). |
| `worker-refinement/` | That library workers refine the durable-jobs protocol, with test correspondence. |
| `worker-control/` | Kani proofs of the worker-control crate's control decisions. |

Not to be confused with `validation/`, the Python package behind CI scope,
receipts, qualification and landing (see `docs/VALIDATION.md`).
