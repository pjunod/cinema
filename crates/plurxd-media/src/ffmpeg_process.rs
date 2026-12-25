//! Portable FFmpeg process helpers: bounded diagnostics and output capture
//! types, probe exit classification, executable resolution, and the pure
//! builders and parsers behind the daemon's capability probes.
//!
//! Moved byte-for-byte from `plurxd::ffmpeg`; the daemon re-exports every item
//! at its old path. Nothing here spawns a child: process ownership, admission
//! and the probes themselves stay in the daemon.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};

use plurx_core::domain::MediaFile;
use plurx_core::transcode::{
    output_size, EffectiveRateControl, Encoder, OutputGrade, Pacing, Pipeline,
};

use crate::media_tools::ffmpeg_bin;

/// An override wins only when it names something. An empty `PLURX_FFMPEG=` is
/// what a Compose file produces for an unset variable, and treating that as a
/// binary called "" would fail every spawn with a confusing ENOENT.
pub fn resolve_bin(override_value: Option<String>, fallback: &str) -> String {
    plurx_core::process::resolve_media_tool(override_value, fallback, None)
}

/// Dedicated self-contained parser for descriptor-bound local source facts.
/// General scanning keeps its configured FFprobe and codec/network behavior.
pub fn bound_ffprobe_bin() -> String {
    let bound_override = std::env::var("PLURX_BOUND_FFPROBE").ok();
    #[cfg(target_os = "linux")]
    let fallback = {
        let sealed = "/usr/lib/plurx/cinema-jellyfin/sealed-ffprobe";
        let default = if std::path::Path::new(sealed).is_file() {
            sealed
        } else {
            "ffprobe"
        };
        resolve_bin(std::env::var("PLURX_FFPROBE").ok(), default)
    };
    #[cfg(not(target_os = "linux"))]
    let fallback = crate::media_tools::ffprobe_bin();
    resolve_bin(bound_override, &fallback)
}

/// Drain diagnostics alongside the media pipe without letting a noisy
/// encoder block on stderr or allocate an unbounded line/string. Keep the
/// last 8 KiB, where encoder/filter failures normally explain their exit.
pub async fn drain_diagnostics(mut input: impl AsyncRead + Unpin) -> String {
    const LIMIT: usize = 8 * 1024;
    // Retain one complete generated URL before truncating the public tail.
    // Otherwise the byte boundary could discard its scheme/host while
    // leaving the entire bearer nonce intact and invisible to the redactor.
    const PRIVATE_URL_CONTEXT: usize = 128;
    let mut tail = Vec::with_capacity(LIMIT + PRIVATE_URL_CONTEXT);
    let mut chunk = [0u8; 2048];
    while let Ok(read) = input.read(&mut chunk).await {
        if read == 0 {
            break;
        }
        let discard = (tail.len() + read).saturating_sub(LIMIT + PRIVATE_URL_CONTEXT);
        tail.drain(..discard);
        tail.extend_from_slice(&chunk[..read]);
    }
    let mut text =
        plurx_core::process::redact_loopback_capabilities(&String::from_utf8_lossy(&tail));
    if text.len() > LIMIT {
        let mut start = text.len() - LIMIT;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        text.drain(..start);
    }
    text
}

/// A producer's drained stderr tail, split into the lines an operator should
/// see and the informational lines a library prints on every start.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ProducerDiagnostic {
    /// Everything not known to be informational, in order. A warning's worth.
    pub actionable: String,
    /// Known informational lines, in order. Debug detail only.
    pub informational: String,
}

/// Line prefixes that are never a producer diagnostic. libva writes its own
/// `libva info:` lines (the VA-API version, the driver it tries to open, the
/// init function it found, `va_openDriver() returns 0`) straight to stderr,
/// whatever FFmpeg's `-loglevel` says, once for every VA-API or QSV device a
/// child opens; a healthy QSV generation therefore always had a "diagnostic".
/// `libva error:` is not on this list and stays actionable.
const INFORMATIONAL_DIAGNOSTIC_PREFIXES: &[&str] = &["libva info:"];

/// Whether one stderr line is informational output rather than a diagnostic:
/// it starts, after leading whitespace, with one of
/// `INFORMATIONAL_DIAGNOSTIC_PREFIXES`. The one rule every ffmpeg stderr
/// consumer uses, line by line ([`classify_diagnostic`], the rolling
/// transcode's stderr log, the Live TV readiness error).
pub fn is_informational_diagnostic(line: &str) -> bool {
    let trimmed = line.trim_start();
    INFORMATIONAL_DIAGNOSTIC_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

/// Classify a [`drain_diagnostics`] tail line by line. Blank lines are
/// dropped; a line is informational only when it starts with one of
/// `INFORMATIONAL_DIAGNOSTIC_PREFIXES`, so anything unrecognised stays
/// actionable.
pub fn classify_diagnostic(tail: &str) -> ProducerDiagnostic {
    let mut actionable = Vec::new();
    let mut informational = Vec::new();
    for line in tail.lines() {
        let line = line.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if trimmed.trim_end().is_empty() {
            continue;
        }
        if is_informational_diagnostic(trimmed) {
            informational.push(line);
        } else {
            actionable.push(line);
        }
    }
    ProducerDiagnostic {
        actionable: actionable.join("\n"),
        informational: informational.join("\n"),
    }
}

/// Whether a probe child that exited with `status` was killed by a SIGKILL
/// its runner did not send — the kernel's OOM killer, or an operator's stop
/// from Activity (`http::system::stop_process`).
///
/// Every held-source probe runner here settles its own deadline and
/// cancellation as an error before it has an exit status, so a SIGKILL
/// status is never the runner's own. Either way it says nothing about the
/// media: the same read may succeed later, and its retries stay bounded by
/// the index retry window and attempt limit, as the index pipe's do.
pub fn killed_externally(status: std::process::ExitStatus) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal() == Some(libc::SIGKILL)
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        false
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HeldPacketProbeError {
    Timeout,
    OutputLimit,
    Source(String),
    Process(String),
    /// [`killed_externally`]: the probe was killed, not refused.
    Interrupted(String),
}

impl HeldPacketProbeError {
    pub fn reason(&self) -> String {
        match self {
            Self::Timeout => "packet probe timed out".to_owned(),
            Self::OutputLimit => "packet probe exceeded its output bound".to_owned(),
            Self::Source(reason) | Self::Process(reason) | Self::Interrupted(reason) => {
                reason.clone()
            }
        }
    }

    pub fn exited(status: std::process::ExitStatus, stderr: &[u8]) -> Self {
        let reason = format!(
            "packet probe exited {status}: {}",
            String::from_utf8_lossy(stderr).trim()
        );
        if killed_externally(status) {
            Self::Interrupted(reason)
        } else {
            Self::Process(reason)
        }
    }
}

/// Why a bounded held-source probe child (the metadata probe, the F+
/// first-packet identity) returned no output.
#[derive(Debug, PartialEq, Eq)]
pub enum HeldProbeError {
    /// Its own deadline stopped it.
    Timeout(String),
    /// [`killed_externally`]: the probe was killed, not refused.
    Interrupted(String),
    Failed(String),
}

impl HeldProbeError {
    pub fn reason(&self) -> &str {
        match self {
            Self::Timeout(reason) | Self::Interrupted(reason) | Self::Failed(reason) => reason,
        }
    }
}

impl From<String> for HeldProbeError {
    /// The bounded runner reports its own deadline in words
    /// (`bounded_command_capture_cancellable`); every other text error is a
    /// failure. An external kill never arrives as text: it is an exit status.
    fn from(reason: String) -> Self {
        if reason.contains("timed out after") {
            Self::Timeout(reason)
        } else {
            Self::Failed(reason)
        }
    }
}

pub async fn read_packet_probe_pipe(
    input: impl AsyncRead + Unpin,
    max_bytes: u64,
) -> Result<Vec<u8>, HeldPacketProbeError> {
    let mut bytes = Vec::new();
    input
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| {
            HeldPacketProbeError::Process(format!("reading packet probe output: {error}"))
        })?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(HeldPacketProbeError::OutputLimit);
    }
    Ok(bytes)
}

/// [`read_packet_probe_pipe`] without retention: every chunk goes to `fold`.
pub async fn fold_packet_probe_pipe(
    mut input: impl AsyncRead + Unpin,
    mut fold: plurx_core::process::bounded::StdoutFold,
) -> Result<(), HeldPacketProbeError> {
    let mut chunk = [0_u8; 8 * 1024];
    loop {
        let read = input.read(&mut chunk).await.map_err(|error| {
            HeldPacketProbeError::Process(format!("reading packet probe output: {error}"))
        })?;
        if read == 0 {
            return Ok(());
        }
        fold(&chunk[..read]);
    }
}

pub fn held_probe_outcome(
    label: &'static str,
    outcome: BoundedCommandOutcome,
) -> Result<BoundedOutput, HeldProbeError> {
    if !outcome.status.success() {
        let reason = format!("{label} exited {}", outcome.status);
        return Err(if killed_externally(outcome.status) {
            HeldProbeError::Interrupted(reason)
        } else {
            HeldProbeError::Failed(reason)
        });
    }
    Ok(outcome.output?)
}

/// Which pacing flags this ffmpeg understands. `-readrate` landed in 5.1 and
/// `-readrate_initial_burst` in 6.1; passing either to an older build is a hard
/// exit, not a warning, so probe rather than assume. Probed once per process.
#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
pub struct PacingCaps {
    pub readrate: bool,
    pub initial_burst: bool,
}

/// Runs a probe command as some owner's bounded child and returns its
/// capped output. A Source operation lends its owned-work executor
/// (`transcode::source_preparation::SourceCommandExecutor`) through this, so
/// the engine probes here run under that operation's permit, deadline and
/// cancellation without ffmpeg naming the transcode type.
#[async_trait::async_trait]
pub trait CommandOutput: Sync {
    async fn output(
        &self,
        command: tokio::process::Command,
        cap: usize,
    ) -> Result<BoundedOutput, String>;
}

pub struct BoundedOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Captured by the existing bounded child owner even on a nonzero exit.
/// Pipe overflow remains an error and cannot establish frame absence.
pub struct BoundedCommandOutcome {
    pub status: std::process::ExitStatus,
    pub output: Result<BoundedOutput, String>,
}

pub async fn read_bounded_with_limit(
    input: impl AsyncRead + Unpin,
    max_bytes: u64,
    label: &'static str,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    input
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > max_bytes {
        // Name the bound. The last time this fired it read as "could not probe
        // ffmpeg", which sent three people looking for a missing binary.
        return Err(format!(
            "{label} exceeded its output bound of {max_bytes} bytes"
        ));
    }
    Ok(bytes)
}

/// The encoder every producer runs, as `EncodedExecutable::capture`
/// attests it; a text burn's frozen environment is proved against the same
/// program.
pub fn encoder_executable_path() -> Option<std::path::PathBuf> {
    resolve_executable_path(&ffmpeg_bin())
}

pub fn resolve_executable_path(bin: &str) -> Option<std::path::PathBuf> {
    resolve_executable_in_path(bin, std::env::var_os("PATH").as_deref())
}

pub fn resolve_executable_in_path(
    bin: &str,
    search: Option<&std::ffi::OsStr>,
) -> Option<std::path::PathBuf> {
    let name = std::path::Path::new(bin);
    let bare = name.file_name() == Some(name.as_os_str());
    #[cfg(windows)]
    if !bare && name.is_dir() {
        return None;
    }
    #[cfg(windows)]
    let with_exe = name.with_extension("exe");
    #[cfg(windows)]
    let name = if name.extension().is_none() && name.file_name().is_some() {
        &with_exe
    } else {
        name
    };
    if !bare {
        return executable_file(name);
    }
    std::env::split_paths(search?).find_map(|dir| executable_file(&dir.join(name)))
}

fn executable_file(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let path = std::fs::canonicalize(path).ok()?;
    if !path.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let filename = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: filename remains a NUL-terminated path for this call.
        if unsafe {
            libc::faccessat(
                libc::AT_FDCWD,
                filename.as_ptr(),
                libc::X_OK,
                libc::AT_EACCESS,
            )
        } != 0
        {
            return None;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_EXECUTE;
        let ext = path.extension()?;
        if !["exe", "com", "bat", "cmd"]
            .iter()
            .any(|candidate| ext.eq_ignore_ascii_case(candidate))
        {
            return None;
        }
        std::fs::OpenOptions::new()
            .access_mode(FILE_EXECUTE)
            .open(&path)
            .ok()?;
    }
    Some(path)
}

/// Does this build carry a given bitstream filter? Matched on a whole line of
/// `ffmpeg -bsfs`, which lists exactly one filter per line — a substring
/// search would report `dovi_rpu` for anything merely mentioning it.
pub fn declares_bsf(list: &str, name: &str) -> bool {
    list.lines().any(|l| l.trim() == name)
}

/// libplacebo help is option-oriented rather than one-name-per-line. Match
/// the declaration token so a prose mention cannot admit a renderer whose
/// installed filter does not actually expose Dolby Vision reshaping.
pub fn declares_filter_option(help: &str, name: &str) -> bool {
    help.lines().any(|line| {
        line.split_whitespace()
            .next()
            .is_some_and(|token| token == name)
    })
}

/// Help and filter listings go to stdout on modern builds and to stderr on
/// older ones, so every question here is asked of both.
pub fn merged_output(stdout: &[u8], stderr: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(stderr));
    text
}

/// Run one synthetic frame through the production Dolby Vision reshape graph,
/// optionally uploading the filtered frames to a hardware encoder first.
///
/// The encoder's device init, upload suffix and production argument builder
/// are all used here. Omitting the init used to make every QSV probe fail with
/// "A hardware device reference is required", even though the real session
/// supplied that device and the node could run the graph.
/// Raster of every hardware-encoder capability proof. A hardware encoder has
/// a minimum frame size (AMD VA-API refuses anything under 128x128; Intel
/// QSV's HEVC Main10 encoder fails a 64x64 frame with "Invalid FrameType"),
/// so a 64x64 proof fails on encoders that take every real delivery size:
/// it pinned Dolby Vision to x264 on AMD and refused QSV's 4K HDR10 rung and
/// Dolby Vision HDR10 encode on Intel. Proofs encode the 1080p delivery
/// raster sessions actually feed. Software proofs keep their small frame;
/// libx264/libx265 have no such floor.
pub const HARDWARE_ENCODE_PROOF_RASTER: (u32, u32) = (1920, 1080);

pub fn dovi_reshape_probe_args(encoder: Encoder) -> Vec<String> {
    let (width, height) = HARDWARE_ENCODE_PROOF_RASTER;
    // The production reshape chain itself, at the delivery raster, followed by
    // the encoder's own upload: the proof cannot drift from what sessions run.
    let reshape = Pipeline::DoviTonemapx
        .filters(Some(i64::from(width)), i64::from(height), Some("dovi"))
        .unwrap_or_default();
    let filter = format!(
        "{reshape}{}",
        encoder
            .filter_suffix_for(OutputGrade::Sdr)
            .map(|s| format!(",{s}"))
            .unwrap_or_default()
    );
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    args.extend(encoder.init_args());
    args.extend([
        "-f".to_owned(),
        "lavfi".to_owned(),
        "-i".to_owned(),
        format!("color=size={width}x{height}:rate=1:color=black"),
        "-frames:v".to_owned(),
        "1".to_owned(),
        "-vf".to_owned(),
        filter,
    ]);
    args.extend(encoder.encode_args(1_000, EffectiveRateControl::Vbr, false, None));
    args.extend(["-f", "null", "-"].into_iter().map(str::to_owned));
    args
}

/// The hardware Main10 encode proof both QSV HDR10 rungs run: the encoder's
/// device init, its P010 upload and its production Main10 argument builder,
/// at [`HARDWARE_ENCODE_PROOF_RASTER`].
pub fn hardware_main10_probe_args(encoder: Encoder) -> Option<Vec<String>> {
    let upload = encoder.filter_suffix_for(OutputGrade::Hdr10)?;
    let (width, height) = HARDWARE_ENCODE_PROOF_RASTER;
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    args.extend(encoder.init_args());
    args.extend([
        "-f".to_owned(),
        "lavfi".to_owned(),
        "-i".to_owned(),
        format!("color=size={width}x{height}:rate=1:color=black"),
        "-frames:v".to_owned(),
        "1".to_owned(),
        "-vf".to_owned(),
        upload.to_owned(),
    ]);
    args.extend(encoder.encode_args_for(
        OutputGrade::Hdr10,
        20_000,
        EffectiveRateControl::Vbr,
        false,
        None,
    ));
    args.extend(["-f", "null", "-"].into_iter().map(str::to_owned));
    Some(args)
}

/// The wait before the `failures`th retry of a failed Main10 decode probe.
pub fn main10_probe_backoff(failures: u32) -> Duration {
    Duration::from_secs(30)
        .saturating_mul(1 << failures.saturating_sub(1).min(7))
        .min(Duration::from_secs(3600))
}

/// The Main10 decode probe's FFmpeg arguments.
///
/// The decoded picture goes to `scale_vaapi`, never to `hwdownload`. The
/// half-size scale makes it a real VA-API video-processing render (at the
/// same size and format the filter passes the surface through untouched),
/// so the GPU must finish decoding the picture and read it, and the picture
/// stays on the GPU as it does in the renderer, which maps its surfaces into
/// Vulkan. The probe used to download the picture to system memory, which
/// the renderer never does, and on an Intel iHD node the shipped FFmpeg
/// crashed in that download (SIGSEGV, sometimes abort) in 28 of 260 runs,
/// about one in nine, with or without frame threads. Each crash left Main10
/// decode unproved, and until a later probe passed every Dolby Vision window
/// was admitted for a software decode: 2.0-3.3 s of work for each 2.002 s 4K
/// window, against 1.3-1.6 s on the GPU, so the player's runway drained. The
/// same node passed this graph 240 times in 240, alone and beside other GPU
/// work, and it still fails on software frames and without a decode device.
pub fn hevc_main10_decode_probe_args(
    device: &str,
    clip: &std::path::Path,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-hwaccel",
        "vaapi",
        "-hwaccel_device",
        device,
        "-hwaccel_output_format",
        "vaapi",
        "-i",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    args.push(clip.as_os_str().to_owned());
    args.extend(
        [
            "-vf",
            "scale_vaapi=w=iw/2:h=ih/2:format=p010",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ]
        .into_iter()
        .map(Into::into),
    );
    args
}

/// The seek point and filter graph of one Dolby Vision pixel probe run: three
/// frames a fifth of the way in, through the production renderer with RPU
/// application on or off. Shared by the local proof and the Source's owned
/// proof, so both measure exactly the same thing.
pub fn dovi_pixel_probe_graph(file: &MediaFile, apply: bool) -> Result<(String, String), String> {
    let seek = file
        .duration_ms
        .map(|duration| (duration / 5).saturating_sub(1_000) as f64 / 1_000.0)
        .unwrap_or(0.0)
        .max(0.0);
    let (width, height) = output_size(file, 720)
        .ok_or_else(|| "Dolby Vision pixel probe has no valid output size".to_owned())?;
    let filter = Pipeline::DoviTonemapx
        .filters(Some(width), height, Some("dolby_vision"))
        .ok_or_else(|| "Dolby Vision renderer produced no filter graph".to_owned())?
        .replace("apply_dovi=1", &format!("apply_dovi={}", u8::from(apply)));
    Ok((format!("{seek:.3}"), filter))
}

pub fn dovi_pixel_probe_args(
    command: &mut tokio::process::Command,
    seek: &str,
    input: &str,
    filter: String,
) {
    command
        .args(["-hide_banner", "-loglevel", "error"])
        .args(["-ss", seek, "-i", input])
        .args(["-map", "0:v:0", "-frames:v", "3", "-an", "-vf"])
        .arg(filter)
        .args(["-f", "framemd5", "-"]);
}

/// The frame hashes one pixel probe run printed.
pub fn dovi_pixel_probe_frames(stdout: &[u8]) -> Result<Vec<String>, String> {
    let frames: Vec<String> = String::from_utf8_lossy(stdout)
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(str::to_owned)
        .collect();
    (!frames.is_empty())
        .then_some(frames)
        .ok_or_else(|| "Dolby Vision pixel probe produced no frame hashes".to_owned())
}

/// What one per-source Dolby Vision pixel proof established.
///
/// Three states, because a probe that did not finish is not evidence about
/// the source. Only `Proved` and `Refuted` are verdicts a node may remember;
/// `Inconclusive` — a timeout, a spawn failure, a non-zero exit, an empty
/// hash list — says the measurement did not happen, and remembering it as
/// "not Dolby Vision" turned one slow probe on a loaded node into a
/// permanent 501 for that title until the process restarted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoviPixelProof {
    /// Both probes ran and applying the RPU changed the sampled pixels.
    Proved,
    /// Both probes ran and the pixels were identical: the RPU is a no-op.
    Refuted,
    /// At least one probe did not produce frame hashes.
    Inconclusive(String),
}

impl DoviPixelProof {
    /// The cacheable verdict, if this is one.
    pub fn verdict(&self) -> Option<bool> {
        match self {
            Self::Proved => Some(true),
            Self::Refuted => Some(false),
            Self::Inconclusive(_) => None,
        }
    }
}

/// Map the enabled/disabled probe outputs to a proof. Pure, so the mapping
/// — and above all "an Err is never a verdict" — is tested without ffmpeg.
pub fn dovi_pixel_verdict(
    enabled: Result<Vec<String>, String>,
    disabled: Result<Vec<String>, String>,
) -> DoviPixelProof {
    match (enabled, disabled) {
        (Ok(enabled), Ok(disabled)) if enabled != disabled => DoviPixelProof::Proved,
        (Ok(_), Ok(_)) => DoviPixelProof::Refuted,
        (Err(enabled), Err(disabled)) => DoviPixelProof::Inconclusive(format!(
            "RPU-applied probe: {enabled}; RPU-ignored probe: {disabled}"
        )),
        (Err(error), Ok(_)) => DoviPixelProof::Inconclusive(format!("RPU-applied probe: {error}")),
        (Ok(_), Err(error)) => DoviPixelProof::Inconclusive(format!("RPU-ignored probe: {error}")),
    }
}

/// Scan `ffmpeg -h full` for the pacing options.
///
/// Matches the *declaration* — an indented line whose first token is the option
/// — not any mention of the name. A plain substring search reports `-readrate`
/// on an ffmpeg 4.x that has no such option, because `-re`'s own help line reads
/// "…equivalent to -readrate 1". Getting that wrong is not cosmetic: an
/// unrecognised option makes ffmpeg exit rather than warn, so every stream on
/// that build would fail to start.
pub fn parse_pacing_caps(help: &str) -> PacingCaps {
    let declared = |name: &str| {
        help.lines().any(|l| {
            // split_whitespace already skips the leading indent.
            l.split_whitespace().next().is_some_and(|tok| tok == name)
        })
    };
    PacingCaps {
        readrate: declared("-readrate"),
        initial_burst: declared("-readrate_initial_burst"),
    }
}

impl PacingCaps {
    /// Turn admin settings into flags this build actually has.
    ///
    /// `legacy_realtime_ok` decides what a pre-5.1 build gets. True for the
    /// copy path: it was paced with a bare `-re` before `-readrate` existed
    /// here, and an *unpaced* copy floods the session directory with a whole
    /// 4K film — realtime is the lesser evil. False for transcode, which has
    /// never been paced at all: capping an encoder at 1x on an old build
    /// would be a new regression dressed as a fallback, and a transcode that
    /// outruns realtime is bounded by the ahead-window suspend anyway.
    pub fn resolve(&self, rate: f64, burst: f64, legacy_realtime_ok: bool) -> Pacing {
        if rate <= 0.0 {
            return Pacing::unpaced();
        }
        if !self.readrate {
            return Pacing {
                legacy_re: legacy_realtime_ok,
                ..Pacing::unpaced()
            };
        }
        Pacing {
            readrate: Some(rate),
            initial_burst: self.initial_burst.then_some(burst).filter(|b| *b > 0.0),
            legacy_re: false,
        }
    }
}

/// Check whether this ffmpeg build actually honours `-readrate_initial_burst`.
///
/// Some builds (notably ffmpeg 8.0.1-3ubuntu2) declare the option in their
/// help text but silently ignore it at runtime, so a purely textual probe of
/// the declaration is insufficient. This runs a short behavioural test.
///
/// The test creates a 2-second `testsrc` fixture and runs ffmpeg with a 300 s
/// burst at 2x readrate. An honoured burst consumes the fixture at I/O speed
/// (sub-200 ms). An inert burst paces at the readrate and takes ~1 second of
/// wall time. A 600 ms threshold cleanly separates the two cases.
pub fn classify_burst(mut caps: PacingCaps, probe: Result<Duration, String>) -> PacingCaps {
    caps.initial_burst &= probe.is_ok_and(|elapsed| elapsed < Duration::from_millis(600));
    caps
}

pub fn burst_probe_args() -> [&'static str; 14] {
    [
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "lavfi",
        "-readrate_initial_burst",
        "300",
        "-readrate",
        "2",
        "-i",
        "testsrc=duration=2:size=2x2:rate=1",
        "-f",
        "null",
        "-",
    ]
}

#[cfg(test)]
mod tests;
