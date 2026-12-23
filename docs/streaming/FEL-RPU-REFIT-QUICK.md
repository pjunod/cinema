# F+ curves sooner

**Status:** queue order and quick fit built; not deployed · **Updated:** 2026-12-22 ·
**Owner:** Claude (E-7EDD818603) · Companion to the
[F+ build ledger](FEL-RPU-REFIT-BUILD.md), whose full fit is unchanged here.

A full F+ fit decodes both layers of a whole title. Three measured titles took
between 3 h 9 m and 3 h 38 m on a fleet host with two decoder threads per
layer, and one fit runs at a time. This page covers how a title gets its
curves sooner than its place in that queue.

## 1. The order titles are fitted in

Until 2026-12-22 the lane walked titles in file order, so a title someone had
just played could wait behind the whole library. The one exception was a
queued fit an administrator had moved to the front.

Two demand walks now share the lane (`RefitWalk` in `store/dv_refit_jobs.rs`,
`RefitTurns` in `source_probe/refit_work.rs`):

- **Recent:** the title most recently played by anyone, added, or replaced on
  disk comes first. A replacement counts from the file's own modification
  time, so one copied with its old time kept (`rsync -a`) stays where it was.
  `scanned_at` moves with every reprobe, so it only bounds a modification
  time that lies in the future.
- **Backlog:** every title in file order.

They alternate while both have work. For a title someone just played, these
walks put at most the running fit and one backlog fit ahead of it, plus any
recent title above it. A steady flow of recent titles never holds the backlog
back. Titles that cannot start on this node, such as those of a library it
does not mount, are read past, up to 64 a turn; then the other walk gets the
lane and this one goes on from its place next time. A title refused only
because the node has no room keeps its place.

Three things can still come first:

- Title scans, which share the lane and run before fits.
- Fits an administrator moved to the front. They alternate with these walks.
- Interruptions. A fit yields to a media probe or a waiting viewer and has
  then spent its turn. What it decoded is kept, but it finishes on a later one.

Both walks reach the same titles; only the order differs. Store contract tests
cover it on both backends. It has not been observed on a real library.

## 2. The quick fit

Before its full fit, a title gets a quick one: the same scenes and the same
solver, from the pictures that decode alone. It publishes an ordinary
whole-title table under its own version, `dv-refit-quick-v1-mmr12`, and
digest. A session pins that table at its next boundary as it would any other,
and the full table replaces it when it lands.

The idea of fitting from a sample comes from AetherEngine's published
description. Its code is LGPL-3.0, and none of it is used here.
Unlike that design, nothing is fitted during a play.

### What is decoded

`segment_decode_render --refit-stats SOURCE INDEX --sparse`
(`tools/dv_processing/refit_sparse.h`) reads every packet and every RPU's
scene flag, so its scenes are exactly the full run's. It decodes:

- **Sampled pictures:** those that are random access points in both layers.
  Curves are fitted to these.
- **Validation intervals:** every other picture of one interval in *n*, where
  an interval runs from one random access point to the next. No curve is
  fitted to these. *n* is the title's length over 192 seconds, from 1 to 32,
  and 32 when the container states no length. A title that turns out longer
  than stated doubles *n* as it goes.

A decoder that skipped packets must not use a reference it never decoded, so
both decoders are drained and flushed before the next random access picture,
and before every IDR or broken-link picture. A title's own broken links are followed as the decoder follows them, so the
leading pictures it skips there are not counted. One that also tells the
decoder to drop pictures it still holds is refused, because which ones a full
decode loses depends on timing; that title waits for its full fit.

`controls/test_refit_sparse.py` checks the pass against the full decode on
short cuts of real titles:

- With every interval validated, each scene's sampled and validation
  statistics add up to the full run's: counts and integer sums exactly,
  floating sums to 1 part in 10⁹. One scene's fitted statistics equal those
  of full runs of its sampled pictures alone.
- With *n* from 2 to 5, so with packets left out, every line equals the same
  picture's line from that first run.
- Both hold again after one CRA picture in the cut is made a broken link, and
  the pass refuses the cut when that picture also drops the ones before it.

It passes on three titles with open GOPs (981 pictures), and on a cut of a
fourth, without the broken link (579), where an IDR picture directly follows a
CRA picture. The dense run's output is byte-identical to the helper's before
this change on three cuts.

### When it may serve curves

The full fit accepts a title when the curves remove at least 5% of the
identity curves' error on held-out samples from every picture. Sampled
pictures cannot answer that. They are coded better than the pictures between
them, and each scene's curves were fitted to them: one window's sample
estimated a 50% gain where the full decode found 11%. The quick rule
(`transcode/dv_refit_quick.rs`) therefore has two parts.

A scene serves its curves only when:

- they pass every guard the full fit applies (monotone luma, the chroma
  limits, quantisation);
- they pass the full fit's held-out rule on the sampled pictures together,
  and on each one alone;
- they pass it on the scene's validation pictures, when it has any.

The title serves curves only when:

- the gain on validation pictures is at least 5% at the lower end of a
  one-sided 95% interval. The spread is a jackknife over intervals, because
  pictures within one resemble each other;
- there are at least 40 validated intervals, and they weigh like at least 20
  equal ones, so a few bright scenes cannot decide it;
- no validated scene does worse than identity, and at most 2% fail the
  held-out rule;
- the RPU marks real scene cuts, as in the full fit.

Otherwise the quick table serves identity and records why. The title then
looks as it does today until its full fit. A pass the helper refuses is
recorded the same way, never as a content refusal: only the full fit's
refusal lets a disk conversion discard an enhancement layer. Disk conversion
and the M7 measurements ignore quick tables.

### Order and replacement

- Every quick fit that can start on a node comes before any full fit there.
  Each method has its own pair of walks (section 1). After three interrupted
  quick fits in a row, one full fit goes first: it resumes where it stopped,
  so a busy node still finishes some.
- A title's full fit waits while its quick one is queued and only sits out a
  delay after an interruption or a failed attempt. One an administrator sent
  to another node does not hold it back.
- Quick fits run only while a platform's F+ switch is on. A disk conversion
  alone asks for the full fit.
- A quick table never replaces a full one for the same source. The store
  refuses it in the publishing write, and the title stops asking for it.
- Replacing the quick table changes the digest, so a title's fragment index
  is built once more.
- An interrupted quick fit starts again, because it keeps no spool. It waits
  longer each time, up to ten minutes, and interruptions alone never fail it.
  After more than eight in a row the title's full fit no longer waits for it,
  since that one resumes where it stopped.
- When the full table lands, a quick fit still queued for the title is
  cancelled. One queued later is cancelled when the lane next reads it.

## 3. Measurements

Eight windows of real FEL titles, 1,344 to 2,196 pictures each, on an M5 Max
that was running other work. Error is ΔITP against the composed picture;
lower is better. "Random access only" fits as the quick fit does, without its
acceptance rule.

| Window | CPU s, full | CPU s, random access only | Identity | Random access only | Full F+ | Gain, random access only | Gain, full |
|---|---|---|---|---|---|---|---|
| A | 137.5 | 11.3 | 0.978 | 0.992 | 1.003 | 1.3% | 1.2% |
| B | 169.5 | 11.6 | 1.012 | 1.024 | 1.043 | 0.7% | 1.1% |
| C | 158.5 | 8.7 | 11.768 | 0.743 | 0.750 | 99.8% | 99.8% |
| D | 129.6 | 6.2 | 2.328 | 1.949 | 1.959 | 11.1% | 11.8% |
| E | 172.1 | 7.7 | 1.874 | 1.414 | 1.446 | 14.5% | 12.8% |
| F | 132.2 | 8.5 | 0.820 | 0.831 | 0.850 | 1.3% | 1.5% |
| G | 136.1 | 7.1 | 12.684 | 4.981 | 9.560 | 73.1% | 29.6% |
| H | 134.7 | 5.5 | 2.197 | 1.772 | 1.777 | 19.7% | 20.0% |

- The colour error matches the full fit's on seven windows. On G it is lower:
  the full fit's shape guards refused 16 of 20 scenes, against 5.
- A, B and F gain under 5%, and both fits make their ΔITP slightly worse. The
  5% rule leaves such titles on identity.
- With one validation interval in about 30, the pass took 6 to 12% of the full
  decode's CPU time.
- With every interval validated, the lower bounds were 1.1, 0.6, 99.7, 10.1,
  13.2, 1.0, 62.6 and 18.4% for A to H, so the rule sorts all eight as the
  full gains do. Of 528 validated pieces, one failed the held-out rule and
  none did worse than identity.

One whole title of 78,147 pictures (54 minutes), on the same busy M5 Max:

| | Quick | Full |
|---|---|---|
| Wall time | 12.2 min, 2 threads a layer | 38.6 min, 4 threads a layer |
| Scenes found | 889 | the same 889 |
| Scenes with curves | 879 | 880 |
| Error removed on every held-out sample | 39.8% | 39.9% |
| Verdict | serve curves | serve curves |

- The quick pass took 936 CPU seconds. It sampled 6,234 pictures and validated
  371 intervals, with *n* ending at 32.
- Its own estimate, from the validation pictures alone, was 40.6%.
- No scene's quick curves did worse than identity on the full run's held-out
  samples.
- The two wall times are not like for like. On a fleet host with two threads a
  layer, this title's full fit took 3 h 9 m, and two others of up to 137,605
  pictures took up to 3 h 38 m. The quick pass has not been timed there.

## 4. Not checked

- The quick pass has not run on Linux or been timed on a fleet host.
- Nothing was viewed on a physical screen. Every colour figure is a software
  render.
- Neither the order nor a quick-to-full replacement has been observed on a
  real library.
