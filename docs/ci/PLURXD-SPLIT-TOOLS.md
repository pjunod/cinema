# plurxd split tools — what each measures and how a slice uses it

**Status:** built · effort E-E9EA298538 (slice S4 of E-C93C62BED1), 2026-12-10

`scripts/plurxd-split` measures the plurxd crate split (effort E-C93C62BED1)
without compiling anything: every number comes from the source text. Each
command is a module in `scripts/plurxd_split/`, whose docstring defines what it
counts. All of them share `rust.py`, which:

- masks comments and literals;
- finds `cfg(test)` spans (`cfg(all(test, …))` is test code, while
  `cfg(any(test, …))` and other cfgs count as production);
- walks the module tree the way rustc does, from `lib.rs`, else `main.rs`.
  `#[path]` mounts are followed, so `vod/*` is part of `vodserve`, and so are
  `include!` files and test-only subtrees.

The baselines for the effort branch's base are in
`/Volumes/Untitled/agent/handoffs/plurxd-crate-split/census/` (agent storage,
outside the repository).

| Command | Answers | A slice's PR |
|---|---|---|
| `census [--depth N] --out DIR [--compare BASE/census.json]` | Per module edge: references (written paths plus use sites of imported names) and distinct items, split into prod and test. Also the largest SCC (prod, prod+test, crate root left out), who imports `http`, who names `AppState`, and item lists for the media core. | Paste `delta.md`: SCC size, edges removed or added, and media-core items no longer named. |
| `move-proof <commit>` or `<base>..<head>` | Is the commit only a move? Every changed line is moved, wiring (`mod`, `use`, `#[path]`), a registry path that follows a rename, or mechanical (visibility, `crate::`/`super::` spelling). Anything else is an edit. Moved runs that do not balance are listed, because that is how a reorder inside a function shows. | Attach the output. Fable reviews only the commits that are not `MOVE-ONLY`. |
| `test-count [--compare BASE.json]` | `#[test]` and `#[tokio::test]` functions per crate and cargo target, counted once for each target that compiles them. | Exit 1 if the workspace total drops. Tests may move between crates. |
| `registries [--check --baseline BASE.json] [--moved OLD=NEW …]` | Every tracked reference to plurxd source: paths and globs, `file.rs::module::test` ids, module-path ids (nextest names and filters), `include_str!` literals, and `bin/plurxd`. It classes each referencing file as registry, tooling, rust, docs or historical, and lists the code that reads each registry. | Run `--moved` for each moved file and module, and rewrite what it lists, but never the historical class. `--check` must stay at 0 beyond the baseline. |
| `test-support` | The `cfg(test)` helpers that another top-level module names, with their definitions and users. | Before moving a module into another crate, give each helper it defines (and other modules use) a home both sides can see. |

Limits, all of which make a count lower rather than higher:

- Names reached through a glob import are not counted (globs are counted per
  edge).
- A re-export counts as part of the module that re-exports it.
- A test-only method is found by name only when production code never calls a
  method of that name.
