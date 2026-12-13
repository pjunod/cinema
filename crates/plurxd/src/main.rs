//! The plurxd binary. The daemon lives in the plurxd library (`src/lib.rs`);
//! this entry point only runs it, so the crate can be split into smaller
//! crates without changing what the binary does.

fn main() -> anyhow::Result<()> {
    plurxd::main()
}
