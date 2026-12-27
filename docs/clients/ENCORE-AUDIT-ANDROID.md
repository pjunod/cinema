# Encore audit findings, Android phone and tablet — what was wrong and why

**Status:** done · **Written:** 2026-12-26 · **Audited source:** `f996df72dc8` (main after #3071) · **Finding ids:** `AND-`

Companion to the [Encore design contract](ENCORE-DESIGN-CONTRACT.md) (the
design built from these findings) and the [UI design reference](UI-DESIGN-REFERENCE.md)
(the rules they are judged against) — this is *the evidence for Android phone and tablet*:
every defect found in a source reading on 2026-12-26, with its cause in code
and the rule it breaks. Nothing was run on a device, so each finding is
marked confirmed in code or likely. File and line references are to the
audited commit; re-verify a symbol before relying on it. Other platforms:
[Google TV](ENCORE-AUDIT-GOOGLE-TV.md) · [Apple TV](ENCORE-AUDIT-APPLE-TV.md) · [iPhone and iPad](ENCORE-AUDIT-IPHONE-IPAD.md).

Read-only code audit; nothing was built or run. Android has three ViewerLayouts, not four: Standard, Meridian, Marquee ("Classic" is a theme; data/ViewerPreferences.kt:17). Paths are under clients/android/app/src/main/java/tv/plurx/app/. Rule "§" = UI-DESIGN-REFERENCE, "MC" = Marquee contract. CONFIRMED = CONFIRMED-IN-CODE. Widths come from arithmetic on code values, not screenshots.

## A. FINDINGS

**AND-01 · all · tab roots · Marquee, Meridian**
- See: the Back arrow on Search, Settings, Downloads, Recordings and Live TV does nothing when the page was opened from the tab bar. Live TV's "Leave" stops the channel but stays put.
- Cause: tab switches pop to the graph root (PrimaryNavigation.kt:41-45), so there is no previous entry and `popBackStackFrom` returns false (BackNavigation.kt:10). SearchScreen.kt:121, SettingsScreen.kt:144, LiveTvScreen.kt:628,636.
- Rule: §1.10, §8 Back. CONFIRMED.
- Fix: no Back arrow on a tab root; keep it on pushed pages.

**AND-02 · all · system Back from tabs · Marquee, Meridian**
- See: Back from any tab other than Home leaves the app instead of returning to Home. On Library channels it does nothing at all.
- Cause: same stack shape. LibraryChannelsScreen.kt:101 has an always-on BackHandler that calls the failing pop.
- Rule: §1.10. CONFIRMED.
- Fix: non-Home root Back selects Home; Home Back exits. Remove that BackHandler.

**AND-03 · all · player, next episode · Marquee, Meridian**
- See: start a show from Libraries, let it run to the next episode, press Back twice, and the previous episode's player reopens.
- Cause: `popUpTo("home")` (MainActivity.kt:690), but Home is not on the stack in another tab, so detail and player pairs pile up.
- Rule: §1.10. CONFIRMED.
- Fix: replace the current player, and its episode page, rather than popping to "home".

**AND-04 · all · Home · Marquee, Meridian**
- See: Home stays stale after watching something, and a failed load shows bare error text with no Retry.
- Cause: `loadHome()` runs only at launch and sign-in (AppViewModel.kt:385,418,649). Its only UI trigger is the Refresh icon in HomeTopBar, which both layouts omit (HomeScreen.kt:175-180). No pull-to-refresh exists. Error: HomeScreen.kt:198-200.
- Rule: §1.2, §1.11. CONFIRMED.
- Fix: reload on return from the player and on foreground; add pull-to-refresh and Retry.

**AND-05 · phone · item detail · all (Marquee breaks its contract)**
- See: Resume, Start over, Download, Make channel, Watchlist, Favorite and Mark watched sit in one sideways strip. Most are off-screen.
- Cause: LazyRow, DetailScreen.kt:1159-1166; the full-width variant (1153) is used only when half-folded.
- Rule: §3 Phone, MC §6 phone-detail. The earlier audit's M10 is still open. CONFIRMED.
- Fix: full-width Resume, then two or three equal secondary buttons, the rest in More.

**AND-06 · phone · Home hero · Standard, Marquee**
- See: the gold "Resume" is not a button; tapping it opens the detail page. With nothing in progress, a recently added title is labelled "CONTINUE / Resume".
- Cause: whole card clickable to `onOpenItem` (HomeScreen.kt:317,480); decorative Resume (535-543); fallback (315).
- Rule: §1.1, §1.3. CONFIRMED.
- Fix: Resume plays through the existing `onPlayFeatured`; the rest of the card opens detail. Use "New" and "View" for the fallback.

**AND-07 · phone · poster grids · all**
- See: Poster size barely works. Medium and Large look the same, and Extra large gives one giant poster per row.
- Cause: `GridCells.Adaptive(posterWidth)`, 20 dp sides, 16 dp gaps (LibraryScreen.kt:393). At 411 dp wide: S 3, M 2, L 2, XL 1. At 360 dp: S 2, M 2, L 1, XL 1. Same in SearchScreen.kt:161, RowScreen.kt:109.
- Rule: §4 (compact 2-3). CONFIRMED.
- Fix: map size to column count, phone 4/3/2/2 with tighter gaps, or drop XL on phones.

**AND-08 · phone · floating pill · Marquee**
- See: the pill does not float. Content stops at a hard edge above an empty 88 dp band plus the gesture bar.
- Cause: the inset is outer padding on the NavHost (MainActivity.kt:344-346; MarqueeShell.kt:93).
- Rule: MC §4. CONFIRMED.
- Fix: draw content edge to edge, pass the inset as list bottom padding, fade behind the pill.

**AND-09 · all · Android 15+, light appearance · all**
- See: white status-bar icons on a near-white page.
- Cause: themes.xml:9 sets `windowLightStatusBar=false`; no code changes it; targetSdk 37 forces edge-to-edge.
- Rule: §2 contrast. LIKELY.
- Fix: set bar icon appearance from the current theme.

**AND-10 · all · detail Back button · all**
- See: the arrow is always white, so it vanishes on light themes. It scrolls away with the header. With a status bar it is squeezed.
- Cause: `tint = Color.White` (DetailScreen.kt:1655). It sits in a 70 dp box with status inset plus 16 dp padding (MarqueeDetail.kt:97; SafeAreas.kt), leaving about 30 dp with a 24 dp bar.
- Rule: §2. Colour and scroll CONFIRMED; squeeze LIKELY.
- Fix: pinned 48 dp round button on a scrim, outside the list.

**AND-11 · tablet · item detail · Marquee, Standard**
- See: one long phone column. Seasons, episodes and Info stack under a 300 dp banner while the right half stays mostly empty.
- Cause: a two-pane split needs a physical vertical hinge (DetailScreen.kt:674).
- Rule: §3 Tablet. CONFIRMED.
- Fix: from about 840 dp, details left and episodes right, reusing the fold split.

**AND-12 · all · audio/subtitle line · Marquee**
- See: tapping it scrolls past every episode to the bottom, where the track list must be opened again.
- Cause: DetailScreen.kt:329-337, 579, 1427.
- Rule: MC §5 "opens the picker", §3 sheets. CONFIRMED.
- Fix: bottom sheet on phone, popover on tablet, with Audio, Subtitles and Version.

**AND-13 · phone, foldable · companion remote · all**
- See: system Back does not close the remote; it moves the hidden page behind it or leaves the app. "Close" and the title start 24 dp from the top, under the status bar.
- Cause: no BackHandler in remote/; RemoteCompanionViews.kt:72-74, and :134 uses only 24 dp padding. RemoteDeviceSettings has the same inset gap.
- Rule: §3 Phone, always dismissible. Back CONFIRMED; overlap LIKELY (Android 15+).
- Fix: Back closes the remote; add safe insets.

**AND-14 · all · resolution labels · all**
- See: the same film says "4K" on one Home row and "2160P" on another, in a different badge style.
- Cause: Common.kt:549 against MediaFacts.kt:307; Continue watching and Recently added use the second (HomeScreen.kt:344,400).
- Rule: MC §5. CONFIRMED.
- Fix: one label function ("4K", "1080p") and one badge.

**AND-15 · phone · pill under small posters · all**
- See: at Small (112 dp) the icon pill takes about 70 dp, cutting "S10 E12" to a stub. Large text leaves almost nothing.
- Cause: Common.kt:258-275; MediaFacts.kt:95-117 (13 dp icon, no maxLines). Phones do not wrap at normal text size; narrower TV cards can.
- Rule: §2 text scaling. Mechanism CONFIRMED, widths LIKELY.
- Fix: drop the icon below 140 dp, or overlay the badge on the artwork; set maxLines 1.

**AND-16 · all · detail quality pills · Marquee**
- See: "HEVC", "MKV" and "SDR" show, but Atmos and 5.1 never do.
- Cause: `detailMediaFacts` has no audio fact (MediaFacts.kt:166-175).
- Rule: §4, MC §5. CONFIRMED.
- Fix: resolution, HDR, audio, channels; codec and container move to Info.

**AND-17 · phone landscape · rail · Marquee**
- See: turned sideways, the phone gets the tablet rail. With default features, nine items need about 580 dp, so the last ones (Settings) are hidden below the fold with no hint.
- Cause: form factor is width ≥ 600 only (Layout.kt); scrolling rail (MarqueeShell.kt:236-245), no cutout inset.
- Rule: §3. CONFIRMED; cutout overlap LIKELY.
- Fix: on short windows show icons only, four destinations plus More.

**AND-18 · tablet · Home · all**
- See: "Group by" sits 32 dp from the edge while row titles and cards start at 20 dp, so headings also shift against Library.
- Cause: `mediaRowSide` returns 20 dp off TV (Layout.kt), `horizontalPadding` 32 dp.
- Rule: §1.5. CONFIRMED.
- Fix: rows use the page margin.

**AND-19 · all · Home · all**
- See: a "Group by" dropdown sits between shelves, full width on phone. The same setting is "Home layout" in Settings.
- Cause: HomeScreen.kt:409-430; SettingsScreen.kt:197.
- Rule: §5, §7.6. CONFIRMED.
- Fix: keep it in Settings only.

**AND-20 · all · episode rows · all**
- See: half-watched episodes show no progress. Tapping plays at once; there is no route to the episode's own page.
- Cause: progress only when `compact` (DetailScreen.kt:1519); click plays (519-533).
- Rule: §1.2, §1.3. CONFIRMED.
- Fix: add progress and "24 min left"; still plays, text opens the page.

**AND-21 · phone · Live TV · all**
- See: tiny controls: pause, mute, captions, info, PiP and stop at 32 dp; PiP and full screen on the picture at 30 dp; schedule rows 44 dp.
- Cause: LiveTvScreen.kt:1305, 820, 830, 1530.
- Rule: §2 (48 dp). CONFIRMED.
- Fix: three 48 dp controls plus More.

**AND-22 · tablet · Live TV toolbar · all**
- See: TV-style text buttons ("‹ Leave", "■ Stop", "⌕ Search", "★ Favorites", "Layout") in a wrapping row, under a phone top bar that already has Back, Search and Leave.
- Cause: LiveTvScreen.kt:639 draws the phone bar for every non-TV; 1689-1770.
- Rule: §1.1, §7.6. CONFIRMED.
- Fix: one bar with segmented On now / Guide / Recordings and icon actions.

**AND-23 · phone · player portrait · all**
- See: "Report a problem" is a text button in the icon row; with Next episode present it wraps to two or more lines.
- Cause: PlayerScreen.kt:2533-2538; DiagnosticReportScreen.kt:32.
- Rule: §1.1. LIKELY.
- Fix: move it into Info or Settings.

**AND-24 · all · library header · all**
- See: "120 of 840 loaded · 120 match", which reads like a debug line.
- Cause: LibraryScreen.kt:339.
- Rule: §1.3. CONFIRMED.
- Fix: "840 movies"; "37 of 840" when filtered.

**AND-25 · all · large library grid · all**
- See: no A-Z jump in Grid; only Rows has one.
- Cause: LibraryScreen.kt:351-363.
- Rule: §4. CONFIRMED.
- Fix: edge letter scrubber.

**AND-26 · all · detail loading and errors · all**
- See: every return to a detail page flashes a full-screen spinner. On failure the Back arrow is drawn over the centred error text, with no Retry.
- Cause: `produceState(null)` with no cache (DetailScreen.kt:147); shared centred Box (177-180).
- Rule: §1.11. CONFIRMED.
- Fix: show the cached item or a skeleton; top-left Back; Retry.

**AND-27 · all · Settings · all**
- See: one very long page with paragraphs and developer readings ("Last change", "Frames at the switch") inside Playback. Some choices apply at once, subtitle ones need "Save defaults".
- Cause: SettingsScreen.kt:153-189, 343-390, 561-575.
- Rule: §5 Settings, §7.7. CONFIRMED.
- Fix: category list on phone, list and detail on tablet; diagnostics to Developer.

**AND-28 · all · navigation icons · Marquee, Meridian**
- See: Live TV, Recordings and Library channels share one icon; Libraries and Shared libraries share another.
- Cause: MeridianShell.kt:174,178.
- Rule: §1.3. CONFIRMED.
- Fix: distinct icons.

**AND-29 · phone · pairing and sign-in cards · Marquee**
- See: the "Use this phone with…" card covers the tab pill.
- Cause: bottom-aligned, 18 dp padding, ignores the pill (RemoteCompanionViews.kt:76-77; DeviceSignInNearby.kt:226-227).
- Rule: §3 Phone. CONFIRMED.
- Fix: place above the pill.

**AND-30 · all · cards, metadata · all**
- See: posters give no press feedback. Detail runtime reads like a clock ("2:46:00 · Movie") while Home says "2h 46m". Corners vary: 12 dp posters, 8 dp library previews, 7 dp downloads.
- Cause: Common.kt:151 `indication = null`; DetailScreen.kt:1597; Theme.kt:247; LibrariesOverview.kt:278; DownloadsScreen.kt:231.
- Rule: §1.5, MC §3. CONFIRMED.
- Fix: ripple, one runtime format, radius tokens.

Checked and fine:
- Rotation and fold do not recreate the activity (manifest `configChanges`).
- The library toolbar collapses on phones.
- The half-folded detail page already has the full-width Resume.

## B. SCREEN FACTS (Marquee)

**Shared**
- Dark: bg #0E0F13, surface #16181D, raised #1F2128, border #2D3039, text #EEEFF2, muted #B0B3BC, accent #E8B04A with ink #16181D.
- All radii 12 dp. Type (sp): headline 26 bold, titleLarge 22 bold, titleMedium 17 semibold, bodyLarge 16, bodyMedium 14/21, labelLarge 14 semibold, labelMedium 12.
- Poster widths S/M/L/XL: phone 112/136/164/196 dp; tablet ×1.08 = 121/147/177/212.
- Phone pill: 64 dp high, 16 dp side margins, 12 dp above the nav bar, 1 dp border, 22 dp icons, 12 sp labels, active tab raised with gold ink. Default tabs: Home, Libraries, Live TV, Search, More. More is a centred dialog: Shared libraries, Recordings, Library channels, Downloads, Settings.
- Tablet rail: 88 dp, full height, surface fill, 8 dp gold dot on top, 56×32 dp active capsule, 12 sp labels, up to nine items.

**Home, phone**
- Status bar + 8 dp; no title.
- Hero: 20 dp sides, 238 dp high, 12 dp radius. "CONTINUE" 10 sp gold, title 25 sp, episode line, year/runtime/pill, 3 dp progress bar, gold Resume capsule, "Nm left".
- Shelves in server order: titleMedium at 20 dp, "View all" right in gold, cards 14 dp apart (about 2.6 visible at Medium on 411 dp), 10 dp above and below. Everything is 2:3, including Continue watching.
- Card: poster, 12 sp title (one line), 12 sp muted year or episode. The resolution pill is below the art on Continue watching and Recently added, over the top-right of the art elsewhere.
- Full-width "Group by", then library shelves.

**Home, tablet**
- No hero. Same shelves at 20 dp margin right of the rail. "Group by" is right-aligned at 32% width.

**Library, phone**
- Toolbar: Back, title 22 sp with count line 12 sp, search icon. Then a scrolling chip row (Sort, Show, Files, View), 32 dp high, 8 dp gaps.
- Grid: 20 dp sides, 16 dp column and 22 dp row gaps; cards stretch to the column. Medium = 2 columns of about 178 dp.

**Library, tablet**
- Chips share the title row (title capped at 280 dp); 32 dp sides. Medium: 4 columns at 800 dp wide, 7 at 1280 dp.

**Detail, phone**
- 240 dp backdrop fading to bg; white Back top-left. Content starts 180 dp down at 20 dp sides, 12 dp spacing.
- Order: breadcrumb (gold 12 sp), title 26 sp or logo (max 300×76), meta 14 sp, outlined pills (12 sp, 6 dp radius), sideways action strip, 48 dp selection line with chevron, full synopsis 16 sp (no line limit), ratings, tags and "Tags…", binge strip.
- Then editions; seasons as 132 dp posters in a row, or episode rows (142 dp 16:9 still, title, date and runtime, two-line synopsis, play icon); then Info.

**Detail, tablet**
- Identical single column: 300 dp backdrop, 32 dp sides, logo max 440×104, synopsis max 760 dp.

## C. RENDER FIRST

1. **Phone detail:** full-width gold Resume with time left, three equal secondary buttons, pinned round Back, "4K · Dolby Vision · Atmos · 5.1" pills, three-line synopsis, episodes with progress, tracks in a bottom sheet.
2. **Tablet detail:** two panes right of the rail: artwork, title, actions and synopsis left; season picker and scrolling episodes right.
3. **Phone Home:** artwork scrolls behind a truly floating pill; hero with a working Resume; 16:9 Continue watching cards with progress; one badge style; no "Group by"; pull-to-refresh.
4. **Phone Library:** three even columns at Medium, "840 movies" header, one chip row, A-Z scrubber on the right edge.
5. **Tablet Live TV:** one toolbar with segmented On now / Guide / Recordings and icon actions, picture beside the channel list, 48 dp controls.
