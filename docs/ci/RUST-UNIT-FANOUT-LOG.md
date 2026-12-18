# Rust unit fan-out: execution log

**Status:** open

Milestones of [RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md), newest last.

| Date | Model | Session | Milestone | Commit / PR | Outcome / evidence |
|---|---|---|---|---|---|
| 2026-11-12 | claude-opus (subagent) | https://claude.ai/code/session_01BCWLA2XZeAA1hHD47D9JB2 | Rust selection, receipts, nextest fan-out, docs | branch `claude/ci-unit-fanout` | Built; measurements in §8. |
| 2026-12-02 | claude-fable-5-2 | effort E-1FA51D7D3D | Shards of about 700 tests: cap 6 → 20 | branch `claude/rust-unit-smaller-shards` | Prediction in §8 "Shard size"; measured run pending. |
| 2026-12-02 | claude-fable-5-2 | effort E-1FA51D7D3D | First full run at fifteen shards (forge run 11663) | PR 2169, head `695b0aeee` | 10,425 tests in shards of 654 to 769. Thirteen shards on 3-CPU runners took 11 to 17 minutes of tests (672 to 1,032 s); the two on the slowest general runners took 40 and 50 minutes (2,425 and 2,992 s, 41 and 51 minutes as jobs), against 40 and 55 predicted and a 90-minute limit. No shard was lost. Two tests failed, neither from this change: one timing assertion on a slowest runner that passes at the merge-base, one that also fails there. |
| 2026-12-02 | claude-fable-5-2 | effort E-1FA51D7D3D | Per-test checkpoints, verdict claims from a killed shard's log, sliced partitions (§5a) | branch `claude/rust-unit-checkpoints` | Design reviewed adversarially before code; nextest behaviour from probe run 11658; a measured kill is pending. |
| 2026-12-03 | claude-fable-5-2 | effort E-1FA51D7D3D | Per-test checkpoints on the real crates (forge runs 11786, 11810) | PR 2173, head `39bfdeca5` | Fifteen shards of 694 to 696 tests; 10,436 passes and 10,436 distinct checkpoint lines. Two timing-sensitive `plurxd` tests failed on a slowest runner; the same-head rerun ran those two only and adopted the rest. An earlier run (11757) left 12 passed tests without a checkpoint, the §5a "Names" defect, fixed before this one. |
| 2026-12-03 | claude-fable-5-2 | effort E-1FA51D7D3D | Measured kill of a shard (forge runs 11878, 11909) | throwaway branch, main `82c8ce33f` plus a workflow edit, deleted | Shard 8 of 15 sent itself SIGTERM after 350 of its 696 tests had a checkpoint, about five minutes in, and left no receipt. The verdict accepted the 350 checkpoints. The next run on the same commit planned one shard of 348 tests: the 346 without a pass and two failures from other shards. No test with a checkpoint ran again. Not measured: a VM that disappears without notice, where the log tail may not reach the forge. |
| 2026-12-09 | claude-opus-5-5 | effort E-5F914D7C8C | Development checks publish receipts the lane adopts (§4a) | branch `claude/lane-reuses-dev-checks` | Proof in RUST-UNIT-DEV-CHECKS.md. |
| 2026-12-17 | claude-opus-5-5 | effort E-901BC05F83 | Workspace scope, `adopt: false`, verified workspace receipt (step 1 of moving ci.yml's Rust units to the fan-out) | PR 2637 | Design and proof in RUST-UNIT-WORKSPACE-RECEIPT.md. |
