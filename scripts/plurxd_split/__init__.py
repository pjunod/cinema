"""Tools for the plurxd crate split (effort E-C93C62BED1, slice S4).

`scripts/plurxd-split <command>` is the entry point; each module holds one
measurement:

  rust.py         a Rust lexer that masks comments and literals, `cfg(test)`
                  spans, and the module tree (with `#[path]` mounts)
  census.py       the edge-level census: per-edge references and items, SCCs,
                  http and AppState importers, and its delta against a baseline
  move_proof.py   proves a commit only moves code
  test_count.py   the static `#[test]` count per crate
  registries.py   the path-keyed registries a move must update, and their
                  stale entries
  test_support.py the `cfg(test)` helpers used across subsystems
"""
