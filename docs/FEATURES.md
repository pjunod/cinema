# Features — everything plurx does, exhaustively

Companion to [ARCHITECTURE.md](ARCHITECTURE.md) (how it's built) and
[OPERATIONS.md](OPERATIONS.md) (how to run it) — this is the complete inventory
of behaviour. **If a capability isn't listed here, plurx does not do it.** The
last section lists what it deliberately does *not* do, so an absence is never
ambiguous.

Everything below is implemented and shipping as of Phase 2 (movies, TV, anime,
playback, Plex-compat), plus the home video, photos, and books slices, with the Phase 3
cluster spike complete. Anything still
on the roadmap is called out inline as *planned* with its phase, or lives in the
[not-yet](#12-what-plurx-does-not-do) section — it is never listed as if it
works. Scope and phase gates live in [REQUIREMENTS.md](REQUIREMENTS.md) and
[ROADMAP.md](ROADMAP.md).

---

For visual examples, see the [screenshot tour](features/SCREENSHOT-TOUR.md):
native phones and tablets, Live TV guides, DVR, and browser library layouts.

## Browsing and recording usability

The three web layouts share playback-first movie, episode and series pages.
Series pages offer the current continuation episode; Home includes readable
continuation cards, browsing shortcuts and recent saved recordings. Search
puts exact title matches first and groups remaining results by media kind.
Library browsing exposes title, library and watch filters with a clear reset.

Activity places viewer sessions alongside recording activity, keeps idle
background work compact and separates running jobs from queued work. Analysis
cause groups explicitly describe the current page. Developer settings explain
enablement prerequisites as advice without disabling the enable controls.

Apple clients share series continuation across iPhone, iPad and Apple TV.
Home links to recording activity from the existing shared observation. Touch
recording filters use a native menu; television filters scroll within a focus
section and recording cards use a visible focus treatment. The
[mobile usability record](clients/MOBILE-UI-USABILITY-AUDIT.md) describes
this slice and its remaining device-coverage limits.

## 1. Libraries & scanning — "find my media and keep up with it"

**What it does:** turns folders of files into browsable movies, shows, anime,
books, and home media.

- Five library kinds: **Movies**, **TV Shows**, **Anime** (a shows library
  flagged for anime rules), **Books** (§1b), and **Home videos & photos** (§1a). One library
  spans multiple root paths (comma-separated).
- **Identification** from filename and folder structure: Plex/Jellyfin layouts
  and scene naming for movies and `S01E02` episodes; anime **absolute
  numbering** (episode 137, no season) routed by anime detection rather than
  forced into TVDB season shapes. An episode whose filename carries nothing —
  a hash-named `.mkv` inside `Show.S01E06.480p.x265-GROUP/` — takes its marker
  from the folder holding it, since that is where such releases put it. The
  crammed DVD-era form is read too (`paper.moons.102` → S01E02): standalone
  three-digit token, seasons 1–9, with resolution and codec numbers excluded —
  and never for anime, where `- 102` is absolute episode 102.
- **Extras are left out, by name.** A `Season NN` directory has no episode to
  inherit, and a file that declares itself an extra — the `-trailer` /
  `-featurette` / `-sample` suffix convention, or *sample* / *trailer* /
  *proof* / *screens* where an episode title can't be — is skipped rather than
  attached to the episode as a second version, where a 30-second clip tying on
  resolution can be served ahead of the real file. Every skip says which of
  these rules fired.
- **Inspection** with `ffprobe` as ground truth: container, video codec/profile,
  width/height, bit depth, HDR type (HDR10 / HDR10+ / HLG / Dolby Vision +
  profile/level), overall bitrate, every audio track (codec, channels,
  language, title, default), every subtitle track (codec, language, forced,
  default, hearing-impaired/SDH), and chapters.
- **Incremental rescan:** unchanged files are skipped by size + mtime, so a
  rescan of a large library is cheap. Vanished files are reconciled (the item
  reflects what's actually on disk), and removing a path from a library
  removes the items under it.
- **Repairable inspection.** A file whose probe failed — bad permissions, an
  unmounted share, a half-copied download — is retried on every scan, because
  the fixes for all three leave size and mtime untouched and it would otherwise
  sit in the library forever with no codec and no duration. The item page says
  so in as many words and gives admins a **⟳ Reanalyze** button
  (`POST /api/v1/items/:id/reanalyze`); ffprobe's own reason for refusing is
  carried into the scan report and the log, since *Permission denied* and
  *Invalid data* need opposite fixes.
- **Multiple versions per item:** two files of the same movie (a 2160p remux and
  a 1080p encode) attach to one item, ordered best-first (height, then bitrate).
- **Stable scan identity:** when bytes change at an already known canonical
  path, the file keeps its existing item association while probe facts refresh.
  New files under a direct `Show/Season N/file` layout or a direct
  `Title (YYYY)/file` movie layout consult the catalogue ownership already
  evidenced by that exact directory before mutable display-title matching.
  If historical duplicates own one show directory, the incoming season owner
  wins, then the oldest item; the scan remains playable and reports the
  candidate and selected IDs once per directory. Flat layouts, release folders,
  anime libraries and renamed directories retain title/year fallback and its
  limits.
- **Bounded duplicate-show repair:** an admin-only preview/status/apply API can
  consolidate one reviewed exact-directory owner set without changing file
  IDs or discarding versions. It reports watch conflicts and unsupported
  references, expires node-local plans after 15 minutes, and applies the exact
  fingerprinted preimage atomically under the library scan lease. This is a
  direct maintenance capability with advisory prerequisites, not a gated or
  automatic catalogue merge; no production repair runs during deployment.
- **Live scan status** per library: `scanning… N / M files`, then `fetching
  metadata…`, then `idle` — with the file count and any errors surfaced loudly,
  not swallowed. The scan result publishes *before* enrichment so counts and
  problems appear immediately.
- **Refresh art:** re-fetch all metadata and artwork for a library, including
  backfilling season posters onto shows scanned before a poster existed — or for
  **one item**, from a **⟳ Refresh artwork** button on its page
  (`POST /api/v1/items/:id/refresh-artwork`, admin). Forced either way: an item
  that already has a poster is fetched again, since "the poster is wrong" is the
  reason someone presses it.
- **Self-healing artwork.** A poster download that fails leaves nothing on disk
  for a rescan to notice, and the enrichment queue keys on *has a provider
  answered*, not on *is there a picture* — so one rate limit used to mean a blank
  card forever. Every attempt is now recorded with its reason, and a sweep
  re-fetches anything matched but pictureless, on a per-item daily backoff so a
  film TMDB genuinely has no art for costs one request a day. TMDB calls
  themselves retry a 429 or a 5xx (honouring `Retry-After`); a 404 stays a fast
  permanent no.
- **Durable cluster work.** Pre-transcode and fragment-index preparation share
  fenced ownership, retries, cancellation and verified publication. Matching
  fragment demands share one build with separate deliveries. Exact local
  offline recipes can join running preparation without another encoder.
  Activity exposes job history and explicit retry in a collapsible panel with
  running, queued and failed counts. Pages show 20 jobs by default (10 or 50
  optional), with First, Previous and Next controls; folds and the selected
  page survive live refreshes. Job details expand directly beneath their row.
  Pending library scans say “Queued · waiting for a worker” in Settings and the
  activity indicator; remote execution uses the replicated job state. Developer enable
  controls show advisory requirements. Library scan/refresh requests and results are
  durable; repeated scheduled ticks share one pending request while waiting for
  a worker. Manual and targeted requests keep separate identities. Ready
  learners can execute immutable preparation. One heavy worker
  per node, two readers per named storage domain, and shared provider pacing
  protect playback and shared resources. Nodes reuse content/model-verified
  semantic vectors and distribute pure leaf probes while each scan retains
  one catalogue coordinator. Admitted cache verification repairs a corrupt
  holder by verified copy or one typed rebuild; failed plans stop and remain
  visible in Activity. The
  [operations guide](OPERATIONS.md#distributed-speculative-production) explains
  migration, capacity and observations.
- **Scheduled jobs**, off by default except the artwork retry. Per library: a
  **scan** interval and a **refresh art** interval (Settings → Libraries →
  the library's **Configure** drawer).
  Server-wide, under Settings → Maintenance: **retry unreadable files**,
  **retry missing artwork** (every 30 minutes unless turned off), and
  **clean transcode cache**. Intervals are
  minutes with a floor of 15 · a refresh beats a scan when both fall due · runs are stamped on
  completion, on the library row, so neither a slow scan nor a nightly reboot can
  put the schedule into a spin. **Scan at startup** covers what an interval
  can't: files that landed while the server was switched off.
- *Planned (fast-follow):* live inotify watching (today: on-demand, scheduled,
  and create/update rescan); manual fix-match UI.

**How to read it:** a library stuck at `scanning… 0 / 0 files` with an error
means the path isn't visible to the **server process** (the usual cause is a
Docker mount that doesn't match the path you typed). `idle` with a low item
count after a scan that reported many files means enrichment matched little —
check the TMDB key. A scheduled scan that never seems to fire: the clock starts
when the last run *finished*, and `last …` next to the schedule says when that
was; a library still scanning simply skips its turn and takes the next one.

---

## 1a. Home video & photos — "the shoebox, browsable"

**What it does:** turns a folder tree of camera files — phone clips, camcorder
dumps, scanned photos — into a library you can browse, play, and curate. There
is no metadata provider for home video, so everything here comes from the disk.

- **Folders are the organization.** The directory tree is mirrored as folder
  items: `2019/Beach Trip/clip.mp4` becomes **2019** ▸ **Beach Trip** ▸ the
  clip. Loose files at a root stand alone; multiple roots merge by folder name
  at the top level. Deleting a subtree prunes the whole empty chain above it.
- **Titles are the filename, verbatim.** "Christmas 2019.mp4" stays *Christmas
  2019* — the movie parser's year/codec stripping is deliberately not used
  here. The one exception: a leading `2019-06-14 - ` (or `20190614_`) moves
  into the capture date and off the title. Camera names (`IMG_4021`) are left
  alone; the edit UI is the fix, not a guess.
- **Photos** (jpg, jpeg, png, gif, webp, heic, heif) are first-class items —
  scanned, dated, thumbnailed, and viewable in a full-screen lightbox with
  ←/→, Esc, and swipe. They are invisible in movie/TV libraries, exactly as
  before, and `poster.jpg`/`folder.jpg`/`*-thumb.jpg` are treated as artwork
  rather than pictures to browse.
- **Capture date drives everything.** `recorded_at` is filled from the first
  source that has it: NFO `<premiered>`/`<aired>` → the container's
  `creation_time` (EXIF `DateTimeOriginal` for photos) → a date on the filename
  → the file's mtime. "Date recorded" is the default sort for home libraries.
- **Artwork is local only.** Art beside the file wins (`<stem>-thumb.jpg`,
  `poster.jpg` in a folder); otherwise ffmpeg grabs a frame 20% in. Folders
  inherit their first child's poster. Everything lands in the artwork cache —
  never beside your media.
- **Editing** (admin, home libraries only): title, date recorded, description,
  and tags, straight to the database. Tags are searchable. Folders are
  retitlable — the DB title changes, the directory on disk never does.
- **Playback is the ordinary pipeline:** a home video direct-plays, remuxes, or
  transcodes exactly like a movie, with resume, the ◆ Quality menu, and
  continue-watching.
- Photos are excluded from *Recently added* on purpose: a 2,000-photo import
  would otherwise bury the home screen. Its videos and folders still surface it.

**Seed-once semantics — why editing an `.nfo` "does nothing":**

| Situation | What plurx does |
|---|---|
| Clip scanned, sidecar present | Reads `<basename>.nfo` once, applies title/plot/date/tags, marks the item seeded |
| Sidecar added *after* the clip was scanned | Seeds on the next rescan (the check is on the item, not the file's size+mtime) |
| Sidecar edited after seeding | **Nothing.** The DB owns the metadata now — edit in the UI |
| Sidecar is junk (a bare URL, malformed XML) | One scan problem naming the file; item keeps its filename metadata and is marked seeded, so it complains once, not forever |
| Metadata edited in the UI | DB only. plurx never writes an `.nfo`, ever |
| Database rebuilt from scratch | Re-seeds from the sidecars; post-seed edits are gone (that's what backups are for) |

**How to read it:** a home library that scanned files but shows blank cards
means the local-artwork pass failed — check that ffmpeg is present in Settings
→ System. A clip whose date looks wrong is usually mtime (priority 4): the file
was copied, which resets it. Fix it with ✎ Edit; nothing will overwrite it.

---

## 1b. Books — "read it or listen to it"

**What it does:** treats ebooks and audiobooks as two first-class media types
inside one Books library while keeping their actions and metadata honest.

- **Ebooks** are detected by extension: EPUB, PDF, MOBI, AZW/AZW3, FB2, CBZ,
  and CBR. They remain `book` items, are never sent through `ffprobe`, and open
  or download through an authenticated, range-capable original-file endpoint.
- **Audiobooks** are detected as `audiobook` items for M4B, M4A, MP3, AAC,
  FLAC, OGG, Opus, WAV, and WMA. They use the existing probe and playback
  decision infrastructure, so supported sources direct-play and incompatible
  sources use the same remux/transcode fallback as other playable media.
- **Multipart grouping** understands numbered tracks/discs under a title
  directory. All parts become one audiobook item, ordered by path, with a
  cumulative duration and one item-level progress timeline.
- **Useful audio facts** appear on detail screens: total and per-part duration,
  container, bitrate, audio codec/channels/language, and embedded chapters when
  the container exposes them to `ffprobe`.
- **Resume and progress are global to the book.** Resume selects the physical
  part containing the saved position; progress adds that part's cumulative
  offset; natural completion moves to the next available part. Start over
  always returns to the first available part.
- **Web, iOS/tvOS, and Android/Google TV** distinguish Ebook from Audiobook in
  library cards and details. The web player also provides one cross-part
  scrubber; native scrubbers seek within the current physical part and advance
  automatically at its end.
- **Ebook reading state is durable and profile-scoped.** Cinema stores a
  versioned publication locator against the exact file revision, replicates it
  through Hiqlite, rejects stale offline rewinds, and exposes authenticated
  get/save/clear routes to web and native clients. Replacing an edition cannot
  resume into the wrong text.
- **EPUB publication serving is bounded and capability-scoped.** Cinema parses
  EPUB 2 NCX and EPUB 3 navigation into one normalized manifest, then serves
  only declared resources through a short-lived, revision-bound capability and
  a bounded streaming decompressor rather than buffering whole child files.
  Archive traversal, encryption, decompression bombs, scripts, and remote
  publication network loads fail closed.
- **Web EPUB reading is built in.** An available EPUB exposes **Read** or
  **Resume reading** on non-TV web surfaces. The reader provides authored TOC
  navigation, paginated/scrolled layouts, type/theme controls, bounded local
  search, explicit finish/unfinish, revision-bound resume, and **Open in…** /
  **Download original** fallbacks. Publication scripts and remote requests
  stay inert inside the sandboxed frame.
- **Native online EPUB reading is built in.** iPhone, iPad, and Android
  phone/tablet details expose the same **Read**, **Resume reading**, and **Read
  again** states, then host the proven web publication core in an isolated
  WebView. The account bearer stays in memory, native navigation is restricted
  to the Cinema origin and publication capability, closing flushes the newest
  locator, and a profile or server change dismisses the book. tvOS and
  Google TV deliberately expose no reader action.
- **Native online PDF reading is built in on iPhone and iPad.** PDFKit renders
  authenticated originals from an app-private temporary directory, page
  changes save revision-bound locators, and local search never leaves the
  device. The loader rejects an edition whose byte count changed, PDFs above
  1 GiB, password-protected documents, and files that prohibit accessibility
  extraction. The temporary copy is removed on close. Web, Android, offline,
  and television PDF actions remain **Open in…** or unavailable as the support
  registry states.
- **Cinema-managed EPUB downloads are built in on iPhone, iPad, and Android
  phone/tablet.** Each app
  records a recoverable intent before transfer, downloads the authenticated
  original, reopens the publication to prove its exact size/mtime revision,
  materializes only the server-bounded declared resources, and atomically
  publishes the app-private result. Downloads opens with plurxd stopped; its
  token-free private-scheme or synthetic-origin reader blocks all HTTP(S)
  publication loads and queues the newest dated locator for reconnect. The
  automated storage, reader, and sync contracts are green; the physical
  airplane-mode/reconnect matrix remains an unclaimed release check.
- **Audiobook offline packages are not shipped yet.** Native clients hide the
  existing video-only download action for audiobooks; playback currently needs
  access to the server even when the source would otherwise direct-play.
- **Book facts and covers are durable.** Standalone EPUBs contribute bounded
  package title, author, identifier, and embedded cover data without expanding
  the archive; covers land only in Cinema's artwork cache. A paired Curator
  handoff has higher precedence and supplies exact work/edition keys. Only a
  shared explicit work key relates text and audio editions—title plus author
  is never enough. **Open in…** remains available, and DRM-protected books are
  not decrypted.

**How to read it:** a numbered set of audio tracks inside one title directory
is one audiobook, not several editions. Chapter rows only appear when chapters
are embedded in a file; loose parts still appear as ordered Parts even without
authored chapter markers. Source and simulator tests cover direct-play routing,
resume selection, global progress, Start over, and missing-part advancement;
the physical Apple/Android device matrix remains a release acceptance step.

---

## 2. Metadata & artwork — "make it look like a library, then work offline"

**What it does:** matches items to real metadata and caches everything.

- **TMDB** agent for movies and TV (title + year matching; movie/show/episode),
  optional API key. Without a key, the library still scans and plays — it just
  shows filenames and no posters.
- **AniList** agent for anime, **no key required**: absolute-numbering ordering,
  title variants, artwork.
- **Books use bounded local package facts or an explicit Curator handoff:** no
  fuzzy provider lookup or guessed relation. Artwork is cached under Cinema's
  data directory; media library paths remain read-only. Audiobook technical
  metadata and chapters still come from the stored scan-time probe.
- **Artwork cached locally** (posters, backdrops, season posters); provider JSON
  cached too. Once enriched, a library works **offline forever** — no provider
  is contacted to browse or play.
- Graceful art fallback: an item with no poster renders initials on a tinted
  card, and a season with no poster shows its season number — never a blank
  rectangle.
- *Planned (fast-follow):* TVDB agent (TMDB already covers TV), movie
  collections.

---

## 3. Browsing & discovery — "what do I watch"

**What it does:** the web app's home and library views.

- **Home hubs:** Continue watching, Next up (the next unwatched episode of a show
  in progress), and Recently added, plus a best-first grid per library.
- **Library view** with server-reported totals and client-side **sort** (added,
  title, year, rating) and **filter** (unwatched, HDR, 4K) on the loaded page.
- **Item detail:** hero backdrop, poster, breadcrumb trail (Home / Show / Season,
  every level clickable), title, spec chips (year, runtime, kind, resolution,
  HDR), overview, and a labeled spec block per version (Video / Audio /
  Subtitles / File). Book details instead label Ebook versus Audiobook, show
  audio parts and chapters where applicable, and expose the correct Open or
  Play action.
- **Audio and subtitle tracks are on the page, not behind a play button.** The
  web spec block lists every audio track (language, codec, channels, title) and
  every subtitle track (language, format, and *forced* / *SDH* markers), marks
  the one the server would select as **plays by default**, and adds one sentence
  when the preferred language is available but not chosen, is missing, or cannot
  be ruled out because a track has no language tag. A file with no subtitle
  tracks says **None**. An audiobook part, which has neither video nor
  subtitles, is not asked about them.
- **Pre-play audio and subtitle pickers (web).** Below the facts, each version
  offers an Audio and a Subtitles dropdown — every track plus **Off**, with
  *Default* as the untouched option. The choice travels with the `/decision`
  request, so the delivery method, the reasons and the marked tracks all
  describe what is about to play, and it is applied on the first session open:
  no start-then-restart to satisfy a choice made before playback began. Picking
  a subtitle the server must burn into the picture says so, in the server's own
  verdict, *before* Play is pressed; on HDR the established guard still refuses
  the burn rather than replacing HDR with SDR. The choice belongs to that one
  playback: it does not write Settings → Playback defaults and does not follow
  you to the next item.
- **Download missing subtitles.** Movie and episode detail pages offer
  **Find subtitles**, including files with no embedded tracks. Search
  OpenSubtitles by language, compare the release and file-match indicator,
  then download and select a track for the next playback. Configure the
  provider under **Settings → Integrations → OpenSubtitles**. Acquired
  captions remain in the catalog across rescans and cache eviction and appear
  in the existing web, Apple and Android subtitle lists. Optional automatic
  acquisition is off initially; it accepts only complete, untranslated file
  matches for missing configured languages. Each source revision can hold
  eight downloaded tracks of at most 256 KiB each. Provider quotas still
  apply. See [operation and setup](OPERATIONS.md#download-missing-subtitles).
- **Generate missing subtitles offline.** Administrators configure Managed
  generation in **Settings → Maintenance**, install a catalog model on named
  workers and let the durable job verify it automatically. The service package
  supplies the CPU recognizer. In the web player, generate from a local title or during playback
  with an exact audio/spoken-language choice; Activity shows the accepted job
  and owns Stop. Web completion adds the matching machine-generated track without
  reloading playback or changing Off; select Use explicitly. Models persist
  across restarts and must verify for the current boot. Advanced command/path
  setup remains available. Input and resource use are bounded; recognition
  accuracy and each client/platform's acceptance are recorded in the
  [qualification ledger](features/SUBTITLE-GENERATION-USABILITY-IMPLEMENTATION.md).
  See [offline transcription](OPERATIONS.md#generate-subtitles-offline).
- **Track facts are ready before playback.** Every file in the native item-detail
  response carries its complete audio/subtitle lists plus `playback_defaults`:
  the exact audio and subtitle indices the shared server policy would select,
  the configured preferred language for each, and whether that language was
  selected · is available but not selected · is missing · is unknown because
  a stream lacks a language tag · or the file has no tracks of that kind.
  Clients can therefore say "no English subtitles" only when the stored facts
  prove it, without reading admin settings, probing media, or opening a
  playback session. The web client renders it (above); Apple and Android land
  in the client-specific follow-ups.
- **Search** across the library (SQLite FTS5), debounced from the header on every
  page.
- **Progress + watched indicators** on posters: a glowing progress bar for
  partially-watched items, a ✓ badge for watched ones.
- *Planned (Phase 6):* public ratings (Rotten Tomatoes / IMDb / Metacritic) on
  the item page; multi-server switching in one dashboard.

---

## 4. Playback — "press play and it just plays"

**What it does:** decides how each file must be delivered to the current device,
and delivers it. Full decision logic is [ARCHITECTURE.md](ARCHITECTURE.md) §3.

- **Collapsible episode browser:** web TV playback starts with Episodes closed.
  Open it by mouse or keyboard to select a season, browse cards or rows, and
  play another episode. Folding it preserves the selection and playback;
  starting a new watch session closes it again.
- **Three methods, chosen automatically** and reported at `/decision`:
  - **Direct play** — HTTP range serving of the untouched file; zero transcode
    CPU. The goal state.
  - **Remux** — MKV → fragmented-MP4 with `-c:v copy`; audio re-encoded only when
    the target can't take it. Fixes "right codecs, wrong container." (HEVC copy
    is tagged `hvc1` so Safari accepts it; `delay_moov` lets AC-3/E-AC-3 copy
    through the fragmented muxer.)
  - **Transcode** — hardware-first (NVENC / QSV / VA-API / VideoToolbox) with a
    software x264 fallback, delivered as **HLS**.
- **Runtime capability probing — direct-play whenever the browser can.** The web
  player detects what *this* browser actually decodes (`canPlayType` /
  `MediaSource.isTypeSupported` — HEVC, AV1, VP9, AC-3/E-AC-3, Opus, FLAC) and
  sends it with the decision request, so a file only transcodes when this
  browser genuinely can't play it. Safari keeps HEVC (direct for HEVC MP4, a
  copy-remux for HEVC MKV); every browser keeps its own audio codecs instead of
  a needless AAC re-encode. Native/`?profile=` clients still use the named
  profiles — the caps are an override, fully back-compatible.
- **HDR → SDR tone-mapping** on transcode so 4K HDR looks right on an SDR screen
  (zscale default, libplacebo opt-in). HDR direct-plays *only* on an HDR display
  (probed via `matchMedia('(dynamic-range: high)')`); on an SDR screen it
  tone-maps rather than showing washed-out grey. A decodable 4K stream
  direct-plays on a smaller screen (the browser downscales) — resolution isn't
  capped to the display.
- **Manual quality override:** the player's **◆ Quality** menu — *Auto*
  (the automatic ladder), *Original* (never transcode video: direct/remux, with
  the error-path rescuing an undecodable pick), or a forced *1080p / 720p / 480p*
  transcode. Persists per browser; switches preserve the current position,
  using a prepared replacement when available.
- **Current playback quality:** the Quality control shows Auto, Original or
  Manual together with the resolution of the presented picture. Cropped
  frames show their exact dimensions. A brief notice inside the fullscreen
  player announces completed video-quality changes; initial playback,
  ordinary seeks and failed prepared switches stay quiet.
- **Resume everywhere:** client-seek for direct play, server fast-seek for remux,
  offset-based session for transcode. Multipart audiobooks map every physical
  part onto one item-level resume/progress timeline and continue at part ends.
- **Multi-track audio:** pick any audio track from the player; a non-default pick
  forces a remux so the chosen track is the one delivered. Anime dual-audio
  defaults to original audio + subtitles.
- **Language defaults (global):** Settings → Playback defaults sets a preferred
  audio language, subtitle language, and a subtitle mode — *Auto* (subs appear
  only when the audio isn't the preferred language), *Always*, or *Off*.
  English/English/Auto out of the box. The same rule flags default tracks at
  `/decision` and picks the transcode burn-in, so every path agrees; 2- and
  3-letter language tags match each other (`de` = `ger` = `deu`). A track only
  becomes the *default* if it can be delivered as one: text always, PGS while
  the overlay is enabled, a forced bitmap track only when the picture is
  already SDR. A candidate that fails is skipped and the rule keeps looking.
  Without that filter a `default`-flagged PGS track on an HDR remux was chosen
  for the viewer and then refused as an SDR burn nobody had asked for.
- **Selection-aware preflight:** `/decision` accepts a request-local audio index
  and subtitle index (`-1` means Off). The selected audio codec participates in
  direct/remux/transcode compatibility, and the response echoes the effective
  indices plus whether the selected subtitle needs burn-in. A decodable default
  track can no longer hide the cost of an incompatible alternative. The returned
  delivery plan carries the choice too — the remux URL names the track and the
  session plans repeat it — so following the plan plays the track the viewer
  picked; selecting a track the raw file cannot present alone is reported as a
  remux instead of a direct play that would quietly deliver a different
  language. Omitting both selections keeps the existing policy-default decision;
  neither form writes Playback defaults or starts a stream.
- **Audio-sync correction (per file):** the player's **⇄ Sync** menu nudges
  audio ±50/±250 ms and persists the offset to the file (`PUT
  /files/{id}/audio-offset`), so a badly-muxed release stays fixed for
  everyone. ffmpeg applies it with a second `-itsoffset` input on both remux
  and transcode; a nonzero offset forces at least a remux for direct-play
  sources. The menu also shows the container's own declared audio/video
  start-time delta as a diagnostic (declared offsets are already honored and
  never double-applied).
- **Subtitles:** text tracks are extracted to WebVTT on the fly. SRT/SubRip and
  WebVTT become a selectable native track; ASS/SSA and `mov_text` are served
  only as a sidecar, never as a native rendition, because converting them to
  WebVTT while slicing segments would discard the positioning and typography
  the release was authored with — picking one in a session burns it instead.
  Bitmap subtitles are pictures. PGS-capable Apple and Android clients receive
  `pgs-v1` bitmap overlays while the video session and delivered HDR/Dolby Vision
  range stay unchanged. Clients without that capability, and other bitmap
  formats such as VobSub, retain supported burn/refusal policy; selecting a
  burn may reopen the stream, and an unsupported HDR burn is explicitly
  refused. The menu identifies overlay and burn routes before selection.
- **Copy-video segments are cut where a player loses nothing:** on an HEVC or
  H.264 copy session, plurx does the segmenting itself and places a boundary
  only in front of a keyframe with no leading picture to discard — every
  ordinary boundary on an open-GOP disc remux costs exactly one frame
  ([STUTTER-4K.md](streaming/STUTTER-4K.md) §5.6). Where no such keyframe appears
  within 48 MB or 15 s the cut is taken anyway and counted; the decoded
  frames are bit-identical either way, and a stream the reader cannot follow
  falls back to ffmpeg's own muxer automatically.
- **A stalled hardware session self-repairs:** if no HLS segment lands within 8 s,
  the session is killed and respawned on software x264 (the concurrent-QSV-stall
  fix). The user sees the loading overlay a little longer, not a gray screen.
- **Missing-file guard:** if a file isn't on disk (unmounted share), `/decision`
  returns a clear error and the UI refuses to open a player that can never load —
  it shows why instead.
- **AirPlay** from Safari/iOS (native HLS path so an Apple TV can fetch segments
  itself).
- **One-tap offline viewing on iPhone, iPad, and Android phones/tablets.** Tap
  Download on a movie or episode and the app owns the rest: the server prepares
  a portable SDR H.264/AAC HLS package at the selected 720p or 1080p quality,
  the platform background downloader transfers it into private app storage,
  and Downloads plays only those local bytes with no server connection. The
  user never chooses, opens, or manages a media file. A durable queue survives
  server restarts, app termination, and network changes; Wi-Fi-only is the
  default; progress recorded offline syncs after reconnect. Text subtitles can
  travel as WebVTT; bitmap or styled subtitles that cannot survive the portable
  package fall back to Off instead of silently changing the video. Downloads
  remain separated by server and user profile. tvOS and Android/Google TV do
  not expose the action in this release.

**How to read it:** open the player **Stats** overlay (the ⓘ button, or press
`i`). *Method: Direct play* is ideal. *Remux* is cheap. *Transcode · QuickSync*
means the GPU is working; *Transcode · software* means it fell back to CPU —
check Settings → Logs for why the hardware path was rejected. Source vs Now-
decoding shows what the file is versus what your browser is actually rendering.

---

## 4a. Live TV — "the antenna, on every screen"

**What it does:** plays live over-the-air television from one HDHomeRun tuner
on the same screens that play the library — the web app, iOS, tvOS, and
Android. Live viewing and recording have separate advisory enable switches.
The DVR schedules exact guide airings or manual channel/time windows, writes
on the configured tuner owner, and links finalized media into the ordinary
recordings library.

- **The page says what is on.** A channel row carries the station logo, the
  number and callsign, the programme on now with a bar running to its end,
  and what is next. Two views of the same page share every piece of state
  behind one switch: a dense **list** beside the player for surfing, and the
  classic half-hour **grid** with a red now line for planning. Switching views
  never stops the stream and never refetches — it is a re-render of the browse
  region. A protected channel is dimmed rather than hidden, with a
  `Hide protected` filter for a lineup that is mostly DRM.
- **The iPhone Guide shows the time grid.** In portrait and landscape, stations
  occupy separate rows with logos and pinned channel labels, while programme
  widths follow their durations. The old single-channel schedule preference
  no longer changes Guide into a dropdown list; the current Live TV player and
  programme/DVR actions stay in place.
- **Station artwork comes from the guide.** Every client — the web list, grid
  and current-programme details; the Apple and Android list rows, grid
  headers, programme details, picture badge and fullscreen identity — draws
  HDHomeRun's full-color station image on a neutral tile, matched by channel
  id. Which address is used is one rule in the shared guide contract
  (`station_logo` in `tests/playback/live-tv-guide-cases.json`), so the three
  clients cannot disagree: only an `https://` address of printable ASCII with
  a plain host and no embedded credentials, at most 512 characters. Channel
  numbers and names stay visible beside it; missing or failed artwork leaves a
  callsign fallback, and loading a logo never delays tuning. The web omits the
  page referrer; the native clients fetch artwork on a dedicated connection
  that never carries the account's token or cookies and never follows a
  redirect off HTTPS.
- **Source format and live reception stay distinct.** Every channel row and
  guide row uses compact badges for the facts the tuner advertises — `HD` or
  `SD`, video codec and audio codec — and leaves a badge out when the device
  does not know. While a channel plays, the detail surface separately names
  that source, plurx's delivered H.264/AAC resolution and encoder, and the
  tuner's live strength, quality and symbol-quality percentages. Signal is a
  best-effort diagnostic: firmware without `/status.json`, or a response that
  cannot be tied to the playing virtual channel, hides the meters rather than
  showing a false zero or interrupting playback.
- **The programme data is a feed, not a dependency.** It comes from the
  HDHomeRun's own guide service by default, or from an XMLTV document an
  administrator configures. Future programmes can be recorded once, matched
  by a series rule, or given a reminder. Every failure
  mode is *rendered* — off, empty, stale or erroring all leave a working page
  and a tunable channel, because the channel list and session start never
  consult guide state and never wait on a guide fetch.
- **The player follows you.** Leaving the Live TV page with a channel playing
  moves the picture into a dock rather than tearing it down; the lease, the
  keepalive and the watchdogs continue exactly as on the page. Fullscreen is a
  surface rather than a bare video element — channel and programme in the
  corner, a strip of neighbouring channels along the bottom, a progress bar,
  all auto-hiding after four seconds. Native picture-in-picture hands the same
  element to the browser, and the "stop when the page hides" rule is narrowed
  to *hidden and not in picture-in-picture*, because a PiP window is playing
  and its tuner is in use.
- **Recording state follows evidence.** Exact `(channel_id, airing_start)`
  badges appear in guide cells, selected-programme details and player metadata.
  A persistent summary opens capture Activity. `Starting`, `Recording`,
  `Reconnecting`, `Finishing`, `Stop requested` and `Status unavailable` come
  from bounded owner observations and durable rows, never from a frontend
  clock. Written bytes and elapsed capture window stay named separately.
- **Recordings is a permanent destination.** Upcoming, Saved and Needs
  attention sit beside Series rules, manual timers, skipped-airing restore and
  reminders on web, iOS, tvOS and Android. Details show durable lifecycle
  history. Saved media offers Play only after both item and file links exist;
  deleting it and stopping an active capture are separate named confirmations.

- **One device, named by hand.** An administrator types the tuner's private
  IPv4 into Settings → Live TV. There is no broadcast discovery: a server
  inside a Docker or VLAN network namespace cannot promise it will hear a
  multicast reply, and a "Find my tuner" button that silently finds nothing is
  worse than a field you fill in. The address must be private or link-local —
  a public address or loopback is refused — and the hostname the device
  advertises in its own `discover.json` is ignored in favour of the address
  that was configured, so a device that renames itself cannot redirect the
  server somewhere else.
- **One node owns the tuner.** A tuner is a physical singleton: four cluster
  nodes cannot each advertise leases on it. One node is configured as the
  owner and is the only one that ever opens the device; any other node serves
  the same live stream by relaying from the owner over the authenticated
  cluster API. To a viewer, "which node am I talking to" is not a question
  that has an answer.
- **A channel becomes bounded HLS.** The owner opens the tuner **once** per
  session, feeds it to one FFmpeg process, and publishes a rolling six-segment
  live playlist. Six segments is the whole window: the scratch a live session
  can occupy is bounded by construction rather than by a reaper racing an
  encoder, and the segments behind the window are deleted as it moves.
- **Direct play first, on both tracks.** The owner probes every audio stream
  of the programme and picks the one the active player can copy — on an
  ATSC 3.0 channel that carries an AC-3 5.1 simulcast beside its AC-4 track,
  the AC-3 is copied and the AC-4 decoder is never started. Failing a copy, a
  robust decode beats a fragile one and a fuller layout beats a thinner one,
  always within the programme's primary language. Android TV claims its
  hardware MPEG-2 decoder and interlaced input, so ATSC 1.0 is copied there;
  Apple and browsers cannot decode MPEG-2 in HLS, so their picture is encoded
  while their audio stays AC-3 where they claim it. See
  [direct play and surround](streaming/LIVE-TV-DIRECT-PLAY-AND-SURROUND.md).
- **Live audio must fit the encoder and muxer.** AAC conversion keeps at most
  six channels (5.1), bounded further by the source layout when the probe saw
  it and by the client's claim — which is the sink's real channel count, not a
  fixed stereo. The encode negotiates its layout under that ceiling
  (`aformat=channel_layouts=`) rather than pinning `-ac`, so a stereo broadcast
  stays stereo, 7.1.4 folds to 5.1, and a layout the probe never saw is
  decided by the first decoded frame. Audio copy requires a positive observed
  sample rate and channel count and gets a 2 MiB / 2 s FFmpeg probe;
  conversion retains the 512 KiB / 1 s probe. AC-3 in live fMP4 is carried in
  MPEG-TS instead when the player claims that pair, and converted to AAC only
  when it does not, because late audio can otherwise leave unreadable
  initialization metadata; compatible video stays copied either way.
  See [the ATSC audio investigation](streaming/ATSC3-AUDIO-STARTUP-RCA-AND-FIX.md)
  for the capture evidence and the separate AC-4 random-access limitation.
- **The session is a capability, not an account.** Starting a channel returns
  one opaque capability. The playlist and its segments are fetched with that
  capability alone and carry no account bearer, so a URL in a player's network
  log is worth one live session and cannot read a library, write progress, or
  touch an account. Capabilities are bound to the node that issued them and to
  the settings generation they were issued under.
- **Nobody's tuner is left open.** A session with no reader for 45 s expires; a
  producer that stops making progress for 30 s is torn down; a session that
  cannot start within 15 s fails with a named reason rather than hanging. When
  a session ends — cleanly, on a closed tab, or by expiry — the FFmpeg process,
  the tuner socket, the scratch, and the registry entry all go with it, and the
  cleanup is confirmed rather than assumed.
- **Every client tells you which way it failed.** `live_tv_disabled`,
  `channel_not_found`, `tuner_capacity`, `drm_unsupported`, `codec_unsupported`,
  `device_unavailable`, `owner_unavailable`, `startup_timeout`, `stream_failed`,
  `settings_conflict`, `capability_expired` — each is a different problem with a
  different fix, which a single "couldn't play that" would hide. Anything a
  client does *not* recognise is treated as an unknown outcome, not as a
  refusal: an unrecognised failure might mean a tuner did open, so the client
  holds its place for 90 s rather than immediately trying again and holding two
  physical tuners for one viewer.
- **Protected channels are visible and unplayable.** plurx has no licensed DRM
  path, so a channel the device flags as DRM is listed with its name and marked
  unsupported instead of being hidden. Only a channel in the one known-playable
  state gets a working "Watch live"; anything else — including a support state a
  newer server invents — reads as not playable rather than as an enabled button
  that will fail.
- **Progress is measured in frames, not in seconds.** A live window's position
  can legitimately move backwards during healthy playback, so the clients judge
  "is this actually still playing" by decoded frames advancing. A frozen
  picture expires; a live edge that shuffles does not.

**What it needs:** one HDHomeRun on the same network as the owner node, a
completed channel scan on the device itself, and an FFmpeg that can decode what
the broadcaster sends. Reception is not decoding: ATSC 3.0 commonly carries
HEVC and AC-4, and a device that receives them does not prove the installed
FFmpeg handles them. The default is H.264/AAC at 720p, which every first-party
client plays.

**What a real tuner does, measured.** On an HDHomeRun FLEX 4K (firmware
`20260326`, four tuners) over a real antenna: 55 channels, 52 of them playable;
**6.4 s** from asking for a channel to a segment a player can fetch, against the
15 s budget the runtime enforces, almost all of it inside the start request;
**4.0 s** segments; a 1080i MPEG-2 broadcast with AC-3 5.1 arriving as H.264
720p with AAC stereo. Two concurrent sessions filled the configured limit, the
third was turned away with `tuner_capacity`, the device itself confirmed exactly
two of its tuners were held and then free again, and a tuner another household
client was already using was left alone throughout. A DRM-flagged channel was
refused with `drm_unsupported`.

**ATSC 3.0: the fatal bug is fixed, the latency is not settled.** Chasing an
ATSC 3.0 channel on that device turned up three real defects, all now repaired.
Every ATSC 3.0 channel carries HEVC **Main 10**, and the live filter chain
pinned no pixel format, so libx264 — which is handed `-profile:v high` — was
given 10-bit frames and refused outright ("high profile doesn't support a bit
depth of 10"), killing FFmpeg before it published anything. That affected any
10-bit live source, not just ATSC 3.0. It stayed hidden because a flat 15 s
startup budget expired first, giving one message to both a channel that is
quietly working and one that sent nothing at all. And `-probesize` was 8 MiB of
*tuner stream*, which on a 2.8 Mbps mux is about 23 s of waiting on its own.

With all three repaired, **ATSC 3.0 plays**: a HEVC Main 10 1080 channel with
AC-3 5.1 arrives as H.264 720p with AAC stereo, playable **9.0 s** after asking
against the same 15 s budget, on a mux reading only 51% signal quality — and the
tuner comes back with no scratch left behind.

What plurx still cannot open on that antenna is **protected** ATSC 3.0. Three
channels are flagged DRM and refused by name. Two more are not flagged and
behave exactly like the flagged ones: the device accepts the connection and
returns nothing after a flat ten seconds, while reporting 98% signal quality —
so that is the device declining to hand over protected content, not a weak
signal, and not something plurx can fix. See
[HDHOMERUN-LIVE-TV-STATUS.md](features/HDHOMERUN-LIVE-TV-STATUS.md).

**What else is limited, honestly.** Losing the owner node ends the live session
in flight;
reconfiguration stays possible while Live TV is disabled, and re-enabling wants
either a confirmed drain of the old owner or an explicit physical-fencing
attestation, because elapsed time cannot prove somebody else's FFmpeg let go of
a tuner. An external HDHomeRun app can also win a tuner in the gap after plurx
checks capacity; a `503` then is normal and says so.

---

## 4b. Library channels — "turn a subject into a schedule"

**What it does:** every signed-in account can define a personal subject from
local search rules, optional metadata filters and explicit titles, and plurx publishes that selection as a
deterministic, continuous schedule. Administrators can additionally publish a
shared channel for all accounts. Viewers browse now/next cards or a vertical
guide, tune into the programme already in progress, and keep following across
programme boundaries. The underlying titles remain ordinary finite library
media: no duplicate files, recording process, or live-tuner lease exists.

- **Subjects match locally in the background.** Words, phrases, exclusions and
  format/topic/genre/year selectors use catalogue metadata and reusable labels.
  Shipped presets distinguish stand-up from broad comedy. No inference service
  is required. The classifier records evidence and preserves administrator
  corrections; optional TMDB keywords enrich its metadata. Save and enable
  immediately while an existing schedule keeps playing. Live TV settings can
  pause new rule evaluations without stopping playback.
- **Semantic search is optional.** Settings → Metadata offers an embedded CPU
  model, disabled by default. Once downloaded, it keeps queries and catalogue
  text local. Web search displays its suggestions separately from ordinary
  text matches. Suggestions never alter channel admission rules.
- **A recipe is inspectable before it is saved.** The web editor separates
  content, playback, and channel details; its preview names exclusions and
  shows the first matching titles. Drafts survive an accidental reload and are
  scoped to the current server and user.
- **Publication never edits the schedule under a viewer.** A build produces an
  immutable generation. An updated recipe becomes active at the next rotation
  by default, or at the next programme when explicitly requested. Seeded
  ordering makes the same generation reproducible across nodes.
- **Following is not a long video.** Tuning resolves the occurrence at server
  time and starts the ordinary finite-HLS service at that offset. At the exact
  programme boundary the client resolves again and opens the next finite
  session. Following suppresses resume, progress, watched-state, markers, and
  seeking; **Watch from start** deliberately leaves the channel and opens the
  title as ordinary playback.
- **Ownership and visibility are explicit.** Every account authors and manages
  its own personal channels. Administrators may also make channels shared and
  use the explicit management listing; normal browsing never exposes another
  account's personal channel. Favourites are private per-user presentation
  state and never alter the shared schedule.
- **Enablement is a choice, not a readiness gate.** Settings → Live TV shows
  whether storage, eligible probed video, and client compatibility look ready.
  Those facts are advice beside an explicit switch. Disabling stops new
  resolves and following sessions, but leaves definitions and the editor
  available for repair.

The initial web surface includes presets, exact filters, explicit title search,
preview, edit/delete, favourites, guide, tune, watch-from-start, apply-after-
programme, and next-rotation reshuffle. Apple and Android clients consume the
same definition, guide, resolve, and session contracts; their platform-specific
presentation is tracked in
[LIBRARY-CHANNELS-STATUS.md](features/LIBRARY-CHANNELS-STATUS.md).

---

## 5. The player — "a real playback experience, not a gray box"

**What it does:** a borderless, projection-style player in the web app.

- **Borderless / true-black** playback surface; the title, option buttons, and
  cursor auto-hide during playback and reappear on mouse movement.
- **Staged loading overlay** before the first frame: *Reading media → Starting
  the transcoder → Preparing the stream / Buffering* — so a slow start looks like
  progress, not a hang.
- **Media badges that tell the truth about HDR and Dolby Vision.** The
  dynamic-range chip in the play overlay always names what the *file* carries
  ("DV P7", "HDR10", "HLG") and dims with an arrow to what you are *actually
  getting* — `DV P7 → HDR10` when the server stripped Dolby Vision for this
  browser, `HDR10 → SDR` on a transcode or on an SDR monitor (re-checked live,
  so dragging the window between screens changes the badge). The stats
  overlay's Output section spells the same thing out in a sentence, with the
  server's reason. Detail pages still describe the file, not a session.
- **Rich stats overlay:** Playback (method, encoder, position/duration), Source
  (codec, bit depth, HDR, resolution, bitrate, container, audio track), Now
  decoding (the browser's actual resolution, dropped frames, buffer), Network
  (HLS bandwidth + stream rate) when transcoding, and **Server** — the
  encoder's speed as a multiple of real time, how many seconds it has produced
  beyond your playhead, how long the stream took to start, and how many times
  it has stalled. It stays open until you close it, alongside the Quality,
  Audio, Subtitles and Sync menus — which slide clear of it rather than over
  it — so you can watch what a quality change does to the numbers. On a touch
  screen the two still take turns, there being room for one.
- **Skip Intro / Skip Credits / Skip Preview** buttons appear when playback
  enters a marked region. Markers come from real **chapters** (MakeMKV, anime
  OP/ED, hand-authored titles), read from the scan-time probe rather than by
  re-probing the file every time you press Play — and a chapter has to sit
  where its title claims, so a scene called "Closing Time" halfway through an
  episode does not become a Skip Credits button. When no chapter title names
  the credits, the window is inferred: from the file's final chapter boundary
  when that lands in a plausible tail, and from the runtime alone when it does
  not — about 2.5% of it, so a 22-minute episode gets roughly the last 30
  seconds and a two-hour film three minutes, which is where it caps. The
  inference errs late on purpose: a button that opens a little way into the
  credits costs you a few seconds, one that opens early interrupts the show.
  Skipping a tail region that runs to the end finishes the item.
- **A trailing preview is not the credits** (since 2026-08-31). A chapter
  called "Next Episode Preview" used to produce a Skip Credits button over
  next week's footage. The two regions want opposite treatment — the credits
  are the same every week and the preview is new each time — so they are now
  separate kinds with their own buttons. A title naming both is credits, because
  such a chapter starts there. Where the file labels the preview but nothing
  labels the credits, the inferred credits window stops where the preview
  begins rather than running over it, and is not invented at all when that
  leaves no room — no boundary means no evidence, and a guess there would sit
  over the last seconds of story. A chapter is trusted as a preview only if it
  is in the last 30% of the runtime *and* it is the last thing in the file: the
  words alone are not enough, because "Until Next Time" is an ordinary sign-off
  on a final story chapter and reading it as a teaser would take the real Skip
  Credits button with it. For the same reason the "next …" phrasings match only
  when they lead the title, the way a teaser announces itself. "Trailer" is
  deliberately not one of the words at all: on a disc rip that is usually the
  bonus reel, not a region inside the episode.
- **Auto-skip** intro & credits — an opt-in, per-user, persisted toggle in the
  preferences menu (default off). **Never previews:** a preview is new footage
  and skipping it is a decision the viewer makes, not one made for them.
- **Method-aware seek:** direct play seeks natively; remux and transcode restart
  the server stream at the new offset.

**How to read it:** a "Skip Credits · Estimated" button exists
because no chapter in that file was *titled* as the end credits — where it
starts is inferred, and the timeline knows it. That holds even when the start
came from a real final chapter boundary and is exact to the frame: the boundary
is real, what it contains was never confirmed. Buttons drawn from a chapter that
names itself are exact in both senses.

**How to read the Server block:** encode speed below 1× means the server
cannot produce the stream as fast as you are watching it, and a stall is only
a matter of time — that is a transcode problem (a heavier file than this
hardware can do at this quality), not a network one. Speed comfortably above
1× with stalls anyway points at the link instead. "Server ahead · held" is not
a fault: the transcoder has built the whole buffer it is allowed and paused
itself until you catch up.

---

## 6. Users & accounts — "more than one person, safely"

**What it does:** local multi-user accounts.

- **First-run setup** creates the admin account. Local accounts with **Argon2id**
  password hashing; opaque bearer tokens (SHA-256 lookup) per device login.
- **Admin vs standard** users; admin-only Settings (libraries, users, keys,
  logs). User management (add/remove, admin flag) and password handling are
  admin-gated.
- Per-user client preferences (theme, appearance, auto-skip) persist in the
  browser, not the server — one account looks different per device by design.
- *Planned (Phase 6):* OIDC sign-in (Google/Apple); per-user library permissions;
  parental controls.

---

## 7. Theming — "midnight by default, your call otherwise"

**What it does:** a CSS-variable theme engine in the web app.

- **Light/dark that follows the system** by default, falling back to dark when the
  OS expresses no preference — with a manual override that wins.
- **Three named themes** with a selector, each with a light and dark variant:
  **Classic** (the original look); **Terminal** (a real unix box — a `:~$ `
  prompt with a blinking block cursor, man-page section headers, getty-style
  login labels, `$ ls` empty states, syslog-tagged toasts, CRT scanlines; green
  phosphor in the dark, Solarized in the light); and **noirr** (the brand theme,
  built from `brand/` — exact midnight/matinee tokens, the `noirr_` wordmark with
  the cursor as status light (blinks while the server works), kit favicon, glow
  at midnight / red ink + shadows at matinee, film/paper grain on backdrops and
  the login room only).
- **JetBrains Mono + Inter ship embedded** as data-URL `@font-face` (latin
  subsets, ~260 KB total) so the brand type renders on every client with no CDN —
  Terminal and noirr use them; Classic keeps system fonts.
- No flash of the wrong theme on load (the theme resolves in a `<head>` script
  before first paint).
- *Still its own change:* the full product rename — see [ROADMAP.md](ROADMAP.md).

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
own Plex history apply. A server shared *with* the administrator plays only
for that administrator until per-viewer playback of shared servers lands.
Excluded from v1: direct play, Plex Live TV/DVR, music and photos, writing
back to Plex beyond its own timeline. Failures name the cause in neutral
words (an unreachable server, a rejected sign-in, refused access), and a
rejected import token shows on the administrator's server list with
*Refresh*. Detail: [features/PLEX-SOURCE-CONNECTOR-PLAN.md](features/PLEX-SOURCE-CONNECTOR-PLAN.md),
operations: [features/PLEX-SOURCE-CONNECTOR-OPERATIONS.md](features/PLEX-SOURCE-CONNECTOR-OPERATIONS.md).

**Jellyfin-compat (experimental, off by default):** a `/jellyfin` façade so
Infuse 8.5.6 and Jellyfin for Android TV 0.19.10 connect to plurx as if it
were Jellyfin Server 10.11.11: sign-in, movie/TV browsing and search, artwork,
direct play, native VOD over HLS, audio choice, embedded or sidecar subtitles
(VTT/SRT) chosen from each client's subtitle profile, skip markers, watch
progress and watched marks. Every play runs on the native media owners. The
switch is Settings → Developer → *Allow Jellyfin clients*; physical client
qualification is still open. Detail: [OPERATIONS.md](OPERATIONS.md#jellyfin-client-compatibility),
[PLAYBACK.md](PLAYBACK.md#jellyfin-clients--the-same-media-owners-another-protocol),
[JELLYFIN-COMPATIBILITY-STATUS.md](clients/JELLYFIN-COMPATIBILITY-STATUS.md).

**Web settings:** Live TV owns the Live TV enable (its first card), tuner
configuration, owner recovery, deinterlace cadence, guide configuration,
recording, library-channel playback and subject matching. Playback owns
player defaults, chapter thumbnails, quality switching, the second player in
this browser, the PGS subtitle overlay, and advanced server delivery,
including Live HLS recovery, protocol compatibility, verified decode
artifacts and automatic decode recovery. Analysis owns the durable index
queue and subtitle backfill. Metadata owns search and classification
settings. Maintenance owns Windows conversion and runtime readiness
alongside Dolby Vision disk conversion, and stored PGS tracks. Cluster owns
automatic transport-recovery guidance and, below the health board, a
*Cluster settings* section: media placement and session takeover, local
catalogue reads, the clock guard, portable backup and shared subtitle
tracks. These moved out of Developer on 2026-10-10.

On a standalone server, Cluster shows only “Clustering is not enabled.”
It does not load or poll cluster membership, operations, or logs, and
does not draw the Cluster settings section (remote placement and takeover,
replica reads, clock enforcement, cluster backup, and peer subtitles). Local analysis, storage budgets,
stored subtitles, Live TV, and sharing between separate Cinemas remain
available. Presentation follows explicit configuration or persisted network membership,
not the number of peers currently reachable, and leaves saved settings unchanged.

Developer holds only features that are not yet fully active or fully
tested, and every card there says what it is waiting on before it leaves:
to its proper settings section when a permanent on/off makes sense,
otherwise by losing its toggle once the feature is simply on. The current
cards and what each waits on are audited in
[SETTINGS-NAVIGATION-AND-DEVELOPER-STATUS.md](features/SETTINGS-NAVIGATION-AND-DEVELOPER-STATUS.md#developer-lifecycle--every-card-graduates).
Always-on startup recovery, HEVC admission, source verification and the playback
surface contract need no rollout cards or enable switches. Each server card
saves only its own settings; the browser override saves locally. Readiness is
expandable and advisory: missing or failed evidence never disables a toggle,
rejects its Save, or replaces the saved choice.

**Operations:** `/healthz` (liveness), `/readyz` (storage reachable), Prometheus
`/metrics` (uptime, streams, library/user counts, and bounded offline
queue/transfer metrics); structured
`tracing` logs with an in-app **live log viewer** (filter by level); a **global
activity pill** on every page showing what the server is doing right now (scan,
metadata, streams). Config via `plurx.toml` or `PLURX_*` env. Deploy templates
for Docker/Compose, bare-metal systemd, and Unraid in [`deploy/`](../deploy).
Detail: [OPERATIONS.md](OPERATIONS.md).

**High availability (Phase 3 spike complete, Phase 4 building):** the store
backend (hiqlite, raft-replicated SQLite) and the transcode-failover mechanic
(session restart-at-boundary, any node serves segment N) are **decided and
validated**, not yet wired into a running cluster. Today plurx runs as a single
node; the cluster is the next phase. Detail: [ARCHITECTURE.md](ARCHITECTURE.md)
§2, [PHASE3-SPIKE.md](cluster/PHASE3-SPIKE.md).

---

### Optional native HTTPS

An additional public HTTPS listener is off by default. Settings → Developer
controls the addressed node's restart-only choice, using persistent generated
self-signed identity or supplied server-side chain/key files. Saved, desired
and actually active configuration stay distinct. Admins can download only the
loaded public certificate chain and inspect its fingerprint; no private key
is returned. Active HTTPS temporarily redirects HTTP app/API requests to the
same host and reachable HTTPS port, preserving path, query, method and body.
Health, discovery, internal RPC and Plex/Jellyfin compatibility retain HTTP.
Client trust and physical playback qualification remain open
in [the HTTPS ledger](server/HTTPS-BUILD.md); the permanent switch moves to
System after acceptance. [Operations](OPERATIONS.md#optional-https-and-persistent-identity)
explains precedence, permissions and explicit identity replacement.

## 9. Trakt — "your history, everywhere"

**What it does:** an optional, admin-linked [Trakt.tv](https://trakt.tv)
integration: live scrobbling plus two-way watched-history and resume-point
sync. Off until keys are entered; plurx works fully without it.

- **Bring your own API app.** The admin creates an app at
  trakt.tv/oauth/applications (redirect URI `urn:ietf:wg:oauth:2.0:oob`) and
  pastes its client id + secret into Settings → Integrations → Trakt — same pattern as the
  TMDB key, no shared/central credentials.
- **Device-code linking:** Connect shows an 8-character code to enter at
  trakt.tv/activate; the server polls in the background and the card flips to
  connected by itself. Tokens refresh automatically; a dead refresh token
  unlinks cleanly and says so.
- **Live scrobbling:** play → `scrobble/start`, crossing plurx's 95% watched
  threshold → `scrobble/stop` (Trakt records the play), abandoning a session →
  `scrobble/pause` after ~2½ quiet minutes. Your profile shows "watching now."
- **Two-way sync**, hourly and on demand (Sync now, or any manual
  watched/unwatched mark): watches from other Trakt apps mark items watched
  here with their original timestamps; local watches push to Trakt history;
  in-progress positions land both ways, so pausing in another Trakt-connected
  app resumes here. Movies match by TMDB id, episodes by show TMDB id +
  season/episode — items without ids are skipped, never guessed.
- **Conservative conflict rules:** a local un-watch that's newer than the
  remote watch wins (and removes on Trakt); Trakt-side history *deletions*
  don't propagate (a matching failure can never erase local history); a
  `last_activities` gate skips the heavy pulls when nothing changed.
- **First link = full import:** your entire Trakt history lands immediately,
  then plurx-only watches push back.
- **2026 Trakt limits, respected by design:** history (100k) and scrobbling
  are the safe surface; collection/"offline library" sync (100-item cap for
  third-party apps) is deliberately not implemented.

---

## 10. Activity — "what is the server doing right now"

**What it does:** the header's activity pill now lands on `#/activity`, a live
page (3-second refresh) instead of dumping you into Settings.

- **Now playing:** every transcode session with who's watching, what, the
  encoder and target height, and when it started; admins get a **Stop** button
  (`DELETE /activity/sessions/{id}`). Direct play and remux flow straight
  through without a server session and say so. On a cluster the row also names
  the node serving it — the machine's short hostname over its node id, for an
  admin; a household member sees the id alone.
- **Library:** per-library scan/enrich state with the same live counters as
  Settings.
- **Offline downloads:** every package currently waiting/preparing, plus ready
  packages whose lease is actively sending to a device. These rows stay out of
  Now Playing because a download is server work, not a viewer.
- **Trakt:** link state, last sync, and the last sync summary or error.

---

## 11. Integrations — "something else fills the library; plurx notices at once"

**What it does:** lets another application on the same box — Curator, today —
tell plurx that a file has landed, instead of plurx finding out on its next
sweep. Nothing here is required: plurx with no integration configured behaves
exactly as it did before, on scheduled and manual scans alone.

- **Scoped API keys** (Settings → an admin creates one). A key is what another
  application holds *instead of* a login token, and the distinction is the
  point: a token IS a user, so an admin token handed to a neighbouring app
  also hands over every secret in `GET /api/v1/settings`. A key carries a
  scope list — `scan:trigger`, `status:read` — and cannot widen itself. Stored
  as a SHA-256 hash; the secret (`plx_…`) is shown **once**, at creation, and
  is unrecoverable afterwards. Revoking one is a single delete and takes
  effect on the next request.
- **`POST /api/v1/scan`** — "index exactly this path", scope `scan:trigger`.
  The caller sends an absolute path (a file or a folder) and plurx works out
  which library owns it, so the caller never has to know plurx's library ids;
  a library nested inside another resolves to the more specific one. Answers
  **200** with the scan report and the items it placed when it can run now,
  **202** with a `request_id` when that library is mid-scan — queued, never
  dropped, because importing a season fires one request per episode and losing
  most of them would leave it half-indexed. `GET /api/v1/scan/requests/{id}`
  (scope `status:read`) reports how a queued one finished.
- **A targeted scan never prunes.** A full scan reconciles: files it did not
  see are gone. A targeted scan looked at one folder, so applying that rule
  would delete the rest of the library. It adds and updates only.
- **Ids from the caller are used, not guessed at.** A request may carry
  `tmdb` / `imdb` (and `series` for an episode, since an episode's own id is
  not what identifies its series). plurx stamps them on the item and
  enrichment then fetches **by id**, skipping the title search entirely — the
  search is the step that puts the 2015 remake's poster on the 1995 film, and
  a wrong id does not stay local: Trakt sync matches on TMDB id too. An IMDb
  id with no TMDB id is resolved with one lookup rather than a search. Items
  with no ids at all are matched by title exactly as before.
- **`correlation_id` is echoed and logged** on every request, so one grep
  reconstructs a single transfer across every application it passed through.
  Integration logging is on its own target (`plurxd::integrate`).
- **Counted, so a silent stop is visible.** `plurx_scan_total{trigger}` on
  `/metrics` splits scans into manual, scheduled, startup and targeted, and
  `plurx_notify_received_total` counts every inbound request — including the
  ones plurx rejects, because a rejected request still proves the caller
  reached it. Every trigger is listed even at zero: a counter that appears
  only once it fires cannot say "this has never happened", which is the most
  useful thing `trigger="targeted"` has to tell you. The same figures, plus
  who called last and when, are on `GET /api/v1/system` under `integration`.
- Pairing runbook and the two curl lines: [OPERATIONS.md](OPERATIONS.md) and
  [CHEATSHEET.md](CHEATSHEET.md); the credential model in
  [SECURITY.md](SECURITY.md).

- **Coming soon rail** — the one thing plurx asks Curator for. Settings →
  Curator takes a URL and a Curator API key; the home screen then carries a
  **Coming soon** rail of what Curator expects in the next four weeks
  ("Expected Friday", "Expected Aug 1"). plurxd makes the call and caches it
  for 15 minutes, so the key never reaches a browser — it can edit Curator's
  whole library, which is exactly why it stays on the server. Unpaired, the
  rail is absent rather than empty; a Curator that is down leaves it absent
  too, because the home screen must not depend on another application being
  up. Cards prefer artwork already in the local library; titles that have not
  arrived yet use Curator's provider poster path, which plurxd downloads into
  its own cache before returning the rail. Clients never call TMDB, TVmaze, or
  Open Library themselves.

- **Watch state → Curator**, *off by default*. When enabled (Settings →
  Curator), finishing something — the 95% crossing or an explicit mark —
  queues a note to Curator saying what was watched, by id, **and which plurx
  user watched it**. Curator uses it to prefer upgrades for shows somebody is
  actually following. The per-user part is why this is opt-in and says so on
  the settings page: viewing history is personal, and this copies it into an
  application with no other reason to hold it. Queued in a table with
  5s/30s/2m retries, so a Curator that was restarting still hears; an item
  with no TMDB/IMDb id is not sent at all, because Curator matches on ids and
  a title would only make it guess. **Nothing is ever deleted as a result** —
  there is no delete path on either side.

- **The pairing says whether it works.** Settings → Curator has a **Test
  connection** button that asks Curator directly and reports what came back:
  connected with Curator's version, "cannot reach", or "rejected the API key"
  — three different problems with three different fixes, which a single
  "failed" would hide. Saving also tests, because saving without checking is
  how a typo survives a week. The watch-notification queue is shown beside
  it (sent / waiting / failed): a reachable Curator with a hundred waiting
  notifications is a different problem from an unreachable one, and both look
  identical without it.

**How to read it:** a 422 naming plurx's library roots means the path exists
for the caller but not for plurx — two containers with different mounts, which
is the likeliest cause by a wide margin; compare the roots in the response
with the path the caller sent. A 403 means the key lacks the scope, not that
it is invalid. Items that arrive but stay titled after their filenames mean
enrichment has no TMDB key, not that the scan failed.

---

## 12. What plurx does NOT do

Listed so the inventory above is unambiguous — these are deliberate, with reasons:

- **Does not organize or mutate media by default.** Scans, metadata, and
  playback are read-only; plurx never renames, moves, organizes, or deletes a
  title as ordinary library maintenance. The one explicit exception is the
  admin-only, per-library Dolby Vision Profile 7 → 8.1 conversion in Settings
  → Libraries. It is off by default, builds and verifies a sibling replacement
  before changing the source path, and keeps the Profile 7 original by default.
  DVR recording writes to its explicitly configured recording root (§4a);
  deleting a saved recording is a separate confirmed action.
- **Does not phone home or need the cloud.** No accounts hosted elsewhere, no
  telemetry. It runs on a LAN with no internet. plex.tv is contacted only by
  the Plex source connector (§8), server-side, after a user links their own
  Plex account.
- **Does not push anything to other applications.** The integration in §11 is
  inbound, plus one read: other apps tell plurx to index, and plurx *asks*
  Curator for its calendar if you paired one. plurx never tells another
  application to do something. Pushing watch state back to Curator is on the
  roadmap and is not built.
- **Does not aggregate streaming services or bypass DRM.** Live TV and DVR
  use the configured HDHomeRun tuner (§4a); library channels schedule existing
  local media (§4b). There are no streaming-service discovery feeds.
  DRM-flagged channels are listed and refused because there is no licensed
  DRM path. Captions (608/708) remain bounded by end-to-end fixture coverage.
- **Does not do a general music library** (v1 scope). The data model won't
  preclude it; it is not bolted on speculatively. Audiobooks *are* supported in
  Books libraries (§1b), and photos in Home libraries (§1a).
- **Does not expose home libraries through the Plex façade.** Plex has no
  honest section type for a folder tree of camera files, and a half-mapped
  section breaks Kodi clients harder than an absent one.
- **Does not expose Books libraries through the Plex façade.** Their ebook and
  multipart-audio semantics do not have an honest Tier-1 Plex mapping.
- **Does not write, export, or re-read `.nfo` sidecars.** One read, at first
  ingest, and never again (§1a).
- **Does not edit photos** — no rotation, cropping, favorites, or face/object
  detection. Browsers honor EXIF orientation on their own.
- **Does not allow metadata edits outside home libraries** — a provider agent
  owns those fields and would overwrite them on the next refresh. Manual
  fix-match is a separate, planned feature.
- **Does not fingerprint or ML-guess intros.** Skip markers come from chapters
  (plus one honest credits inference, from the final chapter boundary or the
  runtime). A wrong "Skip Intro" that jumps into a scene is worse than none.
- **Does not transcode by default or pre-bake renditions.** Transcode is on
  demand, only when a device forces it. There is no "optimize library."
- **Does not run a cluster yet.** HA is decided and spiked (§8) but Phase 4;
  today it's a single node.
- **Does not ship native TV apps yet.** Web app first (Tizen/webOS/tvOS/Android
  TV/Roku are Phase 5); Kodi-family Plex clients work today via the compat
  façade.
- **Does not emulate plex.tv** for Infuse/official Plex apps (Tier 2, deferred).
