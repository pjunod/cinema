# Media runtime — publish dependencies before building Cinema

Companion to [DEVELOPMENT_PIPELINE.md](../DEVELOPMENT_PIPELINE.md) (how changes
reach main) and [RUNNER-DISK.md](RUNNER-DISK.md) (builder storage limits).

**Status:** built. Cinema pins the published Jellyfin FFmpeg 8.1.3-2 runtime in the
`runtime-assets` stage of `Dockerfile`. The application builds the DV helper
bundle against the separate `dv-processing-dependencies` image. Both pins date
from December 30 and carry the Dolby Vision RPU padding fix, except in the arm64
runtime's main FFmpeg and `ffprobe`.

## Application builds consume the committed digest

`make docker`, `make docker-up`, package smoke and current-source release
publication reuse two immutable images from one repository: the media runtime
and the DV helper build dependencies. The application Dockerfile compiles the
Rust binaries and the DV helper bundle and copies notices; its runtime
dependency closure contains no APT installs, FFmpeg compilation or subtitle
engine compilation. A cold application build downloads image layers and Rust
crates; it does not contact the Debian snapshot service.

`docker/Dockerfile.media-runtime` owns the Debian snapshot, FFmpeg and driver packages,
static probe, VMAF scorer, subtitle recognizer, the service account, and the
DV helper *dependencies*: FFmpeg, libplacebo and libdovi built from pinned
sources, published with the compiler and headers the helpers need. It also
builds the runtime's `dovi_tool` from the same patched parser source as
libdovi (`dovi-tool-build`), never an upstream release binary, and records
its parser sources beside it (`tools/dv_processing/dovi-tool-inputs.sh`,
`/usr/share/doc/dovi_tool/build-inputs.sha256`). Changing application source
never rebuilds these dependencies. Changes to those inputs take effect only
after publishing and committing a new pin; the application image refuses a
runtime whose dovi_tool was built from another parser, so a change to the
vendored parser crates needs both images republished.

The speech engines are part of the runtime too, the Vulkan one included, so a
change to them reaches a node only through a new publication. Three checks
hold the pin to the tree:

- The runtime records the files its engines were built from
  (`scripts/subtitle-engine-inputs.sh`,
  `/usr/share/doc/subtitle-engine/build-inputs.sha256`).
- The application build prints the same list from its own tree and refuses a
  runtime whose record differs.
- `scripts/media-runtime pin` writes the recipe's identity above the runtime
  pin (`# subtitle-engine-recipe-sha256:`): the `subtitle-engine-build` stage
  and the files it builds from. `tests/operations/test_subtitle_engine_package.py`
  fails when they change without a new pin. Run `pin` from a checkout of the
  published source revision. It refuses to record a changed recipe for the
  digest already pinned. For any other digest it cannot tell: the image does
  not record the stage it was built from.

The builder script and its manifest also make the macOS engines. An edit meant
only for macOS still needs a new runtime before any Linux image builds.

**Why:** the Vulkan engine landed on 2026-12-26 (#2879) with no new runtime.
The build of `b42c66ad6` ran on three nodes that day, and each reported that
its package carried no GPU speech engine.

## The application owns the DV helper bundle

The bundle at `/usr/lib/plurx/dv-processing` is application source.
`plurxd` compiles the identity of `tools/dv_processing` into itself
(`renderer_source_identity` in `crates/plurxd-media-core/src/dv_runtime.rs`) and refuses a
bundle whose `build-identity.json` names any other sources, so a bundle and the
daemon that loads it must come from one tree. The `dv-processing-helpers` stage
of `Dockerfile` therefore compiles the bundle from the build context against
the pinned dependency image, and the `runtime` stage removes whatever a media
base left in that directory, installs the bundle and requires every helper to
load. No published image carries a bundle.

**Why it moved:** from 2026-11-09 the bundle shipped inside the published
runtime. Helper changes merged afterwards never reached an image, and an image
built from them would have carried a daemon expecting sources its bundle did
not have: DV processing disabled, with "unsupported DV build identity".

The dependency image records the files it was built from
(`/opt/dv-dependencies/build-inputs.sha256`, printed by
`tools/dv_processing/dependency-inputs.sh`): the dependency recipe, the decoder
patches, the Python build requirements, the renderer source fetcher (libplacebo
7.387 and its Vulkan headers, and glslang 16.6.0 with the SPIRV-Tools and
SPIRV-Headers revisions it names), the parser preparation script and its lock
(`tools/dv_processing/prepare-dovi-source.sh`, `dovi_tool.Cargo.lock`) and
every file but the Markdown of the vendored `dolby_vision` and
`bitvec_helpers` crates libdovi is built from. `Dockerfile` records the same
identity beside the pin. A change to any of them fails
`tests/operations/test_dv_helper_ownership.py` in the fast lane and fails the
image build, until new dependencies are published and pinned. The helper
sources themselves need no publication: edit, build, ship.

The default repository is public: `ghcr.io/pjunod/cinema-media-runtime`. Docker,
Make and Compose use it without a login or host configuration, regardless of
whether the source was cloned from GitHub, Forgejo, SSH or a local archive. The
Git remote is never used to choose a registry.

The digest is fixed in source. To use an explicit mirror, set the full repository
in `PLURX_MEDIA_RUNTIME_REPOSITORY`, for example
`forge.lan:3000/noirr/plurx-media-runtime`. Direct Compose users can set the same
variable in `deploy/.env`. A mirror must serve exactly the same manifest bytes.
The registry must retain the manifest and all referenced layers; deleting them
breaks cold builds.

## Publish a dependency update explicitly

For a changed DV dependency input, first set `PLURX_DV_DEPENDENCY_INPUTS` in
`Dockerfile` to the new identity (the ownership test prints it): the workflow's
qualification build refuses candidates that differ from it.

Run the manual **publish media runtime** workflow (`media-runtime.yml`) from
the source revision whose media inputs you intend to ship. Its default audited amd64 option builds and verifies the Dolby package; disable
that option only for an ordinary local-build base. It builds natively on amd64
and arm64 and publishes two images per platform: the runtime and the DV helper
build dependencies. Before recording either digest it builds the application
`Dockerfile`'s `runtime` target against both candidates, with placeholder
daemon binaries, so the bundle is proven to compile from that revision's
`tools/dv_processing` and load in the new runtime. It then assembles one index
for each image and uploads a private-candidate publication receipt naming
both. It does not prepare or modify an application Dockerfile.

Then, in order:

1. Run the manual public-copy workflow (`media-runtime-public.yml`) once for
   each index in the receipt: `Media-Runtime` and `DV-Build-Dependencies`.
2. Pin the runtime: `scripts/media-runtime pin
   ghcr.io/pjunod/cinema-media-runtime@sha256:<runtime index>`.
3. Pin the dependencies from a checkout of the published source revision:
   `scripts/media-runtime pin-dv-dependencies
   ghcr.io/pjunod/cinema-media-runtime@sha256:<dependency index>`. It writes
   the digest and that tree's dependency input identity together.
4. Review and commit both pins with the media input changes and evidence.

Each pin command obtains an anonymous GHCR token, verifies the raw index digest
and both platform manifests without Docker credentials, and only then updates
source. A private candidate alone cannot support external builders. The two
pins are independent: a decoder-patch change needs only step 3's image, and a
runtime package change only step 2's.

For an operator-managed builder, the equivalent maintenance commands are:

```bash
# Build and publish both platforms with a suitably configured native builder.
scripts/media-runtime build \
  --image forge.lan:3000/noirr/plurx-media-runtime:reviewed-update \
  --metadata "$TMPDIR/media-runtime-metadata.json"
scripts/media-runtime build --target dv-processing-dependencies \
  --image forge.lan:3000/noirr/plurx-media-runtime:reviewed-dv-dependencies \
  --metadata "$TMPDIR/dv-dependencies-metadata.json"
# Copy that exact index to the public repository using the public-copy workflow.
# Pin the public index digest after anonymous verification, never a moving tag.
scripts/media-runtime pin \
  ghcr.io/pjunod/cinema-media-runtime@sha256:<published-index-digest>
```

For the fleet's plain HTTP registry, `--insecure` is explicit; omit it for a
registry with trusted HTTPS. `pin` may inspect an explicit private mirror, but
always requires the same digest to be available anonymously from the canonical
public repository before updating source. Publish publicly first, then commit
the source update. A missing base fails at image resolution; application builds
never fall back to rebuilding it.

## Dolby Vision RPU padding — 2026-12-30

Both images carry FFmpeg's own fix `5e95a3ddfb`, which accepts one whole zero
byte before the RPU checksum; arm64 has the exception below. The DV dependency image's FFmpeg also takes
`22b96de803`, which accepts zeros after the terminator in CM v2.9 metadata; the
runtime's newer FFmpeg already did. Forgejo run 23206 (number 22698) built both
platforms from `4b140378fa` with `audited_amd64` enabled.

| Image | Index | linux/amd64 | linux/arm64 |
|---|---|---|---|
| Media runtime | `sha256:d4e1d9ef3d15241a29150e3eebfafe779df30506da58acf3da50f1064cca5e3c` | `sha256:bce7630e4bc7e505c4005dfe0b59fa7908532c0db51a1d5c0f0ae2ade9a8b143` | `sha256:af6a4bea96dc8ca05d14c4f7194517c0b6e193e760e982bd4f95cb48f8468234` |
| DV build dependencies | `sha256:d176b955bd15cea9e96a84be94f986530d9b3d9230ff7b56f66bb64277466442` | `sha256:da293abd4c17ba941e9d3f1e1db4e3b79adf023f86f6cfc8f769f557c0ea3873` | `sha256:7f33ea06a53d28d5db81dcb6b593cbb7c622df9618d9fe048dc154fb7e545ab9` |

What the build checked:

- The helpers' decoder gave the recorded answer for all 40 padding cases on
  both platforms, malformed RPUs refused.
- The installed amd64 FFmpeg passed `tests/operations/test_dovi_rpu_padding.py`.
  It passed again on a lab host from the public image's own layers.

**The arm64 runtime's main `ffmpeg` and `ffprobe` do not have the fix.** That
image installs Jellyfin's stock package rather than the patched build, and the
library scanner uses that `ffprobe`. Only its separate static `ffprobe`
(`/usr/local/lib/plurx/ffprobe`) and the DV helpers are built from patched
source.

FDK-AAC is now pinned by commit. Upstream replaced the `stripped5` tag with a
branch, which renamed the archive's top folder and changed its checksum. The
commit and all 284 files are the same as in the previous runtime's source offer.

The public copy followed the 2026-11-27 procedure from an operator Mac, with
the owner's approval. That Mac has no Docker, so both pin commands ran with a
small stand-in for the `docker` calls they make. It read the public registry
anonymously, checked every digest, and took each platform's input record from
the image's own layers.

## Vulkan speech engine — 2026-12-26

Forgejo run 20886 built both platforms from `cb48fd28d` with `audited_amd64`
enabled, and both passed their smoke checks. The amd64 image carries
`whisper-cli-vulkan`, and both record this tree's engine inputs. The
dependency images of that run were not published: their inputs are unchanged.

| Image | Index | linux/amd64 | linux/arm64 |
|---|---|---|---|
| Media runtime | `sha256:73282be7da2c2f45c4001b04c87ba9ca17bac2f8622d1092e560fb9221f25f56` | `sha256:537f80e1c80c53061f03937aa507f67c0671aa858ca90e72046f0258ff06880d` | `sha256:a2c442ef8a47aa166c1a1d95c2fb3a26275463bebee03dc01a9dd307cba88f49` |

The run's index job failed, as in run 20840: it landed on a container runner
without a Docker daemon. An operator assembled the index from the two platform
digests and pushed it to the private registry under the tag the job uses. Both
publication workflows now ask for a runner with Docker. The public copy
followed the 2026-11-27 procedure from an operator machine, with the owner's
approval.

## glslang 16.6.0 for the DV dependencies — 2026-12-20

The dependency image now builds glslang 16.6.0 and SPIRV-Tools from pinned
sources rather than Debian's glslang 12. glslang 12 cannot target Vulkan 1.4,
so SPIRV-Tools rejected every shader and libplacebo handed the driver
unoptimized SPIR-V. Forgejo run 17648 built both platforms from `5ee22cdeb`
with `audited_amd64` enabled. Only the dependency image changed; the runtime
pin stays as it was on 2026-12-13.

| Image | Index | linux/amd64 | linux/arm64 |
|---|---|---|---|
| DV build dependencies | `sha256:b272a13b6e345c496cf9b3943eefdb11bf5cab99c6fc99bcc99d1508c1a3263e` | `sha256:285581e018d7394a88acf435f5c28602f2b40cdc2e634cdcdbd29425dee0d8e0` | `sha256:18973bc5a641f9474c03e6260f35cd8ae3ed28691e4ee1f526584dcd72dba9fd` |

This time `media-runtime-public.yml` did the public copy (GitHub run
50575990546), with the owner's approval. A single-job GitHub runner was
registered on a claimed lab host, ran that one job, and removed itself. No
Forgejo credential went to GitHub. The index was first copied into a temporary
registry on that host, listening only on 127.0.0.1, which has no
authentication. The workflow read from that registry with
`source_insecure=true`, so `MEDIA_RUNTIME_SOURCE_TOKEN` held only a random
placeholder, and it was deleted after the run. `pin-dv-dependencies` ran on a
host with Docker; this Mac has none. It verified the index anonymously and
read the input record from both platform images.

## Jellyfin FFmpeg 8.1.3-2 with Dolby feature flags — 2026-12-13

Forgejo run 14816 built `fd54708cd50c1b39f8d45eec66f9ba5952bcb109` after
the remux change in #2458. Both platform checks passed. The installed amd64
muxer preserved the Dolby feature flags in direct and Matroska round trips
and removed the configuration when stripping Dolby Vision. The remux test
covers amd64 only. Anonymous pulls verified the index and both manifests
after the digest-preserving copy to GHCR. The DV dependency pin stayed fixed.

| Platform | Digest |
|---|---|
| Public runtime index | `sha256:cd0f659c669b8c48508860573a4c05514d956ddb81b5c40edfb691b6c5d026d2` |
| linux/amd64 | `sha256:758bc597a6a0f7b8ce430bd184d8b3a3c1716f45ca55228abea1032454f386e5` |
| linux/arm64 | `sha256:03c7a9c429368e303fe101ff48397131cda244483e457ff6e364a05c1ffec748` |

The December 11 build remains available for rollback. It predates #2458,
so check the source revision and digest even when the package versions match.

## Jellyfin FFmpeg 8.1.3-2 — 2026-12-11

Forgejo run 14335 built commit `4aa0c7b98b9d04c67e4efab59b1a52a8c2a8689b` with the
amd64 Dolby audit enabled. Both platform smoke checks passed. The operator
copied only the runtime index to GHCR with `--all --preserve-digests`.
The pin command verified the index and both manifests anonymously.

| Platform | Digest |
|---|---|
| Public runtime index | `sha256:4754e7769676f1285a2c8021e3037d0b928cbbef7fb2f3e368c40ecd80d042e6` |
| linux/amd64 | `sha256:a0d52b4d025541df9e7941e5280aec1b7b2738313cad25e766e3017f9042f59e` |
| linux/arm64 | `sha256:b249e9e55791601ce1152b9ba2c36a788f0390bd44740a81742ae5fba07bfdbd` |

The version banner remains `8.1.3-Jellyfin`. Check the package revision
`8.1.3-2-bookworm` in `/usr/share/doc/plurx/media-runtime-packages.txt`
to distinguish this build. For rollback, revert the runtime pin and its
matching application provenance checks together.

## Patched-parser republication — 2026-12-04

The runtime's dovi_tool and the dependency image's libdovi now build from the
vendored, patched `dolby_vision` (PLURX-PATCH 6, which keeps CM v4.0 extension
levels no parser has a type for). Forgejo run 11741 built both images from
`95556a08c` with `audited_amd64` enabled. The runtime records its dovi_tool
parser inputs in `/usr/share/doc/dovi_tool/build-inputs.sha256`, and the
application build compares them with its own tree.

| Image | Index on December 4 | linux/amd64 | linux/arm64 |
|---|---|---|---|
| Media runtime | `sha256:ec7e3c8f2b6e9da419687f51ece77f99915ed84a677e4c80667eb33c5b1ed15a` | `sha256:f3b9c46608e6ab0408291d29b50dddb316d457fab51beab55fe13782db914160` | `sha256:f97626481c21310980312df4e0c12fcf3757647e5324cf8b634c831e36784d77` |
| DV build dependencies | `sha256:d7fb5c7db1cb66ada62f23406a9c270c4bef52c92f606dd10eddf73b50e67a41` | `sha256:1e941b9d8695f0d71b38fbfc59486316fe7c8f40083ae487321b64486bbfbe38` | `sha256:ecf5b031aaf5fc4b01933e6a42d385a237fbe4f7b32f9d0cca1d26072ce23e19` |

`media-runtime-public.yml` still has no runner, so the public copy repeated the
2026-11-27 procedure with the owner's approval: `skopeo copy --all
--preserve-digests` from an operator machine, credentials passed by stdin into
a temporary auth file that was deleted afterwards. `pin` and
`pin-dv-dependencies` verified both indexes anonymously and rewrote the pins;
the DV dependency input identity was unchanged.

## Audited amd64 release base — 2026-11-27 (superseded 2026-12-04)

`publish-release.yml` refuses a pinned amd64 runtime that lacks audited Dolby
shipping provenance, so v0.9.1 never published from the 2026-11-12 base.
Forgejo run 9389 built both images from `5963ec88f` with `audited_amd64`
enabled; its amd64 job passed the Dolby provenance smoke.

| Image | Index | linux/amd64 | linux/arm64 |
|---|---|---|---|
| Media runtime (superseded) | `sha256:4ec79d58de22ebb0cb09889de57f245cdd56a884ebec3a5327a90662ce12e6c9` | `sha256:5ab6dd9888f698f7c810af13a84cb7f57381fd0a7ad3ee5812d39457a7f45133` | `sha256:bfe3bd4a9bf77c09f7a2b817e045796f448f392148828a93ca805c41a9dc6fb5` |
| DV build dependencies (superseded) | `sha256:dfeb835a147680db0fb90826f99cb4f0a41467c8c42ce1718786686a10bbe066` | `sha256:e9ccb1768b7fa62f496976e7b0d33353294c5268df1379c628148840ed7aeba9` | `sha256:f84379e7c1181c233963c70f4cbd633b12adc34ea311de7e4c7bcc01dbc215c8` |

`pjunod/cinema` no longer has self-hosted runners, so `media-runtime-public.yml`
could not run. The same `skopeo copy --all --preserve-digests` ran from an
operator machine instead: it read Forgejo with an existing operator credential
and wrote GHCR with the owner's `write:packages` login. No Forgejo credential
was stored on GitHub. The index digests read back from GHCR matched the
receipt. `pin` and `pin-dv-dependencies` then verified both indexes anonymously
and rewrote the pins.

## Republication — 2026-11-12

Republished from `c0a234817` after #1481 changed the renderer sources without a
re-pin, which left processed Dolby Vision off on every node built from that
tree. The variant is the same as the initial base: an ordinary base, not the
audited amd64 release base. Forgejo run 7267 built amd64 on the nonvoter heavy
worker and arm64 on the release arm64 runner.

| | Digest |
|---|---|
| Index (superseded 2026-11-27) | `sha256:b171d3de4e9dc30fb544b3ca18945b5e14624e7d2a7fa005deaded460c9d3e67` |
| linux/amd64 | `sha256:7242b24e931f887deb1136a7172cc0e8d163765d7d2702bd61b22b3b7aedb1a9` |
| linux/arm64 | `sha256:44bda5af679331e52fc699e3b3ba9fb371f30d87f25b8c31a8122768da814c9d` |

Both platform bundles report DV `source_sha256`
`0ae1fc25613537752ae7a9e0e632b82bb9269603208f1994694377c499486e50`, which is the
identity of `tools/dv_processing` at `c0a234817`. The public copy (GitHub run
43136340769) is anonymously readable with identical index bytes. The temporary
copy credential was removed afterwards. `scripts/media-runtime pin` verified
both platforms and the public index before rewriting the pin.

That republication was the immediate repair. Its guard recorded the bundle's
identity beside the pin (`PLURX_MEDIA_RUNTIME_DV_SOURCE_SHA256`) and checked the
pinned image against it; both went when the bundle returned to the application
build, below, because the runtime no longer supplies the bundle.

## Helper bundle returned to the application build — 2026-11-12

The runtime pinned on 2026-11-09 carried a bundle whose `source_sha256` was
`cfb13f96…` while main's daemon expected `0ae1fc25…`. The dependency image was
pinned to index digest
`sha256:9130f0ce818833dea3361c93b50eaa4d25ceef3f0275593a2ab57877a389a050`,
published natively for amd64 and arm64 by the maintenance workflow, which also
built the application recipe against both candidates on each platform.
`pin-dv-dependencies` read the input record out of both platform images and
found this tree's identity in each.

On a lab host, with a capped builder, the helper stage built against that
published image: its inputs matched the tree, the bundle compiled against
libplacebo 7.387 and the six active-area C controls passed. The `runtime`
target, given a daemon built from the same tree, installed the bundle, loaded
all four helpers and had `plurxd dv-helper-identity` accept it as the service
account. With one line appended to `dv_dm.h` after the daemon was built, the
image build stopped at that step with "unsupported DV build identity"; with
one byte appended to the decoder patch, the helper stage refused the
dependency image and printed the differing input. The bundle's `scan_title`
hashes the same as the one in the pinned runtime, so the title-scanner key
does not move.

Not yet done: the daemon check on an arm64 image (the workflow's qualification
uses placeholder daemon binaries), and playback served against the new bundle.
