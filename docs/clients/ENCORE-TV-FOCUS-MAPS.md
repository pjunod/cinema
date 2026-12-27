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
  Settings. Down returns to the page (System). Up from the top of a page
  enters on the current tab.
- **Select:** opens the tab. Focus alone never navigates.
- **Back:** from a tab's first page, onto the current tab; from the pill,
  Home. A page that is not a tab of its own, such as Recordings, belongs to
  the tab that holds it.

### Library, `View all` rows and Search (`LibraryScreen.kt`, `RowScreen.kt`, `SearchScreen.kt`)

- **Arrival:** the first poster. While titles load, a library waits on Back,
  or on Find a title when it is a tab's first page; a `View all` page waits on
  Back. Moving off that control first ends the arrival. Search arrives on its
  field.
- **Return:** the poster that was opened, scrolled into view. If it has gone,
  the one now in its place. Search keeps its results; a new query forgets the
  poster.
- **Moves:** System.

### Live TV's views (`LiveTvScreen.kt`, `LibraryChannelsScreen.kt`, `DvrUi.kt`)

- **Switcher:** On now · Guide · Recordings · Channels, on every page that
  holds one of them. Channels is a page over Live TV and arrives on its own
  name in the switcher.
- **Back:** Recordings and Channels return to the view they were opened from;
  then Live TV follows the shell's rule.
- Live TV's other focus is unchanged from
  [MARQUEE-TV-FOCUS-MAPS.md](MARQUEE-TV-FOCUS-MAPS.md) §2.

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

### 2.2 Live TV views

Source: `liveToolbar` in `clients/apple/Sources/LiveTvView.swift`.

```
[ On now | Guide | Recordings | Channels ]        [Search] [Guide time] [More]
```

- **Arrival, from the tab by Select or Down:** the segment of the open view.
- **Left / Right:** walk the views, then the tools. On Channels the tools are
  not shown: they act on the tuner's channels.
- **Select on Recordings or Channels:** opens the view and keeps focus on its
  segment. **On now** and **Guide** move focus into their list or grid.
- **Down:** the open view, from any segment. **Up from its first row:** the
  last segment or tool used.
- **Up from the segments:** the Live TV tab.
- **Recordings or Channels asked for elsewhere** (a deep link, the phone
  remote): Live TV opens on that view.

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
- **Up from the first row:** `Resume`, and the band grows back. **Up from the
  actions:** the Home tab.
- **Select:** an action does what it says; a card opens its title. A title that
  is not in the library yet takes focus and opens nothing.
- **Return from a title:** the control or card that opened it.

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
