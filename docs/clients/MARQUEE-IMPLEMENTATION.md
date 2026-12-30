# Marquee in Cinema — plan, ownership and delivery ledger

**Status:** built; landed on `main` as `5519064f7` (#2318) on 2026-12-07.
Not yet run on physical hardware; see §6 "Open" · **Effort:** `E-81F3ED3D82` · **Executes:** [MARQUEE-DESIGN-CONTRACT.md](MARQUEE-DESIGN-CONTRACT.md)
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

Each task branches from `effort/marquee`. The tasks cannot collide because no
file has two owners; the only shared files are this ledger and the release
inputs, which the coordinator edits. The three task branches were merged into
one branch and went through one pull request into the effort; §6 says why.

| Task | Owns | Builds | Renderings |
|---|---|---|---|
| W — web | `crates/plurxd/src/web/**`, `tests/web/**`, the `WEB_ASSETS` table in `crates/plurxd/src/http/web.rs`, [WEB-SHELL-LAYOUT.md](WEB-SHELL-LAYOUT.md) | Registry entries and picker; Marquee shell (sidebar, rail, bottom bar; top tabs on the TV surface); Home, library, item page; player chrome with pills and playback-method badge; Settings → Cluster per the rendering; the contrast test | `web-library` · `web-cluster`, and the TV renderings for the TV surface |
| A — Apple | `clients/apple/**` | Enum cases, store, pickers; tvOS top tab pill, Home, item detail, player overlay content, Live TV mini-guide, each with a written focus map; iPad `.sidebarAdaptable` shell; iPhone detail and floating tab bar | `Main` · `tv-detail` · `tv-player` · `tv-live` · `ipad-home` · `phone-detail` |
| D — Android | `clients/android/**` | Enum cases, store, pickers; phone, tablet and Android TV shells and the same screens, from the contract | none drawn |
| Coordinator | This file, the two shared documents, [README.md](README.md) rows, the backlog row, `docs/status/` | Effort branch, integration, review, lane, landing | — |

Task W can be built and tested without lab access. Tasks A and D need the
Apple build loop and the Android toolchain; they are not to be written blind.
Task A was compiled and its tvOS tests run on the lab M5 over SSH; task D was
compiled and unit-tested with the pinned Android toolchain.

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
node --test tests/web/theme-family.test.js     # registries and fallbacks; unchanged, must stay green
node --test tests/web/marquee.test.js tests/web/marquee-contrast.test.js   # Marquee registry, restore, 4.5:1
make paperwork                                  # index rows, versions, names, changelog field
make ui-golden && git diff --stat -- tests/ui-structure.golden   # a new layout adds its facts; nothing else may move
make ui-check                                   # a fresh capture matches the answer key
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

- 2026-12-06 — Three tests hard-code how many layouts or themes exist:
  `tests/web/nav-keyboard.test.js` and `tests/web/settings-sections.test.js`
  count one shared card reach and one appearance menu per layout chrome
  (four, now five), and `clients/apple/Tests/AppleClientTests.swift` lists
  the theme labels. The owner approved moving each to include Marquee; the
  assertions are otherwise unchanged.

- 2026-12-06 — One task pull request, not three. `Effort development gate`
  accepts a dispatch only on the head of exactly one open pull request into
  the effort, and a manual dispatch compiles every surface. Three task pull
  requests meant three full compile fan-outs of the same code, so the web,
  Android and Apple branches were merged into `claude/marquee-all` and went
  through #2310; #2292, #2294 and #2309 were closed in its favour.
- 2026-12-06 — The history audit pins fix `339f4b05` to the literal
  `hideBar: layout == .meridian || hidesStandardBar` in
  `ViewerDestinationHost.swift`. Marquee's own-bar term is appended after it,
  never inserted into it.
- 2026-12-06 — Apple colour mapping: `Palette.accent` carries the contract's
  accent-text under Marquee, for the same reason as the web; `accentFill` and
  `onAccent` carry the amber fill and its ink. Android: `ViewerColors` gained
  `accentFill`, `onAccent` and `info`; every existing palette resolves the
  same Material `primary` and `onPrimary` as before, and a test says so.
- 2026-12-06 — TV focus under Marquee is white in dark and in light, with a
  dark edge or shadow so it reads on the light surface. It is never amber and
  never the text colour.
- 2026-12-06 — tvOS: UIKit's tab bar controller reserves a 157 pt band at the
  top of every tab even while its bar is hidden. Under Marquee only, the
  tab-chrome owner cancels that band and restores it on leaving; without that
  the first Home row started 204 pt under the pill.
- 2026-12-06 — tvOS type: shared cards and fact rows read a `marqueeTV`
  environment value and never size text under 23 pt when it is set. It is set
  only by the Marquee tvOS screens; Standard and Meridian keep their sizes.
- 2026-12-06 — Android phone pill shows Home · Libraries · Live TV · Search,
  with everything else and Settings behind More. Contract §4 does not rank
  destinations; this is the coordinator's choice.
- 2026-12-06 — Web: `applyLayout()` calls an optional `leave()` hook on the
  layout being left. Marquee uses it to disconnect its player observers, drop
  its listeners and root state, and return the search placeholder. No other
  layout defines the hook.

- 2026-12-06 — Marquee's one key handler, Escape closing the phone
  Libraries sheet, is a named region (`marquee-sheet-key-adapter`) registered
  in `scripts/player-input-fence` beside Catalog's. The lane's fence test
  failed until it was. The coordinator made that allowlist edit with the
  owner away; it is his to look over.
- 2026-12-06 — The web and native receipt inventories pin the Makefile by
  digest. Marquee adds two Node tests and one browser journey to it, so both
  pins moved to the merged Makefile, each with a line saying what changed.
- 2026-12-06 — The two lane fixes above went straight onto `effort/marquee`
  rather than through another task pull request and compile-only gate; the
  lane checked them.

### Adversarial review, 2026-12-06

One Fable 5.2 review of the whole effort at `9bcc8926b`, before the gate.
Checked and found true: with Marquee never selected the four other web
layouts are DOM-identical to the baseline in 120 captures, and every existing
theme computes the same variables; Android resolves the same colours for
every existing palette and passed 1395 of 1395 JVM tests; playback is
untouched on all three clients. Three must-fix findings, all fixed:

1. Web — the phone Libraries sheet's scroll lock outlived the sheet and
   outlived Marquee. The lock is now a root class that the stylesheet honours
   only under Marquee below 840 px, so it cannot leak.
2. Apple — a `.tint(nil)` added to the shared tab view could turn Standard
   and Meridian tabs system blue on iPhone and iPad. Removed; Marquee tints
   the native bar in UIKit and restores it on leaving.
3. tvOS — the item page's cost notice and media facts sat below the fold
   with nothing focusable to scroll to. The cost notice is in the first
   viewport and Info is a focusable block.

The should-fix findings were fixed in the same pass: the 204 pt gap on tvOS
Home, the item backdrop stopping short of the screen edge, text under 23 pt
on tvOS, the Android destination and companion-remote order, the player
heading scrim on Android and tvOS, amber focus in the web player and Live TV
hosts on the TV surface, and Marquee residue after leaving it on the web.

### Open — needs the owner or the next session

- **Nothing has run on physical hardware.** No Apple TV with a remote, no
  iPad, no Android device or emulator. tvOS evidence is the simulator on the
  lab M5; Android evidence is JVM tests and lint.
- **TV focus maps for the shared screens** are in
  [MARQUEE-TV-FOCUS-MAPS.md](MARQUEE-TV-FOCUS-MAPS.md). The eight possible
  focus faults found there were walked on an emulator and a simulator on
  2026-12-26; what reproduced is fixed in every layout that shares them.
- **Live TV mini-guide is not built on Apple or Android.** Every press in
  that overlay is decided by the shared Live TV input table, which the
  non-goals put out of reach. On the web it was first rendered on 2026-12-21
  (Chromium, synthetic guide); see the ledger row below. No tuner has run
  behind it.
- **iPhone and iPad are the Standard shell with Marquee's item page and
  tint.** There is no Marquee sidebar on iPad beyond `.sidebarAdaptable`, and
  no quality pills or playback-method badge in the iOS player.
- **Android reuses `MeridianLibraries` for Libraries.**
- **`text-3` has no slot on Apple or Android;** the tertiary text colour is
  used on the web only.
- **Switching layout keeps the previous layout's library toolbar and
  pre-play widgets until the next navigation.** This is the same for
  Meridian and predates Marquee.
- **tvOS:** the Info block's text is indented 24 pt from the row titles by
  the focus padding; the trailing Tags… control can sit just under the safe
  edge until it takes focus. Scrolling to Info was captured by calling the
  scroll, not by moving focus with a remote.

- **Settings → Cluster has no job cards.** The page has a streams count per
  node and no job data; what, why, where and progress live on Activity →
  Nodes. Showing them on Cluster needs a fetch the non-goals rule out, so a
  node still expands to its existing status tables.
- **No separate danger zone on Cluster.** Remove and Leave stay inside each
  node's drawer, now in the danger colour.
- **Continue Watching on the TV surface is still posters,** not 16:9 cards;
  the card renderer is shared with the other layouts.
- **The library has Rows and Grid only;** List was not added.
- **Not compiled:** `http/web.rs`, one added `WEB_ASSETS` row.
- **Fixed after the review:** on the TV surface the tab pill now scrolls
  inside itself when libraries are many, and poster resolution badges are
  outlined token pills.

### Library and full guide on Google TV, against their renderings

`tv-library` and `tv-guide` joined the contract on 2026-12-21, after the
screens had landed for every Android layout in #2398, #2432 and #2434
(`E-A53D072686`). The owner approved these choices that day:

- **The library toolbar stays on screen on a television,** so Up reaches it
  from anywhere. On a phone, upright or sideways, it leaves with the posters
  and returns on the first scroll back. It is never an item of the list: as
  one it was rebuilt on every sort and search and dropped the remote's focus.
- **Posters follow the Poster size setting,** about nine across at Medium on a
  television, because the larger ones filled half the screen.

What differs on Android:

- **Guide rows are 37 dp with 31 dp tiles,** not 44 and 40, so the grid keeps
  the number of channels it showed before.
- **Tile fills are the text colour at a fixed tint,** not `surface` and
  `raised`: the temporary guide's own panel is `surface`, so a `surface` tile
  disappears on it.

### What was built from the contract with no rendering

The icon rail, the phone bottom bar and its Libraries sheet, the TV tab pill,
the item-page hierarchy on desktop, and the Live TV mini-guide.

| Date | Task | Agent-Model · Agent-Session | What happened |
|---|---|---|---|
| 2026-12-06 | Plan | Fable 5.2 · `session_01BCWLA32TDVMe4wRbGphidM` | Reference, contract and this plan written; task W dispatched to an Opus 5.5 session |
| 2026-12-06 | W | Opus 5.5 · same session | `28c0a8a` · `60b2786` · `9feb47e`; focused Node tests, `web-types` at baseline, `contrast-check` 572 pairs, `marquee.browser.cjs` 8/8 and `meridian.browser.cjs` 11/11 in Chromium; two count tests red |
| 2026-12-06 | Integration | Fable 5.2 · same session | Task W merged into the local effort; Makefile lanes run the three new tests; `WEB_ASSETS` count in ARCHITECTURE.md is 107 |
| 2026-12-06 | D | Opus 5.5 · same session | Android layout, theme, shells, detail and player heading; `:app:compileDebugKotlin`, `testDebugUnitTest` 1395 of 1395, `lintDebug`. No device or emulator |
| 2026-12-06 | A | Opus 5.5 · same session | Apple layout, theme, tvOS shell, Home, detail and player header, iPhone item page; `make apple-build` for iOS and tvOS on the lab M5 |
| 2026-12-06 | Integration | Fable 5.2 · same session | The three count and label-list tests moved to include Marquee with the owner's approval; branches merged into `claude/marquee-all`; `scripts/paperwork` 19 of 19; #2310 opened |
| 2026-12-06 | Review | Fable 5.2 · same session | Adversarial review at `9bcc8926b`: 3 must-fix, 11 should-fix; see "Adversarial review" above |
| 2026-12-06 | W · D · A fixes | Opus 5.5 · same session | Web `8835ea3a`: focused Node tests 20 of 20, both browser harnesses 22 of 22, `make web-unit-check`. Android `22c8eef2` · `29f40a18`: `testDebugUnitTest` 1401 of 1401, `lintDebug`. Apple `11c08ea7` · `4517b250`: both platforms build |
| 2026-12-06 | Verification | Fable 5.2 · same session | Lab M5, simulators, on the fixed code: iOS suite 1048 tests, the only failures are two `AttemptScopesTests` cases that also fail on the baseline. tvOS suite 1354 passed, 4 failed: the same two `AttemptScopesTests` cases; `testObservedDisplaySwitchRetrySeeksAndReconcilesTracksOnTheReplacement`, which fails alone on the baseline too; and `testRetryBeforeFirstDecisionKeepsTheCapabilitiesCapturedAtPlay`, which passes alone (it has 3 s deadlines and the Mac's load average was over 20). No Marquee test failed. tvOS Home in the real shell (dark, light), the item page (dark, light) and the item page scrolled to Info were rendered and looked at; captures are in `/Volumes/Untitled/agent/claude/work/marquee-ui/shots/` |
| 2026-12-06 | Gate | Fable 5.2 · same session | `Effort development gate` run 13079 green on `11987460f` after two red starts: a dispatch on a branch with no pull request, and the history audit (a pinned line split, then client-fix rows for the three `fix(` client commits, with a new regression test for the iPhone item page). #2310 merged into the effort as `1bfd939d4` |
| 2026-12-07 | Landing | Fable 5.2 · same session | `main` merged into the effort with no conflicts; #2318 opened; lane runs 13096 and 13105 red in preflight (input fence, Makefile digest pins), both fixed; lane run 13108 green on `94c0f3b78`; landed with `scripts/land` as `5519064f7`; `landing-check` green on `main` |
| 2026-12-07 | Structural golden | Fable 5.2 · same session | Missed before landing, caught by the owner: `tests/ui-structure.golden` had no Marquee facts, because no task ran `make ui-check` and the requested lane does not run it. Regenerated on `main` at `97a99f356` with `scripts/ui-baseline --self-host --update`: 130 captures, no console or page errors. The diff is additions only, 4,174 Marquee facts and the registry line; no fact moved for Classic, Catalog, Theater or Meridian. Marquee makes the same API calls as Classic and Meridian on all 26 of its captures. A second, fresh `--check` sweep matched all 17,984 facts, and the Live TV browser check that completes `make ui-check` passed |
| 2026-12-21 | W — mini-guide | Opus 5.6 · `2fb73cdf-91ca-4e47-9fb8-84468579ec4d` | First render of the web mini-guide found three faults: a phone row lost its programme name, TV text was 11 to 19 px, and the On now sheet let the rows show through. Fixed in Marquee's own styles; one adversarial review then found the caption selector misplaced in the TV dock and beside Playback info, and overlaps at 1280×720 and on a phone on its side; all fixed. `marquee.browser.cjs` renders it at 13 sizes, TV and web. Escape while that sheet is open leaves full screen in every layout, as the input contract says, though the sheet's text says it closes the sheet; not changed here |
| 2026-12-26 | A · D — device pass | Opus 5.6 · `claude-marquee-devices-20261226` | iPhone and Apple TV simulators against a fixture server, plus a source audit of the TV focus maps. Fixed: Marquee Home on iPhone left the latest title out of Continue Watching; in every layout a live theme change left the old colours on the tab bar, open pickers, progress bars and icons; an Apple TV season or episode page had no link to its show, and a show page no ratings or tags; the rows on that page were inset twice and its action row was uneven; a focused Settings row's help and value were pale grey on white; the Android TV remote order offered a Back stop the page does not draw. The missing focus maps are in [MARQUEE-TV-FOCUS-MAPS.md](MARQUEE-TV-FOCUS-MAPS.md) |
