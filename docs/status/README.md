# Status entries — one file per effort

[STATUS.md](STATUS.md), beside the entries, is generated from this folder by
`scripts/fold`; never edit it.
Every effort owns one file here, so two pull requests never touch the same
lines, and the page is rebuilt from `main` every six hours by the fold workflow
(`.forgejo/workflows/fold.yml`).

- **Name:** `docs/status/<YYYY-MM-DD>-<slug>.md`, dated when the effort started.
  The page lists entries newest first by that date.
- **Content:** one bullet, `- **YYYY-MM-DD · Title:** owner, state, next step,
  a link to the ledger`, or one `## YYYY-MM-DD · Title` section for a longer note.
- **Update** your own file in place as the effort moves; do not edit another
  effort's file.
- **Retire** an effort by moving its text verbatim into its subject folder's
  `STATUS-HISTORY.md`, deleting its file here, and adding a row to
  [INDEX.md](INDEX.md). `tests/operations/test_status_page_shape.py` fails when
  the rendered page passes its length budget.
- **Links** are relative to this folder (`../streaming/X.md`,
  `../../clients/...`), like every page under `docs/`, so an entry's text
  moves verbatim into a subject folder's `STATUS-HISTORY.md` and its links
  still resolve.

`scripts/fold` prints whether `STATUS.md` matches this folder; `scripts/fold
--write` rewrites it.
