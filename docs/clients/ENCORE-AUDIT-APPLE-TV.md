# Encore audit findings, Apple TV — what was wrong and why

**Status:** done · **Written:** 2026-12-26 · **Audited source:** `f996df72dc8` (main after #3071) · **Finding ids:** `ATV-`

Companion to the [Encore design contract](ENCORE-DESIGN-CONTRACT.md) (the
design built from these findings) and the [UI design reference](UI-DESIGN-REFERENCE.md)
(the rules they are judged against) — this is *the evidence for Apple TV*:
every defect found in a source reading on 2026-12-26, with its cause in code
and the rule it breaks. Nothing was run on a device, so each finding is
marked confirmed in code or likely. File and line references are to the
audited commit; re-verify a symbol before relying on it. Other platforms:
[Google TV](ENCORE-AUDIT-GOOGLE-TV.md) · [Android phone and tablet](ENCORE-AUDIT-ANDROID.md) · [iPhone and iPad](ENCORE-AUDIT-IPHONE-IPAD.md).

Code-only audit of HEAD f996df72dc8. Nothing was built, run or changed. All files are under clients/apple/Sources/. Canvas is 1920x1080 and the safe rect is x 80-1840, y 60-1020. Positions are calculated from code, not measured. "Rule n" = UI-DESIGN-REFERENCE.md §3; other sections are named.

## A. THEATER vs MARQUEE HOME on tvOS

**When Theater shows** (HomeView.swift:361-376)
- Meridian always uses it.
- Standard uses it if Settings > Appearance > Home layout = Theater (default is Classic).
- Marquee is forced to Classic. The picker is replaced by "Marquee provides its own Home…" (SettingsView.swift:508-523).

**Theater hero** (TvHomeLayout.swift:21-37, 111-198)
- Subject: first movie/episode/video in Continue Watching (CW), else first Recently Added. It is removed from the CW row. It is static and does not follow focus.
- Height: minimum 540 (Standard), 360 (Meridian).
- Copy, max 900 wide, starting x=144, spacing 16:
  - eyebrow "CONTINUE WATCHING" / "NEW IN YOUR LIBRARY", 22 semibold
  - title 78 bold, 2 lines
  - episode title 26
  - "Season x, Episode y · runtime · resolution", 22
  - overview 26, 3 lines
  - buttons "▶ Resume · m:ss" and "Details", 66 high, 24 apart
- Background: backdrop, 0.18 accent wash, left-to-right black 0.88/0.55/clear, bottom fade 0.65. Meridian's scrim is 0.97/0.93/0.7, so the picture nearly disappears.
- Not actually full-bleed: it is boxed at x 80-1840 inside a clipped ScrollView.
- No progress bar, title logo or quality pills.
- The CW row (396x223 cards at Medium) peeks below: heading plus roughly 150 pt of artwork.
- Resume plays immediately. Focus arrives on the native tab bar; Down enters the hero, Down again the CW row, Up returns.

**Marquee Home** (HomeView.swift:688-769; Marquee.swift:10-29, 413-470)
- Top bar y 60-156: amber dot + "cinema" 29 bold on the left; centred capsule Home | Libraries | Live TV | Recordings | Channels | Search (tabs 66 high, 29 pt text, about 1,090 wide with all shown); 66 pt gear on the right.
- Then rows only, from y≈188. No hero, artwork background, featured title or Resume/Details.
- CW and Next Up: 400x225 cards, 40 apart, 6 pt amber progress line, title 29, detail 23 ("S1 E3 Title · 42m left"). Row titles 38 semibold, row gap 48.
- CW is y≈188-572 and Next Up ≈620-1004, so two near-identical rows fill the screen and the third row's title only just starts past 1020.
- Other rows: 217x326 posters, title and detail 23.
- Focus: first card claimed after 120 ms; each row remembers its card. Theater lacks both.

**Combining them:** feed `TvHomeLayoutPolicy.feature` into Marquee Home. Use the true edge-to-edge backdrop from `MarqueeTVDetailLayout` (Marquee.swift:654-777) with the pill over the artwork. Copy at x=80: logo or 76 pt title, 29 pt metadata, pills, amber progress, then Resume/Details. Resume gets default focus. CW row peeks beneath.

**Poster pills:** tvOS posters have no resolution pills, so the owner's wrapping-pill complaint does not reproduce here. Resolution is plain text at the end of the quiet line (Components.swift:146-153); see ATV-16.

## B. FINDINGS

**ATV-01** Home | Marquee
- See: two rows of same-size thumbnails; nothing is featured and nothing plays from a hero.
- Cause: HomeView.swift:361-376, 688-769. Rule: §3 TV table (Home). CONFIRMED-IN-CODE.
- Fix: Theater hero in Marquee, as in A.

**ATV-02** Live TV full screen | all
- See: the top and bottom shading looks like dark boxes with hard edges, with bright picture around and below them. Controls sit further in than anywhere else (x=160, about 124 up from the bottom).
- Cause: LiveTvView.swift:4734-4757 gradients never ignore the safe area; 80/48 and 80/64 pads (4449-4450, 4631-4632) are added inside it. The film player does ignore it (PlayerView.swift:1070-1083). Rule: safe area once; §4 scrims. Code CONFIRMED; appearance LIKELY.
- Fix: bleed the gradients; remove the extra pads.

**ATV-03** Every screen | all
- See: the left edge jumps between screens: Marquee Home 80, Live TV 108-120, Library/Search 144, rows-mode posters 168; Standard detail mixes 160/172 with 144.
- Cause: `screenHPad` 64 inside an inset host (Components.swift:4); DetailView.swift:1838-1969, 2239-2351; LibraryView.swift rows pad 24; LiveTvView.swift:2714. Rule: safe area once. CONFIRMED.
- Fix: one page margin of 0 inside the safe rect.

**ATV-04** Home | Marquee
- See: Binging, custom and Coming Soon rows look like another app: indented 64, titles 30 or about 48 instead of 38, tighter spacing, different focus ring.
- Cause: BingeViews.swift:1173; CustomTags.swift:366; Components.swift:970. Rule: §7 inconsistent styling. CONFIRMED.
- Fix: render through the Marquee shelf.

**ATV-05** Library | all
- See: a dense strip (title, count, View, Sort, Filter, Files, Jump to, search) with values and search hint cut off.
- Cause: LibraryView.swift:471-517; my width estimate is about 1,640 against 1,632 available, one line each. Rule: §3 toolbar. Crowding CONFIRMED; truncation LIKELY.
- Fix: title and count on one line; Sort/Show/View chips; search icon.

**ATV-06** Library | all
- See: focus lands on "View", not the first title.
- Cause: only toolbar controls exist while loading; no defaultFocus. Rule 1. CONFIRMED; the focus-map lead is real.
- Fix: claim the first (or remembered) poster on first load.

**ATV-07** Library | all
- See: Back from a poster jumps to View and a second Back leaves; from Clear filters or Retry, one Back leaves.
- Cause: LibraryView.swift:118-121; preamble 205-235 sits outside the adapter. Rule 3. CONFIRMED; lead is real.
- Fix: one Back rule for the whole screen.

**ATV-08** Library, Search, custom grids | all
- See: the focused poster's ring is shaved at the grid's top and outer edges, worst at Small and Extra Large.
- Cause: clipping ScrollView with 4-6 pt side margin against a 15-20 pt ring+scale outset. Rule: focus must not clip. LIKELY.
- Fix: scrollClipDisabled plus 24 pt inner padding.

**ATV-09** Top pill | Marquee
- See: Up from content lands on whichever tab is directly above, not the current one.
- Cause: no defaultFocus on the bar's focus section, Marquee.swift:404-405. Rules 1-2. Code CONFIRMED; landing LIKELY.
- Fix: prefer the selected tab.

**ATV-10** Home | Marquee
- See: Menu from deep in Home exits the app instead of going to the top.
- Cause: no onExitCommand on the Marquee root. Rule 3. LIKELY.
- Fix: first Menu goes to the pill, second exits.

**ATV-11** Focus styling | Marquee, mainly Light
- See: some cards ring only the artwork in white, others ring the whole card in dark ink.
- Cause: Theme.swift:435-470 and 563-599 ignore `marqueeTV`. Rule: one focus treatment. CONFIRMED.
- Fix: one Marquee card/button style.

**ATV-12** Live TV picture | all
- See: focus is only an amber outline, the same colour used for "watching".
- Cause: LiveTvView.swift:1282-1300. Rules: no accent for focus; two cues. CONFIRMED.
- Fix: white ring plus lift.

**ATV-13** Live TV | all
- See: arrival focus is left to tvOS, not the current channel.
- Cause: no default focus or initial `requestChannelFocus()` in LiveTvView.swift. Rule 1. Missing claim CONFIRMED; landing LIKELY.
- Fix: request the last-watched row when channels load.

**ATV-14** Live TV toolbar | all
- See: up to ten controls in one line with a picture showing; the count between them is squeezed.
- Cause: LiveTvView.swift:2937-2977. Rule: §3 toolbar. Count CONFIRMED; truncation LIKELY.
- Fix: On now/Guide/Recordings left, Search and More right; move picture size and guide time into More.

**ATV-15** Live TV | all
- See: text too small from the couch: station number line and synopsis 22, secondary line 21, tags and full-screen chips 19-20.
- Cause: LiveTvView.swift:852-860, 1065-1107, 3935-3963, 4563, 4703. Rule: 23 pt floor. CONFIRMED.
- Fix: raise to 23+; drop a line per row.

**ATV-16** Posters | Standard, Meridian
- See: title and detail are 22 pt; at Small (180 wide) the line cuts off and resolution goes first.
- Cause: Components.swift:146-153. Rule: 23 pt floor. Size CONFIRMED; truncation LIKELY.
- Fix: 23 pt; drop resolution from the line or put one badge on the artwork.

**ATV-17** Offloaded posters | all
- See: "N offloaded" can break onto two lines on small posters. This is the nearest tvOS match to the pill complaint.
- Cause: Components.swift:109-118, no lineLimit. LIKELY.
- Fix: icon plus count, one line, fixed size.

**ATV-18** CW cards | Standard, Meridian
- See: tinted text panels of different heights in one row.
- Cause: Components.swift:299-317. Rule: §7. CONFIRMED.
- Fix: plain copy, one title and one detail line.

**ATV-19** Settings > Poster size | Marquee
- See: changing it does nothing on Home.
- Cause: fixed 217/400, Marquee.swift:10-29. CONFIRMED.
- Fix: honour it, or say it applies to libraries.

**ATV-20** Settings > About | all
- See: Right from the category requests a target that does not exist, so it can feel dead.
- Cause: no `.focused` target for `.about`, SettingsView.swift:333-374. Rule 4. Missing target CONFIRMED; effect LIKELY.
- Fix: attach it to the first focusable row.

**ATV-21** Settings | all
- See: engineering prose, and playback handoff switches repeated on a detail page.
- Cause: PlaybackHandoffDetailsView in SettingsView.swift. Rule: §7 duplicates and prose. CONFIRMED.
- Fix: one switch, one help line.

**ATV-22** Detail | Standard, Meridian
- See: the backdrop stops at a hard right edge; episodes start wholly below the first screen.
- Cause: DetailView.swift:1838-1969; clip disabled only for Marquee (680). Rule: §4 media. Box CONFIRMED; fold LIKELY.
- Fix: use the Marquee detail layout everywhere.

**ATV-23** Detail | all
- See: a load failure shows a message with no button; loading is a lone spinner.
- Cause: DetailView.swift:812-829. Rule: error states need an action. CONFIRMED.
- Fix: focused Retry; skeleton.

**ATV-24** Detail breadcrumb | all
- See: 22 pt links whose focus is only a fill change.
- Cause: DetailView.swift:419-456, 473. Rule: two cues; 23 pt. CONFIRMED.
- Fix: 23 pt plus scale.

**ATV-25** Audiobook detail | Standard, Meridian
- See: a tiny 12 pt section heading.
- Cause: DetailView.swift:2463-2466. CONFIRMED.
- Fix: use the shared section style.

**ATV-26** Season page | all
- See: Select plays an episode; its details are reachable only by an unlabelled long press.
- Cause: Components.swift:402-405. CONFIRMED.
- Fix: visible hint or a details action.

**ATV-27** Panels | all
- See: menus slide in on the right (640 wide), but Live TV More/Layout and player More are plain centred sheets; Live TV More > Reminder actions stacks a second sheet.
- Cause: LiveTvView.swift:2780-2931; PlayerView.swift:3700-3719. Rules: §7; one Back per layer. CONFIRMED.
- Fix: use RemoteChoicePanel everywhere.

**ATV-28** Connect screen | all
- See: server rows use the system focus look, unlike other buttons; many servers plus the manual form can run off screen.
- Cause: AuthViews.swift ConnectView, `.plain` buttons, no ScrollView. Styles CONFIRMED; overflow LIKELY.
- Fix: shared style plus ScrollView.

**ATV-29** Home | all
- See: "Nothing new yet" can appear under populated Watchlist/Favorites rows; loading is a lone spinner.
- Cause: HomeView.swift:612-622, 447-449. CONFIRMED.
- Fix: test all rows; skeleton rows.

**ATV-30** Shared libraries, library groups | all
- See: Shared grids scroll their header and search away and hide Load more/Refresh at the bottom; group pages indent twice and show the instruction "Left reaches tools…".
- Cause: SharedLibrariesView.swift:421-466; LibraryView.swift:592-723. Rules: toolbar stays; §7 prose. CONFIRMED.
- Fix: reuse the corrected Library screen.

**Earlier docs still true:** double inset, episode details via long press (F06, partly), both Library focus leads. F01-F04, F09, F10 and F22 appear fixed. Live TV and player focus routing is explicit and restores well; I found no trap there in code. Chrome auto-hides after 4 s; the design rule says 5.

## C. SCREEN FACTS, Marquee on tvOS

**Library** (pushed page, no top bar)
- x=144, 1,632 wide. Fixed toolbar: name 44 bold, "416 items" 24, chips 56 high/24 pt (View, Sort, Filter, Files), "Jump to…", search field 200-320 wide.
- Optional 22 pt filter line with Clear filters/Retry.
- Rows mode (default): heading 30 + count 22, posters from x=168, spacing 18, up to 20 then "All n".
- Grid mode: spacing 18, row spacing 24. Columns: S 8, M 6, L 5, XL 5. Poster widths S180 M220 L260 XL300. Text below: title and quiet line, 23.

**Item detail**
- Backdrop fills the right 70% to the screen edge; background solid to 30%, clear by 90%; bottom fade.
- Content x=80, from 30 below the safe top, header max 1,320 wide:
  - breadcrumb 22
  - logo or title 76 bold, 2 lines
  - metadata 29 (+16)
  - pills 23, radius 6, 2 pt outline, 12 apart (+20)
  - 360x6 amber progress + label 23 (+24)
  - Resume, Start over, Watchlist, More: 66 high, 20 apart (+28)
  - "Audio X  Subtitles Y  Version Z ›": 56 high, 23 pt (+20)
  - synopsis 29, 3 lines, max 940 (+12)
- With everything present the header takes about 730 of 960, so the Episodes title (38) and card tops peek. Episode cards 396x223 at Medium. Then Info and tags; rows 48 apart. Play gets focus.

**Settings**
- Left list 360 wide, capsules: Playback, Subtitles, Appearance, Live TV & recordings, Shared libraries, Remotes & devices, Account, Help, About; checkmark on the current one.
- 28 gap, divider, right pane with bold title and form rows (name left, value right, 23 pt help).
- Moving focus in the list changes the pane. Right enters, Back returns.

**Live TV** (root page, top bar visible)
- Content from x=108, 1,704 wide. Toolbar 48 high, inset 12 more: On now | Guide | Recordings (25 pt, outlined, radius 10); "n channels · 1 tuner in use" 23; when playing, Picture Small|Medium|Large|Full; Search, Guide time, More.
- On now: list left, picture right, 24 gap. Default Large: list 620, picture 1,060x596. Medium: list 860, picture 784x441 in an 820 column. Rows 100+ high, 4 apart: number 26, name 22, programme 27, secondary 21. Below the picture: programme title 30, 2-line synopsis 22, format badges, actions, channel schedule.
- Guide: stage above (176 high with no picture; default Medium picture 512x288 makes it 304), then a grid with a 200 channel column, four half-hour slots of about 372, rows 74, red "now" line, ‹ Now › chips over the channel column. About 5-6 rows visible with the Medium picture.
- Recordings: full-width horizontal chip strip, status lines 23, then list.
- Full screen: chips 42 high at top (live/behind left, stream facts right). Bottom: LIVE + channel 26, title 56 bold, badges, detail 22, start | 620x6 white bar | end | Next 26, optional "Recording activity", then Pause, Guide, Channels, Info, More and hint "Back hides · Play/Pause pauses" 22. Guide opens a 366-high, 3-row panel at the bottom.

**Player chrome**
- Inset 20 inside the safe area (x 100-1820).
- Top-left on a 90% black full-width band that fades over 200: title 38 semibold, subtitle 29, 22 pt quality badges + playback-method badge 23.
- Bottom, on a 560 gradient: optional Skip button right-aligned; elapsed 27 | timeline 8 (14 focused, 30 knob, 48 halo) | −remaining 27; then one row of 64-high pills: back 30, back 10, Play/Pause, forward 10, forward 30 (left, 8 apart); Audio, Subtitles, Quality with their values, More, info, PiP (right).
- Down from the timeline goes to transport, Up to Skip. Back cancels a scrub or closes a panel, then hides chrome, then exits.
- Menus are the 640 right-hand panel (title 34, rows 76 high/25 pt, details 22), except More, a centred sheet.
- The Marquee contract instead asks for panel tabs beneath the scrubber.
