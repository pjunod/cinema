# FEL layer-pairing test matrix

An offline regression matrix for pairing a Profile 7 base-layer (BL) picture
with its enhancement-layer (EL) picture. It runs several pairing methods over
dual-layer streams in which every picture's identity is known, and counts
exact pairs, wrong pairs and base pictures output alone separately. The
streams are synthetic scenarios fed to a decoder model, and small real HEVC
streams fed to libavcodec's decoder; the second set checks the first.

It changes nothing the helper does. The helper keeps its strict rule and its
typed refusal; no recovery is enabled, and none of the other methods here is
linked into anything. The matrix exists so that a change to the strict rule,
or a later choice between recovery methods, is judged against the same cases.

## Run it

From the repository root, with any C11 compiler:

```sh
python3 -B -m unittest tests.operations.test_fel_pair_matrix -v
```

`make operations-check` runs the same module. Two of its tests need more and
skip without it:

- `test_real_decoders_behave_as_the_matrix_models_them` needs an `ffmpeg`
  whose libx265 encodes 10-bit pictures, on `PATH` or named by `FFMPEG`, and
  a libavcodec that `pkg-config` finds, with an HEVC decoder and with
  `AV_CODEC_FLAG_COPY_OPAQUE`, `AVFrame.duration` and `AV_FRAME_FLAG_KEY`
  (FFmpeg 5.1 has none of the three). The test probes for each and names
  what is missing when it skips. Set `PKG_CONFIG_PATH` to test another
  FFmpeg build, such as the helper's own dependency prefix.

  Where the run has to count, set `PLURX_FEL_PAIR_REAL_DECODERS=required`:
  a host that would have skipped the test then fails it.
- `test_prototype_and_identity_candidate_compare_as_recorded` compares against
  `../fel_pairing/pairing.h`, the bounded pairing prototype from pull request
  #2455. It skips in a tree without that header.

To read the per-run JSON lines of the model matrix:

```sh
cc -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined \
  -fno-sanitize-recover=all \
  tools/dv_processing/diagnostics/fel_pair_matrix/test_pair_matrix.c -o "$TMPDIR/pair-matrix"
"$TMPDIR/pair-matrix"
```

And of the real-decoder run:

```sh
python3 -B tools/dv_processing/diagnostics/fel_pair_matrix/make_real_streams.py "$TMPDIR/pair-streams"
cc -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined \
  tools/dv_processing/diagnostics/fel_pair_matrix/test_real_decoders.c \
  $(pkg-config --cflags --libs libavcodec libavutil) -o "$TMPDIR/pair-real"
"$TMPDIR/pair-real" "$TMPDIR/pair-streams"
```

## The files

| File | What it holds |
|---|---|
| `matrix.h` | The stream description, a decoder model, the scorer and the interface a pairing method implements. |
| `scenarios.h` | The twenty-one scenarios. |
| `policies.h` | The methods: `strict`, `identity`, `identity_degrade`, `described_recovery`, `lenient_control`. |
| `test_pair_matrix.c` | Runs every method over every scenario and checks each outcome against its table. |
| `make_real_streams.py` | Encodes six small HEVC streams with libx265; each picture's luma level is its presentation index. `--probe` says whether this host can. |
| `probe_libavcodec.c` | Builds and exits 0 only against a libavcodec the real-decoder test can use. |
| `test_real_decoders.c` | Runs every method against libavcodec's HEVC decoder on those streams, and requires the decoder model to predict each outcome. |
| `test_prototype_parity.c` | Runs the #2455 prototype over the same scenarios and compares it with `identity`. |
| `tests/operations/test_fel_pair_matrix.py` | Builds and runs all three, pins the `strict` model to the helper's source, and checks that a host without the encoder or decoder skips cleanly. |

## The model

A scenario is a list of access units (AUs) in decode order. Each AU carries
one BL and one EL picture, named by presentation index; two pictures belong
together when their indices are equal. The scorer knows the indices. A
pairing method does not: it sees what a parser and a container would give it
(picture type, picture order count since the layer's last random-access
start, the AU's PTS and duration) and, later, decoded frames carrying their
packet's timestamps and whatever token the method attached at submit.

Each layer has its own decoder model. It outputs in presentation order, holds
back a set number of pictures, releases everything before an IDR, and skips
RASL pictures when decoding starts at their CRA. Frame workers then return
what each packet released one packet later per extra worker. Before its first
random-access picture a decoder configured as the helper configures it
(`AV_EF_EXPLODE`) rejects what it is given; a decoder with libavcodec's
default drops it. AUs are fed the way the helper feeds them: BL sent and
collected, then EL; at the end the BL decoder is drained first. A scenario
can remove an AU's timestamps, remove them from the EL packet only, lose an
EL picture inside the decoder, lose the EL token, or seek and have the EL
decoder return its old pictures after the flush.

The helper's single-track input supplies both split packets with the same
source access unit's timestamp. The `el_without_time` and
`el_coded_order_differs_without_el_time` scenarios therefore apply to separate
input streams. On the authored single-track Profile 7 cases, the helper
refused different layer reorderings with typed exit 4
(`unmatched or ambiguous BL/EL PTS/duration`) on both software and VAAPI.
The case where EL begins before its first random-access picture instead
failed on decoder send with exit 1.

## A missing reference during a title scan

The full F+ pass has a separate failure path. If an invalid base picture
stops codec submission, the helper can replay up to 512 packets
(64 MiB of coded payload). It looks for a shared closed IDR, a single
interior base presentation slot missing before the next closed IDR and
a full group of the same duration after that. Both later enhancement IDRs
must arrive exactly one coded packet after their base IDRs. Reordered
presentation times are checked as a set. The helper re-reads the failing
packet from the last shared IDR. Its coded bytes, presentation time and
file position must match the original, and its layer picture orders must differ.
The base POC must match every occupied time slot. The independently parsed
EL group must contain every POC including the missing one exactly once.
Only this combination with a rejected BL submission yields exit 4. The
check covers single-slice groups of at most 32 slots with no leading pictures.

An unrelated decoder failure, a single independent restart or unavailable
timing stays on the ordinary failure path. A serving window does no diagnostic
read ahead. The title record explains the lost pairing and grants no
authority to shift metadata or to discard the enhancement layer. The
later group must still prove its own alignment before any recovery.

### Reproduce the decoder error and replay

Run with the helper's FFmpeg, libplacebo and libdovi headers. The control
muxes its own temporary Matroska files. It splits both layers with
`dovi_split`, seeks the demuxer, submits BL pictures to the HEVC decoder
and checks the helper's exit in child processes. The malformed case loses
the POC 4 reference. One and four frame workers must both yield exit 4.
An intact group, incomplete group, failure before the loss, changed source
position, memory error or bounded window must keep exit 1.

```sh
set -eu
work=$(mktemp -d "${TMPDIR:?}/refit-drift.XXXXXX")
ffmpeg -nostdin -loglevel error -f lavfi -i testsrc2=size=64x64:rate=25 \
  -frames:v 24 -c:v libx265 -pix_fmt yuv420p10le \
  -x265-params pools=none:frame-threads=1:bframes=3:b-pyramid=0:b-adapt=0:keyint=8:min-keyint=8:open-gop=0:scenecut=0:log-level=error:repeat-headers=0 \
  "$work/c.mkv"
gc=-Wl,--gc-sections
if [ "$(uname -s)" = Darwin ]; then gc=-Wl,-dead_strip; fi
cc -std=c11 -O2 -ffunction-sections -fdata-sections "$gc" \
  -Iclients/linux-player/packaging tools/dv_processing/controls/test_refit_drift.c \
  $(pkg-config --cflags --libs libavformat libavcodec libavutil libplacebo) -o "$work/test"
"$work/test" "$work/c.mkv" "$work/drift.mkv"
```

## The methods

| Method | What it is |
|---|---|
| `strict` | The rule `segment_decode_render.c` ships for a composing window: one BL and one EL picture per AU, known timestamps, and equal PTS and duration at the head of each layer's queue of 16. Anything else is a refusal that discards the window. Its refusal texts are the helper's own. |
| `identity` | A candidate. A picture's identity is the AU where its layer last started decoding plus its picture order count from there; the two layers compare only while they started at the same AU. The identity rides through the decoder as a token, and the pair takes the BL picture's time. It keeps the strict contract: what it cannot prove it refuses, and it never outputs a BL picture alone. |
| `identity_degrade` | The same identity, carrying on instead of refusing: a BL picture goes out alone after six queued BL pictures or at drain, and an EL picture it cannot place is dropped. It shows what a base-only recovery would output. It is a measurement, not a proposal. |
| `described_recovery` | The recovery that section 5.5 of the Hades comparison proposal describes in one paragraph: identity by picture order; a layer that starts at a random-access picture the other does not share is placed by rank, taking its start to be the BL picture of the same AU; a BL picture goes out alone after six waits, and three of those in a row drop the EL until its next random-access picture. It is written from that paragraph, not from Hades' source, and says nothing about Hades' code. `policies.h` lists what it leaves out. |
| `lenient_control` | A negative control. It matches by timestamp within one tick, treats an absent timestamp as a match, ignores durations and releases a BL picture alone from a queue of eight. The proposal describes the Linux player's pairing filter in those words; this model is written from that sentence, not from the filter, and says nothing about the filter itself. |
| prototype | `fel_pairing/pairing.h` from #2455, driven by `test_prototype_parity.c`: one whole window from an IDR both layers share, a bijection of picture order counts, tokens, and no pair until both decoders have drained. |

The `strict` model is a restatement, so `test_strict_model_is_the_rule_the_helper_ships`
ties it to the helper: the pair window size, exit status 4, the six pairing
and timestamp conditions and all twelve refusal texts must still be in
`segment_decode_render.c`, each under `need_pairing` or `need` as the model
classes it. So must the decoder settings the decoder model assumes: frame
workers only, four in software and one behind a GPU decoder, and
`AV_EF_CAREFUL | AV_EF_EXPLODE`. A helper change that moves the rule or those
settings fails that test until the model follows.

## Results on the model

"Refused (pairing)" is the helper's typed refusal, exit status 4; "refused
(other)" is exit status 1. A refusal discards every pair made before it.

| Scenario | AUs | strict (shipped) | identity | identity_degrade | described_recovery | lenient_control | prototype |
|---|---:|---|---|---|---|---|---|
| `aligned_closed_gops` | 12 | 12 exact | 12 exact | 12 exact | 12 exact | 12 exact | 12 exact |
| `el_decode_order_differs` | 4 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | 4 exact | 4 exact | 4 exact | 1 exact, **1 wrong**, 2 base-only | 4 exact |
| `census_timing_permutation` | 3 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | 3 exact | 3 exact | 3 exact | 1 exact, **1 wrong**, 1 base-only | 3 exact |
| `el_output_late` | 12 | 12 exact | 12 exact | 6 exact, 6 base-only | 0 exact, 12 base-only | 12 exact | 12 exact |
| `el_output_beyond_window` | 20 | refused (pairing): pair window capacity | refused (pairing): pair window capacity | 6 exact, 14 base-only | 0 exact, 20 base-only | 7 exact, 13 base-only | 20 exact |
| `au_without_time` | 6 | refused (other): coded AU needs original PTS/positive duration | refused (other): base picture has no presentation time | refused (other): base picture has no presentation time | refused (other): base picture has no presentation time | 6 exact | refused: timing |
| `el_without_time` | 6 | refused (other): actual split PTS and decoder send | 6 exact | 6 exact | 6 exact | 6 exact | refused: timing |
| `el_without_time_one_lost` | 6 | refused (other): actual split PTS and decoder send | refused (pairing): picture has no partner in the other layer | 5 exact, 1 base-only | 5 exact, 1 base-only | 2 exact, **3 wrong**, 1 base-only | refused: timing |
| `el_extra_random_access` | 8 | 8 exact | refused (pairing): layers share no random-access start | 4 exact, 4 base-only | 8 exact | 8 exact | refused: discontinuity |
| `el_random_access_in_reordered_au` | 7 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | refused (pairing): layers share no random-access start | 2 exact, 5 base-only | 3 exact, **3 wrong**, 1 base-only | 1 exact, **4 wrong**, 2 base-only | refused: discontinuity |
| `start_at_base_only_random_access` | 12 | refused (other): actual split PTS and decoder send | refused (pairing): layers share no random-access start | 4 exact, 8 base-only | 9 exact, 3 base-only | 9 exact, 3 base-only | refused: anchor |
| `open_gop_start_shared` | 6 | 4 exact | 4 exact | 4 exact | 4 exact | 4 exact | refused: anchor |
| `leading_pictures_base_only_skips` | 6 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | refused (pairing): picture has no partner in the other layer | 4 exact | 4 exact | 4 exact | refused: anchor |
| `open_gop_mid_stream` | 6 | 6 exact | 6 exact | 6 exact | 6 exact | 6 exact | 6 exact |
| `seek_el_returns_old_frames` | 10 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | 8 exact | 8 exact | 8 exact | 8 exact | 5 exact, 5 AUs abandoned |
| `seek_el_returns_old_frames_without_time` | 10 | refused (other): actual split PTS and decoder send | 8 exact | 8 exact | 8 exact | 3 exact, **5 wrong** | refused: timing |
| `drain_reordered_tail` | 4 | 4 exact | 4 exact | 4 exact | 4 exact | 4 exact | 4 exact |
| `final_au_without_el` | 5 | refused (pairing): one enhancement-layer picture per coded AU | refused (pairing): one enhancement-layer picture per coded AU | 4 exact, 1 base-only | 4 exact, 1 base-only | 4 exact, 1 base-only | refused: incomplete |
| `el_decoder_loses_last_picture` | 5 | refused (other): nonempty complete pair coverage | refused (pairing): picture has no partner in the other layer | 4 exact, 1 base-only | 4 exact, 1 base-only | 4 exact, 1 base-only | refused: incomplete |
| `au_without_el` | 6 | refused (pairing): one enhancement-layer picture per coded AU | refused (pairing): one enhancement-layer picture per coded AU | 5 exact, 1 base-only | 5 exact, 1 base-only | 5 exact, 1 base-only | refused: incomplete |
| `el_token_lost` | 4 | 4 exact | refused (pairing): decoded picture lost its identity | 3 exact, 1 base-only | 3 exact, 1 base-only | 4 exact | refused: decode |

The JSON lines also give, per run, the AUs submitted before the first exact
pair and the most decoded frames the method held at once. Both are pinned in
`test_pair_matrix.c`. They count AUs and frames; they are not seconds or
bytes. The matrix checks both the presence and the text of each refusal
reason.

The prototype report counts the peak frames retained in any one window,
including a window that later refuses. Losing the last EL picture leaves
nine frames held before drain refuses. Losing the third EL token leaves
five held before receive refuses. Neither run commits a pair.

## Results on real decoders

`make_real_streams.py` encodes 32 flat 64x64 10-bit pictures six ways with
libx265: closed groups of eight or sixteen with three B pictures or none,
closed groups whose IDR has decodable leading pictures (RADL), and open
groups with a CRA and skipped leading pictures (RASL). A decoded frame's luma
level says which picture it is, so the scorer needs no timestamp or side
data. A case pairs two of the streams AU by AU, as one Profile 7 track
carries its layers. FFmpeg's own parser splits the AUs and reads each
picture order count from the slice header.

Each case runs every method with one frame worker per decoder and with four,
the helper's two settings. `strict` runs with the helper's decoder error
setting, the other methods with libavcodec's default.

| Case | Streams (BL / EL) | AUs | strict (helper's decoders) | identity | identity_degrade | described_recovery | lenient_control |
|---|---|---:|---|---|---|---|---|
| `aligned_reordered` | `closed_b3_k8` / `closed_b3_k8` | 22 | 22 exact | 22 exact | 22 exact | 22 exact | 22 exact |
| `el_coded_order_differs` | `closed_b3_k8` / `closed_b0_k8` | 16 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | 16 exact | 16 exact | 16 exact | 2 exact, **10 wrong**, 4 base-only |
| `el_coded_order_differs_without_el_time` | `closed_b3_k8` / `closed_b0_k8` | 16 | refused (other): actual split PTS and decoder send | 16 exact | 16 exact | 16 exact | 16 exact |
| `el_without_time` | `closed_b0_k8` / `closed_b0_k8` | 12 | refused (other): actual split PTS and decoder send | 12 exact | 12 exact | 12 exact | 12 exact |
| `au_without_time` | `closed_b0_k8` / `closed_b0_k8` | 12 | refused (other): coded AU needs original PTS/positive duration | refused (other): base picture has no presentation time | refused (other): base picture has no presentation time | refused (other): base picture has no presentation time | 12 exact |
| `el_extra_random_access` | `closed_b0_k16` / `closed_b0_k8` | 24 | 24 exact | refused (pairing): layers share no random-access start | 16 exact, 8 base-only | 24 exact | 24 exact |
| `el_extra_random_access_reordered` | `closed_b3_k16` / `closed_b3_k8` | 24 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | refused (pairing): layers share no random-access start | 14 exact, 10 base-only | 15 exact, **7 wrong**, 2 base-only | 21 exact, **2 wrong**, 1 base-only |
| `start_at_base_only_random_access` | `closed_b0_k8` / `closed_b0_k16` | 16 | refused (other): actual split PTS and decoder send | refused (pairing): layers share no random-access start | 8 exact, 8 base-only | 1 worker: 8 exact, 8 base-only; 4 workers: 0 exact, 16 base-only | 8 exact, 8 base-only |
| `open_gop_continuous` | `open_b3_k8` / `open_b3_k8` | 24 | 24 exact | 24 exact | 24 exact | 24 exact | 24 exact |
| `open_gop_random_access` | `open_b3_k8` / `open_b3_k8` | 20 | 17 exact | 17 exact | 17 exact | 17 exact | 17 exact |
| `leading_pictures_base_only_skips` | `open_b3_k8` / `radl_b3_k8` | 20 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | refused (pairing): picture has no partner in the other layer | 5 exact, 12 base-only | 17 exact | 17 exact |
| `seek_mid_stream` | `closed_b3_k8` / `closed_b3_k8` | 18 | 1 worker: 17 exact; 4 workers: 14 exact | 1 worker: 17 exact; 4 workers: 14 exact | 1 worker: 17 exact; 4 workers: 14 exact | 1 worker: 17 exact; 4 workers: 14 exact | 1 worker: 17 exact; 4 workers: 14 exact |
| `el_decoder_late` | `closed_b0_k8` / `closed_b0_k8` (EL: 8 workers) | 24 | 24 exact | 24 exact | 1 worker: 6 exact, 18 base-only; 4 workers: 23 exact, 1 base-only | 1 worker: 0 exact, 24 base-only; 4 workers: 23 exact, 1 base-only | 1 worker: 7 exact, 17 base-only; 4 workers: 24 exact |
| `el_decoder_beyond_window` | `closed_b0_k8` / `closed_b0_k8` (EL: 20 workers) | 32 | refused (pairing): pair window capacity | refused (pairing): pair window capacity | 6 exact, 26 base-only | 1 worker: 0 exact, 32 base-only; 4 workers: 6 exact, 26 base-only | 7 exact, 25 base-only |
| `layer_drift` | `closed_b0_k8` missing BL 7 and EL 15 | 23 | 15 exact, **8 wrong** | refused (pairing): layers share no random-access start | 15 exact, 8 base-only | 15 exact, **8 wrong** | 15 exact, **8 wrong** |

The drift control removes the last base picture before one IDR and the last
enhancement picture before the next. Neither loss breaks a reference chain.
The two layers still have 23 pictures each. The EL inherits the BL timestamp
and duration in every AU. The encoded luma identifies the eight wrong pairs: BL 8–15
meet EL 7–14. Both layers restart together at picture 16. This tests silent
drift and resynchronization with clean decoding. It does not simulate a
missing reference or prove the metadata belongs to either picture.

Over the original 140 runs, before adding the drift control (4,438 decoded frames, FFmpeg 9.1):

- Every frame came back with the tag and the timestamps of the packet that
  held its picture, at one, four, eight and twenty frame workers, across
  reordering, skipped leading pictures and a flush. No frame from before a
  flush came back after it.
- The decoder model predicted every outcome: exact pairs, wrong pairs,
  base-only frames, refusal and reason, AUs to the first exact pair and peak
  frames held.
- `strict` and `identity` made no wrong pair and output no BL picture alone.

Getting the model to agree took two corrections, both now in `matrix.h`.
The model released every held picture at an IDR, which libavcodec's frame
workers do not do: they return each packet's pictures a fixed number of
packets later. And the model dropped pictures that arrive before a layer's
first random-access picture, which is libavcodec's default but not the
helper's setting: see the next section.

## What it shows

- **The strict rule can accept the wrong picture.** The twenty-one model
  scenarios and the original fourteen real-decoder cases produced no wrong
  pairs under strict pairing. The drift control produces eight with either
  worker count. The identity method refuses at the first unshared IDR.
  A matching timestamp proves which AU carried the picture, not which base
  picture it enhances.
- **A layer that starts away from a random-access picture is not a typed
  refusal.** In `start_at_base_only_random_access` decoding starts where
  only the BL has a random-access picture. With the helper's
  `AV_EF_EXPLODE`, libavcodec rejects the first EL packet, or with four
  frame workers the fourth, and the helper's `need()` on
  `avcodec_send_packet` exits with status 1, "actual split PTS and decoder
  send". The typed pairing refusal (status 4) never runs. A census that
  counts typed pairing refusals does not count such a title. This was
  measured with FFmpeg 9.1, not with the revision the helper is built from.
- **Equal timestamps do not prove identity; queue position does the rest.**
  In `el_decode_order_differs` the EL decode order differs from the BL's, so
  EL pictures inherit another picture's timestamps. `lenient_control`, which
  searches its queue for an equal timestamp, composes wrong pairs there: ten
  of sixteen pictures in the real-decoder case. `strict` compares only the
  heads of two queues that are both in presentation order, so the same
  stream is a refusal.
- **Absent timestamps are where a lenient rule goes wrong.** Counting an
  absent timestamp as a match gives three wrong pairs after one lost EL
  picture and five after a seek that returns two old EL pictures.
  `lenient_control` makes fourteen wrong pairs across five scenarios.
  `strict` refuses all five. Real decoders pass an absent timestamp through
  unchanged, and `identity` pairs every picture of the real streams without
  EL timestamps.
- **Picture order is stricter than timestamps at an unshared random-access
  point.** In `el_extra_random_access` the EL has an IDR the BL lacks while
  every EL picture stays in its partner's AU. `strict` pairs every picture;
  `identity` and the prototype refuse, because picture order counts no
  longer compare. A recovery method that replaced the timestamp rule would
  turn that stream from playable to refused.
- **Rank placement recovers that stream and breaks the next one.**
  `described_recovery` pairs all of `el_extra_random_access` by taking the
  EL's new start for the BL picture of the same AU. Where the two layers'
  coded orders differ that AU holds another picture: it composes three wrong
  pairs in `el_random_access_in_reordered_au` and seven of twenty-four in
  the real `el_extra_random_access_reordered`. `strict`, `identity` and the
  prototype refuse both. Its restart rule also loses a late but intact EL:
  all twelve pictures of `el_output_late` go out without enhancement.
- **`identity` and the prototype agree on sixteen scenarios** (six with the
  same pairs, ten refused by both). They differ on five. The prototype pairs
  `el_output_beyond_window`, because a whole window has no reorder bound, at
  the cost of holding 40 frames where `identity` holds at most 16. `identity`
  pairs `el_without_time` and `open_gop_start_shared`, which the prototype
  refuses for needing the EL packet's original tuple and a closed IDR. Across
  a seek the prototype has output nothing of the window the seek interrupts,
  so it ends with five pairs (or a refusal without EL timestamps) where
  `identity` has eight.
- **A base-only fallback is costly when the EL is merely late.**
  `identity_degrade` outputs six of twelve pictures without their
  enhancement in `el_output_late`, a stream every refusing method pairs
  completely. With a real EL decoder seven packets behind the BL decoder it
  outputs eighteen of twenty-four that way.
- **A flush costs the pictures the decoders held.** Across the real seek
  every method loses one picture per layer with one frame worker and four
  with four; none pairs a picture from before the flush.

## Census evidence in the matrix

`census_timing_permutation` uses the tuples of the census handoff's
reproducible timing case: BL `[0,0,40] [1,40,30] [2,70,50]` beside EL
`[0,0,40] [2,40,30] [1,70,50]`. `strict` fails first at picture 1, as the
census states, and `identity` and the prototype restore all three pairs.
`au_without_el` has the shape of the staged missing-EL control: one AU
without an EL picture is a typed pairing refusal, which no timing repair can
help. In the four archived windows, two paired exactly and two refused at the
packet check. The [later library census](../fel_census/README.md#library-result-december-2026)
found layer drift after a missing base picture. The synthetic drift control
keeps both decoders running to expose wrong pairs. The measured title instead
failed in the decoder. No timing repair can recreate the missing base picture.

## Limits

- The helper is not executed. `strict` is a model of its window run, held to
  the source by text pins, and it does not cover `--refit-stats`. The real
  decoders are driven by this test's own loop, not by the helper's.
- The real streams are one libx265 structure each, software-decoded by the
  FFmpeg that is installed (9.1 when measured). The helper is built from a
  pinned FFmpeg revision with one HEVC patch; a GPU decoder is not tried,
  and neither is the `dovi_split` filter that separates the layers.
- Tokens ride as `AVPacket.opaque_ref` with `AV_CODEC_FLAG_COPY_OPAQUE`. The
  helper sets neither today.
- `described_recovery` and `lenient_control` are readings of one paragraph
  and one sentence. Hades' method and the Linux player's pairing filter are
  not run here; the filter is not in this repository.
- No real media is read. Dual-track Matroska and MP4, dual-PID transport
  streams, Profile 10 AV1 and SDR or HLG base layers are not represented.
- MEL is not modelled: a settled MEL title runs as base plus RPU and never
  pairs.
