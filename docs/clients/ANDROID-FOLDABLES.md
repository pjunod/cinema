# Cinema for Android on foldables

**Status:** built; phone acceptance open · **Written:** 2026-12-16

How the Android app uses a foldable's hinge, and why folding never restarts
playback. Built 2026-12-16 for the Pixel 10 Pro Fold (inner screen
2076 x 2152 px, about 852 x 883 dp); every rule below is decided from the
window and the reported hinge, never from a device model, so other foldables
and tall windows follow the same rules. Clamshells (half folded and upright,
and their cover screens) got layouts of their own the same day; their sizes
here, about 408 x 997 dp inside and 462 x 393 dp outside, are worked out from
published pixel counts and have not been read off a phone.

## 1. One reader of the fold

`ui/WindowFold.kt` is the only code that reads Jetpack WindowManager.
`ProvideWindowFold`, around the whole app in `MainActivity`, turns the
window's `FoldingFeature` into a `WindowFold` (flat or half open, vertical or
horizontal, bounds in window pixels) and provides it as `LocalWindowFold`.
It is null on a television, in picture-in-picture, and when the reported
hinge does not divide the window (split screen, a window beside the hinge).

Screens never ask WindowManager. A screen attaches `rememberNodeFold()` to
the node it lays out and gets that node's size and the hinge inside it, in its
own dp. Rails, insets and toolbars around the node are therefore already
accounted for. Each layout choice is a pure function with JVM tests
(`WindowFoldTest`, `PlayerStageTest`). There is no switch: the layouts are
how the app draws on such a window.

## 2. Folding keeps playback

The inner and outer screens have different densities. `density` was missing
from `MainActivity`'s `android:configChanges`, so a fold or unfold relaunched
the activity, which disposed the player screen and released the controller:
playback restarted from the last reported position. The activity now handles
`density` (Compose reads the new density from the configuration; the app has
no density-qualified resources besides launcher icons) and `colorMode` (a
screen with different wide-gamut or HDR capability changes it; nothing in the
app reads it (the window's own colour mode, §12, is a separate thing), and display HDR capability is already followed through
`DisplayManager`). The debug-only `MeridianTestActivity` carries the same
list. `adb shell wm density <n>` reproduces the old relaunch on any device.

## 3. The player

`player/PlayerStage.kt` decides one of four arrangements, for the library
player and for downloads (`OfflinePlayerScreen`, which has no companion
panel). In the library player the video surface is composed once in every
arrangement; only its padding changes, so a posture change or the panel
toggle moves and resizes the existing `PlayerView` and never recreates the
view, the surface, the player or the session, and never re-decides quality. The playback info panel's refit (`playbackInfoPictureInsets`)
combines with it: each side gives up the larger inset.

| Stage | When | Layout |
|---|---|---|
| Tabletop | hinge half open and horizontal, at least 160 dp above it and 248 dp below | picture wholly above the hinge, aspect kept; the transport below it, always visible |
| Tabletop, upright | the same, and the fitted picture leaves at least 136 dp (and a 48 dp margin above it) over the hinge, as a clamshell's narrow screen does | picture, then what is playing, above the hinge; the transport below it, and under that the episodes (or the overview) when 200 dp is left |
| Cover | no hinge, under 600 dp wide and at most 480 dp tall, and the picture keeps 85% of its fitted size beside a 160 dp strip | picture at the top; title, options, timeline and buttons in the strip |
| Companion | not compact, at least 300 dp spare under the fitted picture and two 300 dp columns; shown unless the viewer hid it | picture at the top; the transport left, the season's episodes right, split at a vertical hinge or at half the width |
| Overlay | everything else, every television, picture-in-picture, audio | the player as it has always been; a window of Cover's size whose picture leaves no strip draws Cover's short transport over it |

The order is Tabletop, Cover, Companion, Overlay.

A docked transport is the same `Controls` composable with the same actions and
remote keys, without the scrim, drawn by `player/PlayerDock.kt`. A dock is
**one column**: heading, details, timeline, buttons, options. Nothing in it is
layered over anything else. The first version laid the heading and the
transport over each other as two layers and reserved a fixed height between
them; the quality chips made the heading taller than that, and they were drawn
on top of the date. Now the controls have their places at the bottom and the
details above them give up whole lines when the room runs out.

The dock follows [UI-DESIGN-REFERENCE.md](UI-DESIGN-REFERENCE.md):

- play is the one accent-filled control;
- the options are an icon over a word (Subtitles, Settings, Info, Mini, and
  Next, Panel and Report where they apply), the same in both themes;
- every target is at least 48 dp, the timeline's included;
- the chips sit beside the title from 600 dp of dock width, under it below that.

The cover screen's strip, and any other window that small (half of a phone's
split screen), has room for the options' icons only. It leaves out Report, and
a pending enhancement is its ring without the words.

Docks keep clear of cameras and of any system bar that shows: a split screen
keeps the bars, and the downloads player does not hide them. A stage change
while a finger drags the timeline drops the preview and seeks nowhere.

`PlayerDockLayoutTest` draws the real controls at each window size, in both
themes, with large text, a long transcode reason and every option at once. It
fails when two things written overlap or leave the window, or when two controls
are too close for both to have a 48 dp touch area. With
`PLURX_SCREENSHOT_DIR` set it writes each case as a PNG.

It never hides, which
the input contract's inline chrome already describes: idle and a tap on the
picture do nothing, and Back leaves at once instead of hiding first
(`dockedOutcome`).

Half folded on a table it does go dark (`player/DockDimming.kt`). Dimming is
a look, not hiding: the controls stay composed, the contract's outcomes are
unchanged, and Back still leaves at once. After 5 s without a touch or key
while the film plays, everything outside the picture fades to black in
600 ms (back up in 150 ms; at once with animations off), leaving the title,
the time left, a thin progress line and the pause button's outline (or the
pad's) very dim, with "Touch anywhere to bring the controls back". Nothing
there is clipped: in a dock too short for all of it the hint is left out
first, then the pause outline. The
picture's own brightness never changes. The first touch anywhere, the
picture included, and the first key (its repeats and release too) only
bring the controls back; Back and the volume keys keep their meaning.
`dockDimArmed` decides it: not while paused, buffering, failed, with a
panel, menu, sheet or pinned stats strip open, while a seek is pending,
while Skip intro or credits is offered (a skip taken in the dark would cost
two touches, and the offer lasts a minute or two), or with touch
exploration on, where the first touch is TalkBack's. The season list in the
dock goes dark too; it stays composed under the dark layer, so its scroll
position survives.

On a table the viewer can trade the buttons for a touchpad
(`player/PlayerTouchpad.kt`, the viewer preference `playerTouchpad`, off by
default). The switch is an option like the others, "Touchpad" one way and
"Buttons" the other. In the options row where every option keeps 56 dp with
it (a book foldable's row holds eight); on a clamshell, whose row already
holds up to seven in 376 dp, it sits at the end of the title's line, where
the heading band above the hinge has the height (`touchpadSwitchInRow`).
In touchpad mode the heading and a thin timeline (elapsed, a line, the
total; nothing to grab) keep 8 dp clear of each other (the overview gives up
a line first) and stay above the hinge on an upright clamshell and at
the top of the dock on a wide screen; below them one rounded pad fills the
dock, and Subtitles, Next episode where offered and Buttons sit under it.
The season list gives its room to the pad (`withTouchpad`).

On the pad a gesture locks to the axis it first moves along past the touch
slop. Across the middle it scrubs relative to where the film is, five
minutes per pad width (under a second per dp on a clamshell's pad: a line of
dialogue can be found again; long jumps are the timeline's), through the
same pending seek the timeline uses, seeking once on lift; a cancelled
gesture or a second finger seeks nowhere. A tap plays or pauses. Up or down
the left strip sets this window's brightness (never the system
setting; the window's own value is put back when the player leaves or the
table ends), the right strip the media volume. The pad is excluded from the
system Back swipe. To TalkBack the pad is one node whose click plays or
pauses, with Back and Forward 10 seconds as actions, and the strips are
adjustable sliders, named whether or not their word is shown. Each strip is
72 dp with its word under it; a word that does not fit whole is left out
(the icon stays), and a pad wide enough to keep 360 dp between the strips
(a book foldable's) widens them to the words' natural width
(`padStripWidth`); with touch exploration on the pad takes no gestures.

While a seek is pending on a table, from the pad, the timeline or a key, a
card over the picture shows the target time and how far it is (+3:10).
When the file's chapters (from the item's file record) hold the target, the
card adds the chapter's title and its still from
`/files/{id}/chapters/{index}/thumb`; without one (no chapters, a 404, still
loading) it is the same card with the words alone. The server keeps no
per-frame previews.

Visibility is state, not a moment: what is on screen is the viewer's chrome
request or the docked stage (`DockedChrome`), read through a `State`, so a
timer or callback started before a fold sees the stage as it is now. The idle
timer does not run while docked (`idleHideArmed`); undocking shows the overlay
chrome and the timer hides it again. The dark dock above has its own wait.

The docked transport grows with its dock (`transportScale`): from today's
size at 248 dp of dock to the approved 96 dp play and 68 dp skips at 400 dp,
limited by the width five buttons need. On a table without the episodes on
screen the dock also offers Next episode, found by the lookup autoplay uses; a film or a last episode gets none.

Each player builds its media session with its own id. Moving to the next
video composes the next player before the last is disposed, and two sessions
with Media3's default empty id cannot coexist: on main, autoplay of the next
episode crashed the app.

The companion panel's right column is the season (read through the same item
reads the next-episode lookup uses); a film, an audiobook or a failed read
shows the overview the player already holds, so it is never empty. Choosing
an episode plays it through the existing play-next path. The panel's hide
control and the transport's "Show panel" button store the choice in the
viewer's preferences (`playerCompanion`).

## 4. Live TV

Half folded with a horizontal hinge while a channel plays or tunes, the
screen goes edge to edge: the picture takes the whole area above the hinge,
and below it sit the browser's toolbar on one row (Leave, Stop, On now, Guide,
Recordings, Favorites, Search, Layout, More; the status line is dropped), the
watched channel with Captions, and the guide or On now list.

`liveTvHoldsPicture(playing, busy, watching)` decides whether Live TV holds
the picture area: while a channel plays, and while one tunes, first or in
place of another (busy with a channel being watched). A channel change from
the guide below the hinge therefore keeps tabletop, with the picture area
black and the "Starting …" message in it until the new channel attaches.
Loading the lineup (busy, nothing watched), a stop and a failure (both clear
`busy` and `watching`) give up the area, and the browser returns.

Tabletop wins over full screen: full screen is remembered and returns on
unfolding, and the full-screen input adapter and immersive overlay do not
apply. Choosing the playing channel in tabletop does nothing rather than go
full screen. There is no separate Back button: the top bar's Back only
navigates away (Live TV then stops unless something retains it), Leave stops
the channel and navigates away, and the system Back gesture still does the
former. Stream info, which full screen's controls offer elsewhere, is in the
toolbar's More, and opens as the bottom sheet; info open in full screen stays
open as that sheet when the device folds and returns to the full-screen panel
on unfolding. The sheet's Pin sets full screen with the strip pinned, which
tabletop ignores until the device unfolds. Captions open as the same dialog
in every arrangement. Full screen's own More menu is closed on entering
tabletop, since nothing would draw it.

The Guide's channel column (‹ Now › wrapping, names clipped under their
numbers) looks the same on main's flat Guide at this width: it uses the
television grid metrics. That is pre-existing and not changed here.

Unlike the library player, Live TV's arrangements each compose their own
`PlayerView` (`LiveTvPlayerSurface`), so a posture change builds a new view on
the same ExoPlayer: the view is recreated, the player, the tuner session and
the lease are not, and nothing is retuned.

On a compact width (an upright clamshell, with at least 320 dp below the
hinge) the phone's browser keeps its shape and the fold moves its parts: the
picture and, under it, what is on (channel, programme, times, progress) above
the hinge; the top bar, the picture's actions at 48 dp (picture-in-picture
among them), the toolbar and the list below it. While a channel tunes, Stop
stands in for the actions. `LiveTvClamshellLayoutTest` checks that the programme's lines
fit above the hinge at normal and large text.

## 5. The item page

`detailSplit` splits an item page with children at a vertical hinge: the
details, actions, Info and editions left of it, the episodes (or seasons)
right of it, each in its own list. Either side narrower than its least width
(300 dp left, 320 dp right) keeps the single column: with Meridian's 208 dp
rail the left side of an 852 dp screen is about 218 dp, so Meridian keeps one
column. A television never splits. Every section and action of the single
column is still drawn; companion-remote keys scroll the pane they are in
(`detailRemoteTarget`). Seasons, or any poster children, fill the right pane
as a grid of 132 dp posters (`detailChildColumns`).

Half open with the hinge across the page (a clamshell propped up like a
laptop, a book foldable on a table), `detailTabletop` puts the artwork and
the words above the hinge and everything else below it. Above: the backdrop
edge to edge, fading to the page colour at its foot, with the title (32 sp
bold), the meta line and up to three lines of synopsis over the fade, and
Back on its own scrim at the top. The words sit on a scrim to the page colour
(90% where they start, 56 dp of fade above them), so muted text holds 4.5:1
over the brightest frame in either theme. Without a backdrop the poster is
drawn whole (fitted, never cropped or stretched) between Back and the words;
without either, a plain ground. The synopsis gives up lines before the title
and meta line do; when it is cut short the list below ends with it whole,
under "About", after the episodes (or seasons) and the Info or Media section,
so the words never show twice in one view and the episodes stay right under
the actions. Being the last item it moves no companion-remote key's index.

Below, the flat page's own list, starting 8 dp past the hinge's far edge: its
first item is the primary action ("Resume S1 E4", the label the page already
computes) as a 56 dp accent button across the width, the other actions in a
row under it, then the rest of the header (breadcrumb, quality pills, the
Marquee selection line, ratings, tags, offload), and after it the same
sections in the same order as flat. At 408 x 997 dp and normal text a
season's first four episode rows are in the first view. Episode rows there are compact: a 96 dp
still with a thin progress bar on the one under way, the title, and its length
with "watched" or "29 min left" (`episodeStatusLine`). The upper half holds
still while the list scrolls. The hinge strip and 8 dp each side of it carry
nothing.

It applies to shows, seasons, episodes, films, videos, audiobooks and any
other item page; photos and books keep the flat page (their page is the
picture or the reader). It needs at least 240 dp above the hinge and 240 dp
below it, measured on the page's node (`rememberNodeFold`), so a shell's
navigation bar or rail is already accounted for and stays as it is. Never on
a television, never with the hinge flat, and never when `detailSplit`
applies.

Flat and half folded are the same `LazyColumn`, so folding or unfolding on
the page keeps its scroll position and every section's state (an opened Info
section, the chosen version and tracks, a half-loaded section). The header
item's stateful parts (the actions with their pending writes, the tags, the
offload poll) are movable content, carried between the flat and half-folded
header rather than started again. Nothing is fetched again. The page does not
scroll to the episode under way on arrival: that would push the primary
action, which plays it, off the top of the lower half; the row is marked with
its progress instead.

Companion-remote keys keep the flat order; `detailRemoteTarget(…, tabletop =
true)` sends Back to the still upper half (`DetailPane.Top`, nothing scrolls)
and every other key to the single column's list index. D-pad and keyboard
Down from Back land on the primary action.

`DetailTabletopLayoutTest` draws the real page (`DetailContent`) at the
clamshell's 408 x 997 dp with the hinge at 498 dp and the Pixel Fold's
852 x 883 dp with it at 441 dp, in Marquee, the standard layout and Meridian:
a season with a resume episode, a film, a very long title, no artwork, a
poster only, 1.3x and 2x text, under an 80 dp navigation bar, and flat. It
fails when the synopsis shows twice in the first view, when a season's first
episode row is not in it, when the whole synopsis is not after the last
episode, when anything written overlaps another or leaves the window, sits in
the hinge strip, when the title is not above the hinge or the primary action
is not 56 dp across the width directly below it, or when two targets are too
close for 48 dp each. It also folds and unfolds on the page and checks the
scroll position and an opened Info section survive, and that Down from Back
reaches the primary action. With `PLURX_SCREENSHOT_DIR` set it writes each
case as a PNG, with a bright stand-in backdrop as the scrim's worst case.

## 6. The PDF reader

With a vertical hinge the reader shows a spread: page 1 alone right of the
hinge, then 2-3, 4-5, so even pages are always left. A landscape-shaped page
stands alone across both sides and its portrait partner alone on its own
side, so the pairing after it does not shift (`readerSpread`). Each page fits
whole on its side; one pinch zooms and pans the spread, 1x to 4x. Pages are
rendered one at a time under the existing render lock with the same bitmap
bounds, and travel with the spread they were rendered for
(`RenderedSpread`): while a page turn renders, the old bitmaps are never drawn
under the new spread's layout or label. Without a hinge the reader is unchanged.
`PdfSpreadPinchTest` pinches the real spread with a finger on each side of the
hinge: both pages zoom together, zoom stops at 4x and returns to the whole
spread at 1x, a zoomed spread pans with the fingers as far as its edge, and
the next spread starts unzoomed.

## 7. The TV remote on a cover screen

The phone's remote for a Cinema TV (`remote/RemoteCompanionViews.kt`) is one
scrolling column of buttons. `remoteLayout` gives a short window the remote
in one view instead (`remote/RemoteShortViews.kt`): the player's
`shortWindow` (under 600 dp wide, at most 480 dp tall, never a television),
when what the cutouts and bars at its sides leave is at least 360 dp wide.
A clamshell's cover screen gets it either way up, and so does half of a
phone's split screen; everything else keeps the column.

At 462 x 393 dp, inside the window's safe-drawing insets and a 16 dp margin:

- **Heading.** What plays in bold 16 sp and "Playing on" the TV under it in
  the muted colour; with nothing playing, the TV's focused label and its
  name. Beside it a menu button.
- **Pad.** A 208 dp circle on the surface colour: 56 dp arrows that repeat
  while held, as the column's always did (`beginHolding` / `stopHolding`;
  TalkBack's click sends one step), and the accent-filled 76 dp Select.
- **Buttons.** 56 dp circles in a 3 x 2 grid: back 10 s, play or pause,
  forward 10 s; Back, Home, and Subtitles, which opens the TV's track list
  (the first kind there is when there are no subtitles). Under them a thin
  progress line with the position and length; live TV has no length and
  the grid centres instead.
- **Status.** The last command's outcome, one line.

`remotePadMetrics` sizes the body from the room it gets: a camera's or a
bar's inset first shrinks the grid's buttons to 48 dp, then the pad, never
under two 48 dp arrows and a 56 dp Select. A body too short for that (the
keyboard is up) scrolls. Large text truncates the heading to one line each;
icons carry the buttons, each with a spoken label.

The wire protocol carries no artwork and no volume, so neither is drawn:
there is no thumbnail hole, and the room a volume control would take goes to
the progress line. Nothing in the protocol or the server changed.

Everything the column offers is reachable here. The menu holds Stop, the
other track kinds (Choose audio, Choose quality), "Type text for the TV",
"Choose another screen" and Close. Three states stand in for the pad while
they matter (`remotePanel`): not in control, who is and Use as remote or
Take over; the TV's track list open, its choices by kind; the TV asking for
text, the field with Send and "Show the pad", until the TV asks again or the
menu brings it back. The grid stays beside them, disabled when it cannot
act. Choosing a screen, pairing and an offline screen are the column's own
content under a short heading with Close, scrolling when it must.

Both layouts are drawn by one composable, `RemoteCompanion`, which owns what
the viewer typed and the effect that closes the controller when the remote
leaves the screen. Folding or unfolding with the remote open only switches
the layout inside it, so the session, control of the TV and any typed text
stay. When each layout owned that effect, the swap disposed one and closed
the controller.

The column shares the new pad; its other buttons and their order are as
before.

`RemoteShortLayoutTest` draws the real remote on the cover screen with and
without a camera inset, on a split screen under its status bar, playing,
live, idle, waiting, not in control, with no screen chosen, unpaired, with
the track list and with text asked for, at 2x text and in both themes. It
fails when two things written overlap or leave the window, when a control's
48 dp touch area meets another's, or when a control lies under a camera or
bar; with `PLURX_SCREENSHOT_DIR` set it writes each case as a PNG. It also
presses every button and menu item and checks what is sent, and resizes the
remote between the cover and the inner screen to check that the controller
stays. `RemoteLayoutTest` covers the pure decisions.

What is not proven: whether closing a Razr with the remote open pauses the
activity on the way to the cover screen. A pause ends the remote's session
by design (`sceneChanged`), and that has to be read off the phone.

## 8. Sleep timer

The player's Settings panel offers a sleep timer on every touch window, for
the library player (video and audiobooks) and for downloads; a television
has none. Choices: Off, 15, 30, 45 and 60 minutes, and End of this episode
(film, or part of an audiobook). The bedside and listening views open the
same choices from their own control.

`player/SleepTimer.kt` is a pure state machine on the monotonic clock
(`SystemClock.elapsedRealtime`), tested in `SleepTimerTest`. A minute timer
keeps counting while the video is paused; End of this item counts the
item's own position against the player's own length where it is the item's
(a whole file or a finished VOD session), otherwise the catalogue's, and
the item ending spends it whatever its clock says (`sleepItemEnded`). Over the last 10 seconds the player's own volume fades
to nothing; at zero the player is paused as a viewer pause (so progress is
saved by the screen's ordinary pause listener and `PlayerScreenOn` lets the
screen sleep), the volume is restored, and an item that ended under End of
this item does not move on to the next one (`holdsNext`, also for an
audiobook's next part) until the viewer plays again. A touch anywhere during
the fade brings the volume back and offers "15 more minutes" or "Turn off
timer"; unanswered for a minute, the fade starts again and then stops.

The timer is owned by `PlaybackCarry`, above any one player. Each player
screen holds it from the moment it opens (`HoldPlaybackCarry`), so loading,
a quality change, Retry and a new audio route keep the timer, the bedside
view and listening. Moving on to the next episode or part, or picking
another episode from the player's own list, hands it on
(`PlaybackCarry.handOn`), however slowly the next one loads; any other
title starts afresh, and when the last player screen leaves (loading, after
a failure, or playing), playback is over and all three are reset. The
sampler is a coroutine of the player; Compose pauses frames, not coroutines,
when the activity stops, so it keeps running with the screen off. The volume
it writes is carried across a prepared replacement like any other volume.

## 9. Bedside view

A clamshell propped like a tent on its cover screen becomes a bedside clock
that plays something (`player/BedsideView.kt`). It is another arrangement
over the same `PlayerView`: the picture's insets drop to none, the view is
switched to zoom so the picture fills the window, and the view draws over it
a 50% scrim, the clock at 72 dp with the full date under it (the device's 12
or 24 hour setting), the sleep timer as an accent pill ("Stops in 18 min",
"Sleep timer" when none runs) that opens the choices, and at the bottom a
64 dp accent pause, the title, a thin progress line, "29 min left" and
Watch. The clock is a face: it keeps its size at any text scale. Over the
timer's last ten minutes the scrim darkens from 50% to 85%
(`bedsideScrimAlpha`), and every two minutes the content moves within 4 dp
round an eight-step loop (`burnInShift`) so an OLED does not keep one
pattern. The screen stays on while it plays and sleeps when the timer stops
it.

**Propped.** `ui/HingeAngle.kt` reads the public hinge-angle sensor
(`Sensor.TYPE_HINGE_ANGLE`, API 30, no permission) in one place beside
`WindowFold.kt`, and only on a device with a hinge
(`PackageManager.FEATURE_SENSOR_HINGE_ANGLE`, or a fold already seen) while
a cover-sized window or the close preference needs it, and only while the
activity is started and for 1.5 s after it stops. A reading recomposes
nothing unless the tent comes or goes.
`proppedLikeTent` is true for a cover-sized window (`shortWindow`) with no
fold in it while the hinge reads 30 to 150 degrees, and stays true until it
leaves 25 to 160. A device without the sensor, or one that reports nothing,
is never propped; the manual doors below still work.

**The first tent is an offer, not a takeover.** Propped, the ordinary cover
player stays; its transport's Bedside control (the moon over the word) is the
offer. Tapping it while propped, or choosing a sleep timer on the cover
screen, opens the bedside view and remembers that (`bedsideOnTent`, off by
default), so later tents open it by themselves; leaving the tent ends a view
the tent opened (`bedsideAfterPosture`). Watch (or Back) leaves the view and
clears the memory, so a viewer who watches films in tent mode is not dimmed
every time. Unpropped, the same control opens the view without touching the
memory. Opening the phone leaves it.

Nothing about the offer is drawn over the picture. The cover stage docks its
transport, which never hides, so a control in the picture's corner would stay
on the picture for as long as the phone stood propped.

The cover transport has no room beside the title for more options, so
Bedside and Listen sit at either end of its buttons row (`ButtonsBetween`),
each its icon over its word like every docked option (`DockOption`), only
on a device with a hinge. Each takes what the buttons leave, from 64 dp down
to its 48 dp target (`nightOptionSlot`), so a cover down to 408 dp keeps both
whole beside all five buttons, and its word stops growing at 1.25x text so the
fixed strip never cuts it off. A narrower cover (an upright one, about 393 dp)
has no room for five buttons and two 48 dp options, so the buttons leave out
their ±30 s skips (`transportCompact`) and keep ±10 s and play at full size:
shrinking every target or wrapping the row onto the picture would cost more.
Focus sent to a left-out skip lands on the ±10 s one beside it. A docked transport (408 dp clamshell
dock: at most seven 48 dp options) gets neither, and has both in its
Settings panel.

## 10. Close it and keep listening

Closing the phone must never surprise someone who closes it to stop. So
keeping the sound is the viewer's choice, in two ways:

- **Listen**, the per-video path: in the overlay's options and the cover's
  buttons row on a foldable, and in the Settings panel. The picture goes off
  at once and the sound goes on, whatever the hinge or the lock button does
  next, until Watch on this screen (or Back).
- **"When you close the phone"**: Stop (the default, what closing always
  did), Keep listening with headphones, Keep listening always. In Settings →
  Playback and in the player's Settings panel, only on a device with a hinge.
  "With headphones" asks the media route at the moment of closing
  (`AudioManager.getAudioDevicesForAttributes` from API 33, otherwise the
  connected outputs): wired, USB, Bluetooth A2DP, LE headsets and hearing
  aids count; the speaker and LE speakers, HDMI, line out and car buses do
  not. A classic Bluetooth speaker or car kit cannot be told from headphones:
  both are A2DP and the device class needs a Bluetooth permission the app
  does not hold, so they count as headphones.

**What closing is** (`ClosingWatch`). A movement, never a state: the hinge
reading falling to 10 degrees or less, or, without a reading, the fold
moving toward shut (flat to half open, or half open to gone), within 1.5 s
of the activity stopping (a hinge already under 90 degrees at the stop may
also report shut up to 1.5 s after it; a phone locked open and then shut
starts nothing) or of the fold leaving a window that stays on screen (the cover
screen). A reading above 90 degrees rules a close out. The fold is seen
only while the activity is started, so the first fold seen after a stop
says where the hinge is, not that it moved.

**What opening is.** A listen that closing began ends when the phone is
seen open with the activity started: a fold in the window and, where the
hinge is read, a reading above 10 degrees (`seenOpen`). The window does not
always report the fold moving while the screen is off, so the fold it last
reported may be stale; the hinge reading decides, and until one arrives the
listen stays. A device without the sensor goes by the window, looked at
again after every start. A listen the viewer asked for stays until Watch.

| What the viewer does | Stop (default) | Keep listening | Listen chosen |
|---|---|---|---|
| Closes the phone, screen goes off | pauses, as always | sound continues, screen off | sound continues |
| Closes it, the app goes on to the cover screen | plays on with the picture, as always | listening view on the cover | listening view on the cover |
| Opens it again | as always | picture back, same session | still listening until Watch |
| Lock button, phone open | pauses, as always | pauses, as always | sound continues |
| Lock button, already closed on the cover screen | pauses, as always | pauses, as always | sound continues |
| Home or switching apps | as always: picture in picture where the player offers it, otherwise it pauses | as always | sound continues; there is no picture to float |
| Headphones unplugged | pauses (becoming-noisy, on for video too) | pauses | pauses |

"Keep listening with headphones" is "Stop" when nothing counted as
headphones is the route at the moment of closing.

**How the sound keeps going.** `Controller.setListening` is the one switch.
For the presentation contract the picture being off is the hidden page
(`surfaceOwner.hidden`): no frame is owed, so the first-frame and
presentation proofs, frame-drop telemetry (`autoDecodePressure`), quality
adaptation and the continuous family's observation deadline are paused, as
they are behind a stopped activity, and report no failure. The sound is
still owed, so `audible()` (seen, or heard with the picture off) keeps the
stall guard's open-stall tracker and its recovery, and the target
presentation deadline, running; a seek or a recovery made with the picture
off settles on the audio clock as an audio plan's does
(`settleAudioPlaybackIntentIfPresented`), and playing establishes playback
without a first frame. The server's session and its heartbeat see ordinary
playback: the control reporter does not read visibility, and progress is
reported every 10 s while playing. `lifecyclePlaybackTransition` takes
`listening`: no owner pause, and an owner pause a close raced is lifted.

The media service (`PlaybackService`) must be attached before the app is in
the background, where a foreground service may not start. Listen attaches it
when chosen, with the activity on screen; a viewer whose close preference is
not Stop has it attached for the whole playback, so a video then shows the
media notification while it plays. The player takes a network wake lock
while listening, carried to a prepared successor. The decision is taken in
the player's own lifecycle observer, before the controller hears of the
stop, because a stopped activity's composition is paused.

Opening the phone, or Watch on this screen, gives the picture back at once:
the player never lost its session or its `PlayerView`, so nothing reopens
and quality is not re-decided. The video track is not disabled while
listening: decoding goes on into Media3's placeholder surface (or a warm
output) with the screen off, which costs battery, but re-enabling a
disabled track re-buffers from a key frame and goes through this player's
own track and recipe ownership, which is neither the same moment nor safe.

The listening view (`player/ListeningView.kt`) says where the sound is going
("Picture off. Sound continues in your headphones." or "on the phone's
speaker", from the live route), shows the poster, title and series, progress
with times, back 10, a 72 dp accent pause and forward 10, and Watch on this
screen and Sleep timer. On the cover the artwork sits beside the details;
on a taller window it is one centred column. The screen may sleep while
listening.

**Autoplay.** With the window on screen (the cover's listening view, or
Listen on an open phone) the next episode starts with the picture still off.
With the screen off it does not start until the screen is on again: the next
episode's player is created by composition, and Compose pauses composition
while the activity is stopped. The episode ends, the sound stops, and the
next one starts when the phone is opened or woken.

**Downloads** behave the same through the same layer and a media session
built only when listening needs it. The downloads player had no lifecycle
handling at all and played on, without a service, when the app went to the
background; it now pauses when stopped and resumes on return, like the
library player, unless the viewer chose to listen. Its media session drives
the raw player, so the same owner pause (`DownloadOwnerPause`) keeps a
stopped video paused when the notification, a headset or a car kit asks
it to play, and plays it on return.

Live TV is unchanged; audiobooks already play on with the screen off.

## 11. What an emulator cannot show

Dolby Vision and HDR output, the real hinge's sensor timing, and the outer
screen's exact density all need the phone. So do: whether the hinge sensor
reports at all and how its readings, the fold readings and the activity stop
are ordered when the phone shuts (the 1.5 s closing window is a guess);
whether a foreground media service started while the activity was visible
keeps a video's sound with the screen off on each maker's power management;
the tent angles at which a clamshell's cover screen shows the app; the
route a real Bluetooth device reports; and the battery cost of decoding
video into no surface. The emulator checks are listed in
the pull request that built this.

## 12. HDR on an upright phone

Android raises the panel for HDR only when one HDR layer covers a share of
the display that the phone's maker picks (`minimumHdrPercentOfScreen` in the
display configuration; AOSP's default is half). The picture's own layer was
the only HDR layer the app showed, and a 16:9 picture on an upright or
half-folded phone covers under a quarter of the display. Measured on a Razr
Ultra 2025 (Android 17, threshold 0.5 on the inner screen, 0.33 on the
cover): upright, `HdrBrightnessModifier` stayed at `NO_HDR` and HDR peaks
were held to SDR white, 172 nits; on its side the same film reached 803. A
Pixel 11 Pro XL sets the threshold to 0 and was never affected.

While a video host shows an HDR picture the window's colour mode is
`COLOR_MODE_HDR` (`player/HdrWindow.kt`): the platform's way for an app to
say its window holds HDR content. The window is then the HDR layer that is
counted, and the phone treats the upright picture as it treats the one on
its side. Every video host claims it through `HdrPicture`: the library
player, shared libraries' player, downloads, Live TV and library channels. A host claims only for a
picture that is decoding as PQ, HLG or Dolby Vision. The library player
also drops its claim in picture-in-picture, behind a failure and while
listening with the picture off; downloads behind a failure and while
listening. The mode goes back to default when the last claim ends. The
player, its view and its surface are untouched by the change
(`HdrWindowRenderingTest`, on a phone).

What the app does not decide:

- The mode is asked for only where the display holds SDR at its own
  brightness beside HDR (`Display.isHdrSdrRatioAvailable`, Android 14 on):
  elsewhere the platform would make the window wide-gamut instead, and on
  older panels raising brightness raises the controls too. Televisions and
  older phones are therefore unchanged.
- The platform drops the mode where the display's colour mode is not
  wide-gamut. On the Razr that is every Colours setting but Natural: with a
  saturated setting the window's request is ignored and the upright picture
  stays at SDR brightness.
- How far the panel rises is the maker's curve (`sdrHdrRatioMap`).

A black layer tagged BT.2020 PQ behind the picture also passes the
threshold, in every colour mode, and was measured doing so. It was not
built: its only purpose is to defeat the maker's rule.
