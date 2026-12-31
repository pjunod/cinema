//! Discover and validate daemon-owned Dolby Vision helper bundles.

use plurx_core::transcode::dv_processing::{DvBackendIdentity, DvDigest};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    path: PathBuf,
    sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct M7EncoderManifest {
    cli: Artifact,
    libraries: Vec<Artifact>,
}

#[derive(Clone)]
struct M7EncoderArtifacts {
    cli: (PathBuf, String),
    libraries: Vec<(PathBuf, String)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    graph: String,
    abi: BTreeMap<String, u32>,
    tools: BTreeMap<String, Artifact>,
    libraries: Vec<Artifact>,
    parser_sha256: String,
    source_sha256: String,
    environment: BTreeMap<String, String>,
    m7_encoder: Option<M7EncoderManifest>,
}
#[derive(Clone)]
pub struct ToolSet {
    pub(crate) renderer: PathBuf,
    pub scanner: PathBuf,
    muxer: Option<(PathBuf, String)>,
    m7_encoder: Option<M7EncoderArtifacts>,
    pub(crate) renderer_env: Vec<(String, std::ffi::OsString)>,
    pub(crate) identity: DvBackendIdentity,
    /// The scanner executable's own digest. It is statically linked, so this
    /// is everything that decides a complete-title aggregate.
    scanner_sha256: String,
    /// The libav majors the helper decodes with (`avcodec=…,avformat=…,avutil=…`):
    /// with [`REFIT_MODE_VERSION`], what an F+ fit's statistics depend on.
    decoder_abi: String,
    artifacts: Arc<Vec<(PathBuf, String)>>,
}

/// The refit mode's own version: `segment_decode_render --refit-stats`, its
/// pooling, statistics and resume rules (`refit_mode.h`) and the composition
/// it measures (`refit_compose.h`). Bump it whenever either changes what a
/// run prints; [`REFIT_MODE_SOURCES`] makes a change to them fail a test
/// until it is bumped and re-pinned. Bump it too when the rule that pairs the
/// two layers changes, there or in `segment_decode_render.c`: a stored pass
/// names only this version as the rule it proved a title's pairing under.
pub const REFIT_MODE_VERSION: &str = "plurx-refit-mode-v3";
/// Source hash reviewed for [`REFIT_MODE_VERSION`], computed over
/// `refit_mode.h`, `refit_compose.h`, then `refit_picture.h`. The v3 mapping cross-check
/// accumulates libdovi's delta-coded pivots so it can handle multi-pivot titles.
/// The diagnostic TopLeft export and M7 sample modes preserve the v2
/// statistics and pooling.
/// Their representations are versioned in `refit_topleft.h` and `m7_sample_v1.h`.
/// Re-pinned without a bump for the EL pairing exit status (4): a run prints
/// the same statistics, and only the class of an existing refusal changed.
/// Re-pinned again without a bump when an access unit with no EL picture
/// became that pairing refusal: such a run already refused, later, as a
/// generic decode error; every run that completes prints the same lines.
/// Re-pinned again without a bump when `--sparse` joined the mode: a run
/// without it prints the same bytes (compared on two real titles' windows).
/// Re-pinned for terminal drift diagnosis. A rejected picture can change
/// the refusal class, while completed statistics and rendered output stay identical.
/// Not bumped when the helpers' FFmpeg began to accept RPU padding it used to
/// drop. Completed fits print the same lines, but a title already stored as
/// refused for "fresh decoder-attached RPU required" keeps that refusal until
/// its file changes or this version is bumped, which decodes every title in
/// full. The owner's library held no refused title (0 of 41) on 2026-12-30.
#[cfg(test)]
pub(crate) const REFIT_MODE_SOURCES: &str =
    "3f98d2927bd1f3691eb4605dd8f74825c9ebbe765fef54d1df213437923e04d8";

/// The sparse pass's version (`--refit-stats … --sparse`, `refit_sparse.h`),
/// which the quick F+ fit reads. Separate from [`REFIT_MODE_VERSION`], so a
/// change to it never decodes every title in full again. Bump it whenever a
/// sparse run prints something else; [`REFIT_SPARSE_SOURCES`] makes a change
/// to its sources fail a test until it is bumped or re-pinned.
pub const REFIT_SPARSE_VERSION: &str = "plurx-refit-sparse-v1";
/// Source hash reviewed for [`REFIT_SPARSE_VERSION`], computed over
/// `refit_sparse.h`, `refit_mode.h`, `refit_compose.h`, then `refit_picture.h`.
#[cfg(test)]
pub(crate) const REFIT_SPARSE_SOURCES: &str =
    "a0fff2f9eebea7f030139e7330c0d85fed5285fa04e2454199a086951e44ed54";

/// The version of the picture a FEL qualification measures: the
/// `pq-ccm001` reconstruction `segment_decode_render` exports and the
/// absolute-light conversion the measurement reads it through. Stored FEL
/// verdicts are keyed to it (with the recipe and encoder class), not to the
/// whole helper bundle, so an M7, refit or title-scanner change, or a rebuild
/// that renders the same bytes, keeps every title's verdict. Bump it when
/// what the reconstruction exports changes, or when what it refuses changes:
/// a title whose metadata the renderer refused stores that refusal
/// (`FelVerdict::refused`), and only a bump measures it again once a
/// `require_content` check or the RPU parser accepts more. The same holds for
/// a title whose layers do not match, if the helper ever learns to pair them.
/// [`FEL_RECONSTRUCTION_SOURCES`] makes any change to its sources fail a test
/// until someone decides which.
#[cfg(any(target_os = "linux", test))]
pub(crate) const FEL_RECONSTRUCTION_VERSION: &str = "plurx-fel-reconstruction-v5";

/// The reviewed FEL reconstruction's identity, whichever bundle carries it:
/// what a reader with no captured tool set (the Picture row) keys a stored
/// verdict lookup with.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn fel_reconstruction_identity() -> String {
    hash(
        format!("plurx-dv-fel-reconstruction-identity-v1\0{FEL_RECONSTRUCTION_VERSION}").as_bytes(),
    )
}
/// Source hash reviewed for [`FEL_RECONSTRUCTION_VERSION`], over
/// `fel_renderer.h`, `fel_compose.h`, `nlq_clipping.h`, `dv_metadata.h`,
/// `rgb48.h`, `yuv420p10.h`, `base_dv_renderer.h`, `dv_trace.h` and
/// `segment_decode_render.c`, then the `PLURX_DV_DEPENDENCY_INPUTS` line of
/// `Dockerfile` (the parser the renderer links) and
/// `tools/dv_quality/bt2020_pq_rgb48.filter`. A change that renders the same
/// `pq-ccm001` bytes and refuses the same metadata is re-pinned without a
/// bump. Re-pinned without a bump for the EL pairing exit status (4): the
/// same bytes render and the same windows refuse, only with that status.
/// Re-pinned again without a bump when a window whose enhancement layer does
/// not restart with its base layer took that status: the enhancement decoder,
/// or the key-frame check behind it, already refused every such window. The
/// title pass pairs as before, so [`REFIT_MODE_VERSION`] stays too.
/// Decoder evidence moved format selection into `dv_trace.h`. It still
/// prefers VA-API, then planar ten-bit software, then refusal. The counters
/// leave reconstruction and metadata acceptance unchanged.
/// Bumped to v3 for glslang 16.6.0 and SPIRV-Tools in
/// `PLURX_DV_DEPENDENCY_INPUTS`: the RPU parser and the shader sources are
/// unchanged, but libplacebo's SPIR-V optimizer now runs on Vulkan 1.4, so
/// the driver compiles different code. On Intel ANV the 48-frame 4K Profile 7
/// FEL fixture exports byte-identical `pq-bilinear-yuv420p10-v1` frames; on
/// llvmpipe, which renders verdicts too (`allow_software`), 311 chroma
/// samples move by one 10-bit code value; radv, NVIDIA and arm64 were not
/// measured. The served p99 may not exceed the EL-dropped p99 at all
/// (`P99_NOISE_TOLERANCE`), so a title on that boundary could change verdict:
/// the bytes are not shown to be the same, and every title is measured again.
/// The DM, CM4 and base controls printed identical output with both
/// dependency images on ANV and lavapipe.
/// Bumped to v4 with the sources unchanged: the server requests the
/// `pq-ccm001-*` exports (the layers composed as ETSI GS CCM 001 specifies)
/// instead of `pq-bilinear-*`, and those admit a `vdr_in_max` that binds. Both
/// the measured picture and what is refused changed, so every title is
/// measured again. Re-pinned within v4 for faster MMR chroma, shared terms and
/// then the tiled passes: the integers are the same (`run_fel_compose_parity.py`
/// on an Apple and an Intel GPU: 188 pictures equal, 12 refused by both).
/// Bumped to v5 because the helpers' FFmpeg refuses less metadata: it takes a
/// whole zero byte before the RPU CRC and zeros after a CM v2.9 terminator.
/// Pictures it already accepted render as before, but a title refused for such
/// padding is measured again only on a bump, so every title is.
#[cfg(test)]
pub(crate) const FEL_RECONSTRUCTION_SOURCES: &str =
    "7272a9bdffe200b39b485656cdee89deadd02fe6b370c8aa6955e967b6ea24b4";

/// Advance with each new title scanner release. All eligible workers must
/// have the store guard before the first advance. At one generation the
/// store keeps a title on the digest that bound it, so a scanner whose
/// sources change without an advance strands every title still bound to the
/// old digest: no current worker may rebind it, and the scan queued for it
/// waits for an executable no node has. [`TITLE_SCANNER_SOURCE_HISTORY`]
/// holds one reviewed source hash per generation, so re-pinning the sources
/// forces the advance.
pub const TITLE_SCANNER_GENERATION: i64 = 5;

/// Title scanner digests whose settled verdicts the scanner built from this
/// tree reproduces exactly. Title demand holding a complete aggregate such a
/// scanner published is carried forward to this scanner in place
/// (`carry_forward_dv_title_verdicts`) instead of read again, which would
/// reread the whole library. Everything else, refusals included, rotates
/// and is read again.
///
/// An entry holds only while every title its scanner accepted is accepted
/// here with the same aggregate.
/// [`TITLE_SCANNER_SOURCE_HISTORY`] makes any change to the scanner's
/// sources fail a test until this list is reviewed against it.
pub(crate) const TITLE_SCANNER_PREDECESSORS: &[&str] = &[
    // Empty from generation 3. Every earlier scanner linked the upstream
    // libdovi; generation 3 links the vendored parser (PLURX-PATCH 1-6), which
    // reads RPUs upstream refused (unknown CM4+ levels, out-of-range values)
    // and refuses some it accepted (patch 5's mixed mapping_idc). Those change
    // a title's valid and invalid L1 counts, its peak and its mastering
    // observations, and carry-forward cannot tell which aggregates they
    // touched, so every title is read once more by the new scanner.
    // Generation 4 adds nothing. Its sources moved only because
    // `build-dependencies.sh` and the dependency identity now build glslang
    // for libplacebo, and `scan_title` links neither: it links FFmpeg, whose
    // build disables autodetection, and libdovi, both unchanged. The bundle
    // built in each dependency image held the same `scan_title` bytes
    // (`84523fa5…` on amd64), so the digest is unchanged and binding at
    // generation 4 keeps each title's revision without a reread.
    //
    // Generation 5 lists the amd64 scanner of generation 4 (executable
    // `84523fa5…`, the one in every server build from 2026-12-20). The
    // helpers' FFmpeg gained two RPU padding fixes, which changes the linked
    // bytes but no result: `scan_title` only demuxes with FFmpeg and parses
    // RPUs with libdovi, which is unchanged. Built in the old and new
    // dependency images, both scanners printed the same bytes for 35 clips,
    // every padding sample included. The arm64 and macOS scanners were not
    // compared, so titles they bound are read again.
    "2669236e2468864c0ba522719a68aad22f1df1d81694f0c2d185512271df42a6",
];
/// [`TITLE_SCANNER_PREDECESSORS`] as the store's carry-forward takes it. Every
/// caller that may rotate a title to this scanner carries these first.
pub fn title_scanner_predecessors() -> Vec<String> {
    TITLE_SCANNER_PREDECESSORS
        .iter()
        .map(|digest| (*digest).to_owned())
        .collect()
}
/// One sha256 per generation, oldest first, of the scanner's whole input:
/// `scan_title.c` and every local header it compiles in (`m7_title_census.h`,
/// `coded_au.h`, `m7_limits.h`, `movie_source_io.h`, `title_constants.h`),
/// `build.sh` (its flags) and `build-dependencies.sh` (the FFmpeg and libdovi
/// it links statically), concatenated in that order. From generation 3 the
/// `PLURX_DV_DEPENDENCY_INPUTS` line of `Dockerfile` follows them: it is the
/// identity of the vendored parser libdovi is built from, which a contract
/// keeps in step with `vendor/`, so a parser patch fails this pin too. The last entry is the
/// current tree, and [`TITLE_SCANNER_PREDECESSORS`] was last reviewed against
/// it. Append an entry and advance [`TITLE_SCANNER_GENERATION`] together;
/// never replace one.
#[cfg(test)]
pub(crate) const TITLE_SCANNER_SOURCE_HISTORY: &[&str] = &[
    // Generation 1, bound by the scanner guard (#2002), hashed over the
    // inputs that existed then (no M7 census headers).
    "f0ac3422c74a4ef433719d88a046c36d8a71856890afb33085684a66cd2f34fa",
    // Generation 2: #2024's M7 window census, with the two headers it
    // includes, which the generation-1 pin did not cover.
    "f366da244b42babce9a9b2d6e7027c0377abc7ef6a5763848c40494d8fb5e6b5",
    // Generation 3: libdovi built from the vendored, patched parser, whose
    // identity this generation adds to the hash.
    "a587821cda2654543483112b5bc0cda52138fe456b46975de9932bba09eec7a8",
    // Generation 4: glslang 16.6.0 and SPIRV-Tools join the dependency build
    // for libplacebo; the scanner's own bytes are unchanged (see the
    // predecessor list).
    "8a9596976141eb839fe88d3badc30006bbd1656f31091eeff38ae6f9593a0e5a",
    // Generation 5: the helpers' FFmpeg takes two upstream RPU padding fixes;
    // the scanner's own sources and results are unchanged (see the
    // predecessor list).
    "27edb2d82017f70171cdf0d0e5d7577ae93ac3cc69c0a9153ba040fd9d81dfb9",
];

#[cfg(any(test, feature = "test-support"))]
impl ToolSet {
    /// An explicitly controlled scanner result with the ordinary executable
    /// artifact-current check, used only by admitted lifecycle fixtures.
    #[cfg(test)]
    pub(crate) fn lifecycle_fixture_with_scanner(
        identity: DvBackendIdentity,
        scanner: PathBuf,
    ) -> Result<Self, String> {
        let digest = hash_file(&scanner)?;
        let mut tools = Self::lifecycle_fixture(identity);
        tools.scanner = scanner.clone();
        tools.scanner_sha256 = digest.clone();
        tools.artifacts = Arc::new(vec![(scanner, digest)]);
        Ok(tools)
    }

    /// Lifecycle fixtures never launch this renderer: they hold the exclusive
    /// worker claim while exercising attachment of a checked completed plan.
    pub(crate) fn lifecycle_fixture(identity: DvBackendIdentity) -> Self {
        Self {
            renderer: PathBuf::from("/bin/false"),
            scanner: PathBuf::from("/bin/false"),
            muxer: None,
            m7_encoder: None,
            renderer_env: Vec::new(),
            identity,
            scanner_sha256: hash(b"/bin/false"),
            decoder_abi: "avcodec=61,avformat=61,avutil=59".into(),
            artifacts: Arc::new(Vec::new()),
        }
    }

    /// A fixture whose renderer is `renderer` (a script standing in for
    /// `segment_decode_render --refit-stats`), current while it is unchanged.
    pub(crate) fn refit_fixture(renderer: PathBuf) -> Result<Self, String> {
        let identity = DvBackendIdentity::new(
            digest(b"refit renderer")?,
            digest(b"libraries")?,
            digest(b"parser")?,
            digest(b"sources")?,
            1,
            digest(b"manifest")?,
        )
        .map_err(|e| e.to_string())?;
        let digest = hash_file(&renderer)?;
        let mut tools = Self::lifecycle_fixture(identity);
        tools.renderer = renderer.clone();
        tools.artifacts = Arc::new(vec![(renderer, digest)]);
        Ok(tools)
    }
}
pub(crate) fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn renderer_source_identity() -> String {
    let inputs: &[(&str, &[u8])] = &[
        (
            "author_p81.c",
            include_bytes!("../../../tools/dv_processing/author_p81.c"),
        ),
        (
            "base_dv_renderer.h",
            include_bytes!("../../../tools/dv_processing/base_dv_renderer.h"),
        ),
        (
            "coded_au.h",
            include_bytes!("../../../tools/dv_processing/coded_au.h"),
        ),
        (
            "display_target.h",
            include_bytes!("../../../tools/dv_processing/display_target.h"),
        ),
        (
            "dm_closed_form.h",
            include_bytes!("../../../tools/dv_processing/dm_closed_form.h"),
        ),
        (
            "dm_cm29_gamut_tables.h",
            include_bytes!("../../../tools/dv_processing/dm_cm29_gamut_tables.h"),
        ),
        (
            "dm_pq_tables.h",
            include_bytes!("../../../tools/dv_processing/dm_pq_tables.h"),
        ),
        (
            "dovi-full-alignment-byte.patch",
            include_bytes!("../../../tools/dv_processing/dovi-full-alignment-byte.patch"),
        ),
        (
            "dovi-strip-zero-padding.patch",
            include_bytes!("../../../tools/dv_processing/dovi-strip-zero-padding.patch"),
        ),
        (
            "dv_dm.h",
            include_bytes!("../../../tools/dv_processing/dv_dm.h"),
        ),
        (
            "dv_metadata.h",
            include_bytes!("../../../tools/dv_processing/dv_metadata.h"),
        ),
        (
            "dv_trace.h",
            include_bytes!("../../../tools/dv_processing/dv_trace.h"),
        ),
        (
            "fel_compose.h",
            include_bytes!("../../../tools/dv_processing/fel_compose.h"),
        ),
        (
            "fel_renderer.h",
            include_bytes!("../../../tools/dv_processing/fel_renderer.h"),
        ),
        (
            "hevc-rasl-frame-thread.patch",
            include_bytes!("../../../tools/dv_processing/hevc-rasl-frame-thread.patch"),
        ),
        (
            "layer_join.h",
            include_bytes!("../../../tools/dv_processing/layer_join.h"),
        ),
        (
            "m7_limits.h",
            include_bytes!("../../../tools/dv_processing/m7_limits.h"),
        ),
        (
            "m7_np1_encode.h",
            include_bytes!("../../../tools/dv_processing/m7_np1_encode.h"),
        ),
        (
            "m7_sample_v1.h",
            include_bytes!("../../../tools/dv_processing/m7_sample_v1.h"),
        ),
        (
            "m7_title_census.h",
            include_bytes!("../../../tools/dv_processing/m7_title_census.h"),
        ),
        (
            "movie_source_io.h",
            include_bytes!("../../../tools/dv_processing/movie_source_io.h"),
        ),
        (
            "mux_rgb.c",
            include_bytes!("../../../tools/dv_processing/mux_rgb.c"),
        ),
        (
            "nlq_clipping.h",
            include_bytes!("../../../tools/dv_processing/nlq_clipping.h"),
        ),
        (
            "nut_timing.h",
            include_bytes!("../../../tools/dv_processing/nut_timing.h"),
        ),
        (
            "refit_compose.h",
            include_bytes!("../../../tools/dv_processing/refit_compose.h"),
        ),
        (
            "refit_exact.h",
            include_bytes!("../../../tools/dv_processing/refit_exact.h"),
        ),
        (
            "refit_mode.h",
            include_bytes!("../../../tools/dv_processing/refit_mode.h"),
        ),
        (
            "refit_picture.h",
            include_bytes!("../../../tools/dv_processing/refit_picture.h"),
        ),
        (
            "refit_sparse.h",
            include_bytes!("../../../tools/dv_processing/refit_sparse.h"),
        ),
        (
            "refit_topleft.h",
            include_bytes!("../../../tools/dv_processing/refit_topleft.h"),
        ),
        (
            "rgb48.h",
            include_bytes!("../../../tools/dv_processing/rgb48.h"),
        ),
        (
            "scan_title.c",
            include_bytes!("../../../tools/dv_processing/scan_title.c"),
        ),
        (
            "segment_decode_render.c",
            include_bytes!("../../../tools/dv_processing/segment_decode_render.c"),
        ),
        (
            "source_reader.h",
            include_bytes!("../../../tools/dv_processing/source_reader.h"),
        ),
        (
            "title_constants.h",
            include_bytes!("../../../tools/dv_processing/title_constants.h"),
        ),
        (
            "yuv420p10.h",
            include_bytes!("../../../tools/dv_processing/yuv420p10.h"),
        ),
    ];
    let mut identity = Sha256::new();
    for (name, bytes) in inputs {
        identity.update(name.as_bytes());
        identity.update([0]);
        identity.update(Sha256::digest(bytes));
    }
    hex::encode(identity.finalize())
}
/// The installed bundle's identity as this daemon accepts it, or why it does
/// not. One validation path: the same capture the worker performs.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub async fn installed_helper_identity() -> Result<String, String> {
    let tools = ToolSet::capture()
        .await?
        .ok_or_else(|| "no DV helper bundle is installed".to_string())?;
    Ok(serde_json::json!({
        "source_sha256": renderer_source_identity(),
        "backend_digest": tools.backend_digest(),
    })
    .to_string())
}

fn hash_file(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hex::encode(hasher.finalize()))
}
pub(crate) fn digest(bytes: &[u8]) -> Result<DvDigest, String> {
    DvDigest::new(hash(bytes)).map_err(|e| e.to_string())
}

fn contained(root: &Path, path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err("DV artifact path is not relative to its owned root".into());
    }
    let resolved = root.join(path).canonicalize().map_err(|e| e.to_string())?;
    if !resolved.starts_with(root) || !resolved.is_file() {
        return Err("DV artifact escapes its owned root".into());
    }
    Ok(resolved)
}
fn capture_m7_encoder(root: &Path, manifest: &M7EncoderManifest) -> Option<M7EncoderArtifacts> {
    if manifest.cli.path != Path::new("encoder/ffmpeg")
        || !(1..=32).contains(&manifest.libraries.len())
        || manifest
            .libraries
            .iter()
            .any(|library| library.path.parent() != Some(Path::new("encoder/lib")))
    {
        return None;
    }
    let verified = |artifact: &Artifact| {
        let path = contained(root, &artifact.path).ok()?;
        let bytes = std::fs::metadata(&path).ok()?.len();
        if path != root.join(&artifact.path) || !(1..=256 * 1024 * 1024).contains(&bytes) {
            return None;
        }
        let sha = hash_file(&path).ok()?;
        (sha == artifact.sha256).then_some((path, sha))
    };
    let cli = verified(&manifest.cli)?;
    let mut libraries = manifest
        .libraries
        .iter()
        .map(verified)
        .collect::<Option<Vec<_>>>()?;
    libraries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    if libraries.windows(2).any(|pair| pair[0].0 == pair[1].0)
        || ["libavcodec.", "libavformat.", "libavutil.", "libx265."]
            .iter()
            .any(|family| {
                libraries
                    .iter()
                    .filter(|(path, _)| {
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.starts_with(*family))
                    })
                    .count()
                    != 1
            })
    {
        return None;
    }
    Some(M7EncoderArtifacts { cli, libraries })
}

impl ToolSet {
    /// Only parents of the canonical executables accepted by bundle validation.
    /// Never infer trust from the configured bundle root before capture succeeds.
    pub fn executable_directories(&self) -> Vec<PathBuf> {
        let mut directories: Vec<_> = [&self.renderer, &self.scanner]
            .into_iter()
            .chain(self.muxer.iter().map(|(path, _)| path))
            .chain(self.m7_encoder.iter().map(|encoder| &encoder.cli.0))
            .filter_map(|path| path.parent().map(Path::to_path_buf))
            .collect();
        directories.sort();
        directories.dedup();
        directories
    }

    /// The optional, manifest-verified executable for the bounded M7 encoder.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn muxer(&self) -> Option<(&Path, &str)> {
        self.muxer
            .as_ref()
            .map(|(path, sha)| (path.as_path(), sha.as_str()))
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) async fn muxer_is_current(&self) -> bool {
        let Some((path, expected)) = self.muxer.clone() else {
            return false;
        };
        tokio::task::spawn_blocking(move || hash_file(&path).is_ok_and(|actual| actual == expected))
            .await
            .unwrap_or(false)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn m7_encoder(&self) -> Option<(&Path, &str)> {
        self.m7_encoder
            .as_ref()
            .map(|encoder| (encoder.cli.0.as_path(), encoder.cli.1.as_str()))
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) async fn m7_encoder_is_current(&self) -> bool {
        let Some(encoder) = self.m7_encoder.clone() else {
            return false;
        };
        tokio::task::spawn_blocking(move || {
            std::iter::once(&encoder.cli)
                .chain(encoder.libraries.iter())
                .all(|(path, expected)| hash_file(path).is_ok_and(|actual| actual == *expected))
        })
        .await
        .unwrap_or(false)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn verified_encoder_library(&self, canonical_path: &Path) -> Option<&str> {
        self.m7_encoder
            .as_ref()?
            .libraries
            .iter()
            .find_map(|(path, sha)| (path.as_path() == canonical_path).then_some(sha.as_str()))
    }

    /// The whole processing backend: renderer, libraries, parser and helper
    /// sources. FEL verdicts are measurements of that renderer, so they are
    /// keyed by it.
    #[cfg(unix)]
    pub(crate) fn backend_digest(&self) -> String {
        hash(&serde_json::to_vec(&self.identity).expect("validated backend identity serializes"))
    }
    /// What a complete-title aggregate depends on: the scanner executable and
    /// nothing else. Binding title demand to the whole backend re-queued every
    /// Dolby Vision title whenever the renderer, a shader or libplacebo changed.
    #[cfg(unix)]
    pub fn title_scanner_digest(&self) -> String {
        hash(format!("plurx-dv-title-scanner-v1\0{}", self.scanner_sha256).as_bytes())
    }
    /// Every installed artifact an M7 evaluation runs: the processing
    /// backend (renderer, libraries, parser, helper sources), the title
    /// scanner, the muxer and the M7 encoder with its libraries, exactly the
    /// identities M7's bindings already name. The F+ helper that fits the
    /// table M7 reads is not here: a new table is its own reopen reason.
    #[cfg(unix)]
    pub(crate) fn m7_tools_digest(&self) -> String {
        let mut parts = vec![
            "plurx-m7-tools-v1".to_owned(),
            self.backend_digest(),
            self.title_scanner_digest(),
            self.muxer
                .as_ref()
                .map(|(_, sha)| sha.clone())
                .unwrap_or_default(),
        ];
        if let Some(encoder) = &self.m7_encoder {
            parts.push(encoder.cli.1.clone());
            parts.extend(encoder.libraries.iter().map(|(_, sha)| sha.clone()));
        }
        let mut body = Vec::new();
        for part in parts {
            body.extend_from_slice(&(part.len() as u64).to_be_bytes());
            body.extend_from_slice(part.as_bytes());
        }
        hash(&body)
    }
    /// What an F+ fit's statistics depend on (decision G): the refit mode's
    /// version and the decoder ABI it runs on, not the whole backend digest,
    /// so rebuilding the bundle for an unrelated change does not decode every
    /// FEL title again. The fit method is named separately
    /// (`dv_refit::FIT_VERSION`).
    pub fn refit_helper_identity(&self) -> String {
        self.refit_identity(REFIT_MODE_VERSION)
    }
    /// What a quick fit's statistics depend on: the sparse pass's own
    /// version and the decoder ABI.
    pub fn refit_quick_identity(&self) -> String {
        self.refit_identity(REFIT_SPARSE_VERSION)
    }
    fn refit_identity(&self, version: &str) -> String {
        hash(
            format!(
                "plurx-dv-refit-identity-v1\0{version}\0{}",
                self.decoder_abi
            )
            .as_bytes(),
        )
    }
    /// What a FEL qualification verdict depends on from this bundle: the
    /// reviewed version of the reconstruction it measures, not the bundle's
    /// whole digest (which every M7, refit or scanner change moves). HEVC
    /// decoding is bit-exact, so the decoder build is not part of it.
    #[cfg(any(target_os = "linux", test))]
    pub fn fel_reconstruction_identity(&self) -> String {
        fel_reconstruction_identity()
    }
    /// The decoder ABI, as the Developer card reports it.
    pub fn decoder_abi(&self) -> &str {
        &self.decoder_abi
    }
    /// Configuration is captured by the worker, never supplied by a playback
    /// request. Absence preserves ordinary output and the saved preference.
    pub async fn capture() -> Result<Option<Arc<Self>>, String> {
        let root = std::env::var_os("PLURX_DV_PROCESSING_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| "/usr/lib/plurx/dv-processing".into());
        Self::capture_at(root).await
    }

    // Keep the manifest-validation boundary identical for production discovery
    // and fixture bundles without mutating process-global configuration.
    async fn capture_at(root: PathBuf) -> Result<Option<Arc<Self>>, String> {
        crate::subtitle_models::admitted_work::spawn_blocking(move || {
            let manifest_path = root.join("build-identity.json");
            let bytes = match std::fs::read(&manifest_path) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.to_string()),
            };
            if bytes.len() > 64 * 1024 {
                return Err("DV build identity exceeds its bound".into());
            }
            let root = root.canonicalize().map_err(|e| e.to_string())?;
            let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            if manifest.schema != 1
                || manifest.source_sha256 != renderer_source_identity()
                || manifest.graph != "dv-native-master-or-closed-form-dm-v1"
                || manifest.abi.get("libplacebo") != Some(&387)
                || !["avcodec", "avformat", "avutil"]
                    .iter()
                    .all(|key| manifest.abi.get(*key).is_some_and(|major| *major > 0))
                || !manifest.tools.contains_key("renderer")
                || !manifest.tools.contains_key("scanner")
                || manifest.tools.len() > 4
                || manifest.libraries.is_empty()
                || manifest.libraries.len() > 32
            {
                return Err("unsupported DV build identity".into());
            }
            let mut artifacts = Vec::new();
            let mut tools = BTreeMap::new();
            for (name, artifact) in &manifest.tools {
                if !matches!(name.as_str(), "renderer" | "muxer" | "author" | "scanner") {
                    return Err("unknown DV helper".into());
                }
                // Optional standalone tools do not participate in the actual
                // streaming renderer + daemon packet-authoring graph.
                if !matches!(name.as_str(), "renderer" | "scanner") {
                    continue;
                }
                let path = contained(&root, &artifact.path)?;
                let actual = hash_file(&path)?;
                if actual != artifact.sha256 {
                    return Err("DV helper differs from its build identity".into());
                }
                tools.insert(name.clone(), path.clone());
                artifacts.push((path, actual));
            }
            // Leave ordinary renderer/scanner eligibility independent of the
            // optional encoder. Its own caller checks this artifact on use.
            let muxer = manifest.tools.get("muxer").and_then(|artifact| {
                let path = contained(&root, &artifact.path).ok()?;
                let actual = hash_file(&path).ok()?;
                (actual == artifact.sha256).then_some((path, actual))
            });
            let m7_encoder = manifest
                .m7_encoder
                .as_ref()
                .and_then(|encoder| capture_m7_encoder(&root, encoder));
            let mut library_identity = Vec::new();
            for artifact in &manifest.libraries {
                let path = contained(&root, &artifact.path)?;
                let actual = hash_file(&path)?;
                if actual != artifact.sha256 {
                    return Err("DV library differs from its build identity".into());
                }
                library_identity.extend_from_slice(actual.as_bytes());
                artifacts.push((path, actual));
            }
            let mut environment = Vec::new();
            for (name, value) in &manifest.environment {
                if !matches!(name.as_str(), "LD_LIBRARY_PATH" | "VK_ICD_FILENAMES") {
                    return Err("unsupported DV helper environment".into());
                }
                let paths: Result<Vec<_>, String> = value
                    .split(':')
                    .map(|value| {
                        let path = Path::new(value);
                        if path.is_absolute()
                            || path
                                .components()
                                .any(|part| !matches!(part, std::path::Component::Normal(_)))
                        {
                            return Err("DV environment escapes its root".into());
                        }
                        let path = root.join(path).canonicalize().map_err(|e| e.to_string())?;
                        if !path.starts_with(&root) {
                            return Err("DV environment escapes its root".into());
                        }
                        Ok(path)
                    })
                    .collect();
                environment.push((
                    name.clone(),
                    std::env::join_paths(paths?).map_err(|e| e.to_string())?,
                ));
            }
            let executable_identity = manifest
                .tools
                .get("renderer")
                .ok_or("missing renderer")?
                .sha256
                .as_bytes();
            let identity = DvBackendIdentity::new(
                digest(executable_identity)?,
                digest(&library_identity)?,
                DvDigest::new(manifest.parser_sha256).map_err(|e| e.to_string())?,
                DvDigest::new(manifest.source_sha256).map_err(|e| e.to_string())?,
                1,
                digest(&bytes)?,
            )
            .map_err(|e| e.to_string())?;
            artifacts.push((root.join("build-identity.json"), hash(&bytes)));
            let scanner_sha256 = manifest
                .tools
                .get("scanner")
                .ok_or("missing scanner")?
                .sha256
                .clone();
            let decoder_abi = ["avcodec", "avformat", "avutil"]
                .iter()
                .map(|key| format!("{key}={}", manifest.abi[*key]))
                .collect::<Vec<_>>()
                .join(",");
            Ok(Some(Arc::new(Self {
                renderer: tools.remove("renderer").ok_or("missing renderer")?,
                scanner: tools.remove("scanner").ok_or("missing scanner")?,
                muxer,
                m7_encoder,
                renderer_env: environment,
                identity,
                scanner_sha256,
                decoder_abi,
                artifacts: Arc::new(artifacts),
            })))
        })
        .await
        .map_err(|e| e.to_string())?
    }
    pub async fn is_current(&self) -> bool {
        let artifacts = self.artifacts.clone();
        crate::subtitle_models::admitted_work::spawn_blocking(move || {
            artifacts
                .iter()
                .all(|(path, expected)| hash_file(path).is_ok_and(|actual| actual == *expected))
        })
        .await
        .unwrap_or(false)
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "synthetic bundle fixture and expected artifact lookups"
)]
mod m7_encoder_manifest_tests {
    use super::*;

    #[test]
    fn encoder_requires_owned_cli_and_exact_critical_library_hashes() {
        let output = tempfile::tempdir().unwrap();
        let root = output.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("encoder/lib")).unwrap();
        let write = |name: &str| {
            std::fs::write(root.join(name), name).unwrap();
            Artifact {
                path: PathBuf::from(name),
                sha256: hash(name.as_bytes()),
            }
        };
        let mut encoder = M7EncoderManifest {
            cli: write("encoder/ffmpeg"),
            libraries: [
                "encoder/lib/libavcodec.63.dylib",
                "encoder/lib/libavformat.63.dylib",
                "encoder/lib/libavutil.61.dylib",
                "encoder/lib/libx265.217.dylib",
            ]
            .map(write)
            .into(),
        };
        assert!(capture_m7_encoder(&root, &encoder).is_some());

        // A separately installed general CLI cannot stand in for the bundle.
        let owned_cli = std::mem::replace(&mut encoder.cli, write("general-ffmpeg"));
        assert!(capture_m7_encoder(&root, &encoder).is_none());
        encoder.cli = owned_cli;

        let one = encoder.libraries.pop().unwrap();
        assert!(capture_m7_encoder(&root, &encoder).is_none());
        std::fs::write(root.join(&one.path), b"different").unwrap();
        encoder.libraries.push(one);
        assert!(capture_m7_encoder(&root, &encoder).is_none());
    }
}

#[cfg(test)]
mod pinned_runtime_renderer_sources {
    /// plurxd refuses a DV helper bundle built from other renderer sources
    /// (2026-11-11, after #1481: processed Dolby Vision off on every node).
    /// The bundle is now compiled by the application image's helper stage
    /// from this tree, and stamped by `bundle-manifest.py`. This daemon's own
    /// identity must equal the one that installer computes for the same
    /// sources, or the image build stops at `plurxd dv-helper-identity`.
    ///
    /// The name is the regression's recorded one: when it was written the
    /// bundle came from the pinned media runtime and the identity was a value
    /// recorded beside that pin. Nothing is recorded any more; the installer
    /// is asked.
    #[test]
    fn this_daemon_accepts_the_pinned_media_runtimes_dv_helpers() {
        let sources =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/dv_processing");
        let installer = std::process::Command::new("python3")
            .arg(sources.join("bundle-manifest.py"))
            .arg("--identity")
            .arg(&sources)
            .output()
            .expect("run the bundle installer's identity");
        assert!(
            installer.status.success(),
            "{}",
            String::from_utf8_lossy(&installer.stderr)
        );
        assert_eq!(
            super::renderer_source_identity(),
            String::from_utf8_lossy(&installer.stdout).trim(),
            "the daemon and tools/dv_processing/bundle-manifest.py digest different \
             renderer sources: the helper stage would build a bundle this daemon refuses"
        );
        // The application build is where that bundle comes from, and where
        // the daemon is asked again about the installed bytes.
        let recipe = include_str!("../../../Dockerfile");
        assert!(recipe.contains("COPY tools/dv_processing /build-inputs/dv_processing"));
        assert!(recipe.contains("RUN [\"plurxd\", \"dv-helper-identity\"]"));
        assert!(!recipe.contains("PLURX_MEDIA_RUNTIME_DV_SOURCE_SHA256"));
    }
}

#[cfg(test)]
mod title_scanner_identity_tests {
    use super::*;

    fn backend(renderer: &[u8]) -> DvBackendIdentity {
        let digest = |bytes: &[u8]| DvDigest::new(hash(bytes)).expect("digest");
        DvBackendIdentity::new(
            digest(renderer),
            digest(b"libraries"),
            digest(b"parser"),
            digest(b"sources"),
            1,
            digest(b"manifest"),
        )
        .expect("backend")
    }

    fn scanner(directory: &tempfile::TempDir, name: &str, bytes: &[u8]) -> PathBuf {
        let path = directory.path().join(name);
        std::fs::write(&path, bytes).expect("scanner");
        path
    }

    /// A renderer, shader or libplacebo change must not re-queue every title;
    /// only a different scanner may.
    // The digests exist where the Dolby Vision tools run.
    #[cfg(unix)]
    #[test]
    fn title_demand_is_keyed_by_the_scanner_alone() {
        let directory = tempfile::tempdir().expect("scratch");
        let first = scanner(&directory, "first", b"scanner one");
        let second = scanner(&directory, "second", b"scanner two");
        let before =
            ToolSet::lifecycle_fixture_with_scanner(backend(b"renderer one"), first.clone())
                .expect("tools");
        let new_renderer = ToolSet::lifecycle_fixture_with_scanner(backend(b"renderer two"), first)
            .expect("tools");
        let new_scanner = ToolSet::lifecycle_fixture_with_scanner(backend(b"renderer one"), second)
            .expect("tools");
        assert_ne!(before.backend_digest(), new_renderer.backend_digest());
        assert_eq!(
            before.title_scanner_digest(),
            new_renderer.title_scanner_digest()
        );
        assert_eq!(before.backend_digest(), new_scanner.backend_digest());
        assert_ne!(
            before.title_scanner_digest(),
            new_scanner.title_scanner_digest()
        );
    }

    /// Decision G: an F+ fit is keyed by the refit mode and the decoder ABI,
    /// so a rebuilt bundle (another renderer, shaders, libplacebo) keeps
    /// every stored fit, and a changed refit mode or decoder ABI does not.
    #[cfg(unix)]
    #[test]
    fn refit_identity_is_the_refit_mode_and_the_decoder_abi() {
        let one = ToolSet::lifecycle_fixture(backend(b"renderer one"));
        let two = ToolSet::lifecycle_fixture(backend(b"renderer two"));
        assert_ne!(one.backend_digest(), two.backend_digest());
        assert_eq!(one.refit_helper_identity(), two.refit_helper_identity());
        let mut newer_abi = ToolSet::lifecycle_fixture(backend(b"renderer one"));
        newer_abi.decoder_abi = "avcodec=62,avformat=62,avutil=60".into();
        assert_ne!(
            one.refit_helper_identity(),
            newer_abi.refit_helper_identity()
        );
        assert_ne!(one.refit_helper_identity(), one.refit_quick_identity());
        assert_ne!(one.refit_quick_identity(), newer_abi.refit_quick_identity());
        use sha2::{Digest, Sha256};
        let mut sources = Sha256::new();
        sources.update(include_bytes!("../../../tools/dv_processing/refit_mode.h"));
        sources.update(include_bytes!(
            "../../../tools/dv_processing/refit_compose.h"
        ));
        sources.update(include_bytes!(
            "../../../tools/dv_processing/refit_picture.h"
        ));
        assert_eq!(
            hex::encode(sources.finalize()),
            REFIT_MODE_SOURCES,
            "the refit mode changed: bump REFIT_MODE_VERSION if what it prints changed, then re-pin"
        );
        let mut sparse = Sha256::new();
        for source in [
            &include_bytes!("../../../tools/dv_processing/refit_sparse.h")[..],
            include_bytes!("../../../tools/dv_processing/refit_mode.h"),
            include_bytes!("../../../tools/dv_processing/refit_compose.h"),
            include_bytes!("../../../tools/dv_processing/refit_picture.h"),
        ] {
            sparse.update(source);
        }
        assert_eq!(
            hex::encode(sparse.finalize()),
            REFIT_SPARSE_SOURCES,
            "the sparse pass changed: bump REFIT_SPARSE_VERSION if what it prints changed, then re-pin"
        );
    }

    /// A stored FEL verdict is a claim about the picture the reconstruction
    /// exports, so any change to its sources must decide whether that picture
    /// changed (bump the version, every title is measured again) or not
    /// (re-pin, every verdict is kept).
    #[cfg(unix)]
    #[test]
    fn fel_reconstruction_version_is_reviewed_against_its_sources() {
        use sha2::{Digest, Sha256};
        let mut sources = Sha256::new();
        for bytes in [
            &include_bytes!("../../../tools/dv_processing/fel_renderer.h")[..],
            include_bytes!("../../../tools/dv_processing/fel_compose.h"),
            include_bytes!("../../../tools/dv_processing/nlq_clipping.h"),
            include_bytes!("../../../tools/dv_processing/dv_metadata.h"),
            include_bytes!("../../../tools/dv_processing/rgb48.h"),
            include_bytes!("../../../tools/dv_processing/yuv420p10.h"),
            include_bytes!("../../../tools/dv_processing/base_dv_renderer.h"),
            include_bytes!("../../../tools/dv_processing/dv_trace.h"),
            include_bytes!("../../../tools/dv_processing/segment_decode_render.c"),
        ] {
            sources.update(bytes);
        }
        let parser = include_str!("../../../Dockerfile")
            .lines()
            .find(|line| line.starts_with("ARG PLURX_DV_DEPENDENCY_INPUTS="))
            .expect("the Dockerfile pins the DV dependency inputs");
        sources.update(parser.as_bytes());
        sources.update(include_bytes!(
            "../../../tools/dv_quality/bt2020_pq_rgb48.filter"
        ));
        assert_eq!(
            hex::encode(sources.finalize()),
            FEL_RECONSTRUCTION_SOURCES,
            "the FEL reconstruction changed: if the pq-ccm001 picture it exports \
             changed, or it refuses different metadata (a require_content check or \
             the RPU parser in PLURX_DV_DEPENDENCY_INPUTS; stored refusals clear only \
             on a bump), bump FEL_RECONSTRUCTION_VERSION (every title is measured \
             again); either way re-pin FEL_RECONSTRUCTION_SOURCES"
        );
        let tools = ToolSet::lifecycle_fixture(backend(b"renderer one"));
        let other = ToolSet::lifecycle_fixture(backend(b"renderer two"));
        // Another bundle that renders the same reconstruction keeps verdicts.
        assert_ne!(tools.backend_digest(), other.backend_digest());
        assert_eq!(
            tools.fel_reconstruction_identity(),
            other.fel_reconstruction_identity()
        );
    }

    /// A carried-forward verdict is a claim about the scanner's sources, so
    /// any change to them must review the predecessor list before re-pinning.
    #[test]
    fn title_scanner_predecessors_are_reviewed_against_the_scanner_sources() {
        use sha2::{Digest, Sha256};
        let mut sources = Sha256::new();
        sources.update(include_bytes!("../../../tools/dv_processing/scan_title.c"));
        sources.update(include_bytes!(
            "../../../tools/dv_processing/m7_title_census.h"
        ));
        sources.update(include_bytes!("../../../tools/dv_processing/coded_au.h"));
        sources.update(include_bytes!("../../../tools/dv_processing/m7_limits.h"));
        sources.update(include_bytes!(
            "../../../tools/dv_processing/movie_source_io.h"
        ));
        sources.update(include_bytes!(
            "../../../tools/dv_processing/title_constants.h"
        ));
        sources.update(include_bytes!("../../../tools/dv_processing/build.sh"));
        sources.update(include_bytes!(
            "../../../tools/dv_processing/build-dependencies.sh"
        ));
        let parser = include_str!("../../../Dockerfile")
            .lines()
            .find(|line| line.starts_with("ARG PLURX_DV_DEPENDENCY_INPUTS="))
            .expect("the Dockerfile pins the DV dependency inputs");
        sources.update(parser.as_bytes());
        assert_eq!(
            Some(hex::encode(sources.finalize()).as_str()),
            TITLE_SCANNER_SOURCE_HISTORY.last().copied(),
            "the title scanner changed: append its sources to \
             TITLE_SCANNER_SOURCE_HISTORY, advance TITLE_SCANNER_GENERATION, and review \
             which TITLE_SCANNER_PREDECESSORS results still match"
        );
        // A re-pin that replaced the last entry instead of appending would
        // leave the generation behind: titles bound to the old digest at
        // the same generation could then never be rebound.
        assert_eq!(
            i64::try_from(TITLE_SCANNER_SOURCE_HISTORY.len()).ok(),
            Some(TITLE_SCANNER_GENERATION),
            "one reviewed source hash per title scanner generation"
        );
        for (index, entry) in TITLE_SCANNER_SOURCE_HISTORY.iter().enumerate() {
            assert!(
                !TITLE_SCANNER_SOURCE_HISTORY[..index].contains(entry),
                "{entry} is reviewed for two generations"
            );
        }
        for predecessor in TITLE_SCANNER_PREDECESSORS {
            assert!(
                predecessor.len() == 64
                    && predecessor
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "{predecessor} is not a title scanner digest"
            );
        }
    }

    /// Every title-demand reader and writer uses the scanner key, and every
    /// FEL verdict the reconstruction key; neither names the whole backend.
    #[test]
    fn title_demand_call_sites_use_the_scanner_key() {
        for (name, source) in [
            ("title_work.rs", include_str!("source_probe/title_work.rs")),
            ("dv_title.rs", include_str!("source_probe/dv_title.rs")),
        ] {
            assert!(source.contains("title_scanner_digest()"), "{name}");
            assert_eq!(source.matches("backend_digest()").count(), 0, "{name}");
        }
        let create = include_str!("transcode/manager/create.rs");
        assert!(create.contains("self.fel_identity(&tools.fel_reconstruction_identity())"));
        // FEL qualification is a recipe request that carries no title demand,
        // and its verdicts are keyed to the reconstruction, not the bundle.
        assert_eq!(create.matches("backend_digest()").count(), 0);
        assert!(!create.contains("dv_title_demand"));
        // The index build is the remaining title-demand writer outside the probe.
        assert!(include_str!("fragindex.rs")
            .contains("scanner_digest: self.tools.title_scanner_digest(),"));
    }
}

#[cfg(test)]
mod bundle_capture_tests {
    use super::*;

    /// Generate the actual installer's manifest and enter the same capture
    /// boundary as production. Stub artifacts are never executed.
    #[tokio::test]
    async fn revised_bundle_capture_accepts_current_sources_and_rejects_stale_or_incomplete_identity(
    ) {
        let fixture = tempfile::tempdir().expect("bundle fixture");
        let root = fixture.path().join("bundle");
        for directory in ["bin", "lib", "sources"] {
            std::fs::create_dir_all(root.join(directory)).expect("fixture directory");
        }
        for name in [
            "segment_decode_render",
            "mux_rgb",
            "author_p81",
            "scan_title",
        ] {
            std::fs::write(root.join("bin").join(name), name).expect("stub helper");
        }
        let darwin = cfg!(target_os = "macos");
        let library = if darwin {
            "lib/libplacebo.387.dylib"
        } else {
            "lib/libplacebo.so.387"
        };
        std::fs::write(root.join(library), b"fixture placebo").expect("write stub placebo library");
        std::fs::write(root.join("sources/libdovi.a"), b"fixture parser")
            .expect("write stub parser library");
        std::fs::write(
            root.join("sources/abi.json"),
            br#"{"libplacebo":387,"avcodec":62,"avformat":62,"avutil":60}"#,
        )
        .expect("write fixture ABI");
        let source = fixture.path().join("source");
        std::fs::create_dir(&source).expect("create copied-source directory");
        let actual_source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/dv_processing");
        for entry in std::fs::read_dir(&actual_source).expect("enumerate actual helper sources") {
            let entry = entry.expect("read source entry");
            if entry
                .file_type()
                .expect("inspect source entry type")
                .is_file()
            {
                std::fs::copy(entry.path(), source.join(entry.file_name()))
                    .expect("copy manifest source input");
            }
        }
        let installer = include_str!("../../../tools/dv_processing/bundle-manifest.py");
        let generate = |script: &str| {
            let result = std::process::Command::new("python3")
                .args(["-c", script])
                .arg(&source)
                .arg(&root)
                .args(darwin.then_some("--darwin"))
                .output()
                .expect("run installed manifest generator");
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        generate(installer);
        let tools = ToolSet::capture_at(root.clone())
            .await
            .expect("validate current installer bundle")
            .expect("current bundle accepted");
        assert!(tools.is_current().await);
        let mut config = plurx_core::config::Config::default();
        config.storage.data_dir = fixture.path().join("data");
        let dirs = crate::dirs::Dirs {
            artwork: fixture.path().join("artwork"),
            transcode: fixture.path().join("transcode"),
            cache: fixture.path().join("cache"),
            subs: fixture.path().join("subs"),
            runtime_cache: fixture.path().join("runtime"),
            renditions: fixture.path().join("renditions"),
        };
        let validated_directories = tools.executable_directories();
        let (_, production_tools) =
            crate::source_custody::daemon_access_root_paths(&config, &dirs, &validated_directories);
        for executable in [&tools.renderer, &tools.scanner] {
            let parent = executable.parent().expect("validated helper directory");
            assert!(
                production_tools.iter().any(|path| path == parent),
                "startup must qualify the actual validated helper parent: {parent:?}"
            );
        }

        assert_eq!(
            tools.renderer,
            root.join("bin/segment_decode_render")
                .canonicalize()
                .expect("canonical fixture renderer")
        );
        for missing in ["author_p81.c", "movie_source_io.h", "source_reader.h"] {
            // Exercise the producer's actual INPUTS, independently of source
            // formatting or quote style. The final generated manifest is
            // internally consistent but incomplete for this daemon.
            let incomplete = format!(
                "{installer}\nimport sys\nomitted = {missing:?}\nassert omitted in INPUTS\n\
                 INPUTS = tuple(name for name in INPUTS if name != omitted)\n\
                 build(Path(sys.argv[1]), Path(sys.argv[2]), \"--darwin\" in sys.argv[3:])\n"
            );
            generate(&incomplete);
            assert!(
                matches!(ToolSet::capture_at(root.clone()).await, Err(error) if error == "unsupported DV build identity"),
                "capture rejects a manifest missing {missing}"
            );
        }
        // Self-consistent stale source bytes still cannot authorize this daemon.
        for stale in [
            "author_p81.c",
            "movie_source_io.h",
            "refit_exact.h",
            "source_reader.h",
        ] {
            let path = source.join(stale);
            let original = std::fs::read(&path).expect("read current fixture source");
            std::fs::write(&path, b"deliberately stale fixture source")
                .expect("write stale fixture source");
            generate(installer);
            assert!(
                matches!(ToolSet::capture_at(root.clone()).await, Err(error) if error == "unsupported DV build identity"),
                "capture rejects stale {stale}"
            );
            std::fs::write(path, original).expect("restore current fixture source");
        }
        generate(installer);
        assert!(ToolSet::capture_at(root)
            .await
            .expect("validate restored current bundle")
            .is_some());
    }
}
