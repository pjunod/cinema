# HEVC source evidence and dual-track Matroska seeks

Cinema §5.11, E-EFC7AF4022. This offline tool reads a local file and writes
JSON to stdout. Use absolute video stream indices and source presentation
seconds, including any nonzero origin. The caller must know which tracks belong
together. No stream pairing is inferred.

```sh
python3 tools/dv_processing/diagnostics/source_evidence/probe.py \
  crates/plurx-core/tests/fixtures/dv-synthetic/SYNTHETIC-cm4plus-p81.hevc --base 0
python3 tools/dv_processing/diagnostics/source_evidence/probe.py \
  two-track.mkv --base 0 --enhancement 1 --target 2001/1000
```

## Evidence rules

* Keep each selected stream's colour fields and side data separate from
  inference. A DOVI configuration record, even an incomplete one, suppresses
  the fallback. A codec tag alone proves no profile. No source is rewritten.
  Supply `--rebuilt-from-measured-hdr10` for a derived file. That caller
  declaration labels even a derived container record and prevents inference.
  This tool neither rebuilds metadata nor detects undisclosed reconstruction.
* With no record, ffprobe reads at most 16 selected packets for the sample
  and reports frames with raw RPU side data separately. A verified sample
  needs at least two distinct packet positions, exactly one decoded frame per
  position, raw and parsed Dolby Vision data on each, and unanimous supported
  RPU syntax and decoded base characteristics. Check level zero, 10-bit base
  and enhancement, 12-bit VDR, and fixed-point denominator 0–23. Reported
  stream and frame colour range, transfer and pixel format must agree.
  Decode reordering is allowed.
  Reject an error diagnostic even on exit zero, including CRC failure.
  Each ffprobe call has a 20-second deadline and a 4 MiB output cap.
  Discovery uses an 8 MiB probe size and a three-second analysis interval.
  These are separate from the packet sample and do not cap all input I/O.
* Profiles 5, 7 and 8 use the header distinctions in Cinema's pinned
  `vendor/dolby_vision/src/rpu/rpu_data_header.rs` with narrower picture checks.
  A sample verifies only the reported profile family in that interval.
  No BL compatibility ID, MEL/FEL, title-wide consistency or playback
  eligibility follows. Unsupported pictures and contradictory evidence remain
  unverified. AV1 and encrypted tracks are outside this diagnostic.
* For Matroska, start the packet index up to 30 seconds before the target.
  Use each track's rational time base to find its last keyframe at or before
  the target. Require increasing keyframe times and coverage on both tracks.
  The target must be inside each picture’s [PTS, PTS + duration) interval,
  including the last picture. Missing or nonpositive duration proves no coverage.
  At 8,192 packets plus a sentinel require a later key on each track as well.
  Resolve both packet positions by walking up to 65,536 EBML headers, skipping
  payloads by size. Seek the open reader to the earlier physical Cluster.
  Unknown Segment size is supported. Unknown Cluster sizes, missing keys,
  unavailable positions and insufficient coverage fail closed. Keep demuxer
  initialization when replaying from this offset.

## Audit and integration boundary

At `3777c76db`, `crates/plurx-core/src/scan/probe.rs` derives DV facts from
stream side data. Its bounded first-frame fallback covers transfer, luminance
and HDR10+. The separate `scan/dv_levels.rs` pass reports levels without
authorizing playback. `hdr10plus_gen.rs` generates picture-derived metadata
and `transcode/mod.rs` tracks its digest separately from preserved DV.

`crates/plurxd-base/src/mkv_sparse.rs` covers subtitle cues. The window reader in
`tools/dv_processing/segment_decode_render.c` discards other streams and
seeks the selected one. Its single-stream contract cannot consume a second
track by changing the seek time alone. The diagnostic leaves that reader,
the catalog and strict kept-encode checks unchanged.

The scanner now applies the packet-sample rules above natively
(`crates/plurx-core/src/scan/probe/dv_sample.rs`). When the first-frame read
of a record-less HEVC stream shows RPU side data, the scan reads the same
bounded sample through its prepared input and grafts a verified result as
`plurx_dv_packet_sample_v1`. Every reparse of the stored document derives
the profile and RPU presence from that graft. Compatibility ID and EL
presence stay unknown. The label's compatibility wording comes from the
measured base transfer. The portable leaf probe identity is `leaf-probe-v4`.

A scan is incremental on size and mtime, so titles catalogued before
`leaf-probe-v3` would keep their HDR10 or HLG verdict. The catalogue walk
`catalogue:dv-packet-sample` (`JobManager::backfill_dv_packet_sample`) gives
each of them the scanner's reads, once per pipeline digest. It reads at most
16 rows a tick. A promotion is stored with the frame's luminance, as a scan
would store it. A title whose enhancement layer is a separate video track
(`crates/plurx-core/src/scan/dv_layers.rs`) is promoted by the same walk, from
its stored stream records, with the graft `plurx_dv_layers_v1`. The graft is set beside the document's other grafts, and the
write is fenced to the row's source identity and probe publication. That
write is an ordinary probe publication, so the title pass picks the row up as
it would after a rescan. A row that holds the graft is never read again.

Unlike a scan, the walk stores nothing for a verified sample that earns no
promotion, such as a Profile 8 SDR base. Those rows are re-read only when the
pipeline digest changes.

The [two-track reader](../two_track_reader/README.md) consumes both tracks,
establishes their association and checks picture pairing after a seek. It is
offline too.
No hardware result is claimed.

## Reproduce

Run from the repository root on Unix. Media tests require FFmpeg with
libx265 and ffprobe exposing parsed DV frame metadata (tested with 9.1).

```sh
python3 -B -m unittest -v tests.operations.test_dv_source_evidence tools.dv_processing.diagnostics.source_evidence.test_media
```

Cinema's synthetic Profile 7 and 8 HEVC streams exercise absent records.
Their MP4 equivalents retain container metadata. The tests corrupt one CRC
and check that later good pictures cannot hide it. Independently encoded
generic HEVC tracks with 2 s and 1.5 s key intervals test Matroska access.
At 2 s, replay from the base cluster omits the other track's 1.5 s key.
Replay from the selected cluster exposes both. A second seek at 38 s exercises
nonzero preroll. These tracks establish packet access only. They carry no
actual enhancement residual.

## Authored FEL replay and catalog control

The additional control uses only the repository-authored
`tools/dv_quality/backends/combined/source.mkv` from `83e95f163`. Its
`source-definition.json` records the synthetic 64×64 Main10 base ramp,
nonzero enhancement checker and independent native hashes. The six authored
RPU tags in `rpu-tags/` identify the corresponding pictures. No outside
media is needed.

With FFmpeg 9.1, split the two coded layers without re-encoding. Repeat the
group once and mux EL first, BL with RPUs second, in separate clusters. Both
second-group keyframes start at 249 ms. At 333 ms, starting from the BL
cluster misses the EL reference. Starting at the selected EL cluster gives
six pairs in presentation order, including the pair at 332 ms. Compare all
12 decoded 10-bit YUV picture hashes with the native definitions. Independently
match each encoded RPU by PTS with its expected Annex B bytes. On each
decoded base picture, compare the decoder-attached RPU payload byte for byte
with the authored tag after removing its two-byte HEVC header. Check parsed
level 1 minimum, maximum and average PQ against that picture’s unique values,
including delayed pictures emitted during decoder drain. The test requires
a C11 compiler, pkg-config and the matching FFmpeg development libraries
(libavformat, libavcodec and libavutil). It covers real HEVC layer decoding
on synthetic content. It does not establish automatic track discovery,
composed pixel fidelity or behavior on commercial titles.

```sh
python3 -B -m unittest -v tools.dv_processing.diagnostics.source_evidence.test_fel_seek
cargo test --locked -p plurx-core --lib scan::probe::dv_sample
```

The scanner tests probe the four synthetic fixtures. Each raw HEVC file is
promoted from its own pictures. Each MP4 already declares its profile and is
never sampled. With an FFprobe that cannot parse the RPU header, the scan
fails closed and keeps its stream verdict.
