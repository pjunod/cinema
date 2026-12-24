# Unmodified Hiqlite 0.14.0 packages

The two `.crate` files are the packages crates.io published, byte for byte.
`scripts/provision-hiqlite-upstream` checks them against its pinned registry
SHA-256 and unpacks them, so
`tests/operations/test_hiqlite_patch_ledger.py` can compare the forks in
`vendor/hiqlite` and `vendor/hiqlite-wal` with what upstream really shipped.
They are committed so that the CI preflight needs no internet for a file that
can never change. Nothing builds from them.

Both are Apache-2.0, by Sebastian Dobe
([sebadob/hiqlite](https://github.com/sebadob/hiqlite)); the licence text is in
[`vendor/hiqlite/LICENSE`](../../../vendor/hiqlite/LICENSE).

If the forks move to a new upstream version, download both packages from
`https://static.crates.io/crates/<name>/<name>-<version>.crate`, compare their
SHA-256 with the `checksum` crates.io publishes in its index, and update the
pins in the script in the same commit.
