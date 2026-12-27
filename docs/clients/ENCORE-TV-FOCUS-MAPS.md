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

Written by the Android task.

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
