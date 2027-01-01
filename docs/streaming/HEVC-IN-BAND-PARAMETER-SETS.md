# HEVC in-band parameter sets — why UNABOMBER plays pink and green

**Status:** open — built on `fix/hevc-inband-retention`, stacked on the #535
re-land (PR #546); device qualification pending · **Written:** 2026-09-26 ·
**Builds on:** [HEVC-COLOR-CORRUPTION-RCA-AND-FIX.md](HEVC-COLOR-CORRUPTION-RCA-AND-FIX.md)

Companion to [STUTTER-4K.md](STUTTER-4K.md), whose parameter-set deletion this
narrows. Read §1 for the cause, §3 for the fix, §5 for what is still
unproven, and §6 for the live copy trace (2026-11-27).

## 1. Finding — the copy path deletes definitions the pictures need

Every copied HEVC stream is tagged `hvc1`/`dvh1`, and every copy deletes the
in-band VPS/SPS/PPS (NAL types 32–34) with `filter_units`, then deletes them
again in `fmp4::merge`. That is lossless only when the in-band sets repeat the
decoder configuration record (`hvcC`). A Blu-ray remux does; deleting its
repeats is what fixed the 4K boundary stutter.

A chunk-encoded streaming WEB-DL does not. `UNABOMBER (2026) [WEB-DL
2160p].mkv` (Dolby Vision Profile 8.1, 10.6 GB, 6006 s) redefines PPS 0 at shot
boundaries and repeats the current definition at every keyframe. A full-film
census of every keyframe's in-band parameter sets, taken before any filter:

| Measurement | Value |
|---|---|
| Keyframes carrying VPS/SPS/PPS | 1,170 of 1,170 |
| Distinct in-band configurations | 4 |
| Transitions between them | 301 |
| `hvcC` PPS chroma QP offsets (cb/cr) | −6 / −8 |
| In-band at 0 s, 600 s, 3000 s, 6000 s | −4/−5, −1/−2, −1/−2, 0/0 |

With the in-band sets deleted, every picture is decoded against the record's
stale PPS, and chroma is dequantized with the wrong offsets: pink and green
blotches over a picture whose samples were copied unchanged. The RCA on the
PR #535 branch proved the mechanism with matched decoded-frame hashes; this
document adds the whole-film shape, which is what rules out any single
replacement `hvcC`.

## 2. PR #535 — why "it didn't fix it"

Two independent reasons.

1. **Its code never reached `main`.** It merged at 00:13:40 UTC on 2026-09-26
   as `70264bf7`, and two seconds later Forgejo's push mirror to GitHub,
   finishing a sync of an older snapshot, wrote `main` back to `ea215603`
   through its `fetch = +refs/*:refs/*` refspec (the bare repository's reflog
   records it as `Gitea … update by push`). The same race had erased #225,
   #460 and #509. The refspec is removed and PR #546 re-lands #535 and #509.
2. **Even landed, it was containment.** For this title its own RCA states the
   expected outcome as "a clear refusal of unsafe copy". By default it also
   refused every HEVC copy without a full `trace_headers` proof, which a large
   4K film may not finish within the index budget.

## 3. Fix — keep the in-band sets when, and only when, they redefine the record

**The fact.** `transcode::hevc_census` records, per source revision, whether
any in-band parameter set disagrees with the `hvcC`. The daemon measures it
(`plurxd::hevc_census`) by copying seven single keyframes spread over the film
— about a second on a cold NAS-mounted 2160p film — and grafts the record onto
the file's stored probe JSON under `plurx_hevc_parameter_sets`, fenced to the
file's size and mtime. It runs the first time a file without a current record
is played as a copy (see "A first play does not wait" below); encodes, direct
plays and background index discovery do not measure, so the library is never
swept. A run in which any sample failed or overran can record a disagreement
it saw but never agreement; otherwise it records an `inconclusive` verdict
against the same revision and the copy keeps the historical behaviour.

**A first play does not wait.** Until 2026-12-30 the playback decision, the
VOD create and the rolling start each waited for the census, 1.7 s in one
Linux run of a full 4K film. Now a start whose file has no record, on a node
that holds no index for it, goes ahead without one:

- The decision answers that no index exists. The VOD create refuses as
  `vod_index_pending` before any index lookup or demand, because both name a
  recipe the census decides, and the rolling copy takes over.
- The rolling copy writes sets into bare keyframes from the first one, as for
  a `varying` title. For a title that proves `constant` these are repeats of
  its record.
- Once that session's first playlist is out, it measures the revision and then
  files the index demand with the measured recipe
  (`measure_after_first_publication`). The samples run one at a time as
  background work, because the viewer's copy is reading the same file. A
  session that never publishes, or a run that leaves no record, files no
  demand; the next start measures.
- A prepared FEL opening is compared byte for byte with the rolling copy, so
  its preparation measures first and writes sets by the same rule.
- A start that could open a local copy range does so only for a film with a
  record that does not say `varying`. A range ends where the configuration
  changes, so an unmeasured film's first play stays on the rolling copy.

A start still waits when nothing can take over from it: a VOD-only request,
live recovery switched off, a restored split layout. It also waits when this
node holds an index but the record is missing, to find that index again. An
index that exists only on another node, with the record lost, is missed for
one play.

**A shared copy does not play a varying title.** Since 2026-12-25 every shared
video copy is a bounded range, whose source tap ends the copy as
`hevc_configuration_unsupported` when the configuration changes inside it. The
viewer is told to convert the title. The retaining copy above serves this
server's own playback.

**An inconclusive run is recorded, not timed.** Until 2026-11-28 an
inconclusive run recorded nothing and an in-memory map suppressed the next
attempt for 600 s per node and per path, so every start after that window
paid the census again and a node restart forgot it. A run is inconclusive
only when a sample failed or the budget ran out: a complete run always
concludes, because every sample point is either observed or a failure. Each
failure is classed by what stopped it:

- **The revision.** The sample ran to an exit and its bytes gave no
  comparable keyframe: ffmpeg failed on them, its output was cut at the
  64 MiB ceiling, or the fragment cannot be compared. The run is recorded as
  `inconclusive` against the revision. `needs_census` (copy starts:
  playback, HLS create, Source) is false for that record, so a start waits on
  the census at most once per revision. `needs_conclusive_census` (index
  discovery, the cluster analysis claim) stays true
  until `INDEX_ATTEMPTS` (5) such index runs have ended inconclusive, in case
  a failure was the moment's after all (a read error ffmpeg reports as an
  exit). Each counts itself in the record (`index_attempts`), so the bound
  holds across nodes and across the local and cluster paths; past it, index
  work takes the historical recipe its copies use.
  Until 2026-12-21 this also caught every source with the 23-byte minimum
  `hvcC`: the samples were tagged `hvc1`, for which ffmpeg writes that record
  as an empty box, so no run could conclude. Samples are now tagged `hev1`,
  which keeps the source's record, and the sets a record does not configure
  are compared across the samples, in film order, instead of with the record.
  Until 2026-12-25 an index run could also spend its 128 MiB read ceiling on
  an ordinary film: each seek discarded a 4 MiB window that had been charged
  whole. Replaying the seven samples on five production films cost 128 to
  147 MiB that way; the two replayed again with the bounded read-ahead now
  used cost about 23 MiB each. Until 2026-12-28 that bounded only the server's
  half: ffmpeg's receive buffer was the kernel's to size, and on Linux a child
  too busy to read left 2.4 to 6.4 MB in it at each of about 28 seeks. Samples
  now also ask for a 256 KiB receive buffer (`-recv_buffer_size`), and the
  tests hold what a child that stops reading is charged to 2 MiB. The index
  request's identity advances with the reader, because a finished request
  blocks another of the same identity.
  An `inconclusive` record now names the reader that could not conclude
  (`reader`); one from an older reader reads as absent, so only those files
  are measured again. Verdicts carry no reader and stand, and the record's
  revision did not change, so nodes of both versions read each other's.
  During a rolling upgrade an older node may still replace a newer reader's
  `inconclusive` record with its own; that file is then measured once more.
- **What a varying source may index.** A retaining copy skips the decoder
  configuration proof, so the index pass checks the promise itself: if no
  fragment of a retaining copy carries a parameter set, the muxer dropped
  them and the index is refused. FFmpeg 9.1's `hvc1` muxer does that for an
  Annex B source and after a packet conversion (8.1.3 keeps them). A copy
  that promotes its record converts packets, so a minimum-record source found
  `varying` is refused before the pass (`retained_parameter_set_refusal`).
  VOD would refuse that index anyway: its clean starts promote different
  sets, which one immutable init cannot describe.
  The rolling copy has no such check.
- **The moment.** A sample never ran to an answer (it could not start,
  overran its bound, or read through a held read that was stopped: a
  revoked budget, a spent pause, a lost authority), or a start's run
  budget ran out. Nothing durable is written and no index attempt is
  charged: an outage must not spend the bound. Index work measures the
  revision again on a later turn, at most `INDEX_ATTEMPTS` times per process
  (`TRANSIENT_AT_INDEX`), then takes the historical recipe until a restart,
  so an input that stalls every run cannot hold the local pass. That bound
  is the local pass's: a cluster analysis claim returns such a run as
  failed, and its request's charged attempt limit bounds it, so a claim's
  `Ready` for another node's request always means a record answers it. A held read
  refused at the input's sealed ceiling, or failed by the storage (EIO, a
  short object), is the revision's: the same reads fail the same way. (The
  ceiling counts read-ahead, which follows contention up to the bound above,
  so a revision near it may spend it on one run and not another; that costs
  one of the bounded attempts, not a wrong verdict.) A start remembers the revision in its
  process (`TRANSIENT_AT_START`, keyed on file, size and mtime, with no
  expiry), so later starts there keep the stored decision instead of waiting
  on the census again; the next process's first start measures it. That is
  the path that measures again when analysis is paused (Activity's pause;
  analysis comes only from the durable cluster queue).

A conclusive run replaces the record for every copy path. The store never
lets an inconclusive record replace a verdict (`constant` or `varying`), or a
record with at least as many index attempts, for the same revision (two
nodes' runs are not serialised). A replaced file is a new revision and is
measured afresh. Nothing is recorded for a run cancelled with its start or
claim, one whose source changed under a held read, or a start whose source
is not there as the scanned revision: an absent mount says nothing about the
revision, and the copy it decides cannot read it either. Older builds read
an `inconclusive` record as absent and measure, as they did before.

`CENSUS_BUDGET` (6 s for the run) and `SAMPLE_WALL_TIME` (5 s per ffmpeg
child) came with the census in `47dd3a4ed`, sized from the measured cost of
about a second for seven cold 2160p samples. They are bounds on one unit of
work, of the same kind as every `process::bounded` child limit: they cap how
long a start waits and kill a child that overruns, and nothing happens later
because of them. Expiring one makes that run incomplete, which is recorded
like any other incomplete run. They do not schedule a retry or decide one;
the 600 s memo did, and it is gone. The run budget belongs to a start, so
index work, which nobody waits on and which samples serially at background
priority, no longer carries it: each of its samples keeps the per-child
bound and the claim's cancellation ends the run, so load on the host does
not turn into spent index attempts.

The record is not a source fact, so the held-source
probe comparison ignores it, and so does the shared-library file revision
(`FILE_REVISION_PROJECTION_SQL` projects only the probe's `chapters`, the
one part of it a receiver reads, so no measurement grafted into the probe
re-keys a shared file).

**Shared (Source) starts.** A receiver's copy of a shared title is cut on the
Source, which must not move the file revision the grant was witnessed against
and must not start children outside its owner. Both now hold: the Source
actor measures the census itself (`hevc_census::ensure_source_census`), under
its preparation authority and on a held fence of the file, before its growing
copy or cold index reads the probe, and recording it leaves the revision
standing. Before this, the Source read the stored probe as it stood, so the
first play of an uncensused title anywhere, if it was a shared one, copied it
with the in-band sets deleted: the copy's HEVC trace refused the change
(`hevc_configuration_unsupported`) and the title could not be copied from that
Source until a local play or an index pass measured it.

Taking the census out of the revision re-keys, once, every shared file that
already carries one (and any whose stored probe is not SQLite's canonical
text; scans store canonical serde text). While a cluster runs both builds,
old and new nodes compute different revisions for those files, so a Source
start of one may be refused until every node runs the new build; receivers
re-resolve it as any other revision change.

**The decision.** `CopyVideoOptions::from_probe` reads the record, beside the
`extradata_size` fact that already drives empty-`hvcC` promotion, so every
copy path and every node decides from the same replicated row:

| Source | Bitstream filter | `merge` | Index identity |
|---|---|---|---|
| In-band sets repeat the record, or none (Blu-ray remux, most encodes) | unchanged: deletes 32–34 | unchanged: deletes 32–34 | unchanged |
| In-band sets redefine the record (UNABOMBER) | keeps 32–34; DV layers handled exactly as before | keeps them | new (a recipe marker, on every branch) |

The `hvc1`/`dvh1` label is unchanged. Only the second row's files change at
all, so there is no library re-index, no protocol bump and no refusal.

**Composition with #535's proof.** #535 admits a VOD copy that deletes the
in-band sets only when a full original-header trace proves them constant, and
refuses rolling and progressive HEVC copy outright. A copy that keeps them
cannot decode against stale definitions, so this change narrows #535 to the
copies that actually delete something:

| Copy | Parameter sets | Admission |
|---|---|---|
| VOD, census says they vary | kept, and written into keyframes that lack them (below) | no proof needed |
| VOD, census says they repeat the record | deleted (today's bytes) | #535's proof, or the Developer override |
| Rolling (the fallback while a title is unproven) | always kept, and written into keyframes that lack them where they vary (below) | no proof, no override |
| Progressive `stream.mp4` | always kept | no proof, no override |
| Shared growing copy, census says they vary | kept | no proof; the copy refuses if a random access sample it serves carries no PPS ([packet proof](HEVC-PACKET-CONFIGURATION-PROOF.md) §3) |

So an unanalysed title plays with correct colour through the rolling
fallback instead of being refused, UNABOMBER plays through VOD once its
retaining index exists, and the Developer override now matters only for a
VOD copy that would delete unproven parameter sets.

**A kept set must also be there to find.** Keeping the sets is enough only
while every keyframe carries its own. A film can redefine its PPS and then
stop repeating it. Played through, that decodes; a seek to such a keyframe
decoded with the sample entry's PPS, or whichever came last. Measured on a
generated title (2026-12-22, FFmpeg 9.1, the retaining filter): every frame
matched the source played through, 0 of 96 after a seek into the bare part.

VOD and rolling copies therefore write the sets in force into those keyframes
(`fmp4/entry_sets.rs`). "In force" is the last definition of each VPS, SPS and
PPS id in decode order, starting from the sample entry's. A set is written only
if some definition of it differs from the sample entry's, or if it is read
against a set that does: a decoder that meets a new VPS drops the SPS and PPS
it held. It is written only where the keyframe does not define it itself, and
only into the first sample of a fragment, where a segment can start. A film
whose sets never change, or whose keyframes all carry them, keeps its bytes.

- **VOD.** The index pass reads the whole film, so it records which sets are
  in force from which row (`PromotionInputs::entry_sets`), including the
  sample entry's for bare keyframes before the first change: a decoder that
  seeks back there still holds a later definition. Every generation writes
  from that record by row, so it does not matter where one starts. The rows
  keep the sizes the pipe emits, which is what a landing is matched against;
  the sets go in after the match. The recipe marker `plurx-hevc-entry-sets`
  re-keys retaining copies only, so those indexes are built once more and no
  others are. Planned sizes (`est_bytes`) do not count the sets, some tens of
  bytes for each keyframe; the margin the memory bounds add covers them.
  During the scan, changes refer to shared definitions. The 32 MiB history
  budget counts each distinct definition once and the references at each
  change. If it runs out, the indexer returns Unsupported before recording
  another change.
- **Rolling.** The copy follows the sets as it reads (`HevcActiveSets`). With a
  `varying` census, or none yet, it writes them from the first keyframe. With
  a `constant` or `inconclusive` one it does so once the stream has shown a
  change, because a title that never repeats its sets usually never changes
  them. If an `inconclusive` title does change, bare keyframes before the first
  change have already been served without sets, so a seek back to one after
  playing past the change decodes with the later PPS until the index exists.
  A Linux start plans from a probe it takes of the source itself, which has no
  census in it, so it reads the record from the stored probe. Until 2026-12-30
  it did not, and copied a `varying` title as an unmeasured one.
- **Not covered: a rolling start past the last change.** Such a copy never
  reads the definition in force, and the sample entry's may be stale. Only
  reading the film from its start would tell, which is what the index pass
  does. The copy writes nothing it has not read, so until it meets a set in
  band it serves those keyframes as before, with the wrong PPS. The title
  plays correctly from any point once its index exists.
- **A local viewer's growing copy** replaces the rolling copy only for a film
  its census does not call `varying`: its source tap ends it at a changed SPS
  or VPS, or a second PPS id, where the rolling copy plays on. For the rest it
  writes sets as the rolling copy does, with the same gap past the last change,
  so a PPS change the census missed plays. A change of the other kinds that the
  census missed still ends it, as does a bare keyframe in a film whose record
  configures no sets. Its rows keep the sizes the pipe emits. Once it has met a keyframe without its PPS, or has
  written a set, it offers its rows to Analysis no more: an index built from
  them would not know which sets to write.
- **The shared growing copy** still refuses a keyframe without its PPS. Its
  ranges start anywhere, before an index exists, and must be byte-identical
  wherever they start; a range that had read the change and one that had not
  would disagree about the same keyframe. An index sealed from its rows has no
  bare keyframe to record.

**VOD stays available.** The index compares each clean fragment's promotion
inputs to decide whether one init can describe the film. A type the record
already configures is never promoted, so `PromotionInputs::from_fragment` no
longer counts it; retained redefinitions therefore do not make the film look
non-presentable, and each VOD segment carries its own definitions because the
source repeats them at every keyframe.

## 4. Evidence

| Check | Result |
|---|---|
| Software decode of the 84 s cut, frame 104 | source `670dfeb9…`; kept (DV and HDR10) `670dfeb9…`; deleted (DV and HDR10) `d7776804…` |
| Regression: a real two-pass x265 encode with PPS 0 redefined, through the production argv and segmenter | kept copy decodes frame-for-frame to the source; historical copy does not |
| Regression: the same film indexed with retention | `parameter_sets_constant = true`, no promotion inputs |
| Store contract | the graft is fenced to size/mtime and keeps the rest of the probe, on every backend |

Regressions: `crates/plurxd/src/hevc_census.rs::a_redefined_pps_is_measured_retained_and_decodes_to_the_source_pixels`,
`::a_retained_film_still_indexes_as_vod_presentable`,
`::an_unreadable_file_records_nothing_and_is_not_retried_at_once`,
`crates/plurxd-media-core/src/transcode/tests/source_actor.rs::source_first_copy_of_an_uncensused_varying_hevc_title_is_measured_then_played`,
`crates/plurx-core/src/store/sharing_catalogue_details.rs::recording_the_hevc_census_keeps_the_shared_file_revision`.

## 5. Open — what is not yet proven

- **Apple and browser decoders honouring in-band redefinitions under
  `hvc1`/`dvh1`.** ISO/IEC 14496-15 says `hvc1` carries parameter sets only in
  the sample entry; FFmpeg's decoder applies in-band ones regardless. Chrome,
  Safari, tvOS and iOS need a physical check on UNABOMBER after deploy; the
  84 s cut from §4, served as four A/B variants, is the quickest check. If
  AVFoundation ignores them, the conformant follow-up is to carry all four
  PPS variants in `hvcC` under distinct IDs and renumber each slice header's
  `slice_pic_parameter_set_id`.
- **Chrome boundary stutter on retained titles.** STUTTER-4K attributed a
  per-boundary stutter to in-band parameter sets. Retained titles accept that
  risk in exchange for correct colour; unaffected titles keep today's bytes.
- **Coverage of the census.** Seven keyframes catch a film that redefines its
  parameter sets throughout. A film that redefines them only in a short
  stretch between samples is still copied the historical way.

## 6. The live copy trace — Avatar and 3 Body Problem (2026-11-27)

Superseded for the index pass on Unix by
[the packet proof](HEVC-PACKET-CONFIGURATION-PROOF.md), which reads the
source's packets instead of this log. The live copy keeps this reader until
that note's §7 lands.

The pre-filter trace that proves a copy's parameter sets (`hevc_configuration::Trace`)
refused two shared titles that copy safely. Fixed by #1996.

### 6.1 Finding — three faults, one message

On 2026-11-27 two shared titles stopped at once with "The sharing host could
not confirm playback preparation", while an H.264 title played. The copy owner
(FFmpeg 8.1) refused both with `hevc_configuration_unsupported`:

- **Avatar: Fire and Ash** (DV Profile 7, converted to 8.1) —
  `HEVC parameter sets change; immutable copy is unsafe`. Its full-source
  index says the sets never change, and they do not. The live copy transcodes
  TrueHD, and FFmpeg writes that output's header dump once the encoder opens,
  in pieces, from another thread. A `trace_headers` line printed between two
  pieces loses its `[trace_headers @ …]` prefix and is glued onto the piece
  (`    title           : 2742        scaling_list_delta_coeff[2][0][54] …`).
  The parser ignored prefix-less lines, so the next repetition of the SPS
  lacked a field and read as a change. Reproduced on the owner node in two of
  three runs; the index pass (`-an`) never hits it.
- **3 Body Problem S01E01** (WEB-DL, 23-byte `hvcC`) — `source extradata
  lacks a complete decoder configuration`. Its copy promotes its parameter
  sets (`hevc_mp4toannexb,extract_extradata` writes the decoder record from
  the first packet), but the trace demanded them in extradata before the
  first packet. The same run also lost a `Slice Segment Header` line to the
  dump.
- **The viewer's server** stored the Source's typed 422 and woke its waiter,
  then began the retirement that cancels the start; the waiter read the
  cancellation first and answered `sharing_start_unresolved` instead of the
  refusal the player turns into "Convert it to play".

### 6.2 Fix

- `hevc_configuration::Trace` reads a prefix-less line that ends in a trace
  field by CBS's own layout (`%-10d  %s%*s = %d`: the position fills the
  twelve columns before the name), and only when it is later in its unit than
  the field before it. A unit whose header line was lost is rebuilt from its
  `nal_unit_type`; a glued `Packet:` line is read by its exact form. Anything
  else trace-like fails the inspection (`trace line lost its prefix`, `trace
  unit header lost`), never the source's configuration; so does a change
  that a recovered field accounts for, since text the file controls (a
  title in the dump) can take a field's form.
- `Trace::for_copy(promotes)`: a promoting copy takes its sets from the first
  packet, before its first slice; later changes are still refused. Observed
  copies and index passes pass their recipe's promotion.
- `ReceiverStartActor::wait_ready` reads a stored result before a stop.

### 6.3 Open

- Index proofs written before this fix kept their refusals: on the Source
  node, 35 `extradata lacks …` and 83 `parameter sets change`. A node now
  records the reader generation on its refusals (`Proof::parser`,
  `hevc_configuration::PARSER = 2`). An older refusal requires a fresh
  analysis. Verified VOD falls back to the local index when a portable copy
  index contains an unstamped refusal. Until the local proof is ready, VOD
  answers `hevc_configuration_unverified`. Existing permits remain valid,
  and portable index bytes and identity retain their existing encoding.
- Replay Avatar and 3 Body Problem S01E01 on the M4 Air after deploy.
