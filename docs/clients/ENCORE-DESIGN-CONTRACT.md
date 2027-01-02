# Encore design contract — Theater home on Marquee, for the five native clients

**Status:** ready to build · **Written:** 2026-12-26 · **Contract version:** 1
(§5.4 and §5.5, shared libraries and library channels, added 2026-12-28)
· **Applies to:** Cinema on Android phone, Android tablet, Google TV, iPhone,
iPad and Apple TV

Companion to the [UI design reference](UI-DESIGN-REFERENCE.md) (the rules),
the [Marquee design contract](MARQUEE-DESIGN-CONTRACT.md) (the tokens and
components Encore inherits) and the audit findings for
[Google TV](ENCORE-AUDIT-GOOGLE-TV.md), [Apple TV](ENCORE-AUDIT-APPLE-TV.md),
[Android](ENCORE-AUDIT-ANDROID.md) and [iPhone and iPad](ENCORE-AUDIT-IPHONE-IPAD.md)
(the defects it answers) — this is *the fourth selectable layout*: its
identifier, what it changes from Marquee, and the screen each approved
rendering fixes. [ENCORE-IMPLEMENTATION.md](ENCORE-IMPLEMENTATION.md) says
which files implement it and where the build stands.

The owner reviewed fifty renderings on 2026-12-26, approved all of them, and
asked for them to be built as a new layout with its own name. So the first
rule is Marquee's first rule: **Encore is added as a choice. No default
changes, and Standard, Meridian and Marquee keep their look and structure.**

## 1. What ships

| | Rule |
|---|---|
| Layout | A new layout with id `encore`, label `Encore`, beside Standard, Meridian and Marquee |
| Palette | None added. Encore works with every existing theme and is drawn in Marquee's; layout and theme stay independent choices |
| Defaults | Unchanged. A fresh install and an upgraded install open exactly as before |
| Switching | Choosing Encore, or leaving it, applies without a restart, keeps the current place, history, selected library and any running playback, and leaves no residue |
| Unknown ids | A client that does not know `encore` falls back to its existing default, silently |
| Where | The existing Layout picker. No Developer switch and no feature gate |
| Web | Not in this contract. The web client was not audited and keeps its own Theater layout |

## 2. What Encore inherits from Marquee

Everything in the Marquee contract §2 (colour), §3 (type, spacing, shape) and
§5 (shared components) applies unchanged, read through whichever theme is
selected. Encore reuses Marquee's building blocks wherever the structure is
the same and branches only where this contract says the structure differs,
so a fix to a shared block reaches both layouts. Encore does not copy a
Marquee screen in order to change a margin.

Amber marks progress and the selected destination's label. On TV, focus is
white and never amber. Each screen has one primary action.

## 3. Rules for every Encore screen

| Rule | What it means | Findings |
|---|---|---|
| Poster badge | Resolution is one short badge (`4K`, `1080p`) on the artwork's top trailing corner at every poster size. Nothing about quality sits in the caption line, which keeps title and one secondary line. One label function everywhere | AND-14, AND-15, IOS-02 |
| Full facts on focus or open | The focused title's full quality pills (resolution · HDR · audio · channels) show in the TV band, and on the title page everywhere | AND-16 |
| Pickers show the current choice | Every picker opens on the current value and ticks it. Chips name the value they hold (`Sort Title`) | GTV-07, IOS-01, IPAD-06 |
| One edge | Content starts at one horizontal margin on every screen of a device: 48 dp Google TV, 80 pt Apple TV, 16 pt phones, 32 pt tablets. The platform margin is added once | GTV-33, ATV-03 |
| TV safe area | Nothing interactive outside 48 × 27 dp on Google TV or 80 × 60 pt on Apple TV; full-bleed artwork and scrims run to the screen edge | GTV-06, GTV-21, ATV-02 |
| TV text | Nothing under 12 sp on Google TV (body 14 sp) or 23 pt on Apple TV (body 29 pt) | GTV-01, ATV-15 |
| Tab roots | A page reached from the top-level navigation shows no Back control. Pushed pages keep theirs | GTV-02, AND-01 |
| Focus memory | Returning to a grid, row or result list lands on the item that was opened. Arriving fresh lands on the first content item, never on a toolbar or a Back control | GTV-04, GTV-05, ATV-06 |
| Applies at once | A setting takes effect when chosen; no Save button on one page and instant apply on the next | GTV-25 |

## 4. Navigation

### 4.1 Destinations

| Device | Container | Destinations |
|---|---|---|
| Google TV, Apple TV | Top tab pill, centred, floating over artwork; Settings as a round control at the trailing edge | Home · Movies · Shows · Live TV · Search |
| Android phone | Floating bottom pill, fixed | Home · Libraries · Live TV · Search · More |
| iPhone | Floating bottom pill, fixed; a profile button on tab roots opens Recordings, Downloads and Settings | Home · Libraries · Live TV · Search |
| Android tablet | Navigation rail with a distinct icon per destination. Settings → Appearance → Navigation can instead keep the rail off the page until its edge handle is swiped or tapped, or trade it for a floating top bar that tucks away as the page scrolls | Home · Libraries · Live TV · Recordings · Channels · Search · Downloads · Settings |
| iPad | Top tab pill that converts to a sidebar listing destinations, each library by name, Recordings and Downloads, with Settings pinned at the bottom | Home · Libraries · Live TV |

TV tab rule: `Movies` and `Shows` are the server's one movie library and one
show library. If the server has any other library, or any shared library,
the two tabs are replaced by one `Libraries` tab. `Live TV` appears only when
the server has Live TV. Recordings and library channels are views inside
Live TV (`On now · Guide · Recordings · Channels`), not tabs. The pill never
holds more than five tabs, so it never overflows (GTV-30). The selected tab
is filled (`raised`) as well as amber, never colour alone.

On iPhone and iPad library channels are also a view inside Live TV, not a
tab. Only a server that has them and no Live TV gives them a `Channels` tab.

The phone tab bar never changes its tabs and stays visible on pushed pages
(IOS-09, IOS-13). It floats over content, which scrolls behind it (AND-08, IOS-14). A phone in landscape keeps the
bar; it does not swap to a rail (AND-17).

A player takes the whole window from its first frame on every container. Each
page is placed beside the navigation by its own route, so the page a player
opens from stays where it is while the player fades in over it, and a
tablet's navigation fades with that page.

### 4.2 Back

One rule, drawn in `gtv-nav-map` and `and-back-map`: Back closes the nearest
layer (picker, panel, player controls), then leaves the page, then from a tab
root moves to the tab pill or bar, then to Home, and leaves the app only from
Home. Focus returns to what was opened. After auto-play runs through several
episodes, one Back from the player reaches the current episode's page once,
not one page per episode (AND-03). From full-screen Live TV, Back hides the
controls, then returns to the Live TV view on the channel that was playing
(GTV-08). On a phone or tablet one Back leaves full screen for the page with
the channel still playing; before that it closes the guide over the picture,
and after it, it makes an expanded guide small again (§5.3.1).

This is a navigation defect in shared code on Android, not a property of a
layout, so §7 fixes it for every layout.

## 5. Screens

Renderings are in [docs/mockups/encore/](../mockups/encore/); open a file in
a browser. Canvas sizes: TV 1920 × 1080 (2 px per dp on Google TV, 1 px per
pt on Apple TV), phones 412 × 892 and 393 × 852, tablets 1280 × 800 and
1194 × 834. `*-today` boards redraw the current screen for comparison and are
not built.

### 5.1 Google TV and Apple TV

| Screen | Renderings | What is built | Findings |
|---|---|---|---|
| Home, arrival | `gtv-home-theater` · `atv-home-theater` | The first Continue Watching title fills the upper screen edge to edge: eyebrow, title, episode line, metadata with pills, two-line synopsis, amber progress with time left, then `Resume` (focused on arrival), `Details`, `Start over`. The tab pill floats over the artwork. Continue Watching peeks in below as 16:9 cards with progress and time left. With nothing in progress the subject is the newest addition and the primary action is `Play` | ATV-01 |
| Home, browsing | `gtv-home-browse` · `atv-home-browse` | Down from the actions shrinks the band; it then shows the focused card's artwork, title, metadata, full pills and synopsis and follows focus across every row. Nothing autoplays. Up from the first row returns to `Resume` and the full band. Every row uses one card style and one title size | ATV-04 |
| Poster card | `gtv-cards` | §3 poster badge at Small, Medium, Large and Extra large | AND-14, AND-15 |
| Library | `gtv-library` · `atv-library` | One toolbar line that does not scroll away: title, count in words (`840 movies`), then Search, Sort, Show, Files, View chips naming their value. First poster focused on arrival; focus restored on return; the focus ring is never clipped | GTV-04, GTV-33, ATV-05–08 |
| Title page | `gtv-detail` · `atv-detail` | Backdrop to the screen edge; title, episode line, metadata with video and audio pills, progress, `Resume` focused from the first frame, then `Start over`, `Watchlist`, `More`; the selection line; a clamped synopsis; the season's episodes as cards with progress, reachable with Down, each opening its own page. Technical detail moves behind `More` | GTV-13, GTV-17–20, ATV-22–24, ATV-26 |
| Track picker | `gtv-picker` | The selection line opens a right-hand panel over the dimmed page with `Audio · Subtitles · Version`; focus starts on the ticked current choice; one Back closes it | GTV-07, GTV-19, AND-12 |
| Search | `gtv-search` | No Back control; field, `Clear`, result count; returning from a result keeps the results and the opened card; `Clear` hands focus to the field | GTV-02, GTV-05, GTV-16 |
| Live TV, On now | `gtv-live` · `atv-live` | One toolbar: the views, a channel count, then Favorites, Search, More. Picture with programme details and `Full screen`, `Record` beside a channel list. Arrival focus is the channel being watched, in white | GTV-01, GTV-06, GTV-08, GTV-12, GTV-31, GTV-32, ATV-12–15 |
| Live TV, Guide | `gtv-guide` | Rows 52 dp, titles 14 sp. Opens on the programme being watched and returns to the cell that was left. Up from the first row reaches `Earlier · Now · Later`, then the toolbar | GTV-09–11 |
| Live TV, full screen | `atv-live-full` | Shading that fades to the screen edges with no hard box; controls on the safe margins | ATV-02 |
| Player | `gtv-player` · `atv-player-more` | Title, pills and the playback-method badge top left; scrubber and controls on the safe margins; right-hand controls labelled; no Back control in the heading; nothing drawn that focus cannot reach. `More` is the same right-hand panel as Audio and Subtitles, with ticks. `About` under the controls opens a shelf with the title, its facts and its synopsis when focus moves Down onto it; nothing of it is drawn until then, and a skip from the paired remote still seeks under it ([focus map](ENCORE-TV-FOCUS-MAPS.md)). A title from another server has the same shelf, with that server's words | GTV-21–23, ATV-27 |
| Settings | `gtv-settings` | Category list on the left, one pane on the right, one help line per row, values at the trailing edge; diagnostics on their own page | GTV-24, GTV-25, ATV-21 |
| Margins | `atv-margins` | §3 one edge, shown for four screens | ATV-03 |

A written focus map for each TV screen goes in
[ENCORE-TV-FOCUS-MAPS.md](ENCORE-TV-FOCUS-MAPS.md): arrival focus, each
direction from each control, what Back does, and where focus returns.

### 5.2 Android phone and iPhone

| Screen | Renderings | What is built | Findings |
|---|---|---|---|
| Home | `and-home` · `ios-home` | A feature card for the title in progress with a real `Resume` button (and `Details` on Android); 16:9 Continue Watching cards with time left; poster rows with the §3 badge, running behind the tab bar | AND-06, AND-08, IOS-12, IOS-16 |
| Title page | `and-detail` · `ios-detail` | Back and More pinned over the artwork; title, metadata, pills; one full-width amber `Resume` naming the episode and time left; one row of three equal secondary buttons; the selection line; a clamped synopsis with `More`; the season's episodes with progress | AND-05, IOS-04, IOS-06–08 |
| Show page | `ios-show` | The same structure for a show: season chips, episode rows with progress, watched episodes folded into one line | IOS-05 |
| Track picker | `and-tracks` | A bottom sheet with `Audio · Subtitles · Version` and a tick on the current choice | AND-12 |
| Library | `and-library` · `ios-library` | Large title with count, one row of value chips, three even columns at Medium, an A–Z scrubber | AND-07, AND-24, IOS-03, IOS-10, IOS-11 |
| Choice sheets | `ios-sheet` | Every choice panel is a bottom sheet with a grabber, dimming, swipe and tap-outside to close, 44 pt rows and a tick | IOS-01 |
| Search | `and-search-root` | A tab root with no Back control: field, recent searches, results grid | AND-01 |
| Live TV | `and-live` · `ios-tabs` | Picture, then its labelled controls with Stop among them, segmented views, 64 pt channel rows with progress; §5.3.1 for the guide's size and full screen. On iPhone the companion-remote offer is a dismissible card above the tab bar | AND-21, IOS-13 |
| Settings | `ios-settings` | Six category rows showing their current values, then Help and About | AND-27, IOS-18 |
| Player, landscape | `ios-player` | Title, pills and playback-method badge at the top; Audio, Subtitles and Info at the bottom trailing edge. An `About` bar under them, inside the system insets, is dragged up or tapped for the title, its facts, its synopsis and `Start over`; the controls stay live above it and do not hide while it is open. Held upright, the picture rises with them into the empty screen above it. A title from another server has the same bar | IOS-17 |

Poster size on phones: Medium is three columns. Small is four, Large and
Extra large are two; columns always fill the width evenly.

### 5.3 Android tablet and iPad

| Screen | Renderings | What is built | Findings |
|---|---|---|---|
| Shell | `and-tab-home` · `ipad-home` · `ipad-shell` · `ipad-home-portrait` | §4.1. Portrait keeps the same card sizes and shows more rows | AND-28, IPAD-03 |
| Home | `and-tab-home` · `ipad-home` | The feature fades at both edges. Its content moves down on tall windows, with a smaller offset in short ones. Shelves share the heading margin and omit the featured title from Continue Watching | AND-18, IPAD-04 |
| Title page | `and-tab-detail` · `ipad-detail` · `ipad-show` | One scrolling page with wide artwork, actions below it and About beside Playback where space permits. A show opens on its play target with earlier episodes one tap away | AND-11, IPAD-01, IPAD-02, IPAD-10 |
| Library | `ipad-library` | Columns fill the margins; each chip opens a popover attached to it, with a tick | IPAD-08 |
| Live TV | §5.3.1 (it replaces `and-tab-live` · `ipad-live`) | One toolbar row; the picture and what is on at the top, the guide or the channel list under them | AND-22, IPAD-13 |
| Settings | `and-tab-settings` · `ipad-settings` | Category list beside one pane; poster size shows a live preview | AND-27, IPAD-07 |

#### 5.3.1 Live TV under a finger

One page for On now and Guide, the same on iPad and Android tablets, and on
phones as far as their width goes. There are no picture sizes.

| State | What is on the page |
|---|---|
| Watching | The picture at the top left with its programme, Pause, Stop, Mute and an amber Full screen at its side (under it when the window is upright), and the guide or the list across the page below |
| Guide expanded | The picture in a strip that keeps Pause, Stop, Mute and Full screen; the guide has the rest. `Expand guide` and `Show picture` are the same button in the same place on the guide's bar, and dragging the bar does the same. The choice is kept on the device |
| Full screen | `Exit full screen`, in words, at the top left; Pause, Stop, Mute, Captions, Guide, Info and More along the bottom. `Guide` puts the guide over the lower part of the picture, with `Hide guide` on its bar; `Exit full screen` and Stop stay above it |
| Reading another programme | Its details take the place of what is on; the picture plays on and `What's playing` goes back |
| Stopped | A strip that says what was stopped and when, with `Watch … again`. It says the tuner is free only once the server has confirmed it, and offers to retry the stop while it has not |

Choosing a channel plays it where the viewer is: on the page, or in full
screen. Only `Full screen` or a tap on the picture opens full screen. No state
may be without Stop, or without a named way back to the one before it.

In Apple Rows, pin the letter index above the shelves. On narrow screens
use a jump menu. Offer the groups in the current result set. A rewatch
keeps completion history and shows remaining time in place of a second
Watched label.

In the touch player, center 30 and 10 second seeks around play or pause
when seeking is available. Use the lower letterbox space first. In smaller
windows keep the controls near the bottom and account for captions.
Open Subtitles next to its button, even when the menu overlaps a caption.
Show at most five tracks at once, scroll to the selection on reopening
and keep Off and Close accessible. After the credits the episode countdown
uses series art or a gradient, a centered title, Play now and Cancel.

Show resolution, dynamic range and audio in that order. Use DVP5, DVP7,
DVP8 or DVP8.1 when the profile is known and DV otherwise. Versions
also lists known SDR, file size, bitrate, codec, container and the filename
where available. A missing measurement displays a dash.

### 5.4 Shared libraries

A title from another server uses the screens a title of your own uses: Home,
Libraries, the library grid, the title page, Search and the player. There is
no separate "Shared with you" place under Encore, and no second set of cards,
pages or player controls. The other layouts keep their shared screens. The
server is always named in words, "From Juniper" (the server's own name, or
"Another server"), with the two-people mark; never an id.

| Screen | Renderings | Shared titles |
|---|---|---|
| Home | `gtv-shared-home` | In the one Continue Watching row, placed by when each was last watched, with the share mark on the artwork and the server named in the band. A server that is offline or busy adds nothing and Home says nothing about it. A title that arrives late takes neither focus nor the featured place |
| Libraries, Apple | `gtv-shared-libraries` · `gtv-shared-offline` · `and-states` | A shelf per shared library after your own, with its count and "From Juniper". One notice per server that cannot be reached, with `Try again` |
| Libraries, Android and Google TV | as built, below | Cards after your own libraries: "312 movies · From Juniper" (the count and the server on separate lines on a television). On a television, focusing a shared card shows its first titles underneath, headed "In Films". A server that is away keeps its card, reading "Can't reach Juniper"; `Try again` is under the cards on a television and in place of the artwork on a phone |
| Library grid | `gtv-shared-library` · `and-shared-library` · `gtv-shared-states` | The library page's cards and toolbar, with the server beside the count and without `Files` or the letter strip |
| Title page | `gtv-shared-title` · `atv-shared-title` · `atv-shared-unavailable` · `and-shared-title` · `and-tab-shared-title` | The Encore title page |
| Player | `gtv-shared-player` · `atv-shared-player` · `gtv-shared-states` | The Encore player, with "From Juniper" among the pills |
| Search | `gtv-shared-search` | Your server's results first; each shared library's follow as it answers |

Android draws Libraries as cards because Encore's Android Libraries page is
cards; the four drawings of shelves show what Apple draws.

What differs from a title of your own, and why:

| Difference | Why |
|---|---|
| `Resume`, `Start over`, `Mark watched` and `More`; no Watchlist, Favorite, download, tags, channel making, binge plan or caption generation. A shared show or season cannot be marked as a whole | Those lists, files and jobs belong to your server, or the sharing server offers no such call |
| The selection line comes from the file. One sound track shows its name; several with none chosen show "3 audio tracks"; Subtitles reads "Off" until one is chosen. No `Default` tag, no Atmos or DTS:X, no Dolby Vision FEL or MEL | The page asks the other server for no playback decision, which would be a live, rate-limited round trip; and the file facts do not carry a default track or object audio |
| `Sort` offers only the orders the server returned (an older server: title only); the count shows only for the whole list (Show: All); seasons and episodes have no chips; there is no jump to a letter | The other server's list is read a page at a time by cursor |
| A resolution badge only where the server sent one (not on seasons, episode lists or Continue Watching, or from an older server) | Nothing is guessed |
| No trick-play thumbnails; no Info panel. `More` carries one status line, "Playback", and `Report a problem`; its other choices are per platform. Only captions the other server has already made are offered | Shared playback carries no thumbnails or full playback facts, and a viewer cannot ask the other server to make captions |
| Android: the Audio panel of a one-track title says "This title has one sound track." Apple: the `Audio` button is absent instead | Each follows its platform's player |
| Apple's `More` also offers `Go to Films` (the shared library) and its title page shows other titles from that library; Android shows neither | Android's page was built without them |
| Shared search results come after yours, from the first page of each library; the line reads "12 results · 4 from shared libraries", or "· Juniper could not be searched". With no results anywhere: "Nothing found" and what was searched | Your own results do not wait for another server |

When the other server cannot help, the page says what it knows:

| Case | What the viewer sees |
|---|---|
| Opened from a card while the server is away | The page from the card's own title, year and artwork, "Can't reach Juniper", `Try again` (focused) and `More`; no playback or marking |
| Opened cold (remote control, restored page) | The Encore message screen, "Can't reach Juniper", `Try again` |
| Read, but it will not start (`delivery_status` unavailable) | "Juniper can't play this right now. It may be offline or busy.", the saved place, `Try again`, `Mark watched`, `More` |
| No longer shared | "This title is no longer shared by Juniper", `Go back` |
| Busy, or your own server unreachable | "Juniper is busy right now"; "Can't reach your server" |
| A start that takes a while | "Starting on Juniper" with `Stop`; no percentage, because there is no progress figure |
| It drops out while playing | "Juniper stopped answering", the saved place, `Try again` and `Close` |

A shared episode names its series (Continue Watching, the title page) only
when the viewer's own server is on the version that adds `show_title`.

### 5.5 Library channels

On Android tablets the rail owns Live TV, Recordings and Channels. Each
selects its own entry. With no rail, keep the view switcher available on
every screen; iPhone and iPad always have it, with Channels in it. In Live TV,
select a programme to inspect it beside the guide on a tablet. The play
button tunes directly. Compact windows can use a sheet.

| Screen | Renderings | What is built |
|---|---|---|
| Television, On now | `atv-channels-now` · `gtv-channels-now-a` · `gtv-channels-states` | The picture with its programme, what is next, and `Watch` or `Full screen`, `Watch from start`, `Favorite`, beside a list of channels. `View` switches between On now and the Guide |
| Guide and a later programme | `gtv-channels-guide` · `gtv-channels-later` | Live TV's guide with your channels in it. A later programme opens a panel: `Play now`, `Watch <channel>`, `Open <title>` |
| Full screen | `atv-channel-full` | On a television: `Pause` (`Resume live` when paused), `Watch from start`, `Guide`, `Channels`, `More`, with Up and Down changing channel while the controls are hidden; Google TV follows Live TV's full screen. Under a finger: §5.3.1, with `ON NOW` for `LIVE` and no Record |
| Phone and tablet | §5.3.1 (it replaces `and-channels` · `and-channel-playing` · `and-tab-channels`) · `and-states` | Live TV's page, with `New channel` and, where the viewer may, `Edit`. `From start` is a button on a tablet and under `More` on a phone's page. The choice of an expanded guide is one for Live TV and Channels. After Stop the strip names the channel and offers it again; it says nothing of tuners, for a library channel uses none |

Rules:

- A channel row shows the artwork of what is on in the number's place, the
  channel, the programme and the time left. A channel that cannot play says
  why ("Getting ready", "Switched off", or that nothing is scheduled).
- `Watch` joins the programme on now where it is. `Watch from start` plays
  that title from the beginning, outside the channel.
- There is no Record anywhere, and the bar shows where the programme is but
  cannot be dragged.
- Channels are made and edited on phones, tablets and the web only; a
  television with none says so.
- Full screen on a phone or tablet has `Captions` when the stream carries
  subtitle tracks. A television's has no Subtitles or Audio control.
- While a channel is being joined, Stop and `More` work, and `Pause` and
  `From start` wait, dimmed in their places.
- Wherever Live TV's four views are shown on a phone or tablet, the channel
  guide is under `More`: the `Guide` segment there is the antenna's guide.
  A Channels page of its own has an `On now` and `Guide` switch.
- A playing channel stops when the app leaves the screen, as Live TV does
  (on iPhone and iPad, not while picture in picture carries it).

Two standing exceptions to the [UI design reference](UI-DESIGN-REFERENCE.md):
on the channel pages a television's focus arrives on the channel being
watched, not on the primary button (as the approved Encore Live TV page
does); and a shared library has no jump bar.

The drawings of 2026-12-28 named above are in
[docs/mockups/encore/](../mockups/encore/). A line under a board says where
the build differs on purpose.

## 6. Home in other layouts

Encore's home is the only place this contract adds the Theater feature.
Standard's existing `Home layout` choice on Apple TV and Meridian's feature
stay as they are.

## 7. Defects fixed for every layout

These are faults in shared code that the audit found while designing Encore.
Leaving them in the other layouts would make Encore a patch over them, so
each is fixed at its cause, in its own commit, with a regression test, and
recorded in the delivery ledger. They change no layout's look or structure.

| Defect | Fix | Findings |
|---|---|---|
| Android: Back from a top-level destination other than Home leaves the app, and the Back arrow on those pages does nothing | §4.2 in the shared navigation; the dead arrow is not drawn on a root | GTV-02, GTV-03, AND-01, AND-02 |
| Android: after auto-play, Back walks through every earlier episode page | The next episode replaces the current one in the history | AND-03 |
| Android TV: returning to a library, a `View all` row or search results loses the focused item | Save and restore the focused item with the page's state | GTV-04, GTV-05 |
| Android: the caption resolution chip wraps onto two lines on Small and Medium posters and hides the year; the same film is `4K` in one row and `2160P` in another | The chip never wraps; where the caption cannot hold it the badge moves onto the artwork; one label function | AND-14, AND-15 |
| Android: Back from Live TV's Recordings view stops the channel and leaves Live TV | Recordings returns to the view it was opened from | GTV-08 |
| Android TV: moving back to a row lands on the nearest poster, not the card it was left on | A row gives focus back to the card it was left on | GTV-05 |
| Android TV: `Clear` in Search vanishes under focus, which jumps to the first tab | Clearing a search gives focus to the field | GTV-16 |
| Android TV: Right at the end of a row jumps to a control in another section | A row's first and last cards hold focus | seen on the television walk |
| Android: Home loads once at sign-in, so coming back from the player still offers the old place and rows | Home shows what was watched since it was opened | found while building |
| Android TV: Live TV's guide opens with focus on nothing a remote can use, and Favorites loses focus to the list it filtered | The guide opens on the programme being watched; Favorites keeps focus | GTV-09, GTV-12 |
| iPhone: choice panels are 460 pt wide on a 393 pt screen | A panel is never wider than the screen | IOS-01 |
| Apple TV, Marquee: a Home row is re-entered on its first card | A row is re-entered on the card it was left on | found while building |
| Apple TV, Marquee: a focused tab's label casts its own shadow on the white fill | A focused tab is evenly white | found while building |
| Apple TV, Marquee and Encore: Menu on a tab's first page focuses the hidden native tab bar | Back on a tab's first page reaches the top bar on screen, then Home | found while building |
| Apple TV: only Recordings is remembered as the Live TV view | On now and Guide are remembered too | found while building |
| Apple TV: opening Playback info pushes the player's controls off the bottom of the screen | The controls stay on screen beside Playback info | found while building |
| Apple TV, Marquee: launching into an empty Home leaves nothing focused | The top bar takes focus | found while building |
| Android phone: the guide's channel picker and Grid button are 25 dp high and reach into the first programme | 48 dp high, clear of the programme | found on an emulator |
| Android: one scheduled channel is counted as "1 scheduled channels" | "1 scheduled channel" | found on an emulator |
| Android tablet: the guide's preview says "FOCUSED" above a touched programme | The word is kept for a television | found on an emulator |
| Android phone folded on a table: Back with Recordings open leaves Live TV | Back closes Recordings | found in review |
| Android, Standard: a page opened as a tab in another layout has no Back control | Standard always draws Back | found in review |
| Android: a Home refresh whose Watchlist or Favorites request fails empties that row | The row keeps what it had | found in review |
| Android: Home reloads on every return from a title | Returns reload Home at most every 5 seconds, and the last change still shows | found in review |
| Android TV: in a right-to-left language a row ends on the wrong side | The end of a row follows the reading direction | found in review |
| Apple TV on tvOS 17, Marquee and Encore: Back on a tab's first page, and an empty Home, leave nothing focused | The page hands focus to the top bar | found in review |
| Apple TV on tvOS 17, Marquee: pages draw at Standard's sizes with its focus | Every page knows it is on a Marquee screen | found in review |
| Apple TV: a Live TV view opened from a paired remote, or Channels in full screen, is not remembered | It is saved like a view opened from the television's remote | found in review |

Anything else the builders find that is a defect rather than a design choice
is handled the same way and added to this table in the same commit.

## 8. Non-goals — do not do these

1. **Do not change a default, an existing layout's structure or any theme.**
2. **Do not change playback, sessions or the start path.** Player work is
   chrome placement only.
3. **Do not change the server or sync a new setting through it.**
4. **Do not fork a screen that only needs a branch.** See §2.
5. **Do not gate anything.** The Layout picker is the opt-in.
6. **Do not build the web client, Curator or Runner** under this contract.

## 9. Acceptance — per client

A client is done when all of these are observable:

1. `Encore` appears in the Layout picker; choosing it applies without a
   restart and survives one; leaving it restores the previous layout fully.
2. With Encore never chosen, every existing screen is unchanged apart from
   the §7 fixes, and the existing appearance tests pass unmodified.
3. An unknown stored layout id falls back to the client's default.
4. Each screen in §5 for that client matches its rendering and passes the
   design reference §8 checklist; each TV screen has its focus map.
5. §4.2 holds from every destination, checked with a remote or system Back.
6. The repository's own gates for the touched surface pass.
