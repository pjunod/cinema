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

### Home (`EncoreHome.kt`, `HomeScreen.kt`)

- **Arrival:** `Resume` on the title in progress, or `Play` on the newest
  addition when nothing is. With neither, the first card of the first shelf.
  Home waits for its shelves before choosing, so focus does not move later.
- **Band actions:** Resume · Details · Start over. Left / Right walk them;
  Right stops at the last. Down goes to the first shelf. Up goes to the tab
  pill (System), and Down from the pill returns to the action last used.
- **Shelves:** Left / Right walk the cards. Up / Down go to the next shelf, on
  the card it was left on, or the first card on screen if that one has
  scrolled away. Up from the first shelf goes to `Resume` and the full band.
  `View all` is reached with Up from its own shelf, and Down returns to the
  shelf. `Group by` sits between the shelves it groups and the one above.
- **Band while browsing:** its words follow focus at once. Artwork and the
  file's facts wait 250 ms; nothing plays.
- **Select:** a card opens its title page. Resume and Start over play.
- **Return:** the card, or the band action, that opened the page.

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

### Side panel (`EncorePanel.kt`)

Every Encore picker on a television: Sort, Show, Files, View, Group by, a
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

### Live TV's views (`LiveTvScreen.kt`, `LibraryChannelsScreen.kt`, `DvrUi.kt`)

- **Switcher:** On now · Guide · Recordings · Channels, on every page that
  holds one of them. Channels is a page over Live TV and arrives on its own
  name in the switcher.
- **Back:** Recordings and Channels return to the view they were opened from;
  then Live TV follows the shell's rule.
- Live TV's other focus is unchanged from
  [MARQUEE-TV-FOCUS-MAPS.md](MARQUEE-TV-FOCUS-MAPS.md) §2.

## 2. Apple TV

The shell and the Live TV views are in place; the screens follow, each adding
its own map here. Until then a screen keeps its Marquee map.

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
