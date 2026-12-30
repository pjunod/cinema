# Playback info implementation — tasks, file ownership and checks

**Status:** building · **Executes:** [PLAYBACK-INFO-DESIGN.md](PLAYBACK-INFO-DESIGN.md) revision 4 · **Integrates on:** `effort/playback-info` · **Written:** 2026-12-12

The design says what the playback info screens hold and how they look. This
file says how it is built: which task changes which files, in what order, and
the check that closes each one. Read the design's §6 (repairs) and §9
(milestones) first. Work task by task. If a task seems to need a file another
task owns, stop and flag it instead of editing it; the ownership table is
what lets the tasks run at the same time.

## 1. Objective

Every client draws the same playback info, from one fixture, with no
constant, placeholder or invented value, in the layout of the design's §3.
The work lands on the temporary branch `effort/playback-info`; each task
opens its pull request into that branch
([AGENTS.md](../../AGENTS.md), "Large efforts").

## 2. Order

```
 phase 1, in parallel                         phase 2                phase 3
 ┌──────────────────────────────┐
 │ A  design docs and this plan │
 │ B  contract, additive part   │──┐
 │ C  web repairs               │  │   ┌───────────────────────┐   ┌──────────────────┐
 │ D  Apple repairs             │  ├──▶│ G  contract removals  │──▶│ I  layout, web   │
 │ E  Android repairs           │  │   │ H  clients read the   │   │ J  layout, Apple │
 │ F  server stream description │──┘   │    stream description │   │ K  layout,Android│
 └──────────────────────────────┘       └───────────────────────┘   └──────────────────┘
                                                                     then release checks
```

Phase 1 tasks touch disjoint files. Phase 2 edits client files that phase 1
also edits, so it starts only after C, D and E have merged. Phase 3 is one
task per client for the same reason.

## 3. Tasks and the files each owns

| Task | Design reference | Owns | Must not edit |
|---|---|---|---|
| A · Design docs | whole document | `docs/clients/PLAYBACK-INFO-DESIGN.md`, this file, `docs/clients/playback-info-design/`, index rows | application code |
| B · Contract, additive | §5: `home`, `summary`, `applies_to`, the four Live TV fields | `tests/playback/playback-info-fields.json`, its generated copies, `scripts/player-contract-table`, contract tests, `docs/clients/PLAYER-INPUT-CONTRACT.md` §7 | client row builders |
| C · Web repairs | §6 items 6, 7, 8 | `crates/plurxd/src/web/player/stats.js` (not the embedded field list), `web/pages/live-tv.js`, `tests/web/` | the fixture, Rust |
| D · Apple repairs | §6 items 3, 4, 5, 7, 8 | `clients/apple/Sources/PlayerView.swift`, `PlaybackInfoPanel.swift`, `LiveTvView.swift`, `clients/apple/Tests/` | the fixture, server, web |
| E · Android repairs | §6 items 1, 2, 4, 5, 7, 8 | `clients/android/.../player/PlayerScreen.kt`, `PlaybackInfoPanel.kt`, `OfflinePlayerScreen.kt`, `livetv/LiveTvScreen.kt`, `clients/android/app/src/test/` | the fixture, server, web |
| F · Server | §6 items 9, 10, 11 | `crates/plurxd/src/` except `web/`, `crates/plurx-core/` response types, `docs/API.md` | clients, the fixture |
| G · Contract removals | §5: remove the forced-row flag and the single absent-reading rule, the folds, the six reading states of §2.7 | the fixture and every reader of the removed keys, in all clients | layout |
| H · Clients read the stream description | §2.2, §2.3 Sent column | the three clients' row builders | server |
| I, J, K · Layout | §3, §3.1, §4 | one client each | the other clients |

The additive part of the contract (B) is split from the removals (G) on
purpose. Adding keys breaks no reader. Removing the forced rows changes what three
clients draw, and those are the same files C, D and E are repairing.

## 4. Rules that hold for every task

- A row with no value is not drawn. No task adds a placeholder to make a
  layout look complete (design §7).
- A client draws what the server or the player reports. If a reading does not
  exist, the fix is to remove the row or to add the reading at its producer,
  never to compute a stand-in on the client.
- Repairs do not restructure the panel or rename labels. Wording and layout
  change in phase 3, once, per client.
- Each task runs the smallest focused test for what it changed and names it
  in its pull request as `Regression-Test:`.

## 5. Checks

| Milestone (design §9) | Closed by | Check |
|---|---|---|
| 1 · Contract | B, then G | `node --test tests/playback/player-input-contract.test.js` passes; after G, neither removed key appears in the fixture or any reader, and the test "no playback-info field is forced on screen" holds that (closed 2026-12-13) |
| 2 · Client repairs | C, D, E | Per client, a transcode, a direct play, a download and a Live TV session show no constant, placeholder or invented value |
| 3 · Server | F, then H | A 4K to 1080p transcode shows Sent 1920×1080 on all three clients from the server's value; the master playlist no longer carries the source size |
| 4 · Layout | I, J, K | The six surfaces match design §3; the navigation path in design §9 item 4 works with pointer, touch, keyboard and both remotes; the pre-merge checklist of [UI-DESIGN-REFERENCE.md](UI-DESIGN-REFERENCE.md) §8 passes |
| 5 · Release checks | after phase 3 | Design §9 item 5, on real devices, recorded per surface |

Milestones 2 to 4 are checked by unit tests at merge and by a device run
before release. A task pull request says which of the two it has had.

## 6. Non-goals

- **No change to the four stored mode values.** Saved settings keep working
  (design §5).
- **No feature gate around the new layout.** It replaces the old panel in the
  same change that builds it.
- **No server change that alters an existing response field.** The stream
  description is additive; the one exception is the master playlist size
  (design §6 item 10), which advertised the source's size and was repaired.

## 7. Known and accepted

Recorded 2026-12-13, when the build closed. Each is a small, visible gap
the build left on purpose, because closing it needs a reading or a state the
client does not have today. They are listed so a device check does not
report them as new.

- On Android, after a seek or a failover that opens a new session, the phase
  stays Playing: the presented flag is kept per player controller, not per
  session, so the new session never re-enters Starting.
- On the web, a cached transcode reads Transcode until its first status
  sample, because that sample is what says the session is cached.
- On Apple, a Dolby Vision Sent value that names no profile, against a source
  whose profile is known, marks Range as changed.
- On Apple, Live TV stays on "Waiting for the server" against a server that
  never sends a delivery plan.
- With neither sent nor delivered audio, the Overview audio row shows only
  the source language, never the source codec as if it were sent.
