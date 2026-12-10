# Speaker Atmos renders for built-in speakers

**Status:** current · **Updated:** 2026-12-10 · Kept apart from [Operations](../OPERATIONS.md) to keep that page under its size ceiling.

A player on a laptop's built-in speakers can ask for a stereo render of a
title's object soundtrack (TrueHD with Atmos, or E-AC-3 with JOC). The server
makes that render itself, once per source generation, audio track and node.
The first discovery that finds no render queues a `speaker_atmos_prepare` job
for the node that answered. That play keeps the ordinary soundtrack, and later
plays use the render.

The job needs the node's renderer bundle. plurx does not ship it. Place it
at `<data dir>/tools/cinema-atmos-renderer/current`, which is
`/srv/plurx/tools/cinema-atmos-renderer/current` in the Docker layout, or set
`PLURX_SPEAKER_ATMOS_RENDERER` to its absolute path. The bundle is the
`cinema-atmos-renderer` archive: `SHA256SUMS`, `decoder/truehdd`,
`runtime/dotnet` and `AtmosProbe.dll`. It must meet three rules:

- its `SHA256SUMS` must hash to the digest pinned in
  `crates/plurxd/src/speaker_atmos_prepare.rs`;
- every file the manifest lists must match it and stay inside the bundle;
- no file may be writable by the service, its group or other users.

Install it owned by root, mode `0555` for programs and `0444` for data, on a
filesystem mounted without `noexec`. A node whose bundle is missing or fails
these checks queues and claims nothing, logs why, and serves the ordinary
soundtrack. Each job verifies the bundle again before it runs.

The job is idle background work under the same heavy-worker gate as
fragment indexing:

- It reads the original once through the budgeted source bridge, copying
  the selected soundtrack into node-local staging. A viewer or a source fence
  makes it yield.
- From staging it checks:
  - zero audio and video starts and 48 kHz;
  - a Dolby TrueHD Atmos profile, or E-AC-3 sync;
  - packet timestamps continuous within one container tick;
  - a complete object decode with no skipped or concealed frames and one
    unchanged object layout;
  - object metadata consumed by the renderer;
  - a rendered length equal to the timeline;
  - the exact stereo float WAVE format.
- It re-checks the source before it publishes into
  `runtime-cache/speaker-atmos-v1/<file>/<track>/<sha256(source)>.wav`.

A failure that the source itself causes is recorded once and not retried for
that source generation and bundle. Other failures retry with backoff, and a
fresh discovery may queue the work again after 30 minutes. The offline
`prepare-cinema-atmos` tool in the same bundle applies the same checks and can
place a render by hand.

## Configuration

| Variable | Default | Meaning |
|---|---|---|
| `PLURX_SPEAKER_ATMOS_RENDERER` | `<data dir>/tools/cinema-atmos-renderer/current` | Absolute path of the verified renderer bundle. A relative value disables renders. |
