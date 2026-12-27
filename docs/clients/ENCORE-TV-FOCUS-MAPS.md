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

Written by the Apple task.
