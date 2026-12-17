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
app reads it, and display HDR capability is already followed through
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

Visibility is state, not a moment: what is on screen is the viewer's chrome
request or the docked stage (`DockedChrome`), read through a `State`, so a
timer or callback started before a fold sees the stage as it is now. The idle
timer does not run while docked (`idleHideArmed`); undocking shows the overlay
chrome and the timer hides it again.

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

## 5. The series page

`detailSplit` splits an item page with children at a vertical hinge: the
details, actions, Info and editions left of it, the episodes (or seasons)
right of it, each in its own list. Either side narrower than its least width
(300 dp left, 320 dp right) keeps the single column: with Meridian's 208 dp
rail the left side of an 852 dp screen is about 218 dp, so Meridian keeps one
column. A television never splits. Every section and action of the single
column is still drawn; companion-remote keys scroll the pane they are in
(`detailRemoteTarget`). Seasons, or any poster children, fill the right pane
as a grid of 132 dp posters (`detailChildColumns`).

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

## 7. Sleep timer

The player's Settings panel offers a sleep timer on every touch window, for
the library player (video and audiobooks) and for downloads; a television
has none. Choices: Off, 15, 30, 45 and 60 minutes, and End of this episode
(film, or part of an audiobook). The bedside and listening views open the
same choices from their own control.

`player/SleepTimer.kt` is a pure state machine on the monotonic clock
(`SystemClock.elapsedRealtime`), tested in `SleepTimerTest`. A minute timer
keeps counting while the video is paused; End of this item counts the
item's own position. Over the last 10 seconds the player's own volume fades
to nothing; at zero the player is paused as a viewer pause (so progress is
saved by the screen's ordinary pause listener and `PlayerScreenOn` lets the
screen sleep), the volume is restored, and an item that ended under End of
this item does not move on to the next one (`holdsNext`, also for an
audiobook's next part) until the viewer plays again. A touch anywhere during
the fade brings the volume back and offers "15 more minutes" or "Turn off
timer"; unanswered for a minute, the fade starts again and then stops.

The timer is owned by `PlaybackCarry`, above any one player screen: the
next episode's screen is composed before the last is disposed, so the
timer outlives autoplay, and when the last player screen leaves, playback
is over and the timer, the bedside view and listening are reset. The sampler
is a coroutine of the player screen; Compose pauses frames, not coroutines,
when the activity stops, so it keeps running with the screen off. The volume
it writes is carried across a prepared replacement like any other volume.

## 8. Bedside view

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
a cover-sized window or the close preference needs it.
`proppedLikeTent` is true for a cover-sized window (`shortWindow`) with no
fold in it while the hinge reads 30 to 150 degrees, and stays true until it
leaves 25 to 160. A device without the sensor, or one that reports nothing,
is never propped; the manual doors below still work.

**The first tent is an offer, not a takeover.** Propped, the ordinary cover
player stays and shows a labelled "Bedside" control (the moon and the word)
in the picture's corner. Tapping it, or choosing a sleep timer on the cover
screen, opens the bedside view and remembers that (`bedsideOnTent`, off by
default), so later tents open it by themselves; leaving the tent ends a view
the tent opened (`bedsideAfterPosture`). Watch (or Back) leaves the view and
clears the memory, so a viewer who watches films in tent mode is not dimmed
every time. Unpropped, the moon in the cover transport opens the view
without touching the memory. Opening the phone leaves it.

The cover transport has no room beside the title for more options, so the
moon and Listen sit at either end of its buttons row (`ButtonsBetween`),
only on a device with a hinge; a docked transport (408 dp clamshell dock: at
most seven 48 dp options) gets neither, and has both in its Settings panel.

## 9. Close it and keep listening

Closing the phone must never surprise someone who closes it to stop. So
keeping the sound is the viewer's choice, in two ways:

- **Listen**, the per-video path: in the overlay's options and the cover's
  buttons row on a foldable, and in the Settings panel. The picture goes off
  at once and the sound goes on, whatever the hinge or the lock button does
  next, until Watch on this screen (or Back, or picture in picture).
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
of the activity stopping or of the fold leaving a window that stays on
screen (the cover screen). A reading above 90 degrees rules a close out.

| What the viewer does | Stop (default) | Keep listening | Listen chosen |
|---|---|---|---|
| Closes the phone, screen goes off | pauses, as always | sound continues, screen off | sound continues |
| Closes it, the app goes on to the cover screen | plays on with the picture, as always | listening view on the cover | listening view on the cover |
| Opens it again | as always | picture back, same session | still listening until Watch |
| Lock button, phone open | pauses, as always | pauses, as always | sound continues |
| Lock button, already closed on the cover screen | pauses, as always | pauses, as always | sound continues |
| Home or switching apps | as always: picture in picture where the player offers it, otherwise it pauses | as always | picture in picture, which ends listening; without it, sound continues |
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
library player, unless the viewer chose to listen.

Live TV is unchanged; audiobooks already play on with the screen off.

## 10. What an emulator cannot show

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
