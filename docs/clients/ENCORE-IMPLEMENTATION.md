# Encore in Cinema — plan, ownership and delivery ledger

**Status:** in progress · **Effort:** `E-B20F24459D` · **Executes:**
[ENCORE-DESIGN-CONTRACT.md](ENCORE-DESIGN-CONTRACT.md) · **Written:**
2026-12-26 · **Source baseline:** `97fe704f67` · **Branch:**
`claude/encore-layout` · **Owner:** Claude (Fable 5.2 coordinating; Opus 5.6
agents building)

Companion to the [UI design reference](UI-DESIGN-REFERENCE.md) (the rules)
and the [design contract](ENCORE-DESIGN-CONTRACT.md) (the design) — this is
*what Cinema builds, who owns which files, and where it stands*. Read this
head, then the contract, then your task row. Encore is the fourth selectable
native layout after Standard, Meridian and Marquee, so
[MARQUEE-IMPLEMENTATION.md](MARQUEE-IMPLEMENTATION.md) §2 and
[MERIDIAN-IMPLEMENTATION.md](MERIDIAN-IMPLEMENTATION.md) §2.1, §2.3 and §3
are the precedent for every seam named here: the same registries, the same
state-lifetime rules, the same prohibitions. If a step seems to need a
changed default, a change to another layout's look, or any playback change,
stop and record it in §6 instead of improvising.

## 1. Objective

Add `Encore` as a layout choice on the Android and Apple clients, built from
the fifty renderings the owner approved on 2026-12-26, so he can use it,
compare it with the other three, and switch back. Fix at their cause the
shared defects the contract's §7 lists.

## 2. Contract — the existing entry points

Read at `97fe704f67`; re-verify each symbol against your actual base.

| Surface | Where the choice lives today | What Encore adds |
|---|---|---|
| Android | `ViewerLayout` (`Standard` · `Meridian` · `Marquee`) in [ViewerPreferences.kt](../../clients/android/app/src/main/java/tv/plurx/app/data/ViewerPreferences.kt), stored as `viewer_layout`; unknown values fall back to `Standard` | `Encore("encore", "Encore")`, offered in the existing Layout picker on phone, tablet and Google TV |
| Apple | `ViewerLayout` (`standard` · `meridian` · `marquee`) in [Models.swift](../../clients/apple/Sources/Models.swift), stored as `plurx.layout`; `TvHomeLayout` in [TvHomeLayout.swift](../../clients/apple/Sources/TvHomeLayout.swift) holds the Theater hero that Meridian uses and Standard may use | `.encore`, offered in the existing Layout picker on iPhone, iPad and Apple TV; the Theater hero drives Encore's home |
| Web | `LAYOUTS` in `crates/plurxd/src/web/core/theme.js` | Nothing. Web is outside the contract |

Carried over from Meridian and Marquee without restating them: changing
layout keeps the current route, query, filter, sort, navigation history,
selected library and any running playback session; no layout branch
instantiates its own navigation-stack subtree; no layout branch hard-codes a
colour.

Encore shares Marquee's chrome and tokens. Where code today asks "is this
Marquee?" to choose Marquee's shell, colours-on-accent or type floor, the
question becomes "does this layout use the Marquee family?" and is answered
in one place per client, so the two layouts cannot drift.

## 3. Tasks and file ownership

Both tasks work on `claude/encore-layout` in separate worktrees. They cannot
collide because no file has two owners.

| Task | Owns | Builds |
|---|---|---|
| D — Android | `clients/android/**` | Enum case, store, picker; contract §5.1 on Google TV, §5.2 on phone, §5.3 on tablet; §4 navigation; the Android rows of §7; the Google TV half of the focus maps |
| A — Apple | `clients/apple/**` | Enum case, store, picker; contract §5.1 on Apple TV, §5.2 on iPhone, §5.3 on iPad; §4 navigation; the Apple row of §7; the Apple TV half of the focus maps |
| Coordinator | This file, the contract, the audit pages, [ENCORE-TV-FOCUS-MAPS.md](ENCORE-TV-FOCUS-MAPS.md) structure, [README.md](README.md) rows, the backlog row, `docs/mockups/encore/`, `tests/client-fixes.d/` | Branch, integration, review, lane, landing |

Neither task is written blind: Android is compiled and unit-tested with the
pinned toolchain, Apple is compiled for iOS and tvOS and its focused tests
run on simulators, and each built screen is captured from an emulator or
simulator.

## 4. Non-goals

The contract's §8 applies in full. In this repository in particular: no
playback, session or start-path change; no server change; no web, Curator or
Runner work; no new theme; no change to the look or structure of Standard,
Meridian or Marquee.

## 5. Acceptance

Contract §9, proved here by the Android and Apple compile and focused tests
for the touched files (commands recorded below by each task as it runs
them), `make paperwork`, a `tests/client-fixes.d/` anchor for each §7 fix,
and captures of every §5 screen the owner can open.

## 6. Decisions and delivery ledger

- 2026-12-26 — Name `Encore`, id `encore`, chosen by the coordinator: the
  Theater home returns on Marquee's design. No collision in the repository.
  The owner asked for "a new layout with its own name"; the name is his to
  change before it lands.
- 2026-12-26 — No new theme. The renderings are drawn in Marquee's palette,
  and a copy of it under a second name would be two palettes to keep equal.
- 2026-12-26 — Web is left out. The audit covered the five native clients,
  and the web client already has a Theater layout.
- 2026-12-26 — One main-bound pull request rather than an `effort/` branch:
  the change is two native clients and documents, the size #3071 was.
- 2026-12-26 — Contract §7: navigation and focus defects in shared code are
  fixed for every layout, each in its own commit with a regression test.
  A Back rule that held only under Encore would be a patch over the fault.
- 2026-12-26 — TV tabs: at most five. `Movies` and `Shows` when the server
  has exactly one of each and nothing shared, otherwise one `Libraries` tab;
  Recordings and library channels become views inside Live TV.
- 2026-12-26 — Apple TV player: Playback info and Picture in Picture move
  into the `More` panel. This is a design proposal the owner approved in the
  renderings, not an audit finding.

### Android stage 1, 2026-12-26 (merged as `829b988234`)

Layout choice, navigation containers, poster badge and the contract's §7
Android fixes. 406 focused JVM tests pass
(`./gradlew --no-daemon :app:testDebugUnitTest --tests <patterns>` from
`clients/android`); nothing has run on a device or emulator.

- `ViewerLayout.marqueeFamily` is the one predicate for what Encore shares
  with Marquee. Encore's shell is `ui/EncoreShell.kt`, drawn through
  `MarqueeChrome`.
- A fifth shared defect was found and fixed for every layout: Back from Live
  TV's Recordings view left Live TV (GTV-08). It is in the contract's §7.
- "Any shared library" means a library actually shared with this profile,
  asked for on each visit to Home under Encore on TV; the server's feature
  flag only says the section is switched on. Until libraries load the pill
  shows `Libraries`, so a cold start can show it briefly before `Movies` and
  `Shows`.
- With Live TV off but Recordings or library channels on, the first of those
  takes Live TV's place in the TV pill; a phone's bar drops the Live TV tab.
  A server with only one kind of library shows only `Movies` or only `Shows`.
- Library channels is a page over Live TV, so opening it stops the tuner, as
  leaving Live TV already did.
- Marquee and Meridian keep their shared rail icons; distinct icons are
  Encore's (AND-28).
- Back to Home lands on Home's own first page, not on a page left open over
  it.
- Google TV cannot be emulated with what is installed: the only system image
  is a phone's. Screens are captured from the production navigation host in
  Robolectric until a television is used for the final walk.

### Apple stage 1, 2026-12-26

Layout choice, navigation containers, the single tvOS page edge, Encore's
choice sheet and popover, and the contract's §7 Apple fix. Focused suites
pass on the iPhone, iPad and Apple TV simulators (214, 214 and 228 tests);
`TVEncoreNavigationTests` drives the tvOS shell with the remote and is now a
required journey in `scripts/apple-tv-navigation-test`. Nothing has run on a
device.

- `ViewerLayout.isMarqueeFamily` is the one predicate for what Encore shares
  with Marquee. Encore's tabs and routing are `EncoreNavigation` in
  `Sources/Encore.swift`; the iOS chrome is `Sources/EncoreShell.swift`.
- The tvOS margin drift (ATV-03) comes from shared code adding 64, 24 and
  28 + 12 pt to a safe area that already insets 80 pt. Encore's pages take
  the edge from `.pageMargin()` and `EncoreMetrics`; the other layouts are
  not moved.
- With Live TV off, Recordings and library channels keep their own tvOS
  tabs, and `Movies` and `Shows` fold into `Libraries` if that would pass
  five. Until the shared-library answer arrives the pill shows `Libraries`.
- A phone's tabs never change while you navigate; a tab whose feature the
  server lacks is not shown. A compact-width iPad window gets the phone's
  bottom pill.
- Opening Channels inside Live TV releases the tuner, as leaving the Live TV
  tab already did.
- One change reaches Marquee: the tvOS top bar's accessibility name no
  longer replaces each tab's own identifier. Nothing visible changes.
- Seen in shared code and not changed: the make-a-channel event is received
  only if the Channels page already exists; the item page hides the
  navigation bar, so swipe-back may not work (IOS-09, for the iPhone stage);
  other layouts' choice panels never report dismissal on iOS.

### Google TV screens, 2026-12-26

Home (arrival and browsing), library, title page, track panel, search and
Settings under Encore on television. 415 focused JVM tests pass; captures
from the production navigation host match the renderings, with placeholder
art. Nothing has run on a television yet; the owner asked for that check on
the Hisense.

- Shared pieces: `ui/EncorePanel.kt` (the trailing side panel every Encore
  television picker uses, opening on the current value), `ui/EncoreTv.kt`
  (edge, focus, buttons, type floor), `ui/EncoreDetail.kt` (track choices and
  names). `remote/RemoteChoiceDialog.kt` opens the panel under Encore on
  television, so existing menus use it without change.
- Two more shared defects were fixed for every layout: a row returns to the
  card it was left on, and clearing a search keeps focus on the field. Both
  are in the contract's §7.
- Title page: on an episode or season, Watchlist and Favorite act on the
  whole show, because the lists hold films and shows. Go to season, Go to
  show, Favorite, tags and file details sit under `More`. Choosing the track
  the server would pick anyway clears the choice instead of pinning it.
- Panel: no Close button; Back closes it. A panel with several lists stays
  open after a choice, and Left and Right switch lists.
- Home: Continue Watching is left out when only one title is in progress,
  since the band already shows it.
- Search: a failed search leaves focus in the field; the count reads
  `First 200 results` at the server's limit.
- Settings: arrives on the Playback category and the pane follows focus;
  Diagnostics is its own page, opened from Help. The row is `Home layout`,
  not the drawn `Home: Theater`, which is not a setting. The report dialog
  and the Live TV, Sharing and Remotes settings pages keep their current
  look (GTV-26 remains there).
- Differences from the renderings on every screen: no clock in the shell, a
  gear for Settings, and a badge on 1080p titles as well as 4K.

### Google TV walk on a television, 2026-12-26

The owner asked for the Google TV check on their Hisense (Android TV 14,
1920×1080). `EncoreDeviceWalkTest` (instrumented, skipped unless started
with `-e encoreWalk true`) serves a stand-in library from the device, selects
Encore, walks the screens with real remote keys, saves a picture at every
step and logs what holds focus. It runs in the side-by-side
`capabilityProbe` identity, so the installed viewer app is never touched,
and it restores the probe app's stored data. It starts no playback unless
`-e encoreWalkPlayer true` is passed.

First sitting, at merge `901b3b2e5c` (browse screens only): 134 steps, none
failed or skipped. Held on the television: `Resume` has arrival focus on
Home and on a title page; the band follows the focused card; Back from each
of the five tab roots puts focus on that tab in the pill and a second Back
goes Home; a title page returns focus to the poster that opened it in
Movies, Shows and Search; the track panel opens on the current choice and
one Back closes it; Search keeps its results.

Seen there and handed to the Android task:

- Right from the last card of a Home row leaves the row for a control in a
  section further down the page.
- The library's A–Z jump letters are amber, which the contract keeps for
  progress and the selected destination.
- Live TV still has the earlier look (16 dp edge, small text); its Encore
  screens were not built yet at that merge.

Building the probe's test APK needs `src/debug`'s `MeridianTestActivity`
lent to the `capabilityProbe` variant and a 5 GB Gradle heap; neither is
changed in this branch.

### Apple TV browse screens, 2026-12-26

Home (arrival and browsing), library, title page, track panel, search and
Settings under Encore on Apple TV. tvOS and iOS compile; the Encore unit
suites and 19 of 20 remote-driven journeys passed on the simulator. Nothing
has run on an Apple TV.

- Shared pieces: `EncoreTVPanel.swift` (`EncoreSidePanel`; every existing
  `remoteChoicePresentation` picker uses it under Encore on tvOS),
  `EncoreTVBrowse.swift` (toolbar, grid, chips), `EncoreTVHome.swift`,
  `EncoreTVDetail.swift`, `EncoreTVSearch.swift`, `EncoreTVSettings.swift`;
  `EncoreTitleFacts.swift` and `EncoreSubtitleSettings.swift` are
  cross-platform. A page takes its first focus through `EncoreTVPageEntry`.
- Two Marquee defects were fixed for Marquee as well: a Home row is
  re-entered on the card it was left on, and a focused tab is evenly white.
  Both are in the contract's §7.
- Back goes page, then its tab, then Home, then leaves the app.
- Settings arrives on the Playback category and the pane follows focus;
  values apply when chosen, subtitle settings included. `Quick resume` and
  `Seamless quality changes` are plain names for existing stored settings.
  Pushed system pages (Live TV setup, sharing, remotes) keep their forms.
- Home leaves the featured title out of Continue Watching. Landscape cards
  carry no resolution badge. There is no genre in the facts line because
  the model has none.
- Library opens in Grid; Jump to sits in the Sort panel and Poster size in
  the View panel. Choosing in the track panel closes it.
- The watched mark is white and row headings are muted on television, so
  amber stays for progress and the selected tab.
- Open: `TVSecondaryNavigationTests/testMovieAboutReadsFinalRegionAndRestoresMovie`
  (Standard) failed once and passed three repeats on a loaded machine; the
  view it reads was refactored here, so it is rerun before review.

### Android Live TV, guide and player, 2026-12-26

Encore's Live TV (On now, Guide, Recordings, Channels), full-screen Live TV
and the player on television; Live TV and the track sheet on phones and
tablets. A 1508-test focused JVM run had two failures: a rail test that the
new switcher made ambiguous (updated) and a caption timing test that passed
on rerun under load. Nothing here has run on a device yet; the picture is
black in JVM captures.

- Shared pieces for touch: `ui/EncoreTouch.kt` (`LocalEncoreTouch`,
  `EncoreSegments`, `EncoreIconButton`, `EncoreSheet`, `encoreCovered()`).
  `EncorePanel` and `RemoteChoiceDialog` become bottom sheets on touch with
  no change at the call site. `TracksPanel` and `encoreSelection` are shared
  by the title page and the player.
- Shared defects fixed for every layout: a row's ends hold focus (seen on
  the television walk); Live TV's guide opens with focus on the programme
  being watched and Favorites keeps focus. Under Encore, Down from the pill
  now reaches the page.
- Television Live TV: the Layout choice is gone from Live TV and Channels;
  Stop is a button in On now and in full screen; the picture does not take
  focus; `Earlier` is dimmed but reachable; Search keeps the shared dialog;
  selecting a programme opens a panel on Watch or Record.
- Television player: the panel's third tab is `Quality`, not `Version`,
  because the player cannot switch files; a download shows `Report a
  problem` in place of `More`; sound sync is step rows in `More`; the
  playback information panel is unchanged.
- Phones and tablets: tapping the channel already playing goes full screen;
  the tablet guide keeps the shared preview above Encore's tiles; the phone
  guide keeps the shared one-channel schedule; the player's problem report
  moved into `More` (AND-23); the phone and tablet transport itself is
  still the shared one. On a tablet, Recordings and Channels are in both the
  rail and the switcher.
- The library's jump letters are drawn in the quiet text colour on
  television.

Second sitting, at head `3455ab5ee6` (Live TV, guide and player merged): the
walk passed with 129 steps, and again with the player step (146 steps), none
failed or skipped. Held on the television: Right at the end of a Home row
stays on the card; Live TV opens on the 48 dp edge with focus on the first
channel; the switcher reaches On now, Guide, Recordings and Channels; the
guide opens on the programme on now; the player plays the silent clip, `More`
opens the panel on its first row, one Back closes it onto `More`, Back hides
the controls and a second Back leaves, and nothing plays afterwards. The
Back rule from the five tab roots held again.

Not shown by the stand-in server: a live channel's picture, a recording in
the list, real artwork. While a title loads the player shows the shared
loading line with client and server timings; Encore does not change it.

### Apple Live TV and player, 2026-12-26

Encore's Live TV (On now, Guide, Recordings, Channels), full-screen Live TV
and the player with its More panel on Apple TV; Live TV and the player on
iPhone and iPad. Simulator only; the fixture video is black, so no capture
shows controls over a picture. New files: `Sources/EncoreLive.swift`,
`EncoreLiveTouch.swift`, `EncorePlayer.swift`.

- Shared defects fixed for every layout that has them: Back on a tab's
  first page reaches the top bar on screen (Marquee and Encore); On now and
  Guide are remembered as the Live TV view on Apple TV; Playback info no
  longer pushes the player's controls off screen.
- Choice lists can group rows under headings and show a row's value
  (`EncoreChoiceHeading`, `EncoreChoiceRow.value`).
- The details under the picture describe the watched channel, or the
  focused one when nothing plays. Encore ignores the stored Apple TV Live TV
  layout; picture size is in More, and on the picture on iPad.
- On Apple TV, Audio, Subtitles and Quality stay their own buttons as
  drawn and More holds the rest; on touch, Audio, Subtitles and Info are
  named and More holds the rest. `When this episode ends` appears only for
  episodes.
- The iPad switcher shows three views because Channels is in its top bar;
  iPhone shows four. Full-screen touch Live TV has no channel strip: Guide
  covers it. Encore does not show the `N channels. DRM-protected…` line.
- Recordings and Channels sit in Live TV's frame on Apple TV but keep their
  existing row structure.
- Journeys start on the On now view (`-plurx.liveTvView`), because Live TV
  remembers the last view.

### Android phone and tablet screens, 2026-12-26

Encore's Home, Libraries and a library, title and show pages, Search and
Settings on phones and tablets. 415 focused JVM tests pass. Nothing here has
run on a device; real insets, cutouts, TalkBack and the keyboard over Search
are untested, and font scale 1.3 and a sideways phone were checked by eye on
four pages only.

- Shared defect fixed for every layout: Home refreshes when it is returned
  to, so it shows what was watched since it was opened.
- Recent searches are new: kept on the device per server and profile, at
  most eight, saved when a result is opened, cleared by `Forget`.
- Episodes: tapping the still plays; tapping the words opens the episode's
  page. On a phone, two or more watched episodes at the start of a season
  fold into one line.
- The three secondary buttons are the first three that apply of Start over,
  Watchlist, Download, Favorite (shows only), Mark watched; `More` holds the
  rest and `Make a channel`.
- Two columns start at 840 dp of content width, so a wide phone held
  sideways gets them too. The tablet library shows eight columns.
- Settings reuses the television's rows on touch; switches are neutral, not
  amber; download settings sit under Playback; the fold setting shows only
  on devices with a hinge. `Group by` left Home and lives in Settings as
  `Home layout`. With nothing in progress, Home features the newest addition
  with `Play`.
- Amber is also used for watched ticks and the scrubber's current letter,
  following the renderings.
- The title page's download, watchlist and watched logic was pulled out for
  reuse; other layouts are meant to behave as before.

### iPhone and iPad browse screens, 2026-12-26

Encore's Home, library, title and show pages and Settings on iPhone and
iPad. 183 focused tests pass on each. Nothing was tapped: tests start from
preset state, so tapping a Settings row or toggle is not yet covered. No
real server, device or VoiceOver; larger text was captured on iPhone only.

- Home leaves the featured title out of Continue Watching. The library has
  no Genre or Quality chips: the model has no data for them. Above six
  seasons, one chip opens the season sheet.
- The third button on title and show pages is `Mark watched` when Download
  or Watchlist does not apply; `More` holds the rest, including file details
  and AI subtitles, and on a phone the show's overview.
- iPhone's page margin is 20 pt as rendered (the contract's table says 16).
- Amber: `See all` and watched ticks are neutral; switches that are on, the
  tick in a choice list and the selected season, filter and category are
  amber.
- Settings: Downloads is under Playback; Shared libraries and `Sign in
  another device` are under Account. Live TV setup, pairings, picture
  subtitles, Dolby Vision curves and Shared libraries are still the system's
  forms on Encore's background. Settings stays `restricted`, so a paired
  remote cannot change it.
- iPad: Back sits below the top bar on a title page (the sidebar button has
  the corner); no credits or `More like this`, because the model has
  neither. Swipe-back is applied under Encore only.


### Apple TV journeys on a television, 2026-12-27

The owner asked for the Apple TV check on their Apple TV 4K (tvOS 27.3,
3840×2160) and woke it for the sitting. The remote-driven journeys ran there
in a side-by-side copy of the app with its own identity, signed with the
development profile already on the build machine. The copy has no Top Shelf
extension, no app group and no link scheme, so it shares no storage with the
installed app, and the run removes it afterwards. The project overlay and
run script that build it are not part of this branch. The run reads the
installed app's version before and after, refuses to start while the
display is off and never wakes the television.

First run, at `561b9db5f2` (before the side-panel headings, the single Back
path and the empty-Home fix): 13 journeys, none failed. Second run, at
`f8d193968d` (everything above, merged with main): 15 journeys, none failed.

| Journey class | Journeys | What it holds on the television |
|---|---|---|
| `TVEncoreNavigationTests` | 1 | The top bar and the Live TV views follow the remote |
| `TVEncoreBrowseNavigationTests` | 6 | Home opens on `Resume` and the band follows focus; Home is whole, and Up and Down walk it, after another tab; a title's picker opens on the current choice; the library returns to the opened title; Search keeps its results; Settings panes apply at once |
| `TVEncoreLiveNavigationTests` | 3 | The switcher reaches the four views; On now is remembered; full-screen controls hide, open More and return to the channel |
| `TVEncorePlayerNavigationTests` | 1 | More opens on the current choice and Back restores it |
| `TVMarqueeNavigationTests` | 2 | A focused tab is evenly white (also at this television's HDR output); a Home row is re-entered on the card it was left on |
| `TVLiveNavigationTests` | 1 | Marquee Back reaches its top bar, then Home |
| `TVEmptyHomeNavigationTests` | 2 | Second run only: an empty Home has focus in Marquee and in Encore |

The installed app was unchanged after each run (0.12.0, the same build
number before and after), and the copy and its test runner were removed.
The clips are silent. No Local Network alert appeared.

Not covered there: the journeys of the other layouts beyond those listed,
playback of real media, a real server, and sound.

### Combined Apple code, 2026-12-27

After the Apple TV, Live TV and iPhone and iPad branches met, on the
simulator: 27 of 27 Apple TV journeys (the seven classes above and
`TVEmptyHomeNavigationTests`), 587 Apple TV unit tests, 605 on iPhone and
166 on iPad, none failed. `PhonePlayerTapTests` gained
`testEncoreHomeTitleAndSettingsAnswerToTaps`: it opens a title from Home,
checks the tick under Audio, Subtitles and Version, changes Download quality
in Settings, sees the row show it and puts it back. Its shared sign-in
helper now also finds Settings through Encore's profile button.

- Encore's side panel on Apple TV shows a choice's headings and values
  again and sits on the safe edge; the first merge had dropped them.
- Back from a tab's first page has one handler; the two branches had each
  added one.
- Marquee: a launch into an empty Home left nothing focused. The top bar
  now takes focus. Encore was not affected.
- iPad has unit tests only, no tap-through.

After the merge with main (which changed the binge-watching code), the
whole unit suites ran again on the simulator: 1,746 tests on iPhone and
1,724 on Apple TV, none failed.

### Phone and tablet walk on emulators, 2026-12-27

`EncoreDeviceWalkTest` gained a touch path that opens every Encore phone
and tablet page, with the real insets, a display cutout and the keyboard.
It ran on an API 37 phone emulator (1080×2400, gesture navigation), the
same phone at font scale 1.3 and a landscape tablet emulator (1280×800 dp).
It checks that nothing interactive sits under the status bar, the cutout or
the gesture bar, that the last row clears the floating bar, that touch
targets are at least 48 dp, that Search stays above the keyboard and that
Back from every destination returns Home.

First runs: 156 steps on the phone, 112 on the tablet and 147 at large
text, with the defects below failing. After the fixes: 158, 114 and 158
steps, none failed or skipped.

Fixed from the walk, for every layout (each its own commit and test): the
phone guide's channel picker and Grid button are 48 dp high and clear of
the first programme; one scheduled channel is counted as one; a touched
guide programme no longer says "FOCUSED".

Fixed from the walk, Encore only:

- The sheet's handle is drawn only; the sheet closes by Back, a tap beside
  it or a drag.
- Segments keep equal widths while their labels fit, then give longer
  labels more room, then scroll to the selected one, so no label is cut at
  large text.
- Channels opened from the Live TV switcher keeps Live TV selected on phone
  and tablet. Opened from the tablet's rail or the phone's More it is a
  page of its own. The page has no amber buttons.
- The strip behind the clock is opaque; the pinned Back and More circles
  are darker with a hairline.
- `Tags…` takes the sheet's row style; Downloads matches the other pages; a
  file without sound reads "Subtitles off · 180p".
- A Next up card names the show, then the season and episode, then the
  episode title. On a television the last two share a line.

Differences from the drawings that stay:

- A library opens in the view it was last left in; the A–Z strip appears in
  Grid. A fourth chip, Files, is kept.
- Title pages keep their rating chips, and the track line names the codec
  ("English DD+") where the drawing says "English 5.1".
- Phone Live TV has a heading with Search and More and no picture until a
  channel plays.
- Search counts "results" where the drawing says "titles".

Seen and left: the Live TV browser's status can say "1 channels"; at font
scale 1.3 one Subtitles help line is cut and `Mark watched` shrinks to fit.
Not covered: TalkBack, light themes, tablet portrait, foldables,
three-button navigation, real phones and tablets.

### Adversarial review and its fixes, 2026-12-27

One adversarial review read the whole change at `1adfb38d01`, then the
touch fixes up to `ef56ad7b8e`. It was asked to break three promises: the
other layouts are unchanged apart from §7, Encore never chosen means
nothing new runs, and every shared fix has a test that can fail.

Its blocker was process: the reviewed fingerprints of the Apple project and
the journey runner in `validation/native_receipts.py` were stale. They are
re-pinned as the last commit of the change. The lane's Apple job took 55 to
61 minutes with 41 journeys in its last eleven full runs; the journeys this
change adds fit its 120 minutes, so the limit stays.

Android, fixed for every layout (each its own commit, test and §7 row):
Back closes Recordings on a phone folded on a table; Standard keeps its
Back control on a page that was opened as a tab; a Home refresh that
cannot read Watchlist or Favorites keeps those rows; returns to Home
reload it at most every 5 seconds, and a sooner return is answered when
the time is over rather than dropped; a row's end follows the reading
direction.

Android, faults this change had brought to other layouts, put back:
Standard's Live TV page is measured again in full screen and on a folded
phone; Marquee's phone bar has its width back (only Encore's is capped).

Android, Encore only: a second quick subtitle choice is stored; the
channel list no longer pulls focus back to the playing channel; a season
never lists another season's episodes; recording activity takes focus
whenever it is open; Live TV stays clear of a sideways navigation bar;
focus stays in a panel when the chosen row goes away; the shared-library
answer survives a restart; recent searches end with the session and are
kept only once server and viewer are known; Channels from the tablet rail
is a tab of its own, so Back goes Home; a television's Next up caption is
one line; the switcher scrolls to the shown view.

Kept on purpose, in every layout's subtitle defaults: an edit made while a
save is running stays on screen and is stored, and "saved" shows when only
the status re-read fails.

Checked, no change needed: after the app is left and reopened, Back still
closes the open layer first, on a tab and on a pushed page (two new
tests). Android focused tests after these fixes: 1,716, none failed.
Without a failing-first proof: the phone bar's width and the recording
activity's focus.

Apple, fixed for every layout (each its own commit, test and §7 row): on
tvOS 17, Back on a tab's first page and an empty Home hand focus to the
top bar, and Marquee's pages know they are Marquee; a Live TV view opened
from a paired remote, or Channels in full screen, is remembered.

Apple, faults this change had brought to other layouts, put back: the
guide over the picture reaches the screen's edges, a side panel is not
clipped, the full-screen controls do not wait for a panel, and a library
keeps the system's own swipe back.

Apple, Encore only: Encore fits the tvOS 17 and iPadOS 17 container (bar
over Home, artwork to the edges, the iPad sidebar inset at once); subtitle
choices are saved one at a time; a season that cannot be read says so and
Try again asks again; marking an episode watched updates its row and the
show's Play button; a library letter can be touched twice; a newly
featured title drops the last one's logo and facts; the player's controls
end before a panel at its real width; at large text an unwatched title's
button says so.

Tests: four screen tests that only drew pictures now assert, three journey
checks that could not fail now can, and journeys no longer get a Live TV
view they did not ask for. Two journeys cover Standard: the view Live TV
opens on, and Playback info leaving the player's controls in place. The
runner's required list is 58 journeys. Three anchors that pointed at
comments point at code.

Not run: no tvOS 17 or iPadOS 17 runtime is installed. The older container
was drawn on the current system through a debug switch. There, Live TV in
full screen fails its journey in Standard as it does on main (controls
that do not hide, focus lost after a panel); that is not fixed here.

Apple suites on these fixes, at `b1650cf93b`, on simulators: the iPhone
unit suite, 1,754 tests, none failed; the iPhone tap-through test, 6 of 6;
the 58 journeys, 57 passed unsigned. The one that stores the television's
registration in the keychain fails unsigned, before these fixes too, and
passed three times signed as the lane signs it. The 58 took 77 minutes
with the build on a busy Mac. More, then Captions, in Live TV was reported
as a race; it passed every run and is left.

The Apple TV unit suite is 1,731 tests. One of them,
`AuthSessionSafetyTests.testOldHome401CannotSignOutANewLoginOrBlockItsHomeLoad`,
ran out of its 3-second wait for the first Home request in three of four
runs overnight, with this Mac's load above 300, and in one of two runs at
normal load, a run in which the classes before it also took twice as
long. Main passed three of three, but there too the test takes 2.6 to 2.9
seconds inside the suite against 0.8 alone, so the wait had no room. This
change does not touch the sign-in path it waits on. Its two waits are now
10 seconds (`1af7c241f0`); it proves an order of events, which a longer
wait does not change. Unit suites need an erased simulator after
journeys: one still signed in to the journeys' stand-in server fails
unrelated tests.

Merged with main at `c87e719c66` (one conflict: main's HDR window claim
now sits in `LibraryChannelPicture`, the picture both Library Channels
pages share): Android focused tests 1,610, the Apple TV unit suite 1,764
and the iPhone unit suite 1,788, none failed. Main's status page was over
its size rule; another effort's commit that retires two finished entries
is carried here unchanged.

The device walk gained three television steps the review asked for: Next
up cards stay equally tall under a long episode name; a playing channel
does not take focus back from a viewer who moved to another row; after
the Home key in full screen and reopening the app, Back stays in Live TV
and a second Back goes Home. The walk's server broadcasts two seconds of
the silent clip as a live channel for them. Rehearsed on an emulator: 169
steps with the player, 130 without, none failed, and each new step was
seen to fail with its condition broken. Leaving the app stops the channel,
so full screen ends by itself and the list says so on return. The run on
the Hisense is queued: the TV has refused wireless adb since 05:50 on
12-27. Its result goes in the pull request's description. The touch walk was not rerun on the changed seed data.

Seen on the emulator and left: with its screen forced to 1920×1080 the
live picture in full screen was drawn at 82% (the forced size over the
real one; the view and surface both measured the whole screen); and once,
after the emulator's decoder failed, the player crashed while closing in
`rememberFoldNight`, code this change does not touch.

### Shared libraries and Channels, 2026-12-28

Encore's shared-library and library-channel screens (contract §5.4 and §5.5;
effort `E-D748CDD69C`,
[status](../status/2026-12-28-encore-shared-channels.md)). Android and the
server change are on `claude/encore-shared-channels`; the Apple work is on its
own branches and two of its tasks were still being written when this entry was.

| Task | Builds | State |
|---|---|---|
| X0 | A shared show offers its seasons (the server says `show`) | Built, both platforms |
| A1 | Shared titles as `Item`s, artwork entry point, id guards | Built |
| A2–A7 | Android grid, Libraries, Home, title page, player chrome, Search | Built |
| A8–A10 | Google TV Channels, guide, full screen; phone and tablet Channels | Built |
| P1–P4, P6 | Apple shared items, Libraries, Home, grid, title page, Search | Built |
| P5 | Apple shared player chrome | In progress |
| P7–P9 | Apple Channels on Apple TV, iPhone and iPad | In progress |
| D1 | These documents and drawings | Written against the code above |
| J1 | Judging built screens | Android done; Apple not yet |

| Seam | Android | Apple |
|---|---|---|
| A title from another server as an `Item` with a negative id, known for one sign-in | `data/SharedItems.kt` | `SharedItems.swift` |
| Where a library page's titles come from | `ui/LibrarySource.kt` (`LibrarySource`) | `SharedLibraryItemsView` keeps its paging |
| Shared Continue Watching, shelves and search, each server read apart | `ui/SharedFeeds.kt` | `SharedShelves.swift`, `SharedSearch.swift` |
| Start, next episode and handoff, moved unchanged out of the shared details page | `ui/SharedTitlePlayback.kt` | `SharedLibraryDetailView` keeps it |
| Title page | `ui/SharedDetailScreen.kt`, `ui/EncoreDetail.kt`, `ui/EncoreTouchDetail.kt` | `EncoreSharedTitle.swift` |
| Player | `player/EncorePlayer.kt` | `EncoreSharedPlayer.swift` |
| Channel row read by Live TV and library channels | `librarychannels/EncoreLibraryChannels.kt` (and `EncoreChannelGuide.kt`, `EncoreChannelFullscreen.kt`) | `EncoreChannelRowModel` in `EncoreLive.swift` |

Two consequences of how sharing works, which no client can change: a title
page read while the other server is away has only what the card showed (and
nothing when opened cold), and a shared title is in Continue Watching only
while its server answers. The series name of a shared episode comes from the
viewer's own server (`show_title`), so it appears once that server is updated.

