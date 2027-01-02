# Playback info — one sentence when frames keep dropping

**Status:** accepted by the owner 2026-12-21; built on web, Android and Apple; device checks open (§6, §8) · **Written:** 2026-12-21 ·
**Owner:** Claude, effort `E-7E65CF2210` · **Amends:**
[PLAYBACK-INFO-DESIGN.md](PLAYBACK-INFO-DESIGN.md) §2.1, §2.4, §4 and §5

Playback info shows readings. It never says that something is wrong during
playback, or what the viewer could do about it. This amendment adds one
sentence, and a second one with a suggestion when there is something useful to
try. It starts with a single case: frames that keep dropping.

The contract field and all three clients are built (§6). Web and Android have not
been checked on a real device. Apple has, with normal titles only (§8).

## 1. What the viewer sees

On Overview, the sentence is a second line on the existing Playback health
row, with its own warning glyph:

```
 Playback health   28.4 s buffered · 0 interruptions
                   ⚠ Frames keep dropping during playback            ──▶
```

The Playback health page opens with the same sentence and the suggestion:

```
 ⚠ Frames keep dropping during playback.
   Try a lower quality.
```

| Situation | Sentence | Suggestion |
| --- | --- | --- |
| Frames keep dropping, and the viewer can choose a lower quality | Frames keep dropping during playback. | Try a lower quality. |
| Frames keep dropping, and there is no lower quality to choose | Frames keep dropping during playback. | None |
| Auto is reopening the stream because of the drops | None until the new stream plays | None |
| Nothing found, or the player cannot tell | None | None |

- The glyph on the first line keeps its meaning, which is buffering. The two
  lines can both carry one. While the player is buffering, the first line
  changes and the second stays as it was.
- The panel never says that playback is fine. No sentence means only that
  nothing was found.
- The sentence does not name a cause. Dropped frames alone do not show whether
  the decoder, the browser or something else is responsible.
- The suggestion is text, not a button. The quality menu stays the one place
  where quality changes.
- The sentence appears only in Playback info. It is not a notice over the
  picture and it is not in the stats strip.

## 2. When it appears and when it goes

Apple and Android already have a rule for sustained drops, in
`AutoDecodePressureWindow`
([Apple](../../clients/apple/Sources/PlayerControllerSupport.swift),
[Android](../../clients/android/app/src/main/java/tv/plurx/app/player/Controller.kt)).
The sentence uses the same rule, so the panel and Auto cannot disagree about
what counts:

- two intervals in a row, which takes three samples, each interval 1 to 5
  seconds long;
- at least 3 more dropped frames in each interval;
- playback moved forward by at least half of each interval;
- at least 4 seconds from the first sample to the last;
- the picture was playing with at least 10 seconds buffered, and no seek,
  pause or stream change was in progress. On the web the page must also be
  visible, because browsers drop frames in hidden tabs.

**Limit on the web.** For a copied stream with a very high bitrate, the web
player keeps less than 10 seconds buffered on purpose. In a simulated buffer,
the sentence still appeared at 69 Mb/s and never did at 80 Mb/s. The rule
prefers a missing sentence to a false one. Check it on a real title (§6).

The sentence goes away after 30 seconds of normal playback without another
qualifying pair of intervals, and at once when the player attaches to a new stream. Time spent
paused, seeking or buffering does not count towards the 30 seconds. The 30
seconds is a new number, chosen so that the line does not flicker. Confirm it
on devices.

**The existing detectors are not enough by themselves.** They run whenever the
stream has a quality candidate, which the server also sends for direct play and
for a chosen quality. But only Auto acts on the result. On Original or a fixed
quality, where a suggestion helps most, the result is discarded and the viewer
is told nothing. The window also starts again when the candidate changes. Each
client needs a second instance that depends only on the attached stream. Auto's
own instance and its behaviour do not change.

On Android the sentence is held back from the moment Auto asks for the reopen
until the new stream is attached. If the old stream is still playing 30 seconds
later, the reopen did not happen and the sentence can show again.

**Sample on a timer, every 2 seconds.** Android's detector takes a sample only
when Media3 reports dropped frames, and it reports them in batches of 50. A
steady loss of a few frames a second can arrive too slowly for the window to
see it. The new instance reads the decoder's dropped-frame counter instead.
Apple already samples every 2 seconds.

On Apple and Android, Auto reacts to sustained drops once in a player's
lifetime, by reopening the stream at a lower quality, and only when a lower
candidate exists. The sentence is held back only while that reopen is under
way. In every other case it shows as soon as the rule is met, Auto included. On
the web, Auto does not react to dropped frames, so the sentence can appear while
Auto is on.

## 3. Where it applies

| Surface | Dropped-frame count | Work |
| --- | --- | --- |
| Web | `getVideoPlaybackQuality()` | Port the window to JavaScript. Keep it apart from the [frame-drop recorder](FRAME-DROP-RECORDER.md), which the viewer can turn off. |
| Apple | None that can be used: AVPlayer's access log stays at 0 when the device cannot keep up | A different sentence, from how far the picture runs behind the clock (§8). |
| Android | Media3's decoder counters | Add the second window. |
| Linux player | mpv's renderer and decoder counts | Later. It has its own panel outside the shared fixture. |

Session kinds are D, R, T and C. Live TV comes later, because the windows do
not run in the Live TV players. Downloads have no Playback health topic.

## 4. Contract change

One field in `tests/playback/playback-info-fields.json`, added with the first
client that draws it:

| Key | Value |
| --- | --- |
| `id`, `label` | `finding`, "Playback finding" |
| `section`, `format`, `modes` | `NOW DECODING`, `text`, and standard, details and debug, as for `stalls` |
| `home` | `health`, drawn above the first group |
| `summary` | `overview` |
| `applies_to` | D R T C |
| `available_on` | the clients that draw it |

It is not a planned field: the contract test reserves those for Live TV. The
same change updates the field count in the design (§2.7) and corrects the `frames` note, which says AVPlayer does not expose
dropped frames. Copy report and Share report include the sentence because they
include every field.

A screen reader hears one phrase: "Playback health, 28.4 seconds buffered, 0
interruptions, warning, frames keep dropping during playback, button." The
sentence appearing or going never moves focus, and it is not announced by
itself. When the player is buffering too, the phrase says so first:
"Playback health, warning, buffering, 0.0 seconds buffered, 1 interruption,
warning, frames keep dropping during playback, button."

It adds no focus stop on televisions. Google TV divides Overview into pages by
height, so a row that grows while the panel is open could move other rows to
another page. On televisions the Playback health row therefore always keeps
the space for its second line, on every session kind in the field's
`applies_to`.

## 5. What stays a reading

Each of these needs evidence that no client has today. None becomes a sentence
without its own amendment.

| Reading | Why it is not a sentence yet |
| --- | --- |
| A low buffer | It does not say whether the network, the server or the device is slow. |
| Dolby Vision metadata left for the display | No client can see what the display does with it. |
| Output as PCM instead of the original bitstream | It can be correct for the connected equipment. |
| Fewer speakers than the track has channels | No client knows which speakers are driven. |

If a second sentence is ever added, only the strongest one shows. That
amendment has to say how the two rank.

## 6. Build order and checks

The Playback info files are being changed by `E-662EA958FD` (web),
`E-4226F41408` (Apple) and `E-88E46B6247` (Android). Each client starts after
its effort lands.

1. **Contract and web.** The window's tests cover a single burst, two
   qualifying intervals, a seek, a pause, a hidden tab, a counter that resets, a new
   stream, and the 30 seconds. *Check:* a row test draws the sentence only for
   D, R, T and C and never draws an empty one.
2. **Android, then Apple.** *Check:* the same cases on each client's window,
   one test that the sentence shows on Original quality, and one that the
   television pages do not change when it appears. Apple follows §8.
3. **On a real device per surface.** *Check:* a title that the device cannot
   play smoothly shows the sentence on Original, and a normal title played for
   30 minutes never does. The second check matters more: a false warning is
   worse than a missing one. On the web, also play a copied title of about
   80 Mb/s or more, where the buffer limit in §2 applies.

## 7. Alternatives that were not chosen

- **A new row on Overview.** Clearer on its own, but it adds a television
  focus stop that comes and goes, and pushes the rows below it.
- **Web and Android first, outside the shared contract.** Faster, but the
  design allows no field lists per surface.
- **No sentence.** The design does not ask for one. The Hades comparison's
  §5.13 does, and the
  [comparison lab document](CINEMA-COMPARISON-LAB.md#playback-info-evidence)
  already describes it.

## 8. Apple: the picture falls behind instead

The owner accepted this section on 2026-12-27. The readings came first, and the
sentence is now drawn from them.

On an iPhone Air (iOS 27.3), an overloaded AVPlayer dropped no frames. It showed
every frame, later and later. Each test frame carried its number in the picture,
and the number on screen was read when playback paused after 10 seconds:

| Clip | Picture behind the clock | `currentVideoFrameRate` | Access log's dropped count |
| --- | --- | --- | --- |
| 4K, 24 fps | 0.03 s | 24 | 0 |
| 4K, 60 fps | 0.00 s | 60 | 0 |
| 8K, 60 fps | 1.9 s | 48 | 0 |
| 4K, 60 fps, beside five more | 4.4 s | 32 | 0 |

So "Frames keep dropping" would be false on Apple. The sentence there is:

| Sentence | Suggestion |
| --- | --- |
| The picture keeps falling behind during playback. | Try a lower quality, when the viewer can choose one. |

**The evidence is the lag itself:** the playback clock minus the display time of
the newest frame, from the video output the player already keeps on its item. It
needs no expected frame rate. That matters because the server names one only for
video it encodes, and a copied or directly played original is where a device is
most likely to be overloaded.

**First, log only.** `PictureLagMonitor` takes a reading every 2 seconds, after 4
seconds of undisturbed playback, and never during a seek, resume, stream change,
external playback, picture in picture or the background. The lag is in real time
at any playback speed. It posts a `picture_lag` client log:

- when two readings in a row are at least 0.5 seconds late, at most once a
  minute;
- once a minute while that lasts;
- when two readings in a row are under 0.5 seconds again;
- as a summary when the item is replaced or stopped, if it had at least 5
  readings.

A reading with no new frame counts as unread, not as no lag. These numbers are
starting points; the device checks settle them.

**Checked on an iPhone Air (iOS 27.3) on 2026-12-27,** with titles from a real
library, a debug build, and every reading recorded. No reading reached 0.1
seconds, none was unread, and none could have raised a `behind` line:

| Title | Played | Readings | Furthest behind |
| --- | --- | --- | --- |
| 25 fps, 4K HDR10 | 30 min | 741 | 8 ms |
| 50 fps, HD | 30 min | 729 | 8 ms |
| 23.976 fps, 4K Dolby Vision profile 8 | 30 min | 737 | 42 ms |
| 29.97 fps, HD, direct play | 30 min | 737 | 33 ms |
| 23.976 fps, 4K Dolby Vision profile 7, 101 Mb/s | 5 min | 125 | 42 ms |
| 4K Dolby Vision profile 5 | 3 min | 74 | 41 ms |
| 4K HDR10+ | 3 min | 74 | 41 ms |

- The output gives frames to read for HDR and Dolby Vision.
- Pausing, seeking by 30 seconds, three seeks in a row, leaving the app and
  picture in picture stopped the readings each time. They came back 4 to 5
  seconds after playback was undisturbed again, at 3 to 32 ms.
- Leaving the app always started picture in picture, so the background without
  it was not seen.
- A server restart in the middle of a title attached a new item, and the readings
  started again without a false value.
- Closing the player posted its `summary` to the server.

**Still owed on the iPhone:** 59.94 fps, because no such title was found;
variable frame rate; interlaced sources; AirPlay; a speed of 1.5, if the player
offers one; and memory over long titles.

**No real title has made this phone fall behind,** the 101 Mb/s one included. So
the sentence is shown to stay quiet when it should, and not yet to appear when it
should: only the made clips above did that.

**Checked on an Apple TV 4K (3rd generation) on 2026-12-30,** muted, with
frame-rate matching on and every reading recorded. No reading reached 0.1 seconds
and none was unread:

| Title | Played | Readings | Furthest behind | Display |
| --- | --- | --- | --- | --- |
| 50 fps, HD | 30 min | 734 | 12 ms | 50 Hz |
| 23.976 fps, 4K Dolby Vision profile 8 | 23 min | 569 | 42 ms | 24 Hz |
| 25 fps, 4K HDR10 | 15 min | 355 | 15 ms | 50 Hz |
| 23.976 fps, 4K Dolby Vision profile 7, 101 Mb/s | 5 min | 118 | 42 ms | 24 Hz |
| 4K Dolby Vision profile 5 | 3 min | 75 | 41 ms | 24 Hz |
| 4K HDR10+ | 3 min | 74 | 41 ms | 24 Hz |

29.97 fps was played for under a minute at a time, at 33 ms or less. Pausing,
seeking and other speeds were not tried there.

**Memory on that Apple TV,** 40 seconds a run: the display process peaked at 416
to 448 MB with the readings and 440 to 448 MB without for 29.97 fps SDR, and at
548 and 538 MB for 4K Dolby Vision. Cinema used 18 to 19 MB either way. On the
iPhone Air the peaks were 373 to 388 MB with and 369 to 412 MB without, over 35
seconds of 4K.

**How it is drawn.** The sentence appears when two readings in a row are at least
0.5 seconds late. It goes after 30 seconds of playback without another such pair,
as in §2; paused time and unread readings do not count. A new item clears it at
once. It is held back while the stream is changing, and during AirPlay and
picture in picture. It is stricter than the log: an unread reading breaks the
pair, and a picture that changes fewer than 10 times a second, or a stream with a
prepared one decoding beside it, is not judged. So a slideshow does not raise it,
and neither does a quality change. On an Apple TV the Playback health row always
keeps the space for it, and its page is divided as if the sentence were there.

**Still owed:**

- a real title a device cannot keep up with, for more than 2 minutes, to see
  whether the lag levels off and whether the dropped count then rises.

Auto's trigger on Apple still waits for dropped frames, so it does not see this
either. The server also refuses decode evidence that names no dropped frames.
That needs its own change to both.
