# Separate Cargo workspaces used as tests

Each folder here is its own Cargo workspace (`[workspace]` in its manifest),
outside the root workspace, with its own lockfile and `clippy.toml`. They were
`spikes/` before the root layout cleanup; both now earn their place as checks.

| Folder | What it proves | How it runs |
|---|---|---|
| `hiqlite-m0/` | The M0 Raft/SQLite semantic proof against `plurx-core` and the pinned Hiqlite ([PHASE3-SPIKE.md](../../docs/cluster/PHASE3-SPIKE.md)). | `make hiqlite-spike`; CI Clippy in the topology job; `make spike-lock-check` keeps its lockfile resolvable. |
| `tokenizer-backends/` | The K-08 M4 evidence that the onig and fancy-regex tokenizer backends produce the same token ids ([HIQLITE-FORK-AND-DEPENDENCY-CLEANUP.md](../../docs/cluster/HIQLITE-FORK-AND-DEPENDENCY-CLEANUP.md)). | `make tokenizer-backends` with `PLURX_TEST_MINILM_DIR`. |

`crates/plurx-core/src/process/census.rs` requires every workspace here to
carry its own `clippy.toml`.
