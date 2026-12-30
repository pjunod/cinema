# Screenshot tour — Cinema across screens and features

**Status:** live · **Captured:** 2026-12-17

Companion to the [README](../../README.md) and [feature inventory](../FEATURES.md).
This page shows how the same library, television guide, and recordings appear
in the browser and native apps. [Client coverage](../CLIENTS.md) describes
platform differences.

All titles, programme names, artwork, media, channels, and recordings below are
synthetic demo content. The channels come from a stand-in tuner that serves
generated video and a fictional guide, and the server recorded from it; these
are interface captures, not evidence of a household tuner or a completed
hardware recording test.

## Native phones — browse, watch, and find recordings

The iOS and Android apps have their own native navigation and controls.
These captures show an iPhone 18 Pro simulator and an Android emulator at
Pixel 10 Pro XL resolution.

### Home

| iPhone | Android phone |
|---|---|
| ![Native iPhone Home with the synthetic demo library](../img/ios-home.png) | ![Native Android Home with the synthetic demo library](../img/android-home.png) |

### Live TV

Now/next information, favorites, and recording activity stay beside the channel
list. The guide uses fictional channels and programme names.

| iPhone | Android phone |
|---|---|
| ![iPhone Live TV channel list with demo programmes](../img/ios-live-tv.png) | ![Android Live TV channel list with demo programmes](../img/android-live-tv.png) |

### Recordings

Browse saved programmes, check upcoming recordings, and move into recording
activity. The sample saved entries point to generated demo media.

| iPhone | Android phone |
|---|---|
| ![iPhone Saved recordings with synthetic entries](../img/ios-recordings.png) | ![Android recordings with synthetic entries](../img/android-recordings.png) |

## iPad — native navigation with more room

The iPad Pro 11-inch capture shows the wider Home shelves and the native tab
bar. The recording view keeps its filters, tuner summary, and saved entries
together.

| Home | Saved recordings |
|---|---|
| ![iPad Home with native shelves and demo media](../img/ipad-home.png) | ![iPad Saved recordings using synthetic entries](../img/ipad-recordings.png) |

## Browser television — list and grid guides

The list emphasizes what is on now. The grid places airings on a timeline;
recording badges identify the specific programme being captured. The preview
plays generated sample video through the Live TV player.

### List guide

![Browser Live TV list with a generated-video preview and demo channels](../img/live-tv-list.png)

### Grid guide

![Browser Live TV grid with fictional airings and recording markers](../img/live-tv-grid.png)

## DVR — follow a capture and browse saved programmes

Activity combines recording cards with capture details: confirmed bytes, last
write, transfer rate, and the event timeline. Saved recordings have their own
browsing page. The values in these examples come from recordings of the
stand-in tuner.

![Recording activity and selected capture details using synthetic data](../img/recording-activity.png)

![Saved recordings in the browser, using synthetic programmes](../img/recordings-saved.png)

## Browser library layouts

The README opens with Theater. Catalog, Meridian, and Marquee arrange the same
library in different ways, alongside Classic; themes and appearance are
separate choices.

### Catalog

![Catalog layout showing generated demo artwork](../img/layout-catalog.png)

### Theater

![Theater layout showing generated demo artwork](../img/layout-theater.png)

### Meridian

![Meridian layout showing generated demo artwork](../img/layout-meridian.png)

### Marquee

![Marquee layout showing generated demo artwork](../img/layout-marquee.png)

## Capture provenance

The application source is from `main` at `b8345abfb`. The server and the native
iOS and Android apps were built from that source before capture, and each
client signed in to a disposable demo server holding only generated films,
shows, and artwork. Screen structure and rendering come from the application
views, not image mockups; simulator status bars were set to a fixed time.

The four saved-recordings views (iPhone, Android, iPad, and browser) are
from the 2026-09-15 capture at `39625f9fe105`, with fixture data.

The existing screenshot filenames and dimensions remain unchanged. Native
images use the simulators' pixel dimensions; desktop images use a
1360-pixel-wide browser viewport at 2× scale.
