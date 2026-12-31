# Features — everything Cinema does, exhaustively

Companion to [ARCHITECTURE.md](ARCHITECTURE.md) (how it's built) and
[OPERATIONS.md](OPERATIONS.md) (how to run it). This is the complete inventory
of Cinema's behaviour: **if a capability isn't listed here, Cinema does not do
it.** The last section lists what it deliberately does *not* do. Everything
below ships on main; anything unbuilt is marked *planned* or lives in
[not-yet](#12-what-cinema-does-not-do). Scope and phase gates live in
[REQUIREMENTS.md](REQUIREMENTS.md) and [ROADMAP.md](ROADMAP.md).

---

See the [screenshot tour](features/SCREENSHOT-TOUR.md) for visuals.

## Browsing and recording usability

The web layouts share playback-first movie, episode and series pages. Series
pages offer the current continuation episode; Home has continuation cards,
shortcuts and recent saved recordings. Search puts exact title matches first
and groups the rest by media kind. Library browsing has title, library and
watch filters with a reset. Activity shows viewer sessions beside recording
activity and separates running from queued work.
Developer settings explain enablement prerequisites as advice without
disabling the controls.

Apple clients share series continuation across iPhone, iPad and Apple TV. See
the [mobile usability record](clients/MOBILE-UI-USABILITY-AUDIT.md).

## 1. Libraries & scanning — "find my media and keep up with it"

**What it does:** turns folders of files into browsable libraries and keeps
them correct as the disk changes.

- Six library kinds: **Movies**, **TV Shows**, **Anime** (shows with anime
  rules), **Books & audiobooks** (§1b), **Home videos & photos** (§1a) and
  **Recordings** (what the DVR wrote; [Live TV](#4a-live-tv--the-antenna-on-every-screen)).
  Home, Books and Recordings never consult a metadata provider. A library spans
  several comma-separated root paths, as the **server process** sees them
  (container paths under Docker).
- **Identification** from filename and folders: Plex/Jellyfin layouts, scene
  naming, `S01E02`; anime **absolute numbering** (episode 137, no season). A
  hash-named episode file takes its marker from its release folder; the DVD-era
  `paper.moons.102` → S01E02 form is read (never for anime).
- **Extras are skipped by name** (`-trailer`, `-featurette`, `-sample`,
  *sample/trailer/proof/screens*, and anything in a `Season NN` directory with no
  episode to inherit), so a clip can't become a second version of the real
  file. Each skip names its rule.
- **Inspection** with `ffprobe`: container, video codec/profile, size, bit
  depth, HDR type (HDR10 / HDR10+ / HLG / Dolby Vision profile/level; unreadable
  Dolby Vision extension levels are reported as unknown), bitrate, every audio
  and subtitle track (language, default, forced, SDH) and chapters.
- **Incremental rescan** skips unchanged files (size + mtime), reconciles vanished
  ones and removes items under a removed path.
- **A missing or swapped mount does not empty a library.** Vanished-file cleanup
  runs only after a clean walk, against a recorded identity of the root paths,
  and within a prune limit; otherwise nothing is removed and the report says so.
  After deliberately replacing storage an admin resets the identity
  (`POST /api/v1/libraries/:id/root-identity/reset`).
- **Add File.** Settings → Libraries → **Add File** (admin; not Recordings)
  indexes one file by absolute server path under a library root, without a
  walk and without Curator, and links to the item or says why it was refused
  (`POST /api/v1/libraries/:id/files`).
- **Fix Match.** An admin picks **Fix Match** from a movie or series page's
  **Manage** menu,
  searches TMDB (`Title (year)` or `tmdb:12345`), picks a result and applies it.
  It covers every version of a movie, or the series and its episodes; metadata
  and artwork refresh under the scan lease, and a page that changed since
  loading refuses the stale choice. Movies in Movies libraries and shows in
  non-anime TV libraries only; needs a TMDB key
  (`GET`/`POST /api/v1/items/:id/fix-match`).
- **Repairable inspection.** A file whose probe failed is retried every scan,
  since the fixes leave size and mtime untouched. The item page says so and
  admins get **Reanalyze** (`POST /api/v1/items/:id/reanalyze`); ffprobe's
  reason is kept in the report.
- **Multiple versions per item** attach to one movie, best first.
- **Stable scan identity:** changed bytes at a known path keep their item. New
  files under a direct `Show/Season N/` or `Title (YYYY)/` layout use that
  directory's existing catalogue owner before title matching (season owner,
  then oldest). Flat layouts, release folders, anime and renamed directories
  fall back to title/year.
- **Bounded duplicate-show repair:** an admin preview/status/apply API merges one
  reviewed exact-directory owner set without changing file IDs or dropping
  versions; plans expire after 15 minutes. Never automatic.
- **Live scan status** per library: `scanning… N / M files`, `fetching
  metadata…`, `idle`, with errors surfaced. Results publish before enrichment.
  A scan waiting for a worker reads "Queued · waiting for a worker"; scan
  requests are durable, scheduled ticks share one pending request, and manual
  and targeted requests stay separate (Activity: "targeted scan"). Every node
  offers a finished DVR recording the library lacks; the cluster runs that as
  one request, repeated each minute at first and at most hourly as an unlinked
  recording ages, for a day.
- **Curator seams.** Curator can request a targeted scan of exactly the paths it
  imported or removed; an upgrade or extra copy joins the existing item as a
  version. When Curator deletes files to free disk, the item, metadata and
  watch history stay, greyed with an **Offloaded** badge, and **Get it back**
  asks Curator to fetch it again. See [INTEGRATION.md](INTEGRATION.md).
- **Refresh art:** re-fetch metadata and artwork for a library (backfilling
  season posters), or for one item from **Refresh artwork** in its **Manage** menu
  (`POST /api/v1/items/:id/refresh-artwork`, admin). Always forced, since "the
  poster is wrong" is why it is pressed. Not offered for provider-less kinds.
- **Self-healing artwork.** Poster attempts are recorded with their reason; a
  sweep re-fetches matched-but-pictureless items on a daily per-item backoff.
  TMDB 429/5xx are retried (honouring `Retry-After`); a 404 is final.
- **Shared background capacity.** Scans are fenced, so a restart or lost worker
  neither drops nor duplicates one. Each node runs one heavy worker, each
  library root two readers by default (a storage domain limits its roots only
  when given its own cap), and provider calls share one pace; cluster nodes
  share per-file probes under one coordinator. See the
  [operations guide](OPERATIONS.md#distributed-speculative-production).
- **Scheduled jobs.** Per library (Settings → Libraries → **Configure**): a scan
  and a refresh-art interval. New libraries scan every six hours; existing ones
  keep their schedule. Server-wide (Settings → Maintenance): **retry
  unreadable files** (off), **retry missing artwork** (30 minutes), **clean
  transcode cache** and **scan at startup** (about 30 s after boot). Each shows
  its last run and the timed jobs have **Run now**. Intervals have a 15-minute
  floor; a refresh beats a scan; runs are stamped on completion.
- **Storage measurement is on request.** Settings → System → Storage measures
  each library mount's read rate and seek time from a real library file, flags
  cache-warm results, and uses a temporary test file where no file is big
  enough. It never runs at startup; an admin presses **Measure**
  (`POST /api/v1/system/storage`).
- *Planned:* live inotify watching (today: on-demand, scheduled, startup,
  Curator-triggered and Add File); TVDB agent; movie collections.

**How to read it:** `scanning… 0 / 0 files` with an error means the server
process can't see the path (usually a Docker mount mismatch). `idle` with few
items after a large scan means enrichment matched little: check the TMDB key or
use Fix Match. "Vanished-file cleanup skipped" means Cinema distrusted the mount.
Schedules are timed from when the last run *finished*.

---

## 1a. Home video & photos — "the shoebox, browsable"

**What it does:** turns a tree of camera files into a library you can browse,
play and curate. No provider exists for home video; everything comes from disk.

- **Folders are the organization:** `2019/Beach Trip/clip.mp4` becomes **2019**
  ▸ **Beach Trip** ▸ clip. Roots merge by top-level folder name; deleting a
  subtree prunes the empty chain above it.
- **Titles are the filename, verbatim**, except a leading `2019-06-14 - ` or
  `20190614_`, which becomes the capture date. Fix `IMG_4021` with Edit.
- **Photos** (jpg, jpeg, png, gif, webp, heic, heif) are dated, thumbnailed and
  viewed in a lightbox. Originals are served
  untouched and never enter playback; `poster.jpg`/`folder.jpg`/`*-thumb.jpg`
  are artwork, not photos. Photos are left out of *Recently added* so an import
  can't bury Home.
- **Capture date** (`recorded_at`, the default sort) comes from the first of: NFO
  `<premiered>`/`<aired>`, container `creation_time` (EXIF `DateTimeOriginal`),
  a date in the filename, file mtime.
- **Artwork is local only:** art beside the file wins, else ffmpeg grabs a frame
  20% in; folders inherit their first child's poster. It all lands in the
  artwork cache, never beside your media.
- **Editing** (admin, home libraries only): title, date recorded, description and
  tags, stored in the database; folders are retitlable (never renamed on disk).
  Tags are searchable and can build Home rows.
- **Playback is the ordinary pipeline** (direct play, remux, transcode; resume
  and continue-watching).

**Seed-once `.nfo` semantics:**

| Situation | What Cinema does |
|---|---|
| Sidecar present at first scan, or added later | Reads `<basename>.nfo` once (title/plot/date/tags), marks the item seeded |
| Sidecar edited after seeding | **Nothing.** The DB owns the metadata; edit in the UI |
| Sidecar is junk | One scan problem naming the file; item marked seeded so it complains once |
| Metadata edited in the UI | DB only. Cinema never writes an `.nfo` |
| Database rebuilt | Re-seeds from sidecars; post-seed edits are lost (use backups) |

**How to read it:** blank home cards mean the artwork pass failed: check ffmpeg
in Settings → System. A wrong date is usually mtime; fix it with ✎ Edit.

---

## 1b. Books — "read it or listen to it"

**What it does:** treats ebooks and audiobooks as two media types inside one
Books library.

- **Ebooks:** EPUB, PDF, MOBI, AZW/AZW3, FB2, CBZ, CBR. They are `book` items,
  never probed, and open or download through an authenticated, range-capable
  original-file endpoint.
- **Audiobooks:** M4B, M4A, MP3, AAC, FLAC, OGG, Opus, WAV, WMA, as `audiobook`
  items on the ordinary probe and playback decision (direct play, else
  remux/transcode). Numbered tracks/discs under one title directory become one
  item with ordered parts, a cumulative duration, embedded chapters when present
  and one progress timeline. Resume picks the part holding the saved position,
  completion advances to the next part, Start over returns to the first.
- **Web, iOS/tvOS and Android/Google TV** label Ebook vs Audiobook. The web
  player has one cross-part scrubber; native scrubbers seek within a part.
- **Reading state is durable and profile-scoped:** a versioned locator bound to
  the exact file revision, replicated, rejecting stale offline rewinds, with
  get/save/clear routes. Replacing an edition can't resume into the wrong text.
- **EPUB serving is bounded:** EPUB 2/3 navigation becomes one manifest; only
  declared resources are served, via a short-lived revision-bound capability
  and streaming decompressor. Traversal, encryption, decompression bombs,
  scripts and remote loads fail closed.
- **Web EPUB reader:** **Read** / **Resume reading** on non-TV web: TOC,
  paginated or scrolled layout, type/theme controls, local search, finish /
  unfinish, **Open in…** and **Download original** fallbacks, in a sandboxed frame.
- **Native EPUB reading** on iPhone, iPad and Android phone/tablet hosts the web
  reader in an isolated WebView (token in memory, navigation limited to the
  Cinema origin, closing flushes the locator). tvOS and Google TV have no reader.
- **Native PDF reading** on iPhone and iPad uses PDFKit on a private temporary
  copy with revision-bound locators and on-device search; it rejects changed,
  over-1 GiB, password-protected and extraction-prohibiting files. Elsewhere
  PDFs are **Open in…** or unavailable.
- **EPUB downloads** (iPhone, iPad, Android phone/tablet): a recoverable intent,
  size/mtime-verified original, atomic app-private publish. They read with the
  server stopped, block HTTP(S) loads and queue the locator for reconnect. The
  physical airplane-mode/reconnect check is still an unclaimed release check.
- **Audiobook offline packages are not shipped:** native clients hide the
  download action for audiobooks.
- **Facts and covers:** standalone EPUBs give bounded title, author, identifier
  and embedded cover, without expanding the archive; covers go only to the
  artwork cache. A paired Curator handoff outranks them and supplies work and
  edition keys; only a shared explicit work key relates text and audio editions.
  DRM is not decrypted. Scan, Add File and scheduling apply; Refresh art and
  Fix Match do not.

**How to read it:** numbered audio tracks in one title directory are one
audiobook; chapter rows appear only when chapters are embedded, otherwise parts
list in order.

---

## 2. Metadata & artwork — "make it look like a library, then work offline"

**What it does:** matches items to real metadata and caches everything.

- **TMDB** for movies and TV (title + year; movie/show/episode), optional key in
  Settings → Metadata. Without one, libraries still scan and play with filenames
  and no posters; Settings → Libraries says so, and a refresh after adding the
  key backfills. Wrong matches are fixed with **Fix Match** (§1).
- **AniList** for anime, **no key needed**: absolute-numbering order, title
  variants, artwork. Anime isn't eligible for Fix Match.
- **Review-site scores** on movie and series pages: IMDb, Rotten Tomatoes and
  Metacritic via an optional **OMDb** key (by IMDb id, never title search), plus
  TMDB's user score. Fetched on first view, kept two weeks; a refused or
  exhausted key leaves stored scores alone.
- **Books** use local package facts or a Curator handoff, never fuzzy lookup.
  **Home video and Recordings never ask a
  provider**: home comes from disk and `.nfo` seeds, a recording keeps what the
  guide said when scheduled.
- **Artwork cached locally** (posters, backdrops, season posters) with provider
  JSON. Once enriched, a library works **offline forever**: browsing and
  playing contact no provider (only scores for an unfetched title do). Cinema
  never writes into media folders.
- Art fallback: initials on a tinted card, or the season number; never a blank
  rectangle. Missing posters are re-fetched automatically (§1).
- *Planned:* TVDB agent (TMDB covers TV), movie collections.

---

## 3. Browsing & discovery — "what do I watch"

**What it does:** the web app's home, library, search and item pages. Native
apps use the same server data ([section 14](#5a-native-clients-at-a-glance--which-app-on-which-screen)).

- **Home hubs:** Continue watching, Next up, Recently added, Watchlist and
  Favorites, plus a best-first row per library. **Customize Home** reorders or
  hides rows and adds rows built from custom tags.
- **Hold menu (iPhone, iPad, Apple TV):** touch and hold a title card, or hold
  Select, for Play or Resume, Details, watched and Watchlist without opening
  the page. Shared libraries' cards do not have it.
- **Top Shelf (Apple TV):** with Cinema in the top row of the home screen,
  highlighting it shows Continue Watching, Next Up and Recently Added above
  the apps. Play starts a title where you left off; Select opens its page.
  Signing out clears it.
- **Library view:** the whole library loads in pages and shows as **Rows** or a
  **Grid** (remembered per browser). **Sort:** Title, Recently added, Date
  recorded, Year, Resolution. **Show:** Everything, Unwatched, In progress,
  Watched; **Files:** On disk, Offloaded or Everything. Filters cover the
  whole listing, not just the first page.
- **Custom tags** on movies and shows: filter by them in any library, search
  `tag:name`, review TMDB keyword suggestions, build Home rows. Admins can
  set a household default and delegate tag management. Tags never leave the
  server through Jellyfin, Plex or shared libraries.
- **Title logos:** on the web, Android, Android TV, Apple TV, iPhone and iPad a
  movie or show's page shows the title's own artwork logo in place of its name.
  The name stays when there is no logo in English or without a language, when
  it cannot be loaded, or when it would be hard to read on the page. Existing
  libraries gain logos in the background, without a refresh.
- **Item detail:** backdrop, poster, clickable breadcrumb (Home / Show /
  Season), spec chips, overview, and labeled Video, Dolby Vision (profile, base
  layer, every metadata level, including ones Cinema cannot read) and File facts
  per version. Books label Ebook versus Audiobook and show parts and chapters.
- **Picture row:** per version, what this device will get and what a Dolby
  Vision or HDR enhancement would add; **Prepare** queues the title scan ahead
  of play. Opening the page never starts work. See
  [section 15](#4c-dolby-vision-enhancement-and-background-work--better-pictures-prepared-ahead-of-the-movie).
- **Tracks are on the page, not behind Play.** Every audio track (language,
  codec, channels) and subtitle track (language, format, *forced*/*SDH*) is
  listed, with **plays by default** marked and one sentence when the preferred
  language is available but not chosen, missing, or unknown (untagged track).
  Native clients get the same facts as `playback_defaults`.
- **Pre-play pickers (web).** Audio and Subtitles dropdowns (every track,
  **Off**, *Default*) travel with `/decision`, so method, reasons and marked
  tracks describe what will play, with no start-then-restart. A subtitle that
  needs a burn says so before Play; on HDR a burn that would force SDR is
  refused. The pick applies to that one playback only.
- **Find subtitles.** Search OpenSubtitles by language, compare release and
  file match, download, select (**Settings → Integrations → OpenSubtitles**).
  Tracks survive rescans and appear on web, Apple and Android; automatic
  acquisition is off by default and takes only complete file matches; each
  source revision holds eight tracks of at most 256 KiB; provider quotas
  apply. On the web a downloaded track can be matched to the title's saved
  dialogue, retimed and restored. [Setup](OPERATIONS.md#download-missing-subtitles).
- **AI subtitles.** Administrators set up managed generation in **Settings →
  Maintenance** (catalog model on named workers; CPU recognizer included).
  Generate from a title page or during playback with an exact spoken-language
  choice; first captions appear within seconds on large files. It is a durable
  job: Activity shows it and owns Stop, it can finish after you leave, and
  the result is an ordinary saved track marked **AI** that you select
  explicitly. English translation of text subtitles uses the same path.
  Accuracy and per-platform acceptance:
  [qualification ledger](features/SUBTITLE-GENERATION-USABILITY-IMPLEMENTATION.md);
  [setup](OPERATIONS.md#generate-subtitles-offline).
- **Search** (SQLite FTS5), debounced from the header; offloaded titles are
  included and flagged.
- **Progress + watched indicators** on posters: a progress bar, a ✓ badge.
- *Planned:* public ratings (Rotten Tomatoes / IMDb / Metacritic) on the item
  page; multi-server switching in one dashboard.

---

## 4. Playback — "press play and it just plays"

**What it does:** decides how each file is delivered to the current device and
delivers it. Decision logic: [ARCHITECTURE.md](ARCHITECTURE.md) §3; every fork
and its test: [PLAYBACK.md](PLAYBACK.md).

- **Three methods, chosen automatically** and reported at `/decision`:
  **Direct play** (HTTP range, no transcode CPU), **Remux / Direct Stream**
  (video copied; container, and audio only if needed, changed; segmented HLS or
  progressive fMP4) and **Transcode** (hardware-first NVENC / QSV / VA-API /
  VideoToolbox, software x264 fallback, HLS), taken only when the video will not
  decode or a quality, tone-map or burn-in choice requires it.
- **Capability probing.** Each client reports what it decodes and what its
  current display and audio output accept, so a file transcodes only when
  that device cannot play it. The web player keeps a learned limit for a load
  it cannot sustain; Auto then transcodes it, **Original** ignores it, and the
  Quality menu offers *Forget this measurement*. **Settings → Playback → HDR
  display peak** tells the server your panel's sustained nits for
  display-targeted HDR10 (per browser; Apple has an equivalent).
- **HDR → SDR tone mapping** on transcode: a GPU graph qualified for the node's
  encoder (CUDA, VA-API/QSV, libplacebo/Vulkan, OpenCL, Metal) or the CPU chain
  (`zscale`, libplacebo opt-in), which keeps the source's peak. **Settings →
  System** shows the graph in use and why others were rejected; Playback info
  shows a tone-mapping indicator. HDR direct-plays only on an HDR display; a
  decodable 4K stream direct-plays on a smaller screen.
- **Dolby Vision as far as the device can take it.** Single-layer profiles the
  client lists are copied with their RPU. Profile 7 plays natively only where
  listed; otherwise it is converted to Profile 8.1 in the copy pipe, or falls
  back to the HDR10 base (or convert the file once on disk:
  [permanent conversion](OPERATIONS.md#permanent-dolby-vision-profile-7--81-conversion)).
  Profile 5 is transcoded with Dolby reshaping applied. Newer metadata
  (CM4+, extended levels) is carried through, not refused. Optional FEL, F+
  and processed-HDR10 upgrades start after the first frame and never block
  play ([section 15](#4c-dolby-vision-enhancement-and-background-work--better-pictures-prepared-ahead-of-the-movie);
  routes: [DV-SELECTION-PATHS.md](streaming/DV-SELECTION-PATHS.md)).
- **HDR10+:** HDR10+ titles are recognised and keep per-scene metadata through
  re-encodes. A Dolby Vision title delivered as HDR10 to a display with no known
  peak carries per-shot HDR10+ generated from its own pictures.
- **Quality menu:** *Auto*, *Original* (never transcode video) or a rung this
  device can decode, up to 4K, labeled when it converts HDR to SDR. With
  **Settings → Playback → Quality switching** (default on) the replacement
  stream is prepared while the old one plays and swapped at a matching
  position; a failed check leaves playback untouched.
- **Audio keeps the best the output can take.** The server copies the selected
  original (TrueHD, DTS-family, E-AC-3 incl. Atmos) when the client's current
  output accepts it, and encodes otherwise. Blu-ray TrueHD plays its built-in
  AC-3 copy where TrueHD is unsupported, and a title carrying the same
  soundtrack in two formats gets the one your device plays untouched.
  Browsers never take TrueHD or DTS (they are encoded); passthrough is a
  native-client capability. Android, Apple, Linux and web report output changes
  (for example a soundbar over HDMI) and the stream is replaced keeping
  position and tracks.
- **Split HLS.** Compatible clients request video and audio as separate
  renditions, named like "English · E-AC-3 5.1", with muxed fallback, so a
  language change switches in place
  ([contract](streaming/SPLIT-HLS-RENDITION-CONTRACT.md)).
- **Tracks and languages.** Any audio track can be chosen; the plan delivers
  exactly it. **Settings → Playback defaults** sets audio language, subtitle
  language and a mode (*Auto*, *Always*, *Off*; English/English/Auto by
  default); `de`, `ger` and `deu` match. A subtitle becomes the default only if
  deliverable as one. `/decision` accepts request-local audio and subtitle
  indices (`-1` is Off) and writes no defaults.
- **Audio sync (per file):** the **Sync** menu nudges ±50/±250 ms and saves the
  offset for everyone (`PUT /files/{id}/audio-offset`).
- **Subtitles.** SRT and WebVTT are native tracks; ASS/SSA and `mov_text` are
  sidecar only (a session burns them, to keep their styling). Bitmap tracks:
  with **PGS overlay** on (admin, off by default) Apple and Android draw PGS
  over untouched video, so HDR and Dolby Vision stay; VobSub and DVB images
  burn, and a burn that would discard HDR is refused with a reason.
  Undecodable tracks are not offered.
- **Resume** works for every method; multipart audiobooks use one item-level
  timeline. **Autoplay next episode** (per browser, default on) prefetches the
  successor's metadata in the last 30 s and stops at an offloaded episode.
  Web TV has a collapsible **Episodes** browser.
- **Copy segments** are cut at keyframes with no leading picture to lose
  ([STUTTER-4K.md](streaming/STUTTER-4K.md) §5.6). A stalled hardware encode is
  respawned in software; a stream that cannot start ends with a named cause.
  A file missing on disk is reported, not opened.
- **AirPlay** from Safari/iOS; **shared-library** playback names the host's
  refusal and offers Convert where it would play.
- **Offline on iPhone, iPad and Android.** Download prepares a portable SDR
  H.264/AAC HLS package (720p or 1080p) the app stores privately and plays with
  no server; a durable Wi-Fi-only queue syncs progress later. Bitmap or styled
  subtitles fall back to Off. Not on tvOS or Google TV.

**How to read it:** open **Playback info** (ⓘ or `i`). *Direct play* is ideal,
*Remux* cheap; *Transcode · QuickSync* means the GPU works, *software* means CPU
fallback (check Settings → Logs and System). Details: [PLAYBACK.md](PLAYBACK.md).

---

## 4a. Live TV — "the antenna, on every screen"

**What it does:** plays live over-the-air television from an HDHomeRun tuner
on the same screens that play the library: the web app, iPhone, iPad, Apple TV
and Android (phones, tablets, foldables and Google TV). The Linux player and
the desktop remote do not carry Live TV. Live viewing and recording have
separate enable switches in Settings → Live TV, both off until an
administrator turns them on; readiness checks sit beside each switch as advice
and never block it. The DVR records exact guide airings or manual
channel/time windows, and finished captures appear in an ordinary Recordings
library.

### Watching

- **The page says what is on.** A channel row carries the station logo, the
  number and callsign, the programme on now with a bar running to its end, and
  what is next. A dense **list** beside the player is for surfing; the
  half-hour **grid** with a red now line is for planning. Both views share
  state, so switching never stops the stream or refetches. A protected channel
  is dimmed rather than hidden, with a `Hide protected` filter. The iPhone
  Guide is the same time grid (stations in rows, pinned channel labels,
  programme widths by duration); Android draws each programme as its own tile,
  lighter while airing, with the watched channel marked.
- **Station artwork comes from the guide.** Every client draws HDHomeRun's
  station image on a neutral tile, matched by channel id. One rule in the
  shared guide contract (`station_logo` in
  `tests/playback/live-tv-guide-cases.json`) decides which address is used:
  `https://`, printable ASCII, plain host, no embedded credentials, at most
  512 characters. A missing or failed logo leaves a callsign fallback and never
  delays tuning. The web omits the referrer; native clients fetch artwork on a
  separate connection with no account token or cookies that never follows a
  redirect off HTTPS.
- **Source format and reception stay distinct.** Rows carry compact badges for
  what the tuner advertises (`HD`/`SD`, video codec, audio codec such as
  `AC3 5.1`) and omit a badge the device does not report. While a channel
  plays, **Playback info** (web, Apple, Android) has a Live TV page that names
  the source, what Cinema sends (codec, resolution, encoder or copy, audio) and
  the tuner's signal strength, quality and symbol quality. Signal is
  best-effort: firmware without `/status.json`, or a response that cannot be
  tied to the playing channel, hides the meters instead of showing a false
  zero. Readings a session cannot supply are listed once under data
  availability. The live-edge figure is distance to the newest media, not
  broadcast delay.
- **The guide is a feed, not a dependency.** It comes from the HDHomeRun's own
  guide service or from an XMLTV document an administrator configures
  (`live_tv.guide_source`: `off` (default), `hdhomerun`, `xmltv`), looking
  4 to 336 hours ahead (default 24). It survives a restart. Off, empty, stale
  or erroring all leave a working page and a tunable channel, because the
  channel list and session start never wait on a guide fetch. Guide source,
  XMLTV URL and look-ahead stay editable while Live TV is enabled.
- **The player follows you.** Leaving the Live TV page with a channel playing
  docks the picture instead of tearing it down; the lease, keepalive and
  watchdogs continue. Fullscreen shows channel and programme in the corner, a
  strip of neighbouring channels, and a progress bar, auto-hiding after four
  seconds. Picture-in-picture works on web, Apple and Android; a PiP window
  counts as playing, so its tuner is kept. On Android, fullscreen hides the tab
  bar and system bars, tablets lead the toolbar with Leave and Stop, any
  remote press brings controls back on Google TV, and foldables use the hinge
  (picture above the fold in tabletop and half-folded poses).
- **Direct play first, on both tracks.** The session probes every audio stream
  of the programme and copies the one the active player can decode; on an
  ATSC 3.0 channel with an AC-3 5.1 simulcast beside AC-4, the AC-3 is copied
  and the AC-4 decoder never starts. Failing a copy, a robust decode beats a
  fragile one and a fuller layout a thinner one, within the programme's primary
  language. Android TV claims its hardware MPEG-2 decoder, so ATSC 1.0 is
  copied there; Apple and browsers cannot decode MPEG-2 in HLS, so their
  picture is encoded while audio stays AC-3 where they claim it. Video that the
  client can play is copied (HEVC keeps its timestamps), and clients that
  negotiate split fMP4 get it for Live TV with a muxed fallback before
  publication. See
  [direct play and surround](streaming/LIVE-TV-DIRECT-PLAY-AND-SURROUND.md).
- **Output follows the source.** The default ceiling is Original: copy where
  possible, otherwise the least conversion needed. An administrator may cap
  output at 480, 720, 1080 or 2160, and choose the deinterlace cadence
  (Settings → Live TV). Encoded output is H.264/AAC. AAC conversion keeps at most 5.1,
  bounded by the source layout and by the client's real channel count, so a
  stereo broadcast stays stereo and 7.1.4 folds to 5.1; a layout the probe
  never saw is decided by the first decoded frame. AC-3 in live fMP4 is carried
  in MPEG-TS when the player claims that pair and converted to AAC only when it
  does not. AC-4 7.1.4 and other named layouts are accepted; a real format
  change names what changed. See
  [the ATSC audio investigation](streaming/ATSC3-AUDIO-STARTUP-RCA-AND-FIX.md)
  for the capture evidence and the separate AC-4 random-access limitation.
- **Protected channels are visible and unplayable.** Cinema has no licensed DRM
  path, so a channel the device flags as DRM is listed with its name and
  marked unsupported. Only a channel in the known-playable state gets a working
  "Watch live"; an unrecognised support state reads as not playable.
- **Every client tells you which way it failed.** `live_tv_disabled`,
  `channel_not_found`, `tuner_capacity`, `drm_unsupported`,
  `codec_unsupported`, `device_unavailable`, `owner_unavailable`,
  `startup_timeout`, `stream_failed`, `settings_conflict`, `capability_expired`
  are different problems with different fixes. A failure a client does not
  recognise is treated as unknown, not refused: it might mean a tuner opened,
  so the client holds its place for 90 s rather than holding two tuners for one
  viewer. A shared start that the host declines shows the server's reason in
  the same words everywhere.
- **Progress is measured in frames.** A live window's position can move
  backwards during healthy playback, so clients judge "still playing" by
  decoded frames advancing. A frozen picture expires; a shuffling live edge
  does not.

### Recording and reminders

- **Record from any guide cell.** Web, Apple and Android offer **Record**,
  **Record series** and **Remind me** beside Watch, plus manual timers for a
  channel and time window. Padding defaults to 1 minute before and 2 after
  (`dvr.pad_start_s`, `dvr.pad_end_s`, each up to an hour). The guide reaches
  14 days ahead for scheduling. Cinema records the unprotected stream as
  delivered, as a `.ts` file with a sidecar of guide metadata, under the
  configured recording root (`dvr.root`). The root must be writable by the
  node that holds the tuner and readable by every serving node.
- **Series rules.** A rule matches by guide series id or by exact title, up to
  200 rules, ordered by an administrator for conflict resolution; each person
  edits their own rules. An airing is identified by `(channel_id,
  airing_start)` for its whole life, so a rule never resurrects an airing you
  skipped; **Restore** brings a skipped airing back while it can still be
  captured. A moved or renamed manual airing is flagged rather than silently
  withdrawn.
- **Tuners are shared sensibly.** One channel costs one tuner however many
  programmes come off it: back-to-back or padded-overlapping airings share the
  connection and produce separate files, and a recording and a viewer on the
  same channel share it too. `dvr.tuner_reserve` (default 1) keeps that many
  tuner slots for viewers. A recording that cannot get a tuner shows as a
  conflict, and a viewer refused a tuner is told which recordings hold it.
  Recording stops starting below a free-disk floor (`dvr.free_floor_gb`,
  default 50 GB). Each attempt writes its own file part, so a fenced old
  writer and its replacement never touch the same file; a gap is recorded and
  the result is `Partial`, never silently `Done`.
- **Reminders** (up to 200 per person, default lead 5 minutes) reach an
  overlay on every open client, a local notification on a phone, and an
  optional webhook (`dvr.webhook_url`) that also announces recording start and
  finish. The reminder loop needs neither a tuner nor the recording switch.
  A phone mirrors armed reminders into its own scheduler only while the app
  is open; there is no push to a closed phone.
- **State follows evidence.** Exact `(channel_id, airing_start)` badges appear
  in guide cells, programme details and the player. `Starting`, `Recording`,
  `Reconnecting`, `Finishing`, `Stop requested` and `Status unavailable` come
  from bounded owner observations and durable rows, never a frontend clock.
  Written bytes and elapsed capture window are named separately; neither is
  playable duration. Changing channels or leaving Live TV never stops a
  recording.
- **Recordings is a permanent destination** on web, iPhone, iPad, Apple TV and
  Android. Upcoming, Saved and Needs attention sit beside series rules, manual
  timers, skipped airings and reminders. Details show a durable lifecycle
  history (kept 30 days) and Activity shows capture health. Needs attention is
  per person and **Mark reviewed** clears it until something newer happens.
  Saved media offers Play only after the library scan has linked both item and
  file (until then: "Recorded · preparing playback"). Stopping a capture keeps
  what was written; deleting finalized media is a separate confirmation. A
  recording is an airing, not an episode: it is not filed into Shows and gets
  no provider metadata or artwork.

### Tuners and the cluster

- **One device, named by hand.** An administrator types the tuner's private
  IPv4 into Settings → Live TV. There is no broadcast discovery: a server
  in a container or VLAN cannot promise to hear a multicast reply. The address
  must be private or link-local (public and loopback are refused), and the
  hostname the device advertises is ignored in favour of the configured
  address. The session limit is 1 to 4 and should not exceed the device's
  tuner count.
- **The tuner is a cluster resource.** Any node can serve a viewer: a durable,
  replicated admission claims the channel's tuner, places the work on a
  capable node, and other nodes relay over the authenticated cluster API.
  There is no configured owner node and nothing to drain or fence when
  configuration changes (the old `live_tv_owner_node_id` setting is accepted
  and ignored). Activity names relayed sessions' viewer device and node, and
  Cluster › Features shows Live TV state per node. Losing the node doing the
  work ends the session in flight with a named refusal; the viewer starts
  again and is never silently handed another tuner.
- **A channel becomes bounded HLS.** One tuner connection, one FFmpeg process
  and a rolling six-segment playlist (about 4 s segments), so scratch is
  bounded by construction.
- **The session is a capability, not an account.** Starting a channel returns
  one opaque capability. The playlist and segments need that alone and carry no
  account bearer, so a URL in a network log is worth one live session and
  cannot read a library or write progress. Capabilities are bound to the node
  that issued them and the settings generation.
- **Nobody's tuner is left open.** A session no one reads for 45 s expires; a
  producer making no progress for 30 s is torn down; a start that cannot
  complete within 15 s fails with a named reason. On any end the FFmpeg
  process, tuner socket, scratch and registry entry go, and cleanup is
  confirmed rather than assumed.

**What it needs:** an HDHomeRun on the same network as the serving nodes, a
completed channel scan on the device itself, and an FFmpeg that can decode what
the broadcaster sends. Reception is not decoding: ATSC 3.0 commonly carries
HEVC Main 10 and AC-4, and receiving them does not prove the installed FFmpeg
handles them. For recording, a writable root with free space.

**Measured on hardware.** On an HDHomeRun FLEX 4K (firmware `20260326`, four
tuners) over a real antenna: 55 channels, 52 playable; **6.4 s** from asking for
an ATSC 1.0 channel to a fetchable segment, against the 15 s budget; 1080i
MPEG-2 with AC-3 5.1 arriving as H.264 720p with AAC stereo (under the
then-default 720p ceiling). Two sessions filled the configured limit, the third
was refused with `tuner_capacity`, and a tuner another household client held
was left alone. A DRM-flagged channel was refused with `drm_unsupported`. An
ATSC 3.0 HEVC Main 10 1080 channel with AC-3 5.1 played in **9.0 s** after
three defects were fixed (10-bit frames refused by libx264, a flat startup
budget hiding the real error, an 8 MiB probe costing about 23 s). Protected
ATSC 3.0 cannot be opened: three channels are flagged DRM and refused by name;
two more are unflagged yet the device returns nothing for ten seconds while
reporting 98% quality, which is the device declining protected content. See
[HDHOMERUN-LIVE-TV-STATUS.md](features/HDHOMERUN-LIVE-TV-STATUS.md).

**Limits, honestly.** Playing a recording while it is still being captured is
not supported. Protected ATSC 3.0 cannot be viewed or recorded. An external
HDHomeRun app can win a tuner in the gap after Cinema checks capacity; a `503`
then is normal and says so. Reminders do not reach a closed phone. Station
and programme artwork come only from the guide's own station logos.

---

## 4b. Library channels — "turn a subject into a schedule"

**What it does:** every signed-in account can define a personal channel from
local search rules, metadata filters and explicit titles, and Cinema publishes
that selection as a deterministic, continuous schedule. Administrators can
also publish a shared channel for everyone. Viewers browse now/next cards or a
vertical guide, tune into the programme already in progress, and keep
following across programme boundaries. The titles stay ordinary library media:
no duplicate files, no recording and no tuner. The feature is off until an
administrator enables it (Settings → Live TV → Library channels); the Library
channels navigation entry appears only when it is on, on web, Apple and
Android.

- **Subjects match locally, in the background.** Words, phrases, exclusions and
  format/topic/genre/year selectors use catalogue metadata and reusable
  labels, with presets (stand-up is distinct from broad comedy). No inference
  service is needed. The classifier records evidence and keeps administrator
  corrections; optional TMDB keywords enrich metadata. Saving and enabling is
  immediate and a playing schedule keeps playing.
- **Semantic search is optional.** Settings → Metadata offers an embedded CPU
  model, off by default; once downloaded, queries and catalogue text stay
  local. Web search shows its suggestions separately from text matches, and
  suggestions never change channel admission rules.
- **A recipe is inspectable before it is saved.** The web editor separates
  content, playback and channel details, previews exclusions and the first
  matching titles, and keeps drafts across an accidental reload (scoped to the
  server and user).
- **Publication never edits the schedule under a viewer.** A build produces an
  immutable generation, activated at the next rotation by default or at the
  next programme on request. Seeded ordering makes a generation reproducible
  across nodes. The guide covers up to 24 hours.
- **Following is not a long video.** Tuning resolves the occurrence at server
  time and starts ordinary finite HLS at that offset; at the programme
  boundary the client resolves again and opens the next session. Following
  suppresses resume, progress, watched state, markers and seeking. **Watch from
  start** leaves the channel and opens the title as normal playback. The
  channels page has its own player at the top (Smaller shrinks it rather than
  stopping playback), and switching channels quickly keeps the latest one.
- **Ownership is explicit.** Everyone manages their own personal channels;
  administrators can also share channels and see the management listing. Normal
  browsing never exposes another account's personal channel. Favourites are
  private per-user state and do not alter the schedule.
- **Enablement is a choice, not a readiness gate.** Settings → Live TV shows
  whether storage, probed video and client compatibility look ready, as advice
  beside the switch. Disabling stops new resolves and following sessions but
  leaves definitions and the editor available for repair.

**Limits:** 50 personal channels per account and 200 per server; each channel
takes up to 32 libraries and 1,000 explicit titles, with an eligible pool of
10,000 titles and a name of 80 characters. A file longer than 24 hours is not
scheduled.

The web surface includes presets, exact filters, explicit title search,
preview, edit/delete with multi-select, favourites, guide, tune,
watch-from-start, apply-after-programme and next-rotation reshuffle. Apple and
Android consume the same definition, guide, resolve and session contracts;
their presentation is tracked in
[LIBRARY-CHANNELS-STATUS.md](features/LIBRARY-CHANNELS-STATUS.md).

## 4c. Dolby Vision enhancement and background work — "better pictures, prepared ahead of the movie"

**What it does:** some titles can play better than their raw file allows,
and the work to find that out runs in the background rather than at Play. This
section is what an owner sees and can change; how a stream is built is in §4
and [PLAYBACK.md](PLAYBACK.md).

- **Title scans.** Each Dolby Vision title is scanned once for its layers:
  single-layer, Profile 7 with a minimal enhancement layer (MEL) or a full
  enhancement layer (FEL), and every extension level it carries (including
  ones Cinema cannot read yet, reported as unknown, which are preserved
  rather than refused). Results are remembered across restarts and across
  nodes with the same GPU and driver, and are re-run when the scanner or the
  file changes.
- **Picture row and Prepare.** The item window tells you, for the device in
  your hand, what plays now and what a Dolby Vision or HDR enhancement would
  add. If a scan is needed, Prepare queues it ahead of play. During playback a
  single chip shows a pending enhancement's stage, and View job opens the job
  behind it. Admins can move a queued title scan or F+ refit to the front from
  that job view.
- **Upgrade after first frame.** A FEL title starts on the ordinary stream and,
  once the first frame is up, is upgraded in place to the processed picture
  (HDR10-E or Dolby Vision) when the node qualified it; if the trial, the
  qualification or the device refuses, playback is left untouched and the
  reason is shown. FEL quality measurements are per node and encoder and are
  reused on later plays. Platform coverage differs (web Chrome/Safari, Apple,
  Android, Linux player); per-platform qualification is counted in the
  `plurx_playback_preparation_seams_qualified_total` metric and never gates
  the upgrade.
- **F+ refit.** A per-title `dv_refit` job fits mapping curves for Profile 7
  FEL titles so the converted copy carries the enhancement. It is off unless a
  per-platform switch in Settings → Playback → Dolby Vision and HDR ("Serve F+
  curves to …" for web, Apple, Android, Linux; each off by default) or a waiting FEL
  disk conversion asks for it; it shows as "Dolby Vision F+ curve fit" in
  Activity, resumes after a preemption, and a failed or cancelled title is not
  refit again until its file changes or you retry.
  Recently played or added titles go first. While a switch is on, a quick fit
  from a sample of the title's pictures serves until the full fit replaces it.
- **Permanent conversion** (Profile 7 to 8.1 on disk) is the admin-only
  library action described in §12; it waits for a current fit or recorded
  refusal before dropping an enhancement layer.
- **Job view and priority.** Activity → Work lists running, queued and failed
  jobs with history and retry (title scans, refits, fragment indexes,
  pre-transcodes, library scans, subtitle generation, chapter thumbnails). New
  work queues behind viewers: playback always wins, chapter thumbnails and
  analysis briefly yield while the server is fully busy, and analysis can be
  paused (Run, Drain, Pause in Activity → Work → Analysis; an upgraded install
  that had analysis off starts paused once). Maintenance shows when each timed job last ran
  and what it did, with Run now.
- **Admission.** Settings → System → Resources shows the verdict and the
  ceilings this node admits against (CPU, GPU/encoder sessions, memory,
  storage reads and others); where a ceiling is unknown the card names which
  playback paths it blocks. One heavy worker per node and two readers per
  library root (fewer where a root or storage-domain limit is set) keep
  background work from starving playback.

**Limits.** Processed upgrades and refits need a supported GPU path and, for
Linux FEL, the Cinema Jellyfin runtime; macOS and Windows differ and some
combinations decline with a stated reason. Profile 5 is never converted;
MEL titles are not measured for FEL. The upgrade is opportunistic: a node that
is busy, a slow cluster database or a device that will not align the
successor simply stays on the ordinary stream. Physical qualification for some
platforms is still pending in their status docs. Detail:
[OPERATIONS.md](OPERATIONS.md#processed-dolby-vision-as-an-upgrade-after-the-first-frame),
[PLAYBACK.md](PLAYBACK.md#dynamic-range--source-delivered-rendered),
[ENHANCEMENT-VISIBILITY-PLAN.md](features/ENHANCEMENT-VISIBILITY-PLAN.md),
[JOB-SERVICE.md](features/JOB-SERVICE.md).

---

## 5. The player — "a real playback experience, not a gray box"

**What it does:** a borderless, true-black player in the web app; Apple,
Android and Linux players follow the same decisions.

- **Chrome:** title, buttons and cursor auto-hide; a staged loading overlay
  (*Reading media → Starting the transcoder → Buffering*); navigation per the
  [input contract](clients/PLAYER-INPUT-CONTRACT.md). The title bar shows quality
  pills and, in Marquee, the **Direct Play / Direct Stream / Transcode** badge,
  which opens Playback info.
- **Badges that tell the truth.** The range chip names what the *file* carries
  ("DV P7", "HDR10") and dims with an arrow to what you are *getting* (`DV P7 →
  HDR10`, `HDR10 → SDR`), re-checked live as the window moves between screens.
  FEL/RPU/DYN pills show only while a current report proves them; MEL is named.
- **Enhancement chip.** A pending Dolby Vision or HDR upgrade shows *First frame
  → Qualifying → Preparing → Active*, with **View job**; a declined one says
  **Enhancement · declined** with the reason while the original picture keeps
  playing.
- **Playback info** (ⓘ or `i`) compares source with what is sent, in pages:
  Overview (method, what changed and why), Picture (range, Dolby Vision levels,
  HDR10+, tone mapping), Audio and subtitles (track, delivered audio, output
  capacity), Playback health (buffer, dropped frames, interruptions, start time,
  rates, and the **Server** group), Live TV, Diagnostics. It docks beside a wide
  player or pins as a one-line strip; unavailable readings are listed under Data
  availability. Apple and Android have equivalent panels.
- **Menus** (Quality, Audio, Subtitles, Sync) open beside the panel; the settings
  menu holds *Auto-skip intro and credits*, *Autoplay next episode* and *Keep a
  reusable copy of this playback*.
- **Skip Intro / Credits / Preview** appear in marked regions. Markers come from
  real **chapters**, read from the scan-time probe, and a chapter must sit where
  its title claims. With no credits chapter the window is inferred from the last
  chapter boundary or about 2.5% of the runtime (max three minutes), erring
  late. A trailing "Next Episode Preview" is its own kind, trusted only in the
  last 30% as the last chapter; skipping a tail region finishes the item.
- **Auto-skip** (opt-in, per user, default off) skips intros and credits, never
  previews.
- **Pictures on the seek bar.** Moving along the bar shows a small picture of
  the target next to its time, in ordinary colours for HDR and Dolby Vision too.
  An idle server makes them ahead of time, newest titles first and sooner for a
  title someone opened; until then, and for offline downloads and Live TV, the
  time shows alone. Settings → Playback → **Show pictures on the seek bar**
  ([SCRUB-PREVIEWS.md](server/SCRUB-PREVIEWS.md)).
- **Seek** is native for direct play; remux and transcode restart the server
  stream at the offset. On foldable Android the player uses the hinge, and
  folding does not restart playback.

**How to read it:** *Skip Credits · Estimated* means no chapter was titled as
credits, so the start is inferred even when it lands on a real boundary. In the
**Server** group, encode speed below 1× means the transcode cannot keep up (a
heavy file, not the network); above 1× with stalls points at the link; "Server
ahead · held" is normal.

---

## 5a. Native clients at a glance — "which app on which screen"

**What it does:** summarises what ships. The full matrix, per-platform notes and
the shared track-selection contract are in [CLIENTS.md](CLIENTS.md); per-build
Apple notes are in [apple-builds/](apple-builds/README.md).

| Client | Screens | What it adds beyond the web app |
|---|---|---|
| **Web** (served by `plurxd`) | Any modern browser; five layouts including Marquee | Admin UI for everything; Dolby Vision to a compatible Chrome/Safari session through the server's processed upgrade (§4c); in-browser EPUB reader (PDF opens in another app). Installable as a web app. |
| **iPhone / iPad** | One SwiftUI/AVPlayer app | Native direct play and HLS; one-tap offline downloads (separate per server and user); EPUB/PDF reading and offline books; DVR and Live TV; shared libraries; reminders as local notifications. |
| **Apple TV (tvOS)** | Same source tree, TV navigation | The above except downloads (hidden on tvOS); series continuation shared with iPhone/iPad; Live TV guide and DVR. |
| **Android** | One APK: phones, tablets, foldables, Android TV / Google TV (Shield, Sony, Android-based Fire TV, Chromecast with Google TV) | Media3 direct play of MKV/TS/HEVC/AV1/DTS/TrueHD where the device decodes it; the player reports the active audio route (an AVR gets lossless TrueHD) and switches stream when the output changes; offline downloads on phones/tablets; foldable tabletop player and split series page; shared libraries; Live TV and DVR. |
| **Cinema Player for Linux** (mpv launcher, `.deb`) | Linux desktops | Plays Dolby Vision (Profile 7 FEL composed in the player), TrueHD and other titles browsers cannot, via a one-time handoff from the web UI; Cinema-style controls, next episode, quality choices. Needs the matching Cinema Jellyfin media runtime for FEL/TrueHD. Packaging and physical validation are still being completed. |
| **Raspberry Pi 5** | HDMI TV | Not a separate player app: `make pi-setup` installs the Cinema server and/or an HDMI-launched Chromium on a Pi with V4L2 hardware decode. Bounded physical acceptance only (no sustained real-time claim). |
| **Plex clients** (Kodi family, `python-plexapi`, Home Assistant) | Various | Through the Plex-compat façade (§8). |
| **Jellyfin clients** (Infuse 8.5.6, Jellyfin for Android TV 0.19.10) | Apple TV, Android TV | Through the experimental Jellyfin façade (§8): browsing, search, direct play, HLS, subtitles, progress. Only those two clients are qualified. |

All first-party clients tell the server what the device can decode (and, where
the platform reports it, what the current display and audio output accept), and
the server decides direct play, remux or transcode. They share the same
playback-info panel, theme/layout choices and track-status vocabulary.
Optional desktop CEC support (`clients/desktop-remote`, a Chromium extension)
forwards TV-remote input to a bound web tab; it is a source-level review
install, not a store release.

**Limits.** No macOS or Windows playback app (use the web app; the Mac server
app and tray control the server, not playback). No Roku, Samsung Tizen or LG
webOS app (planned in CLIENTS.md, not built). tvOS and Android TV have no
offline downloads. Audiobook offline packages are not shipped. Several Apple
and Android items are "built, physical acceptance pending" in their status
docs.

---

## 6. Users & accounts — "more than one person, safely"

**What it does:** local multi-user accounts and one place to see every credential.

- **First-run setup** creates the admin. **Argon2id** password hashes; opaque
  bearer tokens (SHA-256 lookup) per device login. No cloud account.
- **Admin vs standard.** Admins get all of Settings; a standard user sees only
  their own Subtitles settings and device preferences. Adding users, resetting a
  password (signs that account out everywhere) and per-user grants such as
  household-tag management are admin-only.
- **Sign-ins expire when unused** (Settings → Users → Sign-ins): 90 days by
  default, 1 day to 10 years, or never. A device in regular use stays signed in.
- **Access tokens** (Settings → Integrations → Access tokens) list and manage
  everything that can call the API, with rename, end date, disable, replace
  secret and revoke:
  **personal access tokens** (`plt_…`, act as the account, for scripts and the
  `plurxd` CLI; making or extending one asks for your password);
  **API keys** (`plx_…`, another application's scoped credential, §11);
  **app connections** (applications that sign people in with their Cinema
  account); **node join tokens** (single use); and every account's **sign-ins**.
  Only hashes are stored and a secret is shown once.
- Layout, theme and poster size persist in the browser, not the server, so one
  account can look different per device. Subtitle and playback choices that
  belong to a person are per user on the server.
- **Not built:** OIDC sign-in, parental controls, per-user library permissions.

---

## 6a. Sharing between Cinemas — "let another household watch my movies and shows"

**What it does:** one Cinema (the *source*) lets another, independent Cinema (the
*receiver*) browse and stream selected libraries. The receiver's own accounts
watch them in the apps they already use; nobody needs a login on the source, and
the two servers never merge accounts, databases, administration or clusters
(either side may itself be a cluster). Settings → Sharing holds the on/off
switch, the connection status and the invitations. Receivers browse the result
under Shared libraries.

- **Private transport, no router changes.** The two servers talk over
  Tailscale to a dedicated pinned-TLS listener (published port 32443, internal
  listener 32444). Nothing is exposed on the public internet, there is no
  Funnel and no Cinema-hosted relay. Phones and TVs need no Tailscale: they
  reach their own Cinema as usual. Managed native installs (Mac app, systemd)
  configure the Tailscale forward when sharing is switched on; Linux Docker
  joins Tailscale as its own device from the saved API key and needs nothing
  on its host ([own node](features/SHARING-OWN-NODE.md)). Settings → Sharing shows a
  checklist naming the exact failing step (not signed in, port conflict, share
  not yet accepted, source offline, certificate mismatch). Setup problems never
  reverse the saved on/off choice.
- **Invitations.** The source picks movie and show libraries and creates an
  expiring invitation that includes the Tailscale device share where the two
  servers are on different Tailscale accounts. It travels as a QR code (save or
  share the PNG, scan or upload it on the receiver) or as text for oversized
  ones. Importing is explicit, and the owner of the source confirms a pairing
  code before the receiver is trusted. Every share has Rename and Delete;
  revoked recipients are hidden by default.
- **Viewers are assigned on the receiver.** The receiver's administrator
  chooses which local users see a shared library (none by default). The source
  trusts the receiver to enforce that; it does not see the receiver's users.
  Each viewer's progress and watched marks stay on the receiver, so the
  source's household history is untouched. A receiver can give an import a
  household-friendly name; it survives re-pairing.
- **Looks like your own library.** Home-style sections, the usual library bar
  (Sort, Show, search), poster cards with resolution and watched marks, the
  usual title page with one Play or Resume, and one Continue Watching row
  labelled by share. Web, iPhone/iPad/Apple TV and Android all browse and play
  shared libraries.
- **Playback happens on the source.** The source prepares direct play, remux or
  transcode (including subtitles and HDR/Dolby Vision decisions); the receiver
  relays the stream. HDR10 and HEVC copies are kept intact where the source can
  copy them, unsupported EAC3 audio becomes AAC, and a busy source is waited for
  rather than reported as failure. When the source declines a title, every
  client shows the source's own reason. Upload speed and the Tailscale path
  (direct or relayed) cap quality; Cinema does not promise a bitrate.
- **Activity and logs.** The source's Activity shows shared streams (including
  ones forwarded between its own cluster nodes); a sharing log
  (`/api/v1/system/logs?scope=sharing`) records setup, checks and cleanup
  failures.

**Limits.** Movies and shows only. Browse and stream only: no downloads or
offline copies of shared titles, no editing the source's library, no onward
sharing and no search across servers. Revoking an invitation stops new
delivery; bytes a viewer already received cannot be recalled. The feature is
implemented on web, Apple and Android, but the full two-home matrix
(Tailscale across accounts, physical Apple/Android handoff, sustained
playback) is not fully qualified; Settings → Sharing shows advisory readiness. Tailscale itself must be
installed and signed in on each server; Cinema does not change tailnet policy.
Cluster members share one sharing identity and library grants, but the saved
Tailscale API key and host forwarding are per node: create external invitations
from the node where the key was saved. Detail:
[OPERATIONS.md](OPERATIONS.md#sharing-cinema-addresses--set-up-before-creating-invitations),
[API.md](API.md#24-sharing-administration--local-owners-manage-private-peer-authority),
[SHARED-LIBRARIES-DESIGN.md](features/SHARED-LIBRARIES-DESIGN.md).

---

## 7. Theming — "midnight by default, your call otherwise"

**What it does:** the web app separates **layout** (structure) from **theme**
(paint); every theme works on every layout. Both, plus appearance and poster
size, live in the header's look menu and persist per browser.

- **Five layouts** for desktop, phone and TV browsers: **Classic**; **Catalog**
  (left sidebar of libraries, hub-row Home); **Theater** (larger posters,
  cinematic Home and item page); **Meridian** (collapsible source navigation);
  **Marquee** (sidebar, icon rail, bottom bar or TV top tabs by width; calmer
  item page with quality pills; the Direct Play / Direct Stream / Transcode
  badge opens Playback info). Switching keeps the current page and playback.
- **Sixteen themes**: Classic, **Terminal** (green phosphor, `:~$` prompt;
  Solarized by day), **noirr** (the brand theme), Meridian, Amber, Giallo,
  Silver, Paper, Tide and Marquee, plus midnight-only Void, VHS, Panoptic,
  Redline, Burnt Pumpkin and Copper.
- **Appearance** follows the system (dark if the OS has no preference); a
  manual choice wins. JetBrains Mono and Inter ship embedded, with no CDN.
- No flash of the wrong theme or layout; an unknown stored one falls back to
  Classic. The Android and Apple apps have their own Appearance setting
  ([CLIENTS.md](CLIENTS.md), §5a).

---

## 8. Plex compatibility & operations

**Plex-compat (Tier 1):** a Plex Media Server API façade + GDM discovery so
Kodi-family Plex clients (Composite, PKC), `python-plexapi`, and Home Assistant
browse and play directly against plurx — validated end-to-end with
`python-plexapi`. The façade never contacts plex.tv. Detail: [CLIENTS.md](CLIENTS.md),
[ARCHITECTURE.md](ARCHITECTURE.md) §5.

**Plex servers as shared libraries (Plex source connector, REQ-PLEX-4):** the
opposite direction. A user links their own Plex account in Settings → Account
(a plex.tv PIN), and an administrator imports a Plex server their account
reaches; its libraries are then assigned to viewers and browse and play like
any other shared library, through Plex's own transcoder. Plex's entitlement
is never bypassed: remote playback needs Plex Pass on the server or a Remote
Watch Pass, and on an owned server a viewer whose own Plex account the server
is shared with plays under that account, so Plex's sharing filters and their
own Plex history apply. For a server shared *with* the importing administrator,
viewers link their own Plex account that the server is shared with. They see the
intersection of their assigned libraries and the sections their Plex account can access.
Excluded from v1: direct play, Plex Live TV/DVR, music and photos, writing
back to Plex beyond its own timeline. Failures name the cause in neutral
words (an unreachable server, a rejected sign-in, refused access), and a
rejected import token shows on the administrator's server list with
*Refresh*. Detail: [features/PLEX-SOURCE-CONNECTOR-PLAN.md](features/PLEX-SOURCE-CONNECTOR-PLAN.md),
operations: [features/PLEX-SOURCE-CONNECTOR-OPERATIONS.md](features/PLEX-SOURCE-CONNECTOR-OPERATIONS.md).

**Jellyfin-compatible API (experimental, off by default):** a separate façade
so Jellyfin clients can connect, enabled in Settings → Integrations. It is not
the "Cinema Jellyfin runtime", the bundled FFmpeg media runtime Cinema
transcodes with, and there is no Emby API. See
[OPERATIONS.md](OPERATIONS.md#jellyfin-client-compatibility). Clustering: §8a.

**Settings** is a rail of sections, each its own address (`#/settings/<section>`):
Content (**Libraries**, **Metadata**, **Live TV**); Playback (**Playback**,
**Subtitles**, **Analysis**); Server (**Maintenance**, **Users**, **System**,
**Cluster**); Outside (**Integrations**, **Sharing**, **Remotes & devices**);
**Developer**.

- **Maintenance** is a plain list that saves as you change it: scheduled jobs
  (retry unreadable files and missing artwork, clean the transcode cache, scan at
  startup, prepare titles ahead of time) show when each last ran and what it
  did, with **Run now**; plus the playback-cache budget, stored PGS tracks,
  playback-measurement retention and Dolby Vision disk conversion.
- **System:** versions and FFmpeg runtimes, transcoder and hardware
  acceleration, one **Resources** card (what this node admits against and
  why), playback performance, the live **log viewer**, and **HTTPS**.
- **Cluster** holds the cluster's controls when clustering is configured; a
  standalone server says "Clustering is not enabled" and holds only the public
  address.
- **Developer** holds only features not yet fully active or tested (today Mac
  video processing, Mac HEVC output, unverified HEVC copy), each stating what it
  waits on; its readiness checks are advisory and never block a switch
  ([lifecycle](features/SETTINGS-NAVIGATION-AND-DEVELOPER-STATUS.md#developer-lifecycle--every-card-graduates)).

**Operations:** `/healthz`, `/readyz`, Prometheus `/metrics`; structured logs;
a global **activity pill** that opens Activity (§10). Config via `plurx.toml` or
`PLURX_*`. Detail: [OPERATIONS.md](OPERATIONS.md).

**Installing** ([deploy/README.md](../deploy/README.md); releases publish
`SHA256SUMS`, [RELEASING.md](RELEASING.md#github-release-downloads)):

- **macOS (Apple Silicon):** a signed, notarized `.dmg`; double-click **Install
  Cinema** for the server and menu bar app as a login agent. The `.tar.gz`
  archive is the CLI installer and in-app update payload. No Intel Macs.
- **Windows x64:** a `.zip`; `plurxd.exe run`, or `service install` for an
  automatic Windows service.
- **Linux:** `.deb` (Debian 12+, Ubuntu 24.04+) and `.rpm` (Fedora, RHEL 9+) for
  amd64 and arm64, an optional tray/GUI package, or Docker Compose
  (`make install-docker`); systemd and Unraid templates.
- **Raspberry Pi 5:** `make pi-setup` installs the server and an HDMI player
  launcher (`pi-status`, `pi-upgrade`, `pi-uninstall`).

### Optional native HTTPS

An extra HTTPS listener, off by default (Settings → System, one switch). Per
node and restart-only: a generated persistent self-signed identity or supplied
chain and key files. Admins download only the public chain. While active, HTTP app/API requests redirect (307) to HTTPS;
health, metrics, discovery, cluster RPC and Plex/Jellyfin compatibility stay on
HTTP. Client trust and playback qualification remain open
([ledger](server/HTTPS-BUILD.md)). See
[Operations](OPERATIONS.md#optional-https-and-persistent-identity).

## 8a. Clustering — "run three, lose one, keep watching"

**What it does:** the same `plurxd` binary can run as a cluster of three or more
nodes with no external database. Writes are replicated (Raft, embedded
Hiqlite); every node serves reads, streams and transcodes; a standalone server
uses plain SQLite, and its Settings → Cluster says "Clustering is not enabled"
and holds only the public address and the switch that stops its redirect. The cluster is supported, but it is the least-trodden path and
individual features are qualified on a small fleet.

- **Cluster tab.** Settings → Cluster (admin only) shows state (Not clustered,
  One node, Reconfiguring, Healthy, Degraded, Maintenance, Recovery required),
  leader, reachability, replication lag, the build each node runs, and a
  rolling-restart verdict (Safe, Blocked) with the next candidate. **Add node**
  mints a join token (shown once); nodes can be promoted from learner to voter,
  fenced for maintenance, prepared for restart, removed or asked to leave, and
  a refused action shows its blocker. Features that are on, refused or not
  applicable are listed per node, with a banner when an enabled feature refuses
  every request.
- **One server to clients.** Apps and Plex-compatible clients see one server;
  *Show individual nodes* reverses that. *Public address* gives the web app one
  address ([operations](cluster/CLUSTER-IDENTITY-OPERATIONS.md)).
- **Voters and learners.** Voters hold the quorum (three tolerate one failure;
  two voters are not redundancy). Learners replicate and relay but cannot vote
  or open a tuner.
- **Work placement.** A viewer's stream can be placed on another node and taken
  over if its node fails; Activity's Watching rows show the viewer's node, how
  the work was placed (local, remote, takeover) and which node is doing it. Each
  library scan, pre-transcode and index build is a durable replicated job that
  any ready node can run, and verified results are reused across nodes
  (§4c).
- **One owner per tuner.** Live TV and DVR tuners belong to one node; others
  reach them through it (§4a).
- **Safe operations.** Portable cluster backup and restore (`plurxd cluster
  backup`), a clock-skew guard (off by default), replica reads for catalogue
  pages, shared subtitle tracks, voter pre-vote so a stalled node does not
  depose a healthy leader, and graceful leader hand-off on shutdown.
- **Sharing.** A cluster is one identity to its sharing peers (§6a).

**Limits.** Media must be reachable by every node that is allowed to process
it; hardware, mounts and GPU qualification are per node. Some state is
deliberately node-local (the sharing Tailscale key, listener certificates, host
helpers). Cluster protocol upgrades follow the documented voters-before-learners
order and some activation steps are one-way; read the upgrade section of
[OPERATIONS.md](OPERATIONS.md#the-cluster-tab) before updating. Recovery after
losing a majority is manual and refuses to bypass quorum. Detail:
[ARCHITECTURE.md](ARCHITECTURE.md) §1, [cluster/README.md](cluster/README.md).

## 9. Trakt — "your history, everywhere"

**What it does:** an optional, admin-linked [Trakt.tv](https://trakt.tv)
integration: scrobbling and two-way watched-history and resume sync. Off until
keys are entered (Settings → Integrations).

- **Bring your own API app** (redirect URI `urn:ietf:wg:oauth:2.0:oob`); the
  encrypted client id and secret are yours, nothing is shared or central.
- **Device-code linking** at trakt.tv/activate; tokens refresh automatically and
  a dead one unlinks cleanly.
- **Scrobbling:** play starts it, the 95% watched threshold records the play,
  abandoning pauses it after about 2½ minutes.
- **Two-way sync**, hourly and on demand: remote watches arrive with original
  timestamps, local ones push, positions land both ways. Movies match by TMDB id,
  episodes by show id + season/episode; items without ids are skipped, not guessed.
- **Conservative conflicts:** a newer local un-watch wins; Trakt-side deletions
  never propagate. First link imports your whole history.
- Collection sync is deliberately absent.

---

## 10. Activity — "what is the server doing right now"

**What it does:** the activity pill opens `#/activity`, a live page (3 s refresh)
in four tabs. Rows open in place and stay open through refreshes. Admins can act
on any row from here, whichever node runs it.

- **Now:** summary strip, then every stream: who, what, delivery method,
  encoder, output height, and meters (position, server ahead, client runway,
  rate). On a cluster each stream shows its path (viewer's node, local / remote
  placement / takeover, serving node). Admins get **Stop**. Offline downloads
  and active recordings are listed too.
- **Work:** one queue for scans, analysis, Dolby Vision scans, playback
  preparation, subtitles and housekeeping. Filter by kind, state, node or
  requester; **Run / Drain / Pause** per group (playback and recording never
  pause); move to front, cancel, retry or run on a chosen node; failures by cause
  with **Retry all**. Analysis lives here; the old Analysis page and Jobs tab
  redirect to it.
- **Starts:** one row per playback start: title, who, client and route, outcome,
  where the time went, engine, cold start or resume, and why a start was not
  served from the index. Nodes that did not answer are named.
- **Nodes** (**Server** when standalone): per-node resource fullness and
  counts; open a row to see processes and stop it taking new work. Unanswered
  nodes show as unknown, never idle.

Guide: [OPERATIONS.md](OPERATIONS.md#reading-the-activity-pill).

---

## 11. Integrations — "something else fills the library; Cinema notices at once"

**What it does:** lets another application on the same box, Curator today, tell
Cinema a file has landed instead of waiting for the next sweep. Nothing is
required. Full contract: [INTEGRATION.md](INTEGRATION.md).

- **Scoped API keys** (Settings → Integrations → Access tokens, §6). A token IS
  a user; a key is a separate credential with only the scopes ticked
  (`scan:trigger`, `status:read`, `playback:read`) and can never widen itself.
  Secret `plx_…` shown once; keys can be renamed, re-scoped, disabled, dated,
  replaced or revoked, effective on the next request. See
  [SECURITY.md](SECURITY.md).
- **`POST /api/v1/scan`:** "index exactly this path". Cinema resolves the owning
  library; **200** with the report, or **202** with a `request_id` if that
  library is mid-scan (queued, never dropped); `GET /api/v1/scan/requests/{id}`
  reads it back.
- **A targeted scan never prunes.** Explicit exceptions: `removed_paths` and
  `offloaded_paths`. Offload drops file records but keeps the item, metadata and
  watch history; **Get it back** asks Curator to fetch it again. Cinema never
  deletes files itself.
- **Caller ids are used, not guessed:** `tmdb` / `imdb` are stamped on the item
  and enrichment fetches by id. A Curator upgrade joins the item as another version.
- **`correlation_id`** is echoed and logged (`plurxd::integrate`);
  `plurx_scan_total{trigger}` and `plurx_notify_received_total` make a silent
  stop visible.
- **Curator card** (Settings → Integrations): a **Coming soon** rail of what
  Curator expects in four weeks, called and cached by `plurxd` (the key never
  reaches a browser; absent when unpaired or down); **watch state to Curator**,
  off by default, naming what was watched **and by which user**, queued with
  retries and never deleting anything; **Test connection**; and optional
  household sign-in connections (one-use consent codes, never your token).

**How to read it:** a 422 naming library roots means the caller's path is not
Cinema's (different mounts); a 403 means the key lacks the scope.

---

## 12. What Cinema does NOT do

Deliberate:

- **Does not organize or mutate media by default.** Scans, metadata and playback
  are read-only. Explicit, admin-controlled exceptions: per-library Dolby Vision
  Profile 7 to 8.1 conversion (verified sibling, original kept by default), and DVR
  recording to its configured root.
- **Runs on a LAN offline.** Cinema has no hosted accounts or telemetry.
  Metadata providers, Trakt, Curator and the Plex source connector are optional.
  The connector alone contacts plex.tv, server-side, for linked Plex accounts (§8).
- **Does not edit photos** — no rotation, cropping, favorites or face/object
  detection.
- **Does not send push notifications yet.** The notification broker is unverified.
- **Does not aggregate streaming services or bypass DRM.** Live TV uses your
  HDHomeRun tuner; DRM-flagged channels are listed and refused.
- **Does not do a general music library.** Audiobooks live in Books, photos in Home.
- **Does not expose Home or Books libraries through the Plex façade,** and does
  not emulate plex.tv, so Infuse and official Plex apps are unsupported there.
- **Does not write `.nfo` sidecars** (one read at first ingest).
- **Does not freely edit provider metadata.** Movie and TV fields belong to the
  provider; admins use **Fix Match** to pick the right TMDB entry. Home items
  are editable.
- **Does not ML-guess intros.** Skip markers come from chapters plus one credits
  inference.
- **Does not transcode unless a device forces it,** apart from the opt-in
  *Prepare titles ahead of time* (Maintenance), which yields to viewers.
  Plex sources use the Plex server’s transcoder (§8).
- **Does not support OIDC, parental controls or per-user library permissions.**
- **Does not ship Roku, Tizen or webOS apps.** Native clients are in §5a;
  clustering is §8a.
