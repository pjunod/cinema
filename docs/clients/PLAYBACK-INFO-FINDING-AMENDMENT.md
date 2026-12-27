# Playback info — one sentence when frames keep dropping

**Status:** accepted by the owner 2026-12-21; built on web and Android, Apple open · **Written:** 2026-12-21 ·
**Owner:** Claude, effort `E-7E65CF2210` · **Amends:**
[PLAYBACK-INFO-DESIGN.md](PLAYBACK-INFO-DESIGN.md) §2.1, §2.4, §4 and §5

Playback info shows readings. It never says that something is wrong during
playback, or what the viewer could do about it. This amendment adds one
sentence, and a second one with a suggestion when there is something useful to
try. It starts with a single case: frames that keep dropping.

The contract field, the web part and the Android part are built (§6). No real
device has been checked yet.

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
| Nothing found, or the player cannot count dropped frames | None | None |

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

Apple and Android already decide when drops are sustained, in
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
| Apple | AVPlayer's access log | Add the second window. First confirm on a device that the count rises: the design (§8) and the fixture both say this player does not report it, while Auto already depends on it. |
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
   television pages do not change when it appears. Apple starts with
   the device check in §3.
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
