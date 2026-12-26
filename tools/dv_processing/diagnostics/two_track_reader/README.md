# Two-track Dolby Vision reader

Reads a Profile 7 source whose base layer (BL) and enhancement layer (EL) are
separate streams, and returns decoded BL/EL pairs in presentation order, from
the beginning or from a seek. It is the consumer the
[two-track plan](../../../../docs/streaming/DV-TWO-TRACK-READER-PLAN.md)
describes, for E-F50C4EBE88 AC-3 and backlog P57.

Nothing ships it. The render helper has its own packet-level join
(`layer_join.h`), which `join_pairs.c` checks against a linear read. This
reader decodes and pairs; it does not compose.

## Run it

```sh
python3 -B -m unittest tests.operations.test_dv_two_track_reader -v
```

It needs an ffmpeg with a 10-bit libx265 and libavformat 63 development
files, and skips without them. `PLURX_DV_TWO_TRACK=required` fails instead.
`PKG_CONFIG_PATH` selects another FFmpeg build. It passes on FFmpeg 9.1 and on
the helper's pinned revision `bf1b838f`.

| File | What it holds |
|---|---|
| `two_track_reader.h` | Association, seek, decode and pairing. |
| `read_pairs.c` | Prints one JSON line per pair. Its exit status is the refusal. |
| `mux_two_track.c` | Authors the dual-track sources, faults included. |

## The rules

**Association.** Exactly one HEVC stream may declare a Profile 7 enhancement
layer. In MP4 and transport streams its base is the stream the container ties
to it. Matroska has no such tie, and the demuxer's group there is inferred, so
the base must be the only other video stream. Real Matroska files often
declare a base layer in the enhancement record too, as an ordinary
single-track source does. The access units tell them apart: a layer that
carries the other one inside it (NAL type 63) is refused.

**Seek.** A demuxer seek positions one stream. It can drop the other's packets
before that point, even in the same cluster, and in a transport stream it goes
by decode time and lands on any packet. So no seek point is trusted. Each
candidate is read forward until both layers have shown a random-access picture
at or before the target and inside the look-back (30 s). One that has not is
replaced by an earlier one, each time twice as far back. The base's cue is
tried first, then the enhancement's. A position more than another look-back too
early is dropped, because a track without cues can send its seek to the start
of the file. One packet budget covers the whole seek. Each decoder then starts
at its own random-access picture, and pictures before the later of the two are
preroll.

**Damage.** A packet the demuxer marks as damaged is refused, because the
decoder conceals the loss. A refusal holds until the next seek. A pair that
was complete before it is still returned.

**Reserved bits.** Some transport streams, FATE's among them, set the bits
behind the compatibility ID to ones. libavformat reads two of them as a
metadata compression mode, which Profile 7 does not have, and the strict
decoder then drops every RPU without failing. The reader clears that one
reading before it opens the decoder.

**Pairing.** Heads must have equal presentation times and durations. Times
must also rise in each decoder's output order. While neither layer resets its
picture order, both must advance by the same count. That catches a layer that
lost a picture and had its times closed up, if the reader decodes across the
gap and no keyframe resets the order there. Exactly one picture of a pair
carries the RPU, and an RPU the decoder rejected is refused as that. Anything
else is refused. No picture goes out alone.

The helper's window rule needs its first pair to be a keyframe in both layers.
A source with staggered keyframes may have no such pair near the target, so
that rule cannot be carried over to two streams.

## What the test shows

Forty-eight pictures at 12 a second, keyframes at 0, 1 and 2 s in the BL and
0, 1.25 and 3 s in the EL, with different coded orders. Pixels identify each
picture, and its RPU identifies its place in a cycle of six.

- A seek to 2 s starts the EL at 1.25 s, in an earlier cluster than the BL's
  keyframe. The pairs, their pixels and their RPUs equal a linear decode's. At
  3 s the BL starts in the earlier cluster, with the same result.
- So does every picture's own time and the last millisecond before the next,
  at one and four decoder threads. Those 96 seeks share one reader, so each
  also replaces one in flight. Eight run in a fresh process.
- The same holds with the EL as the first track, the RPU on the BL, one
  cluster, no cues, cues for the BL only, and MP4 with a track reference.
- And for a transport stream at every picture's time, from its first keyframe on,
  and at chosen times when the start of the file is out of reach.
  FFmpeg's muxer leaves out the Dolby Vision descriptor, so the test adds it to
  the program map, with the bits behind the compatibility ID as zeros and as
  ones.
- A missing EL picture, a closed-up gap, exchanged times, RPUs on both layers,
  an unprovable association, an EL that starts after its keyframe, and a
  target past the end are each refused, with no wrong pair before the refusal.

## Not covered

- Real media, the VAAPI decoder, layers of different size, open groups, and
  sources over HTTP.
- Transport streams on the helper's FFmpeg, which is built without that format.
  The test skips there. Timestamp wraps and 192-byte packets are not tested.
- A packet without a presentation time is refused. FATE's `dovi-p7.ts` ends with
  one in each layer, so its last pictures are never returned.
- A shift of the EL by a constant number of pictures, over the whole track or
  after a closed-up gap that lies before the seek's start or at a keyframe. The
  container's times are the only claim there, and the reader believes them. A
  test pins this: such a seek returns wrong pairs.
- A transport stream's loss in the first picture after opening or a seek.
  FFmpeg logs it and does not mark the packet, so the picture is returned
  damaged.
- More than eight decoder threads. More are not used, as their delay would
  outgrow the pair window.
- MP4 whose clock rounds picture times. Durations there follow decode order,
  so layers with different coded orders can disagree and are refused.
- An MP4 enhancement track with an ordinary `hvc1` or `hev1` entry was refused
  as untied on FFmpeg 9.1. The authored source uses `dvh1`.
