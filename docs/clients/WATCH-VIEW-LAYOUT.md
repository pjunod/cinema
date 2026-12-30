# Watch view layout — the page beside and below the picture

**Status:** built · **Design:** Fable option D, chosen 2026-09-23 ·
**Written:** 2026-09-23

Companion to [WATCH-AND-BROWSE-IMPLEMENTATION.md](WATCH-AND-BROWSE-IMPLEMENTATION.md)
(how the retained web player and its browser came to exist and what still
gates the native versions) and [WEB-SHELL-LAYOUT.md](WEB-SHELL-LAYOUT.md)
(where the files live). This is *what the page shows once a movie or episode
is playing, and why it is laid out that way*.

## What changed and why

The first watch view carried three things over from the modal player that
read as afterthoughts once the player sat on a page: chapters were numbered
grey tiles with no pictures, every media fact was behind a "Title details"
button, and the wide state squeezed the title into a caption box under the
player while a page-level "Close player" sat next to the player's own ✕.
Four layouts were rendered and compared (project record: *Watch view redesign
options*, 2026-09-23); the one built is B's chapter rail with A's ledger,
both collapsible.

The rules that came out of it:

- **One Close.** The ✕ in the player bar closes the player. The page heading
  is the same breadcrumb the item page shows, so the page still says where
  it is without a second button.
- **Media facts render on the page.** Video, audio tracks, subtitle tracks,
  delivery mode and file are a ledger beside the picture (compact) or under
  it (wide). Nothing is behind a button.
- **Chapters have pictures**, and the chapter rail sits under the picture as
  part of the player rather than a grid somewhere below it.
- **Unbounded rows fold.** A file can carry a dozen audio or subtitle tracks
  and thirty chapters. Folded, a track row shows the selected track and a
  count; folded, the rail is one line. The folds remember themselves.

## The page, state by state

```
compact (default)                          wide ("Larger")
┌───────────────────────┬───────────────┐  ┌───────────────────────────────────────┐
│                       │ NOW PLAYING   │  │                                       │
│        picture        │ Title         │  │               picture                 │
│                       │ meta · left   │  │                                       │
│                       │ badges        │  ├───────────────────────────────────────┤
│                       │ synopsis      │  │ Chapters  · Chapter 4 · 8 · 0:33/2:00 ▴│
├───────────────────────┤ ───────────── │  │ ▬▬▬▬▬▬▬▬▬▬▬▬▬░░░░░░░░░░░░░░░░░░░░░░░░ │
│ Chapters · Ch 4 ·   ▴ │ Video …       │  │ [01][02][03][04][05][06][07][08]      │
│ ▬▬▬▬▬▬░░░░░░░░░░░░░░ │ Audio  ● En ▾ │  ├──────────────────────┬────────────────┤
│ [01][02][03][04][05]› │ Subs   ● Off▾ │  │ NOW PLAYING          │ Video …        │
│                       │ Delivery      │  │ Title · meta         │ Audio  ● En ▾  │
│                       │ File          │  │ badges · synopsis    │ Subs   ● Off ▾ │
└───────────────────────┴───────────────┘  └──────────────────────┴────────────────┘
```

**Compact** is the stage grid: the picture and, under it, the chapter rail,
in a 2fr column; the title panel with the ledger in a 1fr column of at least
300 px. **Wide** stacks: picture, rail, then a two-column band with the title
block on the left and the ledger on the right. Under 550 px the band is one
column. Which state you are in is the player's existing Larger / Smaller
control and is remembered per browser (`plurx_watch_player_size`).

Episodes keep the episode browser (`#watch-lower`, cards or rows, season
picker) under everything; the rail is hidden for them because episode files
rarely carry chapters worth a strip.

## Processing badges follow current execution evidence

The compact title, wide title band, open title-info dialog and fullscreen
info panel share the current dynamic-range and enhancement facts. A late
processing report refreshes their badge mounts without replacing track
controls, subtitle forms or dialog buttons.

HDR10 output displays **HDR10-E** only while a processing report matches the
active control generation and delivery. Processed-route pills use that same
report: **FEL** means enhancement-layer detail contributed; **RPU** means
reshaping or RPU colour conversion was applied; **DYN** means a typed per-shot
display-mapping operation was applied for the reported target brightness.
DYN in HDR10 describes metadata applied by the server to its pixels. It does
not claim Dolby Vision metadata travels in the HDR10 stream. The detail line
distinguishes all, some or no creative trims. A pill marks Cinema's own work,
so the source's own Dolby Vision delivered unchanged shows the server's
carried-metadata rows and no pill; a Profile 7 source converted or rebuilt as
Profile 8.1 keeps **DYN**, because that is what puts its metadata on the display.

A seek, replacement, fallback or stale generation removes processed claims
until current evidence returns. The regression is
[`tests/web/dv-processing-badge.test.js`](../../tests/web/dv-processing-badge.test.js).

## The picture under the page; the menus and the readout over it

The slot player is the ordinary modal player's `#modal` element, made
`position:fixed` and placed on the slot's rectangle by `watchLayout()` on every
scroll and resize frame. Two rules govern what it may cover (fixed
2026-09-24; before this the host sat at z-index 90 with a clip-path to its
own box, so the picture scrolled *over* the sticky header and every popover
was cut at the picture's edge):

- **The picture sits under the page's chrome.** The host's z-index (10) is
  below the classic header (20), the theater bar (30) and chips (25) and the
  phone tab bars (45). Scrolling the picture up takes it behind the header
  the way the rest of the page goes; nothing special-cases the header.
- **The host clips nothing.** The subtitle and audio menus (`#pmenu`) and the
  Playback info readout (`#statsov`) are taller than a compact picture, so
  they hang outside it, over the page. Their height is bounded to what the
  viewer can see: `positionMenu()` and `positionStats()` measure from the
  button (or the readout's top) to the edge of `watchPopoverBounds()` — the
  viewport minus whichever of that chrome is stuck at its edge — and the
  entries or the readout body scroll inside that. `watchLayout()` re-runs
  both, so an open popover follows a scrolling picture and shrinks as it
  nears the header. In a full presentation (fullscreen, or the page-filling
  player) the bounds are the whole viewport, and so are they in the ordinary
  modal player, which has no page around it.
- Inside the host, an open menu and the readout are raised above the bar and
  the Larger / fullscreen buttons (those are raised for Close during a
  prepare); a fault's notice and the in-chrome spinner stay above the readout.
  Escape, the readout's ✕, or a tap anywhere else — on the picture or on the
  page beside it — is the way out.
- The chrome that counts is whichever of `header.top`, `.th-top`,
  `.th-chips`, `.th-pills`, `.px-tabs` and the catalog's `.px-side` (its
  header under 900 px; a full-height column wider, skipped by its geometry)
  is stuck at the viewport's edge and overlaps the picture horizontally. In a
  full presentation on a touch screen a menu grown upward also stops under
  the player's own bar, so Close stays reachable.
- The picture's rounded corners are on its parts (`.player`, the video, the
  bar and the transport gradients) now that no overflow clip draws them.

The browser acceptance (`tests/web/watch-and-browse.browser.cjs`) opens a
thirty-track subtitle menu and the Diagnostics readout on a compact picture
at 1440×1000 and checks, with `elementFromPoint`, that the menu's top above
the picture and the readout's bottom below it are reachable, that the menu
stops under the header, and that once the page is scrolled the header — not
the picture — is what paints at their overlap.

## The chapter rail (`#watch-rail`)

**What it shows:** a header line — `Chapters · <current chapter title> ·
N chapters · position / total` and a fold chevron — then a ruler and a
strip. The ruler is one bar whose segments are each chapter's share of the
runtime, separated by 2 px gaps, with the playhead drawn across it as an
accent fill, so it is a chapter map of the whole film at a glance. The strip
is one row of 132 px thumbnails that scrolls sideways past what fits; each
tile carries the chapter number top-left, the start timecode bottom-right,
and the chapter title under it. The current chapter has an accent frame, an
accent title and a progress bar along the bottom of its tile; the strip
scrolls itself to keep the current chapter in view (horizontally only — it
never scrolls the page under a viewer).

**Folded**, the strip and the full ruler go, and a shorter ruler with the
same segments and playhead moves into the header line, so a folded rail is
still a chapter map at one line of height.

**Clicking a tile** seeks to that chapter's start through the same
`seekTo()` the transport uses. Clicking the chevron folds or unfolds the
rail; the choice is stored per browser in `plurx_watch_folds` (`rail`,
default open).

**Loading and cancellation.** After playback is accepted, the rail loads at
most two thumbnails at a time. In browsers with IntersectionObserver it
keeps the visible strip plus half a strip on either side. A browser reporting
2 GiB of device memory or less gets just the visible strip. Scrolling tiles
out of that window releases their images and cancels pending work. Without
the observer all tiles queue in order, still two at a time. Folding, replacing
or closing the rail retires its entire queue.

Each request has 30 seconds. A network failure, a pending Shared result
(202), a timeout, a capacity refusal or a temporary server error gets one
retry after four seconds. The wait frees its loading slot. Scrolling away
cancels the timer while preserving the deadline and retry limit for that
tile until the rail is rebuilt. A permanent error
such as 404 or an undecodable image leaves the numbered tile in place.

## Chapter thumbnails (`/api/v1/files/{id}/chapters/{n}/thumb`)

**What it is:** one JPEG up to 320 px wide per chapter, made the first time a
watch page asks for it and kept under the runtime cache at
`<runtime cache>/chapter-thumbs/<file id>-<size>-<mtime>-<recipe>/<n>-<seek ms>.jpg`. The
next request can reuse the JPEG from disk or the browser. The cache key names the
file's identity and a digest of the extraction arguments, so a recipe change invalidates old JPEGs without a manual
version bump. The shared playback disk budget covers the thumbnail
directory, including obsolete versions. Video details expose size but omit
mtime, so the browser revalidates the local route on each load even within
its private seven-day freshness window. The ETag includes id, size, mtime,
recipe digest, chapter index and effective seek. A 304 reuses the JPEG. A new mtime at the
same size, or a server upgrade that changes the recipe, fetches the
replacement. A file change preserving id, size and mtime still collides.
Shared chapter URLs use the revision-bound file locator without extra cache
parameters. The receiver sends `no-store`.

**How it is made:** one ffmpeg, `-ss <chapter start + 2 s, capped at the
chapter midpoint> -i <source> -map 0:V:0 -frames:v 1`, scaled with Lanczos, JPEG
quality 4, on the input side of the seek so the demuxer jumps to the nearest
keyframe rather than decoding from the start. CPU only; no GPU is touched. At
most two extractions run on a node at a time; the others wait up to 10 s for
a slot and are told 503 after that; each extraction is bounded to 15 s and
2 MiB. A request that queued behind the one that made a thumbnail finds it
on disk when it gets its slot; two requests that hold both slots for the same
chapter both extract, and the atomic rename makes the second a no-op. A
failed extraction leaves a `<n>.fail` marker beside the thumbnails and the
route answers 404 from it for an hour without running ffmpeg again.

**Why on request and not in the analysis queue:** the analysis queue is the
replicated, leased, target-node machinery behind the fragment index, and a
third component there is a schema and metrics change on every voter. The
thumbnail is a few seconds of CPU per chapter, needed only for the film
somebody is watching, and worth nothing for the films nobody opens — so
there is no background producer, no library sweep, and nothing that runs
unless a page asks. That is also what keeps it honest under the standing
rule that hardware work must be attributable from inside the product: the
only work is the request in front of it, and its settings card (Playback,
since 2026-09-28; Developer before) counts every one.

**HDR sources** come out flat: the frame is scaled and converted to 8-bit
without tone mapping. The thumbnail is a locator, not a reference image;
tone mapping would triple the cost of every extraction for a 320 px picture.

## The ledger

Five rows, beside the picture in compact and in the band in wide:

| Row | What it shows | Folds? |
|---|---|---|
| Video | codec · width×height · bit depth · SDR/HDR/DV · bitrate | no |
| Audio | one chip per track, language · codec · channels · title; the playing track is accent with a dot | yes |
| Subtitles | an `Off` chip then one chip per track, language · format · forced/SDH · title | yes |
| Delivery | the VOD/Live HLS chip and its one-line reason, as the item page shows it | no |
| File | filename in monospace; container · size · duration | no |

**Chips are the track picker.** While the title is playing, clicking an audio
chip calls `switchAudio()` and a subtitle chip calls `setSub()` — the same
functions the player's ≡ and CC menus call — so the page and the menus can
never disagree; the ledger re-renders whenever the player's selection
changes. A chip for a track the player did not offer for this playback (a
stream the decision left out) renders as plain text with a title saying so.
Before playback is accepted the chips are plain text and the accent one is
the file's default.

**Folded** (the default), a track row is the selected chip plus a summary
chip — `1 more` for audio; `3 available · English, English SDH, Español` for
subtitles, at most three names then `+N` — and a chevron. Open, every chip
is inline and the chevron folds it back. Fold state is per browser in
`plurx_watch_folds` (`audio`, `subs`, default folded). Video, Delivery and
File are one line each and never fold.

## Settings → Playback → Chapter thumbnails

The switch `chapter_thumbnails` (settings API field; store key
`playback.chapter_thumbnails`; default on) is the enable path. Off answers
the thumbnail route 404, runs no ffmpeg, and the rail shows numbered tiles;
what is already cached stays on disk and serves again when the switch comes
back. The card's rows are advisory and never turn the switch:

- **ffmpeg can decode a frame** — the configured ffmpeg answered `-version`
  at startup.
- **The runtime cache has room** — the same free-space verdict the subtitle
  store uses (1 GiB or 2 % of the filesystem, whichever is larger).
- **What this process has extracted** — made, served from cache, failed,
  running now and refused-while-off since the process started, plus the
  count and bytes on disk under the cache directory.

## Where the code is

| Piece | File |
|---|---|
| Page markup and state (mount, layout, folds host, popover bounds) | `crates/plurxd/src/web/player/watch-presentation.js` |
| Menu and readout placement against those bounds | `crates/plurxd/src/web/player/menus.js` (`positionMenu`) · `player/stats.js` (`positionStats`) |
| Title panel, ledger, chip wiring, rail, chapter marking | `crates/plurxd/src/web/detail/watch-browser.js` |
| Styles (`.watch-*`) | `crates/plurxd/src/web/app.css` |
| Thumbnail route, extraction, cache, counters | `crates/plurxd/src/http/chapter_thumbs.rs` |
| The setting on the wire | `crates/plurxd/src/http/system.rs` (`chapter_thumbnails`) |
| Settings card (advisory server rows / web card and save) | `crates/plurxd/src/http/developer.rs` · `web/pages/settings-playback.js` |
| Browser acceptance (shipped assets, intercepted server) | `tests/web/watch-and-browse.browser.cjs` |

## Decisions taken without Paul in the room (2026-09-23)

Each is easy to reverse; they are recorded so they can be looked over.

1. **Extraction on request, not a queue component or a library sweep.** See
   the thumbnail section for why. The cost is that the first open of a film
   makes requested thumbnails while you watch (two at a time, a few seconds each);
   the benefit is nothing ever runs for a film nobody opens.
2. **The switch defaults on.** Matches how stored PGS tracks shipped and
   Paul's rule against gating features; its settings card (Developer until
   2026-09-28, Playback since) is where it is turned off, with the counters
   beside it.
3. **Rail open, track rows folded, on first visit.** The renders Paul chose
   showed that state; both choices are remembered per browser once changed.
4. **Folded subtitle summary shows up to three names, then `+N`.** Names
   tell you whether opening the row is worth it; past three they truncate.
5. **The ⓘ Playback info button in the player bar still opens the title
   dialog in compact and wide** (it now carries the ledger too, with working
   chips). With the facts on the page it is redundant there, but it is the
   transport's button and the Playback Surface Contract fixture pins the
   transport row.
7. **Episodes keep a "Play next" button** in the title block, where the old
   caption had it; the episode grid below is the other way to the next one.
6. **Native clients are untouched.** Their watch layouts are gated on
   separately reviewed owner designs (WATCH-AND-BROWSE-IMPLEMENTATION §2).

## Non-goals

- No thumbnail backfill for the library and no admin "make all thumbnails"
  action. Both would be a background producer, which is exactly what this
  design avoids; if one is ever wanted it belongs in the analysis queue with
  its own row on the Analysis page.
- No sprite sheets or scrubbing previews on the timeline. A per-chapter
  frame is a locator; per-second previews are a different feature with a
  different cost.
- No tone mapping of HDR frames.
