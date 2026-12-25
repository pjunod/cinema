//! Size budgets for futures the source-probe scheduler polls on 2 MiB daemon
//! workers (`plurxd::DAEMON_WORKER_STACK_BYTES`). The source-admission
//! adapters take their work by value, and an async fn keeps a moved argument
//! beside the wrapped copy (rust-lang/rust#62958), so work held inline grew
//! at every layer: a 939 KiB title future whose 1.3 MiB poll frame overflowed
//! production workers after the crate split added one more layer.
//! The closures are never called: `unreachable!()` only names each type.
#![allow(unreachable_code, clippy::diverging_sub_expression)]

use std::future::Future;

fn size<F: Future>(_: impl FnOnce() -> F) -> usize {
    std::mem::size_of::<F>()
}

/// Work with a known, large footprint held across an await.
async fn heavy_work() -> Result<(), ()> {
    let held = [1_u8; 64 * 1024];
    tokio::task::yield_now().await;
    std::hint::black_box(&held);
    Ok(())
}

#[test]
fn source_admission_adds_constant_overhead_not_a_multiple() {
    let work = size(heavy_work);
    let admitted = size(|| {
        super::super::run_source_admitted_probe(
            unreachable!(),
            unreachable!(),
            unreachable!(),
            unreachable!(),
            unreachable!(),
            unreachable!(),
            || async { true },
            heavy_work(),
        )
    });
    eprintln!("source admission: work {work} bytes, admitted {admitted} bytes");
    // The caller's work is held once (as the argument); everything the
    // adapters add is boxed or bounded.
    assert!(
        admitted <= work + 8 * 1024,
        "source admission holds its {work}-byte work in {admitted} bytes"
    );
}

#[test]
fn source_probe_job_futures_stay_within_budget() {
    // Measured on x86-64 release, title / probe / qualify: before the fix
    // 961616 / 291640 / 291160 bytes, after it 42096 / 23040 / 11384. The
    // budget leaves room for ordinary growth but fails long before a future
    // threatens the 2 MiB daemon worker stack again.
    const BUDGET: usize = 64 * 1024;
    let sizes = [
        (
            "title_work::execute",
            size(|| {
                super::execute(
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                )
            }),
        ),
        (
            "source_probe::execute",
            size(|| {
                super::super::execute(
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                )
            }),
        ),
        (
            "m7_title::evaluate",
            size(|| super::super::m7_title::evaluate(unreachable!(), unreachable!())),
        ),
        #[cfg(target_os = "linux")]
        (
            "title_work::qualify_owned",
            size(|| {
                super::qualify_owned(
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                    unreachable!(),
                )
            }),
        ),
    ];
    for (name, bytes) in sizes {
        eprintln!("future size: {name} = {bytes} bytes");
    }
    for (name, bytes) in sizes {
        assert!(bytes <= BUDGET, "{name} is a {bytes}-byte future");
    }
}
