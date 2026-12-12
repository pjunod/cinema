# FEL layer-pairing test matrix

An offline regression matrix for pairing a Profile 7 base-layer (BL) picture
with its enhancement-layer (EL) picture. It runs several pairing methods over
synthetic dual-layer streams in which every picture's identity is known, and
counts exact pairs, wrong pairs and base pictures output alone separately.

It changes nothing the helper does. The helper keeps its strict rule and its
typed refusal; no recovery is enabled, and none of the other methods here is
linked into anything. The matrix exists so that a change to the strict rule,
or a later choice between recovery methods, is judged against the same cases.

## Run it

From the repository root, with any C11 compiler:

```sh
python3 -B -m unittest tests.operations.test_fel_pair_matrix -v
```

`make operations-check` runs the same module. To read the per-run JSON lines:

```sh
cc -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined \
  -fno-sanitize-recover=all \
  tools/dv_processing/diagnostics/fel_pair_matrix/test_pair_matrix.c -o "$TMPDIR/pair-matrix"
"$TMPDIR/pair-matrix"
```

`test_prototype_parity.c` needs `../fel_pairing/pairing.h`, the bounded
pairing prototype of pull request #2455. The Python module skips that test
while the header is absent and runs it once the header is in the tree.

## The files

| File | What it holds |
|---|---|
| `matrix.h` | The stream description, a decoder model, the scorer and the interface a pairing method implements. |
| `scenarios.h` | The twenty scenarios. |
| `policies.h` | The methods: `strict`, `identity`, `identity_degrade`, `lenient_control`. |
| `test_pair_matrix.c` | Runs every method over every scenario and checks each outcome against its table. |
| `test_prototype_parity.c` | Runs the #2455 prototype over the same scenarios and compares it with `identity`. |
| `tests/operations/test_fel_pair_matrix.py` | Builds and runs both, and pins the `strict` model to the helper's source. |

## The model

A scenario is a list of access units (AUs) in decode order. Each AU carries
one BL and one EL picture, named by presentation index; two pictures belong
together when their indices are equal. The scorer knows the indices. A
pairing method does not: it sees what a parser and a container would give it
(picture type, picture order count since the layer's last random-access
start, the AU's PTS and duration) and, later, decoded frames carrying their
packet's timestamps and whatever token the method attached at submit.

Each layer has its own decoder model. It outputs in presentation order, holds
back a set number of pictures, releases everything at an IDR, skips RASL
pictures when decoding starts at their CRA, and drops input until its first
random-access picture. AUs are fed the way the helper feeds them: BL sent and
collected, then EL; at the end the BL decoder is drained first. A scenario
can remove an AU's timestamps, remove them from the EL packet only, lose an
EL picture inside the decoder, lose the EL token, or seek and have the EL
decoder return its old pictures after the flush.

## The methods

| Method | What it is |
|---|---|
| `strict` | The rule `segment_decode_render.c` ships for a composing window: one BL and one EL picture per AU, known timestamps, and equal PTS and duration at the head of each layer's queue of 16. Anything else is a refusal that discards the window. Its refusal texts are the helper's own. |
| `identity` | A candidate. A picture's identity is the AU where its layer last started decoding plus its picture order count from there; the two layers compare only while they started at the same AU. The identity rides through the decoder as a token, and the pair takes the BL picture's time. It keeps the strict contract: what it cannot prove it refuses, and it never outputs a BL picture alone. |
| `identity_degrade` | The same identity, carrying on instead of refusing: a BL picture goes out alone after six queued BL pictures or at drain, and an EL picture it cannot place is dropped. It shows what a base-only recovery would output. It is a measurement, not a proposal. |
| `lenient_control` | A negative control. It matches by timestamp within one tick, treats an absent timestamp as a match, ignores durations and releases a BL picture alone from a queue of eight. The Hades comparison proposal (section 5.5) describes the Linux player's pairing filter in those words; this model is written from that sentence, not from the filter, and says nothing about the filter itself. |
| prototype | `fel_pairing/pairing.h` from #2455, driven by `test_prototype_parity.c`: one whole window from an IDR both layers share, a bijection of picture order counts, tokens, and no pair until both decoders have drained. |

The `strict` model is a restatement, so `test_strict_model_is_the_rule_the_helper_ships`
ties it to the helper: the pair window size, exit status 4, the six pairing
and timestamp conditions and all twelve refusal texts must still be in
`segment_decode_render.c`, each under `need_pairing` or `need` as the model
classes it. A helper change that moves the rule fails that test until the
model follows.

## Results

"Refused (pairing)" is the helper's typed refusal, exit status 4; "refused
(other)" is exit status 1. A refusal discards every pair made before it.

| Scenario | AUs | strict (shipped) | identity | identity_degrade | lenient_control | prototype |
|---|---:|---|---|---|---|---|
| `aligned_closed_gops` | 12 | 12 exact | 12 exact | 12 exact | 12 exact | 12 exact |
| `el_decode_order_differs` | 4 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | 4 exact | 4 exact | 1 exact, **1 wrong**, 2 base-only | 4 exact |
| `census_timing_permutation` | 3 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | 3 exact | 3 exact | 1 exact, **1 wrong**, 1 base-only | 3 exact |
| `el_output_late` | 12 | 12 exact | 12 exact | 6 exact, 6 base-only | 12 exact | 12 exact |
| `el_output_beyond_window` | 20 | refused (pairing): pair window capacity | refused (pairing): pair window capacity | 6 exact, 14 base-only | 7 exact, 13 base-only | 20 exact |
| `au_without_time` | 6 | refused (other): coded AU needs original PTS/positive duration | refused (other): base picture has no presentation time | refused (other): base picture has no presentation time | 6 exact | refused: timing |
| `el_without_time` | 6 | refused (other): actual split PTS and decoder send | 6 exact | 6 exact | 6 exact | refused: timing |
| `el_without_time_one_lost` | 6 | refused (other): actual split PTS and decoder send | refused (pairing): picture has no partner in the other layer | 5 exact, 1 base-only | 2 exact, **3 wrong**, 1 base-only | refused: timing |
| `el_extra_random_access` | 8 | 8 exact | refused (pairing): layers share no random-access start | 4 exact, 4 base-only | 8 exact | refused: discontinuity |
| `start_at_base_only_random_access` | 12 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | refused (pairing): layers share no random-access start | 4 exact, 8 base-only | 9 exact, 3 base-only | refused: anchor |
| `open_gop_start_shared` | 6 | 4 exact | 4 exact | 4 exact | 4 exact | refused: anchor |
| `leading_pictures_base_only_skips` | 6 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | refused (pairing): picture has no partner in the other layer | 4 exact | 4 exact | refused: anchor |
| `open_gop_mid_stream` | 6 | 6 exact | 6 exact | 6 exact | 6 exact | 6 exact |
| `seek_el_returns_old_frames` | 10 | refused (pairing): unmatched or ambiguous BL/EL PTS/duration | 8 exact | 8 exact | 8 exact | 5 exact, 5 AUs abandoned |
| `seek_el_returns_old_frames_without_time` | 10 | refused (other): actual split PTS and decoder send | 8 exact | 8 exact | 3 exact, **5 wrong** | refused: timing |
| `drain_reordered_tail` | 4 | 4 exact | 4 exact | 4 exact | 4 exact | 4 exact |
| `final_au_without_el` | 5 | refused (pairing): one enhancement-layer picture per coded AU | refused (pairing): one enhancement-layer picture per coded AU | 4 exact, 1 base-only | 4 exact, 1 base-only | refused: incomplete |
| `el_decoder_loses_last_picture` | 5 | refused (other): nonempty complete pair coverage | refused (pairing): picture has no partner in the other layer | 4 exact, 1 base-only | 4 exact, 1 base-only | refused: incomplete |
| `au_without_el` | 6 | refused (pairing): one enhancement-layer picture per coded AU | refused (pairing): one enhancement-layer picture per coded AU | 5 exact, 1 base-only | 5 exact, 1 base-only | refused: incomplete |
| `el_token_lost` | 4 | 4 exact | refused (pairing): decoded picture lost its identity | 3 exact, 1 base-only | 4 exact | refused: decode |

The JSON lines also give, per run, the AUs submitted before the first exact
pair and the most decoded frames the method held at once. Both are pinned in
`test_pair_matrix.c`. They count AUs and frames in this model; they are not
seconds or bytes on a real decoder. The matrix checks both the presence
and the text of each refusal reason.

The prototype report counts the peak frames retained in any one window,
including a window that later refuses. Losing the last EL picture leaves
nine frames held before drain refuses. Losing the third EL token leaves
five held before receive refuses. Neither run commits a pair.

## What it shows

- **The strict rule makes no wrong pair and outputs no BL picture alone** in
  any of the twenty scenarios. It completes seven and refuses thirteen,
  eight of them as typed pairing refusals. Both properties are asserted for
  every scenario, apart from the table.
- **Equal timestamps do not prove identity; queue position does the rest.**
  In `el_decode_order_differs` the EL decode order differs from the BL's, so
  three EL pictures inherit another picture's timestamps. `lenient_control`, which searches its queue
  for an equal timestamp, composes a wrong pair there. `strict` compares only
  the heads of two queues that are both in presentation order, so the same
  stream is a refusal. With the PTS and duration comparison removed from the model,
  `start_at_base_only_random_access` yields nine wrong pairs and the test
  fails.
- **Absent timestamps are where a lenient rule goes wrong.** Counting an
  absent timestamp as a match gives three wrong pairs after one lost EL
  picture and five after a seek that returns two old EL pictures.
  `lenient_control` makes ten wrong pairs across four scenarios. `strict`
  refuses all four. Of the two without timestamps, `identity` pairs every
  picture in the seek case and refuses the lost-picture case.
- **Picture order is stricter than timestamps at an unshared random-access
  point.** In `el_extra_random_access` the EL has an IDR the BL lacks while
  every EL picture stays in its partner's AU. `strict` pairs all eight
  pictures; `identity` and the prototype refuse, because picture order counts
  no longer compare. A recovery method that replaced the timestamp rule would
  turn that stream from playable to refused.
- **`identity` and the prototype agree on fifteen scenarios** (six with the
  same pairs, nine refused by both). They differ on five. The prototype pairs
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
  completely.

## Census evidence in the matrix

`census_timing_permutation` uses the tuples of the census handoff's
reproducible timing case: BL `[0,0,40] [1,40,30] [2,70,50]` beside EL
`[0,0,40] [2,40,30] [1,70,50]`. `strict` fails first at picture 1, as the
census states, and `identity` and the prototype restore all three pairs.
`au_without_el` has the shape of the staged missing-EL control: one AU
without an EL picture is a typed pairing refusal, which no timing repair can
help. The census found no real window that a timing repair could recover
(four archived windows: two paired exactly, two refused at the packet check),
so the recovered cases here remain synthetic.

## Limits

- The decoders are models. Whether a real decoder, software or hardware,
  carries a per-packet token to its output frame at every thread count is
  not shown here; `el_token_lost` only shows what each method does if it
  does not.
- `strict` is a model of the helper's window run, held to the source by text
  pins. It does not execute the helper, and it does not cover `--refit-stats`.
- No real media is read. Dual-track Matroska and MP4, dual-PID transport
  streams, Profile 10 AV1 and SDR or HLG base layers are not represented.
- The Linux player's pairing filter is not in this repository and is not
  tested here.
- MEL is not modelled: a settled MEL title runs as base plus RPU and never
  pairs.
