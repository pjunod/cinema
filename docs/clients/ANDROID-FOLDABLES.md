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

`player/PlayerStage.kt` decides one of three arrangements. The video surface
is composed once in every arrangement; only its padding changes, so a posture
change or the panel toggle moves and resizes the existing `PlayerView` and
never recreates the view, the surface, the player or the session, and never
re-decides quality. The playback info panel's refit (`playbackInfoPictureInsets`)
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

The companion panel's right column is the season (read through the same item
reads the next-episode lookup uses); a film, an audiobook or a failed read
shows the overview the player already holds, so it is never empty. Choosing
an episode plays it through the existing play-next path. The panel's hide
control and the transport's "Show panel" button store the choice in the
viewer's preferences (`playerCompanion`).

## 4. Live TV

Half folded with a horizontal hinge, `WideLiveTvBrowser` draws the picture
above the hinge and the guide (or the On now list) below it, with the
watched channel, Captions and Fullscreen on one row. The tuner session and the
player are untouched; like every Live TV arrangement, the new host builds its
own `PlayerView` for the same player (`LiveTvPlayerSurface`), so nothing is
retuned and no second tuner lease is taken.

## 5. The series page

`detailSplit` splits an item page with children at a vertical hinge: the
details, actions, Info and editions left of it, the episodes (or seasons)
right of it, each in its own list. Either side narrower than its least width
(300 dp left, 320 dp right) keeps the single column: with Meridian's 208 dp
rail the left side of an 852 dp screen is about 218 dp, so Meridian keeps one
column. A television never splits. Every section and action of the single
column is still drawn; companion-remote keys scroll the pane they are in
(`detailRemoteTarget`).

## 6. The PDF reader

With a vertical hinge the reader shows a spread: page 1 alone right of the
hinge, then 2-3, 4-5, so even pages are always left. A landscape-shaped page
stands alone across both sides and its portrait partner alone on its own
side, so the pairing after it does not shift (`readerSpread`). Each page fits
whole on its side; one pinch zooms and pans the spread, 1x to 4x. Pages are
rendered one at a time under the existing render lock with the same bitmap
bounds. Without a hinge the reader is unchanged.

## 7. What an emulator cannot show

Dolby Vision and HDR output, the real hinge's sensor timing, and the outer
screen's exact density all need the phone. The emulator checks are listed in
the pull request that built this.
