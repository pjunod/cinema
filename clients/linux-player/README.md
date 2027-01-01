# plurx Player (Linux)

This is the launcher half of the native Linux player in [the Linux player plan](../../docs/clients/LINUX-PLAYER-PLAN.md). Browsing stays in the plurx web app. When Settings → Playback → **Dolby Vision playback on Linux** says **plurx Player (Linux)**, a cold Play of a local Dolby Vision file in a Linux browser mints a one-time handoff code and opens `plurx-player://play?server=<origin>&code=<code>`. Other formats and clients on other operating systems keep playing in the web UI; the setting is disabled outside Linux. This launcher handles that URL: it redeems the code for a token scoped to one file, asks the server how to deliver the file, plays it in mpv, and keeps the server informed until mpv closes. It is Python 3 with the standard library only (`urllib`, `json`, a Unix socket for mpv's JSON IPC, `subprocess`), and uses the separately installed system `mpv` plus `zenity`.

Status: 0.5.0 source consolidates Cinema onto the system mpv and removes the
bundled renderer from the Debian package. Validation and installation remain
pending in the [release ledger](../../docs/clients/LINUX-PLAYER-CINEMA-UI.md).

## Install and run

Install the package (see [Packaging](#packaging)), or run it from a checkout with a system mpv 0.36 or newer (older releases lack the `user-data/` properties Cinema uses; the launcher refuses them by name):

```sh
clients/linux-player/plurx-player 'plurx-player://play?server=http%3A%2F%2Fmedia1%3A8096&code=CODE'
```

`man plurx-player` covers the options, the URL and the files below. `--mpv PATH` picks the mpv binary, followed by the `PLURX_PLAYER_MPV` environment override. By default the player uses the installed Cinema Jellyfin wrapper at `/usr/lib/plurx/cinema-jellyfin/mpv` when system mpv can load Cinema's FFmpeg libraries. If the wrapper is missing or incompatible, it tries `/usr/bin/mpv`, then `mpv` on `PATH`. `--ca FILE` adds a CA for a server with a private certificate. Python uses the system CA store, and the path is remembered for that server.

The package (`debian/`, see below) installs the code under `/usr/lib/plurx-player`, the launcher as `/usr/bin/plurx-player`, and `plurx-player.desktop` with `MimeType=x-scheme-handler/plurx-player;`. dpkg's `update-desktop-database` trigger registers the scheme. There is deliberately no `xdg-mime` call in `postinst`: that runs as root and would edit root's associations, not the user's.

## Check speakers and picture

Open **Cinema Setup** from the Linux application menu or run
`plurx-player --check-setup`. Select a clip, read the cue, and press
**Play check**. Start at low volume. Each clip ends automatically. Choose
what you saw or heard, **Unsure**, or skip the question. After a failed
check, select the intended output and retry from the beginning.

| Check | What to look or listen for |
|---|---|
| Stereo, 5.1 or 7.1 FLAC | Three quiet seconds for receiver lock, then one chime per channel, clockwise from front left, bass last on surround |
| E-AC-3 5.1 | Same timing as six-channel FLAC. Check the player output for PCM or encoded audio. This clip contains no Atmos objects. |
| SDR levels | Six near-black steps, a continuous ramp and six near-white steps |
| SDR alignment | Red, green and blue grid with square cells and a complete white perimeter |
| PQ windows | Six source luminances from 100 to 2000 nits. Tone mapping can merge steps. |
| Profile 7 | A bright plus exists only in the enhancement picture. Base-only playback is flat. Check the native layer report separately from RPU metadata. |

The guide runs the packaged clips through Cinema's selected mpv, controls,
private configuration and current PipeWire codec policy. It makes no server
request and changes no playback preferences. A local clip does not exercise
server delivery or object rendering. **Advertised** describes the default
sink and build marker. **Player** samples mpv's output, which can use another
device if configured. A change in mpv’s selected audio device invalidates
the run even when the format stays the same. With automatic or unavailable
device selection, physical continuity remains unverified.
**Transmitted** stays unmeasured unless you enter an
independent analyzer reading for that run. **Viewer** is your own observation.
A TV or receiver badge cannot establish FEL reconstruction or Atmos rendering.

**Display measurements** stores peak and black in nits, gamut and display
or projector mode by your local nickname. Use separate names for different
picture modes. To remove one profile, select its name and **Reset this display**.
These meter notes stay in `display-measurements.json` in the player's config
directory. They do not change tone mapping or advertise a display peak.

**Record mode changes** adds up to six recent output samples when the mode
changes during subsequent checks. **Review or save results** previews up to
eight runs. Only saving to a new file exports the text. No sink or display
name, profile, raw log, path or account data is included. Closing setup
discards the session history.

Maintainers can regenerate the bundled media with
`python3 packaging/make-setup-clips.py` from this directory in a full checkout
(FFmpeg with libx265 and the repository's libdovi-authored P7 fixture).
`python3 packaging/check-setup-clips.py` checks the decoded channels, timing,
enhancement pattern and clip playback using FFmpeg, FFprobe and mpv with
null outputs. Physical HDMI and visible output require a separate attended check.

## mpv configuration

The launcher runs mpv with `--config-dir=$XDG_CONFIG_HOME/plurx-player/mpv` (by default `~/.config/plurx-player/mpv`), so plurx Player has its own optional mpv configuration and never reads the general `~/.config/mpv`: a stray `vo=` or `tone-mapping=` there would silently defeat the closed-form mapping. The directory does not exist by default; an `mpv.conf`, `input.conf` or script placed there applies to plurx Player only. For a qualified renderer that implements them, Dolby Vision options belong there: `dv-brightness=absolute` maps for the panel's real luminance (Dolby's absolute rendering) instead of the default `relative`, which follows the desktop's HDR brightness setting; `dv-cm4-trims=no` / `dv-cm29-trims=no` turn off each family's creative trims. Cinema's bundled on-screen controls work without it (the launcher does not pass `--no-config`). The options the player depends on (`--vo=gpu-next --gpu-api=vulkan --hwdec=auto-safe --target-colorspace-hint=yes`, the IPC socket, `--idle=yes --keep-open=yes`) are on the command line, which mpv applies over any config file. When PipeWire reports the audio route and mpv has PipeWire output, the player sets `ao=pipewire` and follows later route changes, so an `ao=` line in this directory's `mpv.conf` applies only until PipeWire reports a route (after that the player keeps setting `ao` itself). That keeps passthrough on the sound server whose sinks the route claim names: a stream that cannot start takes mpv's PCM fallback there instead of moving to another driver. `--ytdl=no` is always passed: the player only opens plurx URLs from an allowed server, and mpv's ytdl hook would otherwise run `yt-dlp` on anything else. mpv also starts without `LD_LIBRARY_PATH`, `LD_PRELOAD` or `LD_AUDIT`, which would otherwise override system library selection or inject code into it (see [Packaging](#packaging)).

## Choices for this title

Quality shows the available encode heights and explains unavailable choices.
On an active Dolby Vision track, a Cinema renderer exposing `dv-brightness`
also offers desktop-relative and absolute mapping. Automatic mapping uses
the renderer configuration. These are local brightness choices.

Choices are saved per viewer, file, edition and output chain: the display
connectors, the audio sink, and the equipment connected behind them. The player
identifies that equipment from the connector's EDID in `/sys/class/drm` (its
vendor, product, serial and name, and the HDMI physical address, which an AV
receiver sets for itself). A TV connected directly and the same TV behind a
receiver therefore keep separate choices. A change of sound, display or
equipment counts once it has lasted three seconds. When the equipment cannot be
identified, playback carries on with the current choices, and changes apply to
the session only. A receiver that passes the TV's EDID
through unchanged cannot be told apart from the TV.

A Dolby Vision Profile 7 or 8.1 title whose HDR10 base carries HDR10+ of its own
also offers **HDR10+ (authored)**. The server reports this fact
(`source.hdr10plus_authored`), and only after it has checked the file. The
player asks the server for the title's HDR10 base
(`overrides.compatible_hdr_base` on the decision) and plays what the decision
answers:
- **remux:** the stripped copy;
- **direct play:** the file read without its Dolby Vision, through mpv's
  `format` filter with `dolbyvision=no`, which keeps the base's HDR10+ side
  data.

A Profile 7 enhancement layer does not contribute. Unavailable states explain
themselves:
- not checked yet;
- no HDR10+ of its own;
- original quality only;
- a renderer that cannot drop Dolby Vision.

A saved choice the title cannot honour plays Dolby Vision and stays saved.
libplacebo uses the HDR10+ scene metadata when it tone-maps. The player cannot
switch between separate video streams, and it makes no claim about the signal
received by a TV.

Settings adjusts zoom and audio and subtitle delay. Reset title choices
returns to automatic quality, Dolby Vision, configured mapping and delays, and the tracks
requested at launch or the server defaults. Explicit launch selections,
including subtitles Off, take precedence over remembered tracks. A changed
track number can match a unique track with the same programme facts and
full language tag, including script and region. Without an explicit or saved
choice, a specific mpv `alang` or `slang` variant such as `pt-BR` or `zh-Hant`
can select a unique match. Unmapped local tracks are
session-only. A rejected caption burn during a change keeps the current stream.

Direct files exposing multiple mpv editions list them in Settings. Each cut
has local resume and track choices. Only the initial edition reports progress
to the server, whose item progress has no edition key. Stay in direct mode
to retain edition selection. An HLS playlist does not expose the edition list.
Advancing to Next restores the configured edition. From this directory,
`python3 -B tests/check_mpv_editions.py` exercises two synthetic cuts using
ffmpeg and software-only mpv with null audio and video outputs.

Autoplay stays in `playback.json`. The old global quality is ignored.
Private records under `titles/` use a hash of the server origin, viewer,
item, file, edition, mpv display names and PipeWire sink. Rotating stream
URLs do not change the key. If a required identity is missing, changes last
only for this session. The key describes reported outputs and cannot detect
a different physical receiver behind unchanged output names. The initial
Auto picture establishes the active screen and edition. A saved quality
or track change can then cause one provisional restart at the current
position. An unavailable saved quality falls back to Auto. Select Auto to
forget it.

## Atmos on the ROG’s built-in speakers

For direct playback, Cinema checks for a prepared object render of the selected
E-AC-3 JOC or TrueHD Atmos track. The server binds the render to the exact
source generation. Cinema selects it automatically when PipeWire reports the
ROG's built-in speaker port and the tuned speaker sink is available. It can
pin the tuned sink for this player while preserving the system default.

The original track remains available. Cinema restores it when the speaker
route changes. Missing or stale assets and playback through other devices
use ordinary audio selection. The server expects completed stereo WAVE
assets from the rog_audio `prepare-cinema-atmos` command in its runtime cache.
This path uses direct playback with a matching zero-origin source timeline.

## Renderer qualification

Cinema owns controls, server sessions and its isolated mpv configuration.
The selected system mpv owns decoding, Dolby Vision reconstruction, FEL
composition, sampling precision and HDR output. Cinema reads its compiled
capability using `--no-config --version` with a three-second deadline and the
same loader-variable cleanup as playback. Only the exact `native-dovi-api-1`
token in `List of enabled features:` enables the native P5/P7/P8 claim. That
renderer contract identifies raw-RPU grading, enhancement-layer pairing and
the required provider SDK 2 boundary; it is a build capability, not a runtime
switch or a version comparison.

Without the marker (including probe failure), Cinema keeps playing with the
selected binary and asks the server for its compatible HDR10 conversion route.
The decision and playback-control capability documents both omit native Dolby
Vision. Explicit overrides and saved quality choices still apply. A marker
reports compiled support, not actual display calibration or physical HDR
acceptance. The ROG renderer must be updated from its unmarked 5.1 build to
the marked 5.2 build before the frontend is installed and qualified.

Historical mpv patches and CPU controls remain in this source tree for
reproducibility. They are neither built nor installed by the 0.5.0 package;
passing those controls does not qualify a system mpv. The launcher retains
`--vo=gpu-next --gpu-api=vulkan --hwdec=auto-safe
--target-colorspace-hint=yes` and loads Cinema through standard mpv Lua/IPC.

## Playback controls

The native player draws Cinema-style controls inside mpv's video surface:
white title/transport controls over dark gradients, a blue full-film timeline,
±10/±30-second buttons, play/pause, Audio, CC, Settings, Playback info and
Fullscreen. The stock OSC is disabled; the system renderer supplies the
video surface and its supported Dolby Vision options.

Drag the timeline to preview; release to seek. Left/Right seek ten seconds
immediately, including when controls are hidden. Tab focuses controls; with
the timeline focused, Left/Right preview and Enter commits. Escape cancels a
preview before closing a menu. Space commits a preview and toggles playback.
Menu arrows or Tab choose a row; Enter activates it. Controls hide after four
seconds while playing, except during a preview or an open menu; paused
playback keeps them visible. Mouse movement reveals them.

Beside the title, quality pills mirror the web player's: resolution of the
decoded frame, dynamic range (the file's grade, with an arrow when mpv renders
something else, e.g. `DV P7 → DV P8`, `DV → HDR10` or `DV P7 → HDR10-E`), the
active Dolby Vision enhancements and the audio format. RPU and DYN mean mpv
applied the RPU and the per-shot display mapping on this machine (RPU is not
claimed on a Profile 7 → 8.1 delivery, where it is a pass-through). EL means
the native Dolby renderer composed the enhancement layer into the picture it is
mapping now: the private mpv's `native-dovi-target-state` reports this as the
level `enhancement-layer-composed`, which follows the frame on screen and drops
when that frame maps without the layer, even while mapping continues, and on a
failed render or a reset. An mpv without that field, or a non-native renderer, keeps
the older inference (a dual-layer Profile 7 stream reached the private build).
Neither plurx nor mpv says whether that layer is full or
minimal, so FEL appears only when the server reports it (for example a
server-reconstructed picture). Playback info adds the mapper line and why each
enhancement is or is not active.

Audio and subtitle menus list tracks mpv actually has, including loaded
sidecars. Library metadata comes from the handoff's restricted context:
title, series and episode identity, year, runtime, air date and synopsis.
Both Info buttons open the same scrollable Playback info panel. It reports
mpv's decoded frame, OSD window and active video-area dimensions, codec/pixel format, input color
and Dolby Vision/PQ/HLG observations, VO target color/peak, active renderer
and hardware decoder, estimated FPS, packet bitrate, renderer/decoder drops,
stream/decoded/output audio, sync and demuxer buffer/input-rate estimates.
Delivery method, transport and session kind come from whitelisted launcher
facts. Missing observations read Unavailable; the panel refreshes only while
open, including while paused. Target properties describe mpv's output target,
not measured panel luminance or proof of physical HDR output. The panel does
not expose media URLs, session credentials, private paths or synopsis text.

Quality offers Auto, Original and the server's advertised encode heights.
Changing it retains the full-film position and paused state. A provisional
session has a separate owner ID; the old session stays live until the new
file loads and playback restarts. Admission, decode or timeout failure keeps
or restores the old stream. The toolbar shows the requested mode and actual
decoded resolution separately. Native playback has no browser MSE transport,
so the web's Original · one stream transport experiment is not a separate
quality mode here.

Next episode uses the server's immediate ordered successor, across season
boundaries. It advances only this handoff token's file scope, with an atomic
expected-predecessor check; expiry and sign-out revocation stay unchanged.
It does not grant library browsing. Autoplay requires a position within one
second of the known film end, capped at 5% of the title. For a growing HLS
playlist, the producer must also report completion. An interruption offers
Retry and keeps the actual position. A seek target counts as progress only
once the replacement starts playing.

A newer film seek cancels a stalled rolling open before releasing its session.
The launcher ignores events from the replaced mpv playlist entry. During a
quality or audio route change, the latest seek waits for commit or rollback.
Settings saves autoplay and the selected quality in `playback.json` beside
`servers.json` only in older releases. Current builds store quality separately
for each viewer, edition and output. See [Choices for this title](#choices-for-this-title).

Intro/credits markers, browser PiP and watch-and-browse are outside this
native overlay. An older server can still play, but the overlay explicitly
reports that its metadata/next endpoints need a server update.

The script is installed beside the Python modules as
`plurx_player/scripts/cinema.lua` and loaded with an explicit `--script` path.
`script-opts/cinema.conf` under the player's mpv config directory can set
`accent=6EA8FE` (RGB hex) and `hide_ms=4000`. The behavioral scenarios run in
Lua 5.2 during Debian package tests:

```bash
lua5.2 clients/linux-player/tests/test_cinema.lua clients/linux-player/plurx_player/scripts/cinema.lua
```

The virtual-display render checks layout/input only. HDR-display visual
acceptance and installation are recorded separately in the release ledger.

## Picture on the TV

Settings → **Picture on the TV · Dolby Vision** sends the picture to a television on HDMI that takes low-latency Dolby Vision, directly or through an AVR. **Picture on this desktop** is the default. The choice is saved in `playback.json` and applies the next time you press Play; the menu says so. It is never chosen automatically, because lending the television takes it out of the desktop.

How it works ([tv_route.py](plurx_player/tv_route.py)): the display-stack project's tools do the display work. `dv-hdmi-lease` takes the connector out of the GNOME desktop, leases it to mpv, and puts the desktop back on every exit path. mpv from the same patch series renders on the lease with `--gpu-context=drm`, maps Dolby Vision itself to the television's own target (`dv-sink-json` reads it from the EDID), and sends the low-latency Dolby vendor InfoFrame instead of HDR10 metadata. For a television that takes low latency only as YCbCr 4:2:2, `dv-hdmi-output` sets that format on the lease before mpv starts. After playback, `dv-hdmi-reset` clears the InfoFrame and the format, which the NVIDIA driver would otherwise keep under the desktop. At every start, whatever the choice, the launcher runs `dv-hdmi-lease restore`, so a killed run never leaves the television out of the desktop.

The entry is selectable only when every check passes, and otherwise shows why:
- the display tools are installed;
- this mpv maps Dolby Vision itself and has the lease options;
- the desktop supports DRM leases (GNOME 48 or later), and an external display is connected beside the desktop's own screen;
- the television advertises low-latency Dolby Vision. One that takes it only as YCbCr 4:2:2 also needs `dv-hdmi-output` (dv-hdmi-tools 0.2.0) and an NVIDIA driver with the output-format properties (620.73.04 has them, 615.71.09 does not).
- GTK 4 for Python is installed (`python3-gi`, `gir1.2-gtk-4.0`, which the package recommends).

When a chosen television cannot be used, or its lease fails at start, playback opens on the desktop before capabilities go to the server. The menu then shows **TV not used** with the reason.

On the television, mpv has no window and so no keyboard or mouse. The launcher opens a small **plurx Player · TV** window on the desktop ([control_window.py](plurx_player/control_window.py)). It forwards each key to Cinema's own bindings (space, arrows, Enter, the menus), keeps the laptop from idling or suspending, and stops playback when you close it. If the window goes away for any reason, the launcher stops playback, because nothing else could pause it. A start counts as good only once mpv reports its output open (`--force-window=immediate`), so a renderer that cannot drive the lease also falls back to the desktop. A remote in the web app would need the server to relay commands; that is a separate effort.

The capabilities document is the desktop's native Dolby Vision claim plus `display.dolby_vision_mode: "lldv"`. The server reads that field as a diagnostic only (`caps.rs` `DolbyVisionMode`), because the player maps the same streams either way.

Not yet run on a television: the attended check decides whether the television accepts the public Dolby payload.

## Local presentation snapshot

During playback, use the private `mpv.sock` for the Cinema instance under
test. From this directory (or `/usr/lib/plurx-player` after installation), run

```bash
python3 -m plurx_player.presentation "$XDG_RUNTIME_DIR/plurx-player-XXXXXXXX/mpv.sock"
```

Replace the example directory with the actual runtime directory. Each invocation
reads one batch plus a final visibility check on a separate connection and
prints one local JSON object.
It never starts a sampler in the playback loop or sends results to the server.
VO queries can take video-thread time. Take spaced snapshots, once after the
controls settle and once after auto-hide. The overlay publishes only visibility
transitions. `controls_shown` is null if the two reads disagree or the marker is
absent. Sample start and duration use the monotonic clock in nanoseconds.

- A null field means no usable observation. Zero drops and an explicitly
  inactive enhancement layer remain distinct from missing evidence. Decoder
  drops, VO drops, pause, cache wait and seek are separate. Display-sync
  mistiming and estimated delays cannot confirm missed refreshes.
- `vo_pass_history` gives each fresh or redraw pass's own sample count, last
  time and nearest-rank p95/p99 in nanoseconds from [mpv](https://mpv.io/manual/stable/#command-interface-vo-passes).
  Pass order can change and histories can overlap controls states or earlier
  snapshots. Do not sum them, assign them to individual frames, or infer
  composition counts from them.
- `outputs` lists displays covered by the window. `loaded_interop` lists
  loaded drivers. The native renderer's active generation can report current
  EL composition and NLQ. None establishes a direct import or plane layout.
- `renderer_import` comes from the Cinema renderer's `native-dovi-import-state`
  when the installed mpv provides it. Per layer of the frame presented by the
  last successful render it reports `hwdec` (a decoder surface mapped through
  the named interop), `upload` (planes copied from system memory), `failed`
  (the frame carried the layer but its setup failed, so the base layer was
  rendered alone) or `none`. It adds the decoder format and any hardware
  subformat, and for a mapped layer the mapped format and size. For `hwdec`,
  `acquired` says whether the renderer actually mapped the surface through the
  interop; it acquires an enhancement layer only when it composes it. A `hwdec`
  path is a mapping, not proof that no later pass copies the picture, and it
  carries no plane layout or modifier.
- `renders`, `composed_fresh` and `composed_reused` only increase. Difference
  two snapshots with the same `generation` to count enhancement-layer
  compositions made in a render versus reused from the renderer's cache; a
  re-created output restarts the counters under a new generation. They count
  physical-path compositions only, so `renders` minus both is not a count of
  renders without an enhancement layer, and `composition_count` leaving
  `unmeasured` means only that these counters were read. Without the
  property, `composition_count` stays unmeasured.
- On Linux, `rss_kib` and [DRM client statistics](https://docs.kernel.org/gpu/drm-usage-stats.html)
  come from the socket peer's procfs records when readable. Compare cumulative
  engine busy time only within the same device and client. Memory regions can
  be shared. A GPU with an open descriptor may have no work on the current frame.
- For each identified PCI device, the snapshot includes the kernel module
  version where available. When runtime power management reports it active,
  the probe reads [hwmon](https://docs.kernel.org/hwmon/sysfs-interface.html)
  power inputs and averages in microwatts. Each sensor covers its own hardware
  domain. Keep readings separate, including instantaneous and averaged values.
  Per-process power remains unknown.

## Wayland presentation feedback

For a **single client connection** with a private, complete
`WAYLAND_DEBUG=client` trace, run this offline from the same directory.

```bash
python3 -m plurx_player.wayland_presentation < "$trace"
```

Raw logs may contain private text. Keep them local. The tool prints a numeric
summary and never saves the input. Protocol logging adds overhead, so use
these traces for diagnosis only. Normal playback and the snapshot command
leave protocol logging alone.

The reader matches [presentation feedback](https://wayland.app/protocols/presentation-time)
to the next commit of its surface. Each row covers one surface lifetime.
Identify the video surface before drawing conclusions. Missing feedback gives
`surfaces: null`. Unanswered or invalid committed requests stay unresolved.
Multiple requests for the same commit count once. Discarded updates are
separate from presented updates and hardware-signalled completions.

Only consecutive commits with hardware timestamps, hardware completion and
matching sync output IDs contribute to p95/p99 intervals. Times come from
the compositor's presentation events. They can include time spent paused or
waiting for input. Retrace gaps alone cannot prove a missed deadline.

`output_dmabufs` describes [DMA-BUF](https://wayland.app/protocols/linux-dmabuf-v1)
layouts attached to presented commits. Plane order follows the plane index.
Offsets and strides are bytes and opaque modifiers are hexadecimal strings.
An implicit modifier is unknown. Zero-copy flags refer to the final surface.
Decoded base and enhancement layer imports and composition counts require
separate evidence from the renderer.

Hardware qualification still needs device roles, actual layer imports,
deadlines, composition counts, GPU frame timings and power with controls
shown and hidden. Telemetry never changes display mode or quality.

## What it does, in order

1. **Parse and trust.** The URL must be exactly `plurx-player://play?server=…&code=…`; `server` must be an http(s) origin with no path, user information, query or fragment. Anything else is refused before any network or dialog. The origin must be in `~/.config/plurx-player/servers.json` (`$XDG_CONFIG_HOME` respected); the first time a new origin appears, a `zenity --question` names it and the player refuses unless the user allows it. Plain http is allowed only through that same question, which says the connection is not encrypted. Any web page can navigate to this scheme, so without the list a hostile page could point mpv and libavcodec at its own server.
2. **Redeem.** `POST /api/v1/playback-handoffs/redeem` with `{code, device: "plurx Player (Linux)"}` and no bearer. A 410 (expired, used, or minted by a revoked sign-in) says so in a dialog. If the answer carries the server's canonical `origin`, it must equal `server`.
3. **Decide and create.** `POST /api/v1/files/{id}/decision?force=auto[&audio=][&subtitle=]` with the caps v2 document of plan §3.2 (field names from `crates/plurx-core/src/playback/caps.rs`): HEVC Main/Main10 to 2160, with Dolby Vision profiles 5, 7 and 8 only when the selected renderer reports `native-dovi-api-1` (otherwise the server converts), `display {hdr, dolby_vision}` with no `max_nits` (plus `dolby_vision_mode: "lldv"` on the [television route](#picture-on-the-tv)), every codec mpv decodes without passthrough, `hls_hevc_sample_entries ["hvc1","hev1"]`, `dv_transport "hls"`, no subtitle overlays. Then execute `delivery` ([API.md §7.2](../../docs/API.md)): `direct` plays the file URL; `remux` creates an HLS copy session through `sessions_url` (`copy`, `aac`, `preserve_dolby_vision` from the plan); `transcode` creates one with no `height`, because Auto is the server's choice.
4. **Play.** mpv starts with `--input-ipc-server` on a socket in a private 0700 directory under `$XDG_RUNTIME_DIR` (or `$TMPDIR`, then `/tmp`, when the socket path would not fit the 107-byte AF_UNIX limit there), `--vo=gpu-next --gpu-api=vulkan --hwdec=auto-safe --target-colorspace-hint=yes` and `--idle=yes --keep-open=yes`. The start position is set as mpv's `start` property, adjusted by the session's `media_origin_ms`. The original file's own text track is used where it has one. Otherwise the player fetches a text subtitle (`/api/v1/files/{id}/subs/{n}`) in the background and loads the finished file as a sidecar (`sub-add`), because mpv answers nothing else while it opens one and the server may first have to read the whole film. It is shifted by `-media_origin_ms`, since its cues are on the source timeline. Direct playback can select embedded image subtitles. A session asks the server to burn them. If the HDR guard refuses (422) at first launch, playback continues without them and the OSD says why.
5. **Keep the session alive.** A passive control exchange every 5 s: no `supported_actions`, fences from the create response (API.md §10). Progress every 10 s while playing, and on pause, after a seek, and on exit. Positions are always mpv's time plus `media_origin_ms`, added in one place. A control 404 or 410 stops mpv after showing the server's reason on the OSD for 3 s, which is how Stop in Activity reaches this client. A 401 anywhere (the user signed out of the web app) stops it too.
6. **Seek.** On mpv's `seek` event the target is compared with what the session has produced (`published_end_ms` from `/hls/{s}/status`, or mpv's own duration). Inside it, mpv seeks in the playlist. Outside it, the player pauses, deletes the session, creates one that starts at the target, loads the new playlist and takes the new origin: seeking past the end of a growing playlist would stall behind the encoder. A VOD session or a direct file never needs this.
7. **Tear down.** On exit, mpv closing, mpv crashing, SIGTERM/SIGINT/SIGHUP or a launcher exception: final progress, `DELETE /hls/{session}`, then `DELETE /playback-handoffs/self`. A second signal during teardown is ignored. SIGKILL cannot be caught; the token then expires with its 6 h lifetime or with the web sign-in.
8. **Log the mapper.** One `POST /client-log` line per playback (`event: native_mapper`) carries the Dolby Vision profile (mpv's `track-list` `dolby-vision-profile`), the mapper and the target nits (`video-target-params` `max-luma`), and the OSD shows the same. The mapper is what the selected mpv reports: a `plurx mapper: closed-form CM v4.0 target=… gamut=…` line (or `plurx mapper: none (<reason>)`), or a bare `CM vX` from an unpatched libplacebo. When nothing reports it, it says `unknown` rather than guessing.

The token is in memory only. It never enters a file, a log line or mpv's command line (which `ps` shows to every user). When a bearer route must be fetched by mpv itself — the direct file — the header is set over the private IPC socket. HTTP redirects are never followed, so the header cannot be carried to another host. Session routes use the session id as their capability and carry no bearer.

## HDR depends on the compositor

HDR output needs a compositor with `wp_color_manager_v1` in HDR mode, such as GNOME in HDR mode. An accurate target needs one that reports the panel's real luminance, as the rog_hdr_dv nativehdr Mutter does; stock compositors may report a default instead, and the mapper line will show that target.

## Packaging

```bash
make linux-player-deb  # Build, verify and compare two frontend packages.
```

The disposable containers use the pinned apt snapshot in
`packaging/upstream.lock`. `PLURX_DEB_OUT` selects the output directory and
`PLURX_DEB_APT_CACHE` selects the shared apt cache. Both belong on the configured
external agent drive for agent work. `PLURX_DEB_JOBS` caps container CPUs.

The binary package contains Python modules, the launcher, the desktop entry,
Cinema Lua and documentation. It depends on the system `mpv` package and never
builds, ships or replaces mpv/libplacebo. An upgrade removes the formerly owned
bundled executable through dpkg's normal obsolete-file handling. The source
package has one launcher orig tarball plus the Debian tarball; historical
renderer patches and CPU controls remain source only. `SHA256SUMS` covers the
binary and source artifacts; `.buildinfo` records the build environment.

A Debian changelog update merged to Forgejo main builds and verifies the
package there. The workflow attaches the binary, Debian source, checksums
and build information to `plurx-player-deb-<version>` for the project APT
publisher. The release identifies the source commit. Reusing a version
with different bytes fails the release job.

Verification checks checksums (including a negative self-test), lintian,
installation, package ownership/file list, scheme registration, default binary,
PQ rendering under gpu-next/Vulkan, Cinema's actual Lua/IPC interfaces, isolated
configuration and ytdl suppression with positive controls, launcher scenarios,
and complete frontend removal while system mpv remains installed. PQ rendering
on a software Vulkan device establishes interface compatibility, not physical
HDR output or Dolby Vision/FEL correctness. The selected renderer requires its
own qualification evidence.

## Focused evidence and remaining acceptance

```sh
python3 -m unittest discover -s clients/linux-player/tests -p 'test_*.py'
make linux-player-check
```

The tests run the real launcher in-process against a fake plurx server (`http.server` in a thread) and a fake mpv (`tests/fake_mpv.py`, which speaks the JSON IPC on the socket), on a virtual clock so cadence is exact; one test runs it as a subprocess and sends SIGTERM. They cover the call sequence and which calls carry the bearer, the caps fields against `caps.rs`, the 5 s/10 s cadence, progress = mpv time + origin, seeks inside and outside the range, control 404/410, teardown and revoke on exit, mpv crash, launcher crash and SIGTERM, the trust prompt, malformed URLs, redeem refusals, direct play, subtitles, the mapper line, and that the token reaches no file and no argv. The fake server is written from the M1 contract in the plan, not from a server.

Package 0.5.0 review, focused regression execution, fresh package qualification
and ROG installation/physical acceptance remain pending. Earlier package
receipts apply only to their recorded renderer and source tree.
