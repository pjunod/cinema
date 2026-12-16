# Cinema for Android on foldables

**Status:** built; phone acceptance open · **Written:** 2026-12-16

How the Android app uses a foldable's hinge, and why folding never restarts
playback. Built 2026-12-16 for the Pixel 10 Pro Fold (inner screen
2076 x 2152 px, about 852 x 883 dp); every rule below is decided from the
window and the reported hinge, never from a device model, so other foldables
and tall windows follow the same rules.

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

`player/PlayerStage.kt` decides one of three arrangements, for the library
player and for downloads (`OfflinePlayerScreen`, which has no companion
panel). In the library player the video surface is composed once in every
arrangement; only its padding changes, so a posture change or the panel
toggle moves and resizes the existing `PlayerView` and never recreates the
view, the surface, the player or the session, and never re-decides quality. The playback info panel's refit (`playbackInfoPictureInsets`)
combines with it: each side gives up the larger inset.

| Stage | When | Layout |
|---|---|---|
| Tabletop | hinge half open and horizontal, at least 160 dp above it and 200 dp below | picture wholly above the hinge, aspect kept; the transport below it, always visible |
| Companion | not compact, at least 300 dp spare under the fitted picture and two 300 dp columns; shown unless the viewer hid it | picture at the top; the transport left, the season's episodes right, split at a vertical hinge or at half the width |
| Overlay | everything else, every television, picture-in-picture, audio | the player as it has always been |

A docked transport is the same `Controls` composable with the same actions and
remote keys, centred in two rows and without the scrim. It never hides, which
the input contract's inline chrome already describes: idle and a tap on the
picture do nothing, and Back leaves at once instead of hiding first
(`dockedOutcome`).

Visibility is state, not a moment: what is on screen is the viewer's chrome
request or the docked stage (`DockedChrome`), read through a `State`, so a
timer or callback started before a fold sees the stage as it is now. The idle
timer does not run while docked (`idleHideArmed`); undocking shows the overlay
chrome and the timer hides it again.

The docked transport grows with its dock (`transportScale`): from today's
size at 200 dp of dock to the approved 96 dp play and 68 dp skips at 400 dp,
limited by the width five buttons need. On a table the dock also offers Next
episode, found by the lookup autoplay uses; a film or a last episode gets none.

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

## 7. What an emulator cannot show

Dolby Vision and HDR output, the real hinge's sensor timing, and the outer
screen's exact density all need the phone. The emulator checks are listed in
the pull request that built this.
