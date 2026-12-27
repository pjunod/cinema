# Encore audit findings, Google TV — what was wrong and why

**Status:** done · **Written:** 2026-12-26 · **Audited source:** `f996df72dc8` (main after #3071) · **Finding ids:** `GTV-`

Companion to the [Encore design contract](ENCORE-DESIGN-CONTRACT.md) (the
design built from these findings) and the [UI design reference](UI-DESIGN-REFERENCE.md)
(the rules they are judged against) — this is *the evidence for Google TV*:
every defect found in a source reading on 2026-12-26, with its cause in code
and the rule it breaks. Nothing was run on a device, so each finding is
marked confirmed in code or likely. File and line references are to the
audited commit; re-verify a symbol before relying on it. Other platforms:
[Apple TV](ENCORE-AUDIT-APPLE-TV.md) · [Android phone and tablet](ENCORE-AUDIT-ANDROID.md) · [iPhone and iPad](ENCORE-AUDIT-IPHONE-IPAD.md).

Source reading only: no build, no device run, no repo changes. Pixel positions are computed from code, not measured.
Paths are relative to clients/android/app/src/main/java/tv/plurx/app/. "R" = design reference section, "C" = Marquee contract section. "All" = all four layouts.

## A. FINDINGS

**GTV-01 Live TV: text too small** (All). Programme, channel and button text is 7–11 sp, about half the readable TV size. Cause: livetv/LiveTvGuideUi.kt:170-179 (title 15, primary/cell 11, secondary 10, tertiary 9, badge 8, eyebrow 7). Rule: R3 body about 14 sp. CONFIRMED-IN-CODE. Fix: 14 sp for primary and cells, 12 sp minimum elsewhere; taller rows, fewer visible.

**GTV-02 Back arrow does nothing on top-level pages** (All; root-stack rule is shared). Open Settings from the pill: focus lands on a Back arrow, and pressing it does nothing. Search's arrow is equally dead. Cause: ui/PrimaryNavigation.kt:43-47 removes Home from the stack; BackNavigation.kt:10 then returns false; ui/SettingsScreen.kt:137-144, ui/SearchScreen.kt:121. Rule: R3.1, R3.3. CONFIRMED. Fix: hide the arrow on root pages; focus the first real control.

**GTV-03 Remote Back quits the app from any non-Home tab** (All). Back on Libraries, Search, Settings or Live TV leaves Cinema instead of going Home. Cause: same stack rule; ui/MarqueeShell.kt:288-289 documents it. Rule: R3.3. CONFIRMED. Fix: Back goes content → pill → Home → exit.

**GTV-04 Library loses your place** (All). Scroll down, open a film, press Back: focus is on the Back arrow, not that poster. Cause: ui/LibraryScreen.kt:205-224. Same in "View all" rows, ui/RowScreen.kt:85-86. Rule: R3.5. CONFIRMED. Fix: save the focused item id and restore it; on first arrival focus the first poster.

**GTV-05 Search loses your place** (All). Returning from a result reruns the search, flashes the spinner and focuses the text field. Cause: ui/SearchScreen.kt:83-104, 111-115. Rule: R3.5. CONFIRMED. Fix: keep results and restore the opened card.

**GTV-06 Live TV sits outside the TV safe area** (All; also Library channels and the full-screen overlay). Content starts 16 dp from the edge, while other pages use 56. Cause: livetv/LiveTvScreen.kt:602-606, 2617; librarychannels/LibraryChannelsScreen.kt:114. Rule: 48/27 dp safe area. CONFIRMED. Fix: 48 sides, 27 bottom.

**GTV-07 Pickers do not show the current choice** (All). Sort, layout, poster-size and similar lists open on the first option with no tick on the active one. Cause: remote/RemoteChoiceDialog.kt:46-60 (selection only in accessibility data). The 600 dp max height also exceeds the 540 dp screen. Rule: R1.3. CONFIRMED. Fix: check mark, initial focus on the current choice, 480 dp max.

**GTV-08 Recordings: Back leaves Live TV** (All). Back from the Recordings segment stops the channel and leaves Live TV, or quits the app if opened from the pill. Cause: livetv/LiveTvScreen.kt:364-373 handles Back only in full screen. Rule: R3.3. CONFIRMED. Fix: Recordings → previous segment → exit.

**GTV-09 Guide: focus lost** (All). Returning from full screen, or opening the full-screen guide directly, leaves no programme focused. Cause: livetv/LiveTvGuideUi.kt:399-413; `focused` starts equal to the target, so the request never runs. Rule: R3.1, R3.5. CONFIRMED that no request is made; what the system focuses instead is unverified. Fix: request the remembered or current programme on first composition.

**GTV-10 Full-screen guide: Up jumps down, Close is unreachable from the grid** (All). Up from the first row goes to the Guide button below the panel. The grid swallows every arrow, so Close and ‹ Now › cannot be reached from it. Cause: livetv/LiveTvScreen.kt:2734; livetv/LiveTvKeyAdapter.kt:69-83. Rule: R3.2, R3.7. CONFIRMED from the grid. Fix: Up goes to the paging/Close row.

**GTV-11 Browser guide: Up skips controls** (All). Up from the first row jumps over the picture, action buttons and paging chips to the toolbar. Cause: livetv/LiveTvScreen.kt:2047. Rule: R3.7. CONFIRMED. Fix: route Up to the paging chips.

**GTV-12 Pressing Favorites throws focus into the channel list** (All, On now). Cause: livetv/LiveTvScreen.kt:2321-2330 re-requests focus whenever channels change. Rule: R3.5. CONFIRMED. Fix: request only on arrival or when the focused row disappears.

**GTV-13 Play steals focus late on shows and seasons** (All). Move down before Play resolves and focus snaps back up. Returning from an episode also lands on Play. Cause: ui/DetailScreen.kt:146-170, 1197. Rule: R3.5. CONFIRMED. Fix: reserve Play's slot from the start; skip the request once the viewer moves; restore the opened row.

**GTV-14 Title header may scroll away on arrival** (All). When Play takes focus, the page may scroll so the title moves up under the pill. Cause: the app has no scroll override; the bundled Compose class contains a TV check and a 0.3 fraction (focused item placed about 30% down). Rule: R3.6. LIKELY; check on a device first. Fix: custom bring-into-view on detail.

**GTV-15 Marking watched drops focus** (All). The button disables while saving. Same fault: Connect, Sign in and server rows. Cause: ui/DetailScreen.kt:1108-1144; ui/AuthScreens.kt:191, 272, 361. Rule: R3.1. CONFIRMED `enabled=false`; resulting jump LIKELY. Fix: use the existing `inFlight()` helper (ui/components/TvFocus.kt:63).

**GTV-16 Search buttons vanish under focus** (All). Clear and the library's Close-search remove themselves with no next focus. Cause: ui/SearchScreen.kt:141-145; ui/LibraryScreen.kt:326-332. Rule: R3.1. CONFIRMED no request; landing spot LIKELY arbitrary. Fix: send focus to the field or the search icon first.

**GTV-17 Episode rows show no progress** (All). A half-watched episode looks unwatched on TV. Cause: ui/DetailScreen.kt:1519 (phone only). Rule: R4. CONFIRMED. Fix: draw the bar on the still.

**GTV-18 No route from the season list to an episode's page** (All). Select always plays, so tracks, mark-watched and Skip are out of reach there. Cause: ui/DetailScreen.kt:516-534. Rule: R3.2. CONFIRMED for this list. Fix: a secondary "Details" stop on the row, or long-press plus a visible hint.

**GTV-19 "Audio, subtitles" line jumps down the page** (Marquee). Selecting it scrolls to Info instead of opening a picker, and Back then leaves the title. Cause: ui/DetailScreen.kt:329-337. Rule: C5 "opens the picker". CONFIRMED. Fix: open the picker over the page.

**GTV-20 Last lines of a title page are unreachable** (All). Preparation and Diagnostics text follow the last focusable control, and the wording is technical. Cause: ui/DetailScreen.kt:1312-1325. Rule: R7.1, R7.2. CONFIRMED no stop; visible only if the page already fits. Fix: move behind a "Technical details" button.

**GTV-21 Player controls hug the edges and miss the title's margin** (All; heading is Marquee). Controls use 28 dp sides and 22 bottom; the heading uses 48. Cause: player/PlayerScreen.kt:2662-2755. Rule: 48/27 safe area. CONFIRMED. Fix: 48/27 throughout.

**GTV-22 Dead Back arrow in the player title** (Marquee). It can never take focus and pushes the title to about x=104 while its pills start at 48. Cause: player/MarqueePlayerHeading.kt:74. Rule: R3.2. CONFIRMED. Fix: remove it on TV.

**GTV-23 Player: "enhancement pending" chip unreachable** (All). Cause: player/PlayerScreen.kt:2493-2498, 2550, 2685. Rule: R3.2. CONFIRMED. Fix: put it in the Up chain, or make it plain text.

**GTV-24 Settings: wall of text with focus jumps** (All). A long left column, mostly unfocusable diagnostics between switches, sits beside a short right column with empty space. Cause: ui/SettingsScreen.kt:160-163, 338-433. Rule: R5 one help line, R7.7. CONFIRMED. Fix: category list left, settings right, one help line, diagnostics on a sub-page.

**GTV-25 Settings: inconsistent saving** (All). Subtitles need "Save"; everything else applies at once. Cause: ui/SettingsScreen.kt:561, 597. Rule: R1 consistency. CONFIRMED. Fix: apply immediately.

**GTV-26 Buttons and menus with weak focus** (All). Some controls lack the app's focus ring and show only Material's faint default. Cause: raw TextButtons at ui/LibraryScreen.kt:357, 441, 448, 477 and ui/SettingsScreen.kt:90-131, 561, 590, 597; Live TV menus at livetv/LiveTvScreen.kt:1757-1793, 2763-2779. Rule: R3.4. CONFIRMED. Fix: use Tv components.

**GTV-27 Tuner errors cut off** (All). The message is appended last to a one-line 180 dp status. Cause: livetv/LiveTvScreen.kt:1718-1736. Rule: R1.11. CONFIRMED. Fix: a full-width message row with Retry.

**GTV-28 Programme sheet opens on Close** (All), not Watch or Record. Cause: livetv/LiveTvScreen.kt:1108-1136. Rule: R3.1. CONFIRMED. Fix: focus the primary action.

**GTV-29 Closing More lands on Guide** (All). Cause: livetv/LiveTvScreen.kt:2612. Rule: R3.5. CONFIRMED. Fix: remember the opener.

**GTV-30 Pill can overflow with no hint** (Marquee). With shared libraries, Live TV, recordings and channels enabled, seven tabs need about 850 dp in a 584 dp slot; it scrolls with no edge fade. Cause: ui/MarqueeShell.kt:297-332; ui/MeridianShell.kt:36-46. Rule: R3.6. Scroll without fade CONFIRMED, widths estimated. Fix: at most five tabs; fold Recordings and Channels into Live TV, Shared into Libraries.

**GTV-31 Selected Live TV tab is colour-only** (All). On now / Guide / Recordings and the recording filters differ only by amber text. Cause: livetv/LiveTvScreen.kt:1458-1479; livetv/DvrUi.kt:265-282. Rule: R2; C5 amber is for progress only (the pill's selected tab also uses it). CONFIRMED. Fix: filled selected state.

**GTV-32 Floating ring around the Live TV picture** (All). The ring grows 6% but the picture does not, leaving a gap of about 16 dp. Cause: livetv/LiveTvScreen.kt:2163-2224. Rule: R3.4. CONFIRMED in code, size computed. Fix: ring at scale 1.

**GTV-33 Misaligned edges and one-size corners** (Marquee). Shell margin is 48, page content 56, detail buttons a further 8 right of the title. Every corner is 12 dp instead of 6/8/12. Cause: ui/Layout.kt; ui/DetailScreen.kt:1152-1166; ui/theme/Theme.kt:247-255. Rule: C3, R1.5. CONFIRMED. Fix: one 48 dp margin; map the radius tokens.

**GTV-34 Loading and error title pages** (All). Back has no focus ring, nothing requests focus, and errors offer no Retry. Library first-load errors appear twice. Cause: ui/DetailScreen.kt:172-195; ui/LibraryScreen.kt:364-372. Rule: R1.11. CONFIRMED. Fix: focused Retry plus Back.

**GTV-35 Connect and Sign in** (All). Nothing is focused on arrival; errors use the accent colour; Marquee still shows the old amber ring. Cause: ui/AuthScreens.kt:110; MainActivity.kt:196-199, 340-343. Rule: R3.1, R2. CONFIRMED. Fix: focus the first field; provide the Marquee focus style at app root.

**Smaller**
- Season posters are fixed at 166 dp, about twice the 78 dp grid (ui/DetailScreen.kt:507-566).
- Library "View all" sits 8 dp from the top, and Back from a title skips the group (ui/LibraryScreen.kt:429-464).
- Shared library titles are one column of buttons with 72×108 art (ui/SharedLibrariesScreen.kt).
- Library-channel future programmes only toggle a "•" (librarychannels/LibraryChannelsScreen.kt:246-250).
- Full-screen Live TV can put 10 buttons in one non-wrapping row (livetv/LiveTvScreen.kt:2744-2781; overflow LIKELY).
- Duplicate controls: Guide ×2, Fullscreen ×2, Layout ×3, Recordings as both pill tab and segment (R5, R7.6).
- Pressing the current tab does nothing; it could scroll to top.

## B. SCREEN FACTS (Marquee, 960×540 dp)

**Shell.** Pill at y=27, 56 high. Left: 140 dp wordmark box. Right: 140 dp box with Settings circle. Tabs 48 high, 20 side padding, 17 sp. Selected: raised dark fill, amber text. Focused: white fill, scale 1.05, shadow. Content starts at y=95.
**Focus style.** 4 dp white ring + 1.5 dp dark edge + shadow, scale up to 1.06.
**Type.** 26 / 22 / 17 / 16 / 14 / 12 sp; no TV enlargement.

**Library grid.** Toolbar at y≈103 from x=44: Back 48; title 22 sp over 12 sp "N of M loaded"; search icon; chips Sort, Show, Files, View (14 sp, min 32 high, round). Grid side 56, gaps 16 h / 22 v, bottom 32, first row y≈167. Poster width Small 64 / Medium 78 / Large 94 / XL 113 → 10 / 9 / 7 / 6 columns. Medium shows two rows, ending y≈501.

**Item detail.** 300 dp backdrop with scrims. Title from y≈191 (before any scroll): 36 sp, 2 lines, or logo up to 380×64. Then, 12 gaps: meta 14 sp; quality pills 12 sp; action row (Play first, 8 dp inset); selection line 48 high, 14 sp; synopsis 16 sp, max 760 wide, uncapped; ratings; tags / binge. Below: season posters 166 wide, gap 16; episode rows with 142 dp 16:9 still, 17 sp title, 12 sp meta, 2-line 14 sp synopsis, focus scale 1.02.

**Search.** Row at y≈103: Back, text field (Select to edit), Clear. Grid as Library, top padding 20. Empty state: only "Search your library".

**Settings.** Back + "Settings" 22 sp. Two 408 dp columns, gap 32, side 56, section gap 28, row gap 14. Left: Playback, Subtitles. Right: Appearance (Layout, Theme, Appearance, Poster size, Home layout, Live TV layout). Full width below: Live TV, Sharing, Account, Help, Remotes, About, Developer. Focus scale 1.02–1.03.

**Live TV, On now.** Padding 16. Toolbar of 24 dp buttons, 11 sp: ‹ Leave, ■ Stop, On now, Guide, Recordings, 180 dp status, ★ Favorites, ⌕ Search, Layout, More. Left 59%: 16:9 picture, programme text, Fullscreen / Guide / Mute / Up next. Gap 20. Right 41%: channel rows min 48 high, 48×28 channel chip.

**Live TV, Guide.** Same toolbar. Preview picture (height = smaller of 45% of height or 48% width at 16:9) beside the focused-programme text. Paging chips ‹ Now ›. Grid: 100 dp channel column, 37 dp rows, four half-hour slots, 11 sp tiles radius 6, amber 2 dp now line, 3 dp amber edge on the watched channel.

**Player chrome.** Top: 48 side / 27 top, inert Back arrow, 24 sp one-line title at x≈104, 12 sp pills at x=48. Bottom: 28 side / 22 bottom over a fade to 90% black: 14 sp context line, synopsis up to 3 lines, timeline 24 high with 4 dp bar and 12 sp times. Left: −30, −10, Play 56 dp, +10, +30 (others 48). Right: Subtitles, Settings, Info, PiP, Report, unlabelled icons. Hides after 4 s (reference says 5). Panels: right side, max 420 dp, 24 padding.

## C. FOCUS MAP GAPS

| Screen | Arrival | Back | Return focus | Breaks |
|---|---|---|---|---|
| Libraries overview | Saved card | Quits app (tab root) | Restored | 3 |
| Library grid | Back arrow | Previous page | Back arrow | 1, 5 |
| Row "View all" | Back arrow | Previous page | Back arrow | 1, 5 |
| Shared libraries | Nothing requested on first arrival (LIKELY) | Up one level; root quits app | Opener via companion-remote key; not traced on device | 1, 3 |
| Item detail | Play, possibly late | Previous page | Play, not the opened row | 5; 6 LIKELY |
| Search | Field | Quits app (tab root) | Field; results reload | 3, 5 |
| Settings | Dead Back arrow | Quits app (tab root) | Back arrow after sub-pages | 1, 3, 5 |
| Live TV On now | Channel list | Stops channel; leaves, or quits app from the pill | Channel, favourites and search reset after opening a title | 3, 5 |
| Live TV Guide | Nothing requested | As above | Not restored after full screen | 1, 3, 5, 7 |
| Recordings segment | Not traced | Leaves Live TV | Not traced | 3 |
| Full-screen Live TV | Guide button | Closes panel → hides controls → browser | More returns to Guide | 5, 7 |
| Library channels | None in screen code | Previous page or quits app | None in screen code | 1, 5 |
| Player | First arrow or Select only reveals controls | Panel → scrub → hide → exit (matches the map) | n/a | Rule 2 (chip) |
| Connect / Sign in | None | System default | n/a | 1 |

**MARQUEE-TV-FOCUS-MAPS §3 leads (Android)**
- Library return lands on Back: REAL (GTV-04).
- Player enhancement chip unreachable: REAL (GTV-23).
- Guide return from full screen requests no focus: REAL (GTV-09).
- Opening straight into the full-screen guide requests no focus: REAL (GTV-09).
- Closing More lands on Guide: REAL (GTV-29).
- Full-screen guide Close/paging unreachable: REAL from the grid (GTV-10). Reaching them from the buttons below was not traced.
- tvOS leads: not checked, out of scope.

**No defect found:** Libraries overview cards, the binge strip on detail, and the player's Back order.
**Not read:** BingeDialogs.kt, sharing settings pages, parts of DvrUi.kt.
**Check on a device first:** GTV-14, then where focus lands in GTV-09, 15 and 16.
