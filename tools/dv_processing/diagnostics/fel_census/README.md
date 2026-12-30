# Offline FEL pairing census

Run from the repository root with Python 3.11 or later.

```sh
python3 -B tools/dv_processing/diagnostics/fel_census/report.py export.json \
  --fresh-after 2026-12-11T00:00:00-05:00
python3 -B -m unittest discover -s tools/dv_processing/diagnostics/fel_census -v
```

The reporter opens one JSON file for reading and writes JSON to stdout. It needs no server connection, media files, decoder or database. Choose the freshness cutoff for the comparison you are making. All input timestamps use ISO 8601 with a UTC offset. A stale snapshot is usable as a dated observation.

## Export version 1

Use an offline, coherent catalogue and F+ snapshot from an authorized export. Replace file and item IDs with stable opaque aliases before sharing. Preserve the join between the two tables and keep the private alias mapping with the data owner. Omit titles, paths, host names and media. The reporter emits aliases and a whitelist of producer fields. Keep raw database reasons and identity metadata in the local export.

| Object | Fields |
| --- | --- |
| Root | `version: 1`, `captured_at`, `scope` (an alias for the population definition), `catalog_complete` (boolean), `files` (array), `refit` (object or null when unavailable) |
| File | `file_id`, `title_id` (catalogue item alias or null when unavailable), `profile` (0 for confirmed non-DV, null when unknown), `el_present` (boolean or null), `el_kind` (`fel`, `mel`, or null if unsettled), `refit_source` (source identity object or null) |
| Source identity | `source_size`, `source_mtime`, `video_index`, `probe_revision` (integers from the current selected video and complete title scan) |
| Refit | `complete` (whether all in-scope active rows were exported), `target` (object), `rows` (array) |
| Target | `helper_identity` (64 lowercase hex), `fit_version`, `producer_sha256` (digest of the exact release manifest identifying both daemon and helper), `missing_el_typed` (boolean), `missing_el_evidence_sha256` (digest of the build/control receipt, or null when false) |
| Refit row | `file_id`, the four source identity fields, `helper_identity`, `fit_version`, `producer_sha256` (or null if the attempt is unattributed), `created_at`, `superseded_at` (null for active), `verdict`, `reason` (from the store), `frames`, optional `timing_evidence` |

Relate the export to existing Cinema data as follows.

1. Enumerate every in-scope video file from `files` and use `files.item_id` for the title rollup. Preserve alternate copies as separate files. Record the scope and any catalogue omissions or unknown profiles. Use `dv_profile`, `dv_el_present`, and `probe_json.plurx_dv_title_v1.el_kind` where the state is `consistent`. Null is appropriate when kind is unresolved. Combine `files.size` and `files.mtime` with `dv_title_jobs_demand.revision` by `file_id`. Use the first non-attached video stream's index, as selected in `source_probe/dv_title.rs`. Leave `refit_source` null when these facts or the complete title scan are unavailable. F+ admission also requires HEVC, a present RPU and a consistent FEL classification.
2. From `background_dv_refit_titles`, export the in-scope rows by `file_id` from the same snapshot. Convert `created_at_ms` and `superseded_at_ms` from Unix milliseconds. The effective filter is `superseded_at_ms IS NULL`, so an exporter may omit history. In that case the superseded exclusion count reflects the exported rows only. A duplicate active row invalidates the export. Check `background_dv_refit_outcomes` and relevant `background_jobs` separately to explain gaps. A failed, cancelled, queued or running job supplies no terminal pairing verdict.
3. Tie each row to the exact producer that attempted the measurement through its stored `job_id` and deployment/worker receipts. The schema stores the functional helper identity and fit version. Both can stay unchanged across refusal-class fixes. Do not infer exact producer from the database helper identity, the current deployment or the refit row's publication time. A rebind also does not prove that a new run took place. Exports with unavailable producer attribution should use null. For a trustworthy census of missing EL, verify that the producing release contains the F+ missing-EL fix staged at `10b01c7fdbfbf86044564dab495600bdb42cc224` or its equivalent. The exact producing release must pass the missing-EL exit-4 control. Under authorized measurement, rerun unresolved or pre-fix jobs for the current source, accounting for persisted failures that can suppress new work. The reporter itself does not enqueue work.

## Reading the report

- The population counts files. A library item can have several files. `profile_7_titles` is null if any in-scope P7 file lacks an item alias. Known alias counts and unmeasured file aliases remain available. A title with one measured and one unmeasured FEL file appears in the known titles with unmeasured FEL count.
- Active refit outcomes partition settled FEL files. `paired` means completed F+ statistics with frames, including a fit that chose identity curves. `missing_el_flag` is catalogue metadata. `missing_el` is a verified missing-picture refusal from the fixed F+ helper. A generic typed pairing refusal stays ambiguous without the evidence below. A non-pairing refusal is a terminal refit measurement and can stop before pairing has been assessed through the title.
- The observed pairing denominator is completed F+ pairings plus typed pairing refusals. The full-scope refusal rate is null unless the exports are fresh and complete, the target's missing-EL typing is verified, the DV inventory and P7 EL kinds are resolved, and every settled FEL file is pairing-assessed. An unavailable export is distinct from a complete export with zero refit rows. A zero observed refusal count alone gives no coverage claim.
- The census describes F+ refit only. The served segment path has separate refusals. Results do not measure playback equivalence, SDR mapping or real-picture reconstruction quality.

## Timing evidence

Attach this only to the active refit row with a reproduced timing mismatch at the first refused picture. Record `window` (alias), `trace_sha256` (digest of the archived redacted trace), and the boolean attestations `shared_random_access` and `complete_epoch`. Each of `bl` and `el` is a list of at most 256 `[poc, pts, duration]` triples in coded access-unit order covering the same complete common random-access epoch in one exact integer time base. Use original source timestamps, without generated or repaired values. The shared epoch and its association with the refusal come from the trace producer. Missing provenance leaves the row ambiguous.

Only epochs of up to 33 pictures fit the offline prototype. Both layers must start at POC zero, inherit the same timing at each access unit and have a contiguous BL timeline in display order. The report checks for unique POCs and timestamps, positive durations, the same picture set, a strictly increasing BL timeline in picture order and an actual permutation of complete timestamp/duration slots. It emits only the aliases and trace digest. A candidate still needs a paired-picture identity check and a decoded-output comparison before relying on recovery.

## Producer evidence

Verify the helper digest for the entire measurement. A worker can reuse completed
statistics or resume a partial scan from its spool across helper rebuilds with
the same functional identity. A release or job ID alone cannot establish which
binary decoded those pictures. Require a fresh isolated spool or verified
provenance for every reused input. Otherwise leave producer_sha256 null.

## Library result, December 2026

The December 18 snapshot covered 84 Profile 7 titles. Of those, 34 were
classified as MEL (one by sampling). The other 50 were known or possible FEL.
The whole-title pairing check had the following outcomes by December 28.

| Outcome | Titles |
| --- | ---: |
| Passed the strict check | 48 |
| Typed pairing refusal (exit 4) | 0 |
| Decoder failure with independently observed layer drift (exit 1) | 1 |
| Removed from the library before measurement | 1 |

One additional content check on a sampled MEL title exited 3. It belongs to
the 34 MEL titles. The count of 48 measures successful passes. It cannot
establish picture identity when both pictures inherit a single timestamp.

In the failed title, a base picture was missing near 3,478.85 seconds.
The enhancement picture survived. Each sampled access unit still contained
a picture of each layer. Six early samples had coincident keyframes. In
eight later samples, enhancement keyframes arrived one access unit late.
Metadata changes were also one frame late at all 16 sampled cuts after
the gap. These samples do not establish a continuous offset. The full and
resumed passes both failed during packet submission before the helper
could compare the decoded pictures. Generic decoder failures alone do not
identify pairing loss.

The [decoder matrix](../fel_pair_matrix/README.md#results-on-real-decoders)
shows how drift can also pass the timestamp check silently. Recovery needs
an independent match for both the enhancement picture and its metadata.
The damaged base pictures remain undecodable. Verify a fresh common
random-access point and compare recovered frames against the independent
composition oracle before crediting any recovered span.

### Replay after the census

On December 30 we requested nine seconds of video around the first decoder
failure and retained decoder preroll. The helper from #3206 ran the
[drift check](../fel_pair_matrix/README.md#a-missing-reference-during-a-title-scan)
on this video-only excerpt.
The file size and modification time matched the original census entry
before and after the read. The last shared closed restart began a group
of 24 display slots. The base layer lacked picture order count 6. The
enhancement layer had all 24 pictures. The next two base restarts were
23 and 47 coded packets after the shared start. The enhancement restarts
were 24 and 48 packets after it.

The whole-input statistics command returned exit 4 with one and four
workers and wrote no statistics. This rerun establishes the refusal on
the excerpt. The table above records the original whole-title runs.
The worker test `a_proven_layer_gap_survives_publication_as_a_pairing_refusal`
replays the same exit and diagnostic through the store and checks the
recipe's title record. The test uses a private SQLite fixture.

### Where the layers belong after the gap

Later on December 30 we measured the displacement on the film itself. With
the enhancement picture and metadata taken one access unit later, the first
two closed groups after the gap matched the independent reference composer
on all 48 pictures. Agreement between composers does not identify a picture,
so a second check compared where each base picture has detail with where the
enhancement pictures three units either side have it. The pass rule was
fixed before the run.

| Footage | Four-second spans | Shift chosen | Pictures choosing it |
|---|---|---|---|
| Before the gap | 3 | 0 | 282 of 304 |
| After the gap, to 9500 s | 4 | +1 | 346 of 417 |

This supports a constant displacement of one unit in the spans sampled. It
does not prove every picture. Metadata identity rests on shot cuts, and no
recovery is built.

A served window is refused at its start when the base layer restarts there
and the enhancement layer does not (exit 4, before either decoder receives a packet). A
window that contains the lost base picture still fails as a decode error.
