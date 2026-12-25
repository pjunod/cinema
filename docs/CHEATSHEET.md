# Cheat sheet — what to type, in what order

Companion to [OPERATIONS.md](OPERATIONS.md) (what each output means) — this is
the fast path: the commands to run and a reference table of where everything
lives. Numbered sections happen in order; the reference tables are consulted as
needed.

## 1. First run — from zero to playing

```bash
# 1. Start the server (pick one)
make install                                 # native service + tray on this machine (auto-detects OS)
make install-docker                          # Compose stack built from this checkout
make pi-setup                                # Raspberry Pi 5: Docker server + HDMI player
# ...or by hand with Compose:
cd deploy && cp docker-compose.override.example.yml docker-compose.override.yml
$EDITOR docker-compose.override.yml         # set your media mounts (host:container:ro) + GPU
cd .. && make docker-up                        # builds from source; stamps the commit
# ...or dev:
make run                                     # cargo run -p plurxd; serves http://localhost:32400

# 2. Open the web app and create the admin account
open http://localhost:32400                  # first launch = setup screen

# 3. Add a library (Settings → Libraries → Add & scan)
#    Name: Movies   Kind: Movies   Path: /media/movies
#    Kinds: Movies · TV Shows · Anime · Books & audiobooks · Home videos & photos · Recordings
#    Paths are what the SERVER sees — under Docker that's the CONTAINER path.

# 4. (Optional) add a TMDB key for movie/TV posters
#    Settings → Metadata.  Anime needs no key (AniList), and home libraries
#    use no provider at all — their thumbnails are ffmpeg frame grabs.

# 5. Press play. Open Playback info (ⓘ or press i) to see how it's serving.
```

Installers are driven by `deploy/install <auto|linux|macos|windows|docker|binary>`
(`--dry-run` prints every step; `--binary PATH` installs a prebuilt `plurxd`).
Undo with `make uninstall` or `make uninstall-docker`; data and config stay.
Pi helpers: `make pi-upgrade`, `make pi-status`, `make pi-uninstall`
([deploy/README.md](../deploy/README.md#raspberry-pi-5--automated-setup)).

## 2. Day to day (development)

All developer tasks go through the `Makefile`. The functionality-point runner
composes those same targets and records which behavior contracts they cover.

```bash
make            # list every target
make run        # serve http://localhost:32400
make check      # history + operations + catalog + Rust gate (mandatory baseline)
make history-check # every corrective commit has current evidence
make operations-check # deploy, CI, container, and ship contracts
make precommit-check # catalog/Rust lint + embedded JavaScript syntax; no tests
make validate-help # explain profiles, normal workflow, and the UI golden
make validate-plan # show what the staged diff selects without running checks
make validate-staged # validate only the staged change (normal local loop)
make validate   # commit profile for every functionality point
make validate-full # browser + client + packaging checks where tools exist
make test       # just the tests
make effort-rust-check # compile every Rust target; execute no Rust tests
make coverage   # line coverage via cargo-llvm-cov → lcov.info
make hooks      # pre-commit lint + pre-push paperwork
make paperwork  # index rows, mobile versions, names, Regression-Test — seconds
make docker     # build the container image
make web-check  # web app checks (see make help for the browser-check targets)
make apple-test android-test  # client suites on a host that has the toolchains
```

`make check` is the mandatory baseline inside every standard validation run.
`make hooks` wires `make precommit-check` into pre-commit. It runs catalog and
Rust lint plus embedded JavaScript syntax, but no tests (Cargo is skipped when
the staged change touches no Rust input); run
`make validate-staged` explicitly for affected behavior evidence. Bypass one
hook run with `git commit --no-verify`. The pre-push hook runs `scripts/paperwork`
(see [PAPERWORK.md](ci/PAPERWORK.md)); the fast lane runs the same script first. [VALIDATION.md](VALIDATION.md) explains
point selection, evidence, and why the UI “golden” is a reviewed structural
answer key rather than a screenshot. Pushing a version tag
(`git tag v0.1.0 && git push --tags`) builds and publishes a multi-arch image
to `forge.lan:3000/noirr/plurxd`. Releases are cut as described in
[RELEASING.md](RELEASING.md).

Large projects use one temporary integration branch so each task pays for
compilation rather than release qualification. The full operating contract is
in [DEVELOPMENT_PIPELINE.md](DEVELOPMENT_PIPELINE.md).

```bash
git switch -c effort/<project>             # create the project's integration line
git push -u origin effort/<project>         # task PRs use this as their base
gh pr create --base effort/<project>        # compile-only Effort development gate
git commit                                  # lint/syntax hook; no tests or effort compile
gh pr create --base main                    # from effort/**: complete qualification
# Promotion runs are retained; a moved effort head or main base cannot issue a receipt.
# Freeze both refs, then inspect the exact receipt before merging.
```

**Forgejo CI failures and retries** ([tool](../scripts/ci-failures), Forgejo 17+):

```bash
scripts/ci-failures --pr 1145              # failed jobs and their task logs
scripts/ci-failures --pr 1145 --all        # include successful and pending jobs
scripts/ci-failures --retry-job 70312 --dry-run # preview a failed job retry
scripts/ci-failures --retry-job 70312      # retry that job and its dependents
```

Create the git-ignored `scripts/ci-failures.fleet.json` from its
[example](../scripts/ci-failures.fleet.example.json), then supply an API token
through `FORGEJO_TOKEN` or the configured `token_file`. The token needs write
access to the repository for retries.

The report labels both `job` and `task`: pass the **job ID** to `--retry-job`;
`--task` only reads a task's log. Reporting uses current job attempts, so a
successful retry replaces the old failure in the report. A retry checks that
the selected job is still failed, then posts to
`/api/v1/repos/{owner}/{repo}/actions/jobs/{job_id}/rerun`. Forgejo also reruns
jobs that depend on it; completed jobs can be retried while unrelated jobs
are still running. A successful retry request exits 0 and says `Retry
requested`; this means queued, not passed. Rerun the report to inspect its
result. Reporting exits 1 for failures and 2 when `--wait` expires with pending
jobs. A rejected or unsuccessful retry exits nonzero; an uncertain network
response requires checking the job status before trying again.

Before a shared playback change lands, qualify the shared titles on the
Source node, in a window where nobody is watching from it
([the shared-start qualifier guide](playback-control/SHARED-START-QUALIFICATION.md)):

```bash
plurxd sharing qualify-start --token-file ~/.plurx-admin-token --library 3 --scope hdr --file 1421 > qualify.ndjson
```

One JSON line per title and client; exit 1 means at least one shared start
would be refused, 3 that the run yielded to playback and must be continued
with `--from-file`.

## 3. When something's off (quick triage)

```bash
curl -s localhost:32400/healthz            # process alive?
curl -s localhost:32400/readyz             # storage reachable?
curl -s localhost:32400/metrics            # uptime, active transcodes, counts
docker compose logs -f plurxd              # or: journalctl -u plurxd -f
PLURX_LOG=plurxd::transcode=debug plurxd run   # loud logs for one subsystem
plurxd healthcheck                         # same /readyz probe the container uses
plurxd cluster status --token-file ~/.plurx-admin-token   # rollout verdict (also: cluster backup, cluster support-bundle)
stat -c '%g' /dev/dri/renderD128           # the render group id for group_add
```

| If… | Then… |
|---|---|
| Scan finds 0 files | The path isn't what the **server** sees — match the Docker mount |
| Won't play, "file missing" | The share is unmounted; remount (Cinema refuses a dead player on purpose) |
| `pull access denied` | Build from source: `docker compose up -d --build` |
| TCP 32400 already in use | `PLURX_HTTP_PORT=<n>` in `deploy/.env`; use that port in the client address |
| GDM port conflict | `PLURX_GDM_PORT=<n>` (a running Plex owns 32414) |
| Playback is software, you set `qsv` | Read `plurxd::transcode` logs; usually a `/dev/dri`/driver gap |

Full symptom→cause table: [OPERATIONS.md](OPERATIONS.md#common-problems--cause).

## 4. Pairing another application (Curator)

**An admin token for curl and scripts:** Settings → Integrations → Access
tokens → **Generate token** → *Personal access token*. Name it, pick when it
ends (90 days unless you choose otherwise), re-enter your password, and copy
the `plt_…` secret it shows once — the card also gives the `export
PLURX_ADMIN_TOKEN=…` and `PLURX_ADMIN_TOKEN_FILE` lines for the `plurxd`
command line. Revoke it on the same card when you are done; a password change
ends it too. Do not log in with curl to get one.

The key itself is easiest from the same card (*API key*). Scripted, it is two
commands: the first is run once by an admin, the second is what the other
application does on every import.

```bash
# 1. Mint a scoped key (with an ADMIN token — not the key you are creating).
#    The secret comes back exactly once; there is no way to read it again.
curl -s localhost:32400/api/v1/keys \
  -H "Authorization: Bearer $PLURX_ADMIN_TOKEN" -H 'Content-Type: application/json' \
  -d '{"name":"monarr","scopes":["scan:trigger","status:read","playback:read"]}'
# → {"id":1,"name":"monarr",…,"key_secret":"plx_…"}   ← paste into Curator

# 2. Tell Cinema a file landed. The path is what the Cinema process sees.
curl -s localhost:32400/api/v1/scan \
  -H "Authorization: Bearer plx_…" -H 'Content-Type: application/json' \
  -d '{"path":"/media/movies/Heat (1995)","ids":{"tmdb":949},"hint":"movie",
       "correlation_id":"t-42-a3f9c1","source":"monarr"}'
# → 200 {"status":"scanned","report":{…},"items":[{"item_id":7,…}]}
# → 202 {"status":"queued","request_id":"sr-…"} when that library is busy;
#       poll GET /api/v1/scan/requests/sr-… until "done".
```

| If… | Then… |
|---|---|
| `403` | The key is valid but lacks the scope — mint it with `scan:trigger` |
| `422` listing roots | The path exists for the caller but not for Cinema — compare the roots in the response against the two containers' mounts |
| `202` every time | That library is scanning; the request is queued, not lost — poll the `request_id` |
| Item appears, stays named after the file | Enrichment has no TMDB key (Settings → Metadata); the scan itself worked |

Runbook, with Curator's side too: [OPERATIONS.md](OPERATIONS.md).

## 5. Turning on Live TV (one HDHomeRun)

Off on every install, always compiled — there is nothing to rebuild. Configure,
probe the device, *then* enable it (Settings → Live TV does the same in the UI).

```bash
TOKEN=$PLURX_ADMIN_TOKEN   # an ADMIN personal access token (§4)
HOST=http://localhost:32400

# 1. Configure. The owner is the node id (GET /api/v1/server) of the machine
#    on the tuner's network. The generation must be the current one.
curl -s -X PUT -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"live_tv_config_generation":0,"live_tv_device_ipv4":"10.42.4.20",
       "live_tv_owner_node_id":"<node id>","live_tv_max_sessions":2,
       "live_tv_output_height":720}' $HOST/api/v1/settings

# 2. Probe it (admin only) — this is the step that says what is actually wrong.
curl -s -X POST -H "Authorization: Bearer $TOKEN" $HOST/api/v1/live-tv/readiness/refresh

# 3. Enable, carrying the generation step 1 returned. A red check in step 2 does
#    not stop you: readiness is advice. Enabling with one unmet tells you what
#    actually breaks; structural problems still refuse the save.
curl -s -X PUT -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"live_tv_config_generation":1,"live_tv_enabled":true}' $HOST/api/v1/settings

# 4. Optional: turn on the programme guide, so rows say what is on rather than
#    just a number and a callsign. Editable while Live TV is enabled.
curl -s -X PUT -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"live_tv_config_generation":2,"live_tv_guide_source":"hdhomerun"}' $HOST/api/v1/settings
#    …or point it at a grabber you already run:
#    {"live_tv_guide_source":"xmltv","live_tv_xmltv_url":"https://…/guide.xml.gz"}

# Then: Live TV appears in the web app and in every first-party client.
```

| If… | Then… |
|---|---|
| `owner_network` fails, rest green | the **owner node** cannot reach the tuner — VLAN/Docker network, wrong address, or a redirect. Test from the owner: `curl http://<device>/discover.json` |
| `lineup` fails | scan channels **on the HDHomeRun**; Cinema never scans for it |
| `session_limit` fails | `live_tv_max_sessions` exceeds the device's own tuner count |
| `409` on a PUT | refetch `/api/v1/settings` for the current generation and retry — never force |
| `tuner_capacity` with tuners free | another HDHomeRun app took one after Cinema checked. Retry later |
| Channel listed, no "Watch live" | DRM-flagged, or a support state this build does not know. No licensed DRM path exists |

Accept it against your actual tuner (occupies tuners for a few minutes, touches
no running server):

```bash
make live-tv-hardware-check DEVICE=10.42.4.20 TUNERS=2
# → target/live-tv-hardware/hardware.json
```

Runbook, with the owner-move procedure: [OPERATIONS.md](OPERATIONS.md).

## Reference — where everything lives

| Thing | Where |
|---|---|
| Web app + API | `http://<host>:32400` (optional HTTPS on `32443`, Settings → System; HTTP then redirects to it) |
| Jellyfin-client facade | `http://<host>:8096` (off until Settings → Integrations → *Allow Jellyfin clients* is on) |
| GDM discovery | UDP `32414` (movable host-side via `PLURX_GDM_PORT`) |
| Live TV device (outbound, from the owner node) | TCP `80` (`discover.json`, and `lineup.json` unless the device advertises it on 5004) and TCP `5004` (stream) on the configured tuner |
| Live TV guide (outbound, owner node, only with a guide source set) | `https` to `api.hdhomerun.com`, or to the XMLTV URL you configured. None at all while the source is `off`, which is the default |
| Data (db, artwork, transcode cache) | `PLURX_DATA_DIR` (default `./data`; Docker bind mount `${PLURX_DATA:-/srv/plurx}` → `/var/lib/plurx`) |
| Config file | `./plurx.toml` → `/etc/plurx/plurx.toml` (or `PLURX_CONFIG`) |
| Runtime settings (TMDB key, libraries, users) | In the database, edited in Settings — not the config file |
| Deploy templates | [`deploy/`](../deploy) — Compose, systemd, launchd (macOS), Windows service, Pi setup, Unraid |
| Crates | `plurx-core` (domain + Store) · `plurxd` (daemon entry + web app) · `plurxd-http`, `plurxd-playback`, `plurxd-media*`, `plurxd-cluster`, `plurxd-admission` (server layers) · `plurx-compat-plex` / `plurx-compat-jellyfin` (client façades) · `plurx-notification-broker` · `plurx-tray` (desktop tray). Map: [ARCHITECTURE.md](ARCHITECTURE.md) |

## Reference — env vars

| Var | Default | Purpose |
|---|---|---|
| `PLURX_BIND` | `0.0.0.0:32400` | HTTP bind address |
| `PLURX_DATA_DIR` | `./data` | Database + caches |
| `PLURX_SERVER_NAME` | `plurx` | Server display name |
| `PLURX_CONFIG` | — | Explicit config path |
| `PLURX_FFMPEG` / `PLURX_FFPROBE` | `ffmpeg` / `ffprobe` | Media tools (use jellyfin-ffmpeg) |
| `PLURX_HWACCEL` | `auto` | `auto` · `qsv` · `vaapi` · `nvenc` · `videotoolbox` |
| `PLURX_VAAPI_DEVICE` | first VA-API-capable render node, else `/dev/dri/renderD128` | VA-API render node |
| `PLURX_TONEMAP` | auto | HDR→SDR filter override |
| `PLURX_GDM_PORT` | `32414` | GDM host port |
| `PLURX_TRAKT_BASE` | `https://api.trakt.tv` | Trakt API base (tests/mocks) |
| `PLURX_LOG` | `info` | `tracing` filter (e.g. `plurxd=debug`) |
| `PLURX_SCAN_PRUNE_PERCENT` | `10` | Maximum percentage of known files one scan may delete; `0` disables automatic pruning |
| `PLURX_CREDENTIAL_KEY_FILE` | `<data_dir>/credentials.key` | Key encrypting the stored Trakt credential — back it up with the database |
| `PLURX_HLS_FORCED_AUTOSELECT` | off | Experiment: `AUTOSELECT=YES` on forced subtitle renditions |
| `PLURX_PGS_OVERLAY` | off | **Seeds a setting; no longer a gate.** The switch is Settings → Playback (`subtitles.pgs_overlay`). Not a production rollout until device acceptance |

Two subtitle switches have no environment variable at all and are set in
Settings — the overlay in Playback, stored tracks in Maintenance. The third
row is retired:

| Setting | Default | Meaning |
|---|---|---|
| `subtitles.pgs_overlay` | off | Draw PGS bitmaps in the client instead of burning them into the video |
| `subtitles.stored_sources` | on | The fragment-index pass keeps every PGS track it reads in `<cache>/runtime/subtitle-source-v1/`, and the PGS overlay and the burn path read a kept track instead of demuxing the whole source. Off stops both. The pass keeps nothing until the startup self-test passes, nor on a network/FUSE cache |
| `playback.subtitle_not_ready_503` | — | **Retired.** No longer in the settings API, readiness or Settings. A stored value is kept but ignored: a failed extraction always answers an empty WebVTT body, because AVPlayer stopped video through a refused subtitle segment |

`PLURX_HLS_FORCED_AUTOSELECT` is an HLS master experiment, not a setting:
enable it, restart, and watch a real Apple TV — the device is the only thing
that can accept or reject a master, and unit tests have passed for every
master regression so far. Reasoning and the failure it targets are in
[OPERATIONS.md](OPERATIONS.md#the-hls-master-experiment).

## Reference — health & API surfaces

The few you type by hand. [API.md](API.md) is the complete list — every route,
the credential it takes, and what comes back.

| Path | Purpose |
|---|---|
| `GET /healthz` | Liveness |
| `GET /readyz` | Storage reachable (load-balancer health) |
| `GET /metrics` | Prometheus metrics |
| `/api/v1/...` | Native JSON API (bearer token) |
| `/api/v1/files/{id}/decision` | How a file will be served (direct / remux / transcode) + markers |
| `/api/v1/scan` | "Index exactly this path" for another application (scoped key, `scan:trigger`) |
| `POST /api/v1/libraries/{id}/root-identity/reset` | Accept an operator-verified replacement for a library mount |
| `POST /api/v1/system/search-index/rebuild` | Rebuild the node-local search index (admin) |
| `/api/v1/keys` | Mint/list/edit/replace/revoke scoped API keys (admin; scopes `scan:trigger`, `status:read`, `playback:read`) |
| `/api/v1/me/access-tokens` | Your personal access tokens: mint (password re-entered), list, rename, re-date, replace, revoke |
| `/api/v1/access-tokens` | Every credential that can call the API, for Settings → Integrations (admin) |
| `GET /api/v1/live-tv/channels` | The sanitized tuner lineup; DRM channels are listed and marked unplayable (bearer) |
| `GET /api/v1/developer/readiness` | What this server can currently see of each Developer enable prerequisite — advisory, gates nothing (**admin**) |
| `GET /api/v1/live-tv/readiness` | The last readiness verdict, without probing (**admin**) |
| `POST /api/v1/live-tv/readiness/refresh` | Probe the tuner and report one named check per thing that can be wrong (**admin**) |
| `POST /api/v1/live-tv/channels/{channel}/sessions` | Start a live session; returns one opaque capability (bearer) |
| `/api/v1/live-tv/sessions/{capability}/...` | Playlist, segments, status, keepalive, release — **capability only, no account bearer** |
| Plex-compat façade | `/identity`, `/library/...`, `/:/timeline`, GDM — for Kodi-family Plex clients |
| `/jellyfin/...` | Jellyfin-compatible façade for Infuse and Jellyfin Android TV (*Allow Jellyfin clients*) |

Offline global/per-user quota settings and accounting are in
[OPERATIONS.md](OPERATIONS.md#offline-package-storage-and-quotas).

## Reference — player keyboard & controls

| Key / control | Action |
|---|---|
| `i` | Toggle the Playback info panel |
| `Esc` | Close the player (or exit fullscreen first) |
| ⓘ Playback info | Same as `i` |
| 🔊 Audio / 💬 Subtitles | Track menus (shown when there's more than one) |
| Skip Intro / Skip Credits / Skip Preview | Appear when playback enters a marked region |
| Preferences (◐) → Playback | Auto-skip intro & credits toggle (never previews) |
