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

## How to record a review

When a mapped item changes, read it, decide whether the model's conclusion
still holds, and write that down as **a new file** in the package's `reviews/`
folder: `formal/<package>/reviews/<YYYY-MM-DD>-<slug>.md`, dated the day of the
review, with a slug that names your change. `durable-jobs/`,
`operation-progress/` and `worker-refinement/` each have the folder. A review
that covers two packages is a file in each.

1. `scripts/check-formal check-mapping --package <name>` names the items that
   drifted.
2. Read those items and write the review file: a `# ` title, who reviewed
   (person or model, and the effort), which items, what changed in them, why
   the model and its conclusion stand or how they changed, and whether anything
   was executed or it is a source review only.
3. `scripts/check-formal item-pins --package <name> --write` records the pins.

Merging `main` calls for another review only when the merge changes an item
you mapped. Add that to your own file. Do not edit another review's file, and
do not add an entry to a shared page: two branches that add to the same spot
always conflict. That is why the mapping's `review_basis` field was retired on
2026-12-31, and `check-mapping` refuses a mapping that carries it. If a merge
conflicts on that field, take `main`'s side, which has no such line, and put
your text in your own file.

Two branches that re-pin the same item still conflict on its `item_sha256`.
That conflict is wanted: the merged item is one nobody has reviewed yet. In
`worker-refinement/`, any two re-pins also conflict on the one hash that
`mapping.json` holds for the whole of `correspondence.json`; `item-pins
--write` does not refresh that hash on its own when only the merge changed the
file, so set it to the merged file's SHA-256.

Earlier reviews are in each folder's `HISTORY.md` (the old field's text) and in
the dated sections of the packages' `CONTRACT.md`, `WAIT-MAP.md` and
`CORRESPONDENCE.md`. Add to neither. Those pages change only when what they
describe as current changes.

Not to be confused with `validation/`, the Python package behind CI scope,
receipts, qualification and landing (see `docs/VALIDATION.md`).
