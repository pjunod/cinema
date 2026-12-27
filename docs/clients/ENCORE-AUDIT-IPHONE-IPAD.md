# Encore audit findings, iPhone and iPad — what was wrong and why

**Status:** done · **Written:** 2026-12-26 · **Audited source:** `f996df72dc8` (main after #3071) · **Finding ids:** `IOS-` and `IPAD-`

Companion to the [Encore design contract](ENCORE-DESIGN-CONTRACT.md) (the
design built from these findings) and the [UI design reference](UI-DESIGN-REFERENCE.md)
(the rules they are judged against) — this is *the evidence for iPhone and iPad*:
every defect found in a source reading on 2026-12-26, with its cause in code
and the rule it breaks. Nothing was run on a device, so each finding is
marked confirmed in code or likely. File and line references are to the
audited commit; re-verify a symbol before relying on it. Other platforms:
[Google TV](ENCORE-AUDIT-GOOGLE-TV.md) · [Apple TV](ENCORE-AUDIT-APPLE-TV.md) · [Android phone and tablet](ENCORE-AUDIT-ANDROID.md).

Source audit only, at f996df72dc8. Nothing was built or run, so no finding has been seen on a device. CONFIRMED-IN-CODE means the code or its arithmetic shows it. LIKELY means check on a device.
File paths are relative to clients/apple/Sources/. "Rule" numbers are UI-DESIGN-REFERENCE sections; "contract" and "mock" are the Marquee contract and its approved renderings. Widths assume a 393 pt iPhone and an 1194x834 iPad.

## A. iPHONE FINDINGS

**IOS-01 Choice panels are wider than the phone**
- Screen: Library View/Sort/Filter/Files, plus DVR, Channels, Binge and remote-driven player and Live TV menus. Layouts: all.
- See: the panel runs about 33 pt off both sides, cutting the title and row ends. There is no dimming, and no swipe or tap-outside to close; only a "Close" row.
- Cause: RemoteNavigationViews.swift:341-355 (minWidth 460 + horizontal fixedSize), :565 (bare overlay).
- Rule: §3 Phone (sheets, always dismissible). CONFIRMED-IN-CODE.
- Fix: on iOS, present a native sheet with medium/large detents, a grabber, a checkmark on the current value and 44 pt rows.

**IOS-02 Quality pills wrap or cut off on small posters**
- Screen: any poster of an episode (Recently Added, Search); also poster captions at Small. Layouts: all.
- See: at 120 pt, "1080P" plus an HDR pill needs about 122 pt or more, so text can break inside the pill and then be clipped. On other posters the resolution pill leaves about 45 pt, so "2023  62m left" truncates.
- Cause: Components.swift:688-695 (no lineLimit, then `.clipped()`); PosterCard 86-215, one line at :193; DetailView.swift:112-132 (fixed 10 pt pill).
- Rule: contract §5; §2 Dynamic Type. No width guard CONFIRMED-IN-CODE; exact appearance LIKELY.
- Fix: never wrap pill text. Below 150 pt show one resolution pill in an artwork corner and leave the caption for the year or time left.

**IOS-03 Large and Extra Large poster sizes break the page**
- Screen: Library, Search, custom rows. Layouts: all.
- See: Large and XL give one column with half the screen empty. Small gives the same two columns as Medium, with 47 pt gaps around each poster. An XL landscape card (407 pt) is wider than the phone.
- Cause: Models.swift:479-497; LibraryView.swift:67-69, 409; SearchView.swift:16-18. Cards have a fixed width inside adaptive cells.
- Rule: §4 (2-3 compact columns). CONFIRMED-IN-CODE.
- Fix: make the setting choose columns (Small 3; Medium and Large 2), let posters fill the cell, and cap landscape cards at screen width minus 40.

**IOS-04 Four rows of buttons under Play**
- Screen: movie/episode detail. Layouts: Marquee.
- See: below Resume come two rows of paired buttons (Start over, Download, Mark watched, Make channel), then full-width Watchlist and full-width Favorite. That is about 216 pt before the track choices.
- Cause: DetailView.swift:2993-3012, 3861.
- Rule: §1.1; phone-detail mock (one row of three). CONFIRMED-IN-CODE.
- Fix: one row of three (Start over, Watchlist, Download); move the rest to a "..." menu at top right.

**IOS-05 Shows and seasons do not use the Marquee page**
- Screen: show/season detail. Layouts: Marquee.
- See: a movie has the new page; a show has the old one, with a 285 pt hero, heavy rounded title and tiny gold "ABOUT" label.
- Cause: DetailView.swift:725-734, 1419-1431.
- Rule: contract §6. CONFIRMED-IN-CODE.
- Fix: use the Marquee structure for shows: art, title, pills, "Resume S2 · E4", season picker, episode rows.

**IOS-06 The Marquee item page misses the approved look**
- Screen: movie/episode detail. Layouts: Marquee.
- See: a 221 pt image with the title entirely below it, then the full synopsis. An episode page has no row of other episodes. The mock has 310 pt art from the screen top, the title over its lower edge, a 3-line synopsis with "More", and a "Season 2" row.
- Cause: DetailView.swift:3790-3902; safe-area frame 667-683.
- Rule: §4 detail order; phone-detail mock. Structure CONFIRMED-IN-CODE; flat band beside the Dynamic Island LIKELY.
- Fix: bleed art under the status bar, overlap the title by about 84 pt, clamp the synopsis, add the season row.

**IOS-07 Back button sits on the content**
- Screen: movie/episode detail. Layouts: Standard, Meridian.
- See: the round Back button covers the breadcrumb or the poster's top-left corner.
- Cause: DetailView.swift:831-851 (x 14-58, y 8-52) over content starting at x 20, y 24 (1435-1506).
- Rule: §8 checklist. CONFIRMED-IN-CODE.
- Fix: reserve a 60 pt top bar, or use the system navigation bar.

**IOS-08 Watchlist and Favorite are missing**
- Screen: item detail. Layouts: Standard and Meridian for everything; all layouts for shows.
- See: no Watchlist or Favorite button in the phone's action area; the iPad has both.
- Cause: DetailView.swift:2971-2990 never calls `listButtons`; only the iPad branch does (2964).
- Rule: §1.5 consistency. CONFIRMED-IN-CODE.
- Fix: use the IOS-04 action row in every layout and item kind.

**IOS-09 Tab bar disappears on item pages; edge-swipe Back may too**
- Screen: item detail. Layouts: all.
- See: opening a title removes the tab bar, so changing section means backing out first.
- Cause: DetailView.swift:883-884 hides both bars; nothing in the source re-enables the pop gesture.
- Rule: §1.10; phone-detail mock keeps the bar. Hidden bar CONFIRMED-IN-CODE; lost swipe LIKELY.
- Fix: keep the tab bar; use a transparent system navigation bar.

**IOS-10 Library header crowds out the posters**
- Screen: Library. Layouts: all.
- See: a count line, text field and tiny letter index take about 140 pt permanently. "View Sort Filter Files" shares the title bar and none shows its current value.
- Cause: LibraryView.swift:239-276, 561-574.
- Rule: §1.3, §4 (visible chips), §2. Fixed header, missing values and small letters CONFIRMED-IN-CODE; squeezed title LIKELY.
- Fix: collapsing large title, system search field, scrolling chips ("Sort: Title", "Unwatched"), right-edge letter scrubber.

**IOS-11 Library rows are cut off inside the margins**
- Screen: Library, rows view (the default). Layouts: all.
- See: posters vanish 20 pt short of each edge, with scroll bars; Home rows reach the edges.
- Cause: LibraryView.swift:137, 354.
- Rule: §1.5. CONFIRMED-IN-CODE.
- Fix: put the 20 pt inset inside each row; hide the indicators.

**IOS-12 Uneven Continue Watching cards**
- Screen: Home. Layouts: all.
- See: gold-tinted caption boxes vary in height because title and detail each take one or two lines. Text reads "S2 E4  Title" and "62m left".
- Cause: Components.swift, LandscapeCard with `.accentPanel`.
- Rule: contract §4; ipad-home mock. CONFIRMED-IN-CODE.
- Fix: remove the box; one title line plus one line, "S2 · E4 · 24 min left".

**IOS-13 The tab bar changes under you**
- Screen: shell. Layouts: all.
- See: with more than five sections, Recordings, Downloads and Settings hide behind a gear found only on Home and Libraries. Opening one replaces Channels in the bar, with no Back to where you were.
- Cause: ViewerDestinationHost.swift:187-206.
- Rule: §3 (3-5 stable tabs), §1.10. CONFIRMED-IN-CODE.
- Fix: keep five fixed tabs; push these pages from a profile button on every top-level page.

**IOS-14 Cards cover the tab bar**
- Screen: any. Layouts: all.
- See: the remote suggestion card and "Review screen invitation" button draw over the tabs.
- Cause: PlurxApp.swift:247-259; only the sign-in card gets the 72 pt clearance.
- Rule: §8. CONFIRMED-IN-CODE.
- Fix: put all three in one bottom inset above the bar.

**IOS-15 Small touch targets**
- Screen: several. Layouts: all.
- See: "See All" (about 16 pt), breadcrumb links (about 20 pt), library letters and "View all", and player buttons (40x36) are easy to miss.
- Cause: Components.swift:796-808; DetailView.swift:419-430; LibraryView.swift:239-276, 345; Theme.swift:605-609.
- Rule: §2 (44 pt). CONFIRMED-IN-CODE.
- Fix: 44 pt hit areas; visible size can stay.

**IOS-16 Home feature mislabels itself**
- Screen: Home. Layouts: Standard.
- See: it always says "CONTINUE" and "Resume", even for a Next Up or Recently Added title, and tapping "Resume" opens details.
- Cause: HomeView.swift:424-428, 926, 971, 1013, 1152.
- Rule: §1.1, §1.2. CONFIRMED-IN-CODE.
- Fix: label by source; make the button play and the artwork open details.

**IOS-17 Player text crowds a landscape phone**
- Screen: player. Layouts: all.
- See: controls bring a 26 pt title, badges, date line and three-line synopsis stacked above the transport, over the lower picture. Marquee's quality pills and playback badge are absent.
- Cause: PlayerView.swift:3260-3309, 3370-3402; badge is tvOS-only at 3321-3336.
- Rule: contract §5; §4. Structure CONFIRMED-IN-CODE; amount covered LIKELY.
- Fix: compact title and pills beside Close at the top; synopsis in Info.

**IOS-18 Settings is long and repeats itself**
- Screen: Settings. Layouts: all.
- See: about 11 sections in one form. "Manage remote pairings" and "Screen invitations" open the same page; handoff toggles appear twice; library grouping is labelled "Home layout". Two subpages turn system grey.
- Cause: SettingsView.swift:320-331, 605-610, 693-745, 771-804.
- Rule: §7.6. CONFIRMED-IN-CODE.
- Fix: five or six category rows, one home per setting, themed subpages.

## B. iPAD FINDINGS

**IPAD-01 Item page is a stretched phone page**
- Screen: movie/episode detail. Layouts: all, including Marquee.
- See: no backdrop; a 90x128 poster and one 940 pt column, followed by versions, full audio and subtitle lists, Preparation and Diagnostics.
- Cause: DetailView.swift:1419-1431, 1435-1506.
- Rule: §3 Tablet (more panes), §4 (technical detail in Info). CONFIRMED-IN-CODE.
- Fix: full-width backdrop; title, pills, Play and synopsis left, poster or facts right; episodes below; technical detail in an Info side panel.

**IPAD-02 Seven equal buttons in one row**
- Screen: item detail. Layouts: all.
- See: Resume is no wider than Download or Favorite. In portrait each is about 105 pt, so "Mark unwatched" truncates and "Make channel" wraps. Download is a capsule among rounded rectangles.
- Cause: DetailView.swift:2941-2970, 3205-3215.
- Rule: §1.1. Equal sizing and mixed shapes CONFIRMED-IN-CODE; exact truncation LIKELY.
- Fix: one 280 pt gold Resume, three secondary buttons, "..." for the rest, all radius 12.

**IPAD-03 Up to eight tabs in the top pill**
- Screen: shell. Layouts: Standard, Marquee.
- See: Home, Libraries, Live TV, Recordings, Channels, Search, Downloads and Settings all compete. The sidebar repeats the same eight and lists no libraries.
- Cause: ViewerDestinationHost.swift:600-625.
- Rule: §3; ipad-home mock (four tabs, then search and profile). CONFIRMED-IN-CODE; portrait overflow LIKELY.
- Fix: four tabs, trailing Search and profile; individual libraries, Recordings and Downloads as sidebar sections.

**IPAD-04 Marquee Home has no lead**
- Screen: Home. Layouts: Marquee.
- See: a monospaced "cinema" wordmark above plain rows with 17 pt headings. Only Standard has a large feature and only Meridian a theatre feature.
- Cause: HomeView.swift:549-567, 587; Components.swift MediaRow; TvHomeLayout.swift:88-94.
- Rule: ipad-home mock (22 pt headings, 300x169 cards, "See all"). CONFIRMED-IN-CODE.
- Fix: match the mock's rows. As a proposal beyond the mock, add a theatre feature with working Play and Details.

**IPAD-05 Back button covers content in narrower windows**
- Screen: movie/episode detail. Layouts: all.
- See: in portrait and in windows under about 1,050 pt, Back sits on the breadcrumb or poster. Full-screen landscape is clear.
- Cause: DetailView.swift:831-851, 1435-1506.
- Rule: §3 (adapt continuously). CONFIRMED-IN-CODE.
- Fix: reserve a toolbar band at every width.

**IPAD-06 Choice panels float without context**
- Screen: Library and other choice menus. Layouts: all.
- See: a 460-640 pt panel appears mid-screen, away from its button, with no dimming or tap-outside dismissal. It is clipped in Slide Over.
- Cause: RemoteNavigationViews.swift:341-355, 565.
- Rule: §3. CONFIRMED-IN-CODE.
- Fix: popover anchored to the button; sheet when compact.

**IPAD-07 Settings is one wide column**
- Screen: Settings. Layouts: all.
- See: labels at far left, values at far right, about 11 sections to scroll. Help text says "on your phone".
- Cause: SettingsView.swift; category pane is tvOS-only (333-380); text at 624.
- Rule: §3 Tablet. CONFIRMED-IN-CODE.
- Fix: split view, categories left, a pane of at most 640 pt right.

**IPAD-08 Poster grids have loose gutters**
- Screen: Library, Search. Layouts: all.
- See: at Medium, 150 pt posters sit centred in 177 pt cells, so the first column misses the page margin and gaps look uneven.
- Cause: LibraryView.swift:67-69, 409; SearchView.swift:16-18.
- Rule: §3, §4. CONFIRMED-IN-CODE.
- Fix: posters fill their cells; left edge at the page margin.

**IPAD-09 Shared-library episodes use one column**
- Screen: shared libraries. Layouts: all.
- See: one episode per row across the full width; posters are always six columns when regular, ignoring window width and Poster size.
- Cause: SharedLibrariesView.swift:205-206, 406-413.
- Rule: §3. CONFIRMED-IN-CODE.
- Fix: width-based columns (2-3 for episodes) that honour Poster size.

**IPAD-10 Shows look unlike films**
- Screen: show/season detail. Layouts: all.
- See: a show has a 360 pt hero and rounded heading; a film has no hero. Seasons or episodes are a single sideways row.
- Cause: DetailView.swift:1697-1835.
- Rule: §1.5, §3. CONFIRMED-IN-CODE.
- Fix: same page as IPAD-01, with a season list beside the episode list.

**IPAD-11 No pointer or keyboard support of its own**
- Screen: all. Layouts: all.
- See: no app-defined hover response on cards, and no Command-F for search or Command-number for tabs.
- Cause: across Sources, no `hoverEffect` or `onHover`; the only `keyboardShortcut` is Escape (PlaybackInfoTouchPanel.swift:94).
- Rule: §3 Tablet. Absence CONFIRMED-IN-CODE; what the system supplies anyway LIKELY.
- Fix: hover lift on cards and buttons; Command-F, Command-1 to 4, Space to play or pause.

**IPAD-12 Layout follows size class, not window width**
- Screen: detail, shared libraries. Layouts: all.
- See: a just-regular Stage Manager window gets the same seven-button row and column count as full screen. Live TV does adapt by width (at 850 pt).
- Cause: DetailView.swift:2938-2970; SharedLibrariesView.swift:406-413; contrast LiveTvView.swift:3413.
- Rule: §3. CONFIRMED-IN-CODE.
- Fix: shared width breakpoints, for example 600, 850 and 1,100.

**IPAD-13 Live TV stacks its controls**
- Screen: Live TV while playing. Layouts: all.
- See: view segments, a second row for picture size and guide time, then a channel-count sentence, all above the content. Segments are 40 pt high.
- Cause: LiveTvView.swift:2981-3024, 3176.
- Rule: §1.1, §2. CONFIRMED-IN-CODE.
- Fix: one toolbar row; picture size in the picture's corner; count in the title.

**IPAD-14 Bare loading and error states**
- Screen: Home, item detail, custom rows. Layouts: all; also iPhone.
- See: a lone spinner on an empty page; a failed item page or custom row has no Retry.
- Cause: DetailView.swift:817-823; CustomTags.swift:445; HomeView loading state.
- Rule: §1.11. CONFIRMED-IN-CODE.
- Fix: skeletons matching the layout; Retry on every error.

## C. SCREEN FACTS (Marquee)

**iPhone Home**
- "cinema" 32 pt bold monospaced gold, username below, 44 pt gear right; 16 top, 8 bottom.
- No feature. Rows: 17 pt semibold heading, 20 side inset, 16 card gap, 12 heading gap, 10 vertical row padding, 6 between rows, 36 page bottom.
- Medium cards: poster 150 wide, landscape 270 wide. Poster radius 10 (contract 8); landscape radius 11 (contract 12).
- System tab bar, gold selection, five tabs maximum. The floating pill look appears only on iOS 26.

**iPhone Library**
- Inline title with four text buttons; fixed header of about 140 pt; 20 side padding.
- Rows view: letter groups 28 apart. Grid view: two 150 pt columns at Medium, 18 column gap, 24 row gap.

**iPhone item detail (movie/episode)**
- No tab bar. Back is a 40 pt circle in a 44 pt frame, 14 from left, 8 from top.
- 16:9 art, 221 pt. Below: 20 side padding, 16 spacing, 32 bottom.
- Order: breadcrumb; title (large title, bold) or logo up to 300x76; metadata; 13 pt pills in a sideways scroller; gold Resume (50 pt high, radius 12, "Resume · 24m left"); four secondary rows; track choices; full synopsis; ratings; tags; Info.
- Pills use TV sizing: gap 12, padding 14x6, 2 pt stroke. Mock: gap 6, padding 8x3, 1.5 pt stroke, 12 pt text.
- Mock differences: 310 pt art from y=0; Back and "..." at y=56; 28 pt title over the art; "Resume S2 · E4 · 24 min left"; three secondary buttons; one 48 pt track line; 3-line synopsis; "Season 2" row of 160x90 cards; floating tab bar.

**iPad Home**
- Same header without the gear, under the system tab pill (up to eight tabs). Same 20 inset, 17 pt headings and card widths as iPhone.
- Mock: 32 side padding, 28 between rows, 22 pt headings, 300x169 cards at 20 gap, 150x225 posters radius 8, "See all", four tabs plus 44 pt search and profile.

**iPad Library**
- Same header and toolbar; 1,154 pt usable; six columns at Medium, 177 pt cells, 150 pt posters.

**iPad item detail**
- Movie/episode: no art; 940 pt column; 90x128 poster; title-size bold heading; up to seven equal buttons at 10 gap; Media, Preparation and Diagnostics inline.
- Show/season: 360 pt hero, content overlapping by 28, one column, sideways row of children.
- No iPad item-page mock is among the renderings I compared, so this needs a new design.

## D. RENDER FIRST

**iPhone**
1. Marquee item page: full-bleed art, overlapping title, one Resume, three buttons, episode row (IOS-04, 06, 09).
2. Library: collapsing title, value chips, 2-3 filled columns, letter scrubber (IOS-03, 10, 11).
3. Sort/Filter as a bottom sheet, before and after (IOS-01).
4. Home rows: clean poster pills and even Continue Watching cards (IOS-02, 12).
5. Marquee show page with season picker and episode list (IOS-05).

**iPad**
1. Marquee item page: backdrop, two panes, clear Resume, Info panel (IPAD-01, 02).
2. Marquee Home: theatre feature above mock-sized rows (IPAD-04).
3. Shell: four tabs, search and profile, sidebar listing libraries (IPAD-03).
4. Show page: season list beside episodes (IPAD-10).
5. Settings split view (IPAD-07).
