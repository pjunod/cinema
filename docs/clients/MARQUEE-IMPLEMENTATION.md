# Marquee in Cinema — plan, ownership and delivery ledger

**Status:** building; web task built and merged into the effort locally,
two count tests still red (§6), native tasks waiting on a session with lab
access · **Executes:** [MARQUEE-DESIGN-CONTRACT.md](MARQUEE-DESIGN-CONTRACT.md)
· **Written:** 2026-12-06 · **Source baseline:** `a36334e` · **Integration
branch:** `effort/marquee` · **Owner:** Claude (Fable 5.2 coordinating; Opus
5.5 sessions building)

Companion to the [UI design reference](UI-DESIGN-REFERENCE.md) (the rules)
and the [design contract](MARQUEE-DESIGN-CONTRACT.md) (the design) — this is
*what Cinema builds, who owns which files, and where it stands*. Read this
head, then the contract, then your task row. Marquee is the third selectable
layout after Standard and Meridian, so
[MERIDIAN-IMPLEMENTATION.md](MERIDIAN-IMPLEMENTATION.md) §2.1, §2.3 and §3
are the precedent for every seam named here: the same registries, the same
state-lifetime rules, the same prohibitions. Standing instruction: if a step
seems to need a changed default, a change to an existing layout or theme, or
any playback or navigation-owner change, stop and record it in §6 instead of
improvising.

## 1. Objective

Add `Marquee` as an independent layout choice and theme choice on web, Apple
and Android, so the owner can use the 2026-12-06 renderings, compare them
with Standard and Meridian, and switch back. Nothing existing changes
(contract §1 and §7).

## 2. Contract — the existing entry points

Read at `a36334e`; re-verify each symbol against your actual base.

| Surface | Where the choice lives today | What Marquee adds |
|---|---|---|
| Web | `LAYOUTS` (classic · catalog · theater · meridian) and `THEMES` in [core/theme.js](../../crates/plurxd/src/web/core/theme.js); keys `plurx_layout` · `plurx_theme` · `plurx_appearance`; applied before first paint as `data-layout` and `data-theme`; picker in [core/theme-menu.js](../../crates/plurxd/src/web/core/theme-menu.js) | `marquee` in both registries with `surfaces: desktop · mobile · tv`; a Marquee renderer beside the existing ones in [layouts/renderers.js](../../crates/plurxd/src/web/layouts/renderers.js) |
| Apple | `ViewerLayout` (standard · meridian) and `ViewerTheme` in [Models.swift](../../clients/apple/Sources/Models.swift); stored as `plurx.layout` and `plurx.theme` | `.marquee` in both, exposed in the existing Layout and Theme pickers |
| Android | `ViewerLayout` and `ThemeId` in [ViewerPreferences.kt](../../clients/android/app/src/main/java/tv/plurx/app/data/ViewerPreferences.kt); `viewer_layout` in the settings store | `Marquee` in both, with explicit on-accent ink in `ViewerColors` |

Cinema's accent is amber (contract §2). Meridian's theme is also a warm gold
on charcoal; Marquee's differences are structural — the top tab pill on TV in
place of Meridian's left rail, the detail-page hierarchy, quality pills in the
player, the Live TV mini-guide and the Cluster settings page — so a Marquee
that is Meridian with new colours does not meet the request.

Carried over from Meridian without restating them here: changing layout keeps
the current route, query, filter, sort, navigation history, selected library
and any running playback session; no layout branch instantiates its own
navigation-stack subtree; no layout selector or native layout branch
hard-codes a colour; a new web asset means the file, its `WEB_ASSETS` row,
its shell tag and its row in [WEB-SHELL-LAYOUT.md](WEB-SHELL-LAYOUT.md) in
one commit.

## 3. Tasks and file ownership

Each task branches from `effort/marquee` and opens its pull request back into
it. The tasks cannot collide because no file has two owners; the only shared
files are this ledger and the release inputs, which the coordinator edits.

| Task | Owns | Builds | Renderings |
|---|---|---|---|
| W — web | `crates/plurxd/src/web/**`, `tests/web/**`, the `WEB_ASSETS` table in `crates/plurxd/src/http/web.rs`, [WEB-SHELL-LAYOUT.md](WEB-SHELL-LAYOUT.md) | Registry entries and picker; Marquee shell (sidebar, rail, bottom bar; top tabs on the TV surface); Home, library, item page; player chrome with pills and playback-method badge; Settings → Cluster per the rendering; the contrast test | `web-library` · `web-cluster`, and the TV renderings for the TV surface |
| A — Apple | `clients/apple/**` | Enum cases, store, pickers; tvOS top tab pill, Home, item detail, player overlay content, Live TV mini-guide, each with a written focus map; iPad `.sidebarAdaptable` shell; iPhone detail and floating tab bar | `Main` · `tv-detail` · `tv-player` · `tv-live` · `ipad-home` · `phone-detail` |
| D — Android | `clients/android/**` | Enum cases, store, pickers; phone, tablet and Android TV shells and the same screens, from the contract | none drawn |
| Coordinator | This file, the two shared documents, [README.md](README.md) rows, the backlog row, `status.d/` | Effort branch, integration, review, lane, landing | — |

Task W can be built and tested without lab access. Tasks A and D need the
Apple build loop and the Android toolchain, so they start from a session that
can reach the lab; they are not to be written blind.

## 4. Non-goals

The contract's §7 applies in full. In this repository in particular:

1. **No playback, session or start-path change.** Player work is chrome
   placement only; AVKit and Media3 stay the players.
2. **No server change beyond serving new web assets.** No new setting is
   synced through the server.
3. **No change to Standard, Meridian or any existing theme**, including the
   Apple TV redesign that landed in Standard on 2026-11-18.
4. **No native macOS app work.** macOS uses the web client, as Meridian
   decided.

## 5. Acceptance

Contract §8, proved here by:

```bash
node --test tests/web/theme-family.test.js     # registries and fallbacks, extended for marquee
make paperwork                                  # index rows, versions, names, changelog field
```

plus the web checks the touched files fall under in
[DEVELOPMENT_PIPELINE.md](../DEVELOPMENT_PIPELINE.md), the Apple and Android
compile and focused UI tests for tasks A and D, and the `Effort development
gate` before each task merges into the effort. Rendered evidence follows
Meridian §5.3: captures the owner can open, in dark and light, for every
screen in the contract's §6 table.

## 6. Decisions and delivery ledger

- 2026-12-06 — Name `Marquee`, id `marquee`, chosen by the coordinator while
  the owner was mid-conversation; no collision in the three repositories.
- 2026-12-06 — No Developer switch: a layout and a theme in the existing
  pickers are already the opt-in, and the owner asked to be able to switch
  back, which the pickers give him.
- 2026-12-06 — The planning session could not reach the forge, so
  `effort/marquee` and task W began in a session-local clone of the public
  mirror at `a36334e`. Nothing is landed until the branch is on the forge.

- 2026-12-06 — Web colour mapping: in light mode `--accent` carries the
  contract's accent-text `#7a4f00`, because the app paints `--accent` as text
  far more often than as a fill; the amber fill and its ink go through
  `--action-bg` and `--action-ink`, which `applyTheme` now honours when a
  palette supplies both and they pass 4.5:1. Only Marquee supplies them. No
  contract colour changed; every pair passes in dark and light.
- 2026-12-06 — Web navigation order under Marquee: Home · first movie library
  · first show library · Shared libraries · Live TV · Recordings · Library
  channels · Search, with Activity and Settings pinned at the bottom.

### Open — needs the owner or the next session

- **Two existing tests count layout chromes and are red with a fifth
  layout:** `tests/web/nav-keyboard.test.js:81` expects four
  `navKeyboardWireOnce();` and `tests/web/settings-sections.test.js:2201`
  expects four `id="lookmenu"`. Both counts are now five. They were left
  unmodified because the task rule was "existing tests pass unmodified";
  changing 4 to 5 is the honest fix and needs a yes.
- **Settings → Cluster has no job cards.** The page has a streams count per
  node and no job data; what, why, where and progress live on Activity →
  Nodes. Showing them on Cluster needs a fetch the non-goals rule out, so a
  node still expands to its existing status tables.
- **No separate danger zone on Cluster.** Remove and Leave stay inside each
  node's drawer, now in the danger colour.
- **Continue Watching on the TV surface is still posters,** not 16:9 cards;
  the card renderer is shared with the other layouts.
- **The library has Rows and Grid only;** List was not added.
- **Not rendered:** the Live TV mini-guide (the fixture has no Live TV data).
  **Not compiled:** `http/web.rs`, one added `WEB_ASSETS` row.
- **Seen in the captures, not yet fixed:** on the TV surface the tab pill
  runs past the trailing controls when libraries are many, and library
  badges keep a hard-coded purple.

### What was built from the contract with no rendering

The icon rail, the phone bottom bar and its Libraries sheet, the TV tab pill,
the item-page hierarchy on desktop, and the Live TV mini-guide.

| Date | Task | Agent-Model · Agent-Session | What happened |
|---|---|---|---|
| 2026-12-06 | Plan | Fable 5.2 · `session_01BCWLA32TDVMe4wRbGphidM` | Reference, contract and this plan written; task W dispatched to an Opus 5.5 session |
| 2026-12-06 | W | Opus 5.5 · same session | `28c0a8a` · `60b2786` · `9feb47e`; focused Node tests, `web-types` at baseline, `contrast-check` 572 pairs, `marquee.browser.cjs` 8/8 and `meridian.browser.cjs` 11/11 in Chromium; two count tests red |
| 2026-12-06 | Integration | Fable 5.2 · same session | Task W merged into the local effort; Makefile lanes run the three new tests; `WEB_ASSETS` count in ARCHITECTURE.md is 107 |
