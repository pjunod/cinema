# Apple UI redesign — Shared libraries, Live TV, phone tab bar, Settings

**Status:** built on `claude/apple-ui-redesign`, 2026-12-24 · **Owner:** Claude
(effort E-AC1F4D0E9B) · **Rules it is held to:**
[UI-DESIGN-REFERENCE.md](UI-DESIGN-REFERENCE.md)

The Android layouts were redone and the iPhone, iPad and Apple TV screens fell
behind them. The owner asked for a review against the design reference, a
rebuild of Shared libraries ("a web page where the CSS did not load"), and a
Live TV page with several picture sizes and a guide that is not a panel over
everything else. This page records what was built, the decisions taken and
what has not been checked.

## 1. Shared libraries

| Screen | Before | Now |
|---|---|---|
| Hub | A list of server names; each opened a second list | One Continue watching row across every server, then a section per server with its status and its libraries as artwork cards |
| Library | A text list with a toolbar search | A poster grid (six across on Apple TV and iPad, three on iPhone) with the search field in the page; wide rows for episodes and tracks |
| Title | Stacked unstyled buttons, one per file | Backdrop, facts line, one Play or Resume button that says the time left, Start over, Mark watched, a version chooser only when there is more than one playable file, synopsis, and more from the same library |
| Servers and invitations | Raw identifiers and generations on every row | One themed form: invite, use an invitation, each connected server with a plain status and its actions; identifiers and addresses under Details |

Presentation text and sizes live in
[SharedLibraryPresentation.swift](../../clients/apple/Sources/SharedLibraryPresentation.swift)
so the copy is unit tested without a view. Colours are palette tokens only, so
every layout and theme keeps working.

The hub reads the first eight titles of each library to draw its card. The
sharing API returns no title counts and supports text search only, so the
screens show no counts and no filter chips.

Every remote-control key the old screens registered is kept, as are the focus
restorations the Apple TV journeys check.

## 2. Live TV

### 2.1 Picture sizes

On iPhone and iPad under Encore these sizes are gone: the guide's own bar
expands the guide instead. See
[ENCORE-DESIGN-CONTRACT.md](ENCORE-DESIGN-CONTRACT.md) §5.3.1.

`LiveTvPictureSize` (Small, Medium, Large) is how much of the page the picture
takes while a channel plays. Full screen is the fourth choice: a presentation,
not a stored size. On now and Guide each remember their own size (On now
starts at Large, Guide at Medium), because a list wants a large picture beside
it and a grid wants its rows.

| Device | On now | Guide and Recordings |
|---|---|---|
| Apple TV | Picture beside the channel list; Large leaves the list its 620 pt column, Medium takes 46% of the width, Small 30% | Picture in a stage above the grid: 284×160, 512×288 or 768×432 |
| iPad | Picture panel takes 36%, 46% or 57% of the width beside the list (stacked in portrait) | Picture in a stage above the grid or the recordings, 280, 420 or 600 pt wide and never more than half the page |
| iPhone | Full-width picture, or a 160×90 strip beside the title | The same picture stays above the page |

On Apple TV the control is a `Picture` group in the toolbar, between the
summary and Search. It is shown only while a channel plays and the layout
draws the picture beside its content (not on Recordings, not in the Over
picture layout).

**Apple TV focus map, toolbar row:** On now · Guide · Recordings → Small ·
Medium · Large · Full → Search → Guide time (Guide only) → More. Left and
Right move along the row. Down from any of them enters the page and is
remembered, so Up from the page returns to the control it left; if that was a
size and the picture has since stopped, Up returns to On now or Guide instead.
Selecting a size keeps focus on it. Selecting Full opens full screen; Back
returns to the page.

### 2.2 The guide in the page

On iPad the guide and the recordings were sheets over the page. They are pages
of Live TV now, like on Apple TV, and the picture stays above them: taking it
away left the sound and the tuner running with nothing to look at (finding N2
in [NATIVE-LAYOUT-FOLLOWUP.md](NATIVE-LAYOUT-FOLLOWUP.md)). On iPhone the three
views are segments that are always on show instead of a menu.

### 2.3 Full screen

The guide reached from full screen is a lower third: three rows on a scrim on
Apple TV, 42% of the height on iPhone and iPad, with the picture still running
above it. iPhone and iPad full screen gain captions and stream information.

### 2.4 Type

Apple TV text on this page is at the 23 pt floor the rest of the app keeps.
Only the capital-letter tags (badge, eyebrow, station chip) sit just below it.
Station logos and the stream format chips stay wherever they were.

## 3. iPhone tab bar

With every server feature on there are eight destinations, and the system
folded the last four into a More list, which put Search and Settings two taps
down. `HomeTab.phoneBar` now gives the bar Home, Libraries, Live TV, Channels
and Search. Downloads, Recordings and Settings open from a gear on Home and
Libraries.

A tab with no entry in the bar cannot be selected, so a destination opened
from the gear is shown while it is selected and takes Channels' place; the
bar stays at five and keeps Search. Leaving it hides it again, so its screen
is told it disappeared once; its navigation stack and state are kept. Nothing
changes while everything fits in five, in the Meridian layout, or on iPad and
Apple TV.

The rule follows the device, not the width. A phone keeps its bottom bar in
landscape, and a tablet squeezed narrow keeps the system's tabs. Keying it to
width made the set of hidden tabs change whenever a window crossed between
compact and regular, and tearing the tab view down after such a change crashed
inside the system's tab coordinator
(`MeridianTests.testPersistentHostRetainsImplicitStackAndStateAcrossGeometryAndLayout`
caught it).

## 4. Settings

Each row carries one line saying what it does (`SettingsRowLabel`), in place
of a paragraph under the section. The Apple TV Live TV layout picker lists the
layouts on offer, so it no longer shows Preview twice.

## 5. Evidence

Run on simulators on 2026-12-24 (Xcode 27.3; iOS and tvOS 27.2 runtimes):

| Check | Result |
|---|---|
| Apple TV journeys: Shared library route, Shared playback, guide tools, 77-channel guide, full screen, picture sizes, Settings picker, root tabs, recordings | see the pull request |
| iPhone journeys: five-tab bar and gear, portrait guide, Live TV picture kept across On now, Guide, Recordings and full screen | see the pull request |
| iPad journey: the same Live TV journey | see the pull request |
| Unit tests: `SharedLibraryPresentationTests`, `PhoneTabBarTests`, and the full iPhone suite | see the pull request |

`MeridianTests.testStandardRestoresAdaptiveNativeTabsAndRetainsSettingsAcrossLayouts`
fails on this Xcode on unchanged `main` as well (the tab controller reports no
tabs); it is not caused by this work.

## 6. Not checked

- No physical iPhone, iPad or Apple TV. Everything above is from simulators,
  whose fixture video is black.
- Sharing management was compiled and read, not driven end to end against two
  real servers.
- Landscape iPad and the Over picture layout were compiled, not looked at.

## 7. Review findings

Two adversarial reviews ran before the pull request. Fixed from them:

- Shared title: Play waited for the row of other titles; Apple TV did not
  re-read the title after playback, so Resume and Start over went stale.
- Shared library on Apple TV: Load more and the search field are focus
  sections, reachable from every column.
- Shared hub: a Continue watching failure says so; each server is read once.
- Invitations: the Tailscale links and Stop waiting sit beside the message,
  not inside one panel.
- Live TV holds the picture's place during a channel change
  (`LiveTvPlayerController.retuning`), so the page does not jump.
- iPad: the stage is as tall as its picture and never more than two fifths of
  the height, with a short form of the details beside a small picture; a
  narrow iPad uses the same stage on On now, so the sizes work in portrait.
- Apple TV On now: the detail column keeps 820 pt for its row of actions
  however small the picture.
- iPhone and iPad: Stream information opened in full screen no longer comes
  back as a sheet on the page.

Known and not changed:

- Choosing a version on an Apple TV Shared title rebuilds the chosen row;
  where focus lands afterwards has not been checked (no fixture has two
  versions).
- With exactly six destinations the phone bar shows four and the gear holds
  two, though one more would fit. The rule is kept simple: the same three are
  always behind the gear.
- Sharing management messages appear at the top of a long form.

## 8. Left for later

- Downloads is still a stock list.
- The Marquee shell on iPhone and iPad uses the system tab container.
- A Small or Medium picture on Apple TV Recordings: that page does not draw
  the picture today.
