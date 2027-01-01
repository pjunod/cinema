# HDR10 subtitle burn: the offline-package producer names its output grade

Reviewed by Claude Opus 5.6.

**Item:** `impl TranscodeManager > fn produce_normalized` in
`crates/plurxd-media-core/src/transcode/manager/produce.rs`.

**What changed:** one argument. The call to `ensure_text_subtitle`, which
writes the subtitle file a burn reads, now passes `OutputGrade::Sdr`. An
offline package is always SDR, and with that grade `ensure_text_subtitle`
takes the path it took before the argument existed. The new HDR10 path is
reached only by live sessions.

**Conclusion: the model stands.** The call keeps its place in the function,
its awaited result and its error handling. Claiming, leases, fencing,
cancellation and publication are untouched, and no step was added between
them.

This is a source review. No model run was made for it.
