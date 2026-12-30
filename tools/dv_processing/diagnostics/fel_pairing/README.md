# Offline FEL picture pairing

This prototype targets a specific failure. Profile 7 stores the EL picture
beside a BL access unit, but the layers can have different decode orders. The
EL can then inherit the PTS and duration of another picture. In the control at
AU 81, BL POC 3 and EL POC 2 inherit the same tuple. Composing that apparent
match yields a wrong pixel even though the timestamp lists are identical.

The prototype consumes an independently parsed, complete window beginning at a
shared closed IDR. It requires one BL picture and one EL picture in each source
AU and an exact bijection of full picture order counts (POCs) within that
epoch. The BL timing must cover the whole window with positive, contiguous
container durations and unique PTS. The EL input must carry the original
tuple of its containing AU. The recovered EL tuple is the PTS **and** duration
of the corresponding BL picture. Keep each layer's coded input order.

Runtime checks the coded inputs against the scan receipt before issuing
decoder tokens. Every decoded frame must carry the corresponding token and
exact admitted tuple. A missing token, invalid timing marker, detected packet
or frame loss, or a discontinuity refuses the window. A fresh drain/flush
and a separately proved shared IDR are required to start again. Tokens from
an earlier generation cannot be used after a flush. No pairs are exposed
until both decoders drain and the full window has checked out. Confirmed MEL
skips the pairing and EL decode path.

## Restart with an independently verified reference

The [drift control](../fel_pair_matrix/README.md#results-on-real-decoders)
loses a base picture and later an enhancement picture. Between the losses,
timestamps alone admit eight wrong pairs. A one-packet delay can persist
across multiple IDRs, and picture order counts reset at each IDR.

The offline `pair_recover_late_el` control starts at two closed IDRs one AU
apart. It requires a complete, verified receipt for the same intact group
from an independent source. It compares the coded pictures in each layer's
own order, checks the base timeline and the timing inherited by the delayed
packets, then binds replay to the actual source positions and timestamps.
The enhancement witness must cover the associated RPU and its effective
state. A displaced IDR or a similar scene cut cannot supply this witness.

The fixture supplies the reference and uses small identity tokens in place
of digests. All 96 reconstructed samples match the aligned control. Changing
a witness, breaking the AU sequence or changing an inherited duration
invalidates the recovery. This experiment supplies no reference for the
failed library title. It covers closed groups after the gap and skips the
undecodable interval.

## Local controls

Run from the repo root. Use an existing, owned external scratch directory.
The first command needs a C compiler with ASan and UBSan. The optional
FFmpeg control also needs matching local libav development libraries.

```sh
export TMPDIR='/Volumes/Untitled/agent/gpt/cinema-dv-recovery/pairing'
/Volumes/Untitled/agent/bin/effort space check --path "$TMPDIR"
clang -std=c11 -O1 -g -Wall -Wextra -Werror -fsanitize=address,undefined \
  -fno-sanitize-recover=all tools/dv_processing/diagnostics/fel_pairing/test_pairing.c \
  -o "$TMPDIR/test_pairing"
"$TMPDIR/test_pairing"

# Run these lines in a POSIX shell.
clang -std=c11 -O1 -g -Wall -Wextra -Werror -fsanitize=address,undefined \
  -fno-sanitize-recover=all tools/dv_processing/diagnostics/fel_pairing/test_decoder_token.c \
  $(pkg-config --cflags --libs libavcodec libavformat libavutil) -o "$TMPDIR/test_decoder_token"
"$TMPDIR/test_decoder_token" tools/dv_processing/controls/el.mkv
```

The four-picture control checks every EL ordering after the shared IDR. It
compares both picture identities and 96 native 12-bit YCbCr samples per
ordering against hand-calculated outputs from the independent
`fel_reference_composer.h`. The vectors include negative NLQ and the
enhancement code 520 whose Q16 residual clamps to 128. The aligned control
and recovered orderings give identical samples. The software control runs the
repository's 18-picture elementary EL at one and four decoder threads,
compares each distinct decoded luma digest to its baseline, and injects
variable timing and loss of a B picture's token. That frame still decodes
with a matching best-effort timestamp. It cannot enter a composable window.

On macOS arm64, a four-picture window retained eight frame handles and waited
for the full 150-tick span and decoder drainage. The 33-picture limit retained
66 handles, plus a 4,240-byte in-memory scan receipt and 592 bytes of runtime
metadata. At 40 ms per picture this requires 1.32 s of source coverage before
commit. This is media covered, not measured wall-clock startup latency. Retaining
66 independent 3840x2160 10-bit 4:2:0 surfaces at 16-bit storage and tight
stride would pin about 1.53 GiB. A 1920x1080 EL would bring the estimate to
about 0.96 GiB. These estimates exclude stride padding and the decoder's
other surfaces. The bound is an experimental capacity, not a recommendation
for playback or a bound on a real decoder's memory.

## Scan-time integration path

1. Extend the coded scan in `scan_title.c` after Profile 7 FEL
   classification. Use the hvcC framing and AU counts from `coded_au.h`.
   Keep separate HEVC parser state for BL and unwrapped EL. Resolve full POC
   from each layer's parameter sets, slice headers and reset history. Anchor
   both epochs at the same source AU. Establish clean output and exact
   closure from the next matching closed IDR or the existing independently
   proved title endpoint. Open-GOP starts, leading pictures, unproved wrap
   and resets, uncertain timestamp origins, malformed AUs and over-cap
   windows require more evidence before any timing repair.
2. Bind the proof to the existing held source and selected video track.
   Persist a versioned, canonical pairing identity covering the time base,
   window boundaries, the shared anchor and both ordered AU transcripts.
   For each picture include source byte identity or ordinal, full POC and the
   coded BL/EL digests. Include the original timing tuples, BL-derived
   assignments and the BL RPU digest. Verify from the held bytes on reopen.
   The prototype accepts parsed evidence as input and uses integer witness
   stand-ins. It has no persisted certificate or production HEVC parser.
3. Keep the strict path for sources that already pair. A qualified recovery
   branch would check the bound proof in `segment_decode_render.c` and
   `refit_mode.h` before submitting coded packets. Carry the verified identity
   on an explicit per-packet token such as `opaque_ref`, validate it on the
   received frame, and preserve the first refusal across decoder output.
   The selected decoder, hardware path and threading modes need conformance
   tests for exact token transport. Stage composition and settlement as one
   complete window. Count FEL contribution only after a verified EL picture
   reaches the integer compositor and the composed window succeeds.
4. Use the existing helper exit 4 and `dv_el_pairing_refused` handling on
   pairing loss. Preserve source-window identity, BL-only reporting and
   refusal accounting. Prove MEL skips EL decode through the production
   entry point and verify already-paired output bit for bit on actual media.

The [December census](../fel_census/README.md#library-result-december-2026)
found a missing base picture with surviving enhancement and late metadata.
The prototype assumes a shared start and a complete permutation of timing
slots. It cannot certify an orphaned picture or recover across displaced
starts. Production recovery still needs independent evidence of both picture
and metadata identity, verified scan receipts and pixel comparisons
(E-6456E93403).
