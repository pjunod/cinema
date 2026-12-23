# HEVC copy admission from packets, not FFmpeg's log

Status: **building** (effort E-1DB29C8723). The index pass's full-source
proof reads the source's packets (`hevc_configuration::Scan`), and so does
the live copy's range reader and the M7 clip check (§7), on every platform:
the Windows index pass writes its tap over a named pipe (§6), and
`hevc_configuration::Trace` is deleted. The design was reviewed by Fable on
2026-12-17; its corrections are folded in.

## 1. Why the trace has to go

An immutable HEVC copy writes one decoder configuration (`hvcC`). Most
recipes also delete the in-band VPS/SPS/PPS
(`filter_units=remove_types=32-34`). That is safe only if the source never
changes those sets and every slice refers to the one set plurx ships. The
proof was FFmpeg's `trace_headers` filter, printed at `-loglevel info` and
parsed back from stderr.

stderr is one stream shared by every thread of the child. Another output's
muxer writes its header dump in pieces from its own thread: the TrueHD
transcode in a live copy, or the subtitle ride-along's `tee` in the index
pass. A trace line printed between two pieces loses its
`[trace_headers @ …]` prefix and is glued onto the piece. Generation 2 of the
reader (#1996, Avatar) and the interim #2626 (Gran Turismo) each recover one
gluing pattern. No FFmpeg option gives the trace its own stream, so the next
pattern would need another generation. The cause is the transport: a safety
proof is being scraped from a log.

## 2. Decision: read the source's packets in Rust, before the filters

The proof describes **the source's** configuration, which every identity of
the file shares. It has to see the packets before the copy's bitstream
filters:

- After `filter_units=remove_types=32-34` (every non-retaining recipe), a
  mid-stream SPS change has already been deleted. A post-filter reader would
  admit exactly the file the proof exists to refuse.
- A promoting recipe (`hevc_mp4toannexb,extract_extradata`) rebuilds `hvcC`
  from the first packet. The post-filter record no longer says whether the
  source's extradata was complete.
- Dolby Vision recipes strip or rewrite units 62/63.

The trace was already first in the chain for these reasons. The new reader
keeps its vantage point and changes only the transport.

### The tap

On Unix the index child gets one more output after every other one
(`transcode::hevc_source_tap_args`):

```
-map 0:v:0 -c:v copy -bsf:v hevc_mp4toannexb -tag:v hev1 -an -sn -dn
-map_chapters -1
-frag_duration 2000000
-movflags frag_keyframe+empty_moov+default_base_moof+delay_moov -f mp4 pipe:<3 + identities>
```

It is a byte channel with packet framing. It is read by
`fmp4::BoundedFragmentReader`, so plurx adds no container parser.

- **Its one filter only adds.** `hevc_mp4toannexb` writes the record's sets
  in band before each keyframe and never deletes a unit; Annex B sources pass
  through. It is there for one case the review of noirr/plurx#2645 found: an
  MP4 whose video track switches sample description mid-stream (two `stsd`
  entries). FFmpeg delivers the second `hvcC` as new-extradata side data,
  which the MOV muxer drops, so without the filter the tap carries only the
  first record and every slice still names PPS 0, and the file would be
  admitted. The filter writes the new record's sets in band, and the scan
  refuses the switch as a parameter-set change. The trace refused it too (its
  `Side data:` section was unrecognized), so the filter keeps that refusal.
  The record-completeness check runs on the record before any in-band set is
  read, so the sets the filter inserts cannot stand in for a missing record.

- **Record.** For a source whose extradata is already an `hvcC` (Matroska,
  MP4), the tap's `hvcC` is that extradata verbatim; a 23-byte record stays 23
  bytes. For Annex B extradata (MPEG-TS, raw), the muxer rebuilds the record
  from the same NAL bytes. FFmpeg 7.1 and later leave `nuh_layer_id > 0` sets
  out of a rebuilt record, so for those sources the multilayer rule rests on
  in-band units.
- **Samples.** Each sample is one demuxed source packet, in decode order.
- **`hev1`.** This tag turns off the MOV muxer's parameter-set filter, which
  applies only to `hvc1`, so Annex B packets keep their in-band sets too.
- **Flags.** The fragmentation flags are the identity block's (`delay_moov`
  included); the tap leaves out its timeline flags, which only move
  timestamps the scan does not read.
  `frag_duration` bounds a fragment when a source has a single keyframe. The
  tap's reader refuses anything larger than 128 MiB.

This was checked on FFmpeg 9.1 with four captures, now committed as
fixtures under `crates/plurx-core/tests/fixtures/hevc-configuration/`:

- an x265 stream with repeated headers keeps every in-band VPS/SPS/PPS
  byte-identical to its `hvcC`;
- the same stream concatenated with a different resolution shows the second
  SPS as new bytes;
- an MPEG-TS source keeps its sets in band under a rebuilt record;
- an MP4 with two sample descriptions (64×64 then 96×64) shows the second
  record's SPS in band before the first keyframe after the switch.

**Single-read rule kept.** The tap is one more output of the child that
already demuxes the file once (see the header of `subtitle_ride_along.rs`).
It is appended outside `copy_index_pipe_args*` and outside
`shared_index_argv`, which the ride-along self-test runs without inherited
fds. Its fd follows the identity pipes. It is drained concurrently with the
other outputs, so a stalled tap cannot deadlock the child. Once the scan
refuses, the rest is drained unparsed.

**No `tee`, no `onfail`.** The proof is mandatory, unlike the ride-along. A
tap that dies gives no proof, and the pass fails as transient (§3).

**Cost.** The video bytes cross one more pipe. Per sample, the Rust work is
the NAL length prefixes, the 2-byte NAL headers, and a few bytes of each slice
header. Parameter sets are compared byte for byte, and they are rare. Against
that, `trace_headers` at `info` printed every slice field, and that log is
gone. The pass stays bound by reading the source.

## 3. The rules

`Scan` reads the tap's `hvcC` and then one sample at a time:

| Check | Refusal (unchanged text) | Kind |
|---|---|---|
| A VPS, SPS or PPS differs from the first one of its kind (extradata or in band) | `HEVC parameter sets change; immutable copy is unsafe` | configuration |
| `nuh_layer_id ≠ 0` on a parameter set or slice | `multilayer HEVC configuration is not qualified for copy` | configuration |
| A slice's `slice_pic_parameter_set_id` is not the proved PPS, or the PPS→SPS→VPS chain does not hold | `slice references an unproved decoder configuration` | configuration |
| A non-promoting copy's `hvcC` lacks a VPS, SPS or PPS at the first packet | `source extradata lacks a complete decoder configuration` | configuration |
| A packet has no slice; a NAL overruns its sample; a header or id fails to parse or is out of range; a reserved picture type (10–15, 22–31) appears; a bound is exceeded | specific text | inspection |

**A live copy that keeps its sets** (`CopyVideoOptions::retains_hevc_parameter_sets`,
the recipe a `varying` census selects) reads the same tap under one looser
rule, `Scan::for_range_copy`. Its PPS may be redefined under the same id and
SPS, before the first slice of a packet, because every definition ships with
the pictures that use it. Everything else in the table still refuses, a
changed VPS or SPS included: they describe the stream the init promised.
Such a copy must also serve a PPS in every random access sample, or a seek to
one without it would decode with whichever definition came last. The tap
cannot show this, because its filter writes the record's sets into each
keyframe, so the copy asks the samples it is about to serve
(`fmp4::hevc_entries_carry_pps`) and refuses as
`hevc_configuration_unsupported`. VOD and rolling copies ask the same
([in-band sets](HEVC-IN-BAND-PARAMETER-SETS.md) §3). The
range's digest then covers the VPS, the SPS and the PPS's ids under its own
domain, `plurx.hevc-configuration.retained.v1`, so ranges agree wherever they
start and never pass for a range of constant sets. An index sealed from such
rows records the refusal the index pass would (`Proof::of_changing_sets`). A
retaining copy asks for no permit, and no other copy may take one from it.
Before 2026-12-21 the live copy applied the table unchanged and refused the
film A Family Affair for every client, though its recipe kept every set.

**Comparison.** "Differs" compares the NAL unit's bytes with trailing zero
bytes removed. This is stricter than the trace's field-by-field comparison,
with one exception. The trace refused a set that CBS could not decode to its
`rbsp_stop_one_bit`. `Scan` admits a malformed set that is constant. The proof
is about constancy, and the decoder still sees that set.

**Ids.** Ids are read from the RBSP, with emulation-prevention bytes removed,
and bounded (VPS and SPS below 16, PPS below 64):

- VPS: `vps_video_parameter_set_id`.
- SPS: `sps_video_parameter_set_id`, and `sps_seq_parameter_set_id` after
  `profile_tier_level`.
- PPS: its own id and its SPS id.
- Slice header: `first_slice_segment_in_pic_flag`,
  `no_output_of_prior_pics_flag` (IRAP 16–23), then
  `slice_pic_parameter_set_id`, which comes before anything that needs PPS
  state.

AUD, SEI, 62/63 and the non-picture reserved types are not inspected, as the
trace at `info` did not inspect them. A promoting copy takes its sets from
in-band units before the first slice, as `Trace::for_copy(true)` did.

**What a verdict means in the index pass.** A proof (permit or refusal) is
stored only when four things hold:

- the tap reached end of stream with a complete init and no partial unit;
- the child exited 0;
- the index was built;
- the damaged-read scan read stderr to its end and found nothing.

A stored refusal becomes `hevc_configuration_unsupported`. A short,
unreadable or malformed tap is not evidence about the source either way. It
fails the pass as transient (`finish_header_scans`), so it can never become a
stored refusal. After a parse error the reader drains the rest of the tap
unread rather than closing it, so FFmpeg exits normally and the reason
reaches that path; a dropped pipe would have made FFmpeg exit on EPIPE, a
terminal exit status that loses the reason. The trace's damaged-read class of permanent refusals ("trace
line lost its prefix") ends here: nothing another thread writes can reach the
verdict.

## 4. What stderr is still read for

On Unix, stderr is read only for the damaged-read scan
(`hevc_configuration::SourceFaults`): `corrupt input packet`,
`Packet corrupt`, and demux errors. It is a substring search over every byte,
so gluing cannot hide a marker, and a hit can only fail the index, never admit
anything. The HEVC index keeps `-loglevel info` so this scan sees what it saw
before. Its `Error applying bitstream filters` marker still catches a copy
filter that drops a packet. A malformed packet that `trace_headers` used to
drop is now refused by `Scan` itself.

## 5. `REVISION` 1 → 2

`hevc_configuration::REVISION` is part of every HEVC index identity:
`{plurx-hevc-proof:N}` in `pipeline_digest_for_transform`, and
`--plurx-hevc-proof=N` in the local recipe. The Unix index argv also loses
`trace_headers`, which changes the identity by itself; carrying old indexes
forward would need a legacy-argv shim. The bump keeps one revision to one
evidence regime.

Revision-1 permits were sound, because that reader could only refuse
wrongly, never permit. They are retired with the identity, not because they
are suspect. Until a title is indexed again:

- VOD answers `hevc_configuration_unverified` and queues preparation
  (`vod/serve/create.rs`);
- the title plays on the rolling path (`live_recovery.rs`).

There is no background sweep. Each HEVC title is read once more when it is
next prepared, with an index job charged the whole thread budget.

`PARSER` becomes 3 and keeps its meaning: the reader generation stamped on a
node-local refusal. An older refusal is analysed again. If #2626 lands first,
this change takes the next number.

## 6. Windows, and the end of the trace

Until the transport below, the Windows index pass kept `Trace`: its child
could not inherit an extra pipe, wrote one output and had no subtitle
ride-along, so no other muxer wrote into the log the trace read. Fable's
ruling on 2026-12-17 kept it there as a declared stage, because a named-pipe
transport would have put Windows code that had never run on the proof path.
The follow-up was one extra-output transport in `producer_spawn`, Unix fds
and named pipes on Windows, landed before `Trace` was deleted.

Every build now writes the tap, and `transcode::HevcProofReader` is gone
with `Trace`. The canonical index recipe did not include the trace filter
appended at launch. Windows trace proofs and Unix packet proofs both carried
revision 2, and a portable proof carries no reader or platform provenance.
`REVISION` moves to 3 on every platform. Old local indexes and portable
proofs leave the current recipe, so each HEVC title is prepared again on
demand as in §5. There is no background sweep.

### The extra-output transport

`producer_spawn::ExtraOutput` is that transport (Fable, 2026-12-19). The
index pass gets the tap's URL, a `Descriptors` registration and an async
reader from it on both platforms, and appends the tap's argv at the spawn
(`fragindex::with_source_tap`), when the URL exists.

- **Unix:** a pipe whose write end the child inherits at the fd after the
  siblings' (`pipe:N`), as before.
- **Windows:** a named pipe, `\\.\pipe\plurx-output-<pid>-<uuid>`. It
  accepts one client, local only, that its owner may open (an owner-only
  DACL: the daemon's account, or Administrators when it runs elevated), and
  FFmpeg opens it as its output file
  (`-y` skips the overwrite prompt, which would read the closed stdin, and
  the existence check, which would open the pipe). `ConnectNamedPipe` is
  issued before the spawn, so a child that writes and exits at once loses
  nothing. The reader accepts the connection only from the spawned child
  (`GetNamedPipeClientProcessId`). If the child exits without opening it,
  seen through a duplicate of the child's own process handle, the read fails
  as a transient tap failure instead of hanging.
- **Launch policy:** nothing but the child may open the pipe: any open, even
  a stat, takes its one instance. The manifest lists the child's pipes
  (`DescriptorManifest::with_pipe_outputs`). The policy judges a pipe
  argument (`source_lifetime::named_pipe_path`, anywhere in a `:`-separated
  value that is not a URL) by that list alone, before any path check.

Loopback TCP was rejected (no client identity), as were CRT descriptor
inheritance (`lpReserved2`, which `Command` cannot set) and a temporary file
(a second copy of the video).

No fleet host or pull-request job runs Windows, and the mirror's
pre-receive guard admits only the three reviewed GitHub workflows. The
transport's tests run in the release workflow instead:
`github-release.yml`'s `windows_tests_build` cross-builds `plurxd-media`'s
library tests and `windows_tests` runs the `producer_spawn::` tests on
windows-2022, in every dry run and release, as evidence and not a gate. A
dry run can be dispatched on a branch, so each change's evidence is a dry run
of its own commit. The transport landed first with the reader unchanged. The
second pull request added `plurxd-media-core` and its fragindex HEVC tests to
that list, with pinned FFmpeg and FFprobe on the runner, and switched Windows to the
tap. That needed main to build for Windows again: `plurxd-media-core` had not
since 2026-12-08.

Other readers of `trace_headers`:

| Reader | Where | Retired by |
|---|---|---|
| Live-copy range inspection | `copyrange/observed.rs`, `transcode::copy_pipe_args_with_index_measurement*` | §7 (retired) |
| M7 authored-clip check | `source_probe/m7_candidate/production.rs`; fixture in `process/source_lifetime/policy.rs` | §7 (retired; its single-output `trace_headers` child stays for the SPS/VUI field checks and the library closure, read as text, not by `Trace`) |
| Windows index pass | `HevcProofReader::Trace` | the transport above (retired) |
| Developer advice | `ffmpeg::hevc_header_trace_available` | with the last of these (retired; the settings field is no longer reported) |

The AVC qualification trace (`transcode/avc_qualification.rs`) is a separate
reader. It is not part of this work.

## 7. Second pull request: the live copy

The live copy's range children emit one `PacketInspection` per source
packet, matched to the canonical output's samples by sequence. Avatar's
refusal came from this path, through the header dump of its TrueHD
transcode. The range child now writes the same tap as one more output
(`transcode::copy_pipe_args_with_index_packet_clock_and_source_tap`):

- **Its own pipe.** Descriptor 8 (`copyrange::SOURCE_TAP_URL`), after the
  canonical (6) and clock (7) outputs, only for an HEVC source. The child is
  spawned with the pipe exactly when its argv names it, and its readers end
  when every pipe it was spawned with has.
- **One packet per fragment.** The tap's `movflags` take `frag_every_frame`
  (`hevc_range_source_tap_args`). An inspection reaches the copy as its packet
  does, and the copy holds at most one unframed packet of the tap, counted in
  its memory charge and bounded by the node's ceiling
  (`copy_range_input_limit`). The index pass keeps its keyframe fragments. A
  fragment per packet writes no `mfra`, so a tap cut at a fragment boundary
  is caught by count instead: every canonical sample needs its inspection.
- **One for one.** The tap is the source's packets before the recipe's
  filters. Those drop only a packet with no slice left, which the scan
  refuses. A seeked child's outputs share their start decisions, which are
  made per stream before the filters. FFmpeg 8.1.3 and 9.1 both give 100
  tap, canonical and clock packets from a 2.3 s seek of the test source.
- **`hevc_configuration::RangeTap`** reads the tap: `Scan` with per-packet
  emission (`Scan::inspect_packet`) and a range close (`Scan::finish_range`).
  A refusal of the source's configuration ends the copy as
  `hevc_configuration_unsupported`; any other refusal, a malformed or short
  tap, or a damaged or dropped video packet ends it as
  `copy_hevc_inspection_failed`. stderr stays at `info` for that alone, and
  `SourceFaults::for_live_copy` reads only the demuxer and bitstream-filter
  markers there: the copy decodes audio to transcode it, and a decoder's
  strerror for one bad audio frame is no fault of the video. Pairing is
  by order, so a packet the tap's filter dropped and the canonical output
  kept would shift every later inspection. FFmpeg reports that drop as
  `Error applying bitstream filters`, which ends the copy, and the count
  check at the range's end catches it too. stderr and the tap are separate pipes,
  so a damaged read's warning can arrive after the refusal it explains. Neither
  code is stored: playback falls back to the rolling engine, and an Analysis
  fill discards only its attempt. The Avatar refusal needs no invalidation.
- **The digest moves to `plurx.hevc-configuration.v2`,** over the raw VPS,
  SPS and PPS bytes the scan compares. Row inspections meet only within one
  process (`CopyObservationSet` and the range manifests are never read back),
  so `v1` and `v2` digests never meet. `REVISION` stays 2: trace-era permits
  were sound, and the index identity need not change.
- **The head census** writes no tap. Its one packet is inspected by the range
  that follows, and an unlimited tap would read the whole file.

Fable reviewed this on 2026-12-18 and split M7 out into a third pull
request. M7 runs its own single-output child, so no other muxer writes into
its log, and the Windows index pass kept `Trace` alive either way.

### M7, the third pull request

`clip_configuration` runs `Scan` over each clip's own fragmented MP4: its
`hvcC` and every sample, one slice per frame. Dolby Vision's RPU units are
skipped, as for any source. The single-output `trace_headers` child stays
only for what FFmpeg alone reports: the loaded-library closure, and the
coded SPS/PPS fields of a candidate (`validate_hevc_trace`). That is a
text read, not `Trace`.

The digest is stored in M7's durable trial journal, and a new daemon resumes
an old trial: the frozen protocol does not cover code. Fable's ruling of
2026-12-18 needs no migration. A stored digest met a fresh one in one place:
the authored clip's check against its encode. That check now scans the encode's
bytes, which the journal also keeps, so both digests are fresh. The stored
value stays an opaque part of the recorded proofs. Bumping
`JOURNAL_REVISION` would instead have left every trial in progress a durable
`Inconclusive`.

`Trace` is deleted (§6).

## 8. Tests

- `hevc_configuration::scan::tests` covers the three real captures (admitted,
  changed SPS refused, Annex B source admitted) and edits of them:
  - an incomplete record, refused for a plain copy and admitted for a
    promoting one;
  - a promoting copy whose first packet lost its sets;
  - trailing zero bytes;
  - a layer-1 slice;
  - a slice on an undefined PPS;
  - a truncated NAL, a packet with no slice, and a reserved picture type;
  - emulation-prevention bytes.
- `transcode::index_pipe_tests` runs the real index argv plus the tap through
  FFmpeg on a corrected-DTS-head file. The proof comes from the tap bytes, and
  nothing reads stderr except the fault scan. It also checks that no index
  block carries `trace_headers`.
- `hevc_configuration::range_tap::tests` reads a tap in every chunking, ends
  a changed SPS as a configuration refusal, and takes a short or oversize tap
  as no evidence. `scan::tests` checks per-packet emission and that a head
  range, an Annex B source and a promoting copy share one digest.
- `index_pipe_tests::a_live_copy_transcoding_truehd_inspects_its_hevc_from_the_tap`
  runs the real range argv of an HEVC + TrueHD source, the audio
  transcoded, from the start and after a seek: tap, canonical and clock
  packets agree one for one under one digest, and no output traces.
- `copyrange::observed` tests end a refused tap, a damaged read and a garbage
  tap with their codes, and count the tap in the copy's hold.
- `fragindex::tests` checks:
  - the end-to-end PPS-change fixture is refused through the tap;
  - a short tap fails the pass as transient and stores no refusal;
  - incomplete stderr publishes no proof.
