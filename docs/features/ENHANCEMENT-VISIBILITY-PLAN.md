# Enhancement visibility — the Picture row, Prepare, and playback stages

**Status** · Open · effort E-4D1E1779B1 · branch `effort/enhancement-visibility` ·
approved renderings: `enhancement-visibility-options.html` in the effort's
external folder (`/Volumes/Untitled/agent/claude/playback-enhancement-visibility/`).

A viewer cannot tell today whether a Dolby Vision or HDR enhancement applies
to the device in their hand, whether it will be used, or that playback is
waiting on a job. The item window lists how a version plays on every device
on the account ("Plays on"), which answers a question nobody holding a phone
asked. In playback the only signal is the free-text `processing_skip.reason`.

## What the owner asked for

- The item window answers for the **current device only**. "Plays on" goes,
  on every client.
- The media facts stay — Profile 7, dual layer, FEL — but as **labelled
  values**, never dot-separated strings (Video, Dolby Vision and File rows).
- One **Picture** row: what plays now, what an enhancement would add, and a
  **Prepare** action under the status line when work is needed. Tapping it
  shows the stage timeline in place.
- Playback stays clean: one chip, only while an enhancement is pending;
  tapping it opens the stage timeline (first frame → qualifying → preparing →
  active) with what it waits on and **View job** when that is a job.
- A job view uses the same timeline with the job's own stages.
- Dolby Vision and HDR are treated alike.

## Design

### The outlook is a readout of the decision

The Picture row is computed by the server for the device that asks, from the
same inputs Play uses, and returned on `POST /files/{id}/decision` as
`picture`. Every client already calls `/decision` from the item window with
its capability document, so the answer is about this device without any new
device registry. The per-device `plays_on[]` loop in the item route goes
away (one decide per signed-in device per open), along with the field.

`plurx_core::playback::picture` is pure: it turns facts into labels and a
state. `plurxd` gathers the facts:

| Fact | Source |
|---|---|
| What plays now | the `Decision` (`delivered_dynamic_range`, `delivered_dolby_vision_profile`) |
| Source format | `MediaFile.dolby_vision`, `hdr`; FEL/MEL from the title scan in the probe |
| Upgrade the server would attempt | the processed-upgrade gates the create path runs, reached through one shared function over the planning snapshot and catalog request (Linux only; elsewhere "none") |
| Off in settings | `dv_processing_preflight` → `PreferenceDisabled`, naming the setting |
| Work the upgrade needs | title scan present (`plurx_dv_title_v1`, levels); otherwise the file's `dv_title_scan` job from `dv_title_demand_for_file` |

States: `enhanced` (what plays now is already the enhanced picture),
`upgrades_in_play` (available; switches seconds after Play starts),
`can_prepare` (needs a title scan that is not queued), `preparing` (the scan
is queued or running), `off_in_settings`, and `none` (the row shows only the
format).

A title whose stored FEL verdict is a refusal is `none` too: `next` says it
stays at its format and why, and the stages end at the finished `qualify_fel`
with no `ready`. So is a title whose scan found no full enhancement layer: it
is never measured, so nothing is promised. The verdict is the answering server's own, for the title's
native recipe. A play sent to a server with another encoder class, or at a
lower resolution, is judged by its own verdict and is not described here.

### Prepare is a one-time analysis request

JOB-SERVICE.md's *one-time analysis* class, not a playback dependency: the
item window has no session, and viewer demand (`playback_qualification`
waiters) takes foreground priority and lapses within 90 s. Prepare publishes
the file's `dv_title_scan` job through the same durable, de-duplicated
publication maintenance uses, ahead of the maintenance walk and behind live
viewers. Opening the item never starts work; only the button does. Play never
waits for it.

Enqueueing alone is not enough. Title-scan jobs are not left in a queue for
any worker to take: the title dispatcher in `source_probe` enqueues a job and
claims it in the same step, choosing from live viewer demands, the in-memory
native prewarm target, or the maintenance walk. A bare queued job would wait
until the walk reaches the file. Prepare therefore records a durable request
the dispatcher reads after live viewers and before the maintenance page:
`prepare_until_ms` on the title's own `dv_title_jobs_demand` row (title
schema v4, both backends). `POST /files/{id}/enhancements/prepare` sets it
for 12 hours in one write that also enforces a cluster-wide cap of 64
standing requests; a repeat joins the standing request. A scanner rotation
carries it to the new row through the bind command, and publication or a
settled generation clears it. Each node walks the unexpired requests oldest
expiry first, starts one as a targeted title (like the native prewarm, under
maintenance's ordinary admission, never the viewer class) and backs a title
it could not start off for 30 s. Until a worker picks it up, the Picture row
reads "title scan requested".

It is not a waiter row. A waiter is consumer interest in one job: it needs
the job (and so a scanner digest the HTTP node does not have) before it can
exist, and the queue's maintenance cancels a job whose only waiters lapse,
which would settle the title's demand on expiry and make Prepare's own
timeout read as a scan verdict. The demand row already is the title's
durable outbox; the request is one more fact on it.

What Prepare cannot do: the Profile 8.1 FEL reconstruction's recipe
measurement needs the frozen play plan, so it still runs on first play. The
stage timeline says so ("Qualify the FEL" after the scan).

### Playback stages are typed, on the existing header path

`ControlResponseV1` is `deny_unknown_fields` and rolls node by node, so the
typed status rides the same owner-header → public-decorator path that
`processing_skip` uses today (`hls/control.rs` `with_current_processing_header`
/ `public_control_processing`). The public response gains
`enhancement_status {generation, stage, route, reason_code, reason,
will_apply, blocking}`; `processing_skip` stays until every client reads the
new key. `reason_code` is the closed `PROCESSED_UPGRADE_OUTCOMES` set plus
`awaiting_first_frame`. `blocking` is `job` (title scan, with id) |
`slot_trial` | `awaiting_first_frame` | none — most waits are trials, not jobs.

### Job view

View job opens `GET /enhancement-work/{job_id}`: one Dolby Vision title-scan
or F+ refit job, for any viewer who can open its file, as stages derived from
the job row (requested, queued, running, recorded / failed / cancelled) plus
what it unlocks and the fallback. An admin also sees the owning node and last
error, and Cancel uses the admin job route. The Picture row and the control
status already carry the job id, so no file-scoped job listing is needed: the
admin `file_id` filter first planned (T9) is dropped. Prioritize records an
admin queue preference for the exact job. Its existing job and waiter
priorities still govern admission and running preemption.
The dispatcher offers that exact job a turn before ordinary DV maintenance
and leaves live playback, native prewarm, Prepare and ordinary probe work
in their existing order. A prioritized turn alternates with maintenance
and eligibility still depends on the current source, tool and admission.

## Tasks

The tasks share `http/stream.rs`, `http/dto.rs` and the web detail files, so
they integrate on `effort/enhancement-visibility` (AGENTS.md, Large efforts).

| # | Task | Owns |
|---|---|---|
| T1 | Core Picture model and tests | `plurx-core/src/playback/picture.rs` |
| T2 | `picture` on `/decision`; remove `plays_on` from the item route and DTO | `http/stream.rs`, `http/browse.rs`, `http/dto.rs`, processed-gate extraction in `transcode/manager/` |
| T3 | Prepare endpoint and viewer-safe enhancement work | `http/preparation.rs` (or new `http/enhancement_work.rs`), `store/dv_title_jobs.rs` |
| T4 | Typed `enhancement_status` on control | `http/hls/control.rs`, `http/hls/processed_upgrade*.rs` |
| T5 | Web: labelled facts, Picture row, Prepare, player chip and stages, job view | `web/detail/*`, `web/player/*`, `app.css` |
| T6 | Android | `clients/android/…/ui/DetailScreen.kt`, `MediaFacts.kt`, player |
| T7 | Apple (iOS, tvOS) | `clients/apple/Sources/DetailView.swift`, `TrackFacts.swift`, `PlayerView.swift` |
| T8 | Linux player overlay chip | `clients/linux-player/` |
| T9 | ~~Admin jobs `file_id` filter~~ — dropped; View job reads the job directly | — |

## Acceptance

The effort's criteria are the contract (effort E-4D1E1779B1): no Plays on on
any client; labelled facts; one current-device Picture row; Prepare as an
explicit request that Play never waits on; a playback chip only while pending,
with stages and View job; typed control status with `processing_skip` kept;
a job view with admin-only actions; HDR sources covered as well as Dolby
Vision.
