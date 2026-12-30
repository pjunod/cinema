# plurxd split tools — what each measures and how a slice uses it

**Status:** built · effort E-E9EA298538 (slice S4 of E-C93C62BED1), 2026-12-10

`scripts/plurxd-split` measures the plurxd crate split (effort E-C93C62BED1)
without compiling anything: every number comes from the source text (the
build-memory baseline below is the one measured exception). Each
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

### Build-memory baseline (86335e8ec, before the split)

`BASELINE.md` there records it in full. Local compile VMs have 4 CPUs, a
20 GiB cgroup (22 GiB VM) and one Cargo job. Stage A starts with a cold
`target/`. Stages C through F shared one target directory in run 14641.

| Stage | Command | Run | Result | Peak | Wall |
|---|---|---|---|---|---|
| A | `cargo test --locked --no-run -p plurxd` (deps + bin + unit tests) | 14045 | ok | rustc RSS 18.00 GiB, container memory.peak 19.22 GiB | 1316 s |
| B | `cargo check --locked -p plurxd --tests` | 14200 | ok (rc 0) | cgroup anon 11.63 GiB, memory.current 13.19 GiB | 543 s |
| C | `cargo rustc --locked -p plurxd --bin plurxd --profile test -- -Z time-passes` | 14641 | passed (rc 0) | anon 17.40 GiB, `memory.current` 19.25 GiB | 840 s |
| D | `CARGO_PROFILE_TEST_CODEGEN_UNITS=4 cargo rustc --locked -p plurxd --bin plurxd --profile test` | 14641 | guard stopped stage (rc −9) | anon 18.10 GiB, `memory.current` 20.00 GiB | 699 s |
| E | `cargo clippy --locked -p plurxd --all-targets` | 14641 | passed (rc 0) | anon 17.73 GiB, `memory.current` 19.66 GiB | 561 s |
| F | `cargo build --locked --release -p plurxd` | 14641 | passed (rc 0) | anon 13.86 GiB, `memory.current` 19.67 GiB | 2958 s |

The stage A container peaked only 0.78 GiB below its limit. Compare cold
builds against A using the same VM limits, toolchain and job count. Report
the largest child process RSS separately from total container memory.

Run 14479 lost its VM before recording stage C. The replacement run 14641
used `RUSTC_BOOTSTRAP=1` for stage C on Rust 1.97.1. Its memory guard
stopped D, so the overall job failed. The log for job 145161 records
successful exits for C, E and F. In those rows, anon and current are
sampled cgroup memory values.

### Using the tools

| Command | Answers | A slice's PR |
|---|---|---|
| `census [--depth N] --out DIR [--compare BASE/census.json]` | Per module edge: references (written paths plus use sites of imported names) and distinct items, split into prod and test. Also the largest SCC (prod, prod+test, crate root left out), who imports `http`, who names `AppState`, and item lists for the media core. | Paste `delta.md`: SCC size, edges removed or added, and media-core items no longer named. `--compare` refuses a baseline taken at another `--depth`. |
| `move-proof <commit>` or `<base>..<head>` | Is the commit only a move? `MOVE-ONLY` is a positive allow-list: identical `.rs` renames inside one crate's src/, mode 100644, under the same cfg chain, the only root rename being src/main.rs → src/lib.rs; a renamed module's old and new names used nowhere else (every tracked .rs file of the repo and every file of the crate; `paste!`/proc-macro names, OUT_DIR and doctests are out of reach; a listed file git cannot read, as in a partial clone, makes the commit MOVE-ITEMS); each file's `mod` line replaced in place in the same hunk with only the name changed (no `#[path]`); every other changed line an in-place pair that differs only by a renamed file's full repo path. No added or deleted files, `use` lines or module-stem rewrites in code (those are `MOVE-ITEMS`). A renamed file must hold no construct whose meaning depends on its place (`super::`, `pub(super)`, `include*!`, `#[path]`, `mod x;`, `file!`, `module_path!`, `CARGO_MANIFEST_DIR`, `macro_rules!`, …) unless its directory and module path stay the same. For anything else, each changed line must be one of: a moved line inside a run of whole module-, impl- or trait-level items that lands in the same kind of place (same impl/trait header, same `cfg` and attribute chain on the modules around it, not replacing a namesake that moves away); wiring the commit proves (a `mod` or `#[path]` that follows its own file's rename, add or delete; a `use` whose import resolves to a moved item's old or new path, or moves unchanged with its code); a registry path that follows a rename; or mechanical (visibility, `crate::`/`super::` spelling, an import re-spelled to the same target). Anything else is an edit, and so is a file mode change. Whitespace is ignored in Rust code only, never inside a string literal. Verdicts: `EDIT`, `MOVE+PARTIAL` (moved runs inside a body, lone attributes, moved lines outside Rust, moves under another impl, header, file or cfg including inner `#![cfg]`, swaps, a moved `/*` or `*/`, a `use` moved between function bodies), `MOVE+WIRING` (wiring not proven, a changed `#[path]` on an inline module, or a module file no declaration mounts), `MOVE+MECHANICAL`, `MOVE-ITEMS` (item-level moves that pass every check: advisory detail, not a proof), `MOVE-ONLY`. | Attach the output. Fable reviews every commit that is not `MOVE-ONLY`. Exit 0 only when every commit is `MOVE-ONLY`; a merge in the range is not checked and gives exit 1. |
| `test-count [--compare BASE.json]` | Test functions (`#[test]`, `#[tokio::test]`, `#[rstest]`, `#[test_case]`) per crate and cargo target, counted once for each target that compiles them, with their names. The total covers lib, bins, tests, benches and examples; targets with `required-features` are marked. | Exit 1 if the workspace total drops or a test is gone by name (a test may move to another crate or module, keeping its function name). |
| `registries [--check --baseline BASE.json] [--moved OLD=NEW …]` | Every tracked reference to the source of each plurxd crate (the workspace members named `plurxd*`): paths, globs and `{a,b}` patterns, `file.rs::module::test` ids, module-path ids (nextest names and filters, `plurxd_base::…`), `include_str!` literals, and the binary (`bin/plurxd`, `--bin plurxd`, `"--bin", "plurxd"`, `('plurxd', 'bin')`). It classes each referencing file as registry, tooling, rust, docs or historical, and lists the code that reads each registry. | Run `--moved` for each moved file and module and rewrite what it lists, but never the historical class. A pattern that covers a moved file is listed as "pattern covers": extend or split it (entries naming the whole `src` tree are only counted). `--check` must stay at 0 beyond the baseline; it fails a pattern when any `{…}` alternative matches nothing, and the baseline excuses only the alternatives already dead in it. |
| `test-support` | The `cfg(test)` helpers that another top-level module names, with their definitions and users. | Before moving a module into another crate, give each helper it defines (and other modules use) a home both sides can see. |
| `cargo-test-check -- <command>` or `--command '<shell command>'` | Each single-process `cargo test` in a shell command (not `cargo nextest`): lines (and `\`-continued lines), `&&`/`;`/`|` lists, `VAR=… cargo`, `$CARGO`, wrappers such as `env`/`timeout`, `cargo -C dir`, `$(…)`, backticks and quoted `sh -c` strings (up to 4 levels) are all read. From the static test names of the lib targets it builds (kept by `--tests`, `--benches` and `--all-targets`; left out only by `--test NAME`, `--bench NAME`, `--doc`, `--bin(s)` and `--example(s)` with none of those nor `--lib`), it works out whether its libtest filters (substring, or whole path with `--exact`, less `--skip`) select a native-root test of any workspace package (`-p` takes a name, `name@version` or a glob). A native-root test names `configure_finite_native_root` or `open_before_cleanup`, or a test-only helper that does at any depth (followed by name when the package defines it once, always as `Type::method`), or sits under a `source_actor` module; production functions are not followed. At 2ce0347ec that was 305 plurxd lib tests (transcode source_actor, http shared_source_playback, `vodserve::tests`, http jellyfin and others; none in vodencode) and 24 in plurx-core's adaptive_resources runtime; run the check for today's count. They share plurx-core's process-global native state (NATIVE_FACTORY's single-ledger slot): in one process 8 always fail, on base and head alike. A command it cannot read (an open quote, nesting past 4 levels) or a package that is not a workspace member is "cannot judge", exit 1, never ok. Not read: cargo subcommands that run tests themselves (`cargo llvm-cov`, `miri`, `hack`, `watch -x`) and a command held in another variable (`$x`). | Standalone: nothing calls it, so run it yourself on a hand-written focused `cargo test` before using it. Exit 1 means run those tests with nextest (`ci-fleet compile submit --units <crate> --units-filter <filterset>`, or `cargo nextest run`) or leave them to the gate. Exit 0 is not proof of safety: a helper reached through a trait object, a stored closure, a macro, or an unqualified name defined twice (including `Self::m()` and `.m()` calls to such a method) is not followed. PLAN.md's rule ("Focused Rust tests run in units mode") governs whatever it says. |

Limits of the counts:

- census, test-support: names reached through a glob import are not counted
  (globs are counted per edge), and a re-export counts as part of the module
  that re-exports it. Both make a count lower.
- test-support: a test-only method is found by name only when production code
  never calls a method of that name (lower).
- test-count: a parametrised test (`#[rstest]`, `#[test_case]`, a test written
  in a `macro_rules!` body) counts once however many cases it runs (lower).
  The total includes benches, examples and `required-features` targets that
  the default test run does not build, and tests under a `cfg` that is off
  (`cfg(any())`, a feature not enabled) (higher than what runs). By name,
  `--compare` lets a test that is gone be covered by any new test with the
  same function name anywhere, and a test that is renamed always fails.
- move-proof: a MOVE-ONLY commit still needs `registries --moved OLD=NEW`
  (no "pattern covers" row) and `registries --check` to pass: globs, test
  names and `module_path!` (log and tracing targets) change with a rename.
  A renamed directory module (x/mod.rs) is MOVE-ITEMS. The diff is pinned
  against git config (`--inter-hunk-context=0`, submodules shown). `crate::a::f` re-spelled after
  a rename shows as mechanical. Exit 2 for an unknown revision or an empty
  range. Only `MOVE-ONLY` is a proof; the item-level detail of the other
  verdicts is from text and advisory. Two `macro_rules!` of the same name (or a
  move past a second same-name macro or `#[macro_use] mod`), or two glob
  imports that shadow each other, can swap order unseen; a module-level `use`
  moved alone to another file can shadow a glob or prelude name. A file that
  `#[path]` mounts from other than its standard parent (vod/ from
  vodserve.rs) has no known mount chain, so a move into or out of it is
  `MOVE+PARTIAL`. A dedented extraction of an inline module holding a
  multi-line literal reads as an edit. A move to another crate is reviewed by design: `mod x;`
  becoming `pub mod x;`, and a call site re-spelled from `crate::x` to the
  new crate, are mechanical lines (`MOVE+MECHANICAL`), or edits when more
  than the path changes.
- registries: validation/merge-errata.toml is historical, not enforced: its
  entries record past merges, and 13 were already stale before the split.
  In `validation/moves.toml`, `from` records the path used by a past commit.
  The registry lists it as `move-origin` and leaves it unchanged. The `to`
  destination still participates in `--check` and `--moved`.
