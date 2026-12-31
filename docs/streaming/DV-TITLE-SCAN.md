# Dolby Vision title scanning — metadata, shared reads and demand identity

**Status:** implemented; scheduling and launch-contract corrections reviewed by Astra.
Affected qualification, the required lane, merge and operator deployment remain pending.

Companion to [the display-targeted DV build ledger](DISPLAY-TARGETED-DV-BUILD.md)
(target selection and rendering) — this is how the title scanner reads and
stores the facts that select a target.

## Roll out scanner changes in order

The replicated store records a scanner generation alongside each bound
digest. A lower generation cannot replace it. If two workers report
different digests at the same generation, the store keeps the existing
binding. Compatible complete aggregates can advance with the binding.
Other published aggregates stay available for the same source until a
new scan replaces them. Jobs can reuse an aggregate only for the revision
that produced it or carried it forward.

Deploy the store guard with the existing scanner first. Verify that every
eligible title worker runs the guard before deploying a scanner change.
Advance `TITLE_SCANNER_GENERATION` when changing scanner releases and verify
that the eligible workers for that release report the same title scanner
digest. A source change that keeps the generation strands every title still
bound to the old digest: no worker may rebind it and its queued scan waits for
an executable no node has (66 titles after #2024). `TITLE_SCANNER_SOURCE_HISTORY`
holds one reviewed source hash per generation, so a re-pin must append and
advance together. List the old digest in `TITLE_SCANNER_PREDECESSORS` when its
complete results still hold, so they carry forward instead of being read again.
Existing jobs can drain against their exact bound revisions. Upgrade every
node that serves playback with the advance: once a title is bound at the new
generation, a viewer or FEL requalification on an older node is refused, so
that node's viewers lose title-scan priority until it upgrades.
Workers from before the guard skip fresh reads with a retained aggregate
because their reuse logic cannot distinguish it from a current result.

Take a verified store backup before applying the migration. SQLite version
139 and the replicated title extension version 3 require a guard-capable
binary to start. Running older workers can drain during the rollout. Restart
a node with a guard-capable binary once the new schema commits. An older
binary requires restoring a pre-migration store through the recovery
procedure.

## The scanner follows the renderer’s picture rules

The scan reads metadata, never pixels. `tools/dv_processing/scan_title.c` parses each access unit's RPU
straight from the demuxed bitstream. Until 2026-10-27 it decoded every picture
in software on one thread: hours of one core per title, with 835 titles queued
on lab5. Each access unit is judged by the rules the renderer's pipeline
applies (`dovi_split` `bl_rpu`, then the HEVC decoder), so the counts describe
the pictures the renderer will see:

- NALs are split as `ff_h2645_packet_split` splits them. Input must be
  length-prefixed; every catalogued DV title is Matroska or MP4.
- Enhancement-layer NALs (UNSPEC63) never reach the decoder.
- A packet with a base-layer VCL NAL of a decodable type is a picture.
- RASL pictures after an IRAP with NoRaslOutputFlag are not output.
- A picture's RPU is the last UNSPEC62 NAL after the first one, with layer 0,
  temporal id 0 and more than its two header bytes. An RPU in a packet that
  produced no picture carries to the next picture.

Where the decoder would refuse a picture or withhold pictures from output, the
scan refuses, as the decoding scanner did. That covers a missing or repeated
first slice, an unknown PPS, a picture over 4096×2160, pictures discarded at a
new sequence (`no_output_of_prior_pics_flag`, forced for a CRA after an EOS),
and a PPS with `output_flag_present_flag`. The one accepted difference: the
decoder drops an RPU its own parser rejects, and the scanner can only ask
libdovi. The renderer still refuses any picture that arrives without a fresh
RPU. Parity qualification of the revised scanner against published P5, P7 FEL
and P8 reference aggregates is tracked on [PR #1301](http://forge.lan:3000/noirr/plurx/pulls/1301).

## Standalone and content analysis publish the same aggregate

It runs two ways, with one aggregate:

- **Standalone:** the `dv_title_scan` job reads its own open of the source. It
  also qualifies a Profile 7 FEL title while it holds it.
- **With content analysis:** while the fragment-index pass reads the file, the
  same scanner, in the same mode, reads a duplicate of the pass's held source.
  It sees the same unfiltered access units and runs the same checks, and the
  two read the same pages in step, so the page cache serves the slower one.
  The scan never touches the pass's argv, descriptors or exit status. It is
  kept only when the pass's lead output built, and killed otherwise, including
  when the pass future is dropped. The aggregate is stored through the same
  `publish_dv_title` command a job uses, under the title's current demand
  generation, with no job attached:
  - an unbound demand is bound to the pass's scanner first;
  - a demand another scanner's job is working on is left to that job.

  The demand stays open; the title job finds that generation's aggregate
  stored and settles without reading the file (and qualifies a FEL title).
  While a fragment-index pass for the same source is due or running, the
  maintenance walk does not start a standalone scan of that title: the pass
  reads the file anyway, and a second whole read from shared storage would
  only compete with it. A pass in retry backoff, one whose owner's lease
  lapsed, a submitted pass and a pass queued for a day do not hold the scan
  back. A viewer's demand never waits for the pass.

The maintenance walk tries the titles that still need their scan first. A title
reopened over the aggregate it already has (an M7 evaluation) keeps the
generation it was scanned under, so by revision alone it would stand ahead of
every title scanned never. Each maintenance turn therefore offers the waiting
scans first and the reopened titles behind them (`TitleMaintenanceCursor`).
When more than a page of scans waits, the reopened titles follow only after a
lap over the scans that newly claimed none. A scan that cannot start, because
its disk is busy or its file unreadable, is passed over. A scan that was
claimed and handed back, also for a probe's preemption, stands behind the
reopened titles until one has been tried. While further scans can be claimed,
reopened titles wait.

A standalone scan reads through the budgeted source bridge, and a failed read
there means the scanner saw truncated input, so no aggregate from that run is
published. How the attempt settles depends on the failure. A read the source
service withdrew (an exhausted pause, a revoked or unavailable budget) yields
uncharged as `title_source_interrupted`, like a preemption. A storage failure (an
I/O error or a short read) is charged as `title_source_read_failed`, so a bad
sector ends at the attempt limit. A scanner that refuses the content of
cleanly read input, naming one of the checks in `CONTENT_REFUSALS`
(`source_probe/dv_title.rs`), has reached a verdict on those bytes. The same
file and scanner refuse the same way on every read. The job therefore fails
once as `title_scan_refused` while the source and the scanner are unchanged.
That settles the demand for the probe revision and scanner digest, and a
changed file or a new scanner re-opens it. Examples are an untagged Matroska
track with no independent endpoint or a timeline gap. Any
other scanner failure is charged as `title_scan_failed`: an environment
refusal, an unknown reason, a signal or a deadline. Both carry the exit
status and redacted stderr in the reason.

## Playback qualification precedes maintenance scanning

An exact, unexpired `playback_qualification` waiter with an outstanding
source-bound FEL recipe holds its current
`dv_title_scan` demand in a separate bounded live queue before ordinary probe
and title pagination. The live queue has its own revision cursor; the owned
attempt checks its interest directly, independently of page pressure. A viewer
can create the current typed job and attach its exact recipe before physical
admission, so active playback cannot prevent that demand from being recorded. The worker checks current
source facts, readability, installed scanner and the requested encoder identity
before replacing an ordinary title task. Only a queued, due, locally eligible candidate can preempt another title; a
healthy owner on another node or a backoff timer cannot interrupt maintenance.
Cancellation reaps the existing child and settles its typed yield before the
replacement starts.

The promoted turn measures only the explicitly requested FEL recipe. Its
bounded picture windows do not depend on a complete title aggregate, so it
publishes the recipe receipt before a full-file metadata scan. Storing a receipt atomically completes only the matching recipe interest,
preserving other viewers and recipes. It yields the unfinished aggregate job
back to maintenance; a qualification receipt never
stands in for complete title metadata or marks the scan complete. Window
coverage and quality thresholds remain unchanged, so this removes queue and
whole-file prerequisites rather than promising a fixed measurement duration.

Qualification uses a preemptible companion admission alongside playback,
within the CPU and GPU pools. Its permits count as background capacity, so a
foreground start keeps its waiter until qualification has actually reaped and
released the resources. Waiting viewers retain priority; companion work cannot
use the isolated oversized-job exception or adopt foreground handoff capacity. It
still owns the heavy lane and uses the same durable job, source grant,
foreground sharing permission, physical pause and freshness fences. Expired
playback interest returns the task to maintenance. Ordinary complete-title
scans retain their idle-node admission and index-read reuse.

## Viewer demand parks a running scan

A complete-title scan keeps its whole aggregate inside the scanner, so it cannot
checkpoint, and a cancelled attempt starts again from byte 0. Foreground demand
for the CPU therefore parks a running scan instead of cancelling it. That demand
is a waiting live start or other capacity in use.

When parked:
- The owner SIGSTOPs the scanner's process group. Once the stop is verified it
  gives its CPU permit back to the viewer, and then the source slot.
- It keeps the heavy lane, its restart admission, job fence and lease. Holding
  the lane means no other background job starts into the capacity lent to the
  viewer, so the parked scan resumes first and at most one stopped scanner
  stays resident.
- Parked time earns active-time credit, so a long evening of playback does not
  spend the scan's wall budget.

The owner resumes the same process once the node is idle. It reacquires its CPU
bundle first, then validates the source and reacquires the slot. If the CPU is
taken again first, it stays stopped without touching the Store or the source.

These still cancel and reap as before:
- an upgrade's background pause;
- a viewer's pending qualification or caption speech, which need the heavy lane
  the scan holds;
- shutdown;
- an exhausted pause budget;
- a stop that is not verified within 5 s (a thread blocked in an NFS read).

A scan whose title-lane turn is preempted (a probe, another title's viewer, or
its own promotion to a playback turn) also still yields through cancellation.
Its distinct yield code says which.

A pending qualification posts a distinct bounded heavy-lane request. Ordinary
indexing and maintenance title scans yield through their existing cancellation
paths even when native/copy playback holds no encoder permit.
This signal does not preempt a running qualification or speech task. Cancellation removes the request, and
dispatch revalidates the exact viewer interest after the handoff before claiming
work. No CPU, GPU or source capacity is discounted while the prior owner exits.

Local index cancellation retains admission until FFmpeg exits, its input bridge
closes and its DV companion joins, including output-pipe setup failures.
Qualification launches use immutable argument profiles for the renderer's
rational timestamps and FFmpeg's rate operands. The device and generated-window
input cross exec as pinned descriptors; owned-file registrations survive through
physical cleanup. Startup derives executable directories from the validated DV
bundle through the same root constructor exercised by the regressions. Argument
grammar validation preserves the conservative, unqualified broker-confinement
verdict and grants no clean recovery witness.

SQLite migration 132 and the matching replicated-store extension upgrade install
version 2 of the title outbox. A successful aggregate publication keeps demand
open when exact current recipes remain pending, and preserves those recipe
waiters until their receipts arrive. Rollout repairs previously stranded pending
recipes once; it preserves cancellation and failure authority. The scheduler's
live and maintenance discovery remain read-only. The original version 1 SQL is
retained unchanged for historical migration replay.

## Scanner identity keeps renderer updates from re-queuing titles

Title demand is keyed by the scanner executable alone
(`ToolSet::title_scanner_digest`; the scanner links ffmpeg and libdovi
statically, so its digest covers its parser). It used to be the whole DV
backend (renderer, libraries, parser, every helper source), so any renderer,
shader or libplacebo change re-queued every title. FEL verdicts keep the
backend key (`backend_digest`), because they measure the renderer. Since a
renderer change no longer re-queues titles, the title worker re-qualifies
them explicitly instead: each node periodically lists the FEL titles whose
verdict another FEL identity measured and takes them one at a time. A reopen
it queues names no recipe; the node measures the one it runs when it claims
the reopen, so a deploy in between cannot end it without a verdict. A title
has one job at a time, so when an M7 reopen already holds it, the node
measures its verdict under that job and hands the job back to the queue for
M7. The hand-back is `title_qualification_continuation` only when the turn
stored its verdict or found nothing due; a measurement still owed, an
interruption and an error each hand back under their own code
([JOB-SERVICE.md](../features/JOB-SERVICE.md), "A title scan handed back as a
continuation"). On the
first deploy every demand rebinds once to the new key, so titles published
under the old key are rescanned.
