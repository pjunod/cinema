# Encore TV focus maps — where the remote goes on every Encore TV screen

**Status:** open · **Written:** 2026-12-26 · **Applies to:** Cinema on Google
TV and Apple TV, Encore layout

Companion to the [Encore design contract](ENCORE-DESIGN-CONTRACT.md) §5.1
(the screens) and the [UI design reference](UI-DESIGN-REFERENCE.md) focus
rules — this is *the remote's path through each screen*: where focus lands on
arrival, where each direction goes from each control, what Back does, and
where focus returns. [MARQUEE-TV-FOCUS-MAPS.md](MARQUEE-TV-FOCUS-MAPS.md) is
the precedent for the format. Each task writes its half as it builds the
screen; a screen without its map is not done (contract §9).

One rule holds on every screen and is not repeated below: Back closes the
nearest layer, then leaves the page, then from a tab root moves to the tab
pill, then Home, and leaves the app only from Home (contract §4.2).

## 1. Google TV

Written from source and from JVM tests of the production navigation host, not
yet walked with a remote. "System" means the code sets nothing and Android's
focus search decides. The Encore screens' own maps join this section as they
are built.

### Shell and top pill (`EncoreShell.kt`, `MarqueeShell.kt`)

- **Tabs:** Home · Movies · Shows · Live TV · Search, then the round Settings
  control. Movies and Shows become one Libraries tab when the server has any
  other library, or one shared with it.
- **Arrival:** never. A page takes its own first focus.
- **Moves:** Left / Right walk the tabs, and Right from Search reaches
  Settings. Down from any of them goes into the page, on the control it was
  left on or its first. Up from the top of a page enters on the current tab.
- **Select:** opens the tab. Focus alone never navigates.
- **Back:** from a tab's first page, onto the current tab; from the pill,
  Home. A page that is not a tab of its own, such as Recordings, belongs to
  the tab that holds it.

### Home (`EncoreHome.kt`, `HomeScreen.kt`)

- **Arrival:** `Resume` on the title in progress, or `Play` on the newest
  addition when nothing is. With neither, the first card of the first shelf.
  Home waits for its shelves before choosing, so focus does not move later.
- **Band actions:** Resume · Details · Start over. Left / Right walk them;
  Right stops at the last. Down goes to the first shelf. Up goes to the tab
  pill (System), and Down from the pill returns to the action last used.
- **Shelves:** Left / Right walk the cards and stop at both ends. Up / Down go to the next shelf, on
  the card it was left on, or the first card on screen if that one has
  scrolled away. Up from the first shelf goes to `Resume` and the full band.
  `View all` is reached with Up from its own shelf, and Down returns to the
  shelf. The Shortcuts row is a shelf of tiles and moves like one. `Customize
  Home` is the last stop, one Down below the last shelf.
- **Band while browsing:** its words follow focus at once. Artwork and the
  file's facts wait 250 ms; nothing plays.
- **Select:** a card opens its title page. Resume and Start over play.
- **Return:** the card, or the band action, that opened the page.
- **Shared titles:** they sit in Continue Watching among your own and move as
  any card. `Resume` and `Start over` on a featured shared title start it. A
  title whose server answers late takes neither focus nor the band.

### Libraries page (`LibrariesOverview.kt`)

- **Arrival:** the last-opened library's card.
- **Cards:** Left / Right walk them, your libraries then shared ones. Up goes
  to the tab pill. Down goes to the focused card's titles underneath, or to
  `Try again` when its server cannot be reached.
- **Try again:** focus stays on that library's card while the answer comes.
- **Back:** to the tab pill.
- **Return:** the card or poster that was opened.

### Library (`EncoreLibrary.kt`, `LibraryScreen.kt`)

- **Arrival:** the first poster. While titles load, focus waits on Find a
  title, or on Back when the library is not a tab. Moving off that control
  first ends the arrival. A library that cannot load arrives on `Try again`.
- **Toolbar:** Find a title · Sort · Show · Files · View. Left / Right walk
  it and stop at both ends. Down enters the posters (System). Up goes to the
  tab pill (System).
- **Find a title:** opens a field in the title's place and takes focus to it.
  Select types; until then Left and Right leave the field. The same control,
  now Close search, closes it and keeps focus.
- **Posters:** System. Up from the top row reaches the toolbar.
- **Return:** the poster that was opened, scrolled into view. If it has gone,
  the one now in its place.
- **A shared library:** the toolbar has no `Files`, and `Sort` only when the
  server offers more than title order. A filter that matches nothing arrives
  on `Show all`. There is nothing under the last row unless a later page
  failed; then `Try again` is there, and the titles it brings take focus.

### Title page (`EncoreDetail.kt`, `DetailScreen.kt`)

- **Arrival:** `Resume` or `Play`, in the page's first frame. A show or season
  shows `Play` while the server is asked which episode is next; the label
  changes and focus does not. A title with nothing to play arrives on More. A
  page that cannot load arrives on `Try again`.
- **Actions:** Resume or Play · Start over · Watchlist · More, with Skip
  episode before More while a binge plan is active. Left / Right walk them and
  stop at both ends. Up goes to the tab pill (System). Entering the line from
  above or below returns to the action last used.
- **Audio, subtitles and version line:** Down from the actions. Select opens
  the side panel with the three lists.
- **Season's episodes, or a show's seasons:** Down from the line. The row is
  entered on this episode, or on the one Play means, and afterwards on the
  card it was left on. Up returns to the line. Other editions are the next row
  down. The header stays unless a row below needs the room.
- **Select:** a card opens its own title page. The episode whose page this is
  returns focus to Resume or Play.
- **More:** Mark watched · Favorite · Go to the season or show · File details,
  as a side panel; tags follow on a film or show. Marking watched returns
  focus to More. File details is a second panel, and Back from it returns to
  More.
- **Return:** the card that opened another page.
- **A shared title:** `Resume`, `Start over`, `Mark watched`, `More`; `More`
  holds `Mark watched` again and `Go to` the season or show. While its server
  is away or cannot play it, the main action is `Try again` and takes focus;
  there is no `Start over` and no selection line, and `Mark watched` is there
  only when the page was read. Back returns to the card.

### Side panel (`EncorePanel.kt`)

Every Encore picker on a television: Sort, Show, Files, View, a
setting's value, and the title page's tracks.

- **Arrival:** the ticked current choice.
- **Moves:** Up / Down walk the choices.
- **Panels with several lists** (`Audio · Subtitles · Version`): Left / Right
  move to the next list, on its ticked choice, and stop at both ends. Up from
  the first choice reaches the current list's name; Left / Right there change
  the list, and Down returns to its ticked choice. A list with nothing in it
  says so and holds focus on its name.
- **Select:** makes the choice. A plain list then closes; a panel with several
  lists stays open.
- **Back:** closes the panel, once, from anywhere in it.
- **Return:** the control that opened it.

### Search (`SearchScreen.kt`)

- **Arrival:** the field. Coming back to an answered search arrives on the
  poster that was opened.
- **Line:** the field, then Clear while there is a query, then the count. Select types
  in the field; until then every direction leaves it. Right goes to Clear,
  Down to the results (System), Up to the tab pill (System).
- **Clear:** empties the field and moves focus to it.
- **Results:** System. Up from the top row reaches the line.
- **A search that failed:** focus stays on the field, because the viewer may be
  typing. Down reaches `Try again`, which returns focus to the field.
- **Return:** the poster that was opened, with its results. A new query
  forgets it.
- **Shared libraries:** their results join after yours and move nothing
  already drawn. With no results anywhere, focus stays in the field.

### `View all` rows (`RowScreen.kt`)

- **Arrival:** the first poster, waiting on Back while the page loads.
- **Return:** the poster that was opened.
- **Moves:** System.

### Settings (`EncoreSettings.kt`, `SettingsScreen.kt`)

- **Arrival:** the first category, Playback.
- **Categories:** Up / Down walk them and the pane follows focus. Right or
  Select enters the pane, on the row last used there or its first. Right from
  a category with nothing to set, such as About, does nothing. Up from the
  first goes to the tab pill (System).
- **Pane:** Up / Down walk the rows. Left goes to the category on screen,
  whichever is nearest. Entering from the tabs does the same.
- **Select:** a switch changes in place. A value opens the side panel. A row
  with only an arrow opens a page or asks a question in the side panel.
- **Return:** the row that opened the panel or the page.

### Diagnostics (`EncoreSettings.kt`)

- **Arrival:** the first block of facts. Up / Down walk the blocks, and the
  page scrolls with them. The one action, timing on-device captions, comes last.
- **Return:** Back goes to Help, on Diagnostics.

### Setup check (`setupcheck/SetupCheckScreen.kt`, `SetupClipView.kt`)

- **List:** arrives on the first check. Up / Down walk the sound checks, the
  picture checks, then the facts under This device, and the page scrolls with
  them. Up from the first goes to the tab pill (System). Left / Right do
  nothing. Select opens the check. Back goes to Help, on Setup check.
- **A check:** arrives on Play. A check this device cannot play has no Play and
  arrives on `Next check`. Left / Right walk the buttons, and Down goes to the
  last answer and what the device reported, when there is one. Back goes to the
  list, on that check.
- **The clip:** starts on Play only, with nothing over it. An arrow or Select
  brings up Pause and Stop, on Pause; Left / Right move between them. Over a
  picture they go after four seconds while it plays. Play/Pause works
  throughout. The skip keys do nothing, because only a whole clip can be
  answered. Back hides the buttons, or with none leaves the clip for the check,
  on Play. Nothing is recorded.
- **The question:** arrives on `Not sure`, between the two answers, so a press
  too many claims neither. Left goes to what was expected, Right to what was
  wrong, then `Play again`. Back goes to the list without an answer.
- **An answer:** arrives on `Next check`, or `All checks` after the last.

### Live TV, On now (`EncoreLiveTv.kt`, `LiveTvScreen.kt`)

- **Arrival:** the channel being watched, or the first one, scrolled into view.
  A server with no channels to list arrives on `Try again`.
- **Switcher line:** On now · Guide · Recordings · Channels, then Favorites ·
  Find a channel · More. Left / Right walk it and stop at both ends. Entering
  it from above or below lands on the open view. Up goes to the tab pill,
  Down into the page.
- **Channels:** Up / Down walk the list, which keeps clear of the bottom edge.
  Up from the first goes to the open view's name. Left goes to the first
  action under the picture, whichever row it started from.
- **Actions under the picture:** Full screen · Record · Stop while a channel
  plays, or `Watch` when none does. Left / Right walk them. Right from the last
  returns to the channel the list was left on. The picture itself never takes
  focus.
- **Select:** a channel starts it and focus stays on its row. The channel
  already playing goes to full screen. Favorites filters the list and keeps
  focus. More opens the side panel.
- **Return:** from full screen, the channel that was playing there.

### Live TV, Guide (`EncoreLiveTv.kt`, `LiveTvGuideUi.kt`)

- **Arrival:** the programme being watched, or the first channel's current one.
- **Grid:** Left / Right walk a channel's programmes, with the channel itself at
  the left. Up / Down go to the next channel at the same time of day, and that
  time is kept while moving through longer or shorter programmes. The focused
  row stays clear of the bottom edge.
- **Earlier · Now · Later:** Up from the first channel arrives on Now. Left /
  Right walk the three; one with nowhere to go is dimmed and stays in reach.
  Select moves the window and keeps focus. Down returns to the programme the
  grid was left on, or to one at that time in the new window. Up goes to the
  open view's name.
- **Select:** a programme opens the side panel on `Watch` when it is on now and
  on `Record` when it is not. A channel's name starts the channel.
- **Return:** the programme that opened the panel.

### Live TV, Recordings (`DvrUi.kt`)

- **Arrival:** the first row, once the list has loaded.
- **Lists:** Saved · Upcoming · Needs attention · Series rules, and the rest, on
  one line under the switcher. Left / Right walk it. Select changes the list
  and keeps focus on its name; Down enters the list on its first row. Up goes
  to `Recordings` in the switcher.
- **Rows:** Up / Down walk them. Right goes to the row's own action, such as
  Cancel; Down from there goes to the next row's action. Left returns.
- **Select:** a recording opens its page. A series rule opens its choices in
  the side panel.
- **Back:** returns to the view it was opened from.
- **Return:** the row that opened the page or the panel.

### Live TV, Channels (`librarychannels/EncoreLibraryChannels.kt`)

- **Arrival:** the channel being watched, else the one last left, else the
  first that can play. While loading, and with no channels, focus stays on the
  view switcher.
- **Switcher line:** as On now, then `View` (On now or Guide), `Favorites` and
  More (`Stop`, `Refresh channels`).
- **Channels:** Up / Down walk the list; Up from the first goes to the open
  view's name. Left goes to the buttons under the picture, and Right from the
  last of them returns to the row. A channel that is not ready takes focus and
  says why.
- **Buttons:** `Watch` or `Full screen`, `Watch from start` while a channel
  plays, `Favorite`.
- **Select:** a row joins that channel; the channel already playing fills the
  screen.
- **Cannot play:** Select lands on `Try again`; Right to `Open <title>`; Down
  to the row.
- **Guide:** Live TV's grid and paging line. The programme being watched
  returns to it; any other opens a panel on its first choice: `Play now` (on
  now: `Watch <channel>`, then `Watch from start`), then `Watch <channel>` and
  `Open <title>`. Back closes it onto the cell.
- **A server with no live television:** there is no switcher, because Channels is
  the only view. Up from the first channel, and Down from the tab pill, go to the
  first of the page's actions; with no channels yet, focus arrives on `More`.
- **Back:** returns to the view Channels was opened from.

### Channels, full screen (`EncoreChannelFullscreen.kt`)

- **Arrival:** `Pause`, with the controls on screen; they hide after a few
  seconds unless paused or something is open.
- **Controls:** `Pause` (`Resume live`) · `Watch from start` · `Guide` ·
  `Channels` · `More`. Left / Right walk them. Up reaches the bar, which shows
  the time and cannot be moved.
- **Controls hidden:** Up and Down change channel, skipping those that are off
  or not ready; Left, Right and Select only show the controls. Play/Pause works
  throughout.
- **More:** previous and next channel, favorite, `Stop`, `Report a problem`.
- **Back:** closes the guide or panel, then hides the controls, then returns
  to the page on the channel's row, still playing.

### Live TV, full screen (`EncoreLiveTv.kt`)

- **Arrival:** Pause, with the controls on screen. They hide after 4 seconds
  without a key, unless the channel is paused or something is open.
- **Controls:** Pause · Stop · Guide · Channels · Info · More. Left / Right walk
  them and stop at both ends.
- **Controls hidden:** any direction or Select only shows them, on Pause. No
  direction changes the channel. Play/Pause works throughout.
- **Guide:** covers the lower half and arrives on the programme being watched.
  It moves as the Guide page does.
- **Select:** Info opens playback information, More the side panel.
- **Back:** closes the guide or the panel; then hides the controls; then
  returns to the page.
- **Return:** the control that opened the guide, the information or the panel.

### Player (`EncorePlayer.kt`, `PlayerScreen.kt`)

- **Arrival:** Pause, with the controls on screen.
- **Controls:** 30 and 10 seconds back and forward around Pause, then
  Subtitles · Audio · Info · More. Left / Right walk them and stop at both
  ends. Up goes to the timeline.
- **Timeline:** Left / Right move a preview; Select goes there and Back forgets
  it. Down returns to Pause. Up goes to Skip intro or Skip credits when one is
  offered.
- **About:** Down from any control goes to the `About` handle under them, and
  focus on it opens the shelf: the title, its facts and its synopsis, which take
  no focus. `Start over` is beside the handle while the shelf is open and the
  length is known; Left / Right stay on the shelf. Up, Select on the handle, or
  Back returns to the control the viewer came from, which closes it. The
  controls do not hide under it, and they never come back onto the handle.
- **Controls hidden:** any direction or Select only shows them. Play/Pause and
  the skip keys work throughout.
- **Subtitles, Audio, More:** open one side panel, `Audio · Subtitles · Quality ·
  More`, on the list the control names. It moves as the side panel above does,
  and the picture stays in view beside it. Rows are chosen in place.
- **Info:** opens playback information, which Back closes.
- **Back:** closes the panel; then hides the controls; then leaves the player.
- **Return:** the control that opened the panel. Leaving the player returns to
  what started it.
- **A download** has no server to change anything on: its line ends in Report a
  problem.
- **A failure** arrives on its first action. Left / Right walk the actions, and
  Back leaves.
- **A shared title:** the same controls without `Info`. A start that takes a
  while arrives on `Stop`. A drop-out arrives on `Try again`, with `Close`
  beside it; the place is kept. Back leaves to the title page.

## 2. Apple TV

Every screen below is walked with the remote by a journey in
`clients/apple/UITests/TVEncoreBrowseNavigationTests.swift` or
`TVEncoreNavigationTests.swift`. A screen without a map here keeps its Marquee
map.

### 2.1 Top bar

Source: `MarqueeTVTopBar` in `clients/apple/Sources/Marquee.swift`, with the
tabs from `EncoreNavigation.televisionTabs`.

```
┌ cinema ────── [ Home | Movies | Shows | Live TV | Search ] ────── (gear) ┐
└ or, with any other or any shared library ─ [ Home | Libraries | Live TV | Search ] ┘
```

- **Arrival:** focus belongs to the page. The bar takes it only when the page
  has nothing to focus.
- **Left / Right:** walk the tabs. Right from Search reaches Settings; Left
  from Settings returns to the pill.
- **Up from the page:** the tab the viewer is on, wherever the focused control
  was (ATV-09).
- **Down:** the page's own entry point.
- **Select:** opens the tab and moves focus into its page. Moving focus along
  the tabs opens nothing.
- **On a pushed page** the bar is gone and the page has the full height. Back
  pops the page and the bar returns.
- **Back:** from a tab's page, the tab the viewer is on; from there, Home with
  focus on its tab; from Home's tab, out of the app.

### 2.2 Live TV header

Source: `encoreHeader` in `clients/apple/Sources/LiveTvView.swift`, drawn with
`EncoreLiveSwitcher` in `clients/apple/Sources/EncoreLive.swift`.

```
[ On now | Guide | Recordings | Channels ]  12 channels      [Search] [More]
```

- **Arrival:** never here. Select or Down on the Live TV tab goes to the first
  content of the open view: the watched channel's row, the current programme,
  the Recordings filter, or the first channel's programme.
- **Left / Right:** walk the views, then Search and More. Those two act
  on the tuner's channels: Recordings shows neither, and Channels shows its own
  Layout instead.
- **Up:** the Live TV tab.
- **Down:** the open view, from any control.
- **Select:** On now and Guide open and take focus into their content.
  Recordings and Channels open and keep focus on their name, so Right still
  walks the header. More opens the side panel on its first or current choice.
- **Back:** closes the side panel first, onto More. Otherwise the order below.

Back order inside the tab: close the open panel; from Recordings or Channels,
the view they were opened from (On now when opened from elsewhere); from On now
or Guide, the Live TV tab; from the tab, Home.

### 2.3 Home

Source: `clients/apple/Sources/EncoreTVHome.swift`.

```
[ Resume ]* [ Details ] [ Start over ]        the band, full height
Continue Watching   [card] [card] [card] …
the other rows      [card] [card] [card] …
```

- **Arrival:** `Resume`, or `Play` when nothing is in progress. A Home with no
  titles, or one that did not load, arrives on its one button.
- **Down from the actions:** the row's first card, or the card it was left on.
  The band shrinks and shows whichever card focus rests on.
- **Left / Right:** along the actions or the row. They stop at both ends.
- **Up / Down between rows:** the card that row was left on.
- **Up from the first row:** `Resume`, and the band grows back, however quickly
  the presses follow each other. When Home could not refresh, `Retry` is
  between the two. **Up from the actions:** the Home tab.
- **Select:** an action does what it says; a card opens its title. A title that
  is not in the library yet takes focus and opens nothing.
- **Return from a title:** the control or card that opened it.
- **Shared titles:** they are cards in Continue Watching; one that arrives
  late moves neither the focused card nor those before it.

The Libraries page starts with `Group by`, then a shelf per library, each with
`See All` beside its title. `Group by` and every `See All` are stops of their
own: from any card, however far along, Up reaches that shelf's `See All` and
Down the next shelf's. Up from the first `See All` is `Group by`, and Up again
the tab, with `Retry` between the two when the page could not refresh. The page
arrives on your first library's `See All`, or on the one of yours last used.
With only shared libraries there is no `Group by`.
It shows a shelf per shared library after your own; an unreachable server is one notice with `Try again`, reached with Up and Down
like any row.

### 2.4 Library

Source: `encoreToolbar` in `clients/apple/Sources/LibraryView.swift`, with
`EncoreTVToolbar` and `EncoreTVGrid` in `EncoreTVBrowse.swift`.

```
Movies  840 movies      (search) [Sort: Title] [Show: All] [Files: On disk] [View: Grid]
[poster]* [poster] [poster] …
```

- **Arrival:** the first title. An empty or failed library arrives on its one
  button.
- **Left / Right:** along the toolbar, or along the row of titles.
- **Up from the first row:** the toolbar, which never scrolls away. **Up from
  the toolbar:** the library's tab.
- **Down from the toolbar or the tabs:** the title last focused.
- **Select on Search:** the television's keyboard; closing it, with Back too,
  keeps what was typed. **On another chip:** the side panel (§2.6), on what the
  chip says. Sort also holds `Jump to`, and View holds `Poster size`.
- **Return from a title:** its poster, where it was on the screen.
- **A shared library:** no `Files` and no `Jump to`; `Sort` offers what the
  server returned. A library that cannot be reached arrives on `Try again`; a
  later page that fails adds `Try again` under the titles.

### 2.5 Title page

Source: `clients/apple/Sources/EncoreTVDetail.swift`.

```
Show / Season
[ Resume ]* [ Start over ] [ Watchlist ] [ More ]
Audio English 5.1 · Subtitles Off · Version 4K  ›
Episodes   [card] [card]* [card] …
```

- **Arrival:** `Resume` or `Play`, from the first frame and after the page has
  loaded. A title that cannot be played arrives on `More`; a page that did not
  load arrives on `Try again`.
- **Down:** the actions, the selection line, then the season's episodes, on the
  episode this page is about. **Up** retraces it, and from the actions reaches
  the show and season links.
- **Left / Right:** along the actions, the links or the episodes.
- **Select on the selection line:** the side panel (§2.6) with `Audio`,
  `Subtitles` and `Version`, on the current audio track.
- **Select on an episode:** its own page. On this page's own episode: `Resume`.
- **Select on More:** its panel; `Technical details` opens a second panel to
  read, whose blocks take focus so it can scroll.
- **Return:** a panel returns to the control that opened it, an episode's page
  to its card.
- **A shared title:** the same path, with `Mark watched` for `Watchlist`, and
  a row of other titles in the library below the episodes. A title that cannot
  be read or played arrives on `Try again`. `More` offers `Technical details`,
  `Go to season`, `Go to show` and `Go to <library>`.

### 2.6 Side panel

Source: `EncoreSidePanel` in `clients/apple/Sources/EncoreTVPanel.swift`.
`RemoteChoicePanel` draws every Encore choice in it, the player's and Live TV's
included.

```
                                   ┌ Audio and subtitles ─────────────┐
      the dimmed page              │ [ Audio | Subtitles | Version ]  │
                                   │ English  5.1                  ✓ *│
                                   │ Spanish  Stereo                  │
                                   └──────────────────────────────────┘
```

- **Arrival:** the ticked choice, or the first when nothing is ticked.
- **Up / Down:** the choices. Up from the first reaches the segments, on the
  one that is open.
- **Left / Right:** along the segments. In the list they do nothing: the page
  behind cannot take focus.
- **Select:** a segment shows its list and keeps focus. A choice applies and
  closes the panel.
- **Back:** closes the panel from anywhere in it, changing nothing.
- **Return:** the control that opened it.

### 2.7 Search

Source: `clients/apple/Sources/EncoreTVSearch.swift` and `SearchView.swift`.

```
[ (search) tide                              ]* [ Clear ]  12 results
[poster] [poster] [poster] …
```

- **Arrival:** the field. An answered search arrives on the poster that was
  opened.
- **Select on the field:** the television's keyboard. Results follow the
  typing, and closing it, with Back too, keeps the words and returns to the
  field.
- **Right:** `Clear`, there while the field holds something. It empties the
  field and hands it focus.
- **Down:** the results. **Up from their first row:** the field. **Up from the
  line:** the Search tab.
- **A search that failed:** focus stays on the field; Down reaches `Try again`.
- **Return from a title:** its poster, with the same results. A new query
  forgets it.
- **Shared libraries:** their results join after yours as each answers.

### 2.8 Settings

Source: `clients/apple/Sources/EncoreTVSettings.swift`.

```
Playback*          │ Appearance
Subtitles          │ [ Layout                         Encore › ]
Appearance         │ [ Theme                         Marquee › ]
…                  │ [ Poster size                    Medium › ]
```

- **Arrival:** the category last open, Playback the first time.
- **Up / Down in the categories:** the pane follows focus. Up from the first
  reaches the tabs.
- **Right or Select on a category:** its pane, on the row last used there or
  its first. About holds only facts, so nothing there takes focus.
- **Up / Down in the pane:** its rows. **Left:** the open category, however far
  down the pane focus was.
- **Select:** a switch changes in place. A value opens the side panel on itself
  and applies when chosen. Any other row opens a page or does what it says.
- **Back in the pane:** the open category, then the tabs.
- **Return:** the row that opened the panel or the page.
- **Diagnostics,** from Help: arrives on its first block of facts. Up / Down
  walk the blocks, then `On-device captions`.

### 2.9 Live TV, On now

Source: `encoreBrowseRegion` in `clients/apple/Sources/LiveTvView.swift`.

```
┌ channel rows ───────────────┐   ┌ picture ───────────────────┐
│ 4  Harbor One   Evening Rep │ ⇄ │                            │
│ 5  Harbor Two   Antiques …  │   └────────────────────────────┘
│ 7  North Coast  Lighthouse  │   Evening Report   LIVE 1080i 5.1
└─────────────────────────────┘   [Full screen] [Record] [Channel schedule]
```

- **Arrival:** the watched channel, else the row last held, else the first row.
- **Left:** from the picture column, the row last held. **Right:** from a row,
  the picture column. With nothing playing the picture takes no focus and
  Watch does.
- **Up:** the row above; from the first row, the open view's name in the
  header. **Down:** the row below; the last row stays.
- **Select:** on a row, that channel full screen. On the picture, full screen.
- **Back:** the Live TV tab.

### 2.10 Live TV, Guide

Source: `LiveTvGuideGrid` with `encore: true` in
`clients/apple/Sources/LiveTvView.swift`.

```
            [Earlier] [Now] [Later]   Saturday, December 26
            9:00 PM         9:30 PM         10:00 PM
4 Harbor One [ Evening Report ][ Coast Weather ][ The Long Pier      ]
5 Harbor Two [ Antiques Afloat                 ][ Night Kitchen      ]
```

- **Arrival:** the programme on now, on the watched channel, else the cell last
  held.
- **Left / Right:** programmes of the channel; Left from the first visible
  programme goes to the channel's name. The time row and the channel column
  stay in place while the grid moves.
- **Up:** the same time on the channel above; from the first channel, Now in
  the time steps, and from there the Guide name in the header.
- **Down:** the same time on the channel below.
- **Select:** a programme opens its details. A channel's name plays it.
- **Back:** closes the details onto the cell; otherwise the Live TV tab.

The focused cell is the only white one. The watched channel has an amber bar
and an amber number, focused or not.

### 2.11 Live TV, Recordings

Source: `DvrRecordingsPanel` in `clients/apple/Sources/DvrRecordings.swift`.

```
[Saved] [Upcoming] [Needs attention] [Series rules] [Manual recording] …
Fixture scheduled recording                                       [Skip]
```

- **Arrival:** from the tab, the open filter. From the header by Select, focus
  stays on the Recordings name; Down enters at the filters.
- **Left / Right:** the filters; on a row, its title and then its actions.
- **Up:** the row above, then the filters, then the header. **Down:** the rows.
- **Select:** a filter lists its recordings; a title opens its details; an
  action does what it says.
- **Back:** closes an open panel onto its opener; otherwise the view Recordings
  was opened from.

### 2.12 Live TV, Channels

Source: `clients/apple/Sources/EncoreChannels*.swift`, rows from
`EncoreChannelRowModel` in `EncoreLive.swift`. Written while the Apple task was
in progress; check against the finished journeys.

- **Arrival:** as On now: the watched channel's row, else the row last held,
  else the first. Loading and empty keep focus in the header.
- **Left / Right:** between a row and the buttons under the picture: `Watch` or
  `Full screen`, `Watch from start`, `Favorite`.
- **Up / Down:** row by row; Up from the first goes to the header. `View` there
  switches On now and Guide; More opens its panel.
- **Select:** a row joins; the playing channel fills the screen. A later
  programme in the guide opens `Play now`, `Watch <channel>`, `Open <title>`.
- **Back:** closes the panel; otherwise the view Channels was opened from.

### 2.13 Live TV, full screen

Source: `encoreOverlay` in `clients/apple/Sources/LiveTvView.swift`, drawn with
`EncoreLiveOverlay` in `clients/apple/Sources/EncoreLive.swift`.

```
● LIVE  4 · Harbor One
Evening Report  [1080i] [5.1]
8:30 PM ━━━━━━━━━━━━━━━━━━━━━───── 9:30 PM
[Pause] [Guide] [Channels] [Info] [More]        Next at 9:30 PM  Coast Weather
```

- **Arrival:** no controls; the picture holds focus. The controls hide after
  four seconds without a press while playing, and stay while paused.
- **Any arrow or Select while hidden:** shows the controls on Pause, and does
  nothing else.
- **Left / Right:** the five controls, in order, without wrapping.
- **Up / Down:** nothing further to reach.
- **Select:** Pause pauses. Guide opens the guide over the lower part of the
  picture on the current programme. Channels returns to On now. Info opens the
  stream information. More opens the side panel on its first choice.
- **Back:** closes the panel, Info or the guide onto the control that opened
  it; with controls showing, hides them; with none, returns to the view full
  screen was opened from, on the channel playing.

### 2.14 Player

Source: `PlayerChrome` in `clients/apple/Sources/PlayerView.swift`, with the
styles and More's choices in `clients/apple/Sources/EncorePlayer.swift`.

```
Harbor Lights
S2 · E4 · The Crossing   [4K] [AAC 5.1] [Direct Play]

28:06 ━━━━━━━━━━━━━━━━━━━━━━━━━────────────────── -24:04
[◂◂ 30] [◂◂ 10] [▶] [▸▸ 10] [▸▸ 30]     [Audio] [Subtitles] [Quality] [More]
```

- **Arrival:** Pause.
- **Left / Right:** the controls in order. On the timeline they preview a
  position; Select commits it and Back cancels it.
- **Up:** the timeline. **Down from the timeline:** the control last used.
- **Select:** Audio, Subtitles and Quality open the side panel on the track or
  quality in use.
- **Back:** closes a panel onto its opener, else hides the controls, else
  leaves the player.

Audio and Quality are absent when there is only one to choose. Skip intro and
similar offers stand above the timeline and are reached with Up from it.

### 2.15 Player, More

Source: `EncorePlayerMore` in `clients/apple/Sources/EncorePlayer.swift`, shown
by `RemoteChoicePanel` in `clients/apple/Sources/RemoteNavigationViews.swift`.

```
                                   ┌ More ───────────────────┐
                                   │ When this episode ends  │
                                   │ ✓ Play the next episode │
                                   │   Stop                  │
                                   │ This playback           │
                                   │   Keep a reusable copy  │
                                   │ Help                    │
                                   │   Playback info         │
                                   │   Report a problem      │
                                   │ Close                   │
                                   └─────────────────────────┘
```

- **Arrival:** the choice in use; the first row when nothing is chosen (a
  film).
- **Up / Down:** the rows; the headings take no focus. **Left / Right:**
  nothing; focus stays in the panel.
- **Select:** makes the choice and closes onto More. Playback info opens in its
  own panel, and Back from it returns to More.
- **Back:** one press closes the panel onto More.

### 2.16 Shared player

Source: `clients/apple/Sources/EncoreSharedPlayer.swift`. In progress when
written.

As §2.14, without previews or `Info`. `Audio` is absent when there is one
track; `Subtitles` groups "In this title" and "Made from the soundtrack". A
start shows "Starting on <server>" on `Stop`; a failure or drop-out arrives on
`Try again`, with `Close`.

### 2.17 Channels, full screen

Source: `clients/apple/Sources/EncoreChannelsWatch.swift`. In progress when
written.

- **Arrival:** `Pause`, with the controls shown.
- **Controls:** `Pause` (`Resume live`) · `Watch from start` · `Guide` ·
  `Channels` · `More`. Left / Right walk them; Up reaches the bar, which shows
  the time and does not seek.
- **Controls hidden:** Up and Down change channel; other presses show the
  controls.
- **More:** `Favorite`, `Open <title>`, `Stop watching`, `Report a problem`.
- **Back:** closes a panel or the guide, then hides the controls, then returns
  to Channels on the channel's row.

