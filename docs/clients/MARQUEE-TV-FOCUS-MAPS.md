# Marquee on a television — focus maps for the shared screens

**Status:** describes `main` at `0cbeb243c` plus the 2026-12-26 Marquee fixes;
read from source; the arrivals, returns and exits in section 3 were walked on
an emulator and a simulator · **Effort:** `E-81F3ED3D82`

The [design contract](MARQUEE-DESIGN-CONTRACT.md) §8 asks for a written focus
map per TV screen. Marquee's own screens carry theirs beside the code:

| Screen | tvOS | Android TV |
|---|---|---|
| Shell and top pill | `Marquee.swift` | `MarqueeShell.kt` |
| Home | `HomeView.swift` | `HomeScreen.kt` |
| Item page | `Marquee.swift` | `MarqueeDetail.kt` |
| Libraries | below | `LibrariesOverview.kt` |
| Shared libraries | `SharedLibrariesView.swift` | not written |
| Library grid, player, Live TV | below | below |

The screens below are shared with Standard and Meridian, so their focus is the
same in those three. Encore has [its own maps](ENCORE-TV-FOCUS-MAPS.md). "System" means the code sets nothing and the platform's
focus engine decides; those moves need a remote to confirm.

## 1. tvOS

### Player (`PlayerView.swift`, `PlayerInputRouting.swift`)

- **Arrival:** Play/Pause. A failure takes its first recovery action; Up next
  takes its first button.
- **Regions, top to bottom:** skip marker (when offered) → timeline (when the
  length is known) → skip and play buttons, then Audio, Subtitles, Quality,
  More, Info and picture in picture. Marquee's title block takes no focus.
- **Moves:** along the transport row, System. On the timeline, Left / Right
  preview, Up reaches the marker, Down returns to the last transport control.
- **Hidden controls:** any direction or Select only shows them, on the control
  last used. Play/Pause still toggles.
- **Back:** closes an open choice, sheet or Info; else cancels a preview; else
  hides the controls; else leaves the player.
- **Return:** a choice, More and Info each return to their own button.

### Libraries (`HomeView.swift`) and library grid (`LibraryView.swift`)

- **Libraries arrival:** See All of the first library, or of the library last
  used when coming back from another tab.
- **Grid arrival:** the first title, in the grid and in Rows. Coming back from
  another tab keeps the control last used. A library picked in Meridian's side
  panel starts on the toolbar's View button.
- **Libraries regions:** top pill → Shared with you → Group by → one row per
  library, each with See All. Each row is a focus section. Back closes the
  Group by panel onto its button.
- **Grid regions:** toolbar (View, Sort, Filter, Files, Jump to, search) →
  Clear filters or Retry, when shown → titles.
- **Grid moves:** Down from the toolbar goes to the title last left, else the
  first. Jump to moves focus to that group's first title.
- **Grid Back:** from the titles, Clear filters or Retry, the toolbar's View
  button; from the toolbar, out of the library.

### Live TV (`LiveTvView.swift`, `LiveTvGuide.swift`, `LiveTvInputRouting.swift`)

- **Arrival:** the first or last-used channel in On now; in Guide, the
  programme last used, else what the first channel shows now; in Recordings,
  the Recordings button.
- **Toolbar:** On now · Guide · Recordings · picture sizes (while a picture
  shows) · Search · Guide time · More.
- **On now:** channel list on the left, picture and its actions on the right.
  Up goes action → picture → toolbar; Left from the first action goes to the
  picture, then the list.
- **Guide:** Left / Right walk programmes and page at the ends. Up from the
  first row goes to the actions above it, else the picture, else the toolbar.
  Down from there re-enters the grid.
- **Recordings:** filter chips, then the list; System.
- **Select:** a channel or airing programme tunes; a future one opens its
  details, which return to the same cell.
- **Full screen:** arrives on Play/Pause; Play · Guide · Channels · Info · More
  run Left / Right. A hidden overlay is only shown by the first press. Back
  closes a panel, then hides the overlay, then returns to the page: to the
  watched channel, or the guide cell last used.

## 2. Android TV

### Library grid (`ui/LibraryScreen.kt`)

- **Arrival:** Back while titles load, then the first title.
- **Regions:** top pill → Back, title, search → Sort, Show, Files and View →
  group index (Rows) → titles.
- **Rows:** Up from a card goes to that row's View all; a Marquee row remembers
  its last card. Grid moves are System.
- **Back:** closes an open group; else leaves the library.
- **Return:** from a title, that title; if it is no longer listed, the one now
  in its place.

### Player (`player/PlayerScreen.kt`, `player/PlayerInputPolicy.kt`)

- **Arrival:** Play/Pause. A failure takes its first action.
- **Regions:** pending-enhancement chip → skip marker → timeline → skip and play buttons, then Subtitles,
  Settings, Info, picture in picture and Report.
- **Moves:** Up from the buttons goes to the timeline, then the marker, then
  the pending-enhancement chip, each when shown; Down reverses it. Down from
  the timeline returns to the last button used.
- **Hidden controls, Back and return:** as on tvOS. Panels hold focus until
  closed. Back on Up next closes its card.

### Live TV (`livetv/LiveTvScreen.kt`, `livetv/LiveTvGuideUi.kt`)

- **Arrival:** the first or last-used channel in On now; in Guide, the
  programme last used, else what the watched channel shows now.
- **Toolbar:** Leave · Stop · On now · Guide · Recordings · Recording activity
  · Favorites · Search · Layout · More.
- **Guide:** the app routes the arrows; Up from the first row goes to the Guide
  button. A future programme's details open on Close.
- **Full screen:** arrives on Guide; opened straight into the guide, on what
  the watched channel shows now. More returns to More. Back closes a panel, then hides the
  overlay, then returns to the page.

## 3. Leads checked with a remote

Reading the code for these maps turned up places that looked as if they broke
a focus rule in the [design reference](UI-DESIGN-REFERENCE.md) §3. Each was
then walked with a remote on 2026-12-26, on `main` at `d2c1d4fc7`: Android TV
on an emulator (a phone image in television mode, 1920×1080), Apple TV on a
simulator, both against fixture servers. No television hardware was used. All
of it is code Standard, Meridian and Marquee share, so the fixes apply to all
three. Encore reached `main` meanwhile with its own fix for three of these; its
fix was kept, and the same remote tests were run on the merged code.

| Screen | What the code suggested | Rule | Result |
|---|---|---|---|
| Android library | Coming back from a title lands on Back, not on that title | 5 | Reproduced in the grid and in Rows; **fixed** by the Encore change |
| Android player | The pending-enhancement chip cannot be reached with the arrows | 2 | Reproduced; **fixed** |
| Android guide | Coming back from full screen requests no focus | 5 | Reproduced, nothing had focus; **fixed** by the Encore change |
| Android full screen | Closing More lands on Guide, not More | 5 | Reproduced; **fixed** |
| Android full screen | Opening straight into the guide requests no focus | 1 | Reproduced, nothing had focus; **fixed** by the Encore change |
| Android full-screen guide | Its Close and paging chips look unreachable from the grid | 2 | **Not reproduced**: Up from the first row reaches Guide, Left from there the paging chips, and Up or Right from those Close. A test now holds this |
| tvOS Libraries, grid, Live TV | No default focus is set, so the start is System | 1 | Reproduced on Libraries (Shared with you or Group by), on Live TV (the On now button) and in a library in Rows (View); **fixed**. **Not reproduced** in the grid, which starts on the first title |
| tvOS library | Back on Clear filters or Retry leaves the library in one press | 3 | Reproduced for both; **fixed** |
| tvOS Settings | Small text on the focused row is hard to read in Standard and Meridian | — | Reproduced, 2.2:1 on the help line; **fixed**, 13.6:1 or better in both |

Seen on the way and not changed: in the Android full-screen guide, Up from the
first row goes to the Guide button, which is drawn below the grid (rule 7).
