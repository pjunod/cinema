# Changelog

All notable changes to plurx are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and plurx uses
[semantic versioning](https://semver.org/) under the 0.x rules described in
[docs/RELEASING.md](docs/RELEASING.md): while the major number is 0, a **minor**
bump may break compatibility and a **patch** bump never does.

## [Unreleased]

<!-- Do not edit this section. Each pull request's entries live in its description's
`Changelog:` field (validation/changelog_field.py); scripts/release-cut collects them
from the landing commits into the dated section below. -->

## [0.13.0] — 2026-12-27
<!-- changelog-through: d4705c66a2def1463cc813b58fcb5a7d2786faf5 -->

### Added
- Android reports each Dolby Vision decoder's highest level per profile and whether it can tunnel with every playback decision (`dvlevels`, logged).
- `GET /api/v1/playback/devices` returns `soc`, the chip an Android device names.
- **Watch a Dolby Vision title with its own HDR10+.** On Linux, a Dolby Vision title that carries HDR10+ of its own offers "HDR10+ (authored)". It plays the HDR10 base with that HDR10+ instead of Dolby Vision, and the choice is remembered for the title.
- Android direct-plays MPEG-4 Part 2 from MP4, QuickTime and native Matroska tracks on devices with a hardware decoder.
- `GET /api/v1/server` lists the additive capability-document features the server reads (`capability_features`).
- A client can state which file packagings it reads a video codec from (`video[].packaging` in the capability document); a file packaged any other way is transcoded for it.
- `GET /api/v1/files/{id}/dv/active-area.json` serves a Dolby Vision title's Level 5 active-area timeline as a caption placement hint, locally and through Cinema Sharing.
- Apple: when a Dolby Vision title's Level 5 active-area metadata is confirmed by the picture, generated captions move into its letterbox from the first frame of a shot and leave it before an aspect change; Playback Info shows how captions are placed.
- Season pages show the dates the season aired (first to last episode) instead of a single year.
- The cluster log has a text filter, three heights with drag to resize, and a full-window view.
- Apple TV, iPhone and iPad: hold a title card to play it, open its details, mark it watched or change your Watchlist.
- Dolby Vision Profile 7 FEL titles get quick F+ curves from a sample of their pictures, which the full fit later replaces.
- Dragging along the seek bar shows a picture of the place you would land on, in the web, Apple, Android and Linux players. Servers make the pictures while idle; Settings → Playback turns them off.
- Films with a separate Dolby Vision enhancement track now play in Dolby Vision.
- Finished library scans in Activity say how many files were added, updated and unchanged.
- Binge mode for TV series with Curator: Cinema sends watch signals and binge events through a durable outbox, mirrors the binge plans Curator keeps, and offers binge plans on the web, iPhone, iPad, Apple TV and Android: a binge strip on show and season pages, episode badges and Skip, start and join cards with the consent line, Join on plans the owner opened, a Binging row on Home and an Up next card at the end of every episode.
- An opt-in kit lets a Docker Compose install run media producers in their own memory- and task-limited cgroups. It is unproven on real hardware and restricts later downgrades.
- Apple TV: highlight Cinema on the home screen to see Continue Watching, Next Up and Recently Added; Play resumes a title and Select opens its page.
- **Title logos on every app.** On the web, Android, Android TV,
  Apple TV, iPhone and iPad, a movie or show's page shows the title's own artwork logo in place of its name when TMDB has one. Existing libraries gain logos in the background.
- Settings → Developer → Public address gives the web app one address: opening it at any node's own address goes there. `plurxd cluster clear-public-url` undoes an address that does not work.
- On a cluster, the web app's header names the node that served the page.
- Apple: Live TV has Small, Medium, Large and Full picture sizes, and the guide and recordings are pages with the picture kept above them.
- `cluster.client_url` sets the address a node gives apps; generated HTTPS certificates name the node's advertised host.
- files[].audio_streams[].sample_entry in item detail reports an MP4 audio track's own sample-entry label.
- iPhone, iPad and Apple TV on iOS/tvOS 26 can generate captions on the device when a film has no subtitle track that fits; they are never uploaded or stored.
- `GET /api/v1/files/{id}/audio-window` returns a short audio window for on-device captioning.
- **Captions on the device (Android 14 and newer).** When no subtitle track fits, the Android app can caption playback with the device's own speech recognizer. It requires the microphone permission; a recognizer that does not use the film audio it is given is refused.
- **Atmos heights on Apple TV.** TrueHD Atmos soundtracks play on the Apple TV app as a 7.1.4 multichannel PCM render made by the server, so height effects reach an Atmos receiver or soundbar. It is labelled "7.1.4 PCM (object render)". Stored and offline copies keep the lossless 7.1 bed. Other players are unchanged.
- Sign in a new device by scanning the QR code on its sign-in screen with a Cinema app that is already signed in (web, iPhone, iPad, Apple TV, Android, Android TV).
- A signed-in phone, tablet or browser on the same home network offers to sign in a new device: pick the number the new device shows, then approve.
- AI subtitles run on a server's own GPU (Apple Metal, or Vulkan on Linux) when that server measures it faster than its CPU, and fall back to the CPU automatically.
- **See why a binge was declined.** When the owner declines a
  binge you asked for, the show page says so and gives their reason for 7 days
  (needs Curator 0.67.5).
- Needs attention can list the requests behind a cause that has no job rows.
- On the web, Android and Google TV, Playback info says when frames keep dropping, and suggests a lower quality when there is one.
- Apple apps log `picture_lag` when the picture falls behind the playback clock, with a summary when each item ends. Nothing changes on screen.
- Encore, a fourth layout in Settings, Appearance, on Android, Google TV, iPhone, iPad and Apple TV: a home that opens on what you were watching, at most five tabs on a television, one Back rule, and one panel for audio, subtitles and quality.
- In Encore, Recordings and Channels are views inside Live TV, and Live TV's guide can be read across a room.
- In Encore on Android phones and tablets, Search remembers recent searches on the device.

### Changed
- Dolby Vision titles are read once more by the background levels pass after upgrading, to record their Level 5 active area for caption placement.
- The settings API no longer reports HEVC trace-header availability.
- At startup the Linux server now logs why contained media processing is unavailable, for example when Docker's default security profile blocks it.
- On Android phones, the Movies and Shows filter bar scrolls away with the posters and comes back when you scroll up.
- The repository root is reorganised: secondary Dockerfiles live in `docker/`, the example config in `deploy/`, status pages in `docs/status/`, TLA+ models in `formal/`, and the isolated Cargo workspaces in `tests/workspaces/`.
- On a Mac, the GPU tone-map must now match the reference picture in shadows, midtones and highlights separately before it is used.
- Android Playback info names the decoder in use and whether sound is tunnelled.
- Permanent Dolby Vision conversion now pauses while someone is transcoding on the same server.
- Settings → Cluster uses full-width cards with one line per setting or action, puts settings and the replicated database above Cluster features, and opens a row by itself when it reports a restart blocker or a storage fault.
- F+ curve fits now start with titles that were recently played or added, alternating with the rest of the library.
- The header status says how many people are watching and how many jobs are running, or Idle, and stays readable at every window width.
- The player's Dolby Vision pills (FEL, RPU, DYN) now light only for what Cinema does itself or causes; a title's own Dolby Vision passed straight to the display shows its details without a DYN pill.
- Android and Google TV show a cluster as one server, sign in through any of its nodes, and can pin to one node when the server presents them.
- iPhone, iPad and Apple TV show a cluster as one server, sign in through any of its nodes, and can pin to one node when the server presents them.
- A cluster appears to Kodi and other Plex-compatible clients as one server by default; "Show individual nodes" in Settings → Developer shows each node instead.
- In a cluster, a long title keeps its original soundtrack on every server that shares the disk once one of them has checked it.
- Android and Google TV: the Libraries tab shows each library as a card with its size, what is new this week and its latest artwork; on a television a Latest shelf follows the focused library.
- Dolby Vision FEL titles are composed exactly as the published specification describes. After the upgrade each title is measured once more and plays the plain conversion until that finishes.
- Apple: Shared libraries is rebuilt as artwork screens on iPhone, iPad and Apple TV, with one Continue watching row across servers.
- iPhone: the tab bar holds five tabs; Downloads, Recordings and Settings open from a gear on Home and Libraries.
- Apple: each Settings row explains itself in one line.
- "Show individual nodes" and "Public address" are in Settings → Cluster instead of Settings → Developer.
- **Lossless audio on Apple TV.** TrueHD, DTS-HD MA and 24-bit PCM soundtracks reach the Apple TV app as lossless FLAC at their 7.1 or 5.1 layout instead of E-AC-3 5.1. Other players are unchanged.
- Seek bar pictures are made as soon as you open a video, while it plays, on a free server if there is one.
- On Linux the GPU speech-recognition process can write only to its own shader cache and the GPU device; a server without that kernel support uses its CPU.
- Importing a Cinema invitation authorizes the Tailscale connection with your saved API key; the link appears only when that is not possible, with the reason
- Binge screens say more: the start dialog explains what is removed and who approves, the join dialogs say who can see your progress, Home cards show who you are watching with and what the binge is waiting for, and the Up next card says whether an episode will play by itself.
- Hosts that share images through `PLURX_IMAGE_REPOSITORY` and run `make docker-up` together now deploy one after another, so a commit is compiled once and cluster voters restart one at a time.
- A sharing invitation's QR code is much smaller, quicker to scan and shows the Cinema icon. The iPhone and iPad scanner starts the camera the first time it opens.
- Players now withdraw a prepared quality or Dolby Vision upgrade they can no longer commit in time, instead of fetching segments the server has already reaped.
- Whoever accepts a sharing invitation can watch its libraries straight away; Viewers still adds or removes people.

### Fixed
- In a cluster, Retry on a failed analysis job in Activity now behaves the same whichever server you are connected to: it reuses the original request's indexing engine and server while that server is up, instead of refusing with "this pipeline changed" or running on the server you happened to reach.
- **Dolby Vision titles keep their own HDR10+.** A Dolby Vision
  Profile 7 or 8.1 title whose HDR10 base carries authored HDR10+ is now
  recognised. Its HDR10 copies report the title's own HDR10+, and plurx no
  longer generates HDR10+ over it.
- **Docker install starts again on Python 3.14.** `make docker-up`
  no longer fails in `plurxd-variant` with "'NoneType' object has no attribute '__dict__'".
- `make docker-up` on an existing cluster member builds the cluster-enabled daemon again; it had built a SQLite-only daemon that refused to start unless `PLURXD_VARIANT=cluster` was set in `deploy/.env`.
- Android's capability probe evidence reaches the server log on every decision, not only when an old server forces the legacy request.
- The analysis queue now says which HEVC census cause or copy-index step spent a failed request's retries, including for requests that never reached a worker job, instead of showing no attempt errors.
- A job interrupted by a restart no longer stops the media server from starting; startup settles it when the old daemon is proven gone and otherwise keeps only that job's resources held while everything else serves.
- **Development builds play candidate-bound encodes again.** A dev-profile server on macOS no longer misses the source-parser compile budget at startup, which had made every display-aware encode fail with `candidate_geometry_unavailable`.
- iPhone: HDR10 and Dolby Vision titles now start while the screen is being recorded, mirrored or shared; they play tone-mapped to SDR instead of failing with "Cannot open".
- Auto quality playback that needs a new encode no longer fails with a server error on a node whose bound FFprobe is unavailable or whose decoder probe timed out.
- A cluster node whose state machine database was lost in a crash (for example on a full disk) now recovers from its local snapshot at startup instead of failing every boot with "unable to open database file"; with no snapshot to restore, startup says so plainly.
- A cluster node that resumes from maintenance serves requests at once instead of refusing them with 503 until its next heartbeat.
- Cancel Dolby Vision FEL renders when their segment can no longer be published and skip candidates that cannot finish in time.
- Android hears every sound-output notice again (track opened, output error, position advancing); Playback info's device audio line is filled on the playing title.
- A direct play whose picture the Android player cannot read falls back to a compatible stream instead of playing sound only.
- Invalidate chapter previews when the thumbnail extraction recipe or seek changes.
- Subtitles and caption timing after seeking in a copied (direct-stream) session no longer drift on recordings whose container clock does not start at zero, such as MPEG-TS and m2ts.
- Windows HEVC copy indexing now verifies source packets directly. HEVC titles re-index on demand so cached trace-era proofs cannot be reused.
- AI subtitles reach the first cue sooner (no one-second waits between viewer steps, the heavy turn carries from preparation into the first range, a viewer's text translation preempts for its first slice, cue polls stop writing a lease each time) and time to first cue is reported in the log, on /metrics and in the operation status
- On Linux servers without delegated containment, a finished or deleted rolling copy no longer blocks the next rolling copy until its presentation's grace ends.
- Linux player diagnostics can now report Dolby Vision enhancement-layer reconstruction separately from physical display mapping on supported mpv builds.
- Android: when a device refuses a file's own sound or picture, the switch to a compatible stream now starts instead of stopping with "The server couldn't start this stream".
- The Linux player keeps separate saved title choices for a TV connected directly and the same TV behind an AV receiver.
- Android: saved, downloaded and AI subtitles now appear while a file plays directly.
- Apple: the compatibility-transcode rescue no longer names a remux or original Auto candidate, which the server refused, so the universal stream starts.
- Web: a Playback info page longer than its panel can be read with Up, Down, Page Up, Page Down, Home and End
- A macOS install or restart whose server does not come up now shows launchd's state and the end of the server log.
- On macOS, a server restart that takes more than a minute no longer blocks later installs, restarts and uninstalls.
- Settings → Sharing no longer reports an old host helper when only a hand-written Docker bridge setting is present, and `scripts/uninstall-sharing-host` now removes its overlay from a quoted `COMPOSE_FILE`.
- On Linux package installs, a server restart that takes more than a minute no longer blocks later operations or keeps the server down after a reboot.
- A browser that decodes Dolby Vision on a non-HDR screen is now treated as an SDR display, so it can get the targeted SDR picture.
- On Google TV, the focused row in Playback info is one even highlight with a whole ring, instead of having a grey block inside it and a line across its edge.
- **Apple TV settings menus keep up with the remote.** A press in an open settings menu is no longer lost when Cinema updates something in the background.
- On Google TV, Rows view starts on the first poster, and rows no longer begin inside the edge some TVs crop.
- A Dolby Vision title scan started for a waiting viewer is no longer left queued when that viewer stops needing it, and a viewer whose title must be measured again now gets priority on the new scan.
- The web player's enhancement pill now says declined, with the reason, when a shared server's enhanced stream cannot be accepted, instead of showing "preparing" indefinitely.
- AI subtitles from audio keep progressing after a server restart instead of pausing for a full re-check of the source file; the re-check now runs in the background.
- Shared films and episodes no longer stop after about half a minute because finished downloads were counted as still open.
- Preserve the selected source soundtrack when an indexed split stream must fall back to muxed HLS.
- Repeat plays and recovered streams keep a copied soundtrack instead of converting it or failing to resume when the server is busy.
- **Library sharing works again after restoring a cluster backup.**
  Restoring a backup of a cluster that had ever removed a node left sharing, planned
  restarts and maintenance refused. A server already restored this way repairs itself
  when it next starts on this version.
- The Marquee layout's full-screen Live TV guide shows every channel's programme on a phone, uses TV-sized text on a TV, and no longer lets the caption selector cover other controls.
- Android TV playback no longer freezes or falls to a transcode on a device whose tunnelled output cannot start; it replays the same stream without tunnelling and remembers.
- Android direct-plays 1080p60 on a decoder that also offers 2160p30, in every profile.
- Android no longer buffers for good when a sound output fails to open and the player does not try again.
- Live TV channels played in their original quality no longer stop when the broadcast has a brief burst of high bitrate.
- **Newly added titles are indexed first on every node.** A
  scan's new files now go ahead of the indexing backlog whichever server runs
  indexing, and keep that place across a restart.
- **Subtitle preparation resumes after an ffmpeg update.** Queued
  subtitle jobs that named the previous ffmpeg could never run and stopped new ones
  from being queued. They are now retired and their files are queued again.
- Some films no longer fail to start at random: MP4 files whose first picture took too much reading to find, and films with very frequent keyframes.
- The enhancement pill now says declined, with the reason, when the server withdraws an enhanced stream it had already prepared, instead of showing "preparing" indefinitely.
- Android: after the server refuses a stream change, Auto quality and stall recovery keep working on the stream that is still playing.
- Android: a sound format whose tunnelled start hangs the device's audio output is now played untunnelled from the next attempt on, instead of failing every time.
- iPhone and iPad: tapping a film with wide artwork opens that film, not the one beside it.
- Android: after the server refuses to replace a playing stream, Playback info keeps its encoder and seeking stays within the stream.
- A slow or interrupted server restart no longer blocks later start, stop, restart, update and package operations, and the server starts again after a reboot.
- **Playback indexing resumes after an ffmpeg update.** Index builds
  queued for the previous ffmpeg could never run and stayed in the queue for good.
  They now move to the current one.
- macOS servers can bind FFprobe after startup and report its current state in health and system information.
- **Jellyfin clients keep playing when plurx measures the file.** A play could be refused part-way, and its position lost, because plurx had recorded a measurement of a file that had not changed. A file that really changed is still refused.
- A Dolby Vision FEL title queued for re-measurement is measured even if the server was updated while it waited, and no longer waits behind background experiments; a server whose graphics check fails at startup tries it again instead of losing HDR10 output until a restart.
- The analysis history page and background source-read grants do less database work
- The server no longer rereads every stored fragment index every 30 seconds after they have all been checked
- Prepared (indexed) remux playback no longer loses or repeats copied audio units (e.g. TrueHD Atmos) where the server restarts its stream producer; titles stream on the rolling path until their audio evidence is prepared.
- Shared films playing directly no longer have a range refused after three seconds when the server that owns the film is slow.
- Idle analysis queue passes no longer make every node apply database updates that change nothing
- **The first play of a newly scanned title no longer fails.** Starting an HEVC title just after a scan could answer with a server error, because plurx recorded a measurement of the file while the same start was still checking it. A file that really changed is now refused with an answer players retry.
- Films that start before their index is ready no longer stop after about 30 seconds
- Dolby Vision FEL is offered to Apple devices only once enough prepared video covers the viewer's position
- **Seeking lands where the player says it does.** After a seek or
  resume in a video Cinema copies without re-encoding, the reported position was
  0.01 to 0.1 seconds away from the picture, more on some TV recordings. The first
  picture was also held too long. Both are now right.
- Repeat plays of long titles can copy their soundtrack again on servers with a steady background workload, where preparing it never got a turn.
- Job queue upkeep and adding a job no longer read most of the queue's history on every node
- Shared artwork is no longer refused after three seconds when the server that owns it is slow.
- Android Playback info surface history is readable and counted from the start of playback.
- Android Playback info no longer shows an empty Prepared switch section.
- Android "Started in" now counts the whole wait, including automatic repairs.
- Android Playback info shows why tunnelling is off beneath the output route instead of inside it.
- Android Playback info no longer calls a prepared switch's readings missing while they are still being measured.
- Android Playback info counts the display-mode match while starting, and reports no start time after a seek carried into a reopen.
- Chapter pictures from HDR and Dolby Vision films have natural colours.
- The Linux player's seek bar can be dragged with mpv 0.39 and later.
- Dolby Vision FEL titles waiting to be re-measured are taken first after a server restart, instead of waiting behind background experiments on the same disk.
- Resuming a copied Dolby Vision title at a point whose first group holds a single picture no longer fails with a 502.
- Long titles keep copying their original soundtrack after the server has checked it once, instead of returning to AAC within hours or after a disk is remounted.
- HEVC files that carry their decoder settings only inside the video stream can now be indexed, so they no longer always take the slow start.
- Idle fragment-index cleanup no longer makes every node re-check its retained job history
- The shared-start qualifier no longer suggests a rescan for a file whose copy header cannot be normalized; it reports the file as unsupported, as a real start does.
- Settings → Cluster → Features no longer shows Live TV as "Cannot admit" on every node. The row is now "Live TV channel workers": each node shows Idle, Streaming N, or the starts it refused or failed.
- Picture subtitles on iPhone, iPad and Apple TV show again after you seek back.
- AI captions now work on MKV and WebM files whose first audio frame used to be dropped, and finish on titles whose audio ends slightly early.
- Long captions are no longer drawn twice when they cross a segment boundary.
- Apple TV plays 24 fps 4K HDR10 and Dolby Vision films at 24 Hz when Match Content is on, with or without subtitles and before a title has been indexed.
- On Apple TV, a film no longer fails with "Cannot open" when AI captions finish while it is paused.
- Show Transcode as delivery information in Android Playback info, matching the player's badge, and stop drawing it in red or amber in the Noirr and Meridian themes.
- Web: a paired phone can scroll an open Playback info page and close it with Back
- Closing or adopting a playback attempt no longer recompiles a large database statement on every cluster node
- Restarting a cluster node no longer makes every node recompile its database writes
- Players that support split audio now get the original TrueHD or DTS
  soundtrack on HEVC films, and DTS on H.264 films, that have several soundtracks.
  Dolby Vision films shown as HDR10 keep it too, unless Dolby Vision HDR processing
  is on and can upgrade the picture.
- Diagnostic reports name a failed movie or Live TV start as a playback or Live TV request, with the server's reason.
- A refused quality choice tells the viewer why, instead of showing an internal identifier.
- A cluster server restarted during an upgrade could fail to start with `no such table: cluster_node_maintenance` while its own copy of the database was still catching up. It now waits for that copy first.
- Channel subject matching no longer crowds other statements out of the database's compiled-statement cache
- After a server container crashes, what it was streaming no longer takes up capacity or holds up a planned restart. The next start releases direct plays, and deletes the partial files of an interrupted software encode or remux if it can prove that they are the recorded ones.
- A server that crashed and restarted during adaptive playback no longer refuses its next planned restart.
- A progressive remux started while the server is testing a second local encode now waits briefly for that test to stop instead of failing at once.
- Starting a video no longer fails when the server chosen to process it has just entered maintenance; another server is used instead.
- A server that refused or restarted during a playback start no longer blocks its next planned restart, and the start can move to another server sooner.
- On the web, playback controls appear only when the pointer is over the player, not anywhere on the page.
- Shared library titles now play with the same smaller, larger and fullscreen sizes as local titles.
- Diagnostic reports name binge plan refusals instead of calling them unlisted.
- An install, upgrade, restart or recovery no longer fails with "recovery required" when the server needs more than a minute to start on a busy machine; it waits while the server is still starting and fails only when the server stops or ten minutes pass.
- Nodes no longer re-read a whole film to hash it when another node already has.
- H.264 films with a TrueHD soundtrack now play the original TrueHD from the
  first play on players that accept it, instead of re-encoded audio until a separate
  copy had been prepared.
- More titles keep an original soundtrack, including Atmos, on devices that cannot play the lossless one, instead of having it converted.
- Plex-compatible discovery follows a server rename without a restart.
- Finding which Dolby Vision titles still need scanning takes far less database work on large libraries.
- Seek bar pictures are now made on servers that always have background work queued, and first for videos you open.
- HDR10+ generation and library thumbnails no longer use more CPU threads and memory than the server set aside for them. HDR10+ generation takes longer as a result.
- Sharing invitations from a four-node cluster show their QR code again.
- Marquee: faded text, badges, tags and buttons are readable in light and dark on the web, Apple and Android apps.
- High-bitrate films played without conversion no longer stall at segment boundaries on Android TV when the connection is only moderately faster than the film.
- A new Linux install starts again: the database's temporary files now go in the data directory, where the systemd service can write them, instead of failing with "disk I/O error" during the first start. Upgrades that stopped on this error now start too; as before, a single-node library from before 0.12.0 is set aside, not converted, so back it up first.
- Keeping binge plans in step with Curator takes far less database work for people with a long watch history.
- An abandoned shared direct play no longer keeps its place on the sharing server while a connection between that server's nodes stays open.
- Starting a seek bar picture run no longer makes every node search all waiting background work
- Android: Skip Intro no longer sits under the seek bar and playback buttons; it has its own place above the seek bar and stays there a few seconds after the controls hide.
- Matroska films with generated HDR10+ no longer fail to start on browsers that use it.
- Dolby Vision FEL titles whose enhancement-layer limit takes effect are no longer refused.
- A finished stream is kept for the next viewer even when its segments are written faster than they can be set aside.
- The cluster node list given to apps for failover lists voters only, includes the answering node, and uses each node's client address (HTTPS when the node serves it) with a host name for each.
- Films that start before their index is ready no longer stop after several minutes
- Dolby Vision FEL starts reliably on Apple and Android devices when their first frame is reported early
- The Cluster page and the support bundle answer during a quorum loss instead of waiting for the database.
- In a cluster, starting a shared title right after another shared start was refused or ended no longer fails because the server reused a connection that was being closed.
- **Up next shows an episode your binge is still downloading.** At the
  end of an episode the player names the next one in the plan and plays it
  when it arrives, instead of stopping or jumping ahead.
- **Leaving a binge, or undoing Skip this episode, keeps the episode.**
  Leaving part-way through no longer lets it be removed at once, and undoing a
  skip makes the binge wait for you again.
- An MP4 with an audio track labelled AC-3 that carries Dolby Digital Plus 7.1 is now delivered by copy remux under the correct label instead of direct play, so passthrough devices play it.
- **Copied video starts in step from 0:00.** In a browser, the
  position of a film Cinema copies without re-encoding was about 0.08 seconds out
  from the start, and copied streams could have a short gap after the first sound.
  Both are fixed.
- Diagnostic reports from the Apple and Android apps name a refused movie or Live TV start, with the server's reason code.
- Needs attention, Retry all and single retries leave out failed analysis jobs that can never run again, such as those for a retired index engine, a removed server or a replaced file.
- Needs attention says how many failure causes it is not showing and links to the lists that hold them.
- Repeated failed analysis retries no longer pile up in job history.
- Dolby Vision titles with many subtitle tracks finish their title scan instead of retrying every 30 seconds.
- High frame rate files without duration metadata no longer fail indexing when the end of the file is checked.
- Servers that upgrade at the same time no longer fail to start with a missing history sweep marker.
- A server upgraded to a build that adds cluster bookkeeping no longer fails to start.
- Tagging a title in the web app applies the tag, and creating a tag no longer leaves the dialog stuck.
- Activity lists everything being played over a share, with its title, the server it is shared with and a code for the viewer, and an administrator can stop it. Shared direct plays were missing before, and other shared streams had no name. Cache cleanup no longer deletes a copy in progress when its job id happens to end like an attempt number.
- The server starts again after a Linux reboot that gives its data disk another device number.
- Starting part-way into a Matroska film that keeps its Dolby Vision
  enhancement layer in a separate track no longer fails when the two tracks have
  different keyframes.
- Seek bar pictures of a video you open no longer wait for a long background job.
- Servers with retried analysis failures no longer fail to start after an upgrade with a dangling foreign key error.
- Live TV offers closed captions again on Linux installs that use the shipped systemd service, where the startup caption check could not write its temporary files. Embedded subtitles in MKV files are also read without scanning the whole file there, and Dolby Vision playback recognises GPU decoding.
- Direct play no longer refuses a range that arrives just as the previous one ends, which could freeze the picture while the sound carried on.
- **Copied video keeps the right position on every path.** A film
  Cinema copies without re-encoding was still about 0.08 seconds out when played
  as one progressive file, after a failed start was retried, or in a browser from
  the prepared cache. Moving sound earlier could also freeze the first picture.
- Activity now says when a queued playback preparation is waiting for playback cache space on its server.
- Indexed titles start sooner: a fresh start no longer waits for a soundtrack read that cannot finish, and a resume no longer starts producing at the previous stopping point first.
- **A binge declined within minutes no longer looks like it is
  still waiting.** The request and its invitations are cleared at the next check.
- Indexing, Dolby Vision and subtitle work now take turns on a busy disk, so none of them is shut out.
- The check that lets a title keep its original surround soundtrack no longer waits behind other background work on a busy disk.
- **Sharing in a cluster gives one answer.** Every server in a
  cluster now shows the same Tailscale account status and can create
  invitations to other Tailscale accounts; the account is linked once, on one
  server. Settings lists each server's own Tailscale device separately.
- **Ended Tailscale shares no longer retry for ever.** A share
  whose device was removed from Tailscale is finished, and a record Cinema
  cannot finish is listed in Settings to discard.
- A film whose own Dolby Atmos E-AC-3 track matches its main soundtrack is no longer converted because of a few nearly silent seconds that differ.
- Direct play is no longer refused when the server is slow to stop background work or stalls briefly while opening the file.
- Retrying a failed copy index coordinator now frees it so the index is rebuilt the next time the title is played, instead of leaving it in Needs attention forever.
- Failed copy index coordinators whose title already has a working copy index no longer appear in Needs attention.
- Copy index retries wait longer after each failure, so a short outage no longer uses up every attempt.
- Files the indexer or probe cannot handle are recorded as settled instead of sitting in Needs attention with a Retry that cannot work.
- Index passes that could not run because of the server, not the file, are retried instead of being recorded as unsupported.
- Artwork jobs wait for the server that holds the artwork instead of failing while it restarts.
- Jobs that must run on a server that is not serving are shown once per server as waiting for it.
- Dolby Vision title scans that are making normal progress are no longer listed in Activity as turned down.
- A viewer's quality measurement that cannot run on a server is no longer retried every second.
- **Apple TV beta builds upload again.** App Store Connect refused them because the Top Shelf extension did not declare its 64-bit requirement.
- Android: after a title falls back to a compatible stream because the device refused the original, changing quality no longer fails a second time, and Original is no longer offered for that title.
- Show Transcode as delivery information instead of a warning in the playback badge and Playback info on iPhone, iPad, Apple TV and the web.
- Android reads a saved QR code of a four-node sharing invitation, and the web page draws that code evenly on ordinary monitors.
- Android: seeking back after a title has finished plays from there instead of stopping with "this media session is no longer active".
- Playback info on Android no longer shows "Surface: None" during healthy playback, and lists past player overlays in plain words.
- Playback info gives a readable reason when a Dolby Vision title's enhancement layer could not be used, without an internal error tag.
- The iPhone and Apple TV apps repaint fully when you pick another theme; Marquee shows your latest title in Continue Watching on iPhone, and links a season or episode to its show on Apple TV.
- On the web, a quality change interrupted by a pause or seek no longer blocks later automatic quality changes.
- On Android phones, asking for a new device sign-in code no longer opens the keyboard over it.
- Android TV: once a device is known not to start a kind of sound tunnelled, the app no longer briefly opens that output before playing without it.
- Films that keep their Dolby Vision enhancement layer in a separate track no longer fail their first start with an error once they have been indexed.
- Android TV: after a sound format could not start in tunnelled playback, switching to another track and back no longer briefly opens the output that failed.
- Playback info for Live TV now names the video profile the server encodes when it sets one.
- A backup copy of `deploy/.env` no longer stops a host from sharing its image, and host settings no longer enter the Docker build context.
- Retrying failed analysis requests no longer makes every node read all failed requests for each one
- Android: after a quality change that switches streams without a pause, the app now tells the server at once, so the old stream's encoder is released and playback reports for the new one are no longer refused for ten seconds.
- Shared-library playback no longer drops a healthy session when the server that owns the film is slow to answer.
- In a cluster, a finished DVR recording waiting to join the library is now requested once a minute, not once a minute by every node.
- Apple: AI captions chosen while a title is still opening now turn on once it starts, instead of being dropped.
- Live TV in the browser no longer stops when the server briefly loses its cluster quorum.
- Apple apps reopen a film where you were when a server restart ends its session, instead of stopping at the beginning.
- Apple devices can switch to the full enhancement layer (FEL) picture once the server has it ready. The server used to refuse the switch for players that take separate audio.
- After a quality change that switches streams without a pause, the server no longer ignores pausing, another quality change or the end of playback for the next ten seconds.
- Android: HDR video played upright or half folded is no longer held to standard brightness on phones that boost HDR only above a share of the screen (seen on the Razr Ultra, with Natural colours)
- Dolby Vision Profile 5 files that store their video setup data only in the file header now play over HLS instead of failing with an error.
- Linux servers get the GPU speech engine for AI subtitles; the shipped
  image had only the CPU engines.
- Retrying a failed index request works after an engine update, and one that no server can run any more is settled instead of listed forever.
- Artwork copies no longer fail over and over when the server on record has lost the file.
- Activity shows failures that are being retried as in progress, and leaves out files whose video ends before its declared length.
- Failed translation and speech model installs say what went wrong, retry when the cause can pass, and leave Needs attention once a later install succeeds.
- One ended share that Tailscale won't remove no longer stops Cinema from removing the others.
- Settings → Sharing shows Tailscale's own answer when removing an ended share fails, in its own row instead of as a problem with invitations.
- The item window's Picture row no longer promises Full FEL for a film whose stored check refused it; it says the film stays on the Dolby Vision 8.1 conversion, and why.
- Shared playback left by a restarted cluster server is released, and shared connections register, when that server's heartbeat lands at the same moment.
- Writes sent through a follower no longer fail when the cluster leader hands off during a planned restart.
- Apple TV: an HDR title opened just after the TV wakes now switches to HDR once the TV reports it, instead of staying in SDR.
- HEVC films whose index could never be built are measured again and can start from the index.
- Seeking, or resuming after a pause, in a film with copied TrueHD audio no longer stops playback on discs with open GOPs.
- A title that can play a matching soundtrack untouched no longer converts the selected one just because its soundtracks are delivered separately from the picture.
- Index builds get their turn on a busy disk even when older builds that can no longer be made are queued ahead of them.
- Playback served by another cluster node no longer fails when that node loses quorum for a moment.
- A host reboot while the server was planning a playback or an encode no longer makes it refuse all new media work after it starts again.
- On Android and Google TV, Back from Search, Settings, Live TV and the other tabs goes to Home instead of closing the app.
- On Android and Google TV, after several episodes play one after another, Back returns to the current episode's page once.
- On Android and Google TV, the resolution badge no longer hides the year or episode number under small posters, and 4K is called 4K everywhere.
- On Google TV, coming back from a title puts the remote on the poster you opened, and moving back to a row on Home returns to the poster you left.
- On Google TV, Right at the end of a row of posters stays on the last one instead of jumping to another section.
- On Google TV, clearing a search returns you to the search field instead of the tabs.
- In Live TV on a television, Back from Recordings returns to the channel list or guide, the guide opens with focus on a programme, and Favorites keeps focus.
- On Android, Home shows new progress and additions when you come back to it.
- On a phone, the TV guide's channel picker and Grid button no longer overlap the first programme; on a tablet its preview no longer says "FOCUSED"; the Channels page says "1 scheduled channel" when there is only one.
- On iPhone and iPad, a list of choices is never wider than the screen.
- On Apple TV in Marquee, a Home row is re-entered on the card you left, a focused tab is evenly white, Menu on a tab's first page reaches the top bar on screen, and an empty Home no longer leaves nothing in focus.
- On Apple TV, Live TV remembers On now and Guide as the view to open, also when chosen from a paired remote, and Playback info no longer pushes the player's controls off screen.
- On Apple TV with tvOS 17, Back on a tab's first page reaches the top bar in Marquee, and Marquee uses its own text sizes and focus on every page.
- Index builds queued before an update that changed how they are made are replaced instead of waiting forever.

### Security
- The Android app sends its sign-in token only to an address that has identified itself as the saved server.
- The Apple apps send the sign-in token only to an address that has identified itself as the saved server, and never recover an HTTPS server over HTTP.
- A client can no longer choose the address the server records for it by sending its own `X-Forwarded-For` line ahead of the one a trusted proxy adds.

## [0.12.0] — 2026-12-20
<!-- changelog-through: e6f089eccf6244721373df1174b1841daffd4c12 -->

### Added
- Settings › Cluster shows every cluster feature per node (state, counts, recent refusals) and a banner when an enabled feature refuses every request.
- Cluster › Features now shows receiver forwarding, shared subtitles, local catalogue reads, the clock guard and Live TV ownership per node, instead of "not applicable".
- Activity's Watching rows show each stream's cluster path: the viewer's node, how the work was placed (local, remote placement, takeover) and the node doing it, with the nodes asked before it when known
- Item details report every Dolby Vision extension level a title carries, including the ones Cinema cannot read yet (`dv_levels.unknown`).
- Maintenance shows when each scheduled job last ran and what it did, with Run now for the three timed jobs.
- Settings → Integrations → Access tokens lists, generates and manages every credential that can call the Cinema API: personal access tokens, API keys, app connections, node join tokens and every account's sign-ins.
- Personal access tokens: named sign-in tokens with an end date for scripts and development sessions, made in Settings with your password instead of a curl login.
- API keys can be renamed, re-scoped, disabled, given an end date and given a new secret.
- Marquee, a new layout and theme selectable in Appearance on the web, Android and Apple clients, beside the existing ones: sidebar, rail, bottom bar and TV top tabs; a calmer item page with quality pills and one audio/subtitle line; quality pills and the Direct Play / Direct Stream / Transcode badge in the player title bar. Choosing another layout or theme restores it exactly.
- The playback info panel shows the audio the server delivers (copy or encode, codec, channels) and why, and the device's audio output where the platform reports it.
- Automatically select prepared Atmos speaker audio in Cinema on supported ROG laptops.
- Play prepared Atmos speaker audio for Dolby Vision HLS titles in Cinema on supported ROG laptops.
- Activity shows when a shared stream was forwarded from another node.
- Activity → Starts shows the engine that served each start, its media kind, whether it was a cold start or a resume, and why a rolling start was not served from the index.
- Activity → Starts shows how long the server took to have a first playlist on each rolling start, the startup window it filled and the published output rate
- Playback status responses (HLS VOD status, progressive remux status, Live TV session status, and direct-play decisions) carry an optional `sent_stream` describing what the server sends for that session, each value marked planned or sampled.
- Rolling HLS sessions now carry `sent_stream` on `GET /hls/{session}/status`, as VOD sessions do, describing the planned codec, frame size, dynamic range and soundtrack.
- Live AI subtitles start within seconds on large files; the full source hash finishes in the background and then stores the track.
- Cinema for Android uses a foldable's hinge: a tabletop player and Live TV with the picture above the fold, a companion panel of episodes beside the controls when opened flat, series pages split at the fold, and two-page PDF reading.
- Android clamshell foldables have their own layouts: half folded, the title sits above the hinge with controls and episodes below; the cover screen keeps the picture clear of a short set of controls; Live TV follows the hinge too.
- Match downloaded subtitles to saved dialogue in web playback, adjust timing and restore the original.
- Cinema Setup guides Linux viewers through speaker and picture checks with a private, optional results export.
- Android: on a half-folded phone the lower half can be a touchpad for moving through the film, and the controls go dark while you watch
- Android: a clamshell's cover screen shows the TV remote in one view
- Android: stand a folding phone like a tent for a bedside clock view; a sleep timer is in the player's settings on every phone
- Android: Listen keeps the sound with the picture off, and closing a folding phone can do the same if you choose it
- Android: the show page splits at the hinge when half folded
- `make uninstall` removes a native macOS install (launchd job, app and runtime) and keeps the library, config and log.
- Activity › Disks shows each library disk's background reads, reader limit and how it is answering; Work shows HDR10+ generation progress and disks it is waiting on.
- `GET /api/v1/system/io` reports disk use for Curator and Runner.
- In a Docker Cinema cluster, nodes without the saved Tailscale API key now join Cinema's own Tailscale node through the node that holds it, keep their key from expiring, and have their device deleted when they leave the cluster; the API key never leaves the holder.

### Changed
- Compatible browser, Apple, Android and Linux clients request split HLS by default and retain muxed fallback.
- Settings → System shows one Resources card (admission verdict, limits, capacity and reservations) in place of three, Storage as one line, and HTTPS as a single switch while it is off.
- Settings › Maintenance is a plain list, one row per setting, that saves as you change it.
- Activity is rebuilt as Now, Work, Starts and Nodes: rows open in place and stay open through refreshes, every stream, job, group and node can be controlled from the page on whichever node runs it, and the processing rate is replaced by per-group pace and churn.
- The Library channels page lists channels as clean rows (owner tools under More) and the guide as time, title, then channel and length, with the programme on now marked.
- Apple clients report their audio route as decode evidence and replace the session when the audio output changes, keeping position and tracks.
- Blu-ray TrueHD tracks play their built-in AC-3 copy, untouched, on clients that cannot take TrueHD, instead of being re-encoded.
- Android, web and Linux players tell the server what their current audio output can play and switch the stream when the output changes (for example a soundbar connected over HDMI).
- The shared index cache is always on and its Settings switch is gone; Activity's Run, Drain and Pause are the only analysis controls. An install that had the switch off, or never set it and has a library, starts with analysis paused: press Run in Activity → Work → Analysis.
- `make docker-up` can build each commit once for several hosts: set `PLURX_IMAGE_REPOSITORY` to an image repository in any registry the hosts can reach, and the other hosts pull the first host's build instead of compiling it (deploy/README.md, "Build once, deploy to several hosts").
- **Analysis history is trimmed as requests finish.** Old analysis history is now removed as requests finish, instead of by an hourly cluster-wide prune that briefly slowed every node.
- Activity names why each Dolby Vision title scan yielded.
- Session maintenance, activation, and TMDB corrections use indexed Store lookups to reduce database work.
- Analysis and Activity summaries use indexed lookups to reduce database work while polling.
- Season and show pruning uses indexed child lookups during library reconciliation.
- Home library previews use indexed per-library lookups and retain exact item totals.
- Cluster nodes spend less time preparing background-job writes to the replicated store.
- The server builds as smaller Rust crates. Module-specific PLURX_LOG filters may need new targets. With M7 evaluation enabled, maintenance may revisit previously unsupported titles after the source identity changes.
- HLS audio renditions are named by language, title and the sent codec and channel layout (for example "English · E-AC-3 5.1") instead of the bare track title or language code.
- Playback info on iPhone, iPad and Apple TV is rebuilt as an Overview with Picture, Audio, Playback health, Live TV and Diagnostics pages, comparing the source with what the server sends
- Web Playback info is now a set of pages: Overview with the playback method and what changed, then Picture, Audio and subtitles, Playback health, Live TV and Diagnostics. It docks beside a wide player and can be pinned as a one-line strip.
- In the Marquee layout, the playback-method badge opens Playback info.
- Android playback info is rebuilt as an Overview with topic pages: a bottom sheet on phones, a trailing panel on Google TV, and an opaque stats strip. It shows what the server sends beside the source and draws only rows that have a value.
- Beside the docked Playback info panel, the arrow keys seek and Tab can leave the panel. Escape still closes the panel first.
- Update Cinema’s media runtime to Jellyfin FFmpeg 8.1.3-2, including fixes for hardware frame mapping and caption encoding. Prevent abrupt SDR brightness jumps from invalid Dolby Vision scene peaks in VideoToolbox.
- Account for enforced native resource ceilings when starting supported local rolling-copy playback on Linux.
- Seek DVR recording pages by airing time and recording ID.
- Compute watched show progress once when choosing the next episode.
- Bound the work done by channel-subject retention pruning.
- When a title carries the same soundtrack in two formats (for example TrueHD Atmos and Dolby Digital Plus Atmos), Cinema measures that they match and sends the one your device plays untouched instead of re-encoding the other.
- Apple generated captions use available letterbox space, and PGS overlays have color, size and position controls.
- Chapter thumbnails now share the server's CPU budget with playback and background work: while the server is fully busy, or a viewer is waiting to start, thumbnails are briefly unavailable and the page retries instead of slowing playback.
- Android: a downloaded video pauses when you leave the app, like any other video
- Background job admission and retry use indexed lookups for deduplication, cache repair, and artifact keys.
- Extracting embedded subtitles now shares the server's CPU budget with playback and background work. When the server is fully busy, a subtitle track briefly answers "still loading" and the player or download retries, instead of slowing everyone's playback.
- **Docker sharing needs nothing on the host.** Cinema in Docker now joins Tailscale as its own device, signed in from the saved Tailscale API key (or a sign-in link), instead of a root helper installed on the Docker host. Hosts where the earlier helper was installed remove it once with `python3 scripts/uninstall-sharing-host`.
- Playback info on any tone-mapped SDR Dolby Vision play whose processed SDR was declined now names the reason (for example the display-target setting being off, burned-in subtitles, or a client without HLS hvc1).
- QSV nodes tone-map HDR10 with a zero-copy VA-API libplacebo (BT.2390) graph, prescaled on the VA-API block; about 3.7× the CPU chain on an N100-class node.
- A refused local direct-play read now logs which resource dimension refused it and whether that dimension's limit was unknown, matching the admission-refusal metric.
- Source installs and `make docker-up` build the SQLite-only server unless the installation is configured for a cluster; set `PLURXD_VARIANT=cluster` (or `--variant cluster`) to choose the cluster build. Release packages are unchanged.

### Removed
- The Source launch verification card is no longer on Settings → System; its API endpoint and metric remain.
- The separate Analysis page and the Jobs tab are removed; their addresses open Activity › Work.
- The Settings → Analysis index-cache switch and the discovery cadence's "Never" setting; the cadence's minimum is 15 minutes.
- Android playback info no longer shows "Not reported" or "Unavailable" rows; what a session does not report is listed under Diagnostics › Data availability.
- `scripts/install-sharing-host`, the Docker sharing bridge recipe and `plurxd sharing host-capabilities`.

### Fixed
- The macOS menu-bar app no longer brings the upgrade window back to the front on every status check while an upgrade is offered.
- Shorten Apple TV Resume from movie Detail and Theater Home while preserving the saved position and selected tracks.
- **Cinema on Linux restores Dolby Vision Profile 7 FEL playback with the Cinema Jellyfin runtime.**
- Google Play no longer reports Cinema as incompatible with Google TV devices.
- Cinema keeps original TrueHD and DTS-family audio in eligible single-soundtrack muxed HLS remux sessions.
- Reduce startup stack use when the managed subtitle worker reads model receipts on replicated storage.
- Restore direct play on uncapped Linux servers and rolling HLS copy for HEVC titles with missing scan metadata.
- Prepare playable FEL runway before offering the Android handoff and accept verified Profile 8.1 FEL upgrades within the current Apple Auto quality selection.
- Preserve the selected E-AC-3 soundtrack during supported native Dolby Vision FEL playback.
- Apply prepared Dolby Vision full enhancement layers more reliably on Android.
- Keep the web enhancement indicator visible until playback uses or declines the enhancement, with the decline reason available in the player.
- A server with no container memory limit now uses its physical RAM as its memory ceiling, and direct play no longer blocks a software transcode started right after it, so direct play, software VOD and adaptive transcodes are no longer refused.
- Keep a verified native Dolby Vision split Resume across a supported HEVC open-GOP opening.
- Applying a manual TMDB match in Cinema now saves the selection on replicated servers.
- Cinema keeps known-peak HDR10 playback unchanged and reports HDR10+ generated by a remote playback worker.
- Android keeps the film playhead aligned when a rolling HLS playlist advances.
- Android Retry keeps the saved Resume position when startup fails before playback presents.
- Keep the soundtrack playing continuously when Android split HLS switches to enhanced HDR10 FEL video.
- The Remote media placement row no longer reads healthy while nodes cannot admit work: Worker resources and Peer placement activity name each node, and the chip reads "Not working on N of M nodes".
- A shared Source session whose file is replaced mid-playback now ends the first time the change is noticed, instead of failing Status while its owner stays live.
- The Cluster health tile counts refusing features from the feature each warning names.
- The Cluster features table names each node by its hostname instead of its node id.
- Apply compatible Dolby Vision FEL enhancements during split playback in Safari.
- Direct play no longer occasionally fails with "direct source unavailable" on a busy server.
- Safari chooses its playback path from the prepared stream’s format.
- Apple clients can advertise supported HEVC HLS delivery.
- Compatible Linux sessions can upgrade their HDR10 picture while keeping audio continuous.
- Live TV no longer refuses ATSC 3.0 channels whose main audio is AC-4 7.1.4 (or another three-part or named layout) with "the broadcast changed format"; a real format change now names what changed.
- Keep Dolby Vision FEL video ready during split playback in Safari.
- **Dolby Vision with newer metadata no longer fails conversion.** An RPU carrying CM4+ or unknown extension levels (L15, L18, an extended L11, …) is kept, block for block, through direct play, remux, HLS, seeking, the Profile 8.1 conversion and the F+ refit, instead of being refused.
- **On-disk Dolby Vision conversion keeps newer metadata.** The bundled dovi_tool and the DV helpers' libdovi are built with Cinema's patched RPU parser, so they no longer refuse a title with CM4+ extension levels.
- Dolby Vision FEL qualification is remembered across restarts, deploys, nodes with the same GPU and driver, and clients with lower bitrates, instead of being measured again on almost every play. Existing results from an unchanged node configuration are carried over.
- Preserve HEVC frame timestamps in Live TV HLS to avoid skips on affected channels.
- Activity shows the current stage and elapsed time of a running Dolby Vision title scan.
- Live TV guide shows a channel's surround sound consistently (for example `AC3 5.1`, not `AC3 6 ch`), and source format badges no longer wrap or stretch in Safari.
- **Shared playback on iPhone, iPad, Apple TV and Android explains a refusal.** A shared title the sharing host declines now shows the server's reason, in the same words as the web, instead of "Server returned 503". A shared start the host is still preparing is retried as on the web and now gives up within about a minute, where it could wait up to five minutes before.
- A prepared quality or track change whose commit acknowledgement lost its response is resent instead of expiring.
- Prepared handoffs in the web player work at playback speeds other than 1×, instead of failing and reopening.
- Dolby Vision FEL qualification during playback is no longer cancelled whenever any stream starts, and a title asks the same qualification question whether or not a native split is in use, so a stored result is reused on the next play.
- Linux Cinema keeps E-AC-3 audio synchronized through enhanced HDR10 picture switches.
- Keep Dolby Vision FEL playing in Safari when the ordinary split HLS producer is time-held before the next video segment.
- Playing the same title again no longer queues another complete-output preparation for the same output, and titles larger than the retained-output budget no longer queue a copy preparation that can never run.
- Keep Dolby Vision FEL active in Safari when a rolling render needs longer than a blocking segment request.
- Prioritizing a Dolby Vision title that is already running no longer reports "could not be prioritized".
- A Dolby Vision FEL enhancement is no longer abandoned for the whole play when the cluster database answers slowly; the upgrade retries on the next playback exchange.
- Activity: node capacity and route bars no longer use the red accent colour, and Review controls are buttons.
- Activity: a job that reports no bytes, such as a Dolby Vision title scan, no longer shows empty Read and Speed columns.
- Activity: an idle standalone server says when it next looks for new files to analyze.
- Activity: streams run on another cluster node and relayed Live TV sessions name the viewer's device.
- Activity: the Work and Starts lists no longer rebuild under your pointer or lose your focus when new rows arrive, when the "new" marker clears, or when you clear a selection.
- Upgrades on macOS and Linux no longer fail with "launch/installation lock is held" when a media helper outlives the stopped server; if the lock is still held, the installer now names the process holding it.
- Plurx Web recognizes Firefox video HDR support when choosing how to play a title.
- Library channels play in a player at the top of the channels page; Smaller shrinks it instead of stopping playback.
- Keep audio and video split when native Safari resumes from a verified Dolby Vision open-GOP boundary.
- Tuning in to a Library channel no longer fails with "request_id was already used for a different session intent" when the server takes a moment to start the stream.
- Clustered servers no longer stall and briefly refuse requests (self-fencing) while background jobs renew
  their leases or finish on a busy node.
- Preserve Dolby Vision preroll timing so native Safari can resume with separate video and audio at a verified open-GOP boundary.
- Queued copy preparations for titles larger than the cache budget are cancelled instead of sitting unclaimed until they expire.
- Safari can try split Dolby Vision Resume before FEL quality measurement finishes.
- Copy preparations for titles larger than half the cache budget no longer wait until nothing else is cached; each reserves only the space it writes.
- Dolby Vision FEL titles measured under an old build are now re-qualified automatically even while the title-scan backlog drains, and their obsolete verdicts are cleared.
- Switching to a prepared quality or soundtrack no longer reopens the player or stalls when the successor fails its checks; playback declines it at once and stays on the current stream.
- Adaptive playback planning, ordinary VOD generation and DVR capture stay within bounded memory and no longer race native trials.
- Cluster nodes apply replicated writes faster, so a busy node no longer briefly stops serving playback while prediction sync, file rescans or analysis claims apply.
- MacOS server: stopping the server now ends every media process it started (including ones in their own process group), a server that was killed has its leftovers ended at the next start, and an update refuses, naming them, while any process still runs from the installed runtime.
- Updated players are no longer refused by the server's stored audio-claim checks, and playback info reports the original soundtrack during a direct play.
- A Dolby Vision FEL qualification window that stops short now logs why (each process's exit, the renderer log and FFmpeg's errors).
- Finishing or cancelling analysis requests no longer slows down as request history grows, and pruning expired Dolby Vision refit curves no longer scans every stored scene.
- Use the shared video-only HDR10 enhancement switch in compatible Chrome sessions
- The FFmpeg executable a node keeps using is no longer re-hashed after other tools fill the capture cache.
- AI subtitles from the audio no longer stay queued while the same title is playing.
- Dolby Vision Profile 7 titles with a minimal enhancement layer (MEL) are no longer sent for FEL quality measurement, which failed every time and kept their title scans from finishing.
- Keep the windowed web player on the native Dolby Vision rendering path when supported.
- Tuning in to a Library channel starts playback instead of failing with "the channel session purpose could not be recorded".
- An AI subtitle request that failed can be tried again a minute later instead of failing with "could not start" forever.
- A Dolby Vision Profile 7 title whose metadata the FEL renderer cannot reconstruct is now recorded as refused with the renderer's reason, instead of being re-measured every few minutes and keeping its title scan from finishing.
- Starting playback that needs a live copy no longer fails with an internal server error while the server is busy encoding another title; the player is asked to retry instead.
- Starting playback no longer waits for the server to finish checksumming an unrelated media tool.
- Cinema on Linux recognizes HDMI passthrough formats advertised with PipeWire carrier-rate ranges.
- Dolby Vision FEL titles whose layers do not pair are recorded and reported as pairing refusals instead of generic failures.
- A Dolby Vision FEL title whose layers do not pair keeps its enhancement layer when queued for disk conversion.
- Dolby Vision Profile 7 MEL titles no longer decode the minimal enhancement layer for processed HDR10 and SDR playback.
- UHD remuxes with short open GOPs no longer fail to start while their fast-start index is being built.
- Preserve qualified source audio when muxed HLS converts Dolby Vision video, including a split-capable client's muxed retry.
- Dolby Vision Profile 8 titles whose metadata sets reserved mapping bits receive the HDR10-E enhancement instead of being declined, and a declined enhancement names the renderer's actual reason.
- Background subtitle backfill no longer floods the job queue: it stops adding work once 32 background requests are waiting.
- Large fragment-index passes are budgeted at the read rate the node actually measured, so they no longer time out partway and restart from the beginning.
- A Dolby Vision title scan pauses while a viewer needs the CPU and resumes where it left off, instead of being killed and re-reading the whole file; it also waits for a pending index pass of the same file rather than reading it twice.
- Activity: every kind of work can be drained or paused, failure causes and Retry all cover every kept failure and show which failures are already being retried, and the facts and controls the redesign dropped are back.
- A playback whose stream failed to start no longer leaves the player retrying "retry shortly" for minutes; the session ends and the player stops so it can be reopened.
- **Live TV fills the screen on Android.** Full-screen Live TV
  now hides the layout's tab bar and the phone's system bars, and picture-in-picture
  no longer shows the tab bar.
- **The Android Live TV guide draws programmes as tiles.** Each
  programme sits on its own tile; what is airing is lighter and the watched channel is marked.
- **Android tabs work from Settings.** After switching to Meridian or Marquee in Settings, Home and the Settings tab now navigate; pressing the tab you are on returns to its first page, and pressing Live TV while watching no longer restarts it.
- **Android Movies and Shows controls fit on one row.** Sort, filter,
  files and view are chips beside the title in one bar above the posters; on TV
  the first poster is selected on arrival.
- **Android TV posters fit the screen.** Library, Home and Search posters on Google TV are now about a quarter of their former size: at Small, a poster and its title take a quarter of the screen height instead of half, so the grid shows several rows. Phone and tablet sizes are unchanged.
- **Live TV controls come back on Android TV.** After the full-screen controls hide, any remote press brings them back again.
- **Stop and Leave are easy to find in Android Live TV.** On tablets, Leave and Stop lead the Live TV toolbar, and full-screen controls show Stop beside Pause, instead of hiding both at the bottom of More.
- Android TV shows the watched mark and full resolution side by side on small posters.
- IPhone: showing the playback controls in portrait no longer widens the player past the screen and cuts off the close button, title and quality pills; the pills and option buttons wrap onto a second line instead.
- System recognizes validated Vulkan HDR tone mapping on AMD devices while retaining native VA-API diagnostics.
- Automatic quality no longer refuses a 4K title on a device whose decoder stops at 1080p while the lower rungs are still warming up; it starts on the highest rung the device can decode.
- Android devices report the decoder width for every H.264 profile, so wide (scope) encodes above the decoder's width are no longer offered, and a rendition the decoder refuses falls back to a compatible quality instead of failing.
- The tone-mapping indicator now shows for HDR titles tone-mapped to SDR on VA-API, QSV, libplacebo and tonemapx, not only on CPU, CUDA, OpenCL and Metal.
- An older page of Activity → Starts no longer shows its starts as unobserved once the node holds more than 2,000 newer reports.
- Managed FFmpeg builds retain Dolby Vision 2 configuration flags when Cinema copies video into MP4 and HLS.
- Prevent high-bitrate rolling streams from ending during startup when a segment exceeds the writer limit or remote Dolby Vision status needs additional memory.
- Dolby Vision FEL titles left without a verdict for a node's encoder are now measured by that node again, instead of their re-qualification lapsing behind the title-scan backlog and other background reads.
- Linux Cinema now reports Dolby Digital Plus passthrough when the output advertises the 192 kHz carrier used by mpv.
- Keep Dolby Vision FEL active through the end of supported Safari playback when the final enhancement segments are ready in time.
- Stop retrying whole-title Dolby Vision refits when a base picture clearly lacks its enhancement picture.
- Apple and Linux show the tone-mapping indicator during HDR-to-SDR playback when the server reports mapping without peak metadata.
- Cinema can deliver the original TrueHD track or surround audio to a Linux player on laptop speakers.
- High-bitrate Dolby Vision HLS retains compatible audio on multi-track movies and avoids oversized segment failures.
- Allow Dolby Vision FEL to apply when resuming or restarting a title after closing the Safari player.
- Keep a finished Safari HLS title at its end when late playlist errors arrive.
- Android playback preserves measured limits for constrained AVC decoder profiles and selects an encoding that fits them.
- Keep the Library channel player open when a new tune replaces one that is still finishing.
- Linux Player keeps compatible encoded audio when unrelated PipeWire stream metadata changes and follows output changes promptly.
- Web playback info now shows the video profile, request idle, playlist shape and the encode speed of ordinary transcodes, and no longer shows an empty Live TV interruption row.
- **Apple playback info shows only real readings.** Sent frame and format are no longer filled with placeholders of their own, interruptions report a total, Details lists the Dolby Vision and HDR10+ rows, transcodes show encode speed, and Live TV omits aspect and interruption rows it cannot measure.
- **Android playback info shows what was measured.** Phones and Google TV now report the player's display size, show Dolby Vision and HDR10+ rows in Details and the server's encode speed for transcodes, and no longer draw placeholder shape rows, an invented decode share of buffering interruptions, or a Live TV interruption row that nothing measured.
- Playback info on Apple devices no longer shows "Unavailable" or "Not reported" rows for readings the player does not have
- Playback info on Apple devices says the Live TV live edge is the distance to the newest media, not the broadcast delay
- Playback info on Apple devices keeps the server's last readings with their age when a status request fails, and says the request failed
- Web Playback info and the Live TV panel no longer show "Unavailable" or "Not reported" rows. Readings a session cannot supply are listed once under Data availability.
- Playback info shows when server work finishes or fails while the film keeps playing. The web stats strip fits smaller screens and playback details are easier to read in light themes.
- Playback info on Apple devices draws a single Source column, with no empty Planned column, until the server describes what it sends
- Playback info on Apple devices no longer marks a copied Dolby Vision picture as changed, or claims original quality for a re-encode
- Playback info on Apple devices names the selected soundtrack and shows the server's delivered audio only for the track being played
- Playback info on Apple devices no longer reads "Starting" for the rest of a session after a seek or a recovery, and never shows the source soundtrack as what is sent
- Live TV playback info on Apple devices uses the server job words, waits for the first status before saying anything about reception, and does not call a stream Direct Stream before the server has planned it
- Android playback info no longer reads "Starting" after a seek, and keeps "Started in" on Health.
- Android playback info shows the audio the player receives, not the source track, when the server does not describe what it sends; a change line compares only like with like.
- On Google TV, playback info always keeps a row or group focused, and focus stays where you put it when readings change; Left, Right and paging work with the remote; an Overview taller than the panel pages instead of running off it.
- With TalkBack on Google TV, every page of playback info is reachable through the Next and Previous page and topic actions.
- Live TV playback info no longer covers the bottom of the picture on phones or the captions on Google TV, and its server readings show their age.
- On Google TV, returning to a paged playback info Overview shows the row's page at once instead of flashing the first page.
- Playback info no longer shows the sent stream as not reported from the previous session's failed status poll.
- Web Playback info no longer stays at "Starting" after a seek before the first frame, no longer shows the previous stream's server numbers after a seek or audio change, and keeps calling a transcode that finishes during playback a transcode.
- The Live TV Playback info panel now follows the picture into and out of fullscreen. Below the docking width, the side sheet no longer covers the buffering indicator or a playback problem notice.
- Web Playback info no longer shows the original audio track as the audio being sent when the server copies a companion track. Before the server describes the session, the audio line now shows the start response's audio for the playing track, or the audio the player loaded.
- Playback info on Android and Apple no longer treats a video still being converted as a finished, cached conversion.
- Live TV playback info on the web no longer shows an encoder for a copied channel or while the encoder is still starting.
- Playback info on Apple no longer shows a playback address as the file name.
- Live TV playback info on Apple shows the server as Running again while a channel is playing.
- Live TV playback info on Android shows a channel whose plan is not yet confirmed as Running with a note, and draws no server state for a phase it does not know.
- Switching quality during a Dolby Atmos playback no longer silently drops Atmos; the player reopens the stream so the sound stays Atmos.
- A Curator upgrade or additional copy of a movie now joins the existing movie as another version instead of creating a duplicate.
- On Linux, native FFprobe probes are no longer killed mid-probe when the worker thread that started them goes idle.
- Choosing a Dolby Atmos (E-AC-3) audio track no longer makes playback fail on players that use separate audio streams; the Atmos track now plays untouched and is announced as Atmos to the player.
- A cluster node whose server crashed during a media probe no longer refuses to start forever once the crashed container's processes are provably gone.
- Show Android playback transcoding as delivery information and wrap its explanation on narrow screens.
- Build the bundled SQLite without process-wide memory statistics, removing a global lock taken on every SQLite allocation.
- The macOS menu-bar icon returns after restart. The first launch after upgrading may re-enable the tray at login, even if you previously turned it off. Turning off Show tray app at login after upgrading keeps it off.
- AI subtitles requested from an item page without playing now start at the next encoder turn instead of waiting indefinitely behind background pre-transcoding.
- Cinema now accounts for fractional audio delays when matching a compatible soundtrack to the selected one.
- AI subtitles can decode full DTS surround windows without dropping the timing records they need.
- Preserve FEL qualification for titles with malformed enhancement-layer metadata.
- Standalone installs use native SQLite and local serving authority without linking the Raft storage SDK.
- Managed desktop upgrades can drain a running standalone SQLite daemon and write a clean shutdown receipt.
- Native SQLite refuses to rebuild the Source layout when a session dependency trigger has an unrecognized definition.
- Switching Library channels quickly keeps the latest channel playing.
- Folding or unfolding an Android foldable no longer restarts playback.
- Autoplay of the next episode no longer crashes the Android app.
- AI speech subtitles can process audio whose container rounds otherwise continuous source timestamps.
- Match audio profiles to the active output and preserve verified source soundtracks beside encoded video on supported split playback paths.
- Retry queued soundtrack measurements between new discoveries so a busy source need not wait for a full library scan.
- Respect receiver limits when selecting audio and preserve a verified same-program soundtrack alongside encoded video.
- On Android foldables, the half-folded player no longer draws the resolution and audio chips over the release date.
- Keep AI subtitle choices available after job expiry, show audio progress and recover from repetitive caption decoding and supported language probe timeouts.
- Prefer verified Dolby Digital Plus Atmos tracks on compatible outputs and renegotiate audio on Android, Apple devices and the web when the output changes during direct or progressive playback.
- Preserve short audio tails in indexed muxed playback and skip obsolete measurement keys during retries.
- Keep encoded video seeks reproducible after subtitle cache eviction, check TrueHD timing and follow output changes on Android and Linux.
- Label browser audio capacity and keep unavailable measurements unknown. Check the source profile and rate before switching prepared playback.
- Show the active Android AudioTrack configuration and avoid displaying a released player's output.
- Apple, Linux and web players distinguish codec channel limits from output capacity when negotiating audio.
- Shared copies resume from their verified landing, keep captions aligned, and report the exact Source refusal when a start fails.
- Shared playback discovery stays compatible during rolling upgrades, and optional diagnostics preserve the Start budget.
- Shared Start keeps its compatible response shape, and the qualifier exercises generated HDR10+ samples like live playback.
- Interrupted AI subtitle audio work can resume, and Apple captions remain available through seeks.
- Newly saved subtitles stay available when another viewer has already started the same video.
- The macOS installer now finishes an interrupted upgrade transaction itself instead of stopping with a `busy` error and a manual recovery command.
- The Google TV subtitle button now opens the full local menu, including available AI subtitle translation and generation.
- Linux playback can replace a stalled rolling seek and offers Retry when a stream ends prematurely.
- Chapter previews refresh after same-size file replacements and resume loading when the chapter strip reopens.
- Linux Cinema remembers playback choices for each viewer, edition and output, and can restore automatic settings.
- Linux player keeps audio passthrough on PipeWire instead of silently switching to PulseAudio when the output link is late.
- The Live TV guide now refreshes from a guide source that answers quickly; it used to fail with "guide refresh authority expired" and stay empty, and a failing source now reports its own error.
- **Playback info no longer freezes iPhones.** Opening Playback info during playback in portrait locked up the player, and closing it crashed the app. The sheet now opens normally and keeps compact playback controls above it.
- **The recording pill fits the header in every look.** Theater, Meridian, Marquee and Terminal printed a sentence long enough to overflow.
- **Activity on a single server no longer labels rows with a node id.** Rows and "Needs attention" text showed a raw UUID where there is only one machine.
- Background audio matching now gets turns alongside Dolby Vision level scans when both have work.
- Playback info no longer reports a copied HDR10+ title as downgraded to HDR10; every client now shows HDR10+ when the stream carries its dynamic metadata, and HDR10+ → HDR10 when it does not.
- HEVC titles are no longer refused for copy when FFmpeg's log output from other tracks interleaves with the parameter-set check; the check now reads the video packets directly, and every HEVC title is re-indexed once when next played.
- Drive the Android FEL successor's private runway before offering a playback switch.
- **A fresh Docker install no longer crash-loops on its data directory.**
  `make docker-up` now stops before starting anything when `PLURX_DATA` is missing or not
  writable by `PUID`:`PGID`, and prints the command that fixes it, instead of letting Docker
  create a root-owned directory that plurxd cannot write.
- **Foldables: Bedside is labelled and stays off the picture.** On a clamshell's cover screen, Bedside and Listen now show their names. Propping the phone no longer leaves a "Bedside" label over the video. **Audio and subtitle lists, and the media chips above them, are readable in light mode.**
- Requested audio subtitles get a turn when automatic library scans compete for the same source readers.
- The web player no longer fails to switch to the enhanced stream with "could not align" when the switch seek lands one frame behind.
- An interrupted rolling-copy job with proven process exit can no longer block Cinema startup while its scratch remains protected.
- Playback Info reports the verified copied soundtrack for indexed split HLS.
- Honor the configured audio language when a movie includes a Japanese dub.
- HEVC titles whose audio is transcoded during playback, such as TrueHD, no longer fall back to the slower rolling engine because of a false "HEVC configuration unsupported" refusal.
- The Linux player package now requires mpv 0.36 or later, so an older system mpv is refused at install instead of failing every play.
- Requested audio subtitles no longer wait behind background copy analysis that holds the same source readers.
- Android: the player's buttons now fit on narrow cover screens, such as an upright Razr cover. The 30-second skips are hidden there.
- Activity: draining Dolby Vision work no longer holds back a viewer's upgrade, and a standalone server's Activity tab no longer talks about nodes.
- Subtitle translation scheduling stays fast as translation history grows, instead of slowing when database statistics are stale.
- Local direct play no longer refuses quick back-to-back range requests with 503 "every owner slot is held"; a finished range frees its slot immediately instead of after the 15–30 s maintenance tick.
- Encoded VOD now copies long-form E-AC-3 and AC-3 soundtracks once the background packet proof for the title is prepared, instead of always re-encoding them to AAC.
- The server log now says why an AI subtitle range failed, not only its error code.
- AI subtitles from audio now finish for titles whose soundtrack ends slightly before the video.
- Newly scanned or changed Dolby Vision HEVC files without a container configuration record are recognised from their own pictures; Profile 5 gets the RPU renderer and HDR10-compatible bases keep direct play.
- After a server reboot, cached renditions that the previous run kept are now removed at startup instead of holding their storage reservation and blocking startup.
- The macOS server no longer refuses to start after a reboot changes the data volume's device number.
- A Dolby Vision FEL title re-measurement queued for a node is no longer forgotten when that node restarts or finds its media readers busy; the node measures it once a reader frees.
- Dolby Vision FEL upgrades are no longer declined by Apple clients once the prepared successor's output capture seals.
- Apple clients recover a reopen that named a quality candidate the server no longer has, instead of showing "Server returned 409".
- The web player's quality control now says HDR10+ for a stream that carries HDR10+ metadata, instead of HDR10.
- Measured audio equivalence keeps running while a large Dolby Vision title backlog is being scanned, so copyable sibling soundtracks become available sooner.
- Subtitle translation scheduling and cancellation stay fast as translation history grows.
- On Linux, plurx Player no longer restarts a short title's stream at its last frame, so titles shorter than about 48 s start without a second session.
- On Apple devices, turning on a PGS (bitmap) subtitle during playback when PGS overlay is enabled no longer fails with "That subtitle could not be prepared"; switching to or away from burned-in subtitles mid-playback also reports the right mode to the server.
- On Linux, plurx Player run with an mpv older than 0.36 now says which mpv it found and that 0.36 or newer is needed, instead of failing every play with "property not found".
- On Linux, plurx Player now retries a start the server answers "not yet" (for example while a previous stream releases its capacity) the way the other apps do, instead of failing at once.
- HDR10+ generation no longer saturates a slow library disk: stalled reads back off per disk, resume where they stopped, and share the source-reader limits with other background reads.
- Dolby Vision titles recognised from their own pictures (no container record) no longer fail
  transcode planning in the held-source planner worker.
- Dolby Vision FEL publication and offline package changes no longer slow down as the background work backlog grows.
- Safari 27.3 and later on the Mac get processed Dolby Vision (SDR and HDR10-E) and HEVC HLS again; the HEVC claim was pinned to Safari 27.2.
- Intel nodes no longer tone-map HDR10 a stop dark: every GPU tone-map graph must now match the CPU chain's exposure on a neutral PQ fixture at boot, and a graph that does not is skipped.
- Dolby Vision titles muxed without a configuration record that were scanned before the in-band packet sample existed are now recognised as Dolby Vision by a background catalogue pass, without a rescan.
- Keep Dolby Vision enhancement playback attached after a prepared switch in Safari and keep Watch from Start playing when a pending Library channel tune finishes.
- A rolling copy start on a Linux server whose FFprobe is dynamically linked now gets a typed "unsupported build" refusal naming PLURX_BOUND_FFPROBE, instead of an internal server error.

### Security
- **The activity pill no longer shows the recording's file path.** While a recording was in progress, every signed-in household member could read the server's absolute capture path and a node id in the header. The pill now shows the title, channel and time left.

## [0.11.0] — 2026-12-02
<!-- changelog-through: a85084a9bf467b068c572eddce4169d551fb5b48 -->

### Added
- Prepared native TrueHD audio for compatible scoped Cinema split-HLS sessions.
- The item window's Picture row says what plays on this device and what a Dolby Vision or HDR enhancement would add, with Prepare to queue the title scan ahead of play
- During playback one chip shows a pending enhancement's stage, and View job opens the job behind it
- The Linux Cinema Jellyfin runtime includes its private ffmpeg and ffprobe tools.
- Install the Cinema Jellyfin runtime on headless Ubuntu amd64 without desktop packages.
- Administrators can prioritize a queued Dolby Vision title scan or F+ refit from its enhancement job view.
- Playback info shows whether HDR10+ metadata reached the stream and whether the display reports HDR10+.
- Dolby Vision titles delivered as HDR10 to a display with no known peak carry HDR10+ metadata generated from the title's own pictures, one set per shot, whether they are re-encoded, stream-copied or relayed from a shared library.
- Cinema admins can correct a movie or TV series match and index individual files in the web app without Curator.

### Changed
- Library storage is measured only when an admin asks (Settings → System), not at every start.
- Video, Dolby Vision and File facts show as labelled values instead of dot-separated lines
- Slow replicated database applies identify known renewal and indexing writes and report a bounded, value-free SQL shape for follow-up.
- Web, Apple, Android and Linux can play split HLS and select identified soundtracks on the existing stream.

### Removed
- The item window's per-device "Plays on" list

### Fixed
- Shared Dolby Vision Profile 5 titles whose files declare an 8-bit video header over 10-bit pictures now play instead of being refused.
  Refused shared playback now names its exact cause and offers Convert where a conversion would play.
- Cold hardware playback starts give background indexing time to yield when it holds the playback CPU budget.
- Original-quality playback can use a valid video index when Dolby audio adds an MP4 compatibility brand.
- Joining an existing fragment index request avoids a replicated enqueue that could delay serving authority.
- Linux Cinema uses its Jellyfin FFmpeg runtime by default when the compatible companion is installed.
- Transcoding can start sooner when the video and audio demuxers seek independently in the same source file.
- Original-quality playback can start a serialized planning probe on Linux workers deployed without a cgroup memory ceiling.
- Dolby Vision metadata scans share one owner per file generation and yield source reads to playback.
- Cluster status distinguishes normal background drain from serving faults and explains which followers block a restart.
- Linux daemon startup crash during recovery from interrupted store activation.
- Shared library posters load faster on repeat visits in web, Apple and Android clients.
- The Ubuntu amd64 source installer uses the Cinema runtime and preserves a standalone descriptor-bound FFprobe.
- Existing HLS playback stays connected to its assigned worker during brief cluster recovery.
- Normal macOS source installs automatically bring a managed server to readiness after a prior shutdown.
- Honor Safari's explicit muxed retry on eligible native Dolby Vision media owners.
- HDR10+ titles are recognised as HDR10+ instead of plain HDR10, including titles already in the library.
- HDR10+ titles that are re-encoded, on demand or for live HLS playback, keep their per-scene HDR10+ metadata instead of falling back to plain HDR10.
- Retry an interrupted native FEL upgrade and wait for a buffered Android FEL handoff before spending another retry.
- Cinema's macOS installer pauses background work, continues when the server can restart, and reports the remaining blocker if it cannot proceed.
- Retain qualified TrueHD and DTS-family tracks in muxed HLS for compatible clients.

## [0.10.1] — 2026-11-30
<!-- changelog-through: 71119ab35c512942ab3a82577b1126a769cdc6a1 -->

This is the first 0.10 release with GitHub downloads and includes the [0.10.0 changes](https://github.com/pjunod/cinema/blob/v0.10.0/CHANGELOG.md).

### Added
- Install Cinema and its server from a signed Apple Silicon disk image in Finder.
- Provide an opt-in Jellyfin FFmpeg runtime for Linux Cinema TrueHD playback.

### Fixed
- Restore the Windows server release build and limit release compilation concurrency on hosted Linux and Windows runners.
- Preserve the last TrueHD MAT burst at EOF in the pinned Jellyfin Linux media runtime.
- Ship the Linux Cinema output-route and PCM fallback fixes in the Debian package.
- Make macOS upgrade recovery safe to retry and report identity and readiness failures precisely.
- Live TV startup no longer drops a viewer when small tuner fragments fill the queue before FFmpeg finishes its first write.
- Preserve backward seek alignment when split HLS audio starts after video.

## [0.10.0] — 2026-11-29
<!-- changelog-through: 27b9f428e8fba577a6957daaf562ac4afef41653 -->

### Added
- Record automatic per-title Dolby Vision NP1 comparisons against fitted F+ video.
- **Choose an HDR display peak on Apple devices.** iOS and tvOS can send a viewer-selected peak for display-targeted HDR10 playback.
- Generate scoped Cinema API access tokens in Settings → Integrations.
- Unified AI subtitles settings and controls on web, Apple and Android, with automatic model installation and English subtitle source selection.
- A signed macOS disk image installs the Cinema server and menu bar app from Finder.

### Changed
- The Linux player's EL pill names FEL or MEL from the renderer as soon as frames are mapped, with the server's title scan as a cross-check.
- Split HLS masters come from one writer: every split layout names one `audio` group, stable rendition ids and proved codecs, channels and video range; the native Safari split keeps the muxed copy for audio it cannot prove.
- Indexed HLS copy can use aligned source soundtracks and fall back to muxed before publishing.
- VOD transcodes can use split HLS with verified HDR and Dolby Vision signalling and muxed fallback before publication.
- Rolling HLS can publish verified video and audio renditions with stable takeover identities and muxed fallback before publication.
- Negotiated split fMP4 playback is available for Live TV, Shared Source, and Jellyfin, with stable media identities and muxed fallback before publication.
- Settings → Sharing is redesigned: an on/off switch first, one Tailscale status card with steps to fix each problem, invitations with their pending states, Rename and Delete on every share, and activity shown by default.
- Shared libraries look like your own: Home-style sections, the usual library bar with Sort, Show and a search box, poster cards with resolution and watched marks, and the usual title page with one Play or Resume button.
- AI subtitle work creates ordinary saved tracks and can complete in the background after the viewer leaves.

### Removed
- Retired the separate subtitle setup and whole-file generation routes.

### Fixed
- Dolby Vision titles ripped with MakeMKV or older mkvmerge (no per-track duration tags) are no longer refused by the title scan; published title results are kept when the scanner is upgraded.
- Display-targeted Dolby Vision processing now evaluates its CM4 transfer functions from tables within 1 ULP of exact on every input, so a 4K processed window renders about 90× faster and can finish within its deadline.
- Resuming a 4K Dolby Vision title partway through again uses the faster in-place enhancement switch on large remuxes, instead of waiting for a separate upgraded stream.
- A split copy is placed by its shared video, not the selected soundtrack, so viewers in different languages reuse one packaged video (media-pool protocol 13; upgrade by cohort).
- A blocked VOD playback can reclaim eligible cache space from other renditions on the same server when its own rendition cannot clear the working-set hold.
- A shared library's first play of an HEVC title that changes its parameter sets mid-film (some streaming WEB-DLs) now copies with correct colour instead of failing to start; recording that measurement no longer changes the title's shared revision.
- A processed upgrade on a multi-node server is no longer refused as `candidate_mismatch` when two workers offer the same rendition: the playback's candidate list now names each rendition once.
- Keep published Dolby Vision title results available during rolling scanner updates.
- An Original or manual playback can pass processed-upgrade recovery checks when its start had no selected quality candidate, while still honoring prior recipe rejections.
- Background readers use expiring source leases and configurable per-root capacity, preserving a reader slot for live demand.
- Shared playback no longer refuses HEVC titles whose live copy transcodes audio, or WEB-DLs whose parameter sets travel only in band; a Source's refusal of a title now reaches the viewer as itself.
- Recheck HEVC copy refusals recorded by the older configuration reader.
- Avoid rebuilding the quality catalog during caps-v2 Auto playback start.
- Prevent a server stack overflow during HLS session creation.
- Shared Source Start reports HEVC inspection failures by name and exposes Start refusal counts by stage and response code on /metrics.
- Autofill no longer sends web Settings to search results. Press Enter or use the search button to start a new search.
- Customize Home now marks a custom row that matches no titles as empty and names the tags nobody has applied yet, instead of the row silently never appearing on Home.
- Curator can wait for live Cinema import results and recover the same receipt after reconnecting.
- Eligible Dolby Vision upgrades can start after the remote playback worker confirms the first presented picture.
- Shared Source playback keeps its original claim and reacquires authority when a healthy heartbeat lands during preparation or renewal.
- Cluster startup retains its reserved listeners through import and activation, and keeps its storage lease until cancelled startup drains.
- Active-time budgets account for elapsed time and verified pause credit from the same observation.
- Keep the playing track selected when Cinema changes audio outputs on Linux.
- Scan receipts wake Curator when Cinema applies completion from another cluster node.
- Safari can start and resume rolling Dolby Vision FEL split HLS.
- A split copy can resume from its saved position after losing its original server.
- After a Source owner node restarts, it can end a shared playback and free the grant's slot when the replacement can verify that playback custody has cleared.
- Preserve the rolling native split HLS start position hint in Safari.
- DVB image subtitles are burned in instead of failing as text, and subtitles no decoder can read are no longer offered (an explicit request is refused plainly instead of returning a server error).
- The storage probe now measures a library location that has no file of 512 MB or more by writing, reading and removing a temporary test file, instead of reporting "nothing to measure".
- Android can use the verified frame cadence of a prepared Dolby Vision upgrade when presenting the successor.
- A shared file no longer stops playing for a friend when the owner's server records a background measurement, such as Dolby Vision levels or an HEVC scan, while the stream is running. After upgrading, each shared file's revision changes once.
- Dolby Vision titles whose scan was queued under the previous title scanner are scanned again, so their FEL playback upgrade can qualify.
- A share ended by the other Cinema is now removed on both sides with a notice, instead of staying listed as "Not reachable".
- An HEVC copy start no longer re-runs the parameter-set check every ten minutes when the check could not finish. A result caused by the file is stored per file version and retried by background indexing a bounded number of times; a check stopped by a stalled mount or a loaded host is tried again by indexing, or by the next start after a restart.
- Preserve playback when finite VOD replaces a producer during seeking or soundtrack changes.
- Cancelling a producer that never started still retires its
  acquired scratch root and sink through their original native owners before
  releasing charge.
- Selected finite software and copy starts use valid output
  generations; malformed zero-generation requests refuse before reserving
  capacity.
- Selected copy preparation installs its original response
  budget and parser work together before acquisition, while retaining its
  early cleanup owner.
- Custody startup validates the filesystem-root ancestor
  without granting a root directory capability or relaxing no-follow and
  private-storage checks.
- Copy startup cancellation retains its original process,
  task and journal operations through cleanup. Unknown outcomes keep their
  reservation, and System resource ownership reports the held charge and
  cleanup reason.
- Finished direct Source sessions release the cached actor's
  application reference at its original retirement handoff. Active reads and
  the original retirement ticket continue to retain capacity until they
  actually finish.
- Source producer starts use the existing planned-outage
  admission and retain that same guard through their original cleanup and
  settlement.
- Selected Linux finite software VOD retains client controls,
  terminal replies and HTTP failure bodies within explicit memory partitions
  until their final owners drop. Cancellation drains the original driver and
  native jobs before settlement; retained output releases only producer
  resources. Custody startup streams historical authority and indexes
  per-asset reconstruction while preserving every historical migration row.
- Ordinary finite VOD retains its original driver before
  entry and keeps failed joins unresolved on every cleanup retry.
- Selected static background planning keeps its original
  application charge through actual controller, inline future, and escaped
  entry destruction.
- Adaptive playback keeps selected work in its owner
  inventory through cleanup, recovery and producer-to-retained-output
  transfer.
- Adaptive VOD preparation retains its original driver
  through adoption and cancellation, and keeps resource charges when that task
  cannot be joined.
- Contained native finite producers are admitted with known
  memory and kernel-task bounds from their cgroup limits; restored producers
  keep unknown peaks.
- Library rows preserve horizontal scroll as later pages arrive.

## [0.9.3] — 2026-11-27
<!-- changelog-through: 75990958a9fed06e0fa140da1ff659433d881b7f -->

### Added
- Prometheus series `plurx_hls_requests_total` and `plurx_hls_response_bytes_total` (HLS requests and bytes by surface, resource and rendition role) and `plurx_vod_segment_answers_total` (VOD segment reuse); `playback-lab --server-metrics` records them per case.

### Changed
- A processed HDR upgrade refused after its trial now names which recovery read missed, and the new `plurx_playback_preparation_processed_recovery_unavailable_total{reason}` counter counts each reason by admission stage.

### Fixed
- Dolby Vision title scans and other per-file maintenance no longer wait behind work reading a different disk of the same library.
- Playback info and the Linux player no longer call a Dolby Vision Profile 7 minimal enhancement layer (MEL) "FEL", or an unscanned title's layer FEL; a MEL title's row and EL pill say MEL.
- the iPhone and iPad version picker dropped each version's Dolby Vision line and clipped long release names
- the Linux player's EL pill now reads MEL or FEL when the title scan has classified a Dolby Vision Profile 7 enhancement layer, matching the info panel.
- macOS desktop updates now delete superseded runtime versions (keeping the active one and the one before it) and old app backups, instead of keeping a 1.6 GB copy for every update forever.
- Custom tags now apply to videos inside folders, and Home rows built from those tags show them. Saving a new Home row twice no longer creates a duplicate row.
- A three-server cluster no longer briefly reports replication as behind on one or more nodes right after its own writes; a server that is down or stalled is still reported at once, and cluster status reads now give up waiting sooner so they no longer risk timing out the roster check.
- background jobs whose worker died no longer show as running for hours; they return to the queue about a minute after their lease lapses.
- Resuming a 4K Dolby Vision title partway through can again use the faster in-place enhancement switch, instead of waiting for a separate upgraded stream.
- Shared copies are admitted against the node's memory. Each verified copy, whether a viewer's growing copy or an Analysis gap fill, charges a per-node budget
  (⅛ of node or cgroup memory, or PLURX_COPY_MEMORY_BUDGET) before its FFmpeg child starts, and returns it when the copy ends. Viewers are served before background work, and a copy that doesn't fit answers busy.
  The budget counts plurxd's heap only, not FFmpeg.
- A shared copy of a high-bitrate source, such as a 4K remux with 70 MB fragments, now streams instead of failing with copy_range_input_limit.
  Each copy is admitted for one segment of its file's bitrate. Its memory charge then follows what it actually holds: it grows as larger fragments arrive and shrinks after each segment.
  A viewer's copy always grows within the node, and waits for room rather than failing when the node is full. An Analysis gap fill pauses until there is room. Only a copy larger than the node's own memory is refused. A finished copy returns its memory at once.
- A shared HEVC title whose file carries its decoder settings only inside the video stream now stops at once with a named reason and offers to convert it.
  It used to fail as "too large" after a long wait. Copying such a file is still refused, as it is for local playback.
- GPU tone-mapping with libplacebo (Vulkan) no longer fails to start on Intel QuickSync nodes; its device setup now derives Vulkan and QSV from one VA-API device.
- The web player's quality menu labels cropped 4K titles as 4K, keeps lower rungs distinct, and says before you choose when a quality converts to SDR.

## [0.9.2] — 2026-11-26
<!-- changelog-through: 6410a406eb4237e0f13181a6c9be54bbf3bd1664 -->

### Added
- each version's Dolby Vision details and how it plays on every device the account uses, in the item detail view
- `GET /api/v1/playback/devices` (scope `playback:read`) lists the playback capabilities each signed-in device reported
- each version's Dolby Vision details and how it plays on every device in the iOS, tvOS and Android version pickers and version details
- Playback info on web, Apple, Android and the Linux player shows which Dolby Vision metadata levels a title carries, which Cinema applied and which are left for the display, and the display peak a processed stream was mapped for; the server records each title's levels once in a background pass

### Changed
- the Linux player's Playback info list is grouped under Input, Processing and Output

### Fixed
- plurx Player (Linux): the EL pill now follows whether mpv's native Dolby renderer actually composed the enhancement layer, so it turns off when the layer is lost even if mapping continues (needs mpv +rogdv5.7; older builds keep the previous behaviour).
- CI runners no longer fill up with leftovers from jobs that die early: the runner janitors now reclaim the Docker workspace volumes and Apple simulators that a job which dies before its last step leaves behind.
- Android read a version's Dolby Vision profile only from the format text, never from the server's profile field
- An index probe killed by a host out-of-memory event no longer marks a title's delivery route as permanently unindexable; such records are retried once.
- Linux player: Cinema's playback controls hide again during Dolby Vision playback instead of staying on screen.
- Resuming a Dolby Vision title partway through can now use the faster in-place enhancement switch when the file carries its HDR10 metadata inside the video stream.
- Linux player: Cinema's playback controls keep auto-hiding even if drawing them becomes slow, instead of staying on screen.
- Dolby Vision Profile 7 FEL titles played at Original quality, or at a chosen resolution, now get the same FEL/RPU processed upgrade as Auto. Previously they stayed on the converted Profile 8.1 copy with DYN only, which is what Android clients showed.
- A server whose network media storage stops answering keeps serving everything else instead of freezing until the storage returns.
- A Dolby Vision F+ index whose first-packet check timed out or was killed by the host is retried instead of being refused until the file changes.
- A one-server cluster no longer briefly reports replication as behind while it applies its own writes, so a native desktop stop or restart no longer refuses intermittently with "recovery, activation or stale topology prevents safe local shutdown".
- The Linux packages and the Windows server download build and publish again.

## [0.9.1] — 2026-11-25
<!-- changelog-through: c19e68681671c5ced73a9881c30714c06cc0373d -->

### Changed
- Reopening a playback at a new position costs one replicated write and one claim read fewer.

### Fixed
- Resuming a Dolby Vision FEL title whose file embeds cover art no longer loses the native enhancement splice.
- Dolby Vision Profile 7 FEL titles whose luma reshaping curve has more than two pivots are no longer refused by the F+ curve fit.
- A Dolby Vision title the scanner refuses on its content (for example an untagged Matroska track) now fails once instead of being read in full five times.
- A Dolby Vision FEL session whose native enhancement splice could not be used now still reaches FEL through the prepared switch instead of staying on the plain conversion.
- A cluster voter that stalls (for example while its media storage is unreachable) no longer forces a healthy leader to step down when it resumes; voters now pre-vote before starting an election.
- plurx Player on Linux starts when TMPDIR is a deep directory and XDG_RUNTIME_DIR is unset, instead of failing because mpv's control socket path was too long.

## [0.9.0] — 2026-11-24
<!-- changelog-through: 681167543c42d197ff732d1dc0a79c544e61c672 -->

### Added
- Passive cluster timing metrics report bounded AppendEntries RPC-attempt and receiver-handler gaps, handler latency and existing serving-monitor wake lateness. A finite read-only collector records source, role, term and process cohorts; these observations do not change Raft or serving deadlines.
- A shared title's Source copy now says where its time goes. Each published
  segment logs one `Source copy segment published` line (incarnation, range,
  segment, media start and end, bytes, wall time, media-per-wall-second rate,
  and the split between waiting on FFmpeg's output, plurx's conversion and the
  segment commit). A wait past one advertised target duration logs one
  warning naming what it waited on, and production logs how far it got
  when it ends. Each
  refused Source start response names the check that refused it. The
  receiving server logs every HLS resource it relays (status, bytes against
  the declared length, duration, `Range`, whether it completed): at debug
  normally, at info when it fell short or took longer than a target duration.
  Web player beacons now carry the playhead and buffered ranges.
- **Language changes keep the picture playing on copied titles.** A copy-VOD title with two or three soundtracks now plays in the web player as one shared video with each language as an alternate audio track, so choosing another language switches in place on the same player and session instead of reopening the stream. The video is packaged and stored once for every language and viewer. Other clients, native HLS and titles with more soundtracks keep the existing combined stream.

- A per-title `dv_refit` background job fits F+ mapping curves for Profile 7
  FEL titles (FEL-RPU-REFIT-BUILD.md milestone 3), while an explicit FEL disk
  conversion is waiting or any of four new Developer switches is on (`playback.dolby_vision_refit_web`, `_apple`,
  `_android`, `_linux`, default off; web and Apple Settings). It runs the
  Dolby Vision helper's `--refit-stats` mode over the whole title beside
  playback on a 3-thread reservation, shows as "Dolby Vision F+ curve fit" in
  Activity, resumes from a node-local spool after a preemption, and can be
  cancelled and retried from the background-jobs page; a failed or cancelled
  title is not fitted again until its source changes or it is retried. Each
  title's curve table (scene spans, the quantised served coefficients, held-out
  errors, verdict and curve digest) is published in one replicated write
  (SQLite v134; a shape-verified hiqlite extension; carried by the SQLite to
  cluster import), and a superseded table stays addressable by digest for
  seven days. The Developer card lists and deletes the spool. Indexed copy
  serving can use fitted curves when its platform switch is on and a typed
  client platform was accepted at a session boundary.
- The Dolby Vision helper's `--refit-stats` mode takes `--threads N` and
  `--resume FIRST FIRST_PTS`, reports each scene's RPU scene lengths, exits 3
  for a refusal of the title's content (1 for any other failure), and logs
  nothing from libav.
- The Profile 7 → 8.1 indexed copy converter writes pinned F+ curves into
  each RPU by exact presentation time. Fitted indexes and cache identities
  include the curve digest; disabled platforms, unfitted titles and live
  copy keep v1 identity bytes. An initial session without accepted typed
  client control remains on v1 until the next session boundary.

- Permanent FEL disk conversion waits for a current fit, identity verdict or
  recorded content refusal before dropping the enhancement layer. Complete
  title scans record FEL/MEL classification; fitted RPUs are authored by exact
  source PTS, injected, and read back frame by frame before publication.
  Waiting conversions explain their queue state in file details.
- Web and Apple playback information reports the attached conversion's F+
  mapping and held-out gain, or its identity reason. This metadata comes from
  the pinned rendition and adds no curve-store read to status polls.
- plurx Player (Linux) draws the web player's quality pills beside the
  title: resolution, dynamic range (source → what mpv renders, e.g.
  "DV P7 → DV P8", "DV P7 → HDR10-E"), the active Dolby Vision enhancements
  (FEL / EL / RPU / DYN) and the audio format. RPU and DYN light when mpv
  renders Dolby Vision itself (no RPU claim on a Profile 7 → 8.1 delivery); EL
  lights when the private build receives the dual-layer Profile 7 stream; FEL
  is only ever the server's claim. A carried route's server pills hold only
  while mpv renders Dolby Vision; a processed route's hold while its current
  report does. Playback info adds the source grade, the Dolby Vision mapper
  and one line per enhancement saying why it is or is not active. The
  launcher now ignores VO warnings (an unmapped screenshot) and non-VO text
  when reading the mapper line, and a failed control exchange keeps the
  current processing report instead of clearing it.


- **Custom tags and tag-driven Home rows.** Put your own household or private tags on movies and shows, filter and select by them in any library, search with `tag:name`, review suggested matches from TMDB keywords, and build Home rows from tags. Every Home row (Watchlist and Favorites included) can be reordered or hidden with Customize Home; admins can set a household default and grant tag management to other users. Tags never leave the server through Jellyfin, Plex or shared libraries.

- Optional, explicit Curator household login connections with independent local
  accounts, registered HTTPS callbacks, one-use S256 consent codes and revocable
  household-only grants on standalone and replicated storage. Cinema credentials,
  administrator permissions and watch history stay in Cinema.

- `/metrics` attributes the daemon's steady-state replicated reads and writes
  by the method that issued them.
  `plurx_background_store_operations_by_method_total{class,method}` counts
  those made outside an HTTP request (background loops, timers, workers),
  which before were in `plurx_store_operations_total` with no method; a
  request's split now joins its route group when the request and every task
  it spawned in its scope have finished, so a dropped request is no longer
  lost. The cluster membership manager's quorum reads, local reads, writes
  and watermarks, and the 2 Hz quorum watermark sampler, which reached no
  metric at all, now go through a counted client: they are in
  `plurx_store_operations_total` and the request or background split, and the
  manager's by issuing function in
  `plurx_cluster_membership_operations_by_method_total{class,method}`.
  Start-up schema installation, the start-up catch-up watermark and Hiqlite's
  own Raft traffic stay uncounted. Per-route numbers such as
  `plurx_http_store_reads_total` now include the membership reads a request
  makes (peer authorization, `media_peers`, `activity_peers`).

- Each cluster node keeps a lock-free account of what its own replica has
  applied, and Settings → Developer shows an advisory Applied view card with
  the node's replica proof, image state and view reads. `/metrics` adds the
  route-read baseline by site, applied-view reads and reloads, table changes
  and read-pool wait (playback-start E1a).
- Settings that only choose how to serve or present a request are read from
  the node's own replica when it can prove that replica current, instead of
  a quorum read per request: the playback request path and the polled
  Settings, System, Features and Developer pages. A node that saves a
  setting reads it back from quorum until its replica has applied the save;
  other nodes see it within about a second. Planning, encoder admission,
  background workers, the save response, fences, auth, membership, ownership
  and pre-mutation reads stay quorum reads (playback-start E1b).
- `POST /api/v1/scan` accepts `removed_paths`, so Curator can say which media
  files left a folder (a Re-match). Such a request probes exactly its expected
  and removed paths, walks nothing else and never becomes a full scan; each
  removed path is reported `gone` (its file record removed, and the item too
  when that was its last file), `unknown`, `present` or `retained`. A missing
  removed path is not `path_unreadable`; an unreadable chain or an empty mount
  point is, and removes nothing. The connection test advertises
  `"features": ["removed_paths"]`.
- Offload: when Curator deletes a title's files to free disk, plurx keeps the
  item, its metadata and its watch history, greyed out with an Offloaded badge.
  `POST /api/v1/scan` accepts `offloaded_paths` (the `removed_paths` shape; the
  connection test lists `offload`), an item is flagged `offloaded` only when no
  file is left, and no prune ever deletes one. Library lists take
  `presence=disk|offloaded|everything` (default on disk, remembered per viewer
  in the web, Apple and Android clients); search always includes them, flagged.
  An administrator's **Get it back** asks Curator for the title again
  (`POST /api/v1/items/{id}/get-it-back`) and the page follows Curator's state
  (`GET /api/v1/items/{id}/offload-status`). Files that return are placed on the
  kept item by the request's ids and clear the flag. Deploy every cinema node
  before Curator sends offload. [Contract](docs/INTEGRATION.md).
- `POST /api/v1/scan` accepts `removed_paths` and `probe_only`, so Curator can
  say which media files left a folder (a Re-match). Such a request probes
  exactly its expected and removed paths, walks nothing else, never becomes a
  full scan and is a job of its own that no walking request joins. Each removed
  path is reported `gone` (file records removed, `item_ids` listed, the items
  too when that left them empty), `unknown`, `present` (with a `reason`:
  `exists`, `symlink_in_chain`, `case_variant`, `reappeared_before_removal`),
  `retained` (with a machine `code` and `retryable`) or `skipped`. Nothing is
  removed while an expected file is not placed. A missing removed path is not
  `path_unreadable`; an unreadable chain, an empty mount point or a nested
  mount on another filesystem is, and removes nothing. The connection test
  advertises `"features": ["removed_paths", "probe_only"]`. Deploy every cinema
  node before Curator sends `removed_paths` (docs/INTEGRATION.md §1.10).

- Pipeline contract v2 at the scan seam (docs/features/PIPELINE-CONTRACT.md):
  `POST /api/v1/scan` accepts `request_key` (a repeated key returns the same
  request and result), `wait_ms` (hold the answer up to 15 s for a `200` with
  the result), `expected_files` (probed whatever the size+mtime cache says, and
  reported per file as `placed` with a fresh nanosecond mtime, `skipped` or
  `missing`), and `probe_paths` (a connection test answering which library
  roots plurx can see, without scanning).
- The key that created a scan request may read it with `scan:trigger` alone;
  the record carries `waiting_on` and the per-file `files`, and reports
  `running` while a worker holds it.
- Targeted scan requests run as their own job, claimed ahead of a pending full
  scan with a probe admission (no heavy-lane permit) and never concurrently
  with a running one; Activity shows what a waiting one is waiting on.
- Activity labels a targeted library job "targeted scan" rather than "library
  scan".
- New libraries scan every six hours by default. Existing libraries keep their
  schedule; a library at Never shows what that costs and offers a one-click
  "Enable 6-hourly reconcile".
- Shared-library stream monitors and serving-read admission share one
  advisory member-floor answer instead of each proving quorum: a ready answer
  serves for up to five seconds, a not-ready one only the callers already
  waiting on it, and a read survives the caller that gave up on it.
- Shared-library monitors look again only when a table their authority rests
  on changes on this replica, when the serving fence moves, or (receiver)
  when the lease or the original login lapses, at most once a second, instead
  of every second; an idle shared stream costs no authority reads. Stores
  without an applied mark keep the one-second look.

### Changed
- Settings → Cluster is one page without folds or tabs: a six-cell status strip
  (state, leader, nodes reachable, replication, build, rolling restart), alerts
  only when something needs action, a nodes table whose rows open a drawer with
  that node's detail and actions, one Cluster settings list with a single Save
  and advisory readiness chips, the replicated database ledger, Maintenance,
  Backup and the log. Blocked actions keep their server-supplied reason beside
  the button, refused operations stay until dismissed, and nothing is remembered
  in the browser any more. The roster is re-read with the direct status every
  fifteen seconds, so a voter that stops answering shows without a Refresh, and
  the page is not "Healthy" while the direct status shows an unobserved voter, a
  blocked restart verdict or degraded replication. Refresh repaints in place and
  keeps the join-token form, the log controls and unsaved settings. The nodes
  table reflows into labelled cards whenever its card is too narrow for it.
  Settings, endpoints and permissions are unchanged.
- **Pull requests no longer conflict on shared bookkeeping files.** A changelog entry lives in the pull request description as `Changelog:` lines and `scripts/release-cut` writes `CHANGELOG.md` from the merge commits; `STATUS.md` and new client-fix rows come from per-PR files folded after merge; the census counts per file.
- **Apple and Android build numbers are derived at build time** by `scripts/build-number` (the first-parent commit count of main), so client pull requests no longer raise a build counter. Build numbers jump from 310/210 to about 1955 and keep rising with every merge.

### Removed
- The engineering knowledge pilot (`scripts/knowledge`, `validation/knowledge/`,
  its repository skill, AGENTS.md section, fast-lane lint and docs) is retired.
  In the 224 merges after it landed, 17 touched its seven covered files and only
  three acknowledged it; its records were never extended past the original 27,
  and its evaluation never ran (the study PR #1262 is closed unmerged).

### Fixed
- Apple TV settings keep each setting name visible beside its selected value,
  including Playback, Appearance and Live TV choices.

- Playback cache admission reconciles concurrent cancelled writes instead of
  failing a video producer as disk-full while capacity remains, preventing
  repeated Apple TV buffering and stream retries.

- Repeated quality discovery reuses complete peer catalogue descriptions for
  the same source, client request, endpoint and fresh peer advertisement.
  Refusals and partial answers remain uncached; selected-owner recipe and
  admission checks still run before execution.
- A Dolby Vision FEL upgrade staged for a session that the viewer then closed no longer keeps
  rendering for nobody until its deadline. Releasing the session retires its staged successor,
  which frees the worker's reconstruction slot for the viewer's next session. An upgrade that
  finds the slot busy now waits for the next rendering exchange instead of being declined for
  good. Copy sessions now log why a native split layout was declined or never reserved.
- A shared title no longer ends because its Source briefly could not answer.
  When a healthy Source copy could not answer one Status or resource request
  (a slow store renewal, a lost renewal race, its open-body limit, a segment
  not yet produced), it answered the receiver as if the session had ended,
  and the receiver retired it: playback froze once the buffer ran out (M6
  file 6751 froze at 39 s). Each refusal now states, where its check lives,
  whether it passes: one that does is answered with a retry the receiver
  already keeps a session through, and one that does not (the copy died, the
  session was retired, its route, authority or source changed) retires the
  Source session and is answered in the same terminal shape as before.
  Receivers since 825074e9d keep the session through the retry and rejoin a
  Start answered with it; older receivers read it as a refusal, exactly as
  they read the old answer, so nothing regresses for them. The Store now says
  why a Source route could not be read (refused, a stale membership guard, a
  lost lease race, not yet published), and only a refusal ends the session;
  an owner's renewal tick also ends it only then. A Store or cluster
  membership that cannot answer, and a source file that could not be read
  just now, pass only until the session lease the Store last renewed for the
  owner runs out, even while the Store cannot say so: no tick renews the
  lease for a file it could not re-prove. A full set of open bodies passes
  until a transfer ends, and a segment wait is bounded as below. A source
  file that is missing, replaced or no longer matches its scan ends the
  session, and a direct-play session that cannot continue is retired as a
  copy is. Waits for segments of a finished (VOD) copy end the request as
  before.
- **A shared copy whose producer is stuck now ends instead of hanging.** A
  segment request that waited its whole window (25 s) passes only if the
  copy committed a segment meanwhile, or was holding ahead of its viewer by
  design. A viewer waiting at the head of a held copy re-anchors it, so a
  hold left over from a stale playback position does not excuse it twice. If
  it committed nothing, the producer is stuck: the Source retires the session
  and the receiver ends it, rather than retrying it forever while its player
  polls.
- **Shared Matroska titles start from the beginning and restart mid-title.** A shared copy of a Matroska title with reordered frames (B-frames) was refused with `copy_clock_unknown` on its first fragment: from the start for titles like *Countdown*, and on every restart after a seek for titles like *Avatar*. Matroska stores no decode times, so FFmpeg makes them up after every start and rounds each into its own output's time base. A 1/1000 packet clock never matched the 1/16000 MP4 to the tick, and a decode time FFmpeg repeated was kept by the clock but raised by one tick in the MP4. The packet clock is now written in the MP4 track's own timescale. Each sample is checked against the decode time the MP4 muxer actually writes, still exactly.
- **Shared watch progress is saved and acknowledged.** Every progress beat (and every explicit watched toggle) for a shared title was written on the receiver and then answered `503`, because the receiver's catalogue-body guard refused a success that carried no Source content. The player kept resending the first beat, so only the first position of each session was ever recorded. These answers now carry the receiver's own history, marked as such for the guard.
- **Shared playback-control refusals name their step.** The receiver logs which step refused a shared control exchange (attachment, peer, transport failure or the Source's own refusal code), and the Source logs why its growing copy refused one, instead of both collapsing into an unlogged `control_unavailable`.

- 4K Dolby Vision titles played as HDR10-E or with display mapping keep up
  with playback instead of stalling every few seconds. Each 2-second window
  used to start its own renderer, which re-read and re-decoded the source
  back to the previous keyframe and restarted the GPU. One renderer now
  produces up to eight consecutive windows, each still verified and
  published on its own. That is about 30% less work per window and about
  60% fewer source reads, with byte-identical output.
- Shared Dolby Vision Profile 7 titles start again when converted to Profile
  8.1 for a client that enumerates Dolby Vision. The Source checked the copy's
  first fragment against the rung its plan resolved instead of the source's own
  size, and a 4K title, which Auto plans under the node's Dolby Vision encode
  ceiling, was refused at `growing.copy_head_caps` with
  `source_rescan_required` although the copy matched the scan. The check
  compares the copy with the scanned source only. The same fix starts every
  other shared copy whose planned rung differs from the source: 4K SDR or HDR10
  copies from a Source whose encode ceiling is below 2160, sources taller than
  2160 or shorter than 144 lines, and a copy started with a lower rung named,
  which now gets the full-resolution copy over sharing as it already did
  locally, instead of a 409.
- Shared titles that Safari plays through its native HLS player (Dolby
  Vision, HDR and HEVC copies, including SDR HEVC) play again. That player
  carries the viewer's sign-in as a `token` in each playlist URL, and the
  receiver refused every such URL, `master.m3u8` or `index.m3u8`, as an
  unknown resource with a bare 422 ("HLS readiness returned HTTP 422") after
  the Source had already started. The receiver now drops that one token,
  which authorizes nothing on a shared session, and never passes it to the
  Source. A resource it still will not relay answers a typed
  `sharing_resource_unsupported` and logs one line naming the step. H.264
  played through hls.js was unaffected, because hls.js signs in with a header.
- Shared titles play again in the web player. Every web shared Start runs
  the Source's growing copy, which answered with a 60-second control lease that
  the receiver refused, so the viewer saw "The sharing host could not confirm
  playback preparation" and the copy expired a minute later without serving a
  byte. The growing copy now keeps the 300-second lease every shared client is
  promised, on its Start, its control replies and its own retirement, and
  counts any resource fetch or authenticated control exchange the receiver
  relays as viewer activity (the receiver's own status checks are not). The
  web player also accepts the bounded view such a Start returns, as the Apple
  and Android players already did. The Source and the receiver both need this
  release: a receiver still refuses the 60-second lease an older Source sends.
- A shared Start whose claim the Source refuses (sharing unavailable, at
  capacity, or in conflict) no longer leaves a cleanup that can never finish.
  The refusal wrote nothing for that Start, so the receiver's End now settles at once instead
  of answering 503 on every retry, and the refused Start no longer holds one of
  the Source's eight start slots until the node restarts. A Dolby Vision title
  started through a Source node that forwards to another is no longer noted as
  "receiver does not relay Dolby Vision" when the receiver said it does. Every
  refusal on the Source's forwarding paths, a growing copy that fails to start,
  a refused claim, and a receiver about to tell its viewer only "could not
  confirm playback preparation" now log one line naming the step that refused.
- A shared title's Start, and every other membership-guarded Source write, no
  longer refuses as "sharing unavailable" when a member's routine heartbeat
  commits while the write is in flight. The write's guard counted that
  heartbeat as a future-dated clock because it was stamped after the write
  sampled its own clock. A heartbeat is now accepted up to the five seconds a
  write may use its membership observation. A clock further ahead is still
  refused. A heartbeat still goes stale 120 seconds after the time it carries,
  so a member whose clock runs up to five seconds ahead stays fresh for up to
  125 seconds. A viewer saw "The sharing host could not confirm playback
  preparation".
- 4K Dolby Vision titles played as HDR10-E or with display mapping no
  longer stall in the browser on Intel nodes. The node's Main10 GPU decode
  probe copied its test picture to system memory, which crashed the shipped
  FFmpeg in about one run in nine; each crash sent every Dolby Vision
  window to software decode, which needs 2-3 s for each 2 s window. The probe
  now keeps the picture on the GPU, as the renderer does.
- A shared-library Source no longer refuses its catalogue, current-scope and
  content reads with `sharing_member_floor_unavailable` when a registered
  learner is offline. Serving reads require fresh heartbeats from the
  committed voters and the serving member only. Capability proofs, the
  committed roster, joins and removals in flight, and quorum remain required.
  Every replicated write and transition still requires every member to be
  fresh. Before this, a receiver showed `sharing source unavailable` under
  Assign viewers and `sharing body authority unavailable` under Shared
  Libraries, even though Check connection passed.
- Source playback Start observes membership at its claim boundary after pure
  preparation. Slow filesystem or planning work no longer consumes the
  five-second authority proof before it is used; claim expiry, file and grant
  checks, and overlapping playback ownership are preserved.
- Keep the accepted copy recipe bound when a Dolby Vision FEL measurement completes
  during playback. Give the most recent native FEL title's existing background job
  priority to prepare its exact qualified startup segments before the complete-title scan.

- Keep native HLS eligible for a Dolby Vision FEL splice on Start over and
  Resume. Resume binds the renderer to the actual source pictures observed by
  the rolling copy, and the original AAC rendition continues across the switch.
- Android prepared F+ copy handoffs retain source-bound frame timing in a
  single-variant playlist. The fitted index measures a conservative sample
  interval instead of supplying average probe FPS; the existing decoded-frame
  alignment check and deadline remain unchanged.

- Safari 27.2 on macOS can select the verified native Dolby Vision HLS splice
  when the browser supports native HLS and PQ Main10 playback.

- Native HLS can start with a verified cached FEL prefix from the existing title job even when ordinary VOD is available, with continuous original audio and ordinary startup when the prefix cannot be used. Rebuilding a missing prefix reuses the current scan and quality verdict.

- Background Dolby Vision FEL measurement can qualify the current renderer
  while requests for an older renderer remain pending.

- Revisit older Dolby Vision title scans after a busy source becomes available,
  while continuing to discover work on other sources.
- Recover expired Dolby Vision title attempts after physical source custody clears.
  Activity distinguishes expired leases from live owners. Analysis requests report
  the admission failure, and reconciliation preserves copy coordinator requests.

- F+ publishes chroma MMR coefficients on the Q12 grid tested on the native path and
  qualifies their actual stored precision. The new fitting method reuses
  existing statistics; new sessions wait for its replacement table while
  existing digest pins retain their original coefficients.
- Safari prepared upgrades that have buffered the current picture but still
  play behind it now seek to a buffered forward rendezvous and hold there.
  Seek latency no longer leaves both exact-current attempts behind the moving
  incumbent; the same decoded-frame guard still decides whether to expose.

- Linux Player live starts and out-of-range seeks identify MPV as their consumer,
  so their startup window covers MPV’s producer/reload behavior instead of
  inheriting Safari’s 48-second presentation window. Unknown producer capacity
  retains conservative admission, and early publication cannot bypass the
  initial capacity assessment. Native Safari admission and steady reserve
  retain their existing contracts.

- Web prepared upgrades keep predecessor control observations on their own
  media source through exposure, so a transient successor wait cannot cancel
  its own preparation. The first visible frame freezes the final commit;
  retries and close preserve that exact settlement before changing reporters.
- Guarded runner VM starts pin instance UUID/generation under the target-host
  admission lock, retain pause and restart-budget checks, and cannot become
  an in-service daemon repair when the VM is already running.

- Auto playback keeps foreground admission through VOD creation, so a cold
  start can ask background work to yield; prepared successors retain their
  separate speculative purpose even when they share a cached rendition.
- Reattaching to a cached VOD rendition no longer sends source telemetry to
  its retired input owner. The next live input receives pending telemetry.
- Preserve measured CM29 dark-chroma mapping for qualified P3 display targets with black from zero through 0.005 nits, while retaining each target's tone curve.
- Clocked Source copies and Analysis gap fills preserve the first video
  sample's duration when AAC begins earlier. The MP4 muxer previously
  stretched only the AV companion's first sample, so strict comparison with
  the video-only observation refused the generation as `copy_sync_unverified`.
  The clocked mux policy now preserves both sample timing and the A/V start
  offset without edit lists; companion and seek verification remain strict.

- Dolby Vision titles the server reconstructs from the base layer alone no
  longer have their black level raised: Profile 5, Profile 8, and Profile 7
  when it is processed without its enhancement layer. The reconstruction pass
  handed libplacebo the stream's own colour description, which made it
  tone-map a picture it was only meant to compose: black came out at 0.005
  nits instead of 0, and in dark scenes every colour channel below a pixel's
  brightest was lifted with it (washed-out letterbox bars and shadows, on
  every display bucket, HDR10 master included). Both reconstruction paths now
  describe the composed master identically on both sides, as the native
  player does, and every image build renders a control through the base path
  and fails if black or dark colour moves. Profile 7 FEL and HDR10-E output is
  byte for byte what it was.
- A Raft apply that is cancelled or torn down mid-write (the Raft core
  stopping, the runtime shutting down) no longer takes the node's store
  writers down with it. The vendored Hiqlite SQLite writer and WAL writer
  panicked when they replied to a request nobody was waiting for any more;
  every later write on that node then failed until the process restarted, and
  the next start rebuilt the database from a stale lock file. No caller
  timeout was involved. The write itself is unchanged: it has committed or
  rolled back before the reply. An abandoned reply is logged with its request,
  applied index and any error, and counted in
  `plurx_hiqlite_writer_abandoned_replies_total` (Hiqlite patch 32, WAL patch 7).
- An idle cluster no longer pays a settings quorum read per background-loop tick to learn that
  nothing changed. The offline source probe loop and the media-session lease loop check this node's own
  replica (and, for leases, its own registry) before their authoritative read; the playback cache
  ceiling, the sharing listener and claim switch, the background work lanes, the subtitle
  worker passes and the Live TV loops read their settings from the applied settings view; the
  heartbeat looks at the sharing switch locally. Every read before a write or a fence is unchanged.
  Still paid every tick: the recording loop's row listings, the reminder loop's transition write,
  and the background lanes' and subtitle passes' queue reads (cluster layer audit, item A4,
  [build plan](docs/cluster/IDLE-QUORUM-POLLERS-BUILD.md)).
- Background workers no longer propose job claims their node can already see
  will be refused. A node with a local replica checks the claim statement's
  own conditions there first, and a claim held back by the source slot, a
  foreground window, missing demand or a stale row costs one local read
  instead of a quorum read and a Raft proposal. The pre-transcode, fragment
  and subtitle claim passes list only such admissible jobs there, so a queue
  behind a held source lists nothing until the slot frees; library turns and
  every other listing are unchanged. `plurx_background_claim_skipped_total{kind,reason}`
  counts the skipped claims, and `claim_write`/`claim_refused` now count
  proposals only
  ([plan](docs/cluster/CLAIM-LOCAL-VERDICT-BUILD.md)).
- Linux replicated servers validate actual-host reboot identity before serving;
  required deployment mounts preserve source-custody recovery after a reboot.
- Android prepared Dolby Vision handoffs now keep the executing playback choice
  and film position through optional Auto failures, later seeks, and the
  accepted switch to the processed stream.
- Canceled HDR preparation can retry when live playback resumes; genuine
  staging refusals keep their failure result.
- Android reports its playhead in title time for streams that began at a
  resume point, so a processed HDR upgrade starts where the viewer is instead
  of minutes behind them.
- Signed node-to-node requests (`PeerTransport`) reuse connections: the membership manager owns
  one pooled client with a two-second connect bound, and every peer transport takes it. Before, each of about twenty
  call sites built its own client — the peer-status loop a new one every three seconds — so
  requests redialled, and a peer that dropped packets consumed the caller's whole deadline
  (cluster layer audit, item A5).
- One stopped, slow or rate-limited voter no longer revokes the shared
  playback cache on every healthy node. The 30 s mount canary now admits the
  shared root when a majority of voters (counting this node when it is one)
  confirms the same mount. A voter that is unreachable, busy or on a different
  mount is not counted and cannot veto the rest; a voter on a different mount
  is logged as a warning and fails its own canary. A peer's refusal now names
  its cause; older peers' undistinguished refusals count as no evidence.
- Linearizable reads no longer time out when one TCP SYN is lost: the vendored Hiqlite Raft client
  reuses an idle connection per voter instead of dialing a new TCP + WebSocket handshake inside
  every 800 ms leadership read-confirm (Hiqlite patch 28,
  [RCA](docs/cluster/RAFT-READ-CONFIRM-DIAL-RCA-2026-11-14.md)).
- **HDR:** fix the two remaining CM29 Smile outliers by measuring previously unreachable blue-gamut vertices with saturation-expanded synthetic probes. Existing observations retain priority; all six qualified frames stay below 0.05 dE, and every worsening coordinate is preserved. Docker CPU controls now preserve separate analytic/measured expectations and reject stale table receipts. See [qualification](docs/streaming/CM29-MEASURED-GAMUT.md).
- Playback-control refusal logs retain the protocol code, route-read failure
  stage and sanitized source location, distinguishing release reconciliation
  from storage errors without exposing session capabilities.

- Curator's additional TV copies now join their existing series instead of
  creating identical show cards. Consolidation recognizes the generated copy
  folders while preserving physical files, versions and watch history.

- The host source census can release a dead owner's custody after the host
  has rebooted. It proves from the machine's own journal that the witness's
  kernel boot ended. A host without the identity binds had no other way to
  release such custody.
- CM v2.9 uses measured gamut vertices for P3 600-, 1000- and 2000-nit
  targets at 0.005-nit black, correcting near-black chroma and highlight
  desaturation without changing the tone curve. Unsupported vertices and
  targets retain the analytic mapping.

- A plurxd restart no longer fences every source-reading job in the cluster
  until a host reboot. A restart during a read left that owner's custody
  stranded. A new daemon now releases it when the old daemon's whole PID
  namespace is proven torn down.
- A play waiting on its title's FEL measurement now counts as playback demand
  for that title's scan. The scan no longer queues behind every library and
  subtitle job: it reads whenever the viewer's own playback and the reader cap
  allow, and the upgrade lands in the same play once it is measured.
- A processed upgrade that lost the playback's preparation slot to another
  preparation now waits for the free slot instead of being dropped. The
  processed-upgrade metric now reports waiting-on-measurement and displaced
  outcomes, which it previously counted as cancelled.
- A resumed play, or one restarted after a stall, is now offered its
  processed Dolby Vision upgrade. The upgrade waited for the client's
  first-frame beacon, which only a fresh start sends, so a play that resumed
  or recovered once stayed on DYN. The session's own accepted rendering
  control exchange now also starts it.
- Job retention no longer deletes a settled job whose source custody is still
  charged. That job is the custody's only exact source binding, and a dead
  owner's custody could not be released once it was gone. The job is kept
  until the custody is released, then expires as usual (SQLite v129; a
  shape-verified hiqlite extension).
- CM v2.9 display mapping holds the picture to the display's range only once,
  after the L2 trim and the detail pass, as the licensed reference does. The
  tone curve was clamped to the target range before the trim, so pixels
  brighter than the shot's L1 maximum lost their gradation under a darkening
  trim (flat up to 2,280 16-bit codes below the reference), pixels darker than
  the shot's L1 minimum were lifted to the display black the reference maps
  under, and detail above the clip came out wrong (up to 33 dE ITP on
  synthetic specks). Pixels inside the shot's own L1 range map as before.
- CM v2.9 picks its L2 trim the way the licensed reference does when the RPU
  has none for the display's peak: it interpolates between the nearest L2
  targets below and above, including one at or above the mastering peak
  (which was ignored, leaving such titles untrimmed below it), fades a trim
  with nothing below it towards the mastering display's minimum instead of
  absolute black, and applies an L2 authored for the mastering peak or above.
  A title with no L2, or a display at or above the mastering peak with no L2
  above it, still maps untrimmed.
- The server image builds its Dolby Vision helper bundle from the same source
  tree as the server it ships with. The bundle had been taken from a separately
  published image, so helper changes never reached an image, and a server built
  after them would have refused the older bundle and turned DV processing off.
- A dead owner's source custody can be released by the host census even
  after retention has deleted the owner's job row. The census then also proves
  the owner's whole process tree gone: the daemon's PID namespace holds nothing
  older than the owner, and nothing outside it touches the counted storage.
- On Android TV, switching a playing title to its Dolby Vision-enhanced
  version no longer freezes the picture and falls back. The prepared second
  player no longer uses tunneled playback, so it can't take the television's
  hardware audio/video sync from the player on screen.
- On a laptop with NVIDIA beside Intel or AMD integrated graphics, VA-API now
  uses the integrated GPU's render node instead of the NVIDIA one, which has
  no VA-API driver. Dolby Vision processing there decodes on the GPU again
  instead of in software, so reconstructed Profile 8.1 keeps up with playback.
  Its Dolby Vision implementation identity names the new node, so that node
  qualifies once after the upgrade. `PLURX_VAAPI_DEVICE` still overrides.
- Dolby Vision on Safari, web and mobile no longer stops at dynamic metadata
  when the server's GPU can do better: AMD, Intel and NVIDIA reconstruction is
  qualified with each vendor's actual production encoder, and a recipe that
  qualifies during a play upgrades that same play. Playback Info shows the real
  reason an enhancement was skipped. Source custody left behind by a job whose
  owner died before its join can now be released from a host source-open
  census instead of holding the shared storage fence indefinitely (#1491).
- The server's Dolby Vision helper reconstructs the same master as the native
  player. It sampled every plane nearest-neighbour on an older libplacebo; it
  now builds the player's release (7.387) and samples bilinearly from the same
  10-bit plane storage, so HDR10-E, display-targeted output and the FEL to
  Profile 8.1 picture start from the picture the player's mapping was
  qualified on. On the two measured frames the server master is within one
  16-bit code of the player's (it was up to 3293 codes away).
- Master-grade HDR10-E declares the source's own mastering display; it carried
  no static HDR10 metadata at all. It does not repeat the base layer's content
  light levels, because the reconstructed picture can exceed them.
- A display-targeted render's MaxCLL covers the rounding of its 10-bit export
  (407 for a 400-nit target) instead of stating the target itself, which the
  decoded picture could exceed.
- CM v2.9 display mapping keeps its detail filter inside the L5 active picture,
  as CM v4.0 does. Letterboxed CM v2.9 titles no longer blend the bars into the
  first and last two picture rows; bars take the pointwise mapping. Titles
  without L5, or with a zero or full-frame L5, render exactly as before.
- CM4 display mapping evaluates the ST 2084 transfer functions in its point and
  final passes with precise split-float helpers and the normative black and
  white endpoints. On the measured Source16 frame no enhanced pixel is farther
  from the licensed reference than the unenhanced picture; before, three were.
- Preparation demand reads Local viewers on both admitted session layouts,
  without requiring the optional principal-rebuild column or admitting Shared viewers.
- Subtitle extraction and durable self-claim futures use heap storage at their
  existing ownership boundaries, preventing debug-stack overflow without changing
  extraction deadlines or cancellation cleanup.
- The learner topology drill waits for locally applied schema before opening
  a newly admitted learner, matching production startup readiness.
- Apple CI startup cleanup now removes only valid simulators from an earlier
  attempt of the same run, preserving devices whose ownership is ambiguous or
  belongs to another active run.
- Scan request status and replay stay bound to the creating credential after an
  API key is deleted and its numeric ID is reused. Expected-file reports skip
  paths outside their requested scope without probing their filesystem targets.
- CM4 display mapping uses the RPU's active picture boundary for spatial
  filtering, keeping letterbox bars from brightening the first and last
  active rows or side edges. Pixels outside the boundary are still mapped,
  so subtitles in the bars and picture under a wrong boundary are kept.
- Titles with a pending Dolby Vision FEL request no longer fail source
  verification ("the stored probe differs from the source at
  /<unknown-field> missing"), which had declined their processed HDR10-E
  upgrade. Application metadata in a stored probe is now excluded by its
  `plurx_` namespace rather than a list a new field could miss.

- Android TV devices whose HEVC decoder declares performance points (Google TV
  Streamer) now report HLS fMP4 HEVC support, so processed Dolby Vision
  (HDR10-E) upgrades reach them instead of being declined at every start.

- Linux Cinema now defaults to the system mpv and no longer ships a duplicate
  renderer, so qualified system HDR/DV updates reach Cinema. Explicit binary
  overrides, isolated configuration and Cinema controls remain available.
  Mapper diagnostics validate the shared renderer’s physical-target success
  against its current eligibility and generation.

- Cinema application images reuse a separately published, digest-pinned media
  runtime instead of downloading Debian packages and recompiling bundled tools.

- Dolby Vision FEL quality measurement supports Intel VA-API and NVIDIA
  NVENC using each actual encoder/device recipe. Deferred enhancement failures
  and pending measurements reach Playback Info on web, Apple and Android;
  playback starts on the compatible stream while verified enhancements prepare.
  Disabling the independent HDR10-processing preference no longer prevents
  a Dolby Vision display's enabled FEL recipe from being measured.

- Digest-keyed analysis requests can register their source custody,
  allowing the index queue to progress instead of renewing a rejected request
  indefinitely while holding its shared source-I/O slot.

- A client releasing a rolling stream, or an operator stopping it from
  Activity, now retires it as `released` / `stopped` instead of an authority
  fence. Metrics and session-end events no longer report every ordinary
  release as failover, and a control request racing the stop is answered with
  the existing `deleted` / `admin_stop` reason rather than `authority_fenced`,
  which clients treat as recoverable.
- A targeted scan of a path under a library root that cannot be read right now
  (an unmounted share, an empty mount point, `ENOTCONN`, `EIO`) answers
  `503 {"code":"path_unreadable","retry_after_s":60}` with `Retry-After`,
  instead of the permanent `422` that discarded a valid Curator notification.
  A path under no root is `422 {"code":"path_outside_roots"}`, decided lexically
  before the filesystem is consulted; the body still names every root.
- New daemon-mediated source readers retain kernel lifetime witnesses on
  native macOS, Linux and containers, allowing exact-owner recovery after
  Cinema exits without rebooting the server. Legacy readers without this
  evidence remain held pending a separate physical stop proof.
- Jobs includes fresh CPU, GPU and heavy-worker capacity from learner nodes.
  Worker observations use the member-scoped operations channel and remain
  independent of voter-only playback and recording authority.
- Pending native HLS segments advertise their bounded Retry-After interval.

- Subtitle workers preserve a completed publication when a concurrent pressure
  check observes that its source authority has retired. Changed original files
  retain the existing not-found response instead of returning an internal error.
- Source-retirement and deferred-companion diagnostics remain in their parent
  operator log channels. Verified fleet publication checks the exact reviewed
  image configuration before advancing the main tag.

- Original HDR enhancements preserve their measured video bitrate budget, select
  legal HEVC/Dolby Vision levels and bind quality receipts to the actual
  encoder recipe instead of lowering the source budget.

- Linux Dolby Vision reconstruction avoids inherited display adjustments and
  preserves software planar 10-bit samples. Its final Vulkan RGB cache rounds
  to the exact nearest 16-bit value. Shared PQ mapping retains small
  intermediates, and RGB48 export avoids double rounding while preserving the
  caller's rounding mode.

- CI retains authenticated successful Android and Node command results when
  their consumed sources are unchanged, preserving whole-command accounting.
- Historical queue fixtures preserve managed receipts while rewinding the
  published source and dispatch extensions, and source audits cover nested
  replicated-store modules and their required authority reads.

- Manual library scans and explicit refreshes get the next eligible shared
  read slot across job types. A scan finishing under a pressure check can
  release its reader and let the next scan start.
- Activity shows blocked shared reads above both tabs, identifies the originating
  worker and job when available, and reports overdue manual scans alongside
  five-minute completion and failure rates for the cluster and each worker.

- macOS source installs discover full Xcode when Command Line Tools are selected,
  find renamed or relocated copies through the macOS application index,
  preserve explicit developer-directory overrides, and install missing Xcode
  through Homebrew/xcodes. Apple authentication, license and first-launch setup
  stay in the terminal; the media build continues after setup completes.


- Subtitle workers keep polling pending writes during pressure checks, avoiding
  a deadlock that retained source-reader reservations and blocked library scans.

- Docker builds fetch snapshot-pinned Debian packages from regular mirrors with
  automatic snapshot fallback and bounded retries for download failures.

- Library scans avoid async stack exhaustion on ordinary worker threads, and
  repeated startup recognizes the current canonical managed subtitle schema.

- Apple and Android media waits retire when their destination intent settles
  or is superseded, matching the shared playback-surface contract.

- Source-reader recovery preserves exact ownership evidence across crashes and
  can settle abandoned custody after a verified reboot of the same Linux host.
  Activity explains expired reader reservations that block queued library scans.

- Rolling HLS startup measures coverage from the requested position and starts
  legacy consumption on actual media delivery. Web Resume retires destination
  waits at proven seek completion and preserves attached-media fault ownership.

- Web Local and Shared playback resume partial rewatches even when watched
  history is already recorded.
- Enhanced DV preparation overlaps bounded source reads and optional cache
  inventory with full validation.
- Playback source readers share fenced storage budgets, yield background scans
  during startup, and retain physical custody through cancellation and cleanup.
  Continuous quality starts primary video and audio before its companion;
  rolling HLS publishes its first reload window before banking the steady reserve.
- Web Resume retains the current playback owner, native source changes fence
  predecessor clocks and buffers, and all frame consumers share one callback
  subscription per video element with discontinuity renewal.

- Nightly deep validation and mutation tests use the app's shipped FFmpeg
  package; obsolete FFmpeg 6 runner capacity and recovery entries are retired.

- Web copy/remux playback keeps decision and session-creation quality identities
  consistent when selecting alternate audio tracks or applying audio offsets.
- Weekly release readiness validates the shipped Jellyfin FFmpeg runtime in
  a candidate-built CI image instead of waiting for obsolete FFmpeg 6 runners.

- Apple clients remember selected self-signed server identities and use them
  for HTTPS sign-in, artwork and playback without a manually installed certificate.
- Apple TV Settings enters each category at its first setting and restores the
  category when returning with Back. Picker controls expose their names and
  selected values to accessibility.
- A brief serving-authority lapse no longer closes a node's shared-library listener. An
  unreadable sharing switch is treated as unknown for up to the serving-fence session grace
  (5 s): the listener keeps accepting peers (each request is still checked) and live shared
  bodies continue; only a confirmed disable, or an unknown switch past the grace, closes it.
  Recipients saw `sharing_start_unresolved` while the port refused them.

- Android direct Dolby Vision playback lists preserved dynamic metadata, and
  native DYN indicators wait for a selected Dolby Vision decoder instead of
  claiming enhancement during HDR/SDR decoder fallback.
- A complete-title Dolby Vision scan whose source read was withdrawn by the
  source service (an exhausted pause, or a revoked or unavailable read
  budget) no longer counts against the title's five attempts. It yields as
  `title_source_interrupted` and retries after the usual backoff, the way a
  preempted scan does. Before, such interruptions were charged as
  `title_scan_failed`, and readable titles failed permanently after five.
  A storage read failure (an I/O error or a short read) is still charged,
  now as `title_source_read_failed`, so a bad sector stays bounded by the
  attempt limit. An aggregate built from interrupted input is never
  published. A scanner failure on readable input stays `title_scan_failed`
  and now records the exit status and the end of the scanner's stderr,
  redacted, instead of a bare "scan failed".
- **A shared copy refused for its size now says so.** A high-bitrate source
  whose keyframe spans outgrow the copy's in-memory pairing hold (4K
  Dolby Vision remuxes with 70 MB fragments) was refused with
  `copy_sync_unverified` when it restarted mid-title, as if its seek landing
  had failed. It now answers `copy_range_input_limit` (422), in the log and to
  the client. Serving such sources is a separate change.
- **A busy sharing host is waited for, not reported as a failure.** When the Source or its relay answered a shared decision with "busy, retry in N seconds", the receiver treated it as final, and the viewer saw "the sharing host could not determine how to play this file". The receiver now waits out the Source's interval and asks again, up to three times with growing waits and jitter, within the decision's existing 15 s budget. If the host is still busy after that, the viewer is told so and offered Try again. Catalogue, library and asset reads still answer immediately, but a busy host now reaches the viewer as their typed "busy" answer, not as "unavailable". The Source's own decision and body capacity limits now say how long to wait.
- Reanalyze on an item no longer answers 500 when the cluster's
  probe repair cannot run there. Another node holding the probe-repair lease is a
  typed 503 `probe_repair_busy` naming that node, with `Retry-After: 30`. Losing
  the lease mid-pass is `probe_repair_interrupted`, with `Retry-After: 5`. A node
  that cannot take cluster-wide leases at that moment (entering maintenance, or
  unable to read committed membership) is `probe_repair_not_eligible`, with
  `Retry-After: 5`. That case used to claim the pass was running on another node
  even when nothing was running anywhere.
- A shared title no longer fails to start with "shared start is unavailable" when the Source server is busy preparing its first segment.
- A Dolby Vision FEL playback in Profile 8.1 keeps its FEL, RPU and DYN badges once the server's processing report arrives, and no longer shows a false "Tone mapping" badge.
- A resumed native Dolby Vision copy that abandons its split layout now logs why: a missing or late source picture clock, a clock that does not match, or a non-full enhancement layer.

## [0.8.0] — 2026-10-29

### Added

- Shared imports can have a household-friendly name when imported and can be
  renamed from Shared libraries or Settings → Sharing. Names stay local and
  survive re-pairing.

- Progressive text subtitle translation can create and observe durable jobs,
  and shared playback can read committed caption assets from the Source under
  its existing import grant. Apple build 277, Android versionCode 182.

- Optional HTTPS, off by default, serves the existing public router with a
  persistent generated self-signed identity or supplied PEM certificate/key
  files. Enable it in Settings → Developer; saved changes apply after restart.
  Physical trust and playback acceptance remain open.
- plurx Player (Linux) maps Dolby Vision profile 5 and 8 itself, with the
  server's closed-form CM v4.0 and CM v2.9 display management compiled into
  its private mpv, for the compositor's reported luminance and the largest
  standard gamut inside the panel's primaries. Each playback logs which
  mapper ran and for what target. Profile 7 FEL titles play from the
  original stream with their full enhancement layer composed on the laptop's
  GPU, so nothing is re-encoded. Package 0.3.0 (libplacebo 7.387.0, linked
  into mpv master e59d90c84).

- Server playback handoff for the Linux player: a signed-in client mints a
  one-time code (`POST /api/v1/playback-handoffs`, single use, 120 s) that
  another local app redeems for a token limited to one title's decision, HLS
  create, direct play, text subtitles, progress and client log. The token lives six hours, shows in the
  account's devices list, and is revoked with the session that minted it.

- Optional display-targeted HDR10-E selects a supported downward bucket from
  the viewer's reported peak, with platform/viewer provenance, complete-title
  L1 eligibility and master elision. The independent Developer preference is
  off by default and readiness never blocks saving it. Activity names the
  actual live target/master choice; DYN requires a published L1-only mapping
  receipt. Targeted roots remain private live output, outside retained VOD
  caches; pre-encodes and ordinary VOD remain master-only.

- Internal display-targeted HDR10-E groundwork: complete-title L1 coverage,
  consistent L6/L9 facts, six explicit target identities and a stateless public
  Annex B.2/B.3 RGB shader with named engineering edge extensions. Exact requested
  policy and raw-RPU L1 are checked before helper output is accepted. No display
  selection was exposed by this groundwork alone; no proprietary
  Dolby, perceptual-equivalence or display-accuracy claim.
  Title acquisition uses durable source/scanner generations, retains demand on
  scheduler preemption, suppresses manual cancellation, and yields its one-thread
  admitted child to runnable ordinary probes before releasing resources.
- Web playback controls show the current presented resolution and quality mode,
  with a brief quality-change notice that also works in fullscreen.

- Native macOS menu-bar and optional Linux desktop controls show local server status, open the web interface and logs, start/stop/restart the server, and manage separate server and tray startup preferences. Named upgrades use authenticated GitHub release artifacts; production release trust and macOS signing must be provisioned before distribution.
- Item pages show review-site scores: IMDb, Rotten Tomatoes and Metacritic (through the OMDb key in Settings, unused until now) and TMDB's user score, each with its own mark. They are fetched on first view and kept for two weeks.
- A per-person watchlist and favorites. Toggles sit on movie and show pages; Home gets Watchlist and Favorites rows, and `#/list/watchlist` / `#/list/favorite` show the whole list. A movie leaves the watchlist once watched, and a show once every episode is.

### Changed

- Shared libraries has a searchable share directory with compact library
  cards, availability filters and one bounded Continue Watching row labelled
  by share. The layout adapts to desktop and phone screens.

- Credential sign-in screens omit Report a problem. Connection setup, saved-
  session recovery, and signed-in reporting keep their entry points.

- Cinema sharing invitations open as QR codes with expandable text. Save or
  share the PNG, then upload or scan it on the receiving Cinema; import and
  pairing approval remain explicit. Web, Apple, and Android clients retain
  text fallback for oversized invitations.

- Linux player 0.4.0 uses Cinema-style playback controls with scoped library
  metadata and next episode, saved autoplay, and Auto/Original/advertised
  quality choices that retain playback position and paused state.

- The closed-form CM v2.9 display management (`tools/dv_processing/dv_dm.h`)
  evaluates its output lattice once per frame instead of eight vertices per
  pixel, and CM v4.0 and CM v2.9 compile as separate shaders. The output is
  the same (the shader parity controls pass unchanged); a 4K CM v2.9 frame
  takes about 17 ms instead of 28 ms on an Intel Arc iGPU, which now plays 4K
  Dolby Vision in the Linux player without dropped frames, and the server's
  display-targeted renders spend less GPU time.

- Reconstruct CM v2.9 near-black color from analytic IPT gamut interpolation
  and colorfulness compensation, replacing fitted target gain tables. Preserve
  the stock SDR cube black separately from the resolved output black, and
  advance targeted-render identity to v5 so cached older mappings are rebuilt.

- Display-targeted HDR10-E and SDR now map each shot with closed-form Dolby
  display management instead of the ST 2094-10 Annex B.2 curve: CM v4 (L1+L3,
  L8 trims interpolated to the target, colour trims across gamuts) for CM v4.0
  RPUs and CM v2.9 (L2 trims) otherwise, measured against the licensed reference
  renderer as a QC referee. The helper reports the family and trim selection per
  frame and the daemon checks it exactly against the raw RPU. Every targeted
  rendition re-renders under the new method identity.
- Display-targeted HDR10-E and SDR apply the colourist's creative trims: CM v4
  L8 trims, and CM v2.9 L2 trims (the bucket's own, otherwise interpolated
  linearly in target PQ and faded at the mastering peak, as measured on the
  reference renderer), accepted by pixel comparison against it on real titles.
  Playback info says “creative trims applied”, “creative trims on some
  shots” or “L1 only” from the report (`creative_trims_applied`, new
  `creative_trims_partial`).
  Targeted renditions re-render under method `dolby-closed-form-cm4-cm29-v2`.
  Apple build 275, Android versionCode 181.
- CM v2.9 display-targeted output keeps near-black colours neutral, as the
  reference renderer does: the chroma scale's intensity ratio is capped at 2
  and multiplied by a measured near-black gain per target (stock 600/1000/2000
  P3 and BT.2020 targets and the 100-nit SDR target, linear in target PQ).
  Before, chroma of noise in letterbox bars and very dark areas was boosted up
  to 13x. On real frames with dark content p99.9 ΔE_ITP drops from 3–28 to
  0.7–8.5 (SDR and 600/1000-nit P3); titles with little near-black content
  are unchanged. The BT.2020 rows are measured on synthetic sweeps only.
  Targeted renditions re-render under method
  `dolby-closed-form-cm4-cm29-v3`.
- The CM v2.9 near-black chroma gain is taken on the absolute output
  intensity, not above the target black. Measured with stock targets redefined
  with a 0.005-nit black, as plurx renders HDR targets: chroma at and just above
  black was 2-4x too low (mean ΔE_ITP on near-black sweeps 1.4-2.7 -> 0.6-1.5).
  CM v2.9 HDR (PQ) targets also clip to the target cube at 0, not at the
  target black, as the reference does (the black shapes the tone curve only);
  the SDR target keeps clipping at its display black.
  Targeted renditions re-render under method `dolby-closed-form-cm4-cm29-v4`.

### Fixed

- **HTTP app addresses forward to HTTPS while it is active.** Temporary,
  non-cached redirects preserve the requested path, query, method and body,
  including remapped Docker HTTPS ports. Health, discovery, cluster RPC and
  compatibility traffic keep working over their existing HTTP paths.

- Shared libraries across Tailscale accounts: a Cinema running as the macOS
  LaunchAgent can now observe its own Tailscale, so it binds its private
  source address and can connect to other Cinemas (the Tailscale app answered
  launchd-started CLI calls as its GUI and every check failed silently).
  Settings → Sharing shows a connection checklist naming the host's Tailscale
  account, the exact failing setup step, whether each saved connection is
  reachable and — on Check connection — why not (share not accepted by this
  account, source offline, port refused, certificate mismatch, no private
  source address). The import form names the account that must accept the
  Tailscale share; senders see whether, and by whom, each share was accepted.
  A dedicated sharing activity log (`/api/v1/system/logs?scope=sharing`)
  records setup changes, checks, shares and cleanup failures.

- Embedded text subtitles in Matroska files are read through the file's own
  cue index when it provably names every subtitle frame, instead of demuxing
  the whole picture: a 4K remux's track takes a few thousand small reads
  rather than a full-file scan, so windows land ahead of the playhead and the
  whole track no longer times out. Other files keep the full demux.

- Shared HDR10 playback builds a missing HEVC copy index instead of forcing
  video encoding and SDR on hosts without an HDR10 encoder. Unsupported EAC3
  audio converts to AAC while the HDR10 video and static metadata stay intact.

- Sharing hides revoked recipients by default, explains pairing and viewer
  assignment steps, and refreshes incoming requests automatically. Invitation
  imports verify an existing private connection immediately, show actionable
  failures with bounded retries, and log connection/import failure codes
  without exposing invitation secrets or credentials.
  Native Mac setup recognizes legacy installed services and no longer treats
  ordinary native daemons as Docker containers. Shared playback accepts the
  current audio downmix plans and excludes public-only output advisories from
  peer decisions instead of reporting an unexplained preparation failure.
  HTTP browser sessions generate UUID request identities even without
  `crypto.randomUUID`, allowing shared playback to start. Source connection
  failures have a distinct message and catalogue-stage diagnostics.

- Progressive subtitle translation keeps FFmpeg progress updates out of source
  clock evidence, preventing valid decoded ranges from failing before inference.

- Shared playback handoff and quality reopen accept the producer's bounded
  playlist start hint instead of returning 503 when playback resumes after zero.
- Update the macOS source parser runtime to fix an abort in native exception
  handling, preserving its deadline, memory, stack and capability limits.

- Sharing-host setup reaps its helper before timeout or cancellation returns,
  while retaining the helper's native user/IPC environment. The lifecycle
  inventory now records the sharing-host and invitation owners and their tests.
- Existing-text subtitle inference consumes verified caption artifacts without
  waiting for unrelated media readers; legacy extraction jobs remain fenced.
- Progressive captions decode valid surround audio without treating FFmpeg
  side-data logs as malformed timestamps or losing the final window to log caps.
- Progressive captions recover an existing stopped operation through a validated
  read before explicit Resume, including operations without a published asset.
  Current nonretryable range failures are visible without hiding available
  coverage or offering unsupported retries.
- Cinema external invitations accept Tailscale responses that omit false-valued single-use and exit-node flags, while still refusing broader permissions.
- Sharing setup shows the Tailscale connection and saved account authorization
  up front, confirms key saves by reading them back, and refreshes connection
  status after setup. Cluster gateway addresses and node-local setup are labeled
  separately.



- Cinema external invitations accept Tailscale responses that omit false-valued single-use and exit-node flags, while still refusing broader permissions.
- Progressive subtitle decoding resolves the normal PATH-based media tools to
  canonical executables before launching its clean, descriptor-bound children.

- Cluster maintenance commits its release intent with the elected coordinator's
  exact lease, acknowledges the current process, and counts active sessions
  before allowing maintenance exit.

- Recording lists bind paging, state filters, and capture boundaries independently
  instead of returning a database error.
- Model and media-tool verification detects immediate same-size byte changes
  even when filesystem timestamps coincide.
- Cinema invitations now include external Tailscale device consent and resume import when the private connection is ready; account authorization, endpoint discovery and invitation cleanup are managed in Sharing.
- Fresh macOS Vulkan media builds include libplacebo's pinned fast_float
  headers, allowing floating-point parsing with the macOS 12 deployment target.

- Fresh macOS media builds retain caller macro paths and expose Homebrew
  aclocal macros to the source-built Automake tools used by libass.

- macOS source upgrades wait through transient process-inspection failures,
  recover interrupted clean shutdowns, and print a directly runnable recovery
  command with the complete executable path.

- Fresh macOS source installs build Automake without creating a circular
  GNUmakefile symlink when the temporary directory uses a symlinked path.

- Live TV keeps playing while the HTTP output writer uploads a segment or
  waits to publish its next playlist; valid temporary upload files no longer
  terminate the stream a few seconds after startup.

- Shared library browsing uses responsive poster grids instead of overlapping
  inline panels. Shared details show artwork, year, genres, runtime, cached
  review-site ratings, and video, audio and subtitle facts. Playback failures
  retain their typed preparation error instead of reporting every refusal as
  an unavailable decision.
- Shared Auto playback selects a supported encoded plan when an HEVC remux
  lacks a usable HLS index, avoiding a Source startup refusal for titles that
  local playback can serve through its progressive fallback.
- Sharing can configure a managed native host's private Tailscale connection,
  discover its addresses and certificate, and report sign-in or setup problems.
  A separately installed Linux Compose host component manages private forwarding
  and a scoped egress guard without giving the server host-control sockets.
  Native Mac sharing binds the actual private interface instead of requiring a
  Linux interface name. The address form explains that no router changes are needed.

- Restrict the Linux external player preference to Dolby Vision files on Linux;
  other formats and operating systems retain web playback, including mixed-version titles.

- Shared playback retries closure acknowledgements after concurrent updates to
  the same owner's custody ledger. Actual driver closure and authority fences
  remain required.

- A Dolby Vision client playing a Profile 7 FEL title now receives the
  reconstructed Profile 8.1 (FEL composed into the picture, re-encoded, an
  8.1 RPU per frame) on a 12-thread worker. The renderer was debited eight
  software decoder threads it does not run when the GPU decodes, so every
  FEL graph (10 + 5 threads against a budget of 11) was refused there. Its
  debit now follows a proved VA-API HEVC Main10 decode; a window that
  decodes in software anyway is refused rather than served over budget. One
  live FEL reconstruction runs per worker; the next play gets the plain
  conversion and its FEL row names why. The Developer tab's FEL rows are
  read from the node (helper, conversion permission, CPU debit against the
  budget, the slot) instead of a fixed "not yet available".
- The reconstructed Profile 8.1 says "FEL used" only from its served-window
  receipt or selected plan, never from the source's tags, and publishes an
  `effective_processing` report (`profile81_reconstructed`) that existing
  clients ignore. Activity names a processed stream's delivered picture, GPU
  work and reason beside its Stop.
- The reconstructed Profile 8.1 is served only for a title whose enhancement
  layer adds more to the picture than re-encoding loses. Each Profile 7 FEL
  title is measured once, in its Dolby Vision title scan, on the server's GPU
  (eight 2 s windows, Delta E ITP against the FEL master inside the
  letterbox): the reconstruction must beat the plain conversion by at least
  10% on the mean and be no worse at the 99th percentile. Until a title is
  measured, or when it fails, plays get the plain conversion and their FEL row
  says why. The verdict is kept with the title's Dolby Vision facts and is
  measured again when the helper, the route's recipe, the FFmpeg build, the
  VA driver or the GPU changes. The measurement runs as a claim on its title
  job's own admission (so it is not cancelled by its own GPU step), yields
  the reconstruction slot to a live play, is charged the threads its
  children run, and replaces dark sample windows with alternates. The route
  encodes at the source's average rate up to 60 Mb/s with VBAQ off on
  radeonsi, and its HLS peak is advertised from that rate; other encodes keep
  their policy. One live reconstruction per worker applies to the Profile 8.1
  route only. The VA-API Main10 decode check runs off the boot path, decodes
  a shipped clip, and retries a failure with backoff.
- Apple TV physical focus updates no longer invalidate the app shell and every
  registered control; focus bookmarks and remote-command freshness remain intact.

- Display-targeted playback reads mastering metadata carried on decoded frames
  when stream metadata omits it. The bounded probe stays bound to the held source
  and selected stream; HDR primaries and unknown-title SDR black levels resolve
  before the rendition policy is frozen.

- Display-targeted HDR10 resolves one mastering minimum before helper execution
  and rendition identity: consistent title L6, trusted source MDCV, then the
  established renderer floor. Completed reports and output metadata describe
  that exact target; metadata cannot select a different black floor afterward.

- Explicit internal display-targeted HDR10 windows carry consistent post-encode
  mastering/content-light declarations in init boxes and every IRAP prefix SEI,
  independent of encoder family. Mastering primaries/minimum use title L9/L6 or
  the selected held source's MDCV when missing; contradictory or unknown facts
  refuse the target. Max luminance/CLL follow the bucket and scanned L1 bound;
  MaxFALL remains unknown. Default/master output is unchanged, and targeting
  controls remain unexposed pending subsequent delivery stages.

- Processed P7 FEL rendering uses the same bounded public decoder-metadata
  mapper as base/RPU rendering, preserving real piecewise polynomial and MMR
  reshaping instead of requiring the synthetic identity subset. Fresh raw-RPU
  association, paired enhancement-layer contribution and nonbinding residual
  clipping checks remain required.

- Processed Dolby Vision windows support an observed nonnegative common
  source origin instead of requiring literal zero. Absolute picture keys,
  soundtrack offset and bounded membership checks stay intact; missing or
  differing held video/FORMAT origins explicitly fall back. The frozen held
  origin is passed to the helper explicitly, so missing or changing partial
  demux timestamps cannot replace the epoch used for windows and EOF checks.

- Complete-title Dolby Vision scans compare a selected Matroska track's
  `DURATION` tag to its timestamp endpoint rather than subtracting a nonzero
  video origin. Independent selected-video declarations, complete decoder
  drains and the existing one-tick completeness allowance remain required;
  unrelated audio or container durations cannot supply missing coverage.

- Internal complete-title scan state survives chapter, HEVC-parameter-set and
  content-encoding probe decorations, including repeated identical writes and
  manually cancelled generations. Only actual source changes or fresh ordinary
  probe publication invalidate it; identical ordinary reprobes still rotate.
- The iPhone Live TV guide opens the station-logo time grid instead of the
  single-channel dropdown schedule, including phones with the old saved choice.

- Playback info describes the device's Dolby Vision profile compatibility
  without claiming FEL was discarded or the base picture copied before the
  session selects its processing. Session enhancement details distinguish
  FEL reconstruction from basic Profile 8.1 conversion.

- English subtitle translation setup follows accepted model downloads and tests,
  explains failures and capacity waits, and recovers model choices after a
  failed status load without losing unsaved settings. Model tests keep a FIFO
  place for background capacity so repeated library work cannot skip them.
- Transcoding settings show the selected encoder in parentheses beside Auto.

- All playback caches share one disk budget with reader-safe global eviction,
  pre-write capacity reservations and a filesystem free-space reserve, preventing
  completed renditions and concurrent producers from exhausting server disks.

- Processed Dolby Vision Profile 8.1 playlists include the required HDR10
  compatibility brand so Apple players can recognize the Dolby Vision enhancement.

- macOS installation reports the blocking transaction and recovery command,
  records source-upgrade failures, and can explicitly complete an interrupted
  restoration after verifying the promoted runtime and candidate health.

- Web playback automatically captures bounded frame-drop incidents with recent
  frame, buffer, lifecycle and request evidence, respecting diagnostic-history
  controls and retaining account-scoped local copies for investigation.

- Processed Dolby Vision admission respects actual HLS support when clients
  also advertise progressive DV; native web startup reads complete long-film
  processing timelines without confusing them with small master playlists.

- Dolby Vision FEL processing on Intel servers can use the independently
  proved VAAPI output encoder when hardware selection prefers Quick Sync,
  avoiding an unintended single-thread software encode and startup timeout.

- Web playback counts delivered frame callbacks independently of suspicious
  timestamps, preventing metadata diagnostics from retaining a buffering
  overlay or triggering false stall recovery while the picture advances.

- Apple TV movie and show rows keep complete posters, titles and metadata
  visible while browsing. Library headings, search and the letter index scroll
  with the results, leaving the compact tools available above them.

- Web prepared quality switches reattach selected subtitles without cancelling
  the pending quality request or sending a contradictory commit to the server.
  Visible successors retain HLS failure recovery; established retries and
  queued stall probes preserve their proper budgets and terminal diagnoses.

- System settings separates Cinema and Jellyfin FFmpeg versions, shows concise
  configured media capabilities and actual device bindings, and compares
  representative decoding, processing and encoding work. Auto prefers working
  hardware using real-media speed; collapsed diagnostics no longer poll.

- Native Mac installs retain the complete patched Jellyfin media package,
  including Metal reference-white support, static Vulkan/libplacebo, the
  source parser and font authority. Known legacy media paths follow the
  current runtime. Settings warns prominently about the wrong package,
  missing hardware-specific features or failed execution probes, with a
  separate build/execution matrix for Mac, Intel, AMD and NVIDIA hardware.

- macOS source installation installs the pinned Rust toolchain when missing,
  bootstrapping rustup through Homebrew and installing Homebrew if needed.
  Existing toolchains are reused without a download.
- Safari Play and Resume prepare the persistent media element during the user
  gesture, before asynchronous stream readiness. Browser permission refusals
  now stop recovery immediately and retain position and track choices for an
  explicit retry instead of repeatedly reopening the same blocked stream.
- macOS tray menus show a short error-details action and bound rendered row widths while retaining full text in dialogs, tooltips and accessibility. Successful GUI upgrades update status without opening a completion window.
- Linux tray menus keep Docker startup details in the control window, bound long menu labels, and accept clicks after status refreshes when the panel fetches all D-Bus menu properties.


- Linux tray installation accepts ordinary group-writable user desktop folders,
  including existing hicolor icon directories, without changing permissions.
  Desktop destinations are checked before staging or registering the tray.

- Native desktop controllers embed the approved production update verification
  key instead of refusing all update checks with an empty trust-root list.
  Existing empty-root installations need one trusted manual reinstall; signed
  release publication still requires protected GitHub signing configuration.

- Compose tray registration accepts discovery containers without Docker
  healthchecks and absent optional stop timeouts. Docker failures identify the
  command and exit code without exposing container configuration or diagnostics.

- Linux installers use verified prebuilt GitHub tray artifacts by default and
  reserve GTK development packages/local tray compilation for `--build-tray`.
  Compose installs select the host architecture and stable release independently
  of the container, while native source cohorts require an exact source match.

- Linux Compose tray installation accepts the selected user-owned checkout and
  Compose files with ordinary group-write permissions, without changing them.
  Private tray state remains protected; permission errors name the exact path.

- Linux GUI Compose installations can install a separate host tray for the
  selected local deployment, including status, logs, graceful lifecycle controls
  and separate container boot and tray login preferences. Headless hosts and
  container images retain their GUI-free runtime.

- Native GUI source and binary installation now installs and opens the complete
  tray companion and local controller instead of updating only the daemon.
  Existing server running and startup choices are preserved.

- Converted Profile 7 catalog starts can qualify reconstructed Profile 8.1 under FEL re-encode independently of the HDR-processing switch. The service carries an explicit processed destination on a finite PQ transcode, resolves its own encoded AAC audio, and checks the completed stream against one matching Main10/Profile 8 client capability entry. Native Dolby Vision copying is unchanged; refusals retain their reason and only the saved ordinary request can be a fallback. Remote descriptors retain the destination but do not acquire local execution authority.
- Exact processed VOD predecessor reuse retains its existing reservation without requiring new throughput samples or missing qualification windows. A first pending same-node staged successor reconstructs current recipe/caps/audio inputs from its exact ledger predecessor's private provenance, under the admitted owner epoch; serialized descriptions alone still grant no execution authority. Replay, prepared-reader marking and cleanup retain the exact attached owner through asynchronous sealing, without mutating a same-id replacement. Unrelated graphs still require normal resource admission.
- Browser startup keeps the requested transport intent when a decoder emits an unexplained pause before the current attachment presents. The original startup deadline remains active, and rejected Play calls retain their cause in diagnostics. Closing during a prepared quality switch drains both session handles through rollback and pending commit acceptance, including after the old decoder retires.
- Closing an HDR10-E session preserves intentional cancellation through the processing helper and generation owner, so normal cleanup cannot blacklist the backend for the next play. Failed web session releases and failed quality recovery now retain diagnostics under the originating session without marking a replacement playback failed.
- Web Auto keeps the current HDR10-E recipe through a matching quality-catalog refresh instead of requesting an ordinary HDR10 replacement. Leaving or reloading the page also releases its playback sessions immediately, so abandoned sessions do not hold processing capacity until the idle timeout.

- Settings names the server you are signed in to by its machine name. A server still on the default name `plurx` used to show `plurx` on every node. A new signed-in route, `GET /api/v1/server/node`, gives the answering node's `hostname` and a `display_name` (a chosen name, else the hostname, the same rule as the LAN picker, which now resolves the hostname the same way the roster does). iOS, tvOS and Android Settings show it, adding the hostname after a chosen name, and the web System tab heads with it and lists the Host.
- HDR10-E at 4K is produced faster. The processing helper renders into 16-bit rather than 32-bit float textures, converts to 10-bit Y'CbCr in one compute pass, and queues each frame's download so the GPU finishes one frame while the next is decoded. On an Intel Alder Lake test node a 2-second 4K window takes 0.9–1.1 s in the helper instead of 1.7 s, and 1.75 s instead of 2.2 s with the hardware encoder (Profile 7 FEL); Profile 8 takes 2.1 s instead of 2.55 s, still short of real time there.
- Dolby Vision HDR10-E (server-processed HDR10) plays at every resolution. The processing helper decodes on the GPU (VA-API, mapped zero-copy into the renderer, with a software or host-copy fallback it reports) and converts to 10-bit Y'CbCr on the GPU. Reconstructed frames carry their frame duration and BT.2020 PQ colour description, every display-metadata version is accepted, and the 720p cap, the speed qualification, the Auto-only rule and the other silent gates are gone. Every decline after the Developer setting is named in the plan notes, and an explicitly chosen rung is no longer filtered by Auto's link evidence. Receipts and the effective-processing report record whether the window was GPU-decoded.
- Apple TV Meridian: choosing a different source from the navigation panel opens that source and focuses its library tools again.
- Apple Resume retries interrupted native seeks once and retains the saved position when preparation fails or the player closes.
- Restore Standard's native iPad/Apple TV tabs on iOS/tvOS 18 and later, full-screen TV details, and original TV Theater styling after Meridian changed the existing layouts. Theme choices and open navigation state remain independent of the layout; framework-owned tabs preserve fullscreen playback after switching destinations.

- Non-Dolby-Vision clients that support HLS are offered a segmented HDR10-base copy when Developer → DV processing is enabled, so the HLS processing path can apply HDR10-E instead of silently bypassing it with a progressive remux. Setting-off and progressive-only delivery remain unchanged; actual processing and any decline are reported by the HLS session.
- Continuous AVC fallback catalogs exclude rows outside H.264 High@5.0 at the source's measured cadence, including 2160p, instead of offering a family that fails at session creation. An unknown or nominal-only cadence offers no continuous family.

- Web playback title badges refresh when Dolby Vision processing evidence arrives
  or clears; HDR10-E and the FEL, RPU and DYN pills reflect the current applied
  operations, including per-shot metadata mapped into HDR10 by the server.

### Added

- Web player shows the Dolby Vision enhancement the server reports: FEL / RPU / DYN pills after the dynamic-range badge for what is active, and an Enhancement row in Playback info with one neutral line per enhancement explaining it or why it is unused. Processed-HDR10 pills appear only while a current HDR10-E report is held.

- Web Meridian layout and independent theme, with collapsible source navigation, responsive phone destinations and cinematic Home/detail presentation. Layout changes retain the current page, library controls and playback session.

### Fixed

- Apple preserves saved server/account pairing against launch overrides and
  unverified bootstrap failures; stale authentication completions cannot
  overwrite a newer server choice or login.
- Apple Auto retains its installed candidate after a proposal settles and
  rejects stale named successors before replacing a current preparation.
- Apple playback starts on devices without Picture in Picture support by
  settling repeated attachment to the same player layer.
- Apple Playback info reports the installed Auto rung after a prepared quality
  switch, so an encoded 720p stream no longer retains the original Remux label.

- GitHub macOS releases sign and notarize the complete install archive in a
  protected job before publication, retaining component hashes and the stapled
  app ticket. A single canonical WASM parser is shared by both native slices
  so host-specific floating-point folding cannot prevent universal assembly.
  Manual installers publish independently of in-app upgrade
  qualification; unqualified releases omit update metadata. Dry-run builds
  remain available without Apple credentials. Linux release smoke tests force
  reinstall before removal, preserve the missing-guard refusal, and retain
  package-manager diagnostics on failure.

## [0.7.0] — 2026-10-17

### Added

- **Navigation lists only switched-on sections.** Live TV, Recordings,
  Library channels and Shared libraries appear in the web (all three layouts),
  Android and Apple navigation only while their Settings switch is on. Any
  signed-in client reads the four switches from the new `GET /api/v1/features`;
  the pages stay reachable by link and show their own off state.
- **GitHub release downloads.** Each release tag, mirrored to the public
  GitHub repository, builds and publishes a GitHub release carrying `.deb`
  and `.rpm` server packages for x86_64 and arm64 (the `plurxd` systemd
  service under its own `plurx` user; Debian 12+, Ubuntu 24.04+, Fedora,
  RHEL 9+), a universal macOS archive that installs with `./install`, the
  Windows x64 archive, and `SHA256SUMS`. Every artifact is installed or run
  on its target system before the release is published. See
  docs/RELEASING.md "GitHub release downloads".
- **Jellyfin client compatibility (experimental, off by default).** Settings →
  Developer → *Allow Jellyfin clients* opens a Jellyfin facade, reachable by
  the server's address alone on Jellyfin's standard port 8096 or at
  `/jellyfin` on Plurx's port, for the pinned
  Infuse 8.5.6 and Jellyfin Android TV 0.19.10 clients: sign-in, movie and TV
  browsing, direct play with Range, native VOD over HLS (copy or encoded, with
  the fMP4 initialization prefix Infuse needs), subtitles, markers and watch
  progress that respects manual edits. Every play runs on the native media
  owners; nothing in it starts a second encoder, timer or background task.
  Mapped posters and backdrops answer without a login while the switch is on,
  and a direct-play link for one title works without a login header for up to
  24 hours (both approved for client parity; see docs/SECURITY.md). A
  compatibility login authenticates only `/jellyfin`. Saving the switch off
  ends every play negotiated under it. Physical client qualification is still
  open, so the switch stays in Developer. (#797)
- **The architecture review's implementation plans are on `main` (#793).**
  The effort branch `effort/architecture-review-2026-09-20` landed as one
  merge on 2026-10-04 and carries SQLite and replicated schema migrations
  that every node has since applied, so going back means a forward fix, not
  a revert. Most of it is internal; the changes an operator or viewer can
  notice are listed under *Changed* below. New here:
  - **A cluster clock guard, advisory by default.** Each voter measures its
    clock offset to every member and exports it on `/metrics`. Settings →
    Developer → *Cluster clock guard* → *Enforce the cluster clock guard*
    (default off) decides
    whether an unbounded clock refuses session takeover, the expired-session
    scan and membership changes (and turns `/readyz` 503 after two violating
    rounds); while off, the guard only counts what it
    would have refused in `plurx_cluster_clock_advisory_refusals_total`, and
    `plurx_cluster_clock_enforced` says which mode a node is in. See
    docs/OPERATIONS.md.
  - **Typed recovery for display-aware Auto (`route-v1`).** A client can say
    why it reopens a session (`link`, `encode`, `decode`, `hold` or
    `authority`) and report decoder failures; only an authenticated decoder
    failure changes which candidates Auto admits afterwards. Behind the two
    Auto Developer switches, both default off; the wire contract is in
    docs/API.md §7.4.

### Fixed

- **Docker publishes native HTTPS only when enabled.** The supported Docker
  startup targets derive the HTTPS mapping from the node's desired settings,
  including its configured port, and remove the generated mapping on disable.
  `PLURX_HTTPS_HOST_PORT` selects an independent host port when needed.

- **Consistent reads on a cluster no longer wait 40 ms each.** Every
  linearizable read opens a stream to each other voter to confirm leadership,
  and the accepting node wrote its handshake challenge behind Nagle, so each
  read stalled on the peer's delayed ACK. The Raft and API listeners now
  disable Nagle on accepted streams: a three-voter TLS cluster on loopback
  went from 44.0 ms to 1.7 ms per consistent read. A playback start makes
  roughly forty of them (decision, session create and their authentication),
  so this is about 1.6 s off every clustered start, and it applies to every
  other request as well. A node's reads speed up once the other voters run
  the build.
- **The web player stops covering a picture that is already moving.** The
  first proof of presentation after a stream attaches is now taken on the
  presented frames instead of on the next two half-second sampling ticks, so
  the "Preparing the stream" scrim clears, and HLS time-to-first-frame is
  stamped, about two frames after playback starts rather than 500 to
  1000 ms later. HLS `ttff` values reported by the web client fall by that
  amount from this build on.
- **Removing a path from a library removes its items.** Saving a library
  without one of its paths left everything under that path in the catalog.
  The only code that deleted catalog rows was the scan's vanished-file
  cleanup, which treats a missing file as a possible unmounted share and is
  bounded by `scan_prune_percent`; a removed path holding more than that share
  of the library was kept in full, and the library then had no recorded root
  identity, so no cleanup ran for it again. A removed path is now handled as
  the configuration change it is: the scan the edit queues removes every entry
  no configured path covers, and the items left empty, once it has walked the
  library's paths — so media moved to a path added in the same edit keeps its
  items and watch state, and a path it cannot read keeps the old entries until
  it can. That also clears what earlier removals left behind. A scan that
  started before an edit no longer records the old paths' root identity, which
  had made every later scan refuse cleanup as a mount mismatch.
- **A server that is still starting says so.** Between binding its port and
  finishing startup, the server answered every request with an empty `404`.
  That window is ~20 s on a standalone install and longer on a cluster node
  catching up. A browser saw a blank page, `/readyz` said "not found", and a
  client probing `/api/v1/server` could conclude there was no server there. It
  now answers `503 server_starting` with `Retry-After`, and browsers get a page
  that reloads itself once the server is up.
- **Station logos on the Apple and Android Live TV guides.** The web guide
  has drawn HDHomeRun's station artwork since 2026-10-03; the Apple TV, iOS
  and Android guides still showed only callsigns, because the rule that picks
  a channel's logo lived in the web page instead of the shared guide contract
  the three clients reproduce, so nothing asked the native clients for it.
  The rule is now `station_logo` in `tests/playback/live-tv-guide-cases.json`,
  answered identically by the web, Apple and Android reducers, and the native
  list rows, grid headers, programme details, picture badge and fullscreen
  identity draw the logo with the callsign as fallback. Native clients fetch
  the third-party artwork without the account token. The web applies the same
  textual rule, which is stricter than the browser's URL parser it replaced:
  an address with an underscore or non-ASCII host, or a space, now shows the
  callsign.
- **Web: Play after a long pause no longer pulls the picture back about a
  second.** A pause of 60 seconds or more is an Auto quality boundary; the
  web player resumed through a seek to the position Play was pressed at,
  and the Auto ask took about a second, so a retained route jumped back.
  It now asks for the route before seeking, and a retained route leaves the
  position alone. Web only. (#802)
- **Jellyfin clients get subtitles and can play.** Re-checking the `/jellyfin`
  facade against the J0 traces found that neither pinned client could finish
  a play: Infuse's own PlaybackInfo was refused (it names
  `DirectPlayProtocols`), and its direct and HLS requests were refused (it
  sends no `PlaySessionId` on direct play and lower-cases query names), Jellyfin for
  Android TV's HLS and subtitle requests carried no credential the facade
  accepted, every returned media URL doubled the `/jellyfin` base, and the
  subtitle route both clients request did not exist. Subtitles now follow each
  client's subtitle profile the way Jellyfin decides them (embedded in the
  file, or a VTT/SRT sidecar), returned URLs are base-relative and carry the
  compatibility login as `ApiKey` like Jellyfin's, and the missing contract
  routes answer (`System/Info`, `Users/Public`, session capabilities, `Ping`,
  `ActiveEncodings`, search hints, the newer played-items route, and an honest
  download refusal). `plurx_jellyfin_requests_total{route,outcome}` names any
  route a client asks for that the facade does not have. The switch stays in
  Developer until the physical client check passes.
- **A day of settled background work no longer stops every new job for a
  week.** The durable queue keeps finished jobs for seven days as receipts,
  and its 10,000-row bound counted them. On 2026-09-28 an embedding backfill
  and a subtitle sweep settled 10,000 jobs in seven hours; from then on every
  library scan, every targeted scan from Monarr and every artwork request was
  refused as `QueueFull` on three of four nodes, with five jobs actually
  running, and Monarr's health page showed every import as
  `plurx returned 500: internal server error`. Settled history now yields:
  admission evicts the oldest evictable settled rows when the table is at its
  bound, upkeep drains history from 9,000 rows so admission rarely has to,
  and the queue refuses for size only when nothing is evictable. Rows a
  pending waiter or a legacy fragment import still needs are never evicted;
  waiters keep their seven-day receipts, so under pressure a receipt can now
  outlive its job row. SQLite migration 85 and replicated schema 63 replace
  the enqueue and upkeep triggers. A refused admission on
  `POST /api/v1/scan` is now a 503 naming the refusal, so a caller retries
  instead of reading a crash that never happened.
- **Settled receipts yield too.** The same day of work left
  `background_job_waiters` at 11,947 of its 16,384-row bound, which counts
  settled receipts that only expired after seven days — the same refusal one
  table over, days away. Upkeep now compacts the oldest settled *internal*
  receipts a page per pass once the table is within eight pages of the bound;
  user-scoped and identity-retaining receipts (every fragment interest) keep
  their seven-day window, and a receipt whose job is still active is never
  touched. SQLite migration 86 and replicated schema 64 replace the upkeep
  trigger again.

- **The web watch view's menus and Playback info are no longer trapped in the
  picture, and the picture no longer scrolls over the header.** The player on
  the watch page outranked the sticky header and clipped everything to its
  own box, so a subtitle menu with thirty tracks lost its top half above the
  picture, the Playback info readout lost its bottom below it, and scrolling
  the page slid the picture over the navigation. The player now sits under
  the page's chrome and clips nothing: menus and the readout hang over the
  page as far as the viewport allows and scroll inside that, follow the
  picture as it scrolls, and stop under the header; the header paints over
  the picture as it does over the rest of the page.

- **A newer FFprobe describing an old scan no longer reads as a replaced
  file.** Starting an encoded session compares the catalog's scan with a fresh
  probe of the held source, and those two reports can come from different
  FFprobe builds. A scan that omits the derived `Dolby Digital Plus + Dolby
  Atmos` profile on an E-AC-3 track is now accepted against a report that
  carries it, in either direction, exactly as TrueHD already was; the two
  codecs share one table instead of two branches. Two reported profiles are
  still compared, so a real profile change still refuses, and every paired
  audio removal now requires the same explicit non-negative stream index on
  both sides. A refused comparison now names the normalized fields that
  disagreed — bounded to eight paths, with no values, pathnames or container
  tag text — in the refusal itself, and tells the operator to *reanalyze* the
  item rather than to rescan the library, which could never have worked: the
  scanner skips a file whose size and mtime are unchanged. Reanalyze is
  reachable on a healthy item under More actions, and Settings → Developer
  carries an advisory Source verification section that gates nothing.

### Changed

- **From the architecture effort (#793), on by default:**
  - **Sign-ins expire after 90 idle days.** A login token unused for the
    idle window stops authenticating (`auth.token_expiry_enabled`, absent is
    on; `auth.token_idle_days`, absent is 90). The idle clock starts when
    expiry takes effect, so upgrading signs nobody out at once.
  - **Bounded replica reads.** Followers answer eligible catalogue reads
    from their own replica when it is provably within the lag bound, and
    fall back to the leader otherwise; the web client echoes
    `X-Plurx-Read-After` after a watch-state write. Apple and Android send
    no echo, so their reads keep going to the authority.
  - **Software tone-mapping keeps the source's peak.** MaxCLL, MaxFALL and
    the mastering peak are retained through probe, and the CPU HDR→SDR chain
    applies an explicit peak before gamut conversion with error-diffusion
    dithering; playback info shows the peak and its provenance. Hardware
    tone-map graphs are unchanged.
  - **Stereo downmix is typed.** Audio is resolved separately from the
    picture's rung, encoded AAC is pinned to 48 kHz, and a typed stereo
    encode of a 5.1 or 7.1 source uses a Lo/Ro fold with a −4 dBFS limiter.
    Progressive untyped, legacy untyped and Live TV audio are unchanged.
  - **SDR master playlists can name their codecs — now off by default.**
    #793 shipped SDR masters carrying `CODECS` once the video is proven (a
    boot-time AVC qualification or the session's own `avc1` init) and the
    audio is known. The 2026-10-04 close-out puts that behind Settings →
    Developer → *Master playlist codecs* → *Print CODECS on SDR variants*
    (`playback_sdr_master_codecs`), **default off**, until the Apple TV and
    iPhone device check confirms every SDR variant is still offered; off
    serves the SDR master every client has played. HDR and Dolby Vision
    masters are unchanged either way. See docs/OPERATIONS.md.
  - **Raft snapshots are copied off the writer.** The snapshot cut stays on
    the writer; the copy runs beside it, behind a storage admission check
    (vendored hiqlite patch 22). No switch.
  - **Release builds use profile C.** `lto = "thin"`, line-table debug info
    and packed split debug info; every image ships `plurxd.dwp` and
    `plurx-cluster-check.dwp` beside the executables in `/usr/local/bin`.
- **The web watch view shows the title's facts and its chapters instead of
  hiding them.** Once a movie or episode is playing on the page, the media
  ledger — video, audio tracks, subtitle tracks, delivery mode, file — is
  beside the picture (or under it in the Larger state) instead of behind a
  "Title details" button, and the audio and subtitle chips switch tracks
  through the same calls the player's menus use. Chapters are a rail under
  the picture: a proportional ruler with the playhead across it and a strip
  of thumbnails, collapsible to one line that keeps the ruler. Audio and
  subtitle rows fold to the selected track and a count, so a file with a
  dozen tracks does not grow the panel past the picture. The page-level
  "Close player" button is gone; the player bar's ✕ is the one Close, and
  the heading is the item page's breadcrumb. Folds and the player size are
  remembered per browser. [docs/clients/WATCH-VIEW-LAYOUT.md](docs/clients/WATCH-VIEW-LAYOUT.md).

### Added

- **Chapter thumbnails, made on request.** `GET /api/v1/files/{id}/chapters/{n}/thumb`
  answers a 320 px JPEG of the chapter, extracted by one ffmpeg seek the
  first time a watch page asks and kept under the runtime cache keyed by the
  file's identity. At most two extractions run at once, each bounded to
  15 s; nothing runs for a film nobody opens, and there is no library sweep.
  Settings → Developer → Chapter thumbnails is the switch (`chapter_thumbnails`,
  on by default) with advisory rows: ffmpeg present, cache room, and what
  this process has extracted, served, failed and has running now.

- **`make install` installs the server as a service in one command on every
  platform it runs on.** `make install` detects the host and hands off to
  `deploy/install`: a sandboxed systemd unit with a dedicated `plurx` user on
  Linux, a LaunchAgent in the login session on macOS (so VideoToolbox stays
  available), or the native Windows service through `deploy\install.ps1`.
  `make install-docker` makes the first Compose run one command by writing
  `deploy/.env` and the override file from their examples and creating the
  data directory before `make docker-up`; `make install-binary` puts `plurxd`
  on `PATH` with no service. Every path builds the same `--locked` release
  binary (or installs a prebuilt one with `INSTALL_FLAGS=--binary`), installs
  ffmpeg with the platform's package manager when it is missing, runs the
  privileged steps and only those through sudo, and ends by waiting for
  `/readyz` and printing the version the server reports rather than claiming
  success. Running it again upgrades in place, stopping a running service
  before its binary is replaced and never overwriting a unit or plist the
  operator has edited; `make uninstall` removes the service and keeps data
  and configuration. `tests/operations/test_install.py` executes each path
  against stubbed host tools and asserts on the calls and the files written,
  including that an install whose server never answers `/readyz` fails and
  names the log, and that the rendered launchd plist parses with the real
  home and tool paths in it.
- **plurx records from the tuner, and tells you before a programme starts.**
  Every guide cell on web, Apple and Android now offers Record, Record series
  and Remind me beside Watch. The owner node writes the tuner's bytes straight
  to a `.ts` file under the DVR root with a sidecar of guide metadata — no
  encoder, no FFmpeg process, because `/auto/v{n}` is already a
  single-programme transport stream — and the file becomes an item in a new
  `recordings` library that any node serves through the ordinary playback
  path. Back-to-back airings on one channel share a single tuner connection
  and produce two files, so recording the programme before yours does not cost
  a second tuner. A reminder reaches an overlay on every open client, a local
  notification on a phone, and one webhook POST; the reminder loop needs
  neither a tuner nor the recording switch, so reminders work with both turned
  off. A viewer refused a tuner is told which recordings hold them and offered
  a way to stop one, and their own idle session is released first so they are
  never told a recording took a tuner they were holding themselves. Sixteen
  `/api/v1/dvr/*` routes, an advisory Developer card that gates nothing, and
  `dvr.enabled` as a plain setting.

- **The programme guide survives a restart, and reaches a fortnight ahead.**
  The owner's copy is written to `cache_dir/live-tv/guide.json` and keeps the
  age it already had when it was loaded, so a restarted server serves the grid
  it had rather than "unavailable" for up to twenty minutes. The refresh loop
  now wakes when a lineup arrives, when settings are saved and when serving
  authority changes, instead of only on its own timer, and every guide
  document says when the owner next intends to refresh. The look-ahead ceiling
  rises from 72 hours to 336, filled across refreshes and revalidated a day at
  a time, and programmes carry the series and programme identifiers a
  recording rule matches on.

### Fixed

- **The Activity page's recording-attention rows load again on a cluster.**
  `GET /api/v1/dvr/attention` answered 500 on every replicated store because
  the Hiqlite page statement named its keyset placeholders out of order and
  Hiqlite binds `$N` by first appearance; SQLite did not care, so only cluster
  nodes saw it. The statement is assembled in bound order now and the
  placeholder census test holds it there.

- **CI runners stop filling up, because every cache path is bounded now.** A
  Forgejo runner serves `actions/cache` from a directory of its own, and
  `forgejo-runner` 13.1.0 evicts nothing from it — no size cap, no TTL, no
  garbage collection, as its own `generate-config` shows. This repository had
  a complete bounded alternative for both the Cargo cache and BuildKit state,
  and both were gated on `persistent-eligible: true` together with
  `CI_EXECUTION_MODE` being `shadow` or `accelerated`. That variable has never
  been set here, so the condition was false on every job, every job took the
  unbounded branch, and the fleet accumulated ~167 G of cache blobs nothing
  would ever delete: 118 entries and 41 G on `gha-lab6-general-01` alone, all
  three days old, on a 78 G disk. Runners then failed jobs the way a full
  runner does — `ld terminated with signal 7 [Bus error]`, which reads as a
  miscompile. A bound a configuration variable can switch off is not a bound,
  so the inputs are gone: a self-hosted runner takes the bounded runner-local
  Cargo cache and the named BuildKit builder, always, and a hosted runner takes
  the hosted service, which evicts on its own. The reserve those pruners keep
  free is now a share of the filesystem rather than a flat 100 GiB, which on
  the 78-97 GB runner guests was larger than the whole volume and could never
  be satisfied — so the pruner deleted every cache it was allowed to and failed
  the job regardless. What no job can bound is reported instead of guessed:
  `scripts/ci-runner-cache-audit` prints the cache server's size and entry
  count into every Cargo lane's summary and warns, by runner name, past 20 G.
  [docs/ci/RUNNER-DISK.md](docs/ci/RUNNER-DISK.md) is the operator's copy.

- **A Compose deploy no longer refuses over a number nobody was told to
  maintain.** The readiness grace and the snapshot deadline are one budget, and
  the preflight has always refused a grace too short to cover it. But the
  deadline is commonly set in a bind-mounted production `plurx.toml` — a file
  `deploy/.env` has no reason to mention — so the two halves of the pair sat in
  different files on different machines, nothing linked them, and the first
  report of a mismatch was a refused deploy on the box: a node running with
  `install_snapshot_timeout_secs = 1200` and the tracked five-minute grace
  could not be deployed at all until somebody worked out that 1,335 belonged in
  `.env`. `make docker-up` now derives the grace from the same resolved
  deadline the refusal is computed from, and applies the period it proved, so
  an unset variable is always the right number instead of one to keep in step.
  Whether anybody chose a grace is answered by Compose rather than by a second
  reading of `deploy/.env`: any resolved value other than the tracked default is
  used exactly as resolved, and refused by name if it is too short. A
  deliberately short grace surfaces a build that can never become ready, so
  deriving is only ever for the value nobody chose.
- **A read-only cluster member can do the work it was admitted for.** Two
  arithmetic guards asked whether the local node was a voter by *assuming* it
  was. `remote_rollout_ready` required `voter_count == peers.len() + 1`, and
  `activity_peers` excludes this node and filters to voters — so on a learner
  that compares `n` against `n + 1` and is false for every roster size. A
  learner therefore answered `503` to every delegated media-session start and
  could never place one itself, which is why a healthy learner shows zero
  active streams; the shared-cache canary refused for the same reason, so a
  learner never published a verified cache root. Both now count the voters this
  node can actually see. The local-only canary branch keys on having no peer to
  probe rather than on a voter count, which is what it always meant.
- **Peer hydration of a fragment index reaches a learner.**
  `fragment_index_cluster` hydrates from `media_peers()`, which deliberately
  includes learners, but `/internal/media/fragment-index/{key}` was missing
  from the learner route matrix — so every hydration aimed at a learner was
  refused `503 learner_route_ineligible` before its handler ran. The matrix
  admits exactly one key segment; the handler still validates the key.
- **A read-only cluster member answers the internal peer surface again, and the
  Cluster panel stops calling it unreachable.** Every internal peer proof is
  verified by one shared authority check, and that check required a committed
  *voter* at both ends. A learner therefore refused every signed peer request
  with 401 — its own operations-status answer to the Cluster panel, and every
  media-session relay, control and abort a learner ingress originated — and
  every voter refused the learner's. The predicate is now member-scoped for the
  internal peer routes, which is what
  `docs/cluster/MEMBERSHIP-CREDENTIAL-SPLIT-PLAN.md` §2 specified: the committed-voter
  predicate belongs to membership mutation alone. Activity aggregation is
  unchanged and stays voter-only at both ends, because its peer directory never
  names a learner. The cluster-check learner scenario now sends an internal
  proof in both directions and fails on the old predicate.
- **The cluster fan-out no longer reports a node that answered as
  unreachable.** A non-success response was collapsed into `unreachable`
  alongside a dead socket, so a refused proof reached the operator as a dead
  machine — on a card that was, one row above, showing a fresh heartbeat and
  zero apply lag. 401 and 403 are now `refused` and any other non-success
  status is `http_error`, matching the split the activity fan-out already drew.
- **Every "not observed" reason on the Cluster panel is a sentence.** The
  reason codes reached the operator as their raw identifiers with the
  underscores swapped for spaces, so the commonest one printed the single word
  "unreachable". Each code now says what happened and what it implies about the
  machine — a refusal is proof the node is up — and a test reads the
  aggregator's error classes out of the Rust source so a new one cannot ship
  without a sentence. `tests/web/cluster-membership.test.js` joins the
  `web-check` target as well as the validation runner's `web-membership`
  check, so a web change reaches it without knowing its name.

### Added

- **A janitor that bounds the one CI cache no job can reach.**
  `deploy/runner-janitor/` installs a script, a systemd unit and an hourly
  timer on a runner host with one command. Each pass reads every
  `forgejo-runner*.service`'s own `config.yml` for its `cache.dir` and, when
  that directory is over a 20 G budget or its filesystem is under the 20 %
  reserve, stops the runner, deletes the directory whole, and starts the runner
  again — whole, because `bolt.db` is the only thing that knows which blob
  belongs to which key, and removing a blob without its row promises the next
  job an entry it cannot download. Docker is pruned only if the disk is still
  short, and only of stopped containers, images unused for two weeks and build
  cache over a week old, because the named `plurx-<runner>` builders are kept
  warm deliberately. It never resets a runner that is working (idle is "the
  unit's cgroup holds nothing but the daemon", which needs no API token), never
  leaves a runner stopped (the restart is on a `RETURN` trap), and refuses any
  `cache.dir` that is not a runner root ending in `cache` and holding
  `bolt.db`. Every pass writes what it decided to the journal and to
  `/var/lib/plurx-ci-janitor/last-run.json`, with `over_budget` and `reset`
  counted separately so a runner that is never idle enough to reset is visible
  instead of silently skipped. All three invariants are mutation-proven in
  `tests/operations/test_ci_janitor.py`. `deploy/runner-janitor/macos/` is the
  same thing for the Apple runner, which has no systemd — and where the idle
  check is not a courtesy but the whole safety mechanism, because
  `launchctl bootout` does not drain a running job the way `systemctl stop`
  does, so it additionally requires the work root to have been quiet for two
  minutes. Verified on the machine: unload, reset, load, and the runner back
  `idle` in Forgejo twenty seconds later.

### Changed

- **The web item page is the original one again.** Movies, series, seasons and
  episodes render through each layout's own item body: the poster panel, one
  row of badge chips, the open facts panel with audio and subtitle chips, the
  pre-play pickers and the Content analysis box. The shared "viewing" page that
  the September usability revision introduced and the library-page revision
  recomposed — version selector, four header badges, the English-availability
  line, the Download button, collapsible searchable track lists and the series
  "Next episode" panel — is gone from the web client. Home had already gone
  back; the grid and rail poster cards never changed. The native item pages
  keep their current design.

- **`docs/` has a landing page, and 144 of its 161 root files now live in a
  subject folder.** Everything written about one piece of work — the plan, its
  reviews, the handoffs, the status tracker, the diagnoses — sits together in
  `docs/playback-control/`, `streaming/`, `cluster/`, `clients/`,
  `performance/`, `ci/`, `features/`, `reviews/` or `archive/`, leaving the
  eighteen maintained reference documents alone at the root where the README's
  reading path expects them. [docs/README.md](docs/README.md) is the index:
  every file, the question it answers, and whether it is live, open, built or
  done. Nothing was deleted and no document's content changed; every reference
  to a moved path — in prose, in source comments, in `validation/points.toml`
  globs and in CI workflows — was rewritten with it, and
  `tests/operations/test_docs_index.py` now fails the build if a document is
  added or moved without the index following, or if any link in the repo
  points at a `docs/` path that does not exist.

- **Activity's Now playing row reads as a card, not a sentence.** The Stream
  cell used to print every session fact it had as one " · "-joined run-on —
  lease, demand, position in raw seconds, sequence numbers, produced-ahead,
  target, then "held (time) · 6 suspends" somewhere near the end. It now
  leads with a state pill (Active · Holding with its reason · Behind with the
  deficit · Starting · Paused · Client stalled · Producer failed · Lease
  expired), then a strip of named meters under the labels the player's own
  info panel uses — Position as a clock, Server ahead, Demand window against
  its target with a fill bar, Client runway, Suspends, Delivery rate with the
  bytes so far — and puts the lease mechanics and every sequence number
  behind a "Technical details" disclosure that stays open, and keeps its
  keyboard focus, across the 4-second repaint. Direct plays and remuxes show
  their headline and delivery rate and invent no state. The rung and encoder
  now come from the session row, which is where the server actually puts
  them; the old cell read them off the delivery, which carries neither.
  `tests/web/activity-node-names.test.js` paints every state through the
  shipped painter.

- **Settings is reorganised: one route per section, a grouped rail, one Save
  per card.** Every section is addressable (`#/settings/playback`; the bare
  `#/settings` and the older `#/admin` land on the last section visited), so
  the back button walks between sections and a link can name one. The rail
  groups sections by who acts on them — Content (Libraries, Metadata),
  Playback (Playback, Analysis), Server (Maintenance, Users, System, Cluster),
  Outside (Integrations) — and collapses to a chip strip on narrow screens.
  A new **Maintenance** section gathers the scheduled jobs, pre-transcoding,
  telemetry retention and Dolby Vision on-disk conversion that used to sit
  under Libraries; a new **Integrations** section holds Trakt and Curator, so
  Metadata is only the TMDB and OMDb providers. Libraries keeps a table that
  only reports — a library's schedule and Dolby Vision mode open in a drawer
  under its row, and Add library is a drawer from the header. Playback is
  three cards with three Saves (defaults for every player, streaming, this
  browser only) instead of one page-wide Save; every card's Save wakes only
  when something in that card changes. Users adds and resets passwords
  through the same drawer, replacing the two `prompt()` dialogs. The three
  unnamed viewer popovers (layout+theme, light/dark, poster size) are one
  **Appearance** menu, named as the mobile apps name it.
- **The mobile Settings screens agree with each other.** iOS/tvOS and
  Android run the same section order — Playback, Downloads, Appearance,
  Account, About — with the same labels (Poster size, Home layout, Skip
  intros and credits). Apple gains the **Quality** and **Skip intros and
  credits** preferences Android had; Android gains Apple's **Subtitle
  switching** (Instant / After a short pause) and the two-row Account layout
  with Sign out last.

### Added

- **Live TV says what is on, and the picture follows you.** The Live TV page is
  a real channel list and a real half-hour grid behind one switch, on the web,
  iOS, tvOS, Android and Android TV. A channel row carries the network chip,
  the number and callsign, the programme on now with a bar running to its end,
  and what is next; the grid draws a red now line and says where the data ends.
  Programme data comes from the HDHomeRun's own guide service by default, or
  from an XMLTV document an administrator configures, and it is read-only —
  there is no DVR behind it, so a future cell has details and nothing else.
  Every guide state is *rendered*: off, empty, stale and erroring all leave a
  working page and a tunable channel, because the channel list and the session
  start never consult guide state and never wait on a guide fetch.

  Leaving the page with a channel playing now docks the picture rather than
  tearing it down, fullscreen is a surface with a neighbour strip and a
  four-second auto-hide rather than a bare video element, and native
  picture-in-picture works on all three platforms. The rules that own a
  physical tuner were narrowed rather than removed: the keepalive, the status
  poll and the thirty-second no-progress release run for as long as a lease is
  held — docked and in picture-in-picture included — and every release path
  asks whether picture-in-picture is running before it drops the tuner.

  The credential policy changed by exactly one clause: the owner node reads the
  device's `DeviceAuth` fresh at each refresh, sends it to the guide host over
  TLS, and forgets it. It is never stored, logged, relayed or returned, and
  only the owner ever holds it — the guide *result* is what other nodes relay.

- **One routing table now says what every player does with a press.**
  `docs/clients/UI-NAVIGATION-AUDIT.md` records why the tvOS, Android, and web players
  diverged — a hidden-chrome directional press that seeks before it reveals, a
  seek bar that shares a row with the buttons and treats horizontal input as
  a seek, three auto-hide state machines, and a different Back precedence per
  client — with every claim anchored to `18886477`.
  `docs/clients/PLAYER-INPUT-CONTRACT.md` is the rule the three players will be tested against: state
  × input → outcome per surface, rendered from
  `tests/playback/player-input-contract.json` by `scripts/player-contract-table`
  and held identical by `tests/playback/player-input-contract.test.js` under
  `make web-check`. The rulings it encodes: hidden chrome reveals and never
  seeks; the 10-foot seek bar is its own row with preview-then-commit; the
  ±30 s vertical seek is gone. `docs/clients/PLAYER-INPUT-CONTRACT-PLAN.md` sequences
  the client work (web, Android, Apple, then a validation fence that keeps key
  handling in one adapter file per client). No player behaviour changes in
  this entry.
- **The noirr fleet can build plurxd once and pull the same stamped image on
  every voter.** Compose accepts `PLURX_IMAGE` while retaining its source-build
  default, and `scripts/registry-push` publishes both `latest` and an immutable
  `sha-<12hex>` rollback tag to the LAN Forgejo registry. The deployment and
  operations guides cover authentication, serial restart discipline, rollback,
  registry retention, and the local `--build` fallback when lab3 is down.

### Changed

- **M1 / web (#795):** the browser player now routes every contract input
  through the shared table, gives the timeline its own preview-then-commit row,
  restores focus across the modal and menus, uses the four-second hide rule,
  and renders playback information from the shared field list.
- **M2 / Android (#797):** streaming and offline players now share a pure
  reducer, one key adapter, the custom timeline row, remembered focus, trapped
  panels, and the same playback-information fields on phone and ten-foot
  surfaces.
- **M3 / Apple (#799):** iOS and tvOS now route through the same reducer,
  preview timeline movement before one committed seek, preserve focus and
  playback through remote commands, and render one Standard/Debug field list.
- **M4 / fence and fold (#810):** validation now rejects player key handling
  outside the three adapters and verifies both native fixture resources remain
  wired; web and Apple place playback preferences in Settings in the shared
  transport order.

## [0.3.0] — 2026-08-31

### Added

- **Exact intro and credits markers, with a queue you can watch.** Skipping an
  intro used to mean trusting whatever chapter marks the file shipped with,
  which for most libraries is nothing at all. Analysis now records exact
  timeline annotations per file, each carrying its provenance and a confidence
  number, so a marker that came from a container's own chapters and one a
  detector proposed are distinguishable rather than equally authoritative. Web,
  Apple and Android read them the same way.

  An annotation can be corrected by hand — `PUT` and `DELETE` on
  `/api/v1/files/{id}/timeline-annotations/{kind}` — and a manual override wins
  over anything derived, permanently, because a person who has watched the
  episode is a better authority than a heuristic and should not have to win the
  argument twice. Overrides carry their own revision, so a later re-analysis
  cannot silently undo one.

  The work behind them is visible instead of implied:
  `/api/v1/analysis/jobs` lists what is queued and what is running, with the
  node's hostname rather than its id, and `plurx_analysis_queue_depth` plus the
  lifecycle counters make the backlog readable from a dashboard.
  Force-analysis controls let an operator push a specific file to the front
  rather than waiting for the sweep.

  **Detection itself is not in this release.** Nothing here decides where an
  intro *is*; it stores, corrects, serves and queues annotations, and the
  detectors that propose them are gated on evaluation work that has not been
  done. A library with no chapter marks will show no markers, and that is the
  expected behaviour rather than a fault.

- **Dolby Vision Profile 7 files play on Profile 8.1 hardware.** Profile 7
  carries an enhancement layer most client hardware cannot use, so those files
  either fell back to SDR or refused. The server now converts Profile 7 to 8.1
  in the copy session, after the muxer, and reports which profile the bytes
  actually carry rather than deriving it from a display label. The Dolby Vision
  configuration — profile, level, base-layer compatibility, and whether an
  enhancement layer and an RPU are present — is stored as columns on `files`
  and backfilled from probe data already on each row, so an existing library
  gains them without a re-scan.

  Conversion is on by default and cluster-wide. `PLURX_DV_CONVERT=0` (or `OFF`)
  turns it off for the whole cluster, not one node — a per-node switch would
  mean a file that plays or does not depending on which machine answered.

- **Activity and Content analysis name the node instead of its id.** The Node column
  printed a raw UUID, which is stable and recognizes nothing — an operator
  could not tell which machine was serving the stream, the only question that
  column exists to answer. The roster has known every node's short hostname
  since the cluster page learned to lead with it; the activity read now asks
  for it. The name leads the cell and the id keeps its place underneath, so it
  stays selectable and readable aloud rather than retreating into a tooltip.
  The "Activity is incomplete" banner names the node that did not answer the
  same way. `GET /api/v1/activity/detail` carries the names as one
  `node_hostnames` map, admin-only — `GET /api/v1/cluster/nodes` is admin-only,
  and this page must not become the one place a household member can read the
  fleet's machine names. A household member, or a roster read that fails, gets
  the id the page has always shown.

  The Content analysis workspace printed the same UUIDs in three places — the
  Node column, the Technical details grid, and the Copy details text an
  operator pastes into a support question — and now leads with the name in all
  three. Its shape differs: that row is already four lines deep and carries a
  disclosure, so the column shows the name alone and the id keeps a labelled
  line inside the details, where it stays selectable and reaches the clipboard.
  `GET /api/v1/analysis/jobs` carries the names unconditionally, since every
  reader of that route is already an administrator.

- **The Dolby Vision configuration record is stored as columns.** The profile
  used to live only inside the human display label, and everything that needed
  it read a number back out of that string — so a scan that saw a Dolby Vision
  codec tag but no configuration record wrote the bare "Dolby Vision", which
  parses to no profile at all and left the file unclaimable by every client.
  `files` now carries the profile, level, base-layer compatibility, and whether
  an enhancement layer and an RPU are present, on both store backends; the
  label is derived from them. A bounded background pass fills the columns in
  from probe data already stored on each row, so an existing library gains them
  without a re-scan, and rewrites a label only where it would actually change.
  `/decision` and the file listing report the profile as a number.

### Changed

- **The server decides how playback recovers; the player no longer guesses.**
  Web, Apple and Android each carried their own reopen and watchdog paths, so
  three codebases held three opinions about when a stall was worth abandoning a
  stream for, and none of them could see what the server knew. Every recovery
  owner on all three clients now asks first and acts on the answer: hold, retry
  after a stated delay, or stop.

  A `terminal` verdict is scoped to the recipe, not to the source. It says that
  retrying *this delivery, unchanged* cannot succeed — not that the file is
  unplayable — so it rules out only the retry that would re-prepare the
  identical recipe, and a client may still step down to one the hardware can
  take. Transport failures are never terminal; a dropped connection is not a
  statement about the media.

  Nothing about this changes what a working stream does. It changes what a
  failing one does, and it makes that behaviour one thing that can be corrected
  in one place.

### Fixed

- **The web player's control reporter never completed a single exchange.** It
  stored `setTimeout` on an object and called it as a method. Every browser
  brand-checks the receiver of a `WindowTimers` method, so that call threw
  `TypeError: Illegal invocation` on the first scheduled tick and the web
  control plane completed exactly zero exchanges on real hardware — while every
  unit test passed, because Node does not brand-check and the suite injected its
  own timer in every case, never once exercising the default.

  The fix wraps both timers in closures. A new CI gate drives the real module in
  real Chromium and demands two complete exchanges rather than one: the defect
  killed the first, so a regression in scheduling would have shown up only in
  the second.

## [0.2.8] — 2026-08-30

### Added

- **The Cluster tab's Maintenance section is an operations rail.** Every action
  the screen can take is listed with its precondition already evaluated and
  marked Ready, Blocked or Permanent, so a refusal is readable while deciding
  instead of arriving as a paragraph after the click. A blocked row names the
  preflight that failed — a learner caught up but short of the voter storage
  reserve, an election with no caught-up follower, a voter removal below the
  three voters the server requires, a lifecycle change already in flight on a
  named node, a recovery that has locked membership. A blocked maintenance row
  reports the blocker the preflight returned rather than a plausible one. The rail reports the conditions the endpoints already enforce and
  widens none of them; the two it cannot see from the roster, offline work
  owned by a node and a mid-upgrade fence, are still answered by the server and
  land in Troubleshooting. Adding a node and leaving the cluster are expansions
  of the rows that decide them, so a credential shown exactly once has exactly
  one surface.

- **The Cluster tab keeps its readings current while it is open.** The direct
  all-voter status behind every rail verdict, every node card's Operations
  group, and the replicated database ledger was collected once when the tab
  opened and never again unless a button asked for it, so a rail whose promise
  is "read the refusal before you click" could be reading a nine-minute-old
  sample. It is now collected at most every fifteen seconds while the tab is
  visible — it probes every voter, so it is deliberately not a two-second
  reading, and a slow probe is never stacked behind itself. A collection is not
  a redraw: the panel repaints only when something it shows has changed, ages
  excluded, and a repaint restores the roster's scroll position and any open
  WAL/snapshot drill-downs. Between repaints the Reading age row is patched in
  place, because the row whose only job is freshness must not itself go stale.

### Changed

- **The Cluster tab stops moving while you use it.** Opening a node card moved
  every section below it by as much as 1259px on a four-node cluster, and the
  store's column ran that much shorter than the machines'. The node list is now
  a fixed-height scroller on windows with room for one, so expanding and
  collapsing changes what is inside the list and nothing else on the page. Its
  height is the list's own collapsed height capped by the window, so a
  collapsed roster is not left sitting above an empty box; below three nodes it
  keeps its natural height. The restart-readiness verdict moved
  under the roster, because it names one of those machines.

- **The cluster panel's model is a served file with its own tests.** Roughly
  2,700 lines of cluster logic lived inline in the app shell, and the suite
  reached them by slicing that file at each function declaration. The quorum
  arithmetic, the state banner's sentences, the refusal catalogue, the direct
  status readers, the rail's rows and preconditions, and the database ledger
  now live in `cluster-panel.js`, served like `playback-policy.js` and required
  directly by the tests. The extraction itself changed no behaviour — most of
  the moved functions are byte-identical to what shipped inline, and the rest
  differed only by taking the shell's escaping, formatting and storage handles
  as arguments instead of reaching for them; the behaviour changes above were
  made on top of that boundary, in their own commits.

- **The Cluster tab is laid out around its two components.** The replicated
  database had no section of its own: watch state was one run-on sentence
  wedged between the node cards, and the rest of the store's readings were
  either inside a node's evidence or only in `/metrics`. **Replicated
  database** is now its own section reporting the health verdict, the elected
  leader and term, the quorum-confirmed commit watermark against this node's
  applied index, apply lag, distance behind, last observed convergence,
  snapshot and WAL health, the active protocol range, and how old those
  readings are — all from projections the panel already fetched, with no new
  endpoint and no new measurement. **Cluster nodes** sits beside it,
  **Maintenance** collects the restart-readiness verdict and the operations
  rail, and **Troubleshooting** collects the cluster log, the
  quorum and sample readings, and the last refusal behind one tab strip.
  Missing readings say `unknown` rather than borrowing a neighbouring field, a
  proven-unavailable store says so instead, and a machine that is not in a
  cluster gets the short version of the tab rather than a roster, a
  restart-safety verdict and a ledger of unknowns for a Raft it does not run.

- **The Cluster tab remembers what you folded.** The database section and each
  node card fold; a folded database keeps its health pill and a one-line
  summary, so folding hides the detail and never the verdict. The state is
  kept in that browser and nowhere else, keyed by node id rather than by row,
  so a node leaving the cluster cannot collapse whichever card takes its
  place. A browser with site data blocked gets the shipped defaults.

- **Watch state is reported once.** The System tab's Server card no longer
  carries a second copy of the replication sentence; the Cluster tab is the
  only surface that reports watch-state durability, so there is no second
  reading to go stale against the first.

### Added

- **Cluster nodes now have reversible, restart-safe maintenance mode.** An
  admin can fence one node from new HTTP work, media placement, readiness, and
  cluster-wide singleton jobs without removing it from Raft membership.
  Leaders hand off first, the target acknowledges only after its local fence
  is active, existing media sessions drain, and resume is refused until the
  node is reachable and caught up. Rolling maintenance is refused for a
  two-voter cluster because restarting either voter would lose quorum. A
  separate force-election operation asks a caught-up voter to campaign and
  waits for a stable result; it works for a leaderless reachable majority but
  never bypasses quorum.

- **The Cluster tab now has an explicit recovery workspace.** Health summary,
  node cards, reversible operations, permanent membership changes, and
  diagnostics are separate surfaces. Lost quorum names the original voters to
  restore, offers a preservation checklist and privacy-safe diagnostic export,
  disables force election, and states that permanent-majority force
  reconfiguration is unsupported instead of presenting an unsafe recovery
  button.

- **The web player adopts the film-addressed VOD presentation (milestone
  M4).** Every web HLS session now declares `presentation:"vod"` and an
  8-second server block budget from one client contract whose explicit
  10-second hls.js first-byte timeout leaves the measured two-second response
  margin. Fragment retries span the server's 30-second producer deadline, so a
  slow materialization ends as the server's typed failure rather than a raw
  browser timeout. VOD sessions seek on their immutable film timeline without
  opening a replacement session or running the live-playlist keeper, survive a
  paused browser, expose materialization/working-set health through the normal
  HLS status URL, and can carry native WebVTT renditions through the existing
  multivariant HLS path. Settings → Playback now owns the server opt-in, index
  interval, working-set budget, and producer deadline. The later VOD-only
  cutover supersedes this milestone's original default-off fallback behavior.
  The named `playback-lab`
  `vod` suite makes steady playback, a 20-seek same-session storm, zero keeper
  fires, zero replacement creates, and suspend/resume executable contracts.

- **The VOD presentation serves (milestone M3).** A session created with
  `presentation:"vod"` while the new `playback.vod_presentation` setting is on
  is a film, not a broadcast: its playlist is rendered once from the stored
  segment plan — `PLAYLIST-TYPE:VOD`, every segment named, `ENDLIST` from the
  first byte — and never changes for the session's life. Segments materialize
  just-in-time behind blocking GETs with the plan's three-outcome contract: a
  materialized segment serves immutably (strong ETag, `immutable`
  cache-control, byte ranges), a planned one blocks up to a hard deadline
  (client-declared `block_budget_secs`, clamped by
  `playback.vod_block_budget_secs`) and then answers a typed `segment_pending`
  503, and an unknown name is the only 404 left. Production is driven by the
  M2 scheduler/executor pair against real producer children — suspend on the
  ahead window, reposition on a far seek, reclaim when idle — cutting on the
  plan's own boundaries and enforcing the rendition's init identity before a
  byte is written. Renditions live beside the persistent caches under a
  node-wide working-set budget (`playback.vod_working_set_bytes`, never zero),
  evict coldest-first without ever taking a reader's window, admit into the
  copy cache when they complete (`reserve → fsync → complete`, budgeted by
  `cache.max_gb`), and adopt their own directories back after a restart — a
  reaped session resurrects from its durable route while that route is live,
  and every terminal cause (DELETE, supersession, admin stop, revocation,
  file replacement) answers a typed 410 and never resurrects. Everything is
  initially shipped double-opt-in. The later VOD-only cutover replaces that
  rollout seam with typed refusals and a default-on session-creation contract.

### Changed

- **HLS is VOD-only and fails closed.** Omitted or explicit VOD presentation
  now enters the immutable film-addressed engine; an explicit live request is
  gone, and every VOD prerequisite failure is returned as a stable typed
  refusal rather than starting a growing EVENT/sliding playlist. The setting
  defaults on and is now a maintenance kill switch, fragment indexing defaults
  to 15 minutes, cluster workers accept and return only VOD sessions, and web,
  Apple, and Android all send and verify the VOD contract. Progressive direct
  play/remux is unchanged. The former live-start implementation remains only
  in its regression-test build so existing short-SHA history anchors survive.

- **Playback info is a top-right ledger on every client.** The panel anchored
  to a different place in each mode and laid its sections out by measured
  height, so the reading order was a side effect of how long the values
  happened to be and shifted while it was open; sentence-shaped values such as
  the transcode reason sat in the grid and stretched their column, which is
  what left the ragged gaps between sections. Mini, Standard and Debug now all
  anchor to the top-right corner — the only corner clear of the transport bar
  and the subtitle band on every surface — so changing mode grows the block
  downward from a fixed point instead of moving it. Standard and Debug lay out
  two fixed columns, the media chain on the left and the delivery chain on the
  right; a row's column is a property of the row and never of its value, so
  nothing migrates under the reader's eye on the refresh tick. Sentences move
  to a notes strip grouped by the section they came from, sections align as a
  unit with tabular figures where the values are quantities, and Mini collapses
  to a single line. On Apple TV the full Debug set now fits without scrolling,
  and every section and the notes strip are focusable so the fallback is
  reachable by remote — Debug also takes initial focus on Done, which it never
  did before. On Android the panel sits inside the safe drawing area, so a
  display cutout in landscape can no longer clip it, and a section renders only
  when it has a row, which retires the empty SOURCE and NETWORK headings that
  appeared on direct play.

### Added

- **A node that dies mid-film no longer ends the stream.** When an HLS owner's
  replicated lease expires, an eligible survivor reproduces that exact session
  behind the same capability URL: the player's address does not change, so
  nothing about the client has to know a failover happened. Owners publish
  their produced and fetched frontiers in the two-second liveness batch they
  already send, and a successor resumes one complete segment behind the last
  frontier the client actually reached. Only a node that can prove it has the
  same source revision and can build the same pipeline may claim, and the
  replicated compare-and-swap admits exactly one of them — losers stop the
  worker they had speculatively started. The replacement advertises one HLS
  discontinuity, an init object named for its own ownership epoch so it can
  never overwrite one a client cached, and segment numbers in a range no
  earlier generation could have used, so no URL in the session's life ever
  names two different sets of bytes. It resumes a whole segment behind the
  frontier rather than a fixed margin, because that frontier records what the
  client asked for and not what it received — the viewer sees a moment
  twice rather than losing a moment nobody produced. Recovery takes fifteen to
  twenty seconds, most of it waiting out the dead owner's lease. This is off
  by default and gated separately from remote placement, it does not apply to
  sessions that were already playing when it was switched on, and
  `docs/OPERATIONS.md` covers enabling it and what it makes visible.

- **A title's initialization data is now settled once, for the whole film,
  instead of being taken from wherever a producer happened to start.** A few
  sources — mostly HEVC web releases — leave the decoder's setup information
  out of the container header and repeat it inside the picture data instead, so
  the server lifts it out of the first frame it sees and writes it into the
  header it serves. That worked while a session only ever started at the
  beginning. A VOD title's producer restarts all over the film, and one
  restarting in the middle was lifting a *different* copy — or, where the data
  appears only on some scenes, none at all — producing a header that no longer
  matched the one already published, and a title that would refuse to continue
  after a seek. The scan now takes that setup information once, from the film's
  opening, and every later restart uses the stored copy, so what a viewer holds
  is the same bytes no matter where production resumed. The scan also checks
  every legal restart point for disagreement, and a title whose scenes genuinely
  disagree keeps the old presentation rather than being offered as something it
  cannot be — decided in the background, before anyone watches it, rather than
  as a failure mid-playback.

- **Completing a title now makes it durable before promising it is complete.**
  Marking a title cached is a promise that survives restarts, so it is now the
  point where every segment and the header are flushed to the disk properly.
  Nothing else on the path pays that cost: a power cut before completion simply
  produces the title again, honestly, but one after it would otherwise leave a
  directory of plausible-looking half-files that get served as a finished copy
  weeks later with nothing left to notice. Adoption also checks each file
  against the length that was recorded for it, so a half-written segment is
  rebuilt rather than believed.

- **Bookkeeping for deleted files is now cleaned up on each machine's own
  schedule.** The scan and plan records live on the machine that made them
  while the file list is shared across machines, so cleaning them up at the
  moment of deletion could only ever tidy the one machine that ran it — and
  never one that was switched off at the time. Each machine now checks its own
  records against the shared list as part of its regular scan, so every machine
  converges whether or not it was there.

- **A decision about a producer is now turned into exactly one thing done to
  the process.** Two facts the scheduler cannot see decide most of it. A
  stopped encoder still holds its hardware codec session, so stopping is only
  right for a hold that clears on its own and soon — a reader advancing does,
  and the disk filling up does not, since only another title releasing space
  will clear that, on no schedule this one controls. Those give the process
  back rather than sitting on a scarce session indefinitely. And because a
  signal goes to a process id, and ids get reused, every transition refuses to
  repeat itself: what is already stopped is never stopped again.

  Building it surfaced a fault in the scheduler that could not be seen without
  it. "Where the producer has got to" and "where the producer was sent" were
  one fact, so a producer dispatched to the middle of a film — having made
  nothing there yet — was indistinguishable from one that had never started,
  and was dispatched to the same place again. The result was a tight loop of
  starting and killing an encoder while the viewer who asked for that part of
  the film waited on a segment nobody was making. The two facts are now
  separate, and a producer already sitting where it was sent is left alone to
  get on with it.

- **A title's whole playlist can now be rendered before a byte of its media
  exists.** This is the artifact the rest of the work is for, and the
  difference between it and what the daemon serves today is the entire point: a
  live playlist grows, so a client can only ever see as far as the server has
  produced, and every seek past that edge is a seek into a timeline the player
  does not believe exists. The plan renders one that lists every segment of the
  film up front, declared `VOD` rather than `EVENT` — `EVENT` promises only
  that segments are appended, where `VOD` promises the playlist is final, which
  is what makes the whole duration seekable — and closed with `EXT-X-ENDLIST`
  so the end is not provisional. Target duration counts audio-tail entries as
  well as video ones, because a title whose audio outlives its picture has an
  honest target duration of fifteen seconds where a video-only reading emits
  eight, and understating it is a spec violation players act on. Durations are
  the plan's own and nominal, since measurement showed players preferring the
  media's own timestamps over the declared ones.

- **A rendition's segments on disk and the manifest that describes them can no
  longer drift apart.** The bookkeeping was pure and testable and the bytes were
  nowhere, which left the dangerous half unwritten: a manifest claiming a
  segment that is not on disk is a cache *hit* that 404s a viewer mid-film,
  which is worse than a miss in every case. Materializing now writes the bytes
  before it records them, and evicting clears the record before it unlinks, so
  whichever half a crash interrupts the residue is an unclaimed byte rather
  than a phantom row. Adopting a directory this process did not write repairs
  both directions and says what it found: a segment on disk nothing claimed is
  adopted rather than deleted, because it cost a read of the source and is
  exactly what the plan asked for, and a claim on bytes that are gone is
  dropped even on a completed rendition, where refusing to notice would be
  worst of all. Names and tmp-then-rename semantics are the copy segmenter's
  exactly, so the serving layer and the GC need no changes.

- **A rendition's plan is now kept, because it is a decision and not a
  measurement.** Segment boundaries are computed once and a producer cuts at
  them for the life of the file, but nothing was storing them — the plan was
  re-derived on demand, which sounds like a cheaper route to the same answer
  and is not. The cut policy is built from tuning constants, and any release
  may move one; nothing in the plan version or the source identity covers that,
  so the file, the pipeline and the index can all be unchanged while the plan
  comes out cut somewhere else. A client holding the old playlist then asks for
  segment 412 and is handed a different part of the film. Plans are now stored
  node-local beside the fragment index, packed at 32 bytes an entry, and the
  first plan written under a rendition key is the plan: a second write is
  refused rather than silently re-cutting a rendition somebody is mid-seek
  against. SQLite migration v28 and sidecar v5, both additive, both held to one
  behaviour across the two durable backends.

- **A rendition's segment boundaries are now obeyed, not re-derived.** The
  segment plan has always been normative — a producer cuts *at* its boundaries
  and never re-decides them — but the segmenter had never seen a plan, so every
  boundary after the first came from re-running the cut policy live. The two
  derivations cannot agree: the plan runs that policy over the video-only index
  pipe's byte counts plus a deliberately generous audio estimate, while a live
  generation accumulates the real production wire length. They pick the same
  keyframe on a clean cut and different fragments on a byte-ceiling cut, which
  on a 69 Mb/s remux with no clean point in reach is the ordinary case — and
  every segment after such a disagreement would have been published under an
  index naming a different part of the film, in a playlist the client already
  held. `Segmenter::following` takes the boundaries instead. A generation whose
  media steps over a planned boundary is refused rather than publishing an
  empty segment under an index somebody will request. Sessions without a plan
  cut by policy exactly as before.

- **A producer that seeks now publishes on the film's timeline rather than on
  ffmpeg's.** Reopening a file partway in with `-noaccurate_seek -ss` yields
  decode times that are not film time — measured in every configuration tried,
  `-copyts` included — so the segments a repositioned generation published
  carried ffmpeg's clock into a playlist claiming to be the film's.
  `Segmenter::resuming_at` takes the plan entry the producer landed on and
  rebases the whole generation onto it: the shift is learned once from the
  first fragment carrying video, converted into each track's own clock, and
  added to what is already there, so nothing can move audio relative to
  picture. The segment also gets its plan name instead of restarting the
  numbering, and the first-segment duration floor, which exists to start a
  session quickly, is not spent again on a segment that is nobody's first. Two
  real generations of the same fixture are now required to publish one
  continuous timeline under one set of indexes. Nothing calls this yet.

- **A rendition's segments now have bookkeeping and a scheduler of their own.**
  `plurxd::titlestore` keeps three separate facts about every planned segment —
  planned, materialized, admitted — because one bitmap cannot mean both "the
  bytes are here now" and "the whole rendition is durably cached": eviction
  clears the first while the second is still being assembled. A title too large
  for the completed-cache budget is therefore not a failure but a
  working-set-only rendition, still VOD-presented and honestly re-materialized
  on a later watch, which is the ordinary case for the large remuxes this work
  exists for. `plurxd::prodsched` decides what a producer does next as a pure
  function of the manifest and the attached readers' open requests, with one
  rule above the ahead window: a reader whose segment GET is blocked has a
  first-byte deadline running against it and outranks everything else, so the
  producer never walks backwards to refill a hole nobody has asked for. Neither
  module is wired to a request path yet.
- **A cluster can now admit a non-voting learner.** Once the learner protocol
  is activated, `POST /api/v1/cluster/join-tokens` accepts `{"role":
  "learner"}` and mints a token in a distinct v2 protocol — its own prefix,
  associated data, payload version, and `membership.json` version — so a build
  that predates the role refuses the whole flow rather than reinterpreting it as
  a voter join, and refuses it before writing any cluster secret to disk. Voter
  joining is untouched and remains the default. The role is bound to the
  coordinator's issued-token record and derived from it on redemption, never
  taken from the joining node's request. A learner receives replication, is a
  committed Raft member with no vote, leaves quorum size unchanged, and runs
  none of the cluster's leader-singleton work: no scheduler, no replicated
  schema migration, no leased provider/scan/repair/pre-transcode job, no Trakt
  sync, and no watched-outbox delivery. That eligibility is re-derived from live
  committed membership on every decision rather than from a startup flag, so a
  node promoted later starts doing the work without a restart. Deactivating the
  learner protocol is refused, by the committing statement itself, while any
  learner is still admitted. See
  [docs/OPERATIONS.md](docs/OPERATIONS.md).

- **The cluster now declares a supported protocol range, and the learner
  protocol is activated as an explicit admin step.** Binaries from this release
  implement protocol 4 through 5, while the cluster records the range its
  features actually use in `cluster_meta`. A node may participate only when its
  range covers the cluster's whole active range. Installing this release needs
  no operator action: a running cluster stays on protocol 4, a voter on the
  previous release keeps booting and joining, and `protocol_max` is never
  widened implicitly. `GET /api/v1/cluster/nodes` now reports the active range
  and each voter's readiness, and the admin-only
  `POST /api/v1/cluster/protocol/learner/activate` narrows the cluster onto
  protocol 5 — but only once every active node has proven the protocol with the
  binary it is running now, which it does by writing a capability row inside the
  same replicated transaction as its heartbeat. A node that was upgraded and
  rolled back therefore stops counting as ready. Activation and its rollback
  (`.../deactivate`, refused while any committed member holds no vote) are both
  idempotent. After activation, a protocol-4-only binary is refused at boot with
  a message naming the protocol it lacks. See
  [docs/OPERATIONS.md](docs/OPERATIONS.md).

- **Durable state, persistent cache, and live-transcode scratch can now sit on
  three different devices.** `storage.cache_dir` (`PLURX_CACHE_DIR`) names a
  node-local root whose persistent children are `artwork/`, `transcode/`,
  `subs/`, and `renditions/`, with regenerable ffmpeg state under `runtime/`;
  `storage.transcode_dir` (`PLURX_TRANSCODE_DIR`) names the disposable
  live-session scratch directory itself, which must sit outside `data_dir` and
  is emptied at every start; and `cluster.read_pool_size`
  (`PLURX_CLUSTER_READ_POOL_SIZE`) bounds the local replicated-read connection
  pool from 1 through 16, defaulting to the previous 4. `storage.data_dir`
  stays the only root a durable database is ever selected from, and omitting
  both new paths preserves the legacy layout byte-for-byte. Scratch is claimed
  with an owner-only marker naming the durable root it belongs to, so a moved
  `data_dir` reports `claimed by another durable root` instead of adopting
  another install's directory; a root owned by another uid refuses startup,
  while a daemon-owned root that is group- or world-writable is repaired to
  `0700` with a warning. Setting `cache_dir` on an existing install migrates
  nothing and warns while the legacy trees still hold bytes —
  [docs/OPERATIONS.md](docs/OPERATIONS.md) carries the old-to-new path table,
  which matters because completed offline packages live in the transcode cache,
  admitted VOD copy-cache entries live in `renditions/`, and the obvious
  `cp -a` puts both where nothing reads them. `[storage]`
  rejects unknown fields, so both keys must be deleted from the config before
  an older binary is installed; `[cluster]` is deliberately lenient and
  `read_pool_size` needs no such step. The named-host topology campaign now
  attests that setting while measuring a fixed concurrent local-catalogue
  workload, retaining raw read p50/p95/p99 plus write-p99 and peak-RSS
  guardrails so 4/8/16 results can be compared rather than merely configured.

- **A file's segmentation is now computed once and kept, instead of being
  re-decided on every watch.** `plurx-core::segplan` builds a whole-title plan
  from a fragment index — one row per fragment of the production-shaped
  video-only copy pipe — and a repositioned producer finds its place in that
  index by matching three consecutive fragments' video sample bytes — the
  summed `trun` sizes, which are copied and so come out identical whatever
  audio a generation carries, where the wire length does not — because M0
  measured that a repositioned generation's timestamps carry no film time at
  all. The index is node-local on both backends, packed at twenty-four bytes a
  row, and invalidated by mismatch rather than by deletion: a changed file or a
  changed video pipeline simply stops matching. The background job that builds
  them is bounded and ships off, because M0-P1 has not yet priced a full read
  of a library over NFS. Nothing serves from any of this yet; a file without an
  index keeps today's presentation.

- **The VOD presentation plan's feasibility spike ran, and it stopped the
  build.** Three harnesses under `scripts/` measure what the plan assumed:
  `vod-plan-probe` builds the plan's fragment index from the
  production-shaped video-only copy pipe, applies `CutPolicy` over it, then
  materializes the full production pipe and checks the plan's boundaries,
  byte bounds and initialization segment against real ffmpeg output;
  `vod-probe-stub` drives the vendored hls.js through a stub HLS server that
  can declare nominal EXTINFs over jittered media, block a segment, and
  answer a deadline with a typed `segment_pending` 503; `vod-probe-fixtures.sh`
  builds a nine-fixture corpus whose GOPs are deliberately not a whole number
  of milliseconds. Plan section 12 records the results. The fragment index is
  deterministic and describes the production fragment stream exactly, so
  ledger D4 is upheld; blocking behind one hard deadline works on a stock web
  player, but only when the deadline sits below the client's own first-byte
  timeout, which sets D1's number at 8 seconds rather than 15; and hls.js
  ignores the playlist's declared durations in favour of measured PTS, which
  settles D6 as nominal. A repositioned producer's timestamps, however, carry
  no film time in any configuration tested, so section 2.2's addressing rule
  is unimplementable as written and M1 does not start.

- **Cluster topology guidance and comparable three-versus-four-voter evidence
  are now executable.** Operations recommends three voters for ordinary HA,
  documents readiness-aware sticky proxying and a complete durable authority
  set, and keeps scratch/cache I/O off consensus storage. The separate-process
  harness runs an identical quorum-acknowledged write workload on fresh three-
  and four-voter clusters and emits a versioned semantic artifact with raw
  acknowledged-write round trips, type-7 percentiles, a stable leader term,
  quorum, commit count, applied lag, and per-voter validation of the expected
  logical corpus. Hosted CI leaves resource fields null so it cannot
  masquerade as named-runner evidence.

- **Idle cluster voters now prepare different likely-next titles in parallel.**
  One fenced scheduler ranks and enqueues immutable source generations, while
  every compatible node claims distinct whole-title jobs with renewable,
  takeover-safe row fences. Yielded work resumes from node-local numbered
  parts; a successor on another node restarts cleanly, and an expired worker
  cannot publish. Cache location and ready state commit atomically, source
  deletion cancels work, eviction makes it eligible again, and housekeeping
  preserves only the current staging owner. New distributed cache generations
  carry an authenticated object manifest whose fenced digest is bound to the
  cache-location row. Starts load that bounded manifest without walking the
  film, while requests authenticate the exact playlist or segment bytes they
  return. Scheduled cleanup rotates a durable object cursor under a 132 MiB
  plus two-byte EOF-probe ceiling, yields to same-title playback, and
  invalidates the exact corrupt generation. Offline downloads fail their ready
  lease coherently when that authoritative generation is removed. The existing
  foreground admission lane still preempts speculative ffmpeg work within its
  five-second bound, and completed hits start as childless cached sessions.
  Worker claims use the boot-probed decoder/encoder/tone-map inventory and
  current reserved disk capacity, paginate beyond incompatible work, and
  self-fence renewals at their local deadline. Ready/terminal history is
  pruned under hard active and total queue ceilings. Workers open/stat the
  source before ffmpeg and keep unreadable-mount refusals node-local, so one
  unmounted voter cannot spend the cluster's failure budget. Individual empty
  queue polls avoid cache filesystem walks; producer nodes rate-limit a bounded
  local sweep to every 15 minutes, while scheduled cleanup remains the
  backstop for abandoned queue staging/final directories after a restart with
  no cache rows. Rename-to-publication blocks both recipe eviction and orphan
  cleanup.

- **Cluster schedulers now spend shared work once, even when every voter ticks
  together.** Scans and refreshes share a per-library lease across startup,
  scheduled, manual, and targeted integration triggers; probe repair, artwork
  providers, genre backfill, and pre-transcode candidate selection have their
  own singleton resources. Ninety-second leases renew every thirty seconds and
  self-fence on uncertainty, cancel the pass, and terminate an active
  speculative encoder. Every scan/metadata publication validates the
  exact owner, fence, renewal revision, expiry, and prior expiry inside its
  SQLite or replicated transaction, so a paused predecessor cannot publish
  after a successor takes over. Starting voter removal atomically invalidates
  every job token owned by that node, and replicated triggers make a durable
  owner tombstone authoritative even for the preceding rolling-upgrade binary.
  Older tombstones are backfilled on startup and idempotent retry. Speculative cache claims
  use generation-scoped paths and fence claim, heartbeat, completion, and
  failure cleanup in the same way. Targeted requests queue behind remote owners,
  while telemetry pruning, scratch cleanup, artwork files, and cache eviction
  remain node-local work with node-scoped clocks. Same-path integration
  waiters retain their own request status and metadata hints while queued;
  same-path waiters share one bounded physical scan/enrichment pass.

- **Cluster voters can now leave cleanly from their own Settings page or the
  admin API.** A graceful leave applies the existing offline-work settlement
  rules and, when the local voter is leader, elects and confirms a successor
  before committing a membership that excludes itself. Only after that commit
  does the daemon drain and stop. Remote removal still refuses the leader, and
  both paths refuse a 2→1 reconfiguration. Routine updates remain in-place
  rolling restarts, not leaves.

- **Cluster work now has one backend-neutral monotone lease primitive.**
  SQLite and the replicated Hiqlite store agree on acquire, held-owner,
  renewal, release, expiry takeover, and stale-token behavior. Releasing a
  reusable resource retains its fence row, so a later owner can never make an
  old token current again. A dedicated monotone token revision advances on
  every takeover, renewal, and release, so delayed same-fence operations and
  recurring expiry values cannot regress or resurrect newer state; the
  replicated v7 → v8 migration creates the lease table atomically before the
  daemon opens application work.

- **Android phones and tablets can keep EPUBs inside Cinema for offline
  reading.** A durable profile-scoped catalogue records intent before I/O,
  downloads the authenticated original, reopens the server publication to
  verify the exact revision and manifest, materializes only bounded declared
  resources, and atomically publishes the app-private copy. The local WebView
  serves packaged reader assets and publication bytes through an intercepted
  synthetic HTTPS origin with no account bearer, DNS fallback, redirects,
  file/content access, mixed content, or publisher network loads. Local
  locator changes survive process death and the newest dated state for the
  exact edition replays after reconnect. Android TV and Google TV remain
  deliberately excluded.

### Fixed

- **Apple TV playback diagnostics are readable from the couch.** Playback info
  carries the playback method, position, and stall health at a glance, and a
  focused Done action keeps the Siri Remote inside the modal until dismissal.
  Its layout is superseded by the top-right ledger described under Changed.

- **Audiobook artwork refresh now uses the cover already embedded in the
  audio file.** Plurx's Books enricher inspected EPUBs only, so refreshing an
  MP3 or M4B returned success without doing any work even when ffprobe had
  recorded an attached picture. Audiobooks with a missing poster now copy the
  first attached picture through bounded, timed ffmpeg extraction into the
  artwork cache; failures are recorded on the item, while the cover-only patch
  leaves EPUB/Curator metadata precedence unchanged.

- **Artwork now follows library rows across the cluster.** Item metadata is
  replicated, but its poster and backdrop bytes live in each node's local
  artwork cache, so a follower inherited a valid filename and returned 404.
  Each voter now publishes a node-specific `cluster.artwork_url` inside private
  membership state (separate from a possibly shared load-balanced join URL)
  and continuously inventories every replicated artwork reference. A
  missing file is pulled from a reachable peer under a one-minute,
  filename-bound cluster proof, bounded to an image-sized response, and
  atomically materialized; no reusable user bearer crosses between nodes. If
  no peer retains the file, a paced source/provider repair recreates it.
  Requests use the same peer path immediately while the background pass
  converges. Peer pulls are singleflight and globally bounded, source repair
  uses both the shared `provider:artwork` job lease and a leader-arbitrated
  per-item owner/term/generation fence. Provider-origin and catalogue writes
  validate both exact tokens atomically before mutation; image bytes still
  never enter Raft.

- **Repeated authentication no longer appends one Raft entry per request.**
  Login-token and scoped API-key authorization still use authority-consistent
  credential reads, so logout and key revocation remain immediate, but their
  best-effort activity timestamps now refresh only after a 60-second window.
  Busy clients therefore preserve the operator-facing activity signal without
  spending replicated-write latency and log bandwidth on every request.

- **Existing replicated installs now have a real v5 → v6 upgrade path.** The
  ebook reading-state release raised the Hiqlite compatibility marker to v6
  but only defined that schema for fresh bootstrap/import, so an activated v5
  install failed before the daemon could do anything about it. Daemon startup
  now accepts that one predecessor and commits the `reading_state` table, its
  index, and the v6 cluster marker in one Raft transaction before any producer
  or HTTP listener starts. It then atomically advances each node's activation
  marker; either crash boundary converges on the next boot. Maintenance
  commands remain strict clients of a running daemon and cannot initiate the
  migration. Replicated v4 and future schemas still fail closed.

- **Recording a regression mapping no longer conflicts every other open pull
  request.** Every corrective change used to append a `[[coverage]]` block to
  the tail of one `validation/regressions.toml`, so each merge to `main` put a
  conflict in the same region of every other branch carrying a mapping —
  and clearing it with a rebase rewrote the SHAs a reviewer had pinned an
  approval to. The ledger is now a directory: one entry per file at
  `validation/regressions.d/<first-commit-prefix>-<slug>.toml`, loaded and
  concatenated by the history audit. Two changes cannot pick the same path, so
  the collision is structurally impossible rather than merely rare, and the
  loader refuses to run while a shared `validation/regressions.toml` exists.
  All 66 existing entries moved across with their claims unchanged; the audit
  reports the same 414 corrective commits and the same route for every one.

- **Apple copy-HLS stall recovery no longer replays the preceding keyframe.**
  A replacement session still opens on the keyframe before the requested film
  position, but the client now seeks the attached item forward by that exact
  origin delta before playback resumes. Each sustained or AVPlayer-observed
  stall also records the HLS session, a per-item attempt, contiguous buffered
  runway, wait/buffer state, access-log request and transfer counters, and the
  last server supply snapshot. The server preserves that snapshot when
  recovery has already superseded the session, joins fresher live state when
  possible, and records segment waits and failures with producer progress so
  future freezes distinguish an empty client buffer, stopped fetching, and a
  starved producer. On Shameless' copy path that last class excludes video
  encoding and narrows the fault to remux/media I/O. A retry for a segment
  already behind the retention window now fails immediately and tells
  telemetry it was pruned instead of waiting the full 20-second producer
  deadline for bytes that cannot reappear.

- **The mobile-build-claims gate no longer reads a historical build mention as
  a stale current claim.** `docs/STATUS.html` is prose, so every Apple build
  number in it is checked against `project.yml` — but the page also narrates
  history, and a true sentence about the build that carried a fix stays true
  after the next bump. Such a mention is now exempted explicitly with a
  `<span data-build-history>` marker rather than by rewording the sentence
  until it slips past the regex. Marking stays the exception, and only the real
  marker grants it: the gate parses the page, so the marker counts only at
  attribute-name position on a real `<span>`. Markup that merely contains the
  name — `title="data-build-history"`, a longer attribute name, a marker
  carrying a value, a malformed tag — is still swept, as are marker-shaped
  characters that are not an element at all, inside a comment, another
  element's attribute value, or `<script>`/`<style>` text, and so are an
  unmarked or unclosed mention and a marker that drifts across a nested `<span>`.
  Attribute order, case, whitespace, and a quoted value containing `>` are
  honored, so reformatting a marked sentence cannot turn the gate red.

- **Audiobook resume and multipart progress now stay on one book timeline.**
  SQLite and Hiqlite clamp audiobook progress against the sum of its parts,
  natural part ordering keeps `Part 2` before `Part 10`, and author/title
  directory identity prevents same-titled books by different authors from
  collapsing together. Apple and Android select a resumed part only while the
  book is actually resumable, map local player time back to global progress,
  skip missing parts, and return Start over to the first available part.
  Native capability reports now direct-play supported audio containers instead
  of routing them through the video HLS path. Shared server/Apple/Android
  contract coverage pins ordered offsets, audio facts, and chapters.

- **Web playback no longer waits forever on a starved remux.** Every probed
  remux now prefers copy-video HLS when the browser proves it can accept the
  exact video/audio pair through MediaSource; explicit **Original · one
  stream** and unsupported MSE combinations keep the progressive escape
  hatch. This removes the browser's roughly 2.2-second progressive-buffer
  ceiling from ordinary remuxes too—the former 40 Mb/s/storage-headroom gate
  missed persisted 10 Mb/s stalls lasting minutes. A `waiting` state that
  survives eight seconds is now recorded immediately and gets one bounded,
  position-preserving recovery: Auto remuxes switch to a transcode, while
  direct play, explicit Original, cached VOD, and existing transcodes truly
  reconnect. Recovery attempts, successes, and failures enter durable
  playback telemetry and bounded Prometheus counters; startup diagnosis now
  covers direct play and mid-playback fallback streams as well. Copy-HLS audio
  switches also re-check the newly selected codec and convert only that track
  to AAC when the active browser transport cannot accept it, including
  ManagedMediaSource on iOS. Fallible decode/manual fallback creation keeps a
  working picture until the replacement exists, native-HLS restarts detach the
  old playlist before recovery accounting begins, recovery buttons survive
  subsequent browser `waiting` events, and audio/subtitle changes cancel a
  pending stall deadline for the stream they replace.

- **Apple seeking works like a progress bar again.** Scrubbing, skip presses,
  and lock-screen position commands on iPhone, iPad, and Apple TV now seek the
  current item's own clock whenever the target sits inside the growing HLS
  playlist's advertised window — instant, with no server round trip — and only
  reopen the session for positions the transcoder has not published yet (or
  retention has pruned). Out-of-window commands coalesce for 350 ms so a burst
  of presses costs one replacement session instead of one per press. During a
  replacement, the predecessor item's failure noise (its playlist is deleted
  by supersession the moment the new create begins) no longer races the
  in-flight open into SDR/transcode fallbacks, spurious "playback stopped"
  errors, or random position jumps; a replacement that genuinely fails during
  its own attach is still caught once the change lands. The iOS slider also
  commits its seek before leaving scrub mode, so the thumb no longer flashes
  back to the pre-scrub position.

### Added

- **The Apple clients step the quality ladder down when a stream stalls.** A
  sustained freeze or buffering wait on a growing HLS session no longer rebuilds
  the rung that just starved. The replacement create names the exact
  `previous_session_id` with `reopen_reason: "stall"` under one `request_id`
  minted for that stall, so the server resolves it one rung down and a transport
  replay returns that same persisted answer rather than stepping the ladder
  twice. Every create now also states `quality_auto`, which is the viewer's
  answer to the quality menu and not an inference from whether a height was
  posted — without it the source height a subtitle burn sends as a promise about
  the output reads as a sticky manual pick, and that session could never be
  stepped down again. The bound at the ladder floor is the client's, because the
  server answers a floor session with the rung it is already on every time and
  deliberately counts nothing: two consecutive reopens that fail to buy a
  strictly lower rung now end in the ordinary stall failure instead of looping,
  and a height the server could not state — `0` for a remux of an unprobed
  source, or absent from an older server — counts as no step down. That bound
  covers one starvation episode rather than the whole film: a minute of
  recovered playback clears it, so a brief blip cannot leave the rest of a title
  with no automatic recovery. Direct play,
  VOD, and offline recovery stay unbound; a stall ticket is dropped once a seek
  or track change has superseded the session it names, so a racing viewer
  command is deterministic and never posts a create the server is bound to
  refuse; and a bound create refused with `400` is re-posted once unbound under
  a fresh id, which is what a claim normalized just before a retryable failure
  looks like on replay.

- **Android answers "does this have my audio and subtitles?" before anything
  plays, and lets you pick both.** Each media card on the detail screen now
  lists every audio and subtitle track — language, title, channels or format,
  and the forced and SDH markers — with a **Default** chip on the tracks the
  server itself selected and one sentence for its preferred-language verdict.
  All five states of that verdict stay distinct: an untagged track reads
  "can't tell", never "missing", and a file with no subtitles says so rather
  than leaving a gap. Tapping a row, including **Off**, chooses that track for
  the next playback only: the choice rides the player route, reaches the
  *first* `/decision`, and is therefore already in the plan that comes back —
  no start-then-restart and no re-buffer to apply it. The returned plan is
  executed as given, with the remux URL's own `?audio=` normalized rather than
  appended to so a later in-player switch cannot put two of them on the wire,
  and with the subtitle carried in the HLS session body. Direct play is the one
  transport that hands Media3 the whole container, so the chosen audio track is
  pinned there by a track-selection override matched on language and order
  within it, because ExoPlayer's own language preference can otherwise disagree
  with the track the screen marks. A subtitle that would cost a burn-in says so
  before playback starts, priced by the server's own selection-aware answer
  rather than a codec table, and a burn the HDR guard refused is reported as
  "will not be shown" instead of as subtitles-on. Nothing here writes a
  Playback setting: the next item, the next episode, and Play-next all start
  from their own defaults.

- **The playback lab can now drive a session through a bandwidth cliff.**
  `scripts/playback-lab run --suite stall-recovery --network-profile
  8mbps-to-1.5mbps --json <artifact>` meters everything the browser pulls
  through one shared loopback token bucket and drops the rate at a recorded
  moment, so adaptation can be measured instead of asserted. It needs no root
  and no kernel-level shaping, leaves no kernel or temporary-runtime state
  after cleanup, and touches no live server or library; retained fixtures and
  JSON/JUnit reports are its deliberate output. The artifact classifies its
  outcome — `passed`, `shaping`, `browser_playback`, `server_supply`,
  `recovery`, or `harness` — so a cliff that never applied, a proxy transport
  error, or a shaper that leaked can never be misread as a verdict about
  playback. A leak is scored entirely from the bucket's own signed ledger of
  claims and refunds, against one identity read over two windows: no window may
  claim more than `(250 ms + window) × rate` plus one 16 KiB slice. Over one
  second that is the familiar 1.25× burst ceiling; over a whole stage the fixed
  terms amortize, so a 45-second stage is held to 1537.9 kb/s on a 1.5 Mb/s cap
  rather than the 1875 kb/s a flat tolerance allowed. Metering the claim rather
  than the completion is what makes it a proof: reservation attempts are
  serialized, so each attempt repays its debt before the next can begin, while
  multiple granted claims may remain outstanding on downstream drains and
  separately priced slices can therefore finish together
  and no delivered *rate* has a bound the design can state — three connections
  releasing at once deliver a whole stage in a single instant. Delivered rates
  are therefore reported, because they are what a viewer would have felt, but
  never scored; delivered *bytes* are gated as a total against admitted bytes,
  which is the one check the ledger cannot make about itself — that nothing
  reached the browser without being claimed first. A canceled post-evidence
  claim that the refilled bucket cannot credit back remains in the conservation
  ledger, but `undelivered_admitted_bytes` removes that exact stranded amount
  from delivery authorization, so it cannot mask an equal unreserved delivery.
  Neither gate carries a tolerance multiplier, since a multiplier is an
  unproved band in which a real
  leak scores as healthy: the sustained gate compares exact byte counts and the
  burst gate compares its bound at the 0.1 kb/s quantum the peak is reported in,
  so one quantum past the ceiling already fails. Recovery criteria are
  reviewable in
  `tests/playback/cases.json`, and `playback-lab normalize` reduces a report to
  its behavioral shape with UUIDs, ports, wall-clock, and temporary paths
  removed. This is the harness Performance II N4 requires before its Auto
  controller; it creates the condition and records the answer, and chooses no
  quality rung itself. Existing suites and case counts are unchanged; the new
  120-second shaping fixture is opt-in and built only for the suite that plays
  it.

- **Performance II N4.2 adds privacy-bounded network memory for Auto quality.**
  The default-off `playback.network_priors` setting lets N0 client telemetry
  maintain a 25% sustained-throughput EWMA and lowest starved rung per user,
  fixed client class, and IPv4 `/24`; full addresses never enter storage,
  logs, or responses. SQLite v19 and each Hiqlite voter's node-local sidecar
  retain the aggregate for 30 days and cap each user/client class at 64
  networks, so another voter deliberately starts cold without a replicated
  schema or protocol bump. The client class comes from the request's own
  `User-Agent` on every path, reporting and consulting alike, so a prior cannot
  be written under one key and read under another. Decision and session-create
  responses add optional `prior_kbps`, and server-side Auto keeps its old
  answer without a prior; with one it applies both signals and takes the lower
  rung, starting below known starvation and within proven throughput. A
  starvation verdict stops binding 7 days after the stall that recorded it, so
  one transient dropout cannot cap a link for the row's lifetime, and any
  further starvation re-arms it. `docs/OPERATIONS.md` documents the setting,
  its bounds, and what `telemetry.retain_days = 0` does and does not disable
  once priors are on. The web controller, normalized reopen contract, and
  native client changes remain separate N4 work.

- **TV episode lists and details now name the media they will open.** Season
  detail responses attach each episode's best-file resolution and HDR facts in
  one batched query, so the Apple season shelf can show a compact resolution +
  HDR pair without one request per episode. iPhone and iPad keep their compact
  poster cards; Apple TV keeps its landscape episode cards. Episode detail now
  adds a width-bounded Media Info panel for codec/profile, exact dimensions,
  HDR format, bit depth, bitrate, audio tracks, container, filename, and size,
  plus the preferred audio format in the existing badge row. The richer file
  fields already existed on the detail response; this exposes them without
  widening the season shelf into a spec table.

- **Performance II N1 gains guarded quality-mode plumbing and its measurement
  harness.** New admin rate-mode/quality settings move as one complete pair and
  are validated with the exact production argument builder before an effective
  per-family result is published; a nonempty unparsable durable value fails the
  whole pair closed to legacy VBR instead of aliasing the valid unset/default
  quality. Each node refreshes the replicated request
  in a two-second background loop and locally validates changes. Runtime probes
  share the offline/speculative encoder lane, reserve background capacity, do
  not start while viewer/offline work is waiting, and kill/defer their child if
  a viewer or offline job arrives. A three-second per-family deadline also
  kills/reaps a wedged probe and defers the change; timeout or contention never
  becomes a false driver refusal. A busy direct admin change
  returns conflict without writing either setting. Session creation reads only
  the in-memory snapshot, and one live session retains one setting generation
  through fallback. Software, QSV, VA-API, NVENC, and
  VideoToolbox have family-specific quality flags with the existing ladder
  caps; a failed quality probe leaves that family usable on byte-for-byte
  legacy VBR. Live sessions and speculative production share one effective
  recipe builder. SQLite v18 and replicated schema v5 now persist each offline
  package's exact effective `vbr` or `qvbr:<q>` snapshot at creation (existing
  SQLite rows default/backfill to `vbr`), so yield, restart, and a later global
  setting change cannot alter its recipe identity. The first accepted
  `request_id` owns that server-derived value, so a transport retry after a
  policy flip returns the original package instead of conflicting. Replicated
  v5 is the fresh
  bootstrap/import schema; existing v4 clusters remain refused rather than
  being auto-migrated without the clustering upgrade protocol. The replicated
  protocol remains v4, and N3's planned SQLite migration moves to v19.
  `scripts/bench rate-control` now opens uncached HLS sessions on the deployed
  plurxd, captures the segments that its production Jellyfin FFmpeg actually
  served, and only after each encode ends scores those bytes offline with an
  explicit, behavior-probed `--vmaf-ffmpeg`. The scorer is a separate
  controller-side executable: it never encodes playback, becomes
  `PLURX_FFMPEG`, joins the compose service, or enters the live path. The stable
  JSON distinguishes server/build/encoder identity from scorer
  path/build/hash/model; binds the local corpus and operator-captured media1
  `sha256sum` manifests; rejects duplicate filename/path/hash fixtures in an
  `n1_acceptance` corpus; proves pinned, balanced SDR fixture identity; and
  reports bytes, VMAF, server speed, the 10-second complete-segment observed
  peak, the separately observed derived-bufsize-window peak, and the inferred
  10-second VBV allowance. The owner ratified the observed 10-second
  complete-served-segment peak as the binding gate against the unchanged
  advertised peak on 2026-08-12. The shorter derived-bufsize-window observation
  and theoretical allowance remain nonbinding diagnostics. For the full
  comparison, missing,
  non-finite, or zero speed fails explicitly rather than allowing a zero/zero
  comparison. Full VBR/QVBR runs
  require maintenance-node exclusivity with no producer/offline/other-delivery
  activity and exactly one owned HLS session throughout capture, exact
  model/subsample/window/poll/settle
  parameters, recorded measurement timing, probed/available SDR source facts,
  identical cross-mode ladder facts, settings acknowledgements, and a stable
  session encoder equal to the server-selected target. Restoration caps sleeps
  at the local deadline between completed responses; an in-flight HTTP request
  may add its 30-second timeout, and neither automatic nor manual GET-to-PUT
  checks are atomic. A timeout fails loudly with the safe two-field manual
  rollback body because the requested mode may remain active.
  The smoke path remains visibly non-acceptance. A literal golden
  fixture still pins the current VBR recipe hash. No scorer is installed or
  needed on media1 or in compose: media1 encodes and the accepted laptop scorer
  runs afterward. The 2026-08-14 media1 D5 sweep selected QSV quality 22: 21
  and 22 produced identical QVBR bytes and VMAF on both corpus fixtures, while
  23 was the first failing value under the easy-byte and VMAF gates. Deployed
  build `v0.2.7-167-gb6aaed6` then passed the full no-override comparison with
  `transcode_quality: null`; production logs prove two QSV sessions used
  `-global_quality 22`, and cleanup restored idle legacy bitrate mode. Final
  artifact SHA-256:
  `88e47f2bb20cf166d61f4470419f9ff7c3ea966a77b1f701b909b6952b60cbba`.
  The explicit candidate, boot/production, and isolated forced-fallback proofs
  are also complete.

- **Performance II N0 makes playback telemetry durable and queryable.** Client
  beacons keep their existing human log lines and additionally enter a bounded,
  node-local `playback_events` table with live session speed, runway, hold,
  delivery-rate, and pacing context. The server records session lifecycle,
  suspend/resume, playlist-slide, and producer-pass events; exposes an
  admin-only reader, a seven-day System card, and bounded Prometheus playback
  series; and prunes rows daily under `telemetry.retain_days` (30 days by
  default, `0` fully disables row writes and pruning). Hiqlite voters use
  independent sidecars, never Raft, with restart and non-replication coverage.
  `scripts/perf-report` prefers the durable reader and falls back to the log
  ring on older servers. Apple build 46 emits one authenticated TTFF beacon at
  the first advancing online frame, distinguishes cold starts from resumes,
  and rebases its film-position gate at attachment and pre-frame seeks so a
  growing copy session's keyframe origin cannot inflate the result. The beacon
  includes the live HLS session id for the ingest join; offline packages remain
  silent. Android build 24 adds the native parity floor: one authenticated
  TTFF beacon per prepared attempt, timed from before the decision request;
  final-duration measurements for buffering stalls of at least six seconds
  after playback is established and while play is requested; and
  playback-error context, including the live HLS session id for the ingest
  join. Startup, paused buffering, and seek waits do not enter the stall
  series. Neither client changes playback recovery policy.

### Changed

- **CI is now two-tier: pull requests run a diff-scoped fast lane and the
  merge queue runs the full cross-surface fan-out.** Client-only diffs no
  longer pay the cargo workspace gate (Kotlin and Swift compile nothing under
  `crates/`), and server diffs defer the Apple-simulator, Android-JVM, and
  web-layout suites to `merge_group`/push events, where `all_scope()` still
  runs every surface before a commit reaches `main`. The CI Rust gate splits
  instead of shrinking: clippy is lint.yml's job, the replicated-store member
  is the `cluster_auth` job's — excluding it also stops feature unification
  from compiling the hiqlite stack into the PR gate, so the suite tests
  `plurx-core` with the features the shipped `plurxd` resolves. Waste removed
  per run: the iOS suite compiles once and iPhone + iPad replay the products;
  the Android SDK image pulls from GHCR keyed on its Dockerfile hash instead
  of rebuilding twice; Gradle, AVD-snapshot, Playwright-browser, DerivedData,
  hiqlite-spike-target, and docker-layer caches are wired; Argon2id test
  hashing is compiled optimized; and the coalescer trailing-flush test
  asserts through a bounded poll, so a saturated host cannot read the row
  ahead of the asynchronous flush it is checking. `pr_gate` reports on both
  `pull_request` and `merge_group`, so it stays the single required check
  when the queue is enabled.

## [0.2.7] — 2026-08-09

### Added

- **Apple artwork now survives app relaunches.** iOS and tvOS keep original
  poster and backdrop bytes in a 256 MiB on-disk LRU, paint seven-day-fresh
  entries before touching the network, and retain stale fallbacks for up to
  30 days while a refresh is attempted. Artwork URL and server changes use
  distinct cache identities, and signing out or leaving a server clears its
  cached bytes.

- **The Phase 4 storage boundary now has a complete replicated backend and a
  real three-voter contract gate.** M0–M1c established local node identity,
  rollback-tolerant cluster configuration, the Hiqlite decision, replicated
  auth/catalogue/watch state, node-local FTS, and root-safe reconciliation.
  M1d completes all 120 `Store` methods for Trakt/outbox,
  cache, and offline packages; runs the same `Arc<dyn Store>` scenarios against
  memory SQLite, file SQLite, and three separate Hiqlite voters; and rechecks
  independently hashed state after induced follower and leader loss. Trakt
  refresh/unlink and watched delivery now use compare-and-set/claims for
  multi-writer safety, offline admission enforces per-node byte budgets and
  complete idempotency, and active progress is bounded to one durable commit
  per ten-second stream window without overwriting manual or timestamped
  writes. SQLite remains the selected production store until import,
  envelope-encrypted Trakt credentials, node-removal cleanup, and
  post-coalescer growth measurement land. Operators can explicitly accept a
  verified replacement mount through
  `POST /api/v1/libraries/{id}/root-identity/reset` and rebuild a node's
  derived search state through `POST /api/v1/system/search-index/rebuild`.

- **A default-off PGS overlay path preserves the original video.** With
  `PLURX_PGS_OVERLAY` enabled, authenticated manifest and immutable PNG routes
  let the Apple and Android players draw positioned PGS cues over unchanged
  Dolby Vision, HDR, or SDR video. Publication is bounded, durable, and
  self-healing, HD palettes are checked against a BT.709 fixture, and a pinned
  nightly SUP fuzzer keeps malformed inputs under pressure. This remains a
  staged capability, not a release claim, until the physical-device matrix
  passes.

- **Download a title in the native phone apps and watch it without the
  server.** iPhone, iPad, and Android phones/tablets now have a one-tap
  Downloads flow rather than a save-file export. plurxd durably prepares one
  portable SDR H.264/AAC HLS package with the selected audio and supported
  text subtitle, accounts for it under separate global/per-user quotas, and
  serves it through a stable seven-day rolling capability whose plaintext is
  never stored or logged. Apple hands the package to background
  `AVAssetDownloadURLSession`; Android hands it to a foreground Media3
  `DownloadService` backed by a non-evicting private cache. Both restore local
  catalogs after process death, expose saved titles before server reconnect,
  isolate them by server/user profile, play only app-owned local bytes, and
  sync the newest timestamped progress after reconnect. tvOS, Android TV, and
  Google TV intentionally retain streaming-only behavior.

- **Choosing a text subtitle on the Apple apps is no longer a video
  decision.** Selecting an SRT/SubRip/WebVTT track used to send
  `subtitle_burn`: the server opened a fresh session and started a video
  encoder to paint the text into the picture, and the player rebuilt its item
  around it. A subtitle therefore cost a re-encode, dropped Dolby Vision or
  HDR on a copied 4K remux, and discarded the quality rung the viewer had
  picked. Those tracks are now advertised in the HLS master as WebVTT
  renditions carrying their language, display name, default, forced, and
  accessibility metadata, and iOS/tvOS select them — and Off — inside the
  running player item: no new session, no encoder, no quality change, no
  ffmpeg subtitle filter. Cues are cut per segment and anchored to the
  session's own media origin rather than to the offset that was requested, so
  they stay with the picture through a resume and through a seek on a copy
  session, whose timeline starts at the keyframe before the requested point.
  Language tags come from the same alias table the rest of the server uses,
  so a track muxed `dut`, `cze`, or `gre` still matches a viewer whose
  preference is Dutch, Czech, or Greek; a track whose title says "Forced"
  counts as forced, while "Non-Forced" and "Unforced" no longer do (they were
  being hidden from Apple's subtitle menu); and a cue that straddles a
  segment boundary keeps the end time it was authored with instead of being
  clipped short in both halves. A file whose video the device can take
  directly still direct-plays — merely *containing* text tracks no longer
  forces it into a session — and entering one is deferred until a native
  subtitle is actually chosen, which costs a single reopen at that moment and
  nothing before it. Automatic selection is never allowed to start a burn on
  its own; the one exception is a forced track, which may, at source height,
  because that is what a forced track is for. PGS, VobSub, and styled ASS/SSA
  still burn and still reopen at the same film position, deliberately: they
  are positioned bitmaps and authored styling, and plain WebVTT would lose
  them.

- **And the Android app now does the same thing.** Choosing a text subtitle
  there used to send `subtitle_burn` too, which on a 4K HDR remux cost the
  stream its resolution *and* its HDR for a track the server hands over free.
  Android now takes the same WebVTT renditions the Apple apps do: on a
  direct-played file the selection happens inside the player with no server
  involved at all, and on a remuxed or transcoded one it opens a session
  whose video recipe is untouched. Switching between two text tracks changes
  nothing on the server. Bitmap and styled tracks still burn, at source
  height, and the subtitle menu no longer lists a track twice on direct play.

- **One place decides which subtitle comes on by itself.** The server already
  worked this out — it honours anime dual-audio rules, the configured
  audio/subtitle languages, and the subtitle mode (Auto, Always, Off) — and
  said so in the playback decision, but each app then re-derived the rule from
  scratch and reached its own answer. An app set up against a server whose
  subtitle mode was Auto behaved as if it were Always. Both apps now apply
  the server's choice. They keep exactly one rule of their own, and it is a
  refusal rather than a preference: an app will not start a burn on its own
  initiative for a track that is not forced, whatever the server picked,
  because a burn is a re-encode and nobody asked for one.

- **Point an app at this server by scanning a code.** The web sign-in screen
  now offers a QR code of the server's own address, and the iOS and Android
  apps read it to add a server. That is for the networks Bonjour cannot
  cross — a separate VLAN, guest Wi-Fi, a VPN, a Docker bridge — where the
  alternative was typing a LAN address with a TV remote. The code contains
  the address and nothing else: no token, no account, and you still sign in
  inside the app.

- **The apps say which build they are.** Settings on iOS/tvOS and on Android
  now shows the app's version and build number next to the server's, so a
  report from a device names the build it came from instead of "the app".

- **Android labels what a file actually is.** Detail and player pages carry
  compact chips for resolution, video codec, dynamic range, and audio, drawn
  with real icons and given their own accessibility text, so picking between
  two versions of a title stops being a guess about which one is the remux.

- **The playback decision says whether a subtitle can be served as a
  rendition.** Its `text` field only ever meant "not a bitmap", so ASS and SSA
  came back as text even though their authored styling cannot survive
  conversion to WebVTT and the server refuses to serve them as one. Each app
  was carrying its own copy of the codec list to work around it. The decision
  now carries `native` alongside `text`, computed by the same rule the HLS
  master and that refusal use, so there is one answer instead of three.
  Additive — older apps ignore it.

- **Two HLS master experiments ship compiled in and off by default.**
  `PLURX_HLS_CLOSED_CAPTIONS_NONE=1` adds `CLOSED-CAPTIONS=NONE` to the
  variant; `PLURX_HLS_FORCED_AUTOSELECT=1` puts `AUTOSELECT=YES` on forced
  renditions. Both are Apple authoring-rules items, and both are candidates
  for the one thing this work did not solve — a physical Apple TV rejecting a
  copied Dolby Vision master with CoreMedia `-12927`. They are flags rather
  than changes because every master regression so far passed the unit tests
  and failed on the device: enable one per deploy, watch the device, then
  keep it or drop it. Full description in
  [docs/OPERATIONS.md](docs/OPERATIONS.md#the-two-hls-master-experiments).
- **The library list can carry each item's media facts, in one query.** A
  browse response used to say only how tall an item's best file is; codec,
  dynamic range, audio, container and size lived on `FileDto`, which only the
  item-detail response returns — so anything wanting spec columns on a grid
  had to fetch every item. `GET /api/v1/libraries/:id/items?facts=1` now adds
  an aggregated `media` block per playable item
  (`{files, bytes, video, height, dr, audio, container}`), computed for the
  whole page in a single windowed query over `files` rather than one lookup
  per card. `files` and `bytes` cover every version of the item; the rest
  describe its best one — greatest height, then bitrate — so a 2160p Dolby
  Vision remux beside a 720p copy reads as 2160p and never as a union of
  files no single copy could play. `dr` speaks the badge vocabulary the
  clients already print (`DV`, `HDR10+`, `HDR10`, `HLG`) and states what is
  on disk, not what will be delivered. Without the parameter the response is
  byte for byte what it was, so no existing client pays for the block.
- **The activity page can see every viewer, not just the transcoding
  ones.** `GET /api/v1/activity/detail` grows a `deliveries` array beside
  the existing `sessions` — which is unchanged, in shape and in meaning —
  listing everything in flight with a `method` of `direct`, `remux`,
  `hls-copy` or `transcode`. Two of those were already tracked and simply
  never listed: an HLS copy-remux has always been a real session, and a
  progressive `/stream.mp4` remux has always been a registered stream (now
  registered whether or not the client asks for telemetry, so a native
  client that sends no stream id is still visible). Direct play had no
  record at all and now gets one, keyed by the *player* rather than the
  request — a seeking browser makes dozens of ranged requests for one film,
  and one row each would have shown a dozen phantom viewers per person. A
  direct play appears within a beacon and disappears after 30s of silence
  (three missed progress beacons), because a closed tab announces nothing.
- **Genres, server-side at last — and the backfill to fill them in.** Nothing
  in plurx has ever stored a genre for catalogue media: TMDB has returned them
  on every `/movie/{id}` call the server ever made and the field was read
  straight past, and the only `<genre>` handling in the tree folded an NFO's
  into a *home* library's free-form tags. Items now carry a `genres` list
  (schema v13, a JSON array on the row exactly like `tags`), filled at
  enrichment time and exposed as an additive `genres` field on every item the
  API returns. It costs nothing to collect: a movie's genres come out of the
  details call the match already makes, and a TV library's come from ONE
  cached `/genre/tv/list` fetch per run rather than a second round-trip per
  series. AniList supplies its own for anime libraries, free, on the search
  query that was already running. Library grids take an optional `?genre=` —
  filtered server-side, case-insensitively, with `total` filtered to match so
  paging stays honest.

  Libraries enriched before this have no genres, and nothing stored can
  produce them, so filling them in means asking the provider again once per
  title. That is an opt-in job (`genres.backfill` on the settings page), never
  something an upgrade starts on its own: it is paced well under TMDB's public
  rate ceiling, stamps its progress after every single title so a reboot or a
  rate limit resumes rather than restarts, disarms itself when it reaches the
  end of the catalogue, and reports what it backfilled, failed and skipped —
  with every failure named, because a backfill that half-finishes in silence
  is worse than one that never ran.
- **The server says which dynamic range a delivery actually carries.** Every
  client's HDR/DV badge was built from the source probe alone, because the one
  fact that would let it be honest — what grade is in the bytes this session
  sends — existed nowhere on the wire, even though the decision engine has
  always known it. `/files/{id}/decision` and the HLS session response now both
  carry `delivered_dynamic_range` (`"dolby_vision" | "hdr10" | "hlg" | "sdr"`,
  the same vocabulary as the source's `hdr` plus `"sdr"`), computed by one
  shared function so the two can never disagree: a preserved-DV copy answers
  `dolby_vision`, a stripped one answers the base layer its compatibility
  marker names, and every transcode answers `sdr` because every encoder in the
  pipeline emits H.264 8-bit through the tone-map graph. The session's answer
  overrides the decision's, since a burn or a manually-picked rung produces a
  transcode the decision never promised. Additive and nullable: nothing about
  the decision, the DV strip, or tone-mapping changed — this reports them.

- **Library grids can finally classify a show's watch state.** `/libraries/
  {id}/items` attached a `watch` row per item and nothing else, but a show has
  no watch row of its own — the state lives on its episodes, which are not in
  that response — so "Watched" and "In progress" filtered to nothing and
  "Unwatched" listed finished series. The page now carries the same `rollup`
  (`leaves` / `watched`) the detail endpoint has always returned for
  containers, batched into a single recursive query per page rather than one
  per card, so the cost does not grow with the number of shows on screen.

- **SDH subtitle renditions are tagged from the container's own flag.** The
  accessibility `CHARACTERISTICS` on a native HLS subtitle rendition was
  decided by sniffing the track's title for "SDH", "closed caption" and
  friends, so a hard-of-hearing track named "English 2" was untagged and a
  film named by someone else's convention was invisible to a viewer who needs
  captions. The scanner now reads ffprobe's `disposition.hearing_impaired` and
  the playlist prefers it, with the title sniff kept as the fallback.

- **The Apple player's dynamic-range badge, and one for the detail page at
  last.** The iOS/tvOS overlay had the same problem as the web player's: its
  HDR/DV chip was built from the source probe, so a Dolby Vision remux read
  `DV` even while a forced 1080p rung delivered tone-mapped SDR. The chip still
  starts from what the file carries and now dims and names what is actually
  arriving — `DV → HDR10` when the server strips a profile this Apple TV does
  not claim, `DV → SDR` for a transcode session or a display that reports it
  cannot show HDR — with a spelled-out VoiceOver label and a matching "Dynamic
  range" row in the playback-info panel carrying the server's own reason. It
  reads `delivered_dynamic_range` from the decision and, once a session
  attaches, from the session response, which overrides it; an absent field
  falls back to today's source-only chip. `AVPlayer.eligibleForHDRPlayback` is
  the only local signal used, asked at render time so switching an Apple TV's
  Dolby Vision output off in Settings changes the badge without a relaunch.
  Separately, the Apple **detail** page finally has a dynamic-range badge at
  all — Android and the web have had one all along — built by the same function
  so the two screens cannot label one file two ways. Nothing about the
  decision, the caps probe, or session creation changed: this reports them.

- **Apple: watch filters work on show libraries, and the first paint stops
  waiting for the last response.** "Watched" and "In progress" filtered a TV
  grid to nothing while "Unwatched" listed finished series, because a show has
  no watch row — the state lives on its episodes. Containers now classify from
  the `rollup` the server attaches to library pages. Alongside it, home fetches
  hubs, libraries, and Coming Soon together instead of in sequence, publishes
  each shelf and each library page as it arrives, and raises a spinner only over
  a screen that has never held anything — so pull-to-refresh no longer blanks a
  populated dashboard, and a thousand-item library shows its first page after
  one round trip rather than five.

- **Apple: posters decode to the cell that draws them, a failed one retries,
  and an expired token lands on the login screen.** Artwork was decoded at full
  raster into every cell — a 2000×3000 poster into a 132-point card, once per
  cell, which is what made large tvOS grids stutter — and a poster that failed
  its single fetch stayed a grey rectangle for the life of the process. Loads
  now downsample through ImageIO to the cell's pixel ceiling, off the main
  actor, into a shared `NSCache` keyed by origin and size, over a
  `waitsForConnectivity` session with one retry. Separately, a 401 or 403 on any
  request after launch now clears the bearer and returns to the login screen
  once, instead of degrading every screen to "Server returned 401" while the app
  still appeared signed in; and home refreshes when the player is dismissed and
  when the app becomes active, which tvOS never did at all.

- **The web player's dynamic-range badge says what you are getting, not just
  what the file is.** Every media badge was built from the source probe, so a
  Dolby Vision disc remux showed a full-colour "DV P7" while Chrome was in
  fact watching a tone-mapped SDR H.264 transcode of it. The play overlay's
  chip now starts from the source grade as before and, when the session is
  delivering something else, dims and names it inside the same chip — `DV P7 →
  HDR10` where the server stripped DV for this browser, `DV P7 → SDR` where it
  fell back to a transcode. The display is re-asked at render time
  (`matchMedia("(dynamic-range: high)")`), so an HDR stream on an SDR monitor
  reads `HDR10 → SDR` and moving the window between screens changes the badge.
  The stats overlay gains a matching "Dynamic range" row, built from the same
  function and carrying the server's own reason. It consumes the new
  `delivered_dynamic_range` field on `/decision` and on the HLS session
  response; an absent field degrades to the old source-only chip, and the
  detail pages stay source-only because there is no session to report on.

- **Software transcodes are admitted against a CPU budget, and spend it
  explicitly.** Software sessions used to bypass admission entirely: each
  x264 process picked its own thread count (cores × 1.5), so a few of them
  could oversubscribe every core and drag every stream on the box under
  realtime together. Admission now runs a thread-denominated pool — a
  session's weight follows the encode size plus a 4K-decode surcharge, and
  what it reserves is exactly what its encoder is told to use
  (`-threads`). The lone session on an idle box always starts, whatever its
  weight; the mid-film hardware→software fallback takes its share by force
  rather than hold a playing viewer hostage, but visibly, so later
  admissions see a full pool. The pre-transcode producer draws from the
  same pool at background priority, and *every* live start — software
  included — now signals the producer to stand down. The budget defaults to
  every core but one and is settable as `transcode.software_pool_threads`
  (see [docs/OPERATIONS.md](docs/OPERATIONS.md)).

- **`/decision` now carries an executable delivery plan, and the native
  clients execute it.** The response's new `delivery` field says what to *do*
  about the verdict — `direct { url }`, `remux { url, sessions_url, aac }`,
  `transcode { sessions_url }` — because clients that re-derived policy from
  `method` got it differently wrong on every platform. Android played every
  non-direct verdict through `stream.mp4`, which never re-encodes video, so a
  tone-map or downscale verdict shipped the copied source anyway; it now opens
  a transcode HLS session at the server's Auto rung, seeks by opening a
  session at the new offset (as the web player does), and releases sessions
  with a `DELETE`. Apple started a hardcoded 1080p re-encode for everything
  non-direct via the deprecated GET bridge; a remux verdict now becomes a
  **copy** session — a 4K HEVC/HDR MKV reaches an Apple TV at full quality
  with no encoder running, which is what [docs/CLIENTS.md](docs/CLIENTS.md)
  promised all along — and a transcode verdict names no height, because Auto
  is the server's choice. Both clients now send a stable `playback_id` (so two
  devices on one account stop killing each other's streams), a per-attempt
  `request_id`, and an explicit `DELETE` when playback ends, instead of
  leaving encoders to the idle reaper. `play_url` stays for older clients.

- **Android: the dynamic-range badge says what is on screen, not what the file
  is.** The chip was built from the source probe alone, so a Dolby Vision disc
  remux read a confident "DV" while the device was in fact watching the
  stripped HDR10 base — or, on a forced rung, a tone-mapped SDR transcode. It
  now starts from the source grade as before and, when the session is
  delivering something weaker, dims and names it inside the same chip: `DV →
  HDR10`, `HDR → SDR`. The verdict combines the server's new
  `delivered_dynamic_range` with the two signals Android actually has — the
  panel's `Display.HdrCapabilities` and the decoder's `Format.colorInfo` — and
  the decoder wins when it contradicts the plan, because it is downstream of
  every fallback. A missing decoder signal is not a contradiction, so an HLS
  variant that publishes no `ColorInfo` leaves the server's answer standing,
  and a server that does not send the field at all keeps the old source-only
  chip. The playback-info panel gains a matching "Dynamic range" row carrying
  the server's own reason. Nothing about the decision, the caps probe, or
  session creation changed: this reports them.

- **Android TV: a shelf you have scrolled is still reachable.** Each shelf's
  `FocusRequester` was attached to the card at index 0 — which a `LazyRow`
  disposes the moment the viewer scrolls past it. Every neighbouring shelf aims
  its `up`/`down` at that requester, so after one horizontal scroll the vertical
  walk was requesting focus on a requester attached to nothing. The requester
  and the direction overrides now live on the row container with `focusGroup()`,
  which exists for as long as the shelf does. Poster cards and pickers carry one
  focus target each rather than two: `clickable` is already focusable, and the
  trailing `focusable()` put an *unclickable* target in front of it, so the
  D-pad could land on a card whose centre press did nothing. The "Group by"
  picker is now a stop on the vertical chain instead of a control the shelves
  pointed straight past, which made it unreachable without a touchscreen. An
  instrumented reproduction (`ShelfFocusTest`) scrolls a shelf until its first
  card is disposed and then walks focus down and back up.

- **Android: watch filters work on show libraries, and first paint stops
  waiting for the last response.** "Watched" and "In progress" filtered a TV
  grid to nothing while "Unwatched" listed finished series, because a show has
  no watch row — the state lives on its episodes, which are not in that
  response. Containers now classify from the `rollup` the server attaches to
  library pages. Alongside it: home issues hubs, libraries, and every library
  preview at once and publishes each as it arrives, instead of 2 + N round trips
  in strict sequence; a library grid paints its first page after one round trip
  and fills in behind; sorting is client-side, so changing the sort no longer
  re-fetches the whole collection behind a spinner to receive the same items
  back; a detail page draws before the season-and-episode walk that decides what
  the Play button is *labelled*; and the spinner is raised only over a screen
  that has never held anything, so a refresh — or a refresh that fails — cannot
  blank a populated dashboard.

- **Android lifecycle edges: discovery stops, waits are bounded, and a quality
  change keeps your tracks.** Recovering a moved server started NSD discovery
  and never stopped it, leaving multicast running for the life of the process;
  it is now closed in a `finally`. `NsdManager.resolveService` is a callback
  with no timeout of its own — a service that vanished between discovery and
  selection calls neither callback — so the connect screen could sit on a
  spinner forever; the resolve is bounded at five seconds. Launch validation
  could hold the splash for well over a minute (four attempts against a 20 s
  connect timeout, twice over if rediscovery found a candidate) before Home,
  which has a Retry button, ever appeared; it is capped at twelve seconds.
  Changing quality mid-film rebuilt the player and silently reset the audio and
  subtitle selections to their defaults — those now live beside the A/V
  correction, which already survived. Safe insets are the union of the status
  bar and the display cutout, so a landscape hole-punch no longer sits under the
  back button. Tunneled playback is requested on television devices, where the
  SoC pipeline is what 4K HDR is built around, and not on handsets where some
  decoders refuse it. The tight focus bounds that surrendered Material's 48 dp
  minimum touch target are scoped to television, where there are no fingers.
  Search, sort, and filter survive rotation and process death. And the several
  `runCatching` blocks around suspend calls no longer swallow
  `CancellationException` — a screen that has left composition stops "recovering"
  from its own teardown.

- **Android release builds shrink from 18.5 MB to 3.4 MB.** `isMinifyEnabled`
  was `false` and `proguard-rules.pro` had been dead configuration since the day
  it was written, so every release APK shipped the whole of
  `material-icons-extended` — several thousand vector assets, of which this app
  draws about twenty — plus every library path the viewer never reaches. R8 and
  `shrinkResources` are on; the keep rules cover what is reached reflectively
  and nothing else: the generated kotlinx.serialization serializers for the wire
  models, and the generic signatures Retrofit reads off `PlurxApi`. Line numbers
  are kept so a crash report from a viewer's TV is still readable.

- **The decision says which subtitles can actually be a native HLS
  rendition.** `SubTrackDto.text` is `!is_bitmap_subtitle` — "there is text
  here to extract" — but the rendition path accepts a narrower set
  (`is_native_text_subtitle`: `subrip | srt | webvtt | vtt`), so `mov_text`
  and styled ASS/SSA arrived on the wire looking selectable and were not: an
  explicit pick answered 400 "the selected subtitle requires burn-in", and
  the native master had filtered them out to begin with. A 2160p WEB-DL with
  23 `mov_text` tracks offered 23 subtitles and could publish none of them.
  Every subtitle now also carries **`native`**, computed from the same
  predicate the master and the session create already gate on, so the wire
  answers both questions instead of one twice: `text` unlocks the extracted
  WebVTT sidecar (`/files/{id}/subs/{index}.vtt`, still served for `mov_text`
  and ASS/SSA — that is the route those tracks should take), and `native`
  unlocks a rendition. `text` is unchanged and still means what it always
  meant, so a client that reads only it behaves exactly as before.

### Changed

- **The library-first layout is now Catalog.** The picker, saved layout id,
  renderer registry, CSS scopes, UI regression golden, mockups, and design
  documents use `catalog`; browsers carrying the retired id migrate it on
  first load, so the rename does not reset an existing choice to Classic.

- **A subtitle track that cannot be extracted now fails fast and stays
  failed.** Extracting one is a full read of the source, so a wedged ffmpeg —
  a NAS mount that stops returning bytes without ever erroring — parked every
  waiting request forever, and a track that *failed* was remembered as
  nothing at all: AVPlayer asks for a subtitle segment about every six
  seconds, and each of those requests relaunched a multi-gigabyte scan of a
  file that had just failed. Extraction is now bounded at ten minutes and the
  ffmpeg process is actually killed at the bound — three times the worst
  honest cold extraction measured over a congested NAS, so nothing that would
  have succeeded is cut off. A failure is remembered for two minutes, which
  turns that storm into one attempt per window while staying short enough
  that remounting the share or replacing the file is picked up without a
  restart. And a sidecar larger than 8 MB is refused at publish instead of
  landing in the cache: real WebVTT is kilobytes, a dense SDH track for a
  three-hour film is about 200 KB, and anything at that size is a mislabelled
  stream this file gets re-read whole for on every segment request.

- **The hot control path stops re-doing a session's whole history.** Flow
  control runs on every published segment and every frontier advance; each
  run re-parsed the complete growing playlist, re-measured every segment it
  already knew, re-statted every pruned file for an ENOENT, and read the
  same three settings rows through the store's single serialized
  connection. The segment index is append-oriented now, pruned segments are
  never statted again, the ahead-window limits are a snapshot with a
  two-second staleness bound, and read-only settings and metadata lookups
  run on dedicated read connections instead of queuing behind the writer.
  Subtitle extraction joins in: the VTT endpoint used to run ffmpeg over
  the whole source — a full NAS read of a 60 GB remux — on every request,
  and now files each track by source fingerprint beside the transcode
  cache and serves the file.

### Fixed

- **The server refuses an explicit subtitle burn that would discard HDR.**
  Clients now receive a specific 422 response when they ask to burn subtitles
  into probed Dolby Vision, HDR10, or HLG video. Playback accounting and the
  encoder are left untouched, SDR burns continue to work, and there is no
  override that can silently trade HDR for subtitles.

- **Skip Intro and Skip Credits stay compact at every Apple player width.**
  The marker action previously accepted the full playback-control width on
  iOS, turning a short button into a bar across an iPad or other wide player.
  It now keeps its natural width at the trailing edge above the transport,
  while narrow layouts and accessibility text can still compress the label
  instead of overflowing the player.

- **Playback now leaves the full-screen Apple player at a title's natural
  end.** The AVPlayer end notification previously updated progress but only
  reached the view when autoplay was enabled, and no-next/autoplay-off titles
  left their cover open forever. Natural completion, manual Close/Menu, and
  failure-screen Close now share one idempotent exit sequence: restore iOS
  status-bar/Home-indicator preferences, clear player overlays and pending
  timers, detach Picture in Picture and subtitle layers, remove observers and
  remote commands, release the AVPlayer item/audio session/HLS session, then
  dismiss on the following main-loop turn. Online episodic autoplay still
  swaps to a discovered next episode; offline playback and a missing successor
  dismiss normally. An end notification with no catalog or item duration now
  reopens the growing stream instead of treating a temporary playlist end as
  proof that the title finished. Autoplay handoff keeps the audio session
  active, teardown cannot re-create Picture in Picture or resurrect a stale
  status poll, and the completion turn survives the coordinator being released.

- **The full-screen iOS player now retires system chrome after its own
  overlays leave.** Noirr draws video with a custom `AVPlayerLayer`, so hiding
  the SwiftUI transport never asked iOS to hide the separate status bar or
  Home indicator. In a full-screen iPhone or iPad window, both now remain while
  controls, playback info, a failure, a notice, or recovery/next progress is
  visible, then leave the video surface after the last player overlay fades.
  Paused playback keeps the existing four-second fade. A windowed iPad status
  bar remains system-owned; dismissing playback restores ordinary app chrome,
  and tvOS is unchanged. The physical-device checklist carries the remaining
  full-screen, Split View, Picture in Picture, and multitasking-control checks.

- **HLS ahead-window holds keep the measured Apple runway and now explain
  their active bound.** AVPlayer fetched about 120 seconds ahead despite a
  60-second preference, so retaining only 120 seconds behind that frontier
  could move the sliding playlist boundary onto the playhead. Live retention
  is now 180 seconds: the measured lead plus 30 seconds of back buffer and 30
  seconds for retry/reload. Time flow control still holds above 180 seconds and
  releases at 150 seconds; byte and global scratch holds still release at half
  their limits. A one-second time limit now releases at one second instead of
  degenerating to a disabled zero threshold. Session status and the web/Apple
  overlays identify `time`, per-session `bytes`, or `global` as the active hold
  reason and show its matching release value. A real-segment regression proves
  that a client frontier advance releases a held encoder, and a second test
  pins the unchanged-state guard so playlist polls cannot re-signal ffmpeg or
  reset the stall watchdog. This is not a structural escape when a client stops
  fetching: already-published media remains available, and the producer may
  remain held until the client advances. The observed iPad fetch-loop stop and
  the EVENT-to-sliding-playlist transition remain device-capture questions, not
  a server-threshold fix. The wider retention grows the default per-session
  media span from about 300 to 360 seconds, so the 8 GiB global scratch cap may
  bind roughly one 4K stream sooner.

- **An Apple client that remains stuck buffering now recovers visibly and
  leaves evidence.** After a title has rendered for five seconds, a sustained
  AVPlayer buffer wait gets one reconnect of the exact same delivery; an
  immediate repeat stops with connection-specific copy instead of mentioning
  a format switch that never happened. Cold-start waits remain outside the
  watchdog so a server filling its first HLS publish window cannot trigger a
  duplicate session. Each recovery reports its delivery method, film
  position, and measured stall duration through the bounded client log, while
  buffering remains ineligible for the HDR/codec fallback ladder.

- **A cache budget sweep can no longer delete a film while somebody is
  watching it.** Finished pre-transcodes now carry process-local read
  ownership from the cache lookup through the HLS session's lifetime. LRU,
  stale-claim, and orphan cleanup claim the same recipe exclusively before
  removing its row or bytes: an active reader is skipped until the next sweep,
  while a lookup arriving during deletion becomes an ordinary cache miss.
  Location deletion is scoped by storage class so a stale local copy cannot
  erase a future shared one. The
  `plurx_cache_protected_entries{reason="active_playback"}` gauge exposes the
  entries temporarily protected from housekeeping. Concurrent sweeps now end
  a losing budget pass instead of independently evicting the full deficit.
  This closes the documented reader/cleanup races without
  treating offline pins as evidence that online playback is safe.

- **Apple playback info now stays open when the transport controls fade.**
  iPhone, iPad, and Apple TV used one visibility state for both overlays, so
  the four-second control timer also dismissed the readout a viewer had opened
  to watch. The controls and readout now have independent lifetimes; the
  readout remains visible until it is explicitly closed, matching Android and
  the web player.

- **Coming Soon no longer leaves not-yet-local titles with blank cards.** The
  calendar already carried each item's provider poster path, but plurx threw
  that field away and only showed artwork when the same title could be
  resolved to an existing local library item. Future films and series sourced
  through TVmaze therefore stayed on initials, and refreshing library artwork
  could not help because those rows were not missing library art — some did
  not exist in plurx yet. Local artwork still wins; otherwise plurxd now
  downloads the TMDB, TVmaze, or Open Library poster into its own cache before
  returning the rail. Provider URLs remain server-side, downloads are
  de-duplicated and bounded, and the host/redirect allowlist keeps the calendar
  from becoming an SSRF surface.

- **A subtitle extraction could run twice, and the second run raced the
  first's own output.** The extraction registry deduplicates by cache key, but
  a request read the cache, missed, and only then reached the registry — and
  an extraction that finished in that gap left nothing to find: the owner
  renames its sidecar into place and *then* drops its registry entry, so the
  arriving request saw an absent flight and trusted its own stale miss. It
  became a second owner and re-ran ffmpeg over the whole source, against a
  file already on disk, publishing over the top of it. The window is small
  and the symptom is only a duplicated NAS read, which is why it survived:
  the repo's own dedup test caught it about one run in three and looked
  flaky. The decision is now made in one place under the registry lock, which
  is the only ordering point that has both facts — the rename happens-before
  the entry is removed, and the removal happens-before the lock is acquired,
  so a key with no flight registered is a key whose sidecar is either visible
  or genuinely absent. A failed extraction still leaves neither, and the next
  request still retries it.

- **Android: an MP4's subtitles were all offered and none of them worked.**
  A 2160p WEB-DL with 23 `mov_text` tracks listed every one of them, and every
  pick answered 400 "the selected subtitle requires burn-in". The client was
  deciding what could be an HLS rendition from `SubTrackDto.text`, which is
  `!is_bitmap_subtitle` — "has extractable text" — while the server decides
  from `is_native_text_subtitle`, which excludes `mov_text` and styled ASS/SSA
  because their authored positioning and typography do not survive WebVTT. The
  decision now carries the server's own answer as `native` alongside `text`,
  and the client routes on it: one predicate, consulted by the rendition
  routing, the menu's "Burn-in" label, the cold-start policy, and the ordinal
  that maps a stream index onto the master's rendition order — the last of
  which was the quiet one, since counting a `mov_text` track that the master
  never carried shifted every rendition after it and handed the viewer a
  neighbouring language. On a session those tracks now burn, as the server
  always intended; on direct play they stay free, read from the container.
  Compatible both ways: `native` is nullable, and a server that predates it
  leaves the client's codec table deciding exactly as before.
- **A 2160p 10-bit HEVC film played in the browser as a black screen with
  working sound, and nothing ever recovered.** Three faults in a row, each
  harmless alone. The player asked MediaSource about a *list* of HEVC codec
  strings and took any yes — but `hvc1.1.6.*` is Main (8-bit) and
  `hvc1.2.4.*` is Main10, so an 8-bit-only decoder's yes to the 8-bit
  strings routed a 10-bit source through MSE, where the decoder accepted the
  stream and rendered nothing. `bit_depth` had been on the wire the whole
  time and no decision read it; it does now, and a 10-bit source is asked
  only about Main10 (which also makes the `hevc10` ladder reachable — it was
  keyed on ffprobe's `codec_name`, which is always plain `hevc`, so it had
  never once been selected). Then nothing rescued it: on the hls.js
  transport a media error never reaches the `<video>` element at all, so a
  fatal decode failure ended at a toast with a dead player — it now restarts
  as a transcode at position, once per item, exactly as the progressive path
  has always done, and only for media/codec failures (a network fatal is not
  something a different encode fixes). And the guard on both rescues asked
  `PLAYER.started`, which the first `playing` event sets — **audio alone
  fires that**, so the rescue was disabled in precisely the
  black-picture-with-sound case it exists for. It now asks whether the
  decoder has actually produced frames. Nothing here changes what the server
  is told: the browser still claims everything it claimed before, still gets
  offered everything it was offered before, and the bit-depth check picks
  only which *transport* carries the same bytes.
- **Every Dolby Vision film played at the Auto rung in Chrome, and untouched
  in Safari.** A DV disc remux usually carries an HDR10-compatible base
  layer, so a browser reporting HDR support looked able to take it. Chrome
  refuses the track outright (`MEDIA_ERR_DECODE`) — what reaches its decoder
  is flagged Dolby Vision whatever the base layer looks like — so the
  player's error path rescued it into a transcode, and a 4K remux played at
  1080p with nothing anywhere saying why. Safari, which decodes DV, played
  the same files perfectly; that difference is what named the cause. Three
  fixes. The player now probes Dolby Vision separately from HDR (`dvh1`/
  `dvhe`) and says so, because HDR support was never the same question. The
  decision uses it: a DV source a browser cannot decode is a **strip remux**
  where ffmpeg can remove the DV configuration (video untouched — the viewer
  keeps the source's pixels) and a re-encode only where it cannot, decided up
  front instead of after a failed decode. And the strip capability now comes
  from the daemon's own record of which ffmpeg it runs, not from the
  *pre-transcode cache config* that happened to carry a copy of the version
  string — a server with no cache configured answered "no `dovi_rpu`"
  whatever ffmpeg it was running, which is how the strip came to be skipped
  on a build that supported it.
- **"Can this server strip Dolby Vision" is now observed rather than
  inferred.** It was decided by parsing the ffmpeg version line, which is a
  proxy nobody can check from outside the machine — and it now decides a
  playback *verdict*, not just a filter argument. The daemon asks its own
  ffmpeg at boot (`-bsfs`), logs the answer with what it costs when missing,
  and reports it in `/api/v1/system`. The container asserts the same
  capability at build time: the `jellyfin-ffmpeg7` install is deliberately
  unpinned so it tracks current, which means a stale image silently loses
  `dovi_rpu` — that is a failed build now instead of a 4K film quietly
  playing at the automatic rung.
- **A transcode that wedged mid-film was nobody's problem.** The stall
  watchdog declared victory at the first playable segment (and on two other
  early exits), so a pipeline that froze at minute 40 just drained the
  client's buffer into a hang on a segment nobody was writing. One watchdog
  now runs for the life of every encoder: suspension pauses judgement
  instead of ending it (and resume restarts the stall clock, so a long
  SIGSTOP can never be read back as a stall), EOF and kills end the watch
  without a verdict, and a mid-stream wedge fails the session so the
  player's recovery paths get their chance.
- **The global scratch cap did not measure the disk.** It summed each
  session's bytes *ahead* of the client while retention deliberately keeps
  another two minutes of media *behind* every frontier — so several healthy
  sessions could exceed the documented 8 GB ceiling by a whole retention
  window each. The cap now counts total live bytes; pacing keeps using the
  reserve, because they answer different questions.
- **Auto on a software encoder advertised 720p for smaller sources.** The
  filter never upscaled, but the bitrate target and the response metadata
  described 720p for a 480p stream. Both encoder arms of the Auto rung now
  follow the source down.
- **Two concurrent session creates with the same `request_id` could both pass
  the idempotency check and spawn two encoders.** The map recorded a create
  only after it finished — check, release the lock, spawn ffmpeg, record — so
  concurrent retries raced through the gap, and the loser could be handed a
  session its twin's supersession had already killed. A `request_id` is now
  *reserved* before any work starts; a concurrent identical create finds the
  reservation and waits for the first one's session instead of starting its
  own. A create that fails — or whose caller vanishes mid-await — clears its
  reservation on the way out, so a died attempt never poisons its id.
- **The hardware→software fallback kept its hardware slot for the session's
  whole life.** A session that fell back to a software encoder held the GPU
  slot it was admitted with until teardown — with the cap at one, the next
  hardware start queued behind a session no longer using the GPU, potentially
  for a whole film. The slot is now released at the transition, and the
  session's admission class flips to software at the same moment, so the
  speeds measured from the replacement encoder stop being filed as evidence
  about hardware (which was quietly poisoning the very record admission
  decides software-viability by).
- **A 4K film with forced subtitles played at 1080p whatever the quality menu
  said — while the overlay claimed "no video transcode".** Bitmap subtitles
  (PGS/VobSub) can only be shown by drawing them into the frames, so selecting
  one — including the player auto-applying a forced-flag track, which is every
  foreign-dialogue disc remux — restarts the stream as a transcode. That
  restart sent no target height, and the server's Auto rung answers
  `min(source, 1080)` on hardware: the right bandwidth call for Auto,
  silently overriding an explicit Original. Three fixes, one per lie. A
  transcode opened while Original is forced now carries the source's own
  height (the server still clamps to [144, 2160] and never upscales), so the
  burn re-encodes at source resolution. The same rule turned out to owe Auto
  the same honesty: an Auto burn over a remux/direct verdict also keeps the
  source's height, because the decision had already chosen to send this
  client the full-resolution stream — the burn adds an encode, not a
  downscale, and its 4K rung costs *less* bandwidth than the remux it
  replaces. Auto's `min(source, 1080)` cap still governs burns on genuine
  transcode verdicts, where it is the bandwidth call it was designed to be
  (PERF-PLAN §4.7). Turning subtitles off now goes back
  through the playback decision instead of opening yet another transcode: it
  restores the remux/direct-play (and the resolution) the burn took away,
  where it used to park the viewer in a burn-less re-encode forever — with a
  one-shot guard so the restart doesn't re-apply the default track and burn
  it straight back in. And the stats overlay's Reason row now describes the
  burn session itself rather than quoting the file's `/decision` verdict —
  it used to read "forced original quality (no video transcode)" over a
  running QuickSync re-encode, which is the line that sent the diagnosis in
  the wrong direction. The error-fallback owed the same honesty: a remux
  stream the browser refuses falls back to a transcode silently, and when a
  cached encode makes that swap instant, a film reads as "only plays 1080p"
  with nothing anywhere saying why — the fallback now writes the overlay's
  Switched row with the browser's own error, the way the decode-rescue
  already did. Caveat stated where it belongs (PLAYBACK.md): a burn
  composites in system memory, so a 2160p burn runs the CPU filter chain,
  and whether a given box holds realtime there is a measurement to take, not
  a promise this change makes.

### Changed

- **plurx cuts the copy path's segments now, not ffmpeg.** On an HEVC or
  H.264 source, a copy-video HLS session runs ffmpeg with no HLS muxer at
  all: it writes one continuous fragmented stream and the server decides
  where the segments end. It ends them only in front of a keyframe a player
  will not discard a frame at — the leading-picture discard that costs one
  frame at every ordinary boundary on an open-GOP disc remux. Where a
  stretch of film offers no such keyframe within 48 MB or 15 s the cut is
  taken anyway and counted, so the residual is stated rather than hidden;
  `scripts/gop-census <file>` measures how often that happens on your own
  library. Nothing about the delivered stream changes otherwise: the same
  `init.mp4`, the same segment names, the same playlist, and the decoded
  frames are bit-identical to the unsegmented stream (asserted by
  `framemd5`, both tracks). A source this reader cannot follow falls back to
  ffmpeg's own muxer automatically, once, before anything is published — so
  the worst case is the previous behaviour. Segments have the same box shape
  ffmpeg's own muxer wrote — `styp sidx sidx moof mdat`, one `trun` per
  track, and the same tracks (chapters are no longer muxed in as a text
  track, which Safari refused outright) — so the only thing a browser sees
  differently is where the boundaries fall. Measured on *reference film G* (2024), a
  4K remux at 58 Mb/s: 1.9 dropped frames a minute against 8.0 for ffmpeg's
  own muxer, a 4.2x improvement. `scripts/gop-census --sweep <file>` reports
  the same figure for any file in your library.
- **Copy-path segments grew from a 2 s floor to 6 s.** Every segment start
  costs one frame on an open-GOP source — the player treats it as a
  random-access point and discards the leading picture, which was the last
  remaining stutter on 4K disc remuxes in both Chrome and Safari. Keyframes
  *inside* a segment decode continuously and lose nothing (proved by playing
  the same stream unsegmented: zero drops in 1781 frames), so fewer
  boundaries means proportionally fewer drops — about 3× fewer on a typical
  1.75 s GOP. Start time is unaffected: the copy path bursts its first 90
  seconds at disk speed, so even a 6 s first segment exists almost
  immediately. Transcode segments stay at 2 s, where the encoder produces in
  real time and a closed GOP has nothing to lose at a boundary.

### Fixed

- **A 4K subtitle burn ran the CPU tone-map below realtime — buffering every
  two seconds on hardware whose GPU graph was probed at 4.9×.** Playing the
  burn at source resolution exposed the routing: *any* burned subtitle sent
  the session to the CPU chain ("composited in system memory"), and Dolby
  Vision did too, so a 4K DV film with forced PGS subs did its float
  tone-map on the CPU at ~0.9× while the viewer's buffer sat pinned at one
  segment, rate-chasing at 90%. Three routing truths replace that. A bitmap
  burn now keeps the proven GPU graph: scale + tone-map on the GPU pinned to
  the overlay's exact frame (two filters, one geometry), one download for
  the composite, and the encoder's upload after it — text burns still take
  the CPU chain, because libass lives there. A Dolby Vision source whose
  base layer is HDR10-compatible (Profiles 7/8 cross-compatible — the
  probe's label says so) now routes as the HDR10 stream its base layer is:
  it decodes to ordinary PQ with static metadata, and neither tone-map chain
  reads the RPUs, so declining the 4.9× graph for it bought no correctness;
  profiles without that base (5) still decline. And a latent ordering bug
  died on the way: the encoder's upload suffix used to be appended *before*
  the overlay in every burned graph — upload, then composite — an order only
  the suffix-less software encoder could survive, which is exactly what the
  tests used to burn with. Whether a given box holds realtime on a 2160p
  burn remains a measurement (the graph is new to the fleet); the chain it
  now runs is the one that measured 4.9× faster.
- **Playback stopped for a few seconds at the same spot in every film — the
  client was losing a race the server didn't know it was running.** With
  the publish gate, the first playlist a player loads is a cushion of
  media — 12 s or more — while hls.js buffers only ~9 s of it and parks.
  hls.js reloads a live playlist on demand rather than on the
  targetduration cadence, and it stretches the reload interval when
  playback sits far behind the live edge, which is exactly where the gate
  puts every session on purpose. So the reload that would have revealed
  the next segment raced the playhead to the cushion's edge and lost:
  `bufferStalledError` at the edge, a several-second freeze at the same
  position every play, then recovery when the backoff finally re-polled.
  Safari never stalled on the identical stream — AVFoundation polls every
  targetduration unconditionally. Diagnosed end to end by the new beacons
  (supply stall with 0.1 s runway; `bufferStalledError at 12.4s`), the
  session's own playlist (first-playlist edge at 12.471 s, the stall
  position exactly), and a headless harness that reproduced the stall on
  synthetic media from the playlist shape alone. The fix restores the
  cadence Safari always had: while the playlist is live and hls.js has
  not refreshed it for ~half a target duration, the player asks for a
  refresh through the loader's own entry point. In the harness that took
  the stall from 7.8 seconds to zero, with every segment fetched on the
  first poll after it existed.
- **A remembered decode limit could never be forgotten.** The player remembers
  a stream a device measured itself unable to hold smoothly, so Auto routes
  straight to a transcode instead of stuttering first. Clearing that memory
  required the measured decode figure to fall below 60% of the frame budget —
  but that figure measures how deep the decoder's pipeline is, not how hard it
  is working, and it gets *bigger* as playback gets healthier. So a device that
  had stopped needing the rescue could never say so, and Auto stayed pinned to
  a transcode for good. Clearing is now the trigger inverted: a minute of
  explicit-Original playback with almost no visible faults lifts it.

  And because this is invisible state that steers playback, automatic
  clearing is no longer the only way out: the player's **Quality** menu names
  the measurement when one is steering the stream and offers to forget it,
  **Settings → Measured playback limits** lists everything this browser
  carries and clears the lot, and entries expire on their own after 30 days.
  A verdict about a device, a browser build and a stream at one moment should
  not outlive all three.

  Every one of those exits still needed the viewer to know the mechanism
  exists, so Auto now re-tests by itself: an entry older than a week is
  ignored for one session, which plays the source and finds out. A clean
  minute clears it — 4K comes back with nobody having touched anything —
  while hitches re-stamp it and push the next re-test out another week. The
  Quality menu says so while it is happening, rather than claiming a
  transcode the viewer is not being given.
- **Opening a menu closed the playback-info overlay.** The two panels took
  turns, which is right on a phone (each wants most of the screen, and
  stacking them left neither dismissible) and wrong everywhere else: the
  reason to have the overlay open during a quality change is to watch what
  the change does to it, and it was gone before the menu appeared. On a mouse
  they now coexist — the overlay closes when you close it — and the menu
  slides clear of the panel instead of covering it, overlapping only in a
  window too narrow to hold both.
- **Chrome could freeze on a 4K remux, because the buffer budget forgot that
  an append is not free.** The client sizes its MSE buffer in bytes against the
  browser's ~150 MB quota, and it sized only what the browser would be
  *holding* — while the quota is charged on what it holds *plus the segment
  being appended*, both of which exist at once during an `appendBuffer`. That
  squeaked under while segments were 2 s and 15 MB. Once plurx started cutting
  its own segments at a 6-second floor, a segment at 61 Mb/s became 46–64 MB,
  every append asked for ~190 MB, and Chrome refused. hls.js answers a refusal
  by evicting, halving its own target and retrying — and gives up fatally after
  three failures on the same segment, which is a film that stops and will not
  resume without leaving the stream. The budget now reserves room for the
  segment in flight (`forward + one segment + back <= 144 MB`) and takes the
  segment length from the playlist rather than assuming it, so it follows
  whatever the segmenter actually cut. Safari was never affected: native HLS
  uses none of these numbers.

  Sized from the segment's real BYTES, not from its duration. The first cut of
  this budgeted `TARGETDURATION x bitrate`, which is wrong in the one direction
  that matters: copyseg cuts on 64 MB **or** 15 s, whichever comes first, so a
  15-second segment exists precisely because that stretch was quiet enough to
  fit 15 s under 64 MB. Costing it at the 69 Mb/s average said 129 MB — not
  merely wrong but impossible — and the client answered by running a 4-second
  forward buffer on a 4K remux, which stuttered worse than the bug this
  replaced. The server's byte ceiling is now a hard cap on the estimate, and
  the largest segment actually appended (from hls.js `FRAG_LOADED`) replaces
  the estimate entirely as soon as one arrives.

  Two smaller things fell out of the same investigation. hls.js takes the
  *larger* of the seconds target and `8 * maxBufferSize / bitrate`, so leaving
  its stock 60 MB byte target in place made it a floor under the buffer rather
  than a cap on it — it now moves with the seconds. And the back buffer is
  capped at 12 MB rather than 32 MB: a seek starts a fresh session on this
  path, so the back buffer buys a second or two of scrubbing and was otherwise
  a fifth of the budget spent on video nobody would watch again.
- **A film froze for several seconds, at the same second, every time you
  played it — playback now starts behind a cushion instead of at the live
  edge.** *reference film G* in Chrome stalled 8.8 s at 9.2 s in; Safari saw the same
  event as a 597 ms hiccup. The network was delivering at 137 Mb/s and the
  buffer was healthy either side of it, which is why it survived a day of
  looking at buffer numbers.

  A segment is invisible until it is cut, so the client's view of the stream
  advances in steps of one segment however smooth the producer is. Delivery
  to the browser runs at hundreds of Mb/s against a producer reading a 4K
  remux off the NAS at not much over real time, so a player that starts on
  segment zero drains everything published within seconds and is then pinned
  to the producer's publication rate — and the first publication it has to
  wait out whole *is* the freeze: exactly one segment's production time,
  once per film, always at the same second, because where the buffer first
  runs dry is a property of the film's opening bitrate. After that stall the
  producer's accumulated lead covers every later gap, which is why it never
  happened twice. Shrinking segments was tried first and only scaled the
  freeze — a 6 s ceiling moved it from 9.2 s in to 6.0 s and cut it from
  8.8 s to 5.5 s, proportionally, an asymptote rather than a fix — so that
  change is undone: the ceiling is back at 15 s and the floor at 6 s, and
  low-bitrate sources keep the boundaries (each one a dropped frame on an
  open-GOP disc) that the shrink was spending on nothing.

  The actual fix is a head start. A copy session now withholds `index.m3u8`
  until twelve seconds of media exist, so the first playlist a player loads
  is already a cushion deeper than the worst publication gap measured, and
  the client never catches the producer at all. The cushion lives on the
  server — the browser's quota-bounded buffer stays exactly as
  `bufferTargets` sizes it, it just always has published-but-unfetched
  segments in front of it. The server holds the playlist request open while
  the gate fills rather than 404ing (verified against the vendored hls.js:
  a manifest's first byte is waited on indefinitely, a 404 forgiven exactly
  once), and end of stream overrides the gate, so a film shorter than the
  cushion publishes whole, `ENDLIST` and all. The cost is honest:
  time-to-first-frame rises by the cushion's production time — spent once,
  at open, behind a spinner, instead of a freeze mid-scene at a moment the
  film chose. One more door opened on the way: the legacy-muxer fallback now
  stays available until the playlist is published rather than until the
  first segment lands, because segments no player has ever been told about
  are not a timeline anyone holds.

  The gate's first day found the two things that made that spinner longer
  than it had any right to be. It shipped as a segment *count* — three — and
  a count multiplies by whatever the opening cuts: a title quiet enough for
  the 15-second duration ceiling to bind turns three segments into a
  32-second cushion, so the gate is a duration now and promises twelve
  seconds of media whatever the title's segments happen to be. (The film
  that exposed the 21-second first frame, *reference film F*, turned out to cut clean
  7.5–8.5 s segments — its cushion was ~17 s under either unit, and most of
  its 21 s was the pacing below plus a cold NFS open of a Dolby Vision MKV;
  a warm replay started visibly faster with nothing changed.) And producing
  any cushion is only fast if ffmpeg's `-readrate_initial_burst` exists to
  let the paced session start flat-out: the flag needs ffmpeg 6.1
  (jellyfin-ffmpeg7, the Docker image's engine, has it), and a build
  without it fills the gate at a flat 2× however fast the storage is — an
  encoder speed pinned at exactly 2.00× during startup is the tell, and the
  session's logged ffmpeg args show the flag present or absent outright.
  plurxd now warns at startup when pacing runs without the burst, because
  the gate turned that quiet degradation into seconds of every open.
- **A playback that stopped for seconds at the same spot every play
  reported nothing — twice over.** The same reference file, the same
  evening: buffer full at 10–15 s, ~500 Mb/s measured to the client, 0–1
  dropped frames, hardware decode confirmed in `chrome://media-internals`
  — and a multi-second stop at 12.5 s of media on every single play, which
  the stats overlay showed only obliquely, as "18 fps rendered · 75%
  realized speed" while the detector's window still contained the stop.
  Every per-frame counter forgave it: no drops, no supply stalls, `slow`
  hitches accumulate on healthy sessions too — so the hitch beacon never
  fired. And hls.js *names* this class of event (`bufferStalledError`,
  `bufferNudgeOnStall`, `bufferSeekOverHole` arrive through the ERROR
  event as non-fatal), but the player's handler dropped every non-fatal on
  the floor: the stop explained itself on every play into a function that
  ignored it. Two measurement-only fixes. Non-fatal stall-family events
  are now forwarded to the server log with the media position and runway,
  first three per kind per session. And a `rate_chase` beacon fires when
  the realized playback rate over the hitch detector's ~10-second window
  falls under 90% of what was asked while at least four seconds sit
  buffered — once a minute while it persists, carrying the realized rate,
  rendered fps, runway, and the decoder forecast. Supply stalls can never
  wear either label (they require a near-empty buffer; these require a
  healthy one), and the rate measurement now clears on pause and seek so
  it can never fire on a stale window. What Auto should *do* about a
  sustained chase, and what the 12.5 s stop actually is, are decisions
  that now have evidence arriving instead of screenshots.
- **The server could not say which build it was running — again.** `.git` sits
  outside the Docker build context, so the image can only name its commit if
  the deploy passes `PLURX_BUILD_REF`. That was previously "fixed" by having
  Compose forward the variable and documenting that deploys must set it, which
  put the work on a human remembering an environment variable every time and
  failed silently when they didn't. Nobody did: the System page read
  `0.2.0 (unstamped build)` for weeks of daily deploys, and three debugging
  sessions stalled on nobody being able to say what was running.

  `make docker-up` is the Compose deploy now — and it `cd`s into `deploy/`
  rather than passing `-f deploy/docker-compose.yml` from the repo root.
  Passing `-f` turns off Compose's automatic override discovery, so
  `docker-compose.override.yml` is silently ignored: the stack comes up with
  no media mounts, no GPU passthrough, and the transcoder fallen back to
  software. A convenience target that is not equivalent to the command it
  replaces is a trap, and this one sprang on the first real deploy. It is one
  command that stamps the commit itself, and every doc points at it instead of
  at a variable to remember. (It is not called `deploy`: bare metal and
  systemd are equally supported, and they
  stamp themselves from their own checkout because `.git` is right there.) A
  build that still ends up unstamped reports its **compile time** instead of
  the word "unknown", because "did my change land?" is answerable from a
  timestamp. And
  the build is now the first row of the player's stats overlay, where it can be
  read without an admin login and appears in any screenshot — the page and the
  binary are the same artifact, so one line answers for both.
- **The decode rescue was firing on a number that condemns every stream.** It
  switched an Auto session off the original when the measured decode figure
  reached 80% of the frame budget and a few hitches had been seen. That figure
  is `processingDuration` — queue latency on a pipelined hardware decoder,
  which grows as the pipeline gets *healthier*. The proof arrived as a
  screenshot: a 1080p transcode at 7.5 Mb/s with **zero** dropped frames
  reporting 83 ms/frame against a 42 ms budget, the identical "no slack"
  verdict as the 4K remux it had just moved the viewer away from. With that
  gate always true, the rescue was in practice firing on four hitch events in
  twenty seconds, which any two-hour film produces for a dozen transient
  reasons.

  It now judges frames the viewer actually lost — never presented or presented
  out of order — as a rate over a long window: 150 s of playback, 15 lost
  frames, 6 or more a minute. Clearing is that same measure inverted rather
  than a second heuristic, which fixes a related bug where a session the viewer
  called flawless could not clear its own entry (six compositor holds and three
  lost frames over two and a half minutes counted as nine "faults" against a
  bar of four). Entries written by the old gate are discarded rather than
  migrated: they were produced by a test that reads true on everything, so they
  are not measurements. And the overlay's Decoder row states the pipeline
  figure flat and grey instead of in warning amber — a number that accuses
  every stream should not look like a diagnosis.
- **Nothing said why a film had dropped to 1080p.** The rescue announced itself
  in a toast, which vanishes, and the Reason row is the server's verdict on the
  *file* and does not change when the client switches — so a viewer who looked
  five minutes later found no explanation anywhere. The stats overlay now
  carries a **Switched** row, with the numbers, for as long as that session
  lasts.
- **A buffer-quota problem could be remembered as a decode limit.** Quota
  pressure produces exactly what the decode rescue looks for — visible hitches
  on a copy session — so on Auto it fired, blamed the decoder, and wrote a
  per-device per-codec limit that then steered every future playback of
  anything that shape. That is how one browser taught itself that a fast
  machine could not play HEVC 2160p. A session the browser refused buffer on
  still falls back to a transcode, because a smaller stream genuinely fixes
  it, but no longer records a decode limit it did not measure.
- **The first copy segment could out-run the playlist.** `EXT-X-TARGETDURATION`
  is a live playlist's reload interval, and it was declared as the segment
  duration *ceiling* rather than what had actually been published — so a player
  loaded a playlist holding one nine-second segment, played it out, and waited
  the remaining six seconds for its next look at the playlist. Once per film,
  always at the same spot. The tag now tracks the longest segment published,
  and the first segment is deliberately short so the first reload lands with
  time to spare.
- **Changing servers on iPhone and Apple TV left the old server's bearer token
  on the device.** Only the in-memory copy was cleared, so an app killed
  between connecting to server B and signing in to it relaunched holding
  server A's token beside server B's address — and sent it there, in cleartext
  on a LAN, where B answered 401 and A's still-valid session was destroyed for
  answering a question it was never asked. The origin and the token are now
  written together or not at all, through one `SettingsStore` entry point that
  makes every caller name the token belonging with the address it is storing.
  A server rediscovered at a new address keeps its own token, because that is
  a move and not a change of identity.
- **Choosing a discovered plurx server on Apple could spin forever.**
  `NetService` delivers every outcome — the address, the failure, and its own
  five-second timeout — through run-loop sources, and the resolver was called
  from a cooperative-pool thread whose run loop is never spun, so no callback
  could ever arrive: the row stayed "resolving", every other row stayed
  disabled, and saved-session recovery sat on the bootstrap spinner. It now
  resolves on the main run loop, with a deadline one second past the service's
  own so that no future scheduling change can strand a caller again.
- **A 4K HDR disc remux no longer starts a transcode just because it has
  subtitles.** Cold start picked the first subtitle track matching the
  viewer's language whether or not anything had flagged it, so an
  English-audio film with an unflagged English track showed full subtitles on
  every play — and when the only English track was PGS, as on almost every
  disc remux, showing it meant burning it: an encoder slot per play, H.264,
  and the HDR gone. Automatic selection now applies a forced track (whatever
  its format — a film whose foreign dialogue is unsubtitled is not watchable),
  or a default-flagged text track through the free rendition path, and
  otherwise selects nothing. Picking a PGS track by hand still burns it, at
  source height, exactly as before.
- **A seek made during an Apple stream change no longer vanishes.** Two
  server-session replacements must not overlap — they share a `playback_id`,
  so the newer one deletes the older — but the guard enforcing that silently
  dropped any seek or track change that arrived while a replacement was in
  flight, which is what made the tvOS progress bar snap back after a burst of
  30-second step-seeks during a quality change. The newest request is now
  remembered instead, and replayed as exactly one trailing reopen when the
  change lands.
- **A quality or track change that fails no longer takes the film with it.**
  The old session was deleted before its replacement was requested, so a
  create that failed left the player pointed at a playlist the client had
  already removed: the buffer played out, then the stream stalled, and the
  error stayed quiet because an item still existed. The predecessor is now
  retired only once its successor exists; a failed change leaves the current
  stream playing, telemetry running, and surfaces a transient error instead.

### Added

- Playback stats: native HLS (Safari) sessions now attribute hitches to
  playlist segment boundaries, the "fps rendered" figure counts frames that
  actually reached the screen rather than Safari's decode-ahead, and the
  overlay reports the realized playback rate whenever it deviates from what
  was requested.

### Fixed

- **Android told the server nothing about Dolby Vision, so no Android device
  ever kept it.** Absent `dv` means no — the server says so in as many words —
  so every DV title on every Android box took the strip path, and a Profile 5
  source, which has no compatible base layer to fall back to, was re-encoded
  in full. The client now probes `MediaCodecList` for `video/dolby-vision`,
  maps the decoder's profile constants to Dolby's numbering, and claims the
  intersection of that and a display that actually shows DV — never dual-layer
  Profile 7, which stays on the server's strip path where it belongs. Nothing
  on the server changed; it was always deciding correctly from what it was
  told.
- **Lossless Atmos came back as 256 kb/s AAC on the boxes most likely to have
  a receiver.** Audio codecs were claimed only where the device had a
  *decoder*, and a Shield feeding an AVR has no TrueHD decoder — the receiver
  does that job. The claim is now the union of decoder support and what the
  *active route* accepts as a bitstream (Media3's `AudioCapabilities`, which
  reads the HDMI plug extras and, on API 33+, the direct audio profiles), and
  it is recomputed on every decision, because unplugging HDMI or switching to
  the TV's speakers changes the truthful answer. The whole probe also moved
  off the main thread, where it had been running binder IPC per play.
- **An explicit quality choice did nothing, and "Original" made things
  smaller.** The quality menu sent its rung as `force=720`, which the server
  parses as Auto, so picking 720p over a slow link silently direct-played 4K
  anyway; and an Original-quality subtitle burn sent no height at all, so a
  4K remux restarted as 1080p — the exact opposite of what the menu promised.
  `force` now says `auto`, `original`, or `transcode`, and the height rides on
  the session create, where a burn or Original carries the source's own height
  and only a genuine Auto omits it.
- **A subtitle cost the film its resolution and its HDR.** Every
  server-listed subtitle — including an SRT the server would hand over free —
  started a burn transcode, so choosing English subtitles on a 4K HDR remux
  swapped it for a tone-mapped H.264 re-encode. SRT and WebVTT now arrive as
  native HLS text renditions on a copy session that leaves the video stream
  untouched, switching between two of them changes only which rendition is
  selected rather than creating a server session, and only tracks with no text
  to send are burned in. The cold-start rule is now one function with the
  table in front of it: a forced track auto-shows whatever its codec, a
  default-flagged text track auto-shows for free, a default-flagged bitmap
  track does not, and a merely-same-language track never did belong there.
- **A cached transcode resumed at 0:00 and rebuilt itself on every scrub.**
  The session response's `vod` flag — the whole stream already on disk — was
  never decoded, so a cache hit started from the beginning and each seek threw
  away a complete encode to make another. A VOD session now seeks in place,
  like direct play; a live one still reopens, because a live playlist cannot
  be range-sought.
- **A stream the device refused was a black screen.** There was no
  `onPlayerError` anywhere, so a rejected direct or remux stream simply never
  started and said nothing. It now gets exactly one automatic rescue —
  reopened as a guaranteed-compatible transcode at the current position — and
  a second failure is a real error with Retry and Back. Decoder fallback is
  enabled too, so a flaky hardware decoder degrades to software rather than
  spending that rescue; the player also takes audio focus properly and pauses
  when the headphones come out.
- **Toggling "Autoplay next episode" mid-film restarted the film.** The
  listener effect was keyed on the preference, so changing it disposed the
  effect, released the live player, and re-registered on the released one —
  which restarted the episode at the position it had opened with. The effect
  is keyed on the player alone now and reads the preference as it stands.
- **Changing servers left the old server's token on disk.** Only the
  in-memory copy was cleared, so killing the app between connecting to a new
  server and logging in sent the previous server's bearer to the new one over
  plain HTTP — and destroyed the still-valid session on the old one when the
  new one answered 401. Origin and token are written together or not at all
  now, with one owner for the invariant.
- **The quality menu offered rungs that did not exist.** It was a hardcoded
  enum listing 2160p and 1440p for every file, including a 1080p source that
  can only be upscaled into them. It is built from the ladder the server
  advertises for that source, labelled with each rung's bitrate, falling back
  to the old list only for a server too old to send one. Separately, a merged
  collection's "Recently added" sort was a no-op: the client never decoded the
  `added_at` the server sends, so several shares arrived as sorted runs laid
  end to end instead of one interleaved grid.

### Added

- **Whether subtitles cost a session or a restart is the viewer's call now.**
  Any file on iOS/tvOS carrying an SRT/SubRip/WebVTT track opened through a
  copy-HLS session even when its video could have used the raw direct URL —
  identical picture, since the video is repackaged untouched, but a server
  session and a segmenter on every play where the web and Android clients pull
  raw bytes. It bought something real: every text track already exists as a
  rendition, so turning subtitles on mid-scene, changing language, and turning
  them off again never interrupt the picture. Settings → Subtitles → **Subtitle
  switching** now decides which of those two costs to pay. **Instant** is the
  default and is exactly what shipped, so an install nobody touches behaves
  identically; **After a short pause** direct-plays the file and rebuilds it as
  a copy session at the same film position the first time a subtitle is chosen —
  the same clean reopen a bitmap burn already takes. The choice is read once,
  when a title starts, so changing it mid-film never rebuilds the stream under
  the person watching; a track chosen automatically at cold start counts as in
  use, so it is visible from the first frame; and once a text track has been
  asked for the stream keeps its renditions for the rest of the title, because
  dropping back to direct play would be a second restart nobody asked for. A
  file with no native text track direct-plays under both settings — there is
  nothing a session could publish.

### Changed

- **The Apple client asks the server which subtitles can be renditions instead
  of guessing from the codec name.** `SubTrackDto` carries two booleans that
  are easy to confuse: `text` is "there are characters in here"
  (`!is_bitmap_subtitle`), while `native` is "this can be an HLS WebVTT
  rendition" (`is_native_text_subtitle`). They disagree on MP4 `mov_text` and
  on styled ASS/SSA, and it is `native` the segmenter enforces — a non-native
  track is absent from the HLS master and an explicit pick of one is answered
  with 400. iOS/tvOS re-derived that answer locally from a hardcoded codec
  list. It now decodes `native` and prefers it, falling back to the codec list
  only against a server too old to send the field, through the one property
  every caller already reads: the master rendition ordinal, the burn test, the
  cold-start policy, the direct-play guard, and the menu's "Burn-in" label. The
  two lists agree today, so nothing about playback changes — the point is that
  they can no longer drift, and that a track the server declines to publish can
  never shift the ordinal a viewer's pick resolves to.

## [0.2.0] — 2026-07-30

Historical development milestone; no `v0.2.0` tag was cut. Published releases
begin with 0.2.7.

### Added

- **Big remuxes stream in segments.** A remux at or above 40 Mb/s — or one
  whose storage can't stay comfortably ahead of it — is delivered as
  copy-video HLS instead of one progressive file, so Chrome's shallow
  progressive read-ahead stops being the ceiling on 4K playback. The video
  stream is untouched; audio is re-encoded only when the browser can't take
  the source. The player verifies the browser will actually accept the codec
  through MediaSource before taking the segmented path, and **Quality →
  "Original · one stream"** forces the old single-stream delivery when you
  want it.
- **The pre-transcode pass reports itself.** The cache producer — the only
  background job that holds an encoder for hours — now appears in the
  activity header and on the Activity page while it runs: which title, why
  it was chosen, how far through the pass it is, with an admin Stop that
  finishes the current title cleanly. Previously the only way to learn what
  was pinning the GPU was `ps` on the box.
- **Frame-level playback diagnostics.** The stats overlay now watches every
  presented frame and counts five distinct faults — backwards steps, held
  frames, late frames (a compositor hold), single dropped frames, and skips
  — with the spacing between them, what the player was doing within 150 ms
  of each one, the decode cost at the fault against the session's own
  typical, and the realized playback rate versus what was requested. The
  panel also names the transport outright and discloses when a browser
  gives the detector no frame callbacks at all.
- **Decode-margin rescue.** An Auto session on a copy path that measures
  itself out of decode slack — median decode at 80% of the frame budget or
  worse, with visible hitches, over at least 20 s — switches itself to a
  transcode at position and remembers the verdict per codec and resolution,
  so the next Auto play routes straight there and the Reason row says why.
  An explicit Quality → Original always overrides, and a clean explicit
  Original session clears the memory again.
- **Per-mount storage probe.** The server measures what each library mount
  can actually deliver — throughput, cold seek, a sustained trace replayed
  against a simulated client buffer — and reports it in the System page and
  the perf report, so "is the disk fast enough for this file" is a number
  rather than a guess.

### Fixed

- **One frame died at every segment boundary of a 4K HEVC remux.** The
  investigation is written up in `docs/streaming/STUTTER-4K.md`; the shipped fixes,
  in order: the copied stream no longer carries in-band parameter sets that
  its `hvc1` tag promises are absent (a spec violation handed to the
  decoder once per segment); a Dolby Vision source sheds its enhancement
  layer, RPUs, **and the container's DV Profile 7 declaration** — the
  declaration alone made Safari on Apple silicon refuse hardware decode of
  a stream it decodes natively (needs ffmpeg ≥ 7.1 server-side; older
  builds strip the data but keep the box); and the copy path no longer
  advertises `#EXT-X-INDEPENDENT-SEGMENTS`, a claim that is false for
  open-GOP sources and an invitation to discard one leading picture per
  segment.
- **The buffer asked Chrome for five times more memory than it grants.**
  Copied 4K streams targeted 60 s of forward buffer — ~775 MB of a 69 Mb/s
  film against a ~150 MB browser quota — so playback spent its life
  appending, being refused, and evicting near the playhead. Buffer targets
  for copied streams now derive from a byte budget; transcodes keep the old
  targets, which were always within it.
- **The server couldn't say which commit it was running.** `docker compose
  up -d --build` never passed the build stamp through, and the UI hid the
  resulting "unknown" as noise, so the System page read a bare version
  through weeks of deploys. Compose now forwards `PLURX_BUILD_REF`, an
  unstamped build says so on the page, and the deploy playbook stamps it
  automatically.
- Mistyping the password when creating an account no longer locks the new
  user out immediately: account creation and password reset ask for the
  password twice and require a match.
- Library pagination gained first/last buttons; the Libraries page warns
  when no metadata keys are configured and offers the artwork refresh
  directly; the stats overlay and storage block are legible again; home
  rails scroll with arrows and a hover scrollbar, like the rest of the
  noirr apps.

### Added

- **Home video & photos.** A fourth library kind, `home`, turns a folder tree of
  camera files — phone clips, camcorder dumps, scanned photos — into a library
  you can browse, play, and curate. The directory tree *is* the organization:
  `2019/Beach Trip/clip.mp4` becomes **2019** ▸ **Beach Trip** ▸ the clip, and
  titles are the filename verbatim, so "Christmas 2019.mp4" stays *Christmas
  2019* rather than being tidied into *Christmas* by the movie parser. Photos
  are first-class items with a full-screen lightbox (←/→, Esc, swipe), and are
  kept out of *Recently added* so a 2,000-photo import can't bury the home
  screen. Clips play through the ordinary pipeline — direct play, resume,
  quality menu, continue-watching — because a home video is just a video.
- **Capture dates.** Home items carry `recorded_at`, filled from the first
  source that has one: a Kodi `.nfo`, then the container's `creation_time`
  (EXIF `DateTimeOriginal` for photos), then a date on the filename, then the
  file's mtime. "Date recorded" is the default sort for home libraries.
- **`.nfo` sidecars, read exactly once.** A `<basename>.nfo` seeds an item the
  first time it is scanned and is then dead to plurx: never re-read, never
  written. Add a sidecar later and it still seeds on the next rescan; edit one
  after seeding and nothing happens, because the database owns the metadata by
  then and your own edits can never be clobbered by a file on disk. A junk
  sidecar complains once, by name, instead of on every scan.
- **Metadata editing** for home libraries (admin): title, date recorded,
  description, and tags, from a pencil on the item page. Tags are searchable.
  Movies and shows are still owned by their metadata agent and refuse the edit,
  with a message saying why — a hand edit there would vanish on the next
  refresh.
- **Local artwork for home libraries.** No provider is ever called for a camera
  file; art you put beside the media wins (`<stem>-thumb.jpg`, `poster.jpg` in
  a folder), otherwise ffmpeg grabs a frame 20% in, and folders inherit their
  first child's poster. Generated art lives in the artwork cache — plurx still
  never writes anything into your media folders.

### Changed

- Every drill-in page — item, library, category, search — now shares one header.
  The back control sits on the same line as the breadcrumb trail instead of
  floating above it on its own, and always points at the crumb one level up, so
  the button and the trail can no longer disagree about where "up" is.
- The breadcrumb trail records the list you arrived from. Opening a movie from
  the full Movies page now reads **Home / Movies / The Menu** rather than
  **Home / The Menu**, and the middle crumb returns you to the list — including
  for categories and search results. Show → season → episode hops keep it, so
  the trail stays complete all the way down. A deep link with no such history
  still degrades to **Home / Title**.
- 2160p content is labelled `2160p` rather than `4K`, matching every other
  resolution chip in the app.
- Durations under a minute now read in seconds. A six-second phone clip
  labelled "0m" was worse than saying nothing.
- Schema v6 rebuilds the `libraries` and `items` tables to drop their
  kind CHECK constraints — SQLite cannot alter one, and every future media type
  would otherwise repeat the same dance. Kind validation already lives in one
  place per enum. The migration runner now disables foreign keys around each
  migration and runs `PRAGMA foreign_key_check` afterwards, failing loudly
  rather than quietly leaving dangling rows. Existing databases upgrade in
  place; the upgrade is covered by a fixture test that builds a v5 database and
  asserts every row survives.

### Added

- **Scheduled jobs.** plurx can now do its own housekeeping: each library has a
  **scan** interval and a **refresh art** interval (Settings → Libraries, under
  the library's status), and the server has two maintenance jobs — *retry
  unreadable files* and *clean transcode cache*. Everything is **off by
  default**: upgrading a server must not silently give it new habits at 3am.
  Intervals are minutes with a floor of 15, since the scheduler ticks once a
  minute and a real library scanned continuously is a NAS denial-of-service on a
  timer. Per library rather than server-wide because a download folder and a
  finished archive deserve different cadences. When a scan and a refresh come
  due together the refresh wins — it already does everything the scan does, and
  running both walks the library twice for one due moment. Runs are stamped when
  they **finish**, on the library row: stamping the start would make a 40-minute
  scan on an hourly schedule due again 20 minutes later, and keeping the stamp in
  memory would mean a server that reboots nightly either scans every boot or
  never scans at all. Scheduled runs go through the same trigger as the buttons,
  so one can't stack on a scan already in progress; it simply waits for the next
  tick. The decision of what is due is a pure function with its own tests
  (`crates/plurxd/src/schedule.rs`), including the clock jumping backwards —
  which would otherwise park a schedule for as long as the jump.
- **Scan at startup** (off by default, Settings → Libraries). An interval
  schedule can only measure from when the process is running, so a server that
  was switched off overnight ignores everything that landed until its next
  scheduled run — or, with no interval set, until someone presses a button. This
  scans every library once, about 30 seconds after boot: late enough not to race
  the first plays of the morning for the same disks, and enough of a pause that a
  crash-loop can't become a scan-loop against the media volume.
- **Transcode cache cleanup.** The reaper has always cleaned up after sessions
  it knows about; it can't clean up after a SIGKILL, an OOM or a host reboot,
  which leave working directories on disk that nothing will ever claim. On a 4K
  library those are gigabytes, and the only symptom is a disk filling for no
  visible reason. The new job sweeps any directory under the transcode root that
  no live session owns.
- **A file whose probe failed can be read again.** A movie added while its
  permissions were wrong showed `Video —  Audio —` forever: the scan is
  incremental on size and mtime, and `chmod` moves neither, so every later scan
  skipped the file and nothing in the UI offered a way to ask again. Three
  things now close that: the scan retries any file with no media details (in
  place, against the item it already belongs to — re-deriving the item from the
  filename would orphan a home video renamed by an NFO or by hand); a
  **⟳ Reanalyze** button appears on the item page for admins, next to a plain
  explanation of why the dashes are there; and `POST /api/v1/items/:id/reanalyze`
  does the same over the API, reporting per file whether it was repaired, still
  failing, or gone. A scan that fixes something says so — *repaired* is its own
  count, inside `unchanged`, because nothing about the file changed on disk.
- **ffprobe now says why it refused.** It ran under `-v quiet`, so a failure
  produced an exit code and nothing else, and "Permission denied" was
  indistinguishable from "Invalid data found when processing input" — a
  permissions problem and a corrupt file, which have opposite fixes. Failures
  now carry ffprobe's own last line of stderr into the scan report and the log.

### Fixed

- **An item imported by another application never got artwork.** Curator POSTs
  `/api/v1/scan` the moment an import finishes; the handler placed the row and
  stopped. Enrichment lived only in the *full* scan, so a peer-ingested episode
  got a database row and a blank card, and stayed that way — the full scan that
  would eventually have fixed it is off by default. Both scans now go through
  one enrichment path, so they cannot drift apart again; the targeted one
  enriches exactly the items it placed (and the seasons, shows and folders their
  artwork is fetched through), because the caller is holding the connection open
  and waiting.
- **One transient TMDB failure marked an item permanently done.** The enrichment
  queue keys on `metadata_at`, not on `poster_path`, and `metadata_at` was
  stamped whenever the provider answered — including when the poster download
  inside that answer failed. A single 429 therefore meant a null poster forever,
  indistinguishable in the schema from "TMDB has no image for this". Attempts are
  now recorded with their reason (`artwork_attempted_at`, `artwork_error`), a
  half-hourly sweep re-fetches anything matched but pictureless, and each item
  waits a day between attempts so a permanently art-less film costs one request,
  not forty-eight. The sweep is **on by default** — a default of zero would ship
  the bug it exists to fix — and drains the backlog an upgrade inherits with
  nobody pressing anything.
- **Artwork self-healing stays responsive under a large or unhealthy backlog.**
  Retry work now runs outside the scheduler loop, admits one bounded batch at a
  time, and gives every never-attempted row a turn before reclaiming older
  failures. A missing API key, a provider outage, or a store read error no
  longer fabricates a "no image" result and hides the item for 24 hours; only a
  provider path that actually reached an artwork outcome records the daily
  backoff. TV retries preserve healthy ancestor metadata, remember a show id
  resolved for routing, cover hero backdrops as well as posters, and refuse to
  route an unnumbered episode through TMDB Specials.
- **TMDB rate limits no longer eat the rest of a scan.** A 429 or a 5xx was
  treated exactly like a 404: one attempt, permanent failure, artwork silently
  lost for every item after it, run reported as a success. Both are now retried
  with backoff, honouring `Retry-After`. A 404 is still a fast permanent no —
  TMDB has answered, and asking three times is three times the load for the same
  word.
- The crammed `102` form is understood. DVD-era rips write season and episode
  as three digits — `paper.moons.102-med.avi` is S01E02 — and plurx skipped
  every one of them. It is tried only after `S01E02` and `1x02` fail, on a
  standalone three-digit token, seasons 1–9 only: four digits are a year or a
  resolution far more often than they are season 10, and inventing an episode is
  worse than skipping one. Resolution and codec numbers are excluded by name
  (`264` would otherwise be season 2, episode 64), and `x264`, `1080p` and
  `480p` can't match at all because their digits touch a letter. No episode
  title is taken from this form — what follows the digits is the release group,
  and *Episode 2* beats *med*. Anime is deliberately exempt: there, three digits
  after a dash are the absolute episode number, so `One Piece - 102` stays
  episode 102 rather than becoming season 1, episode 2.
- Samples and other extras say that's what they are, instead of claiming the
  episode couldn't be identified. A skip note prints the whole path, so
  "no season/episode marker … in the file name or on the folder holding it"
  under `Paper.Moons.S01E02.DVDRip-GROUP/sample.paper.moons.102-med.avi`
  was the same self-contradiction as before, one layer down: the file was
  excluded on purpose and the message described a different rule. Skip reasons
  are now produced where the decision is made rather than reconstructed after
  the fact, so they cannot drift again. Extras are recognized two ways: the
  Plex/Jellyfin `-trailer` / `-featurette` / `-sample` suffix convention, and
  the words *sample*, *trailer*, *proof*, *screens* where an episode title
  cannot be — before the marker, or anywhere in a hash-named file that borrowed
  its folder's marker. *sample* counts anywhere, since no real episode title
  contains it; the others are left alone inside a title, so
  `Show.S01E02.The.Trailer.Park` is still an episode. This also catches extras
  that carry a perfectly good marker of their own (`Show.S01E02.sample.avi`),
  which previously attached to the episode as a second version and, tying on
  resolution, could be picked ahead of the real file.
- Episodes whose filename is a hash are found by their release folder. A common
  torrent shape puts every identifying token on the directory —
  `Paper.Moons.2004.S01E06.The.Long.Wednesday.Number.2.480p.DVD.x265.GROUP/` —
  and names the file inside `956a4a82d3e71a92e95bc3658e6978d7.mkv`. The parser
  only ever regexed the *filename*, so every one of these was skipped, and the
  skip note printed the full path while claiming there was no `S01E06` in it —
  a message that contradicted itself on screen. The marker is now read from the
  immediate parent directory when the filename hasn't got one, which is where
  the show title has always been read from anyway; the folder above the release
  still wins the show name, so a file under `Paper Moons/Season 1/` is still
  *Paper Moons* and not *Paper.Moons.2004*. Two things deliberately do not
  inherit a folder's marker: a `Season 02` directory, which carries a season but
  no episode, and a file whose own name says it isn't the episode (`sample`,
  `trailer`, `proof`, `screens`, `rarbg`) — a 30-second sample beside the real
  file would otherwise attach to the same episode and, on a resolution tie, sort
  ahead of it. The skip message now names both places that were checked.
- A scan that reports errors now says which files and why. The scan report has
  always carried two things — a count and a list of human-readable problems —
  but only the two library-wide failures (a missing root, an unreadable
  directory) ever filled the list. The two *per-file* failures did not, so a
  scan that hit a bad file showed a red **2 errors** in Settings with nothing
  underneath it and no way to find out which two of three hundred files were
  meant. Worse, one of the two logged nothing either, so the server log couldn't
  answer the question the UI had raised. Both now name the path and the cause:
  a file the walk listed but couldn't stat says whether it's permissions, a
  broken symlink or a file moved out from under the scan, and notes that the
  existing record was kept; a file ffprobe refuses says it was added without
  codec or duration, which is what makes its later playback decisions guesses.
  The rule is now an invariant on the report — no error is counted without a
  line describing it *and* a log line at ERROR level — and it is what the new
  tests check. ERROR rather than WARN so that setting the log view to **Errors**
  narrows it to exactly the files a scan complained about, which also means they
  are still findable after a few hundred lines of metadata fetching have rolled
  through the log's ring buffer.
- The scan counts no longer read as more events than there were files. A file
  ffprobe refused was counted as both *added* and an *error*, so two bad new
  files produced "2 added … 2 errors" — four numbers for two files, with nothing
  saying they were the same two. The counts are now explicitly two different
  kinds of thing. What happened to a file's record — added, updated, unchanged,
  skipped, or the new *unreadable* — is a partition: every file the walk found
  lands in exactly one, and they sum to the total, which a test now asserts.
  Whether it came through cleanly is a flag on top: the new *degraded* count is
  a subset of added and updated, and is displayed attached to them — "2 added
  (2 incomplete)" — rather than as an unrelated number further down the line.
  Moving those files out of *added* was the other option and would have been
  worse: the scan would report nothing added while two new items sat in the
  library, so the overlap is kept and simply stated.
- Skipped files are grouped by show instead of listed one per file. A show
  whose files carry no `S01E02` skips *every episode*, so one mis-named series
  produced two dozen near-identical lines and a real library produced 187 —
  which the ten-line cap then truncated into "…and 177 more", the least useful
  possible summary of a problem with exactly three causes. The report now says
  `skipped 168 files in /8tb/tv/Paper Moons — no season/episode marker`, one
  row per folder, worst first, expandable to a few of the filenames. Grouping is
  by the folder directly under the library root, because that is the unit the
  operator acts on: grouping any deeper reproduces the per-file list one level
  up. Counts still cover every file; only the samples are capped.
- Scan problems are boxed and scroll in place instead of printing into the
  libraries table. A TV scan reporting 187 skips pushed every other library off
  the screen and turned the settings page into a log dump; the list is now a
  fixed-height panel that scrolls, so a row is the same size whether its scan
  found one problem or a thousand. Long release-group paths wrap inside the box
  rather than stretching the column, and a panel holding real failures gets a
  red left spine that a skips-only panel doesn't — bad scans stay spottable at a
  glance now that the text itself is contained.
- Skipped files say which ones. "1 skipped" meant a file the library kind
  couldn't identify, most often an episode with no `S01E02` in the name sitting
  in a Shows library, and the only way to find it was to guess. Skips are listed
  by name, with what was expected, in quieter ink than the errors they sit
  beside — they are usually a stray trailer, not a problem. Both lists are
  capped so a pathological library can't produce a page-long status line, with
  a trailing count of what was left out; errors claim the cap before skips do.
- Closing the player while it is fullscreen now hands the screen back. Fullscreen
  belongs to the browser rather than to the page, so hiding the player's own UI
  did not end it: `#player` stayed the fullscreen element and the tab kept the
  whole display with nothing drawn on it. On a desktop that reads as a black
  screen you press Esc on out of reflex; an iPad has no Esc, only Safari's own ✕
  in the top-left corner, so until you find it the browser is unreachable and
  the app looks hung. Every exit runs through this path, including the automatic
  one when a film ends with nothing queued behind it. A picture-in-picture window
  is closed on the same occasion and for the same reason — it is the browser's
  window, and emptying the video element leaves it open, playing nothing. The
  fullscreen button can also now turn *off* iPhone-style video fullscreen, which
  it was able to enter but not see: `document.fullscreenElement` never reports
  that mode, so pressing the button a second time did nothing.
- The Docker deployment no longer shares a Compose project with anything else
  on the host that happens to live in a directory called `deploy`. Compose
  names a project after the directory holding its file, so plurx's was
  `deploy` — and two stacks that resolve to the same project name *are* one
  project: `docker compose ps` in either lists the other's containers, and `up
  --remove-orphans` or `down` in either **deletes** the other's, on the
  reasoning that they aren't in the compose file it just read. The container
  disappears rather than exiting, so there is no exit code, no restart, and no
  log left to read; `restart: unless-stopped` cannot help something that no
  longer exists. `container_name: plurxd` hid the collision rather than causing
  it, by keeping the service off the `<project>-<service>-1` naming that would
  have made it obvious. The project is now pinned to `plurx`, and the data
  volume to `plurx-data` rather than `<project>_plurx-data`. Read **Renaming
  the data volume** in `deploy/README.md` before upgrading: pointing plurxd at
  a volume that doesn't exist yet is not an error — Docker creates an empty one
  and plurxd initialises a fresh database in it, which looks exactly like
  losing your library.
- A `docker stop` no longer becomes a SIGKILL. plurxd drained in-flight
  requests without a deadline, and a playback response is a stream: a paced
  remux holds its connection open for a quarter of the film's runtime, and an
  HLS playlist poll is only ever moments from the next one. Waiting for all of
  them to finish meant never finishing, so Docker spent its ten-second grace
  period achieving nothing and then killed the process — which surfaces as exit
  137, indistinguishable at a glance from an out-of-memory kill. The drain is
  now capped at five seconds, comfortably inside that grace period, and logs
  what was still open when it gave up.
- Items are no longer marked watched minutes in. The web player treated the
  `ended` event as "the film finished", but `ended` fires at the end of the
  media the browser *has*, which is not the same thing: a remux is a
  one-directional pipe that stops early whenever its session is reaped or
  ffmpeg exits, and an HLS playlist that stops growing reads as complete. On
  that signal the player posted the full runtime as the position, which cleared
  the server's 95% threshold — and since the watched flag is deliberately
  sticky, one truncated stream marked a film watched for good and told Trakt so.
  `ended` now only counts as completion when the playhead really is at the end;
  short of that the true position is recorded and playback resumes from there,
  giving up after three failures at the same spot rather than looping. The
  player also no longer offers a growing stream's `duration` as the runtime —
  only direct play's own duration is the whole file — and the server clamps a
  reported position to the runtime so a resume point can't land past the last
  frame. Anything already mis-marked can be cleared with **Mark unwatched** on
  the item.
- On a touchscreen, the playback-info panel no longer buries the player
  controls. It had no size limit and no close affordance — touch has no `i` key
  to press — so opening it covered both control bars with no way back. It now
  carries a close button, scrolls internally, and is capped against the top
  bar's real height (it wraps to three rows on a narrow screen), remeasured on
  rotate. It stays a card rather than stretching corner to corner, and is only
  as tall as what it holds, so on a tablet it covers about a sixth of the screen
  instead of most of it; it fills the width only where the screen is too narrow
  for the card. The quality menu is bounded the same way, and the two panels
  take turns rather than stacking.
- Remux streams are no longer delivered as fast as the link allows. A `-c copy`
  remux was a disk-to-socket pipe braked only by the browser's buffer, measured
  here at over 200× real time; because every seek opens a fresh stream, seeking
  meant repeated line-rate bursts. On Wi-Fi that monopolises airtime for the
  duration, and a client whose DHCP lease came up for renewal during one could
  lose the lease and then struggle to reacquire it: the client's own requests
  are 802.11 unicast to the AP and so are ACKed and retried by the MAC layer,
  but the server's reply has to cross a downlink queue that the burst is busy
  filling, and if it is group-addressed it gets no ACK, no retry, the lowest
  basic rate, and a wait for the next DTIM. Streams now burst 30 seconds
  flat-out (so starting and seeking stay instant) and then settle to 4× real
  time,
  configurable in **Settings → Playback → Delivery speed**.
- Seeking no longer stacks transcode sessions. Each seek started a new session
  and left the old one for the idle reaper, so up to ~75 seconds of a second
  ffmpeg kept encoding after every seek, without bound. A new session now
  supersedes that viewer's previous session on the same file immediately.
- The web player no longer strands hls.js instances. Overwriting the live
  instance on seek, audio switch, or fallback left the old one polling a
  playlist that never ends, forever; each one also re-fetched segments from the
  session it was supposed to have left behind.
- Fixed a progress-timer leak on auto-next: each episode transition left the
  previous episode's 5-second progress poster running, so after N episodes N+1
  reported concurrently.
- `POST /api/v1/client-log` is rate-limited to 30 reports/minute. A browser
  looping on an error could otherwise flush the entire 2000-line log ring in
  seconds, erasing the history an operator opens the page to read. Suppressed
  reports are counted and reported rather than silently dropped.

## [0.1.0] — 2026-07-22

First numbered development milestone; no `v0.1.0` tag was cut. Everything
before this point was developed under the
placeholder version `0.0.1`, which never moved and never corresponded to a tag;
the entries below describe what that work amounts to rather than reconstructing
a hundred commits of history.

### Added

- **Media server.** Library scanning for movies and TV (filename parsing,
  incremental rescans, filesystem watching), TMDB and AniList metadata with
  cached artwork, and per-user watch state including resume positions.
- **Playback.** Direct play where the client can already decode the file,
  remux into a browser-friendly container where only the container is wrong,
  and HLS transcode where it isn't — chosen per client from advertised codec
  support. Hardware encode via NVENC, QuickSync, VA-API, and VideoToolbox, each
  validated by a test encode at startup so only paths that actually work get
  used.
- **Web app.** A single-file SPA that doubles as the admin UI: browse, search,
  a custom player overlay with subtitle and audio track selection, quality
  override, intro/credit skip, autoplay, and Chromecast/AirPlay handoff.
- **Plex compatibility.** A Plex Media Server API façade plus GDM discovery, so
  existing Plex clients connect directly without knowing plurx exists.
- **Clients.** Android and iOS applications alongside the web app.
- **Operations.** Container image with a hardware-transcode-capable ffmpeg,
  Prometheus metrics at `/metrics`, an in-process log buffer surfaced in
  settings, and health probes.

### Changed

- Version numbering is now real: the workspace carries a semantic version, the
  binary is stamped with the git commit it was built from, and `/api/v1/server`
  reports both. See [docs/RELEASING.md](docs/RELEASING.md).

[Unreleased]: https://github.com/pjunod/plurx/compare/v0.13.0...HEAD
[0.13.0]: https://github.com/pjunod/plurx/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/pjunod/plurx/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/pjunod/plurx/compare/v0.10.1...v0.11.0
[0.10.1]: https://github.com/pjunod/plurx/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/pjunod/plurx/compare/v0.9.3...v0.10.0
[0.9.3]: https://github.com/pjunod/plurx/compare/v0.9.2...v0.9.3
[0.9.2]: https://github.com/pjunod/plurx/compare/v0.9.1...v0.9.2
[0.9.1]: https://github.com/pjunod/plurx/compare/v0.7.0...v0.9.1
[0.9.0]: https://github.com/pjunod/plurx/compare/v0.7.0...e3eec613f9de4b2f1a9c705ce058bc14d55a16fc
[0.8.0]: https://github.com/pjunod/plurx/compare/v0.7.0...000300ccfcd98b7b3a2221d7031420cd99748bfd
[0.7.0]: https://github.com/pjunod/plurx/compare/v0.3.0...v0.7.0
[0.3.0]: https://github.com/pjunod/plurx/compare/v0.2.8...v0.3.0
[0.2.8]: https://github.com/pjunod/plurx/compare/v0.2.7...v0.2.8
[0.2.7]: https://github.com/pjunod/plurx/releases/tag/v0.2.7
