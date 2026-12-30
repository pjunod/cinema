<h1 align="center">
  <img src="docs/img/readme/hero.webp" width="100%" alt="noirr cinema. Your library. Every screen. The Theater layout in a browser beside the native iPhone app.">
</h1>

<p align="center">
  <strong>Noirr Cinema is the self-hosted home for everything you watch, read, and record.</strong><br>
  Movies, TV, anime, live television, books, audiobooks, home videos, and photos.<br>
  Your hardware. Local accounts. No cloud login.
</p>

<p align="center">
  <a href="#quickstart"><strong>Get started</strong></a> &nbsp;·&nbsp;
  <a href="docs/features/SCREENSHOT-TOUR.md">Take the tour</a> &nbsp;·&nbsp;
  <a href="docs/FEATURES.md">All features</a> &nbsp;·&nbsp;
  <a href="docs/README.md">Documentation</a> &nbsp;·&nbsp;
  <a href="https://github.com/pjunod/cinema/releases/latest">Download</a>
</p>

<br>

## Start on the TV. Finish on your phone.

Native Apple and Android apps and a full browser player share one library and
one place in the story. Progress follows each person, Continue watching stays
current, and the next episode is ready when this one ends.

<img src="docs/img/readme/screens.webp" width="100%" alt="Cinema's native Home on iPhone, iPad, and Android with the same demo library">

## Every file, played the best way your screen allows.

Cinema sends the original whenever the device can play it. When it can't, the
server remuxes or transcodes, using NVENC, Quick Sync, VA-API, or VideoToolbox
where available. HDR and Dolby Vision handling follows the source, the device,
and the delivery path.

Open **Playback info** while you watch to see whether you are getting the
original or a conversion, and at what resolution.

<img src="docs/img/readme/playback.webp" width="100%" alt="The player's Playback info panel reporting direct play, the playing resolution, and the original file">

## Live TV, with a DVR built in.

Connect an HDHomeRun tuner for a full guide, now and next, and picture in
picture where the client supports it. Record one airing or a whole series, then
play it from the same library. No antenna? **Library channels** turn the titles
you already own into continuous channels.

<img src="docs/img/readme/television.webp" width="100%" alt="Live TV in the browser with a programme recording, beside the iPhone channel list">

## Make the room your own.

Five web layouts, Classic, Catalog, Theater, Meridian, and Marquee, in light,
dark, or system appearance. Themes run from noirr to a proper green-on-black Terminal.

<img src="docs/img/readme/looks.webp" width="100%" alt="The Catalog, Theater, Meridian, and Marquee layouts and the Terminal theme">

## And the rest of the house

| Feature | What you get |
|---|---|
| **Anime** | Absolute episode numbers recognized, with AniList metadata |
| **Books and audiobooks** | Built-in EPUB reader, multipart audiobooks, chapters, and resume |
| **Home videos and photos** | Your own folders, capture dates, and a full-screen viewer |
| **Skip intro and credits** | One press, or automatic if you prefer |
| **Audio and subtitles** | Pick tracks before you press Play, with forced and SDH flags shown |
| **[Captions on your device](docs/features/DEVICE-CAPTIONS.md)** | When a title has no track, an iPhone, iPad or Apple TV on version 26, or an Android 14 device with an on-device recognizer, can caption the spoken language itself (not yet tried on hardware) |
| **Trakt and Plex-compatible apps** | Optional history sync and a bounded Plex-compatible API |
| **Operations** | Live activity, logs, readiness checks, and Prometheus metrics |
| **One server application** | Linux, macOS, or Windows x64, with no external database |

The [feature inventory](docs/FEATURES.md) records exact behavior, limits, and
what is still planned. [Client coverage](docs/CLIENTS.md) lists the differences
between platforms.

## Quickstart

You need Docker with Compose and a checkout of this repository.

```bash
make install-docker                           # build, start, and wait for the server
$EDITOR deploy/docker-compose.override.yml    # add your media folders and optional GPU
make docker-up                                # apply the changes
```

1. Open `http://<server>:32400` and create the administrator account.
2. Go to **Settings → Libraries → Add & scan** and enter the media path as it
   appears **inside the container**.
3. Pick something and press **Play**.

For movie and TV posters, add an optional TMDB key in **Settings → Metadata**.
If a scan finds no files, check the container path and permissions with the
[scan-status guide](docs/OPERATIONS.md#reading-library-scan-status).

> [!IMPORTANT]
> Cinema is pre-1.0 and under active development. Back up your media and server
> data. Scanning and playback use read-only media mounts; DVR recording and
> on-disk Dolby Vision conversion need writable storage that you configure. Read
> the [operations guide](docs/OPERATIONS.md) before enabling them.

### Other ways to install

| Where | Start with |
|---|---|
| **Mac** with Apple Silicon, macOS 13+ | [Download the DMG](https://github.com/pjunod/cinema/releases/latest) and open **Install Cinema** ([guide](deploy/MACOS.md)) |
| **Raspberry Pi 5**, server and HDMI player | `make pi-setup` ([guide](docs/clients/RASPBERRY-PI-INSTALLATION.md)) |
| **Native service** on Linux, macOS, or Windows | `make install` |
| **Prebuilt binaries** with the desktop tray | `make install-binary` |
| **From source** | `cargo run -p plurxd`, with `ffmpeg` and `ffprobe` installed |

The [deployment guide](deploy/README.md) covers Compose, Windows, systemd,
launchd, Unraid, storage, GPU access, and ports.

## Find your way

| I want to… | Read |
|---|---|
| Run and troubleshoot the server | [Operations](docs/OPERATIONS.md) · [Cheat sheet](docs/CHEATSHEET.md) |
| Understand how playback is decided | [Playback](docs/PLAYBACK.md) |
| Set up a phone, tablet, or TV | [Clients](docs/CLIENTS.md) |
| Connect another application | [API](docs/API.md) · [Integrations](docs/INTEGRATION.md) |
| Expose it safely | [Security](docs/SECURITY.md) |
| See how it is built | [Architecture](docs/ARCHITECTURE.md) |
| See what is next | [Roadmap](docs/ROADMAP.md) · [Backlog](docs/features/PROJECT-BACKLOG.md) · [Changelog](CHANGELOG.md) |

## Development

The server is written in Rust, with native Swift and Kotlin clients. The
repository and server binary are still named `plurx` and `plurxd`.

```bash
make run                # build and serve on http://localhost:32400
make hooks              # install the commit and push hooks
make validate-staged    # run the checks your staged change affects
make                    # list every target
```

Read the [development pipeline](docs/DEVELOPMENT_PIPELINE.md) before opening a
pull request. [Build status](docs/ci/BUILD-STATUS.md) shows the health of `main`.

<details>
<summary><strong>Toolchain and repository layout</strong></summary>

<br>

Use `rustup` so [rust-toolchain.toml](rust-toolchain.toml) selects the exact
compiler, Clippy, and rustfmt versions. Validation tooling needs Python 3.11+;
media tests also need `ffmpeg` and `ffprobe` on `PATH`.

The web app is [embedded in the binary](crates/plurxd/src/web/index.html), so
UI edits require a rebuild and restart. Follow the
[development pipeline](docs/DEVELOPMENT_PIPELINE.md) for branch, review, and
qualification rules. If your checkout has no compiler, use the
[source-only compile loop](docs/ci/AGENT-COMPILE-LOOP.md) before pushing.

| Path | Purpose |
|---|---|
| [crates/plurx-core](crates/plurx-core) | Domain model, storage, scanner, metadata, and playback decisions |
| [crates/plurxd](crates/plurxd) | HTTP server, playback orchestration, and embedded web UI |
| [crates/plurx-compat-plex](crates/plurx-compat-plex) | Plex API compatibility and discovery |
| [clients](clients) | Native Apple, Android, desktop and Linux player applications |
| [tests](tests) | Operations, browser, playback, and integration contracts; [tests/workspaces](tests/workspaces/README.md) holds the separate Cargo workspaces run as checks |
| [deploy](deploy) | Container and native deployment recipes, and the example `plurx.example.toml` |
| [docker](docker) | The secondary images (media runtime, Raspberry Pi, Rust gate, store shards); the main `Dockerfile` stays at the root |
| [docs](docs/README.md) | Reference documentation, plans, and qualification records; [docs/status](docs/status/README.md) is what each effort is doing now |
| [validation](validation) | The CI and landing tooling: change scope, the functionality-point catalog, receipts, qualification and `scripts/land` support ([VALIDATION.md](docs/VALIDATION.md)) |
| [formal](formal/README.md) | TLA+ models of the job-queue and worker protocols, pinned to the Rust they abstract |
| [scripts](scripts) | Command-line entry points (`scripts/land`, `scripts/paperwork`, `scripts/ripwire`, …) |
| [tools](tools) | Dolby Vision processing and quality helpers, and web type checking |
| [vendor](vendor) | Patched third-party crates, each with its `PLURX-PATCH.md` |
| [fuzz](fuzz) | cargo-fuzz targets for the parsers |
| [benchmarks](benchmarks) | Benchmark schemas and recorded evidence |
| [licenses](licenses) | License texts that [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) cites |

</details>

## What Cinema won't do

- **Require a cloud account.** Metadata and integrations are optional network services.
- **Rearrange your files.** Library maintenance does not rename or move source media.
- **Bypass DRM.** Protected television channels cannot be played or recorded.
- **Be a music library.** Audiobooks belong in Books; personal video and photos belong in Home libraries.

## License

[Apache License 2.0](LICENSE). Contributions are accepted under the same terms.
The license does not cover trademarks: the plurx and cinemarr names and marks
are not licensed with the code. Bundled components and their terms are listed in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

<sub>Screens on this page are real captures of a synthetic demo library, framed for
this page. Titles, artwork, channels, and recordings are fictional; the TV guide
and recording status come from test fixtures, not a live tuner.</sub>
