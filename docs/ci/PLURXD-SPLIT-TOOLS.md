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
| `census [--depth N] --out DIR [--compare BASE/census.json]` | Per module edge: references (written paths plus use sites of imported names) and distinct items, split into prod and test. Also the largest SCC (prod, prod+test, crate root left out), who imports `http`, who names `AppState`, and item lists for the media core. | Paste `delta.md`: SCC size, edges removed or added, and media-core items no longer named. `--compare` refuses a baseline taken at another `--depth`. |
| `move-proof <commit>` or `<base>..<head>` | Is the commit only a move? Each changed line must be one of: a moved line inside a run of whole module-, impl- or trait-level items; wiring the commit proves (a `mod` or `#[path]` naming a file the commit adds, deletes or renames, a `use` of a moved item); a registry path that follows a rename; or mechanical (visibility, `crate::`/`super::` spelling). Anything else is an edit. Whitespace is ignored in Rust only. Verdicts: `EDIT`, `MOVE+PARTIAL` (moved runs inside a body, lone attributes, moved lines outside Rust: how a reorder shows), `MOVE+WIRING` (wiring not proven, or a module file no declaration mounts), `MOVE+MECHANICAL`, `MOVE-ONLY`. | Attach the output. Fable reviews every commit that is not `MOVE-ONLY`. Exit 0 only when every commit is `MOVE-ONLY`; a merge in the range is not checked and gives exit 1. |
| `test-count [--compare BASE.json]` | Test functions (`#[test]`, `#[tokio::test]`, `#[rstest]`, `#[test_case]`) per crate and cargo target, counted once for each target that compiles them, with their names. The total covers lib, bins, tests, benches and examples; targets with `required-features` are marked. | Exit 1 if the workspace total drops or a test is gone by name (a test may move to another crate or module, keeping its function name). |
| `registries [--check --baseline BASE.json] [--moved OLD=NEW …]` | Every tracked reference to the source of each plurxd crate (the workspace members named `plurxd*`): paths, globs and `{a,b}` patterns, `file.rs::module::test` ids, module-path ids (nextest names and filters, `plurxd_base::…`), `include_str!` literals, and the binary (`bin/plurxd`, `--bin plurxd`, `"--bin", "plurxd"`, `('plurxd', 'bin')`). It classes each referencing file as registry, tooling, rust, docs or historical, and lists the code that reads each registry. | Run `--moved` for each moved file and module and rewrite what it lists, but never the historical class. A pattern that covers a moved file is listed as "pattern covers": extend or split it. `--check` must stay at 0 beyond the baseline; it fails a pattern when any `{…}` alternative matches nothing. |
| `test-support` | The `cfg(test)` helpers that another top-level module names, with their definitions and users. | Before moving a module into another crate, give each helper it defines (and other modules use) a home both sides can see. |

Limits of the counts:

- census, test-support: names reached through a glob import are not counted
  (globs are counted per edge), and a re-export counts as part of the module
  that re-exports it. Both make a count lower.
- test-support: a test-only method is found by name only when production code
  never calls a method of that name (lower).
- test-count: a parametrised test (`#[rstest]`, `#[test_case]`, a test written
  in a `macro_rules!` body) counts once however many cases it runs (lower);
  the total includes benches, examples and `required-features` targets that
  the default test run does not build (higher than what runs).
- move-proof: the proof is from text. A swap of two `macro_rules!` of the same
  name, or of two `use` globs that shadow each other, would pass; the compiler
  catches every other module-level reorder.
- registries: validation/merge-errata.toml is historical, not enforced: its
  entries record past merges, and 13 were already stale before the split.
