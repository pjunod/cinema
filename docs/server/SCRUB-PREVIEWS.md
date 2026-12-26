# Scrub previews — a picture of where the seek will land

**Status:** built · **API:** [API.md §6](../API.md) · **Input rules:** [PLAYER-INPUT-CONTRACT.md](../clients/PLAYER-INPUT-CONTRACT.md)

While a viewer moves the seek bar, the player shows a small picture of the
target position above the bar, next to its time. Idle nodes make the pictures
ahead of time, and a video somebody opens gets its own right away, while it
plays. A request never waits for a picture, and the time is always shown at
once, with or without one.

## What a set is

One *set* belongs to one revision of one file: a directory of JPEG sheets,
five by five tiles each, and a manifest. A tile fits in 320×180 and keeps the
picture's shape, including anamorphic sources.

- Tiles are 10 s apart. A file under 20 minutes gets up to 120 tiles, at least
  2 s apart; a very long one gets at most 3,000, further apart.
- A tile comes from the last keyframe at or before its mark, because starting
  there is several times cheaper than an exact seek. A transport stream may
  give the next keyframe instead. A file without a
  usable keyframe near a mark is read exactly instead.
- A file shorter than a minute gets no set.
- A video changed in the last 10 minutes waits. That is what keeps the sweep
  off a recording that is still being written.

The *generation* in the manifest and in every sheet address is a digest of the
file's size, modification time, length and colour format, and of the recipe.
Replacing the file, learning later that it is Dolby Vision, or changing the
recipe in a later version gives a new generation; the old set is never served
for the new one and is removed.

## Making sets: the sweep

`plurxd-media-core/src/scrub_previews/sweep.rs`. One sweep per node, one CPU
thread, one file at a time, in a process of the lowest CPU and disk priority.
For files nobody opened it runs only on an idle node:

| Rule | Value |
|---|---|
| A run keeps the background lane for at most | 20 s |
| The lane is then free for | 30 s; 8 s for a video a viewer opened |
| Wait after finding the node or the source busy | 20 s; 10 s for a video a viewer opened |
| Checks for local demand while a frame decodes | every 100 ms |
| Checks that the media root still has room, cluster-wide | every 2 s |

Such a run stops, and kills the frame it is decoding, when a viewer or an offline
download wants capacity on the node, when playback needs the media root, or when
other readers hold every reader slot the operator gave it. Finished sheets stay
and the set resumes after the last one, also after a restart.

Queued work does not stop the sweep. A real library always has some, with rows
that are retried every few minutes, so waiting for an empty queue meant waiting
forever. Other jobs get their turn from the 30 s in which the lane is free:
a job worker with nothing to do still tries it about that often. While pictures
are made for a video someone opened the lane is free for 8 s of every 28, so
such a worker may need a few tries until that video is done.

The lane is held only while pictures are made. Reaching the cluster store and
opening the source come first and settling the lease comes after, so a viewer's
start never waits behind a slow election or a sleeping disk. A frame that hangs
in the storage after being told to stop gives the lane back after a second.

The sweep reads through an **idle reader** source lease. That class takes no
reader slot, so it can never be the reason another job or a viewer waits; it
is refused while other readers hold every slot of the root or a viewer waits for
any read of it, and only one exists per root. Activity shows it as `idle_read`
([SOURCE-LEASES-OPERATIONS.md](SOURCE-LEASES-OPERATIONS.md)).

A root without room does not hold up the others: its file is put aside with the
sheet it had begun, one file per root is tried again every 20 s, and the walk
goes on with files on other roots. Files it passed over are looked at again
within 5 minutes of the end of the walk.

A video a viewer opened is read as **viewer preparation** instead, the class of
a subtitle a viewer picks. Background readers of the same root make way for it,
one run at a time, so it gets its pictures even where the operator allows one
reader and a long job has it. Nobody waits for a picture, though, so unlike other
preparation it leaves within about 2 s when a viewer waits for a subtitle, a
resume, an index or any other read of that root, and never refuses one. The rest of such a library waits until the
backlog leaves the root free.

Order: files a viewer opened that have no set, then the library newest first.
Several opened files take turns, one run each, so a film opened second does not
wait for the first one's whole set.

### A video a viewer opened

It does not wait for an idle node, because its viewer may scrub any moment:

- It is admitted as companion work, like a chapter thumbnail: one CPU thread
  that no stream holds. A node whose threads are all taken makes nothing.
- It stops within about 0.1 s when any stream is refused capacity, also one that
  does not queue, such as a restart after a seek or a prepared change of quality,
  and stays away for 10 s. It also stops when an offline download waits and for
  an upgrade. A start that fits beside it does not stop it.
- It reads the media root only while every stream of that root either says it
  can leave the source alone, or was seen in the last 15 s with more than its low
  mark buffered (48 s for a copied film). Other background work needs the first:
  a stream that ffmpeg reads never says so, and would keep pictures away for the
  whole film.
- It takes the background lane if that is free within 2 s, and keeps its turn
  for up to 5 s while the store and the storage answer. If a job has the lane it
  runs beside that job, because an encode for the cache may take hours. It does
  not stop the job for the lane, though a job that reads the same media root
  makes way there (above). A library scan, a playback test, an index or a
  soundtrack or subtitle job that gets the lane next asks such a run to leave and
  waits up to 2 s for that. An encode for the cache starts only between runs. The
  tone-map census an operator starts may run beside one. A run without the lane
  starts beside no other companion work.
- It goes on until the set is done, also after the viewer left.

Which node makes it is settled when the player asks for the manifest, at most
once in 10 s per file. A node already adding to the set keeps it; if that node
says it is busy, the one that was asked looks again every 30 s and goes on once
the set has not grown for 90 s. Else it is the
node that was asked, if that has no viewer and no other opened video. Else the
others are asked one after the other, and the first that is free and can open the
file takes it. If none does, the node that was asked makes it beside its viewers.
A node too old to know the question counts as busy.

A file that cannot be decoded is noted and tried again after 30 days, or at
once when the file or the node's ffmpeg abilities change. Three frames in a row
that time out are blamed on the storage, not the file, and leave no note. An
ffmpeg that cannot be started is not blamed on the file either.

## Storage

Sets live in the node's playback cache, under the same `cache.max_gb` budget as
everything else there. Up to a tenth of that budget, they are the last thing
evicted: without that, each large playback would push out hours of work that
would then be redone. Beyond a tenth they are ordinary least-recently-used
entries. When the tenth is full, a new set replaces only one that is in worse
use, so a library larger than the allotment settles instead of cycling.

Losing a set costs nothing but the time to make it again.

## Colour

Tiles are SDR, because the interface around them is. The recipe is
`plurxd-media-core/src/still_picture.rs`, shared with chapter thumbnails, and
uses the curves an SDR transcode uses:

| Source | Treatment |
|---|---|
| SDR | converted to the matrix a JPEG viewer assumes |
| HDR10, HLG | `zscale` + `tonemap` |
| Dolby Vision | `tonemapx` with the RPU applied |
| Dolby Vision with an HDR10, HLG or SDR base, no such filter | the base layer, mapped as above |
| Dolby Vision Profile 5, no such filter | no set |

Profile 5 has no viewable base layer: drawn without its RPU it is green and
purple. A node that cannot apply the RPU makes nothing for it and says so in
Developer → readiness. Chapter thumbnails had exactly this fault and now follow
the same table.

## Cost

Measured on 22 December 2026 on an Apple M5 Max Mac that was busy with other
work, reading from an external SSD, one FFmpeg thread per tile. "Two hours" is
the per-tile figure times 721 tiles; only the first row was measured on a film
that long, which was generated for the test.

| Source | CPU per tile | Bytes per tile | Two hours: CPU | Two hours: disk |
|---|---|---|---|---|
| H.264 720p SDR | 0.04 s | 9.3 KB | 0.5 min | 6.7 MB (measured) |
| MPEG-2 1080i broadcast | 0.03 s | 8.1 KB | 0.4 min | 5.9 MB |
| HEVC 1080p Dolby Vision Profile 5 | 0.10 s | 7.1 KB | 1.2 min | 5.1 MB |
| HEVC 4K HDR10 | 0.13 s | 3.6 KB (test pattern) | 1.6 min | 2.6 MB |
| HEVC 4K Dolby Vision Profile 8.1 | 0.15–0.23 s | 2.9–5.4 KB | 1.8–2.8 min | 2.1–3.9 MB |

With the gaps between runs, the two-hour 720p set took 75 seconds from start to
finish on an idle server. A thousand films therefore need roughly 2 to 7 GB.

While a film plays, measured on 24 December 2026 on the same kind of Mac with a
40-minute 4K HEVC film in the web player. One picture cost 0.2 s of CPU and
about 210 MB of memory while it was decoded.

| Stream | Ready after the first minute or so | Playback |
|---|---|---|
| Copied | 200 of 241 pictures in 75 s | 0 of 1,809 frames dropped |
| Re-encoded to 720p | 125 of 241 in 60 s; it stepped aside twice | a jump to an unbuffered place played after 1.4 s |

Decoding exactly to each mark instead of taking the keyframe cost 0.9 to 1.9 s
of CPU per tile on the same 4K files. Not measured: a full-length commercial
film, a library on a NAS (one seek and one keyframe are read per tile), and a
small Intel or ARM server, where the CPU time will be several times higher.

## Where it applies

| Case | Behaviour |
|---|---|
| Cluster | Each node keeps its own sets; nothing is replicated. A node looks at its peers before every run on a set and leaves the file alone if one holds it. On a request, a node without a complete set asks the others (1.5 s for the manifest, 4 s for a sheet) and passes the first good answer through without storing it. If two nodes started the same set, the one that got further finishes it, or the lower node id if they are level. A partial set untouched for an hour counts as abandoned, for a video a viewer opened after 90 s |
| Shared libraries | The receiver asks the Source for the manifest and sheets over the sharing routes, under the Source's own switch. A Source too old to know them refuses, and the time is shown alone |
| Offline downloads | The time alone. A downloaded title asks the server for nothing while it plays, and the download does not carry tiles |
| Recordings | Like any other file, once finished |
| Live TV, library channels | No picture |
| Audiobooks in several parts, music | No picture |

## Switch

Settings → Playback → **Show pictures on the seek bar** (`scrub_previews`, on by
default). Off stops the sweep and makes every route answer that there is
nothing; sets already made stay until the cache needs the room.

## Clients

All four follow the same rules, so that a picture can never slow a seek:

1. Ask for the manifest only after the first picture of the video is on screen.
2. Work out the tile from the manifest alone. The server decides the spacing.
3. Load one sheet at a time. When the viewer has moved on, the latest place is
   loaded next and the ones in between are skipped.
4. Retry a sheet that failed after 10 s; ask again for an unfinished set's
   manifest after 15 s, when the viewer scrubs. Drop every sheet when the generation changes.
5. Show the time at once. Never wait for, seek for or reopen anything because
   of a picture.

| Client | Where |
|---|---|
| Web | `crates/plurxd/src/web/player/scrub-preview.js` |
| iPhone, iPad, Apple TV | `clients/apple/Sources/ScrubPreview.swift` |
| Android, Google TV | `clients/android/app/src/main/java/tv/plurx/app/player/ScrubPreviews.kt` |
| Linux | `clients/linux-player/plurx_player/scrub.py`, drawn by `scripts/cinema.lua` |

The Linux player turns a sheet into raw pixels with a second, windowless `mpv`,
so it needs nothing that is not already installed. Its handoff token may read
the tiles of the one file it was handed.
