# Installing plurx on macOS

## Install from Finder

Download the `Cinema-…-macos-arm64.dmg` from the
[GitHub releases](https://github.com/pjunod/cinema/releases). Open the image,
double-click **Install Cinema**, and click **Install**. The installer installs
the server and menu bar app for your Apple Silicon Mac account. It uses the
same upgrade and recovery checks as the archive installer. Open **Plurx
Server** in your Applications folder to manage the server.

The sections below cover building and installing from a source checkout. See
the [deployment guide](README.md#run-as-a-service--launchd-macos) for the
launchd service layout.

plurx runs on macOS as a **LaunchAgent in your login session**, not a
boot-time daemon. That is deliberate: VideoToolbox hardware transcoding needs
a logged-in GUI session. The consequences — it starts when you log in, and
stops when the Mac sleeps — are covered under [Keeping it up](#keeping-it-up).

## 1. Prerequisites for a source build

Install Apple's command line tools once. Skip this if you already have them.

```sh
# Apple's compiler and git (the build compiles a little C)
xcode-select --install
```

`make install-macos` reuses an installed rustup and installs the exact Rust
version in [`rust-toolchain.toml`](../rust-toolchain.toml) if it is missing.
If rustup is missing, it installs rustup through Homebrew, installing Homebrew
first if needed. Homebrew's installer may request your administrator password.
Existing rustup and standard Homebrew installations are found even when absent
from `PATH`; a separate Homebrew Rust compiler can remain installed.
With the pinned toolchain already installed, this step needs no download.

A first media build needs full Xcode for its Metal compiler. Command Line
Tools alone cannot build the native media shaders. `make install-macos` uses
an existing Xcode, searching the standard application folders and the macOS
application index (including renamed or relocated copies). If none is usable,
it installs [xcodes](https://github.com/XcodesOrg/xcodes) through Homebrew and
uses it to download the latest stable Xcode into `/Applications`. Homebrew is
installed first if missing. The download requires a macOS version supported by
that Xcode release.

Keep the terminal open and answer any Apple sign-in/2FA, administrator-password,
and Xcode license prompts. `xcodes` handles Apple authentication and its Keychain
storage; the builder inherits the terminal and does not collect those credentials.
The builder completes Xcode's first-launch setup, installs the Metal component
when needed, and continues the media build in the same invocation. Existing
Xcode installations that still need first-launch setup use the same terminal
flow; you do not need to open Xcode separately. Cancelled or failed setup stops
before media source downloads or dependency compilation.

Xcode selection is local to the build; the system's `xcode-select` setting is
kept. An explicit `DEVELOPER_DIR` takes precedence; correct or unset it if invalid.
For an unindexed custom location, you can override discovery:

```sh
DEVELOPER_DIR=/path/to/Xcode.app/Contents/Developer make install-macos
```

A verified media cache or supplied complete package needs no media rebuild and
skips this Xcode installation fallback.

You do not install ffmpeg yourself. The installer fetches the exact build
plurx needs — see [the media engine](#the-media-engine-jellyfin-ffmpeg-813-2).

## 2. Install

From a checkout of this repository:

```sh
make install-macos
```

That one command:

1. prepares the pinned Rust toolchain, then builds `plurxd`, the local
   controller helpers and the native Swift menu-bar app with Xcode command
   line tools;
2. verifies the pinned Jellyfin FFmpeg, WebAssembly source parser and subtitle
   engine, and stages their complete runtime before changing the service;
3. installs the per-user native runtime under
   `~/Library/Application Support/plurx/runtime` and the companion at
   `~/Applications/Plurx Server.app`;
4. adopts the existing `com.plurx.plurxd` LaunchAgent and preserves its data,
   configuration, running/stopped choice and automatic startup policy;
5. opens the companion in the logged-in GUI session. Its menu has status,
   web interface, logs, Start/Stop/Restart, startup choices and release updates.

A bare daemon build or binary replacement does not install the tray. Reopen an
installed companion with `open "$HOME/Applications/Plurx Server.app"`. Its
first launch turns **Show tray app at login** on once, so the menu-bar icon
returns after a restart (macOS notes the new login item); turn it off in the
menu and later launches leave it off. See
[desktop controls](../docs/server/DESKTOP-CONTROL.md) for observed startup state
and the distinction between local source installs and signed release upgrades.

To see every command without running any of them:

```sh
make install-macos INSTALL_FLAGS=--dry-run
```

### Installing a prebuilt binary instead

A prebuilt daemon must report the exact current checkout through
`plurxd --source-commit`. The controller and Swift companion still build locally:

```sh
make install-macos INSTALL_FLAGS='--binary ~/Downloads/plurxd'
```

`--server-only --binary <file>` retains the legacy daemon-only installer and
needs no Rust or Swift build. Its optional `--prefix <dir>` puts the daemon and
media engine in a custom prefix. Default desktop installs use the fixed native
layout and reject `--prefix` rather than silently ignoring it.

### The media engine: Jellyfin FFmpeg 8.1.3-2

Native desktop installs use the **Plurx-patched Jellyfin FFmpeg 8.1.3-2**
package. A Jellyfin version banner alone is insufficient: the stock upstream
portable archive lacks the bounded Metal Hable reference-white option and
Vulkan/libplacebo required by this runtime.

The installer validates a complete local package or reuses its verified cache.
Without one, [`build-macos-source-media`](../scripts/build-macos-source-media)
builds the pinned Jellyfin source, all codec dependencies, the Plurx patches,
static MoltenVK, shaderc and libplacebo. The first build needs network access,
full Xcode and its Metal component, Homebrew build tools, and
substantial build time. These are build dependencies; the installed media
binaries link only to macOS libraries and frameworks.

| Requirement | Verification before activation |
|---|---|
| Jellyfin source and Plurx patches | Exact source commit/archive and every current patch digest |
| VideoToolbox H.264 / HEVC | Actual encoder and hardware-acceleration declarations |
| Metal HDR | `scale_vt`, `tonemap_videotoolbox`, bounded `reference_white`, strict Dolby options |
| Metal subtitles / deinterlacing | Native subtitle, overlay and BWDIF filters and their required options |
| Vulkan / libplacebo | Actual hardware context and filter, retained static dependency/source closure |
| Font authority | Matching `fc-list`, `fc-conflist` and relocatable Fontconfig configuration |
| Source parser | Matching sandboxed FFprobe WebAssembly artifact, ABI and provenance |

For an offline install or a package built on another Mac of the same
architecture, copy the **complete package directory**, including provenance:

```sh
make install-macos INSTALL_FLAGS='--ffmpeg-package ~/Downloads/plurx-media'
```

`--ffmpeg-archive` remains available only to the legacy `--server-only`
installer. Native desktop installation refuses that incomplete archive.
A raw `--source-parser` override must match the verified package artifact.

The active media tools live beside the daemon under
`~/Library/Application Support/plurx/runtime/current/runtime/`. The launcher
rebinds known legacy installer paths and old managed version paths to the
current package. It preserves custom operator overrides; Settings warns when
one points outside the verified package.

**How to read Settings → System.** The prominent warning names package
identity problems, missing hardware-specific requirements, or failed required
execution probes. The matrix separates **In build** from **Execution probe**.
Included is a declaration check, Passed names a completed test, and Not tested
is not a pass. Mac startup runs short independent Metal and Vulkan HDR graphs,
even when Auto chooses CPU encoding. Real-source playback and picture quality
qualification remain separate. Other hardware is collapsed rather than
reported missing on this Mac. The short SDR benchmark can legitimately rank
CPU above VideoToolbox; that result does not establish missing hardware.

The source parser remains a sandboxed WebAssembly build of the same pinned
FFprobe. Without its matching identity, decoder facts cannot be bound and
transcoding is refused. Complete source and license offers are retained in
the package provenance; a checksum or capability mismatch stops staging
before the service is changed.

## 3. First run

When the agent starts, macOS asks once whether `plurxd` may **accept incoming
network connections**. Allow it, or other devices on your network cannot reach
the server.

Then:

1. Open <http://localhost:32400> (or `http://<this-mac>:32400` from another
   device) and create the first administrator account.
2. **Settings → Libraries → Add & scan.** Use the real path on this Mac, for
   example `/Users/you/Movies` or `/Volumes/Media/Movies`. There is no
   container path translation on a native install.
3. Optionally add a TMDB key under **Settings → Metadata** for posters and
   metadata.

The server listens on `32400`, and on `8096` for Jellyfin-compatible clients.

### Media folders macOS protects

macOS privacy controls cover `~/Desktop`, `~/Documents`, `~/Downloads`,
external drives and network volumes. A background agent has no window to show
the permission prompt from, so the first sign is a library that scans zero
files with permission errors (see
[reading library scan status](../docs/OPERATIONS.md#reading-library-scan-status)).

Fix it once in **System Settings → Privacy & Security → Full Disk Access**:
press **+**, press **⌘⇧G**, enter the installed daemon path under
`~/Library/Application Support/plurx/runtime/current/runtime/plurxd`
(or the custom prefix for a server-only install), add it, then use **Restart**
in the tray. The legacy server-only command is:

```sh
launchctl kickstart -k gui/$(id -u)/com.plurx.plurxd
```

The grant is tied to that exact binary. An upgrade replaces it, so check this
entry again after upgrading if scans start failing. A library under `~/Movies`
or a plain folder elsewhere on the internal disk does not need it.

## 4. Day to day

| Task | Command |
|---|---|
| Is it running? | `launchctl print gui/$(id -u)/com.plurx.plurxd \| grep -E 'state\|pid'` |
| Follow the log | `tail -f ~/Library/Logs/plurxd.log` |
| Health | `curl -fsS http://127.0.0.1:32400/readyz` |
| Restart | **Restart** in the tray (confirmed, drained shutdown) |
| Stop | **Stop** in the tray; **Start server automatically** controls future logins separately |
| Upgrade | `git pull && make install-macos` |
| Uninstall | `make uninstall`: stops the server cleanly and removes the launchd job, `~/Applications/Plurx Server.app` and the runtime; keeps the library in `~/Library/Application Support/plurx`, its config and the log |

**Upgrading** prepares the complete new runtime first, then uses the native
controller to drain and replace a managed service. It preserves stopped/running
and startup choices. A source install is distinct from a signed GitHub release;
release checks retain their signature and complete-artifact requirements.

**Legacy server-only uninstalling** removes that prefix installation while
keeping data. The legacy uninstall command does not remove the native runtime
or companion app.

Data — accounts, keys, library metadata, watch state — lives in
`~/Library/Application Support/plurx`. Back that folder up; nothing else is
needed to restore a server.

### Changing settings in the agent

Server environment lives in the plist's `EnvironmentVariables`. Edit it with
`plutil`, then restart:

```sh
PLIST=~/Library/LaunchAgents/com.plurx.plurxd.plist
plutil -replace EnvironmentVariables.PLURX_BIND -string 127.0.0.1:32400 "$PLIST"   # this Mac only
launchctl bootout gui/$(id -u)/com.plurx.plurxd
launchctl bootstrap gui/$(id -u) "$PLIST"
```

A plist change needs the `bootout`/`bootstrap` pair; `kickstart` alone restarts
the process with the environment launchd already loaded. Every `PLURX_*`
variable is listed in [Operations](../docs/OPERATIONS.md).

## Keeping it up

A LaunchAgent runs only while you are logged in, and only while the Mac is
awake. For a Mac that is mainly a server:

- **Sleep.** In **System Settings → Energy** (or **Battery → Options** on a
  laptop), turn on *Prevent automatic sleeping when the display is off*. A
  sleeping Mac answers nothing.
- **Reboots.** After a restart the server comes back when you log in. With
  FileVault on, macOS cannot log in automatically, so someone has to log in
  once after each reboot.
- **Running with nobody logged in** needs a system LaunchDaemon. This
  repository does not ship one, and a daemon loses VideoToolbox, so
  transcoding falls back to software. The
  [deployment guide](README.md#run-as-a-service--launchd-macos) explains the
  trade-off.

## Limits on macOS

- **Permanent Dolby Vision conversion must stay Off.** The agent runs as your
  own login account, which shares an identity with every other app you run;
  that breaks the dedicated-account boundary the conversion worker requires.
  On-the-fly playback is unaffected. Use the Linux container or systemd
  install if you need permanent conversion.
- **Docker Desktop is not a substitute.** A Linux container cannot use
  VideoToolbox; on a Mac, the native install above is the hardware-accelerated
  path.

## When it does not start

| Symptom | Look at |
|---|---|
| `make install-macos` says `is not the pinned Jellyfin FFmpeg` | The package is incomplete, stale, or altered. Rerun, or pass a complete verified `--ffmpeg-package` directory; a raw portable archive is insufficient for the native runtime. |
| `make install-macos` notes that a `rustc` `comes before rustup on PATH` | Homebrew's `rust` formula is shadowing rustup. The install itself used the pinned release, but every other `cargo` and `make` build on this Mac uses Homebrew's: `brew uninstall rust`. |
| `make install-macos` says `could not build plurx-source-parser.wasm` | The builder needs network for its pinned downloads and the Command Line Tools (`python3`, `make`, `patch`). Build it on another Mac from a checkout with `python3 scripts/build-macos-source-parser --output /tmp/plurx-parser` (a path that does not exist yet), copy `/tmp/plurx-parser/bin/plurx-source-parser.wasm` over, and pass `--source-parser`. The build's last lines are printed above the error. |
| Every transcode fails with `no bound FFprobe identity`; the log says `packaged capability-bound source parser is unavailable` | The engine directory has no `plurx-source-parser.wasm` (an install from before 2026-10-11 lacks it). Rerun `make install-macos`, or `./install` from a current release archive. |
| `make install-macos` says `cargo is not on PATH` | Run `source "$HOME/.cargo/env"` (or open a new terminal) after installing Rust, or pass `--binary`. |
| `make install-macos` times out waiting for `/readyz` | `tail -100 ~/Library/Logs/plurxd.log`. A port already in use on `32400` is the usual cause. |
| `make install-macos` or `plurx-recovery` says `could not verify the daemon` | The new daemon did not come up. The error ends with launchd's state and last exit code, and the daemon log's last 40 lines are printed with it; the reason is usually there. Fix it and rerun `make install-macos`. |
| Agent is loaded but `state` is not `running` | `launchctl print gui/$(id -u)/com.plurx.plurxd` shows `last exit code`; the log shows why. |
| Works on this Mac, not from other devices | The incoming-connections prompt was denied. Allow `plurxd` in **System Settings → Network → Firewall → Options**. |
| A library scans zero files | [Media folders macOS protects](#media-folders-macos-protects). |
| Everything plays in software | The agent must run in a logged-in GUI session. Check that you used `make install-macos`, not a LaunchDaemon. |
